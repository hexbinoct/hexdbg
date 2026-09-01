//! The stack at a stop: chains, frames, names, source locations, locals.
//!
//! Milestone 1 reports managed IL frames only. Internal frames (`[Native to Managed
//! Transition]` and friends) are counted and skipped; both oracles show some of them and
//! disagree about which, so that is a divergence to have on purpose later, not by accident
//! now (`DESIGN.md` §7).

use icordebug::*;

use crate::metadata::Metadata;
use crate::module::Modules;
use crate::types::{enum_next, method_param_types, strip_arity};
use crate::Result;

pub struct FrameInfo {
    pub frame: ComPtr<ICorDebugFrame>,
    pub il_frame: Option<ComPtr<ICorDebugILFrame>>,
    pub function: Option<ComPtr<ICorDebugFunction>>,
    pub module: Option<usize>,
    pub method_token: u32,
    pub ip: u32,
    pub mapping: u32,
    pub name: String,
    pub source_path: Option<String>,
    pub line: u32,
    pub column: u32,
    pub end_line: u32,
    pub end_column: u32,
    pub user_code: bool,
}

/// Walk every managed chain of a thread, top of stack first.
pub fn walk(thread: &ComPtr<ICorDebugThread>, modules: &Modules) -> Result<Vec<FrameInfo>> {
    let chains = com_get!(thread, EnumerateChains => ICorDebugChainEnum)?;
    let chains = enum_next::<ICorDebugChainEnum, ICorDebugChain>(&chains, |e, n, out, got| unsafe { (e.vtbl().Next)(e.as_raw(), n, out, got) })?;
    let mut out = Vec::new();
    for chain in chains {
        let mut managed = 0i32;
        com_call!(chain, IsManaged, &mut managed)?;
        if managed == 0 {
            continue;
        }
        let frames = com_get!(chain, EnumerateFrames => ICorDebugFrameEnum)?;
        let frames = enum_next::<ICorDebugFrameEnum, ICorDebugFrame>(&frames, |e, n, out, got| unsafe { (e.vtbl().Next)(e.as_raw(), n, out, got) })?;
        for frame in frames {
            if frame.cast::<ICorDebugILFrame>().is_err() {
                continue; // internal or native frame
            }
            out.push(describe(frame, modules));
        }
    }
    Ok(out)
}

fn describe(frame: ComPtr<ICorDebugFrame>, modules: &Modules) -> FrameInfo {
    let il_frame = frame.cast::<ICorDebugILFrame>().ok();
    let function = com_get!(frame, GetFunction => ICorDebugFunction).ok();
    let mut ip = 0u32;
    let mut mapping = 0u32;
    if let Some(il) = &il_frame {
        let _ = com_call!(il, GetIP, &mut ip, &mut mapping);
    }
    let mut info = FrameInfo {
        frame,
        il_frame,
        function: function.clone(),
        module: None,
        method_token: 0,
        ip,
        mapping,
        name: String::from("<unknown>"),
        source_path: None,
        line: 0,
        column: 0,
        end_line: 0,
        end_column: 0,
        user_code: false,
    };
    let Some(function) = function else { return info };
    let Ok((module_idx, module, token)) = modules.for_function(&function) else {
        info.name = "<unknown module>".into();
        return info;
    };
    info.module = Some(module_idx);
    info.method_token = token;
    info.name = method_display_name(&module.metadata, token).unwrap_or_else(|_| format!("<method 0x{token:08x}>"));
    if let Some(pdb) = &module.pdb {
        info.user_code = pdb.has_user_code(token);
        if let Some(sp) = pdb.location(token, ip) {
            info.source_path = pdb.documents().get(sp.document).map(|d| d.name.clone());
            info.line = sp.start_line;
            info.column = sp.start_column as u32;
            info.end_line = sp.end_line;
            info.end_column = sp.end_column as u32;
        }
    }
    info
}

/// `Ns.Type.Method(Type name, Type name)`.
pub fn method_display_name(metadata: &Metadata, token: u32) -> Result<String> {
    let props = metadata.method_props(token)?;
    let class_name = metadata.type_def_full_name(props.class).map(|n| strip_arity(&n).to_string()).unwrap_or_default();
    let type_generics = metadata.generic_param_names(props.class).unwrap_or_default();
    let method_generics = metadata.generic_param_names(token).unwrap_or_default();
    let types = method_param_types(metadata, &props.signature, &type_generics, &method_generics);
    let names = metadata.param_names(token).unwrap_or_default();
    let params: Vec<String> = types
        .iter()
        .enumerate()
        .map(|(i, t)| match names.iter().find(|(seq, _)| *seq as usize == i + 1) {
            Some((_, n)) => format!("{t} {n}"),
            None => t.clone(),
        })
        .collect();
    let generic_suffix = if method_generics.is_empty() { String::new() } else { format!("<{}>", method_generics.join(", ")) };
    Ok(format!("{class_name}.{}{generic_suffix}({})", props.name, params.join(", ")))
}

/// The named values of a frame's `Locals` scope: `this`, arguments, then the locals the PDB
/// says are in scope at the frame's IP.
pub fn locals(frame: &FrameInfo, modules: &Modules) -> Result<Vec<(String, ComPtr<ICorDebugValue>)>> {
    let mut out = Vec::new();
    let (Some(il), Some(module_idx)) = (&frame.il_frame, frame.module) else { return Ok(out) };
    let module = modules.get(module_idx).unwrap();
    let props = module.metadata.method_props(frame.method_token)?;
    let is_static = props.attrs & mdStatic != 0;
    let names = module.metadata.param_names(frame.method_token).unwrap_or_default();
    let mut arg_index = 0u32;
    if !is_static {
        if let Ok(v) = com_get!(il, GetArgument => ICorDebugValue, 0) {
            out.push(("this".to_string(), v));
        }
        arg_index = 1;
    }
    let mut params: Vec<&(u32, String)> = names.iter().filter(|(seq, _)| *seq > 0).collect();
    params.sort_by_key(|(seq, _)| *seq);
    for (seq, name) in params {
        let idx = arg_index + seq - 1;
        if let Ok(v) = com_get!(il, GetArgument => ICorDebugValue, idx) {
            out.push((name.clone(), v));
        }
    }
    if let Some(pdb) = &module.pdb {
        let mut seen = std::collections::HashSet::new();
        for local in pdb.locals_at(frame.method_token, frame.ip) {
            if local.hidden || !seen.insert(local.slot) {
                continue;
            }
            if let Ok(v) = com_get!(il, GetLocalVariable => ICorDebugValue, local.slot as u32) {
                out.push((local.name, v));
            }
        }
    }
    Ok(out)
}

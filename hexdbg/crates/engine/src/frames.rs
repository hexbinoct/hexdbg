//! The stack at a stop: chains, frames, names, source locations, locals.
//!
//! Milestone 1 reports managed IL frames only. Internal frames (`[Native to Managed
//! Transition]` and friends) are counted and skipped; both oracles show some of them and
//! disagree about which, so that is a divergence to have on purpose later, not by accident
//! now (`DESIGN.md` §7).

use icordebug::*;

use crate::metadata::Metadata;
use crate::module::Modules;
use crate::types::{apply_generic_args, enum_next, method_param_types, type_name};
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
    /// The index of `source_path` among its module's PDB documents.
    pub document: Option<usize>,
    pub line: u32,
    pub column: u32,
    pub end_line: u32,
    pub end_column: u32,
    pub user_code: bool,
    /// The debugger's own variables for this frame, listed ahead of the program's in
    /// `Locals` and resolvable by name in an expression: `$exception` on every frame of a
    /// thread that is throwing or handling one, `$returnValue` on the frame a step just
    /// returned to. Filled by the session, which knows the stop; `walk` leaves it empty.
    pub pseudo: Vec<(String, ComPtr<ICorDebugValue>)>,
    /// Set only on the scope a `[DebuggerDisplay]` fragment is evaluated in
    /// ([`FrameInfo::type_scope`]); `None` on every frame of a stack.
    pub scope: Option<TypeScope>,
}

/// The scope a `[DebuggerDisplay]` fragment that is not a plain member path is evaluated in
/// (`display.rs`): as if written in an instance method of the displayed value's type, which
/// is how Visual Studio evaluates one. `this` is the value, and it is the only name a local
/// lookup finds -- the stopped method's locals are not in scope; a simple name is looked up in
/// the type, its bases and the types enclosing it, a type name in the type's namespace and
/// then by its full name, and no `using` is in force (the type has none, a method's file
/// does). The thread and the frame stay the stopped frame's, which is where a read or a call
/// is made.
#[derive(Clone)]
pub struct TypeScope {
    pub this: ComPtr<ICorDebugValue>,
    /// The value's most derived type, instantiated: the walk `getter::display_member` makes
    /// for a member path starts there too.
    pub ty: ComPtr<ICorDebugType>,
    pub module: usize,
    pub td: u32,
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
        document: None,
        line: 0,
        column: 0,
        end_line: 0,
        end_column: 0,
        user_code: false,
        pseudo: Vec::new(),
        scope: None,
    };
    let Some(function) = function else { return info };
    let Ok((module_idx, module, token)) = modules.for_function(&function) else {
        info.name = "<unknown module>".into();
        return info;
    };
    info.module = Some(module_idx);
    info.method_token = token;
    // The frame's actual type arguments, class ones first, then the method's. A generic
    // method frame is named by its instantiation (`Start<Program.<Main>d__0>`), not by its
    // parameter names.
    let instantiation: Vec<String> = info
        .frame
        .cast::<ICorDebugILFrame2>()
        .ok()
        .and_then(|f2| com_get!(f2, EnumerateTypeParameters => ICorDebugTypeEnum).ok())
        .and_then(|e| enum_next::<ICorDebugTypeEnum, ICorDebugType>(&e, |e, n, out, got| unsafe { (e.vtbl().Next)(e.as_raw(), n, out, got) }).ok())
        .map(|types| types.iter().map(|t| type_name(t, modules).unwrap_or_else(|_| "?".into())).collect())
        .unwrap_or_default();
    info.name = method_display_name(&module.metadata, token, &instantiation).unwrap_or_else(|_| format!("<method 0x{token:08x}>"));
    if let Some(pdb) = &module.pdb {
        info.user_code = pdb.has_user_code(token);
        if let Some(sp) = pdb.location(token, ip) {
            info.source_path = pdb.documents().get(sp.document).map(|d| d.name.clone());
            info.document = Some(sp.document);
            info.line = sp.start_line;
            info.column = sp.start_column as u32;
            info.end_line = sp.end_line;
            info.end_column = sp.end_column as u32;
        }
    }
    info
}

/// `Ns.Type.Method(Type name, Type name)`. `instantiation` is the frame's type arguments
/// (class ones first, then the method's) when known; otherwise the generic parameter
/// names are used.
pub fn method_display_name(metadata: &Metadata, token: u32, instantiation: &[String]) -> Result<String> {
    let props = metadata.method_props(token)?;
    let class_full = metadata.type_def_full_name(props.class).unwrap_or_default();
    let mut type_generics = metadata.generic_param_names(props.class).unwrap_or_default();
    let mut method_generics = metadata.generic_param_names(token).unwrap_or_default();
    if instantiation.len() == type_generics.len() + method_generics.len() && !instantiation.is_empty() {
        let (class_args, method_args) = instantiation.split_at(type_generics.len());
        type_generics = class_args.to_vec();
        method_generics = method_args.to_vec();
    }
    let class_name = apply_generic_args(&class_full, &type_generics);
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

impl FrameInfo {
    /// The scope a `[DebuggerDisplay]` fragment on `this` is evaluated in ([`TypeScope`]),
    /// on the stopped `frame`. `None` for a null or a value with no type this engine can
    /// name, whose display is then not evaluated.
    pub fn type_scope(frame: &ComPtr<ICorDebugFrame>, this: &ComPtr<ICorDebugValue>, modules: &Modules) -> Option<FrameInfo> {
        let peeled = crate::values::peel(this).ok()?;
        if peeled.is_null {
            return None;
        }
        let class = com_get!(peeled.ty, GetClass => ICorDebugClass).ok()?;
        let (module, _) = modules.for_raw(&com_get!(class, GetModule => ICorDebugModule).ok()?).ok()?;
        let mut td = 0u32;
        com_call!(class, GetToken, &mut td).ok()?;
        Some(FrameInfo {
            frame: frame.clone(),
            il_frame: None,
            function: None,
            module: Some(module),
            method_token: 0,
            ip: 0,
            mapping: 0,
            name: String::new(),
            source_path: None,
            document: None,
            line: 0,
            column: 0,
            end_line: 0,
            end_column: 0,
            user_code: false,
            pseudo: Vec::new(),
            scope: Some(TypeScope { this: this.clone(), ty: peeled.ty, module, td }),
        })
    }

    /// The class the frame's code is declared in: the method's, or a display scope's type.
    pub fn declaring_class(&self) -> Option<ComPtr<ICorDebugClass>> {
        match &self.scope {
            Some(scope) => com_get!(scope.ty, GetClass => ICorDebugClass).ok(),
            None => com_get!(self.function.as_ref()?, GetClass => ICorDebugClass).ok(),
        }
    }
}

/// The named values of a frame's `Locals` scope: the debugger's own (`$exception`,
/// `$returnValue`), then `this`, arguments, then the locals the PDB says are in scope at
/// the frame's IP. In a display's scope, `this` alone.
pub fn locals(frame: &FrameInfo, modules: &Modules) -> Result<Vec<(String, ComPtr<ICorDebugValue>)>> {
    if let Some(scope) = &frame.scope {
        return Ok(vec![("this".to_string(), scope.this.clone())]);
    }
    let mut out = frame.pseudo.clone();
    out.extend(program_locals(frame, modules)?);
    Ok(out)
}

/// The program's own named values in a frame: `this`, arguments, then the locals in scope.
fn program_locals(frame: &FrameInfo, modules: &Modules) -> Result<Vec<(String, ComPtr<ICorDebugValue>)>> {
    let mut out = Vec::new();
    let (Some(il), Some(module_idx)) = (&frame.il_frame, frame.module) else { return Ok(out) };
    let module = modules.get(module_idx).unwrap();
    let props = module.metadata.method_props(frame.method_token)?;
    let is_static = props.attrs & mdStatic != 0;
    let names = module.metadata.param_names(frame.method_token).unwrap_or_default();

    // A state machine's MoveNext: the user's locals and parameters are fields of `this`.
    // Roslyn names a hoisted local `<name>5__N` (N its slot, scoped by the PDB's hoisted
    // local scopes), a hoisted parameter by the parameter's own name, the user's `this`
    // `<>4__this`, and everything else `<>...` (state, builder, awaiters), which is hidden.
    let is_state_machine = !is_static && module.pdb.as_ref().is_some_and(|p| p.kickoff_method(frame.method_token).is_some());
    if is_state_machine {
        let pdb = module.pdb.as_ref().unwrap();
        if let Ok(machine) = com_get!(il, GetArgument => ICorDebugValue, 0) {
            let mut user_this = None;
            let mut hoisted = Vec::new();
            for (name, value) in crate::values::instance_fields(&machine, modules)? {
                if name == "<>4__this" {
                    user_this = Some(value);
                } else if let Some(rest) = name.strip_prefix('<') {
                    if let Some((local, slot)) = rest.split_once(">5__") {
                        if let Ok(slot) = slot.parse::<u32>() {
                            if pdb.hoisted_local_in_scope(frame.method_token, slot, frame.ip) {
                                hoisted.push((local.to_string(), value));
                            }
                        }
                    }
                } else if !name.starts_with("<>") {
                    out.push((name, value)); // a hoisted parameter
                }
            }
            if let Some(t) = user_this {
                out.insert(0, ("this".to_string(), t));
            }
            out.extend(hoisted);
        }
    }

    let mut arg_index = 0u32;
    if !is_static {
        if !is_state_machine {
            if let Ok(v) = com_get!(il, GetArgument => ICorDebugValue, 0) {
                out.push(("this".to_string(), v));
            }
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
    Ok(lift_closures(out, modules))
}

/// A lambda's captured variables live in a compiler-made environment object, which the
/// method that declares them holds in a local named `CS$<>8__localsN` and the lambda's
/// body sees as `this`. Neither is a name the user wrote: the environment's fields are
/// shown in its place, by their own names. In the declaring method they take the local's
/// position (Roslyn declares it where the scope opens); in the lambda they go after the
/// lambda's own parameters and locals, as captured outer state. A `this` of the `<>c`
/// singleton (a lambda that captured nothing) is hidden outright.
fn lift_closures(locals: Vec<(String, ComPtr<ICorDebugValue>)>, modules: &Modules) -> Vec<(String, ComPtr<ICorDebugValue>)> {
    use crate::values::Closure;
    // A captured parameter keeps its own slot *and* gets a copy in the environment, and
    // the copy is the one the code reads and writes from the capture point on, so a lifted
    // field replaces a same-named entry in place. An environment reached twice (an inner
    // scope's environment links to the outer one, which is also `this` or its own local)
    // lifts each name once.
    fn place(out: &mut Vec<(String, ComPtr<ICorDebugValue>)>, name: String, value: ComPtr<ICorDebugValue>, lifted: bool) {
        match out.iter().position(|(n, _)| *n == name) {
            Some(pos) if lifted => out[pos].1 = value,
            Some(_) => {}
            None => out.push((name, value)),
        }
    }
    let mut out = Vec::new();
    let mut captured = Vec::new();
    for (name, value) in locals {
        let kind = crate::values::closure_kind(&value, modules);
        match kind {
            Some(Closure::DisplayClass) if name == "this" => captured.extend(environment_fields(&value, modules)),
            Some(Closure::DisplayClass) if name.starts_with("CS$<>8__locals") => {
                for (n, v) in environment_fields(&value, modules) {
                    place(&mut out, n, v, true);
                }
            }
            Some(Closure::LambdaCache) if name == "this" => {}
            _ => place(&mut out, name, value, false),
        }
    }
    for (n, v) in captured {
        place(&mut out, n, v, true);
    }
    // A captured `this` is the user's `this`, and belongs first.
    if let Some(pos) = out.iter().position(|(n, _)| n == "this") {
        if pos > 0 {
            let this = out.remove(pos);
            out.insert(0, this);
        }
    }
    out
}

fn environment_fields(env: &ComPtr<ICorDebugValue>, modules: &Modules) -> Vec<(String, ComPtr<ICorDebugValue>)> {
    let mut out = Vec::new();
    for (name, value) in crate::values::instance_fields(env, modules).unwrap_or_default() {
        if name == "<>4__this" {
            out.push(("this".to_string(), value));
        } else if name.starts_with("CS$<>8__locals") {
            out.extend(environment_fields(&value, modules)); // an outer scope's environment
        } else if !name.starts_with("<>") {
            out.push((name, value));
        }
    }
    out
}

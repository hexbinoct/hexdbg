//! Source-line breakpoints: what the client asked for, and what is bound where.
//!
//! A request names a document and lines. Each line is resolved through the PDB of every
//! loaded module that owns the document (`ppdb::resolve_line`), and through the launched
//! program's PDB before its module has loaded, so the answer to `setBreakpoints` is
//! `verified` with the line it will actually stop on rather than "pending" — a client
//! that sets a breakpoint on a blank line learns where it went. Binding happens when the
//! module is loaded; a line no loaded module owns stays pending until one does.

use icordebug::*;
use ppdb::PortablePdb;

use crate::module::{Module, Modules};
use crate::Result;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BreakpointStatus {
    pub id: u32,
    pub verified: bool,
    /// The line the breakpoint will stop on, when known.
    pub line: Option<u32>,
    pub message: Option<String>,
}

#[derive(Debug, Clone)]
struct Requested {
    id: u32,
    line: u32,
}

#[derive(Debug, Clone)]
struct SourceSet {
    path: String,
    lines: Vec<Requested>,
}

pub struct Bound {
    pub id: u32,
    pub module: usize,
    pub method_token: u32,
    pub il_offset: u32,
    pub line: u32,
    pub raw: ComPtr<ICorDebugFunctionBreakpoint>,
}

#[derive(Default)]
pub struct Breakpoints {
    next_id: u32,
    sources: Vec<SourceSet>,
    bound: Vec<Bound>,
}

impl Breakpoints {
    /// Replace the breakpoints of one source file. Returns one status per requested line,
    /// in request order.
    pub fn set_source(
        &mut self,
        path: &str,
        lines: &[u32],
        modules: &Modules,
        program_symbols: Option<&(String, PortablePdb)>,
    ) -> Vec<BreakpointStatus> {
        // Unbind whatever this file had.
        if let Some(pos) = self.sources.iter().position(|s| ppdb::same_document(&s.path, path)) {
            let old = self.sources.remove(pos);
            let ids: Vec<u32> = old.lines.iter().map(|l| l.id).collect();
            self.bound.retain(|b| {
                if ids.contains(&b.id) {
                    let _ = com_call!(b.raw, base.Activate, 0);
                    false
                } else {
                    true
                }
            });
        }

        let requested: Vec<Requested> = lines
            .iter()
            .map(|&line| {
                self.next_id += 1;
                Requested { id: self.next_id, line }
            })
            .collect();
        let set = SourceSet { path: path.to_string(), lines: requested.clone() };

        let mut statuses: Vec<BreakpointStatus> = requested
            .iter()
            .map(|r| BreakpointStatus { id: r.id, verified: false, line: None, message: None })
            .collect();

        // Bind against every loaded module that owns the document.
        for (module_idx, doc) in modules.find_document(path) {
            let module = modules.get(module_idx).unwrap();
            for (r, status) in requested.iter().zip(statuses.iter_mut()) {
                if let Some(line) = self.bind_line(module_idx, module, doc, r) {
                    status.verified = true;
                    status.line = Some(line);
                }
            }
        }

        // Resolve, without binding, against the program's PDB if its module is not loaded
        // yet: the client gets the real line now and the bind happens on LoadModule.
        if let Some((program_path, pdb)) = program_symbols {
            if modules.iter().all(|(_, m)| !ppdb::same_document(&m.path, program_path)) {
                if let Some(doc) = pdb.find_document(path) {
                    for (r, status) in requested.iter().zip(statuses.iter_mut()) {
                        if status.verified {
                            continue;
                        }
                        if let Some(hit) = pdb.resolve_line(doc, r.line).first() {
                            status.verified = true;
                            status.line = Some(hit.line);
                        }
                    }
                }
            }
        }

        for status in &mut statuses {
            if !status.verified {
                status.message = Some(if modules.find_document(path).is_empty() {
                    "No symbols have been loaded for this document yet.".to_string()
                } else {
                    "No executable code is associated with this line.".to_string()
                });
            }
        }

        self.sources.push(set);
        statuses
    }

    /// A module just loaded: bind every pending line it owns. Returns the statuses that
    /// changed, for `breakpoint` events.
    pub fn bind_module(&mut self, module_idx: usize, module: &Module) -> Vec<BreakpointStatus> {
        let Some(pdb) = &module.pdb else { return Vec::new() };
        let mut changed = Vec::new();
        let sources = self.sources.clone();
        for set in &sources {
            let Some(doc) = pdb.find_document(&set.path) else { continue };
            for r in &set.lines {
                if self.bound.iter().any(|b| b.id == r.id && b.module == module_idx) {
                    continue;
                }
                if let Some(line) = self.bind_line(module_idx, module, doc, r) {
                    changed.push(BreakpointStatus { id: r.id, verified: true, line: Some(line), message: None });
                }
            }
        }
        changed
    }

    fn bind_line(&mut self, module_idx: usize, module: &Module, doc: usize, r: &Requested) -> Option<u32> {
        let pdb = module.pdb.as_ref()?;
        let hits = pdb.resolve_line(doc, r.line);
        let mut bound_line = None;
        for hit in hits {
            match self.create(module, module_idx, r.id, hit.method_token, hit.il_offset, hit.line) {
                Ok(()) => bound_line = Some(hit.line),
                Err(e) => eprintln!("hexdbg: breakpoint {} at {}:{} did not bind: {e}", r.id, module.name, hit.line),
            }
        }
        bound_line
    }

    fn create(&mut self, module: &Module, module_idx: usize, id: u32, method_token: u32, il_offset: u32, line: u32) -> Result<()> {
        let function = module.function(method_token)?;
        let code = com_get!(function, GetILCode => ICorDebugCode)?;
        let raw = com_get!(code, CreateBreakpoint => ICorDebugFunctionBreakpoint, il_offset)?;
        com_call!(raw, base.Activate, 1)?;
        self.bound.push(Bound { id, module: module_idx, method_token, il_offset, line, raw });
        Ok(())
    }

    /// Which bound breakpoint a `Breakpoint` callback is about. Matched on the function
    /// token and IL offset rather than COM identity, which is what the callback carries
    /// reliably.
    pub fn hit(&self, bp: &ComPtr<ICorDebugBreakpoint>, modules: &Modules) -> Option<&Bound> {
        let fbp = bp.cast::<ICorDebugFunctionBreakpoint>().ok()?;
        let function = com_get!(fbp, GetFunction => ICorDebugFunction).ok()?;
        let mut offset = 0u32;
        com_call!(fbp, GetOffset, &mut offset).ok()?;
        let (module_idx, _, token) = modules.for_function(&function).ok()?;
        self.bound.iter().find(|b| b.module == module_idx && b.method_token == token && b.il_offset == offset)
    }

    pub fn bound(&self) -> &[Bound] {
        &self.bound
    }
}

/// Is this breakpoint object the given function breakpoint (by function and offset)?
pub fn same_breakpoint(a: &ComPtr<ICorDebugBreakpoint>, b: &ComPtr<ICorDebugFunctionBreakpoint>) -> bool {
    let Ok(fa) = a.cast::<ICorDebugFunctionBreakpoint>() else { return false };
    let (Ok(func_a), Ok(func_b)) = (com_get!(fa, GetFunction => ICorDebugFunction), com_get!(b, GetFunction => ICorDebugFunction)) else {
        return false;
    };
    let (mut oa, mut ob, mut ta, mut tb) = (0u32, 0u32, 0u32, 0u32);
    if com_call!(fa, GetOffset, &mut oa).is_err() || com_call!(b, GetOffset, &mut ob).is_err() {
        return false;
    }
    if com_call!(func_a, GetToken, &mut ta).is_err() || com_call!(func_b, GetToken, &mut tb).is_err() {
        return false;
    }
    oa == ob && ta == tb && func_a.same_object(&func_b)
}

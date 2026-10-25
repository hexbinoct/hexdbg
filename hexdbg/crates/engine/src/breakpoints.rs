//! Breakpoints: what the client asked for, and what is bound where.
//!
//! A source-line request names a document and lines. Each line is resolved through the
//! PDB of every loaded module that owns the document (`ppdb::resolve_line`), and through
//! the launched program's PDB before its module has loaded, so the answer to
//! `setBreakpoints` is `verified` with the line it will actually stop on rather than
//! "pending" — a client that sets a breakpoint on a blank line learns where it went.
//! Binding happens when the module is loaded; a line no loaded module owns stays pending
//! until one does.
//!
//! A function request names a method, `[Module!]Ns.Type.Method[(params)]`, and is read
//! the way netcoredbg reads it: the dotted segments must be the *trailing* segments of the
//! method's `Ns.Type.Method`, so `Method` matches it in every type, `Type.Method` in every
//! namespace, and a parameter list, when given, must match the signature's types spelled
//! the C# way. Names need metadata, so nothing binds before a module loads; each module
//! with symbols is searched as it loads, and the breakpoint goes on the method's first
//! visible sequence point, the line a stop there reports. One request can bind to several
//! methods (overloads, or a name found in several types), all under one id.
//!
//! Whether a hit stops is decided by the session's stop path from the breakpoint's
//! [`Gate`]: the condition first, then the hit condition (`hitcount.rs`) against a count
//! only condition-passing hits advance, and then, for a logpoint, the message written in
//! place of the stop (`logpoint.rs`). A `setBreakpoints` that replaces a line's breakpoint
//! replaces its count too; a function breakpoint keeps its id across a re-set but starts
//! its count again.

use icordebug::*;
use ppdb::{PortablePdb, SequencePoint};

use crate::hitcount::HitCondition;
use crate::module::{Module, Modules};
use crate::types::{canonical_keyword, method_param_types, strip_arity};
use crate::{Error, Result};

/// A source-line breakpoint as the client asked for it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LineBreakpoint {
    pub line: u32,
    /// An inline breakpoint's column (1-based): the statement starting there, in whatever
    /// method holds it (`PortablePdb::resolve_column`). `None`: the line's rule.
    pub column: Option<u32>,
    pub condition: Option<String>,
    pub hit_condition: Option<String>,
    /// A logpoint: written at the hit, in place of a stop.
    pub log_message: Option<String>,
}

/// A function breakpoint as the client named it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FunctionBreakpoint {
    pub name: String,
    pub condition: Option<String>,
    pub hit_condition: Option<String>,
}

/// An instruction breakpoint as the client asked for it (DAP `setInstructionBreakpoints`):
/// an address in a method's jitted code, its `instructionReference` plus `offset`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstructionBreakpoint {
    pub address: u64,
    pub condition: Option<String>,
    pub hit_condition: Option<String>,
}

/// What an instruction breakpoint's address resolved to: the method's native code, the
/// instruction's native offset in it, and the method's name for the status.
pub(crate) struct NativeSite {
    pub code: ComPtr<ICorDebugCode>,
    pub offset: u32,
    pub method: String,
}

/// An instruction breakpoint set, bound or refused.
struct InstructionSet {
    id: u32,
    address: u64,
    condition: Option<String>,
    hit: HitGate,
    hits: u64,
    raw: Option<ComPtr<ICorDebugFunctionBreakpoint>>,
    /// Why it is not bound, or what it is bound in.
    message: String,
}

/// A hit condition as set: parsed, absent, or refused with the reason the breakpoint
/// carries in its message. A refused one never gates silently: the stop path stops on
/// it and says so again, as it does for a condition that failed to evaluate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HitGate {
    None,
    Some(HitCondition),
    Invalid { text: String, error: String },
}

impl HitGate {
    fn parse(text: Option<&str>) -> HitGate {
        match text {
            None => HitGate::None,
            Some(t) => match HitCondition::parse(t) {
                Ok(c) => HitGate::Some(c),
                Err(e) => HitGate::Invalid { text: t.to_string(), error: e.to_string() },
            },
        }
    }

    /// The message a breakpoint status carries for a refused hit condition.
    pub(crate) fn message(&self) -> Option<String> {
        match self {
            HitGate::Invalid { text, error } => Some(format!("The hit condition '{text}' could not be read: {error}")),
            _ => None,
        }
    }
}

/// What the stop path asks of a breakpoint id at a hit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gate {
    pub condition: Option<String>,
    pub hit: HitGate,
    pub log_message: Option<String>,
    /// The agent surface's trace (`agent.rs`): a hit collects a row in place of a stop.
    pub trace: bool,
}

/// A position a source breakpoint can bind to: the span of the sequence point the
/// engine's own line resolution picks, columns 1-based as the PDB records them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BreakpointLocation {
    pub line: u32,
    pub column: u32,
    pub end_line: u32,
    pub end_column: u32,
}

/// netcoredbg's rule for a breakpoint the debugger will not stop at, applied when it
/// binds: with just-my-code on, a method the debugger attributes take out of user code
/// (`DebuggerStepThrough`, `DebuggerNonUserCode` or `DebuggerHidden` on the method, the
/// first two on its type), and with the setting off a `[DebuggerHidden]` method still,
/// since hidden code is hidden from breakpoints too. Such a breakpoint is left unbound
/// rather than created and silently never hit.
///
/// Read from the metadata, which is what `apply_jmc` set the runtime's status from, and
/// not from `ICorDebugFunction2::GetJMCStatus`: on attach that answered false for an
/// already-running `Main` once in three runs, and the breakpoint was declined as
/// attributed code. netcoredbg's own comment on the query says it is unreliable on a
/// process that is not synchronised and treats a failure as user code.
fn skipped_by_jmc(module: &Module, method_token: u32, just_my_code: bool) -> bool {
    const STEP_THROUGH: &str = "System.Diagnostics.DebuggerStepThroughAttribute";
    const NON_USER: &str = "System.Diagnostics.DebuggerNonUserCodeAttribute";
    const HIDDEN: &str = "System.Diagnostics.DebuggerHiddenAttribute";
    let meta = &module.metadata;
    let has = |token: u32, names: &[&str]| names.iter().any(|n| meta.custom_attribute(token, n).is_some());
    if !just_my_code {
        return has(method_token, &[HIDDEN]);
    }
    if has(method_token, &[STEP_THROUGH, NON_USER, HIDDEN]) {
        return true;
    }
    meta.method_props(method_token).map(|p| has(p.class, &[STEP_THROUGH, NON_USER])).unwrap_or(false)
}

/// A function breakpoint's name, parsed: `[Module!]Ns.Type.Method[(params)]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionName {
    /// The module file name (or full path) before a `!`, when given.
    pub module: Option<String>,
    /// The dotted segments, the method's name last.
    pub segments: Vec<String>,
    /// The parameter types as the name spelled them, whitespace removed and well-known
    /// full names folded to their C# keyword (`System.Int32` is `int`). `None` when the
    /// name gave no list at all; `Some(vec![])` for `Method()`.
    pub params: Option<Vec<String>>,
}

impl FunctionName {
    pub fn parse(name: &str) -> Result<Self> {
        let text = name.trim();
        if text.is_empty() {
            return Err(Error::Message("a function breakpoint needs a name".into()));
        }
        let (module, rest) = match text.split_once('!') {
            Some((m, r)) => (Some(m.trim().to_string()).filter(|m| !m.is_empty()), r.trim()),
            None => (None, text),
        };
        let (path, params) = match rest.find('(') {
            Some(open) => {
                let Some(close) = rest.rfind(')') else {
                    return Err(Error::Message(format!("'{name}': the parameter list is not closed")));
                };
                if close < open || close + 1 != rest.len() {
                    return Err(Error::Message(format!("'{name}': the parameter list is not at the end of the name")));
                }
                let inner = &rest[open + 1..close];
                let list: Vec<String> = split_top_level(inner, ',')
                    .into_iter()
                    .map(|p| p.chars().filter(|c| !c.is_whitespace()).collect::<String>())
                    .filter(|p| !p.is_empty())
                    .map(|p| canonical_keyword(&p).map(str::to_string).unwrap_or(p))
                    .collect();
                (&rest[..open], Some(list))
            }
            None => (rest, None),
        };
        let segments: Vec<String> = split_top_level(path, '.').into_iter().map(|s| s.trim().to_string()).collect();
        if segments.is_empty() || segments.iter().any(|s| s.is_empty()) {
            return Err(Error::Message(format!("'{name}' is not a method name")));
        }
        Ok(Self { module, segments, params })
    }

    /// netcoredbg's rule: the request's segments are the trailing segments of the
    /// method's full name, `Ns.Outer.Inner.Method` split on `.`, with generic arity
    /// suffixes ignored. Parameters, when the name listed them, match the signature's
    /// types as C# spells them, whitespace aside.
    pub fn matches(&self, full_type_name: &str, method: &str, param_types: &[String]) -> bool {
        let mut full: Vec<&str> = full_type_name.split('.').map(strip_arity).collect();
        full.push(method);
        if self.segments.len() > full.len() {
            return false;
        }
        let tail = &full[full.len() - self.segments.len()..];
        if !tail.iter().zip(&self.segments).all(|(a, b)| *a == b) {
            return false;
        }
        match &self.params {
            None => true,
            Some(want) => {
                want.len() == param_types.len()
                    && want.iter().zip(param_types).all(|(w, have)| {
                        let have: String = have.chars().filter(|c| !c.is_whitespace()).collect();
                        *w == have || canonical_keyword(&have).map(|k| k == w).unwrap_or(false)
                    })
            }
        }
    }
}

/// Split on `sep` outside `<...>`, `[...]` and `(...)`, so `Dictionary<string, int>` stays one
/// parameter and `Ns.List<A.B>.Method` splits into three segments.
fn split_top_level(text: &str, sep: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut current = String::new();
    for c in text.chars() {
        match c {
            '<' | '[' | '(' => depth += 1,
            '>' | ']' | ')' => depth -= 1,
            _ => {}
        }
        if c == sep && depth == 0 {
            out.push(std::mem::take(&mut current));
        } else {
            current.push(c);
        }
    }
    if !current.is_empty() || !out.is_empty() {
        out.push(current);
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BreakpointStatus {
    pub id: u32,
    pub verified: bool,
    /// The line the breakpoint will stop on, when known.
    pub line: Option<u32>,
    /// The column of the statement an inline breakpoint bound to.
    pub column: Option<u32>,
    pub message: Option<String>,
    /// The document a line breakpoint bound to, as the PDB names it. A request may spell
    /// the file relatively (`../Program.cs`) and two documents may share a name, so the
    /// answer says which one it meant, as netcoredbg's does.
    pub source: Option<String>,
}

#[derive(Debug, Clone)]
struct Requested {
    id: u32,
    line: u32,
    column: Option<u32>,
    condition: Option<String>,
    hit: HitGate,
    log_message: Option<String>,
    /// Hits that passed the condition, so far.
    hits: u64,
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

/// A function breakpoint the client has set, with its id kept across re-sets.
#[derive(Debug, Clone)]
struct FunctionRequested {
    id: u32,
    name: String,
    parsed: Option<FunctionName>,
    /// Why the name could not be parsed, when it could not.
    error: Option<String>,
    condition: Option<String>,
    hit: HitGate,
    hits: u64,
}

pub struct FunctionBound {
    pub id: u32,
    pub module: usize,
    pub method_token: u32,
    pub il_offset: u32,
    pub line: u32,
    pub raw: ComPtr<ICorDebugFunctionBreakpoint>,
}

/// What binding one requested line in one module came to.
enum Binding {
    /// The line it binds to, and the column where it was asked for one.
    Bound(u32, Option<u32>),
    /// Resolved to code the debugger will not stop in (`skipped_by_jmc`).
    Skipped,
    None,
}

const SKIPPED_MESSAGE: &str = "The breakpoint is in code the debugger does not stop in: a method marked DebuggerHidden, DebuggerStepThrough or DebuggerNonUserCode (just my code).";

/// Ids are shared between the two kinds so `hitBreakpointIds` names one space.
#[derive(Default)]
pub struct Breakpoints {
    next_id: u32,
    sources: Vec<SourceSet>,
    /// The one line a `Request::Trace` collects at (`agent.rs`), kept apart from `sources`
    /// so the client's own breakpoints on the same file neither replace it nor are replaced
    /// by it; its ids are in the same space, and it binds and is hit like any line.
    trace: Option<SourceSet>,
    bound: Vec<Bound>,
    functions: Vec<FunctionRequested>,
    function_bound: Vec<FunctionBound>,
    instructions: Vec<InstructionSet>,
    /// The session's setting, for the skip rule; set by every `set_source`.
    just_my_code: bool,
}

impl Breakpoints {
    /// Replace the function breakpoints. Returns one status per request, in order. A
    /// name already set keeps its id and its bindings and takes the new condition and
    /// hit condition, its count starting again, as netcoredbg does; one no longer named
    /// is unbound.
    pub fn set_functions(&mut self, requests: &[FunctionBreakpoint], modules: &Modules) -> Vec<BreakpointStatus> {
        let mut kept: Vec<FunctionRequested> = Vec::with_capacity(requests.len());
        let mut fresh: Vec<usize> = Vec::new();
        for r in requests {
            let existing = self.functions.iter().position(|f| f.name == r.name && !kept.iter().any(|k| k.id == f.id));
            match existing {
                Some(pos) => {
                    let mut f = self.functions[pos].clone();
                    f.condition = r.condition.clone();
                    f.hit = HitGate::parse(r.hit_condition.as_deref());
                    f.hits = 0;
                    kept.push(f);
                }
                None => {
                    self.next_id += 1;
                    let (parsed, error) = match FunctionName::parse(&r.name) {
                        Ok(p) => (Some(p), None),
                        Err(e) => (None, Some(e.to_string())),
                    };
                    fresh.push(kept.len());
                    kept.push(FunctionRequested {
                        id: self.next_id,
                        name: r.name.clone(),
                        parsed,
                        error,
                        condition: r.condition.clone(),
                        hit: HitGate::parse(r.hit_condition.as_deref()),
                        hits: 0,
                    });
                }
            }
        }
        // Unbind what is no longer named.
        let keep_ids: Vec<u32> = kept.iter().map(|k| k.id).collect();
        self.function_bound.retain(|b| {
            if keep_ids.contains(&b.id) {
                true
            } else {
                let _ = com_call!(b.raw, base.Activate, 0);
                false
            }
        });
        self.functions = kept;
        // Bind the new ones against every loaded module with symbols.
        for &i in &fresh {
            let request = self.functions[i].clone();
            for (module_idx, module) in modules.iter() {
                self.bind_function(module_idx, module, &request);
            }
        }
        let any_symbols = modules.iter().any(|(_, m)| m.pdb.is_some());
        self.functions.iter().map(|f| self.function_status(f, any_symbols)).collect()
    }

    fn function_status(&self, f: &FunctionRequested, any_symbols: bool) -> BreakpointStatus {
        let first = self.function_bound.iter().find(|b| b.id == f.id);
        match first {
            Some(b) => BreakpointStatus { id: f.id, verified: true, line: Some(b.line), column: None, message: f.hit.message(), source: None },
            None => BreakpointStatus {
                id: f.id,
                verified: false,
                source: None,
                line: None,
                column: None,
                message: Some(match &f.error {
                    Some(e) => e.clone(),
                    None if any_symbols => format!("No function matching '{}' was found in a module with symbols.", f.name),
                    None => "The function breakpoint is pending until a module with symbols loads.".to_string(),
                }),
            },
        }
    }

    /// Bind one function request in one module: every method whose name matches gets a
    /// breakpoint on its first visible sequence point. Returns whether anything bound.
    fn bind_function(&mut self, module_idx: usize, module: &Module, request: &FunctionRequested) -> bool {
        let Some(parsed) = &request.parsed else { return false };
        let Some(pdb) = &module.pdb else { return false };
        if let Some(wanted) = &parsed.module {
            let same = ppdb::same_document(wanted, &module.path) || wanted.eq_ignore_ascii_case(&module.name);
            if !same {
                return false;
            }
        }
        let meta = &module.metadata;
        let mut bound_any = false;
        for td in meta.enum_type_defs().unwrap_or_default() {
            let Ok(type_name) = meta.type_def_full_name(td) else { continue };
            // Cheap pre-check on the method name alone before decoding any signature.
            let method_name = parsed.segments.last().unwrap();
            for md in meta.enum_methods(td).unwrap_or_default() {
                let Ok(props) = meta.method_props(md) else { continue };
                if props.name != *method_name {
                    continue;
                }
                let type_generics = meta.generic_param_names(td).unwrap_or_default();
                let method_generics = meta.generic_param_names(md).unwrap_or_default();
                let params = method_param_types(meta, &props.signature, &type_generics, &method_generics);
                if !parsed.matches(&type_name, &props.name, &params) {
                    continue;
                }
                if self.function_bound.iter().any(|b| b.id == request.id && b.module == module_idx && b.method_token == md) {
                    bound_any = true;
                    continue;
                }
                let Some(point) = pdb.sequence_points(md).iter().find(|p| !p.hidden) else { continue };
                if skipped_by_jmc(module, md, self.just_my_code) {
                    continue;
                }
                match self.create_function(module, module_idx, request.id, md, point.il_offset, point.start_line) {
                    Ok(()) => bound_any = true,
                    Err(e) => eprintln!("hexdbg: function breakpoint {} on {type_name}.{} did not bind: {e}", request.id, props.name),
                }
            }
        }
        bound_any
    }

    fn create_function(&mut self, module: &Module, module_idx: usize, id: u32, method_token: u32, il_offset: u32, line: u32) -> Result<()> {
        let function = module.function(method_token)?;
        let code = com_get!(function, GetILCode => ICorDebugCode)?;
        let raw = com_get!(code, CreateBreakpoint => ICorDebugFunctionBreakpoint, il_offset)?;
        com_call!(raw, base.Activate, 1)?;
        self.function_bound.push(FunctionBound { id, module: module_idx, method_token, il_offset, line, raw });
        Ok(())
    }

    /// Replace the instruction breakpoints. An address already set keeps its id and its
    /// binding and takes the new condition and hit condition, its count starting again; one
    /// no longer asked for is deactivated. A new address is bound through `resolve` -- the
    /// code of a method the stop can name, at an instruction's first byte -- with
    /// `ICorDebugCode::CreateBreakpoint` on the method's native code, whose offset is then
    /// a native offset (`CordbCode::CreateBreakpoint`: "if this is a native code object,
    /// units are bytes of native code"); otherwise it is answered unverified with why.
    pub(crate) fn set_instructions(&mut self, requests: &[InstructionBreakpoint], mut resolve: impl FnMut(u64) -> std::result::Result<NativeSite, String>) -> Vec<BreakpointStatus> {
        let mut kept: Vec<InstructionSet> = Vec::with_capacity(requests.len());
        let mut old = std::mem::take(&mut self.instructions);
        for r in requests {
            let set = match old.iter().position(|o| o.address == r.address && o.raw.is_some()) {
                Some(pos) => {
                    let mut o = old.remove(pos);
                    o.condition = r.condition.clone();
                    o.hit = HitGate::parse(r.hit_condition.as_deref());
                    o.hits = 0;
                    o
                }
                None => {
                    self.next_id += 1;
                    let (raw, message) = match resolve(r.address) {
                        Ok(site) => match com_get!(site.code, CreateBreakpoint => ICorDebugFunctionBreakpoint, site.offset) {
                            Ok(raw) => (Some(raw), format!("{}+0x{:x}", site.method, site.offset)),
                            Err(e) => (None, format!("The runtime refused a breakpoint at 0x{:x} ({}+0x{:x}): {e}", r.address, site.method, site.offset)),
                        },
                        Err(why) => (None, why),
                    };
                    InstructionSet { id: self.next_id, address: r.address, condition: r.condition.clone(), hit: HitGate::parse(r.hit_condition.as_deref()), hits: 0, raw, message }
                }
            };
            kept.push(set);
        }
        for o in old {
            if let Some(raw) = o.raw {
                let _ = com_call!(raw, base.Activate, 0);
            }
        }
        self.instructions = kept;
        self.instructions
            .iter()
            .map(|i| BreakpointStatus {
                id: i.id,
                verified: i.raw.is_some(),
                line: None,
                column: None,
                message: if i.raw.is_some() { i.hit.message().or_else(|| Some(i.message.clone())) } else { Some(i.message.clone()) },
                source: None,
            })
            .collect()
    }

    /// Whether every id is an instruction breakpoint's: the stop is then DAP's
    /// `instruction breakpoint`.
    pub fn all_instructions(&self, ids: &[u32]) -> bool {
        !ids.is_empty() && ids.iter().all(|id| self.instructions.iter().any(|i| i.id == *id))
    }

    /// What gates a stop at a breakpoint id, line or function; `None` for an id this
    /// session no longer owns.
    pub fn gate_of(&self, id: u32) -> Option<Gate> {
        if let Some(r) = self.sources.iter().flat_map(|s| s.lines.iter()).find(|r| r.id == id) {
            return Some(Gate { condition: r.condition.clone(), hit: r.hit.clone(), log_message: r.log_message.clone(), trace: false });
        }
        if let Some(i) = self.instructions.iter().find(|i| i.id == id) {
            return Some(Gate { condition: i.condition.clone(), hit: i.hit.clone(), log_message: None, trace: false });
        }
        if let Some(r) = self.trace.iter().flat_map(|s| s.lines.iter()).find(|r| r.id == id) {
            return Some(Gate { condition: r.condition.clone(), hit: HitGate::None, log_message: None, trace: true });
        }
        self.functions.iter().find(|f| f.id == id).map(|f| Gate { condition: f.condition.clone(), hit: f.hit.clone(), log_message: None, trace: false })
    }

    /// Count one hit of a breakpoint id that passed its condition; returns the count,
    /// from 1, that its hit condition is tested against.
    pub fn count_hit(&mut self, id: u32) -> u64 {
        if let Some(r) = self.sources.iter_mut().chain(self.trace.iter_mut()).flat_map(|s| s.lines.iter_mut()).find(|r| r.id == id) {
            r.hits += 1;
            return r.hits;
        }
        if let Some(i) = self.instructions.iter_mut().find(|i| i.id == id) {
            i.hits += 1;
            return i.hits;
        }
        match self.functions.iter_mut().find(|f| f.id == id) {
            Some(f) => {
                f.hits += 1;
                f.hits
            }
            None => 0,
        }
    }

    /// Every breakpoint id, line or function, bound at the function and offset a
    /// `Breakpoint` callback carries. Matched on the token and IL offset rather than COM
    /// identity, which is what the callback carries reliably; a line breakpoint on a
    /// method's first line and a function breakpoint on the method share an offset and
    /// are both reported.
    ///
    /// An instruction breakpoint is matched by COM identity instead -- the callback hands
    /// back the object `CreateBreakpoint` made -- because its offset is a native offset,
    /// which may equal some IL offset of the same method by chance.
    pub fn hit_ids(&self, bp: &ComPtr<ICorDebugBreakpoint>, modules: &Modules) -> Vec<u32> {
        let native: Vec<u32> = self.instructions.iter().filter(|i| i.raw.as_ref().is_some_and(|raw| raw.same_object(bp))).map(|i| i.id).collect();
        if !native.is_empty() {
            return native;
        }
        let Ok(fbp) = bp.cast::<ICorDebugFunctionBreakpoint>() else { return Vec::new() };
        let Ok(function) = com_get!(fbp, GetFunction => ICorDebugFunction) else { return Vec::new() };
        let mut offset = 0u32;
        if com_call!(fbp, GetOffset, &mut offset).is_err() {
            return Vec::new();
        }
        let Ok((module_idx, _, token)) = modules.for_function(&function) else { return Vec::new() };
        let mut ids: Vec<u32> = self.bound.iter().filter(|b| b.module == module_idx && b.method_token == token && b.il_offset == offset).map(|b| b.id).collect();
        for b in &self.function_bound {
            if b.module == module_idx && b.method_token == token && b.il_offset == offset && !ids.contains(&b.id) {
                ids.push(b.id);
            }
        }
        ids
    }

    /// Every ICorDebug breakpoint this session created, taken out, for a detach that must
    /// leave nothing of ours in the process.
    /// A `restart`: everything bound in the old process is gone with it; what the client
    /// asked for stays, to bind as the new process's modules load, its hit counts from zero.
    /// Instruction breakpoints and a trace named code of the old process only, and go too.
    pub fn forget_process(&mut self) {
        self.bound.clear();
        self.function_bound.clear();
        self.instructions.clear();
        self.trace = None;
        for set in &mut self.sources {
            for r in &mut set.lines {
                r.hits = 0;
            }
        }
        for f in &mut self.functions {
            f.hits = 0;
        }
    }

    pub fn take_all(&mut self) -> Vec<ComPtr<ICorDebugFunctionBreakpoint>> {
        let mut out: Vec<ComPtr<ICorDebugFunctionBreakpoint>> = self.bound.drain(..).map(|b| b.raw).collect();
        out.extend(self.function_bound.drain(..).map(|b| b.raw));
        out.extend(self.instructions.drain(..).filter_map(|i| i.raw));
        out
    }

    /// The line a bound breakpoint id stops on, for a `breakpoint` event about it.
    pub fn line_of(&self, id: u32) -> Option<u32> {
        self.bound.iter().find(|b| b.id == id).map(|b| b.line).or_else(|| self.function_bound.iter().find(|b| b.id == id).map(|b| b.line))
    }
    /// Replace the breakpoints of one source file. Returns one status per requested line,
    /// in request order.
    pub fn set_source(
        &mut self,
        path: &str,
        requests: &[LineBreakpoint],
        modules: &Modules,
        program_symbols: Option<&(String, PortablePdb)>,
        just_my_code: bool,
    ) -> Vec<BreakpointStatus> {
        self.just_my_code = just_my_code;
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

        let requested: Vec<Requested> = requests
            .iter()
            .map(|r| {
                self.next_id += 1;
                Requested {
                    id: self.next_id,
                    line: r.line,
                    column: r.column,
                    condition: r.condition.clone(),
                    hit: HitGate::parse(r.hit_condition.as_deref()),
                    log_message: r.log_message.clone(),
                    hits: 0,
                }
            })
            .collect();
        let statuses = self.bind_requests(path, &requested, modules, program_symbols);
        self.sources.push(SourceSet { path: path.to_string(), lines: requested });
        statuses
    }

    /// Set the agent surface's trace line (`agent.rs`), replacing the last one: bound, and
    /// answered, exactly as a line breakpoint is, with a condition and no hit condition.
    pub fn set_trace(&mut self, path: &str, line: u32, condition: Option<String>, modules: &Modules, program_symbols: Option<&(String, PortablePdb)>, just_my_code: bool) -> BreakpointStatus {
        self.clear_trace();
        self.just_my_code = just_my_code;
        self.next_id += 1;
        let requested = vec![Requested { id: self.next_id, line, column: None, condition, hit: HitGate::None, log_message: None, hits: 0 }];
        let status = self.bind_requests(path, &requested, modules, program_symbols).remove(0);
        self.trace = Some(SourceSet { path: path.to_string(), lines: requested });
        status
    }

    /// Unbind the trace line, if there is one.
    pub fn clear_trace(&mut self) {
        let Some(old) = self.trace.take() else { return };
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

    /// Bind requested lines of one document in every loaded module that owns it, and answer
    /// each against the program's PDB before its module has loaded.
    fn bind_requests(&mut self, path: &str, requested: &[Requested], modules: &Modules, program_symbols: Option<&(String, PortablePdb)>) -> Vec<BreakpointStatus> {
        let mut statuses: Vec<BreakpointStatus> = requested
            .iter()
            .map(|r| BreakpointStatus { id: r.id, verified: false, line: None, column: None, message: None, source: None })
            .collect();

        // Bind against every loaded module that owns the document.
        let mut skipped: Vec<u32> = Vec::new();
        for (module_idx, doc) in modules.find_document(path) {
            let module = modules.get(module_idx).unwrap();
            let document = module.pdb.as_ref().map(|pdb| pdb.documents()[doc].name.clone());
            for (r, status) in requested.iter().zip(statuses.iter_mut()) {
                match self.bind_line(module_idx, module, doc, r) {
                    Binding::Bound(line, column) => {
                        status.verified = true;
                        status.line = Some(line);
                        status.column = column;
                        status.source = document.clone();
                    }
                    Binding::Skipped => skipped.push(r.id),
                    Binding::None => {}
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
                        let at_column = r.column.and_then(|c| pdb.resolve_column(doc, r.line, c).first().map(|(_, p)| (p.start_line, p.start_column as u32)));
                        if let Some((line, column)) = at_column {
                            status.verified = true;
                            status.line = Some(line);
                            status.column = Some(column);
                            status.source = Some(pdb.documents()[doc].name.clone());
                        } else if let Some(hit) = pdb.resolve_line(doc, r.line).first() {
                            status.verified = true;
                            status.line = Some(hit.line);
                            status.source = Some(pdb.documents()[doc].name.clone());
                        }
                    }
                }
            }
        }

        for (status, r) in statuses.iter_mut().zip(requested) {
            if !status.verified {
                status.message = Some(if skipped.contains(&status.id) {
                    SKIPPED_MESSAGE.to_string()
                } else if modules.find_document(path).is_empty() {
                    "No symbols have been loaded for this document yet.".to_string()
                } else {
                    "No executable code is associated with this line.".to_string()
                });
            } else {
                // Bound, but a hit condition that could not be read: said now, on the
                // breakpoint, and again at the stop it will take instead of gating.
                status.message = r.hit.message();
            }
        }

        statuses
    }

    /// Where a breakpoint set on any line of `line..=end_line` in `path` would bind: one
    /// location per (line, method) the engine's own resolution picks, deduplicated and
    /// in source order. Answered from the loaded modules that own the document and,
    /// before the program's module has loaded, from its PDB, as `set_source` resolves.
    /// A single line with no code answers the line it would move down to; a range keeps
    /// only what starts inside it.
    pub fn locations(path: &str, line: u32, end_line: Option<u32>, modules: &Modules, program_symbols: Option<&(String, PortablePdb)>) -> Vec<BreakpointLocation> {
        let last = end_line.unwrap_or(line).max(line);
        let mut out: Vec<BreakpointLocation> = Vec::new();
        let mut collect = |pdb: &PortablePdb, doc: usize| {
            // The requested line itself (it may have no code and move down) and every
            // line in the range that has some; not every line of a range a client may
            // have made the whole document.
            let mut lines = pdb.lines_with_code(doc, line, last);
            if lines.first() != Some(&line) {
                lines.insert(0, line);
            }
            for l in lines {
                for hit in pdb.resolve_line(doc, l) {
                    let Some(point) = pdb.sequence_points(hit.method_token).iter().find(|p| p.il_offset == hit.il_offset && !p.hidden) else { continue };
                    if end_line.is_some() && point.start_line > last {
                        continue;
                    }
                    let location = location_of(point);
                    if !out.contains(&location) {
                        out.push(location);
                    }
                }
                // Every other statement starting on the line, in whatever method holds it --
                // a lambda's body, a `for` header's parts: where an inline breakpoint
                // (`LineBreakpoint::column`) can go, and what VS Code offers one at.
                for (_, point) in pdb.statements_on_line(doc, l) {
                    if point.start_line != l {
                        continue;
                    }
                    let location = location_of(&point);
                    if !out.contains(&location) {
                        out.push(location);
                    }
                }
            }
        };
        for (module_idx, doc) in modules.find_document(path) {
            if let Some(pdb) = modules.get(module_idx).and_then(|m| m.pdb.as_ref()) {
                collect(pdb, doc);
            }
        }
        if let Some((program_path, pdb)) = program_symbols {
            if modules.iter().all(|(_, m)| !ppdb::same_document(&m.path, program_path)) {
                if let Some(doc) = pdb.find_document(path) {
                    collect(pdb, doc);
                }
            }
        }
        out.sort_by_key(|l| (l.line, l.column, l.end_line, l.end_column));
        out
    }

    /// A module just loaded: bind every pending line it owns and every function name it
    /// has. Returns the statuses that changed, for `breakpoint` events.
    pub fn bind_module(&mut self, module_idx: usize, module: &Module) -> Vec<BreakpointStatus> {
        let Some(pdb) = &module.pdb else { return Vec::new() };
        let mut changed = Vec::new();
        let sources: Vec<SourceSet> = self.sources.iter().chain(self.trace.iter()).cloned().collect();
        for set in &sources {
            let Some(doc) = pdb.find_document(&set.path) else { continue };
            for r in &set.lines {
                if self.bound.iter().any(|b| b.id == r.id && b.module == module_idx) {
                    continue;
                }
                match self.bind_line(module_idx, module, doc, r) {
                    Binding::Bound(line, column) => changed.push(BreakpointStatus {
                        id: r.id,
                        verified: true,
                        line: Some(line),
                        column,
                        message: r.hit.message(),
                        source: Some(pdb.documents()[doc].name.clone()),
                    }),
                    // Answered verified from the PDB before the module loaded; now that
                    // the method's just-my-code status is known the answer changes.
                    Binding::Skipped => changed.push(BreakpointStatus { id: r.id, verified: false, line: None, column: None, message: Some(SKIPPED_MESSAGE.to_string()), source: None }),
                    Binding::None => {}
                }
            }
        }
        let functions = self.functions.clone();
        for request in &functions {
            let was_verified = self.function_bound.iter().any(|b| b.id == request.id);
            if self.bind_function(module_idx, module, request) && !was_verified {
                changed.push(self.function_status(request, true));
            }
        }
        changed
    }

    fn bind_line(&mut self, module_idx: usize, module: &Module, doc: usize, r: &Requested) -> Binding {
        let Some(pdb) = module.pdb.as_ref() else { return Binding::None };
        // An inline breakpoint binds to the statement at its column; the line's rule when
        // nothing on the line is there.
        let at_column: Vec<(u32, u32, u32, u32)> = r
            .column
            .map(|c| pdb.resolve_column(doc, r.line, c).into_iter().map(|(token, p)| (token, p.il_offset, p.start_line, p.start_column as u32)).collect())
            .unwrap_or_default();
        let column = at_column.first().map(|&(_, _, _, c)| c);
        let hits: Vec<(u32, u32, u32)> = if at_column.is_empty() {
            pdb.resolve_line(doc, r.line).into_iter().map(|h| (h.method_token, h.il_offset, h.line)).collect()
        } else {
            at_column.iter().map(|&(t, o, l, _)| (t, o, l)).collect()
        };
        let mut outcome = Binding::None;
        for (method_token, il_offset, line) in hits {
            if skipped_by_jmc(module, method_token, self.just_my_code) {
                if matches!(outcome, Binding::None) {
                    outcome = Binding::Skipped;
                }
                continue;
            }
            match self.create(module, module_idx, r.id, method_token, il_offset, line) {
                Ok(()) => outcome = Binding::Bound(line, column),
                Err(e) => eprintln!("hexdbg: breakpoint {} at {}:{} did not bind: {e}", r.id, module.name, line),
            }
        }
        outcome
    }

    fn create(&mut self, module: &Module, module_idx: usize, id: u32, method_token: u32, il_offset: u32, line: u32) -> Result<()> {
        let function = module.function(method_token)?;
        let code = com_get!(function, GetILCode => ICorDebugCode)?;
        let raw = com_get!(code, CreateBreakpoint => ICorDebugFunctionBreakpoint, il_offset)?;
        com_call!(raw, base.Activate, 1)?;
        self.bound.push(Bound { id, module: module_idx, method_token, il_offset, line, raw });
        Ok(())
    }

}

#[cfg(test)]
mod tests {
    use super::FunctionName;

    fn name(s: &str) -> FunctionName {
        FunctionName::parse(s).unwrap()
    }

    #[test]
    fn a_name_matches_by_trailing_segments() {
        // netcoredbg's rule, and the spellings its own test uses.
        let int = vec!["int".to_string()];
        assert!(name("funcbrackpoint1").matches("VSCodeTestFuncBreak.Program", "funcbrackpoint1", &[]));
        assert!(name("Program.funcbrackpoint3()").matches("VSCodeTestFuncBreak.Program", "funcbrackpoint3", &[]));
        assert!(name("VSCodeTestFuncBreak.Program.funcbrackpoint7").matches("VSCodeTestFuncBreak.Program", "funcbrackpoint7", &int));
        assert!(!name("Other.funcbrackpoint1").matches("VSCodeTestFuncBreak.Program", "funcbrackpoint1", &[]));
        assert!(!name("Ns.VSCodeTestFuncBreak.Program.funcbrackpoint1").matches("VSCodeTestFuncBreak.Program", "funcbrackpoint1", &[]));
        // A nested type's segments and a generic arity suffix.
        assert!(name("Inner.M").matches("Ns.Outer`1.Inner", "M", &[]));
    }

    #[test]
    fn parameters_match_the_signature_when_given() {
        let int = vec!["int".to_string()];
        let string = vec!["string".to_string()];
        assert!(name("funcbrackpoint2(int)").matches("P", "funcbrackpoint2", &int));
        assert!(name("funcbrackpoint2( System.Int32 )").matches("P", "funcbrackpoint2", &int));
        assert!(!name("funcbrackpoint2(int)").matches("P", "funcbrackpoint2", &string));
        assert!(!name("funcbrackpoint2(int)").matches("P", "funcbrackpoint2", &[]));
        assert!(name("funcbrackpoint3()").matches("P", "funcbrackpoint3", &[]));
        assert!(!name("funcbrackpoint3()").matches("P", "funcbrackpoint3", &int));
        assert!(name("M(Dictionary<string, int>, int)").matches("P", "M", &["Dictionary<string, int>".to_string(), "int".to_string()]));
        assert!(name("M(int[])").matches("P", "M", &["int[]".to_string()]));
    }

    #[test]
    fn a_module_prefix_and_bad_names_are_read() {
        let n = name("Basics.dll!Program.Main");
        assert_eq!(n.module.as_deref(), Some("Basics.dll"));
        assert_eq!(n.segments, vec!["Program", "Main"]);
        assert!(FunctionName::parse("").is_err());
        assert!(FunctionName::parse("M(int").is_err());
        assert!(FunctionName::parse("A..B").is_err());
    }
}

fn location_of(p: &SequencePoint) -> BreakpointLocation {
    BreakpointLocation { line: p.start_line, column: p.start_column as u32, end_line: p.end_line, end_column: p.end_column as u32 }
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

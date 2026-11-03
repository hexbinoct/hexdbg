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
    /// Set only on an awaiting caller ([`async_callers`]): the suspended state machine the
    /// frame was reconstructed from, read off the heap. Such a frame is not a live frame:
    /// `il_frame` is `None`, `frame` is the physical `MoveNext` frame the chain was found
    /// from (the stopped thread, for anything that needs one), `method_token` and `ip` are
    /// the awaiting `MoveNext` and its await's yield offset, and its locals are the state
    /// machine's fields.
    pub logical: Option<ComPtr<ICorDebugValue>>,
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
    walk_reusing(thread, modules, &[])
}

/// [`walk`] again after a func-eval, which neuters every frame but moves none: a frame at the
/// same depth, in the same method at the same IL offset as in `previous` (the walk before,
/// physical frames first as `walk` returns them), keeps the name and the location already
/// worked out, and only its interfaces are fresh. Describing a frame -- its instantiation's
/// names, its parameter list, the PDB's sequence points -- was ~40% of a re-walk's
/// instructions (callgrind, 2026-11-02: 46 frames re-walked after each of 50 calls).
pub fn walk_again(thread: &ComPtr<ICorDebugThread>, modules: &Modules, previous: &[&FrameInfo]) -> Result<Vec<FrameInfo>> {
    walk_reusing(thread, modules, previous)
}

fn walk_reusing(thread: &ComPtr<ICorDebugThread>, modules: &Modules, previous: &[&FrameInfo]) -> Result<Vec<FrameInfo>> {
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
            let before = previous.get(out.len()).copied().filter(|p| p.logical.is_none());
            out.push(describe_reusing(frame, modules, before));
        }
    }
    Ok(out)
}

/// The thread's top managed frame alone: what a breakpoint's condition, a logpoint's holes and
/// a trace's cells are evaluated in under `funcEval: never`, inside the callback, where nothing
/// runs in the program. Not for a stop that may make a call: a func-eval neuters every frame,
/// and `refresh_after_eval` re-walks only the threads a stop has walked (measured: a condition
/// read through a frame from here after a call found no `i`). The active frame, when it is an IL frame, is the first one
/// [`walk`] would describe (chains run from the top down), and asking for it is one call where
/// the walk enumerates every chain and frame and reads the `[Async]` callers off the heap.
/// Otherwise (a native or internal frame on top) it is the walk's first frame. Measured
/// 2026-10-25 on linux-x64 (a conditional breakpoint in a 10,000-iteration loop, ~1 ms a
/// hit): the walk took 643 us of a hit, this 608 us, of which `GetActiveFrame` alone is 597 --
/// the runtime unwinding the stack to hand over any frame, which every ICorDebug debugger pays
/// for a condition that reads a local. Describing the frame is 11 us, the condition 61-82 us.
pub fn top(thread: &ComPtr<ICorDebugThread>, modules: &Modules) -> Result<Option<FrameInfo>> {
    if let Ok(frame) = com_get!(thread, GetActiveFrame => ICorDebugFrame) {
        if frame.cast::<ICorDebugILFrame>().is_ok() {
            return Ok(Some(describe(frame, modules)));
        }
    }
    Ok(walk(thread, modules)?.into_iter().next())
}

fn describe(frame: ComPtr<ICorDebugFrame>, modules: &Modules) -> FrameInfo {
    describe_reusing(frame, modules, None)
}

fn describe_reusing(frame: ComPtr<ICorDebugFrame>, modules: &Modules, before: Option<&FrameInfo>) -> FrameInfo {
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
        logical: None,
    };
    let Some(function) = function else { return info };
    let Ok((module_idx, module, token)) = modules.for_function(&function) else {
        info.name = "<unknown module>".into();
        return info;
    };
    info.module = Some(module_idx);
    info.method_token = token;
    if let Some(b) = before.filter(|b| b.module == Some(module_idx) && b.method_token == token && b.ip == ip && b.mapping == mapping) {
        info.name = b.name.clone();
        info.user_code = b.user_code;
        info.source_path = b.source_path.clone();
        info.document = b.document;
        info.line = b.line;
        info.column = b.column;
        info.end_line = b.end_line;
        info.end_column = b.end_column;
        return info;
    }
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
            logical: None,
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
    match &frame.logical {
        // An awaiting caller: nothing of it is on a stack, everything it keeps across the
        // await is a field of its state machine.
        Some(machine) => {
            let pdb = frame.module.and_then(|m| modules.get(m)).and_then(|m| m.pdb.as_ref());
            out.extend(lift_closures(state_machine_locals(machine, pdb, frame.method_token, frame.ip, modules)?, modules));
        }
        None => out.extend(program_locals(frame, modules)?),
    }
    Ok(out)
}

/// The user's names in a state machine: `this`, the hoisted parameters, then the hoisted
/// locals in scope at `ip` of its `MoveNext`. Roslyn names a hoisted local `<name>5__N` (N
/// its slot, scoped by the PDB's hoisted local scopes), a hoisted parameter by the
/// parameter's own name, the user's `this` `<>4__this`, and everything else `<>...` (state,
/// builder, awaiters), which is hidden. Without a PDB every hoisted local is listed.
fn state_machine_locals(
    machine: &ComPtr<ICorDebugValue>,
    pdb: Option<&ppdb::PortablePdb>,
    move_next: u32,
    ip: u32,
    modules: &Modules,
) -> Result<Vec<(String, ComPtr<ICorDebugValue>)>> {
    let mut out = Vec::new();
    let mut user_this = None;
    let mut hoisted = Vec::new();
    for (name, value) in crate::values::instance_fields(machine, modules)? {
        if name == "<>4__this" {
            user_this = Some(value);
        } else if let Some(rest) = name.strip_prefix('<') {
            if let Some((local, slot)) = rest.split_once(">5__") {
                if let Ok(slot) = slot.parse::<u32>() {
                    if pdb.is_none_or(|pdb| pdb.hoisted_local_in_scope(move_next, slot, ip)) {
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
    let is_state_machine = !is_static && module.pdb.as_ref().is_some_and(|p| p.kickoff_method(frame.method_token).is_some());
    if is_state_machine {
        if let Ok(machine) = com_get!(il, GetArgument => ICorDebugValue, 0) {
            out.extend(state_machine_locals(&machine, module.pdb.as_ref(), frame.method_token, frame.ip, modules)?);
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

// ---------------------------------------------------------------- async causality

/// How many awaiting callers one stack lists at most: a guard against a chain this walk
/// misreads, not a limit any program reaches.
const MAX_ASYNC_CALLERS: usize = 256;

/// How deep [`awaiting_machine`] looks through wrappers (a delegate, a continuation
/// object, a list of them, a combinator's promise) for the state machine they resume.
const MAX_WRAPPING: usize = 8;

/// The awaiting callers of the async methods on a physical stack: the logical call stack
/// Visual Studio shows below the physical one once a continuation has resumed on a pool
/// thread, where the method that awaited is nowhere on the stack.
///
/// Read off the heap, nothing run in the program (valid in every func-eval mode). From
/// each `MoveNext` frame of a state machine, top to bottom: the state machine's builder
/// holds its task (`<>t__builder.m_task`, in .NET Core the `AsyncStateMachineBox` itself);
/// the task's `m_continuationObject` is who awaits it -- another box, whose `StateMachine`
/// field is the awaiting method's state machine, or a wrapper around one
/// ([`awaiting_machine`]). Each awaiting state machine becomes a frame named for its
/// kickoff method, at the statement of the await it is suspended on ([`logical_frame`]).
/// The chain ends where a continuation is not a state machine (a blocking `GetResult`
/// waiting on `async Main`'s task, a `ContinueWith`), where a task has no continuation yet
/// or has completed, or where it would revisit a task. A task awaited by several
/// continuations is followed through the first registered.
pub fn async_callers(physical: &[FrameInfo], modules: &Modules) -> Vec<FrameInfo> {
    let mut out = Vec::new();
    let mut seen_tasks = std::collections::HashSet::new();
    for frame in physical {
        let (Some(il), Some(module)) = (&frame.il_frame, frame.module.and_then(|m| modules.get(m))) else { continue };
        if !module.pdb.as_ref().is_some_and(|p| p.kickoff_method(frame.method_token).is_some()) {
            continue;
        }
        let Ok(mut machine) = com_get!(il, GetArgument => ICorDebugValue, 0) else { continue };
        while out.len() < MAX_ASYNC_CALLERS {
            let continuation = match task_of(&machine, modules) {
                Some(task) => {
                    let Some(address) = object_address(&task) else { break };
                    if !seen_tasks.insert(address) {
                        break;
                    }
                    crate::values::member(&task, "m_continuationObject", modules, None).ok()
                }
                // An async iterator has no task: its consumer awaits the iterator itself, as
                // an `IValueTaskSource`, and the continuation is in its promise.
                None => {
                    let Some(state) = iterator_continuation(&machine, modules) else { break };
                    let Some(address) = object_address(&machine) else { break };
                    if !seen_tasks.insert(address) {
                        break;
                    }
                    Some(state)
                }
            };
            let Some(next) = continuation.and_then(|c| awaiting_machine(&c, modules, 0)) else { break };
            let Some(caller) = logical_frame(&next, &frame.frame, modules) else { break };
            out.push(caller);
            machine = next;
        }
    }
    out
}

/// The task a state machine's builder completes: `m_task` of `AsyncTaskMethodBuilder`,
/// `AsyncTaskMethodBuilder<T>` and `AsyncValueTaskMethodBuilder[<T>]` alike ("Debugger
/// depends on the exact name of this field", CoreLib). `None` before the method first
/// yielded (the builder has made no task yet) and for a builder without one.
fn task_of(machine: &ComPtr<ICorDebugValue>, modules: &Modules) -> Option<ComPtr<ICorDebugValue>> {
    let builder = crate::values::member(machine, "<>t__builder", modules, None).ok()?;
    let task = crate::values::member(&builder, "m_task", modules, None).ok()?;
    (!crate::values::is_null_reference(&task) && is_task(&task, modules)).then_some(task)
}

/// Who awaits an async iterator: the consumer's `await` of `MoveNextAsync()` hands the
/// iterator (an `IValueTaskSource<bool>`) its state-machine box, which
/// `ManualResetValueTaskSourceCore<bool>.OnCompleted` keeps as `_continuationState` in the
/// iterator's `<>v__promiseOfValueOrEnd` until the next `MoveNextAsync` resets it. `None`
/// for any other state machine and while nothing awaits it.
fn iterator_continuation(machine: &ComPtr<ICorDebugValue>, modules: &Modules) -> Option<ComPtr<ICorDebugValue>> {
    let promise = crate::values::member(machine, "<>v__promiseOfValueOrEnd", modules, None).ok()?;
    let state = crate::values::member(&promise, "_continuationState", modules, None).ok()?;
    (!crate::values::is_null_reference(&state)).then_some(state)
}

fn object_address(v: &ComPtr<ICorDebugValue>) -> Option<u64> {
    let peeled = crate::values::peel(v).ok()?;
    if peeled.is_null {
        return None;
    }
    let mut address = 0u64;
    com_call!(peeled.value, GetAddress, &mut address).ok()?;
    (address != 0).then_some(address)
}

/// The full names of a value's type and its bases, most derived first; empty for a null.
fn type_names(v: &ComPtr<ICorDebugValue>, modules: &Modules) -> Vec<String> {
    let Ok(peeled) = crate::values::peel(v) else { return Vec::new() };
    if peeled.is_null {
        return Vec::new();
    }
    let Ok(hierarchy) = crate::values::hierarchy(&peeled.ty, modules) else { return Vec::new() };
    hierarchy.iter().filter_map(|(_, _, m, td)| modules.get(*m)?.metadata.type_def_full_name(*td).ok()).collect()
}

fn is_task(v: &ComPtr<ICorDebugValue>, modules: &Modules) -> bool {
    type_names(v, modules).iter().any(|n| n == "System.Threading.Tasks.Task")
}

/// The state machine a task's continuation object resumes, looking through what CoreLib
/// wraps one in (the shapes `Task.m_continuationObject` documents): an
/// `IAsyncStateMachineBox` (its `StateMachine`); an `Action` (its target: the box, for
/// `box.MoveNextAction` handed to an awaiter that is not a task's); an
/// `AwaitTaskContinuation` under a captured `SynchronizationContext` or `TaskScheduler`
/// (`m_action`); a `ContinuationWrapper` (`_continuation`); a `List<object>` of several
/// (the first that leads to one); and a combinator's promise that is itself a task
/// (`Task.WhenAll`'s), followed to whoever awaits it. Anything else -- a `ContinueWith`,
/// a blocking wait, the completion sentinel -- ends the chain.
fn awaiting_machine(v: &ComPtr<ICorDebugValue>, modules: &Modules, depth: usize) -> Option<ComPtr<ICorDebugValue>> {
    use crate::values::member;
    if depth > MAX_WRAPPING {
        return None;
    }
    let names = type_names(v, modules);
    let first = names.first()?;
    let field = |name: &str| member(v, name, modules, None).ok();
    if names.iter().any(|n| n.contains("StateMachineBox")) {
        return field("StateMachine");
    }
    if names.iter().any(|n| n == "System.Delegate") {
        return awaiting_machine(&field("_target")?, modules, depth + 1);
    }
    if names.iter().any(|n| n == "System.Threading.Tasks.AwaitTaskContinuation") {
        return awaiting_machine(&field("m_action")?, modules, depth + 1);
    }
    if first.ends_with("AsyncMethodBuilderCore.ContinuationWrapper") {
        return awaiting_machine(&field("_continuation")?, modules, depth + 1);
    }
    if first == "System.Collections.Generic.List`1" {
        let items = field("_items")?;
        let size = crate::values::read_generic(&field("_size")?).ok().map(|b| crate::values::le_u64(&b) as u32)?;
        return (0..size).find_map(|i| crate::values::array_element(&items, i, modules).ok().and_then(|e| awaiting_machine(&e, modules, depth + 1)));
    }
    if names.iter().any(|n| n == "System.Threading.Tasks.Task") {
        return awaiting_machine(&field("m_continuationObject")?, modules, depth + 1);
    }
    None
}

/// An awaiting state machine as a frame ([`FrameInfo::logical`]): named `[Async] ` and its
/// kickoff method, at the statement of the await it is suspended on. `<>1__state` is the
/// index of that await among the PDB's `AsyncMethodSteppingInformation` entries (Roslyn
/// numbers the awaits from 0 in the order it lowers them and records their yield points in
/// the order it emits them, which is the same order; measured, `engine/tests/async_stack.rs`,
/// including awaits in a `try` and its `finally`), and the line is the statement its yield
/// offset belongs to.
fn logical_frame(machine: &ComPtr<ICorDebugValue>, physical: &ComPtr<ICorDebugFrame>, modules: &Modules) -> Option<FrameInfo> {
    let peeled = crate::values::peel(machine).ok()?;
    if peeled.is_null {
        return None;
    }
    let class = com_get!(peeled.ty, GetClass => ICorDebugClass).ok()?;
    let (module_idx, module) = modules.for_raw(&com_get!(class, GetModule => ICorDebugModule).ok()?).ok()?;
    let mut td = 0u32;
    com_call!(class, GetToken, &mut td).ok()?;
    let methods = module.metadata.enum_methods(td).ok()?;
    let pdb = module.pdb.as_ref();
    // MoveNext is the method the PDB pairs with a kickoff method; without a PDB, the one
    // so named, and the kickoff method is the one whose `[AsyncStateMachine]` names this type.
    let (move_next, kickoff) = match pdb.and_then(|p| methods.iter().find_map(|&m| Some((m, p.kickoff_method(m)?)))) {
        Some(found) => found,
        None => {
            let move_next = *methods.iter().find(|&&m| module.metadata.method_props(m).is_ok_and(|p| p.name == "MoveNext"))?;
            (move_next, kickoff_by_attribute(module, td)?)
        }
    };
    let instantiation: Vec<String> = crate::types::type_parameters(&peeled.ty)
        .unwrap_or_default()
        .iter()
        .map(|t| type_name(t, modules).unwrap_or_else(|_| "?".into()))
        .collect();
    let name = method_display_name(&module.metadata, kickoff, &instantiation).unwrap_or_else(|_| format!("<method 0x{kickoff:08x}>"));
    let state = crate::values::member(machine, "<>1__state", modules, None)
        .ok()
        .and_then(|v| crate::values::read_generic(&v).ok())
        .and_then(|b| Some(i32::from_le_bytes(b.get(..4)?.try_into().ok()?)));
    let yield_offset = pdb
        .zip(state.and_then(|s| u32::try_from(s).ok()))
        .and_then(|(p, s)| Some(p.async_info(move_next)?.awaits.get(s as usize)?.yield_offset));
    let mut info = FrameInfo {
        frame: physical.clone(),
        il_frame: None,
        function: module.function(move_next).ok(),
        module: Some(module_idx),
        method_token: move_next,
        ip: yield_offset.unwrap_or(0),
        mapping: 0,
        name: format!("[Async] {name}"),
        source_path: None,
        document: None,
        line: 0,
        column: 0,
        end_line: 0,
        end_column: 0,
        user_code: pdb.is_some_and(|p| p.has_user_code(move_next)),
        pseudo: Vec::new(),
        scope: None,
        logical: Some(machine.clone()),
    };
    if let Some((pdb, sp)) = pdb.zip(yield_offset).and_then(|(p, offset)| Some((p, p.location(move_next, offset)?))) {
        info.source_path = pdb.documents().get(sp.document).map(|d| d.name.clone());
        info.document = Some(sp.document);
        info.line = sp.start_line;
        info.column = sp.start_column as u32;
        info.end_line = sp.end_line;
        info.end_column = sp.end_column as u32;
    }
    Some(info)
}

/// The method whose `[AsyncStateMachine(typeof(T))]` names the state machine type `td`,
/// for a module with no PDB: the attribute's argument is the type's serialized name,
/// `Ns.Outer+<Method>d__N`, and the method is declared in the enclosing type.
fn kickoff_by_attribute(module: &crate::module::Module, td: u32) -> Option<u32> {
    let meta = &module.metadata;
    let nested = format!("+{}", meta.type_def_props(td).ok()?.name);
    let outer = meta.enclosing_type(td)?;
    meta.enum_methods(outer).ok()?.into_iter().find(|&m| {
        meta.custom_attribute(m, "System.Runtime.CompilerServices.AsyncStateMachineAttribute")
            .is_some_and(|blob| String::from_utf8_lossy(&blob).contains(&nested))
    })
}

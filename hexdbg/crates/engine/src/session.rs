//! The controller: one thread that owns the ICorDebug process and is the sole caller of
//! `Continue`, `Stop` and the steppers (`DESIGN.md` §3). Callbacks reach it as `Event`s,
//! the protocol layer as `Request`s, both on one channel, so every ICorDebug call between
//! two `Continue`s happens here in a known order.
//!
//! The session is a state machine whose `Stopped` state owns every stop-scoped handle —
//! frames, values, the thread that stopped — and whose `Running` state cannot hold one
//! (`DESIGN.md` §4). Resuming consumes `Stopped`, which drops the lot.

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::Path;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};

use icordebug::callback::{inside_callback, Event, EventKind};
use icordebug::shim::DbgShim;
use icordebug::*;
use ppdb::PortablePdb;

use crate::breakpoints::{same_breakpoint, BreakpointStatus, Breakpoints};
use crate::eval;
use crate::frames::{self, FrameInfo};
use crate::launch::{self, Attached, LaunchConfig, OutputChunk};
use crate::module::{Module, Modules};
use crate::values::{self, Node, Source, ValueTable, Variable};
use crate::{Error, Result};

// ------------------------------------------------------------------ public types

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopReason {
    Entry,
    Breakpoint(Vec<u32>),
    Step,
    Pause,
    Exception { description: String },
}

#[derive(Debug, Clone)]
pub enum DebugEvent {
    Stopped { reason: StopReason, thread_id: u32 },
    Continued { thread_id: u32 },
    Exited { code: i32 },
    Terminated,
    Output(OutputChunk),
    ThreadStarted(u32),
    ThreadExited(u32),
    Breakpoint(BreakpointStatus),
    Module { name: String, path: String, symbols: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepKind {
    Over,
    Into,
    Out,
}

#[derive(Debug, Clone)]
pub enum Request {
    Launch(LaunchConfig),
    SetBreakpoints { path: String, lines: Vec<u32> },
    ConfigurationDone,
    Threads,
    StackTrace { thread_id: u32, start: usize, levels: usize },
    Scopes { frame_id: u32 },
    Variables { reference: u32, start: usize, count: Option<usize> },
    Evaluate { expression: String, frame_id: Option<u32> },
    SetVariable { reference: u32, name: String, value: String },
    SetExpression { expression: String, value: String, frame_id: Option<u32> },
    Continue,
    Step { kind: StepKind, thread_id: u32 },
    Pause,
    Disconnect { terminate: bool },
}

#[derive(Debug, Clone)]
pub struct StackFrame {
    pub id: u32,
    pub name: String,
    pub source: Option<String>,
    pub line: u32,
    pub column: u32,
    pub end_line: u32,
    pub end_column: u32,
}

#[derive(Debug, Clone)]
pub struct Scope {
    pub name: String,
    pub reference: u32,
    pub expensive: bool,
    pub named: u32,
}

#[derive(Debug, Clone)]
pub struct ThreadSummary {
    pub id: u32,
    pub name: String,
}

#[derive(Debug, Clone)]
pub enum Reply {
    Done,
    Breakpoints(Vec<BreakpointStatus>),
    Threads(Vec<ThreadSummary>),
    StackTrace { frames: Vec<StackFrame>, total: usize },
    Scopes(Vec<Scope>),
    Variables(Vec<Variable>),
    Evaluate(Variable),
}

enum Msg {
    Event(Event),
    Request(Request, Sender<Result<Reply>>),
    Output(OutputChunk),
}

/// The handle the protocol layer holds: send requests. Events arrive on the receiver
/// `start` hands back alongside it.
pub struct Engine {
    tx: Sender<Msg>,
}

impl Engine {
    /// Load dbgshim and start the controller thread.
    pub fn start() -> Result<(Self, Receiver<DebugEvent>)> {
        let shim_path = icordebug::shim::locate().ok_or_else(|| {
            Error::Message(
                "dbgshim not found. Set HEXDBG_DBGSHIM, put it beside hexdbg, or restore NuGet package \
                 Microsoft.Diagnostics.DbgShim.<rid> (it stopped shipping in the shared runtime after .NET 6)"
                    .into(),
            )
        })?;
        let shim = DbgShim::load(&shim_path).map_err(|e| Error::Message(format!("loading {}: {e}", shim_path.display())))?;
        let (tx, rx) = channel::<Msg>();
        let (etx, erx) = channel::<DebugEvent>();
        let controller_tx = tx.clone();
        std::thread::Builder::new()
            .name("hexdbg-controller".into())
            .spawn(move || Controller::new(shim, rx, controller_tx, etx).run())
            .map_err(Error::Io)?;
        Ok((Self { tx }, erx))
    }

    pub fn request(&self, request: Request) -> Result<Reply> {
        let (rtx, rrx) = channel();
        self.tx.send(Msg::Request(request, rtx)).map_err(|_| Error::State("the engine has stopped".into()))?;
        rrx.recv().map_err(|_| Error::State("the engine dropped the request".into()))?
    }
}

// ------------------------------------------------------------------ state

/// Durable state: valid across `Continue`.
struct Process {
    attached: Attached,
    cfg: LaunchConfig,
    modules: Modules,
    threads: Vec<(u32, ComPtr<ICorDebugThread>)>,
    entry_breakpoint: Option<ComPtr<ICorDebugFunctionBreakpoint>>,
    entry_pending: bool,
    /// The `CreateProcess` controller, held until `configurationDone` so nothing runs
    /// before the client has finished setting up.
    held: Option<ComPtr<ICorDebugController>>,
    steppers: Vec<ComPtr<ICorDebugStepper>>,
    terminating: bool,
}

/// Stop-scoped state: everything here dies on resume.
struct Stopped {
    process: Process,
    thread: ComPtr<ICorDebugThread>,
    thread_id: u32,
    controller: ComPtr<ICorDebugController>,
    reason: StopReason,
    generation: u32,
    /// Frames walked so far, any thread; `frame_id` indexes this.
    frames: Vec<(u32, FrameInfo)>,
    walked: HashMap<u32, Vec<usize>>,
    values: ValueTable,
}

impl Stopped {
    fn frame_id(&self, index: usize) -> u32 {
        ((self.generation & 0x7FF) << 20) | (index as u32 + 1)
    }

    fn frame_index(&self, id: u32) -> Option<usize> {
        if id >> 20 != self.generation & 0x7FF {
            return None;
        }
        let idx = (id & 0xF_FFFF) as usize;
        if idx == 0 || idx > self.frames.len() {
            None
        } else {
            Some(idx - 1)
        }
    }

    fn walk(&mut self, thread_id: u32) -> Result<Vec<usize>> {
        if let Some(idx) = self.walked.get(&thread_id) {
            return Ok(idx.clone());
        }
        let thread = self
            .process
            .threads
            .iter()
            .find(|(id, _)| *id == thread_id)
            .map(|(_, t)| t.clone())
            .or_else(|| (thread_id == self.thread_id).then(|| self.thread.clone()))
            .ok_or_else(|| Error::State(format!("no thread with id {thread_id}")))?;
        let infos = frames::walk(&thread, &self.process.modules)?;
        let mut indices = Vec::with_capacity(infos.len());
        for info in infos {
            indices.push(self.frames.len());
            self.frames.push((thread_id, info));
        }
        self.walked.insert(thread_id, indices.clone());
        Ok(indices)
    }

    /// Fetch a value along its path, fresh: nothing cached from an earlier read.
    fn resolve(&mut self, source: &Source) -> Result<ComPtr<ICorDebugValue>> {
        match source {
            Source::Local { frame, name } => {
                let info = &self.frames[*frame].1;
                frames::locals(info, &self.process.modules)?
                    .into_iter()
                    .find(|(n, _)| n == name)
                    .map(|(_, v)| v)
                    .ok_or_else(|| Error::Message(format!("no local named '{name}'")))
            }
            Source::Expression { frame, expression } => eval::evaluate(expression, &self.frames[*frame].1, &self.process.modules),
            Source::Member { parent, name } => {
                let raw_frame = self.frames[parent.frame()].1.frame.clone();
                let value = self.resolve(parent)?;
                values::member(&value, name, &self.process.modules, Some(&raw_frame))
            }
            Source::Element { parent, indices } => {
                let value = self.resolve(parent)?;
                if indices.len() == 1 {
                    values::array_element(&value, indices[0], &self.process.modules)
                } else {
                    values::array_element_at(&value, indices, &self.process.modules)
                }
            }
        }
    }

    /// Assign `text` to a value: a literal is written as such; anything else is evaluated
    /// as an expression in the target's frame and copied.
    fn assign(&mut self, source: &Source, target: &ComPtr<ICorDebugValue>, text: &str) -> Result<()> {
        if values::is_literal(text) {
            return values::assign(target, text, &self.process.modules);
        }
        let rhs = match self.resolve(&Source::Expression { frame: source.frame(), expression: text.to_string() }) {
            Ok(v) => v,
            Err(Error::Synthetic { value, .. }) => return values::assign(target, &value, &self.process.modules),
            Err(Error::Unsupported(_)) | Err(Error::Message(_)) => {
                return Err(Error::Message(format!("'{text}' is neither a literal nor an expression the Phase 1 evaluator resolves (identifiers, fields, array elements)")));
            }
            Err(e) => return Err(e),
        };
        values::assign_from(target, &rhs, &self.process.modules)
    }

    /// The path to a named child of a node, for a `setVariable`.
    fn child_source(&mut self, reference: u32, name: &str) -> Result<Source> {
        match self.values.get(reference) {
            None => Err(Error::State("unknown or stale variablesReference".into())),
            Some(Node::Locals { frame }) => Ok(Source::Local { frame: *frame, name: name.to_string() }),
            Some(Node::Object { source, .. }) | Some(Node::Statics { source, .. }) => Ok(Source::Member { parent: Box::new(source.clone()), name: name.to_string() }),
            Some(Node::Array { source }) => {
                let inner = name.trim().strip_prefix('[').and_then(|s| s.strip_suffix(']')).ok_or_else(|| Error::Message(format!("'{name}' is not an array element name like [0]")))?;
                let indices: Option<Vec<u32>> = inner.split(',').map(|s| s.trim().parse().ok()).collect();
                let indices = indices.ok_or_else(|| Error::Message(format!("'{name}' is not an array element name like [0]")))?;
                Ok(Source::Element { parent: Box::new(source.clone()), indices })
            }
        }
    }

    /// Consume the stop: every frame and value handle goes with it.
    fn resume(self) -> (Process, ComPtr<ICorDebugController>) {
        let Stopped { process, controller, frames, values, .. } = self;
        drop(frames);
        drop(values);
        (process, controller)
    }
}

enum State {
    Idle,
    Running(Process),
    Stopped(Stopped),
    Exited,
    /// Only while a transition is in progress; never observed by a request.
    Transition,
}

struct Controller {
    shim: DbgShim,
    msgs: Receiver<Msg>,
    tx: Sender<Msg>,
    events: Sender<DebugEvent>,
    state: State,
    config_done: bool,
    generation: u32,
    breakpoints: Breakpoints,
    program_symbols: Option<(String, PortablePdb)>,
    launch_cfg: Option<LaunchConfig>,
}

impl Controller {
    fn new(shim: DbgShim, msgs: Receiver<Msg>, tx: Sender<Msg>, events: Sender<DebugEvent>) -> Self {
        Self {
            shim,
            msgs,
            tx,
            events,
            state: State::Idle,
            config_done: false,
            generation: 0,
            breakpoints: Breakpoints::default(),
            program_symbols: None,
            launch_cfg: None,
        }
    }

    fn run(mut self) {
        while let Ok(msg) = self.msgs.recv() {
            self.dispatch(msg);
        }
    }

    fn dispatch(&mut self, msg: Msg) {
        match msg {
            Msg::Event(ev) => self.handle_event(ev),
            Msg::Request(req, reply) => {
                let r = self.handle_request(req);
                let _ = reply.send(r);
            }
            Msg::Output(chunk) => {
                let _ = self.events.send(DebugEvent::Output(chunk));
            }
        }
    }

    fn emit(&self, ev: DebugEvent) {
        let _ = self.events.send(ev);
    }

    // -------------------------------------------------------------- continue

    /// The only place `Continue` is called. Refuses on a callback thread, which is the
    /// failure mode of `NEXT.md` hard-won fact 1.
    fn continue_on(&self, controller: &ComPtr<ICorDebugController>) -> Result<()> {
        guard_not_in_callback()?;
        com_call!(controller, Continue, 0)?;
        Ok(())
    }

    fn continue_event(&self, controller: Option<ComPtr<ICorDebugController>>) {
        if let Some(c) = controller {
            if let Err(e) = self.continue_on(&c) {
                eprintln!("hexdbg: continue failed: {e}");
            }
        }
    }

    // -------------------------------------------------------------- events

    fn handle_event(&mut self, ev: Event) {
        let Event { controller, kind } = ev;
        if let EventKind::ExitProcess { process } = &kind {
            self.on_exit(process);
            return;
        }
        let state = std::mem::replace(&mut self.state, State::Transition);
        let mut process = match state {
            State::Running(p) => p,
            other => {
                // An event with no running process: nothing to do with it but let the
                // runtime go on. `DebuggerError` on an Idle session is the only real case.
                self.state = other;
                self.continue_event(controller);
                return;
            }
        };

        let stop = self.bookkeeping(&mut process, &kind);
        match stop {
            Ok(Some((thread, reason))) => {
                let Some(controller) = controller else {
                    self.state = State::Running(process);
                    return;
                };
                for s in process.steppers.drain(..) {
                    let _ = com_call!(s, Deactivate);
                }
                let mut thread_id = 0u32;
                let _ = com_call!(thread, GetID, &mut thread_id);
                self.generation += 1;
                let stopped = Stopped {
                    process,
                    thread,
                    thread_id,
                    controller,
                    reason: reason.clone(),
                    generation: self.generation,
                    frames: Vec::new(),
                    walked: HashMap::new(),
                    values: ValueTable::new(self.generation),
                };
                self.state = State::Stopped(stopped);
                self.emit(DebugEvent::Stopped { reason, thread_id });
            }
            Ok(None) => {
                let hold = matches!(kind, EventKind::CreateProcess { .. }) && !self.config_done;
                if hold {
                    process.held = controller;
                    self.state = State::Running(process);
                } else {
                    self.state = State::Running(process);
                    self.continue_event(controller);
                }
            }
            Err(e) => {
                eprintln!("hexdbg: event handling failed: {e}");
                self.state = State::Running(process);
                self.continue_event(controller);
            }
        }
    }

    /// Update durable state for an event; `Some` means the process should stay stopped
    /// with that thread and reason.
    fn bookkeeping(&mut self, process: &mut Process, kind: &EventKind) -> Result<Option<(ComPtr<ICorDebugThread>, StopReason)>> {
        match kind {
            EventKind::CreateThread { thread, .. } => {
                let mut id = 0u32;
                com_call!(thread, GetID, &mut id)?;
                process.threads.push((id, thread.clone()));
                self.emit(DebugEvent::ThreadStarted(id));
            }
            EventKind::ExitThread { thread, .. } => {
                let mut id = 0u32;
                let _ = com_call!(thread, GetID, &mut id);
                process.threads.retain(|(tid, _)| *tid != id);
                self.emit(DebugEvent::ThreadExited(id));
            }
            EventKind::LoadModule { module, .. } => self.on_load_module(process, module)?,
            EventKind::UnloadModule { module, .. } => process.modules.remove(module),
            EventKind::Breakpoint { thread, breakpoint, .. } => {
                if let Some(entry) = &process.entry_breakpoint {
                    if same_breakpoint(breakpoint, entry) {
                        let _ = com_call!(entry, base.Activate, 0);
                        process.entry_breakpoint = None;
                        return Ok(Some((thread.clone(), StopReason::Entry)));
                    }
                }
                if let Some(b) = self.breakpoints.hit(breakpoint, &process.modules) {
                    return Ok(Some((thread.clone(), StopReason::Breakpoint(vec![b.id]))));
                }
                // A breakpoint we no longer own (replaced by a later setBreakpoints).
            }
            EventKind::StepComplete { thread, .. } => {
                return Ok(Some((thread.clone(), StopReason::Step)));
            }
            EventKind::Break { thread, .. } => {
                return Ok(Some((thread.clone(), StopReason::Pause)));
            }
            EventKind::Exception { thread, unhandled: true, .. } => {
                return Ok(Some((thread.clone(), StopReason::Exception { description: exception_description(thread, &process.modules) })));
            }
            EventKind::Exception2 { thread, event_type, .. } if *event_type == DEBUG_EXCEPTION_UNHANDLED => {
                return Ok(Some((thread.clone(), StopReason::Exception { description: exception_description(thread, &process.modules) })));
            }
            EventKind::LogMessage { message, .. } => {
                self.emit(DebugEvent::Output(OutputChunk { stderr: false, text: format!("{message}\n") }));
            }
            EventKind::DebuggerError { hr, code, .. } => {
                self.emit(DebugEvent::Output(OutputChunk { stderr: true, text: format!("hexdbg: debugger error 0x{:08x} (code {code})\n", *hr as u32) }));
            }
            _ => {}
        }
        Ok(None)
    }

    fn on_load_module(&mut self, process: &mut Process, raw: &ComPtr<ICorDebugModule>) -> Result<()> {
        let path = crate::metadata::module_name(raw)?;
        let is_program = launch::same_file(Path::new(&path), &process.cfg.program);
        let symbols = if is_program { self.program_symbols.take().map(|(_, p)| p) } else { None };
        let module = Module::load(raw.clone(), symbols)?;
        module.apply_jmc(process.cfg.just_my_code);
        self.emit(DebugEvent::Module { name: module.name.clone(), path: module.path.clone(), symbols: module.pdb.is_some() });
        let idx = process.modules.add(module);
        let module = process.modules.get(idx).unwrap();
        for status in self.breakpoints.bind_module(idx, module) {
            self.emit(DebugEvent::Breakpoint(status));
        }
        if is_program && process.entry_pending {
            process.entry_pending = false;
            match entry_location(module) {
                Ok((token, il)) => {
                    let function = module.function(token)?;
                    let code = com_get!(function, GetILCode => ICorDebugCode)?;
                    let bp = com_get!(code, CreateBreakpoint => ICorDebugFunctionBreakpoint, il)?;
                    com_call!(bp, base.Activate, 1)?;
                    process.entry_breakpoint = Some(bp);
                }
                Err(e) => eprintln!("hexdbg: stopAtEntry: no entry point in {}: {e}", module.name),
            }
        }
        Ok(())
    }

    fn on_exit(&mut self, process: &ComPtr<ICorDebugProcess>) {
        let code = exit_code(process);
        self.state = State::Exited;
        self.emit(DebugEvent::Exited { code });
        self.emit(DebugEvent::Terminated);
    }

    // -------------------------------------------------------------- requests

    fn handle_request(&mut self, req: Request) -> Result<Reply> {
        match req {
            Request::Launch(cfg) => self.launch(cfg),
            Request::SetBreakpoints { path, lines } => {
                let empty = Modules::default();
                let modules = match &self.state {
                    State::Running(p) => &p.modules,
                    State::Stopped(s) => &s.process.modules,
                    _ => &empty,
                };
                let statuses = self.breakpoints.set_source(&path, &lines, modules, self.program_symbols.as_ref());
                Ok(Reply::Breakpoints(statuses))
            }
            Request::ConfigurationDone => {
                self.config_done = true;
                if let State::Running(p) = &mut self.state {
                    if let Some(held) = p.held.take() {
                        self.continue_on(&held)?;
                    }
                }
                Ok(Reply::Done)
            }
            Request::Threads => {
                let threads = match &self.state {
                    State::Running(p) => &p.threads,
                    State::Stopped(s) => &s.process.threads,
                    _ => return Ok(Reply::Threads(Vec::new())),
                };
                Ok(Reply::Threads(threads.iter().map(|(id, _)| ThreadSummary { id: *id, name: format!("Thread #{id}") }).collect()))
            }
            Request::StackTrace { thread_id, start, levels } => {
                let s = self.stopped_mut()?;
                let indices = s.walk(thread_id)?;
                let total = indices.len();
                let end = if levels == 0 { total } else { (start + levels).min(total) };
                let frames = indices[start.min(total)..end]
                    .iter()
                    .map(|&i| {
                        let info = &s.frames[i].1;
                        StackFrame {
                            id: s.frame_id(i),
                            name: info.name.clone(),
                            source: info.source_path.clone(),
                            line: info.line,
                            column: info.column,
                            end_line: info.end_line,
                            end_column: info.end_column,
                        }
                    })
                    .collect();
                Ok(Reply::StackTrace { frames, total })
            }
            Request::Scopes { frame_id } => {
                let s = self.stopped_mut()?;
                let idx = s.frame_index(frame_id).ok_or_else(|| Error::State("unknown or stale frameId".into()))?;
                let count = frames::locals(&s.frames[idx].1, &s.process.modules).map(|l| l.len()).unwrap_or(0) as u32;
                let reference = s.values.add(Node::Locals { frame: idx });
                Ok(Reply::Scopes(vec![Scope { name: "Locals".into(), reference, expensive: false, named: count }]))
            }
            Request::Variables { reference, start, count } => {
                let s = self.stopped_mut()?;
                let vars = match s.values.get(reference) {
                    None => return Err(Error::State("unknown or stale variablesReference".into())),
                    Some(Node::Locals { frame }) => {
                        let frame = *frame;
                        let locals = frames::locals(&s.frames[frame].1, &s.process.modules)?;
                        let raw_frame = s.frames[frame].1.frame.clone();
                        let mut out = Vec::with_capacity(locals.len());
                        for (name, v) in locals {
                            let source = Source::Local { frame, name: name.clone() };
                            out.push(values::variable(name, &v, source, &s.process.modules, &mut s.values, Some(&raw_frame)));
                        }
                        out
                    }
                    Some(node) => {
                        // Clone the node out so the table can be borrowed mutably while
                        // children are registered, and fetch its value fresh.
                        let node = node.clone();
                        let source = match &node {
                            Node::Object { source, .. } | Node::Array { source } | Node::Statics { source, .. } => source.clone(),
                            Node::Locals { .. } => unreachable!(),
                        };
                        let resolved = s.resolve(&source)?;
                        values::children(&node, &resolved, &s.process.modules, &mut s.values, start, count)?
                    }
                };
                Ok(Reply::Variables(vars))
            }
            Request::Evaluate { expression, frame_id } => {
                let s = self.stopped_mut()?;
                let idx = match frame_id {
                    Some(id) => s.frame_index(id).ok_or_else(|| Error::State("unknown or stale frameId".into()))?,
                    None => {
                        let tid = s.thread_id;
                        *s.walk(tid)?.first().ok_or_else(|| Error::State("no frame to evaluate in".into()))?
                    }
                };
                match eval::evaluate(&expression, &s.frames[idx].1, &s.process.modules) {
                    Ok(value) => {
                        let raw_frame = s.frames[idx].1.frame.clone();
                        let source = Source::Expression { frame: idx, expression: expression.clone() };
                        let v = values::variable(expression, &value, source, &s.process.modules, &mut s.values, Some(&raw_frame));
                        Ok(Reply::Evaluate(v))
                    }
                    Err(Error::Synthetic { value, type_name }) => Ok(Reply::Evaluate(Variable {
                        name: expression,
                        value,
                        type_name,
                        reference: 0,
                        named: None,
                        indexed: None,
                    })),
                    Err(e) => Err(e),
                }
            }
            Request::SetVariable { reference, name, value } => {
                let s = self.stopped_mut()?;
                let source = s.child_source(reference, &name)?;
                let target = s.resolve(&source)?;
                s.assign(&source, &target, &value)?;
                // Re-fetched, so the response is what a fresh read shows, not the handle
                // the write went through.
                let fresh = s.resolve(&source)?;
                let raw_frame = s.frames[source.frame()].1.frame.clone();
                Ok(Reply::Evaluate(values::variable(name, &fresh, source, &s.process.modules, &mut s.values, Some(&raw_frame))))
            }
            Request::SetExpression { expression, value, frame_id } => {
                let s = self.stopped_mut()?;
                let idx = match frame_id {
                    Some(id) => s.frame_index(id).ok_or_else(|| Error::State("unknown or stale frameId".into()))?,
                    None => {
                        let tid = s.thread_id;
                        *s.walk(tid)?.first().ok_or_else(|| Error::State("no frame to evaluate in".into()))?
                    }
                };
                let source = Source::Expression { frame: idx, expression: expression.clone() };
                let target = match s.resolve(&source) {
                    Ok(v) => v,
                    Err(Error::Synthetic { .. }) => return Err(Error::Message(format!("'{expression}' is not assignable"))),
                    Err(e) => return Err(e),
                };
                s.assign(&source, &target, &value)?;
                let fresh = s.resolve(&source)?;
                let raw_frame = s.frames[idx].1.frame.clone();
                Ok(Reply::Evaluate(values::variable(expression, &fresh, source, &s.process.modules, &mut s.values, Some(&raw_frame))))
            }
            Request::Continue => {
                let s = self.take_stopped()?;
                let thread_id = s.thread_id;
                let (process, controller) = s.resume();
                self.state = State::Running(process);
                self.continue_on(&controller)?;
                self.emit(DebugEvent::Continued { thread_id });
                Ok(Reply::Done)
            }
            Request::Step { kind, thread_id } => self.step(kind, thread_id),
            Request::Pause => {
                let state = std::mem::replace(&mut self.state, State::Transition);
                let State::Running(process) = state else {
                    self.state = state;
                    return Err(Error::State("the program is not running".into()));
                };
                let raw = process.attached.process.clone();
                if let Err(e) = com_call!(raw, base.Stop, 0) {
                    self.state = State::Running(process);
                    return Err(e.into());
                }
                let (thread_id, thread) = process.threads.first().cloned().ok_or_else(|| Error::State("no managed thread to report".into()))?;
                let controller = raw.cast::<ICorDebugController>()?;
                self.generation += 1;
                self.state = State::Stopped(Stopped {
                    process,
                    thread,
                    thread_id,
                    controller,
                    reason: StopReason::Pause,
                    generation: self.generation,
                    frames: Vec::new(),
                    walked: HashMap::new(),
                    values: ValueTable::new(self.generation),
                });
                self.emit(DebugEvent::Stopped { reason: StopReason::Pause, thread_id });
                Ok(Reply::Done)
            }
            Request::Disconnect { terminate } => {
                self.disconnect(terminate);
                Ok(Reply::Done)
            }
        }
    }

    fn stopped_mut(&mut self) -> Result<&mut Stopped> {
        match &mut self.state {
            State::Stopped(s) => Ok(s),
            State::Running(_) => Err(Error::State("the program is running; this request needs it stopped".into())),
            State::Idle => Err(Error::State("no program has been launched".into())),
            State::Exited => Err(Error::State("the program has exited".into())),
            State::Transition => Err(Error::State("the session is changing state".into())),
        }
    }

    fn take_stopped(&mut self) -> Result<Stopped> {
        match std::mem::replace(&mut self.state, State::Transition) {
            State::Stopped(s) => Ok(s),
            other => {
                let msg = match &other {
                    State::Running(_) => "the program is already running",
                    State::Idle => "no program has been launched",
                    State::Exited => "the program has exited",
                    _ => "the session is changing state",
                };
                self.state = other;
                Err(Error::State(msg.into()))
            }
        }
    }

    fn launch(&mut self, cfg: LaunchConfig) -> Result<Reply> {
        if !matches!(self.state, State::Idle) {
            return Err(Error::State("a program is already being debugged".into()));
        }
        // The program's symbols, read now so breakpoints set before its module loads can
        // be answered with the line they will bind to.
        match ppdb::find_for_assembly(&cfg.program) {
            Ok((_, pdb)) => self.program_symbols = Some((cfg.program.to_string_lossy().into_owned(), pdb)),
            Err(e) => eprintln!("hexdbg: no symbols for {}: {e}", cfg.program.display()),
        }
        let tx = self.tx.clone();
        let sink: icordebug::callback::EventSink = Box::new(move |e| {
            let _ = tx.send(Msg::Event(e));
        });
        let (otx, orx) = channel::<OutputChunk>();
        let forward = self.tx.clone();
        std::thread::Builder::new()
            .name("hexdbg-output".into())
            .spawn(move || {
                for chunk in orx {
                    if forward.send(Msg::Output(chunk)).is_err() {
                        break;
                    }
                }
            })
            .map_err(Error::Io)?;
        let attached = launch::launch(&self.shim, &cfg, sink, otx)?;
        self.launch_cfg = Some(cfg.clone());
        self.state = State::Running(Process {
            attached,
            entry_pending: cfg.stop_at_entry,
            cfg,
            modules: Modules::default(),
            threads: Vec::new(),
            entry_breakpoint: None,
            held: None,
            steppers: Vec::new(),
            terminating: false,
        });
        Ok(Reply::Done)
    }

    fn step(&mut self, kind: StepKind, thread_id: u32) -> Result<Reply> {
        let mut s = self.take_stopped()?;
        let result = (|| -> Result<ComPtr<ICorDebugStepper>> {
            let thread = if thread_id == s.thread_id || thread_id == 0 {
                s.thread.clone()
            } else {
                s.process.threads.iter().find(|(id, _)| *id == thread_id).map(|(_, t)| t.clone()).ok_or_else(|| Error::State(format!("no thread {thread_id}")))?
            };
            let stepper = com_get!(thread, CreateStepper => ICorDebugStepper)?;
            com_call!(stepper, SetInterceptMask, INTERCEPT_NONE)?;
            com_call!(stepper, SetUnmappedStopMask, STOP_NONE)?;
            if let Ok(s2) = stepper.cast::<ICorDebugStepper2>() {
                let _ = com_call!(s2, SetJMC, i32::from(s.process.cfg.just_my_code));
            }
            match kind {
                StepKind::Out => com_call!(stepper, StepOut)?,
                StepKind::Over | StepKind::Into => {
                    let step_in = i32::from(kind == StepKind::Into);
                    let tid = if thread_id == 0 { s.thread_id } else { thread_id };
                    let top = s.walk(tid)?.first().copied();
                    let range = top.and_then(|i| statement_range(&s.frames[i].1, &s.process.modules));
                    match range {
                        Some((start, end)) => {
                            let r = COR_DEBUG_STEP_RANGE { startOffset: start, endOffset: end };
                            com_call!(stepper, StepRange, step_in, &r, 1)?;
                        }
                        None => com_call!(stepper, Step, step_in)?,
                    }
                }
            }
            Ok(stepper)
        })();
        match result {
            Ok(stepper) => {
                let tid = s.thread_id;
                let (mut process, controller) = s.resume();
                process.steppers.push(stepper);
                self.state = State::Running(process);
                self.continue_on(&controller)?;
                self.emit(DebugEvent::Continued { thread_id: tid });
                Ok(Reply::Done)
            }
            Err(e) => {
                self.state = State::Stopped(s);
                Err(e)
            }
        }
    }

    fn disconnect(&mut self, _terminate: bool) {
        let process = match std::mem::replace(&mut self.state, State::Transition) {
            State::Running(p) => Some(p),
            State::Stopped(s) => {
                let (p, _) = s.resume();
                Some(p)
            }
            State::Idle | State::Exited | State::Transition => None,
        };
        let Some(mut process) = process else {
            self.state = State::Exited;
            return;
        };
        process.terminating = true;
        let raw = process.attached.process.clone();
        let _ = com_call!(raw, base.Stop, 0);
        if let Err(e) = com_call!(raw, base.Terminate, 0) {
            eprintln!("hexdbg: terminate failed: {e}");
        }
        self.state = State::Running(process);
        // Pump until ExitProcess so the client sees `terminated` before it goes away.
        let deadline = Instant::now() + Duration::from_secs(5);
        while !matches!(self.state, State::Exited) {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else { break };
            match self.msgs.recv_timeout(left) {
                Ok(Msg::Event(ev)) => self.handle_event(ev),
                Ok(other) => self.dispatch(other),
                Err(_) => break,
            }
        }
        if !matches!(self.state, State::Exited) {
            self.state = State::Exited;
            self.emit(DebugEvent::Terminated);
        }
    }
}

// ------------------------------------------------------------------ helpers

/// Where `stopAtEntry` stops: the PE entry point, or, for an `async Main`, the first user
/// line of the state machine's `MoveNext` (the PE entry point is then the compiler's
/// synchronous `<Main>` stub, which has no user code — recorded in `ppdb`'s tests).
fn entry_location(module: &Module) -> Result<(u32, u32)> {
    let image = std::fs::read(&module.path)?;
    let pe = ppdb::pe::PeFile::parse(&image)?;
    let token = pe.entry_point_token().ok_or_else(|| Error::Message("the assembly has no managed entry point".into()))?;
    let Some(pdb) = &module.pdb else { return Ok((token, 0)) };
    let props = module.metadata.method_props(token)?;
    if props.name.starts_with('<') && props.name.ends_with('>') {
        let user_name = &props.name[1..props.name.len() - 1];
        for md in module.metadata.enum_methods(props.class)? {
            if module.metadata.method_props(md).map(|p| p.name == user_name).unwrap_or(false) {
                // The state machine whose kickoff is the user's method.
                for candidate in module.metadata.enum_methods(props.class)?.into_iter().chain(all_methods(module)?) {
                    if pdb.kickoff_method(candidate) == Some(md) {
                        if let Some(first) = pdb.sequence_points(candidate).iter().find(|p| !p.hidden) {
                            return Ok((candidate, first.il_offset));
                        }
                    }
                }
            }
        }
    }
    let il = pdb.sequence_points(token).iter().find(|p| !p.hidden).map_or(0, |p| p.il_offset);
    Ok((token, il))
}

fn all_methods(module: &Module) -> Result<Vec<u32>> {
    // MethodDef tokens are dense; the PDB knows how many there are.
    let mut out = Vec::new();
    let mut rid = 1u32;
    loop {
        let token = 0x0600_0000 | rid;
        if module.metadata.method_props(token).is_err() {
            break;
        }
        out.push(token);
        rid += 1;
        if rid > 1_000_000 {
            break;
        }
    }
    Ok(out)
}

/// The IL range of the statement the frame is on, for a range step.
fn statement_range(frame: &FrameInfo, modules: &Modules) -> Option<(u32, u32)> {
    let module = modules.get(frame.module?)?;
    let pdb = module.pdb.as_ref()?;
    let points = pdb.sequence_points(frame.method_token);
    let mut start = None;
    let mut end = None;
    for (i, p) in points.iter().enumerate() {
        if p.il_offset <= frame.ip {
            start = Some(p.il_offset);
            end = points.get(i + 1).map(|n| n.il_offset);
        } else {
            break;
        }
    }
    let start = start?;
    let end = end.or_else(|| {
        let function = frame.function.as_ref()?;
        let code = com_get!(function, GetILCode => ICorDebugCode).ok()?;
        let mut size = 0u32;
        com_call!(code, GetSize, &mut size).ok()?;
        Some(size)
    })?;
    Some((start, end))
}

fn exception_description(thread: &ComPtr<ICorDebugThread>, modules: &Modules) -> String {
    let Ok(exc) = com_get!(thread, GetCurrentException => ICorDebugValue) else { return "exception".into() };
    match values::describe(&exc, modules, None) {
        Ok(d) => d.type_name,
        Err(_) => "exception".into(),
    }
}

#[cfg(windows)]
fn exit_code(process: &ComPtr<ICorDebugProcess>) -> i32 {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetExitCodeProcess(hProcess: *mut c_void, lpExitCode: *mut u32) -> i32;
    }
    let mut handle: *mut c_void = std::ptr::null_mut();
    if com_call!(process, GetHandle, &mut handle).is_err() || handle.is_null() {
        return 0;
    }
    let mut code = 0u32;
    if unsafe { GetExitCodeProcess(handle, &mut code) } == 0 {
        return 0;
    }
    code as i32
}

#[cfg(not(windows))]
fn exit_code(_process: &ComPtr<ICorDebugProcess>) -> i32 {
    // dbgshim forked the child; its status is reaped by the PAL. Not reported yet.
    0
}

/// `Continue` from inside a managed callback tears the debuggee down and presents as an
/// attach failure (`NEXT.md` hard-won fact 1). The controller design makes it structurally
/// impossible; this makes it loud if the structure is ever bypassed.
fn guard_not_in_callback() -> Result<()> {
    if inside_callback() {
        return Err(Error::State("Continue called from inside a managed callback; queue the event for the controller thread instead".into()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continue_is_refused_inside_a_callback() {
        assert!(guard_not_in_callback().is_ok());
        let err = icordebug::callback::with_callback_scope(guard_not_in_callback).unwrap_err();
        assert!(err.to_string().contains("inside a managed callback"), "{err}");
        assert!(guard_not_in_callback().is_ok());
    }
}

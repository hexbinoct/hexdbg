//! The controller: one thread that owns the ICorDebug process and is the sole caller of
//! `Continue`, `Stop` and the steppers (`DESIGN.md` §3). Callbacks reach it as `Event`s,
//! the protocol layer as `Request`s, both on one channel, so every ICorDebug call between
//! two `Continue`s happens here in a known order.
//!
//! The session is a state machine whose `Stopped` state owns every stop-scoped handle —
//! frames, values, the thread that stopped — and whose `Running` state cannot hold one
//! (`DESIGN.md` §4). Resuming consumes `Stopped`, which drops the lot.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use icordebug::callback::{inside_callback, Event, EventKind};
use icordebug::shim::DbgShim;
use icordebug::*;
use ppdb::PortablePdb;

use crate::format;
use crate::breakpoints::{same_breakpoint, BreakpointLocation, BreakpointStatus, Breakpoints, FunctionBreakpoint, HitGate, LineBreakpoint};
use crate::condition;
use crate::eval;
use crate::frames::{self, FrameInfo};
use crate::funceval::{self, owner_identity, Owner, Pending, Why};
use crate::goto::{self, GotoPlace};
pub use crate::goto::GotoTarget;
use crate::settings::{FuncEvalMode, FuncEvalOverrides, FuncEvalSettings};
use crate::logpoint;
use crate::memory::{self, MemoryRead};
use crate::registers;
use crate::launch::{self, Attached, LaunchConfig, OutputChunk};
use crate::module::{Module, ModuleSummary, Modules, SourceSummary};
use crate::render;
use crate::values::{self, Node, Source, ValueTable, Variable};
use crate::{Error, Result};

// ------------------------------------------------------------------ public types

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopReason {
    Entry,
    Breakpoint(Vec<u32>),
    /// Instruction breakpoints only (DAP's `instruction breakpoint`); ranked as a breakpoint.
    InstructionBreakpoint(Vec<u32>),
    Step,
    Pause,
    Exception { description: String },
    /// The stop a `goto` re-established: the same stop, its thread moved (DAP's `goto`
    /// reason). Never the runtime's; nothing competes with it.
    Goto,
    /// The stop a `restartFrame` re-established, its top frame moved to its method's first
    /// statement (DAP's `restart` reason).
    Restart,
}

impl StopReason {
    /// When two callbacks on one thread describe one stop, the reason the client hears:
    /// an exception, or the entry it asked for, over anything; a breakpoint over a
    /// `Debugger.Break()`; either over a plain step --
    ///
    /// **except a step that ends on a line with a breakpoint, which is reported as the
    /// step** (decided 2026-09-28): the event was triggered by the step the user asked for,
    /// which is what DAP's `step` means, and both oracles report it so. Until that day the
    /// rank put the breakpoint first, and a bug in the merge (the held stop was `take()`n
    /// by an `if let` whose pattern then failed) discarded it before it could win, so
    /// hexdbg said `step` by accident. The breakpoint's hit still counted, and its gates
    /// still ran; only the reported reason is the step's.
    fn outranks(&self, other: &StopReason) -> bool {
        fn rank(r: &StopReason) -> u8 {
            match r {
                StopReason::Exception { .. } => 4,
                StopReason::Entry => 3,
                StopReason::Breakpoint(_) | StopReason::InstructionBreakpoint(_) => 2,
                StopReason::Pause => 1,
                StopReason::Step | StopReason::Goto | StopReason::Restart => 0,
            }
        }
        match (self, other) {
            (StopReason::Step, StopReason::Breakpoint(_) | StopReason::InstructionBreakpoint(_)) => true,
            (StopReason::Breakpoint(_) | StopReason::InstructionBreakpoint(_), StopReason::Step) => false,
            _ => rank(self) > rank(other),
        }
    }
}

#[derive(Debug, Clone)]
pub enum DebugEvent {
    Stopped { reason: StopReason, thread_id: u32 },
    Continued { thread_id: u32 },
    Exited { code: i32 },
    Terminated,
    Output(OutputChunk),
    /// A logpoint's message, rendered at its hit: the debugger's output, not the
    /// program's, with the source and line it was written from when known.
    Log { text: String, source: Option<String>, line: Option<u32> },
    ThreadStarted(u32),
    ThreadExited(u32),
    Breakpoint(BreakpointStatus),
    /// A module loaded.
    Module(ModuleSummary),
    /// A module unloaded: what was said of it when it loaded.
    ModuleRemoved(ModuleSummary),
    /// A source document no module loaded before had, from the symbols of one that just
    /// loaded.
    LoadedSource(SourceSummary),
    /// An exception was thrown (its first chance), whether or not anything stops for it:
    /// vsdbg's `Exception thrown: 'T' in M.dll`, which the protocol layer writes to the
    /// console when the launch's `logging.exceptions` asks.
    ExceptionThrown { text: String },
    /// A breakpoint's condition failed to execute, and the stop is taken: the sentence the
    /// breakpoint says (its `Breakpoint` event, sent first), which is vsdbg's Debug Console
    /// line (vscode-csharp#2683). The protocol layer writes it to the console when the
    /// launch's `logging.failedBreakpointConditions` asks (2026-11-01; off by default,
    /// decision (a)).
    ConditionFailed { id: u32, text: String },
    /// A .NET process the debuggee started (`children.rs`), when the session was asked to
    /// watch for them (`Request::AutoAttachChildren`): caught at its runtime's startup and
    /// held there until [`crate::ChildProcess::release`], or found already running.
    ChildProcess(crate::children::ChildProcess),
    /// The session has a process (DAP's `process` event): `launched` when this session
    /// started it, false when it attached to it. Sent once the process is attached, before
    /// it runs any managed code; again after a `restart`, for the new one.
    Process { pid: u32, launched: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepKind {
    Over,
    Into,
    Out,
}

/// Why a client is asking for an `evaluate`: DAP's `context`. It matters only to the
/// func-eval setting's `onRequest` mode, where the one context that is the user asking --
/// an expression typed into the Debug Console -- may run program code and every other one
/// is implicit (`EVALUATOR.md` section 8 question 3, 2026-10-19).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvalContext {
    /// `repl`: typed by the user.
    Repl,
    /// `watch`: a watch expression, re-read at every stop.
    Watch,
    /// `hover`: the editor's hover.
    Hover,
    /// `clipboard`, `variables` or a context this adapter does not know.
    Other,
    /// No context given.
    Unspecified,
}

impl EvalContext {
    /// DAP's spelling, `None` read as unspecified.
    pub fn from_dap(context: Option<&str>) -> Self {
        match context {
            Some("repl") => EvalContext::Repl,
            Some("watch") => EvalContext::Watch,
            Some("hover") => EvalContext::Hover,
            Some(_) => EvalContext::Other,
            None => EvalContext::Unspecified,
        }
    }

    /// Whether this evaluation is the user's explicit request.
    pub fn is_request(self) -> bool {
        self == EvalContext::Repl
    }
}

#[derive(Debug, Clone)]
pub enum Request {
    Launch(LaunchConfig),
    /// A launch whose process the client started, in a terminal, and a launcher holds
    /// (`launch::HeldLaunch`; DAP `runInTerminal`): the same session as `Launch`, without
    /// the create and without the output relay.
    LaunchHeld(LaunchConfig, crate::launch::HeldLaunch),
    /// Attach to a running process by pid; the settings a launch would carry.
    Attach { pid: u32, just_my_code: bool, step_filtering: bool, func_eval: FuncEvalOverrides },
    SetBreakpoints { path: String, breakpoints: Vec<LineBreakpoint> },
    /// Replace the function breakpoints; an empty list clears them.
    SetFunctionBreakpoints(Vec<FunctionBreakpoint>),
    /// Replace the instruction breakpoints (DAP `setInstructionBreakpoints`). A new
    /// address binds only at a stop, in the code of a method the stop can name
    /// (`disasm.rs`).
    SetInstructionBreakpoints(Vec<crate::breakpoints::InstructionBreakpoint>),
    /// Where a breakpoint on a line, or any line of a range, of a document would bind.
    BreakpointLocations { path: String, line: u32, end_line: Option<u32> },
    /// DAP `restart`: the program again, in the same session (`Controller::restart`); a
    /// launch session's new configuration, `None` to re-attach an attach session's process.
    Restart { launch: Option<LaunchConfig> },
    /// DAP `restartFrame`: the top frame back to its method's first statement.
    RestartFrame { frame_id: u32 },
    ConfigurationDone,
    Threads,
    StackTrace { thread_id: u32, start: usize, levels: usize },
    Scopes { frame_id: u32 },
    Variables { reference: u32, start: usize, count: Option<usize> },
    Evaluate { expression: String, frame_id: Option<u32>, context: EvalContext },
    /// A request whose answer is formatted as the client asked (DAP's `ValueFormat`): a
    /// `Variables` or an `Evaluate` with `hex` set shows its integral values in hex
    /// (`format.rs`).
    Formatted { hex: bool, request: Box<Request> },
    /// What a watch or the console can complete at `column` (1-based) of `text`
    /// (`completions.rs`): read without running anything in the program.
    Completions { frame_id: Option<u32>, text: String, column: usize },
    /// The calls left in the statement a frame stands on, to step into one (`stepInTargets`).
    StepInTargets { frame_id: u32 },
    /// Step into one of them: `stepIn` with a `targetId`.
    StepInTarget { thread_id: u32, target_id: u32 },
    SetVariable { reference: u32, name: String, value: String },
    SetExpression { expression: String, value: String, frame_id: Option<u32> },
    Continue,
    Step { kind: StepKind, thread_id: u32 },
    /// A step of one machine instruction (DAP `granularity: "instruction"`): over a call,
    /// into one, or out of the method, stopping wherever the next instruction is.
    StepInstruction { kind: StepKind, thread_id: u32 },
    Pause,
    Disconnect { terminate: bool },
    /// Replace the exception filters; an empty list clears them.
    SetExceptionBreakpoints(Vec<ExceptionFilter>),
    ExceptionInfo { thread_id: u32 },
    /// Where execution could be moved to on a line (DAP `gotoTargets`): its statements in the
    /// method the stopped thread is in, or, when that method has none there, in whichever
    /// methods do. `column`, when it falls inside one statement, narrows the answer to it.
    GotoTargets { path: String, line: u32, column: Option<u32> },
    /// Move a thread's next statement to a target `GotoTargets` handed out (DAP `goto`).
    Goto { thread_id: u32, target_id: u32 },
    /// The func-eval setting in force: the session's once launched, else what a launch
    /// with no `funcEval` attributes would resolve to (`settings.rs`).
    FuncEvalSettings,
    /// The loaded modules, `count` of them from the `start`th (0 for all the rest).
    Modules { start: usize, count: usize },
    /// The source documents of the loaded modules' symbols.
    LoadedSources,
    /// The text of a source a loaded module's symbols embed or link (SourceLink): by
    /// `reference` when it is not 0, else by `path`.
    Source { reference: u32, path: Option<String> },
    /// The source a value's `valueLocationReference` names (DAP `locations`, `locations.rs`).
    Location { reference: u32 },
    /// `count` bytes from `address + offset` (DAP `readMemory`, `memory.rs`): what is
    /// readable from the start, and how many after it are not.
    ReadMemory { address: u64, offset: i64, count: u64 },
    /// Write `data` at `address + offset` (DAP `writeMemory`), only inside the bytes of a
    /// value this stop has shown whose bytes hold no object reference and no runtime header.
    WriteMemory { address: u64, offset: i64, data: Vec<u8> },
    /// What the next launch or attach may fetch over the network (`symbols.rs`):
    /// `sourceLinkOptions` and `symbolOptions`. Sent before the `Launch` or `Attach` it
    /// applies to; a separate request rather than a `LaunchConfig` field so that the
    /// configuration every caller already builds is unchanged. Nothing by default.
    SymbolSettings(crate::symbols::SymbolSettings),
    /// Whether the next launch or attach watches the debuggee for the .NET processes it
    /// starts (`children.rs`; DAP `autoAttachChildProcesses`). Sent before the `Launch` or
    /// `Attach` it applies to, as `SymbolSettings` is. Off by default.
    AutoAttachChildren(bool),
    /// The preference settings (`settings::Preferences`): how compiler-generated fields, a
    /// throw's type, the call budget and the writes that are a matter of policy go. Sent
    /// before the `Launch` or `Attach` they apply to, as `SymbolSettings` is, and in force
    /// from then on; the recorded answers when never sent.
    Preferences(crate::settings::Preferences),
    /// `count` instructions from the `instruction_offset`th around `address + offset` (DAP
    /// `disassemble`, `disasm.rs`): the native code of the methods this stop can name,
    /// decoded, and an invalid row for every byte it cannot.
    Disassemble { address: u64, offset: i64, instruction_offset: i64, count: usize },
    /// The agent surface (`agent.rs`, experimental): the top `frames` frames of a thread
    /// (the stopped one when `None`), each frame's locals expanded `depth` levels below
    /// them, as text cut to `budget` characters. Read through `variables`, as a client's
    /// expansion of the tree is, so it says what the tree says.
    Snapshot { thread_id: Option<u32>, frames: usize, depth: usize, budget: usize },
    /// The agent surface's trace (`agent.rs`, experimental): resume, collect a row at each
    /// hit of a line until the rows are full, the program exits or something else stops it,
    /// and answer the table. Answered when the trace ends, so it holds the controller as a
    /// func-eval does: other requests wait, and a `cancel` ends it.
    Trace(crate::agent::TraceSpec),
}

#[derive(Debug, Clone)]
pub struct StackFrame {
    pub id: u32,
    pub name: String,
    pub source: Option<String>,
    /// The `sourceReference` of `source` when its text is served by the `source` request.
    pub source_reference: Option<u32>,
    pub line: u32,
    pub column: u32,
    pub end_line: u32,
    pub end_column: u32,
    /// The frame's native instruction pointer (DAP `instructionPointerReference`): the next
    /// instruction in the top frame, the return address in the others.
    pub instruction_pointer: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct Scope {
    pub name: String,
    pub reference: u32,
    pub expensive: bool,
    pub named: u32,
    /// DAP's `Scope.presentationHint`: `registers` on the `Registers` scope
    /// (`registers.rs`, `showRegisters`); `None` on `Locals`, which has never sent one.
    pub presentation_hint: Option<&'static str>,
    /// A `Registers` scope of a frame whose volatile registers are not known (a caller, or a
    /// frame above native code): only what an unwind restores is listed. hexdbg's own DAP
    /// extension, `hexdbgPartial: true`; always false elsewhere.
    pub partial: bool,
}

#[derive(Debug, Clone)]
pub struct ThreadSummary {
    pub id: u32,
    pub name: String,
}

/// One entry of a `setExceptionBreakpoints`: a filter id (`all` or `user-unhandled`, the
/// two every .NET adapter offers) and an optional condition, a list of exception type
/// names separated by spaces or commas, the whole list negated by a leading `!`. The
/// grammar is netcoredbg's and vsdbg's; a condition matches on the exact full type name,
/// not on inheritance.
#[derive(Debug, Clone)]
pub struct ExceptionFilter {
    pub id: String,
    pub condition: Option<String>,
}

/// What `exceptionInfo` says about the exception a thread is stopped on.
#[derive(Debug, Clone)]
pub struct ExceptionInfo {
    /// `CLR/<full type name>`.
    pub exception_id: String,
    /// The one-line account a client shows: the stop's `text` plus the message, and a
    /// note when there are inner exceptions.
    pub description: String,
    /// `always` (a first-chance stop the `all` filter asked for), `userUnhandled` (thrown
    /// in user code, about to be caught outside it) or `unhandled`.
    pub break_mode: &'static str,
    pub details: ExceptionDetails,
    /// The stop's own one line, which `description` extends with the message: kept so the
    /// description can be written again when the message is read at the request (step 4).
    pub(crate) text: String,
}

#[derive(Debug, Clone)]
pub struct ExceptionDetails {
    pub full_type_name: String,
    pub type_name: String,
    /// The `Message` property where the func-eval setting lets it be read when `exceptionInfo`
    /// is asked (`render::exception_message`: interpreted, a call made under `always`), so a
    /// type that overrides it and a null `_message` read as the program would answer; the
    /// field `_message` otherwise -- under `never`, at the stop itself, and wherever the
    /// property cannot be read -- which a default message is then absent from rather than
    /// invented.
    pub message: Option<String>,
    pub inner: Option<Box<ExceptionDetails>>,
    /// The `StackTrace` property, as the program would answer it, on the outermost exception
    /// only, and only where `exceptionInfo` may read it (`render::exception_stack_trace`): a
    /// call under `always`. Where it is not read, `exceptionInfo` gives the exception's own
    /// captured frames as the runtime records them (`render::exception_call_stack`, since
    /// 2026-10-25), nothing run; never the stop's frames, which are not the exception's once
    /// it has been rethrown.
    pub stack_trace: Option<String>,
}

/// One condition of an exception filter. Empty matches every type.
#[derive(Debug, Clone, Default)]
struct Condition {
    negate: bool,
    names: Vec<String>,
}

impl Condition {
    fn parse(text: Option<&str>) -> Self {
        let text = text.unwrap_or("").trim();
        let (negate, list) = match text.strip_prefix('!') {
            Some(rest) => (true, rest),
            None => (false, text),
        };
        let names: Vec<String> = list.split(|c: char| c == ',' || c.is_whitespace()).filter(|s| !s.is_empty()).map(str::to_string).collect();
        // `!` alone is no condition at all, as netcoredbg reads it.
        if names.is_empty() {
            return Self::default();
        }
        Self { negate, names }
    }

    fn matches(&self, full_type_name: &str) -> bool {
        self.names.is_empty() || (self.names.iter().any(|n| n == full_type_name) != self.negate)
    }
}

/// The exception filters in force. `filters` and `filterOptions` are additive in DAP, so
/// a filter id may carry several conditions and any one of them matching is enough.
#[derive(Debug, Clone, Default)]
struct ExceptionFilters {
    throw: Vec<Condition>,
    user_unhandled: Vec<Condition>,
}

impl ExceptionFilters {
    fn set(&mut self, filters: &[ExceptionFilter]) -> Result<()> {
        let mut next = Self::default();
        for f in filters {
            let condition = Condition::parse(f.condition.as_deref());
            match f.id.as_str() {
                "all" => next.throw.push(condition),
                "user-unhandled" => next.user_unhandled.push(condition),
                other => return Err(Error::Message(format!("unknown exception filter '{other}'; this adapter offers 'all' and 'user-unhandled'"))),
            }
        }
        *self = next;
        Ok(())
    }

    fn throw_matches(&self, full_type_name: &str) -> bool {
        self.throw.iter().any(|c| c.matches(full_type_name))
    }

    fn user_unhandled_matches(&self, full_type_name: &str) -> bool {
        self.user_unhandled.iter().any(|c| c.matches(full_type_name))
    }
}

/// An exception in flight on one thread, from its first-chance callback to the handler
/// (or the unhandled callback): what the later phases need to know about the earlier.
struct ExceptionInFlight {
    /// The exception has been seen in user code: thrown there, or passed through it
    /// (the runtime's `USER_FIRST_CHANCE`). What makes a catch outside user code
    /// "user-unhandled" rather than a runtime-internal exception nobody will see.
    reached_user: bool,
    /// The `all` filter already stopped for this exception at first chance, so the
    /// user-first-chance phase must not stop for it again.
    reported_throw: bool,
    /// The module the exception was thrown in, for the description.
    module: Option<String>,
}

#[derive(Debug, Clone)]
pub enum Reply {
    Done,
    Breakpoints(Vec<BreakpointStatus>),
    BreakpointLocations(Vec<BreakpointLocation>),
    Threads(Vec<ThreadSummary>),
    StackTrace { frames: Vec<StackFrame>, total: usize },
    Scopes(Vec<Scope>),
    Variables(Vec<Variable>),
    Evaluate(Variable),
    ExceptionInfo(ExceptionInfo),
    FuncEvalSettings(FuncEvalSettings),
    Completions(Vec<crate::completions::CompletionItem>),
    StepInTargets(Vec<StepInTarget>),
    /// A page of the loaded modules and how many there are in all.
    Modules { modules: Vec<ModuleSummary>, total: usize },
    Sources(Vec<SourceSummary>),
    /// A source's text.
    Source(String),
    Location(crate::locations::SourceLocation),
    GotoTargets(Vec<GotoTarget>),
    Memory(MemoryRead),
    /// A write made: where it started and how many bytes it wrote.
    Written { address: u64, bytes: usize },
    Disassembly(Vec<crate::disasm::Instruction>),
    Snapshot(String),
    Trace(crate::agent::TraceTable),
}

enum Msg {
    Event(Event),
    /// A request, its reply channel, and its cancel ticket ([`Cancel`]; 0 for none).
    Request(Request, Sender<Result<Reply>>, u64),
    Output(OutputChunk),
}

/// DAP `cancel` (`supportsCancelRequest`), out of band: the protocol layer names each request
/// it sends with a ticket (its DAP `seq`) and cancels by ticket from another thread while the
/// controller is busy. The controller polls it where a request can run long -- the func-eval
/// pump, which aborts a cancelled evaluation the way it aborts a timed-out one -- and refuses
/// a request cancelled before it starts. Ticket 0 is never cancelled: the controller's own
/// evaluations (breakpoint conditions, logpoints) run under it.
#[derive(Default)]
struct Cancel {
    /// The ticket the protocol layer sends its next requests under.
    issuing: std::sync::atomic::AtomicU64,
    /// The ticket of the request the controller is answering; 0 between requests.
    running: std::sync::atomic::AtomicU64,
    /// The last ticket cancelled.
    cancelled: std::sync::atomic::AtomicU64,
}

impl Cancel {
    /// Whether the request the controller is answering has been cancelled.
    fn requested(&self) -> bool {
        use std::sync::atomic::Ordering::SeqCst;
        let running = self.running.load(SeqCst);
        running != 0 && self.cancelled.load(SeqCst) == running
    }
}

/// What a cancelled request answers.
pub const CANCELLED: &str = "cancelled";

/// The handle the protocol layer holds: send requests. Events arrive on the receiver
/// `start` hands back alongside it.
pub struct Engine {
    tx: Sender<Msg>,
    cancel: std::sync::Arc<Cancel>,
}

/// An engine dropped with its session still on ends that session as a `disconnect` would:
/// a launched program is terminated, an attached one detached. Without it the program
/// outlived the engine -- the controller thread holds a sender of its own, so it never sees
/// the engine go -- and one stopped at a breakpoint stayed frozen after this process had
/// gone, the debugger it waits for dead (measured 2026-10-31: `tests/agent.rs` left an
/// `Agent.dll` per run, its snapshot test's, which ends stopped). A session already over
/// answers at once; one that does not answer in [`DROP_WAIT`] is left as it was.
impl Drop for Engine {
    fn drop(&mut self) {
        let (rtx, rrx) = channel();
        if self.tx.send(Msg::Request(Request::Disconnect { terminate: false }, rtx, 0)).is_ok() {
            let _ = rrx.recv_timeout(DROP_WAIT);
        }
    }
}

/// How long dropping an [`Engine`] waits for its session to end: `disconnect` pumps for up
/// to five seconds for the program's exit.
const DROP_WAIT: Duration = Duration::from_secs(10);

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
        let cancel = std::sync::Arc::new(Cancel::default());
        let controller_cancel = cancel.clone();
        std::thread::Builder::new()
            .name("hexdbg-controller".into())
            .spawn(move || Controller::new(shim, rx, controller_tx, etx, controller_cancel).run())
            .map_err(Error::Io)?;
        Ok((Self { tx, cancel }, erx))
    }

    pub fn request(&self, request: Request) -> Result<Reply> {
        let (rtx, rrx) = channel();
        let ticket = self.cancel.issuing.load(std::sync::atomic::Ordering::SeqCst);
        self.tx.send(Msg::Request(request, rtx, ticket)).map_err(|_| Error::State("the engine has stopped".into()))?;
        rrx.recv().map_err(|_| Error::State("the engine dropped the request".into()))?
    }

    /// Send the requests that follow under `ticket` (the protocol's request `seq`), so that
    /// [`Engine::cancel`] with it reaches them; 0 makes them uncancellable.
    pub fn issue_as(&self, ticket: u64) {
        self.cancel.issuing.store(ticket, std::sync::atomic::Ordering::SeqCst);
    }

    /// Cancel the request sent under `ticket`, from any thread: one not yet started is
    /// refused with [`CANCELLED`], and a func-eval it is running is aborted. A request that
    /// has already been answered is not affected. Only the last ticket cancelled is
    /// remembered: the protocol layer refuses requests it still holds itself.
    pub fn cancel(&self, ticket: u64) {
        if ticket != 0 {
            self.cancel.cancelled.store(ticket, std::sync::atomic::Ordering::SeqCst);
        }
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
    /// The first managed thread the launched process created: the main thread, for the
    /// name a client shows when the program never named it (netcoredbg's rule, and its
    /// wording).
    main_thread: Option<u32>,
    /// Attached to a process someone else started: no main-thread guess (the first
    /// `CreateThread` seen is whichever thread the runtime announced first), and a
    /// disconnect that does not terminate detaches instead.
    by_pid: bool,
    /// A stop the runtime reported while it still had callbacks queued for the same
    /// thread at the same synchronisation point (a step that completes on a breakpoint's
    /// line arrives as two callbacks). Held until that thread's queue drains, then
    /// reported once.
    pending_stop: Option<(ComPtr<ICorDebugThread>, StopReason)>,
    /// Stops on *other* threads that arrived while one was being reported: two threads
    /// released onto one breakpoint hit it at one synchronisation point, and each hit is
    /// its own stop. Reported one per `continue`, without resuming the process -- the
    /// callback that stopped it has not been continued yet, so the thread is still where
    /// it hit. A step resumes the process, and they are dropped there (`step`).
    deferred_stops: Vec<(ComPtr<ICorDebugThread>, StopReason)>,
    /// A breakpoint hit whose gates -- a condition, a logpoint -- may make calls in the
    /// program (`EVALUATOR.md` section 8 question 10, decided by the user 2026-10-20: a
    /// condition is the user's own request, and a logpoint's holes follow it). `bookkeeping`
    /// cannot run a func-eval -- it borrows the process, and a func-eval needs the stop whole
    /// -- so it leaves the hit here and `handle_event` runs its gates with the process in hand.
    gate_work: Option<GateWork>,
    /// Such hits on other threads that arrived while code ran in the program (another
    /// condition's call, a user's evaluation): no call can be made inside a call, so their
    /// gates run afterwards, before the process is resumed -- the thread is still where it
    /// hit, as for `deferred_stops`, after which they come. Dropped by a step, as those are.
    deferred_gates: Vec<GateWork>,
    /// The step the client asked for, kept across the runtime's intermediate
    /// `StepComplete`s until one lands somewhere worth reporting.
    step_plan: Option<StepPlan>,
    /// The breakpoint half of a step through an async method, alive until the step is
    /// reported or something else stops the process.
    async_step: Option<AsyncStep>,
    /// The value the method a step just returned from handed back, read at the
    /// `StepComplete` that is about to be reported and moved into the `Stopped` it becomes.
    return_value: Option<ComPtr<ICorDebugValue>>,
    /// A step over's breakpoints at the return addresses of the stepped statement's calls,
    /// and what those calls returned so far (`returns.rs`); alive until the stop that ends
    /// the step.
    return_watch: Option<crate::returns::ReturnWatch>,
    /// Exceptions between their first-chance callback and their handler, by thread id.
    exceptions: HashMap<u32, ExceptionInFlight>,
    /// The last exception stop reported on each thread, what `exceptionInfo` answers.
    exception_info: HashMap<u32, ExceptionInfo>,
    /// The func-eval setting, resolved at launch.
    func_eval: FuncEvalSettings,
    /// The types whose initializer this session has run (or tried to), by name: each is
    /// run at most once, so a static the initializer does not give storage to
    /// (`System.IntPtr.Zero`) is refused again instead of re-running it at every read.
    initialised: HashSet<String>,
    /// Of those, the ones whose initializer failed, with what it said: the answer for every
    /// later read that would have needed it, since the runtime does not run one twice and
    /// the storage it leaves is not a value the program will ever see.
    init_failed: HashMap<String, InitFailed>,
}

/// How a type initializer the debugger ran failed (`Process::init_failed`).
enum InitFailed {
    /// It threw: the runtime's `TypeInitializationException`, which is what the program's
    /// own read of the type would raise, then and at every later read (the runtime does not
    /// run an initializer twice; it rethrows). A throw, answered as one (`EVALUATOR.md`
    /// section 8 question 4, 2026-10-26), its object held by the eval's strong handle for
    /// the session so the answer opens to it.
    Threw(crate::Thrown),
    /// It did not finish for another reason (aborted at the timeout, the program left): a
    /// refusal, with what it said.
    Refused(String),
}

/// A step in an async method's `MoveNext`, where the runtime's stepper alone is not
/// enough: an `await` that suspends returns from `MoveNext` into the runtime, and the
/// continuation re-enters it later, usually on another thread. netcoredbg's
/// `stepper_async.cpp` is the model, minus its func-evals (the state-machine object is
/// held as a strong handle instead of `ObjectIdForDebugger`, and the completion of the
/// method is caught with a breakpoint instead of `SetNotificationForWaitCompletion`).
///
/// - Step over/into: a breakpoint at the next await's yield offset. If the step completes
///   first the await did not suspend and the breakpoint goes. If it hits on the stepping
///   thread the stepper is dropped and a breakpoint goes on the resume offset; when *that*
///   hits, for the same state-machine instance, the step is re-issued from there.
/// - Step out (and a step over/into at or past the method's last user line, which
///   netcoredbg turns into a step out): a breakpoint at the method's completion, the
///   hidden code after `}` where `SetResult` runs and the catch handler where
///   `SetException` does. When it hits, a caller waiting below on the stack is one step
///   out away; otherwise the awaiting caller's continuation runs inline inside
///   `SetResult`, and a just-my-code step *in* through the runtime lands on its
///   `MoveNext` entry, from where the prologue follow-up reaches the resume label.
struct AsyncStep {
    thread_id: u32,
    kind: StepKind,
    module: usize,
    method_token: u32,
    phase: AsyncPhase,
    /// The state machine (`this` of `MoveNext`), so a resumption or completion of another
    /// instance of the same method is left alone. `None` for a struct state machine
    /// (Release builds), where only the thread can be compared.
    instance: Option<ComPtr<ICorDebugHandleValue>>,
    breakpoints: Vec<(u32, ComPtr<ICorDebugFunctionBreakpoint>)>,
}

#[derive(Clone, Copy, Debug)]
enum AsyncPhase {
    /// Waiting to see whether the await suspends.
    Yield { resume_offset: u32 },
    /// It did; waiting for the continuation.
    Resume,
    /// Waiting for the method to complete.
    Completing,
    /// It completed with an awaiting caller found on the heap: waiting for that caller's
    /// continuation at its await's resume offset, where the step out lands.
    Awaiter,
}

impl Drop for AsyncStep {
    fn drop(&mut self) {
        for (_, bp) in &self.breakpoints {
            let _ = com_call!(bp, base.Activate, 0);
        }
    }
}

/// What a user's step asked for. The runtime's stepper stops at IL granularity and in
/// places a source-level step should pass through: compiler-generated code inside user
/// code (a `finally`, a `using`'s hidden points), a callee with no sequence points (an
/// implicit constructor), a module without symbols when just-my-code is off, the prologue
/// of a call before its first user point. Each of those re-issues the step; only a
/// landing on a user sequence point that is not the one the step started from is a stop.
/// Same rules as netcoredbg's `Steppers::ManagedCallbackStepComplete`, minus its
/// step-over-properties preference, which is recorded as a gap on netcoredbg instead.
struct StepPlan {
    kind: StepKind,
    /// The source span the step started from. Compared as a span, not as an IL offset:
    /// a `}` that closes a `using` has one sequence point before the finally and one
    /// after it, both the same span, and a step over the brace must pass through both.
    start: Option<Span>,
    /// The last follow-up stepped out of a callee without user code; the return from it
    /// resumes the step instead of stopping on the call site.
    filtered: bool,
    /// A step into a chosen call of the statement (`stepInTargets`): stop only in it.
    target: Option<TargetPlan>,
}

/// A step in that stops only in one call of the statement it starts from (DAP
/// `stepInTargets`, 2026-10-24): which call, and the frame and statement it started in.
#[derive(Clone)]
struct TargetPlan {
    type_name: String,
    method: String,
    depth: usize,
    module: usize,
    method_token: u32,
    range: (u32, u32),
    /// Calls of the same method to pass before this one (`Outer(Inner(1), Inner(2))`'s
    /// second `Inner` passes one).
    skip: usize,
}

/// A call left in the statement a frame stands on: one row of `stepInTargets`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepInTarget {
    pub id: u32,
    pub label: String,
}

/// A sequence point's source extent, the identity a source-level step moves between.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Span {
    document: usize,
    start_line: u32,
    start_column: u16,
    end_line: u32,
    end_column: u16,
}
/// Whether the runtime still has callbacks queued for this thread at the current
/// synchronisation point.
fn queued_for(process: &Process, thread: &ComPtr<ICorDebugThread>) -> bool {
    let mut queued = 0i32;
    let _ = com_call!(process.attached.process, base.HasQueuedCallbacks, thread.as_raw(), &mut queued);
    queued != 0
}

/// The runtime's id for a thread, 0 when it cannot say.
fn thread_id_of(thread: &ComPtr<ICorDebugThread>) -> u32 {
    let mut id = 0u32;
    let _ = com_call!(thread, GetID, &mut id);
    id
}

/// The refusal of anything that needs a live frame, asked of an awaiting caller.
const LOGICAL_FRAME_NOT_LIVE: &str = "This is an [Async] frame: an awaiting caller reconstructed from its suspended state machine on the heap, not a frame on the thread's stack. Its locals can be read and evaluated, but there is nothing to step into or move from it.";

/// Two thread handles for the same thread, compared by the runtime's id.
fn same_thread(a: &ComPtr<ICorDebugThread>, b: &ComPtr<ICorDebugThread>) -> bool {
    let (mut x, mut y) = (0u32, 1u32);
    com_call!(a, GetID, &mut x).is_ok() && com_call!(b, GetID, &mut y).is_ok() && x == y
}


fn span_at(frame: &FrameInfo, modules: &Modules) -> Option<Span> {
    let module = modules.get(frame.module?)?;
    let sp = module.pdb.as_ref()?.location(frame.method_token, frame.ip)?;
    Some(Span { document: sp.document, start_line: sp.start_line, start_column: sp.start_column, end_line: sp.end_line, end_column: sp.end_column })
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
    /// What the method a step just returned from returned, read at the `StepComplete`
    /// (`return_value_after_step_out`); `$returnValue` on the stopping thread's top frame.
    return_value: Option<ComPtr<ICorDebugValue>>,
    /// What the calls a step over made returned, in order (`returns.rs`), when the step
    /// stopped on the frame it started on: one `<Type>.<Method> returned` row each, and the
    /// last is `$returnValue`.
    step_returned: Vec<crate::returns::Returned>,
}

impl Stopped {
    fn frame_id(&self, index: usize) -> u32 {
        ((self.generation & 0x7FF) << 20) | (index as u32 + 1)
    }

    /// The debugger's own variables for the frames of `thread_id`, in the order `Locals`
    /// lists them: `$exception` first, as netcoredbg lists it, then `$returnValue`.
    ///
    /// `$exception` is the exception the thread is throwing or handling. The runtime keeps
    /// it set from the throw through the catch handler, so a breakpoint inside a `catch`
    /// sees it too, on every frame of that thread. `$returnValue` is on the top frame only:
    /// it is what the method the step returned from handed back, and it belongs to the
    /// call site the step landed on. Only the stopping thread has either; a frame walked on
    /// another thread has neither.
    fn pseudo_variables(&self, thread_id: u32, top: bool) -> Vec<(String, ComPtr<ICorDebugValue>)> {
        if thread_id != self.thread_id {
            return Vec::new();
        }
        let mut out = Vec::new();
        if let Some(exception) = com_get!(self.thread, GetCurrentException => ICorDebugValue).ok().filter(|v| !values::is_null_reference(v)) {
            out.push(("$exception".to_string(), exception));
        }
        if top {
            if let Some(returned) = &self.return_value {
                out.push(("$returnValue".to_string(), returned.clone()));
            } else if !self.step_returned.is_empty() {
                // After a step over: `$returnValue` is the last call's, as after a step out
                // it is the one call's; then a row per call, in the order they returned.
                let rows: Vec<(String, ComPtr<ICorDebugValue>)> = self
                    .step_returned
                    .iter()
                    .filter_map(|r| crate::returns::value_of(&r.answer, &self.thread).map(|v| (r.name.clone(), v)))
                    .collect();
                if let Some((_, last)) = rows.last() {
                    out.push(("$returnValue".to_string(), last.clone()));
                }
                // Two calls of one method are two rows; the second is numbered, since a
                // row is found again by its name when the client expands it.
                let mut seen: Vec<String> = Vec::new();
                for (name, value) in rows {
                    let n = seen.iter().filter(|s| **s == name).count();
                    seen.push(name.clone());
                    out.push((if n == 0 { name } else { format!("{name} ({})", n + 1) }, value));
                }
            }
        }
        out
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
        let mut infos = frames::walk(&thread, &self.process.modules)?;
        // The awaiting callers below the physical frames (ROADMAP §4E), read off the heap.
        let callers = frames::async_callers(&infos, &self.process.modules);
        infos.extend(callers);
        let mut indices = Vec::with_capacity(infos.len());
        for (i, mut info) in infos.into_iter().enumerate() {
            if info.logical.is_none() {
                info.pseudo = self.pseudo_variables(thread_id, i == 0);
            }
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
                // A member of a struct copy the evaluation holds is read from the copy: a field,
                // or a property whose getter is interpreted against it.
                let value = match self.resolve(parent) {
                    Err(Error::Copy(copy)) => return eval::getter::copy_member(&copy, name, &self.process.modules, Some(&raw_frame)),
                    other => other?,
                };
                // The field first, then the property: a row that was *built* by running a
                // getter (`linked.First`) is re-read the same way when a client expands it,
                // or the expansion reports that the type has no such field -- which is
                // true and describes a row the client is looking at. M2b's rows on
                // non-generic types had the same hole; the generic rows M3b lists are
                // what made it visible.
                match values::member(&value, name, &self.process.modules, Some(&raw_frame)) {
                    Ok(v) => Ok(v),
                    Err(no_field) => match eval::getter::read_row(&value, name, &self.process.modules, Some(&raw_frame)) {
                        Some(read) => read,
                        None => Err(no_field),
                    },
                }
            }
            Source::Element { parent, indices } => {
                let value = self.resolve(parent)?;
                if indices.len() == 1 {
                    values::array_element(&value, indices[0], &self.process.modules)
                } else {
                    values::array_element_at(&value, indices, &self.process.modules)
                }
            }
            // A `[DebuggerTypeProxy]`: constructed in the program through the request's
            // replay (step 4), so a read under it needs a call, recorded like any other.
            Source::Proxy { parent } => {
                let value = self.resolve(parent)?;
                render::proxy_value(&value, &self.process.modules)
            }
            // The exception a throw's answer opens to: the parent evaluated again, through
            // the request's replay like any other read, and what it throws kept.
            Source::Exception { parent } => {
                let (read, noted, _) = funceval::watch_all(|| self.resolve(parent));
                match read {
                    Err(Error::Thrown(t)) => t.exception.ok_or_else(|| Error::Message("the exception was raised by the evaluator, not allocated in the program, so it has no object to read".into())),
                    Err(e) => Err(e),
                    // A throw that was a type initializer's failure (`InitFailed::Threw`): read
                    // again plainly, the path reads the storage the failure left, which is no
                    // value of the program's; the failure, held for the session, is its answer.
                    Ok(_) => noted
                        .iter()
                        .filter_map(|p| owner_identity(&p.owner, &self.process.modules))
                        .find_map(|(name, _)| match self.process.init_failed.get(&name) {
                            Some(InitFailed::Threw(t)) => t.exception.clone(),
                            _ => None,
                        })
                        .ok_or_else(|| Error::Message("evaluated again, the expression no longer throws".into())),
                }
            }
            // A walked collection view's hops (`values::Source::Walk`), as a loop.
            Source::Walk { parent, field, steps } => {
                let mut value = self.resolve(parent)?;
                for _ in 0..*steps {
                    value = values::member(&value, field, &self.process.modules, None)?;
                }
                Ok(value)
            }
        }
    }

    /// The answer to an evaluation that threw (`EVALUATOR.md` section 8 question 4): not a
    /// refusal but the evaluation's own result, which names the expression and the
    /// exception's type, and opens to the exception where the program holds one. The
    /// surface presents it as a failed evaluation (`Variable::thrown`).
    ///
    /// The result names the path's full expression, not the row's name: a lazy row taken,
    /// or a `setVariable` read-back, of `Refused` under `raising` reads `'raising.Refused'
    /// threw ...`, as Visual Studio names a row that threw (Roslyn's `ResultProvider`:
    /// `Resources.ExceptionThrown` formatted with the row's full name). For an `evaluate`
    /// the source is the expression itself, so nothing changes there.
    ///
    /// The `type` is Visual Studio's, `declared {thrown}` (the user's decision of 2026-10-31,
    /// `Thrown::type_text`), the declared type worked out from the path's text by declarations
    /// alone (`eval::static_type_name`), and the exception's type alone where they do not say
    /// it. The reference carries `namedVariables` as any object's does (the same decision).
    fn thrown_answer(&mut self, name: String, source: Source, thrown: crate::Thrown) -> Variable {
        let text = source.text();
        let value = thrown.result_text(&text);
        let declared = self.frames.get(source.frame()).and_then(|(_, info)| eval::static_type_name(&text, info, &self.process.modules));
        let type_name = thrown.type_text(declared.as_deref());
        let (reference, named) = match &thrown.exception {
            Some(exception) => {
                let named = values::thrown_named_count(exception, &self.process.modules);
                let frame = self.frames.get(source.frame()).map(|(_, info)| info.frame.clone());
                (self.values.add(Node::Object { source: Source::Exception { parent: Box::new(source) }, frame }), named)
            }
            None => (0, None),
        };
        Variable { name, value, type_name, reference, named, indexed: None, may_be_uninitialised: false, lazy: false, memory_reference: None, value_location: None, evaluate_name: None, thrown: Some(thrown.type_name) }
    }

    /// A source as the *target of a write*. The same as `resolve` for everything but a
    /// member, which is resolved as a field only: a property row is built by running its
    /// getter, and the live value a getter returns is whatever field it read, so writing
    /// through it would change that field under the property's name. A property here is
    /// refused by what it is instead (`eval::field_target`).
    fn resolve_target(&mut self, source: &Source) -> Result<ComPtr<ICorDebugValue>> {
        if let Some(receiver) = self.copy_receiver(source) {
            return Err(Error::Message(values::struct_copy_write(&receiver)));
        }
        match source {
            Source::Member { parent, name } => {
                let raw_frame = self.frames[parent.frame()].1.frame.clone();
                let value = match self.resolve(parent) {
                    // A static of a struct copy's type (its `Static members` node): the static.
                    Err(Error::Copy(copy)) => {
                        return values::static_named(&copy.ty, name, &self.process.modules, Some(&raw_frame))
                            .unwrap_or_else(|| Err(Error::Message(values::struct_copy_write(&source_text(parent)))));
                    }
                    other => other?,
                };
                eval::field_target(&value, name, name, &self.process.modules, Some(&raw_frame))
            }
            Source::Expression { frame, expression } => eval::evaluate_target(expression, &self.frames[*frame].1, &self.process.modules),
            other => self.resolve(other),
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
            Err(Error::Synthetic { value, type_name }) => {
                // A computed value arrives *rendered*, and one rendering is not a literal:
                // the value layer shows a char as `98 'b'`, and an assignment wants the
                // code point on its own. Everything else reads back as written.
                let literal = if type_name == "char" {
                    value.split(' ').next().unwrap_or(&value).to_string()
                } else {
                    value
                };
                return values::assign(target, &literal, &self.process.modules);
            }
            Err(Error::Unsupported(_)) | Err(Error::Message(_)) | Err(Error::Thrown(_)) => {
                return Err(Error::Message(format!("'{text}' is neither a literal nor an expression the Phase 1 evaluator resolves (identifiers, fields, array elements)")));
            }
            Err(e) => return Err(e),
        };
        values::assign_from(target, &rhs, &self.process.modules)
    }

    /// The expression a write's target is a part of, where that is a struct copy the
    /// evaluation holds (`values::StructCopy`): a field of `byName["unit"]`, through a row of
    /// the copy's expansion or a `setExpression` naming it. Such a write changes a copy no one
    /// reads, which C# refuses (CS1612) and Visual Studio refuses with C#'s words.
    fn copy_receiver(&mut self, source: &Source) -> Option<String> {
        let (parent, text) = copy_parent(source)?;
        let raw_frame = self.frames[parent.frame()].1.frame.clone();
        match self.resolve(&parent) {
            Err(Error::Copy(copy)) if !copy_static(&copy, source, &self.process.modules, &raw_frame) => Some(text),
            _ => None,
        }
    }

    /// The property a write to `source` assigns through its setter (step 5), read fresh: a
    /// row of an object or of its static members, or a `setExpression` naming a property.
    /// `None` for a field, a local, an element, or a property with no setter, which are
    /// written (or refused) as before.
    fn setter_for(&mut self, source: &Source) -> Result<Option<eval::getter::Setter>> {
        match source {
            Source::Member { parent, name } => {
                let raw_frame = self.frames[parent.frame()].1.frame.clone();
                let value = match self.resolve(parent) {
                    Err(Error::Copy(_)) => return Ok(None),
                    other => other?,
                };
                eval::getter::setter_of(&value, name, &self.process.modules, Some(&raw_frame))
            }
            Source::Expression { frame, expression } => eval::setter_target(expression, &self.frames[*frame].1, &self.process.modules),
            _ => Ok(None),
        }
    }

    /// The text of the string an assignment of `text` stores, when it is a string the
    /// program does not hold -- a literal, or an expression the evaluator computed a string
    /// for (`"a" + b`) -- and so needs a new string object made in the program (step 5).
    /// `None` for everything else, which `assign` writes or refuses as before.
    fn string_to_make(&mut self, frame: usize, text: &str) -> Option<String> {
        if let Some(literal) = eval::string_literal(text) {
            return Some(literal);
        }
        // `values::is_literal` takes anything that starts with a quote for a string literal;
        // `"a" + "b"` is an expression.
        if values::is_literal(text) && !text.trim_start().starts_with('"') {
            return None;
        }
        match self.resolve(&Source::Expression { frame, expression: text.to_string() }) {
            Err(Error::Synthetic { value, type_name }) if type_name == "string" => eval::string_literal(&value),
            _ => None,
        }
    }

    /// The user-defined implicit conversion an assignment of `text` to `target` runs (C#
    /// 10.5.4, `eval::conversion`), where the value's type or the target's is one of the
    /// program's own classes or structs and no standard conversion exists between them.
    /// `None` for everything else, which `assign` writes or refuses as before; `Err` for an
    /// ambiguous conversion (CS0457).
    fn user_conversion(&mut self, frame: usize, target: &ComPtr<ICorDebugValue>, text: &str) -> Result<Option<eval::conversion::Operator>> {
        use eval::conversion::{self, SourceType};
        let text = text.trim();
        if text == "null" {
            return Ok(None);
        }
        // The value's type -- with its base classes, and its live type for the operators it
        // and its bases declare, where the program holds it.
        let (source, live_ty) = match values::literal_type(text) {
            Some((name, constant)) => (SourceType { name: name.to_string(), bases: Vec::new(), constant }, None),
            None if values::is_literal(text) => return Ok(None),
            None => match self.resolve(&Source::Expression { frame, expression: text.to_string() }) {
                Ok(v) => {
                    if values::is_null_reference(&v) {
                        return Ok(None);
                    }
                    let peeled = values::peel(&v)?;
                    let modules = &self.process.modules;
                    let name = crate::types::type_name(&peeled.ty, modules).unwrap_or_default();
                    let bases = values::hierarchy(&peeled.ty, modules)?.iter().skip(1).filter_map(|(t, ..)| crate::types::type_name(t, modules).ok()).collect();
                    (SourceType { name, bases, constant: None }, Some(peeled.ty))
                }
                Err(Error::Synthetic { type_name, .. }) => (SourceType { name: type_name, bases: Vec::new(), constant: None }, None),
                // Not a value: `assign` says why, as before.
                Err(_) => return Ok(None),
            },
        };
        let modules = &self.process.modules;
        let target = values::peel(target)?;
        let target_name = crate::types::type_name(&target.ty, modules).unwrap_or_default();
        if !conversion::user_type(&source.name) && !conversion::user_type(&target_name) {
            return Ok(None);
        }
        if conversion::standard(&source, &target_name) {
            return Ok(None);
        }
        // `D`: the value's type and its bases, then the target's type.
        let mut declaring: Vec<(usize, u32)> = Vec::new();
        if let Some(ty) = &live_ty {
            if conversion::user_type(&source.name) {
                for (_, _, module_idx, td) in values::hierarchy(ty, modules)? {
                    declaring.push((module_idx, td));
                }
            }
        }
        if conversion::user_type(&target_name) {
            if let Some((_, _, module_idx, td)) = values::hierarchy(&target.ty, modules)?.into_iter().next() {
                if !declaring.contains(&(module_idx, td)) {
                    declaring.push((module_idx, td));
                }
            }
        }
        let mut operators = Vec::new();
        for (module_idx, td) in declaring {
            let Some(module) = modules.get(module_idx) else { continue };
            operators.extend(conversion::implicit_operators(module, td, modules)?);
        }
        conversion::choose(operators, &source, &target_name).map_err(Error::Message)
    }

    /// `completions` (`completions.rs`): the names the cursor can complete, from metadata and
    /// from values the program holds -- the receiver is resolved as a plain read, which makes
    /// no call in any mode (no replay is open), so a receiver that needs one completes
    /// nothing.
    fn completions(&mut self, frame_id: Option<u32>, text: &str, column: usize) -> Result<Vec<crate::completions::CompletionItem>> {
        use crate::completions::{self as c, Members};
        let idx = match frame_id {
            Some(id) => self.frame_index(id).ok_or_else(|| Error::State("unknown or stale frameId".into()))?,
            None => {
                let tid = self.thread_id;
                *self.walk(tid)?.first().ok_or_else(|| Error::State("no frame to complete in".into()))?
            }
        };
        let cursor = c::cursor(text, column);
        let mut names = std::collections::BTreeMap::new();
        let modules = &self.process.modules;
        let declaring = self.frames[idx].1.declaring_class().and_then(|class| modules.for_class(&class).ok().map(|(m, td)| (m.metadata.type_def_full_name(td).unwrap_or_default(), class)));
        match cursor.receiver.clone() {
            Some(receiver) => match self.resolve(&Source::Expression { frame: idx, expression: receiver.clone() }) {
                Ok(v) => {
                    let peeled = values::peel(&v)?;
                    if !peeled.is_null {
                        c::members_of_type(&peeled.ty, Members::Instance, &self.process.modules, &mut names);
                    }
                }
                // A struct copy: its type's members, as a live struct's (its properties and
                // methods run against the copy since 2026-10-24).
                Err(Error::Copy(copy)) => c::members_of_type(&copy.ty, Members::Instance, &self.process.modules, &mut names),
                Err(Error::Synthetic { type_name, .. }) if type_name == "string" => {
                    if let Ok(ty) = eval::instantiate::named_type("System.String", &self.process.modules) {
                        c::members_of_type(&ty, Members::Instance, &self.process.modules, &mut names);
                    }
                }
                // Not a value: a type, by its full name or relative to the frame's namespace.
                Err(_) => {
                    let namespace = declaring.as_ref().and_then(|(full, _)| full.rsplit_once('.').map(|(ns, _)| ns.to_string()));
                    let candidates = [Some(receiver.clone()), namespace.map(|ns| format!("{ns}.{receiver}"))];
                    for candidate in candidates.into_iter().flatten() {
                        if let Ok(ty) = eval::instantiate::named_type(&candidate, &self.process.modules) {
                            c::members_of_type(&ty, Members::Static, &self.process.modules, &mut names);
                            break;
                        }
                    }
                }
            },
            None => {
                for (name, value) in frames::locals(&self.frames[idx].1, &self.process.modules).unwrap_or_default() {
                    if name == "this" {
                        if let Ok(peeled) = values::peel(&value) {
                            c::members_of_type(&peeled.ty, Members::Instance, &self.process.modules, &mut names);
                        }
                    }
                    // Not the debugger's own rows: `$returnValue`, `Square returned`.
                    if !name.starts_with('$') && !name.contains(' ') {
                        names.insert(name, "variable");
                    }
                }
                if let Some((_, class)) = &declaring {
                    if let Ok((module, td)) = self.process.modules.for_class(class) {
                        c::members_of_type_def(module, td, Members::Static, &mut names);
                    }
                }
            }
        }
        Ok(c::items(names, &cursor))
    }

    /// The path to a named child of a node, for a `setVariable`.
    fn child_source(&mut self, reference: u32, name: &str) -> Result<Source> {
        match self.values.get(reference).cloned() {
            None => Err(Error::State("unknown or stale variablesReference".into())),
            // The debugger's own rows are read-only: `$returnValue` is a register the
            // runtime read for us, and writing it would change the value the program is
            // about to use without any line of it saying so.
            // So are a step over's `<Type>.<Method> returned` rows (`returns.rs`).
            Some(Node::Locals { frame }) if name.starts_with('$') || self.frames.get(frame).is_some_and(|(_, f)| f.pseudo.iter().any(|(n, _)| n == name)) => {
                Err(Error::Message(format!("'{name}' is the debugger's own variable and cannot be set")))
            }
            Some(Node::Locals { frame }) => Ok(Source::Local { frame, name: name.to_string() }),
            Some(Node::Registers { .. }) => Err(registers::refuse_set(name)),
            Some(Node::Object { source, .. }) => {
                // If this node is presented as a collection view, its children are not its
                // fields, and the path a set follows has to be the one the read came back
                // on (`values::view_child_source`).
                let resolved = match self.resolve(&source) {
                    // A struct copy's field: the write is refused at the target (CS1612).
                    Err(Error::Copy(_)) => return Ok(Source::Member { parent: Box::new(source), name: name.to_string() }),
                    other => other?,
                };
                if let Some(child) = values::view_child_source(&source, &resolved, name, &self.process.modules)? {
                    return Ok(child);
                }
                Ok(Source::Member { parent: Box::new(source), name: name.to_string() })
            }
            Some(Node::Statics { source, .. }) | Some(Node::Raw { source, .. }) => Ok(Source::Member { parent: Box::new(source), name: name.to_string() }),
            // A lazy node's one child is the value it offered, under the same name.
            Some(Node::Lazy { source, name: own, .. }) if own == name => Ok(source),
            Some(Node::Lazy { .. }) => Err(Error::Message(format!("'{name}' is not the value this node offers"))),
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
        let Stopped { process, controller, frames, values, step_returned, .. } = self;
        drop(frames);
        drop(values);
        crate::returns::release(step_returned);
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
    /// The file `program_symbols` was read from.
    program_pdb: Option<PathBuf>,
    launch_cfg: Option<LaunchConfig>,
    /// Set before launch and replaced whole by each `setExceptionBreakpoints`; none by
    /// default, so without a client's say-so only an unhandled exception stops.
    exception_filters: ExceptionFilters,
    /// Requests that arrived while a func-eval was pumping events; answered after it.
    postponed: Vec<Msg>,
    /// The trace a `Request::Trace` is collecting, while it runs (`agent.rs`).
    trace: Option<TraceRun>,
    /// A func-eval is pumping events: a breakpoint hit whose gates may make calls cannot run
    /// them now, and is deferred (`Process::deferred_gates`).
    evaluating: bool,
    /// Every target `gotoTargets` has handed out; a target's id is its index plus one. Code
    /// locations, so durable: an id stays good across stops (`goto.rs`).
    goto_places: Vec<GotoPlace>,
    /// A `restart` is ending the old process (`emit`).
    restarting: bool,
    /// DAP `cancel`, shared with [`Engine`].
    cancel: std::sync::Arc<Cancel>,
    /// What the session may fetch, from the last `SymbolSettings` request.
    symbol_settings: crate::symbols::SymbolSettings,
    /// From the last `AutoAttachChildren` request: watch the debuggee's children.
    watch_children: bool,
    /// The watcher of the debuggee's children while it runs (`children.rs`).
    children: Option<crate::children::Watcher>,
    /// Set by the launched debuggee's output forwarder once its stdout and stderr have both
    /// closed and everything read from them is in `msgs` (`drain_output`). `None` for an
    /// attach, whose output was never ours.
    output_closed: Option<OutputClosed>,
}

/// Whether a launched debuggee's output has all been forwarded, and the signal that says so.
type OutputClosed = std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>;

/// How long an exit waits for the debuggee's last output: its pipes close with it, unless
/// a process it started still holds them, which is what the bound is for.
const OUTPUT_DRAIN: Duration = Duration::from_secs(2);

/// A trace being collected (`Request::Trace`): its breakpoint id, what to evaluate, and
/// what it has so far.
struct TraceRun {
    id: u32,
    expressions: Vec<String>,
    max_hits: usize,
    rows: Vec<crate::agent::TraceRow>,
    /// Set by the hit, the exit or the failed condition that ended it.
    end: Option<crate::agent::TraceEnd>,
}

/// A breakpoint hit whose gates may make calls in the program: the thread that hit it and
/// the ids bound there, in the order `bookkeeping` found them.
struct GateWork {
    thread: ComPtr<ICorDebugThread>,
    ids: Vec<u32>,
}

/// What a hit's gates (or the stops and gates held behind it) decided, with the process and
/// the controller the next `Continue` belongs to -- a func-eval's last callback's, when one
/// ran. `None` when the program went away while one ran.
type Gated = Option<(Process, ComPtr<ICorDebugController>, Option<(ComPtr<ICorDebugThread>, StopReason)>)>;

impl Controller {
    fn new(shim: DbgShim, msgs: Receiver<Msg>, tx: Sender<Msg>, events: Sender<DebugEvent>, cancel: std::sync::Arc<Cancel>) -> Self {
        Self {
            shim,
            cancel,
            msgs,
            tx,
            events,
            state: State::Idle,
            config_done: false,
            generation: 0,
            breakpoints: Breakpoints::default(),
            program_symbols: None,
            program_pdb: None,
            launch_cfg: None,
            exception_filters: ExceptionFilters::default(),
            postponed: Vec::new(),
            output_closed: None,
            trace: None,
            evaluating: false,
            goto_places: Vec::new(),
            restarting: false,
            symbol_settings: Default::default(),
            watch_children: false,
            children: None,
        }
    }

    fn run(mut self) {
        while let Ok(msg) = self.msgs.recv() {
            self.dispatch(msg);
        }
    }

    fn dispatch(&mut self, msg: Msg) {
        match msg {
            Msg::Event(ev) => {
                self.handle_event(ev);
                // A request that arrived while a breakpoint condition's func-eval ran.
                while !self.postponed.is_empty() {
                    let next = self.postponed.remove(0);
                    self.dispatch(next);
                }
            }
            Msg::Request(req, reply, ticket) => {
                use std::sync::atomic::Ordering::SeqCst;
                self.cancel.running.store(ticket, SeqCst);
                let r = if self.cancel.requested() { Err(Error::Message(CANCELLED.into())) } else { self.handle_request(req) };
                self.cancel.running.store(0, SeqCst);
                let _ = reply.send(r);
                // A request another client sent while this one's func-eval ran.
                while !self.postponed.is_empty() {
                    let next = self.postponed.remove(0);
                    self.dispatch(next);
                }
            }
            Msg::Output(chunk) => {
                let _ = self.events.send(DebugEvent::Output(chunk));
            }
        }
    }

    fn emit(&self, ev: DebugEvent) {
        // A restart ends one process and starts the next in the same session: the client
        // must not hear that the session is over (`restart`).
        if self.restarting && matches!(ev, DebugEvent::Exited { .. } | DebugEvent::Terminated) {
            return;
        }
        let _ = self.events.send(ev);
    }

    /// DAP `restart` (`supportsRestartRequest`): the program ended and started again in the
    /// same session, with the configuration the client sends (`launch`), or, for a session
    /// that attached, detached and attached again to the same process (`attach`, `None`).
    /// What the client set -- breakpoints, function breakpoints, exception filters -- is
    /// kept and binds again as modules load, with hit counts starting over, because DAP's
    /// restart sends none of it again; `configurationDone` stands, so the new process is not
    /// held for it. What belonged to the old process goes: bindings, instruction breakpoints
    /// (native offsets of code that no longer exists), a trace, goto targets. The old
    /// process's `exited` and `terminated` are not sent: to the client the session goes on.
    fn restart(&mut self, launch: Option<LaunchConfig>) -> Result<Reply> {
        let attached = match &self.state {
            State::Running(p) => p.by_pid.then(|| pid_of(&p.attached.process)).flatten().map(|pid| (pid, p.cfg.clone())),
            State::Stopped(s) => s.process.by_pid.then(|| pid_of(&s.process.attached.process)).flatten().map(|pid| (pid, s.process.cfg.clone())),
            _ => None,
        };
        self.restarting = true;
        self.disconnect(attached.is_none());
        self.restarting = false;
        self.breakpoints.forget_process();
        self.goto_places.clear();
        self.state = State::Idle;
        match (launch, attached) {
            (Some(cfg), None) => self.launch(cfg, None),
            (_, Some((pid, cfg))) => self.attach(pid, cfg.just_my_code, cfg.step_filtering, cfg.func_eval),
            (None, None) => Err(Error::State("restart needs the launch configuration".into())),
        }
    }

    // -------------------------------------------------------------- continue

    /// The only place `Continue` is called. Refuses on a callback thread, which is the
    /// failure mode of `NEXT.md` hard-won fact 1.
    fn continue_on(&self, controller: &ComPtr<ICorDebugController>) -> Result<()> {
        guard_not_in_callback()?;
        let r = com_call!(controller, Continue, 0);
        trace(|| format!("Continue -> {:?}", r.as_ref().err()));
        r?;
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
        trace(|| {
            let name = format!("{kind:?}");
            let name = name.split(|c: char| !c.is_alphanumeric()).next().unwrap_or("").to_string();
            format!("Event {name} controller={} state={}", controller.is_some(), match &self.state { State::Running(_) => "running", State::Stopped(_) => "stopped", _ => "other" })
        });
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

        // A callback whose `[in]` controller pointer was null still synchronised the
        // runtime and still needs a Continue, or the debuggee stays suspended forever: on
        // macOS/arm64 a pool thread's `NameChange` arrives with a null app domain (its
        // first run there hung every scenario with a continuation on a pool thread). The
        // process is a controller too, and the session always knows it.
        let controller = controller.or_else(|| {
            trace(|| format!("Event with no controller ({kind:?}); continuing on the process"));
            process.attached.process.cast::<ICorDebugController>().ok()
        });
        let mut stop = self.bookkeeping(&mut process, &kind);
        // A hit whose condition or logpoint may make calls (`bookkeeping` left it): its gates
        // run here, with the process in hand; then whatever arrived on other threads while
        // they ran code in the program, before anything resumes it.
        let mut controller = controller;
        if let Some(work) = process.gate_work.take() {
            let Some(held) = controller.take().or_else(|| process.attached.process.cast::<ICorDebugController>().ok()) else {
                self.state = State::Running(process);
                return;
            };
            let Some((p, c, found)) = self.gates_with_calls(process, held, work) else { return };
            let Some((p, c, found)) = (match found {
                Some(found) => Some((p, c, Some(found))),
                None => self.next_held(p, c),
            }) else {
                return;
            };
            process = p;
            controller = Some(c);
            stop = Ok(found);
        }
        // One synchronisation point can arrive as several callbacks, each needing its own
        // Continue: a step that completes on a line with a breakpoint is a Breakpoint
        // callback and a StepComplete. Reporting the first and continuing for the second
        // would hand the client two stops for one, and eat its next step. So while the
        // runtime says more are queued **for the stopping thread**, remember the stop and
        // let that queue drain; the step outranks a breakpoint in the merged reason
        // (`StopReason::outranks`).
        //
        // Per thread, not for the process: two threads released onto one breakpoint hit
        // it at one synchronisation point too, and asking about every thread merged their
        // two hits into one stop by rank -- a tie, so the second thread's hit was simply
        // gone (vscode-smoke's `more` session, 2026-09-28: worker-1 ran through the line
        // worker-0 stopped on). Another thread's callback stays queued in the runtime and
        // the next Continue delivers it, as its own stop.
        if let Ok(Some((thread, reason))) = &stop {
            let mut current = (thread.clone(), reason.clone());
            if let Some((held_thread, held)) = process.pending_stop.take() {
                if same_thread(&held_thread, &current.0) {
                    if held.outranks(&current.1) {
                        current = (held_thread, held);
                    }
                } else {
                    // The runtime's queue interleaved another thread's callback into
                    // this thread's drain. Both are real hits; the held one waits.
                    trace(|| format!("Deferred {held:?} on thread {}", thread_id_of(&held_thread)));
                    process.deferred_stops.push((held_thread, held));
                }
            }
            if queued_for(&process, &current.0) {
                trace(|| format!("Held {:?} on thread {}: callbacks still queued for it", current.1, thread_id_of(&current.0)));
                process.pending_stop = Some(current);
                stop = Ok(None);
            } else {
                stop = Ok(Some(current));
            }
        } else if let (Ok(None), Some((thread, held))) = (&stop, process.pending_stop.take()) {
            if queued_for(&process, &thread) {
                process.pending_stop = Some((thread, held));
            } else {
                stop = Ok(Some((thread, held)));
            }
        }
        match stop {
            Ok(Some((thread, reason))) => {
                let Some(controller) = controller else {
                    self.state = State::Running(process);
                    return;
                };
                self.stop_on(process, thread, controller, reason);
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

    /// Enter the stopped state on `thread`, holding `controller` -- the callback's, which
    /// is not continued until the client resumes -- and tell the client.
    fn stop_on(&mut self, mut process: Process, thread: ComPtr<ICorDebugThread>, controller: ComPtr<ICorDebugController>, reason: StopReason) {
        for s in process.steppers.drain(..) {
            let _ = com_call!(s, Deactivate);
        }
        process.async_step = None;
        let mut thread_id = 0u32;
        let _ = com_call!(thread, GetID, &mut thread_id);
        self.generation += 1;
        let return_value = process.return_value.take();
        // A step over's calls are listed at the step's own stop, on the frame it stepped in;
        // any other stop (a breakpoint or an exception in a callee, a pause, a step that
        // left the method -- which has its own `$returnValue`) drops them. Either way the
        // watch's breakpoints go with it.
        let step_returned = match process.return_watch.take() {
            Some(mut watch) if reason == StopReason::Step && return_value.is_none() && watch.thread_id() == thread_id => {
                let frames = frames::walk(&thread, &process.modules).unwrap_or_default();
                if frames.first().is_some_and(|top| watch.is_frame(top, frames.len())) {
                    watch.take_returned()
                } else {
                    Vec::new()
                }
            }
            _ => Vec::new(),
        };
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
            return_value,
            step_returned,
        };
        self.state = State::Stopped(stopped);
        trace(|| format!("Stopped {reason:?} on thread {thread_id}"));
        self.emit(DebugEvent::Stopped { reason, thread_id });
    }

    /// Update durable state for an event; `Some` means the process should stay stopped
    /// with that thread and reason.
    fn bookkeeping(&mut self, process: &mut Process, kind: &EventKind) -> Result<Option<(ComPtr<ICorDebugThread>, StopReason)>> {
        match kind {
            EventKind::CreateThread { thread, .. } => {
                let mut id = 0u32;
                com_call!(thread, GetID, &mut id)?;
                process.threads.push((id, thread.clone()));
                if !process.by_pid {
                    process.main_thread.get_or_insert(id);
                }
                self.emit(DebugEvent::ThreadStarted(id));
            }
            EventKind::ExitThread { thread, .. } => {
                let mut id = 0u32;
                let _ = com_call!(thread, GetID, &mut id);
                process.threads.retain(|(tid, _)| *tid != id);
                self.emit(DebugEvent::ThreadExited(id));
            }
            EventKind::LoadModule { module, .. } => self.on_load_module(process, module)?,
            EventKind::UnloadModule { module, .. } => {
                if let Some(idx) = process.modules.remove(module) {
                    self.emit(DebugEvent::ModuleRemoved(process.modules.get(idx).unwrap().summary(idx)));
                }
            }
            EventKind::Breakpoint { thread, breakpoint, .. } => {
                // A step over's return-address breakpoint (`returns.rs`): read, never a stop.
                // First, and by COM identity: its offset is native and may equal an IL
                // offset an async step's or a line's breakpoint is matched on.
                if let Some(watch) = process.return_watch.as_mut().filter(|w| w.owns(breakpoint)) {
                    watch.hit(breakpoint, thread, &process.modules);
                    return Ok(None);
                }
                if let Some(outcome) = async_breakpoint(process, thread, breakpoint)? {
                    return Ok(outcome);
                }
                if let Some(entry) = &process.entry_breakpoint {
                    if same_breakpoint(breakpoint, entry) {
                        let _ = com_call!(entry, base.Activate, 0);
                        process.entry_breakpoint = None;
                        return Ok(Some((thread.clone(), StopReason::Entry)));
                    }
                }
                let ids = self.breakpoints.hit_ids(breakpoint, &process.modules);
                // A condition, or a logpoint's holes, may make calls in the program under
                // `onRequest` and `always` (decided by the user 2026-10-20). A call is a
                // func-eval, which needs the process in hand: the hit is left for
                // `handle_event` -- or, while a func-eval is pumping events, for after it.
                // Under `never` nothing runs and the gates are read here, as before.
                let gated = ids.iter().any(|id| self.breakpoints.gate_of(*id).is_some_and(|g| g.condition.is_some() || g.log_message.is_some() || g.trace));
                if gated && process.func_eval.mode != FuncEvalMode::Never {
                    let work = GateWork { thread: thread.clone(), ids };
                    if self.evaluating {
                        trace(|| format!("Breakpoint gates on thread {} deferred: a func-eval is running", thread_id_of(thread)));
                        process.deferred_gates.push(work);
                    } else {
                        process.gate_work = Some(work);
                    }
                    return Ok(None);
                }
                let stop_ids = self.run_gates(
                    &mut (),
                    ids,
                    |_, _, cond| condition_holds(cond, thread, &process.modules),
                    |this, _, id, message| this.log_point(id, message, thread, &process.modules),
                    |_, _, expressions| {
                        let top = frames::top(thread, &process.modules).ok().flatten();
                        (thread_id_of(thread), expressions.iter().map(|e| crate::agent::Cell::from_hole(hole(e, top.as_ref(), &process.modules))).collect())
                    },
                );
                if !stop_ids.is_empty() {
                    return Ok(Some((thread.clone(), self.breakpoint_reason(stop_ids))));
                }
                // Nothing to stop for: every id was gated off, logged, or no longer ours.
            }
            EventKind::StepComplete { thread, reason, .. } => {
                // A step that completed by returning (a step out, or a step over the last
                // line of a method) has stopped at the call's return address, the one place
                // the runtime will read what the callee returned (`$returnValue`). Read it
                // only for the stop that is reported: a follow-up step moves off it.
                process.return_value = None;
                if let Some(mut plan) = process.step_plan.take() {
                    let follow_up = step_follow_up(process, thread, *reason, &plan);
                    trace(|| {
                        let top = frames::walk(thread, &process.modules).ok().and_then(|f| f.into_iter().next());
                        let (name, ip, line) = top.map(|t| (t.name, t.ip, t.line)).unwrap_or_default();
                        format!("StepComplete reason={reason} plan={:?} filtered={} at {name} IL_{ip:04X} line {line} -> {:?}", plan.kind, plan.filtered, follow_up.as_ref().map(|f| f.map(|(k, r, filt)| format!("{k:?} {r:?} filtered={filt}"))))
                    });
                    // A step into a chosen call: where the ordinary step would stop, go on
                        // unless this is the call (`target_follow_up`).
                    let follow_up = match (follow_up, plan.target.as_mut()) {
                        (Ok(None), Some(target)) => Ok(target_follow_up(process, thread, target)),
                        (other, _) => other,
                    };
                    match follow_up {
                        Ok(Some((kind, range, filtered))) => {
                            let stepper = make_stepper(thread, kind, range)?;
                            process.steppers.push(stepper);
                            process.step_plan = Some(StepPlan { kind: plan.kind, start: plan.start, filtered, target: plan.target.clone() });
                            return Ok(None);
                        }
                        Ok(None) => {}
                        Err(e) => eprintln!("hexdbg: step follow-up failed, stopping here: {e}"),
                    }
                }
                if *reason == STEP_RETURN {
                    process.return_value = return_value_after_step_out(thread, &process.modules);
                    trace(|| format!("StepComplete returned; $returnValue {}", if process.return_value.is_some() { "read" } else { "not available" }));
                }
                return Ok(Some((thread.clone(), StopReason::Step)));
            }
            EventKind::Break { thread, .. } => {
                return Ok(Some((thread.clone(), StopReason::Pause)));
            }
            EventKind::Exception { .. } => {
                // The v1 callback. With ICorDebugManagedCallback2 registered the same
                // exception arrives again as `Exception2` with its phase, which is the
                // one acted on; stopping here too would report one exception twice.
                // netcoredbg calls this one obsolete and continues it.
            }
            EventKind::Exception2 { thread, frame, event_type, offset, .. } => {
                if let Some(reason) = self.on_exception(process, thread, frame.as_ref(), *offset, *event_type)? {
                    return Ok(Some((thread.clone(), reason)));
                }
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

    /// A `breakpoint` event that keeps the breakpoint verified and gives it a message:
    /// how a gate that could not be applied is reported, at the stop it takes instead.
    fn breakpoint_says(&self, id: u32, message: String) {
        self.emit(DebugEvent::Breakpoint(BreakpointStatus { id, verified: true, line: self.breakpoints.line_of(id), column: None, message: Some(message), source: None }));
    }

    /// The gates of one breakpoint hit, id by id: the condition first (a hit it refuses is
    /// not a hit at all, so the hit count does not move, which is how VS Code documents the
    /// two), then the hit count, then a logpoint's message. Answers the ids to stop for.
    /// `holds` and `log` read the condition and write the message: with no call (`never`,
    /// from `bookkeeping`) or with calls (`gates_with_calls`, which passes the stop as `cx`).
    fn run_gates<C>(
        &mut self,
        cx: &mut C,
        ids: Vec<u32>,
        mut holds: impl FnMut(&mut Self, &mut C, &str) -> Result<bool>,
        mut log: impl FnMut(&mut Self, &mut C, u32, &str),
        mut collect: impl FnMut(&mut Self, &mut C, &[String]) -> (u32, Vec<crate::agent::Cell>),
    ) -> Vec<u32> {
        let mut stop_ids = Vec::with_capacity(ids.len());
        for id in ids {
            // A breakpoint we no longer own: replaced by a later setBreakpoints.
            let Some(gate) = self.breakpoints.gate_of(id) else { continue };
            if let Some(cond) = &gate.condition {
                match holds(self, cx, cond) {
                    Ok(true) => {}
                    Ok(false) => continue,
                    // A trace's condition the same, its words the trace's end: the client
                    // has no breakpoint by that id to hear them on.
                    Err(e) if gate.trace => {
                        if let Some(t) = self.trace.as_mut() {
                            t.end.get_or_insert(crate::agent::TraceEnd::ConditionFailed(format!("the condition was '{cond}'; the error returned was '{e}'")));
                        }
                        stop_ids.push(id);
                        continue;
                    }
                    Err(e) => {
                        // netcoredbg's answer, and vsdbg's: a condition that cannot be
                        // evaluated stops, and the breakpoint says why, rather than the run
                        // silently passing a breakpoint the user set.
                        let text = format!("The condition for a breakpoint failed to execute. The condition was '{cond}'. The error returned was '{e}'.");
                        self.breakpoint_says(id, text.clone());
                        self.emit(DebugEvent::ConditionFailed { id, text });
                        stop_ids.push(id);
                        continue;
                    }
                }
            }
            let hits = self.breakpoints.count_hit(id);
            match &gate.hit {
                HitGate::None => {}
                HitGate::Some(h) if h.holds(hits) => {}
                HitGate::Some(_) => continue,
                // Said when the breakpoint was set; said again here and the stop taken, the
                // answer a condition that failed gets.
                HitGate::Invalid { .. } => {
                    self.breakpoint_says(id, gate.hit.message().unwrap_or_default());
                    stop_ids.push(id);
                    continue;
                }
            }
            if let Some(message) = &gate.log_message {
                log(self, cx, id, message);
                continue;
            }
            // A trace's hit (`agent.rs`): its row, from the holes a logpoint would fill; a
            // stop only at the hit that fills the last row. A trace that has ended already
            // (another thread's hit at the same synchronisation point) collects nothing.
            if gate.trace {
                let Some(expressions) = self.trace.as_ref().filter(|t| t.id == id && t.end.is_none()).map(|t| t.expressions.clone()) else { continue };
                let (thread_id, cells) = collect(self, cx, &expressions);
                let Some(t) = self.trace.as_mut() else { continue };
                t.rows.push(crate::agent::TraceRow { hit: hits, thread_id, cells });
                if t.rows.len() >= t.max_hits {
                    t.end = Some(crate::agent::TraceEnd::MaxHits);
                    stop_ids.push(id);
                }
                continue;
            }
            stop_ids.push(id);
        }
        stop_ids
    }

    /// A breakpoint hit's gates, run where a condition or a logpoint's hole may make calls
    /// in the program (`EVALUATOR.md` section 8 question 10, decided by the user 2026-10-20:
    /// a condition is the user's own request, and a logpoint's holes follow it). Each is
    /// evaluated as a `repl` evaluate is -- the replay, escalation, type initializers, the
    /// cross-thread wall, the timeout and the abort -- on the hitting thread, with the stop
    /// in hand: the callback has returned (this runs on the controller thread, after
    /// `bookkeeping`), so the `Continue` a func-eval is belongs to the controller, as at a
    /// user's stop. The stop is a temporary one, taken apart again afterwards; its controller
    /// is the last callback's (a func-eval ends on its own `EvalComplete`), which is the one
    /// the caller then continues or stops on.
    /// The reason a stop at breakpoint ids is reported with: an instruction breakpoint's
    /// own when every id is one.
    fn breakpoint_reason(&self, ids: Vec<u32>) -> StopReason {
        if self.breakpoints.all_instructions(&ids) {
            StopReason::InstructionBreakpoint(ids)
        } else {
            StopReason::Breakpoint(ids)
        }
    }

    fn gates_with_calls(&mut self, process: Process, controller: ComPtr<ICorDebugController>, work: GateWork) -> Gated {
        let thread_id = thread_id_of(&work.thread);
        let mut s = Stopped {
            process,
            thread: work.thread.clone(),
            thread_id,
            controller,
            reason: StopReason::Breakpoint(work.ids.clone()),
            generation: self.generation,
            frames: Vec::new(),
            walked: HashMap::new(),
            values: ValueTable::new(self.generation),
            return_value: None,
            step_returned: Vec::new(),
        };
        let stop_ids = self.run_gates(
            &mut s,
            work.ids,
            |this, s, cond| this.condition_with_calls(s, cond),
            |this, s, id, message| this.log_point_with_calls(s, id, message),
            |this, s, expressions| {
                let top = s.walk(s.thread_id).ok().and_then(|f| f.first().copied());
                (s.thread_id, expressions.iter().map(|e| crate::agent::Cell::from_hole(this.hole_with_calls(s, top, e))).collect())
            },
        );
        // The program went away while a condition's call ran: `on_exit` has said so.
        if !matches!(self.state, State::Transition) {
            return None;
        }
        let (process, controller) = s.resume();
        let stop = (!stop_ids.is_empty()).then(|| (work.thread, self.breakpoint_reason(stop_ids)));
        Some((process, controller, stop))
    }

    /// Whether a condition holds, evaluated with calls (`gates_with_calls`).
    fn condition_with_calls(&mut self, s: &mut Stopped, cond: &str) -> Result<bool> {
        let thread_id = s.thread_id;
        let idx = *s.walk(thread_id)?.first().ok_or_else(|| Error::State("no managed frame to evaluate the condition in".into()))?;
        let started = Instant::now();
        let _replay = funceval::ReplayGuard::open();
        let (held, _, _) = self.with_initializers(s, thread_id, Allow::Run, Some(cond), Vec::new(), |s| funceval::with_calls(|| condition::holds(cond, &s.frames[idx].1, &s.process.modules)));
        trace(|| format!("Breakpoint condition '{cond}' on thread {thread_id}: {held:?} in {} us", started.elapsed().as_micros()));
        held
    }

    /// A logpoint's hit with calls (`gates_with_calls`): each `{expr}` is its own request,
    /// evaluated as a `repl` evaluate is and rendered as one is (step 4) -- a `ToString`
    /// override or a `[DebuggerDisplay]` with a body is the value's text, its calls made in
    /// the hole's own replay. `log_point` (`never`) renders with no code run, as before.
    fn log_point_with_calls(&mut self, s: &mut Stopped, id: u32, message: &str) {
        let top = s.walk(s.thread_id).ok().and_then(|f| f.first().copied());
        let text = logpoint::render(message, |expr| self.hole_with_calls(s, top, expr));
        let (source, line) = match top {
            Some(idx) => (s.frames[idx].1.source_path.clone(), Some(s.frames[idx].1.line).filter(|l| *l > 0)),
            None => (None, None),
        };
        self.emit(DebugEvent::Log { text: format!("{text}\n"), source, line: line.or_else(|| self.breakpoints.line_of(id)) });
    }

    /// One logpoint `{hole}` with calls (`log_point_with_calls`), and one cell of a trace's
    /// row (`agent.rs`): evaluated in the frame `top` indexes as a `repl` evaluate is, and
    /// rendered as one is (step 4); the refusal's text where it is refused.
    fn hole_with_calls(&mut self, s: &mut Stopped, top: Option<usize>, expr: &str) -> std::result::Result<String, String> {
        let Some(idx) = top else { return Err("no managed frame to evaluate in".to_string()) };
        let thread_id = s.frames[idx].0;
        with_specifier(expr, |expr| {
            let _replay = funceval::ReplayGuard::open();
            let (read, _, _) = self.with_initializers(s, thread_id, Allow::Run, Some(expr), Vec::new(), |s| {
                let frame = &s.frames[idx].1;
                match funceval::with_calls(|| eval::evaluate(expr, frame, &s.process.modules)) {
                    // A struct copy's presentation, rendered as an evaluate renders it.
                    Err(Error::Copy(copy)) => Ok((funceval::as_rendering(|| values::copy_text(&copy, &s.process.modules, Some(&frame.frame))), copy.type_name.clone())),
                    Err(e) => Err(e),
                    Ok(value) => funceval::as_rendering(|| values::describe(&value, &s.process.modules, Some(&frame.frame))).map(|d| (d.value, d.type_name)),
                }
            });
            match read {
                Ok(read) => Ok(read),
                Err(Error::Synthetic { value, type_name }) => Ok((value, type_name)),
                Err(Error::Copy(copy)) => Ok((copy.text(), copy.type_name)),
                // A throw renders as the watch window's answer for it (section 8 question 4).
                Err(e) => Err(logpoint::hole_failed(expr, &e)),
            }
        })
    }

    /// The hits held while code ran in the program, before the process is resumed: a stop
    /// another thread reported (`deferred_stops`), then a hit whose gates could not run then
    /// (`deferred_gates`), run now -- each thread is still where it hit, since nothing has
    /// resumed the process since. The first that stops is answered; `None` in the third place
    /// when none does.
    fn next_held(&mut self, mut process: Process, mut controller: ComPtr<ICorDebugController>) -> Gated {
        loop {
            if !process.deferred_stops.is_empty() {
                let held = process.deferred_stops.remove(0);
                return Some((process, controller, Some(held)));
            }
            if process.deferred_gates.is_empty() {
                return Some((process, controller, None));
            }
            let work = process.deferred_gates.remove(0);
            trace(|| format!("Breakpoint gates deferred on thread {} run now", thread_id_of(&work.thread)));
            let (p, c, stop) = self.gates_with_calls(process, controller, work)?;
            (process, controller) = (p, c);
            if stop.is_some() {
                return Some((process, controller, stop));
            }
        }
    }

    /// A logpoint's hit: render its message in the stopping thread's top frame, from
    /// inside the callback as a condition is evaluated, and write it. Every `{expr}` goes
    /// through the evaluator `evaluate` uses and is rendered as the value layer renders
    /// a watch; one the evaluator refuses is rendered as its refusal, in braces, so the
    /// line is still written (`logpoint.rs`).
    fn log_point(&self, id: u32, message: &str, thread: &ComPtr<ICorDebugThread>, modules: &Modules) {
        let top = frames::top(thread, modules).ok().flatten();
        let text = logpoint::render(message, |expr| hole(expr, top.as_ref(), modules));
        let (source, line) = match &top {
            Some(frame) => (frame.source_path.clone(), Some(frame.line).filter(|l| *l > 0)),
            None => (None, None),
        };
        self.emit(DebugEvent::Log { text: format!("{text}\n"), source, line: line.or_else(|| self.breakpoints.line_of(id)) });
    }

    /// The modules of the process, whatever state it is in; `None` before a launch.
    fn modules(&self) -> Option<&Modules> {
        match &self.state {
            State::Running(p) => Some(&p.modules),
            State::Stopped(s) => Some(&s.process.modules),
            _ => None,
        }
    }

    fn on_load_module(&mut self, process: &mut Process, raw: &ComPtr<ICorDebugModule>) -> Result<()> {
        let path = crate::metadata::module_name(raw)?;
        let is_program = launch::same_file(Path::new(&path), &process.cfg.program);
        let symbols = if is_program {
            match (self.program_symbols.take(), self.program_pdb.take()) {
                (Some((_, pdb)), Some(pdb_path)) => Some((pdb_path, pdb)),
                _ => None,
            }
        } else {
            None
        };
        let mut module = Module::load(raw.clone(), symbols)?;
        // No symbols beside it: a symbol server or search path may have them, when the
        // configuration names one -- and only with just-my-code off, since with it on a
        // module that is not the user's is never stopped in (`symbols.rs`).
        if module.pdb.is_none() && !module.dynamic && !module.in_memory && !process.cfg.just_my_code {
            let (found, problems) = crate::symbols::find_symbols(Path::new(&module.path), process.modules.symbol_settings());
            for problem in problems {
                self.emit(DebugEvent::Log { text: format!("hexdbg: symbols for {}: {problem}\n", module.name), source: None, line: None });
            }
            if let Some((from, pdb)) = found {
                self.emit(DebugEvent::Log { text: format!("hexdbg: loaded symbols for {} from {}\n", module.name, from.display()), source: None, line: None });
                module.attach_found_symbols(from, pdb);
            }
        }
        module.apply_jmc(process.cfg.just_my_code, process.modules.symbol_settings().suppress_jit_optimizations);
        module.read_optimized();
        let idx = process.modules.add(module);
        self.emit(DebugEvent::Module(process.modules.get(idx).unwrap().summary(idx)));
        for source in process.modules.announce_sources(idx) {
            self.emit(DebugEvent::LoadedSource(source));
        }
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
        self.children = None;
        let code = exit_code(process);
        if let Some(t) = self.trace.as_mut() {
            t.end.get_or_insert(crate::agent::TraceEnd::Exited(code));
        }
        self.state = State::Exited;
        self.drain_output();
        self.emit(DebugEvent::Exited { code });
        self.emit(DebugEvent::Terminated);
    }

    /// Relay what the debuggee wrote before it exited, ahead of the exit: its readers are
    /// threads, and `ExitProcess` can overtake the last lines they have still to read, which
    /// then arrived after `terminated` (a DAP client is gone by then; a test missed them,
    /// 2026-10-26, under load). Waits for both pipes to close (bounded by [`OUTPUT_DRAIN`])
    /// and relays the output queued meanwhile; anything else queued keeps its order behind.
    fn drain_output(&mut self) {
        let Some(closed) = self.output_closed.take() else { return };
        {
            let (done, changed) = &*closed;
            let guard = done.lock().unwrap();
            let _ = changed.wait_timeout_while(guard, OUTPUT_DRAIN, |done| !*done).unwrap();
        }
        while let Ok(msg) = self.msgs.try_recv() {
            match msg {
                Msg::Output(chunk) => {
                    let _ = self.events.send(DebugEvent::Output(chunk));
                }
                other => self.postponed.push(other),
            }
        }
    }

    // -------------------------------------------------------------- requests

    fn handle_request(&mut self, req: Request) -> Result<Reply> {
        match req {
            Request::Launch(cfg) => self.launch(cfg, None),
            Request::LaunchHeld(cfg, held) => self.launch(cfg, Some(held)),
            Request::Attach { pid, just_my_code, step_filtering, func_eval } => self.attach(pid, just_my_code, step_filtering, func_eval),
            Request::Restart { launch } => self.restart(launch),
            Request::SymbolSettings(settings) => {
                self.symbol_settings = settings;
                Ok(Reply::Done)
            }
            Request::AutoAttachChildren(on) => {
                self.watch_children = on;
                Ok(Reply::Done)
            }
            Request::Preferences(preferences) => {
                crate::settings::set_preferences(preferences);
                Ok(Reply::Done)
            }
            Request::FuncEvalSettings => match &self.state {
                State::Running(p) => Ok(Reply::FuncEvalSettings(p.func_eval.clone())),
                State::Stopped(s) => Ok(Reply::FuncEvalSettings(s.process.func_eval.clone())),
                _ => Ok(Reply::FuncEvalSettings(FuncEvalSettings::for_session(&FuncEvalOverrides::default())?)),
            },
            Request::SetBreakpoints { path, breakpoints } => {
                let just_my_code = self.launch_cfg.as_ref().map(|c| c.just_my_code).unwrap_or(true);
                let symbols = self.program_symbols.take();
                let statuses = self.synchronised(|this, modules| this.breakpoints.set_source(&path, &breakpoints, modules, symbols.as_ref(), just_my_code));
                self.program_symbols = symbols;
                Ok(Reply::Breakpoints(statuses))
            }
            Request::SetInstructionBreakpoints(requests) => {
                let statuses = match &mut self.state {
                    State::Stopped(s) => {
                        let tid = s.thread_id;
                        let _ = s.walk(tid);
                        let mut index = crate::disasm::CodeIndex::of_frames(s.frames.iter().map(|(_, f)| f));
                        index.add_all_callees(&s.process.modules);
                        let process = s.process.attached.process.clone();
                        self.breakpoints.set_instructions(&requests, |address| index.site(&process, address))
                    }
                    _ => self.breakpoints.set_instructions(&requests, |address| {
                        Err(format!("0x{address:x}: an instruction breakpoint is bound at a stop, where the engine knows which method's code the address is in"))
                    }),
                };
                Ok(Reply::Breakpoints(statuses))
            }
            Request::SetFunctionBreakpoints(requests) => {
                let statuses = self.synchronised(|this, modules| this.breakpoints.set_functions(&requests, modules));
                Ok(Reply::Breakpoints(statuses))
            }
            Request::RestartFrame { frame_id } => self.restart_frame(frame_id),
            Request::BreakpointLocations { path, line, end_line } => {
                // A read over the symbols, so no stop is needed to answer it.
                let empty = Modules::default();
                let modules = self.modules().unwrap_or(&empty);
                Ok(Reply::BreakpointLocations(Breakpoints::locations(&path, line, end_line, modules, self.program_symbols.as_ref())))
            }
            Request::Modules { start, count } => {
                // Recorded as each module loaded, so no stop is needed to answer.
                let all = self.modules().map(Modules::summaries).unwrap_or_default();
                let total = all.len();
                let modules = all.into_iter().skip(start).take(if count == 0 { usize::MAX } else { count }).collect();
                Ok(Reply::Modules { modules, total })
            }
            Request::LoadedSources => Ok(Reply::Sources(self.modules().map(Modules::loaded_sources).unwrap_or_default())),
            Request::Location { reference } => {
                let s = self.stopped_mut()?;
                s.values.location(reference).cloned().map(Reply::Location).ok_or_else(|| Error::Message(format!("no location has reference {reference} at this stop")))
            }
            Request::Source { reference, path } => {
                let empty = Modules::default();
                Ok(Reply::Source(self.modules().unwrap_or(&empty).source_text(reference, path.as_deref())?))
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
                // Named the way netcoredbg names them: the managed `Thread._name` field
                // when the program set one (the field, not the property: no code runs on
                // a thread that may be anywhere), else "Main Thread" for the first thread
                // the process created, else "<No name>". Read only at a stop; while
                // running the object is not reachable and the fallbacks stand.
                let (process, stopped) = match &self.state {
                    State::Running(p) => (p, false),
                    State::Stopped(s) => (&s.process, true),
                    _ => return Ok(Reply::Threads(Vec::new())),
                };
                let name_of = |id: u32, thread: &ComPtr<ICorDebugThread>| -> String {
                    let named = stopped
                        .then(|| com_get!(thread, GetObject => ICorDebugValue).ok())
                        .flatten()
                        .and_then(|object| values::member(&object, "_name", &process.modules, None).ok())
                        .and_then(|name| values::string_text(&name).ok().flatten())
                        .filter(|name| !name.is_empty());
                    match named {
                        Some(name) => name,
                        None if process.main_thread == Some(id) => "Main Thread".to_string(),
                        None => "<No name>".to_string(),
                    }
                };
                Ok(Reply::Threads(process.threads.iter().map(|(id, thread)| ThreadSummary { id: *id, name: name_of(*id, thread) }).collect()))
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
                            source_reference: info.module.zip(info.document).and_then(|(m, d)| s.process.modules.source_reference(m, d)),
                            line: info.line,
                            column: info.column,
                            end_line: info.end_line,
                            end_column: info.end_column,
                            instruction_pointer: crate::disasm::native_ip(&info.frame),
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
                let mut scopes = vec![Scope { name: "Locals".into(), reference, expensive: false, named: count, presentation_hint: None, partial: false }];
                // `showRegisters` (off by default, so the scopes are exactly what they were). An
                // `[Async]` caller is rebuilt from the heap, not a live frame: it has no
                // registers, and its `frame` is the physical frame it was found from.
                if crate::settings::preferences(|p| p.show_registers) && s.frames[idx].1.logical.is_none() {
                    let read = registers::read(&s.frames[idx].1.frame);
                    let reference = s.values.add(Node::Registers { frame: idx, group: registers::Group::All });
                    let (name, named, partial) = match &read {
                        Ok(r) => (r.scope_name(), r.rows() as u32, !r.complete),
                        // Offered anyway: its expansion says why it cannot be read.
                        Err(_) => ("Registers", 0, false),
                    };
                    scopes.push(Scope { name: name.into(), reference, expensive: false, named, presentation_hint: Some("registers"), partial });
                }
                Ok(Reply::Scopes(scopes))
            }
            Request::Variables { reference, start, count } => {
                // Taken out of the state for the request: a func-eval (`always`, or the
                // expansion of a lazy node) pumps events through `self` while it runs.
                let mut s = self.take_stopped()?;
                let r = self.variables(&mut s, reference, start, count);
                self.put_back(s);
                r.map(Reply::Variables)
            }
            Request::Evaluate { expression, frame_id, context } => {
                let mut s = self.take_stopped()?;
                let r = self.evaluate_formatted(&mut s, expression, frame_id, context);
                self.put_back(s);
                r.map(Reply::Evaluate)
            }
            Request::Completions { frame_id, text, column } => {
                let s = self.stopped_mut()?;
                s.completions(frame_id, &text, column).map(Reply::Completions)
            }
            Request::Formatted { hex, request } => {
                let answer = self.handle_request(*request)?;
                Ok(match answer {
                    Reply::Variables(mut vars) if hex => {
                        format::hex_all(&mut vars);
                        Reply::Variables(vars)
                    }
                    Reply::Evaluate(v) if hex => {
                        let mut one = [v];
                        format::hex_all(&mut one);
                        let [v] = one;
                        Reply::Evaluate(v)
                    }
                    other => other,
                })
            }
            // Step 5 of section 8 question 10: a set is the user's explicit act, so in a mode
            // that makes calls what it needs run in the program runs (a setter, a new
            // string). Under `never` the engine's own path below, refusals word for word.
            Request::SetVariable { reference, name, value } if self.stopped_mut()?.process.func_eval.mode != FuncEvalMode::Never => {
                let mut s = self.take_stopped()?;
                let r = self.set_variable(&mut s, reference, name, value);
                self.put_back(s);
                r.map(Reply::Evaluate)
            }
            Request::SetExpression { expression, value, frame_id } if self.stopped_mut()?.process.func_eval.mode != FuncEvalMode::Never => {
                let mut s = self.take_stopped()?;
                let r = self.set_expression(&mut s, expression, value, frame_id);
                self.put_back(s);
                r.map(Reply::Evaluate)
            }
            Request::SetVariable { reference, name, value } => {
                let s = self.stopped_mut()?;
                let source = s.child_source(reference, &name)?;
                let target = s.resolve_target(&source)?;
                s.assign(&source, &target, &value)?;
                // Re-fetched, so the response is what a fresh read shows, not the handle
                // the write went through.
                let fresh = match s.resolve(&source) {
                    Ok(v) => v,
                    // Written, and the read-back threw: that throw is the answer (section 8 question 4).
                    Err(Error::Thrown(thrown)) => return Ok(Reply::Evaluate(s.thrown_answer(name, source, *thrown))),
                    Err(e) => return Err(e),
                };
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
                let target = match s.resolve_target(&source) {
                    Ok(v) => v,
                    Err(Error::Synthetic { .. }) => return Err(Error::Message(format!("'{expression}' is not assignable"))),
                    Err(e) => return Err(e),
                };
                s.assign(&source, &target, &value)?;
                let fresh = match s.resolve(&source) {
                    Ok(v) => v,
                    // Written, and the read-back threw: that throw is the answer (section 8 question 4).
                    Err(Error::Thrown(thrown)) => return Ok(Reply::Evaluate(s.thrown_answer(expression, source, *thrown))),
                    Err(e) => return Err(e),
                };
                let raw_frame = s.frames[idx].1.frame.clone();
                Ok(Reply::Evaluate(values::variable(expression, &fresh, source, &s.process.modules, &mut s.values, Some(&raw_frame))))
            }
            Request::Continue => self.resume().map(|()| Reply::Done),
            Request::Step { kind, thread_id } => self.step(kind, thread_id),
            Request::StepInstruction { kind, thread_id } => self.step_instruction(kind, thread_id),
            Request::StepInTargets { frame_id } => {
                let s = self.stopped_mut()?;
                let idx = s.frame_index(frame_id).ok_or_else(|| Error::State("unknown or stale frameId".into()))?;
                if s.frames[idx].1.logical.is_some() {
                    return Err(Error::Message(LOGICAL_FRAME_NOT_LIVE.into()));
                }
                let targets = call_targets(&s.frames[idx].1, &s.process);
                Ok(Reply::StepInTargets(targets.into_iter().enumerate().map(|(i, t)| StepInTarget { id: i as u32, label: t.label }).collect()))
            }
            Request::StepInTarget { thread_id, target_id } => self.step_into_target(thread_id, target_id),
            Request::Pause => self.pause().map(|()| Reply::Done),
            Request::Snapshot { thread_id, frames, depth, budget } => {
                let mut s = self.take_stopped()?;
                let r = self.snapshot(&mut s, thread_id, frames, depth, budget);
                self.put_back(s);
                r.map(Reply::Snapshot)
            }
            Request::Trace(spec) => self.trace(spec).map(Reply::Trace),
            Request::Disconnect { terminate } => {
                self.disconnect(terminate);
                Ok(Reply::Done)
            }
            Request::SetExceptionBreakpoints(filters) => {
                self.exception_filters.set(&filters)?;
                Ok(Reply::Done)
            }
            Request::ExceptionInfo { thread_id } => {
                let mut s = self.take_stopped()?;
                let r = self.exception_info(&mut s, thread_id);
                self.put_back(s);
                r.map(Reply::ExceptionInfo)
            }
            Request::GotoTargets { path, line, column } => self.goto_targets(&path, line, column).map(Reply::GotoTargets),
            Request::Goto { thread_id, target_id } => self.goto(thread_id, target_id),
            Request::ReadMemory { address, offset, count } => {
                let s = self.stopped_mut()?;
                memory::read(&s.process.attached.process, address, offset, count).map(Reply::Memory)
            }
            Request::WriteMemory { address, offset, data } => {
                let s = self.stopped_mut()?;
                let (address, bytes) = memory::write(&s.process.attached.process, &mut s.values, &s.process.modules, address, offset, &data)?;
                Ok(Reply::Written { address, bytes })
            }
            Request::Disassemble { address, offset, instruction_offset, count } => {
                let s = self.stopped_mut()?;
                // The stopped thread's frames at least; any other thread the client has
                // walked is known too.
                let tid = s.thread_id;
                s.walk(tid)?;
                let mut index = crate::disasm::CodeIndex::of_frames(s.frames.iter().map(|(_, f)| f));
                crate::disasm::disassemble(&s.process.attached.process, &mut index, &s.process.modules, address, offset, instruction_offset, count).map(Reply::Disassembly)
            }
        }
    }

    /// `continue`: resume from the stop -- or report the next stop held behind it without
    /// resuming, since the process has not run since: another thread's hit from the same
    /// synchronisation point, or one that arrived while code ran in the program (a hit whose
    /// gates were deferred has them run first, `next_held`).
    fn resume(&mut self) -> Result<()> {
        let s = self.take_stopped()?;
        let thread_id = s.thread_id;
        let (process, controller) = s.resume();
        let Some((process, controller, held)) = self.next_held(process, controller) else {
            return Ok(());
        };
        if let Some((thread, reason)) = held {
            self.emit(DebugEvent::Continued { thread_id });
            self.stop_on(process, thread, controller, reason);
            return Ok(());
        }
        self.state = State::Running(process);
        self.continue_on(&controller)?;
        self.emit(DebugEvent::Continued { thread_id });
        Ok(())
    }

    /// `pause`: stop the running process and report it stopped on its first thread.
    fn pause(&mut self) -> Result<()> {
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
        // A pause ends a step over as any stop does: its return watch goes (`stop_on`).
        let mut process = process;
        process.return_watch = None;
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
            return_value: None,
            step_returned: Vec::new(),
        });
        self.emit(DebugEvent::Stopped { reason: StopReason::Pause, thread_id });
        Ok(())
    }

    // -------------------------------------------------------------- the agent surface

    /// `Request::Snapshot` (`agent.rs`): the frames, then each frame's locals as the
    /// variables tree lists them, each row expanded through `variables` -- the request a
    /// client's click sends, under the same func-eval rules -- to `depth` levels below the
    /// locals. A lazy row (an offer the setting made instead of a call) is shown as offered
    /// and not opened, since opening it is what runs the call; `Raw View` and `Static
    /// members` are listed and not opened. Reading stops once the budget is spent.
    fn snapshot(&mut self, s: &mut Stopped, thread_id: Option<u32>, frames: usize, depth: usize, budget: usize) -> Result<String> {
        use crate::agent::{Budget, MIN_SNAPSHOT_BUDGET};
        if budget < MIN_SNAPSHOT_BUDGET {
            return Err(Error::Message(format!("a snapshot's budget is at least {MIN_SNAPSHOT_BUDGET} characters; {budget} was asked for")));
        }
        let thread_id = thread_id.unwrap_or(s.thread_id);
        let indices = s.walk(thread_id)?;
        let shown = frames.min(indices.len());
        let mut out = Budget::new(budget);
        let stop = if thread_id == s.thread_id { format!(" stopped ({})", reason_text(&s.reason)) } else { String::new() };
        out.line(format!("thread {thread_id}{stop}; {shown} of {} frames, depth {depth}", indices.len()));
        for (n, &idx) in indices.iter().take(frames).enumerate() {
            let info = &s.frames[idx].1;
            let at = match &info.source_path {
                Some(path) if info.line > 0 => format!(" at {path}:{}", info.line),
                _ => String::new(),
            };
            if !out.line(format!("#{n} {}{at}", info.name)) {
                break;
            }
            let reference = s.values.add(Node::Locals { frame: idx });
            match self.variables(s, reference, 0, None) {
                Ok(locals) => self.snapshot_rows(s, &locals, 1, depth, &mut out),
                Err(e) => {
                    out.line(format!("  <unavailable: {e}>"));
                }
            }
            if out.full() {
                break;
            }
        }
        Ok(out.finish())
    }

    fn snapshot_rows(&mut self, s: &mut Stopped, rows: &[Variable], level: usize, depth: usize, out: &mut crate::agent::Budget) {
        use crate::agent::{variable_line, SNAPSHOT_CHILDREN};
        for v in rows {
            let grouping = v.type_name.is_empty() && v.value.is_empty() && (v.name == "Raw View" || v.name == "Static members");
            let open = v.reference != 0 && !v.lazy && !grouping && level <= depth;
            if !out.line(variable_line(level, &v.name, &v.type_name, &v.value, v.reference != 0 && !open, v.lazy)) {
                return;
            }
            if !open {
                continue;
            }
            match self.variables(s, v.reference, 0, Some(SNAPSHOT_CHILDREN)) {
                Ok(children) => {
                    let listed = children.len().min(SNAPSHOT_CHILDREN);
                    self.snapshot_rows(s, &children[..listed], level + 1, depth, out);
                    let elements = v.indexed.map_or(0, |n| n as usize);
                    let unlisted = (children.len() - listed).max(elements.saturating_sub(SNAPSHOT_CHILDREN));
                    if unlisted > 0 && !out.full() {
                        out.line(format!("{}... ({unlisted} more not shown)", "  ".repeat(level + 1)));
                    }
                }
                Err(e) => {
                    out.line(format!("{}<unavailable: {e}>", "  ".repeat(level + 1)));
                }
            }
            if out.full() {
                return;
            }
        }
    }

    /// `Request::Trace` (`agent.rs`): bind the line as a breakpoint whose gate collects a
    /// row (`run_gates`), resume, and pump events here until the trace ends -- the rows full
    /// (the program stopped at that hit), the program gone, another stop, the timeout or a
    /// cancel (the program paused) -- then unbind it and answer the table.
    fn trace(&mut self, spec: crate::agent::TraceSpec) -> Result<crate::agent::TraceTable> {
        use crate::agent::{TraceTable, MAX_TRACE_HITS};
        if spec.max_hits == 0 || spec.max_hits > MAX_TRACE_HITS {
            return Err(Error::Message(format!("a trace's max_hits is from 1 to {MAX_TRACE_HITS}; {} was asked for", spec.max_hits)));
        }
        let stopped = match &self.state {
            State::Stopped(_) => true,
            State::Running(_) if self.config_done => false,
            State::Running(_) => return Err(Error::State("the program is held for configuration; send configurationDone before a trace".into())),
            _ => return Err(Error::State("no program to trace: launch or attach first".into())),
        };
        let just_my_code = self.launch_cfg.as_ref().map(|c| c.just_my_code).unwrap_or(true);
        let symbols = self.program_symbols.take();
        let condition = spec.condition.clone().filter(|c| !c.trim().is_empty());
        let status = self.synchronised(|this, modules| this.breakpoints.set_trace(&spec.path, spec.line, condition, modules, symbols.as_ref(), just_my_code));
        self.program_symbols = symbols;
        if !status.verified {
            self.synchronised(|this, _| this.breakpoints.clear_trace());
            return Err(Error::Message(format!("{}:{} cannot be traced: {}", spec.path, spec.line, status.message.unwrap_or_else(|| "the line does not bind".into()))));
        }
        self.trace = Some(TraceRun { id: status.id, expressions: spec.expressions.clone(), max_hits: spec.max_hits, rows: Vec::new(), end: None });
        let ran = self.run_trace(stopped, spec.timeout);
        self.synchronised(|this, _| this.breakpoints.clear_trace());
        let run = self.trace.take().expect("the trace's own state");
        ran?;
        Ok(TraceTable {
            source: status.source.unwrap_or(spec.path),
            line: status.line.unwrap_or(spec.line),
            expressions: run.expressions,
            rows: run.rows,
            end: run.end.unwrap_or(crate::agent::TraceEnd::Exited(0)),
        })
    }

    fn run_trace(&mut self, stopped: bool, timeout: Duration) -> Result<()> {
        use crate::agent::TraceEnd;
        if stopped {
            self.resume()?;
        }
        let deadline = Instant::now() + timeout;
        loop {
            let ended = match &self.state {
                State::Stopped(s) => Some(TraceEnd::Stopped(reason_text(&s.reason))),
                // `on_exit` has recorded the code.
                State::Exited | State::Idle => Some(TraceEnd::Exited(0)),
                _ => None,
            };
            if let Some(end) = ended {
                self.trace.as_mut().expect("a trace").end.get_or_insert(end);
                return Ok(());
            }
            let interrupted = if self.cancel.requested() {
                Some(TraceEnd::Cancelled)
            } else if Instant::now() >= deadline {
                Some(TraceEnd::TimedOut)
            } else {
                None
            };
            if let Some(end) = interrupted {
                self.trace.as_mut().expect("a trace").end = Some(end);
                return self.pause();
            }
            let left = deadline.saturating_duration_since(Instant::now());
            match self.msgs.recv_timeout(left.min(CANCEL_POLL)) {
                Ok(Msg::Event(ev)) => self.handle_event(ev),
                Ok(Msg::Output(chunk)) => self.emit(DebugEvent::Output(chunk)),
                Ok(request @ Msg::Request(..)) => self.postponed.push(request),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err(Error::State("the engine's channel closed during a trace".into())),
            }
        }
    }

    // -------------------------------------------------------------- set next statement

    /// DAP `gotoTargets`. The request names a line and no thread, and VS Code's "Jump to
    /// Cursor" then sends `goto` for the thread of the frame it has focused, which is the
    /// stopped thread unless the user picked another; so the stopped thread's top method is
    /// preferred: when it has a statement on the line, only its statements are offered, and
    /// a line a lambda shares with the statement around it offers the one `goto` can move
    /// to. Otherwise every method's statements on the line are, for a thread stopped in one
    /// of them, and `goto` refuses the rest by name. VS Code sends the cursor's column, and
    /// lists the targets for a pick when there is more than one; a column inside a
    /// statement answers that statement alone, so a cursor on `i++` of a `for` header moves
    /// there without asking.
    fn goto_targets(&mut self, path: &str, line: u32, column: Option<u32>) -> Result<Vec<GotoTarget>> {
        let current = match &mut self.state {
            State::Stopped(s) => {
                let tid = s.thread_id;
                s.walk(tid).ok().and_then(|indices| indices.first().copied()).and_then(|i| {
                    let f = &s.frames[i].1;
                    f.module.map(|m| (m, f.method_token))
                })
            }
            _ => None,
        };
        let modules = self.modules().ok_or_else(|| Error::State("no program is running; a goto target is a place in its loaded code".into()))?;
        let mut found: Vec<(GotoPlace, Option<std::rc::Rc<String>>)> = Vec::new();
        for (module_idx, doc) in modules.find_document(path) {
            let Some(pdb) = modules.get(module_idx).and_then(|m| m.pdb.as_ref()) else { continue };
            let source = pdb.documents().get(doc).and_then(|d| std::fs::read_to_string(&d.name).ok()).map(std::rc::Rc::new);
            for (token, point) in pdb.statements_on_line(doc, line) {
                found.push((GotoPlace::new(modules, module_idx, token, point), source.clone()));
            }
        }
        if let Some((module, token)) = current {
            if found.iter().any(|(p, _)| (p.module, p.method_token) == (module, token)) {
                found.retain(|(p, _)| (p.module, p.method_token) == (module, token));
            }
        }
        if let Some(column) = column {
            // The innermost statement the cursor is in, when it is in one.
            let inner = found
                .iter()
                .filter(|(p, _)| goto::covers(&p.point, line, column))
                .min_by_key(|(p, _)| (p.point.end_line - p.point.start_line, p.point.end_column as i64 - p.point.start_column as i64))
                .map(|(p, _)| p.clone());
            if let Some(inner) = inner {
                found.retain(|(p, _)| p.same_place(&inner));
            }
        }
        let several_methods = found.windows(2).any(|w| (w[0].0.module, w[0].0.method_token) != (w[1].0.module, w[1].0.method_token));
        let mut targets = Vec::with_capacity(found.len());
        for (place, source) in found {
            let label = place.label(source.as_deref().map(String::as_str), several_methods);
            let id = match self.goto_places.iter().position(|p| p.same_place(&place)) {
                Some(i) => i + 1,
                None => {
                    self.goto_places.push(place.clone());
                    self.goto_places.len()
                }
            };
            targets.push(place.target(id as u32, label));
        }
        Ok(targets)
    }

    /// DAP `goto`: move a thread's next statement to a target, then report the stop again.
    ///
    /// Only within the method the thread is stopped in, and only its top frame: `SetIP` is
    /// the runtime's for the leaf frame (`CordbJITILFrame::SetIP` refuses any other with
    /// `CORDBG_E_SET_IP_NOT_ALLOWED_ON_NONLEAF_FRAME`), and a target in another method is
    /// refused here, by name, before the runtime is asked. `CanSetIP` first, and its refusal
    /// is the answer, named and in words (`goto::refusal`); a success it qualifies
    /// (`CORDBG_S_BAD_START_SEQUENCE_POINT`, a thread stopped mid-statement) moves the thread
    /// and says so in the console.
    ///
    /// The process does not run: the stop stays, with its controller, and is re-established
    /// as a new one. `SetIP` throws the thread's frames away in the runtime
    /// (`CordbThread::SetIP` ends in `CleanupStack`), so every frame and value handle the
    /// stop holds goes, the generation moves on so every `frameId` and `variablesReference`
    /// the client holds answers stale rather than with a value read from a neutered frame,
    /// and `$returnValue` goes with the call site it belonged to. Then `stopped` with reason
    /// `goto`, after the response (DAP: "the debug adapter first sends the response and then
    /// a stopped event"; the DAP layer holds the wire for it).
    fn goto(&mut self, thread_id: u32, target_id: u32) -> Result<Reply> {
        let place = (target_id as usize)
            .checked_sub(1)
            .and_then(|i| self.goto_places.get(i))
            .cloned()
            .ok_or_else(|| Error::Message(format!("no goto target {target_id}; gotoTargets hands out the ids")))?;
        self.set_next_statement(thread_id, place, StopReason::Goto)
    }

    /// DAP `restartFrame` (`supportsRestartFrame`), honestly: the top frame of a thread only,
    /// moved to its method's first statement by `goto`'s `SetIP`, and the stop re-established
    /// with reason `restart`. Its locals keep the values they have -- nothing re-runs their
    /// initialisers -- and its arguments are as the method left them. A deeper frame is
    /// refused: the runtime moves the leaf frame only (`CordbJITILFrame::SetIP`), and
    /// ICorDebug has no way to drop the frames above one without running them.
    fn restart_frame(&mut self, frame_id: u32) -> Result<Reply> {
        let s = self.stopped_mut()?;
        let idx = s.frame_index(frame_id).ok_or_else(|| Error::State("unknown or stale frameId".into()))?;
        let tid = s.frames[idx].0;
        if s.walk(tid)?.first().copied() != Some(idx) {
            return Err(Error::Message(format!(
                "Only the top frame of a thread can be restarted: the runtime moves the leaf frame alone, and the frames above {} cannot be dropped without running them. Step out to it, then restart it.",
                s.frames[idx].1.name
            )));
        }
        let frame = &s.frames[idx].1;
        let module = frame.module.ok_or_else(|| Error::Message(format!("{} has no module the debugger knows", frame.name)))?;
        let point = s
            .process
            .modules
            .get(module)
            .and_then(|m| m.pdb.as_ref())
            .and_then(|pdb| pdb.sequence_points(frame.method_token).iter().filter(|p| !p.hidden).min_by_key(|p| p.il_offset).copied())
            .ok_or_else(|| Error::Message(format!("{} has no symbols to find its first statement by", frame.name)))?;
        let place = GotoPlace::new(&s.process.modules, module, frame.method_token, point);
        self.set_next_statement(tid, place, StopReason::Restart)
    }

    /// Move `thread_id`'s top frame to `place` (`goto`, `restartFrame`) and re-establish the
    /// stop with `reason`.
    fn set_next_statement(&mut self, thread_id: u32, place: GotoPlace, reason: StopReason) -> Result<Reply> {
        let generation = self.generation + 1;
        let s = self.stopped_mut()?;
        let tid = if thread_id == 0 { s.thread_id } else { thread_id };
        let top = s.walk(tid)?.first().copied().ok_or_else(|| Error::Message(format!("thread {tid} has no managed frame to move")))?;
        let frame = &s.frames[top].1;
        let at = place.position();
        if (frame.module, frame.method_token) != (Some(place.module), place.method_token) {
            return Err(Error::Message(format!(
                "Cannot set the next statement to {at}: it is in {}, and thread {tid} is stopped in {}. The next statement can only be moved within the method a thread is stopped in.",
                place.method, frame.name
            )));
        }
        let il = frame.il_frame.clone().ok_or_else(|| Error::Message(format!("Cannot set the next statement to {at}: the top frame is not an IL frame")))?;
        let can = unsafe { (il.vtbl().CanSetIP)(il.as_raw(), place.il_offset) };
        if can < 0 {
            return Err(Error::Message(format!("Cannot set the next statement to {at}: {}.", goto::refusal(can))));
        }
        let set = unsafe { (il.vtbl().SetIP)(il.as_raw(), place.il_offset) };
        if set < 0 {
            return Err(Error::Message(format!("Cannot set the next statement to {at}: {}.", goto::refusal(set))));
        }
        trace(|| format!("SetIP {} IL_{:04X} on thread {tid}: CanSetIP 0x{can:08X}, SetIP 0x{set:08X}", place.method, place.il_offset));
        let thread = s.process.threads.iter().find(|(id, _)| *id == tid).map(|(_, t)| t.clone()).unwrap_or_else(|| s.thread.clone());
        s.thread = thread;
        s.thread_id = tid;
        s.reason = reason.clone();
        s.generation = generation;
        s.frames.clear();
        s.walked.clear();
        s.values = ValueTable::new(generation);
        s.return_value = None;
        crate::returns::release(std::mem::take(&mut s.step_returned));
        self.generation = generation;
        if let Some(text) = goto::advisory(if can > 0 { can } else { set }) {
            self.emit(DebugEvent::Log { text, source: None, line: None });
        }
        self.emit(DebugEvent::Stopped { reason, thread_id: tid });
        Ok(Reply::Done)
    }

    /// One phase of an exception's dispatch, and whether it is a stop. The decision is
    /// netcoredbg's and sharpdbg's, which agree: `all` stops at the first chance (once,
    /// even when the runtime reports a first chance and then a user-first chance for the
    /// same throw); `user-unhandled` stops when a handler is found outside user code for
    /// an exception that was in user code, and only with just-my-code on, since with it
    /// off nothing is "outside user code"; an unhandled exception always stops, whatever
    /// the filters, because the process is about to die of it. User code is the runtime's
    /// own just-my-code status for the frame's method, which `apply_jmc` set from the
    /// symbols and the debugger attributes.
    fn on_exception(&mut self, process: &mut Process, thread: &ComPtr<ICorDebugThread>, frame: Option<&ComPtr<ICorDebugFrame>>, offset: u32, event_type: CorDebugExceptionCallbackType) -> Result<Option<StopReason>> {
        let mut tid = 0u32;
        com_call!(thread, GetID, &mut tid)?;
        let exception = com_get!(thread, GetCurrentException => ICorDebugValue).ok();
        let full_type_name = exception.as_ref().and_then(|e| values::describe(e, &process.modules, None).ok()).map(|d| d.type_name).unwrap_or_else(|| "<unknown exception>".into());
        let frame_module = || frame.and_then(|f| module_of_frame(f, &process.modules));

        let mode: Option<&'static str> = match event_type {
            DEBUG_EXCEPTION_FIRST_CHANCE => {
                let module = frame_module().unwrap_or_else(|| "<unknown module>".into());
                self.emit(DebugEvent::ExceptionThrown { text: format!("Exception thrown: '{full_type_name}' in {module}") });
                let stop = self.exception_filters.throw_matches(&full_type_name);
                process.exceptions.insert(tid, ExceptionInFlight { reached_user: frame.map(is_user_code_frame).unwrap_or(false), reported_throw: stop, module: frame_module() });
                stop.then_some("always")
            }
            DEBUG_EXCEPTION_USER_FIRST_CHANCE => {
                let matches = self.exception_filters.throw_matches(&full_type_name);
                let module = frame_module();
                let state = process.exceptions.entry(tid).or_insert(ExceptionInFlight { reached_user: false, reported_throw: false, module: None });
                state.reached_user = true;
                if state.module.is_none() {
                    state.module = module;
                }
                let stop = matches && !state.reported_throw;
                state.reported_throw |= stop;
                stop.then_some("always")
            }
            DEBUG_EXCEPTION_CATCH_HANDLER_FOUND => {
                let state = process.exceptions.remove(&tid);
                // The catch Roslyn writes around an `async void` body is in user code but hands
                // the exception on to be rethrown where nothing catches it: not the user's.
                let handler_in_user_code = frame.is_some_and(|f| is_user_code_frame(f) && !is_async_void_builder_catch(f, offset, &process.modules));
                let reached_user = state.as_ref().map(|s| s.reached_user).unwrap_or(false);
                let stop = process.cfg.just_my_code && !handler_in_user_code && reached_user && self.exception_filters.user_unhandled_matches(&full_type_name);
                if stop {
                    // Keep the throw site's module for the description.
                    if let Some(s) = state {
                        process.exceptions.insert(tid, s);
                    }
                }
                stop.then_some("userUnhandled")
            }
            DEBUG_EXCEPTION_UNHANDLED => Some("unhandled"),
            _ => None,
        };
        let Some(mode) = mode else { return Ok(None) };

        let module = process.exceptions.get(&tid).and_then(|s| s.module.clone()).or_else(frame_module).unwrap_or_else(|| "<unknown module>".into());
        if mode != "always" {
            process.exceptions.remove(&tid);
        }
        let details = match &exception {
            Some(e) => exception_details(e, &process.modules, 0),
            None => ExceptionDetails { full_type_name: full_type_name.clone(), type_name: short_type_name(&full_type_name), message: None, inner: None, stack_trace: None },
        };
        // vsdbg's wording, which netcoredbg also uses: the text a client puts in the stop
        // banner, and the description the exception pane shows with the message added.
        let text = match mode {
            "always" => format!("Exception thrown: '{full_type_name}' in {module}"),
            "userUnhandled" => format!("An exception of type '{full_type_name}' occurred in {module} but was not handled in user code"),
            _ => format!("An unhandled exception of type '{full_type_name}' occurred in {module}"),
        };
        let description = exception_description(&text, &details);
        process.exception_info.insert(tid, ExceptionInfo { exception_id: format!("CLR/{full_type_name}"), description, break_mode: mode, details, text: text.clone() });
        Ok(Some(StopReason::Exception { description: text }))
    }

    /// Run a breakpoint change against the loaded modules with the process synchronised.
    /// `ICorDebugCode::CreateBreakpoint` and `Activate` need the process stopped; at a
    /// stop it already is, and while it runs the controller stops it around the change
    /// and lets it go again. `Stop` and `Continue` are counted by the runtime, so a
    /// callback that has already stopped the process (queued for this thread, not yet
    /// handled) keeps its own stop: this pair nets to nothing on top of it. Both calls
    /// happen on the controller thread, never in a callback, which is the invariant
    /// `continue_on` guards. A `Stop` that fails is reported and the change is applied
    /// anyway, so the answer says what bound rather than nothing.
    fn synchronised<T>(&mut self, f: impl FnOnce(&mut Self, &Modules) -> T) -> T {
        let empty = Modules::default();
        // The modules are borrowed out of the state, so the state is taken for the
        // duration and put back; nothing else runs on this thread meanwhile.
        let state = std::mem::replace(&mut self.state, State::Transition);
        let (result, state) = match state {
            // With no module loaded there is nothing to bind against, so nothing to stop
            // for: the request is answered pending and `LoadModule` binds it. That is the
            // whole of an attach's handshake window (the request arrives before
            // `CreateProcess` has), and a `Stop`/`Continue` there was seen to leave a
            // later breakpoint never firing.
            State::Running(p) if p.modules.iter().next().is_none() => {
                let r = f(self, &p.modules);
                (r, State::Running(p))
            }
            State::Running(p) => {
                let raw = p.attached.process.clone();
                let stopped = com_call!(raw, base.Stop, 0);
                if let Err(e) = &stopped {
                    eprintln!("hexdbg: could not stop the process to change breakpoints: {e}");
                }
                let r = f(self, &p.modules);
                if stopped.is_ok() {
                    if let Ok(controller) = raw.cast::<ICorDebugController>() {
                        if let Err(e) = self.continue_on(&controller) {
                            eprintln!("hexdbg: continue after a breakpoint change failed: {e}");
                        }
                    }
                }
                (r, State::Running(p))
            }
            State::Stopped(s) => {
                let r = f(self, &s.process.modules);
                (r, State::Stopped(s))
            }
            other => (f(self, &empty), other),
        };
        self.state = state;
        result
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

    fn launch(&mut self, cfg: LaunchConfig, held: Option<launch::HeldLaunch>) -> Result<Reply> {
        if !matches!(self.state, State::Idle) {
            return Err(Error::State("a program is already being debugged".into()));
        }
        // Before anything starts: a setting that does not parse is the launch's error.
        let func_eval = FuncEvalSettings::for_session(&cfg.func_eval)?;
        funceval::set_mode(func_eval.mode);
        // The program's symbols, read now so breakpoints set before its module loads can
        // be answered with the line they will bind to.
        match ppdb::find_for_assembly(&cfg.program) {
            Ok((pdb_path, pdb)) => {
                self.program_symbols = Some((cfg.program.to_string_lossy().into_owned(), pdb));
                self.program_pdb = Some(pdb_path);
            }
            Err(e) => eprintln!("hexdbg: no symbols for {}: {e}", cfg.program.display()),
        }
        let tx = self.tx.clone();
        let sink: icordebug::callback::EventSink = Box::new(move |e| {
            let _ = tx.send(Msg::Event(e));
        });
        let (otx, orx) = channel::<OutputChunk>();
        let forward = self.tx.clone();
        let closed: OutputClosed = Default::default();
        self.output_closed = Some(closed.clone());
        std::thread::Builder::new()
            .name("hexdbg-output".into())
            .spawn(move || {
                for chunk in orx {
                    if forward.send(Msg::Output(chunk)).is_err() {
                        break;
                    }
                }
                *closed.0.lock().unwrap() = true;
                closed.1.notify_all();
            })
            .map_err(Error::Io)?;
        let attached = match &held {
            Some(held) => launch::launch_held(&self.shim, held, sink)?,
            None => launch::launch(&self.shim, &cfg, sink, otx)?,
        };
        self.watch_children_of(&attached);
        if let Some(pid) = pid_of(&attached.process) {
            self.emit(DebugEvent::Process { pid, launched: true });
        }
        self.launch_cfg = Some(cfg.clone());
        self.state = State::Running(Process {
            attached,
            entry_pending: cfg.stop_at_entry,
            cfg,
            modules: Modules::with_symbols(self.symbol_settings.clone()),
            threads: Vec::new(),
            entry_breakpoint: None,
            held: None,
            steppers: Vec::new(),
            terminating: false,
            main_thread: None,
            by_pid: false,
            exceptions: HashMap::new(),
            exception_info: HashMap::new(),
            pending_stop: None,
            deferred_stops: Vec::new(),
            gate_work: None,
            deferred_gates: Vec::new(),
            step_plan: None,
            async_step: None,
            return_value: None,
            return_watch: None,
            func_eval,
            initialised: HashSet::new(),
            init_failed: HashMap::new(),
        });
        Ok(Reply::Done)
    }

    /// Attach to a running process. The same session as a launch from the first callback
    /// on: `CreateProcess` arrives held until `configurationDone`, every module already
    /// loaded is announced through `LoadModule` (and binds pending breakpoints), and the
    /// process runs. No program path, so no early symbol answers and no entry stop; each
    /// module's PDB is found beside it as it is announced.
    fn attach(&mut self, pid: u32, just_my_code: bool, step_filtering: bool, overrides: FuncEvalOverrides) -> Result<Reply> {
        if !matches!(self.state, State::Idle) {
            return Err(Error::State("a program is already being debugged".into()));
        }
        let func_eval = FuncEvalSettings::for_session(&overrides)?;
        funceval::set_mode(func_eval.mode);
        let tx = self.tx.clone();
        let sink: icordebug::callback::EventSink = Box::new(move |e| {
            let _ = tx.send(Msg::Event(e));
        });
        let attached = launch::attach(&self.shim, pid, sink)?;
        self.watch_children_of(&attached);
        self.emit(DebugEvent::Process { pid, launched: false });
        let cfg = LaunchConfig {
            program: std::path::PathBuf::new(),
            args: Vec::new(),
            cwd: None,
            env: Vec::new(),
            stop_at_entry: false,
            just_my_code,
            step_filtering,
            func_eval: overrides,
        };
        self.launch_cfg = Some(cfg.clone());
        self.state = State::Running(Process {
            attached,
            entry_pending: false,
            cfg,
            modules: Modules::with_symbols(self.symbol_settings.clone()),
            threads: Vec::new(),
            entry_breakpoint: None,
            held: None,
            steppers: Vec::new(),
            terminating: false,
            main_thread: None,
            by_pid: true,
            exceptions: HashMap::new(),
            exception_info: HashMap::new(),
            pending_stop: None,
            deferred_stops: Vec::new(),
            gate_work: None,
            deferred_gates: Vec::new(),
            step_plan: None,
            async_step: None,
            return_value: None,
            return_watch: None,
            func_eval,
            initialised: HashSet::new(),
            init_failed: HashMap::new(),
        });
        Ok(Reply::Done)
    }

    /// Start watching the debuggee's children when the session asked for it. A watcher that
    /// cannot start is said on the console, not the launch's failure: the program itself is
    /// being debugged.
    fn watch_children_of(&mut self, attached: &Attached) {
        self.children = None;
        if !self.watch_children {
            return;
        }
        let mut pid = 0u32;
        let started = com_call!(attached.process, GetID, &mut pid).map_err(Error::from).and_then(|_| crate::children::watch(pid, &self.shim.path, self.events.clone()));
        match started {
            Ok(watcher) => self.children = Some(watcher),
            Err(e) => self.emit(DebugEvent::Output(OutputChunk { stderr: true, text: format!("hexdbg: child processes will not be debugged: {e}\n") })),
        }
    }

    fn step(&mut self, kind: StepKind, thread_id: u32) -> Result<Reply> {
        self.step_toward(kind, thread_id, None)
    }

    /// `stepIn` with a `targetId` (`stepInTargets`): a step in that stops only in that call
    /// of the statement -- through the other calls before it, and at the next statement if
    /// the call is never made.
    fn step_into_target(&mut self, thread_id: u32, target_id: u32) -> Result<Reply> {
        let s = self.stopped_mut()?;
        let tid = if thread_id == 0 { s.thread_id } else { thread_id };
        let top = *s.walk(tid)?.first().ok_or_else(|| Error::State("no frame to step from".into()))?;
        // The physical depth: the plan is checked against `frames::walk`, which has no
        // awaiting callers.
        let depth = s.walk(tid)?.iter().filter(|&&i| s.frames[i].1.logical.is_none()).count();
        let frame = &s.frames[top].1;
        let targets = call_targets(frame, &s.process);
        let skip = targets.iter().take(target_id as usize).filter(|t| targets.get(target_id as usize).is_some_and(|c| c.method == t.method && c.type_name == t.type_name)).count();
        let chosen = targets.into_iter().nth(target_id as usize).ok_or_else(|| Error::Message(format!("no step-in target {target_id} here")))?;
        let range = statement_range(frame, &s.process.modules).ok_or_else(|| Error::Message("the frame has no statement to step in from".into()))?;
        let plan = TargetPlan { type_name: chosen.type_name, method: chosen.method, depth, module: frame.module.unwrap_or(usize::MAX), method_token: frame.method_token, range, skip };
        self.step_toward(StepKind::Into, thread_id, Some(plan))
    }

    /// A step of one instruction (`disasm.rs`): a stepper over the native range of the
    /// instruction at the IP (`SetRangeIL(FALSE)`), or a step out, reported wherever it
    /// lands. Not a just-my-code stepper: the runtime refuses to stop a JMC stepper in a
    /// prolog, an epilog or unmapped code (`CordbStepper::SetUnmappedStopMask`), and those
    /// are instructions too; so a step into a call stops at the callee's first instruction,
    /// user code or not, as a step in a native debugger does. No follow-up: the step plan is
    /// the runtime's.
    fn step_instruction(&mut self, kind: StepKind, thread_id: u32) -> Result<Reply> {
        let mut s = self.take_stopped()?;
        s.process.deferred_stops.clear();
        s.process.deferred_gates.clear();
        let result = (|| -> Result<ComPtr<ICorDebugStepper>> {
            let thread = if thread_id == s.thread_id || thread_id == 0 {
                s.thread.clone()
            } else {
                s.process.threads.iter().find(|(id, _)| *id == thread_id).map(|(_, t)| t.clone()).ok_or_else(|| Error::State(format!("no thread {thread_id}")))?
            };
            let tid = if thread_id == 0 { s.thread_id } else { thread_id };
            let range = match kind {
                StepKind::Out => None,
                StepKind::Over | StepKind::Into => {
                    let top = *s.walk(tid)?.first().ok_or_else(|| Error::State("no frame to step from".into()))?;
                    Some(crate::disasm::instruction_range(&s.process.attached.process, &s.frames[top].1.frame)?)
                }
            };
            trace(|| format!("Step {kind:?} by instruction, native range {range:x?}"));
            instruction_stepper(&thread, kind, range)
        })();
        match result {
            Ok(stepper) => {
                let tid = s.thread_id;
                let (mut process, controller) = s.resume();
                process.steppers.push(stepper);
                process.async_step = None;
                process.step_plan = None;
                process.return_watch = None;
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

    fn step_toward(&mut self, kind: StepKind, thread_id: u32, target: Option<TargetPlan>) -> Result<Reply> {
        let mut s = self.take_stopped()?;
        // A step resumes the process, so another thread's hit held from the stop being
        // stepped from is no longer where it hit; reporting it after the step would name
        // a stop that has moved on. Dropped, as a client stepping one thread expects.
        s.process.deferred_stops.clear();
        s.process.deferred_gates.clear();
        let result = (|| -> Result<(Option<ComPtr<ICorDebugStepper>>, Option<AsyncStep>, StepPlan, Option<crate::returns::ReturnWatch>)> {
            let thread = if thread_id == s.thread_id || thread_id == 0 {
                s.thread.clone()
            } else {
                s.process.threads.iter().find(|(id, _)| *id == thread_id).map(|(_, t)| t.clone()).ok_or_else(|| Error::State(format!("no thread {thread_id}")))?
            };
            let tid = if thread_id == 0 { s.thread_id } else { thread_id };
            let top = s.walk(tid)?.first().copied();
            // The physical depth, for the return watch: a hit is checked against
            // `frames::walk`, which has no awaiting callers.
            let depth = s.walk(tid)?.iter().filter(|&&i| s.frames[i].1.logical.is_none()).count();
            let frame = top.map(|i| &s.frames[i].1);
            let asynch = frame.and_then(|f| async_context(f, &s.process.modules));
            // At or past the last user line of an async method there is nothing left but
            // its completion, and a step over or into becomes the step out netcoredbg
            // makes of it (`AsyncStepper::SetupStep`).
            let kind = match &asynch {
                Some(ctx) if kind != StepKind::Out && ctx.at_end => StepKind::Out,
                Some(ctx) if kind == StepKind::Over && ctx.at_yield => StepKind::Out,
                _ => kind,
            };
            let (range, start) = match (kind, frame) {
                (StepKind::Out, _) | (_, None) => (None, None),
                (_, Some(frame)) => (statement_range(frame, &s.process.modules), span_at(frame, &s.process.modules)),
            };
            // A step over watches the statement's calls for what they return (`returns.rs`).
            let watch = match (kind, frame, range, &target) {
                (StepKind::Over, Some(frame), Some(range), None) => crate::returns::ReturnWatch::new(frame, tid, depth, range, &s.process.modules),
                _ => None,
            };
            let mut async_step = None;
            let stepper = match (kind, asynch) {
                (StepKind::Out, Some(ctx)) if !ctx.is_void => {
                    // No stepper at all: the completion breakpoint drives the rest.
                    async_step = Some(AsyncStep::completing(frame.unwrap(), tid, &ctx)?);
                    None
                }
                (StepKind::Out, _) => Some(make_stepper(&thread, kind, range)?),
                (_, Some(ctx)) => {
                    async_step = AsyncStep::yielding(frame.unwrap(), tid, kind, &ctx)?;
                    Some(make_stepper(&thread, kind, range)?)
                }
                (_, None) => Some(make_stepper(&thread, kind, range)?),
            };
            trace(|| {
                let (name, ip) = frame.map(|f| (f.name.clone(), f.ip)).unwrap_or_default();
                format!("Step {kind:?} from {name} IL_{ip:04X}, async={}", match &async_step { Some(a) => format!("{:?} at {:?}", a.phase, a.breakpoints.iter().map(|(o, _)| format!("IL_{o:04X}")).collect::<Vec<_>>()), None => "none".into() })
            });
            Ok((stepper, async_step, StepPlan { kind, start, filtered: false, target }, watch))
        })();
        match result {
            Ok((stepper, async_step, plan, watch)) => {
                let tid = s.thread_id;
                let (mut process, controller) = s.resume();
                process.steppers.extend(stepper);
                process.async_step = async_step;
                process.return_watch = watch;
                process.step_plan = Some(plan);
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

    fn disconnect(&mut self, terminate: bool) {
        // The watcher lets every child it still holds go: its session is ending.
        self.children = None;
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
        if process.by_pid && !terminate {
            // A process we attached to is not ours to take down: stop it long enough to
            // let go (`Detach` wants it synchronised) and leave it running. Breakpoints
            // are deactivated so nothing of ours is left in it.
            let raw = process.attached.process.clone();
            let _ = com_call!(raw, base.Stop, 0);
            process.return_watch = None;
            for b in self.breakpoints.take_all() {
                let _ = com_call!(b, base.Activate, 0);
            }
            if let Err(e) = com_call!(raw, base.Detach) {
                eprintln!("hexdbg: detach failed: {e}");
            }
            drop(process);
            self.state = State::Exited;
            self.emit(DebugEvent::Terminated);
            return;
        }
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

// ------------------------------------------------------------------ func-eval

/// What one evaluation in the debuggee came back with.
enum EvalOutcome {
    /// It completed: the value, when the call has one.
    Value(Option<ComPtr<ICorDebugValue>>),
    /// It threw: the exception, when the runtime handed it over.
    Threw(Option<ComPtr<ICorDebugValue>>),
}

/// How one request may treat a value that needs program code run to be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Allow {
    /// `never`: refuse it, exactly as before the setting existed.
    Refuse,
    /// `onRequest`, implicitly: offer it as a lazy node.
    Offer,
    /// `always`, or `onRequest` on the user's request: run it.
    Run,
}

/// The grace a gentle `Abort` gets after the timeout before `RudeAbort`, and the grace
/// that gets before the evaluation is declared lost: five seconds between them, which is
/// netcoredbg's (`EvalWaiter::WaitEvalResult`), split in two.
///
/// **Measured 2026-10-19 (linux-x64, .NET 10.0.13): the gentle abort alone does not end an
/// initializer.** `Abort` is `Thread::UserAbort(TA_Safe)` (`Debugger::FuncEvalAbort`), and
/// a safe abort is deferred while the thread runs a class constructor; `corpus/FuncEval`'s
/// `Slow` (a `Thread.Sleep` loop in its initializer) was still running five seconds after
/// an `Abort` that returned `S_OK`. netcoredbg tries `RudeAbort` only when `Abort` *fails*,
/// so a stuck initializer is past its reach; here the rude abort follows the gentle one.
const ABORT_GRACE: Duration = Duration::from_millis(2000);
const RUDE_ABORT_GRACE: Duration = Duration::from_millis(3000);
/// How often an evaluation that is still running checks for DAP `cancel`.
const CANCEL_POLL: Duration = Duration::from_millis(50);
/// How many times one request asks again after running initializers. A chain can need one
/// type after another (`Outer.Inner.Value`, a CoreLib body that reads two lazy statics),
/// but not without end, and each type runs at most once per session anyway.
const INIT_ROUNDS: usize = 4;

/// How many calls one request makes in the program before the rest stay refused
/// (section 8 question 10). Each is a func-eval and a re-run of the whole evaluation. 16
/// until step 3 (escalation), when an exception's listing measured 28 -- `StackTrace` and
/// `SerializationStackTraceString` about ten each (the `StackTrace` constructor, a
/// `StringBuilder`, three `SR` resource properties, `ShowInStackTrace`, `ToString`) and
/// `TargetSite`, `Source`, `Data` the rest -- in 357 ms on linux-x64; at 16 the last two rows
/// stopped mid-way at whatever wall the budget left them on. 64 is the default of the
/// session's `funcEvalCallBudget` (2026-11-01, question 7; `settings::DEFAULT_CALL_BUDGET`),
/// which sets it from 1 to 1000.
fn max_calls() -> usize {
    crate::settings::preferences(|p| p.call_budget)
}

/// What an event that arrived during a func-eval meant to it.
enum DuringEval {
    Continue,
    Finished { controller: Option<ComPtr<ICorDebugController>>, threw: bool },
    Exited,
}

impl Stopped {
    /// A thread of this stop by the runtime's id.
    fn thread_by_id(&self, thread_id: u32) -> Result<ComPtr<ICorDebugThread>> {
        if thread_id == self.thread_id {
            return Ok(self.thread.clone());
        }
        self.process.threads.iter().find(|(id, _)| *id == thread_id).map(|(_, t)| t.clone()).ok_or_else(|| Error::State(format!("no thread with id {thread_id}")))
    }

    /// A value read for a client, rendered inside the request's replay: a live value as
    /// `values::variable` renders it, a struct copy as `values::copy_variable` does -- its
    /// presentation can need a call too (a `ToString` interpreted against it), which has to be
    /// recorded in the round that read it.
    fn render_read(&mut self, name: String, read: Result<ComPtr<ICorDebugValue>>, source: &Source) -> Result<Variable> {
        let raw_frame = self.frames[source.frame()].1.frame.clone();
        match read {
            Ok(v) => Ok(values::variable(name, &v, source.clone(), &self.process.modules, &mut self.values, Some(&raw_frame))),
            Err(Error::Copy(copy)) => Ok(values::copy_variable(name, &copy, source.clone(), &self.process.modules, &mut self.values, Some(&raw_frame))),
            Err(e) => Err(e),
        }
    }

    /// The children a `variables` request lists for a node that is not lazy.
    fn children_of(&mut self, node: &Node, start: usize, count: Option<usize>) -> Result<Vec<Variable>> {
        match node {
            Node::Locals { frame } => {
                let frame = *frame;
                let locals = frames::locals(&self.frames[frame].1, &self.process.modules)?;
                let raw_frame = self.frames[frame].1.frame.clone();
                let mut out = Vec::with_capacity(locals.len());
                // `$exception` and `$returnValue` come first, in `locals` itself
                // (`FrameInfo::pseudo`), so an expression resolves them by name exactly as
                // the tree lists them.
                for (name, v) in locals {
                    let source = Source::Local { frame, name: name.clone() };
                    out.push(values::variable(name, &v, source, &self.process.modules, &mut self.values, Some(&raw_frame)));
                }
                Ok(out)
            }
            // Answered by `variables` before it comes here.
            Node::Lazy { .. } | Node::Registers { .. } => Ok(Vec::new()),
            Node::Object { source, .. } | Node::Array { source } | Node::Statics { source, .. } | Node::Raw { source, .. } => {
                // The value is fetched fresh, along its path: a read a call may serve, since
                // the path may run a getter (section 8 question 10).
                let resolved = match funceval::with_calls(|| self.resolve(source)) {
                    // A struct copy the evaluation holds: its fields, from the copy read again.
                    Err(Error::Copy(copy)) => {
                        let raw_frame = self.frames[source.frame()].1.frame.clone();
                        if matches!(node, Node::Statics { .. }) {
                            return values::copy_statics(&copy, source, &self.process.modules, &mut self.values, Some(&raw_frame));
                        }
                        return Ok(values::copy_children(&copy, source, &self.process.modules, &mut self.values, Some(&raw_frame)));
                    }
                    other => other?,
                };
                values::children(node, &resolved, &self.process.modules, &mut self.values, start, count)
            }
        }
    }
}

impl Controller {
    /// Put a stop taken out for a request back, unless the program went away while the
    /// request ran code in it (`on_exit` has moved the state on already).
    fn put_back(&mut self, s: Stopped) {
        if matches!(self.state, State::Transition) {
            self.state = State::Stopped(s);
        }
    }

    fn allow(s: &Stopped, is_request: bool) -> Allow {
        match s.process.func_eval.mode {
            FuncEvalMode::Never => Allow::Refuse,
            FuncEvalMode::OnRequest if is_request => Allow::Run,
            FuncEvalMode::OnRequest => Allow::Offer,
            FuncEvalMode::Always => Allow::Run,
        }
    }

    /// `evaluate`, with a Visual Studio format specifier honoured (`x, h`, `x, d`, `s, nq`;
    /// `format.rs`): the expression is evaluated without it, and the answer -- named as the
    /// user wrote it -- is shown as it asks.
    fn evaluate_formatted(&mut self, s: &mut Stopped, expression: String, frame_id: Option<u32>, context: EvalContext) -> Result<Variable> {
        let Some((inner, spec)) = format::split(&expression) else {
            return self.evaluate(s, expression, frame_id, context);
        };
        let inner = inner.to_string();
        let mut v = self.evaluate(s, inner, frame_id, context)?;
        v.name = expression;
        match spec {
            format::Specifier::Hex => {
                if let Some(text) = format::hex(&v.value, &v.type_name) {
                    v.value = text;
                }
            }
            format::Specifier::NoQuotes => {
                if let Some(text) = format::unquoted(&v.value, &v.type_name) {
                    v.value = text;
                }
            }
            // Decimal is how a value is shown; `hex_all` leaves a `, d` alone.
            format::Specifier::Decimal => {}
        }
        Ok(v)
    }

    fn evaluate(&mut self, s: &mut Stopped, expression: String, frame_id: Option<u32>, context: EvalContext) -> Result<Variable> {
        let idx = match frame_id {
            Some(id) => s.frame_index(id).ok_or_else(|| Error::State("unknown or stale frameId".into()))?,
            None => {
                let tid = s.thread_id;
                *s.walk(tid)?.first().ok_or_else(|| Error::State("no frame to evaluate in".into()))?
            }
        };
        let allow = Self::allow(s, context.is_request());
        // An implicit read under `onRequest` offers what needs a call, the result's own
        // presentation included (step 4); `with_initializers` sets it too once a request's
        // call budget is spent.
        s.values.offer_calls = allow == Allow::Offer;
        let answered = self.evaluate_at(s, idx, expression, allow);
        s.values.offer_calls = false;
        answered
    }

    fn evaluate_at(&mut self, s: &mut Stopped, idx: usize, expression: String, allow: Allow) -> Result<Variable> {
        let thread_id = s.frames[idx].0;
        let source = Source::Expression { frame: idx, expression: expression.clone() };
        // The request's replay (section 8 question 10): what calls it makes in the program
        // are held until the answer below has been read, and let go with the guard.
        let _replay = funceval::ReplayGuard::open();
        // The value is rendered inside the replay (step 4): a `ToString` override or a
        // `[DebuggerDisplay]` member its presentation runs is part of the same request,
        // and its calls are made (or offered) with the evaluation's own.
        let (result, noted, calls) = self.with_initializers(s, thread_id, allow, Some(&expression), Vec::new(), |s| {
            let evaluated = match funceval::with_calls(|| eval::evaluate_reported(&expression, &s.frames[idx].1, &s.process.modules)) {
                // A struct copy is rendered here, in the round, as a live value is below.
                Err(Error::Copy(copy)) => return Ok((None, s.render_read(expression.clone(), Err(Error::Copy(copy)), &source)?)),
                other => other?,
            };
            let raw_frame = s.frames[idx].1.frame.clone();
            let v = values::variable(expression.clone(), &evaluated.value, source.clone(), &s.process.modules, &mut s.values, Some(&raw_frame));
            Ok((Some(evaluated), v))
        });
        // The user asked for this value: reading its parts again later (expanding it) is
        // the same request, so under `onRequest` those reads may make the calls it made.
        if allow == Allow::Run && s.process.func_eval.mode == FuncEvalMode::OnRequest {
            s.values.authorise(Source::Expression { frame: idx, expression: expression.clone() });
        }
        // `onRequest`, implicitly: every static the evaluation read as its type's default
        // where that type's initializer may not have run -- **at any depth**: the chain's
        // root, a static the binder read (`decimal.One`), or one an interpreted body read on
        // the way to its answer (`d + 1` reading `decimal.One`). Until 2026-10-19 only the
        // root was doubted, and `mcTest3.Calc1(1.0M)` answered 1.0 with nothing to say it
        // might be wrong: a silently wrong number is worse than an offer.
        // `initialised_by_evidence` keeps the deep reads to the ones that can matter.
        let doubts = if allow == Allow::Offer { unrun_initializers(&noted, &s.process) } else { Vec::new() };
        let offer = |s: &mut Stopped, reads: &str, type_name: String, doubts: Vec<Pending>| {
            let owners = doubts.iter().filter_map(|p| owner_identity(&p.owner, &s.process.modules)).map(|(n, _)| n).collect::<Vec<_>>();
            let reference = s.values.add(Node::Lazy { source: source.clone(), name: expression.clone(), pending: doubts });
            Variable { name: expression.clone(), value: values::lazy_default_text(reads, &owners), type_name, reference, named: None, indexed: None, may_be_uninitialised: true, lazy: true, memory_reference: None, value_location: None, evaluate_name: None, thrown: None }
        };
        match result {
            // Offered for its presentation (step 4): the value is in hand, its rendering is
            // a call away.
            Ok((_, v)) if v.lazy => Ok(v),
            Ok((evaluated, mut v)) => {
                // Section 8 question 3's flag. It rides on the engine's `Variable` and not
                // on the DAP response, which has no field for it.
                v.may_be_uninitialised = evaluated.is_some_and(|e| e.may_be_uninitialised.is_some());
                if !doubts.is_empty() {
                    return Ok(offer(s, &v.value, v.type_name, doubts));
                }
                Ok(v)
            }
            Err(Error::Synthetic { value, type_name }) if !doubts.is_empty() => Ok(offer(s, &value, type_name, doubts)),
            Err(Error::Synthetic { value, type_name }) => Ok(Variable { name: expression, value, type_name, reference: 0, named: None, indexed: None, may_be_uninitialised: false, lazy: false, memory_reference: None, value_location: None, evaluate_name: None, thrown: None }),
            // `onRequest`, implicitly: the answer is one type initializer away, so it is
            // offered instead of refused, and expanding the offer runs it. A refusal grown
            // by the root's own doubt (`str[2]` on a `str` that reads null) is the same
            // offer: the sentence that said hexdbg would not run the initializer is not
            // true in this mode. A refusal for any other reason stays one, whatever else
            // the evaluation read on the way (a JIT placeholder is not one initializer
            // away just because a globalization switch read `false` before it).
            // **A throw is an answer, so it is doubted as a value is** (section 8 question 4,
            // 2026-10-25): a throw from an evaluation that read a static as its default,
            // where that type's initializer may not have run, may be the default's throw and
            // not the program's -- `MethodCallTest2.member1.Calc2()` calls through a `member1`
            // the initializer would have set, and the program answers 6. Offered, as the
            // value would have been; expanding runs the initializer and answers the truth.
            // Since the working branch: a null-reference throw through a doubted null static
            // (`threw_null_reference`) is offered the same way, by its own rule.
            Err(e)
                if allow == Allow::Offer
                    && (noted.iter().any(|p| p.why == Why::Missing)
                        || (!doubts.is_empty() && values::UninitialisedStatic::grew(&e))
                        || (doubts.iter().any(|p| p.null) && funceval::threw_null_reference(&e))
                        || (!doubts.is_empty() && matches!(e, Error::Thrown(_)))) =>
            {
                let mut owners = funceval::missing_owner_names(&noted, &s.process.modules);
                for (name, declared) in doubts.iter().filter_map(|p| owner_identity(&p.owner, &s.process.modules)) {
                    if !owners.iter().any(|(n, _)| *n == name) {
                        owners.push((name, declared));
                    }
                }
                let reference = s.values.add(Node::Lazy { source, name: expression.clone(), pending: noted });
                Ok(Variable { name: expression, value: lazy_eval_text(&owners), type_name: String::new(), reference, named: None, indexed: None, may_be_uninitialised: false, lazy: true, memory_reference: None, value_location: None, evaluate_name: None, thrown: None })
            }
            // `onRequest`, implicitly: the answer is a call in the program away (a JIT
            // placeholder, a method with no IL body), so it is offered; expanding the offer
            // runs the evaluation again with its calls made, as a replay.
            // So is a request's read past its call budget (`always`): offered by name, not
            // shown with the wall the last call left it at.
            Err(_) if (allow == Allow::Offer || s.values.offer_calls) && !calls.is_empty() => {
                let reference = s.values.add(Node::Lazy { source, name: expression.clone(), pending: Vec::new() });
                Ok(Variable { name: expression, value: values::lazy_call_text(&calls), type_name: String::new(), reference, named: None, indexed: None, may_be_uninitialised: false, lazy: true, memory_reference: None, value_location: None, evaluate_name: None, thrown: None })
            }
            // It ran and the program's semantics raised: the throw is the answer (section 8
            // question 4). After the offers above, so a read that is a call or an
            // initializer away stays an offer and is not answered with what it threw.
            Err(Error::Thrown(thrown)) => Ok(s.thrown_answer(expression, source, *thrown)),
            Err(e) => Err(e),
        }
    }

    /// `exceptionInfo`. What the stop recorded, and since step 4 of section 8 question 10
    /// each message read again as the `Message` property (`render::exception_message`): a
    /// client asks for this at every exception stop by itself, so it is an implicit read --
    /// interpreted under `onRequest`, the call it needs made under `always`, the stored
    /// `_message` under `never` and wherever the property cannot be read. Only on the thread
    /// the stop is on; another thread's recorded exception is answered as recorded.
    fn exception_info(&mut self, s: &mut Stopped, thread_id: u32) -> Result<ExceptionInfo> {
        let mut info = match s.process.exception_info.get(&thread_id) {
            Some(info) if matches!(s.reason, StopReason::Exception { .. }) || s.thread_id != thread_id => info.clone(),
            Some(_) | None => return Err(Error::State(format!("thread {thread_id} is not stopped on an exception"))),
        };
        if thread_id != s.thread_id {
            return Ok(info);
        }
        // Where it was thrown, from the runtime's record when the `StackTrace` property is
        // not read (`render::exception_call_stack`: nothing runs in the program).
        let thrown_at = |s: &Stopped| {
            let exception = com_get!(s.thread, GetCurrentException => ICorDebugValue).ok()?;
            render::exception_call_stack(&exception, &s.process.modules)
        };
        if s.process.func_eval.mode == FuncEvalMode::Never {
            info.details.stack_trace = info.details.stack_trace.or_else(|| thrown_at(s));
            return Ok(info);
        }
        let allow = Self::allow(s, false);
        let thread = s.thread.clone();
        let _replay = funceval::ReplayGuard::open();
        let (read, _, _) = self.with_initializers(s, thread_id, allow, Some("$exception.Message"), Vec::new(), |s| {
            let exception = com_get!(thread, GetCurrentException => ICorDebugValue)?;
            let modules = &s.process.modules;
            let mut details = exception_details_with(&exception, modules, 0, &|e| render::exception_message(e, modules));
            details.stack_trace = render::exception_stack_trace(&exception, modules);
            Ok(details)
        });
        s.values.offer_calls = false;
        if let Ok(details) = read {
            info.description = exception_description(&info.text, &details);
            info.details = details;
        }
        if info.details.stack_trace.is_none() {
            info.details.stack_trace = thrown_at(s);
        }
        Ok(info)
    }

    fn variables(&mut self, s: &mut Stopped, reference: u32, start: usize, count: Option<usize>) -> Result<Vec<Variable>> {
        let node = s.values.get(reference).cloned().ok_or_else(|| Error::State("unknown or stale variablesReference".into()))?;
        // Registers are read from the frame's register set, nothing evaluated: re-read at
        // each expansion, as every node re-reads its path.
        if let Node::Registers { frame, group } = node {
            let regs = registers::read(&s.frames[frame].1.frame)?;
            let process = s.process.attached.process.clone();
            let readable = |address: u64| {
                let mut byte = [0u8; 1];
                let mut read = 0usize;
                com_call!(process, ReadMemory, address, 1, byte.as_mut_ptr(), &mut read).is_ok() && read == 1
            };
            let values = &mut s.values;
            let mut rows = registers::rows(&regs, group, readable, |group| values.add(Node::Registers { frame, group }));
            let end = count.map_or(rows.len(), |c| (start + c).min(rows.len()));
            return Ok(rows.drain(start.min(end)..end).collect());
        }
        let _replay = funceval::ReplayGuard::open();
        if let Node::Lazy { source, name, pending } = node {
            // The user's request, in any mode that offered it: run what the value was
            // waiting on -- type initializers, and the calls a replay of the read makes --
            // read it, and answer it as the one child DAP asks for. Its parts, read again
            // when the child is expanded, are the same request.
            let frame = source.frame();
            let thread_id = s.frames[frame].0;
            if s.process.func_eval.mode == FuncEvalMode::OnRequest {
                s.values.authorise(source.clone());
            }
            // Rendered inside the replay (step 4), so a presentation's calls are this
            // request's too.
            let (read, _, _) = self.with_initializers(s, thread_id, Allow::Run, Some(&name), pending, |s| {
                let v = funceval::with_calls(|| s.resolve(&source));
                s.render_read(name.clone(), v, &source)
            });
            s.values.offer_calls = false;
            return Ok(vec![match read {
                Ok(v) => v,
                Err(Error::Synthetic { value, type_name }) => Variable { name, value, type_name, reference: 0, named: None, indexed: None, may_be_uninitialised: false, lazy: false, memory_reference: None, value_location: None, evaluate_name: None, thrown: None },
                // The offer taken, and what it ran threw: answered as the evaluation that
                // made the offer would answer a throw under `always`.
                Err(Error::Thrown(thrown)) => s.thrown_answer(name, source, *thrown),
                Err(e) => Variable { name, value: format!("<unavailable: {e}>"), type_name: String::new(), reference: 0, named: None, indexed: None, may_be_uninitialised: false, lazy: false, memory_reference: None, value_location: None, evaluate_name: None, thrown: None },
            }]);
        }
        // Listing a tree is never the user asking for program code to run -- unless it
        // lists the parts of a value the user did ask for (`ValueTable::authorise`).
        let (frame, source) = match &node {
            Node::Locals { frame } | Node::Registers { frame, .. } => (*frame, None),
            Node::Object { source, .. } | Node::Array { source } | Node::Statics { source, .. } | Node::Raw { source, .. } | Node::Lazy { source, .. } => (source.frame(), Some(source)),
        };
        let asked = source.is_some_and(|source| s.values.authorised(source));
        let allow = Self::allow(s, asked);
        let thread_id = s.frames[frame].0;
        s.values.lazy_statics = allow == Allow::Offer;
        s.values.offer_calls = allow == Allow::Offer;
        if allow == Allow::Offer {
            s.values.initialised = s.process.initialised.clone();
        }
        let (listed, _, _) = self.with_initializers(s, thread_id, allow, None, Vec::new(), |s| s.children_of(&node, start, count));
        s.values.lazy_statics = false;
        s.values.offer_calls = false;
        listed
    }

    /// Run `f`; where it noted statics a type initializer could answer and `allow` says
    /// run, run those initializers and run `f` again (`funceval.rs`). `seed` is run first:
    /// a lazy node's own initializers. Returns the last answer and what it noted, which an
    /// `Offer` turns into a lazy node.
    ///
    /// **And the calls** (section 8 question 10): where `f`'s interpretation recorded a call
    /// it could not make (`funceval::Call`) and `allow` says run, the call is made as a
    /// func-eval, its answer kept in the request's memo at its ordinal, and `f` run again --
    /// one call per round, initializers first (they change what the program holds, so the
    /// memo is forgotten after one runs). The third value is the calls the last run wanted
    /// and did not get, which an `Offer` turns into a lazy node.
    fn with_initializers<T>(
        &mut self,
        s: &mut Stopped,
        thread_id: u32,
        allow: Allow,
        subject: Option<&str>,
        seed: Vec<Pending>,
        mut f: impl FnMut(&mut Stopped) -> Result<T>,
    ) -> (Result<T>, Vec<Pending>, Vec<String>) {
        if !seed.is_empty() {
            if let Err(e) = self.run_initializers(s, thread_id, subject, &seed) {
                return (Err(e), Vec::new(), Vec::new());
            }
        }
        // `never` is the engine before the setting: no watch, nothing noted, nothing offered.
        if allow == Allow::Refuse {
            return (f(s), Vec::new(), Vec::new());
        }
        let mut rounds = 0;
        let mut made = 0;
        // What the rounds record is made only under `Run`; the engine's own allocation of an
        // exception an interpretation threw asks (`funceval::makes_calls`).
        let _makes = funceval::MakesCalls::set(allow == Allow::Run);
        loop {
            funceval::replay_round();
            trace(|| format!("Replay round (made {made}, initializer rounds {rounds})"));
            let (result, noted, calls) = funceval::watch_all(|| f(s));
            let call = funceval::take_pending();
            trace(|| format!("Replay round done: {}", call.as_ref().map_or("nothing to make".to_string(), |c| format!("a call to make, {}", c.name))));
            // Step 5: a string a call takes is made before the call, in a round of its own
            // (never both in one round: either is the round's one thing to make).
            let string = funceval::take_wanted_string();
            // And a struct copy a call takes is boxed first, the same way.
            let boxed = funceval::take_wanted_box();
            if allow != Allow::Run {
                if let Some(call) = call {
                    call.release();
                }
                if let Some(spec) = boxed {
                    spec.release();
                }
                return (result, noted, calls);
            }
            // At most one of the three: whichever is the round's one thing to make.
            let next = match (call, string, boxed) {
                (Some(call), _, _) => Some(ToMake::Call(call)),
                (None, Some(text), _) => Some(ToMake::String(text)),
                (None, None, Some(spec)) => Some(ToMake::Box(spec)),
                (None, None, None) => None,
            };
            if rounds < INIT_ROUNDS && !noted.is_empty() {
                match self.run_initializers(s, thread_id, subject, &noted) {
                    Ok(true) => {
                        rounds += 1;
                        if let Some(next) = next {
                            next.release();
                        }
                        funceval::forget();
                        continue;
                    }
                    // Nothing left to run, nothing recorded, and a read still waits on an
                    // initializer that has run: once per request, the round is run again
                    // with that read's refusal open to escalation (`funceval::spend_inits`).
                    Ok(false) if next.is_none() && noted.iter().any(|p| p.why == Why::Missing) && funceval::spend_inits() => {
                        rounds += 1;
                        continue;
                    }
                    Ok(false) => {}
                    Err(e) => {
                        if let Some(next) = next {
                            next.release();
                        }
                        return (Err(e), Vec::new(), Vec::new());
                    }
                }
            }
            let Some(next) = next else { return (result, noted, calls) };
            if made >= max_calls() {
                // Past the budget nothing is truncated silently: the read runs once more
                // with the table offering what still needs a call, so every row (or the
                // result) that waits is offered by name, and its expansion is a request of
                // its own with a budget of its own (step 4: a listing can hold many values
                // that each need one). A string or a box made for a call counts as one.
                let named = next.named();
                trace(|| format!("FuncEval call budget ({}) spent; {named} is not made, and what still needs a call is offered", max_calls()));
                next.release();
                s.values.offer_calls = true;
                funceval::stop_making_calls();
                funceval::replay_round();
                let (result, noted, calls) = funceval::watch_all(|| f(s));
                if let Some(call) = funceval::take_pending() {
                    call.release();
                }
                let _ = funceval::take_wanted_string();
                if let Some(spec) = funceval::take_wanted_box() {
                    spec.release();
                }
                return (result, noted, calls);
            }
            made += 1;
            let done = match next {
                ToMake::Call(call) => self.make_call(s, thread_id, call),
                ToMake::String(text) => self.make_string(s, thread_id, text),
                ToMake::Box(spec) => self.make_box(s, thread_id, spec),
            };
            if let Err(e) = done {
                return (Err(e), Vec::new(), Vec::new());
            }
        }
    }

    /// Make a string the interpretation built in the program, for a call that takes it
    /// (step 5), and keep it in the request's pool: the next round passes it to the call.
    fn make_string(&mut self, s: &mut Stopped, thread_id: u32, text: String) -> Result<()> {
        let thread = s.thread_by_id(thread_id)?;
        let handle = self.new_string(s, &thread, &text)?;
        funceval::remember_string(text, handle);
        Ok(())
    }

    /// Box a struct copy the interpretation holds in the program, for a call that takes it
    /// (step 5), and keep the box in the request's pool. Measured on 10.0.13: no right-side
    /// value can hold a struct -- `CreateValue(ELEMENT_TYPE_VALUETYPE)` is `E_INVALIDARG`, and
    /// `CreateValueForType` on a struct's type answers `S_OK` with a null *reference* (the
    /// runtime's `CordbType` keeps a struct as `E_T_CLASS`) -- but
    /// `NewParameterizedObjectNoConstructor` on the struct's class allocates a box of its
    /// default, whose struct (`ICorDebugBoxValue::GetObject`) takes the fields.
    fn make_box(&mut self, s: &mut Stopped, thread_id: u32, spec: funceval::BoxSpec) -> Result<()> {
        let thread = s.thread_by_id(thread_id)?;
        let what = format!("a box of {}", spec.key);
        let outcome = self.func_eval(s, &thread, &what, |eval| {
            let eval2 = eval.cast::<ICorDebugEval2>()?;
            let mut types: Vec<*mut c_void> = spec.type_args.iter().map(|t| t.as_raw()).collect();
            com_call!(eval2, NewParameterizedObjectNoConstructor, spec.class.as_raw(), types.len() as u32, types.as_mut_ptr())?;
            Ok(())
        });
        let made = match outcome {
            Ok(EvalOutcome::Value(Some(value))) => match kept_answer(&value, &what) {
                funceval::Answer::Object(handle) => Ok(handle),
                funceval::Answer::Failed(why) => Err(Error::Message(why)),
                _ => Err(Error::Message(format!("making {what} answered no object"))),
            },
            Ok(EvalOutcome::Value(None)) => Err(Error::Message(format!("making {what} answered no object"))),
            Ok(EvalOutcome::Threw(exception)) => {
                if let Some(e) = &exception {
                    dispose(e);
                }
                Err(Error::Message(format!("making {what} threw")))
            }
            Err(e) => Err(e),
        };
        let written = made.and_then(|handle| {
            let filled = (|| -> Result<()> {
                let reference = handle.cast::<ICorDebugReferenceValue>()?;
                let made = com_get!(reference, Dereference => ICorDebugValue)?;
                // A struct's box holds the struct; a class's allocation (an exception an
                // interpretation threw, made in the program: section 8 question 4) is the
                // object itself.
                let object = match made.cast::<ICorDebugBoxValue>() {
                    Ok(boxed) => com_get!(boxed, GetObject => ICorDebugObjectValue)?,
                    Err(_) => made.cast::<ICorDebugObjectValue>()?,
                };
                write_fields(&object, &spec.fields)
            })();
            match filled {
                Ok(()) => Ok(handle),
                Err(e) => {
                    let _ = com_call!(handle, Dispose);
                    Err(e)
                }
            }
        });
        let key = spec.key.clone();
        spec.release();
        funceval::remember_box(key, written?);
        Ok(())
    }

    /// `ICorDebugEval2::NewStringWithLength`: a new string object in the program, with this
    /// text (embedded NULs included), held by a strong handle the caller disposes. An
    /// allocation: nothing the program holds is written, and nothing refers to the string
    /// until it is passed to a call or stored by a write the user asked for. Unlike an
    /// `ldstr` literal it is not interned, so it is never the same object as the program's
    /// own literal of the same text -- only a reference comparison could tell.
    fn new_string(&mut self, s: &mut Stopped, thread: &ComPtr<ICorDebugThread>, text: &str) -> Result<ComPtr<ICorDebugHandleValue>> {
        let mut units: Vec<u16> = text.encode_utf16().collect();
        let length = units.len() as u32;
        // NUL-terminated as well, so an empty string is still a valid pointer.
        units.push(0);
        let outcome = self.func_eval(s, thread, "a new string (NewStringWithLength)", |eval| {
            let eval2 = eval.cast::<ICorDebugEval2>()?;
            com_call!(eval2, NewStringWithLength, units.as_ptr(), length)?;
            Ok(())
        })?;
        match outcome {
            EvalOutcome::Value(Some(value)) => match kept_answer(&value, "NewStringWithLength") {
                funceval::Answer::Object(handle) => Ok(handle),
                funceval::Answer::Failed(why) => Err(Error::Message(why)),
                _ => Err(Error::Message("making a string in the program answered something that is not a string".into())),
            },
            EvalOutcome::Value(None) => Err(Error::Message("making a string in the program answered no object".into())),
            EvalOutcome::Threw(exception) => {
                let described = exception.as_ref().map(|e| describe_exception(&exception_details(e, &s.process.modules, 0))).unwrap_or_else(|| "an exception".into());
                if let Some(e) = &exception {
                    dispose(e);
                }
                Err(Error::Message(format!("making a string in the program threw {described}")))
            }
        }
    }

    // ------------------------------------------------------------- writes (step 5)
    //
    // Section 8 question 10, step 5: a `setVariable` or `setExpression` is the user's own
    // write, asked for by name, so what it needs run in the program runs under `onRequest`
    // as well as `always`: a property's setter, and a new string for a string the program
    // does not hold. Under `never` none of this is reached (the handlers keep the engine's
    // old path, whose refusals say what would have run).

    /// `setVariable`, in a mode that makes calls.
    fn set_variable(&mut self, s: &mut Stopped, reference: u32, name: String, text: String) -> Result<Variable> {
        // A row of a struct copy's expansion (CS1612): the node's value read as the request
        // reads it, before `child_source` reads it without calls.
        if let Some(Node::Object { source: parent, .. }) = s.values.get(reference).cloned() {
            self.refuse_copy_write(s, &Source::Member { parent: Box::new(parent), name: name.clone() })?;
        }
        let source = s.child_source(reference, &name)?;
        self.write(s, &source, &name, &text, false)?;
        self.read_back(s, name, source)
    }

    /// `setExpression`, in a mode that makes calls.
    fn set_expression(&mut self, s: &mut Stopped, expression: String, text: String, frame_id: Option<u32>) -> Result<Variable> {
        let idx = match frame_id {
            Some(id) => s.frame_index(id).ok_or_else(|| Error::State("unknown or stale frameId".into()))?,
            None => {
                let tid = s.thread_id;
                *s.walk(tid)?.first().ok_or_else(|| Error::State("no frame to evaluate in".into()))?
            }
        };
        let source = Source::Expression { frame: idx, expression: expression.clone() };
        self.write(s, &source, &expression, &text, true)?;
        self.read_back(s, expression, source)
    }

    /// Write `text` to what `source` names: through a property's setter, made in the program;
    /// a string the program does not hold, made first and then stored; anything else as the
    /// engine always has (`Stopped::assign`).
    fn write(&mut self, s: &mut Stopped, source: &Source, quoted: &str, text: &str, expression: bool) -> Result<()> {
        self.refuse_copy_write(s, source)?;
        if let Some(setter) = s.setter_for(source)? {
            return self.call_setter(s, source, quoted, text, setter);
        }
        let target = match s.resolve_target(source) {
            Ok(v) => v,
            Err(Error::Synthetic { .. }) if expression => return Err(Error::Message(format!("'{quoted}' is not assignable"))),
            Err(e) => return Err(e),
        };
        if values::holds_string(&target) {
            if let Some(made_text) = s.string_to_make(source.frame(), text) {
                let thread = s.thread_by_id(s.frames[source.frame()].0)?;
                let made = self.new_string(s, &thread, &made_text)?;
                // The string's making was a `Continue`: the target is read again.
                let written = s.resolve_target(source).and_then(|target| values::assign_object(&target, &made));
                let _ = com_call!(made, Dispose);
                return written;
            }
        }
        if let Some(operator) = s.user_conversion(source.frame(), &target, text)? {
            return self.convert_through(s, source, quoted, text, operator);
        }
        s.assign(source, &target, text)
    }

    /// Assign through a user-defined implicit conversion (C# 10.5.4, `eval::conversion`):
    /// the operator is made in the program with the value converted to its parameter as a
    /// setter's argument is (`setter_argument`), and what it returns is stored in the target,
    /// read again first -- the call was a `Continue` -- and converted on by a standard
    /// conversion where the operator's type is not the target's (`float f = testClass` runs
    /// `op_Implicit(TestImplicitCast1) : int`, then widens). An operator that throws is the
    /// answer, and the target keeps its value.
    fn convert_through(&mut self, s: &mut Stopped, source: &Source, quoted: &str, text: &str, operator: eval::conversion::Operator) -> Result<()> {
        let thread = s.thread_by_id(s.frames[source.frame()].0)?;
        let call = operator.call;
        let mut owned: Vec<ComPtr<ICorDebugHandleValue>> = Vec::new();
        let made = match self.setter_argument(s, &thread, source.frame(), &call, text, &mut owned) {
            Ok(SetterArg::Ready(value)) => Ok(value),
            Ok(SetterArg::Decimal(literal)) => self.new_decimal(s, &thread, &literal).map(|handle| {
                owned.push(handle.clone());
                funceval::CallArg::Boxed { key: format!("decimal {literal}"), handle }
            }),
            Ok(SetterArg::String(made_text)) => self.new_string(s, &thread, &made_text).map(|handle| {
                owned.push(handle.clone());
                funceval::CallArg::Object(handle)
            }),
            Err(e) => Err(e),
        };
        let argument = match made {
            Ok(argument) => argument,
            Err(e) => {
                release_handles(&owned);
                return Err(e);
            }
        };
        let what = format!("'{}'", call.name);
        let args = [argument];
        let outcome = self.func_eval(s, &thread, &what, |eval| {
            let eval2 = eval.cast::<ICorDebugEval2>()?;
            let held = call_values(eval, &args)?;
            let mut raw: Vec<*mut c_void> = held.iter().map(|v| v.as_raw()).collect();
            com_call!(eval2, CallParameterizedFunction, call.function.as_raw(), 0, std::ptr::null_mut(), raw.len() as u32, raw.as_mut_ptr())?;
            Ok(())
        });
        release_handles(&owned);
        match outcome? {
            EvalOutcome::Value(Some(result)) => {
                // Stored before anything else runs: a struct the operator returned is valid
                // only until the next `Continue`.
                let written = s.resolve_target(source).and_then(|target| values::assign_from(&target, &result, &s.process.modules));
                dispose(&result);
                written
            }
            EvalOutcome::Value(None) => Err(Error::Message(format!("'{quoted}' is not set: its conversion '{}' returned no value", call.name))),
            EvalOutcome::Threw(exception) => {
                let described = exception.as_ref().map(|e| describe_exception(&exception_details(e, &s.process.modules, 0))).unwrap_or_else(|| "an exception".into());
                if let Some(e) = &exception {
                    dispose(e);
                }
                Err(Error::Message(format!("'{quoted}' is not set: its conversion '{}' threw {described}", call.name)))
            }
        }
    }

    /// A `decimal` made in the program from its literal text: a box of `System.Decimal`
    /// (`NewParameterizedObjectNoConstructor`; `CreateValue` makes no struct, measured on
    /// 10.0.13 for step 5) whose struct is written in place, held by a strong handle the
    /// caller disposes. Passed to a `decimal` parameter, the runtime unboxes it.
    fn new_decimal(&mut self, s: &mut Stopped, thread: &ComPtr<ICorDebugThread>, literal: &str) -> Result<ComPtr<ICorDebugHandleValue>> {
        let ty = eval::instantiate::named_type("System.Decimal", &s.process.modules)?;
        let class = com_get!(ty, GetClass => ICorDebugClass)?;
        let what = format!("a decimal {literal}");
        let outcome = self.func_eval(s, thread, &what, |eval| {
            let eval2 = eval.cast::<ICorDebugEval2>()?;
            com_call!(eval2, NewParameterizedObjectNoConstructor, class.as_raw(), 0, std::ptr::null_mut())?;
            Ok(())
        })?;
        let handle = match outcome {
            EvalOutcome::Value(Some(value)) => match kept_answer(&value, &what) {
                funceval::Answer::Object(handle) => handle,
                funceval::Answer::Failed(why) => return Err(Error::Message(why)),
                _ => return Err(Error::Message(format!("making {what} answered no object"))),
            },
            EvalOutcome::Value(None) => return Err(Error::Message(format!("making {what} answered no object"))),
            EvalOutcome::Threw(exception) => {
                if let Some(e) = &exception {
                    dispose(e);
                }
                return Err(Error::Message(format!("making {what} threw")));
            }
        };
        match handle.cast::<ICorDebugValue>().map_err(Error::from).and_then(|boxed| values::decimal_into_box(&boxed, literal, &s.process.modules)) {
            Ok(()) => Ok(handle),
            Err(e) => {
                let _ = com_call!(handle, Dispose);
                Err(e)
            }
        }
    }

    /// C#'s CS1612 for a write into a struct copy the evaluation holds (`values::StructCopy`),
    /// in a mode that makes calls: the target's parent is read as the request reads it, so a
    /// read that needs a call (`byName["unit"]` hashes its key) makes it here too. Under
    /// `never` the same refusal comes from `Stopped::resolve_target`.
    fn refuse_copy_write(&mut self, s: &mut Stopped, target: &Source) -> Result<()> {
        let Some((parent, receiver)) = copy_parent(target) else { return Ok(()) };
        let thread_id = s.frames[parent.frame()].0;
        let _replay = funceval::ReplayGuard::open();
        let (read, _, _) = self.with_initializers(s, thread_id, Allow::Run, Some(&receiver), Vec::new(), |s| funceval::with_calls(|| s.resolve(&parent)));
        let raw_frame = s.frames[parent.frame()].1.frame.clone();
        match read {
            Err(Error::Copy(copy)) if !copy_static(&copy, target, &s.process.modules, &raw_frame) => Err(Error::Message(values::struct_copy_write(&receiver))),
            _ => Ok(()),
        }
    }

    /// Run a property's setter in the program with the value `text` names (step 5). The
    /// value is converted as an assignment converts it -- a literal by the language's rules,
    /// an expression evaluated and converted implicitly -- and a string the program does not
    /// hold is made first; the receiver is read after that, since making it was a `Continue`
    /// (a struct receiver is the program's struct in place, and its setter changes it). A
    /// setter that throws is the answer: the assignment is refused with what it threw, and
    /// whatever the setter wrote before throwing stays written, as in the program.
    fn call_setter(&mut self, s: &mut Stopped, source: &Source, quoted: &str, text: &str, setter: eval::getter::Setter) -> Result<()> {
        let thread_id = s.frames[source.frame()].0;
        let thread = s.thread_by_id(thread_id)?;
        let mut owned: Vec<ComPtr<ICorDebugHandleValue>> = Vec::new();
        let made = self.setter_argument(s, &thread, source.frame(), &setter, text, &mut owned);
        let (setter, value) = match made {
            Ok(SetterArg::Ready(value)) => (setter, value),
            Ok(SetterArg::Decimal(literal)) => match self.new_decimal(s, &thread, &literal) {
                Ok(handle) => {
                    owned.push(handle.clone());
                    // Read again: the box's making ran the program.
                    match s.setter_for(source) {
                        Ok(Some(fresh)) => (fresh, funceval::CallArg::Boxed { key: format!("decimal {literal}"), handle }),
                        Ok(None) => {
                            release_handles(&owned);
                            return Err(Error::Message(format!("'{quoted}' is no longer a property with a setter after its decimal was made")));
                        }
                        Err(e) => {
                            release_handles(&owned);
                            return Err(e);
                        }
                    }
                }
                Err(e) => {
                    release_handles(&owned);
                    return Err(e);
                }
            },
            Ok(SetterArg::String(made_text)) => match self.new_string(s, &thread, &made_text) {
                Ok(handle) => {
                    owned.push(handle.clone());
                    // Read again: the string's making ran the program.
                    match s.setter_for(source) {
                        Ok(Some(fresh)) => (fresh, funceval::CallArg::Object(handle)),
                        Ok(None) => {
                            release_handles(&owned);
                            return Err(Error::Message(format!("'{quoted}' is no longer a property with a setter after its string was made")));
                        }
                        Err(e) => {
                            release_handles(&owned);
                            return Err(e);
                        }
                    }
                }
                Err(e) => {
                    release_handles(&owned);
                    return Err(e);
                }
            },
            Err(e) => {
                release_handles(&owned);
                return Err(e);
            }
        };
        let mut args = Vec::with_capacity(2);
        if let Some(receiver) = &setter.receiver {
            match eval::memory::in_place_struct(receiver) {
                Some((address, bytes)) => args.push(funceval::CallArg::InPlace { value: receiver.clone(), address, bytes }),
                None => match eval::memory::strong_handle(receiver, HANDLE_STRONG) {
                    Ok(handle) => {
                        owned.push(handle.clone());
                        args.push(funceval::CallArg::Object(handle));
                    }
                    Err(e) => {
                        release_handles(&owned);
                        return Err(Error::Message(format!("'{quoted}' is not set: its receiver could not be held for the setter: {e}")));
                    }
                },
            }
        }
        args.push(value);
        let what = format!("'{}'", setter.name);
        let outcome = self.func_eval(s, &thread, &what, |eval| {
            let eval2 = eval.cast::<ICorDebugEval2>()?;
            let held = call_values(eval, &args)?;
            let mut types: Vec<*mut c_void> = setter.type_args.iter().map(|t| t.as_raw()).collect();
            let mut raw: Vec<*mut c_void> = held.iter().map(|v| v.as_raw()).collect();
            com_call!(eval2, CallParameterizedFunction, setter.function.as_raw(), types.len() as u32, types.as_mut_ptr(), raw.len() as u32, raw.as_mut_ptr())?;
            Ok(())
        });
        release_handles(&owned);
        match outcome? {
            EvalOutcome::Value(result) => {
                if let Some(result) = &result {
                    dispose(result);
                }
                Ok(())
            }
            EvalOutcome::Threw(exception) => {
                let described = exception.as_ref().map(|e| describe_exception(&exception_details(e, &s.process.modules, 0))).unwrap_or_else(|| "an exception".into());
                if let Some(e) = &exception {
                    dispose(e);
                }
                Err(Error::Message(format!("'{quoted}' is not set: its setter '{}' threw {described}", setter.name)))
            }
        }
    }

    /// The value a setter is given, from what the user typed: converted to the parameter's
    /// type as an assignment converts it, or the text of a string to make first. Handles it
    /// makes go in `owned`, for the caller to let go once the setter has run.
    fn setter_argument(
        &mut self,
        s: &mut Stopped,
        thread: &ComPtr<ICorDebugThread>,
        frame: usize,
        setter: &eval::getter::Setter,
        text: &str,
        owned: &mut Vec<ComPtr<ICorDebugHandleValue>>,
    ) -> Result<SetterArg> {
        use eval::getter::SetterParam;
        let text = text.trim();
        let cannot = || Error::Message(format!("cannot convert '{text}' to '{}'", setter.param_name));
        let takes_string = matches!(setter.param, SetterParam::String | SetterParam::Object);
        if text == "null" {
            return match setter.param {
                SetterParam::Primitive { .. } | SetterParam::Struct(_) => Err(cannot()),
                _ => Ok(SetterArg::Ready(funceval::CallArg::Null)),
            };
        }
        if takes_string {
            if let Some(made) = s.string_to_make(frame, text) {
                return Ok(SetterArg::String(made));
            }
        }
        // The value the text names in the program, when it is not a literal.
        let live = if values::is_literal(text) { None } else { Some(s.resolve(&Source::Expression { frame, expression: text.to_string() })) };
        let modules = &s.process.modules;
        // A value of the parameter's own type is passed as it is: an enum by its bytes, a
        // struct in place, an object by a handle.
        if let Some(Ok(v)) = &live {
            if values::is_null_reference(v) && !matches!(setter.param, SetterParam::Primitive { .. } | SetterParam::Struct(_)) {
                return Ok(SetterArg::Ready(funceval::CallArg::Null));
            }
            let peeled = values::peel(v)?;
            let named = crate::types::type_name(&peeled.ty, modules).unwrap_or_default();
            if named == setter.param_name || assignable_to(&peeled, &setter.param, modules) {
                let mut et = 0u32;
                com_call!(peeled.ty, GetType, &mut et)?;
                return Ok(SetterArg::Ready(match &setter.param {
                    SetterParam::Primitive { et: param_et } => funceval::CallArg::Primitive { et: *param_et, bytes: values::read_generic(&peeled.value)? },
                    SetterParam::Struct(_) => match eval::memory::in_place_struct(&peeled.value) {
                        Some((address, bytes)) => funceval::CallArg::InPlace { value: peeled.value.clone(), address, bytes },
                        None => return Err(cannot()),
                    },
                    _ => {
                        let handle = eval::memory::strong_handle(v, HANDLE_STRONG).map_err(|e| Error::Message(format!("'{text}' could not be held for the setter: {e}")))?;
                        owned.push(handle.clone());
                        funceval::CallArg::Object(handle)
                    }
                }));
            }
        }
        match &setter.param {
            // A primitive by the assignment rules: written into a value of the parameter's
            // type the runtime makes for an argument, as an assignment writes a local.
            SetterParam::Primitive { et } => {
                let created = match *et {
                    ELEMENT_TYPE_I => ELEMENT_TYPE_I8,
                    ELEMENT_TYPE_U => ELEMENT_TYPE_U8,
                    other => other,
                };
                let scratch = com_get!(thread, CreateEval => ICorDebugEval)?;
                let temp = com_get!(scratch, CreateValue => ICorDebugValue, created, std::ptr::null_mut())?;
                match live {
                    None => values::assign(&temp, text, modules)?,
                    Some(Ok(v)) => values::assign_from(&temp, &v, modules)?,
                    Some(Err(Error::Synthetic { value, type_name })) => {
                        let literal = if type_name == "char" { value.split(' ').next().unwrap_or(&value).to_string() } else { value };
                        values::assign(&temp, &literal, modules)?
                    }
                    Some(Err(e)) => return Err(e),
                }
                Ok(SetterArg::Ready(funceval::CallArg::Primitive { et: *et, bytes: values::read_generic(&temp)? }))
            }
            // A `decimal` from an integer, a char or a decimal -- a literal, a primitive the
            // program holds, or a value the evaluator computed -- by the implicit conversions
            // (10.2.3): made in the program as a box, from its literal text.
            SetterParam::Struct(name) if name == "decimal" => {
                let literal = match live {
                    None => values::literal_type(text).filter(|(t, _)| matches!(*t, "int" | "uint" | "long" | "ulong" | "char" | "decimal")).map(|_| text.to_string()),
                    Some(Ok(v)) => {
                        let peeled = values::peel(&v)?;
                        let mut et = 0u32;
                        com_call!(peeled.ty, GetType, &mut et)?;
                        match et {
                            ELEMENT_TYPE_CHAR => Some((values::le_u64(&values::read_generic(&peeled.value)?) as u16).to_string()),
                            ELEMENT_TYPE_I1 | ELEMENT_TYPE_U1 | ELEMENT_TYPE_I2 | ELEMENT_TYPE_U2 | ELEMENT_TYPE_I4 | ELEMENT_TYPE_U4 | ELEMENT_TYPE_I8 | ELEMENT_TYPE_U8 => {
                                Some(values::primitive_text(&peeled.value, et)?)
                            }
                            _ => None,
                        }
                    }
                    Some(Err(Error::Synthetic { value, type_name })) => match type_name.as_str() {
                        "decimal" => Some(format!("{value}m")),
                        "char" => values::literal_type(value.split(' ').next().unwrap_or(&value)).map(|_| value.split(' ').next().unwrap_or(&value).to_string()),
                        "sbyte" | "byte" | "short" | "ushort" | "int" | "uint" | "long" | "ulong" => Some(value),
                        _ => None,
                    },
                    Some(Err(e)) => return Err(e),
                };
                literal.map(SetterArg::Decimal).ok_or_else(cannot)
            }
            SetterParam::Struct(name) => Err(Error::Unsupported(format!(
                "'{text}' is not a '{name}' the program holds, and passing a '{name}' made from it to a setter is not built"
            ))),
            _ => match live {
                Some(Err(e)) if !matches!(e, Error::Synthetic { .. }) => Err(e),
                _ => Err(cannot()),
            },
        }
    }

    /// Read a written value back for the response, as a request: what the user set is what
    /// they asked to see, so a getter that needs a call makes it here too.
    fn read_back(&mut self, s: &mut Stopped, name: String, source: Source) -> Result<Variable> {
        let thread_id = s.frames[source.frame()].0;
        let _replay = funceval::ReplayGuard::open();
        let (read, _, _) = self.with_initializers(s, thread_id, Allow::Run, Some(&name), Vec::new(), |s| {
            let fresh = funceval::with_calls(|| s.resolve(&source));
            s.render_read(name.clone(), fresh, &source)
        });
        s.values.offer_calls = false;
        if s.process.func_eval.mode == FuncEvalMode::OnRequest {
            s.values.authorise(source.clone());
        }
        match read {
            // A property whose getter computes its value answers with no live value behind it.
            Err(Error::Synthetic { value, type_name }) => Ok(Variable { name, value, type_name, reference: 0, named: None, indexed: None, may_be_uninitialised: false, lazy: false, memory_reference: None, value_location: None, evaluate_name: None, thrown: None }),
            // The write was made; reading it back threw (a getter that throws on what was
            // set): the read-back's answer is that throw, not a refusal of the set.
            Err(Error::Thrown(thrown)) => Ok(s.thrown_answer(name, source, *thrown)),
            other => other,
        }
    }

    /// Make one recorded call in the debuggee (`ICorDebugEval2::CallParameterizedFunction`,
    /// receiver and arguments as the strong handles and bytes the record holds), and keep
    /// what it answered at its ordinal: a strong handle on an object (the runtime hands one
    /// back; one is made where it does not), the bytes of a primitive, the exception it
    /// threw. A call that cannot be made or does not finish is remembered as that failure,
    /// so the replay refuses at exactly that call with the reason. `Err` only where the
    /// session itself cannot go on (the program exited).
    fn make_call(&mut self, s: &mut Stopped, thread_id: u32, call: funceval::Call) -> Result<()> {
        let key = call.key;
        let argc = call.args.len();
        let name = call.name.clone();
        let thread = s.thread_by_id(thread_id)?;
        let what = format!("'{name}'");
        let outcome = {
            let call = &call;
            self.func_eval(s, &thread, &what, |eval| {
                let eval2 = eval.cast::<ICorDebugEval2>()?;
                let held = call_values(eval, &call.args)?;
                let mut types: Vec<*mut c_void> = call.type_args.iter().map(|t| t.as_raw()).collect();
                let mut raw: Vec<*mut c_void> = held.iter().map(|v| v.as_raw()).collect();
                // An escalated `newobj` (step 3) is the allocation and the constructor
                // together, as the program's own `newobj` would have made them.
                // A proxy the renderer constructs (step 4) is made the same way.
                if call.new_object || call.escalation.as_ref().is_some_and(|e| e.shape == cil::Shape::NewObject) {
                    com_call!(eval2, NewParameterizedObject, call.function.as_raw(), types.len() as u32, types.as_mut_ptr(), raw.len() as u32, raw.as_mut_ptr())?;
                } else {
                    com_call!(eval2, CallParameterizedFunction, call.function.as_raw(), types.len() as u32, types.as_mut_ptr(), raw.len() as u32, raw.as_mut_ptr())?;
                }
                Ok(())
            })
        };
        let escalation = call.escalation.clone();
        let made_new = call.new_object;
        let kept_args = match escalation {
            Some(_) => call.keep_args(),
            None => {
                call.release();
                Vec::new()
            }
        };
        let answer = match outcome {
            Ok(EvalOutcome::Value(None)) => funceval::Answer::Void,
            Ok(EvalOutcome::Value(Some(value))) => kept_answer(&value, &name),
            Ok(EvalOutcome::Threw(exception)) => match exception {
                Some(exception) => {
                    let type_name = exception_details(&exception, &s.process.modules, 0).full_type_name;
                    match kept_answer(&exception, &name) {
                        funceval::Answer::Object(handle) => funceval::Answer::Threw { exception: handle, type_name },
                        _ => funceval::Answer::Failed(format!("running '{name}' in the program threw {type_name}, and the exception could not be held")),
                    }
                }
                None => funceval::Answer::Failed(format!("running '{name}' in the program threw, and the runtime did not hand the exception over")),
            },
            Err(e) => {
                // The program went away while the call ran: nothing is left to answer.
                if !matches!(self.state, State::Transition) {
                    return Err(e);
                }
                funceval::Answer::Failed(e.to_string())
            }
        };
        match escalation {
            Some(escalation) => funceval::remember_frame(escalation, key, argc, name, kept_args, answer),
            None => funceval::remember(key, argc, name, answer, made_new),
        }
        Ok(())
    }

    /// Run the type initializer of each type in `notes` that may answer a read and has not
    /// been run in this session. `Ok(true)` when one ran. A `Default` note needs the type
    /// to declare a `.cctor`: without one there is nothing that could change the zero.
    ///
    /// An initializer that fails is the answer for the evaluation that needed it, then and
    /// at every later read (`Process::init_failed`); a listing keeps its row's own reading.
    fn run_initializers(&mut self, s: &mut Stopped, thread_id: u32, subject: Option<&str>, notes: &[Pending]) -> Result<bool> {
        let mut ran = false;
        for note in notes {
            let Some((name, has_cctor)) = owner_identity(&note.owner, &s.process.modules) else { continue };
            if note.why == Why::Default && !has_cctor {
                continue;
            }
            // A default read in a type the program has demonstrably initialised is the
            // program's value; running the initializer again would change nothing, and is
            // an evaluation (an allocation) for nothing. Remembered, since it stays true.
            if note.why == Why::Default && !s.process.initialised.contains(&name) && funceval::initialised_by_evidence(&note.owner, &s.process.modules) {
                s.process.initialised.insert(name);
                continue;
            }
            if let (Some(failed), Some(subject)) = (s.process.init_failed.get(&name), subject) {
                return Err(match failed {
                    InitFailed::Threw(thrown) => Error::Thrown(Box::new(thrown.clone())),
                    InitFailed::Refused(failed) => Error::Message(format!("'{subject}' is not evaluated: {failed}")),
                });
            }
            if !s.process.initialised.insert(name.clone()) {
                continue;
            }
            let thread = s.thread_by_id(thread_id)?;
            match self.run_type_initializer(s, &thread, &note.owner, &name) {
                Ok(()) => ran = true,
                Err(e) => {
                    trace(|| format!("FuncEval initializer of {name} failed: {e}"));
                    if !matches!(self.state, State::Transition) {
                        return Err(e);
                    }
                    // A throw is the answer as it is, for this read and every later one.
                    if let Error::Thrown(thrown) = e {
                        s.process.init_failed.insert(name.clone(), InitFailed::Threw((*thrown).clone()));
                        if subject.is_some() {
                            return Err(Error::Thrown(thrown));
                        }
                        continue;
                    }
                    s.process.init_failed.insert(name.clone(), InitFailed::Refused(e.to_string()));
                    if let Some(subject) = subject {
                        return Err(Error::Message(format!("'{subject}' is not evaluated: {e}")));
                    }
                }
            }
        }
        Ok(ran)
    }

    /// Make the runtime run a type's initializer, the way both oracles do it
    /// (netcoredbg's `EvalHelpers::CreatTypeObjectStaticConstructor`, sharpdbg's
    /// `EnsureClassConstructorHasRun`; both MIT): allocate an instance without running a
    /// constructor (`ICorDebugEval2::NewParameterizedObjectNoConstructor`, whose runtime
    /// half calls `MethodTable::CheckRunClassInitThrowing` before it allocates), then
    /// `GC.SuppressFinalize` on the object so a finalizer the type declares never runs for
    /// an object the program did not make. Then let the handle go.
    fn run_type_initializer(&mut self, s: &mut Stopped, thread: &ComPtr<ICorDebugThread>, owner: &Owner, name: &str) -> Result<()> {
        let (class, args) = match owner {
            Owner::Type(t) => (com_get!(t, GetClass => ICorDebugClass)?, crate::types::type_parameters(t)?),
            Owner::Class(c) => (c.clone(), Vec::new()),
        };
        let what = format!("the type initializer of '{name}'");
        // What the request's reads saw so far was a program without this initializer run:
        // the next round may take another path, so its reads are its own from here on
        // (`funceval::checked_read`).
        funceval::forget_reads();
        let outcome = self.func_eval(s, thread, &what, |eval| {
            let eval2 = eval.cast::<ICorDebugEval2>()?;
            let mut raw: Vec<*mut c_void> = args.iter().map(|a| a.as_raw()).collect();
            com_call!(eval2, NewParameterizedObjectNoConstructor, class.as_raw(), raw.len() as u32, raw.as_mut_ptr())?;
            Ok(())
        })?;
        match outcome {
            // The runtime's `TypeInitializationException` (measured: `EvalException` with it):
            // what the program's own read of the type raises, so a throw (section 8 question 4,
            // 2026-10-26), its sentence the refusal's text it was until then. The handle is kept
            // (`Process::init_failed`), since every later read answers with the same exception.
            EvalOutcome::Threw(Some(exception)) => {
                let details = exception_details(&exception, &s.process.modules, 0);
                let sentence = format!("running {what} threw {}", describe_exception(&details));
                match values::describe(&exception, &s.process.modules, None) {
                    Ok(d) => Err(Error::thrown(d.type_name, sentence, Some(exception))),
                    // A throw whose type cannot be named stays a refusal (`interpreter_threw`'s rule).
                    Err(_) => {
                        dispose(&exception);
                        Err(Error::Message(sentence))
                    }
                }
            }
            EvalOutcome::Threw(None) => Err(Error::Message(format!("running {what} threw an exception"))),
            EvalOutcome::Value(None) => Ok(()),
            EvalOutcome::Value(Some(object)) => {
                if let Some(suppress) = suppress_finalize(&s.process.modules) {
                    let arg = object.clone();
                    let suppressed = self.func_eval(s, thread, "GC.SuppressFinalize", |eval| {
                        let mut raw = [arg.as_raw()];
                        com_call!(eval, CallFunction, suppress.as_raw(), 1, raw.as_mut_ptr())?;
                        Ok(())
                    });
                    if let Err(e) = suppressed {
                        trace(|| format!("FuncEval GC.SuppressFinalize after {name}'s initializer failed: {e}"));
                    }
                }
                dispose(&object);
                Ok(())
            }
        }
    }

    /// One evaluation in the debuggee, on `thread`, start to finish.
    ///
    /// `setup` loads the evaluation (`CallFunction`, `NewParameterizedObjectNoConstructor`);
    /// this runs it. Every other managed thread is frozen for the duration
    /// (`SetAllThreadsDebugState(THREAD_SUSPEND, thread)`, netcoredbg's choice and Visual
    /// Studio's default), the process is continued, and events are pumped here, on the
    /// controller thread, until the runtime reports this evaluation complete or thrown.
    /// The `Continue` goes through `continue_on`, so the callback guard still holds.
    ///
    /// While it runs:
    /// * a breakpoint, a `Debugger.Break()`, a step or an exception **on the evaluating
    ///   thread** is a stop inside the evaluated code, and is skipped (continued, not
    ///   counted, not reported) -- what netcoredbg and sharpdbg both do. A breakpoint in a
    ///   type initializer the user asked to run does not stop the debugger inside its own
    ///   request.
    /// * anything else gets the session's ordinary bookkeeping (a module the initializer
    ///   loads is a module, a thread it starts is a thread), and a stop it finds on another
    ///   thread -- a callback queued before the evaluation started -- is held as a deferred
    ///   stop, reported at the next `continue` the way two threads' hits at one point are.
    /// * the program's output is relayed; a request from another client waits.
    ///
    /// At the timeout (the setting's `funcEvalTimeoutMs`) the evaluation is aborted the way
    /// netcoredbg does it, which it says is vsdbg's: stop, let every thread run (a frozen
    /// thread may hold the lock the evaluation waits on), `Abort` (`RudeAbort` if refused),
    /// continue, and give it [`ABORT_GRACE`]. If even that does not end it the process is
    /// stopped where it is and the answer says so.
    fn func_eval(&mut self, s: &mut Stopped, thread: &ComPtr<ICorDebugThread>, what: &str, setup: impl FnOnce(&ComPtr<ICorDebugEval>) -> Result<()>) -> Result<EvalOutcome> {
        // While it pumps, a breakpoint hit whose gates would make calls is deferred
        // (`bookkeeping`): no evaluation is started inside another.
        let outer = std::mem::replace(&mut self.evaluating, true);
        // The program runs: the GC may move what this stop's memory references point at.
        s.values.forget_memory();
        let outcome = self.func_eval_pumped(s, thread, what, setup);
        self.evaluating = outer;
        outcome
    }

    fn func_eval_pumped(&mut self, s: &mut Stopped, thread: &ComPtr<ICorDebugThread>, what: &str, setup: impl FnOnce(&ComPtr<ICorDebugEval>) -> Result<()>) -> Result<EvalOutcome> {
        guard_not_in_callback()?;
        // A cancelled request starts no further calls.
        if self.cancel.requested() {
            return Err(Error::Message(format!("{what} was not run: the request was {CANCELLED}")));
        }
        let eval = com_get!(thread, CreateEval => ICorDebugEval)?;
        setup(&eval).map_err(|e| Error::Message(format!("{what} could not be run on this thread: {e}")))?;
        let process = s.process.attached.process.cast::<ICorDebugController>()?;
        let eval_tid = thread_id_of(thread);
        // A diagnostic, not a setting: lets the measurement in `tests/funceval_threads.rs`
        // compare what other threads do with and without the freeze.
        let freeze = std::env::var_os("HEXDBG_FUNCEVAL_OTHER_THREADS").map_or(true, |v| v != "run");
        if freeze {
            if let Err(e) = com_call!(process, SetAllThreadsDebugState, THREAD_SUSPEND, thread.as_raw()) {
                trace(|| format!("FuncEval could not freeze the other threads: {e}"));
            }
        }
        let timeout = s.process.func_eval.timeout;
        // `Debugger.NotifyOfCrossThreadDependency`'s notification, on for the evaluation
        // only, as netcoredbg does (`EvalWaiter`, MIT): code the evaluation runs announces
        // a wait on another thread with it, and every other thread is frozen, so the wait
        // would last until the timeout. `during_eval` aborts on it. The variable is a
        // diagnostic for the measurement in `tests/funceval_crossthread.rs`, not a setting.
        let notify = (std::env::var_os("HEXDBG_FUNCEVAL_CROSS_THREAD").map_or(true, |v| v != "ignore"))
            .then(|| cross_thread_notification(&s.process.modules))
            .flatten();
        let process3 = s.process.attached.process.cast::<ICorDebugProcess3>().ok();
        if let (Some(class), Some(p3)) = (&notify, &process3) {
            if let Err(e) = com_call!(p3, SetEnableCustomNotification, class.as_raw(), 1) {
                trace(|| format!("FuncEval could not enable the cross-thread notification: {e}"));
            }
        }
        trace(|| format!("FuncEval start: {what} on thread {eval_tid}, timeout {} ms, others {}", timeout.as_millis(), if freeze { "frozen" } else { "running" }));
        if let Err(e) = self.continue_on(&s.controller) {
            let _ = com_call!(process, SetAllThreadsDebugState, THREAD_RUN, std::ptr::null_mut());
            return Err(e);
        }
        let mut deadline = Instant::now() + timeout;
        // 0 running, 1 gently aborted, 2 rudely aborted.
        let mut aborted = 0u8;
        let mut skipped = 0u32;
        // When the evaluated code announced a wait on another thread and was aborted for it.
        let mut cross_thread: Option<Instant> = None;
        // Aborted for DAP `cancel` rather than for its timeout.
        let mut cancelled = false;
        let started = Instant::now();
        let finished = loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let msg = if left.is_zero() { Err(RecvTimeoutError::Timeout) } else { self.msgs.recv_timeout(left.min(CANCEL_POLL)) };
            match msg {
                // Not yet due: wait on, unless the request was cancelled (DAP `cancel`), which
                // aborts the evaluation as its timeout would.
                Err(RecvTimeoutError::Timeout) if Instant::now() < deadline && !(aborted == 0 && self.cancel.requested()) => {}
                Ok(Msg::Event(ev)) => match self.during_eval(s, ev, &eval, eval_tid, &mut skipped, &mut cross_thread) {
                    DuringEval::Continue => {
                        if cross_thread.is_some() && aborted == 0 {
                            aborted = 1;
                            deadline = Instant::now() + ABORT_GRACE;
                        }
                    }
                    DuringEval::Finished { controller, threw } => {
                        if let Some(c) = controller {
                            s.controller = c;
                        }
                        break Some(threw);
                    }
                    DuringEval::Exited => return Err(Error::State(format!("the program exited while {what} ran"))),
                },
                Ok(Msg::Output(chunk)) => self.emit(DebugEvent::Output(chunk)),
                Ok(request @ Msg::Request(..)) => self.postponed.push(request),
                Err(RecvTimeoutError::Timeout) if aborted < 2 => {
                    if aborted == 0 && Instant::now() < deadline {
                        cancelled = true;
                    }
                    // Stopped while the evaluation runs, then continued: `Stop` and
                    // `Continue` are counted, so the pair nets out around the abort.
                    let stopped = com_call!(process, Stop, 0);
                    let abort = if aborted == 0 {
                        // netcoredbg's order, which it says is vsdbg's: every thread may run
                        // from here, since a frozen one may hold what the evaluation waits on.
                        let _ = com_call!(process, SetAllThreadsDebugState, THREAD_RUN, std::ptr::null_mut());
                        com_call!(eval, Abort).map_err(|e| e.to_string()).or_else(|first| funceval::rude_abort(&eval).map_err(|e| format!("{first}; {e}")))
                    } else {
                        funceval::rude_abort(&eval).map_err(|e| e.to_string())
                    };
                    aborted += 1;
                    trace(|| format!("FuncEval {} abort after {} ms: Stop {:?}, abort {:?}", if aborted == 1 { "gentle" } else { "rude" }, timeout.as_millis(), stopped.err(), abort.as_ref().err()));
                    if let Err(e) = self.continue_on(&process) {
                        trace(|| format!("FuncEval continue after abort failed: {e}"));
                    }
                    deadline = Instant::now() + if aborted == 1 { ABORT_GRACE } else { RUDE_ABORT_GRACE };
                }
                Err(RecvTimeoutError::Timeout) => break None,
                Err(RecvTimeoutError::Disconnected) => return Err(Error::State("the engine's channel closed during an evaluation".into())),
            }
        };
        let _ = com_call!(process, SetAllThreadsDebugState, THREAD_RUN, std::ptr::null_mut());
        if let (Some(class), Some(p3)) = (&notify, &process3) {
            let _ = com_call!(p3, SetEnableCustomNotification, class.as_raw(), 0);
        }
        let ms = timeout.as_millis();
        let Some(threw) = finished else {
            let _ = com_call!(process, Stop, 0);
            s.controller = process;
            refresh_after_eval(s);
            return Err(Error::Message(format!(
                "{what} did not finish within {ms} ms and could not be aborted; the program is stopped, but the thread that ran it may not be where it was"
            )));
        };
        trace(|| format!("FuncEval returned after {:.3} ms; re-walking the stop's frames", started.elapsed().as_secs_f64() * 1000.0));
        refresh_after_eval(s);
        let (hr, value) = funceval::eval_result(&eval);
        trace(|| {
            let code = match hr {
                funceval::CORDBG_S_FUNC_EVAL_ABORTED => " CORDBG_S_FUNC_EVAL_ABORTED",
                funceval::CORDBG_S_FUNC_EVAL_HAS_NO_RESULT => " CORDBG_S_FUNC_EVAL_HAS_NO_RESULT",
                _ => "",
            };
            format!("FuncEval end: {what} {} (GetResult 0x{:08X}{code}), {skipped} stop(s) inside it skipped", if threw { "threw" } else { "completed" }, hr as u32)
        });
        if let Some(at) = cross_thread {
            if let Some(v) = &value {
                dispose(v);
            }
            trace(|| format!("FuncEval {what}: aborted on the cross-thread notification {} ms after it started", at.duration_since(started).as_millis()));
            return Err(Error::Message(format!("{what} was aborted: {}", eval::memory::CROSS_THREAD)));
        }
        if aborted > 0 {
            if let Some(v) = &value {
                dispose(v);
            }
            if cancelled {
                return Err(Error::Message(format!("{what} was {CANCELLED} and aborted; the program may have been left in a state it would not otherwise reach")));
            }
            return Err(Error::Message(format!(
                "{what} did not finish within {ms} ms (funcEvalTimeoutMs) and was aborted; the program may have been left in a state it would not otherwise reach"
            )));
        }
        Ok(if threw { EvalOutcome::Threw(value) } else { EvalOutcome::Value(value) })
    }

    /// One event that arrived while an evaluation ran (`func_eval`).
    fn during_eval(&mut self, s: &mut Stopped, ev: Event, eval: &ComPtr<ICorDebugEval>, eval_tid: u32, skipped: &mut u32, cross_thread: &mut Option<Instant>) -> DuringEval {
        let Event { controller, kind } = ev;
        trace(|| {
            let name = format!("{kind:?}");
            format!("FuncEval event during the evaluation: {}", name.split(|c: char| !c.is_alphanumeric()).next().unwrap_or(""))
        });
        if let EventKind::ExitProcess { process } = &kind {
            self.on_exit(process);
            return DuringEval::Exited;
        }
        let controller = controller.or_else(|| s.process.attached.process.cast::<ICorDebugController>().ok());
        if let EventKind::EvalComplete { eval: e, .. } | EventKind::EvalException { eval: e, .. } = &kind {
            if e.same_object(eval) {
                return DuringEval::Finished { controller, threw: matches!(kind, EventKind::EvalException { .. }) };
            }
        }
        // The evaluated code is about to wait on another thread, which is frozen: abort now
        // rather than at the timeout (netcoredbg's `ManagedCallbackCustomNotification`; a
        // notification from another thread is not the evaluation's and is let go).
        if let EventKind::CustomNotification { thread, .. } = &kind {
            if thread_id_of(thread) == eval_tid && cross_thread.is_none() {
                let abort = com_call!(eval, Abort).map_err(|e| e.to_string()).or_else(|first| funceval::rude_abort(eval).map_err(|e| format!("{first}; {e}")));
                trace(|| format!("FuncEval cross-thread notification on thread {eval_tid}: abort {:?}", abort.as_ref().err()));
                *cross_thread = Some(Instant::now());
            }
            self.continue_event(controller);
            return DuringEval::Continue;
        }
        let stop_thread = match &kind {
            EventKind::Breakpoint { thread, .. }
            | EventKind::StepComplete { thread, .. }
            | EventKind::Break { thread, .. }
            | EventKind::Exception { thread, .. }
            | EventKind::Exception2 { thread, .. }
            | EventKind::ExceptionUnwind { thread, .. } => Some(thread_id_of(thread)),
            _ => None,
        };
        if stop_thread == Some(eval_tid) {
            *skipped += 1;
            trace(|| {
                let name = format!("{kind:?}");
                format!("FuncEval skipped a stop inside the evaluated code: {}", name.split(|c: char| !c.is_alphanumeric()).next().unwrap_or(""))
            });
        } else {
            match funceval::unwatched(|| self.bookkeeping(&mut s.process, &kind)) {
                Ok(Some(stop)) => s.process.deferred_stops.push(stop),
                Ok(None) => {}
                Err(e) => eprintln!("hexdbg: event handling during an evaluation failed: {e}"),
            }
        }
        self.continue_event(controller);
        DuringEval::Continue
    }
}

/// After a func-eval every frame taken before it is neutered: re-walk each thread the stop
/// has walked, keeping the indices (and so the `frameId`s) the client already holds, and
/// hand the fresh frames to the value table. `$returnValue` is read again the same way it
/// was read at the step, since the value it held was read from a register.
fn refresh_after_eval(s: &mut Stopped) {
    if s.return_value.is_some() {
        s.return_value = return_value_after_step_out(&s.thread, &s.process.modules);
    }
    let walked: Vec<(u32, Vec<usize>)> = s.walked.iter().map(|(t, i)| (*t, i.clone())).collect();
    for (tid, indices) in walked {
        let Ok(thread) = s.thread_by_id(tid) else { continue };
        let previous: Vec<&FrameInfo> = indices.iter().map(|i| &s.frames[*i].1).collect();
        let Ok(mut infos) = frames::walk_again(&thread, &s.process.modules, &previous) else { continue };
        let callers = frames::async_callers(&infos, &s.process.modules);
        infos.extend(callers);
        for (i, (idx, mut info)) in indices.into_iter().zip(infos).enumerate() {
            if info.logical.is_none() {
                info.pseudo = s.pseudo_variables(tid, i == 0);
            }
            s.frames[idx].1 = info;
        }
    }
    let fresh: Vec<ComPtr<ICorDebugFrame>> = s.frames.iter().map(|(_, f)| f.frame.clone()).collect();
    s.values.refresh_frames(|i| fresh.get(i).cloned());
}


/// What a round of a request's replay found to make in the program: a call, or (step 5) a
/// string or a box that a call takes.
enum ToMake {
    Call(funceval::Call),
    String(String),
    Box(funceval::BoxSpec),
}

impl ToMake {
    fn release(self) {
        match self {
            ToMake::Call(call) => call.release(),
            ToMake::String(_) => {}
            ToMake::Box(spec) => spec.release(),
        }
    }

    fn named(&self) -> String {
        match self {
            ToMake::Call(call) => format!("'{}'", call.name),
            ToMake::String(text) => format!("a string {text:?}"),
            ToMake::Box(spec) => format!("a box of {}", spec.key),
        }
    }
}

/// Write a struct copy's fields into a value in the program (a box's struct, or a struct
/// field of it), field by field through the value's own object (step 5): a number at the
/// field's width, a reference by its object's address.
fn write_fields(object: &ComPtr<ICorDebugObjectValue>, fields: &[funceval::FieldWrite]) -> Result<()> {
    for field in fields {
        let target = com_get!(object, GetFieldValue => ICorDebugValue, field.class.as_raw(), field.token)?;
        match &field.value {
            funceval::BoxField::Number(number) => {
                let mut et = 0u32;
                com_call!(target, GetType, &mut et)?;
                let mut size = 0u32;
                com_call!(target, GetSize, &mut size)?;
                let mut bytes = match number {
                    cil::Value::F(f) if et == ELEMENT_TYPE_R4 => (*f as f32).to_le_bytes().to_vec(),
                    cil::Value::F(f) => f.to_le_bytes().to_vec(),
                    cil::Value::I32(i) => i64::from(*i).to_le_bytes().to_vec(),
                    cil::Value::I64(i) | cil::Value::NativeInt(i) => i.to_le_bytes().to_vec(),
                    _ => return Err(Error::Message("a field of a struct copy is not a number".into())),
                };
                bytes.resize(size as usize, 0);
                let generic = target.cast::<ICorDebugGenericValue>()?;
                com_call!(generic, SetValue, bytes.as_mut_ptr() as *mut c_void)?;
            }
            funceval::BoxField::Null => {
                let reference = target.cast::<ICorDebugReferenceValue>()?;
                com_call!(reference, SetValue, 0)?;
            }
            funceval::BoxField::Object(handle) | funceval::BoxField::Pooled(handle) => {
                let made = handle.cast::<ICorDebugReferenceValue>()?;
                let mut address = 0u64;
                com_call!(made, GetValue, &mut address)?;
                let reference = target.cast::<ICorDebugReferenceValue>()?;
                com_call!(reference, SetValue, address)?;
            }
            funceval::BoxField::Struct(inner) => {
                let nested = target.cast::<ICorDebugObjectValue>()?;
                write_fields(&nested, inner)?;
            }
        }
    }
    Ok(())
}

/// The value a setter is given (step 5): ready to pass, or a string to make first.
enum SetterArg {
    Ready(funceval::CallArg),
    String(String),
    /// A `decimal` the program does not hold, by its literal text: made in the program first,
    /// as a box (`Controller::new_decimal`), which the runtime unboxes for the parameter.
    Decimal(String),
}

fn release_handles(handles: &[ComPtr<ICorDebugHandleValue>]) {
    for handle in handles {
        let _ = com_call!(handle, Dispose);
    }
}

/// Whether a live value converts implicitly to a setter's reference parameter: anything
/// that is an object to an `object`, a string to a `string`, an object whose class or a
/// base class is the parameter's type. An interface parameter is not looked for: a value
/// of another type is refused with `cannot convert`, never passed on a guess.
fn assignable_to(peeled: &values::Peeled, param: &eval::getter::SetterParam, modules: &Modules) -> bool {
    use eval::getter::SetterParam;
    let mut et = 0u32;
    if com_call!(peeled.ty, GetType, &mut et).is_err() {
        return false;
    }
    let reference = matches!(et, ELEMENT_TYPE_CLASS | ELEMENT_TYPE_OBJECT | ELEMENT_TYPE_STRING | ELEMENT_TYPE_SZARRAY | ELEMENT_TYPE_ARRAY);
    match param {
        SetterParam::Object => reference,
        SetterParam::String => et == ELEMENT_TYPE_STRING,
        SetterParam::Reference(name) => {
            reference && values::hierarchy(&peeled.ty, modules).is_ok_and(|chain| chain.iter().any(|(t, _, _, _)| crate::types::type_name(t, modules).is_ok_and(|n| &n == name)))
        }
        _ => false,
    }
}

/// A call's arguments as the values `CallParameterizedFunction` takes, made on the eval that
/// will run it.
fn call_values(eval: &ComPtr<ICorDebugEval>, args: &[funceval::CallArg]) -> Result<Vec<ComPtr<ICorDebugValue>>> {
    let mut held: Vec<ComPtr<ICorDebugValue>> = Vec::with_capacity(args.len());
    for arg in args {
        held.push(match arg {
            funceval::CallArg::Object(handle) | funceval::CallArg::Made { handle, .. } | funceval::CallArg::Boxed { handle, .. } => handle.cast::<ICorDebugValue>()?,
            // Valid until this evaluation's `Continue`: recorded in the round just run (or
            // read for the write), with nothing run in the program since.
            funceval::CallArg::InPlace { value, .. } => value.clone(),
            funceval::CallArg::Null => com_get!(eval, CreateValue => ICorDebugValue, ELEMENT_TYPE_CLASS, std::ptr::null_mut())?,
            funceval::CallArg::Primitive { et, bytes } => {
                // `CreateValue` makes nothing wider than the primitives up to `R8`:
                // "we don't support IntPtr and UIntPtr types as arguments here"
                // (`CordbEval::CreateValueForType`). A native int or a pointer is
                // passed as the 64-bit integer it is on a 64-bit process, which the
                // left side copies into the argument slot by width.
                let created = match *et {
                    ELEMENT_TYPE_I if bytes.len() == 8 => ELEMENT_TYPE_I8,
                    ELEMENT_TYPE_U if bytes.len() == 8 => ELEMENT_TYPE_U8,
                    other => other,
                };
                let value = com_get!(eval, CreateValue => ICorDebugValue, created, std::ptr::null_mut())?;
                let generic = value.cast::<ICorDebugGenericValue>()?;
                com_call!(generic, SetValue, bytes.as_ptr() as *mut c_void)?;
                value
            }
        });
    }
    Ok(held)
}

/// A made call's result, held so it outlives the next `Continue`: the strong handle the
/// runtime hands back for an object (one is made where it is not a handle already), the
/// bytes of a primitive, read now because a non-handle value is neutered by the next run.
pub(crate) fn kept_answer(value: &ComPtr<ICorDebugValue>, name: &str) -> funceval::Answer {
    let et = values::element_type(value);
    if !matches!(et, Ok(ELEMENT_TYPE_PTR | ELEMENT_TYPE_FNPTR)) {
        if values::is_null_reference(value) {
            return funceval::Answer::Null;
        }
        if let Ok(handle) = value.cast::<ICorDebugHandleValue>() {
            return funceval::Answer::Object(handle);
        }
    }
    if let Ok(et) = et {
        // An unmanaged pointer (`RuntimeHelpers.GetMethodTable` answers a `MethodTable*`)
        // is a reference value in ICorDebug, not a generic one: its value is the address.
        if matches!(et, ELEMENT_TYPE_PTR | ELEMENT_TYPE_FNPTR) {
            if let Ok(reference) = value.cast::<ICorDebugReferenceValue>() {
                let mut address = 0u64;
                if com_call!(reference, GetValue, &mut address).is_ok() {
                    return funceval::Answer::Primitive { et, bytes: address.to_le_bytes().to_vec() };
                }
            }
        }
        let primitive = matches!(et, ELEMENT_TYPE_I | ELEMENT_TYPE_U)
            || (crate::types::is_primitive(et) && et != ELEMENT_TYPE_STRING && et != ELEMENT_TYPE_OBJECT);
        if primitive {
            if let Ok(bytes) = values::read_generic(value) {
                return funceval::Answer::Primitive { et, bytes };
            }
        }
    }
    match eval::memory::strong_handle(value, HANDLE_STRONG) {
        Ok(handle) => funceval::Answer::Object(handle),
        Err(e) => funceval::Answer::Failed(format!("'{name}' ran in the program, and what it returned could not be held for the evaluation: {e}")),
    }
}

/// The `Default` notes of `noted` whose type declares an initializer this session has not
/// run and the program has not demonstrably run: the doubt `onRequest` offers.
fn unrun_initializers(noted: &[Pending], process: &Process) -> Vec<Pending> {
    funceval::doubts(noted, &process.modules, &process.initialised)
}

/// What a lazy `evaluate` result shows: which initializer would run, hedged as the lazy
/// static row is (`values::lazy_static_text`).
fn lazy_eval_text(owners: &[(String, bool)]) -> String {
    format!("<not evaluated: this may need {} first; expand to run it>", funceval::missing_phrase(owners))
}

/// `System.Diagnostics.Debugger+CrossThreadDependencyNotification`, the class CoreLib's
/// `Debugger.NotifyOfCrossThreadDependency` raises a custom notification for.
fn cross_thread_notification(modules: &Modules) -> Option<ComPtr<ICorDebugClass>> {
    let (_, module, td) = modules.find_type("System.Diagnostics.Debugger.CrossThreadDependencyNotification")?;
    com_get!(module.raw, GetClassFromToken => ICorDebugClass, td).ok()
}

/// `System.GC.SuppressFinalize(object)`, from CoreLib.
fn suppress_finalize(modules: &Modules) -> Option<ComPtr<ICorDebugFunction>> {
    let (_, module, td) = modules.find_type("System.GC")?;
    let token = module.metadata.enum_methods(td).ok()?.into_iter().find(|md| module.metadata.method_props(*md).map(|p| p.name == "SuppressFinalize").unwrap_or(false))?;
    module.function(token).ok()
}

/// Release the strong handle an evaluation's result is held by.
fn dispose(value: &ComPtr<ICorDebugValue>) {
    if let Ok(handle) = value.cast::<ICorDebugHandleValue>() {
        let _ = com_call!(handle, Dispose);
    }
}

/// What the exception pane shows: the stop's line, the message, and a note naming the
/// innermost exception when there are inner ones (vsdbg's wording, which netcoredbg uses).
fn exception_description(text: &str, details: &ExceptionDetails) -> String {
    let mut description = text.to_string();
    if let Some(message) = details.message.as_deref().filter(|m| !m.is_empty()) {
        description.push_str(&format!(": '{message}'"));
    }
    if let Some(inner) = &details.inner {
        let mut innermost = inner.as_ref();
        while let Some(next) = &innermost.inner {
            innermost = next;
        }
        description.push_str(&format!("\n Inner exceptions found, see $exception in variables window for more details.\n Innermost exception: {}", innermost.full_type_name));
    }
    description
}

/// An exception as one line: its type and message, and its inner exception's, the way the
/// runtime's own `ToString` leads.
fn describe_exception(details: &ExceptionDetails) -> String {
    let mut out = details.full_type_name.clone();
    if let Some(m) = details.message.as_deref().filter(|m| !m.is_empty()) {
        out.push_str(&format!(": {m}"));
    }
    if let Some(inner) = &details.inner {
        out.push_str(&format!(" ---> {}", describe_exception(inner)));
    }
    out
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

/// What the method a step just returned from returned: `$returnValue`.
///
/// After a `StepComplete` with `STEP_RETURN` the thread is stopped at the return address
/// of a call in its top frame, and `ICorDebugILFrame3::GetReturnValueForILOffset` answers
/// the value that call returned, in the return register, given the IL offset of the
/// `call` or `callvirt` instruction. The runtime checks the frame's native offset against
/// that call's own return address (`CordbJITILFrame::GetReturnValueForILOffsetImpl`) and
/// refuses any other call with `E_UNEXPECTED`, so the right call is found by asking: every
/// `call` and `callvirt` in the method's IL is tried, nearest the frame's IP first (the IP
/// maps to the statement that contains the call, not to the call itself). Nothing is
/// guessed: a call the runtime does not confirm is not the one that returned.
///
/// `None` when there is nothing to show: the callee returned `void`, or a struct the
/// runtime will not read from registers (`EnsureReturnValueAllowed` refuses value types
/// other than the primitives), or a tail call, or the caller has no IL frame. Exactly
/// vsdbg's limits, because they are the runtime's.
fn return_value_after_step_out(thread: &ComPtr<ICorDebugThread>, modules: &Modules) -> Option<ComPtr<ICorDebugValue>> {
    let top = frames::walk(thread, modules).ok()?.into_iter().next()?;
    let il_frame3 = top.il_frame.as_ref()?.cast::<ICorDebugILFrame3>().ok()?;
    let function = top.function.as_ref()?;
    let code = com_get!(function, GetILCode => ICorDebugCode).ok()?;
    let mut size = 0u32;
    com_call!(code, GetSize, &mut size).ok()?;
    let mut il = vec![0u8; size as usize];
    let mut read = 0u32;
    com_call!(code, GetCode, 0, size, size, il.as_mut_ptr(), &mut read).ok()?;
    il.truncate(read as usize);

    let mut calls = Vec::new();
    let mut offset = 0u32;
    while (offset as usize) < il.len() {
        let Ok(decoded) = cil::opcode::decode(&il, offset) else { break };
        if matches!(decoded.instr, cil::opcode::Instr::Call(_) | cil::opcode::Instr::CallVirt(_)) {
            calls.push(decoded.offset);
        }
        offset = decoded.next;
    }
    calls.sort_by_key(|call| call.abs_diff(top.ip));
    calls.into_iter().find_map(|call| com_get!(il_frame3, GetReturnValueForILOffset => ICorDebugValue, call).ok())
}

/// The IL range of the statement the frame is on, for a range step.
/// A stepper for one step: over or into a range of IL (a statement's sequence-point span)
/// when one is known, else a plain step; out is out.
/// The runtime's stepper is a just-my-code stepper whatever the session's setting, as
/// netcoredbg's is: the runtime then steps *through* code without symbols (whose JMC
/// status `Module::apply_jmc` leaves off) into the next method that has some, which is
/// what a symbol-less callee that calls back into user code needs (`Start<T>` running an
/// async method's first segment, a `ForEach` running a lambda). Stepping out of such a
/// callee instead skips whatever it calls. With just-my-code off the attributes are not
/// applied, so `[DebuggerNonUserCode]` methods are entered; `[DebuggerHidden]` and
/// `[DebuggerStepThrough]` are still stepped through by the follow-up.
fn make_stepper(thread: &ComPtr<ICorDebugThread>, kind: StepKind, range: Option<(u32, u32)>) -> Result<ComPtr<ICorDebugStepper>> {
    let stepper = com_get!(thread, CreateStepper => ICorDebugStepper)?;
    com_call!(stepper, SetInterceptMask, INTERCEPT_NONE)?;
    com_call!(stepper, SetUnmappedStopMask, STOP_NONE)?;
    if let Ok(s2) = stepper.cast::<ICorDebugStepper2>() {
        let _ = com_call!(s2, SetJMC, 1);
    }
    match kind {
        StepKind::Out => com_call!(stepper, StepOut)?,
        StepKind::Over | StepKind::Into => {
            let step_in = i32::from(kind == StepKind::Into);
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
}

/// A stepper for one instruction: over or into the native range `range`, or out.
fn instruction_stepper(thread: &ComPtr<ICorDebugThread>, kind: StepKind, range: Option<(u32, u32)>) -> Result<ComPtr<ICorDebugStepper>> {
    let stepper = com_get!(thread, CreateStepper => ICorDebugStepper)?;
    com_call!(stepper, SetInterceptMask, INTERCEPT_NONE)?;
    if let Ok(s2) = stepper.cast::<ICorDebugStepper2>() {
        let _ = com_call!(s2, SetJMC, 0);
    }
    com_call!(stepper, SetUnmappedStopMask, STOP_PROLOG | STOP_EPILOG | STOP_NO_MAPPING_INFO | STOP_OTHER_UNMAPPED)?;
    com_call!(stepper, SetRangeIL, 0)?;
    match (kind, range) {
        (StepKind::Out, _) | (_, None) => com_call!(stepper, StepOut)?,
        (_, Some((start, end))) => {
            let r = COR_DEBUG_STEP_RANGE { startOffset: start, endOffset: end };
            com_call!(stepper, StepRange, i32::from(kind == StepKind::Into), &r, 1)?;
        }
    }
    Ok(stepper)
}

/// Where a step landed, and whether that is a place to stop. `Some((kind, range,
/// filtered))` is the follow-up step to issue instead; `None` means report the stop.
fn step_follow_up(
    process: &Process,
    thread: &ComPtr<ICorDebugThread>,
    reason: CorDebugStepReason,
    plan: &StepPlan,
) -> Result<Option<(StepKind, Option<(u32, u32)>, bool)>> {
    let frames = frames::walk(thread, &process.modules)?;
    let Some(top) = frames.first() else { return Ok(None) };
    let Some(module) = top.module.and_then(|i| process.modules.get(i)) else { return Ok(None) };
    let Some(pdb) = &module.pdb else {
        // No symbols: not the user's code (only reachable with just-my-code off). Out,
        // and the return resumes the step.
        return Ok(Some((StepKind::Out, None, true)));
    };
    let points = pdb.sequence_points(top.method_token);
    let user: Vec<&ppdb::SequencePoint> = points.iter().filter(|p| !p.hidden).collect();
    if user.is_empty() {
        // A method with nothing to show (an implicit constructor, an async method's
        // kickoff): keep stepping as asked over the whole of it, so a step in stops only
        // in what it calls or on the way back, and the return resumes the step.
        return Ok(Some((plan.kind, method_range(top), true)));
    }
    let first_user = user[0].il_offset;
    let at_point = user.iter().any(|p| p.il_offset == top.ip);
    let covering = statement_range(top, &process.modules);
    if !process.cfg.just_my_code && is_hidden_or_step_through(module, top.method_token) {
        // Just-my-code off still honours DebuggerHidden and DebuggerStepThrough (not
        // DebuggerNonUserCode): keep stepping *into*, so a callee with code the user
        // wants to see is entered, and the return from the attributed method resumes the
        // step. With just-my-code on the runtime never stops here (module.rs).
        return Ok(Some((StepKind::Into, covering, true)));
    }
    match reason {
        STEP_CALL if process.cfg.step_filtering && is_accessor_or_operator(module, top.method_token) => {
            // Step filtering: through a property accessor or an operator, not into it,
            // and the return resumes the step.
            Ok(Some((StepKind::Out, None, true)))
        }
        STEP_CALL if top.ip < first_user => {
            // The callee's prologue, before its first sequence point.
            Ok(Some((StepKind::Over, Some((top.ip, first_user)), false)))
        }
        STEP_NORMAL if !at_point && plan.kind != StepKind::Out => {
            // Compiler-generated code inside user code (a finally's cleanup, a hidden point).
            // A step out that lands here has arrived: it got in through a method's entry
            // (just-my-code, a continuation entered from the runtime) and the prologue
            // follow-up carried it to an await's resume label, which is where netcoredbg
            // stops too, reported as the await's line.
            Ok(Some((plan.kind, covering, false)))
        }
        STEP_NORMAL if plan.start.is_some() && plan.start == span_at(top, &process.modules) => {
            // The same source span again: several sequence points share it (`using`).
            Ok(Some((plan.kind, covering, false)))
        }
        STEP_RETURN if plan.filtered && plan.kind != StepKind::Out => {
            // Back from a callee that had nothing to show, in the middle of the statement
            // the step started in: finish that step. (A step out that passed through such
            // a frame, an async method's kickoff, has reached the caller it wanted.)
            Ok(Some((plan.kind, covering, false)))
        }
        // A return into compiler-generated code (a `using`'s finally after its Dispose,
        // the resume plumbing after an await) is a stop: the frame reports the visible
        // statement before it (`ppdb::location`), the way the caller's line is shown for
        // any return address, and the next step moves on from there.
        _ => Ok(None),
    }
}

// ------------------------------------------------------------------ async stepping

/// What a step in an async method's `MoveNext` needs to know about it.
struct AsyncContext<'a> {
    module: usize,
    info: &'a ppdb::AsyncInfo,
    /// The IP is at or past the last visible sequence point.
    at_end: bool,
    /// An `async void` method: there is no task for a caller to await, so a step out of it
    /// is an ordinary one (netcoredbg: `AsyncVoidMethodBuilder`).
    is_void: bool,
    /// Where the method completes: the hidden code after its last visible point, and
    /// the catch handler. For an async iterator also each `yield return`'s hand-over, where
    /// the awaiting consumer gets its value and runs while this `MoveNext` is suspended.
    completion_offsets: Vec<u32>,
    /// An async iterator's IP is on a `yield return`: a step over it hands the value to the
    /// consumer, which runs inside the hand-over, so it is the step out of the method.
    at_yield: bool,
}

fn async_context<'a>(frame: &FrameInfo, modules: &'a Modules) -> Option<AsyncContext<'a>> {
    let module_idx = frame.module?;
    let module = modules.get(module_idx)?;
    let pdb = module.pdb.as_ref()?;
    let info = pdb.async_info(frame.method_token)?;
    let last_user = pdb.last_user_offset(frame.method_token)?;
    let is_void = pdb
        .kickoff_method(frame.method_token)
        .and_then(|k| module.metadata.method_props(k).ok())
        .map(|p| crate::types::returns_void(&p.signature))
        .unwrap_or(false);
    let mut completion_offsets: Vec<u32> = pdb.sequence_points(frame.method_token).iter().map(|p| p.il_offset).filter(|&o| o > last_user).take(1).collect();
    completion_offsets.extend(info.catch_handler);
    let yields = iterator_yield_blocks(frame, module);
    let at_yield = !yields.is_empty() && statement_range(frame, modules).is_some_and(|range| leaves_to(frame, range, &yields));
    completion_offsets.extend(&yields);
    Some(AsyncContext { module: module_idx, info, at_end: frame.ip >= last_user, is_void, completion_offsets, at_yield })
}

/// The `yield return` hand-overs of an async iterator's `MoveNext`, the IL offset of each
/// `<>v__promiseOfValueOrEnd.SetResult(true)` (`ldarg.0; ldflda; ldc.i4.1; call`), which
/// every `yield return` leaves to once it has stored `<>2__current`. Roslyn's lowering
/// (`AsyncIteratorMethodToStateMachineRewriter`), read off the IL: the PDB records the
/// awaits of an async iterator but not its yields. Empty for any other `MoveNext`.
fn iterator_yield_blocks(frame: &FrameInfo, module: &Module) -> Vec<u32> {
    use cil::opcode::Instr;
    let meta = &module.metadata;
    let is_promise = |fd: u32| fd >> 24 == 0x04 && meta.field_props(fd).is_ok_and(|f| f.name == "<>v__promiseOfValueOrEnd");
    let is_set_result = |t: u32| t >> 24 == 0x0A && meta.member_ref_props(t).is_ok_and(|m| m.name == "SetResult");
    let Some(il) = frame_il(frame) else { return Vec::new() };
    let mut out = Vec::new();
    let mut last: Vec<(u32, Instr)> = Vec::new();
    let mut offset = 0u32;
    while (offset as usize) < il.len() {
        let Ok(decoded) = cil::opcode::decode(&il, offset) else { break };
        last.push((offset, decoded.instr));
        if last.len() > 4 {
            last.remove(0);
        }
        if let [(at, Instr::LdArg(0)), (_, Instr::LdFldA(fd)), (_, Instr::LdcI4(1)), (_, Instr::Call(call))] = last.as_slice() {
            if is_promise(fd.0) && is_set_result(call.0) {
                out.push(*at);
            }
        }
        offset = decoded.next;
    }
    out
}

/// Whether the IL in `range` of the frame's method holds a `leave` to one of `targets`.
fn leaves_to(frame: &FrameInfo, range: (u32, u32), targets: &[u32]) -> bool {
    let Some(il) = frame_il(frame) else { return false };
    let mut offset = range.0;
    while offset < range.1 && (offset as usize) < il.len() {
        let Ok(decoded) = cil::opcode::decode(&il, offset) else { return false };
        if let cil::opcode::Instr::Leave(delta) = decoded.instr {
            if targets.contains(&((decoded.next as i64 + delta as i64) as u32)) {
                return true;
            }
        }
        offset = decoded.next;
    }
    false
}

impl AsyncStep {
    fn yielding(frame: &FrameInfo, thread_id: u32, kind: StepKind, ctx: &AsyncContext) -> Result<Option<Self>> {
        let Some(next) = ctx.info.next_await(frame.ip) else { return Ok(None) };
        let bp = il_breakpoint(frame, next.yield_offset)?;
        Ok(Some(Self {
            thread_id,
            kind,
            module: ctx.module,
            method_token: frame.method_token,
            phase: AsyncPhase::Yield { resume_offset: next.resume_offset },
            instance: state_machine_handle(frame),
            breakpoints: vec![(next.yield_offset, bp)],
        }))
    }

    fn completing(frame: &FrameInfo, thread_id: u32, ctx: &AsyncContext) -> Result<Self> {
        let mut breakpoints = Vec::new();
        for &offset in &ctx.completion_offsets {
            breakpoints.push((offset, il_breakpoint(frame, offset)?));
        }
        if breakpoints.is_empty() {
            return Err(Error::State("the async method has no completion point to wait at".into()));
        }
        Ok(Self { thread_id, kind: StepKind::Out, module: ctx.module, method_token: frame.method_token, phase: AsyncPhase::Completing, instance: state_machine_handle(frame), breakpoints })
    }
}

fn il_breakpoint(frame: &FrameInfo, il_offset: u32) -> Result<ComPtr<ICorDebugFunctionBreakpoint>> {
    let function = frame.function.as_ref().ok_or_else(|| Error::State("frame has no function".into()))?;
    let code = com_get!(function, GetILCode => ICorDebugCode)?;
    let bp = com_get!(code, CreateBreakpoint => ICorDebugFunctionBreakpoint, il_offset)?;
    com_call!(bp, base.Activate, 1)?;
    Ok(bp)
}

/// A strong handle on the frame's `this`, when it is an object: the state machine of a
/// Debug build. A struct state machine lives inside its `AsyncStateMachineBox` and has no
/// handle of its own.
fn state_machine_handle(frame: &FrameInfo) -> Option<ComPtr<ICorDebugHandleValue>> {
    let object = this_object(frame)?;
    let heap = object.cast::<ICorDebugHeapValue2>().ok()?;
    com_get!(heap, CreateHandle => ICorDebugHandleValue, HANDLE_STRONG).ok()
}

fn this_object(frame: &FrameInfo) -> Option<ComPtr<ICorDebugValue>> {
    let il = frame.il_frame.as_ref()?;
    let this = com_get!(il, GetArgument => ICorDebugValue, 0).ok()?;
    let r = this.cast::<ICorDebugReferenceValue>().ok()?;
    let mut is_null = 0i32;
    com_call!(r, IsNull, &mut is_null).ok()?;
    if is_null != 0 {
        return None;
    }
    com_get!(r, Dereference => ICorDebugValue).ok()
}

/// Whether the frame's `this` is the object the handle holds. Without a handle there is
/// nothing to compare, and the answer is yes.
fn same_instance(handle: Option<&ComPtr<ICorDebugHandleValue>>, frame: &FrameInfo) -> bool {
    let Some(handle) = handle else { return true };
    let (Some(il), Ok(held)) = (frame.il_frame.as_ref(), handle.cast::<ICorDebugReferenceValue>()) else { return true };
    let Ok(this) = com_get!(il, GetArgument => ICorDebugValue, 0) else { return true };
    let Ok(this) = this.cast::<ICorDebugReferenceValue>() else { return true };
    let (mut a, mut b) = (0u64, 0u64);
    if com_call!(this, GetValue, &mut a).is_err() || com_call!(held, GetValue, &mut b).is_err() {
        return true;
    }
    a == b
}

/// A `Breakpoint` callback against the async step in progress. `None`: not one of its
/// breakpoints. `Some(None)`: handled, keep running. `Some(Some(..))`: a stop.
fn async_breakpoint(process: &mut Process, thread: &ComPtr<ICorDebugThread>, bp: &ComPtr<ICorDebugBreakpoint>) -> Result<Option<Option<(ComPtr<ICorDebugThread>, StopReason)>>> {
    let Some(step) = process.async_step.as_ref() else { return Ok(None) };
    let Ok(fbp) = bp.cast::<ICorDebugFunctionBreakpoint>() else { return Ok(None) };
    let function = com_get!(fbp, GetFunction => ICorDebugFunction)?;
    let mut offset = 0u32;
    com_call!(fbp, GetOffset, &mut offset)?;
    let (module_idx, _, token) = process.modules.for_function(&function)?;
    if module_idx != step.module || token != step.method_token || !step.breakpoints.iter().any(|(o, _)| *o == offset) {
        return Ok(None);
    }
    let mut tid = 0u32;
    com_call!(thread, GetID, &mut tid)?;
    let frames = frames::walk(thread, &process.modules)?;
    let Some(top) = frames.first() else { return Ok(Some(None)) };
    // Another instance of the same method (a parallel execution): not this step's.
    if !same_instance(step.instance.as_ref(), top) {
        return Ok(Some(None));
    }
    let (phase, step_thread) = (step.phase, step.thread_id);
    trace(|| format!("AsyncBreakpoint {phase:?} at {} IL_{offset:04X} thread {tid} (step's {step_thread})", top.name));
    match phase {
        AsyncPhase::Yield { resume_offset } => {
            if tid != step_thread {
                return Ok(Some(None));
            }
            // The await suspends. The stepper would follow `MoveNext` out into the
            // runtime; the resume breakpoint is what catches the continuation.
            for s in process.steppers.drain(..) {
                let _ = com_call!(s, Deactivate);
            }
            let bp = il_breakpoint(top, resume_offset)?;
            let step = process.async_step.as_mut().unwrap();
            for (_, old) in step.breakpoints.drain(..) {
                let _ = com_call!(old, base.Activate, 0);
            }
            step.breakpoints.push((resume_offset, bp));
            step.phase = AsyncPhase::Resume;
            Ok(Some(None))
        }
        AsyncPhase::Resume => {
            // The continuation, on whichever thread the runtime chose: the step goes on
            // from here, and from here on it is the ordinary stepper's.
            let step = process.async_step.take().unwrap();
            let stepper = make_stepper(thread, step.kind, statement_range(top, &process.modules))?;
            process.steppers.push(stepper);
            Ok(Some(None))
        }
        AsyncPhase::Completing => {
            // The method is about to complete. A user frame waiting below is a step out
            // away when the caller ran `MoveNext` synchronously and has not awaited yet.
            // A method that was *resumed* has no caller on the stack: what is below it is
            // whatever ran its continuation -- often the `SetResult` of the method it
            // awaited, user code that has already finished. Its caller is the one awaiting
            // its task, read off the heap as the `[Async]` frames are, and the step lands
            // where that caller's continuation resumes, on whichever thread it runs.
            // Resumed with no awaiting caller (a blocking wait on `async Main`'s task),
            // there is nothing to step out to and the program runs on. Otherwise the
            // awaiting caller's continuation runs inline inside `SetResult`, and a
            // just-my-code step in through the runtime stops at its `MoveNext` entry; the
            // prologue follow-up takes it to the resume label.
            let _ = process.async_step.take();
            let waiting_below = frames.iter().skip(1).any(|f| f.user_code);
            if !(waiting_below && started_synchronously(&frames, &process.modules)) {
                if let Some((caller, resume)) = awaiting_resume(top, &process.modules) {
                    let bp = il_breakpoint(&caller, resume)?;
                    let instance = caller.logical.as_ref().and_then(strong_handle);
                    trace(|| format!("AsyncComplete: awaited by {} (IL_{:04X}), waiting at its resume IL_{resume:04X}", caller.name, caller.ip));
                    process.async_step = Some(AsyncStep {
                        thread_id: tid,
                        kind: StepKind::Out,
                        module: caller.module.unwrap_or(usize::MAX),
                        method_token: caller.method_token,
                        phase: AsyncPhase::Awaiter,
                        instance,
                        breakpoints: vec![(resume, bp)],
                    });
                    process.step_plan = None;
                    return Ok(Some(None));
                }
                if waiting_below {
                    trace(|| "AsyncComplete: resumed and awaited by nothing; running on".to_string());
                    process.step_plan = None;
                    return Ok(Some(None));
                }
            }
            let (kind, range) = if waiting_below { (StepKind::Out, None) } else { (StepKind::Into, statement_range(top, &process.modules)) };
            let stepper = make_stepper(thread, kind, range)?;
            process.steppers.push(stepper);
            process.step_plan = Some(StepPlan { kind: StepKind::Out, start: None, filtered: false, target: None });
            Ok(Some(None))
        }
        AsyncPhase::Awaiter => {
            // The awaiting caller resumed: the step out lands here, in the hidden code
            // after its await, which is shown as the await's statement.
            let _ = process.async_step.take();
            process.step_plan = None;
            for s in process.steppers.drain(..) {
                let _ = com_call!(s, Deactivate);
            }
            Ok(Some(Some((thread.clone(), StopReason::Step))))
        }
    }
}

/// Whether the async `MoveNext` on top of `frames` is running its first segment, called
/// synchronously through the builder's `Start` from its kickoff method (or, for an async
/// iterator, from `MoveNextAsync`), rather than resumed as a continuation.
fn started_synchronously(frames: &[FrameInfo], modules: &Modules) -> bool {
    let (Some(top), Some(below)) = (frames.first(), frames.get(1)) else { return false };
    if below.name.contains("AsyncMethodBuilderCore.Start<") {
        return true;
    }
    let kickoff = top.module.and_then(|m| modules.get(m)).and_then(|m| m.pdb.as_ref()).and_then(|p| p.kickoff_method(top.method_token));
    below.module == top.module && kickoff == Some(below.method_token)
}

/// The caller awaiting the async method on top of the stack -- its task's continuation,
/// or for an async iterator the consumer awaiting its promise -- as `frames::async_callers`
/// finds it, and the IL offset where that caller's continuation resumes.
fn awaiting_resume(top: &FrameInfo, modules: &Modules) -> Option<(FrameInfo, u32)> {
    let caller = frames::async_callers(std::slice::from_ref(top), modules).into_iter().next()?;
    let pdb = modules.get(caller.module?)?.pdb.as_ref()?;
    let resume = pdb.async_info(caller.method_token)?.awaits.iter().find(|a| a.yield_offset == caller.ip)?.resume_offset;
    Some((caller, resume))
}

/// A strong handle on the object a reference points to (a state machine read off the heap).
fn strong_handle(value: &ComPtr<ICorDebugValue>) -> Option<ComPtr<ICorDebugHandleValue>> {
    let object = match value.cast::<ICorDebugReferenceValue>() {
        Ok(r) => {
            let mut is_null = 0i32;
            com_call!(r, IsNull, &mut is_null).ok()?;
            if is_null != 0 {
                return None;
            }
            com_get!(r, Dereference => ICorDebugValue).ok()?
        }
        Err(_) => value.clone(),
    };
    let heap = object.cast::<ICorDebugHeapValue2>().ok()?;
    com_get!(heap, CreateHandle => ICorDebugHandleValue, HANDLE_STRONG).ok()
}

/// `[DebuggerHidden]` or `[DebuggerStepThrough]` on the method, or `[DebuggerStepThrough]`
/// on its class: the two attributes that hide code even with just-my-code off.
fn is_hidden_or_step_through(module: &Module, method_token: u32) -> bool {
    const STEP_THROUGH: &str = "System.Diagnostics.DebuggerStepThroughAttribute";
    const HIDDEN: &str = "System.Diagnostics.DebuggerHiddenAttribute";
    let meta = &module.metadata;
    if meta.custom_attribute(method_token, HIDDEN).is_some() || meta.custom_attribute(method_token, STEP_THROUGH).is_some() {
        return true;
    }
    meta.method_props(method_token).map(|p| meta.custom_attribute(p.class, STEP_THROUGH).is_some()).unwrap_or(false)
}

/// A property accessor (`get_X`/`set_X`) or a user-defined operator (`op_Implicit`,
/// `op_Addition`, ...): both carry `specialname`, and those are the methods step
/// filtering steps through.
fn is_accessor_or_operator(module: &Module, method_token: u32) -> bool {
    let Ok(props) = module.metadata.method_props(method_token) else { return false };
    props.attrs & mdSpecialName != 0
        && (props.name.starts_with("get_") || props.name.starts_with("set_") || props.name.starts_with("op_"))
}

/// The IL range a source-level step from the frame's IP covers: from the last sequence
/// point at or before it (hidden or not) to the next *visible* one, or the end of the
/// method. Hidden points inside the range are compiler-generated code the step passes
/// through without a word: an await's suspend-and-resume plumbing, a `using`'s finally.
/// The same range netcoredbg computes (`SymbolReader.GetStepRangesFromIP`); ending it at
/// a hidden point instead made a return from a callee inside the statement land on that
/// point as a stop.
/// The whole of a method's IL from the frame's IP, for stepping across a method with
/// nothing to show.
fn method_range(frame: &FrameInfo) -> Option<(u32, u32)> {
    let function = frame.function.as_ref()?;
    let code = com_get!(function, GetILCode => ICorDebugCode).ok()?;
    let mut size = 0u32;
    com_call!(code, GetSize, &mut size).ok()?;
    Some((frame.ip.min(size), size))
}

/// A call `stepInTargets` lists: the method by its declaring type's name (generic arguments
/// and arity dropped, so a call through `List<int>` matches `List`1`'s frame) and its name,
/// and the label a client shows.
struct CallTarget {
    type_name: String,
    method: String,
    label: String,
}

/// The calls left in the statement `frame` stands on, in IL order -- the order they run
/// (C# evaluates arguments first): every `call`, `callvirt` and `newobj` from the frame's IP
/// to the statement's end. Under just-my-code only a method of the frame's own module (a
/// step in stops nowhere else), and with step filtering no accessor or operator (a step in
/// goes through those); never a compiler-generated name.
fn call_targets(frame: &FrameInfo, process: &Process) -> Vec<CallTarget> {
    let mut out = Vec::new();
    let Some(module) = frame.module.and_then(|i| process.modules.get(i)) else { return out };
    let Some((_, end)) = statement_range(frame, &process.modules) else { return out };
    let Some(il) = frame_il(frame) else { return out };
    let mut offset = frame.ip;
    while offset < end && (offset as usize) < il.len() {
        let Ok(decoded) = cil::opcode::decode(&il, offset) else { break };
        let token = match decoded.instr {
            cil::opcode::Instr::Call(t) | cil::opcode::Instr::CallVirt(t) | cil::opcode::Instr::NewObj(t) => Some(t.0),
            _ => None,
        };
        offset = decoded.next;
        let Some((type_name, method, own)) = token.and_then(|t| callee_name(module, t)) else { continue };
        // A local function is the user's own method under a generated name; anything else
        // with one (a lambda's body, a record's `<Clone>$`) is the compiler's.
        let local = local_function_name(&method);
        if (process.cfg.just_my_code && !own) || (method.contains('<') && local.is_none()) || type_name.contains('<') {
            continue;
        }
        if process.cfg.step_filtering && (method.starts_with("get_") || method.starts_with("set_") || method.starts_with("op_")) {
            continue;
        }
        let short = type_name.rsplit(['.', '/', '+']).next().unwrap_or(&type_name).to_string();
        let label = match local {
            Some(name) => format!("{short}.{name}"),
            None if method == ".ctor" => format!("new {short}"),
            None => format!("{short}.{method}"),
        };
        out.push(CallTarget { type_name, method, label });
    }
    out
}

/// The name a local function was written with, from the one Roslyn emits for it:
/// `<Containing>g__Name|4_0` (`g` is the local function kind in Roslyn's generated names).
fn local_function_name(method: &str) -> Option<&str> {
    let rest = method.strip_prefix('<')?;
    let (_, after) = rest.split_once(">g__")?;
    let name = after.split('|').next()?;
    (!name.is_empty()).then_some(name)
}

/// A method token's declaring type (generic arguments and arity dropped) and name, and
/// whether it is defined in this module.
pub(crate) fn callee_name(module: &crate::module::Module, token: u32) -> Option<(String, String, bool)> {
    let meta = &module.metadata;
    let plain = |name: String| {
        let name = name.split('<').next().unwrap_or(&name).to_string();
        crate::types::strip_arity(&name).to_string()
    };
    match token >> 24 {
        0x06 => {
            let props = meta.method_props(token).ok()?;
            Some((plain(meta.type_def_full_name(props.class).ok()?), props.name, true))
        }
        0x0A => {
            let mr = meta.member_ref_props(token).ok()?;
            let parent = match mr.parent >> 24 {
                0x01 => meta.type_ref_full_name(mr.parent).ok()?,
                0x02 => meta.type_def_full_name(mr.parent).ok()?,
                0x1B => crate::types::type_name_from_sig(meta, &meta.type_spec_sig(mr.parent).ok()?, &[], &[]),
                _ => return None,
            };
            let own = mr.parent >> 24 == 0x02;
            Some((plain(parent), mr.name, own))
        }
        0x2B => {
            let (method, _) = meta.method_spec_props(token).ok()?;
            callee_name(module, method)
        }
        _ => None,
    }
}

/// The IL of a frame's method.
pub(crate) fn frame_il(frame: &FrameInfo) -> Option<Vec<u8>> {
    let function = frame.function.as_ref()?;
    let code = com_get!(function, GetILCode => ICorDebugCode).ok()?;
    let mut size = 0u32;
    com_call!(code, GetSize, &mut size).ok()?;
    let mut il = vec![0u8; size as usize];
    let mut read = 0u32;
    com_call!(code, GetCode, 0, size, size, il.as_mut_ptr(), &mut read).ok()?;
    il.truncate(read as usize);
    Some(il)
}

/// Where a step into a chosen call goes when the ordinary step would stop: nowhere, in the
/// call; out, in any other callee (the return resumes the step, `filtered`); on into the
/// statement, back in the frame it started from with the statement not finished; and
/// nowhere once the statement is -- the call was never made, and the step stops where the
/// next statement starts, as a plain step in would have.
fn target_follow_up(process: &Process, thread: &ComPtr<ICorDebugThread>, target: &mut TargetPlan) -> Option<(StepKind, Option<(u32, u32)>, bool)> {
    let frames = frames::walk(thread, &process.modules).ok()?;
    let top = frames.first()?;
    if frames.len() > target.depth {
        let module = top.module.and_then(|i| process.modules.get(i))?;
        let props = module.metadata.method_props(top.method_token).ok()?;
        let type_name = module.metadata.type_def_full_name(props.class).ok()?;
        let type_name = crate::types::strip_arity(type_name.split('<').next().unwrap_or(&type_name)).to_string();
        // An override reached through a `callvirt` has another declaring type: the name
        // decides then, at the depth the call was made from.
        if props.name == target.method && (type_name == target.type_name || frames.len() == target.depth + 1) {
            if target.skip == 0 {
                return None;
            }
            target.skip -= 1;
        }
        return Some((StepKind::Out, None, true));
    }
    if frames.len() == target.depth && top.module == Some(target.module) && top.method_token == target.method_token && (target.range.0..target.range.1).contains(&top.ip) {
        return Some((StepKind::Into, statement_range(top, &process.modules), false));
    }
    None
}

fn statement_range(frame: &FrameInfo, modules: &Modules) -> Option<(u32, u32)> {
    let module = modules.get(frame.module?)?;
    let pdb = module.pdb.as_ref()?;
    let points = pdb.sequence_points(frame.method_token);
    let start = points.iter().filter(|p| p.il_offset <= frame.ip).map(|p| p.il_offset).last();
    let end = points.iter().find(|p| p.il_offset > frame.ip && !p.hidden).map(|p| p.il_offset);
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

/// A breakpoint condition, evaluated in the stopping thread's top frame from inside the
/// callback. Nothing here resumes the process; the frame and every value read through it
/// are dropped before the caller decides whether to.
/// One logpoint `{hole}` with no code run in the program (`log_point`, `never`), and one cell
/// of a trace's row in that mode (`agent.rs`): the evaluator `evaluate` uses, rendered as
/// the value layer renders a watch; the refusal's text where it is refused.
fn hole(expr: &str, top: Option<&FrameInfo>, modules: &Modules) -> std::result::Result<String, String> {
    let Some(frame) = top else { return Err("no managed frame to evaluate in".to_string()) };
    with_specifier(expr, |expr| match eval::evaluate(expr, frame, modules) {
        Ok(value) => values::describe(&value, modules, Some(&frame.frame)).map(|d| (d.value, d.type_name)).map_err(|e| e.to_string()),
        Err(Error::Synthetic { value, type_name }) => Ok((value, type_name)),
        Err(Error::Copy(copy)) => Ok((copy.text(), copy.type_name)),
        // A throw renders as the watch window's answer for it (section 8 question 4).
        Err(e) => Err(logpoint::hole_failed(expr, &e)),
    })
}

/// A logpoint's (or a trace's) hole with a Visual Studio format specifier after a comma --
/// `{n, h}`, `{name, nq}` -- applied to the answer as a watch's is (`engine::format`), never
/// inside the evaluation. Found 2026-10-24: `{n, h}` was evaluated as the expression
/// `n, h` and refused. `eval` answers the text and its type.
fn with_specifier(expr: &str, eval: impl FnOnce(&str) -> std::result::Result<(String, String), String>) -> std::result::Result<String, String> {
    match format::split(expr) {
        None => eval(expr).map(|(text, _)| text),
        Some((inner, spec)) => {
            let (text, type_name) = eval(inner)?;
            Ok(match spec {
                format::Specifier::Hex => format::hex(&text, &type_name).unwrap_or(text),
                format::Specifier::NoQuotes => format::unquoted(&text, &type_name).unwrap_or(text),
                format::Specifier::Decimal => text,
            })
        }
    }
}

fn condition_holds(cond: &str, thread: &ComPtr<ICorDebugThread>, modules: &Modules) -> Result<bool> {
    let top = frames::top(thread, modules)?.ok_or_else(|| Error::State("no managed frame to evaluate the condition in".into()))?;
    condition::holds(cond, &top, modules)
}

/// A stop's reason as a snapshot's heading and a trace's end name it.
fn reason_text(reason: &StopReason) -> String {
    match reason {
        StopReason::Entry => "entry".into(),
        StopReason::Breakpoint(_) => "breakpoint".into(),
        StopReason::Step => "step".into(),
        StopReason::Pause => "pause".into(),
        StopReason::Exception { description } => format!("exception: {description}"),
        StopReason::Goto => "goto".into(),
        StopReason::Restart => "restart".into(),
        StopReason::InstructionBreakpoint(_) => "instruction breakpoint".into(),
    }
}

fn short_type_name(full: &str) -> String {
    full.rsplit('.').next().unwrap_or(full).to_string()
}

/// The exception's type, `_message` and `_innerException` chain, read from the object
/// without evaluating anything. Bounded, because an inner-exception chain can be a
/// cycle in a corrupt heap and a debugger must not follow one forever.
fn exception_details(exception: &ComPtr<ICorDebugValue>, modules: &Modules, depth: u32) -> ExceptionDetails {
    exception_details_with(exception, modules, depth, &|e| values::member(e, "_message", modules, None).ok().and_then(|m| values::string_text(&m).ok().flatten()))
}

/// [`exception_details`], each level's message read by `message`.
fn exception_details_with(exception: &ComPtr<ICorDebugValue>, modules: &Modules, depth: u32, message: &dyn Fn(&ComPtr<ICorDebugValue>) -> Option<String>) -> ExceptionDetails {
    let full_type_name = values::describe(exception, modules, None).map(|d| d.type_name).unwrap_or_else(|_| "<unknown exception>".into());
    let text = message(exception);
    let inner = if depth < 16 {
        values::member(exception, "_innerException", modules, None).ok().filter(|v| !values::is_null_reference(v)).map(|v| Box::new(exception_details_with(&v, modules, depth + 1, message)))
    } else {
        None
    };
    ExceptionDetails { type_name: short_type_name(&full_type_name), full_type_name, message: text, inner, stack_trace: None }
}

/// The runtime's just-my-code status for the frame's method: what `apply_jmc` set from
/// the module's symbols and the debugger attributes. A frame with no function (native,
/// or none at all) is not user code.
fn is_user_code_frame(frame: &ComPtr<ICorDebugFrame>) -> bool {
    let Ok(function) = com_get!(frame, GetFunction => ICorDebugFunction) else { return false };
    let Ok(f2) = function.cast::<ICorDebugFunction2>() else { return false };
    let mut jmc = 0i32;
    com_call!(f2, GetJMCStatus, &mut jmc).is_ok() && jmc != 0
}

/// Whether a catch handler found at IL `offset` of `frame` (`CATCH_HANDLER_FOUND`'s `nOffset`)
/// is the one Roslyn wraps an `async void` method's `MoveNext` body in, which passes the
/// exception to the builder's `SetException`; that rethrows it on the synchronization context
/// or the thread pool, where nothing catches it (measured: the process dies, 134). The PDB
/// records that handler's offset for async void methods only (`AsyncInfo::catch_handler`), so
/// an `async Task` method's exception, which its task carries to whoever awaits it, stays
/// handled, and a catch the method writes itself is at another offset.
fn is_async_void_builder_catch(frame: &ComPtr<ICorDebugFrame>, offset: u32, modules: &Modules) -> bool {
    let Ok(function) = com_get!(frame, GetFunction => ICorDebugFunction) else { return false };
    let Ok((_, module, token)) = modules.for_function(&function) else { return false };
    module.pdb.as_ref().and_then(|pdb| pdb.async_info(token)).and_then(|info| info.catch_handler) == Some(offset)
}

fn module_of_frame(frame: &ComPtr<ICorDebugFrame>, modules: &Modules) -> Option<String> {
    let function = com_get!(frame, GetFunction => ICorDebugFunction).ok()?;
    modules.for_function(&function).ok().map(|(_, module, _)| module.name.clone())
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

/// Linux and macOS: the status `exitcode` kept (the PAL's reap through its `waitpid` on
/// Linux, the kernel's exit event on macOS) -- waited for briefly, since `ExitProcess` can
/// arrive first. 0 when it is not known: a process this engine did not create (an attach, a
/// launch in a terminal) is not its to reap.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn exit_code(process: &ComPtr<ICorDebugProcess>) -> i32 {
    let Some(pid) = pid_of(process) else { return 0 };
    let deadline = Instant::now() + Duration::from_millis(500);
    loop {
        if let Some(code) = crate::exitcode::exit_code(pid) {
            return code;
        }
        if Instant::now() >= deadline {
            return 0;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Other Unix: not read.
#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn exit_code(_process: &ComPtr<ICorDebugProcess>) -> i32 {
    0
}

/// `Continue` from inside a managed callback tears the debuggee down and presents as an
/// attach failure (`NEXT.md` hard-won fact 1). The controller design makes it structurally
/// impossible; this makes it loud if the structure is ever bypassed.
/// Stepping trace, appended to the file `HEXDBG_TRACE` names when it is set: every
/// runtime `StepComplete` with what the follow-up made of it, and every async breakpoint.
/// Off, it costs a `var_os` per event. A step that lands one line off is otherwise
/// undiagnosable from the outside.
pub(crate) fn trace(line: impl FnOnce() -> String) {
    use std::io::Write;
    static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let Some(path) = std::env::var_os("HEXDBG_TRACE") else { return };
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        // Milliseconds since the first trace line, so a trace is also a profile.
        let at = EPOCH.get_or_init(Instant::now).elapsed().as_secs_f64() * 1000.0;
        let _ = writeln!(f, "[{at:10.3}] {}", line());
    }
}

fn guard_not_in_callback() -> Result<()> {
    if inside_callback() {
        return Err(Error::State("Continue called from inside a managed callback; queue the event for the controller thread instead".into()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The merged reason for one thread's callbacks at one stop (2026-09-28): the step over
    /// a breakpoint on the line it ended on, in either order; otherwise the rank.
    #[test]
    fn a_step_ending_on_a_breakpoint_is_reported_as_the_step() {
        let bp = StopReason::Breakpoint(vec![1]);
        assert!(StopReason::Step.outranks(&bp));
        assert!(!bp.outranks(&StopReason::Step));
        assert!(bp.outranks(&StopReason::Pause));
        assert!(StopReason::Pause.outranks(&StopReason::Step));
        let ex = StopReason::Exception { description: String::new() };
        assert!(ex.outranks(&StopReason::Step) && ex.outranks(&bp));
        assert!(StopReason::Entry.outranks(&StopReason::Step));
    }

    #[test]
    fn continue_is_refused_inside_a_callback() {
        assert!(guard_not_in_callback().is_ok());
        let err = icordebug::callback::with_callback_scope(guard_not_in_callback).unwrap_err();
        assert!(err.to_string().contains("inside a managed callback"), "{err}");
        assert!(guard_not_in_callback().is_ok());
    }

    // The condition grammar is netcoredbg's and vsdbg's: names separated by spaces or
    // commas, exact full-name matches, the whole list negated by a leading `!`, and an
    // empty list (or a bare `!`) meaning every type.
    #[test]
    fn exception_conditions_follow_the_filter_grammar() {
        let every = Condition::parse(None);
        assert!(every.matches("System.Exception"));
        assert!(Condition::parse(Some("")).matches("System.Exception"));
        assert!(Condition::parse(Some("!")).matches("System.Exception"));

        let only = Condition::parse(Some("System.NullReferenceException"));
        assert!(only.matches("System.NullReferenceException"));
        assert!(!only.matches("System.Exception"));
        assert!(!only.matches("System.ArgumentNullException"), "no inheritance: an exact name only");

        let except = Condition::parse(Some("!System.NullReferenceException System.ArgumentNullException, System.ArgumentOutOfRangeException"));
        assert!(!except.matches("System.NullReferenceException"));
        assert!(!except.matches("System.ArgumentNullException"));
        assert!(!except.matches("System.ArgumentOutOfRangeException"));
        assert!(except.matches("System.Exception"));
    }

    #[test]
    fn filters_are_additive_and_reject_unknown_ids() {
        let mut filters = ExceptionFilters::default();
        assert!(!filters.throw_matches("System.Exception"), "no filter set means no first-chance stop");
        filters
            .set(&[
                ExceptionFilter { id: "user-unhandled".into(), condition: None },
                ExceptionFilter { id: "all".into(), condition: Some("System.NullReferenceException".into()) },
            ])
            .unwrap();
        assert!(filters.throw_matches("System.NullReferenceException"));
        assert!(!filters.throw_matches("System.Exception"));
        assert!(filters.user_unhandled_matches("System.Exception"));
        filters.set(&[ExceptionFilter { id: "all".into(), condition: None }, ExceptionFilter { id: "all".into(), condition: Some("!System.Exception".into()) }]).unwrap();
        assert!(filters.throw_matches("System.Exception"), "any one of a filter's conditions is enough");
        assert!(!filters.user_unhandled_matches("System.Exception"), "a set replaces, it does not accumulate");
        let err = filters.set(&[ExceptionFilter { id: "mda".into(), condition: None }]).unwrap_err();
        assert!(err.to_string().contains("unknown exception filter"), "{err}");
    }
}

/// A path as the expression a user would write for it, for a message (`Source::text`).
fn source_text(source: &Source) -> String {
    source.text()
}

/// The value a write's target is a part of, and how a user would write it: a row's parent,
/// or what precedes `.Name` in a `setExpression` (`byName["unit"]` of `byName["unit"].X`).
/// What `copy_receiver` asks about: whether that is a struct copy.
/// Whether a write's target under a struct copy is a static of the copy's type -- a row of
/// its `Static members` node -- which is a variable, written as any static is, not CS1612.
fn copy_static(copy: &values::StructCopy, target: &Source, modules: &Modules, frame: &ComPtr<ICorDebugFrame>) -> bool {
    matches!(target, Source::Member { name, .. } if values::static_named(&copy.ty, name, modules, Some(frame)).is_some())
}

fn copy_parent(source: &Source) -> Option<(Source, String)> {
    match source {
        Source::Member { parent, .. } => Some(((**parent).clone(), source_text(parent))),
        Source::Expression { frame, expression } => {
            let (prefix, last) = expression.trim().rsplit_once('.')?;
            let (prefix, last) = (prefix.trim(), last.trim());
            if prefix.is_empty() || last.is_empty() || !last.chars().all(|c| c.is_alphanumeric() || c == '_') || last.starts_with(|c: char| c.is_ascii_digit()) {
                return None;
            }
            Some((Source::Expression { frame: *frame, expression: prefix.to_string() }, prefix.to_string()))
        }
        _ => None,
    }
}

/// The OS process id of a debuggee.
fn pid_of(process: &ComPtr<ICorDebugProcess>) -> Option<u32> {
    let mut pid = 0u32;
    com_call!(process, GetID, &mut pid).ok().map(|_| pid)
}

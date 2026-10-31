//! Launch under the debugger, the dbgshim way (`DESIGN.md` §5).
//!
//! ```text
//! CreateProcessForLaunch(cmdline, suspend)  -> pid, resume handle
//! RegisterForRuntimeStartup(pid, cb, state) -> before the runtime starts
//! ResumeProcess
//!   … cb(pCordb) on a dbgshim thread: QI ICorDebug, Initialize, SetManagedHandler,
//!     DebugActiveProcess(pid) -> ICorDebugProcess, handed back through `state`
//! ```
//!
//! The debuggee's stdio is redirected around the create call: our stdout is the DAP
//! channel and a debuggee that inherited it would corrupt the protocol on its first
//! `Console.WriteLine`.

use std::ffi::c_void;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use icordebug::callback::{Callback, CallbackHandle, EventSink};
use icordebug::proc::{pipe_for_child_input, pipe_for_child_output, StdioSwap};
use icordebug::shim::DbgShim;
use icordebug::*;

use crate::{Error, Result};

#[derive(Debug, Clone)]
pub struct LaunchConfig {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(String, String)>,
    pub stop_at_entry: bool,
    pub just_my_code: bool,
    /// `enableStepFiltering`: a step into a property accessor or a user-defined operator
    /// steps through it instead (Visual Studio's "step over properties and operators",
    /// on by default there, in vsdbg and in netcoredbg). Off, `stepIn` enters them.
    pub step_filtering: bool,
    /// `funcEval` and `funcEvalTimeoutMs` as the configuration gave them; resolved against
    /// the settings file and the default at launch (`settings.rs`), where a bad value is
    /// the launch's error.
    pub func_eval: crate::settings::FuncEvalOverrides,
}

/// A process another party started and is holding before the runtime loads: it becomes
/// the program (on Unix the launcher `exec`s it, keeping the pid) once `release` is called.
/// The holder is the protocol layer's business (DAP `runInTerminal`); the engine registers
/// for the runtime's startup on `pid` first, then releases it, as `launch` resumes a
/// process it created suspended.
#[derive(Clone)]
pub struct HeldLaunch {
    pub pid: u32,
    pub release: Arc<dyn Fn() -> std::io::Result<()> + Send + Sync>,
}

impl std::fmt::Debug for HeldLaunch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HeldLaunch").field("pid", &self.pid).finish_non_exhaustive()
    }
}

/// Debuggee stdout/stderr text, relayed as DAP `output`.
#[derive(Debug, Clone)]
pub struct OutputChunk {
    pub stderr: bool,
    pub text: String,
}

pub struct Attached {
    // Never read: held so the ICorDebug is released with the session, not when launch returns.
    #[allow(dead_code)]
    pub cordebug: ComPtr<ICorDebug>,
    pub process: ComPtr<ICorDebugProcess>,
    // Never read: owns our reference to the managed callback `SetManagedHandler` was given.
    #[allow(dead_code)]
    pub callback: CallbackHandle,
}

type AttachResult = std::result::Result<Attached, ComError>;

struct StartupState {
    sink: Mutex<Option<EventSink>>,
    pid: u32,
    result: Mutex<Option<AttachResult>>,
    ready: Condvar,
    /// [`fail_next_start`]'s [`StartFailure::Attach`], for this start.
    fail_attach: bool,
}

unsafe extern "system" fn startup_callback(cordb: *mut c_void, parameter: *mut c_void, hr: Hresult) {
    let state = &*(parameter as *const StartupState);
    let result = (|| -> AttachResult {
        icordebug::check(hr, "RegisterForRuntimeStartup callback")?;
        let unknown = ComPtr::<icordebug::com::IUnknown>::clone_from_raw(cordb)?;
        let cordebug = unknown.cast::<ICorDebug>()?;
        com_call!(cordebug, Initialize)?;
        let sink = state.sink.lock().unwrap().take().ok_or(ComError { hr: icordebug::com::E_FAIL, what: "startup callback ran twice" })?;
        let callback = Callback::new(sink);
        com_call!(cordebug, SetManagedHandler, callback.as_interface())?;
        if state.fail_attach {
            // As the collision of two sessions failed it (`StartGate`), after the runtime's
            // announcement was answered.
            return Err(ComError { hr: 0x8013_1C08u32 as i32, what: "DebugActiveProcess (failure injected by fail_next_start)" });
        }
        let process = com_get!(cordebug, DebugActiveProcess => ICorDebugProcess, state.pid, 0)?;
        Ok(Attached { cordebug, process, callback })
    })();
    *state.result.lock().unwrap() = Some(result);
    state.ready.notify_all();
}

/// One session starting at a time in this process: from before dbgshim makes the session's
/// ICorDebug until its first managed callback. Measured 2026-10-31 (linux-x64, .NET 10.0.13,
/// dbgshim 9.0.661903): sessions starting at once in one process collided -- the "two ICorDebug
/// sessions in one process" of `tests/gates.rs` and the `DebugActiveProcess` failure
/// `0x80131C08` (`CORDBG_E_TIMEOUT`) of `tests/step_returns.rs` -- in 3 of 4 launches at once,
/// nearly every run, on an idle box (`tests/inherited.rs`). The cause, read in the source and
/// seen under strace and gdb:
///
/// - dbgshim makes each session's ICorDebug by `LoadLibrary`ing mscordbi (`CreateCoreDbg`),
///   and its PAL calls a module's `DllMain(DLL_PROCESS_ATTACH)` on *every* `LoadLibrary`, not
///   the first (`LOADRegisterLibraryDirect`, diagnostics `src/shared/pal/src/loader/module.cpp`):
///   gdb counts four attaches of `libmscordbi.so` for four sessions.
/// - mscordbi's `DllMain` attach is not idempotent: it replaces the process-wide
///   `g_pDbgTransportTarget`, whose list holds the one transport session per debuggee pid
///   (`di/cordb.cpp`, `di/dbgtransportmanager.cpp`, runtime v10.0.13).
/// - An attach reads that global three times: in `DbgTransportPipeline::DebugActiveProcess`,
///   in `BuildPlatformSpecificDataTarget` right after, and in `NewEventChannelForThisPlatform`,
///   which runs at the first event's dispatch (`ShimProcess::PreDispatchEvent`), after
///   `DebugActiveProcess` has returned. If another session's `CreateCoreDbg` lands between
///   two of them, the second finds no transport for the pid and makes another: a second
///   connection to the debuggee's FIFOs (strace: two transport threads opening one
///   debuggee's pipes, 5 ms apart, both started by the attaching thread), whose
///   `SessionRequest` the debuggee's open session takes as a protocol error, shutting its
///   transport down for good. The attach then waits out `WaitForSessionToOpen(10000)` and
///   fails `CORDBG_E_TIMEOUT`; at the third read, the first event would never come.
///
/// So a session holds this from before its ICorDebug is made until its first callback is
/// dispatched (by then all three reads are done), and a failed start releases it. A start
/// whose first callback never comes holds it for [`START_LIMIT`] at most; the next start then
/// goes ahead.
///
/// The children watcher's registrations (`children.rs`) do not take the gate: they cannot
/// (dbgshim answers them at a moment the child chooses, and the gate would be held from the
/// registration to an announcement that may never come), and they need not, because they make
/// no ICorDebug: their library provider refuses mscordbi, so dbgshim never loads it for them
/// (`DbgShim::register_for_runtime_announcement`). Before that they did, and an announcement
/// inside a session's start broke it every time (`tests/children.rs`
/// `a_childs_announcement_inside_a_starting_session_does_not_break_it`). Anything else in this
/// process that loads mscordbi must go through the gate too.
struct StartGate {
    /// The holder's ticket number and since when, if any; the next number to hand out.
    held: Mutex<(Option<(u64, Instant)>, u64)>,
    free: Condvar,
}

static STARTING: StartGate = StartGate { held: Mutex::new((None, 0)), free: Condvar::new() };

/// How long one start may hold [`STARTING`] before the next goes ahead anyway: a launch's
/// start is well under a second on an idle box and seconds under load.
const START_LIMIT: Duration = Duration::from_secs(30);

/// A start's hold on [`STARTING`], given up once: at the first callback, on a failure, or
/// when the last clone is dropped.
struct StartTicket {
    number: u64,
    done: AtomicBool,
}

impl StartTicket {
    fn take() -> Arc<StartTicket> {
        let mut held = STARTING.held.lock().unwrap_or_else(|p| p.into_inner());
        while let Some((_, since)) = held.0 {
            let Some(left) = START_LIMIT.checked_sub(since.elapsed()) else {
                eprintln!("hexdbg: another session has been starting for {}s; starting this one beside it", START_LIMIT.as_secs());
                break;
            };
            held = STARTING.free.wait_timeout(held, left).unwrap_or_else(|p| p.into_inner()).0;
        }
        let number = held.1;
        held.1 += 1;
        held.0 = Some((number, Instant::now()));
        Arc::new(StartTicket { number, done: AtomicBool::new(false) })
    }

    fn release(&self) {
        if self.done.swap(true, Ordering::AcqRel) {
            return;
        }
        let mut held = STARTING.held.lock().unwrap_or_else(|p| p.into_inner());
        // A start that outlived the limit was passed by: the gate is the later one's now.
        if matches!(held.0, Some((n, _)) if n == self.number) {
            held.0 = None;
            STARTING.free.notify_all();
        }
    }
}

impl Drop for StartTicket {
    fn drop(&mut self) {
        self.release();
    }
}

/// `sink`, giving up `ticket` at the session's first callback.
fn released_at_first_event(sink: EventSink, ticket: &Arc<StartTicket>) -> EventSink {
    let ticket = ticket.clone();
    Box::new(move |e| {
        ticket.release();
        sink(e)
    })
}

/// Quote one argument the way `CommandLineToArgvW` (and dbgshim's PAL on Unix) unquotes it.
pub fn quote_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.chars().any(|c| c.is_whitespace() || c == '"') {
        return arg.to_string();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.push_str(&"\\".repeat(backslashes));
                out.push(c);
                backslashes = 0;
            }
        }
    }
    out.push_str(&"\\".repeat(backslashes * 2));
    out.push('"');
    out
}

/// Find `dotnet` on PATH (or `DOTNET_ROOT`), as an absolute path, because the create call
/// does not search PATH on every platform.
pub fn find_dotnet() -> Option<PathBuf> {
    let exe = if cfg!(windows) { "dotnet.exe" } else { "dotnet" };
    if let Some(root) = std::env::var_os("DOTNET_ROOT") {
        let p = PathBuf::from(root).join(exe);
        if p.is_file() {
            return Some(p);
        }
    }
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let p = dir.join(exe);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn command_line(cfg: &LaunchConfig) -> Result<String> {
    Ok(program_argv(cfg)?.iter().map(|a| quote_arg(a)).collect::<Vec<_>>().join(" "))
}

/// What runs: `dotnet` and the program for a `.dll`, else the program; then its arguments.
/// Unquoted, for a launcher that execs it.
pub fn program_argv(cfg: &LaunchConfig) -> Result<Vec<String>> {
    if !cfg.program.is_file() {
        return Err(Error::Message(format!("program not found: {}", cfg.program.display())));
    }
    let mut parts = Vec::new();
    let program = cfg.program.to_string_lossy().into_owned();
    if program.to_ascii_lowercase().ends_with(".dll") {
        let dotnet = find_dotnet().ok_or_else(|| Error::Message("dotnet was not found on PATH; needed to run a .dll".into()))?;
        parts.push(dotnet.to_string_lossy().into_owned());
    }
    parts.push(program);
    parts.extend(cfg.args.iter().cloned());
    Ok(parts)
}

/// A complete environment block: ours plus the launch overrides. `None` when there are no
/// overrides, which lets the child inherit ours unchanged.
fn environment_block(cfg: &LaunchConfig) -> Option<Vec<u8>> {
    if cfg.env.is_empty() {
        return None;
    }
    let mut vars: Vec<(String, String)> = std::env::vars().collect();
    for (k, v) in &cfg.env {
        vars.retain(|(ek, _)| if cfg!(windows) { !ek.eq_ignore_ascii_case(k) } else { ek != k });
        vars.push((k.clone(), v.clone()));
    }
    let mut block = Vec::new();
    for (k, v) in vars {
        block.extend_from_slice(format!("{k}={v}").as_bytes());
        block.push(0);
    }
    block.push(0);
    Some(block)
}

/// Held while a launch has this process's standard streams swapped for its child's.
static LAUNCHING: Mutex<()> = Mutex::new(());

/// Create the process, register for startup, resume, and wait for the attach.
pub fn launch(shim: &DbgShim, cfg: &LaunchConfig, sink: EventSink, output: Sender<OutputChunk>) -> Result<Attached> {
    if !cfg.program.is_file() {
        return Err(Error::Message(format!("program not found: {}", cfg.program.display())));
    }
    let cmdline = command_line(cfg)?;
    let env = environment_block(cfg);

    // Pipes for the child's stdio. Reader threads relay stdout/stderr; stdin is a pipe we
    // never write to, which reads as EOF for the child.
    let stdin = pipe_for_child_input()?;
    let stdout = pipe_for_child_output()?;
    let stderr = pipe_for_child_output()?;

    let suspended = {
        // One swap at a time in this process: the standard streams are the process's, not the
        // thread's. Two launches at once interleaved their swaps -- the second saved the
        // first's pipes as the streams to restore, so a child got another session's pipes or
        // none of ours, and the process kept a session's pipes as its own streams afterwards
        // (measured 2026-10-31, linux-x64: four at once, three programs' output relayed by
        // another session and one's lost, and the test binary's own verdict written into a
        // debuggee's pipe; `tests/inherited.rs`). Windows' `SetStdHandle` is as process-wide.
        // Held only across the create.
        let _one = LAUNCHING.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let _swap = StdioSwap::install(&stdin.read, &stdout.write, &stderr.write)?;
        // The child's three streams and nothing else of this process's: mscordbi leaves
        // every earlier session's transport FIFOs open here, inheritable (`inherit_only_stdio`).
        icordebug::proc::inherit_only_stdio();
        shim.create_process_for_launch(&cmdline, env.as_deref(), cfg.cwd.as_deref())?
    };
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    crate::exitcode::track(suspended.pid);
    // Our copies of the child's ends must close, or EOF never arrives on the readers.
    drop(stdin.read);
    drop(stdout.write);
    drop(stderr.write);
    let _stdin_keeper = stdin.write;
    // From here on the process exists, and a failure ends it ([`Undo::Created`]).
    spawn_reader(stdout.read, false, output.clone());
    spawn_reader(stderr.read, true, output);

    wait_for_startup(shim, suspended.pid, sink, || shim.resume_process(&suspended).map_err(Error::from), Undo::Created)
}

/// The program a launcher holds (`HeldLaunch`): register for its runtime's startup, release
/// it, and wait for the attach -- `launch` without the create. Its stdio is the terminal's.
pub fn launch_held(shim: &DbgShim, held: &HeldLaunch, sink: EventSink) -> Result<Attached> {
    let release = || (held.release)().map_err(|e| Error::Message(format!("the launcher in the terminal could not be released: {e}")));
    wait_for_startup(shim, held.pid, sink, release, Undo::Held)
}

/// What a start that failed leaves behind, and how it is undone: a launch's failure does not
/// leave its program running, or frozen waiting for a debugger that is not coming. Measured
/// 2026-10-31 (linux-x64, `tests/launch_failures.rs`, 4 of 4 failing with this off): a launch
/// that failed after the create left its process behind every time -- suspended for as long
/// as this process lived, when the registration failed; alive and waiting for good, its
/// runtime having been told a debugger was coming, when the attach in the startup callback
/// failed. The same seen unforced: a launch the children watcher's collision failed
/// (`CORDBG_E_TIMEOUT`, `children.rs`) left its `Child.dll` running half an hour later, its
/// test process long gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Undo {
    /// A process this launch created (`launch`): terminated, whether or not it was let go.
    Created,
    /// A process a launcher holds for this launch (`launch_held`, the terminal's): terminated
    /// once released into the program. Before that, the launcher exits by itself when its
    /// rendezvous closes ("the debugger did not start the program").
    Held,
    /// A process someone else started, paused for a diagnostics client (`attach`): once
    /// resumed, attached to and detached from, so its runtime does not wait for a debugger
    /// forever (`children::let_go`). Not terminated: it was never this session's.
    Paused,
}

impl Undo {
    fn after_failure(self, pid: u32, went: bool) {
        match (self, went) {
            (Undo::Created, _) | (Undo::Held, true) => {
                crate::session::trace(|| format!("launch: the start failed; terminating {pid}"));
                terminate(pid);
            }
            (Undo::Paused, true) => {
                crate::session::trace(|| format!("launch: the start failed; letting {pid} go"));
                if let Some(letting_go) = crate::children::let_go(pid) {
                    let _ = letting_go.join();
                }
            }
            (Undo::Held | Undo::Paused, false) => {}
        }
    }
}

/// End `pid` (`SIGKILL`; on Windows `TerminateProcess`) and, when it is this process's child,
/// reap it rather than leave a zombie: a failed launch's process is not the PAL's to reap,
/// since no session will see it exit.
#[cfg(unix)]
fn terminate(pid: u32) {
    use std::ffi::c_int;
    extern "C" {
        fn kill(pid: c_int, sig: c_int) -> c_int;
    }
    const SIGKILL: c_int = 9;
    const WNOHANG: c_int = 1;
    unsafe {
        kill(pid as c_int, SIGKILL);
    }
    // `waitpid` is this binary's own on Linux (`exitcode.rs`), which forwards to libc's.
    #[cfg(target_os = "linux")]
    let wait = crate::exitcode::waitpid;
    #[cfg(not(target_os = "linux"))]
    let wait = {
        extern "C" {
            fn waitpid(pid: c_int, status: *mut c_int, options: c_int) -> c_int;
        }
        waitpid
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let mut status = 0;
        // `pid` reaped, or -1: not this process's child, or reaped already by another waiter.
        if unsafe { wait(pid as c_int, &mut status, WNOHANG) } != 0 || Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(windows)]
fn terminate(pid: u32) {
    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(dwDesiredAccess: u32, bInheritHandle: i32, dwProcessId: u32) -> *mut c_void;
        fn TerminateProcess(hProcess: *mut c_void, uExitCode: u32) -> i32;
        fn CloseHandle(hObject: *mut c_void) -> i32;
    }
    const PROCESS_TERMINATE: u32 = 0x0001;
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if !handle.is_null() {
            TerminateProcess(handle, 1);
            CloseHandle(handle);
        }
    }
}

/// Where a test makes the next start in this process fail ([`fail_next_start`]).
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartFailure {
    /// `RegisterForRuntimeStartup`, before the process is let go.
    Register,
    /// The attach in the startup callback, after the runtime's announcement was answered.
    Attach,
}

static FAIL_NEXT: Mutex<Option<StartFailure>> = Mutex::new(None);

/// Tests only: the next start that registers for a runtime's startup in this process (a
/// launch, a launch in a terminal, an attach to a paused process) fails at `at`, as a real
/// failure there would, so its undoing can be seen ([`Undo`]). Process-wide: a test using it
/// must be the only one starting sessions in its process meanwhile.
#[doc(hidden)]
pub fn fail_next_start(at: StartFailure) {
    *FAIL_NEXT.lock().unwrap_or_else(|p| p.into_inner()) = Some(at);
}

/// Register for the runtime's startup in `pid`, let the process go, and wait for the
/// startup callback's attach; on a failure, [`Undo`] what is left.
fn wait_for_startup(shim: &DbgShim, pid: u32, sink: EventSink, go: impl FnOnce() -> Result<()>, undo: Undo) -> Result<Attached> {
    // dbgshim makes the ICorDebug on its own thread once the runtime starts, after `go`.
    let ticket = StartTicket::take();
    let mut went = false;
    let attached = wait_for_startup_holding(shim, pid, released_at_first_event(sink, &ticket), go, &mut went);
    if attached.is_err() {
        // First: undoing a paused process's start is a session start of its own.
        ticket.release();
        undo.after_failure(pid, went);
    }
    attached
}

fn wait_for_startup_holding(shim: &DbgShim, pid: u32, sink: EventSink, go: impl FnOnce() -> Result<()>, went: &mut bool) -> Result<Attached> {
    let fail = FAIL_NEXT.lock().unwrap_or_else(|p| p.into_inner()).take();
    let state = Arc::new(StartupState {
        sink: Mutex::new(Some(sink)),
        pid,
        result: Mutex::new(None),
        ready: Condvar::new(),
        fail_attach: fail == Some(StartFailure::Attach),
    });
    if fail == Some(StartFailure::Register) {
        return Err(Error::Message("RegisterForRuntimeStartup failed (failure injected by fail_next_start)".into()));
    }
    let registration = unsafe {
        shim.register_for_runtime_startup(pid, startup_callback, Arc::as_ptr(&state) as *mut c_void)?
    };
    if let Err(e) = go() {
        let _ = shim.unregister_for_runtime_startup(registration);
        return Err(e);
    }
    *went = true;

    let waited = {
        let guard = state.result.lock().unwrap();
        let (mut guard, timeout) = state.ready.wait_timeout_while(guard, Duration::from_secs(60), |r| r.is_none()).unwrap();
        if timeout.timed_out() {
            None
        } else {
            guard.take()
        }
    };
    let _ = shim.unregister_for_runtime_startup(registration);
    match waited {
        Some(Ok(attached)) => Ok(attached),
        Some(Err(e)) => Err(Error::Com(e)),
        None => {
            // The state must outlive a callback that could still fire; leak it rather than
            // free memory a dbgshim thread may touch.
            std::mem::forget(state);
            Err(Error::Timeout("the runtime to start in the debuggee"))
        }
    }
}

/// Attach to a process someone else started: the spike's path, `DESIGN.md` §5. The
/// runtime has to be up, so its module is polled for (not loaded yet and cannot look
/// are different answers, `NEXT.md` hard-won fact 6), then dbgshim names the exact
/// ICorDebug for that runtime and `DebugActiveProcess` takes the process. No stdio here:
/// the process's output was never ours to redirect.
///
/// A process started paused for a diagnostics client (`DOTNET_DefaultDiagnosticPortSuspend=1`,
/// the way to catch a service or a container's program from its first line) has loaded its
/// runtime but not yet initialised its debugger -- the pause comes first in `EEStartup` -- so
/// `DebugActiveProcess` refuses it. Such a process is caught as a launch is: registered for
/// the runtime's startup, then released with the diagnostics protocol's `ResumeRuntime`
/// ([`paused_at_startup`], [`resume_runtime`]). Linux only.
pub fn attach(shim: &DbgShim, pid: u32, sink: EventSink) -> Result<Attached> {
    if let Some(socket) = paused_at_startup(pid) {
        return wait_for_startup(shim, pid, sink, || resume_runtime(&socket), Undo::Paused);
    }
    let coreclr = icordebug::proc::wait_for_coreclr(pid, Duration::from_secs(20))
        .ok_or_else(|| Error::Message(format!("no .NET runtime found in process {pid} (is it a managed process that is still running?)")))?;
    let version = shim.create_version_string_from_module(pid, &coreclr)?;
    // `CreateDebuggingInterfaceFromVersion` is dbgshim's `CreateCoreDbg` too ([`StartGate`]).
    let ticket = StartTicket::take();
    let attached = (|| -> Result<Attached> {
        let cordebug = shim.create_debugging_interface(&version)?;
        com_call!(cordebug, Initialize)?;
        let callback = Callback::new(released_at_first_event(sink, &ticket));
        com_call!(cordebug, SetManagedHandler, callback.as_interface())?;
        let process = com_get!(cordebug, DebugActiveProcess => ICorDebugProcess, pid, 0)?;
        Ok(Attached { cordebug, process, callback })
    })();
    if attached.is_err() {
        ticket.release();
    }
    attached
}

/// The diagnostics socket of a process paused at startup for a diagnostics client: its
/// environment asks for the pause (`DOTNET_DefaultDiagnosticPortSuspend=1`), its default
/// diagnostics port is open, and no `.NET Debugger` thread exists yet -- the runtime names
/// the thread when it initialises its debugger, which the pause precedes (measured
/// 2026-10-24, .NET 10.0.13: a paused process has `.NET EventPipe` and `.NET SynchManag`
/// only; one running also has `.NET Debugger`, `.NET DebugPipe`, `.NET Finalizer`).
#[cfg(target_os = "linux")]
pub fn paused_at_startup(pid: u32) -> Option<PathBuf> {
    let environ = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
    let vars: Vec<&[u8]> = environ.split(|&b| b == 0).collect();
    let var = |name: &str| vars.iter().find_map(|v| v.strip_prefix(name.as_bytes()).and_then(|r| r.strip_prefix(b"="))).map(|v| String::from_utf8_lossy(v).into_owned());
    if var("DOTNET_DefaultDiagnosticPortSuspend").as_deref() != Some("1") {
        return None;
    }
    let tasks = std::fs::read_dir(format!("/proc/{pid}/task")).ok()?;
    let debugger_up = tasks.flatten().any(|t| std::fs::read_to_string(t.path().join("comm")).is_ok_and(|c| c.trim_end() == ".NET Debugger"));
    if debugger_up {
        return None;
    }
    // The runtime makes its socket under its own TMPDIR, `/tmp` without one, named for its
    // pid and its start time (`/proc/<pid>/stat` field 22, the disambiguation key): a
    // socket a dead process left under the same pid is another name (measured 2026-10-24: a
    // container restart reused pids, and the first match by pid alone was a dead socket).
    let dir = var("TMPDIR").filter(|d| !d.is_empty()).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/tmp"));
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // Fields after the command name, which is in parentheses and may hold spaces: the start
    // time is the 20th of them (field 22 overall).
    let start_time = stat.rsplit_once(')')?.1.split_whitespace().nth(19)?.to_string();
    let socket = dir.join(format!("dotnet-diagnostic-{pid}-{start_time}-socket"));
    socket.exists().then_some(socket)
}

/// macOS: the same three facts, read without `/proc`. The environment is the process's
/// `KERN_PROCARGS2`; the runtime's debugger is taken to be up when its transport pipe
/// (`clr-debug-pipe-<pid>-...-in`) exists, which `Debugger::Startup` makes after the pause;
/// the socket is named for the pid and the start time in seconds (`proc_pidinfo`). Measured
/// 2026-10-25 (osx-arm64, .NET 10.0.11): a paused process has
/// `$TMPDIR/dotnet-diagnostic-<pid>-<start seconds>-socket` and no transport pipe.
#[cfg(target_os = "macos")]
pub fn paused_at_startup(pid: u32) -> Option<PathBuf> {
    let vars = macos_environment(pid)?;
    let var = |name: &str| vars.iter().find_map(|v| v.strip_prefix(name).and_then(|r| r.strip_prefix('='))).map(str::to_string);
    if var("DOTNET_DefaultDiagnosticPortSuspend").as_deref() != Some("1") {
        return None;
    }
    let dir = var("TMPDIR").filter(|d| !d.is_empty()).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/tmp"));
    let pipe = format!("clr-debug-pipe-{pid}-");
    let debugger_up = std::fs::read_dir(&dir).into_iter().flatten().flatten().any(|e| e.file_name().to_str().is_some_and(|n| n.starts_with(&pipe) && n.ends_with("-in")));
    if debugger_up {
        return None;
    }
    let start = crate::children::libproc::bsd_info(pid)?.pbi_start_tvsec;
    let socket = dir.join(format!("dotnet-diagnostic-{pid}-{start}-socket"));
    socket.exists().then_some(socket)
}

/// A process's environment, from `sysctl` `KERN_PROCARGS2`: its argument count, its
/// executable's path, padding, its arguments, then its environment, each NUL-terminated.
#[cfg(target_os = "macos")]
fn macos_environment(pid: u32) -> Option<Vec<String>> {
    use std::ffi::{c_int, c_void};
    extern "C" {
        fn sysctl(name: *const c_int, namelen: u32, oldp: *mut c_void, oldlenp: *mut usize, newp: *const c_void, newlen: usize) -> c_int;
    }
    const CTL_KERN: c_int = 1;
    const KERN_ARGMAX: c_int = 8;
    const KERN_PROCARGS2: c_int = 49;
    let mut argmax: c_int = 0;
    let mut len = std::mem::size_of::<c_int>();
    if unsafe { sysctl([CTL_KERN, KERN_ARGMAX].as_ptr(), 2, (&mut argmax as *mut c_int).cast(), &mut len, std::ptr::null(), 0) } != 0 || argmax <= 0 {
        return None;
    }
    let mut buf = vec![0u8; argmax as usize];
    let mut len = buf.len();
    if unsafe { sysctl([CTL_KERN, KERN_PROCARGS2, pid as c_int].as_ptr(), 3, buf.as_mut_ptr().cast(), &mut len, std::ptr::null(), 0) } != 0 || len < 4 {
        return None;
    }
    let buf = &buf[..len];
    let argc = i32::from_ne_bytes(buf[..4].try_into().ok()?) as usize;
    let mut fields = buf[4..].split(|&b| b == 0);
    // The executable's path, then the padding's empty fields.
    fields.next()?;
    let mut fields = fields.skip_while(|f| f.is_empty());
    for _ in 0..argc {
        fields.next()?;
    }
    Some(fields.take_while(|f| !f.is_empty()).map(|f| String::from_utf8_lossy(f).into_owned()).collect())
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn paused_at_startup(_pid: u32) -> Option<PathBuf> {
    None
}

/// The diagnostics IPC protocol's `ResumeRuntime` (command set `Process` 0x04, command 0x01;
/// `dotnet/diagnostics` `documentation/design-docs/ipc-protocol.md`), sent to `socket`: a
/// 20-byte header -- `DOTNET_IPC_V1\0`, the message's size, the command set and id, two
/// reserved bytes -- and no payload. The answer is a header with command set 0xFF (server)
/// and id 0x00 (OK) or 0xFF (error, a 4-byte HRESULT after it).
#[cfg(unix)]
pub fn resume_runtime(socket: &Path) -> Result<()> {
    use std::io::Write;
    use std::os::unix::net::UnixStream;
    let failed = |e: std::io::Error| Error::Message(format!("the paused process could not be resumed through {}: {e}", socket.display()));
    // The socket's file exists from its `bind`, a moment before the runtime listens on it
    // (measured: vscode-smoke attaching as soon as the file appeared was refused), so a
    // refusal is retried for a while.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut stream = loop {
        match UnixStream::connect(socket) {
            Ok(s) => break s,
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused && std::time::Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(failed(e)),
        }
    };
    stream.set_read_timeout(Some(Duration::from_secs(10))).map_err(failed)?;
    let mut message = Vec::with_capacity(20);
    message.extend_from_slice(b"DOTNET_IPC_V1\0");
    message.extend_from_slice(&20u16.to_le_bytes());
    message.extend_from_slice(&[0x04, 0x01, 0, 0]);
    stream.write_all(&message).map_err(failed)?;
    let mut header = [0u8; 20];
    stream.read_exact(&mut header).map_err(failed)?;
    match (header[16], header[17]) {
        (0xFF, 0x00) => Ok(()),
        (set, id) => {
            let mut code = [0u8; 4];
            let hr = stream.read_exact(&mut code).map(|_| u32::from_le_bytes(code)).unwrap_or(0);
            Err(Error::Message(format!("the paused process refused ResumeRuntime (answer 0x{set:02X}/0x{id:02X}, 0x{hr:08X})")))
        }
    }
}

#[cfg(not(unix))]
pub fn resume_runtime(_socket: &Path) -> Result<()> {
    Err(Error::Message("resuming a process paused at startup is not supported on this system".into()))
}

fn spawn_reader(mut file: std::fs::File, stderr: bool, output: Sender<OutputChunk>) {
    std::thread::Builder::new()
        .name(if stderr { "debuggee-stderr" } else { "debuggee-stdout" }.into())
        .spawn(move || {
            let mut buf = [0u8; 4096];
            let mut pending: Vec<u8> = Vec::new();
            loop {
                match file.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        pending.extend_from_slice(&buf[..n]);
                        // Emit complete lines; keep a partial line for the next read so a
                        // multi-byte character split across reads is not mangled.
                        if let Some(last_nl) = pending.iter().rposition(|&b| b == b'\n') {
                            let text = String::from_utf8_lossy(&pending[..=last_nl]).into_owned();
                            pending.drain(..=last_nl);
                            if output.send(OutputChunk { stderr, text }).is_err() {
                                break;
                            }
                        }
                    }
                }
            }
            if !pending.is_empty() {
                let _ = output.send(OutputChunk { stderr, text: String::from_utf8_lossy(&pending).into_owned() });
            }
        })
        .expect("spawn reader thread");
}

/// The path a launched module reports, compared with the program path from the launch
/// request. Both are absolute; case and separators may differ on Windows.
pub fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => ppdb::same_document(&a.to_string_lossy(), &b.to_string_lossy()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting_follows_the_windows_rules() {
        assert_eq!(quote_arg("plain"), "plain");
        assert_eq!(quote_arg("with space"), "\"with space\"");
        assert_eq!(quote_arg("say \"hi\""), "\"say \\\"hi\\\"\"");
        assert_eq!(quote_arg("trailing\\"), "trailing\\");
        assert_eq!(quote_arg("trailing \\"), "\"trailing \\\\\"");
        assert_eq!(quote_arg(""), "\"\"");
    }
}

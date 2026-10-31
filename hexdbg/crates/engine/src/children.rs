//! Child processes (2026-10-24, ROADMAP §4E multi-process): a debuggee that starts another
//! .NET program -- `Process.Start("dotnet", "Child.dll")`, or a host such as `dotnet run` or
//! `dotnet test` starting the program it built -- gets that program debugged too, as VS
//! Code's JavaScript debugger does for Node's children. The engine's half is noticing the
//! child and holding it at its runtime's startup; opening a session for it is the protocol
//! layer's (DAP `startDebugging`), and the child's own debugger attaches from another
//! process.
//!
//! ```text
//! watcher thread, every POLL:  the debuggee's process tree (`/proc/<pid>/task/*/children`)
//!   a new descendant  -> RegisterForRuntimeStartup3(pid)  (dbgshim; nothing attaches, and no
//!                         ICorDebug is made: its library provider refuses mscordbi)
//!   its runtime starts -> the callback: DebugEvent::ChildProcess, and the callback *blocks*
//!                         -- the runtime waits in PAL_NotifyRuntimeStarted for it to return,
//!                         after its debugger transport is up and before any managed code
//!   the child's debugger attaches (DebugActiveProcess, from its own process) and says so
//!                      -> ChildProcess::release: the callback returns, the runtime goes on
//! ```
//!
//! The runtime announces its startup to whoever registered for its pid (named semaphores
//! keyed by pid and start time, `debugger.cpp` `Debugger::Startup`), and an attach is the same
//! `DebugActiveProcess` whoever makes it; so a registration in this process holds the child
//! for a debugger in another. A descendant that is not .NET never starts a runtime; its
//! registration goes when it exits, and its own descendants are watched through it.
//!
//! A child first seen with its debugger transport already up (the `clr-debug-pipe-<pid>-<key>-in`
//! file `Debugger::Startup` makes before the announcement) is past, or about to be past, its
//! announcement, and dbgshim would call back at once without holding anything (its
//! `IsCoreClrProcessReady`, the same look): it is announced as found late (`at_startup`
//! false), not registered for, and its debugger attaches to it running -- what it ran before
//! that was not debugged. Seen before the transport is up, it is registered for before the
//! look dbgshim makes, and its announcement is held. The one gap: a runtime that goes from
//! making its transport to its announcement inside the microseconds between this look and
//! the registration is announced as caught at startup though it was not held. A child whose
//! runtime is mapped and that has announced nothing within [`LATE`] (a transport somewhere
//! this process does not look, `TMPDIR` differing) is announced as found late too. A child
//! given to another session is not descended into: its own children are that session's to
//! watch.
//!
//! Linux reads `/proc`; macOS asks `ps` (built, not run here). Windows is not built: there is
//! no `/proc`, and dbgshim's startup registration there is a different mechanism.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use icordebug::shim::{DbgShim, StartupRegistration};
use icordebug::Hresult;

use crate::session::DebugEvent;

/// How often the watcher looks. A `dotnet` child goes from its fork to its debugger transport
/// -- past which it cannot be held -- in 10 to 18 ms on the Linux box this was measured on
/// (2026-10-24, ten runs of corpus `Children/Parent`, load 5 on 4 cores), so the look is
/// every millisecond, and cheap: on Linux the newest pid the kernel handed out
/// (`/proc/loadavg`), on macOS the root's tree itself (`proc_listchildpids`, a syscall per
/// process in it), with the tree read in full only when that has changed or every [`WALK`].
/// (macOS first asked `ps` every 50 ms; on an M4, 2026-10-25, the parent, its child and the
/// child's exit all fit between two looks.)
const POLL: Duration = Duration::from_millis(1);

/// How often the tree is read, and the tracked children's state checked, when no process has
/// been created.
const WALK: Duration = Duration::from_millis(50);

/// How long a child is held at its runtime's startup for its debugger to attach. Past it the
/// child is let go undebugged rather than left hanging: the client may never open the session.
pub const HOLD: Duration = Duration::from_secs(30);

/// How long a child still held when its parent's session ends (or the parent exits) is given
/// for the session being opened for it to attach, before it is abandoned.
const GRACE: Duration = Duration::from_secs(5);

/// How often a tracked child is looked at for a mapped runtime that never announced itself:
/// every walk where that is a read of `/proc`; on macOS it is an `lsof`, so once a second
/// (well inside [`LATE`]).
#[cfg(not(target_os = "macos"))]
const RUNTIME_LOOK: Duration = WALK;
#[cfg(target_os = "macos")]
const RUNTIME_LOOK: Duration = Duration::from_secs(1);

/// How long a child first seen with its runtime already mapped is given for the startup
/// announcement before it is taken to have started before it was seen.
const LATE: Duration = Duration::from_secs(5);

/// A .NET process the debuggee started, directly or through processes that are not .NET.
#[derive(Clone)]
pub struct ChildProcess {
    pub pid: u32,
    /// Its command line, as `/proc` (or `ps`) gave it when its runtime was found.
    pub command_line: Vec<String>,
    /// Caught at its runtime's startup and held there until [`ChildProcess::release`]: nothing
    /// managed has run. False when it was found with its runtime already running.
    pub at_startup: bool,
    hold: Option<Arc<Hold>>,
}

impl std::fmt::Debug for ChildProcess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChildProcess").field("pid", &self.pid).field("command_line", &self.command_line).field("at_startup", &self.at_startup).finish_non_exhaustive()
    }
}

impl ChildProcess {
    /// The name the program is known by: the assembly under `dotnet`, else the executable.
    pub fn name(&self) -> String {
        crate::procs::names_of(&self.command_line).pop().unwrap_or_else(|| self.pid.to_string())
    }

    /// Let the child's runtime go on: its debugger has attached. Idempotent; nothing for a
    /// child found late.
    pub fn release(&self) {
        if let Some(hold) = &self.hold {
            hold.end(Phase::Released);
        }
    }

    /// Let the child's runtime go on with no debugger: none attached, and none will. A runtime
    /// whose startup announcement was answered takes itself to be debugged
    /// (`MarkDebuggerAttachedInternal`, `debugger.cpp`) and waits at its first debugger event
    /// for a debugger to connect -- forever, measured 2026-10-24 -- so the engine attaches and
    /// detaches once to let it run ([`let_go`]). Idempotent; nothing once released, or for a
    /// child found late.
    pub fn abandon(&self) {
        if let Some(hold) = &self.hold {
            hold.end(Phase::Abandoned);
        }
    }
}

/// Where a child's startup registration is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Registered; the runtime has not announced its startup.
    Waiting,
    /// The runtime announced it and waits in the callback.
    Held,
    /// Told to go on, its debugger attached; the callback is returning.
    Released,
    /// Told to go on with no debugger; the callback is returning, and lets it go ([`let_go`]).
    Abandoned,
    /// The callback has returned (or never will hold): the registration can go.
    Done,
    /// Found running without an announcement; an announcement that still comes is let go.
    Late,
}

struct Hold {
    pid: u32,
    phase: Mutex<Phase>,
    changed: Condvar,
    events: Mutex<Sender<DebugEvent>>,
    /// Announced to the session: a child given to it, not descended into.
    announced: AtomicBool,
    /// The attach-and-detach that lets an abandoned child go ([`let_go`]), to wait for before
    /// the session (and maybe this process) ends: a child left announced-to with no debugger
    /// would hang.
    letting_go: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Hold {
    /// End a hold, `Released` or `Abandoned`; nothing when it is not held.
    fn end(&self, how: Phase) {
        let mut phase = self.phase.lock().unwrap();
        if *phase == Phase::Held {
            *phase = how;
            self.changed.notify_all();
        }
    }

    fn phase(&self) -> Phase {
        *self.phase.lock().unwrap()
    }
}

/// dbgshim's startup callback for a child: announce it and hold its runtime until released.
/// `parameter` is an `Arc<Hold>`'s pointer the watcher keeps alive until the registration is
/// gone.
///
/// No ICorDebug is made for the child here: the registration's library provider refuses
/// mscordbi (`DbgShim::register_for_runtime_announcement`), so `cordb` is null and `hr`
/// failed on every announcement -- the child's own debugger makes its own ICorDebug, and an
/// abandoned one is let go through a session of its own. With no provider, dbgshim
/// `LoadLibrary`'d mscordbi here to make an ICorDebug this callback never used, at a moment
/// the child chose; mscordbi's `DllMain` attach, run again on every `LoadLibrary`, replaced
/// the transport target a session starting in this process was reading, and that session's
/// attach failed `CORDBG_E_TIMEOUT` (`launch.rs`, `StartGate`; measured 2026-10-31,
/// linux-x64, `tests/children.rs` `a_childs_announcement_inside_a_starting_session_does_not_break_it`).
/// A failed `hr` answered the runtime's announcement all the same, so a child still alive
/// is announced; one gone is not (dbgshim's error path for a process that went away).
unsafe extern "system" fn child_runtime_started(cordb: *mut c_void, parameter: *mut c_void, hr: Hresult) {
    let raw = parameter as *const Hold;
    Arc::increment_strong_count(raw);
    let hold = Arc::from_raw(raw);
    {
        let mut phase = hold.phase.lock().unwrap();
        if *phase != Phase::Waiting || (hr < 0 && !alive(hold.pid)) {
            if *phase == Phase::Waiting {
                *phase = Phase::Done;
            }
            return;
        }
        *phase = Phase::Held;
        hold.announced.store(true, Ordering::SeqCst);
    }
    crate::session::trace(|| format!("children: {} announced its runtime's startup (hr 0x{:08X}, ICorDebug {}); held", hold.pid, hr as u32, if cordb.is_null() { "none" } else { "made" }));
    let child = ChildProcess { pid: hold.pid, command_line: command_line(hold.pid), at_startup: true, hold: Some(hold.clone()) };
    let _ = hold.events.lock().unwrap().send(DebugEvent::ChildProcess(child));
    let mut phase = hold.phase.lock().unwrap();
    let deadline = Instant::now() + HOLD;
    while *phase == Phase::Held {
        let Some(left) = deadline.checked_duration_since(Instant::now()) else { break };
        phase = hold.changed.wait_timeout(phase, left).unwrap().0;
    }
    // Abandoned, or held past `HOLD` with no word: no debugger is coming.
    if *phase != Phase::Released {
        crate::session::trace(|| format!("children: {} was not attached ({:?}); letting it go", hold.pid, *phase));
        *hold.letting_go.lock().unwrap() = let_go(hold.pid);
    }
    *phase = Phase::Done;
    hold.changed.notify_all();
}

/// Attach to a child no debugger will attach to, and detach: the runtime then runs on as if
/// never announced (`ChildProcess::abandon`). Through a session of its own, on its own
/// thread: the callback that calls this returns first, so the runtime can answer the attach.
/// Its controller thread stays, idle, for the rest of the process: one per abandoned child.
/// Also how a failed attach to a process paused at startup lets it go (`launch.rs`, `Undo`).
pub(crate) fn let_go(pid: u32) -> Option<std::thread::JoinHandle<()>> {
    std::thread::Builder::new().name("hexdbg-child-let-go".into()).spawn(move || {
        use crate::session::{Engine, Request};
        let Ok((engine, events)) = Engine::start() else { return };
        let attached = engine.request(Request::Attach { pid, just_my_code: true, step_filtering: true, func_eval: Default::default() });
        if let Err(e) = attached {
            crate::session::trace(|| format!("children: letting {pid} go: attach failed: {e}"));
            return;
        }
        let _ = engine.request(Request::ConfigurationDone);
        // Detach once the runtime is talking: its first module.
        let deadline = Instant::now() + Duration::from_secs(5);
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match events.recv_timeout(left) {
                Ok(DebugEvent::Module(_)) | Ok(DebugEvent::Exited { .. }) | Err(_) => break,
                Ok(_) => {}
            }
        }
        let _ = engine.request(Request::Disconnect { terminate: false });
    })
    .ok()
}

/// One descendant being watched.
struct Tracked {
    hold: Arc<Hold>,
    registration: Option<StartupRegistration>,
    /// When its runtime was first seen mapped while no announcement had come.
    runtime_seen: Option<Instant>,
    /// When it was last looked at for a mapped runtime ([`RUNTIME_LOOK`]).
    runtime_looked: Option<Instant>,
    /// Handed to a session (announced at startup or late): not descended into.
    given: bool,
}

/// The watcher of one debuggee's descendants; stops when dropped or when the debuggee exits.
/// Dropping it waits for the watcher to finish with every child it holds ([`finish`]): a few
/// seconds at most, and only when a child is held.
pub(crate) struct Watcher {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Watch `root`'s descendants, announcing each .NET one on `events`. dbgshim is loaded again
/// from `shim_path` for the watcher's own use (the controller's copy is the controller's).
pub(crate) fn watch(root: u32, shim_path: &std::path::Path, events: Sender<DebugEvent>) -> crate::Result<Watcher> {
    if cfg!(not(any(target_os = "linux", target_os = "macos"))) {
        return Err(crate::Error::Unsupported("debugging child processes is built for Linux and macOS".into()));
    }
    let shim = DbgShim::load(shim_path).map_err(|e| crate::Error::Message(format!("loading {}: {e}", shim_path.display())))?;
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let thread = std::thread::Builder::new().name("hexdbg-children".into()).spawn(move || run(root, shim, events, flag)).map_err(crate::Error::Io)?;
    Ok(Watcher { stop, thread: Some(thread) })
}

fn run(root: u32, shim: DbgShim, events: Sender<DebugEvent>, stop: Arc<AtomicBool>) {
    let mut tracked: HashMap<u32, Tracked> = HashMap::new();
    let mut newest = String::new();
    let mut walked = Instant::now() - WALK;
    while !stop.load(Ordering::SeqCst) {
        // Nothing created since the last look and nothing due: look again shortly.
        let now = newest_pid(root);
        if now == newest && walked.elapsed() < WALK && !now.is_empty() {
            std::thread::sleep(POLL);
            continue;
        }
        newest = now;
        walked = Instant::now();
        if !alive(root) {
            break;
        }
        let given: HashSet<u32> = tracked.iter().filter(|(_, t)| t.given).map(|(pid, _)| *pid).collect();
        let tree = descendants(root, &given);
        // New descendants: registered before anything else is looked at, so an announcement
        // that comes from here on is ours.
        for &pid in &tree {
            if tracked.contains_key(&pid) {
                continue;
            }
            let hold = Arc::new(Hold { pid, phase: Mutex::new(Phase::Waiting), changed: Condvar::new(), events: Mutex::new(events.clone()), announced: AtomicBool::new(false), letting_go: Mutex::new(None) });
            let ready = transport_ready(pid);
            crate::session::trace(|| format!("children: {pid} seen ({:?}), transport up {ready}, runtime mapped {}", command_line(pid), icordebug::proc::find_coreclr(pid).is_some()));
            if ready {
                // Its runtime is past the point a registration could hold it.
                *hold.phase.lock().unwrap() = Phase::Late;
                tracked.insert(pid, Tracked { hold, registration: None, runtime_seen: None, runtime_looked: None, given: true });
                let _ = events.send(DebugEvent::ChildProcess(ChildProcess { pid, command_line: command_line(pid), at_startup: false, hold: None }));
                continue;
            }
            // Announced with no ICorDebug made for it, so dbgshim never loads mscordbi on this
            // registration's account ([`child_runtime_started`]).
            let registration = unsafe { shim.register_for_runtime_announcement(pid, child_runtime_started, Arc::as_ptr(&hold) as *mut c_void) };
            if let Err(e) = &registration {
                crate::session::trace(|| format!("children: RegisterForRuntimeStartup3({pid}) failed: {e}"));
            }
            tracked.insert(pid, Tracked { hold, registration: registration.ok(), runtime_seen: None, runtime_looked: None, given: false });
        }
        for (&pid, t) in tracked.iter_mut() {
            t.given |= t.hold.announced.load(Ordering::SeqCst);
            match t.hold.phase() {
                Phase::Held | Phase::Released | Phase::Abandoned => {}
                Phase::Done | Phase::Late => {
                    if let Some(r) = t.registration.take() {
                        let _ = shim.unregister_for_runtime_startup(r);
                    }
                }
                Phase::Waiting => {
                    if !tree.contains(&pid) {
                        continue;
                    }
                    if t.runtime_seen.is_none() {
                        if t.runtime_looked.is_some_and(|at| at.elapsed() < RUNTIME_LOOK) {
                            continue;
                        }
                        t.runtime_looked = Some(Instant::now());
                        if icordebug::proc::find_coreclr(pid).is_none() {
                            continue;
                        }
                    }
                    let seen = *t.runtime_seen.get_or_insert_with(Instant::now);
                    if seen.elapsed() < LATE {
                        continue;
                    }
                    {
                        let mut phase = t.hold.phase.lock().unwrap();
                        if *phase != Phase::Waiting {
                            continue;
                        }
                        *phase = Phase::Late;
                    }
                    t.given = true;
                    crate::session::trace(|| format!("children: {pid} has had a runtime for {LATE:?} without announcing it; found late"));
                    if let Some(r) = t.registration.take() {
                        let _ = shim.unregister_for_runtime_startup(r);
                    }
                    let _ = events.send(DebugEvent::ChildProcess(ChildProcess { pid, command_line: command_line(pid), at_startup: false, hold: None }));
                }
            }
        }
        // Gone: a registration still waiting goes with its process.
        tracked.retain(|pid, t| {
            if alive(*pid) {
                return true;
            }
            finish(&shim, t);
            false
        });
        std::thread::sleep(POLL);
    }
    // The session is over: every child still held is let go, and every registration removed.
    for t in tracked.values_mut() {
        finish(&shim, t);
    }
    // dbgshim's threads may still be returning from a callback; it is never unloaded.
    std::mem::forget(shim);
}

/// Be done with a tracked child: the session is over, the debuggee exited, or the child did.
/// One still held may be in the middle of being handed to its session -- a parent that starts
/// a child and exits at once -- so it is given [`GRACE`] for its session's attach; then it is
/// abandoned, its callback returns, and its let-go is waited for. Then the registration goes.
fn finish(shim: &DbgShim, t: &mut Tracked) {
    let wait_while = |held: &[Phase], how_long: Duration| {
        let mut phase = t.hold.phase.lock().unwrap();
        let deadline = Instant::now() + how_long;
        while held.contains(&*phase) {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else { break };
            phase = t.hold.changed.wait_timeout(phase, left).unwrap().0;
        }
    };
    if alive(t.hold.pid) {
        wait_while(&[Phase::Held], GRACE);
    }
    t.hold.end(Phase::Abandoned);
    wait_while(&[Phase::Held, Phase::Released, Phase::Abandoned], Duration::from_secs(5));
    {
        let mut phase = t.hold.phase.lock().unwrap();
        if *phase == Phase::Waiting {
            *phase = Phase::Late;
        }
    }
    if let Some(letting_go) = t.hold.letting_go.lock().unwrap().take() {
        let _ = letting_go.join();
    }
    if let Some(r) = t.registration.take() {
        let _ = shim.unregister_for_runtime_startup(r);
    }
    // A callback that is somehow still running holds its own reference to the hold.
}

/// Whether `pid`'s runtime has made its debugger transport: the pipe dbgshim looks for to
/// decide that a runtime is past its startup announcement (`IsCoreClrProcessReady`), named
/// for the pid and, on Linux, its start time (`/proc/<pid>/stat` field 22, the PAL's
/// disambiguation key), in the temporary directory.
fn transport_ready(pid: u32) -> bool {
    let dir = std::env::temp_dir();
    #[cfg(target_os = "linux")]
    {
        let key = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok().and_then(|s| s.rsplit_once(')').and_then(|(_, rest)| rest.split_whitespace().nth(19).map(str::to_string)));
        if let Some(key) = key {
            return dir.join(format!("clr-debug-pipe-{pid}-{key}-in")).exists();
        }
    }
    let prefix = format!("clr-debug-pipe-{pid}-");
    std::fs::read_dir(dir).into_iter().flatten().flatten().any(|e| e.file_name().to_str().is_some_and(|n| n.starts_with(&prefix) && n.ends_with("-in")))
}

/// What changes when a process is created: on Linux the last pid the kernel handed out
/// (`/proc/loadavg`'s last field), on macOS `root`'s tree as pids; empty where there is
/// neither, which makes every look a walk.
fn newest_pid(root: u32) -> String {
    #[cfg(target_os = "linux")]
    if let Ok(text) = std::fs::read_to_string("/proc/loadavg") {
        let _ = root;
        return text.split_whitespace().last().unwrap_or("").to_string();
    }
    #[cfg(target_os = "macos")]
    {
        let children = children_map(root);
        let mut tree = Vec::new();
        let mut stack = vec![root];
        while let Some(pid) = stack.pop() {
            for child in children(pid) {
                if !tree.contains(&child) && child != root {
                    tree.push(child);
                    stack.push(child);
                }
            }
        }
        return format!("{tree:?}");
    }
    #[allow(unreachable_code)]
    {
        let _ = root;
        String::new()
    }
}

/// Whether `pid` is a running process (not a zombie). Linux reads `/proc`; elsewhere `ps`,
/// which Windows does not have, so there it answers false.
#[cfg(target_os = "linux")]
pub fn alive(pid: u32) -> bool {
    // A zombie has exited: its stat's state is `Z`.
    std::fs::read_to_string(format!("/proc/{pid}/stat")).ok().and_then(|s| s.rsplit_once(')').map(|(_, rest)| !rest.trim_start().starts_with('Z'))).unwrap_or(false)
}

/// macOS: `proc_pidinfo`'s BSD info, whose status is `SZOMB` for a zombie; it fails for a
/// process that is gone.
#[cfg(target_os = "macos")]
pub fn alive(pid: u32) -> bool {
    libproc::bsd_info(pid).is_some_and(|info| info.pbi_status != libproc::SZOMB)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn alive(pid: u32) -> bool {
    std::process::Command::new("ps").args(["-o", "stat=", "-p", &pid.to_string()]).output().map(|o| o.status.success() && !String::from_utf8_lossy(&o.stdout).trim_start().starts_with('Z')).unwrap_or(false)
}

/// `root`'s descendants, not descending into those in `given`.
fn descendants(root: u32, given: &HashSet<u32>) -> Vec<u32> {
    let children = children_map(root);
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(pid) = stack.pop() {
        for &child in children(pid).iter() {
            if out.contains(&child) || child == root {
                continue;
            }
            out.push(child);
            if !given.contains(&child) {
                stack.push(child);
            }
        }
    }
    out
}

/// A function from a pid to its children.
#[cfg(target_os = "linux")]
fn children_map(_root: u32) -> Box<dyn Fn(u32) -> Vec<u32>> {
    // `/proc/<pid>/task/<tid>/children` (CONFIG_PROC_CHILDREN) names each thread's children
    // at the cost of a few small reads; without it, every process's parent from its `stat`.
    if std::path::Path::new(&format!("/proc/{}/task/{}/children", std::process::id(), std::process::id())).exists() {
        Box::new(|pid| {
            let mut out = Vec::new();
            if let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) {
                for task in tasks.flatten() {
                    if let Ok(text) = std::fs::read_to_string(task.path().join("children")) {
                        out.extend(text.split_whitespace().filter_map(|p| p.parse::<u32>().ok()));
                    }
                }
            }
            out
        })
    } else {
        let parents = parents();
        Box::new(move |pid| parents.iter().filter(|(_, parent)| *parent == pid).map(|(child, _)| *child).collect())
    }
}

#[cfg(target_os = "linux")]
fn parents() -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else { continue };
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else { continue };
        // `pid (comm) state ppid ...`; the name may hold spaces and parentheses.
        if let Some(ppid) = stat.rsplit_once(')').and_then(|(_, rest)| rest.split_whitespace().nth(1)).and_then(|p| p.parse().ok()) {
            out.push((pid, ppid));
        }
    }
    out
}

/// macOS: `proc_listchildpids`, one syscall per process asked about.
#[cfg(target_os = "macos")]
fn children_map(_root: u32) -> Box<dyn Fn(u32) -> Vec<u32>> {
    Box::new(libproc::children)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn children_map(_root: u32) -> Box<dyn Fn(u32) -> Vec<u32>> {
    let listing = std::process::Command::new("ps").args(["-axo", "pid=,ppid="]).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    let parents: Vec<(u32, u32)> = listing
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
        })
        .collect();
    Box::new(move |pid| parents.iter().filter(|(_, parent)| *parent == pid).map(|(child, _)| *child).collect())
}

#[cfg(target_os = "linux")]
fn command_line(pid: u32) -> Vec<String> {
    std::fs::read(format!("/proc/{pid}/cmdline")).map(|raw| raw.split(|b| *b == 0).filter(|a| !a.is_empty()).map(|a| String::from_utf8_lossy(a).into_owned()).collect()).unwrap_or_default()
}

#[cfg(not(target_os = "linux"))]
fn command_line(pid: u32) -> Vec<String> {
    std::process::Command::new("ps").args(["-o", "args=", "-p", &pid.to_string()]).output().map(|o| String::from_utf8_lossy(&o.stdout).split_whitespace().map(str::to_string).collect()).unwrap_or_default()
}

/// The two libproc calls the macOS watcher makes (`<libproc.h>`, `<sys/proc_info.h>`).
#[cfg(target_os = "macos")]
pub(crate) mod libproc {
    use std::ffi::{c_int, c_void};

    /// `struct proc_bsdinfo`.
    #[repr(C)]
    pub(crate) struct BsdInfo {
        pub pbi_flags: u32,
        pub pbi_status: u32,
        pub pbi_xstatus: u32,
        pub pbi_pid: u32,
        pub pbi_ppid: u32,
        pub pbi_uid: u32,
        pub pbi_gid: u32,
        pub pbi_ruid: u32,
        pub pbi_rgid: u32,
        pub pbi_svuid: u32,
        pub pbi_svgid: u32,
        pub rfu_1: u32,
        pub pbi_comm: [u8; 16],
        pub pbi_name: [u8; 32],
        pub pbi_nfiles: u32,
        pub pbi_pgid: u32,
        pub pbi_pjobc: u32,
        pub e_tdev: u32,
        pub e_tpgid: u32,
        pub pbi_nice: i32,
        pub pbi_start_tvsec: u64,
        pub pbi_start_tvusec: u64,
    }

    const PROC_PIDTBSDINFO: c_int = 3;
    pub(crate) const SZOMB: u32 = 5;

    extern "C" {
        fn proc_pidinfo(pid: c_int, flavor: c_int, arg: u64, buffer: *mut c_void, size: c_int) -> c_int;
        fn proc_listchildpids(ppid: c_int, buffer: *mut c_void, size: c_int) -> c_int;
    }

    pub(crate) fn bsd_info(pid: u32) -> Option<BsdInfo> {
        let mut info = std::mem::MaybeUninit::<BsdInfo>::zeroed();
        let size = std::mem::size_of::<BsdInfo>() as c_int;
        let n = unsafe { proc_pidinfo(pid as c_int, PROC_PIDTBSDINFO, 0, info.as_mut_ptr().cast(), size) };
        (n == size).then(|| unsafe { info.assume_init() })
    }

    /// `ppid`'s children; the buffer grows while the answer fills it.
    pub(crate) fn children(ppid: u32) -> Vec<u32> {
        let mut buf = vec![0 as c_int; 64];
        loop {
            let n = unsafe { proc_listchildpids(ppid as c_int, buf.as_mut_ptr().cast(), (buf.len() * 4) as c_int) };
            if n <= 0 {
                return Vec::new();
            }
            let n = n as usize;
            if n < buf.len() {
                return buf[..n].iter().filter(|&&p| p > 0).map(|&p| p as u32).collect();
            }
            buf.resize(buf.len() * 2, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    #[allow(unused_imports)]
    use super::*;

    /// macOS: the libproc calls name this process's children, and a zombie is not alive.
    #[test]
    #[cfg(target_os = "macos")]
    fn libproc_lists_children_and_tells_a_zombie() {
        let mut sleeps: Vec<_> = (0..3).map(|_| std::process::Command::new("sleep").arg("5").spawn().unwrap()).collect();
        let quick = std::process::Command::new("true").spawn().unwrap();
        let mine = libproc::children(std::process::id());
        for s in &sleeps {
            assert!(mine.contains(&s.id()), "{mine:?} lacks {}", s.id());
            assert!(alive(s.id()));
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while alive(quick.id()) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!alive(quick.id()), "an exited, unreaped child is a zombie");
        for s in &mut sleeps {
            let _ = s.kill();
            let _ = s.wait();
        }
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn the_tree_holds_grandchildren_and_stops_at_a_given_child() {
        let mut sh = std::process::Command::new("sh").args(["-c", "sleep 5 & wait"]).spawn().unwrap();
        let me = std::process::id();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut sleep = None;
        while sleep.is_none() && Instant::now() < deadline {
            sleep = children_map(me)(sh.id()).first().copied();
            std::thread::sleep(Duration::from_millis(20));
        }
        let sleep = sleep.expect("the shell's sleep");
        let tree = descendants(me, &HashSet::new());
        assert!(tree.contains(&sh.id()) && tree.contains(&sleep), "{tree:?}");
        let given: HashSet<u32> = [sh.id()].into_iter().collect();
        let below = descendants(me, &given);
        assert!(below.contains(&sh.id()) && !below.contains(&sleep), "{below:?}");
        let _ = sh.kill();
        let _ = sh.wait();
    }
}

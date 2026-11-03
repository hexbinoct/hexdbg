//! Sessions sharing one process, as the test binaries' tests and a DAP client's restarts do:
//! what a debuggee inherits from the debugger (nothing of an earlier session's; the last
//! debuggee's open files are read from `/proc/<pid>/fd`), launches at once (each starts, each
//! keeps its own streams), and a debuggee whose engine is dropped (it does not outlive it).
//!
//! Needs `dotnet` and dbgshim (NuGet `Microsoft.Diagnostics.DbgShim.<rid>`); fails rather
//! than skips without them. Linux only: it reads `/proc`.

#![cfg(target_os = "linux")]

mod common;

use std::path::Path;
use std::time::{Duration, Instant};

use common::{built, wait_stopped};
use engine::{DebugEvent, Engine, LaunchConfig, Request};

const WAIT: Duration = Duration::from_secs(60);

/// One test at a time in this binary: libtest runs them on parallel threads, and a launch
/// swaps this *process's* standard streams for its child's while it starts it (`launch.rs`,
/// `LAUNCHING`). `launches_at_once_each_get_their_own_streams` reads those streams before and
/// after its own launches, and read them in the middle of another test's swap about one run in
/// 25 (2026-11-02: after = three pipes, before = `/dev/null` and two pipes) -- the test's race,
/// not the engine's; the engine's own launches serialize on `LAUNCHING`.
static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
    ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The files `pid` holds open, as `(fd, target)`.
fn open_files(pid: u32) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(format!("/proc/{pid}/fd")).unwrap().flatten() {
        if let Ok(target) = std::fs::read_link(entry.path()) {
            out.push((entry.file_name().to_string_lossy().into_owned(), target.to_string_lossy().into_owned()));
        }
    }
    out
}

/// The live child of this process running `dll`: dbgshim forks the debuggee from here.
fn debuggee_of(dll: &Path) -> u32 {
    let me = std::process::id();
    let dll = dll.to_string_lossy();
    for entry in std::fs::read_dir("/proc").unwrap().flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else { continue };
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else { continue };
        let Some((_, rest)) = stat.rsplit_once(')') else { continue };
        let mut fields = rest.split_whitespace();
        let state = fields.next();
        let ppid = fields.next().and_then(|p| p.parse::<u32>().ok());
        if ppid != Some(me) || state == Some("Z") {
            continue;
        }
        let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        if String::from_utf8_lossy(&cmdline).contains(dll.as_ref()) {
            return pid;
        }
    }
    panic!("no debuggee running {dll} under this process");
}

fn launch(dll: &Path) -> (Engine, std::sync::mpsc::Receiver<DebugEvent>) {
    let (engine, events) = Engine::start().expect("engine (needs dbgshim)");
    engine
        .request(Request::Launch(LaunchConfig {
            program: dll.to_path_buf(),
            args: vec![],
            cwd: Some(dll.parent().unwrap().to_path_buf()),
            env: vec![],
            stop_at_entry: true,
            just_my_code: true,
            step_filtering: true,
            func_eval: Default::default(),
        }))
        .expect("launch");
    engine.request(Request::ConfigurationDone).unwrap();
    wait_stopped(&events, WAIT);
    (engine, events)
}

fn terminate(engine: Engine, events: std::sync::mpsc::Receiver<DebugEvent>) {
    engine.request(Request::Disconnect { terminate: true }).unwrap();
    let deadline = Instant::now() + WAIT;
    loop {
        let left = deadline.checked_duration_since(Instant::now()).expect("timed out waiting for terminated");
        if let DebugEvent::Terminated = events.recv_timeout(left).expect("engine event") {
            break;
        }
    }
    drop(engine);
}

fn transport_pipes(files: &[(String, String)]) -> Vec<&(String, String)> {
    files.iter().filter(|(_, target)| target.contains("clr-debug-pipe-")).collect()
}

/// mscordbi's Unix transport opens the debuggee's `clr-debug-pipe-<pid>-<key>-{in,out}`
/// FIFOs without `O_CLOEXEC` and never closes them (`TwoWayPipe::Disconnect` at v10.0.13
/// only unlinks), so every later debuggee would inherit every earlier session's pair. The
/// last debuggee holds none of them, and shares no pipe or socket with this process but its
/// three standard streams.
#[test]
fn a_debuggee_inherits_no_earlier_sessions_transport_pipes() {
    let _one = one_at_a_time();
    let dll = built("Basics");
    for _ in 0..3 {
        let (engine, events) = launch(&dll);
        terminate(engine, events);
    }
    let (engine, events) = launch(&dll);
    let pid = debuggee_of(&dll);
    let files = open_files(pid);
    let ours: Vec<_> = open_files(std::process::id());
    eprintln!("debuggee {pid} holds {} files; this process holds {} transport pipes", files.len(), transport_pipes(&ours).len());
    let inherited: Vec<_> = transport_pipes(&files).into_iter().filter(|(_, target)| !target.contains(&format!("clr-debug-pipe-{pid}-"))).collect();
    // Anything else of ours: a pipe or socket both processes hold, other than the debuggee's
    // three streams (which its runtime duplicates for itself).
    let streams: Vec<&String> = files.iter().filter(|(fd, _)| ["0", "1", "2"].contains(&fd.as_str())).map(|(_, t)| t).collect();
    let shared: Vec<_> = files
        .iter()
        .filter(|(_, t)| (t.starts_with("pipe:") || t.starts_with("socket:")) && !streams.contains(&t))
        .filter(|(_, t)| ours.iter().any(|(_, o)| o == t))
        .collect();
    terminate(engine, events);
    assert!(inherited.is_empty(), "the debuggee inherited earlier sessions' transport pipes: {inherited:?}");
    assert!(shared.is_empty(), "the debuggee inherited this process's pipes or sockets beyond its streams: {shared:?}");
}

/// What one of several launches at once saw: the argument it gave, the output relayed to its
/// session, its exit code.
struct Ran {
    who: String,
    output: String,
    code: Option<i32>,
}

/// `Children/Child` launched `n` times at once from as many threads of this process, the way
/// a test binary's tests start, each with its own argument, each run to its end.
fn launch_at_once(n: usize) -> Vec<Result<Ran, String>> {
    let dll = built("Children/Child");
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(n));
    let threads: Vec<_> = (0..n)
        .map(|i| {
            let dll = dll.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                let who = format!("s{i}{}", "x".repeat(i));
                let (engine, events) = Engine::start().expect("engine (needs dbgshim)");
                barrier.wait();
                let launched = engine.request(Request::Launch(LaunchConfig {
                    program: dll.clone(),
                    args: vec![who.clone()],
                    cwd: Some(dll.parent().unwrap().to_path_buf()),
                    env: vec![],
                    stop_at_entry: false,
                    just_my_code: true,
                    step_filtering: true,
                    func_eval: Default::default(),
                }));
                if let Err(e) = launched {
                    return Err(format!("{who}: launch failed: {e}"));
                }
                engine.request(Request::ConfigurationDone).unwrap();
                let deadline = Instant::now() + WAIT;
                let mut output = String::new();
                let mut code = None;
                loop {
                    let Some(left) = deadline.checked_duration_since(Instant::now()) else { return Err(format!("{who}: no exit; output {output:?}")) };
                    match events.recv_timeout(left) {
                        Ok(DebugEvent::Output(chunk)) => output.push_str(&chunk.text),
                        Ok(DebugEvent::Exited { code: c }) => code = Some(c),
                        Ok(DebugEvent::Terminated) => break,
                        Ok(DebugEvent::Stopped { reason, .. }) => return Err(format!("{who}: stopped {reason:?}")),
                        Ok(_) => {}
                        Err(e) => return Err(format!("{who}: {e}; output {output:?}")),
                    }
                }
                Ok(Ran { who, output, code })
            })
        })
        .collect();
    threads.into_iter().map(|t| t.join().unwrap()).collect()
}

/// Sessions starting at once in one process each attach, run, and end with their own
/// program's exit code (`Child` returns its argument's length plus one). Before the start
/// gate (`launch.rs`, `StartGate`) 3 of 4 failed in `DebugActiveProcess`, `0x80131C08`.
#[test]
fn launches_at_once_all_start() {
    let _one = one_at_a_time();
    let failures: Vec<String> = launch_at_once(4)
        .into_iter()
        .filter_map(|ran| match ran {
            Err(e) => Some(e),
            Ok(ran) if ran.code != Some(ran.who.len() as i32 + 1) => Some(format!("{}: exit {:?}, output {:?}", ran.who, ran.code, ran.output)),
            Ok(_) => None,
        })
        .collect();
    assert!(failures.is_empty(), "{failures:#?}");
}

/// Sessions launching at once each relay their own program's output, and this process keeps
/// its own standard streams: the swap that hands a child its pipes is process-wide. Before
/// it was one at a time, three of four programs' lines reached another session, one was
/// lost, and this binary's own verdict went into a debuggee's pipe.
#[test]
fn launches_at_once_each_get_their_own_streams() {
    let _one = one_at_a_time();
    let streams_before: Vec<_> = (0..3).map(|fd| std::fs::read_link(format!("/proc/self/fd/{fd}")).ok()).collect();
    let failures: Vec<String> = launch_at_once(4)
        .into_iter()
        .filter_map(|ran| match ran {
            Err(e) => Some(e),
            Ok(ran) if ran.output != format!("[child] started by {}\n", ran.who) => Some(format!("{}: output {:?}", ran.who, ran.output)),
            Ok(_) => None,
        })
        .collect();
    let streams_after: Vec<_> = (0..3).map(|fd| std::fs::read_link(format!("/proc/self/fd/{fd}")).ok()).collect();
    assert!(failures.is_empty(), "{failures:#?}");
    assert_eq!(streams_after, streams_before, "this process's standard streams are still its own");
}

/// An engine dropped while its program is stopped takes the program with it: the program
/// does not wait, frozen, for a debugger that has gone (`Engine`'s `Drop`). Before, every
/// such test left its debuggee running after the test binary had exited.
#[test]
fn a_program_does_not_outlive_its_engine() {
    let _one = one_at_a_time();
    let dll = built("Basics");
    let (engine, events) = launch(&dll);
    let pid = debuggee_of(&dll);
    drop(engine);
    drop(events);
    let deadline = Instant::now() + Duration::from_secs(20);
    let alive = |pid: u32| std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| s.rsplit_once(')').is_some_and(|(_, rest)| !rest.trim_start().starts_with('Z')));
    while alive(pid) {
        assert!(Instant::now() < deadline, "the debuggee {pid} is still running after its engine was dropped");
        std::thread::sleep(Duration::from_millis(100));
    }
}

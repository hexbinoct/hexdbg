//! Child processes (`children.rs`, DAP `autoAttachChildProcesses`): a launched program that
//! starts another .NET program (corpus `Children/Parent` runs `dotnet Child.dll` and waits)
//! announces the child as `DebugEvent::ChildProcess`, caught at its runtime's startup and held
//! there; a second engine -- the child's own session, as VS Code's `startDebugging` opens one
//! -- attaches to it by pid, the hold is released, and the child stops at a breakpoint on the
//! first statement of its `Main`, with nothing of its own printed yet. A child no debugger
//! attaches to is abandoned and runs on (it would otherwise wait for a debugger forever). Off
//! (the default), no child is announced and the program runs through. A child already running
//! when the watcher starts (an attach to a parent whose child is up) is announced as found
//! late.
//!
//! Linux and macOS; needs `dotnet` and dbgshim.
#![cfg(any(target_os = "linux", target_os = "macos"))]

mod common;

use std::process::{Command, Stdio};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use common::{built, built_smoke, marker_line, repo_root, var, variables, wait_stopped};
use engine::{ChildProcess, DebugEvent, Engine, FuncEvalOverrides, LaunchConfig, LineBreakpoint, Reply, Request, StopReason};

const WAIT: Duration = Duration::from_secs(60);

/// One parent at a time: two ICorDebug sessions starting at once in one test process collide
/// (`terminal.rs`).
static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn parent_config() -> LaunchConfig {
    let dll = built("Children/Parent");
    LaunchConfig {
        program: dll.clone(),
        args: vec![],
        cwd: Some(dll.parent().unwrap().to_path_buf()),
        env: vec![],
        stop_at_entry: false,
        just_my_code: true,
        step_filtering: true,
        func_eval: Default::default(),
    }
}

/// Launch the parent, watching for children.
fn launch_parent() -> (Engine, Receiver<DebugEvent>) {
    let (parent, events) = Engine::start().expect("engine (needs dbgshim)");
    parent.request(Request::AutoAttachChildren(true)).unwrap();
    parent.request(Request::Launch(parent_config())).expect("launch the parent");
    parent.request(Request::ConfigurationDone).unwrap();
    (parent, events)
}

/// The parent's events until a child is announced; its output on the way, collected.
fn wait_child(events: &Receiver<DebugEvent>, output: &mut String) -> ChildProcess {
    let deadline = Instant::now() + WAIT;
    loop {
        let left = deadline.checked_duration_since(Instant::now()).expect("timed out waiting for the child to be announced");
        match events.recv_timeout(left).expect("parent event") {
            DebugEvent::ChildProcess(child) => return child,
            DebugEvent::Output(chunk) => output.push_str(&chunk.text),
            DebugEvent::Exited { code } => panic!("the parent exited ({code}) and no child was announced; output: {output}"),
            DebugEvent::Stopped { reason, .. } => panic!("unexpected stop in the parent: {reason:?}"),
            _ => {}
        }
    }
}

/// The parent's events to its exit: its exit code, and every child announced on the way
/// (abandoned: nothing attaches to them here).
fn parent_exit(events: &Receiver<DebugEvent>, output: &mut String) -> (i32, Vec<ChildProcess>) {
    let deadline = Instant::now() + WAIT;
    let mut children = Vec::new();
    loop {
        let left = deadline.checked_duration_since(Instant::now()).unwrap_or_else(|| panic!("timed out waiting for the parent's exit; output: {output}"));
        match events.recv_timeout(left) {
            Ok(DebugEvent::Exited { code }) => return (code, children),
            Ok(DebugEvent::ChildProcess(child)) => {
                child.abandon();
                children.push(child);
            }
            Ok(DebugEvent::Output(chunk)) => output.push_str(&chunk.text),
            Ok(DebugEvent::Stopped { reason, .. }) => panic!("unexpected stop in the parent: {reason:?}"),
            Ok(_) => {}
            Err(_) => panic!("timed out waiting for the parent's exit; output: {output}"),
        }
    }
}

#[test]
fn a_child_is_caught_at_its_runtime_startup_and_debugged_from_its_first_statement() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
    let child_source = repo_root().join("difftest/corpus/Children/Child/Program.cs");

    // A child is caught when the watcher sees it inside the 10-18 ms from its fork to its
    // debugger transport; under a box's full load it can miss (1 in 40 measured with four
    // busy loops beside), and is then announced as found late -- the next try is the test.
    // The parent's engine is kept with its events: dropping an engine ends its session.
    let (_parent, parent_events, child, mut output) = {
        let mut attempt = 0;
        loop {
            attempt += 1;
            let (parent, parent_events) = launch_parent();
            let mut output = String::new();
            let child = wait_child(&parent_events, &mut output);
            if child.at_startup || attempt == 2 {
                break (parent, parent_events, child, output);
            }
            eprintln!("the child was found late (load?); once more");
            let _ = parent_exit(&parent_events, &mut output);
            drop(parent);
        }
    };
    assert!(child.at_startup, "{child:?}");
    assert_eq!(child.name(), "Child", "{child:?}");
    assert!(child.command_line.iter().any(|a| a.ends_with("Child.dll")), "{child:?}");

    // The hold is real: half a second on, the child has printed nothing (its stdout is the
    // parent's, which the parent's session relays).
    std::thread::sleep(Duration::from_millis(500));
    // The child's own session: attach by pid while the child is held, then let it go.
    let (engine, events) = Engine::start().expect("a second engine");
    let attached = engine.request(Request::Attach { pid: child.pid, just_my_code: true, step_filtering: true, func_eval: FuncEvalOverrides::default() });
    child.release();
    attached.expect("attach to the held child");
    let first = marker_line(&child_source, "child_first");
    let Reply::Breakpoints(statuses) = engine
        .request(Request::SetBreakpoints { path: child_source.to_string_lossy().into_owned(), breakpoints: vec![LineBreakpoint { line: first, ..Default::default() }] })
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(statuses.len(), 1);
    engine.request(Request::ConfigurationDone).unwrap();

    let (reason, thread_id) = wait_stopped(&events, WAIT);
    assert!(matches!(reason, StopReason::Breakpoint(_)), "{reason:?}");
    let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
    assert_eq!(frames[0].line, first, "{frames:?}");
    let Reply::Scopes(scopes) = engine.request(Request::Scopes { frame_id: frames[0].id }).unwrap() else { panic!() };
    let locals = variables(&engine, scopes[0].reference);
    assert!(var(&locals, "args").value.contains("string[1]"), "{:?}", var(&locals, "args"));
    while let Ok(ev) = parent_events.try_recv() {
        if let DebugEvent::Output(chunk) = ev {
            output.push_str(&chunk.text);
        }
    }
    assert!(!output.contains("[child]"), "the child ran before its stop: {output}");

    engine.request(Request::Continue).unwrap();
    let (_, _) = common::wait_exit(&events, WAIT);
    let (code, more) = parent_exit(&parent_events, &mut output);
    assert_eq!(code, 7, "the parent returns its child's exit code; output: {output}");
    assert!(more.is_empty(), "one child, announced once: {more:?}");
    assert!(output.contains("[child] started by parent") && output.contains("[parent] child exited with 7"), "{output}");
}

#[test]
fn a_child_no_debugger_attaches_to_is_let_go() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
    let (_parent, events) = launch_parent();
    let mut output = String::new();
    // `parent_exit` abandons it: without the attach-and-detach the runtime, whose startup
    // announcement was answered, waits for a debugger and the parent waits for it.
    let (code, children) = parent_exit(&events, &mut output);
    assert_eq!(children.len(), 1, "{children:?}");
    assert_eq!(code, 7, "{output}");
    assert!(output.contains("[child] started by parent"), "{output}");
}

#[test]
fn children_are_not_watched_unless_asked() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
    let (parent, events) = Engine::start().expect("engine (needs dbgshim)");
    parent.request(Request::Launch(parent_config())).expect("launch the parent");
    parent.request(Request::ConfigurationDone).unwrap();
    let mut output = String::new();
    let (code, children) = parent_exit(&events, &mut output);
    assert_eq!(code, 7, "{output}");
    assert!(children.is_empty(), "{children:?}");
}

/// The pid of a child of `parent` whose runtime is loaded, once there is one.
fn running_child(parent: u32) -> u32 {
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        for pid in children_of(parent) {
            if runtime_loaded(pid) {
                return pid;
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("no child of {parent} loaded a runtime");
}

#[cfg(target_os = "linux")]
fn children_of(parent: u32) -> Vec<u32> {
    let mut out = Vec::new();
    for task in std::fs::read_dir(format!("/proc/{parent}/task")).into_iter().flatten().flatten() {
        let children = std::fs::read_to_string(task.path().join("children")).unwrap_or_default();
        out.extend(children.split_whitespace().filter_map(|p| p.parse::<u32>().ok()));
    }
    out
}

#[cfg(target_os = "linux")]
fn runtime_loaded(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/maps")).unwrap_or_default().contains("libcoreclr.so")
}

#[cfg(target_os = "macos")]
fn children_of(parent: u32) -> Vec<u32> {
    let out = Command::new("pgrep").args(["-P", &parent.to_string()]).output().expect("pgrep");
    String::from_utf8_lossy(&out.stdout).split_whitespace().filter_map(|p| p.parse().ok()).collect()
}

#[cfg(target_os = "macos")]
fn runtime_loaded(pid: u32) -> bool {
    let out = Command::new("lsof").args(["-p", &pid.to_string(), "-Fn"]).output().expect("lsof");
    String::from_utf8_lossy(&out.stdout).contains("libcoreclr.dylib")
}

/// The pid Smoke (`attach`) prints from its `Main`, read off the parent's stdout, which the
/// child inherits; the rest of the output is drained on a thread to the parent's exit.
fn smoke_running(stdout: std::process::ChildStdout) -> u32 {
    use std::io::BufRead;
    let (tx, lines) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stdout).lines().map_while(Result::ok) {
            let _ = tx.send(line);
        }
    });
    let deadline = Instant::now() + WAIT;
    let mut seen = Vec::new();
    loop {
        let left = deadline.checked_duration_since(Instant::now()).unwrap_or_else(|| panic!("Smoke's Main never ran; output: {seen:?}"));
        let line = lines.recv_timeout(left).unwrap_or_else(|e| panic!("Smoke's Main never ran ({e}); output: {seen:?}"));
        if let Some(pid) = line.strip_prefix("[smoke] pid ") {
            return pid.trim().parse().unwrap_or_else(|_| panic!("{line:?}"));
        }
        seen.push(line);
    }
}

#[test]
fn a_child_already_running_is_announced_as_found_late() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
    let parent_dll = parent_config().program;
    // vscode-smoke's debuggee, which with `attach` waits for a debugger and then exits 0.
    let smoke = built_smoke();
    let dotnet = std::env::var_os("DOTNET_ROOT").map(|r| std::path::PathBuf::from(r).join("dotnet")).filter(|p| p.exists()).unwrap_or_else(|| "dotnet".into());
    let mut parent = Command::new(dotnet).arg(&parent_dll).arg(&smoke).arg("attach").stdout(Stdio::piped()).stderr(Stdio::null()).spawn().expect("start the parent");
    // "Already running" is the child's `Main` running: it prints its pid first thing, so its
    // runtime is past its startup announcement. Its runtime merely mapped (and half a second
    // given) was the precondition until 2026-10-26, and under a loaded box the runtime could
    // still be short of its debugger transport then, so the watcher rightly held it at
    // startup and the test failed.
    let running = running_child(parent.id());
    let main_ran = smoke_running(parent.stdout.take().unwrap());
    assert_eq!(main_ran, running, "the child whose runtime loaded is the one that printed its pid");

    let (engine, events) = Engine::start().expect("engine (needs dbgshim)");
    engine.request(Request::AutoAttachChildren(true)).unwrap();
    engine.request(Request::Attach { pid: parent.id(), just_my_code: true, step_filtering: true, func_eval: FuncEvalOverrides::default() }).expect("attach to the parent");
    engine.request(Request::ConfigurationDone).unwrap();
    let mut output = String::new();
    let child = wait_child(&events, &mut output);
    assert_eq!(child.pid, running, "{child:?}");
    assert!(!child.at_startup, "a child whose runtime was up before the watcher was announced as caught at startup: {child:?}");
    assert_eq!(child.name(), "Smoke", "{child:?}");

    // Its own session attaches to it running; Smoke sees the debugger and exits 0.
    let (second, second_events) = Engine::start().expect("a second engine");
    second.request(Request::Attach { pid: child.pid, just_my_code: true, step_filtering: true, func_eval: FuncEvalOverrides::default() }).expect("attach to the running child");
    second.request(Request::ConfigurationDone).unwrap();
    let _ = common::wait_exit(&second_events, WAIT);
    let (_, more) = parent_exit(&events, &mut output);
    assert!(more.is_empty(), "{more:?}");
    // (Its exit status is not this test's to read: the engine's `waitpid` (`exitcode.rs`) is
    // this process's, and the PAL's reaping takes it.)
    let _ = parent.wait();
}

/// `kill -<signal> <pid>`.
fn signal(pid: u32, signal: &str) {
    let status = Command::new("kill").arg(format!("-{signal}")).arg(pid.to_string()).status().expect("kill");
    assert!(status.success(), "kill -{signal} {pid}");
}

/// A child's announcement lands inside another session's start, and that session still
/// attaches. The announcement comes at a moment the child chooses, on a dbgshim thread
/// (`children.rs`); a session starting in this process meanwhile reads mscordbi's
/// process-wide transport target at its `DebugActiveProcess` and again at
/// `BuildPlatformSpecificDataTarget` (`launch.rs`, `StartGate`). Made to happen every time:
/// the session attaches to a process stopped with `SIGSTOP`, so its `DebugActiveProcess` has
/// read the target once and waits for the transport to open; the parent, held at its entry
/// until then, is let go, and its child announced; then the process is continued.
///
/// When the watcher registered with no library provider, dbgshim `LoadLibrary`'d mscordbi
/// to make an ICorDebug for the announcement, and its `DllMain` replaced the target between
/// the two reads: the attach failed `CORDBG_E_TIMEOUT` (0x80131C08) 10 s after the continue,
/// 6 of 6 runs (2026-10-31, linux-x64, .NET 10.0.13, dbgshim 9.0.661903); with the provider
/// that refuses mscordbi, 6 of 6 pass in about 2 s. (Unforced -- parents launched in a loop
/// beside two threads of plain launches -- it was 1 announcement in 40.)
#[cfg(target_os = "linux")]
#[test]
fn a_childs_announcement_inside_a_starting_session_does_not_break_it() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
    // The process the session attaches to: Smoke with `attach` waits for a debugger.
    let smoke = built_smoke();
    let dotnet = std::env::var_os("DOTNET_ROOT").map(|r| std::path::PathBuf::from(r).join("dotnet")).filter(|p| p.exists()).unwrap_or_else(|| "dotnet".into());
    let mut target = Command::new(dotnet).arg(&smoke).arg("attach").stdout(Stdio::piped()).stderr(Stdio::null()).spawn().expect("start Smoke");
    let target_pid = smoke_running(target.stdout.take().unwrap());
    assert_eq!(target_pid, target.id());

    // The parent, its children watched, held at its entry: its child is not started yet.
    let (parent, parent_events) = Engine::start().expect("engine (needs dbgshim)");
    parent.request(Request::AutoAttachChildren(true)).unwrap();
    parent.request(Request::Launch(LaunchConfig { stop_at_entry: true, ..parent_config() })).expect("launch the parent");
    parent.request(Request::ConfigurationDone).unwrap();
    let _ = wait_stopped(&parent_events, WAIT);

    // The session, attaching to a stopped process: inside `DebugActiveProcess` until the
    // process runs again.
    signal(target_pid, "STOP");
    let attaching = std::thread::spawn(move || {
        let (engine, events) = Engine::start().expect("engine");
        let attached = engine.request(Request::Attach { pid: target_pid, just_my_code: true, step_filtering: true, func_eval: FuncEvalOverrides::default() });
        (engine, events, attached)
    });
    std::thread::sleep(Duration::from_millis(1500));

    // The child's announcement, while that session is starting.
    parent.request(Request::Continue).unwrap();
    let mut output = String::new();
    let child = wait_child(&parent_events, &mut output);
    signal(target_pid, "CONT");
    let (engine, events, attached) = attaching.join().unwrap();
    child.abandon();
    let attached = attached.map(|_| ());
    if attached.is_ok() {
        engine.request(Request::ConfigurationDone).unwrap();
        let _ = common::wait_exit(&events, WAIT);
    }
    let (code, _) = parent_exit(&parent_events, &mut output);
    // (Smoke's status is not this test's to read: the PAL's reaping takes it.)
    let _ = target.wait();
    attached.expect("the attach that a child's announcement interrupted");
    assert_eq!(code, 7, "{output}");
}

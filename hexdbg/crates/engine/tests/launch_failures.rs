//! A start that fails after the process exists leaves nothing behind (`launch.rs`, `Undo`):
//! a launch's program is terminated, a program a launcher held for it terminated once it was
//! released, and a process paused for a diagnostics client attached to and detached from, so
//! it runs on instead of waiting for a debugger forever. The failures are injected
//! (`engine::fail_next_start`) where real ones happen: the startup registration, before the
//! process is let go, and the attach in the startup callback, after the runtime's
//! announcement was answered -- where the collision of two sessions starting at once failed
//! it (`StartGate`).
//!
//! Needs `dotnet` and dbgshim; fails rather than skips without them. Linux only: it reads
//! `/proc` for this process's children.

#![cfg(target_os = "linux")]

mod common;

use std::collections::HashSet;
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::built;
use engine::{fail_next_start, Engine, HeldLaunch, LaunchConfig, Request, StartFailure};

/// One test at a time: `fail_next_start` is process-wide, so a start in another test meanwhile
/// could take the failure meant for this one. (Not the ICorDebug collision: `StartGate`.)
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// This process's live children (a zombie has exited).
fn children() -> HashSet<u32> {
    let me = std::process::id();
    let mut out = HashSet::new();
    for task in std::fs::read_dir(format!("/proc/{me}/task")).unwrap().flatten() {
        let text = std::fs::read_to_string(task.path().join("children")).unwrap_or_default();
        out.extend(text.split_whitespace().filter_map(|p| p.parse::<u32>().ok()).filter(|&pid| alive(pid)));
    }
    out
}

fn alive(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).ok().and_then(|s| s.rsplit_once(')').map(|(_, rest)| !rest.trim_start().starts_with('Z'))).unwrap_or(false)
}

/// What is left of `pids` after `wait`: the ones still alive, with their command lines.
fn left_after(pids: &HashSet<u32>, wait: Duration) -> Vec<(u32, String)> {
    let deadline = Instant::now() + wait;
    loop {
        let left: Vec<(u32, String)> = pids.iter().filter(|&&p| alive(p)).map(|&p| (p, String::from_utf8_lossy(&std::fs::read(format!("/proc/{p}/cmdline")).unwrap_or_default()).replace('\0', " "))).collect();
        if left.is_empty() || Instant::now() >= deadline {
            return left;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn child_config() -> LaunchConfig {
    let dll = built("Children/Child");
    LaunchConfig {
        program: dll.clone(),
        args: vec!["failed".into()],
        cwd: Some(dll.parent().unwrap().to_path_buf()),
        env: vec![],
        stop_at_entry: false,
        just_my_code: true,
        step_filtering: true,
        func_eval: Default::default(),
    }
}

/// A launch that fails at `at`: its error, and the processes it created that are still alive
/// two seconds on.
fn failed_launch(at: StartFailure) -> (String, Vec<(u32, String)>) {
    let config = child_config();
    let (engine, _events) = Engine::start().expect("engine (needs dbgshim)");
    let before = children();
    fail_next_start(at);
    let failed = engine.request(Request::Launch(config)).expect_err("the injected failure");
    let made: HashSet<u32> = children().difference(&before).copied().collect();
    (failed.to_string(), left_after(&made, Duration::from_secs(2)))
}

/// The registration fails with the process created and not yet resumed. Before: the
/// suspended process stayed, 1 per failure.
#[test]
fn a_launch_failing_before_the_resume_leaves_no_process() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
    let (error, left) = failed_launch(StartFailure::Register);
    assert!(error.contains("injected"), "{error}");
    assert!(left.is_empty(), "the failed launch left {left:?}");
}

/// The attach fails in the startup callback: the runtime was told a debugger was coming and
/// waits for it. Before: the program stayed, alive and waiting, 1 per failure.
#[test]
fn a_launch_failing_in_the_startup_callback_leaves_no_process() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
    let (error, left) = failed_launch(StartFailure::Attach);
    assert!(error.contains("0x80131C08") || error.contains("injected"), "{error}");
    assert!(left.is_empty(), "the failed launch left {left:?}");
}

/// A launch in a terminal (`HeldLaunch`), here a shell standing for hexdbg's launcher: it
/// waits for its release and `exec`s the program, keeping its pid. The attach fails after
/// the release. Before: the program stayed, waiting for its debugger.
#[test]
fn a_held_launch_failing_after_its_release_leaves_no_process() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
    let config = child_config();
    let dotnet = engine::program_argv(&config).unwrap();
    let mut launcher = Command::new("sh")
        .arg("-c")
        .arg("read go && exec \"$@\"")
        .arg("launcher")
        .args(&dotnet)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .expect("sh");
    let pid = launcher.id();
    let stdin = Arc::new(Mutex::new(launcher.stdin.take().unwrap()));
    let held = HeldLaunch { pid, release: Arc::new(move || writeln!(stdin.lock().unwrap(), "go")) };
    let (engine, _events) = Engine::start().expect("engine (needs dbgshim)");
    fail_next_start(StartFailure::Attach);
    let failed = engine.request(Request::LaunchHeld(config, held)).expect_err("the injected failure");
    assert!(failed.to_string().contains("injected"), "{failed}");
    let left = left_after(&[pid].into_iter().collect(), Duration::from_secs(2));
    assert!(left.is_empty(), "the failed launch left {left:?}");
    let _ = launcher.wait();
}

/// An attach to a process paused for a diagnostics client fails in the startup callback,
/// after its runtime was resumed and told a debugger was coming. It was not this session's
/// to end: it is let go, and runs to its own exit. Before: it stayed, waiting for its debugger.
#[test]
fn an_attach_to_a_paused_process_failing_lets_it_go() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
    let dll = built("Children/Child");
    let dotnet = std::env::var_os("DOTNET_ROOT").map(|r| std::path::PathBuf::from(r).join("dotnet")).filter(|p| p.exists()).unwrap_or_else(|| "dotnet".into());
    let mut paused = Command::new(dotnet).arg(&dll).arg("paused").env("DOTNET_DefaultDiagnosticPortSuspend", "1").stdout(Stdio::null()).stderr(Stdio::null()).spawn().expect("start Child paused");
    let deadline = Instant::now() + Duration::from_secs(20);
    while engine::paused_at_startup(paused.id()).is_none() {
        assert!(Instant::now() < deadline, "the process never paused");
        std::thread::sleep(Duration::from_millis(50));
    }
    let (engine, _events) = Engine::start().expect("engine (needs dbgshim)");
    fail_next_start(StartFailure::Attach);
    let failed = engine.request(Request::Attach { pid: paused.id(), just_my_code: true, step_filtering: true, func_eval: Default::default() }).expect_err("the injected failure");
    assert!(failed.to_string().contains("injected"), "{failed}");
    // `Child` returns at once once it runs.
    let left = left_after(&[paused.id()].into_iter().collect(), Duration::from_secs(10));
    assert!(left.is_empty(), "the failed attach left {left:?} waiting");
    let _ = paused.wait();
}

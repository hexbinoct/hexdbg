//! `Request::LaunchHeld`: a launch into a process someone else started and holds before it
//! becomes the program -- the engine half of `console: "integratedTerminal"` (DAP
//! `runInTerminal`, `crates/hexdbg/src/terminal.rs`). Here the holder is a shell that waits
//! for a line on its stdin and then `exec`s the program, as the launcher waits on its socket;
//! the program then reads the next line of the same stdin, which the internal console could
//! never give it. Unix only, as the launcher is.
//!
//! Needs `dotnet` and dbgshim (NuGet `Microsoft.Diagnostics.DbgShim.<rid>`); fails rather
//! than skips without them.
#![cfg(unix)]

mod common;

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{built, marker_line, repo_root, var, variables, wait_exit, wait_stopped};
use engine::{Engine, HeldLaunch, LaunchConfig, LineBreakpoint, Reply, Request, StopReason};

const WAIT: Duration = Duration::from_secs(60);

/// One debuggee at a time: two ICorDebug sessions starting at once in one test process
/// collide (`gates.rs`, 2026-09-25; here `DebugActiveProcess` failed under a full run).
static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn a_held_process_is_launched_with_its_console() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
    let dll = built("Terminal");
    let source = repo_root().join("difftest/corpus/Terminal/Program.cs");
    let cfg = LaunchConfig {
        program: dll.clone(),
        args: vec![],
        cwd: Some(dll.parent().unwrap().to_path_buf()),
        env: vec![],
        stop_at_entry: false,
        just_my_code: true,
        step_filtering: true,
        func_eval: Default::default(),
    };
    let argv = engine::program_argv(&cfg).unwrap();
    // The holder: one line to go, then the program in its place, with the same stdin.
    let mut holder = Command::new("sh")
        .arg("-c")
        .arg("read go && exec \"$@\"")
        .arg("holder")
        .args(&argv)
        .current_dir(dll.parent().unwrap())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("sh");
    let pid = holder.id();
    let stdin = Arc::new(Mutex::new(holder.stdin.take().unwrap()));
    let release = stdin.clone();
    let held = HeldLaunch { pid, release: Arc::new(move || writeln!(release.lock().unwrap(), "go")) };

    let (engine, events) = Engine::start().expect("engine (needs dbgshim)");
    let line = marker_line(&source, "read");
    engine.request(Request::LaunchHeld(cfg, held)).expect("launch into the held process");
    let Reply::Breakpoints(statuses) =
        engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![LineBreakpoint { line, ..Default::default() }] }).unwrap()
    else {
        panic!()
    };
    assert!(statuses[0].verified, "{statuses:?}");
    engine.request(Request::ConfigurationDone).unwrap();
    // The program's own read: the console is the process's, not a pipe the engine holds.
    writeln!(stdin.lock().unwrap(), "terminal").unwrap();

    let (reason, thread_id) = wait_stopped(&events, WAIT);
    assert!(matches!(reason, StopReason::Breakpoint(_)), "{reason:?}");
    let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
    assert_eq!(frames[0].line, line);
    let Reply::Scopes(scopes) = engine.request(Request::Scopes { frame_id: frames[0].id }).unwrap() else { panic!() };
    assert_eq!(var(&variables(&engine, scopes[0].reference), "name").value, "\"terminal\"");

    engine.request(Request::Continue).unwrap();
    // (The exit code is not read on Unix: `session::exit_code`.)
    wait_exit(&events, WAIT);
    // It read its line, and its output went to its own stdout, not through the engine.
    let mut out = String::new();
    holder.stdout.take().unwrap().read_to_string(&mut out).unwrap();
    assert!(out.contains("[terminal] hello terminal"), "{out}");
    let _ = holder.wait();
}

/// The exit code of a program the engine launched (`exitcode.rs`): on Linux the status the
/// PAL reaps, kept by the `waitpid` the test binary exports; on macOS the kernel's exit
/// event. Under the internal console the read answers null, so `Main` returns
/// `"(end of input)".Length`.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_launched_program_reports_its_exit_code() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
    let dll = built("Terminal");
    let (engine, events) = Engine::start().expect("engine (needs dbgshim)");
    engine
        .request(Request::Launch(LaunchConfig {
            program: dll.clone(),
            args: vec![],
            cwd: Some(dll.parent().unwrap().to_path_buf()),
            env: vec![],
            stop_at_entry: false,
            just_my_code: true,
            step_filtering: true,
            func_eval: Default::default(),
        }))
        .expect("launch");
    engine.request(Request::ConfigurationDone).unwrap();
    let (code, _) = wait_exit(&events, WAIT);
    assert_eq!(code, "(end of input)".len() as i32);
}

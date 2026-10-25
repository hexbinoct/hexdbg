//! Attach to a process started paused for a diagnostics client
//! (`DOTNET_DefaultDiagnosticPortSuspend=1`): its runtime is loaded but its debugger not yet
//! initialised, so `DebugActiveProcess` refuses it; the attach registers for the runtime's
//! startup and resumes it with the diagnostics protocol's `ResumeRuntime`
//! (`launch::paused_at_startup`, `launch::resume_runtime`), and the program is caught before
//! its first line -- a breakpoint at the top of `Main` is hit. Linux and macOS.
//!
//! Needs `dotnet` and dbgshim (NuGet `Microsoft.Diagnostics.DbgShim.<rid>`); fails rather
//! than skips without them.
#![cfg(any(target_os = "linux", target_os = "macos"))]

mod common;

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use common::{built, marker_line, repo_root, wait_exit, wait_stopped};
use engine::{Engine, LineBreakpoint, Reply, Request, StopReason};

const WAIT: Duration = Duration::from_secs(60);

#[test]
fn a_process_paused_at_startup_is_attached_before_its_first_line() {
    let dll = built("Goto");
    let source = repo_root().join("difftest/corpus/Goto/Program.cs");
    let dotnet = std::env::var_os("DOTNET_ROOT").map(|r| std::path::PathBuf::from(r).join("dotnet")).filter(|p| p.exists()).unwrap_or_else(|| "dotnet".into());
    let mut child = Command::new(dotnet)
        .arg(&dll)
        .env("DOTNET_DefaultDiagnosticPortSuspend", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("start Goto paused");
    // Paused once its diagnostics socket is there.
    let deadline = Instant::now() + Duration::from_secs(20);
    while engine::paused_at_startup(child.id()).is_none() {
        assert!(Instant::now() < deadline, "the process never paused");
        std::thread::sleep(Duration::from_millis(50));
    }

    let (engine, events) = Engine::start().expect("engine (needs dbgshim)");
    engine
        .request(Request::Attach { pid: child.id(), just_my_code: true, step_filtering: true, func_eval: Default::default() })
        .expect("attach to the paused process");
    let line = marker_line(&source, "skip_over");
    let Reply::Breakpoints(statuses) =
        engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![LineBreakpoint { line, ..Default::default() }] }).unwrap()
    else {
        panic!()
    };
    engine.request(Request::ConfigurationDone).unwrap();
    let (reason, _) = wait_stopped(&events, WAIT);
    assert_eq!(reason, StopReason::Breakpoint(vec![statuses[0].id]));
    engine.request(Request::Continue).unwrap();
    wait_exit(&events, WAIT);
    let _ = child.wait();
}

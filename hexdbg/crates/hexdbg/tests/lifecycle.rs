//! A session's ending when its client goes without a `disconnect` (2026-12-20). Found by
//! hexdbg-ui's `dap-client`: after a stop at a breakpoint, the adapter's stdin closing,
//! `SIGTERM` and `SIGKILL` each left the launched program running and suspended, its debugger
//! gone (measured at `2bb1739`, macOS arm64). Now:
//!
//! - stdin closing, `SIGTERM`, `SIGINT` and `SIGHUP` end the session as DAP's `disconnect`
//!   default does -- a launched program is terminated, an attached one detached and left
//!   running -- through the same handler (`dap::hangup`);
//! - `SIGKILL`, which runs no code, is answered by the launched program's watchdog
//!   (`hexdbg --watchdog`, `watchdog.rs`), a process of its own that ends the program when the
//!   adapter's end of its stdin closes without a release;
//! - a `process` event names the program's pid, for a client that outlives an adapter that
//!   could not do either.
//!
//! `HEXDBG_BIN` points them at another build (an older one, to see them fail). Needs `dotnet`
//! and dbgshim; fails rather than skips. Unix only: the signals are POSIX's.
#![cfg(unix)]

mod support;

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::json;
use support::{built_smoke, line_containing, marker_line, repo_root, Dap};

/// `difftest/corpus/Basics` launched and stopped at `probe`: the adapter, and the program's
/// pid as the `process` event gives it.
fn stopped_launch() -> (Dap, u32) {
    let source = repo_root().join("difftest/corpus/Basics/Program.cs");
    let (mut dap, _) = Dap::launch("Basics", "never", vec![json!({ "line": marker_line(&source, "probe") })]);
    let process = dap.event("process");
    assert_eq!(process["body"]["startMethod"], "launch", "{process}");
    assert_eq!(process["body"]["isLocalProcess"], true, "{process}");
    assert!(process["body"]["name"].as_str().unwrap().ends_with("Basics.dll"), "{process}");
    let pid = process["body"]["systemProcessId"].as_u64().expect("a pid") as u32;
    assert!(engine::lifeline::process_identity(pid).is_some(), "the program is running, stopped");
    (dap, pid)
}

/// Whether `pid` is gone within `wait`.
fn gone_within(pid: u32, wait: Duration) -> bool {
    let deadline = Instant::now() + wait;
    while Instant::now() < deadline {
        if engine::lifeline::process_identity(pid).is_none() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

/// A program that survived its test is not left for the next one: killed, and the test fails.
#[track_caller]
fn assert_gone(pid: u32, how: &str) {
    if !gone_within(pid, Duration::from_secs(10)) {
        let _ = Command::new("kill").args(["-9", &pid.to_string()]).status();
        panic!("the launched program {pid} outlived its adapter ({how})");
    }
}

fn signal(dap: &mut Dap, name: &str) {
    let pid = dap.adapter().id().to_string();
    assert!(Command::new("kill").args([&format!("-{name}"), &pid]).status().unwrap().success());
}

#[test]
fn a_launched_program_ends_when_the_clients_input_closes() {
    let (mut dap, pid) = stopped_launch();
    dap.close_input();
    let status = dap.exit_within(Duration::from_secs(15)).expect("the adapter exits once its input closes");
    assert_eq!(status.code(), Some(0), "{status:?}");
    assert_gone(pid, "stdin closed");
}

#[test]
fn a_launched_program_ends_when_the_adapter_is_asked_to_end() {
    for (name, number) in [("TERM", 15), ("INT", 2), ("HUP", 1)] {
        let (mut dap, pid) = stopped_launch();
        signal(&mut dap, name);
        let status = dap.exit_within(Duration::from_secs(15)).unwrap_or_else(|| panic!("the adapter exits on SIG{name}"));
        // Ended by its own hand, after the session: the shell's code for the signal.
        assert_eq!(status.code(), Some(128 + number), "SIG{name}: {status:?}");
        assert_gone(pid, &format!("SIG{name}"));
    }
}

#[test]
fn a_launched_program_ends_when_the_adapter_is_killed() {
    let (mut dap, pid) = stopped_launch();
    dap.adapter().kill().unwrap();
    let status = dap.exit_within(Duration::from_secs(5)).expect("killed");
    assert_eq!(status.code(), None, "{status:?}");
    assert_gone(pid, "SIGKILL, through the watchdog");
}

#[test]
fn an_attached_program_is_detached_from_and_runs_on_when_the_clients_input_closes() {
    let smoke = built_smoke();
    let dotnet = std::env::var_os("DOTNET_ROOT").map(|r| std::path::PathBuf::from(r).join("dotnet")).filter(|p| p.exists()).unwrap_or_else(|| "dotnet".into());
    let mut program = Command::new(dotnet).arg(&smoke).arg("attach").stdout(Stdio::piped()).stderr(Stdio::null()).spawn().expect("start Smoke");
    let source = repo_root().join("vscode-smoke/debuggee/Program.cs");
    let mut dap = Dap::start();
    assert_eq!(dap.request("initialize", json!({ "adapterID": "hexdbg" }))["success"], true);
    let attached = dap.request("attach", json!({ "processId": program.id() }));
    assert_eq!(attached["success"], true, "{attached}");
    let process = dap.event("process");
    assert_eq!(process["body"]["startMethod"], "attach", "{process}");
    assert_eq!(process["body"]["systemProcessId"], json!(program.id()), "{process}");
    let line = line_containing(&source, "// SMOKE: attached");
    // Bound once the module's symbols are read, after `configurationDone`.
    let set = dap.request("setBreakpoints", json!({ "source": { "path": source }, "breakpoints": [{ "line": line }] }));
    assert_eq!(set["success"], true, "{set}");
    assert_eq!(dap.request("configurationDone", json!({}))["success"], true);
    let stopped = dap.event("stopped");
    assert_eq!(stopped["body"]["reason"], "breakpoint", "{stopped}");
    dap.close_input();
    assert_eq!(dap.exit_within(Duration::from_secs(15)).and_then(|s| s.code()), Some(0));
    // Detached, not killed: it runs on from the breakpoint to its own end. The line it was
    // stopped on reads `Debugger.IsAttached` -- after the detach, so false, and Smoke says so
    // and exits 3; a killed program says nothing more and has no exit code.
    let deadline = Instant::now() + Duration::from_secs(20);
    let status = loop {
        if let Some(status) = program.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = program.kill();
            panic!("the attached program did not run on after its adapter went");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let mut said = String::new();
    std::io::Read::read_to_string(program.stdout.as_mut().unwrap(), &mut said).unwrap();
    assert_eq!(status.code(), Some(3), "{said}");
    assert!(said.contains("[smoke] attached False"), "{said}");
}

/// The watchdog alone, on a process that is not a debuggee: released, it leaves the process
/// be; its stdin closed with nothing said, it kills it -- but only the process it was given,
/// by pid and start; and it goes by itself when that process does.
#[test]
fn the_watchdog_kills_only_what_it_was_given_and_only_unreleased() {
    let bin = std::env::var("HEXDBG_BIN").unwrap_or_else(|_| env!("CARGO_BIN_EXE_hexdbg").to_string());
    let watch = |pid: u32, identity: u64| Command::new(&bin).args(["--watchdog", &pid.to_string(), &identity.to_string()]).stdin(Stdio::piped()).spawn().unwrap();
    let sleeper = || Command::new("sleep").arg("60").spawn().unwrap();

    // Released: the process lives on.
    let mut kept = sleeper();
    let identity = engine::lifeline::process_identity(kept.id()).unwrap();
    let mut dog = watch(kept.id(), identity);
    std::io::Write::write_all(dog.stdin.as_mut().unwrap(), b"release").unwrap();
    drop(dog.stdin.take());
    assert!(dog.wait().unwrap().success());
    std::thread::sleep(Duration::from_millis(300));
    assert!(kept.try_wait().unwrap().is_none(), "a released watchdog killed its process");
    let _ = kept.kill();
    let _ = kept.wait();

    // Its stdin closed with nothing said: the process is killed.
    let mut ended = sleeper();
    let mut dog = watch(ended.id(), engine::lifeline::process_identity(ended.id()).unwrap());
    drop(dog.stdin.take());
    assert!(dog.wait().unwrap().success());
    use std::os::unix::process::ExitStatusExt;
    assert_eq!(ended.wait().unwrap().signal(), Some(9));

    // Another start time is another process: not killed.
    let mut other = sleeper();
    let mut dog = watch(other.id(), engine::lifeline::process_identity(other.id()).unwrap() + 1);
    let _ = dog.wait();
    assert!(other.try_wait().unwrap().is_none(), "a watchdog killed a process it was not given");
    let _ = other.kill();
    let _ = other.wait();

    // The process ends first: the watchdog goes too, stdin still open.
    let mut brief = Command::new("sleep").arg("0.2").spawn().unwrap();
    let mut dog = watch(brief.id(), engine::lifeline::process_identity(brief.id()).unwrap());
    let _ = brief.wait();
    let deadline = Instant::now() + Duration::from_secs(5);
    while dog.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "the watchdog outlived its process");
        std::thread::sleep(Duration::from_millis(50));
    }
}

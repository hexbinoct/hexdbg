//! `restartFrame`: the top frame moved to its method's first statement (`goto`'s `SetIP`),
//! the stop re-established with reason `Restart`; a deeper frame refused, since the runtime
//! moves the leaf frame only. `corpus/Goto`'s `Repeat`, stopped at `repeat_after`.
//!
//! Needs `dotnet` and dbgshim (NuGet `Microsoft.Diagnostics.DbgShim.<rid>`); fails rather
//! than skips without them.

mod common;

use std::time::Duration;

use common::{built, line_containing, marker_line, repo_root, var, variables, wait_exit, wait_stopped};
use engine::{Engine, Error, LaunchConfig, LineBreakpoint, Reply, Request, StopReason};

const WAIT: Duration = Duration::from_secs(60);

/// One debuggee at a time: two ICorDebug sessions starting at once in one test process
/// collide (`gates.rs`, 2026-09-25).
static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn the_top_frame_restarts_at_its_first_statement() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
    let dll = built("Goto");
    let source = repo_root().join("difftest/corpus/Goto/Program.cs");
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
    let after = marker_line(&source, "repeat_after");
    let Reply::Breakpoints(_) = engine
        .request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![LineBreakpoint { line: after, ..Default::default() }] })
        .unwrap()
    else {
        panic!()
    };
    engine.request(Request::ConfigurationDone).unwrap();
    let (_, tid) = wait_stopped(&events, WAIT);
    let frames = |engine: &Engine| {
        let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id: tid, start: 0, levels: 2 }).unwrap() else { panic!() };
        frames
    };
    let before = frames(&engine);
    assert_eq!(before[0].line, after);

    // A deeper frame: refused, and the stop is as it was.
    match engine.request(Request::RestartFrame { frame_id: before[1].id }) {
        Err(Error::Message(m)) => assert!(m.starts_with("Only the top frame of a thread can be restarted"), "{m}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(frames(&engine)[0].line, after);

    // The top frame: back to the method's first statement -- its `{`, which a Debug build
    // gives a sequence point of its own, where a step into the method lands too -- the
    // stop's reason `Restart`, `count` as it was.
    engine.request(Request::RestartFrame { frame_id: before[0].id }).unwrap();
    let (reason, moved) = wait_stopped(&events, WAIT);
    assert_eq!((reason, moved), (StopReason::Restart, tid));
    let now = frames(&engine);
    assert_eq!(now[0].line, line_containing(&source, "private static int Repeat()") + 1);
    let Reply::Scopes(scopes) = engine.request(Request::Scopes { frame_id: now[0].id }).unwrap() else { panic!() };
    assert_eq!(var(&variables(&engine, scopes[0].reference), "count").value, "1", "a local keeps its value");

    // Run on: the breakpoint is hit again, on the second pass through the method's start.
    engine.request(Request::Continue).unwrap();
    let (reason, _) = wait_stopped(&events, WAIT);
    assert!(matches!(reason, StopReason::Breakpoint(_)), "{reason:?}");
    assert_eq!(frames(&engine)[0].line, after);
    engine.request(Request::Continue).unwrap();
    wait_exit(&events, WAIT);
}

/// `restart` (the session): the program ends and starts again in the same session, the
/// breakpoint the client set binds again and is hit again, and neither `Exited` nor
/// `Terminated` is reported for the old process -- the client's session goes on.
#[test]
fn a_restart_runs_the_program_again_with_its_breakpoints() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
    let dll = built("Goto");
    let source = repo_root().join("difftest/corpus/Goto/Program.cs");
    let (engine, events) = Engine::start().expect("engine (needs dbgshim)");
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
    engine.request(Request::Launch(cfg.clone())).expect("launch");
    let line = marker_line(&source, "repeat_after");
    let Reply::Breakpoints(statuses) = engine
        .request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![LineBreakpoint { line, hit_condition: Some("1".into()), ..Default::default() }] })
        .unwrap()
    else {
        panic!()
    };
    engine.request(Request::ConfigurationDone).unwrap();
    let (reason, _) = wait_stopped(&events, WAIT);
    assert_eq!(reason, StopReason::Breakpoint(vec![statuses[0].id]));

    engine.request(Request::Restart { launch: Some(cfg) }).expect("restart");
    // The hit count started again: hit 1 of the new process stops.
    let deadline = std::time::Instant::now() + WAIT;
    loop {
        let left = deadline.checked_duration_since(std::time::Instant::now()).expect("no stop after the restart");
        match events.recv_timeout(left).expect("event") {
            engine::DebugEvent::Stopped { reason, .. } => {
                assert_eq!(reason, StopReason::Breakpoint(vec![statuses[0].id]));
                break;
            }
            e @ (engine::DebugEvent::Exited { .. } | engine::DebugEvent::Terminated) => panic!("the old process's end was reported: {e:?}"),
            _ => {}
        }
    }
    engine.request(Request::Continue).unwrap();
    wait_exit(&events, WAIT);
}

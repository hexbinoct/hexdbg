//! What the program's other threads do while the debugger runs code on the stopped one: a
//! measurement, kept as a test so it can be re-taken on every box (`EVALUATOR.md` section 8
//! question 3). Its own test binary, because the comparison flips a process-wide variable.
//!
//! `corpus/FuncEval` has a worker thread counting (`Worker.Ticks`, one increment a
//! millisecond) and a type whose initializer sleeps 300 ms (`Waiter`). The counter is read,
//! the initializer is run by the debugger, and the counter is read again.

mod common;

use std::time::{Duration, Instant};

use common::{built, marker_line, repo_root};
use engine::{DebugEvent, Engine, EvalContext, FuncEvalOverrides, LaunchConfig, LineBreakpoint, Reply, Request, StopReason};

/// The worker's count before and after the debugger runs `Waiter`'s initializer.
fn ticks_across_an_evaluation() -> (i64, i64) {
    let dll = built("FuncEval");
    let source = repo_root().join("difftest/corpus/FuncEval/Program.cs");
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
            func_eval: FuncEvalOverrides { mode: Some("always".into()), timeout_ms: None },
        }))
        .expect("launch");
    let line = marker_line(&source, "funceval");
    let Reply::Breakpoints(statuses) = engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![LineBreakpoint { line, ..Default::default() }] }).unwrap() else { panic!() };
    engine.request(Request::ConfigurationDone).unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    let thread_id = loop {
        match events.recv_timeout(deadline.saturating_duration_since(Instant::now())).expect("a stop") {
            DebugEvent::Stopped { reason, thread_id } => {
                assert_eq!(reason, StopReason::Breakpoint(vec![statuses[0].id]));
                break thread_id;
            }
            DebugEvent::Exited { code } => panic!("exited with {code}"),
            _ => {}
        }
    };
    let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
    let eval = |e: &str| match engine.request(Request::Evaluate { expression: e.into(), frame_id: Some(frames[0].id), context: EvalContext::Watch }) {
        Ok(Reply::Evaluate(v)) => v.value,
        other => panic!("{e}: {other:?}"),
    };
    let before: i64 = eval("Worker.Ticks").parse().unwrap();
    let started = Instant::now();
    assert_eq!(eval("Waiter.Value"), "1");
    let took = started.elapsed();
    let after: i64 = eval("Worker.Ticks").parse().unwrap();
    assert!(took >= Duration::from_millis(300), "the initializer sleeps 300 ms; the evaluation took {took:?}");
    let _ = engine.request(Request::Disconnect { terminate: true });
    (before, after)
}

#[test]
fn other_threads_are_frozen_during_a_func_eval_unless_told_otherwise() {
    // The engine's behaviour: every other thread frozen (`SetAllThreadsDebugState`), the
    // way netcoredbg and Visual Studio run an evaluation.
    std::env::remove_var("HEXDBG_FUNCEVAL_OTHER_THREADS");
    let (before, after) = ticks_across_an_evaluation();
    eprintln!("[measured] others frozen: Worker.Ticks {before} -> {after} across a 300 ms evaluation");
    assert!(before > 0, "the worker has been counting");
    assert_eq!(before, after, "a frozen thread ran during the evaluation");

    // The control: without the freeze the worker runs while the initializer sleeps --
    // which is what the freeze is for, and what a lock-taking initializer would race with.
    std::env::set_var("HEXDBG_FUNCEVAL_OTHER_THREADS", "run");
    let (before, after) = ticks_across_an_evaluation();
    std::env::remove_var("HEXDBG_FUNCEVAL_OTHER_THREADS");
    eprintln!("[measured] others running: Worker.Ticks {before} -> {after} across a 300 ms evaluation");
    // The worker sleeps 1 ms a tick, which Windows' default timer resolution makes ~15.6 ms:
    // ~19 ticks in 300 ms there (21 measured on win-x64, 2026-11-13), hundreds on Linux. Ten
    // is far from the frozen case's zero on both.
    assert!(after - before > 10, "the worker should have counted while the initializer slept: {before} -> {after}");
}

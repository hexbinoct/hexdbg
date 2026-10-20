//! `Debugger.NotifyOfCrossThreadDependency` during a call made in the program: a
//! measurement, kept as a test so it can be re-taken on every box (`EVALUATOR.md` section 8
//! question 10, "Also in that slice"). Its own test binary, because the comparison flips a
//! process-wide variable.
//!
//! `Escalation.ResultAfterLock(Cached.Never)` takes a lock -- the interpreter's wall, so the
//! method is made in the program whole (step 3) -- and then waits on `Task.Result` of a task
//! nothing will complete. CoreLib announces the wait first; the debugger, which enables the
//! notification for the evaluation, aborts there. Without it, the call waits out the whole
//! `funcEvalTimeoutMs` (5000 ms) and is aborted then.

mod common;

use std::time::{Duration, Instant};

use common::{built, marker_line, repo_root, wait_stopped};
use engine::{Engine, EvalContext, FuncEvalOverrides, LaunchConfig, LineBreakpoint, Reply, Request};

const EXPRESSION: &str = "FuncEval.Escalation.ResultAfterLock(FuncEval.Cached.Never)";

/// What the evaluation answered, how long it took, and what `local` reads afterwards.
fn result_after_lock() -> (String, Duration, String) {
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
    engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![LineBreakpoint { line, ..Default::default() }] }).unwrap();
    engine.request(Request::ConfigurationDone).unwrap();
    let (_, thread_id) = wait_stopped(&events, Duration::from_secs(60));
    let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
    let eval = |e: &str| match engine.request(Request::Evaluate { expression: e.into(), frame_id: Some(frames[0].id), context: EvalContext::Watch }) {
        Ok(Reply::Evaluate(v)) => v.value,
        Ok(other) => panic!("{other:?}"),
        Err(e) => e.to_string(),
    };
    // The task's type initializer first, so the measurement is the call alone.
    assert!(eval("FuncEval.Cached.Never.IsCompleted") == "false");
    let started = Instant::now();
    let answer = eval(EXPRESSION);
    let took = started.elapsed();
    let after = eval("local");
    let _ = engine.request(Request::Disconnect { terminate: true });
    (answer, took, after)
}

#[test]
fn a_call_that_waits_on_another_thread_is_aborted_when_it_says_so() {
    std::env::remove_var("HEXDBG_FUNCEVAL_CROSS_THREAD");
    let (answer, took, after) = result_after_lock();
    eprintln!("[measured] notification on: {took:?}: {answer}; then local = {after}");
    assert!(answer.contains("'FuncEval.Escalation.ResultAfterLock' was aborted: the function evaluation requires all threads to run"), "{answer}");
    assert!(took < Duration::from_secs(2), "aborted on the notification, not at the timeout: {took:?}");
    assert_eq!(after, "1", "the thread is back where it stopped");

    // The control: the notification ignored, the call waits out the timeout -- and a
    // thread blocked in the runtime's wait is not abortable at all (measured 2026-10-19:
    // 11.0 s, gentle then rude abort refused, and the thread left elsewhere, so the stop's
    // own locals are gone).
    std::env::set_var("HEXDBG_FUNCEVAL_CROSS_THREAD", "ignore");
    let (answer, took, after) = result_after_lock();
    std::env::remove_var("HEXDBG_FUNCEVAL_CROSS_THREAD");
    eprintln!("[measured] notification ignored: {took:?}: {answer}; then local = {after}");
    assert!(answer.contains("did not finish within 5000 ms"), "{answer}");
    assert!(took >= Duration::from_secs(5), "{took:?}");
}

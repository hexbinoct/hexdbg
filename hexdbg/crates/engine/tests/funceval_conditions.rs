//! Breakpoint conditions and logpoints that make calls (`EVALUATOR.md` section 8 question 10,
//! decided by the user 2026-10-20): a condition is the user's own request, so under
//! `onRequest` and `always` it may make calls in the program -- the replay, escalation, the
//! timeout and the abort, as a `repl` evaluate does -- and under `never` it makes none, as
//! before; a logpoint's `{expr}` holes follow the same rule. A condition that is refused or
//! fails still stops, with its message on the breakpoint. The hits are counted as before.
//!
//! On `corpus/FuncEval`'s `Conditions` (appended for this), which runs from a module
//! initializer only when the launch sets `FUNCEVAL_CONDITIONS=1`: a loop of 100 (`condloop`),
//! three lines hit once (`condonce`, `condlog`, `condslow`), and two threads released together
//! onto one line six times each (`condthreads`).

mod common;

use std::sync::mpsc::Receiver;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use common::{built, marker_line, repo_root, wait_exit};
use engine::{DebugEvent, Engine, EvalContext, FuncEvalOverrides, LaunchConfig, LineBreakpoint, Reply, Request, StopReason};

/// One debuggee at a time (`gates.rs`, 2026-09-25).
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

const LOCK_WALL: &str = "'System.Threading.Monitor.TryEnter_FastPath' has no IL body to interpret, and running it would be a func-eval";

/// What arrived up to a stop: the stop, and the breakpoint messages and logpoint lines on
/// the way.
struct Hit {
    reason: StopReason,
    thread_id: u32,
    messages: Vec<String>,
    logs: Vec<String>,
}

struct Run {
    engine: Engine,
    events: Receiver<DebugEvent>,
    _one: MutexGuard<'static, ()>,
}

impl Run {
    /// Launch `Conditions` in `mode` with these breakpoints: `(marker, condition, log message)`.
    fn launch(mode: &str, timeout_ms: Option<u64>, breakpoints: &[(&str, Option<&str>, Option<&str>)]) -> Run {
        let one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let dll = built("FuncEval");
        let source = repo_root().join("difftest/corpus/FuncEval/Program.cs");
        let (engine, events) = Engine::start().expect("engine (needs dbgshim)");
        engine
            .request(Request::Launch(LaunchConfig {
                program: dll.clone(),
                args: vec![],
                cwd: Some(dll.parent().unwrap().to_path_buf()),
                env: vec![("FUNCEVAL_CONDITIONS".into(), "1".into())],
                stop_at_entry: false,
                just_my_code: true,
                step_filtering: true,
                func_eval: FuncEvalOverrides { mode: Some(mode.into()), timeout_ms },
            }))
            .expect("launch");
        let breakpoints = breakpoints
            .iter()
            .map(|(marker, condition, log)| LineBreakpoint {
                line: marker_line(&source, marker),
                column: None,
                condition: condition.map(str::to_string),
                hit_condition: None,
                log_message: log.map(str::to_string),
            })
            .collect();
        let Reply::Breakpoints(statuses) = engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints }).unwrap() else { panic!() };
        assert!(statuses.iter().all(|s| s.verified), "{statuses:?}");
        engine.request(Request::ConfigurationDone).unwrap();
        Run { engine, events, _one: one }
    }

    fn next(&self) -> Hit {
        let deadline = Instant::now() + Duration::from_secs(120);
        let (mut messages, mut logs) = (Vec::new(), Vec::new());
        loop {
            let left = deadline.checked_duration_since(Instant::now()).expect("timed out waiting for a stop");
            match self.events.recv_timeout(left).expect("engine event") {
                DebugEvent::Stopped { reason, thread_id } => return Hit { reason, thread_id, messages, logs },
                DebugEvent::Exited { code } => panic!("program exited with {code} before stopping"),
                DebugEvent::Breakpoint(status) => messages.extend(status.message),
                DebugEvent::Log { text, .. } => logs.push(text),
                DebugEvent::Output(chunk) => eprint!("[debuggee] {}", chunk.text),
                _ => {}
            }
        }
    }

    fn resume(&self) {
        self.engine.request(Request::Continue).unwrap();
    }

    /// Run to the exit: the logpoint lines on the way.
    fn finish(&self) -> Vec<String> {
        let (code, seen) = wait_exit(&self.events, Duration::from_secs(120));
        assert_eq!(code, 0, "the program ran to its end");
        seen.into_iter().filter_map(|e| if let DebugEvent::Log { text, .. } = e { Some(text) } else { None }).collect()
    }

    /// An expression in the top frame of a stopped thread, as a watch reads it.
    fn eval(&self, thread_id: u32, expression: &str) -> String {
        let Reply::StackTrace { frames, .. } = self.engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
        match self.engine.request(Request::Evaluate { expression: expression.into(), frame_id: Some(frames[0].id), context: EvalContext::Watch }) {
            Ok(Reply::Evaluate(v)) => v.value,
            Ok(other) => panic!("{other:?}"),
            Err(e) => format!("<error: {e}>"),
        }
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        let _ = self.engine.request(Request::Disconnect { terminate: true });
    }
}

const EVERY_25: &str = "FuncEval.Conditions.Every(i, 25)";

/// A condition that makes a call: `Every` takes a lock the interpreter will not take alone,
/// so the call is made in the program. Under `onRequest` and `always` the loop stops exactly
/// where the condition holds (i = 0, 25, 50, 75) and runs to its end; under `never` nothing is
/// made, and the hit stops with the refusal on the breakpoint, word for word as before.
#[test]
fn a_condition_that_makes_a_call_follows_the_setting() {
    for mode in ["onRequest", "always"] {
        let run = Run::launch(mode, None, &[("condloop", Some(EVERY_25), None)]);
        for expected in ["0", "25", "50", "75"] {
            let hit = run.next();
            assert!(matches!(hit.reason, StopReason::Breakpoint(_)), "{mode}: {:?}", hit.reason);
            assert!(hit.messages.is_empty(), "{mode}: {:?}", hit.messages);
            assert_eq!(run.eval(hit.thread_id, "i"), expected, "{mode}");
            run.resume();
        }
        run.finish();
    }

    // `never`: the gates are read in `bookkeeping` with no call, the path before the decision,
    // so the refusal is the interpreter's own wall -- here CoreLib's resource lookup for the
    // lock's message, whose type the program has not loaded -- and no call is offered.
    let run = Run::launch("never", None, &[("condloop", Some(EVERY_25), None)]);
    let hit = run.next();
    assert_eq!(run.eval(hit.thread_id, "i"), "0", "the first hit stops");
    assert_eq!(hit.messages.len(), 1, "{:?}", hit.messages);
    let prefix = format!("The condition for a breakpoint failed to execute. The condition was '{EVERY_25}'. The error returned was ''{EVERY_25}' is not evaluated: ");
    assert!(hit.messages[0].starts_with(&prefix) && !hit.messages[0].contains("run in the program"), "{:?}", hit.messages);
}

/// What a condition that makes a call costs at every hit, against one the interpreter
/// answers alone, over the same 25 hits between two stops: under `never` (the gates read in
/// `bookkeeping`, the path before the decision), then under `always`. Measured, and bounded
/// loosely: the number is the record, the bound only catches a hang.
#[test]
fn the_per_hit_cost_of_a_condition_that_makes_a_call() {
    let mut per_hit = Vec::new();
    for (mode, condition) in [("never", "i % 25 == 0"), ("always", "i % 25 == 0"), ("always", EVERY_25)] {
        let run = Run::launch(mode, None, &[("condloop", Some(condition), None)]);
        let hit = run.next();
        assert_eq!(run.eval(hit.thread_id, "i"), "0");
        let started = Instant::now();
        run.resume();
        let hit = run.next();
        let took = started.elapsed();
        assert_eq!(run.eval(hit.thread_id, "i"), "25");
        eprintln!("[measured] {mode}, condition {condition:?}: 25 hits in {took:?}, {:?} a hit", took / 25);
        per_hit.push(took / 25);
    }
    assert!(per_hit[2] < Duration::from_secs(1), "{per_hit:?}");
}

/// A condition whose call writes (`Cache.Text` caches into `_text`): made under `onRequest`
/// and `always`, where the program is left as the call leaves it -- `_text` is `"7"`, what the
/// oracles' calls leave -- and refused under `never`, as before, the program unchanged. A
/// logpoint's holes follow the condition: `Every` and the getter behind a lock are made, and
/// under `never` refused in place.
#[test]
fn a_condition_that_writes_and_a_logpoint_whose_holes_make_calls() {
    let breakpoints = [
        ("condonce", Some("FuncEval.Conditions.Cached.Text == \"7\""), None),
        ("condlog", None, Some("every={FuncEval.Conditions.Every(Passes, 2)} guarded={FuncEval.Conditions.Cached.Guarded} text={FuncEval.Conditions.Cached._text}")),
    ];
    for mode in ["onRequest", "always"] {
        let run = Run::launch(mode, None, &breakpoints);
        let hit = run.next();
        assert!(hit.messages.is_empty(), "{mode}: {:?}", hit.messages);
        assert_eq!(run.eval(hit.thread_id, "Passes"), "99", "{mode}: stopped at condonce");
        assert_eq!(run.eval(hit.thread_id, "FuncEval.Conditions.Cached._text"), "\"7\"", "{mode}: the write the call made");
        run.resume();
        let logs = run.finish();
        assert_eq!(logs, vec!["every=false guarded=7 text=\"7\"\n".to_string()], "{mode}");
    }

    let run = Run::launch("never", None, &breakpoints);
    let hit = run.next();
    assert_eq!(hit.messages.len(), 1);
    assert!(hit.messages[0].contains("an evaluation does not write to the debuggee"), "{:?}", hit.messages);
    assert_eq!(run.eval(hit.thread_id, "FuncEval.Conditions.Cached._text"), "null", "never: the program unchanged");
    run.resume();
    let logs = run.finish();
    assert_eq!(logs.len(), 1);
    assert!(logs[0].starts_with(&format!("every={{'FuncEval.Conditions.Every(Passes, 2)' is not evaluated: {LOCK_WALL}}} guarded={{")), "{logs:?}");
    assert!(logs[0].ends_with("} text=null\n"), "{logs:?}");
}

/// A condition whose call does not finish: bounded by `funcEvalTimeoutMs` (500 here), aborted,
/// and the hit stops with the reason on the breakpoint. The program goes on afterwards: the
/// thread is where it hit, and runs to the end.
#[test]
fn a_slow_condition_is_bounded_by_the_timeout() {
    let run = Run::launch("always", Some(500), &[("condonce", None, None), ("condslow", Some("FuncEval.Conditions.Slow(30000)"), None)]);
    let hit = run.next();
    assert_eq!(run.eval(hit.thread_id, "Passes"), "99");
    let started = Instant::now();
    run.resume();
    let hit = run.next();
    let took = started.elapsed();
    eprintln!("[measured] a 30 s condition with a 500 ms timeout stopped after {took:?}: {:?}", hit.messages);
    assert!(took < Duration::from_secs(6), "{took:?}");
    assert_eq!(hit.messages.len(), 1);
    assert!(hit.messages[0].contains("did not finish within 500 ms (funcEvalTimeoutMs) and was aborted"), "{:?}", hit.messages);
    assert_eq!(run.eval(hit.thread_id, "Passes"), "-3", "the thread is where it hit");
    run.resume();
    run.finish();
}

/// A step over a call with a conditioned breakpoint inside it, the condition making a call
/// on the stepping thread: where it does not hold, the step completes on the next line (the
/// runtime keeps the stepper out of the evaluation); where it holds, the breakpoint stops the
/// step, as it does without a call.
#[test]
fn a_step_over_a_conditioned_breakpoint_whose_condition_makes_a_call() {
    let source = repo_root().join("difftest/corpus/FuncEval/Program.cs");
    for (condition, stops_inside) in [("FuncEval.Conditions.Every(n, 2)", false), ("FuncEval.Conditions.Every(n, 3)", true)] {
        let run = Run::launch("always", None, &[("condstep", None, None), ("condinner", Some(condition), None)]);
        let hit = run.next();
        run.engine.request(Request::Step { kind: engine::StepKind::Over, thread_id: hit.thread_id }).unwrap();
        let hit = run.next();
        let Reply::StackTrace { frames, .. } = run.engine.request(Request::StackTrace { thread_id: hit.thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
        if stops_inside {
            assert!(matches!(hit.reason, StopReason::Breakpoint(_)), "{condition}: {:?}", hit.reason);
            assert_eq!(frames[0].line, marker_line(&source, "condinner"), "{condition}");
        } else {
            assert_eq!(hit.reason, StopReason::Step, "{condition}");
            assert_eq!(frames[0].line, marker_line(&source, "condslow"), "{condition}");
        }
        run.resume();
        run.finish();
    }
}

/// Two threads released together onto one conditioned line, after a stop on the main thread:
/// each stops exactly where its own `k` makes the condition hold (0, 2, 4), six stops in all,
/// each on its own thread with that thread's `k`. A hit that arrives while another thread's
/// condition is making its call is held and its condition run afterwards, before the process
/// is resumed.
#[test]
fn two_threads_on_a_conditioned_breakpoint() {
    for mode in ["onRequest", "always"] {
        let run = Run::launch(mode, None, &[("condonce", None, None), ("condthreads", Some("FuncEval.Conditions.Every(k, 2)"), None)]);
        let main = run.next().thread_id;
        run.resume();
        let mut seen: Vec<(u32, String)> = Vec::new();
        for _ in 0..6 {
            let hit = run.next();
            assert!(hit.messages.is_empty() && hit.logs.is_empty(), "{mode}: {:?} {:?}", hit.messages, hit.logs);
            assert_ne!(hit.thread_id, main, "{mode}: a worker's hit");
            seen.push((hit.thread_id, run.eval(hit.thread_id, "k")));
            run.resume();
        }
        run.finish();
        let mut threads: Vec<u32> = seen.iter().map(|(t, _)| *t).collect();
        threads.sort();
        threads.dedup();
        assert_eq!(threads.len(), 2, "{mode}: {seen:?}");
        for t in threads {
            let ks: Vec<&str> = seen.iter().filter(|(id, _)| *id == t).map(|(_, k)| k.as_str()).collect();
            assert_eq!(ks, ["0", "2", "4"], "{mode}: thread {t}: {seen:?}");
        }
    }
}

/// A logpoint's hole is rendered as an evaluate renders it (step 4): a `ToString` override
/// the interpreter answers alone (`Spot`'s interpolation) and one made in the program
/// (`Locked`'s, behind a lock) are the value's text under `onRequest` and `always`, in Visual
/// Studio's braces. Until 2026-10-24 the holes were rendered with no code run in any mode,
/// `{FuncEval.Spot}`; under `never` they still are.
#[test]
fn a_logpoint_hole_is_rendered_as_an_evaluate_is() {
    let breakpoints = [("condlog", None, Some("spot={FuncEval.Writes.Origin} locked={FuncEval.Rendering.Sample.Locked}"))];
    for mode in ["onRequest", "always"] {
        let run = Run::launch(mode, None, &breakpoints);
        let logs = run.finish();
        assert_eq!(logs, vec!["spot={(5,6)} locked={locked 3}\n".to_string()], "{mode}");
    }
    let run = Run::launch("never", None, &breakpoints);
    let logs = run.finish();
    assert_eq!(logs.len(), 1);
    assert!(logs[0].starts_with("spot={FuncEval.Spot} locked="), "{logs:?}");
}

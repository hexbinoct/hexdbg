//! Set next statement: `gotoTargets` and `goto` on `difftest/corpus/Goto`. Neither oracle
//! implements them (netcoredbg does not advertise `supportsGotoTargetsRequest`, sharpdbg sets
//! it false), so this file and the VS Code smoke test are the evidence. The program prints
//! what ran: `skipped=101 repeated=211 guarded=12` straight through, and each jump made here
//! changes that line in a way the source fixes.
//!
//! Needs `dotnet` and dbgshim (NuGet `Microsoft.Diagnostics.DbgShim.<rid>`); fails rather
//! than skips without them.

mod common;

use std::sync::mpsc::Receiver;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use common::{built, line_containing, marker_line, repo_root, var, variables, wait_stopped};
use engine::{BreakpointStatus, DebugEvent,Engine, Error, EvalContext, ExceptionFilter, GotoTarget, LaunchConfig, LineBreakpoint, Reply, Request, StepKind, StopReason, Variable};

const WAIT: Duration = Duration::from_secs(60);

fn top(engine: &Engine, thread_id: u32) -> (u32, u32, String) {
    let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
    (frames[0].id, frames[0].line, frames[0].name.clone())
}

fn locals(engine: &Engine, frame_id: u32) -> Vec<Variable> {
    let Reply::Scopes(scopes) = engine.request(Request::Scopes { frame_id }).unwrap() else { panic!() };
    variables(engine, scopes[0].reference)
}

fn evaluate(engine: &Engine, frame_id: u32, expression: &str) -> String {
    match engine.request(Request::Evaluate { expression: expression.into(), frame_id: Some(frame_id), context: EvalContext::Watch }) {
        Ok(Reply::Evaluate(v)) => v.value,
        other => panic!("evaluate {expression}: {other:?}"),
    }
}

fn targets(engine: &Engine, path: &str, line: u32, column: Option<u32>) -> Vec<GotoTarget> {
    match engine.request(Request::GotoTargets { path: path.into(), line, column }) {
        Ok(Reply::GotoTargets(t)) => t,
        other => panic!("gotoTargets {line}: {other:?}"),
    }
}

/// The one target of a line, moved to: the stop comes back with reason `goto` on the same
/// thread, its top frame on the target's line.
fn goto_line(engine: &Engine, events: &Receiver<DebugEvent>, path: &str, line: u32, thread_id: u32) {
    let t = targets(engine, path, line, None);
    assert_eq!(t.len(), 1, "one statement on line {line}: {t:?}");
    assert_eq!(t[0].line, line);
    engine.request(Request::Goto { thread_id, target_id: t[0].id }).unwrap();
    let (reason, tid) = wait_stopped(events, WAIT);
    assert_eq!((reason, tid), (StopReason::Goto, thread_id));
    assert_eq!(top(engine, thread_id).1, line, "the top frame is on the target's line");
}

/// The refusal a `goto` to `line` answers, with the stop left as it was.
fn refused(engine: &Engine, events: &Receiver<DebugEvent>, path: &str, line: u32, thread_id: u32) -> String {
    let before = top(engine, thread_id);
    let t = targets(engine, path, line, None);
    assert!(!t.is_empty(), "line {line} has a target to refuse");
    let message = match engine.request(Request::Goto { thread_id, target_id: t[0].id }) {
        Err(Error::Message(m)) => m,
        other => panic!("goto line {line} was not refused: {other:?}"),
    };
    eprintln!("goto line {line}: {message}");
    let stops: Vec<DebugEvent> = events.try_iter().filter(|e| matches!(e, DebugEvent::Stopped { .. })).collect();
    assert!(stops.is_empty(), "a refused goto reports no stop: {stops:?}");
    assert_eq!(top(engine, thread_id), before, "a refused goto leaves the stop as it was");
    message
}

/// Continue to the next breakpoint, which must be on `line`.
fn continue_to(engine: &Engine, events: &Receiver<DebugEvent>, line: u32) -> u32 {
    engine.request(Request::Continue).unwrap();
    let (reason, tid) = wait_stopped(events, WAIT);
    assert!(matches!(reason, StopReason::Breakpoint(_)), "{reason:?}");
    assert_eq!(top(engine, tid).1, line);
    tid
}

/// Run to the end, collecting what the program printed.
fn printed_to_exit(engine: &Engine, events: &Receiver<DebugEvent>) -> String {
    engine.request(Request::Continue).unwrap();
    let deadline = Instant::now() + WAIT;
    let mut out = String::new();
    loop {
        let left = deadline.checked_duration_since(Instant::now()).expect("timed out waiting for exit");
        match events.recv_timeout(left).expect("engine event") {
            DebugEvent::Output(chunk) => out.push_str(&chunk.text),
            DebugEvent::Stopped { reason, .. } => panic!("unexpected stop {reason:?}"),
            DebugEvent::Terminated => return out,
            _ => {}
        }
    }
}

/// One debuggee at a time: several ICorDebug instances in one test process crash it
/// (`gates.rs`, 2026-09-25, not re-derived here).
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// `corpus/Goto` launched with breakpoints on the marked lines, configured and running:
/// the engine, its events, the source path, the breakpoints' statuses and the lock.
fn launch(markers: &[&str]) -> (Engine, Receiver<DebugEvent>, String, Vec<BreakpointStatus>, MutexGuard<'static, ()>) {
    let one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let dll = built("Goto");
    let source = repo_root().join("difftest/corpus/Goto/Program.cs");
    let path = source.to_string_lossy().into_owned();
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
    let breakpoints = markers.iter().map(|name| LineBreakpoint { line: marker_line(&source, name), ..Default::default() }).collect();
    let Reply::Breakpoints(statuses) = engine.request(Request::SetBreakpoints { path: path.clone(), breakpoints }).unwrap() else { panic!() };
    assert!(statuses.iter().all(|s| s.verified), "{statuses:?}");
    engine.request(Request::ConfigurationDone).unwrap();
    (engine, events, path, statuses, one)
}

#[test]
fn goto_moves_the_next_statement_within_the_stopped_method() {
    let (engine, events, path, statuses, _one) = launch(&["skip_over", "repeat_after", "in_try", "in_catch", "in_finally"]);
    let source = std::path::PathBuf::from(&path);
    let line = |name: &str| marker_line(&source, name);

    // 1. Forward, over `value = 100`: the variable keeps the value it had, and the old
    //    stop's frame is gone with it -- the new one reads the moved frame.
    let (reason, tid) = wait_stopped(&events, WAIT);
    assert_eq!(reason, StopReason::Breakpoint(vec![statuses[0].id]));
    let (old_frame, _, _) = top(&engine, tid);
    assert_eq!(var(&locals(&engine, old_frame), "value").value, "1");
    // A line with no code has no statement to move to; nothing moves down to the next.
    assert!(targets(&engine, &path, line("skip_land") + 1, None).is_empty());
    goto_line(&engine, &events, &path, line("skip_land"), tid);
    let stale = engine.request(Request::Scopes { frame_id: old_frame });
    assert!(matches!(stale, Err(Error::State(ref m)) if m.contains("stale")), "the frame before the goto is stale: {stale:?}");
    let (frame, _, name) = top(&engine, tid);
    assert!(name.contains("Skip"), "{name}");
    assert_eq!(var(&locals(&engine, frame), "value").value, "1", "the statement jumped over did not run");

    // A line two methods share (a statement and the lambda in it), asked from a method
    // that has neither: both are offered, each label saying which method it is in.
    let shared = targets(&engine, &path, line("repeat_lambda"), None);
    assert_eq!(shared.len(), 2, "{shared:?}");
    assert!(shared.iter().any(|t| t.label.contains("(in Goto.Program.Repeat())")), "{shared:?}");
    assert!(shared.iter().any(|t| t.label.starts_with("n * 2 (in ")), "{shared:?}");

    // 2. Backward, over `count += 1` again: it runs twice.
    let tid = continue_to(&engine, &events, line("repeat_after"));
    let (frame, _, _) = top(&engine, tid);
    assert_eq!(evaluate(&engine, frame, "count"), "1");
    goto_line(&engine, &events, &path, line("repeat_add"), tid);
    let (frame, _, _) = top(&engine, tid);
    assert_eq!(evaluate(&engine, frame, "count"), "1", "nothing has run since the jump");
    engine.request(Request::Step { kind: StepKind::Over, thread_id: tid }).unwrap();
    let (reason, _) = wait_stopped(&events, WAIT);
    assert_eq!(reason, StopReason::Step);
    let (frame, at, _) = top(&engine, tid);
    assert_eq!(at, line("repeat_after"), "a step from the moved statement steps from there");
    assert_eq!(evaluate(&engine, frame, "count"), "2", "the statement jumped back to ran again");

    // A `for` header is three statements and its body's braces three more; a column inside
    // one answers that one alone, as VS Code's "Jump to Cursor" sends the cursor's.
    let loop_line = line("repeat_loop");
    let all = targets(&engine, &path, loop_line, None);
    let labels: Vec<&str> = all.iter().map(|t| t.label.as_str()).collect();
    for want in ["var i = 0", "i < 2", "i++", "count += 100;"] {
        assert!(labels.contains(&want), "{want} in {labels:?}");
    }
    let text = std::fs::read_to_string(&source).unwrap();
    let increment = text.lines().nth(loop_line as usize - 1).unwrap().find("i++").unwrap() as u32 + 2;
    let one = targets(&engine, &path, loop_line, Some(increment));
    assert_eq!(one.iter().map(|t| t.label.as_str()).collect::<Vec<_>>(), ["i++"]);
    assert_eq!(one[0].id, all.iter().find(|t| t.label == "i++").unwrap().id, "an id names one place, however it was asked for");

    // From the method the stop is in, the shared line offers that method's statement only:
    // the one a `goto` on this thread can move to.
    let own = targets(&engine, &path, line("repeat_lambda"), None);
    assert_eq!(own.iter().map(|t| t.label.as_str()).collect::<Vec<_>>(), ["var doubled = new[] { count }.Select(n => n * 2).Sum();"]);

    // A statement of another method is offered (the stopped method has none on the line),
    // and refused by name: only the method a thread is stopped in can be moved within.
    let elsewhere = refused(&engine, &events, &path, line("skip_return"), tid);
    assert!(elsewhere.contains("Goto.Program.Skip") && elsewhere.contains("can only be moved within the method"), "{elsewhere}");

    // 3. The runtime's refusals, named. Into a catch and into a finally from the try.
    let tid = continue_to(&engine, &events, line("in_try"));
    let into_catch = refused(&engine, &events, &path, line("in_catch"), tid);
    assert!(into_catch.contains("CORDBG_E_CANT_SET_IP_INTO_CATCH"), "{into_catch}");
    let into_finally = refused(&engine, &events, &path, line("in_finally"), tid);
    assert!(into_finally.contains("CORDBG_E_CANT_SET_IP_INTO_FINALLY"), "{into_finally}");

    // On the exception, where the runtime refuses any move at all (`CordbThread::SetIP`
    // checks `HasException` first).
    engine.request(Request::SetExceptionBreakpoints(vec![ExceptionFilter { id: "all".into(), condition: None }])).unwrap();
    engine.request(Request::Continue).unwrap();
    let (reason, tid) = wait_stopped(&events, WAIT);
    assert!(matches!(reason, StopReason::Exception { .. }), "{reason:?}");
    let on_exception = refused(&engine, &events, &path, line("guarded_return"), tid);
    assert!(on_exception.contains("CORDBG_E_SET_IP_NOT_ALLOWED_ON_EXCEPTION"), "{on_exception}");
    engine.request(Request::SetExceptionBreakpoints(vec![])).unwrap();

    // Out of the catch and out of the finally: measured on linux-x64, where handlers are
    // funclets (as on every .NET 10 target), the `_ON_WIN64` codes.
    let tid = continue_to(&engine, &events, line("in_catch"));
    let out_of_catch = refused(&engine, &events, &path, line("guarded_return"), tid);
    assert!(out_of_catch.contains("CORDBG_E_CANT_SET_IP_OUT_OF_CATCH_ON_WIN64"), "{out_of_catch}");
    let tid = continue_to(&engine, &events, line("in_finally"));
    let out_of_finally = refused(&engine, &events, &path, line("guarded_return"), tid);
    assert!(out_of_finally.contains("CORDBG_E_CANT_SET_IP_OUT_OF_FINALLY_ON_WIN64"), "{out_of_finally}");

    // The program's own account: `value = 100` skipped, `count += 1` twice.
    let printed = printed_to_exit(&engine, &events);
    assert!(printed.contains("[goto] skipped=2 repeated=212 guarded=12"), "{printed}");
}

#[test]
fn goto_from_mid_statement_moves_with_the_runtimes_advisory() {
    let (engine, events, path, _, _one) = launch(&["skip_return"]);
    let source = std::path::PathBuf::from(&path);

    // Out of `Skip`: the stop is on `var skipped = Skip();` after the call returned and
    // before its result is stored, with the result as `$returnValue`.
    let (_, tid) = wait_stopped(&events, WAIT);
    engine.request(Request::Step { kind: StepKind::Out, thread_id: tid }).unwrap();
    let (reason, _) = wait_stopped(&events, WAIT);
    assert_eq!(reason, StopReason::Step);
    let (frame, _, name) = top(&engine, tid);
    assert!(name.contains("Main"), "{name}");
    assert_eq!(var(&locals(&engine, frame), "$returnValue").value, "101");

    // On to the next statement from there: the runtime moves the thread and qualifies the
    // move, which the console says; the call site's `$returnValue` goes with the move, and
    // the value it held is never stored.
    let next = line_containing(&source, "var repeated = Repeat();");
    let t = targets(&engine, &path, next, None);
    assert_eq!(t.len(), 1, "{t:?}");
    engine.request(Request::Goto { thread_id: tid, target_id: t[0].id }).unwrap();
    let deadline = Instant::now() + WAIT;
    let mut said = Vec::new();
    loop {
        match events.recv_timeout(deadline.saturating_duration_since(Instant::now())).expect("the goto's stop") {
            DebugEvent::Log { text, .. } => said.push(text),
            DebugEvent::Stopped { reason, thread_id } => {
                assert_eq!((reason, thread_id), (StopReason::Goto, tid));
                break;
            }
            _ => {}
        }
    }
    assert!(said.len() == 1 && said[0].contains("CORDBG_S_BAD_START_SEQUENCE_POINT"), "{said:?}");
    let (frame, line, _) = top(&engine, tid);
    assert_eq!(line, next);
    let vars = locals(&engine, frame);
    assert!(vars.iter().all(|v| v.name != "$returnValue"), "{vars:?}");

    // The second line of a two-line call has no statement of its own; the call covers it.
    let done = marker_line(&source, "done");
    let covering = targets(&engine, &path, done, None);
    assert_eq!(covering.iter().map(|t| (t.line, t.end_line)).collect::<Vec<_>>(), [(done - 1, done)], "{covering:?}");

    let printed = printed_to_exit(&engine, &events);
    assert!(printed.contains("[goto] skipped=0 repeated=211 guarded=12"), "{printed}");
}

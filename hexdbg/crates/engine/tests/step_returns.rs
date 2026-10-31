//! What the calls of a stepped-over statement returned (ROADMAP §4C, 2026-10-24): after a
//! step over, `Locals` lists `$returnValue` (the last call's) and a `<Type>.<Method>
//! returned` row per call, as Visual Studio's Autos window does. Launches
//! `difftest/corpus/Returns`, whose source fixes every value: `Square(5)` is 25, `Twice(4)`
//! 8, `Describe(33)` `"33!"`, `Fact(2)` 2, `Twice(15)` 30. Neither oracle reports return
//! values, so this is where the values are checked.
//!
//! Needs `dotnet` and dbgshim (NuGet `Microsoft.Diagnostics.DbgShim.<rid>`); fails rather
//! than skips without them.

mod common;

use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use common::{built, marker_line, repo_root, variables, wait_exit, wait_stopped};
use engine::{EvalContext, Engine, Error, ExceptionFilter, LaunchConfig, LineBreakpoint, Reply, Request, StepKind, StopReason, Variable};

const WAIT: Duration = Duration::from_secs(60);

/// One debuggee at a time, as every other file with more than one launching test runs them:
/// two ICorDebug sessions starting at once in one test process collide (`gates.rs`,
/// 2026-09-25). This file's two tests launched together, unserialised, and under load one
/// launch failed in `DebugActiveProcess` (HRESULT 0x80131C08) -- 1 run in 8 of this file
/// alone beside four busy loops, 2026-10-26 -- or timed out waiting for the runtime to start.
/// 0x80131C08 is `CORDBG_E_TIMEOUT`: the Unix transport's `WaitForSessionToOpen(10000)`
/// giving up. Explained 2026-10-31: two sessions starting at once in one process each
/// replace mscordbi's process-wide transport list, and an attach then opens a second
/// connection the debuggee refuses (`engine/src/launch.rs`, `StartGate`, which now keeps
/// starts one at a time). The serialisation here is kept: it is not yet shown unnecessary.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn top(engine: &Engine, thread_id: u32) -> (u32, u32) {
    let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
    (frames[0].id, frames[0].line)
}

fn locals(engine: &Engine, frame_id: u32) -> (u32, Vec<Variable>) {
    let Reply::Scopes(scopes) = engine.request(Request::Scopes { frame_id }).unwrap() else { panic!() };
    let vars = variables(engine, scopes[0].reference);
    assert_eq!(scopes[0].named, vars.len() as u32, "the scope's count is the list's length");
    (scopes[0].reference, vars)
}

/// The debugger's own rows of a frame's `Locals`, as `(name, value, type)`.
fn returned(vars: &[Variable]) -> Vec<(String, String, String)> {
    vars.iter().filter(|v| v.name.starts_with('$') || v.name.ends_with(" returned")).map(|v| (v.name.clone(), v.value.clone(), v.type_name.clone())).collect()
}

fn row(name: &str, value: &str, type_name: &str) -> (String, String, String) {
    (name.to_string(), value.to_string(), type_name.to_string())
}

fn evaluate(engine: &Engine, frame_id: u32, expression: &str) -> Result<Variable, Error> {
    match engine.request(Request::Evaluate { expression: expression.into(), frame_id: Some(frame_id), context: EvalContext::Watch }) {
        Ok(Reply::Evaluate(v)) => Ok(v),
        Ok(other) => panic!("unexpected reply {other:?}"),
        Err(e) => Err(e),
    }
}

fn next(engine: &Engine, events: &std::sync::mpsc::Receiver<engine::DebugEvent>, thread_id: u32) -> (StopReason, u32) {
    engine.request(Request::Step { kind: StepKind::Over, thread_id }).unwrap();
    wait_stopped(events, WAIT)
}

fn set(engine: &Engine, path: &str, breakpoints: Vec<LineBreakpoint>) -> Vec<u32> {
    let Reply::Breakpoints(statuses) = engine.request(Request::SetBreakpoints { path: path.to_string(), breakpoints }).unwrap() else { panic!() };
    assert!(statuses.iter().all(|s| s.verified), "{statuses:?}");
    statuses.iter().map(|s| s.id).collect()
}

fn at(line: u32) -> LineBreakpoint {
    LineBreakpoint { line, ..Default::default() }
}

fn launch() -> (Engine, std::sync::mpsc::Receiver<engine::DebugEvent>) {
    let dll = built("Returns");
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
    (engine, events)
}

#[test]
fn stepping_over_a_statement_lists_what_its_calls_returned() {
    let _one = serial();
    let source = repo_root().join("difftest/corpus/Returns/Program.cs");
    let path = source.to_string_lossy().into_owned();
    let line = |name: &str| marker_line(&source, name);
    let (engine, events) = launch();
    // `recurse` only in the frame where `n` is 3: the deeper frames run the same line first.
    let ids = set(&engine, &path, vec![at(line("two_calls")), LineBreakpoint { condition: Some("n == 3".into()), ..at(line("recurse")) }]);
    engine.request(Request::ConfigurationDone).unwrap();

    // 1. Two calls on one line: both values, in the order they returned, and `$returnValue`
    //    the last one's, ahead of the program's locals. Nothing before the step.
    let (reason, tid) = wait_stopped(&events, WAIT);
    assert_eq!(reason, StopReason::Breakpoint(vec![ids[0]]));
    let (frame, _) = top(&engine, tid);
    assert_eq!(returned(&locals(&engine, frame).1), vec![], "nothing has returned yet");
    let (reason, tid) = next(&engine, &events, tid);
    assert_eq!(reason, StopReason::Step);
    let (frame, landed) = top(&engine, tid);
    assert_eq!(landed, line("void_call"));
    let (reference, vars) = locals(&engine, frame);
    assert_eq!(
        returned(&vars),
        [row("$returnValue", "8", "int"), row("Program.Square returned", "25", "int"), row("Program.Twice returned", "8", "int")],
        "{vars:?}"
    );
    assert_eq!(vars[3].name, "a", "the program's locals follow: {vars:?}");
    assert_eq!(vars.iter().find(|v| v.name == "x").map(|v| v.value.as_str()), Some("33"));
    // `$returnValue` composes in an expression, as after a step out; the named rows are the
    // debugger's own and cannot be set.
    let v = evaluate(&engine, frame, "$returnValue * 2 + x").unwrap();
    assert_eq!((v.value.as_str(), v.type_name.as_str()), ("49", "int"));
    let refused = engine.request(Request::SetVariable { reference, name: "Program.Square returned".into(), value: "9".into() });
    assert!(matches!(refused, Err(Error::Message(ref m)) if m.contains("cannot be set")), "{refused:?}");

    // 2. A void call returns nothing: no row, and the last step's rows are gone.
    let (reason, tid) = next(&engine, &events, tid);
    assert_eq!(reason, StopReason::Step);
    let (frame, landed) = top(&engine, tid);
    assert_eq!(landed, line("string_call"));
    assert_eq!(returned(&locals(&engine, frame).1), vec![]);
    assert!(matches!(evaluate(&engine, frame, "$returnValue"), Err(Error::Message(ref m)) if m.contains("does not exist")));

    // 3. An object: kept past the step's `Continue` by a handle, and read like any value.
    let (_, tid) = next(&engine, &events, tid);
    let (frame, landed) = top(&engine, tid);
    assert_eq!(landed, line("call_fact"));
    let vars = locals(&engine, frame).1;
    assert_eq!(returned(&vars), vec![row("$returnValue", "\"33!\"", "string"), row("Program.Describe returned", "\"33!\"", "string")]);
    let v = evaluate(&engine, frame, "$returnValue.Length").unwrap();
    assert_eq!(v.value, "3");

    // 4. A recursive call: the deeper frames return through the same return address first
    //    (1, from `Fact(1)` in the frame where `n` is 2); only the stepping frame's is its.
    engine.request(Request::Continue).unwrap();
    let (reason, tid) = wait_stopped(&events, WAIT);
    assert_eq!(reason, StopReason::Breakpoint(vec![ids[1]]));
    let (reason, tid) = next(&engine, &events, tid);
    assert_eq!(reason, StopReason::Step);
    let (frame, landed) = top(&engine, tid);
    assert_eq!(landed, line("recurse") + 1);
    assert_eq!(evaluate(&engine, frame, "n").unwrap().value, "3");
    assert_eq!(returned(&locals(&engine, frame).1), vec![row("$returnValue", "2", "int"), row("Program.Fact returned", "2", "int")]);

    // 5. A step interrupted by a breakpoint inside a callee: the stop is that breakpoint's,
    //    in the callee, with no rows -- `Square(1)` returned inside the step, but the step
    //    did not finish. Then nothing of it is left: run on past the line's second
    //    iteration with the breakpoints gone, and the next stop is the next breakpoint.
    let ids = set(&engine, &path, vec![at(line("loop_line")), at(line("inside_inner"))]);
    engine.request(Request::Continue).unwrap();
    let (reason, tid) = wait_stopped(&events, WAIT);
    assert_eq!(reason, StopReason::Breakpoint(vec![ids[0]]));
    let (reason, tid) = next(&engine, &events, tid);
    assert_eq!(reason, StopReason::Breakpoint(vec![ids[1]]), "the callee's breakpoint stops the step");
    let (frame, landed) = top(&engine, tid);
    assert_eq!(landed, line("inside_inner"));
    assert_eq!(returned(&locals(&engine, frame).1), vec![], "the callee's frame has none");

    // 6. A step interrupted by an exception thrown in a callee (filter `all`): the same.
    let ids = set(&engine, &path, vec![at(line("throwing")), at(line("after_loop"))]);
    engine.request(Request::Continue).unwrap();
    let (reason, tid) = wait_stopped(&events, WAIT);
    assert_eq!(reason, StopReason::Breakpoint(vec![ids[0]]), "the loop's second pass ran without a stop");
    engine.request(Request::SetExceptionBreakpoints(vec![ExceptionFilter { id: "all".into(), condition: None }])).unwrap();
    let (reason, tid) = next(&engine, &events, tid);
    assert!(matches!(reason, StopReason::Exception { .. }), "{reason:?}");
    let (frame, _) = top(&engine, tid);
    assert!(returned(&locals(&engine, frame).1).iter().all(|(n, _, _)| n == "$exception"));
    engine.request(Request::SetExceptionBreakpoints(vec![])).unwrap();

    // 7. The next step over lists its own call only: nothing the interrupted steps read.
    engine.request(Request::Continue).unwrap();
    let (reason, tid) = wait_stopped(&events, WAIT);
    assert_eq!(reason, StopReason::Breakpoint(vec![ids[1]]));
    let (_, tid) = next(&engine, &events, tid);
    let (frame, landed) = top(&engine, tid);
    assert_eq!(landed, line("done"));
    assert_eq!(returned(&locals(&engine, frame).1), vec![row("$returnValue", "30", "int"), row("Program.Twice returned", "30", "int")]);

    // And the program's own account: every call ran once, as without a debugger.
    set(&engine, &path, vec![]);
    engine.request(Request::Continue).unwrap();
    let (code, _) = wait_exit(&events, WAIT);
    assert_eq!(code, 0);
    engine.request(Request::Disconnect { terminate: true }).unwrap();
}

/// A step over a statement whose second call throws into a handler of the same method lands
/// on the `catch` -- in the handler's funclet, which the runtime reports as a frame of its
/// own (another stack range), so the `Square(1)` the step saw return is not listed there:
/// only `$exception`. Recorded as it is (ROADMAP §4C), not a value shown on the wrong frame.
#[test]
fn a_step_over_that_throws_into_its_own_handler() {
    let _one = serial();
    let source = repo_root().join("difftest/corpus/Returns/Program.cs");
    let path = source.to_string_lossy().into_owned();
    let line = |name: &str| marker_line(&source, name);
    let (engine, events) = launch();
    let ids = set(&engine, &path, vec![at(line("throwing"))]);
    engine.request(Request::ConfigurationDone).unwrap();
    let (reason, tid) = wait_stopped(&events, WAIT);
    assert_eq!(reason, StopReason::Breakpoint(vec![ids[0]]));
    let (reason, tid) = next(&engine, &events, tid);
    let (frame, landed) = top(&engine, tid);
    assert_eq!((reason, landed), (StopReason::Step, line("in_catch") - 2), "the step lands on the catch clause");
    let rows = returned(&locals(&engine, frame).1);
    assert_eq!(rows.iter().map(|(n, _, _)| n.as_str()).collect::<Vec<_>>(), ["$exception"], "{rows:?}");
    // The handler runs on, and the next step over lists nothing either: its statement makes
    // no call.
    let (_, tid) = next(&engine, &events, tid);
    let (frame, _) = top(&engine, tid);
    assert!(returned(&locals(&engine, frame).1).iter().all(|(n, _, _)| n == "$exception"));
    engine.request(Request::Disconnect { terminate: true }).unwrap();
}

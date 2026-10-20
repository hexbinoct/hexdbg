//! `$returnValue`: what the method a step just returned from handed back, on the stop the
//! step lands on. Launches `difftest/corpus/Stepping` and steps out of four callees whose
//! return values the *source* fixes: `Add(2, 3)` is 5, `box.Value` with `new Box(7)` is 8,
//! `Local(4)` is 8 and `twice(6)` is 12. Neither oracle reports return values, so difftest
//! can only record the rows as a gap on the oracles; this is where the values are checked.
//!
//! Needs `dotnet` and dbgshim (NuGet `Microsoft.Diagnostics.DbgShim.<rid>`); fails rather
//! than skips without them.

mod common;

use std::time::Duration;

use common::{built, marker_line, repo_root, variables, wait_stopped};
use engine::{EvalContext, Engine, Error, LaunchConfig, LineBreakpoint, Reply, Request, StepKind, StopReason, Variable};

const WAIT: Duration = Duration::from_secs(60);

fn step(engine: &Engine, events: &std::sync::mpsc::Receiver<engine::DebugEvent>, kind: StepKind, thread_id: u32) -> u32 {
    let from = top_line(engine, thread_id).1;
    engine.request(Request::Step { kind, thread_id }).unwrap();
    let (reason, tid) = wait_stopped(events, WAIT);
    let landed = top_line(engine, tid).1;
    eprintln!("step {kind:?}: line {from} -> line {landed} ({reason:?})");
    assert_eq!(reason, StopReason::Step, "step {kind:?} from line {from} landed on line {landed}");
    tid
}

fn top_line(engine: &Engine, thread_id: u32) -> (u32, u32) {
    let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
    (frames[0].id, frames[0].line)
}

fn locals(engine: &Engine, frame_id: u32) -> (u32, Vec<Variable>) {
    let Reply::Scopes(scopes) = engine.request(Request::Scopes { frame_id }).unwrap() else { panic!() };
    let vars = variables(engine, scopes[0].reference);
    assert_eq!(scopes[0].named, vars.len() as u32, "the scope's count is the list's length");
    (scopes[0].reference, vars)
}

fn evaluate(engine: &Engine, frame_id: u32, expression: &str) -> Result<Variable, Error> {
    match engine.request(Request::Evaluate { expression: expression.into(), frame_id: Some(frame_id), context: EvalContext::Watch }) {
        Ok(Reply::Evaluate(v)) => Ok(v),
        Ok(other) => panic!("unexpected reply {other:?}"),
        Err(e) => Err(e),
    }
}

#[test]
fn stepping_out_reports_what_the_callee_returned() {
    let dll = built("Stepping");
    let source = repo_root().join("difftest/corpus/Stepping/Program.cs");
    let path = source.to_string_lossy().into_owned();
    let call_add = marker_line(&source, "call_add");
    let read_property = marker_line(&source, "read_property");
    let call_local = marker_line(&source, "call_local");
    let call_lambda = marker_line(&source, "call_lambda");

    let (engine, events) = Engine::start().expect("engine (needs dbgshim)");
    engine
        .request(Request::Launch(LaunchConfig {
            program: dll.clone(),
            args: vec![],
            cwd: Some(dll.parent().unwrap().to_path_buf()),
            env: vec![],
            stop_at_entry: false,
            just_my_code: true,
            // As `scenarios/stepping.json` runs: with filtering on, a step into `box.Value`
            // steps over the expression-bodied getter, and there is nothing to step out of.
            step_filtering: false,
            func_eval: Default::default(),
        }))
        .expect("launch");
    let breakpoints = [call_add, read_property, call_local, call_lambda].map(|line| LineBreakpoint { line, ..Default::default() });
    let Reply::Breakpoints(statuses) = engine.request(Request::SetBreakpoints { path, breakpoints: breakpoints.to_vec() }).unwrap() else { panic!() };
    assert!(statuses.iter().all(|s| s.verified), "{statuses:?}");
    engine.request(Request::ConfigurationDone).unwrap();

    // 1. `total += Add(2, 3)`: into `Add`, out again. The stop is mid-statement on the call
    //    line, and the first local is the debugger's.
    let (reason, tid) = wait_stopped(&events, WAIT);
    let (_, line) = top_line(&engine, tid);
    assert_eq!(reason, StopReason::Breakpoint(vec![statuses[0].id]), "first stop on line {line}; statuses {statuses:?}");
    step(&engine, &events, StepKind::Into, tid);
    let (frame, line) = top_line(&engine, tid);
    assert_ne!(line, call_add, "step into Add");
    let (_, inside) = locals(&engine, frame);
    assert!(inside.iter().all(|v| v.name != "$returnValue"), "nothing has returned yet: {inside:?}");

    step(&engine, &events, StepKind::Out, tid);
    let (frame, line) = top_line(&engine, tid);
    assert_eq!(line, call_add);
    let (reference, vars) = locals(&engine, frame);
    assert_eq!(vars[0].name, "$returnValue", "{vars:?}");
    assert_eq!(vars[0].value, "5");
    assert_eq!(vars[0].type_name, "int");
    assert_eq!(vars[0].reference, 0);
    // The program's own locals follow, unchanged.
    assert!(vars.iter().any(|v| v.name == "total"), "{vars:?}");

    // An expression reaches it as a local, and composes.
    let v = evaluate(&engine, frame, "$returnValue").unwrap();
    assert_eq!((v.value.as_str(), v.type_name.as_str()), ("5", "int"));
    let v = evaluate(&engine, frame, "$returnValue * 2 + total").unwrap();
    assert_eq!((v.value.as_str(), v.type_name.as_str()), ("10", "int"));
    let v = evaluate(&engine, frame, "$returnValue.ToString()").unwrap();
    assert_eq!((v.value.as_str(), v.type_name.as_str()), ("\"5\"", "string"));

    // It is the runtime's register, not a variable of the program: not settable.
    let refused = engine.request(Request::SetVariable { reference, name: "$returnValue".into(), value: "9".into() });
    assert!(matches!(refused, Err(Error::Message(ref m)) if m.contains("cannot be set")), "{refused:?}");

    // 2. A step that does not return has none: the row is gone, not stale. The step over
    //    finishes the statement and lands on the next line, which carries the second
    //    breakpoint; a step landing on a breakpointed line is reported as the step.
    step(&engine, &events, StepKind::Over, tid);
    let (frame, line) = top_line(&engine, tid);
    assert_eq!(line, read_property);
    let (_, vars) = locals(&engine, frame);
    assert!(vars.iter().all(|v| v.name != "$returnValue"), "{vars:?}");
    assert!(matches!(evaluate(&engine, frame, "$returnValue"), Err(Error::Message(ref m)) if m.contains("does not exist")));

    // 3. A property getter: `box.Value` on `new Box(7)` is `seed + 1`.
    step(&engine, &events, StepKind::Into, tid);
    step(&engine, &events, StepKind::Out, tid);
    let (frame, line) = top_line(&engine, tid);
    assert_eq!(line, read_property);
    let (_, vars) = locals(&engine, frame);
    assert_eq!((vars[0].name.as_str(), vars[0].value.as_str(), vars[0].type_name.as_str()), ("$returnValue", "8", "int"));

    // 4. A local function, left by a step out from its last line.
    engine.request(Request::Continue).unwrap();
    let (reason, tid) = wait_stopped(&events, WAIT);
    assert_eq!(reason, StopReason::Breakpoint(vec![statuses[2].id]));
    step(&engine, &events, StepKind::Into, tid);
    step(&engine, &events, StepKind::Over, tid);
    step(&engine, &events, StepKind::Out, tid);
    let (frame, line) = top_line(&engine, tid);
    assert_eq!(line, call_local);
    let (_, vars) = locals(&engine, frame);
    assert_eq!((vars[0].name.as_str(), vars[0].value.as_str()), ("$returnValue", "8"));

    // 5. A lambda through a delegate: `twice(6)`.
    engine.request(Request::Continue).unwrap();
    let (reason, tid) = wait_stopped(&events, WAIT);
    assert_eq!(reason, StopReason::Breakpoint(vec![statuses[3].id]));
    step(&engine, &events, StepKind::Into, tid);
    step(&engine, &events, StepKind::Out, tid);
    let (frame, line) = top_line(&engine, tid);
    assert_eq!(line, call_lambda);
    let (_, vars) = locals(&engine, frame);
    assert_eq!((vars[0].name.as_str(), vars[0].value.as_str()), ("$returnValue", "12"));

    engine.request(Request::Disconnect { terminate: true }).unwrap();
}

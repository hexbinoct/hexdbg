//! Async causality chains (ROADMAP §4E): the awaiting callers of an async method, listed
//! below the physical frames once its continuation has resumed on a pool thread. Launches
//! `difftest/corpus/AsyncChain` and stops in `Inner` after `await Task.Delay(200)`, where
//! the physical stack is `Inner`'s `MoveNext` over thread-pool plumbing and its three
//! awaiting callers -- `Middle`, `Outer`, `Main` -- are suspended state machines on the heap.
//! sharpdbg shows synthetic caller frames too (`scenarios/asyncchain.json` diffs them);
//! the lines here are what the source fixes, and Outer's and Middle's are not their first
//! await, so they also measure that `<>1__state` indexes the PDB's awaits.
//!
//! Needs `dotnet` and dbgshim (NuGet `Microsoft.Diagnostics.DbgShim.<rid>`); fails rather
//! than skips without them.

mod common;

use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use common::{built, marker_line, repo_root, var, variables, wait_stopped};
use engine::{DebugEvent, Engine, Error, EvalContext, LaunchConfig, LineBreakpoint, Reply, Request, StackFrame, StopReason, Variable};

const WAIT: Duration = Duration::from_secs(60);

fn stack(engine: &Engine, thread_id: u32, start: usize, levels: usize) -> (Vec<StackFrame>, usize) {
    let Reply::StackTrace { frames, total } = engine.request(Request::StackTrace { thread_id, start, levels }).unwrap() else { panic!() };
    (frames, total)
}

fn locals(engine: &Engine, frame_id: u32) -> Vec<Variable> {
    let Reply::Scopes(scopes) = engine.request(Request::Scopes { frame_id }).unwrap() else { panic!() };
    let vars = variables(engine, scopes[0].reference);
    assert_eq!(scopes[0].named, vars.len() as u32, "the scope's count is the list's length");
    vars
}

fn evaluate(engine: &Engine, frame_id: u32, expression: &str) -> String {
    match engine.request(Request::Evaluate { expression: expression.into(), frame_id: Some(frame_id), context: EvalContext::Watch }) {
        Ok(Reply::Evaluate(v)) => v.value,
        other => panic!("evaluate {expression}: {other:?}"),
    }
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

#[test]
fn awaiting_callers_are_listed_below_the_physical_frames() {
    let dll = built("AsyncChain");
    let source = repo_root().join("difftest/corpus/AsyncChain/Program.cs");
    let path = source.to_string_lossy().into_owned();
    let line = |name: &str| marker_line(&source, name);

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
            // Nothing here runs code in the program: the chain is a heap walk, and so are
            // the locals and the evaluations below.
            func_eval: engine::FuncEvalOverrides { mode: Some("never".into()), ..Default::default() },
        }))
        .expect("launch");
    let breakpoints = vec![LineBreakpoint { line: line("inner"), ..Default::default() }, LineBreakpoint { line: line("fanned"), ..Default::default() }];
    let Reply::Breakpoints(statuses) = engine.request(Request::SetBreakpoints { path: path.clone(), breakpoints }).unwrap() else { panic!() };
    assert!(statuses.iter().all(|s| s.verified), "{statuses:?}");
    engine.request(Request::ConfigurationDone).unwrap();

    let (reason, tid) = wait_stopped(&events, WAIT);
    assert_eq!(reason, StopReason::Breakpoint(vec![statuses[0].id]));
    let (frames, total) = stack(&engine, tid, 0, 0);
    for f in &frames {
        eprintln!("{:>3} {} line {}", f.id & 0xFFFFF, f.name, f.line);
    }
    assert_eq!(frames.len(), total);
    assert_eq!(frames[0].line, line("inner"));
    assert!(frames[0].name.contains("<Inner>"), "the top frame is Inner's MoveNext: {}", frames[0].name);

    // 1. The three awaiting callers, innermost first, below every physical frame, each on
    //    the await it is suspended on. Main's caller is the synthesized entry point blocked
    //    in `GetResult`, which is not a state machine, so the chain ends there.
    let first_logical = frames.iter().position(|f| f.name.starts_with("[Async] ")).expect("no [Async] frame");
    assert!(first_logical > 1, "the physical frames come first: {:?}", frames.iter().map(|f| &f.name).collect::<Vec<_>>());
    let logical: Vec<(&str, u32)> = frames[first_logical..].iter().map(|f| (f.name.as_str(), f.line)).collect();
    assert_eq!(
        logical,
        vec![
            ("[Async] AsyncChain.Program.Middle(int value)", line("middle_await")),
            ("[Async] AsyncChain.Program.Outer(int seed)", line("outer_await")),
            ("[Async] AsyncChain.Program.Main()", line("main_await")),
        ]
    );
    let middle = &frames[first_logical];
    let outer = &frames[first_logical + 1];
    let main = &frames[first_logical + 2];
    assert!(middle.source.as_deref().is_some_and(|s| s.ends_with("Program.cs")), "{:?}", middle.source);
    assert!(middle.column > 0 && middle.end_line >= middle.line);

    // 2. Paged: the bottom three of `totalFrames` are the same frames.
    let (page, paged_total) = stack(&engine, tid, total - 3, 3);
    assert_eq!(paged_total, total);
    assert_eq!(page.iter().map(|f| f.id).collect::<Vec<_>>(), vec![middle.id, outer.id, main.id]);

    // 3. Their locals are the state machines' fields: parameters and the locals hoisted
    //    across the await, by the names the source gives them.
    let vars = locals(&engine, middle.id);
    assert_eq!((var(&vars, "value").value.as_str(), var(&vars, "middleLocal").value.as_str()), ("40", "42"));
    let vars = locals(&engine, outer.id);
    assert_eq!((var(&vars, "seed").value.as_str(), var(&vars, "outerLocal").value.as_str()), ("4", "40"));
    assert_eq!(var(&locals(&engine, main.id), "label").value, "\"chain\"");
    assert_eq!(evaluate(&engine, middle.id, "middleLocal * 2 + value"), "124");
    assert_eq!(evaluate(&engine, outer.id, "outerLocal + seed"), "44");

    // 4. Not a live frame: nothing to step into from it, said in words.
    match engine.request(Request::StepInTargets { frame_id: middle.id }) {
        Err(Error::Message(m)) => assert!(m.contains("[Async] frame"), "{m}"),
        other => panic!("stepInTargets on an [Async] frame was not refused: {other:?}"),
    }

    // 5. Through a combinator: `Fanned`'s task is awaited by `Task.WhenAll`'s promise,
    //    itself a task, which Main awaits. The promise is no method of the user's and is
    //    not a frame; Main is, on the `WhenAll` line.
    engine.request(Request::Continue).unwrap();
    let (reason, tid) = wait_stopped(&events, WAIT);
    assert_eq!(reason, StopReason::Breakpoint(vec![statuses[1].id]));
    let (frames, _) = stack(&engine, tid, 0, 0);
    assert_eq!(frames[0].line, line("fanned"));
    let logical: Vec<(&str, u32)> = frames.iter().filter(|f| f.name.starts_with("[Async] ")).map(|f| (f.name.as_str(), f.line)).collect();
    assert_eq!(logical, vec![("[Async] AsyncChain.Program.Main()", line("fan_await"))]);
    assert_eq!(var(&locals(&engine, frames.last().unwrap().id), "total").value, "1930", "Main's hoisted local, set by the first await");

    // 6. The program runs on, unchanged by the walk: 45 * 42 + 40, and 100 + 200.
    engine.request(Request::SetBreakpoints { path, breakpoints: vec![] }).unwrap();
    let printed = printed_to_exit(&engine, &events);
    assert!(printed.contains("[asyncchain] chain total=1930 fanned=300"), "{printed}");
}

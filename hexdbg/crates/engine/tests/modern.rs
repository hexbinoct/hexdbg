//! Modern C# shapes the bug hunt of 2026-10-25 found mishandled (difftest/README.md "Modern
//! C#: a bug hunt"), on `corpus/Modern`: a breakpoint on a switch expression's statement,
//! local functions as step-in targets, a step out of an async method that was resumed
//! inside the completion of the method it awaited, and a step out of (and over a
//! `yield return` in) an async iterator.
//!
//! Needs `dotnet` and dbgshim; fails rather than skips without them.

mod common;

use std::sync::mpsc::Receiver;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use common::{built, marker_line, repo_root, wait_stopped};
use engine::{DebugEvent, Engine, FuncEvalOverrides, LaunchConfig, LineBreakpoint, Reply, Request, StepKind, StopReason};

const WAIT: Duration = Duration::from_secs(60);

/// One debuggee at a time (`gates.rs`, 2026-09-25).
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

struct Run {
    engine: Engine,
    events: Receiver<DebugEvent>,
    source: std::path::PathBuf,
    _one: MutexGuard<'static, ()>,
}

impl Run {
    fn launch(markers: &[&str]) -> (Run, u32) {
        let one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let dll = built("Modern");
        let source = repo_root().join("difftest/corpus/Modern/Program.cs");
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
                func_eval: FuncEvalOverrides { mode: Some("never".into()), timeout_ms: None },
            }))
            .expect("launch");
        let breakpoints = markers.iter().map(|m| LineBreakpoint { line: marker_line(&source, m), ..Default::default() }).collect();
        let Reply::Breakpoints(statuses) = engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints }).unwrap() else { panic!() };
        assert!(statuses.iter().all(|s| s.verified), "{statuses:?}");
        engine.request(Request::ConfigurationDone).unwrap();
        let (reason, thread_id) = wait_stopped(&events, WAIT);
        assert!(matches!(reason, StopReason::Breakpoint(_)), "{reason:?}");
        (Run { engine, events, source, _one: one }, thread_id)
    }

    fn line(&self, marker: &str) -> u32 {
        marker_line(&self.source, marker)
    }

    /// The top frame's name and line.
    fn top(&self, thread_id: u32) -> (String, u32, u32) {
        let Reply::StackTrace { frames, .. } = self.engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
        (frames[0].name.clone(), frames[0].line, frames[0].id)
    }

    fn step(&self, kind: StepKind, thread_id: u32) -> u32 {
        let from = self.top(thread_id);
        self.engine.request(Request::Step { kind, thread_id }).unwrap();
        let (reason, thread) = wait_stopped(&self.events, WAIT);
        let to = self.top(thread);
        eprintln!("step {kind:?}: {} line {} -> {} line {} ({reason:?})", from.0, from.1, to.0, to.1);
        assert_eq!(reason, StopReason::Step, "step {kind:?} from line {} landed in {} line {}", from.1, to.0, to.1);
        thread
    }

    /// Asserts the top frame is in `method` on the line of `marker`.
    fn at(&self, thread_id: u32, method: &str, marker: &str) {
        let (name, line, _) = self.top(thread_id);
        assert!(name.contains(method) && line == self.line(marker), "expected {method} at {marker} (line {}), got {name} line {line}", self.line(marker));
    }

    fn resume(&self, _thread_id: u32) -> u32 {
        self.engine.request(Request::Continue).unwrap();
        let (reason, thread) = wait_stopped(&self.events, WAIT);
        assert!(matches!(reason, StopReason::Breakpoint(_)), "{reason:?}");
        thread
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        let _ = self.engine.request(Request::Disconnect { terminate: true });
    }
}

/// `var result = o switch { ... };` over eight lines: a breakpoint on its first line stops
/// there, before any arm is tested. It used to bind to the first arm's point (the one ending
/// soonest), which this program never takes, so the program ran past it.
#[test]
fn a_breakpoint_on_a_switch_expression_statement_stops_on_it() {
    let (run, thread) = Run::launch(&["switch_statement", "compute_call"]);
    run.at(thread, "Classify", "switch_statement");
    // And the arm the value takes is the next stop of a step over.
    let thread = run.step(StepKind::Over, thread);
    run.at(thread, "Classify", "arm_when");
}

/// `return Twice(scaled) + Offset(n);`: both calls are local functions, the user's own
/// methods under generated names (`<Compute>g__Twice|4_0`). They are targets, by the names
/// they were written with, and a step into the second stops in it.
#[test]
fn local_functions_are_step_in_targets() {
    let (run, thread) = Run::launch(&["compute_return"]);
    let (_, _, frame_id) = run.top(thread);
    let Reply::StepInTargets(targets) = run.engine.request(Request::StepInTargets { frame_id }).unwrap() else { panic!() };
    let labels: Vec<String> = targets.iter().map(|t| t.label.clone()).collect();
    assert_eq!(labels, vec!["Program.Twice", "Program.Offset"]);
    run.engine.request(Request::StepInTarget { thread_id: thread, target_id: 1 }).unwrap();
    let (reason, thread) = wait_stopped(&run.events, WAIT);
    assert_eq!(reason, StopReason::Step);
    run.at(thread, "g__Offset", "local_offset");
}

/// `Middle` resumes after `await Inner()` inside `Inner`'s own completion (its `SetResult`
/// runs the continuation inline), so the frame below `Middle`'s `MoveNext` is `Inner`'s,
/// which has finished. A step out of `Middle` -- and a step over its closing brace, which is
/// one -- lands in `Outer`, its awaiting caller, at the await; it used to land in `Inner`'s
/// `}`. A step out of `Outer` the same way lands in `Main`.
#[test]
fn a_step_out_of_a_resumed_async_method_lands_in_its_awaiting_caller() {
    let (run, thread) = Run::launch(&["middle_after", "outer_after"]);
    run.at(thread, "Middle", "middle_after");
    let thread = run.step(StepKind::Out, thread);
    run.at(thread, "Outer", "outer_await");
    let thread = run.resume(thread);
    run.at(thread, "Outer", "outer_after");
    let thread = run.step(StepKind::Out, thread);
    run.at(thread, "Main", "outer_call");
    drop(run);

    let (run, thread) = Run::launch(&["middle_after"]);
    let thread = run.step(StepKind::Over, thread);
    run.at(thread, "Middle", "middle_end");
    let thread = run.step(StepKind::Over, thread);
    run.at(thread, "Outer", "outer_await");
}

/// `await Faulting()` in `Main`, unhandled: the task faulted on a pool thread and `Main`'s
/// await rethrew it through `ExceptionDispatchInfo`, so the stop is `ExceptionDispatchInfo
/// .Throw` under the awaiter under the `<Main>` stub, no user source anywhere on the stack.
/// Where it was thrown is in `exceptionInfo`'s stack trace, from the runtime's record of the
/// exception (nothing run, so under `never` too): `Fail` at its throw, `Faulting` at its
/// call, `Main` at its await. It used to be absent
/// in every mode but `always`.
#[test]
fn a_rethrown_exception_says_where_it_was_thrown() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let dll = built("Modern");
    let source = repo_root().join("difftest/corpus/Modern/Program.cs");
    let (engine, events) = Engine::start().expect("engine (needs dbgshim)");
    engine
        .request(Request::Launch(LaunchConfig {
            program: dll.clone(),
            args: vec!["rethrown".into()],
            cwd: Some(dll.parent().unwrap().to_path_buf()),
            env: vec![],
            stop_at_entry: false,
            just_my_code: true,
            step_filtering: true,
            func_eval: FuncEvalOverrides { mode: Some("never".into()), timeout_ms: None },
        }))
        .expect("launch");
    engine.request(Request::ConfigurationDone).unwrap();
    let (reason, thread_id) = wait_stopped(&events, WAIT);
    assert!(matches!(reason, StopReason::Exception { .. }), "{reason:?}");
    let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 20 }).unwrap() else { panic!() };
    assert!(frames.iter().all(|f| f.line == 0 || f.name.starts_with("[Async]")), "no user frame with a line: {:?}", frames.iter().map(|f| (&f.name, f.line)).collect::<Vec<_>>());
    let Reply::ExceptionInfo(info) = engine.request(Request::ExceptionInfo { thread_id }).unwrap() else { panic!() };
    let trace = info.details.stack_trace.expect("a stack trace from the runtime's record");
    eprintln!("{trace}");
    let lines: Vec<&str> = trace.lines().collect();
    let at = |method: &str, marker: &str| {
        let wanted = format!("Program.cs:line {}", marker_line(&source, marker));
        lines.iter().position(|l| l.contains(method) && l.ends_with(&wanted)).unwrap_or_else(|| panic!("no `{method}` at {marker} ({wanted}) in\n{trace}"))
    };
    let (fail, faulting, main) = (at("Modern.Program.Fail(string message)", "fail_throw"), at("Modern.Program.Faulting()", "faulting_call"), at("Modern.Program.Main(string[] args)", "await_faulting"));
    assert!(fail < faulting && faulting < main, "{trace}");
    // The property's text, which this follows, marks a rethrow's boundary except after an
    // async method's frame -- and here every boundary is an await's.
    assert!(!trace.contains("--- End of stack trace"), "{trace}");
    assert!(!trace.contains("ExceptionDispatchInfo") && !trace.contains("MoveNext"), "hidden frames left out, state machines named for their methods: {trace}");
    let _ = engine.request(Request::Disconnect { terminate: true });
}

/// An async iterator hands each value over at its `yield return`, not at its end: a step
/// out of `Produce` after it resumed from `Task.Delay` lands in the `await foreach`
/// consuming it, and so does a step over the `yield return`. Both used to run on to the
/// next iteration's breakpoint (the step out) or the next `await` inside `Produce`.
#[test]
fn a_step_out_of_an_async_iterator_lands_in_its_consumer() {
    let (run, thread) = Run::launch(&["produce_value"]);
    let thread = run.step(StepKind::Out, thread);
    run.at(thread, "Main", "consume_foreach");
    let thread = run.resume(thread);
    run.at(thread, "Produce", "produce_value");
    let thread = run.step(StepKind::Over, thread);
    run.at(thread, "Produce", "produce_yield");
    let thread = run.step(StepKind::Over, thread);
    run.at(thread, "Main", "consume_foreach");
}

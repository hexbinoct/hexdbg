//! DAP `stepInTargets` and `stepIn` with a `targetId` (2026-10-24): the calls left in the
//! statement a frame stands on, and a step in that stops only in the one chosen -- through
//! the calls before it, and at the next statement when the statement never makes it. On
//! `corpus/FuncEval`'s `StepTargets`, which runs when the launch sets `FUNCEVAL_STEPTARGETS=1`.

mod common;

use std::sync::mpsc::Receiver;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use common::{built, marker_line, repo_root, wait_stopped};
use engine::{DebugEvent, Engine, EvalContext, FuncEvalOverrides, LaunchConfig, LineBreakpoint, Reply, Request, StopReason};

/// One debuggee at a time (`gates.rs`, 2026-09-25).
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

struct Run {
    engine: Engine,
    events: Receiver<DebugEvent>,
    source: String,
    _one: MutexGuard<'static, ()>,
}

impl Run {
    fn launch(markers: &[&str]) -> (Run, u32) {
        let one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let dll = built("FuncEval");
        let source = repo_root().join("difftest/corpus/FuncEval/Program.cs");
        let (engine, events) = Engine::start().expect("engine (needs dbgshim)");
        engine
            .request(Request::Launch(LaunchConfig {
                program: dll.clone(),
                args: vec![],
                cwd: Some(dll.parent().unwrap().to_path_buf()),
                env: vec![("FUNCEVAL_STEPTARGETS".into(), "1".into())],
                stop_at_entry: false,
                just_my_code: true,
                step_filtering: true,
                func_eval: FuncEvalOverrides { mode: Some("never".into()), timeout_ms: None },
            }))
            .expect("launch");
        let breakpoints = markers.iter().map(|m| LineBreakpoint { line: marker_line(&source, m), ..Default::default() }).collect();
        engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints }).unwrap();
        engine.request(Request::ConfigurationDone).unwrap();
        let (_, thread_id) = wait_stopped(&events, Duration::from_secs(60));
        (Run { engine, events, source: source.to_string_lossy().into_owned(), _one: one }, thread_id)
    }

    fn top(&self, thread_id: u32) -> (u32, u32) {
        let Reply::StackTrace { frames, .. } = self.engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
        (frames[0].id, frames[0].line)
    }

    /// The top frame's method name; a step in lands on the method's `{` (a Debug build
    /// gives it a sequence point), as a plain step in does.
    fn method(&self, thread_id: u32) -> String {
        let Reply::StackTrace { frames, .. } = self.engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
        frames[0].name.clone()
    }

    fn line_of(&self, marker: &str) -> u32 {
        marker_line(std::path::Path::new(&self.source), marker)
    }

    fn labels(&self, thread_id: u32) -> Vec<String> {
        let (frame_id, _) = self.top(thread_id);
        let Reply::StepInTargets(targets) = self.engine.request(Request::StepInTargets { frame_id }).unwrap() else { panic!() };
        targets.into_iter().map(|t| t.label).collect()
    }

    fn step_into(&self, thread_id: u32, target_id: u32) -> u32 {
        self.engine.request(Request::StepInTarget { thread_id, target_id }).unwrap();
        let (reason, thread) = wait_stopped(&self.events, Duration::from_secs(60));
        assert!(matches!(reason, StopReason::Step), "{reason:?}");
        thread
    }

    fn eval(&self, thread_id: u32, expression: &str) -> String {
        let (frame_id, _) = self.top(thread_id);
        match self.engine.request(Request::Evaluate { expression: expression.into(), frame_id: Some(frame_id), context: EvalContext::Watch }) {
            Ok(Reply::Evaluate(v)) => v.value,
            other => panic!("{expression}: {other:?}"),
        }
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        let _ = self.engine.request(Request::Disconnect { terminate: true });
    }
}

/// `Outer(Inner(1), Inner(2))`: three targets in the order they run; the second `Inner` is
/// reached past the first; `Outer` past both, with the arguments they returned.
#[test]
fn a_step_into_a_target_stops_only_in_it() {
    let (run, thread) = Run::launch(&["targets"]);
    assert_eq!(run.labels(thread), vec!["StepTargets.Inner", "StepTargets.Inner", "StepTargets.Outer"]);
    let thread = run.step_into(thread, 1);
    assert!(run.method(thread).contains("StepTargets.Inner"), "{}", run.method(thread));
    assert_eq!(run.eval(thread, "n"), "2");
    drop(run);

    let (run, thread) = Run::launch(&["targets"]);
    let thread = run.step_into(thread, 2);
    assert!(run.method(thread).contains("StepTargets.Outer"), "{}", run.method(thread));
    assert_eq!((run.eval(thread, "a"), run.eval(thread, "b")), ("2".to_string(), "3".to_string()));
}

/// `Result > 100 ? Never(Result) : Result` with `Result` 6: `Never` is listed (it is in the
/// statement) and never called, so the step stops where the next statement starts, as a
/// plain step in would.
#[test]
fn a_target_never_called_stops_at_the_next_statement() {
    let (run, thread) = Run::launch(&["targets_cond"]);
    assert_eq!(run.labels(thread), vec!["StepTargets.Never"]);
    let thread = run.step_into(thread, 0);
    assert_eq!(run.top(thread).1, run.line_of("targets_after"));
}

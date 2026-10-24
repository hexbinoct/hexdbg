//! The gates on a breakpoint's stop, live: a hit condition counting only the hits its
//! condition passed, a replacement resetting the count, a logpoint writing instead of
//! stopping with every `{expression}` rendered or refused in place, a hit condition that
//! cannot be read reported on the breakpoint and stopping anyway, and
//! `breakpointLocations` answering where a line binds. The debuggee is
//! `difftest/corpus/Views`, whose `wrapped.Enqueue(i)` runs four times with `i` 1 to 4.

mod common;

use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use common::{built, line_containing, repo_root, wait_exit, wait_stopped};
use engine::{EvalContext, DebugEvent, Engine, LaunchConfig, LineBreakpoint, Reply, Request, StopReason};

/// One debuggee at a time. Every other live test file holds one test, so three engines
/// launched at once from one test process was new ground, and it crashed the process
/// outright (no panic, no verdict; 2026-09-25, macOS arm64) and left a debuggee behind.
/// Run one after another they pass; that is a fact about several ICorDebug instances in
/// one process, not about the gates, and it is not re-derived here.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct Views {
    engine: Engine,
    events: std::sync::mpsc::Receiver<DebugEvent>,
    path: String,
    enqueue: u32,
}

impl Views {
    fn launch() -> Self {
        let dll = built("Views");
        let source = repo_root().join("difftest/corpus/Views/Program.cs");
        let enqueue = line_containing(&source, "wrapped.Enqueue(i);");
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
        Self { engine, events, path: source.to_string_lossy().into_owned(), enqueue }
    }

    fn set(&self, breakpoints: Vec<LineBreakpoint>) -> Vec<engine::BreakpointStatus> {
        match self.engine.request(Request::SetBreakpoints { path: self.path.clone(), breakpoints }).unwrap() {
            Reply::Breakpoints(s) => s,
            other => panic!("{other:?}"),
        }
    }

    /// The value of `i` in the top frame at a stop.
    fn i(&self, thread_id: u32) -> String {
        let Reply::StackTrace { frames, .. } = self.engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
        assert_eq!(frames[0].line, self.enqueue, "stopped on the loop body");
        let Reply::Evaluate(v) = self.engine.request(Request::Evaluate { expression: "i".into(), frame_id: Some(frames[0].id), context: EvalContext::Watch }).unwrap() else { panic!() };
        v.value
    }

    fn locations(&self, line: u32, end_line: Option<u32>) -> Vec<(u32, u32)> {
        match self.engine.request(Request::BreakpointLocations { path: self.path.clone(), line, end_line }).unwrap() {
            Reply::BreakpointLocations(l) => l.iter().map(|l| (l.line, l.column)).collect(),
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn a_hit_condition_counts_the_hits_a_condition_passed_and_a_replacement_starts_again() {
    let _one = serial();
    let views = Views::launch();
    let source = repo_root().join("difftest/corpus/Views/Program.cs");

    // Before the module loads, resolved from the program's PDB: the loop body binds to
    // itself; the comment above `var wrapped` moves down to that declaration; a range
    // over the loop answers the `for` initialiser, its condition and its increment (the
    // inline positions on the header's line, 2026-10-24), the body's `{` (Roslyn gives a
    // block's brace a point of its own) and the body; a range past the end of the file,
    // nothing.
    let declaration = line_containing(&source, "var wrapped = new Queue<int>();");
    let header = line_containing(&source, "for (var i = 1; i <= 4; i++)");
    assert_eq!(views.locations(views.enqueue, None), vec![(views.enqueue, 13)]);
    assert_eq!(views.locations(declaration - 2, None), vec![(declaration, 9)]);
    assert_eq!(views.locations(header, Some(views.enqueue)), vec![(header, 14), (header, 25), (header, 33), (header + 1, 9), (views.enqueue, 13)]);
    assert_eq!(views.locations(100_000, Some(100_100)), vec![]);

    // Every second hit: iterations 2 and 4.
    let statuses = views.set(vec![LineBreakpoint { line: views.enqueue, hit_condition: Some("% 2".into()), ..Default::default() }]);
    assert!(statuses[0].verified && statuses[0].message.is_none(), "{statuses:?}");
    let id = statuses[0].id;
    views.engine.request(Request::ConfigurationDone).unwrap();
    let (reason, thread_id) = wait_stopped(&views.events, Duration::from_secs(60));
    assert_eq!(reason, StopReason::Breakpoint(vec![id]));
    assert_eq!(views.i(thread_id), "2");

    // Replaced while stopped: the count starts again, and only a hit the condition
    // passes counts, so the second hit of `i > 1` from here is iteration 4, not 3.
    let statuses = views.set(vec![LineBreakpoint { line: views.enqueue, condition: Some("i > 1".into()), hit_condition: Some("2".into()), ..Default::default() }]);
    let id = statuses[0].id;
    views.engine.request(Request::Continue).unwrap();
    let (reason, thread_id) = wait_stopped(&views.events, Duration::from_secs(60));
    assert_eq!(reason, StopReason::Breakpoint(vec![id]));
    assert_eq!(views.i(thread_id), "4");

    views.engine.request(Request::Continue).unwrap();
    let (code, _) = wait_exit(&views.events, Duration::from_secs(60));
    assert_eq!(code, 0);
}

#[test]
fn a_logpoint_writes_instead_of_stopping() {
    let _one = serial();
    let views = Views::launch();
    let message = "enqueue {i} doubled {i * 2} {nope} {{braces}}";
    let statuses = views.set(vec![LineBreakpoint { line: views.enqueue, log_message: Some(message.into()), ..Default::default() }]);
    assert!(statuses[0].verified, "{statuses:?}");
    views.engine.request(Request::ConfigurationDone).unwrap();

    // Four hits, no stop, the program's exit code untouched.
    let (code, seen) = wait_exit(&views.events, Duration::from_secs(60));
    assert_eq!(code, 0);
    let logs: Vec<(String, Option<String>, Option<u32>)> = seen
        .into_iter()
        .filter_map(|e| match e {
            DebugEvent::Log { text, source, line } => Some((text, source, line)),
            _ => None,
        })
        .collect();
    assert_eq!(logs.len(), 4, "{logs:?}");
    for (n, (text, source, line)) in logs.iter().enumerate() {
        let i = n + 1;
        // The refusal stands in for what could not be evaluated, in braces, and the
        // line is still written; `{{` and `}}` are braces.
        let expected_start = format!("enqueue {i} doubled {} {{", i * 2);
        assert!(text.starts_with(&expected_start), "log {i}: {text:?}");
        assert!(text.contains("'nope'") && text.ends_with("} {braces}\n"), "log {i}: {text:?}");
        assert!(source.as_deref().is_some_and(|s| s.ends_with("Program.cs")), "{source:?}");
        assert_eq!(*line, Some(views.enqueue));
    }
}

#[test]
fn a_hit_condition_that_cannot_be_read_is_said_on_the_breakpoint_and_stops() {
    let _one = serial();
    let views = Views::launch();
    let statuses = views.set(vec![LineBreakpoint { line: views.enqueue, hit_condition: Some("i == 3".into()), ..Default::default() }]);
    // Bound, and the message says what was wrong with the hit condition.
    assert!(statuses[0].verified, "{statuses:?}");
    let message = statuses[0].message.clone().expect("a message about the hit condition");
    assert!(message.contains("'i == 3'") && message.contains("not a hit condition"), "{message}");
    let id = statuses[0].id;
    views.engine.request(Request::ConfigurationDone).unwrap();

    // The first hit stops, as a breakpoint whose condition failed does, with the message
    // repeated on a `breakpoint` event ahead of the stop.
    let mut said = None;
    let (reason, thread_id) = loop {
        match views.events.recv_timeout(Duration::from_secs(60)).expect("engine event") {
            DebugEvent::Breakpoint(status) if status.id == id => said = status.message,
            DebugEvent::Stopped { reason, thread_id } => break (reason, thread_id),
            DebugEvent::Exited { code } => panic!("exited with {code} before stopping"),
            _ => {}
        }
    };
    assert_eq!(reason, StopReason::Breakpoint(vec![id]));
    assert_eq!(views.i(thread_id), "1");
    assert_eq!(said.as_deref(), Some(message.as_str()));
    views.engine.request(Request::Disconnect { terminate: true }).unwrap();
}

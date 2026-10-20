//! Func-eval's second slice, step 3 (`EVALUATOR.md` section 8 question 10): escalation.
//! When the interpreter refuses at a call it cannot make -- a lock, a placeholder with a
//! managed pointer, an argument the interpreter built, a field read through an unmanaged
//! pointer -- the debugger makes the *nearest enclosing* interpreted call whose receiver and
//! arguments are all the program's own values, and the replay answers that call whole.
//!
//! On `corpus/FuncEval`'s `Escalation`, `Cache` and `Cached` (appended for this step):
//! `holder.Field` is 3 at the stop.

mod common;

use std::sync::mpsc::Receiver;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use common::{built, marker_line, repo_root, wait_stopped};
use engine::{DebugEvent, Engine, Error, EvalContext, FuncEvalOverrides, LaunchConfig, LineBreakpoint, Reply, Request, Variable};

/// One debuggee at a time (`gates.rs`, 2026-09-25).
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

struct Stop {
    engine: Engine,
    _events: Receiver<DebugEvent>,
    frame_id: u32,
    _one: MutexGuard<'static, ()>,
}

impl Stop {
    fn at(mode: &str) -> Stop {
        Stop::in_project("FuncEval", "funceval", mode)
    }

    fn in_project(project: &str, marker: &str, mode: &str) -> Stop {
        let one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let dll = built(project);
        let source = repo_root().join("difftest/corpus").join(project).join("Program.cs");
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
                func_eval: FuncEvalOverrides { mode: Some(mode.into()), timeout_ms: None },
            }))
            .expect("launch");
        let line = marker_line(&source, marker);
        let breakpoint = LineBreakpoint { line, ..Default::default() };
        engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![breakpoint] }).unwrap();
        engine.request(Request::ConfigurationDone).unwrap();
        let (_, thread_id) = wait_stopped(&events, Duration::from_secs(60));
        let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
        Stop { engine, _events: events, frame_id: frames[0].id, _one: one }
    }

    fn eval(&self, expression: &str, context: EvalContext) -> Result<Variable, Error> {
        match self.engine.request(Request::Evaluate { expression: expression.into(), frame_id: Some(self.frame_id), context }) {
            Ok(Reply::Evaluate(v)) => Ok(v),
            Ok(other) => panic!("unexpected reply {other:?}"),
            Err(e) => Err(e),
        }
    }

    fn answer(&self, expression: &str, context: EvalContext) -> String {
        match self.eval(expression, context) {
            Ok(v) => {
                assert!(!v.lazy, "{expression} was offered, not answered: {}", v.value);
                v.value
            }
            Err(e) => panic!("{expression}: {e}"),
        }
    }

    fn refusal(&self, expression: &str, context: EvalContext) -> String {
        match self.eval(expression, context) {
            Ok(v) => panic!("{expression} answered {:?} (lazy {})", v.value, v.lazy),
            Err(e) => e.to_string(),
        }
    }

    fn offer(&self, expression: &str) -> Variable {
        let v = self.eval(expression, EvalContext::Watch).unwrap_or_else(|e| panic!("{expression}: {e}"));
        assert!(v.lazy && v.reference != 0, "{expression} was not offered: {v:?}");
        v
    }

    fn expand(&self, reference: u32) -> Vec<Variable> {
        match self.engine.request(Request::Variables { reference, start: 0, count: None }).unwrap() {
            Reply::Variables(v) => v,
            other => panic!("unexpected reply {other:?}"),
        }
    }
}

impl Drop for Stop {
    fn drop(&mut self) {
        let _ = self.engine.request(Request::Disconnect { terminate: true });
    }
}

const LOCK_WALL: &str = "'System.Threading.Monitor.TryEnter_FastPath' has no IL body to interpret, and running it would be a func-eval";

/// `always`: a lock the interpreter will not take alone is escalated to the nearest call
/// that encloses it and takes only program values, made whole in the program. `Outer`
/// answers 40 with only `Locked` made (the offer below shows which), and `ViaBuilt` passes
/// over `Through`, whose argument is a `Box` only the interpreter made.
#[test]
fn always_makes_the_nearest_enclosing_call_the_program_can_take() {
    let s = Stop::at("always");
    assert_eq!(s.answer("FuncEval.Escalation.Locked(holder)", EvalContext::Watch), "4");
    assert_eq!(s.answer("FuncEval.Escalation.Outer(holder)", EvalContext::Hover), "40");
    assert_eq!(s.answer("FuncEval.Escalation.ViaBuilt(holder)", EvalContext::Watch), "3");
    // The session is whole, and the lock was released by the program's own code.
    assert_eq!(s.answer("FuncEval.Escalation.Locked(holder) + local", EvalContext::Watch), "5");
}

/// `onRequest`: the offer names the call escalation would make -- `Locked`, not `Outer`
/// (nearest, not outermost); `ViaBuilt`, not `Through` (an ineligible frame passed over)
/// -- and the expansion makes it.
#[test]
fn on_request_offers_the_escalated_call_by_name() {
    let s = Stop::at("onRequest");
    let offered = s.offer("FuncEval.Escalation.Outer(holder)");
    assert_eq!(offered.value, "<not evaluated: this needs a call to 'FuncEval.Escalation.Locked' run in the program; expand to run it>");
    assert_eq!(s.expand(offered.reference)[0].value, "40");
    let offered = s.offer("FuncEval.Escalation.ViaBuilt(holder)");
    assert_eq!(offered.value, "<not evaluated: this needs a call to 'FuncEval.Escalation.ViaBuilt' run in the program; expand to run it>");
    assert_eq!(s.answer("FuncEval.Escalation.ViaBuilt(holder)", EvalContext::Repl), "3");
}

/// No enclosing call can be made: `Apply` takes a lambda the expression wrote. The refusal
/// is the wall's own sentence, then why the call it was reached from was not made in its
/// place. Under `never` it is the wall's sentence alone, word for word as before step 3.
#[test]
fn a_call_that_cannot_be_made_is_refused_by_name_and_never_is_unchanged() {
    let s = Stop::at("always");
    let err = s.refusal("FuncEval.Escalation.Apply(holder, h => h.Field)", EvalContext::Watch);
    assert!(err.contains("'System.Threading.Monitor.TryEnter_FastPath' takes or releases a lock"), "{err}");
    assert!(
        err.ends_with("; and 'FuncEval.Escalation.Apply', the call it was reached from, cannot be made in the program in its place: its argument 2 is a lambda written in the expression, which has no delegate in the program"),
        "{err}"
    );
    drop(s);

    let s = Stop::at("never");
    assert_eq!(s.refusal("FuncEval.Escalation.Locked(holder)", EvalContext::Repl), format!("'FuncEval.Escalation.Locked(holder)' is not evaluated: {LOCK_WALL}"));
}

/// A call the interpreter has *proved* writes to the program -- it reached the store -- is
/// refused by name under `always` and `onRequest` alike: whether one may be made is the
/// user's question (netcoredbg#238), not yet answered. The program is not changed. A getter
/// that writes (`Cache.Text`, the shape of `Exception.Data`) is the same, and a getter that
/// stops at a lock (`Cache.Guarded`) is answered by making it.
#[test]
fn a_call_that_writes_to_the_program_is_refused_by_name() {
    for mode in ["always", "onRequest"] {
        let s = Stop::at(mode);
        let err = s.refusal("FuncEval.Escalation.Bump(holder)", EvalContext::Repl);
        assert!(
            err.ends_with("'FuncEval.Escalation.Bump' writes to the program (a store to 'FuncEval.Holder.Field'), so it is not run in the program in the evaluation's place: whether a call that writes to the program may be made is not decided"),
            "{mode}: {err}"
        );
        assert_eq!(s.answer("holder.Field", EvalContext::Watch), "3", "{mode}: the program was written");
    }

    let s = Stop::at("always");
    let err = s.refusal("FuncEval.Cached.Instance.Text", EvalContext::Watch);
    assert!(err.contains("'FuncEval.Cache.get_Text' writes to the program (a store to 'FuncEval.Cache._text')"), "{err}");
    assert_eq!(s.answer("FuncEval.Cached.Instance.Guarded", EvalContext::Watch), "7");
    // As rows of the object: the property that writes is listed and refused, the one
    // behind the lock answered, and the cache field still empty.
    let instance = s.eval("FuncEval.Cached.Instance", EvalContext::Watch).unwrap();
    let rows = s.expand(instance.reference);
    let row = |name: &str| rows.iter().find(|v| v.name == name).unwrap_or_else(|| panic!("no row {name}: {rows:?}")).value.clone();
    assert!(row("Text").contains("writes to the program"), "{}", row("Text"));
    assert_eq!(row("Guarded"), "7");
    assert_eq!(row("_text"), "null");
}

/// `Task.Result` on a task nothing will complete: interpreted, the wait announces itself
/// (`Debugger.NotifyOfCrossThreadDependency`) and is refused there, in Visual Studio's
/// words, with nothing run in the program.
#[test]
fn a_wait_on_another_thread_is_refused_where_it_is_announced() {
    let s = Stop::at("always");
    let started = std::time::Instant::now();
    let err = s.refusal("FuncEval.Cached.Never.Result", EvalContext::Watch);
    let took = started.elapsed();
    eprintln!("[measured] FuncEval.Cached.Never.Result refused in {took:?}: {err}");
    assert!(err.contains("the function evaluation requires all threads to run"), "{err}");
    assert!(took < Duration::from_secs(3), "{took:?}");
    assert_eq!(s.answer("local", EvalContext::Watch), "1");
}

/// `onRequest`, a listing: every row whose getter needs a call is offered by name, not only
/// the first -- one call is recorded a round, and the rows after it name theirs anyway, as a
/// leaf call's rows do. Expanding a row makes its calls.
#[test]
fn on_request_offers_every_row_of_a_listing_that_needs_a_call() {
    let s = Stop::in_project("Graphs", "caught", "onRequest");
    let error = s.eval("error", EvalContext::Watch).unwrap();
    let rows = s.expand(error.reference);
    let row = |name: &str| rows.iter().find(|v| v.name == name).unwrap_or_else(|| panic!("no row {name}: {rows:?}")).clone();
    for name in ["TargetSite", "StackTrace", "SerializationStackTraceString"] {
        let r = row(name);
        assert!(r.lazy && r.value.starts_with("<not evaluated: this needs a call to '"), "{name}: {}", r.value);
    }
    let trace = s.expand(row("StackTrace").reference);
    assert!(trace[0].value.contains("at Graphs.Program.Boom(Int32 id) in "), "{:?}", trace[0].value);
}

/// The exception getters the always arm met (`corpus/Graphs`, a caught exception):
/// `StackTrace` stops inside `new StackTrace(this, true)` at `Unsafe.AsPointer`, and the
/// constructor -- its arguments the program's exception and a bool -- is made whole in the
/// program (`NewParameterizedObject`); the frames' text is built by `StackTrace.ToString`,
/// made too, and the getter's own concatenation interpreted. `String.FastAllocateString` is
/// refused at the leaf so that the call that fills the string is made, not an empty one.
/// `Source` reaches `TargetSite`, which caches into `_exceptionMethod`: the interpreter
/// reaches that store after the call it could not make, and refuses the getter by name.
#[test]
fn the_exception_getters_are_answered_or_refused_for_writing() {
    let s = Stop::in_project("Graphs", "caught", "always");
    let trace = s.answer("error.StackTrace", EvalContext::Watch);
    assert!(trace.contains("at Graphs.Program.Boom(Int32 id) in ") && trace.contains("at Graphs.Program.Main() in "), "{trace}");
    assert_eq!(s.answer("error.SerializationStackTraceString", EvalContext::Watch), trace);
    let err = s.refusal("error.Source", EvalContext::Watch);
    assert!(
        err.ends_with("'System.Exception.get_TargetSite' writes to the program (a store to 'System.Exception._exceptionMethod'), so it is not run in the program in the evaluation's place: whether a call that writes to the program may be made is not decided"),
        "{err}"
    );
    let err = s.refusal("error.Data", EvalContext::Watch);
    assert!(err.contains("'System.Exception.get_Data' writes to the program (a store to 'System.Exception._data')"), "{err}");
    // Nothing was cached into the exception.
    assert_eq!(s.answer("error._exceptionMethod", EvalContext::Watch), "null");
    assert_eq!(s.answer("error._data", EvalContext::Watch), "null");
}

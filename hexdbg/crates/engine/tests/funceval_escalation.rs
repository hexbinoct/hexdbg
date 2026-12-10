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

/// `always`: a lock the interpreter will not take alone is escalated to a call that
/// encloses it and takes only program values, made whole in the program -- the outermost
/// one under the outermost-escalation prototype (variant "all"): `Outer` answers 40 made
/// whole itself (the offer below shows which), and `ViaBuilt` passes over `Through`, whose
/// argument is a `Box` only the interpreter made.
#[test]
fn always_makes_the_nearest_enclosing_call_the_program_can_take() {
    let s = Stop::at("always");
    assert_eq!(s.answer("FuncEval.Escalation.Locked(holder)", EvalContext::Watch), "4");
    assert_eq!(s.answer("FuncEval.Escalation.Outer(holder)", EvalContext::Hover), "40");
    assert_eq!(s.answer("FuncEval.Escalation.ViaBuilt(holder)", EvalContext::Watch), "3");
    // The session is whole, and the lock was released by the program's own code.
    assert_eq!(s.answer("FuncEval.Escalation.Locked(holder) + local", EvalContext::Watch), "5");
}

/// `onRequest`: the offer names the call escalation would make -- `Outer`, not `Locked`
/// (outermost eligible, not nearest: the outermost-escalation prototype, variant "all");
/// `ViaBuilt`, not `Through` (an ineligible frame passed over) -- and the expansion makes it.
#[test]
fn on_request_offers_the_escalated_call_by_name() {
    let s = Stop::at("onRequest");
    let offered = s.offer("FuncEval.Escalation.Outer(holder)");
    assert_eq!(offered.value, "<not evaluated: this needs a call to 'FuncEval.Escalation.Outer' run in the program; expand to run it>");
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

/// A call the interpreter has *proved* writes to the program -- it reached the store -- follows
/// the setting (decided by the user 2026-10-20, netcoredbg#238's class): `always` makes it,
/// even for an implicit read, and the program is left as the call leaves it; `onRequest`
/// offers it by name, saying it writes, and the expansion (or a `repl` evaluate) makes it;
/// `never` makes none, and refuses with the interpreter's own store sentence, word for word as
/// before step 3. The program answers after every made call.
#[test]
fn a_call_that_writes_to_the_program_follows_the_setting() {
    let s = Stop::at("always");
    assert_eq!(s.answer("FuncEval.Escalation.Bump(holder)", EvalContext::Watch), "4");
    assert_eq!(s.answer("holder.Field", EvalContext::Watch), "4", "the write the call made");
    assert_eq!(s.answer("FuncEval.Cached.Instance.Text", EvalContext::Hover), "\"7\"");
    assert_eq!(s.answer("FuncEval.Cached.Instance._text", EvalContext::Watch), "\"7\"", "cached, as the program's own read caches");
    assert_eq!(s.answer("local", EvalContext::Watch), "1", "the program is alive");
    // As rows of the object, in a fresh program: the property that writes is made in the
    // listing (an implicit read), the one behind the lock too, and the cache is then filled.
    drop(s);
    let s = Stop::at("always");
    let instance = s.eval("FuncEval.Cached.Instance", EvalContext::Watch).unwrap();
    let rows = s.expand(instance.reference);
    let row = |name: &str| rows.iter().find(|v| v.name == name).unwrap_or_else(|| panic!("no row {name}: {rows:?}")).value.clone();
    assert_eq!(row("Text"), "\"7\"");
    assert_eq!(row("Guarded"), "7");
    assert_eq!(s.answer("FuncEval.Cached.Instance._text", EvalContext::Watch), "\"7\"");
    drop(s);

    let s = Stop::at("onRequest");
    let offered = s.offer("FuncEval.Escalation.Bump(holder)");
    assert_eq!(
        offered.value,
        "<not evaluated: this needs a call to 'FuncEval.Escalation.Bump' (which writes to the program: a store to 'FuncEval.Holder.Field') run in the program; expand to run it>"
    );
    assert_eq!(s.answer("holder.Field", EvalContext::Watch), "3", "an offer writes nothing");
    assert_eq!(s.expand(offered.reference)[0].value, "4", "the expansion is the request");
    assert_eq!(s.answer("holder.Field", EvalContext::Watch), "4");
    assert_eq!(s.answer("FuncEval.Escalation.Bump(holder)", EvalContext::Repl), "5", "a repl evaluate is a request");
    assert_eq!(s.answer("local", EvalContext::Watch), "1", "the program is alive");
    drop(s);

    let s = Stop::at("never");
    assert_eq!(
        s.refusal("FuncEval.Escalation.Bump(holder)", EvalContext::Repl),
        "'FuncEval.Escalation.Bump(holder)' is not evaluated: an evaluation does not write to the debuggee; the interpreter reached a field store"
    );
    assert_eq!(s.answer("holder.Field", EvalContext::Watch), "3", "never: the program unchanged");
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
/// `Source` reaches `TargetSite`, which caches into `_exceptionMethod`, and `Data` creates
/// `_data`: calls that write, made under `always` (decided 2026-10-20), and the exception is
/// left as the oracles' calls leave it -- the two fields filled. The program answers after.
#[test]
fn the_exception_getters_are_answered_and_the_writing_ones_made() {
    let s = Stop::in_project("Graphs", "caught", "always");
    let trace = s.answer("error.StackTrace", EvalContext::Watch);
    assert!(trace.contains("at Graphs.Program.Boom(Int32 id) in ") && trace.contains("at Graphs.Program.Main() in "), "{trace}");
    assert_eq!(s.answer("error.SerializationStackTraceString", EvalContext::Watch), trace);
    assert_eq!(s.answer("error._exceptionMethod", EvalContext::Watch), "null", "nothing written yet");
    assert_eq!(s.answer("error._data", EvalContext::Watch), "null");
    assert_eq!(s.answer("error.Source", EvalContext::Watch), "\"Graphs\"");
    let target = s.answer("error.TargetSite", EvalContext::Watch);
    assert!(target.contains("Boom"), "{target}");
    let data = s.eval("error.Data", EvalContext::Watch).unwrap();
    assert_eq!((data.value.as_str(), data.type_name.as_str(), data.lazy), ("Count = 0", "System.Collections.ListDictionaryInternal", false), "{data:?}");
    // What the calls left in the program: the oracles' state after the same reads.
    assert_ne!(s.answer("error._exceptionMethod", EvalContext::Watch), "null");
    assert_ne!(s.answer("error._data", EvalContext::Watch), "null");
    assert_eq!(s.answer("error.Message", EvalContext::Watch), s.answer("error._message", EvalContext::Watch), "the program is alive");
}

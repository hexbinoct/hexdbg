//! Func-eval's second slice, steps 1 and 2 (`EVALUATOR.md` section 8 question 10): a call
//! the interpreter cannot make -- a JIT placeholder, a method with no IL body -- made in the
//! debuggee and replayed into the evaluation. The n-th such call is recorded, made as a
//! func-eval, kept in a per-request memo by ordinal, and the evaluation run again; the
//! replay's n-th call is answered from the memo, and refused if it is not the same call.
//!
//! The setting governs it as it governs the first slice: `never` is the engine before it,
//! word for word; `onRequest` offers a value that needs a call as a lazy node and runs it
//! when the node is expanded or the Debug Console asks; `always` runs it. A breakpoint
//! condition never makes one.

mod common;

use std::sync::mpsc::Receiver;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use common::{built, marker_line, repo_root, wait_stopped};
use engine::{DebugEvent, Engine, Error, EvalContext, FuncEvalOverrides, LaunchConfig, LineBreakpoint, Reply, Request, StopReason, Variable};

/// One debuggee at a time (`gates.rs`, 2026-09-25).
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct Stop {
    engine: Engine,
    events: Receiver<DebugEvent>,
    frame_id: u32,
    _one: MutexGuard<'static, ()>,
}

impl Stop {
    fn at(project: &str, marker: &str, mode: &str) -> Stop {
        Stop::with(project, marker, mode, None)
    }

    fn with(project: &str, marker: &str, mode: &str, condition: Option<&str>) -> Stop {
        let one = serial();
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
        let breakpoint = LineBreakpoint { line, condition: condition.map(str::to_string), ..Default::default() };
        let Reply::Breakpoints(statuses) = engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![breakpoint] }).unwrap() else {
            panic!()
        };
        assert!(statuses.iter().all(|s| s.verified), "{statuses:?}");
        engine.request(Request::ConfigurationDone).unwrap();
        let mut stop = Stop { engine, events, frame_id: 0, _one: one };
        if condition.is_none() {
            let (_, thread_id) = wait_stopped(&stop.events, Duration::from_secs(60));
            stop.frame_id = stop.top_frame(thread_id);
        }
        stop
    }

    fn top_frame(&self, thread_id: u32) -> u32 {
        let Reply::StackTrace { frames, .. } = self.engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
        frames[0].id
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

    /// A throw is an answer (section 8 question 4): the result names the expression and the
    /// exception's type, and `thrown` says it is a throw. Answers the exception's type.
    fn throw(&self, expression: &str, context: EvalContext) -> String {
        let v = self.eval(expression, context).unwrap_or_else(|e| panic!("{expression} refused, not thrown: {e}"));
        let thrown = v.thrown.clone().unwrap_or_else(|| panic!("{expression} answered {:?}, not a throw", v.value));
        assert_eq!(v.value, format!("'{expression}' threw an exception of type '{thrown}'"));
        assert!(!v.lazy, "{expression}: a throw is not an offer");
        thrown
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

const INDEX_OF: &str = "System.Array.IndexOf(words, words[1])";
const IS_BITWISE_EQUATABLE: &str = "System.Runtime.CompilerServices.RuntimeHelpers.IsBitwiseEquatable";

/// Step 1, under `always`: `Array.IndexOf<string>` asks `RuntimeHelpers.IsBitwiseEquatable<
/// string>()`, a JIT placeholder whose IL only throws. Made in the program -- the JIT's own
/// answer, with nothing reimplemented here -- and the rest of the search interpreted.
#[test]
fn always_makes_a_jit_placeholder_in_the_program() {
    let s = Stop::at("Linq", "linq", "always");
    assert_eq!(s.answer(INDEX_OF, EvalContext::Watch), "1");
    // Step 3 since: a placeholder that cannot be made is escalated from. `List<int>.Contains`
    // gets past `IsBitwiseEquatable<int>` and stops at `MemoryMarshal.GetArrayDataReference`,
    // which returns a managed pointer; the nearest enclosing call taking only program values
    // (`Array.IndexOf<int>(int[], int, int, int)`) is made instead. The program's own
    // `nameStartsWithCity` is false, and `nums` is 5, 3, 9, 1, 7.
    assert_eq!(s.answer("nums.Contains(9)", EvalContext::Watch), "true");
    assert_eq!(s.answer("nums.Contains(4)", EvalContext::Watch), "false");
    assert_eq!(s.answer("people.Exists(p => p.Name.StartsWith(p.Home.City))", EvalContext::Watch), "false");
    // Step 3 refused this one -- `"B"` is a string the interpretation made, which no call
    // could be handed. Step 5 makes the string in the program (`NewStringWithLength`) for
    // the call that takes it, and `String.StartsWith` is made with it: sharpdbg's answer.
    assert_eq!(s.answer("people.Exists(p => p.Name.StartsWith(\"B\"))", EvalContext::Watch), "true");
}

/// Step 1, under `onRequest`: a watch offers it, naming the call; the expansion is the
/// request and answers; the Debug Console asks and is answered. Under `never`, the
/// placeholder's refusal is the sentence it always was.
#[test]
fn on_request_offers_a_placeholder_call_and_never_refuses_it_as_before() {
    let s = Stop::at("Linq", "linq", "onRequest");
    let offered = s.offer(INDEX_OF);
    assert_eq!(offered.value, format!("<not evaluated: this needs a call to '{IS_BITWISE_EQUATABLE}' run in the program; expand to run it>"));
    let expanded = s.expand(offered.reference);
    assert_eq!(expanded.len(), 1, "{expanded:?}");
    assert_eq!((expanded[0].name.as_str(), expanded[0].value.as_str(), expanded[0].lazy), (INDEX_OF, "1", false));
    assert_eq!(s.answer(INDEX_OF, EvalContext::Repl), "1");
    // Nothing is remembered between requests: the next implicit read offers again.
    assert!(s.eval(INDEX_OF, EvalContext::Hover).unwrap().lazy);
    drop(s);

    let s = Stop::at("Linq", "linq", "never");
    assert_eq!(
        s.refusal(INDEX_OF, EvalContext::Repl),
        format!("'{INDEX_OF}' is not evaluated: the IL body of '{IS_BITWISE_EQUATABLE}' is a placeholder the runtime replaces when it compiles the method (it only throws System.InvalidOperationException), so there is nothing here to interpret")
    );
}

/// Step 2: a P/Invoke with no IL body, `Interop.Globalization.CompareString`, handed two
/// pointers into the program's own strings (an interpreted `fixed`), which the debugger
/// pins for the call -- the interpreter's pin is only its own. `SortedList` compares by
/// binary search, so one lookup is several calls: the memo answers the earlier ones while
/// the next is made.
#[test]
fn a_native_call_with_pointers_into_the_programs_strings_is_made_with_them_pinned() {
    let s = Stop::at("ported/VSCodeTestEvalArraysIndexers", "BREAK1", "always");
    assert_eq!(s.answer("slist[str[4]]", EvalContext::Watch), "4");
    assert_eq!(s.answer("slist[str[2 + 2]]", EvalContext::Watch), "4");
    // A lock is not taken by a call made on its own: the interpreted body would release
    // it, and nothing would if the interpretation stopped first. Since step 3 the nearest
    // enclosing call that takes only program values is made instead -- the generated
    // `SR` property behind the lock, which builds `KeyNotFoundException`'s message -- so
    // the lookup of a missing key throws what the program would throw.
    assert_eq!(s.throw("dictis[5]", EvalContext::Repl), "System.Collections.Generic.KeyNotFoundException");
    drop(s);

    // `onRequest`: at this stop `str` is a static of `Program`, whose initializer may not
    // have run (the first slice's doubt), so the first offer is that initializer's. The
    // expansion runs it *and* then the calls the replay needs, in one request.
    let s = Stop::at("ported/VSCodeTestEvalArraysIndexers", "BREAK1", "onRequest");
    let offered = s.offer("slist[str[4]]");
    eprintln!("[measured] slist[str[4]] first offered as {:?}", offered.value);
    let expanded = s.expand(offered.reference);
    assert_eq!((expanded[0].value.as_str(), expanded[0].lazy), ("4", false));
    // With the initializer run, what is left between the watch and its answer is the call.
    let offered = s.offer("slist[str[2]]");
    assert_eq!(offered.value, "<not evaluated: this needs a call to 'Interop.Globalization.CompareString' run in the program; expand to run it>");
    assert_eq!(s.expand(offered.reference)[0].value, "2");
}

/// Step 2 on calls written for it (`corpus/FuncEval`, `Calls`): a primitive argument and
/// result; two calls in one evaluation, the first answered from the memo while the second
/// is made; and the setting's three modes.
#[test]
fn a_method_with_no_il_body_is_made_and_replayed_under_the_setting() {
    let s = Stop::at("FuncEval", "funceval", "always");
    assert_eq!(s.answer("Calls.Abs(-7)", EvalContext::Watch), "7");
    assert_eq!(s.answer("Calls.AbsSum(-2, -3)", EvalContext::Hover), "5");
    assert_eq!(s.answer("Calls.Abs(-7) + local", EvalContext::Watch), "8");
    drop(s);

    let s = Stop::at("FuncEval", "funceval", "onRequest");
    let offered = s.offer("Calls.AbsSum(-2, -3)");
    assert!(offered.value.starts_with("<not evaluated: this needs a call to 'FuncEval.Calls.Abs"), "{}", offered.value);
    assert_eq!(s.expand(offered.reference)[0].value, "5");
    assert_eq!(s.answer("Calls.Abs(-7)", EvalContext::Repl), "7");
    drop(s);

    let s = Stop::at("FuncEval", "funceval", "never");
    let err = s.refusal("Calls.Abs(-7)", EvalContext::Repl);
    assert!(err.starts_with("'Calls.Abs(-7)' is not evaluated: 'FuncEval.Calls.Abs"), "{err}");
    assert!(err.ends_with("' has no IL body to interpret, and running it would be a func-eval"), "{err}");
}

/// A call that throws in the program throws at the call site in the interpretation: out of
/// the evaluation with its type, through a `finally`; and under a `catch` it is the catch
/// rule's, exactly as for an exception the interpreted code raised itself -- which since
/// step 3 makes the catching call in the program.
#[test]
fn a_call_that_throws_in_the_program_throws_in_the_interpretation() {
    let s = Stop::at("FuncEval", "funceval", "always");
    assert_eq!(s.throw("Calls.Throws()", EvalContext::Watch), "System.DllNotFoundException");
    // Under a `catch` the interpreter refuses (the catch rule), and since step 3 the
    // catching call is made in the program instead, where the program's own handler runs.
    assert_eq!(s.answer("Calls.Caught()", EvalContext::Watch), "-1");
    // The session is whole.
    assert_eq!(s.answer("local", EvalContext::Watch), "1");
}

/// The memo is matched, not trusted. `Calls.Mismatch` makes `memset` on the holder's field
/// the first time; the replay then reads the zero it wrote, takes the other branch, and its
/// first call is `abs` where the memo's first is `memset`. Refused, naming both, rather
/// than answered with `memset`'s result. Asked again, the program is the one the run
/// reads, and the answer is `abs`'s.
#[test]
fn a_replay_whose_call_is_not_the_memos_is_refused() {
    let s = Stop::at("FuncEval", "funceval", "always");
    assert_eq!(s.answer("holder.Field", EvalContext::Watch), "3");
    let err = s.refusal("Calls.Mismatch(holder)", EvalContext::Repl);
    assert!(err.contains("its call number 1 is now 'FuncEval.Calls.Abs"), "{err}");
    assert!(err.contains("where it was 'FuncEval.Calls.Memset"), "{err}");
    assert!(err.contains("refused rather than answered with another call's result"), "{err}");
    // The call it made did run, and wrote the program's memory: that is what `always` is.
    assert_eq!(s.answer("holder.Field", EvalContext::Watch), "0");
    assert_eq!(s.answer("Calls.Mismatch(holder)", EvalContext::Repl), "5");
}

/// A breakpoint condition is the user's own request (decided 2026-10-20): under `always` (and
/// `onRequest`) it makes its call -- a P/Invoke here -- and the breakpoint stops with nothing
/// to say; under `never` it makes none, and the condition fails, the breakpoint stopping and
/// saying why, as it did before. `tests/funceval_conditions.rs` has the rest.
#[test]
fn a_breakpoint_condition_makes_its_call_by_the_setting() {
    for (mode, expected) in [("always", None), ("never", Some("has no IL body to interpret, and running it would be a func-eval"))] {
        let s = Stop::with("FuncEval", "funceval", mode, Some("Calls.Abs(-7) == 7"));
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut said = None;
        loop {
            let left = deadline.checked_duration_since(Instant::now()).expect("timed out waiting for the stop");
            match s.events.recv_timeout(left).expect("engine event") {
                DebugEvent::Breakpoint(status) if status.message.is_some() => said = status.message,
                DebugEvent::Stopped { reason, .. } => {
                    assert!(matches!(reason, StopReason::Breakpoint(_)), "{reason:?}");
                    break;
                }
                _ => {}
            }
        }
        match expected {
            None => assert_eq!(said, None, "{mode}: the condition held"),
            Some(wall) => {
                let said = said.expect("the breakpoint says why it stopped");
                assert!(said.starts_with("The condition for a breakpoint failed to execute. The condition was 'Calls.Abs(-7) == 7'."), "{said}");
                assert!(said.contains(wall), "{said}");
            }
        }
    }
}

/// A condition whose call is made in the program and throws, by the user's decision of
/// 2026-10-26 (vsdbg's answer, `EVALUATOR.md` section 8 question 4): the stop is taken, and
/// the breakpoint says the condition failed to execute with the throw as its error, in Visual
/// Studio's words for a throw -- not as a refusal ("is not evaluated: the call threw ...").
/// Under `never` the same call cannot be made, and that refusal keeps its own sentence.
#[test]
fn a_breakpoint_condition_that_throws_stops_and_says_what_it_threw() {
    for (mode, error) in [
        ("always", "'Calls.Throws()' threw an exception of type 'System.DllNotFoundException'".to_string()),
        ("never", "'Calls.Throws()' is not evaluated: ".to_string()),
    ] {
        let s = Stop::with("FuncEval", "funceval", mode, Some("Calls.Throws() == 1"));
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut said = None;
        loop {
            let left = deadline.checked_duration_since(Instant::now()).expect("timed out waiting for the stop");
            match s.events.recv_timeout(left).expect("engine event") {
                DebugEvent::Breakpoint(status) if status.message.is_some() => said = status.message,
                DebugEvent::Stopped { reason, .. } => {
                    assert!(matches!(reason, StopReason::Breakpoint(_)), "{mode}: {reason:?}");
                    break;
                }
                _ => {}
            }
        }
        let said = said.unwrap_or_else(|| panic!("{mode}: the breakpoint says why it stopped"));
        let prefix = format!("The condition for a breakpoint failed to execute. The condition was 'Calls.Throws() == 1'. The error returned was '{error}");
        assert!(said.starts_with(&prefix), "{mode}: {said}");
    }
}

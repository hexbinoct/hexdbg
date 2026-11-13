//! Func-eval's second slice, step 5 (`EVALUATOR.md` section 8 question 10): writes, and the
//! struct values a made call takes. A `setVariable` / `setExpression` is the user's own
//! write, asked for by name, so what it needs run in the program -- a property's setter, a
//! new string -- runs under `onRequest` as well as `always`, and never under `never`, whose
//! refusals are the engine's old sentences word for word. A struct the program holds in
//! place is passed to a made call as the live value (its home), so a struct's `ToString`
//! and a call on a struct receiver are made; a string the interpretation built is made in
//! the program (`NewStringWithLength`) when, and only when, the call that takes it is.
//!
//! On `corpus/FuncEval`'s `Writes`, `Written` and `Spot` (appended for this step), at the
//! `funceval` stop; a module initializer has run `Writes`' initializer, so every mode reads
//! the same values.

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
    events: Receiver<DebugEvent>,
    frame_id: u32,
    _one: MutexGuard<'static, ()>,
}

impl Stop {
    fn at(mode: &str) -> Stop {
        let one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let dll = built("FuncEval");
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
        let source = repo_root().join("difftest/corpus/FuncEval/Program.cs");
        let breakpoint = LineBreakpoint { line: marker_line(&source, "funceval"), ..Default::default() };
        engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![breakpoint] }).unwrap();
        engine.request(Request::ConfigurationDone).unwrap();
        let (_, thread_id) = wait_stopped(&events, Duration::from_secs(60));
        let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
        Stop { engine, events, frame_id: frames[0].id, _one: one }
    }

    fn eval(&self, expression: &str, context: EvalContext) -> Result<Variable, Error> {
        match self.engine.request(Request::Evaluate { expression: expression.into(), frame_id: Some(self.frame_id), context }) {
            Ok(Reply::Evaluate(v)) => Ok(v),
            Ok(other) => panic!("unexpected reply {other:?}"),
            Err(e) => Err(e),
        }
    }

    fn value(&self, expression: &str, context: EvalContext) -> String {
        self.eval(expression, context).unwrap_or_else(|e| panic!("{expression}: {e}")).value
    }

    fn set_expression(&self, expression: &str, value: &str) -> Result<Variable, Error> {
        match self.engine.request(Request::SetExpression { expression: expression.into(), value: value.into(), frame_id: Some(self.frame_id) }) {
            Ok(Reply::Evaluate(v)) => Ok(v),
            Ok(other) => panic!("unexpected reply {other:?}"),
            Err(e) => Err(e),
        }
    }

    fn set_variable(&self, reference: u32, name: &str, value: &str) -> Result<Variable, Error> {
        match self.engine.request(Request::SetVariable { reference, name: name.into(), value: value.into() }) {
            Ok(Reply::Evaluate(v)) => Ok(v),
            Ok(other) => panic!("unexpected reply {other:?}"),
            Err(e) => Err(e),
        }
    }

    fn expand(&self, reference: u32) -> Vec<Variable> {
        assert_ne!(reference, 0, "nothing to expand");
        match self.engine.request(Request::Variables { reference, start: 0, count: None }).unwrap() {
            Reply::Variables(v) => v,
            other => panic!("unexpected reply {other:?}"),
        }
    }
}

impl Drop for Stop {
    fn drop(&mut self) {
        let _ = self.engine.request(Request::Disconnect { terminate: true });
        let _ = &self.events;
    }
}

const SAMPLE: &str = "FuncEval.Writes.Sample";
const SETTER_REFUSED: &str = "'FuncEval.Writes.Sample.Name' is a property, and assigning to it runs its setter, which is a func-eval";
const STRING_REFUSED: &str = "assigning a string needs a new string object in the debuggee (ICorDebugEval::NewString, a func-eval), which is Phase 3; only null can be assigned to a string yet";

/// `never`: no call is made for a write, and the refusals are the engine's own sentences,
/// word for word -- the setter's, the string's -- with the program unchanged.
#[test]
fn never_refuses_a_setter_and_a_string_word_for_word() {
    let s = Stop::at("never");
    let refused = s.set_expression(&format!("{SAMPLE}.Name"), "\"x\"").expect_err("a setter is a func-eval");
    assert_eq!(refused.to_string(), SETTER_REFUSED);
    let refused = s.set_expression(&format!("{SAMPLE}.Text"), "\"after\"").expect_err("a new string is a func-eval");
    assert_eq!(refused.to_string(), STRING_REFUSED);
    assert_eq!(s.value(&format!("{SAMPLE}.Name"), EvalContext::Repl), "\"unnamed\"");
    assert_eq!(s.value(&format!("{SAMPLE}.Text"), EvalContext::Repl), "\"before\"");
    // A write that needs nothing run is a write in every mode.
    assert_eq!(s.set_expression(&format!("{SAMPLE}.Spot.Y"), "9").unwrap().value, "9");
}

/// `onRequest` and `always` alike: the setter runs in the program (its body is what the
/// read-back shows), a string is made and stored, through `setExpression` and through a
/// row's `setVariable`, and the response is the read-back.
#[test]
fn a_set_runs_its_setter_and_makes_its_string_in_both_modes_that_make_calls() {
    for mode in ["onRequest", "always"] {
        let s = Stop::at(mode);
        let set = s.set_expression(&format!("{SAMPLE}.Name"), "\"x\"").unwrap_or_else(|e| panic!("{mode}: {e}"));
        assert_eq!(set.value, "\"set x\"", "{mode}: the response is the read-back");
        assert_eq!(s.value(&format!("{SAMPLE}.Name"), EvalContext::Repl), "\"set x\"", "{mode}");

        let set = s.set_expression(&format!("{SAMPLE}.Text"), "\"after\\t1\"").unwrap_or_else(|e| panic!("{mode}: {e}"));
        assert_eq!(set.value, "\"after\\t1\"", "{mode}: escapes decoded, then shown again");
        assert_eq!(s.value(&format!("{SAMPLE}.Text.Length"), EvalContext::Repl), "7", "{mode}: a tab, not a backslash");

        // Through the tree: the sample's rows, as a client edits them.
        let sample = s.eval(SAMPLE, EvalContext::Repl).unwrap();
        let rows = s.expand(sample.reference);
        assert!(rows.iter().any(|r| r.name == "Text"), "{mode}: {:?}", rows.iter().map(|r| &r.name).collect::<Vec<_>>());
        assert_eq!(s.set_variable(sample.reference, "Text", "\"via row\"").unwrap().value, "\"via row\"", "{mode}");
        assert_eq!(s.set_variable(sample.reference, "Name", "\"row\"").unwrap().value, "\"set row\"", "{mode}");
        assert_eq!(s.value(&format!("{SAMPLE}.Text"), EvalContext::Repl), "\"via row\"", "{mode}");

        // A computed string is made the same way, and a static setter runs with no receiver.
        assert_eq!(s.set_expression(&format!("{SAMPLE}.Text"), "\"a\" + \"b\"").unwrap().value, "\"ab\"", "{mode}");
        assert_eq!(s.set_expression("FuncEval.Writes.Scaled", "4").unwrap().value, "8", "{mode}");
        // A setter's argument converts as an assignment does.
        let refused = s.set_expression(&format!("{SAMPLE}.Count"), "\"seven\"").expect_err("a string is not an int");
        assert_eq!(refused.to_string(), "cannot convert '\"seven\"' to 'int'", "{mode}");
    }
}

/// A setter that throws is the answer: the set is refused with what it threw, and the
/// property keeps its value.
#[test]
fn a_setter_that_throws_refuses_the_set() {
    let s = Stop::at("onRequest");
    let refused = s.set_expression(&format!("{SAMPLE}.Count"), "-1").expect_err("the setter throws");
    let text = refused.to_string();
    assert!(text.starts_with("'FuncEval.Writes.Sample.Count' is not set: its setter 'FuncEval.Written.set_Count' threw System.ArgumentOutOfRangeException: no negative counts"), "{text}");
    assert_eq!(s.value(&format!("{SAMPLE}.Count"), EvalContext::Repl), "1");
    assert_eq!(s.set_expression(&format!("{SAMPLE}.Count"), "4").unwrap().value, "4");
}

/// A struct in place: its setter runs on the program's struct (inside an object, and a static
/// one in its box), and a call on it with a string argument the expression wrote is made --
/// the string made first, the struct passed at its home.
#[test]
fn a_struct_in_place_is_a_receiver() {
    let s = Stop::at("always");
    assert_eq!(s.set_expression(&format!("{SAMPLE}.Spot.X"), "3").unwrap().value, "30");
    assert_eq!(s.value(&format!("{SAMPLE}.Spot.Y"), EvalContext::Repl), "2", "the rest of the struct is the program's");
    assert_eq!(s.set_expression("FuncEval.Writes.Origin.X", "7").unwrap().value, "70");
    assert_eq!(s.value("FuncEval.Writes.Origin.Describe(\"at\")", EvalContext::Repl), "\"at (70,6)\"");
    assert_eq!(s.value(&format!("{SAMPLE}.Spot.ToString()"), EvalContext::Repl), "\"(30,2)\"");
}

/// A *copy* of a struct the interpretation holds (an `ldelem` of a struct array) is boxed in
/// the program for the call that takes it -- the box of the struct's default, then its fields
/// written -- and the runtime unboxes it for the by-value parameter. Under `onRequest` the
/// call is offered by name, and the box is made only with it.
#[test]
fn a_struct_copy_is_boxed_for_a_call() {
    const PICK: &str = "FuncEval.Writes.Pick(FuncEval.Writes.Spots, i => i == 1)";
    {
        let s = Stop::at("always");
        assert_eq!(s.value(PICK, EvalContext::Watch), "\"[(3,4)]\"");
    }
    {
        let s = Stop::at("onRequest");
        let offered = s.eval(PICK, EvalContext::Watch).unwrap();
        assert!(offered.lazy && offered.value.contains("'FuncEval.Writes.Format'"), "{offered:?}");
        assert_eq!(s.expand(offered.reference)[0].value, "\"[(3,4)]\"");
    }
}

/// A struct's `[DebuggerTypeProxy]` is constructed with the struct in place: under `always`
/// the expansion is the proxy's public members and `Raw View`; under `onRequest` the raw
/// members and a lazy `Proxy View` row, whose expansion makes it.
#[test]
fn a_struct_proxy_is_made_with_the_struct_in_place() {
    {
        let s = Stop::at("always");
        let level = s.eval("FuncEval.Writes.Level", EvalContext::Watch).unwrap();
        let rows = s.expand(level.reference);
        let shown: Vec<(&str, &str)> = rows.iter().map(|r| (r.name.as_str(), r.value.as_str())).collect();
        assert_eq!(shown, vec![("Doubled", "14"), ("Raw View", "")], "{shown:?}");
    }
    {
        let s = Stop::at("onRequest");
        let level = s.eval("FuncEval.Writes.Level", EvalContext::Watch).unwrap();
        let rows = s.expand(level.reference);
        let proxy = rows.iter().find(|r| r.name == "Proxy View").unwrap_or_else(|| panic!("{rows:?}"));
        assert!(proxy.lazy, "{proxy:?}");
        assert!(rows.iter().any(|r| r.name == "Raw" && r.value == "7"), "{rows:?}");
        let made = s.expand(proxy.reference);
        let inner = s.expand(made[0].reference);
        assert!(inner.iter().any(|r| r.name == "Doubled" && r.value == "14"), "{inner:?}");
    }
}

/// A struct's `ToString` override that needs a call is rendered under `always` (made with the
/// struct in place), offered by name under `onRequest` (its expansion makes it), and under
/// `never` the default rendering, as before.
#[test]
fn a_struct_to_string_renders_by_mode() {
    {
        let s = Stop::at("always");
        assert_eq!(s.value("FuncEval.Writes.Origin", EvalContext::Hover), "{(5,6)}");
        assert_eq!(s.value(&format!("{SAMPLE}.Spot"), EvalContext::Watch), "{(1,2)}");
    }
    {
        let s = Stop::at("onRequest");
        let offered = s.eval("FuncEval.Writes.Origin", EvalContext::Hover).unwrap();
        assert!(offered.lazy, "{offered:?}");
        // What the offer names moved 2026-11-13. `Spot.ToString` is `$"({X},{Y})"`, and the
        // interpolation handler stopped at its first step until the interpreter could take
        // the address of a literal's characters; the whole `ToString` was then the nearest
        // call to make. Now the handler's constructor runs as far as `ArrayPool<char>.Shared`,
        // a static of a type whose initializer has not run in this program -- and that is
        // what is offered first, as for any static read (section 8 question 3).
        assert!(offered.value.contains("the type initializer of 'System.Buffers.ArrayPool<char>'") && offered.value.contains("expand to run it"), "{}", offered.value);
        let made = s.expand(offered.reference);
        assert_eq!(made[0].value, "{(5,6)}");
        assert_eq!(s.value("FuncEval.Writes.Origin", EvalContext::Repl), "{(5,6)}", "a request makes it");
    }
    {
        let s = Stop::at("never");
        assert_eq!(s.value("FuncEval.Writes.Origin", EvalContext::Hover), "{FuncEval.Spot}");
    }
}

/// A box is handed only to a method with an IL body. A delegate's `Method` reaches
/// `RuntimeMethodHandle.GetMethodTable(RuntimeMethodHandleInternal)`, an FCall, with a struct
/// copy the interpretation read; made with the copy boxed it answered `MethodTable*`s of 0 and
/// of heap words (measured 2026-10-20, 10.0.13), and the next call made with one took the
/// program down -- nc-evaluate's always arm lost its last stops. Refused at the leaf, the
/// frames that take the handle object are made instead, and the read reaches
/// `GetMethodImpl`'s store into `_methodBase` -- a call that writes, which `always` makes
/// whole since the user's decision (2026-10-20), so `Method` answers. The first read is the
/// one that takes the leaf path (it caches `_methodBase`), so each round is a fresh program:
/// three, since the garbage was not the same every run, and the program answers after each.
#[test]
fn a_box_is_never_handed_to_a_call_with_no_il_body() {
    for _ in 0..3 {
        let s = Stop::at("always");
        let method = s.eval("FuncEval.Writes.Doubler.Method", EvalContext::Repl).expect("the writing call is made");
        assert!(!method.lazy && method.type_name == "System.Reflection.RuntimeMethodInfo", "{method:?}");
        assert_eq!(s.value(&format!("{SAMPLE}.Count"), EvalContext::Repl), "1", "the program is alive");
        assert_ne!(s.value("FuncEval.Writes.Doubler._methodBase", EvalContext::Repl), "null", "the cache the call wrote");
    }
}

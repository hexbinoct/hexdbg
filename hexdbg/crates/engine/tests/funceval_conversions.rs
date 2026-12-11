//! A user-defined implicit conversion in a set (C# 10.5.4; `EVALUATOR.md` section 8
//! question 10, "a user-defined conversion in a set"): `litClass = 'A'` runs
//! `TestImplicitCast1.op_Implicit(char)` in the program and stores what it returns, under
//! `onRequest` and `always` -- a set is the user's own act, as a setter's is. The operator is
//! C#'s choice (the most specific source and target types), not the first that fits; a
//! `decimal` the program does not hold is made in the program for it, as a box. Under `never`
//! nothing runs and the refusal is the engine's old sentence.
//!
//! On `nc-variables`' own corpus (`VSCodeTestVariables`) at `BREAK1`, the assignments the
//! ported scenario makes.

mod common;

use std::sync::mpsc::Receiver;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use common::{built, marker_line, repo_root, wait_stopped};
use engine::{DebugEvent, Engine, Error, EvalContext, FuncEvalOverrides, LaunchConfig, LineBreakpoint, Reply, Request, Variable};

/// One debuggee at a time (`gates.rs`, 2026-09-25).
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

const PROJECT: &str = "ported/VSCodeTestVariables";

struct Stop {
    engine: Engine,
    _events: Receiver<DebugEvent>,
    frame_id: u32,
    _one: MutexGuard<'static, ()>,
}

impl Stop {
    fn at(mode: &str) -> Stop {
        let one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let dll = built(PROJECT);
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
        let source = repo_root().join("difftest/corpus").join(PROJECT).join("Program.cs");
        let breakpoint = LineBreakpoint { line: marker_line(&source, "BREAK1"), ..Default::default() };
        engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![breakpoint] }).unwrap();
        engine.request(Request::ConfigurationDone).unwrap();
        let (_, thread_id) = wait_stopped(&events, Duration::from_secs(60));
        let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
        Stop { engine, _events: events, frame_id: frames[0].id, _one: one }
    }

    fn value(&self, expression: &str) -> String {
        match self.engine.request(Request::Evaluate { expression: expression.into(), frame_id: Some(self.frame_id), context: EvalContext::Watch }) {
            Ok(Reply::Evaluate(v)) => v.value,
            Ok(other) => panic!("unexpected reply {other:?}"),
            Err(e) => panic!("{expression}: {e}"),
        }
    }

    fn set(&self, expression: &str, value: &str) -> Result<Variable, Error> {
        match self.engine.request(Request::SetExpression { expression: expression.into(), value: value.into(), frame_id: Some(self.frame_id) }) {
            Ok(Reply::Evaluate(v)) => Ok(v),
            Ok(other) => panic!("unexpected reply {other:?}"),
            Err(e) => Err(e),
        }
    }

    /// Set `target = value` and read `field` back.
    fn converted(&self, target: &str, value: &str, field: &str) -> String {
        self.set(target, value).unwrap_or_else(|e| panic!("{target} = {value}: {e}"));
        self.value(field)
    }
}

impl Drop for Stop {
    fn drop(&mut self) {
        let _ = self.engine.request(Request::Disconnect { terminate: true });
    }
}

/// Into a class: each source type reaches the operator C# picks -- `char` its own, `byte` and
/// an `int` literal `op_Implicit(int)`, `uint`/`long`/`ulong` (no implicit conversion to
/// `int`) `op_Implicit(decimal)`, with the decimal made in the program; a class into another
/// through the second class's operator; a `decimal` into a struct. Both modes that make calls.
#[test]
fn a_set_runs_the_operator_csharp_picks() {
    for mode in ["onRequest", "always"] {
        let s = Stop::at(mode);
        assert_eq!(s.converted("varClass", "testChar", "varClass.data"), "12622", "{mode}: 'ㅎ'");
        assert_eq!(s.converted("varClass", "testByte", "varClass.data"), "1", "{mode}");
        assert_eq!(s.converted("varClass", "testUInt", "varClass.data"), "6", "{mode}");
        assert_eq!(s.converted("varClass", "testLong", "varClass.data"), "-7", "{mode}");
        assert_eq!(s.converted("varClass", "testDecimal", "varClass.data"), "11", "{mode}");
        assert_eq!(s.converted("litClass", "'A'", "litClass.data"), "65", "{mode}");
        assert_eq!(s.converted("litClass", "5", "litClass.data"), "5", "{mode}");
        assert_eq!(s.converted("litClass", "310ul", "litClass.data"), "310", "{mode}");
        assert_eq!(s.converted("litClass", "310.1m", "litClass.data"), "310", "{mode}");
        assert_eq!(s.converted("varClass2", "testClass", "varClass2.ToString()"), "\"120\"", "{mode}");
        assert_eq!(s.converted("varStruct3", "11m", "varStruct3.ToString()"), "\"11\"", "{mode}");
    }
}

/// Out of a class: `op_Implicit(TestImplicitCast1) : int` for an `int`, and then widened for
/// a `float`; the `decimal` operator for a `decimal`, its own type beating `int`'s.
#[test]
fn a_set_converts_out_of_a_class_and_on() {
    let s = Stop::at("onRequest");
    assert_eq!(s.converted("varInt", "testClass", "varInt"), "12");
    assert_eq!(s.converted("varFloat", "testClass", "varFloat"), "12");
    assert_eq!(s.converted("varDecimal", "testClass", "varDecimal"), "12");
}

/// Out of a class into a nullable target (C# 10.2.6 inside 10.5.4): `int` reaches `double?`
/// by an implicit nullable conversion, so `op_Implicit(TestImplicitCast1) : int` applies and
/// its result is widened and wrapped -- C# stores 12. Refused as "cannot convert" until
/// 2026-12-11; sharpdbg's re-pin showed it (it compiles the assignment with Roslyn).
#[test]
fn a_set_converts_out_of_a_class_into_a_nullable() {
    let s = Stop::at("onRequest");
    assert_eq!(s.converted("varNullableDouble", "testClass", "varNullableDouble"), "12");
    assert_eq!(s.value("varNullableDouble.HasValue"), "true");
}

/// What C# refuses stays refused, with the target unchanged: no implicit conversion from
/// `float`, `double`, `bool` or `string` reaches any operator.
#[test]
fn what_no_operator_takes_is_refused() {
    let s = Stop::at("always");
    for value in ["310.1f", "310.1d", "true", "testFloat", "testDouble", "testBool"] {
        assert!(s.set("litClass", value).is_err(), "litClass = {value}");
        assert_eq!(s.value("litClass.data"), "212", "litClass = {value}");
    }
}

/// `never`: nothing runs, and the refusal is the engine's old sentence.
#[test]
fn never_runs_no_operator() {
    let s = Stop::at("never");
    let e = s.set("litClass", "'A'").unwrap_err().to_string();
    assert!(e.contains("cannot convert"), "{e}");
    assert_eq!(s.value("litClass.data"), "212");
}

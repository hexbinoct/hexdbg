//! A user-defined operator in an expression (C# §12.4.4-§12.4.6; `EVALUATOR.md` section 8,
//! "Built 2026-10-24 ... user-defined operators"): `testClass + 1` is a call to the
//! `operator +` the class declares, with an operand converted by the class's own
//! `implicit operator` where C# would convert it, and when no operator of the type applies,
//! the predefined one over what the operand converts to (`testStruct2 - 1` is
//! `(int)testStruct2 - 1`). Everything is interpreted, so the answers are the same in every
//! `funcEval` mode.
//!
//! On `nc-evaluate`'s own corpus (`VSCodeTestEvaluate`) at `BREAK2`, every operator
//! expression the ported scenario asks there. The expected values are the .NET 10 C#
//! compiler's, from a copy of the three types compiled and run (2026-10-24), and the ten
//! refusals are the ten expressions that compiler rejects with CS0019.

mod common;

use std::sync::mpsc::Receiver;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use common::{built, marker_line, repo_root, wait_stopped};
use engine::{DebugEvent, Engine, Error, EvalContext, FuncEvalOverrides, LaunchConfig, LineBreakpoint, Reply, Request, Variable};

/// One debuggee at a time (`gates.rs`, 2026-09-25).
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

const PROJECT: &str = "ported/VSCodeTestEvaluate";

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
        let breakpoint = LineBreakpoint { line: marker_line(&source, "BREAK2"), ..Default::default() };
        engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![breakpoint] }).unwrap();
        engine.request(Request::ConfigurationDone).unwrap();
        let (_, thread_id) = wait_stopped(&events, Duration::from_secs(60));
        let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
        Stop { engine, _events: events, frame_id: frames[0].id, _one: one }
    }

    fn eval(&self, expression: &str) -> Result<Variable, Error> {
        match self.engine.request(Request::Evaluate { expression: expression.into(), frame_id: Some(self.frame_id), context: EvalContext::Repl }) {
            Ok(Reply::Evaluate(v)) => Ok(v),
            Ok(other) => panic!("unexpected reply {other:?}"),
            Err(e) => Err(e),
        }
    }

    /// The answer and its type, or the refusal's text.
    fn answer(&self, expression: &str) -> std::result::Result<(String, String), String> {
        match self.eval(expression) {
            Ok(v) => {
                assert!(!v.lazy, "{expression} was offered, not answered: {}", v.value);
                Ok((v.value, v.type_name))
            }
            Err(e) => Err(e.to_string()),
        }
    }
}

impl Drop for Stop {
    fn drop(&mut self) {
        let _ = self.engine.request(Request::Disconnect { terminate: true });
    }
}

const T1: &str = "VSCodeTestEvaluate.TestOperators1";
const T2: &str = "VSCodeTestEvaluate.TestOperators2";

/// What C# answers for each expression, by the compiler: the operator the type declares
/// (`testClass + 1` is `operator +(T, int)` = 55, not `operator +(T, T)` over a converted
/// `1`: an operand that matches its parameter exactly decides it), the operand converted
/// by `implicit operator T(int)` where only `(T, T)` is declared (`testClass ^ 2` = 12 ^ 2),
/// and `TestOperators3`, which declares `^`, `&`, `|` and `-` nowhere, through its
/// `implicit operator int` = 777 and the predefined `int` operator (`testStruct2 ^
/// testStruct2` = 0, where netcoredbg says CS0019 and the compiler does not).
const ANSWERED: &[(&str, &str, &str)] = &[
    ("1 + testClass", "66", "int"),
    ("testClass + 1", "55", "int"),
    ("1 + testStruct", "66", "int"),
    ("testStruct + 1", "55", "int"),
    ("1 + testStruct2", "666", "int"),
    ("testStruct2 + 1", "555", "int"),
    ("1 - testClass", "-11", "int"),
    ("testClass - 1", "11", "int"),
    ("1 - testStruct", "-4", "int"),
    ("testStruct - 1", "4", "int"),
    ("1 - testStruct2", "-776", "int"),
    ("testStruct2 - 1", "776", "int"),
    ("~testClass", "-13", "int"),
    ("~testStruct", "-6", "int"),
    ("testClass ^ 2", "14", "int"),
    ("2 ^ testClass", "14", "int"),
    ("testClass ^ testClass", "0", "int"),
    ("testStruct ^ 2", "7", "int"),
    ("2 ^ testStruct", "7", "int"),
    ("testStruct ^ testStruct", "0", "int"),
    ("testStruct2 ^ testStruct2", "0", "int"),
    ("testClass & 2", "0", "int"),
    ("2 & testClass", "0", "int"),
    ("testClass & testClass", "12", "int"),
    ("testStruct & 2", "0", "int"),
    ("2 & testStruct", "0", "int"),
    ("testStruct & testStruct", "5", "int"),
    ("testStruct2 & testStruct2", "777", "int"),
    ("testClass | 2", "14", "int"),
    ("2 | testClass", "14", "int"),
    ("testClass | testClass", "12", "int"),
    ("testStruct | 2", "7", "int"),
    ("2 | testStruct", "7", "int"),
    ("testStruct | testStruct", "5", "int"),
    ("testStruct2 | testStruct2", "777", "int"),
    ("!testClass", "true", "bool"),
    ("!testStruct", "true", "bool"),
    ("testStruct2 << testStruct2", "888", "int"),
    ("testClass << 1", "24", "int"),
    ("testStruct << 1", "10", "int"),
    ("testStruct << 2", "20", "int"),
    ("testStruct2 >> testStruct2", "777", "int"),
    ("testClass >> 1", "6", "int"),
    ("testStruct >> 1", "2", "int"),
    ("testStruct >> 2", "1", "int"),
];

/// The ten the compiler rejects, each with C#'s CS0019 (netcoredbg's wording, without the
/// compiler's `error CS0019: ` prefix, as every hexdbg diagnostic is spelt).
fn refused() -> Vec<(&'static str, String)> {
    let cs0019 = |op: &str, a: &str, b: &str| format!("Operator '{op}' cannot be applied to operands of type '{a}' and '{b}'");
    vec![
        ("1u + testClass", cs0019("+", "uint", T1)),
        ("testClass + 1u", cs0019("+", T1, "uint")),
        ("1u + testStruct", cs0019("+", "uint", T2)),
        ("testStruct + 1u", cs0019("+", T2, "uint")),
        ("testClass + testStruct", cs0019("+", T1, T2)),
        ("testStruct + testClass", cs0019("+", T2, T1)),
        ("testClass << testClass", cs0019("<<", T1, T1)),
        ("testStruct << testStruct", cs0019("<<", T2, T2)),
        ("testClass >> testClass", cs0019(">>", T1, T1)),
        ("testStruct >> testStruct", cs0019(">>", T2, T2)),
    ]
}

/// Every operator expression `nc-evaluate` asks at `BREAK2`, in every mode: the compiler's
/// value, or its CS0019.
#[test]
fn a_user_defined_operator_answers_as_the_compiler_does() {
    for mode in ["never", "onRequest", "always"] {
        let s = Stop::at(mode);
        for (expression, value, type_name) in ANSWERED {
            assert_eq!(s.answer(expression), Ok((value.to_string(), type_name.to_string())), "{mode}: {expression}");
        }
        for (expression, message) in refused() {
            assert_eq!(s.answer(expression), Err(message), "{mode}: {expression}");
        }
    }
}

/// The comparison operators the class declares, which reference equality must not answer
/// for it; an operator in parentheses, and as a call's argument and an operator's operand.
#[test]
fn comparisons_parentheses_and_operands() {
    let s = Stop::at("onRequest");
    for (expression, value) in [
        ("testClass == testClass", "true"),
        ("testClass != testClass", "false"),
        ("testClass < 13", "true"),
        ("testStruct >= 6", "false"),
        ("(testClass + 1)", "55"),
        ("testClass + testClass.data", "55"),
        ("testClass * testStruct.data", "60"),
        ("System.Math.Max(testClass + 1, 7)", "55"),
    ] {
        assert_eq!(s.answer(expression).map(|(v, _)| v), Ok(value.to_string()), "{expression}");
    }
    // An operand the evaluator cannot read is reported as itself, not as the operator.
    assert_eq!(s.answer("testClass + not_var"), Err("The name 'not_var' does not exist in the current context".to_string()));
    // Against `null`, the class's own `operator ==(TestOperators1, TestOperators1)` applies (the
    // `null` converts to the class) and C# calls it, so its `d2.data` reads through the null:
    // the program's NullReferenceException, from all three spellings (a scratch program on .NET
    // 10.0.13, 2026-10-31). Until then the `null` operand handed the whole expression back to
    // the Phase 1 catch-all; reference equality, which the class's operator hides, is not it.
    for expression in ["testClass == null", "testClass != null", "null == testClass"] {
        let v = s.eval(expression).unwrap_or_else(|e| panic!("{expression}: {e}"));
        assert_eq!(v.value, format!("'{expression}' threw an exception of type 'System.NullReferenceException'"), "{expression}");
        assert_eq!(v.thrown.as_deref(), Some("System.NullReferenceException"), "{expression}");
    }
}

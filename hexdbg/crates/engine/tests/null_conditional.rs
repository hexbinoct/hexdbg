//! Null-conditional access, `??` over a class, and an operator over a program type inside a
//! primitive expression (`EVALUATOR.md` section 8, "Built 2026-10-24 ... null-conditional").
//!
//! C#'s semantics, not either oracle's: `?.` and `?[` short-circuit the whole rest of the
//! chain (§12.8.8, §12.8.13), the answer is lifted to `T?` for a value type, and on a null
//! receiver it is a null *of the type the rest of the chain has*; `??` evaluates its right
//! operand only when the left is null and its type is §12.12's. Every expected value and
//! refusal below is the .NET 10 compiler's, from a copy of the corpus types compiled and
//! run (2026-10-24). Nothing is run in the program for any of it, so every `funcEval` mode
//! answers the same.
//!
//! On `nc-evaluate`'s own corpus (`VSCodeTestEvaluate`) at `BREAK14`, the last stop in
//! `Main`, where every local the scenario's null-conditional (`BREAK10`, `BREAK11`) and `??`
//! (`BREAK14`) stops read is in scope with the same value.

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
        Stop::in_project(PROJECT, "BREAK14", mode)
    }

    fn in_project(project: &str, marker: &str, mode: &str) -> Stop {
        let one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let dll = built(project);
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
        let source = repo_root().join("difftest/corpus").join(project).join("Program.cs");
        let breakpoint = LineBreakpoint { line: marker_line(&source, marker), ..Default::default() };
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

const ACCESS1: &str = "VSCodeTestEvaluate.conditional_access1";
const ACCESS2: &str = "VSCodeTestEvaluate.conditional_access2";
const A: &str = "VSCodeTestEvaluate.coalesce_test_A";
const B: &str = "VSCodeTestEvaluate.coalesce_test_B";
const STRUCT: &str = "VSCodeTestEvaluate.test_struct1_t";
/// A throw is an answer (`EVALUATOR.md` section 8 question 4): the expression and the
/// exception named, the exception's type as the type.
fn threw(expression: &str, exception: &str) -> std::result::Result<(String, String), String> {
    Ok((format!("'{expression}' threw an exception of type '{exception}'"), exception.to_string()))
}

/// [`threw`] where the expression's declared type is known: the type reads as Visual
/// Studio's, `declared {exception}` (the user's decision of 2026-10-31).
fn threw_as(expression: &str, exception: &str, declared: &str) -> std::result::Result<(String, String), String> {
    Ok((format!("'{expression}' threw an exception of type '{exception}'"), format!("{declared} {{{exception}}}")))
}

/// `?.` and `?[`, as the compiler types and evaluates them: every expression `nc-evaluate`
/// asks at `BREAK10` and `BREAK11` that has one, and a few more of the same shapes.
fn null_conditional() -> Vec<(&'static str, std::result::Result<(String, String), String>)> {
    let ok = |v: &str, t: &str| Ok((v.to_string(), t.to_string()));
    let object = |t: &str| Ok((format!("{{{t}}}"), t.to_string()));
    vec![
        // A value-type member is lifted to `int?`: the value when the chain did not
        // short-circuit, a null `int?` when it did.
        ("child_null?.i_child", ok("null", "int?")),
        ("child_null?.i_parent", ok("null", "int?")),
        ("child?.i_child", ok("402", "int?")),
        ("child?.i_parent", ok("302", "int?")),
        // A reference member is its own type, null or not -- the member's, never the
        // receiver's.
        ("conditional_access?.member", object(ACCESS1)),
        ("conditional_access?.member.i", ok("555", "int?")),
        ("conditional_access_null?.member", ok("null", ACCESS1)),
        // `?.` short-circuits the whole rest of the chain: `.i` is not read from a null.
        ("conditional_access_null?.member.i", ok("null", "int?")),
        ("conditional_access_double_null?.member?.i", ok("null", "int?")),
        ("conditional_access_double?.member?.i", ok("555", "int?")),
        ("array1?[0]", ok("10", "int?")),
        ("array1_null?[0]", ok("null", "int?")),
        ("conditional_array_null?[0]", ok("null", ACCESS2)),
        ("conditional_array_null?[0].member", ok("null", ACCESS1)),
        ("conditional_array_null?[0].member.i", ok("null", "int?")),
        ("conditional_array?[0]", object(ACCESS2)),
        ("conditional_array?[0].member", object(ACCESS1)),
        ("conditional_array?[0].member.i", ok("555", "int?")),
        ("object_with_array_null?.array[1]", ok("null", "int?")),
        ("object_with_array?.array[1]", ok("552", "int?")),
        ("array1?.Length", ok("5", "int?")),
        ("array1_null?.Length", ok("null", "int?")),
        // A call: its return type, lifted; a string is a reference and is not.
        ("MethodCallTest?.Calc2()", ok("6", "int?")),
        ("methodCallTest1Null?.Calc2()", ok("null", "int?")),
        ("methodCallTest2.nullMember?.Calc2()", ok("null", "int?")),
        ("MethodCallTest?.ToString()", ok("\"VSCodeTestEvaluate.MethodCallTest1\"", "string")),
        ("MethodCallTest?.Calc2().ToString()", ok("\"6\"", "string")),
        ("methodCallTest1Null?.ToString()", ok("null", "string")),
        // A null `string` from `?.` is an operand `??` can take.
        ("test_null?.A ?? \"none\"", ok("\"none\"", "string")),
        ("A_class?.A ?? \"none\"", ok("\"A\"", "string")),
        // What the compiler rejects, rejected with its own sentence: an `int?` index into an
        // array (CS0266), a static method through an instance (CS0176), and a member the
        // type does not have -- found by its declaration though the receiver is null (CS1061).
        (
            "array1?[conditional_access?.member.index]",
            Err("Cannot implicitly convert type 'int?' to 'int'. An explicit conversion exists (are you missing a cast?)".into()),
        ),
        (
            "MethodCallTest?.Calc1()",
            Err("Member 'VSCodeTestEvaluate.MethodCallTest1.Calc1()' cannot be accessed with an instance reference; qualify it with a type name instead".into()),
        ),
        (
            "methodCallTest2Null?.member.Calc2()",
            Err("'VSCodeTestEvaluate.MethodCallTest2' does not contain a definition for 'member' and no accessible extension method 'member' accepting a first argument of type 'VSCodeTestEvaluate.MethodCallTest2' could be found".into()),
        ),
        // Parentheses end what `?.` short-circuits: `.i` is then read from a null.
        // `int` in C#: the group is a `conditional_access1`, its `i` an `int` (the throw-type
        // walk types a parenthesised `?.` group since 2026-10-31).
        ("(conditional_access_null?.member).i", threw_as("(conditional_access_null?.member).i", "System.NullReferenceException", "int")),
    ]
}

/// `??` where an operand is a class: every expression `nc-evaluate` asks at `BREAK14` that the
/// fold handed back, and a few more.
fn coalesce() -> Vec<(&'static str, std::result::Result<(String, String), String>)> {
    let ok = |v: &str, t: &str| Ok((v.to_string(), t.to_string()));
    let a = || Ok((format!("{{{A}}}"), A.to_string()));
    let cs0019 = |l: &str, r: &str| Err(format!("Operator '??' cannot be applied to operands of type '{l}' and '{r}'"));
    vec![
        ("A_class??test_null", a()),
        ("test_null??A_class", a()),
        // A null answer is a null of the result type.
        ("test_null??test_null", ok("null", A)),
        ("test_null??test_null??A_class", a()),
        ("A_class??test_null??test_null", a()),
        ("test_null??A_class??test_null", a()),
        ("test_null??test_null??test_null", ok("null", A)),
        ("A_class ?? null", a()),
        ("null ?? A_class", a()),
        ("str_null ?? A_class.A", ok("\"A\"", "string")),
        // CS0019: a left operand that can never be null, or two types neither converts to.
        ("A_class??1", cs0019(A, "int")),
        ("1??A_class", cs0019("int", A)),
        ("A_class??test_int", cs0019(A, "int")),
        ("test_int??A_class", cs0019("int", A)),
        ("test_int??test_null", cs0019("int", A)),
        ("test_null??test_int", cs0019(A, "int")),
        ("A_class??test_struct", cs0019(A, STRUCT)),
        ("test_struct??A_class", cs0019(STRUCT, A)),
        ("test_null??test_struct", cs0019(A, STRUCT)),
        ("test_struct??test_null", cs0019(STRUCT, A)),
        ("test_struct??test_struct", cs0019(STRUCT, STRUCT)),
        ("A_class??test_decimal", cs0019(A, "decimal")),
        ("test_decimal??A_class", cs0019("decimal", A)),
        ("test_null??test_decimal", cs0019(A, "decimal")),
        ("test_decimal??test_null", cs0019("decimal", A)),
        ("A_string.ToString()??test_struct", cs0019("string", STRUCT)),
        ("test_struct??A_string.ToString()", cs0019(STRUCT, "string")),
        ("\"first\".ToString()??test_struct", cs0019("string", STRUCT)),
        ("test_struct??\"first\".ToString()", cs0019(STRUCT, "string")),
        ("test_null??\"first\".ToString()", cs0019(A, "string")),
        ("\"first\".ToString()??test_null", cs0019("string", A)),
        ("test_null??str_null", cs0019(A, "string")),
        ("A_class??B_class", cs0019(A, B)),
        ("B_class??A_class", cs0019(B, A)),
        ("B_class??str_null", cs0019(B, "string")),
        ("str_null??B_class", cs0019("string", B)),
    ]
}

/// Every null-conditional and `??` expression above, in every mode.
#[test]
fn null_conditional_and_coalesce_answer_as_the_compiler_does() {
    for mode in ["never", "onRequest", "always"] {
        let s = Stop::at(mode);
        for (expression, expected) in null_conditional().into_iter().chain(coalesce()) {
            assert_eq!(s.answer(expression), expected, "{mode}: {expression}");
        }
    }
}

/// `??` evaluates its right operand only when the left is null (§12.12): a right operand
/// that would fail is not reached when the left has a value, and is when it does not. Its
/// type, which the rule needs either way, is read from declarations.
#[test]
fn coalesce_evaluates_the_right_operand_only_when_it_is_needed() {
    let s = Stop::at("onRequest");
    let a = Ok((format!("{{{A}}}"), A.to_string()));
    // `test_null.A` would throw; it is never read.
    assert_eq!(s.answer("A_class ?? (test_null.A == null ? A_class : A_class)"), Err(
        "'A_class ?? (test_null.A == null ? A_class : A_class)' is not evaluated: '(test_null.A == null ? A_class : A_class)' is evaluated only when the left operand is null, and its type is not worked out without evaluating it".to_string()
    ));
    assert_eq!(s.answer("A_class ?? conditional_access_null.member.i"), Err(format!("Operator '??' cannot be applied to operands of type '{A}' and 'int'")));
    assert_eq!(s.answer("A_class ?? test_null"), a);
    // When the left is null the right is evaluated, and its failure is the answer.
    assert_eq!(s.answer("test_null ?? conditional_array_null[0]"), threw("test_null ?? conditional_array_null[0]", "System.NullReferenceException"));
}

/// Two `string` locals that hold null are `string`s to `+`: concatenation, "" -- the row the
/// Phase 1 sentence answered. The `null` literal twice has no type and stays refused.
#[test]
fn a_null_string_operand_is_a_string() {
    let s = Stop::at("never");
    let ok = |v: &str, t: &str| Ok((v.to_string(), t.to_string()));
    assert_eq!(s.answer("testString1 + testString1"), ok("\"\"", "string"));
    assert_eq!(s.answer("testString1 + testString2"), ok("\"test\"", "string"));
    assert_eq!(s.answer("testString1 == null"), ok("true", "bool"));
    assert_eq!(s.answer("testString1 == testString1"), ok("true", "bool"));
    assert_eq!(s.answer("str_null ?? str_null"), ok("null", "string"));
    assert!(s.answer("null + null").is_err());
}

/// The type of a short-circuited chain through an indexer (the getter's declared return
/// type) and a generic method (its return type under the type argument written), as
/// `nc-evalarraysindexers` and `nc-generic` ask them.
#[test]
fn a_short_circuit_is_typed_through_an_indexer_and_a_generic_method() {
    let ok = |v: &str, t: &str| Ok((v.to_string(), t.to_string()));
    let s = Stop::in_project("ported/VSCodeTestEvalArraysIndexers", "BREAK1", "never");
    assert_eq!(s.answer("sinull?[0]"), ok("null", "int?"));
    assert_eq!(s.answer("siq?[0]"), ok("null", "int?"));
    assert_eq!(s.answer("simpleInt?[1]"), ok("11", "int?"));
    drop(s);
    let s = Stop::in_project("ported/VSCodeTestGeneric", "BREAK1", "never");
    assert_eq!(s.answer("uninitialized?.uninitialized?.test3<string>('c',456,\"cde\")"), ok("null", "string"));
    assert_eq!(s.answer("testnested.uninitialized?.test3<string>('c',456,\"cde\")"), ok("null", "string"));
    assert_eq!(s.answer("uninitialized.uninitialized?.test3<string>('c',456,\"cde\")"), threw_as("uninitialized.uninitialized?.test3<string>('c',456,\"cde\")", "System.NullReferenceException", "string"));
}

/// A call through a type's static that reads null where the type declares a static
/// constructor (`MethodCallTest2.member1`, at `nc-evaluate`'s `BREAK11`, before anything has
/// touched the type): under `never` the doubt is the answer, a refusal that says the
/// initializer may not have run -- not a `NullReferenceException` presented as the program's
/// (`EVALUATOR.md` section 8 questions 3 and 4). Until 2026-10-26 the `Type.field` path
/// (`binder::through_type`) dropped the root's note, and a throw was presented. Under
/// `onRequest` the same read is offered, the expansion running the initializer.
#[test]
fn a_call_through_a_types_doubted_static_is_not_presented_as_a_throw() {
    let s = Stop::in_project(PROJECT, "BREAK11", "never");
    for expression in ["MethodCallTest2.member1.Calc2()", "VSCodeTestEvaluate.MethodCallTest2.member1.Calc2()"] {
        let said = match s.eval(expression) {
            Err(e) => e.to_string(),
            Ok(v) => panic!("{expression} under never was answered, not refused: {v:?}"),
        };
        assert!(
            said.contains("'member1' is a static field of 'VSCodeTestEvaluate.MethodCallTest2', which declares a static constructor")
                && said.contains("will not run a type initializer"),
            "{expression}: {said}"
        );
    }
    drop(s);
    // A Debug Console request under `onRequest` runs the initializer, and the program's
    // answer is 6, which is why presenting the default's NullReferenceException was wrong.
    let s = Stop::in_project(PROJECT, "BREAK11", "onRequest");
    assert_eq!(s.answer("MethodCallTest2.member1.Calc2()"), Ok(("6".to_string(), "int".to_string())));
}

/// An operator over a program type inside a primitive expression: the operand is the call
/// the binder makes, once, and the rest the predefined operator over its result.
#[test]
fn an_operator_over_a_program_type_inside_a_primitive_expression() {
    for mode in ["never", "always"] {
        let s = Stop::at(mode);
        for (expression, value) in [
            ("(testClass + 1) * 2", "110"),
            ("2 * (testClass + 1)", "110"),
            ("(testClass + 1) * (testStruct + 1)", "3025"),
            ("-(testClass + 1)", "-55"),
            ("(testClass + testClass) - 4", "20"),
            ("(testStruct2 - 1) * 2", "1552"),
            ("(testClass ^ 2) + (testStruct ^ 2)", "21"),
            ("1 + testClass + 1", "67"),
        ] {
            assert_eq!(s.answer(expression), Ok((value.to_string(), "int".to_string())), "{mode}: {expression}");
        }
    }
}

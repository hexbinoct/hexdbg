//! `nameof(...)` and `default(T)` (`EVALUATOR.md` section 8, "Built 2026-10-24 ... nameof and
//! default"): two expressions that name something rather than read it. Every expected value
//! and refusal is the .NET 10 compiler's, from a copy of the corpus types compiled and run
//! (2026-10-24); nothing is evaluated or run for either, so every `funcEval` mode answers
//! alike. At `nc-evaluate`'s `BREAK4`, inside `test_this_t.func(int arg_test)`, where a local
//! `this_i` shadows the field of that name.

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
        let one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let project = "ported/VSCodeTestEvaluate";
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
        let breakpoint = LineBreakpoint { line: marker_line(&source, "BREAK4"), ..Default::default() };
        engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![breakpoint] }).unwrap();
        engine.request(Request::ConfigurationDone).unwrap();
        let (_, thread_id) = wait_stopped(&events, Duration::from_secs(60));
        let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
        Stop { engine, _events: events, frame_id: frames[0].id, _one: one }
    }

    fn eval(&self, expression: &str) -> Result<Variable, Error> {
        match self.engine.request(Request::Evaluate { expression: expression.into(), frame_id: Some(self.frame_id), context: EvalContext::Watch }) {
            Ok(Reply::Evaluate(v)) => Ok(v),
            Ok(other) => panic!("unexpected reply {other:?}"),
            Err(e) => Err(e),
        }
    }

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

type Row = (&'static str, std::result::Result<(String, String), String>);

fn table() -> Vec<Row> {
    let ok = |v: &str, t: &str| Ok((v.to_string(), t.to_string()));
    let name = |v: &str| Ok((format!("\"{v}\""), "string".to_string()));
    let refused = |m: &str| Err(m.to_string());
    let no_name = || Err("Expression does not have a name.".to_string());
    vec![
        // nameof: the last identifier, of anything that binds -- a parameter, a local that
        // shadows a field, a field through `this`, a static, a method group, a type, a
        // namespace, a member of a value or of a type.
        ("nameof(arg_test)", name("arg_test")),
        ("nameof(this_i)", name("this_i")),
        ("nameof(this.this_i)", name("this_i")),
        ("nameof(this_static_str)", name("this_static_str")),
        ("nameof(this_static_i)", name("this_static_i")),
        ("nameof(Calc1)", name("Calc1")),
        ("nameof(test_this_t)", name("test_this_t")),
        ("nameof(test_this_t.Calc2)", name("Calc2")),
        ("nameof(test_this_t.this_static_i)", name("this_static_i")),
        ("nameof(VSCodeTestEvaluate.test_this_t)", name("test_this_t")),
        ("nameof(VSCodeTestEvaluate)", name("VSCodeTestEvaluate")),
        ("nameof(this_static_str.Length)", name("Length")),
        ("nameof(String.Empty)", name("Empty")),
        ("nameof(test_struct1_t.field_i1)", name("field_i1")),
        // A constant string, so an operand like any other.
        ("nameof(arg_test) + \"!\"", name("arg_test!")),
        // What C# refuses, in its words.
        ("nameof(nosuch)", refused("The name 'nosuch' does not exist in the current context")),
        (
            "nameof(this.nosuch)",
            refused("'VSCodeTestEvaluate.test_this_t' does not contain a definition for 'nosuch' and no accessible extension method 'nosuch' accepting a first argument of type 'VSCodeTestEvaluate.test_this_t' could be found"),
        ),
        (
            "nameof(arg_test.nosuch)",
            refused("'int' does not contain a definition for 'nosuch' and no accessible extension method 'nosuch' accepting a first argument of type 'int' could be found"),
        ),
        ("nameof(test_this_t.nosuch)", refused("'VSCodeTestEvaluate.test_this_t' does not contain a definition for 'nosuch'")),
        ("nameof(1)", no_name()),
        ("nameof(this)", no_name()),
        ("nameof(Calc1())", no_name()),
        ("nameof((arg_test))", no_name()),
        // default(T): a primitive's zero, a null of a reference type or a `T?`, a zeroed copy
        // of a struct, read through as any copy is.
        ("default(int)", ok("0", "int")),
        ("default(bool)", ok("false", "bool")),
        ("default(string)", ok("null", "string")),
        ("default(char)", ok("0 '\\0'", "char")),
        ("default(decimal)", ok("0", "decimal")),
        ("default(double)", ok("0", "double")),
        ("default(long)", ok("0", "long")),
        ("default(int?)", ok("null", "int?")),
        ("default(object)", ok("null", "object")),
        ("default(test_this_t)", ok("null", "VSCodeTestEvaluate.test_this_t")),
        ("default(test_struct1_t)", ok("{VSCodeTestEvaluate.test_struct1_t}", "VSCodeTestEvaluate.test_struct1_t")),
        ("default(test_struct1_t).field_i1", ok("0", "int")),
        ("default(test_this_t).this_i", threw("default(test_this_t).this_i", "System.NullReferenceException")),
        // The literal takes its type from a cast, or from the other operand of `==`/`!=`.
        ("(int)default", ok("0", "int")),
        ("(long)default", ok("0", "long")),
        ("(string)default", ok("null", "string")),
        ("this_i == default", ok("false", "bool")),
        ("arg_test != default", ok("true", "bool")),
        ("this_static_str == default", ok("false", "bool")),
        ("default(int) + 1", ok("1", "int")),
        ("default(string) ?? \"none\"", ok("\"none\"", "string")),
        ("default(string) == null", ok("true", "bool")),
        // ...and from nothing else.
        ("default", refused("There is no target type for the default literal.")),
        ("-default", refused("There is no target type for the default literal.")),
        ("true && default", refused("There is no target type for the default literal.")),
        ("default + 1", refused("Operator '+' cannot be applied to operand 'default'")),
        ("arg_test < default", refused("Operator '<' cannot be applied to operand 'default'")),
        ("default == default", refused("Operator '==' is ambiguous on operands 'default' and 'default'")),
    ]
}


/// A throw is an answer (`EVALUATOR.md` section 8 question 4): the expression and the
/// exception named, the exception's type as the type.
fn threw(expression: &str, exception: &str) -> std::result::Result<(String, String), String> {
    Ok((format!("'{expression}' threw an exception of type '{exception}'"), exception.to_string()))
}
#[test]
fn nameof_and_default_are_csharps_in_every_mode() {
    for mode in ["never", "onRequest", "always"] {
        let stop = Stop::at(mode);
        for (expression, expected) in table() {
            assert_eq!(stop.answer(expression), expected, "{expression} under {mode}");
        }
        // A namespace member no loaded module declares: C# would answer `Console` (the
        // assembly is referenced) and CS0234 for `nosuch`; the stop has not loaded
        // System.Console, so neither is claimed.
        let err = stop.answer("nameof(System.Console)").unwrap_err();
        assert!(err.contains("no module the program has loaded declares"), "{mode}: {err}");
        // The struct copy expands to its zeroed field.
        let v = stop.eval("default(test_struct1_t)").unwrap();
        assert!(v.reference != 0, "{mode}: a zeroed copy expands");
    }
}

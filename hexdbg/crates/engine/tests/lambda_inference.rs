//! Generic method type inference with a lambda argument (C# §12.6.3), found 2026-10-26 on
//! corpus `Linq`, two defects each refused "The type arguments for method ... cannot be
//! inferred" (CS0411) where the C# compiler infers:
//!
//! * **an array parameter** (`Array.FindIndex<T>(T[], Predicate<T>)`): the first phase did not
//!   descend `T[]` against the argument's `decimal[]`, so `T` stayed unfixed and the lambda
//!   could never be typed (§12.6.3.9/.10 infer from an array of the same rank by its element);
//! * **a call in the lambda body** (`Select<TSource, TResult>` with `p => p.ToString()`): the
//!   second phase's output type inference (§12.6.3.7) typed a body's operators and member
//!   chains but not a method call, so `TResult` stayed unfixed.
//!
//! Every expected value is the .NET 10 compiler's inference and runtime's answer, from the
//! corpus program's own locals and a scratch program over the same values (2026-10-26).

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
        let dll = built("Linq");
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
        let source = repo_root().join("difftest/corpus/Linq/Program.cs");
        let breakpoint = LineBreakpoint { line: marker_line(&source, "linq"), ..Default::default() };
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
            Ok(v) => Ok((v.value, v.type_name)),
            Err(e) => Err(e.to_string()),
        }
    }

    fn check(&self, mode: &str, table: &[(&str, &str, &str)]) {
        for (expression, value, ty) in table {
            assert_eq!(self.answer(expression), Ok((value.to_string(), ty.to_string())), "{expression} under {mode}");
        }
    }
}

impl Drop for Stop {
    fn drop(&mut self) {
        let _ = self.engine.request(Request::Disconnect { terminate: true });
    }
}

/// `T` from a `T[]` argument, then the lambda checked against `Predicate<T>`. `Array`'s
/// loops build no iterator, so every mode answers alike.
#[test]
fn a_type_argument_is_inferred_from_an_array_argument() {
    let table: &[(&str, &str, &str)] = &[
        ("Array.FindIndex(prices, p => p > 2)", "1", "int"),
        ("Array.FindIndex(words, w => w.Length > 3)", "0", "int"),
        ("Array.Exists(prices, p => p == 10)", "true", "bool"),
        ("Array.FindLastIndex(words, w => w.Length == 2)", "3", "int"),
        ("Array.TrueForAll(prices, p => p > 1)", "true", "bool"),
    ];
    for mode in ["never", "onRequest", "always"] {
        let stop = Stop::at(mode);
        stop.check(mode, table);
    }
}

/// `TResult` from the declaration a call in the lambda body binds to: `ToString()` on a
/// decimal or int parameter (its framework struct's), a user's method on a class parameter,
/// and a member read off a call's result. Each builds a `Select` iterator, so it answers under
/// `onRequest` and `always`; under `never` it binds and stops at the iterator's own wall.
#[test]
fn a_call_in_a_lambda_body_is_typed_for_output_inference() {
    let table: &[(&str, &str, &str)] = &[
        ("prices.Select(p => p.ToString()).First()", "\"1.5\"", "string"),
        ("prices.Select(p => p.ToString()).Last()", "\"10\"", "string"),
        ("nums.Select(n => n.ToString()).First()", "\"5\"", "string"),
        ("nums.Select(n => n.ToString()).Last()", "\"7\"", "string"),
        ("nums.Select(n => n.ToString()).Count()", "5", "int"),
        ("nums.Select(n => n.ToString().Length).Sum()", "5", "int"),
        ("people.Select(p => p.IsOlderThan(30)).First()", "true", "bool"),
        ("people.Select(p => p.Name.ToString()).First()", "\"Ann\"", "string"),
    ];
    for mode in ["never", "onRequest", "always"] {
        let stop = Stop::at(mode);
        if mode == "never" {
            for (expression, ..) in table {
                let err = stop.answer(expression).unwrap_err();
                assert!(!err.contains("cannot be inferred"), "{expression} under {mode}: {err}");
                assert!(err.contains("CurrentManagedThreadId"), "{expression} under {mode}: {err}");
            }
        } else {
            stop.check(mode, table);
            // Binds (`TResult` is `int`, `Int32.CompareTo(int)`'s return) and then stops at a
            // recorded wall that is not inference's: a method other than `ToString()` on an int
            // the evaluation computed. .NET 10 answers 0.
            let err = stop.answer("nums.Select(n => n.CompareTo(5)).Sum()").unwrap_err();
            assert!(err.contains("'CompareTo' would have to run against a computed int, and only ToString() is answered"), "{mode}: {err}");
        }
    }
}

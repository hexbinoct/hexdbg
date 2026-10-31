//! Lifted operators (C# §12.4.8), built 2026-10-26: an operator over a `T?` -- a
//! `Nullable<T>` local, or a lambda's `int?` parameter -- is the lifted form of `T`'s. Every
//! row was compiled and run with the .NET 10 SDK on a copy of the corpus locals; the
//! refusals are the compiler's sentences (CS0019, CS0023, CS0173) and the runtime's
//! (`InvalidOperationException`'s "Nullable object must have a value."). Before, each was the
//! Phase 1 catch-all, and `maybes.Where(m => m > 100).Max()` refused at its `int?` parameter.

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
    fn at(corpus: &str, marker: &str, mode: &str) -> Stop {
        let one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let dll = built(corpus);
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
        let source = repo_root().join(format!("difftest/corpus/{corpus}/Program.cs"));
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

    /// Each row: the value and type, or `Err` with the refusal's sentence.
    fn check(&self, rows: &[(&str, Result<(&str, &str), &str>)], mode: &str) {
        for (expression, want) in rows {
            let got = self.eval(expression);
            match (want, got) {
                (Ok(want), Ok(v)) => assert_eq!((v.value.as_str(), v.type_name.as_str()), *want, "{expression} under {mode}"),
                (Err(want), Err(e)) => assert!(e.to_string().contains(want), "{expression} under {mode}: {e}"),
                (want, got) => panic!("{expression} under {mode}: wanted {want:?}, got {got:?}"),
            }
        }
    }
}

impl Drop for Stop {
    fn drop(&mut self) {
        let _ = self.engine.request(Request::Disconnect { terminate: true });
    }
}

/// Corpus `Generics`: `int? someInt = 7`, `int? noneInt = null`. Nothing here runs code, so
/// every mode answers alike.
#[test]
fn an_operator_over_a_nullable_local_is_lifted() {
    let rows: &[(&str, Result<(&str, &str), &str>)] = &[
        ("someInt > 3", Ok(("true", "bool"))),
        ("someInt + 1", Ok(("8", "int?"))),
        ("noneInt + 1", Ok(("null", "int?"))),
        ("someInt == 7", Ok(("true", "bool"))),
        ("noneInt == null", Ok(("true", "bool"))),
        ("someInt != null", Ok(("true", "bool"))),
        ("noneInt > 3", Ok(("false", "bool"))),
        ("someInt < noneInt", Ok(("false", "bool"))),
        ("-someInt", Ok(("-7", "int?"))),
        ("~someInt", Ok(("-8", "int?"))),
        ("someInt * 2 > 10", Ok(("true", "bool"))),
        ("someInt + 1.5", Ok(("8.5", "double?"))),
        ("someInt == noneInt", Ok(("false", "bool"))),
        ("noneInt == noneInt", Ok(("true", "bool"))),
        ("noneInt >= noneInt", Ok(("false", "bool"))),
        ("noneInt / 0", Ok(("null", "int?"))),
        // A throw is answered as one (the throw presentation, 2026-10-26).
        // Typed `int?` (C#'s lifted `/`) since 2026-10-31, the throw-type walk's lifted rules.
        ("someInt / 0", Ok(("'someInt / 0' threw an exception of type 'System.DivideByZeroException'", "int? {System.DivideByZeroException}"))),
        // `??` (§12.15): `A0` when the right converts to it, else `B`.
        ("someInt ?? 0", Ok(("7", "int"))),
        ("noneInt ?? 5", Ok(("5", "int"))),
        ("someInt ?? 2L", Ok(("7", "long"))),
        ("noneInt ?? null", Ok(("null", "int?"))),
        // The explicit nullable conversion unwraps, and throws with nothing to unwrap.
        ("(int)someInt", Ok(("7", "int"))),
        ("(int)noneInt", Ok(("'(int)noneInt' threw an exception of type 'System.InvalidOperationException'", "int {System.InvalidOperationException}"))),
        ("default(int?)", Ok(("null", "int?"))),
        ("someInt == default", Ok(("false", "bool"))),
        ("noneInt == default", Ok(("true", "bool"))),
        ("true ? someInt : 0", Ok(("7", "int?"))),
        ("false ? someInt : 0L", Err("Type of conditional expression cannot be determined because there is no implicit conversion between 'int?' and 'long'")),
        ("someInt && true", Err("Operator '&&' cannot be applied to operands of type 'int?' and 'bool'")),
        ("!someInt", Err("Operator '!' cannot be applied to operand of type 'int?'")),
    ];
    for mode in ["never", "always"] {
        Stop::at("Generics", "generics", mode).check(rows, mode);
    }
}

/// A cast to a primitive's `T?` (§10.6, built 2026-10-26): the explicit and implicit nullable
/// conversions, from a `T?` local, a constant and the `null` literal. Until then the binder's
/// cast root took it first and refused it as a cast to a value type. Each row compiled and run
/// with the .NET 10 SDK; the refusals are the compiler's CS0030, which names both sides as
/// written, and is asked of the types even where there is no value to convert.
#[test]
fn a_cast_to_a_nullable_primitive_is_a_nullable_conversion() {
    let rows: &[(&str, Result<(&str, &str), &str>)] = &[
        ("(long?)someInt", Ok(("7", "long?"))),
        ("(int?)5", Ok(("5", "int?"))),
        ("(int?)null", Ok(("null", "int?"))),
        ("(long?)noneInt", Ok(("null", "long?"))),
        ("(double?)someInt", Ok(("7", "double?"))),
        ("(byte?)someInt", Ok(("7", "byte?"))),
        ("(int?)2.9", Ok(("2", "int?"))),
        ("(int?)7L", Ok(("7", "int?"))),
        ("(decimal?)someInt", Ok(("7", "decimal?"))),
        ("(int?)someInt + 1", Ok(("8", "int?"))),
        ("(int?)\"x\"", Err("Cannot convert type 'string' to 'int?'")),
        ("(int?)true", Err("Cannot convert type 'bool' to 'int?'")),
        ("(bool?)someInt", Err("Cannot convert type 'int?' to 'bool?'")),
        ("(bool?)noneInt", Err("Cannot convert type 'int?' to 'bool?'")),
        // `GetValueOrDefault` on a local is the binder's call on the program's `Nullable<int>`,
        // interpreted; pinned here beside the lambda parameter's own reading below.
        ("someInt.GetValueOrDefault()", Ok(("7", "int"))),
        ("noneInt.GetValueOrDefault()", Ok(("0", "int"))),
        ("noneInt.GetValueOrDefault(5)", Ok(("5", "int"))),
        ("someInt.GetValueOrDefault(5)", Ok(("7", "int"))),
        ("noneInt.GetValueOrDefault() + 1", Ok(("1", "int"))),
    ];
    for mode in ["never", "always"] {
        Stop::at("Generics", "generics", mode).check(rows, mode);
    }
}

/// A `T?` passed on to a call that takes one (built 2026-10-26): `Nullable.Compare<T>(T?, T?)`
/// infers `T` from a `U?` argument by its `U` (§12.6.3; it was CS0411), a `T` or a computed
/// `T?` reaches a `T?` parameter by the implicit nullable conversion (§10.6.1) as the
/// `Nullable<T>` the interpretation makes, and the compiler's CS1503/CS0411 otherwise. The
/// interpretation runs `Comparer<int>.Default`'s type initializer only under `always`, so a
/// row reaching it (two values to compare) is asked there; `never` answers the rest alike.
#[test]
fn a_nullable_is_passed_on_to_a_call_taking_one() {
    let rows: &[(&str, Result<(&str, &str), &str>)] = &[
        ("Nullable.Compare(someInt, noneInt)", Ok(("1", "int"))),
        ("Nullable.Compare(noneInt, someInt)", Ok(("-1", "int"))),
        ("Nullable.Compare(noneInt, null)", Ok(("0", "int"))),
        ("Nullable.Compare(-someInt, noneInt ?? null)", Ok(("1", "int"))),
        ("Nullable.Equals(someInt, noneInt)", Ok(("false", "bool"))),
        ("Nullable.Compare(someInt, 3L)", Err("argument 2: cannot convert from 'long' to 'int?'")),
        ("Nullable.Compare(3, 4)", Err("The type arguments for method 'System.Nullable.Compare' cannot be inferred from the usage")),
    ];
    for mode in ["never", "always"] {
        Stop::at("Generics", "generics", mode).check(rows, mode);
    }
    let compared: &[(&str, Result<(&str, &str), &str>)] = &[
        ("Nullable.Compare(someInt, 3)", Ok(("1", "int"))),
        ("Nullable.Compare(someInt + 1, someInt)", Ok(("1", "int"))),
        ("Nullable.Compare((long?)someInt, 9L)", Ok(("-1", "int"))),
        ("Nullable.Equals(someInt + 0, 7)", Ok(("true", "bool"))),
    ];
    Stop::at("Generics", "generics", "always").check(compared, "always");
}

/// Corpus `Linq`: `maybes`, an `int?[]` of 4, null, 8. A lambda's `int?` parameter is a
/// lifted operand, with `HasValue` and `Value`; `Where` reaches `CurrentManagedThreadId`,
/// so `never` refuses at that wall as for every LINQ chain, and the Repl context runs it under
/// `onRequest`.
#[test]
fn a_nullable_lambda_parameter_is_lifted() {
    let rows: &[(&str, Result<(&str, &str), &str>)] = &[
        // `maybesNoneMax`, the corpus program's own: Max over nothing.
        ("maybes.Where(m => m > 100).Max()", Ok(("null", "int?"))),
        ("maybes.Where(m => m > 4).Max()", Ok(("8", "int?"))),
        ("maybes.Where(m => m == null).Count()", Ok(("1", "int"))),
        ("maybes.Where(m => m != null).Count()", Ok(("2", "int"))),
        ("maybes.Where(m => m < 5).Count()", Ok(("1", "int"))),
        ("maybes.Where(m => m * 2 == 16).Count()", Ok(("1", "int"))),
        ("maybes.Where(m => m + 1 > 5).Count()", Ok(("1", "int"))),
        ("maybes.Where(m => (m ?? 0) < 5).Count()", Ok(("2", "int"))),
        ("maybes.Where(m => m > 4 || m == null).Count()", Ok(("2", "int"))),
        ("maybes.Where(m => m.HasValue).Count()", Ok(("2", "int"))),
        ("maybes.Where(m => m.HasValue && m.Value > 4).Count()", Ok(("1", "int"))),
        // The program's own answer is the throw.
        // A throw in the lambda's body is raised where the delegate was invoked
        // (`cil::Memory::delegate_threw`), so the whole expression threw, as in the program.
        (
            "maybes.Where(m => m.Value > 4).Count()",
            // `int`: `Count<int?>` inferred over the static types since 2026-10-31.
            Ok(("'maybes.Where(m => m.Value > 4).Count()' threw an exception of type 'System.InvalidOperationException'", "int {System.InvalidOperationException}")),
        ),
        // `GetValueOrDefault()` and `GetValueOrDefault(x)` (2026-10-26): the value, else the
        // zero, else `x` converted to `int`; the compiler's CS1503 and CS1501 otherwise.
        ("maybes.Where(m => m.GetValueOrDefault() > 3).Count()", Ok(("2", "int"))),
        ("maybes.Where(m => m.GetValueOrDefault() == 0).Count()", Ok(("1", "int"))),
        ("maybes.Where(m => m.GetValueOrDefault(9) > 5).Count()", Ok(("2", "int"))),
        ("maybes.Where(m => m.GetValueOrDefault((byte)9) > 5).Count()", Ok(("2", "int"))),
        ("maybes.Where(m => m.GetValueOrDefault(5L) > 3).Count()", Err("Argument 1: cannot convert from 'long' to 'int'")),
        ("maybes.Where(m => m.GetValueOrDefault(null) > 3).Count()", Err("Argument 1: cannot convert from '<null>' to 'int'")),
        ("maybes.Where(m => m.GetValueOrDefault(1, 2) > 3).Count()", Err("No overload for method 'GetValueOrDefault' takes 2 arguments")),
        // A `T?` parameter passed on to a call taking `T?` (2026-10-26), as itself and
        // computed; `16L` does not reach `int?` once `T` is `int` (CS1503).
        ("maybes.Where(m => Nullable.Equals(m, 8)).Count()", Ok(("1", "int"))),
        ("maybes.Where(m => Nullable.Compare(m, 5) > 0).Count()", Ok(("1", "int"))),
        ("maybes.Where(m => Nullable.Compare(m, null) == 0).Count()", Ok(("1", "int"))),
        ("maybes.Where(m => Nullable.Compare(m + 1, 5) == 0).Count()", Ok(("1", "int"))),
        ("maybes.Where(m => Nullable.Compare(m * 2, 16L) == 0).Count()", Err("argument 2: cannot convert from 'long' to 'int?'")),
    ];
    for mode in ["onRequest", "always"] {
        Stop::at("Linq", "linq", mode).check(rows, mode);
    }
}

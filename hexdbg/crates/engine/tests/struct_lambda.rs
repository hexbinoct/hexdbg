//! A lambda parameter that is a struct the program passes by value -- a `DateTime`, a user's
//! struct -- read as the copy the interpretation holds (2026-10-26). It arrived at
//! `DebuggeeMemory::lambda_arg` as a `Value::Struct` with neither of a lambda parameter's two
//! readings (a C# primitive, a live value) and was refused by its type's name; now its members
//! are the copy's (`getter::copy_member`), a call binds on it, and an operator over it is the
//! one its type declares. A copy is read-only, as the user decided for every copy. Every
//! expected value is the .NET 10 runtime's, from corpus `Linq`'s own locals and a scratch
//! program over the same values.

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
                // `DateTime` answers in the debuggee's culture: the Linux boxes run invariant, the Mac its
                // own (`02/01/2026 12:00:00\u{202f}AM`); the rows below are the invariant culture's.
                env: vec![("DOTNET_SYSTEM_GLOBALIZATION_INVARIANT".into(), "1".into())],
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

/// A `DateTime` and a user's struct as a lambda parameter, read through the copy: `d.Year` and
/// `d.Month` (properties of `DateTime`, their getters interpreted against the copy), `s.X` (an
/// auto-property's backing field), `s.Total` (a computed property), `s.Dot(s)` (a call on the
/// copy taking the copy), and `d > dates[0]` / `s > spots[0]` (the operator each type
/// declares, over the copy and a struct the program holds). `List<T>.FindIndex` builds no
/// iterator, so every mode answers alike; `Where`/`Select` need the iterator's
/// `CurrentManagedThreadId` (`onRequest` and `always`).
#[test]
fn a_struct_lambda_parameter_is_read_through_its_copy() {
    let every_mode: &[(&str, &str, &str)] = &[
        ("dates.FindIndex(d => d.Year == 2025)", "0", "int"),
        ("dates.FindIndex(d => d.Month == 1)", "2", "int"),
        ("dates.FindIndex(d => d > dates[0])", "2", "int"),
        ("dates.FindLastIndex(d => d < dates[2])", "1", "int"),
        ("spots.FindIndex(s => s.X > 3)", "1", "int"),
        ("spots.FindIndex(s => s.Y == 7)", "2", "int"),
        ("spots.FindIndex(s => s.Total == 11)", "2", "int"),
        ("spots.FindIndex(s => s.Dot(s) > 50)", "2", "int"),
        ("spots.FindIndex(s => s > spots[0])", "1", "int"),
        ("spots.Exists(s => s.X * s.Y == 28)", "true", "bool"),
        ("spots.TrueForAll(s => s.Total > 2)", "true", "bool"),
    ];
    let iterators: &[(&str, &str, &str)] = &[
        ("spots.Where(s => s.X > 3).Sum(s => s.Y)", "8", "int"),
        ("dates.Select(d => d.Month).Sum()", "9", "int"),
        ("spots.Select(s => s.Total).Max()", "11", "int"),
    ];
    for mode in ["never", "onRequest", "always"] {
        let stop = Stop::at(mode);
        stop.check(mode, every_mode);
        if mode != "never" {
            stop.check(mode, iterators);
        }
        // A body that answers the copy itself goes back to the iterator as the struct it is
        // (2026-10-26, `a_lambda_answers_a_struct_as_the_copy_it_holds` below).
        if mode != "never" {
            assert_eq!(stop.answer("spots.Select(s => s).Count()"), Ok(("3".to_string(), "int".to_string())), "{mode}");
        }
        // A member the type does not have is C#'s CS1061, not a guess.
        let err = stop.answer("spots.FindIndex(s => s.Z > 3)").unwrap_err();
        assert!(err.contains("'Z'"), "{mode}: {err}");
    }
}

/// A decimal member of a struct copy -- a stored field (`Fee`) and a computed property
/// (`Price`, its getter interpreted against the copy) -- is the decimal it is, as a decimal
/// local or parameter is: compared, summed, and matched by a pattern. A pattern's constant
/// converts to the operand's type (C# §11.2.2), so `s.Price is > 10` and `p is > 2` over a
/// `decimal[]` convert `10` and `2` to `decimal`; until 2026-10-26 a lambda-rooted operand had
/// no static type, the `int` constant kept its own, and the pattern answered a wrong `false`
/// (`-1` from `FindIndex`). .NET 10's answers, in every mode.
#[test]
fn a_decimal_member_of_a_copy_is_a_decimal_and_a_pattern_converts_to_it() {
    let table: &[(&str, &str, &str)] = &[
        ("spots.FindIndex(s => s.Price > 10)", "1", "int"),
        ("spots.FindIndex(s => s.Fee > 1)", "2", "int"),
        ("spots.FindIndex(s => s.Price + s.Fee > 11)", "1", "int"),
        ("spots.Exists(s => s.Price * 2 == 30)", "true", "bool"),
        ("spots.Sum(s => s.Price)", "27.5", "decimal"),
        ("spots.Max(s => s.Price)", "15.0", "decimal"),
        ("spots.FindIndex(s => s.Price is > 10)", "1", "int"),
        ("spots.FindIndex(s => s.Price is 15)", "1", "int"),
        ("spots.FindIndex(s => s.Fee is 1.75m)", "2", "int"),
        ("spots.FindIndex(s => s.Price switch { > 10 => true, _ => false })", "1", "int"),
        ("Array.FindIndex(prices, p => p is > 2)", "1", "int"),
        ("Array.FindIndex(prices, p => p is 10)", "2", "int"),
        ("Array.FindIndex(bigs, b => b is > 4 and < 6)", "1", "int"),
        ("ratios.FindIndex(r => r is > 2)", "1", "int"),
        ("spots.FindIndex(s => s is { X: > 3 })", "1", "int"),
        ("dates.FindIndex(d => d.Year is 2026)", "2", "int"),
    ];
    let iterators: &[(&str, &str, &str)] = &[
        ("spots.Select(s => s.Price).Sum()", "27.5", "decimal"),
        ("spots.Select(s => s.Fee).Max()", "1.75", "decimal"),
        ("spots.Where(s => s.Fee > 0.25m).Sum(s => s.Price)", "12.5", "decimal"),
    ];
    for mode in ["never", "onRequest", "always"] {
        let stop = Stop::at(mode);
        stop.check(mode, table);
        if mode != "never" {
            stop.check(mode, iterators);
        }
        // The compiler's CS0029 for a constant that does not convert to the operand's type.
        let err = stop.answer("Array.FindIndex(prices, p => p is \"x\")").unwrap_err();
        assert!(err.contains("Cannot implicitly convert type 'string' to 'decimal'"), "{mode}: {err}");
    }
}

/// An operator over a struct copy nested inside `&&`, `||`, `!` and `?:` -- the one its type
/// declares, bound and run by the binder as at the root, its `bool` an operand of the rest --
/// in a lambda body and over locals alike (2026-10-26; the fold handed the whole expression
/// back, and nothing bound `&&` over what the operator answered). .NET 10's answers.
#[test]
fn an_operator_over_a_copy_nests_inside_logical_operators() {
    let table: &[(&str, &str, &str)] = &[
        ("spots.FindIndex(s => s > spots[0] && s.X > 3)", "1", "int"),
        ("spots.FindIndex(s => s.X > 5 && s > spots[0])", "1", "int"),
        ("spots.FindIndex(s => s > spots[1] || s.X > 5)", "1", "int"),
        ("spots.FindIndex(s => !(s > spots[0]))", "0", "int"),
        ("spots.FindIndex(s => s > spots[0] ? s.Y == 7 : false)", "2", "int"),
        ("dates.FindIndex(d => d > dates[0] && d.Month == 1)", "2", "int"),
        ("dates.FindLastIndex(d => d < dates[0] || d.Year == 2026)", "2", "int"),
        ("spots[1] > spots[0] && spots[1].X > 3", "true", "bool"),
        ("spots[0] > spots[1] || spots[2] > spots[1]", "true", "bool"),
        ("dates[2] > dates[0] && dates.Count == 3", "true", "bool"),
        ("(spots[1] > spots[0]) == true", "true", "bool"),
        ("spots[1] > spots[0] ? 1 : 2", "1", "int"),
    ];
    for mode in ["never", "onRequest", "always"] {
        let stop = Stop::at(mode);
        stop.check(mode, table);
        if mode != "never" {
            stop.check(mode, &[("spots.Where(s => s > spots[0] && s.X < 5).Sum(s => s.Y)", "7", "int")]);
        }
        // C#'s CS0019 over what the operator answers, and CS1061 on the other side.
        assert_eq!(stop.answer("spots[1] > spots[0] && 5"), Err("Operator '&&' cannot be applied to operands of type 'bool' and 'int'".to_string()), "{mode}");
        let err = stop.answer("spots.FindIndex(s => s > spots[0] && s.Z > 3)").unwrap_err();
        assert!(err.contains("'Linq.Spot' does not contain a definition for 'Z'"), "{mode}: {err}");
    }
}

/// A lambda that answers a struct -- its parameter held as a copy (`s => s`, `d => d`), or a
/// struct a chain from one comes to (`d => d.Date`, `d => d.AddDays(1)`) -- hands it to the
/// iterator the evaluation built as the value its delegate returns, and what the chain ends
/// at is shown as a copy, read-only as every copy is (2026-10-26; refused by name until then).
/// Each builds a `Select` iterator, so it answers under `onRequest` and `always`. .NET 10's
/// answers (`DateTime` in the invariant culture the launch pins).
#[test]
fn a_lambda_answers_a_struct_as_the_copy_it_holds() {
    let table: &[(&str, &str, &str)] = &[
        ("spots.Select(s => s).First()", "{Linq.Spot}", "Linq.Spot"),
        ("spots.Select(s => s).First().X", "1", "int"),
        ("spots.Select(s => s).Last().Price", "10.0", "decimal"),
        ("spots.Select(s => s).First().Total", "3", "int"),
        ("spots.Where(s => s.X > 3).Select(s => s).First().Y", "1", "int"),
        ("spots.Select(s => (s)).Max(s => s.Total)", "11", "int"),
        ("dates.Select(d => d).Last()", "{01/02/2026 00:00:00}", "System.DateTime"),
        ("dates.Select(d => d).First().Year", "2025", "int"),
        ("dates.Select(d => d).Max()", "{01/02/2026 00:00:00}", "System.DateTime"),
        ("dates.Select(d => d.Date).First().Day", "9", "int"),
        ("dates.Select(d => d.AddDays(1)).First().Day", "10", "int"),
    ];
    for mode in ["never", "onRequest", "always"] {
        let stop = Stop::at(mode);
        if mode == "never" {
            let err = stop.answer("spots.Select(s => s).First()").unwrap_err();
            assert!(err.contains("CurrentManagedThreadId"), "{mode}: {err}");
            continue;
        }
        stop.check(mode, table);
    }
}

/// A method other than `ToString()` of a C# primitive the evaluation holds -- a lambda's `int`
/// parameter, an element read as a number, a literal -- bound on its framework struct
/// (`System.Int32`) and its CoreLib body interpreted with the value as `this` (2026-10-26; "only
/// ToString() is answered on an int the evaluation computed" until then). Overloads resolve as
/// the compiler's do: `7.Equals(7L)` is `Equals(object)` and false. Nothing is made or run in
/// the program. .NET 10's answers, in every mode for the rows that build no iterator.
#[test]
fn a_method_of_a_computed_primitive_runs_its_corelib_body() {
    let table: &[(&str, &str, &str)] = &[
        ("nums.FindIndex(n => n.CompareTo(5) > 0)", "2", "int"),
        ("nums.FindIndex(n => n.Equals(9))", "2", "int"),
        ("nums.Exists(n => n.GetHashCode() == 7)", "true", "bool"),
        ("nums[2].CompareTo(5)", "1", "int"),
        ("7.CompareTo(5)", "1", "int"),
        ("7.Equals(7L)", "false", "bool"),
        ("true.CompareTo(false)", "1", "int"),
        ("'a'.CompareTo('b')", "-1", "int"),
        ("2.5m.GetHashCode()", "65561", "int"),
        ("Array.FindIndex(bigs, b => b.CompareTo(6L) > 0)", "0", "int"),
        ("ratios.FindIndex(r => r.CompareTo(1.0) > 0)", "1", "int"),
    ];
    let iterators: &[(&str, &str, &str)] = &[
        ("nums.Select(n => n.CompareTo(5)).Sum()", "0", "int"),
        ("nums.Select(n => n.Equals(5)).First()", "true", "bool"),
        ("nums.Select(n => n.GetHashCode()).Sum()", "25", "int"),
        // A decimal's `CompareTo`/`Equals` inside a lambda body reaches `Type.get_TypeHandle`,
        // a JIT placeholder, in the interpreter (refused so under `never`, below); these two
        // modes make the call in the program instead, as for any refused call.
        ("spots.FindIndex(s => s.Price.Equals(15m))", "1", "int"),
        ("spots.FindIndex(s => s.Price.CompareTo(10m) == 0)", "2", "int"),
        ("Array.FindIndex(prices, p => p.CompareTo(2) > 0)", "1", "int"),
    ];
    for mode in ["never", "onRequest", "always"] {
        let stop = Stop::at(mode);
        stop.check(mode, table);
        if mode != "never" {
            stop.check(mode, iterators);
        }
        if mode == "never" {
            let err = stop.answer("spots.FindIndex(s => s.Price.Equals(15m))").unwrap_err();
            assert!(err.contains("System.Type.get_TypeHandle"), "{mode}: {err}");
        }
        // What the compiler says when nothing binds.
        assert_eq!(stop.answer("7.CompareTo()"), Err("No overload for method 'CompareTo' takes 0 arguments".to_string()), "{mode}");
        let err = stop.answer("7.Foo()").unwrap_err();
        assert!(err.contains("'int' does not contain a definition for 'Foo'"), "{mode}: {err}");
    }
}

/// A lambda that answers **a struct the program holds, reached through a live parameter**
/// (2026-10-26; "not built" in the struct-copy follow-ups, `lambda_body_object` declined it):
/// `t => t.Start`, a `DateTime` field of a class element, goes back to the iterator as a copy
/// of the program's struct, read once (`DebuggeeMemory::to_stack`) and never written back; a
/// getter or a call on the way that computes one (`t => t.Start.Date`, `t =>
/// t.Start.AddDays(1)`) hands back the copy it came to, as `d => d.Date` does on a copy. The
/// answer is shown as a copy, read-only as the user decided for every copy: a write into it is
/// refused and the program's `trips[0].Start` is what it was. Until then each row was refused
/// "'t.Start' is a 'System.DateTime', and a lambda's body is evaluated only when it comes to a C#
/// primitive". .NET 10's answers (the corpus's `tripsFirstStart`, `tripsLastStart`, and a
/// scratch program, 10.0.13), `DateTime` in the invariant culture the launch pins.
#[test]
fn a_lambda_answers_a_struct_the_program_holds_through_a_live_parameter() {
    let table: &[(&str, &str, &str)] = &[
        ("trips.Select(t => t.Start).First()", "{06/01/2025 00:00:00}", "System.DateTime"),
        ("trips.Select(t => t.Start).Last()", "{02/14/2026 00:00:00}", "System.DateTime"),
        ("trips.Select(t => (t.Start)).First()", "{06/01/2025 00:00:00}", "System.DateTime"),
        ("trips.Select(t => t.Start).First().Year", "2025", "int"),
        ("trips.Select(t => t.Start).Last().Month", "2", "int"),
        ("trips.Select(t => t.Start).Count()", "2", "int"),
        ("trips.Select(t => t.Start).Max()", "{02/14/2026 00:00:00}", "System.DateTime"),
        ("trips.Select(t => t.Next.Start).First()", "{02/14/2026 00:00:00}", "System.DateTime"),
        ("trips.Select(t => t.Start.Date).Last()", "{02/14/2026 00:00:00}", "System.DateTime"),
        ("trips.Select(t => t.Start.AddDays(1)).First()", "{06/02/2025 00:00:00}", "System.DateTime"),
        ("trips.Select(t => t.Start.AddDays(1)).First().Day", "2", "int"),
        ("trips.Max(t => t.Start)", "{02/14/2026 00:00:00}", "System.DateTime"),
        ("trips.ConvertAll(t => t.Start)[1]", "{02/14/2026 00:00:00}", "System.DateTime"),
        // Unchanged: a body that comes to a primitive through the struct is the fold's.
        ("trips.Select(t => t.Start.AddDays(1).Year).First()", "2025", "int"),
    ];
    for mode in ["never", "onRequest", "always"] {
        let stop = Stop::at(mode);
        if mode == "never" {
            // `ConvertAll` builds no iterator, so it answers here too, shown without the
            // `ToString()` a mode that runs nothing does not make.
            stop.check(mode, &[("trips.ConvertAll(t => t.Start)[1]", "{System.DateTime}", "System.DateTime"), ("trips.ConvertAll(t => t.Start)[1].Year", "2026", "int")]);
            let err = stop.answer("trips.Select(t => t.Start).First()").unwrap_err();
            assert!(err.contains("CurrentManagedThreadId"), "{mode}: {err}");
            continue;
        }
        stop.check(mode, table);
        // Read-only: the copy cannot be written, and the program's struct is as it was.
        let v = stop.eval("trips.Select(t => t.Start).First()").unwrap();
        assert_ne!(v.reference, 0, "{mode}: the copy expands");
        let wrote = stop.engine.request(Request::SetVariable { reference: v.reference, name: "_dateData".into(), value: "0".into() });
        assert!(wrote.is_err(), "{mode}: a write into the copy went through: {wrote:?}");
        stop.check(mode, &[("trips[0].Start.Year", "2025", "int"), ("trips[0].Start.Day", "1", "int")]);
    }
}

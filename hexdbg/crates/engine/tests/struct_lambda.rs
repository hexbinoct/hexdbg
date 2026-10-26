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
        // A copy is read-only, as every copy is, and is not handed back to the program's code.
        let err = stop.answer("spots.Select(s => s).Count()").unwrap_err();
        if mode != "never" {
            assert!(err.contains("this lambda answers its parameter 's', a 'Linq.Spot' held as a copy"), "{mode}: {err}");
        }
        // A member the type does not have is C#'s CS1061, not a guess.
        let err = stop.answer("spots.FindIndex(s => s.Z > 3)").unwrap_err();
        assert!(err.contains("'Z'"), "{mode}: {err}");
    }
}

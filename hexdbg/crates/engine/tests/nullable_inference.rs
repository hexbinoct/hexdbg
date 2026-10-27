//! Generic type-argument inference over a nullable element type (C# §12.6.3), found
//! 2026-10-26 on corpus `Linq`: `maybes.Take(3)` on an `int?[]` was refused "the type
//! arguments ... cannot be inferred" -- the array's `IEnumerable<int?>` unified `TSource` with
//! `int?`, a name the binder had no live type for -- which blocked every LINQ operator over
//! `int?`. C# infers `TSource = int?`. The values are the corpus program's own locals
//! (`maybesSum` 12), checked on the .NET 10 runtime.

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
}

impl Drop for Stop {
    fn drop(&mut self) {
        let _ = self.engine.request(Request::Disconnect { terminate: true });
    }
}

#[test]
fn a_nullable_element_type_is_inferred_in_every_mode() {
    for mode in ["never", "onRequest", "always"] {
        let stop = Stop::at(mode);
        // Inference succeeds in every mode: what stops `never` now is the iterator's own wall
        // (`Environment.CurrentManagedThreadId`), never CS0411.
        for expression in ["maybes.Take(3).Sum()", "maybes.Take(3).Max()", "maybes.Take(2).Count()"] {
            if let Err(e) = stop.eval(expression) {
                let why = e.to_string();
                assert!(!why.contains("cannot be inferred"), "{expression} under {mode}: {why}");
            }
        }
        if mode != "never" {
            let v = stop.eval("maybes.Take(2).Count()").expect("Take<int?> then Count<int?>");
            assert_eq!((v.value.as_str(), v.type_name.as_str()), ("2", "int"), "under {mode}");
            // The value is the program's `maybesSum`.
            let v = stop.eval("maybes.Take(3).Sum()").expect("Sum(IEnumerable<int?>)");
            assert!(v.value.contains("12") && v.type_name == "int?", "under {mode}: {} {}", v.value, v.type_name);
        }
    }
}

/// A `Nullable<T>` a call returns renders as what it holds, or `null`, under `T?` -- as a
/// `Nullable<int>` the program holds does, and as Visual Studio and sharpdbg show it. It was
/// the struct copy it is: `{12}` (its `ToString()` in braces), expandable to `hasValue` and
/// `value`. A member of it is still read from the copy. Values checked on the .NET 10
/// runtime: `maybesSum` 12, `maybesMax` 8, `Max` over an empty `int?` sequence `null`, `Sum`
/// over one 0.
#[test]
fn a_nullable_result_renders_as_its_value() {
    for mode in ["onRequest", "always"] {
        let stop = Stop::at(mode);
        for (expression, value, type_name) in [
            ("maybes.Take(3).Sum()", "12", "int?"),
            ("maybes.Take(3).Max()", "8", "int?"),
            ("maybes.Skip(3).Max()", "null", "int?"),
            ("maybes.Take(0).Sum()", "0", "int?"),
            ("maybes.Take(3).Sum().Value", "12", "int"),
            ("maybes.Take(3).Sum().HasValue", "true", "bool"),
            ("maybes.Skip(3).Max().HasValue", "false", "bool"),
        ] {
            let v = stop.eval(expression).unwrap_or_else(|e| panic!("{expression} under {mode}: {e}"));
            assert_eq!((v.value.as_str(), v.type_name.as_str()), (value, type_name), "{expression} under {mode}");
            if type_name == "int?" {
                assert_eq!(v.reference, 0, "{expression} under {mode}: an int? does not expand");
            }
        }
    }
}

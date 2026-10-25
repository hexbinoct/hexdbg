//! Tuple literals (`EVALUATOR.md` section 8, "Built 2026-10-24 ... tuple literals"): `(a, 2)`
//! is a `ValueTuple` copy the evaluation holds, shown read-only as every struct copy is (the
//! user's 2026-10-24 decision). Every expected value is the .NET 10 compiler's, from a copy of
//! the corpus types compiled and run (2026-10-24). At `nc-evaluate`'s `BREAK4`.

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
    vec![
        ("(this_i, 2).Item1", ok("4", "int")),
        ("(this_i, 2).Item2", ok("2", "int")),
        // A written name and an inferred one are aliases of `ItemN`.
        ("(x: this_i, y: \"s\").y", ok("\"s\"", "string")),
        ("(x: this_i, y: \"s\").x", ok("4", "int")),
        ("(this_i, 2).this_i", ok("4", "int")),
        ("(1, 2, 3).Item3", ok("3", "int")),
        ("(1, (2, 3)).Item2.Item1", ok("2", "int")),
        ("(1, 2.5).Item2", ok("2.5", "double")),
        ("(this_i, 2).Item3", Err("'System.ValueTuple<int, int>' does not contain a definition for 'Item3'".to_string())),
        (
            "(this_i, 2) == (4, 2)",
            Err("'(this_i, 2) == (4, 2)' is not evaluated: tuple equality compares the tuples element by element, and that is not built here".to_string()),
        ),
        (
            "(null, 2)",
            Err("'(null, 2)' is not evaluated: its element 'null' has no type, so the tuple has none (C# needs a target type for it)".to_string()),
        ),
    ]
}

#[test]
fn a_tuple_literal_is_a_copy_the_evaluation_holds_in_every_mode() {
    for mode in ["never", "onRequest", "always"] {
        let stop = Stop::at(mode);
        for (expression, expected) in table() {
            assert_eq!(stop.answer(expression), expected, "{expression} under {mode}");
        }
        // Shown as a copy is: `ValueTuple.ToString` as its presentation where the mode makes
        // what that needs (always), else the type; expandable to its fields either way.
        let v = stop.eval("(this_i, 2)").unwrap();
        assert_eq!(v.type_name, "System.ValueTuple<int, int>", "{mode}");
        match mode {
            "never" => assert_eq!(v.value, "{System.ValueTuple<int, int>}"),
            "always" => assert_eq!(v.value, "{(4, 2)}"),
            _ => {}
        }
        assert!(v.reference != 0, "{mode}: a tuple expands to its fields");
    }
}

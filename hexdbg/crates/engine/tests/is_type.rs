//! `x is T` (`EVALUATOR.md` section 8, "Built 2026-10-24 ... is"): whether the operand's
//! value is non-null and its runtime type converts to `T` by a reference, boxing or unboxing
//! conversion. Every expected value is the .NET 10 compiler's, from a copy of the corpus types
//! compiled and run (2026-10-24). At `nc-evaluate`'s `BREAK4`, inside `test_this_t.func(int
//! arg_test)`. Nothing runs, so every `funcEval` mode answers alike.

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
    let yes = || Ok(("true".to_string(), "bool".to_string()));
    let no = || Ok(("false".to_string(), "bool".to_string()));
    vec![
        // A value type: its own type, `T?` (which tests `T`), `object`, `ValueType` and the
        // interfaces its framework struct implements; nothing else.
        ("arg_test is int", yes()),
        ("arg_test is long", no()),
        ("arg_test is object", yes()),
        ("arg_test is IComparable", yes()),
        ("arg_test is ValueType", yes()),
        ("arg_test is int?", yes()),
        // A reference: the runtime type, its bases and its interfaces -- an interface it does
        // not implement is a `false` the walk proves, never a guess.
        ("this_static_str is string", yes()),
        ("this_static_str is object", yes()),
        ("this_static_str is IComparable", yes()),
        ("this_static_str is int", no()),
        ("this_static_str is ValueType", no()),
        ("this is test_this_t", yes()),
        ("this is object", yes()),
        ("this is string", no()),
        ("this is IDisposable", no()),
        ("this is ValueType", no()),
        // A null is never of a type, whatever it was declared as.
        ("null is string", no()),
        ("default(string) is string", no()),
        // Any operand: a member, a call, and the test as an operand itself.
        ("this_static_str.Length is int", yes()),
        ("Calc1() is int", yes()),
        ("(arg_test is int) && this_i > 3", yes()),
        // C#'s CS0837.
        ("(x => x) is object", Err("The first operand of an 'is' or 'as' operator may not be a lambda expression, anonymous method, or method group.".to_string())),
    ]
}

#[test]
fn an_is_type_test_reads_the_runtime_type_in_every_mode() {
    for mode in ["never", "onRequest", "always"] {
        let stop = Stop::at(mode);
        for (expression, expected) in table() {
            assert_eq!(stop.answer(expression), expected, "{expression} under {mode}");
        }
    }
}

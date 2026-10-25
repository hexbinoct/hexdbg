//! Interpolated strings (`EVALUATOR.md` section 8, "Built 2026-10-24 ... interpolated
//! strings"): each hole's text as the hole's own `ToString()` gives it, alignment as padding,
//! a format string refused by name. Every expected value and refusal is the .NET 10
//! compiler's, from a copy of the corpus types compiled and run (2026-10-24). At
//! `nc-evaluate`'s `BREAK4`, inside `test_this_t.func(int arg_test)` (501 there), where a local
//! `this_i` (4) shadows the field of that name. Nothing is run in the program, so every
//! `funcEval` mode answers alike.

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
    let text = |v: &str| Ok((format!("\"{v}\""), "string".to_string()));
    let refused = |m: &str| Err(m.to_string());
    vec![
        ("$\"x{arg_test}\"", text("x501")),
        ("$\"{this_i}\"", text("4")),
        ("$\"{this_static_str}!\"", text("2str!")),
        ("$\"{this_i}{this_i}\"", text("44")),
        ("$\"\"", text("")),
        // Alignment: padding to the width, right-aligned when positive.
        ("$\"{this_i,5}|\"", text("    4|")),
        ("$\"{this_i,-5}|\"", text("4    |")),
        ("$\"{this_static_str,-6}|\"", text("2str  |")),
        ("$\"{{literal}} {this_i}\"", text("{literal} 4")),
        // An object by its ToString (Object.ToString: the type's name), a call's result, an
        // operator, a conditional, a member, literals of each primitive kind, a null.
        ("$\"{this}\"", text("VSCodeTestEvaluate.test_this_t")),
        ("$\"{Calc1()}\"", text("15")),
        ("$\"{this_i + 1}\"", text("5")),
        ("$\"{(this_i > 3 ? \"big\" : \"small\")}\"", text("big")),
        ("$\"{this_static_str.Length}\"", text("4")),
        ("$\"{1.5}\"", text("1.5")),
        ("$\"{true}\"", text("True")),
        ("$\"{'c'}\"", text("c")),
        ("$\"{-7}\"", text("-7")),
        ("$\"{null}\"", text("")),
        ("$\"{default(string)}x\"", text("x")),
        // A string is not IFormattable: its format string is ignored, by the compiler's
        // handler and here.
        ("$\"{this_static_str:X}\"", text("2str")),
        // An operand like any other string.
        ("$\"{arg_test}\" + \"!\"", text("501!")),
        // What C# refuses, in its words.
        ("$\"{this_i,width}\"", refused("A constant value is expected")),
        ("$\"{nosuch}\"", refused("The name 'nosuch' does not exist in the current context")),
        // A format string on a number is CoreLib's IFormattable under the program's culture:
        // the compiler's answer is "004", and this refuses rather than reimplement it.
        (
            "$\"{this_i:D3}\"",
            refused("the hole 'this_i' is not evaluated: its format string ':D3' is applied by the int's IFormattable.ToString under the program's current culture, and CoreLib's formatting is not interpreted here"),
        ),
    ]
}

#[test]
fn an_interpolated_string_is_its_holes_text_in_every_mode() {
    for mode in ["never", "onRequest", "always"] {
        let stop = Stop::at(mode);
        for (expression, expected) in table() {
            assert_eq!(stop.answer(expression), expected, "{expression} under {mode}");
        }
    }
}

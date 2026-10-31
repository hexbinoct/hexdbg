//! Member lookup by the **static type** (C# §12.8.7), measured on corpus `Enumerators` at
//! `current` (NEXT.md, "Found 2026-10-25", the fourth binder defect; fixed the same day,
//! `EVALUATOR.md` section 8, "the binder's four defects").
//!
//! `iterator` is an `IEnumerator` local holding a compiler-generated iterator, whose `Current`
//! is the explicit implementation `System.Collections.IEnumerator.Current`: no member of that
//! name exists on the iterator's class, so a lookup on the runtime type refused it ("does not
//! contain a field named 'Current'"). C# binds `IEnumerator.Current` and dispatches through
//! the interface map. `boxed` is the same interface over a `List<int>.Enumerator` the program
//! boxed, whose explicit `Current` boxes the element: the evaluation ends at a box the
//! interpretation made, shown as the `int` it holds.
//!
//! Every expected value is the .NET 10 compiler's and runtime's, from a copy of the corpus
//! compiled and run (2026-10-25). Nothing here is made in the program, so every mode answers
//! alike; asked as a watch, as the variables a reader keeps on screen are.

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
        let dll = built("Enumerators");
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
        let source = repo_root().join("difftest/corpus/Enumerators/Program.cs");
        let breakpoint = LineBreakpoint { line: marker_line(&source, "current"), ..Default::default() };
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

fn ok(value: &str, type_name: &str) -> std::result::Result<(String, String), String> {
    Ok((value.to_string(), type_name.to_string()))
}

fn table() -> Vec<(&'static str, std::result::Result<(String, String), String>)> {
    vec![
        // The measured row, and its neighbour that already answered through the struct's
        // public `Current`: both are `IEnumerator.Current` now.
        ("iterator.Current", ok("7", "int")),
        ("boxed.Current", ok("4", "int")),
        // What follows is bound on `object`, dispatched on the box.
        ("iterator.Current.ToString()", ok("\"7\"", "string")),
        ("iterator.Current is int", ok("true", "bool")),
        ("boxed.Current is int", ok("true", "bool")),
        // Through a cast to the generic interface: `IEnumerator<int>.Current`, explicit on the
        // iterator too, an `int` with no box.
        ("((System.Collections.Generic.IEnumerator<int>)iterator).Current", ok("7", "int")),
        // A cast between interfaces is checked at run time; the iterator is no
        // `IEnumerator<string>`, and a box of a `List<int>.Enumerator` no `IEnumerable`: the
        // program's InvalidCastException, answered as a throw (EVALUATOR.md section 8 q4).
        (
            "(System.Collections.Generic.IEnumerator<string>)iterator",
            Ok(("'(System.Collections.Generic.IEnumerator<string>)iterator' threw an exception of type 'System.InvalidCastException'".into(), "System.Collections.Generic.IEnumerator<string> {System.InvalidCastException}".into())),
        ),
        (
            "(System.Collections.IEnumerable)boxed",
            Ok(("'(System.Collections.IEnumerable)boxed' threw an exception of type 'System.InvalidCastException'".into(), "System.Collections.IEnumerable {System.InvalidCastException}".into())),
        ),
        // `string` is sealed and implements no `IEnumerator`: the compiler's CS0030.
        ("(string)boxed", Err("Cannot convert type 'System.Collections.IEnumerator' to 'string'".into())),
    ]
}

#[test]
fn an_interface_typed_local_binds_the_interfaces_member_in_every_mode() {
    for mode in ["never", "onRequest", "always"] {
        let stop = Stop::at(mode);
        for (expression, expected) in table() {
            assert_eq!(stop.answer(expression), expected, "{expression} under {mode}");
        }
    }
}

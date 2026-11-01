//! A property inherited from a base class in **another assembly** (2026-11-01). On Jellyfin
//! every property of ASP.NET's `ControllerBase` -- `Request`, `HttpContext`, `ModelState` --
//! was refused inside a controller, bare ("The name 'Request' does not exist in the current
//! context") and through `this` ("does not contain a field named 'Request'"), in every mode,
//! where both oracles answer. The property search walked the metadata's `extends` only while it
//! named a TypeDef of the same module; a base in another assembly is a TypeRef, a generic base a
//! TypeSpec, and the walk stopped at either. It now walks the runtime's own type chain
//! (`ICorDebugType::GetBase`), as the field walk always did.
//!
//! Launches `difftest/corpus/BaseTypes`: `Failure : InvalidOperationException` (CoreLib, named
//! through System.Runtime) and `Names : List<string>` (a generic base). Every value is the
//! program's own, fixed by its source and checked by running it (.NET 10, 2026-11-01).
//!
//! Needs `dotnet` and dbgshim (NuGet `Microsoft.Diagnostics.DbgShim.<rid>`); fails rather
//! than skips without them.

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
    fn at(marker: &str, mode: &str) -> Stop {
        let one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let dll = built("BaseTypes");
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
        let source = repo_root().join("difftest/corpus/BaseTypes/Program.cs");
        let breakpoint = LineBreakpoint { line: marker_line(&source, marker), ..Default::default() };
        engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![breakpoint] }).unwrap();
        engine.request(Request::ConfigurationDone).unwrap();
        let (_, thread_id) = wait_stopped(&events, Duration::from_secs(60));
        let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
        Stop { engine, _events: events, frame_id: frames[0].id, _one: one }
    }

    fn eval(&self, expression: &str, context: EvalContext) -> Result<Variable, Error> {
        match self.engine.request(Request::Evaluate { expression: expression.into(), frame_id: Some(self.frame_id), context }) {
            Ok(Reply::Evaluate(v)) => Ok(v),
            Ok(other) => panic!("unexpected reply {other:?}"),
            Err(e) => Err(e),
        }
    }

    /// Asked as a watch and in the REPL: a getter the interpreter runs alone needs no call in
    /// the program, so the two answer alike in every mode.
    fn check(&self, mode: &str, table: &[(&str, &str, &str)]) {
        for context in [EvalContext::Watch, EvalContext::Repl] {
            for (expression, value, ty) in table {
                let answer = self.eval(expression, context).map(|v| (v.value, v.type_name)).map_err(|e| e.to_string());
                assert_eq!(answer, Ok((value.to_string(), ty.to_string())), "{expression} under {mode}, {context:?}");
            }
        }
    }
}

impl Drop for Stop {
    fn drop(&mut self) {
        let _ = self.engine.request(Request::Disconnect { terminate: true });
    }
}

const MODES: [&str; 3] = ["never", "onRequest", "always"];

/// Inside `Failure.Probe`: `Exception`'s own properties, bare and through `this`, as C# binds
/// them inside the derived class -- the `Request` inside a controller shape.
#[test]
fn a_base_class_s_property_from_another_assembly_is_read_inside_the_derived_class() {
    for mode in MODES {
        let stop = Stop::at("inside_exception", mode);
        stop.check(
            mode,
            &[
                ("Message", "\"no route\"", "string"),
                ("this.Message", "\"no route\"", "string"),
                ("Message.Length", "8", "int"),
                ("HResult", "-2146233079", "int"),
                ("Code", "7", "int"),
                ("local", "1", "int"),
                // A computed answer goes on through the links after it: before the bare name
                // was walked as `this.Code`, the getter's int was taken for the whole answer and
                // these two answered 7 and -2146233079 (found while building this test).
                ("Code.ToString()", "\"7\"", "string"),
                ("HResult.ToString().Length", "11", "int"),
                ("HResult + 1", "-2146233078", "int"),
                // A computed static of the frame's class, named bare, then a call: the
                // static route's carry (2026-10-24 fixed it for a member after it).
                ("Seven", "7", "int"),
                ("Seven.ToString()", "\"7\"", "string"),
                ("Seven.ToString().Length", "1", "int"),
            ],
        );
    }
}

/// Inside `Names.Probe`: `List<T>`'s properties through a generic base, which the metadata
/// names by a TypeSpec, with `T` the derived class's `string`.
#[test]
fn a_generic_base_class_s_property_is_read_inside_the_derived_class() {
    for mode in MODES {
        let stop = Stop::at("inside_list", mode);
        stop.check(
            mode,
            &[
                ("Count", "3", "int"),
                ("this.Count", "3", "int"),
                ("Capacity", "4", "int"),
                ("Count + local", "5", "int"),
            ],
        );
    }
}

/// From outside, through an instance of the derived class: the same lookup on a local.
#[test]
fn a_base_class_s_property_is_read_through_an_instance_of_the_derived_class() {
    for mode in MODES {
        let stop = Stop::at("main", mode);
        stop.check(
            mode,
            &[
                ("failure.Message", "\"no route\"", "string"),
                ("failure.HResult", "-2146233079", "int"),
                ("failure.Code", "7", "int"),
                ("names.Count", "3", "int"),
                ("names.Capacity", "4", "int"),
            ],
        );
    }
}

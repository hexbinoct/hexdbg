//! Which extension methods are in scope at a frame, as C# decides it (§12.8.10.3; the user's
//! decision of 2026-11-01, "yes, like C#"). Until 2026-11-02 every `[Extension]` class in every
//! loaded module was a candidate, filtered only by accessibility: a file that does not import
//! `System.Linq` had LINQ in the debugger, and an extension in the frame's own namespace was
//! "ambiguous" with an imported one of the same shape where C# simply takes the nearer one.
//!
//! The program is `difftest/corpus/ExtensionScopes` (implicit usings off; its doc comment
//! says what each file is for). Every answer below is the one the compiler bound the same
//! call to in the program's own code -- read from the built IL, 2026-11-02: `numbers.Sum()`
//! is `ExtensionScopes.Local::Sum` in both files, `Max` is `Enumerable::Max` in `Main`,
//! `Shout` is `Shouting::Shout`, `Twice` is `Doubling::Twice` -- and each refusal is a call
//! that does not compile where it is asked (CS1061).
//!
//! Needs `dotnet` and dbgshim (NuGet `Microsoft.Diagnostics.DbgShim.<rid>`); fails rather
//! than skips without them.

mod common;

use std::sync::mpsc::Receiver;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use common::{built, marker_line, repo_root, wait_stopped};
use engine::{DebugEvent, Engine, EvalContext, FuncEvalOverrides, LaunchConfig, LineBreakpoint, Reply, Request, Variable};

/// One debuggee at a time (`gates.rs`, 2026-09-25).
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

struct Stop {
    engine: Engine,
    _events: Receiver<DebugEvent>,
    frame_id: u32,
    _one: MutexGuard<'static, ()>,
}

impl Stop {
    /// Stopped at `// BREAK: <marker>` in `file`, evaluating in the top frame.
    fn at(file: &str, marker: &str) -> Stop {
        let one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let dll = built("ExtensionScopes");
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
                func_eval: FuncEvalOverrides { mode: Some("onRequest".into()), timeout_ms: None },
            }))
            .expect("launch");
        let source = repo_root().join("difftest/corpus/ExtensionScopes").join(file);
        let breakpoint = LineBreakpoint { line: marker_line(&source, marker), ..Default::default() };
        engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![breakpoint] }).unwrap();
        engine.request(Request::ConfigurationDone).unwrap();
        let (_, thread_id) = wait_stopped(&events, Duration::from_secs(60));
        let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
        Stop { engine, _events: events, frame_id: frames[0].id, _one: one }
    }

    fn eval(&self, expression: &str) -> Result<(String, String), String> {
        match self.engine.request(Request::Evaluate { expression: expression.into(), frame_id: Some(self.frame_id), context: EvalContext::Repl }) {
            Ok(Reply::Evaluate(Variable { value, type_name, .. })) => Ok((value, type_name)),
            Ok(other) => panic!("unexpected reply {other:?}"),
            Err(e) => Err(e.to_string()),
        }
    }

    fn answers(&self, table: &[(&str, &str, &str)]) {
        for (expression, value, ty) in table {
            assert_eq!(self.eval(expression), Ok((value.to_string(), ty.to_string())), "{expression}");
        }
    }

    /// C#'s CS1061, extension clause included: no extension of the name is in scope.
    fn not_in_scope(&self, expression: &str, receiver: &str, name: &str) {
        let answer = self.eval(expression);
        let Err(message) = &answer else { panic!("{expression} answered {answer:?}; C# does not compile it here") };
        assert!(
            message.contains(&format!(
                "'{receiver}' does not contain a definition for '{name}' and no accessible extension method '{name}' accepting a first argument of type '{receiver}' could be found"
            )),
            "{expression}: {message}"
        );
    }
}

impl Drop for Stop {
    fn drop(&mut self) {
        let _ = self.engine.request(Request::Disconnect { terminate: true });
    }
}

/// `Main`, in namespace `ExtensionScopes`, whose file imports `System.Linq` and `using
/// static`s `Shouting`.
#[test]
fn the_frames_namespace_hides_an_import_and_using_static_brings_extensions_in() {
    let stop = Stop::at("Program.cs", "main");
    stop.answers(&[
        // `Local.Sum` and `Enumerable.Sum(IEnumerable<int>)` have one signature: one set at a
        // time, the frame's namespace first, so never "ambiguous" -- and never LINQ's 27.
        ("numbers.Sum()", "-1", "int"),
        // No `Max` of the namespace's own: the file's `using System.Linq;` supplies it.
        ("numbers.Max()", "15", "int"),
        ("numbers.Shout()", "\"LOUD 3\"", "string"),
        // The project's `global using`.
        ("numbers.Count.Twice()", "6", "int"),
        // Called as the static method it is, a type in scope is all it needs.
        ("Imported.Whispering.Whisper(numbers)", "\"quiet 3\"", "string"),
    ]);
    // Declared, public, loaded -- and in a namespace nothing here imports.
    stop.not_in_scope("numbers.Whisper()", "System.Collections.Generic.List<int>", "Whisper");
}

/// `NoLinq.Probe`, in namespace `ExtensionScopes.Inner`, whose file imports neither
/// `System.Linq` nor `Shouting`.
#[test]
fn a_file_without_using_system_linq_has_no_linq() {
    let stop = Stop::at("Inner.cs", "inner");
    stop.answers(&[
        // From the enclosing namespace `ExtensionScopes`.
        ("numbers.Sum()", "-1", "int"),
        ("numbers.Count.Twice()", "6", "int"),
    ]);
    stop.not_in_scope("numbers.Max()", "System.Collections.Generic.List<int>", "Max");
    stop.not_in_scope("numbers.Where(n => n > 4)", "System.Collections.Generic.List<int>", "Where");
    stop.not_in_scope("numbers.Shout()", "System.Collections.Generic.List<int>", "Shout");
}

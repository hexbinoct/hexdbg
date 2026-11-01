//! Extension-method calls as C# binds them, and a replay that would have read the program at
//! the wrong moment (2026-11-01, found on Jellyfin). Four findings, one corpus program
//! (`difftest/corpus/Extensions`; its doc comment says what each part is for):
//!
//! 1. **Inference to a constructed type.** LINQ over a `Dictionary<string, int>` infers
//!    `TSource` as `KeyValuePair<string, int>`, a name the binder had no type for, so
//!    `ages.Any()`, `.Where(..)`, `.First()` on every dictionary were refused as CS0411.
//! 2. **Better conversion target between two references** (C# §12.6.4.7): `IEnumerable<int>`
//!    beats the non-generic `IEnumerable` it converts to, so `numbers.Any()` is LINQ's and not
//!    `Untyped.Any(IEnumerable)` -- as the compiler bound the same call in `Main`.
//! 3. **Only accessible extension methods** (§12.8.10.3): System.Reflection.Metadata's
//!    internal `EnumerableExtensions.Select` has LINQ's signature, and `numbers.Select(..)`
//!    was "ambiguous" between LINQ and a method no code in the program could call.
//! 4. **A stale read in a replay.** `countdown.Last()` makes `Ticker.MoveNext` in the program
//!    (it stores into the ticker, which the program holds) once a round; each replay then
//!    read `Current` between the memoized calls from the ticker's *final* state, and `Last()`
//!    would answer 0 where the program's answer is 1 -- as `Request.Headers.Last().Key`
//!    answered null on Jellyfin. A replay now checks each read against the round that first
//!    made it, and refuses when a call made since changed it; `First()` still answers.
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
    fn at_main(mode: &str) -> Stop {
        let one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let dll = built("Extensions");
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
        let source = repo_root().join("difftest/corpus/Extensions/Program.cs");
        let breakpoint = LineBreakpoint { line: marker_line(&source, "main"), ..Default::default() };
        engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![breakpoint] }).unwrap();
        engine.request(Request::ConfigurationDone).unwrap();
        let (_, thread_id) = wait_stopped(&events, Duration::from_secs(60));
        let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
        Stop { engine, _events: events, frame_id: frames[0].id, _one: one }
    }

    fn eval(&self, expression: &str, context: EvalContext) -> Result<(String, String), String> {
        match self.engine.request(Request::Evaluate { expression: expression.into(), frame_id: Some(self.frame_id), context }) {
            Ok(Reply::Evaluate(Variable { value, type_name, .. })) => Ok((value, type_name)),
            Ok(other) => panic!("unexpected reply {other:?}"),
            Err(e) => Err(e.to_string()),
        }
    }

    fn check(&self, mode: &str, context: EvalContext, table: &[(&str, &str, &str)]) {
        for (expression, value, ty) in table {
            assert_eq!(self.eval(expression, context), Ok((value.to_string(), ty.to_string())), "{expression} under {mode}, {context:?}");
        }
    }
}

impl Drop for Stop {
    fn drop(&mut self) {
        let _ = self.engine.request(Request::Disconnect { terminate: true });
    }
}

/// Findings 1-3: every value is the program's own, fixed by its source and checked by
/// running the same expressions in it (.NET 10, 2026-11-01).
const ANSWERED: [(&str, &str, &str); 8] = [
    ("ages.Any()", "true", "bool"),
    ("ages.Count()", "3", "int"),
    ("ages.First().Key", "\"ann\"", "string"),
    ("ages.Where(kv => kv.Value > 30).Count()", "2", "int"),
    ("ages.Select(kv => kv.Key).Last()", "\"cy\"", "string"),
    ("ages.Max(kv => kv.Value)", "42", "int"),
    ("numbers.Any()", "true", "bool"),
    ("numbers.Select(n => n * 2).Last()", "30", "int"),
];

#[test]
fn linq_over_a_dictionary_and_beside_other_extensions_binds_as_csharp_does() {
    for mode in ["onRequest", "always"] {
        let stop = Stop::at_main(mode);
        stop.check(mode, EvalContext::Repl, &ANSWERED);
    }
}

/// Finding 4. Each expression on a fresh debuggee: a call made in the program advances the
/// one ticker for good.
#[test]
fn a_replay_does_not_read_what_a_later_call_left_behind() {
    for mode in ["onRequest", "always"] {
        // One `MoveNext`, and `Current` read after it: nothing made later, so it answers.
        let stop = Stop::at_main(mode);
        assert_eq!(stop.eval("countdown.First()", EvalContext::Repl), Ok(("3".into(), "int".into())), "First() under {mode}");
        drop(stop);
        // Four, with `Current` read between them: refused, naming the call -- never the 0 the
        // ticker holds once the last `MoveNext` has run.
        let stop = Stop::at_main(mode);
        let answer = stop.eval("countdown.Last()", EvalContext::Repl);
        let Err(message) = &answer else { panic!("countdown.Last() under {mode} answered {answer:?}; the program's answer is 1 and a replay cannot give it") };
        assert!(
            message.contains("was changed by a call this evaluation made in the program after the code read it ('Extensions.Ticker.MoveNext' is the last one made)"),
            "countdown.Last() under {mode}: {message}"
        );
    }
}

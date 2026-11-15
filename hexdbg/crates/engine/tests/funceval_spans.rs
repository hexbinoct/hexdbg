//! LINQ's span fast path interpreted whole, with the lambda the expression wrote (built
//! 2026-10-24, taken by the user 2026-10-31; `EVALUATOR.md` section 8 question 10, "Built
//! 2026-10-24 ... a span over the program's array"). `Enumerable.TryGetSpan` takes a `List<T>`'s or a `T[]`'s elements as a span made
//! of `MemoryMarshal.GetArrayDataReference` and `Unsafe.Add`, two JIT placeholders that take
//! or return a managed pointer: no func-eval can stand in for either, and every frame above
//! them takes the lambda, so until they were answered the interpreter stopped there and
//! escalation had nothing to make. They are answered now as element pointers -- `ldelema` at
//! 0, and that pointer moved by whole elements -- which the interpreter already represents.
//!
//! On `linq`'s stop (`corpus/Linq`; `Spans` appended for the empty and array cases). The
//! values are the program's own locals and sharpdbg's answers.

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
        let source = repo_root().join("difftest/corpus/Linq/Program.cs");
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
        let line = marker_line(&source, "linq");
        engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![LineBreakpoint { line, ..Default::default() }] }).unwrap();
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

    fn answer(&self, expression: &str) -> String {
        match self.eval(expression) {
            Ok(v) => {
                assert!(!v.lazy, "{expression} was offered, not answered: {}", v.value);
                v.value
            }
            Err(e) => panic!("{expression}: {e}"),
        }
    }

    fn refusal(&self, expression: &str) -> String {
        match self.eval(expression) {
            Ok(v) => panic!("{expression} answered {}", v.value),
            Err(e) => e.to_string(),
        }
    }
}

impl Drop for Stop {
    fn drop(&mut self) {
        let _ = self.engine.request(Request::Disconnect { terminate: true });
    }
}

/// The four `linq` rows that stopped at `GetArrayDataReference` under `always`, answering the
/// program's own locals (`anyOver8`, `allOver0`, `countOver3`, `firstOver4`) -- sharpdbg's
/// values; netcoredbg cannot parse a lambda. `GetType()` is still made in the program (the
/// type comparison); everything after it is interpreted, the lambda included.
#[test]
fn a_lambda_over_a_lists_span_is_interpreted_whole() {
    let s = Stop::at("always");
    assert_eq!(s.answer("nums.Any(n => n > 8)"), "true");
    assert_eq!(s.answer("nums.All(n => n > 0)"), "true");
    assert_eq!(s.answer("nums.Count(n => n > 3)"), "3");
    assert_eq!(s.answer("nums.First(n => n > 4)"), "5");
    assert_eq!(s.answer("nums.Any(n => n > 9)"), "false");
    // An array's branch: `ReadOnlySpan<T>(T[])`, `GetArrayDataReference` and no `Add`.
    assert_eq!(s.answer("Spans.Some.Count(n => n > 5)"), "2");
    assert_eq!(s.answer("Spans.Some.First(n => n > 5)"), "8");
    assert_eq!(s.answer("words.Any(w => w.Length > 6)"), "true");
    // Reference-type elements: the element read through the pointer is the program's object.
    assert_eq!(s.answer("people.Any(p => p.Age > 40)"), "true");
    assert_eq!(s.answer("people.Count(p => p.Home.City == \"Oslo\")"), "2");
}

/// Empty storage: a `List<int>` with no elements spans `s_emptyArray` and an array spans
/// itself, and `GetArrayDataReference` on either is "where element 0 would have been" --
/// made, compared, moved by zero, never read. The loops do not run.
#[test]
fn an_empty_span_is_made_and_never_read() {
    let s = Stop::at("always");
    assert_eq!(s.answer("Spans.Empty.Any(n => n > 0)"), "false");
    assert_eq!(s.answer("Spans.Empty.All(n => n > 0)"), "true");
    assert_eq!(s.answer("Spans.NoInts.Count(n => n > 0)"), "0");
}

/// `toSort.Sort(...)` now reaches the comparison: the lambda divides by zero inside
/// `ArraySortHelper<T>.Sort`'s `try`, whose `catch` wraps it in the program's
/// `InvalidOperationException` (sharpdbg's answer). The interpreter runs no `catch`, so the
/// row is refused by the catch rule, past the placeholder it stopped at, and the list is not
/// touched (`toSort` is sorted by nothing but the debugger).
#[test]
fn a_sort_whose_comparison_throws_reaches_the_catch_rule() {
    let s = Stop::at("always");
    let e = s.refusal("toSort.Sort((a, b) => a.Length / (b.Length - b.Length))");
    assert!(e.contains("ArraySortHelper") && e.contains("catch handler"), "{e}");
    assert!(!e.contains("GetArrayDataReference"), "{e}");
    assert_eq!(s.answer("toSort[0]"), "\"ccc\"");
}

/// `Unsafe.Add` moved by zero is the pointer itself, whatever it points at: `String.get_Chars`
/// is `Unsafe.Add(ref _firstChar, (nint)(uint)index)`, so a string's first character is read
/// with no call -- under `never`, where nothing may be made -- and `linq`'s
/// `people.FindIndex(p => p.Initial == 'C')` (`Initial => Name[0]`) answers the program's
/// `indexInitialC`. **Any other index too, since 2026-11-13**: a pointer to a string's first
/// character moved by whole characters is a pointer the interpreter now represents (the
/// string and an index, `ManagedPtr::StrChar` -- never an address), so `youngest.Name[1]`
/// (`"Bo"`) reads `'o'` with no call; it was the placeholder's refusal until then. An index
/// outside the string never reaches the pointer: `String.get_Chars` checks its range first
/// and throws, and under `never` the throw helper's own walls are what is reported.
#[test]
fn a_strings_characters_need_no_call() {
    let s = Stop::at("never");
    assert_eq!(s.answer("people.FindIndex(p => p.Initial == 'C')"), "2");
    assert_eq!(s.answer("youngest.Initial == 'B'"), "true");
    assert_eq!(s.answer("youngest.Name[1]"), "111 'o'");
    assert_eq!(s.answer("people.FindIndex(p => p.Name[1] == 'y')"), "2");
    let e = s.refusal("youngest.Name[2]");
    assert!(!e.contains("Unsafe.Add"), "{e}");
}

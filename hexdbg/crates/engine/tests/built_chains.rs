//! An object the interpretation built is an intermediate, not an answer (`EVALUATOR.md`
//! section 8 question 8, stage 1; "Built 2026-10-24 ... a chain through what it built").
//!
//! `list.FindAll(...)` builds a `List<int>` and `people.OrderBy(...)` an iterator, neither of
//! which the program has; the next link of the chain runs in the interpretation that built
//! it, on its heap, and only a chain that *ends* at one is refused, with the sentence it always
//! had. Every expected value is the .NET 10 compiler's, from a copy of the corpus types
//! compiled and run (2026-10-24). Nothing is made in the program for any of it but what each
//! mode already makes, so the answers are every mode's where the first link can run at all.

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
    fn at(project: &str, marker: &str, mode: &str) -> Stop {
        let one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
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
        let breakpoint = LineBreakpoint { line: marker_line(&source, marker), ..Default::default() };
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
            Ok(v) => {
                assert!(!v.lazy, "{expression} was offered, not answered: {}", v.value);
                Ok((v.value, v.type_name))
            }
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

fn built_sentence(quoted: &str, ty: &str) -> String {
    format!(
        "'{quoted}' is not evaluated: its result is a new '{ty}' that this evaluation built and the program does not have, and an object like that is not shown"
    )
}

/// `List<T>.FindAll` and `GetRange` build a `List<int>` the program does not have: its
/// property, its indexer and a method of it run on the built list, and a chain ending at the
/// list is refused by its type. `FindAll` reaches nothing the program has to run, so every mode
/// answers alike.
#[test]
fn a_list_the_interpretation_built_is_read_by_the_next_link() {
    for mode in ["never", "onRequest", "always"] {
        let stop = Stop::at("Collections", "collections", mode);
        stop.check(
            mode,
            &[
                ("list.FindAll(v => v > 995).Count", "4", "int"),
                ("list.FindAll(v => v > 995)[1]", "997", "int"),
                ("list.FindAll(v => v > 995).Capacity", "4", "int"),
                // A method of the built list, which builds a second one: both live in the one
                // interpretation, and the chain's answer is a property of the second.
                ("list.FindAll(v => v > 995).FindAll(v => v > 997).Count", "2", "int"),
            ],
        );
        // The chain ends at the list: refused by the type it would have shown, as before.
        assert_eq!(stop.answer("list.FindAll(v => v > 998)"), Err(built_sentence("list.FindAll(v => v > 998)", "System.Collections.Generic.List<int>")), "{mode}");
        assert_eq!(
            stop.answer("list.FindAll(v => v > 995).FindAll(v => v > 997)"),
            Err(built_sentence("list.FindAll(v => v > 995).FindAll(v => v > 997)", "System.Collections.Generic.List<int>")),
            "{mode}"
        );
        // A field of a built object is not read: it is state only this evaluation wrote.
        let err = stop.answer("list.FindAll(v => v > 995)._size").unwrap_err();
        assert!(err.contains("'_size' is not a property of the 'System.Collections.Generic.List<int>' this evaluation built"), "{mode}: {err}");
        // Past the end is the program's ArgumentOutOfRangeException, never an element.
        // Answered as that throw (section 8 question 4), not as a refusal -- where the mode
        // lets the throw be reached: under `never` building its message stops at `System.SR`'s
        // static, which is not loaded, and that is a refusal.
        let past = stop.answer("list.FindAll(v => v > 995)[9]");
        if mode == "never" {
            assert!(past.is_err(), "{mode}: {past:?}");
        } else {
            assert!(matches!(&past, Ok((_, t)) if t == "System.ArgumentOutOfRangeException"), "{mode}: {past:?}");
        }
        if mode != "never" {
            // `GetRange` copies with `Array.Copy`, which is made in the program where a mode
            // allows it; its list is then read in the interpretation that built it.
            stop.check(mode, &[("list.GetRange(10, 3)[2]", "12", "int"), ("list.GetRange(10, 3).Count", "3", "int")]);
        }
    }
}

/// LINQ over the corpus's `List<int>`, `List<Person>` and `string[]`: an operator on the
/// iterator the previous operator built. Under `never` the first link already refuses -- every
/// LINQ iterator's constructor reads `Environment.CurrentManagedThreadId`, and this thread has
/// no `Thread` object until a call makes one -- so the chain answers under `onRequest` (the
/// REPL is the user's own request) and `always`.
#[test]
fn a_linq_operator_runs_on_the_iterator_the_previous_operator_built() {
    let table: &[(&str, &str, &str)] = &[
        ("nums.OrderBy(n => n).First()", "1", "int"),
        ("people.OrderBy(p => p.Age).First().Name", "\"Bo\"", "string"),
        ("people.OrderByDescending(p => p.Age).First().Name", "\"Cyd\"", "string"),
        ("people.Select(p => p.Name).First()", "\"Ann\"", "string"),
        // A lambda that comes to an object the program holds hands that object on.
        ("people.Select(p => p.Home).First().City", "\"Oslo\"", "string"),
        ("people.Select(p => p).Last().Name", "\"Cyd\"", "string"),
        ("people.Where(p => p.Age > 30).Select(p => p.Name).First()", "\"Ann\"", "string"),
        ("nums.Select(n => n * 2).First()", "10", "int"),
        ("nums.Select(n => n * 2).Count()", "5", "int"),
        ("nums.Select(n => n * 2).ElementAt(1)", "6", "int"),
        // `OrderedIterator<T>` declares a private `Last(T[])`, which applies to nothing here:
        // C# goes on to the extension method (§12.8.10.3).
        ("nums.OrderBy(n => n).Last()", "9", "int"),
        ("nums.OrderByDescending(n => n).First()", "9", "int"),
        ("nums.Take(2).First()", "5", "int"),
        ("nums.Skip(1).First()", "3", "int"),
        ("nums.Skip(1).Take(2).Last()", "9", "int"),
        // `Count` asks `source is ICollection<string>` of the iterator, a `false` proven through
        // the generic interfaces its bases name.
        ("words.Where(w => w.Length > 2).Count()", "2", "int"),
        ("words.Where(w => w.Length > 2).First()", "\"delta\"", "string"),
    ];
    for mode in ["onRequest", "always"] {
        let stop = Stop::at("Linq", "linq", mode);
        stop.check(mode, table);
        assert_eq!(stop.answer("nums.Where(n => n > 3)"), Err(built_sentence("nums.Where(n => n > 3)", "System.Linq.Enumerable.ListWhereIterator<int>")), "{mode}");
        assert_eq!(stop.answer("nums.Take(2)"), Err(built_sentence("nums.Take(2)", "System.Linq.Enumerable.IListSkipTakeIterator<int>")), "{mode}");
        // The walls a terminal operator reaches are the recorded ones, named, never answered
        // past: `Sum`'s `source.GetType()` on an object only this evaluation has, and a span
        // over a list's array (the held `GetArrayDataReference` decision).
        let err = stop.answer("nums.Select(n => n * 2).Sum()").unwrap_err();
        assert!(err.contains("RuntimeHelpers.GetMethodTable"), "{mode}: {err}");
        let err = stop.answer("nums.Where(n => n > 3).Count()").unwrap_err();
        assert!(err.contains("GetArrayDataReference"), "{mode}: {err}");
    }
    let stop = Stop::at("Linq", "linq", "never");
    let err = stop.answer("people.OrderBy(p => p.Age).First().Name").unwrap_err();
    assert!(err.starts_with("'people.OrderBy(p => p.Age)' is not evaluated: Environment.CurrentManagedThreadId"), "{err}");
}

/// C# §12.6.3's output type inference through a lambda whose parameter is a class: `p.Age` is
/// typed by `Age`'s declaration, so `Select<Person, int>` and `Max(Func<Person, int>)` bind --
/// the first was CS0411 and the second ambiguous between all ten `Max` overloads. `people.Max(p
/// => p.Age)` builds nothing and answers in every mode.
#[test]
fn a_lambda_over_a_class_is_typed_by_its_members_declarations() {
    for mode in ["never", "onRequest", "always"] {
        let stop = Stop::at("Linq", "linq", mode);
        assert_eq!(stop.answer("people.Max(p => p.Age)"), Ok(("41".to_string(), "int".to_string())), "{mode}");
        assert_eq!(stop.answer("people.Min(p => p.Name.Length)"), Ok(("2".to_string(), "int".to_string())), "{mode}");
        let err = stop.answer("people.Select(p => p.Age).Max()").unwrap_err();
        assert!(!err.contains("cannot be inferred"), "{mode}: {err}");
    }
}

/// `new int[] { 1, 2 }`, `new[] { ... }`, `new int[3]` written in an expression: an array the
/// evaluation builds in its own heap, consumed by what follows and refused as an answer -- the
/// struct-copy rule's reasoning (a copy has no identity; an array is an object the program does
/// not have, which is question 8's undecided stage 2). At the `Linq` stop; the LINQ rows need
/// the iterator constructors' `CurrentManagedThreadId`, so they answer under `onRequest` (the
/// REPL) and `always`.
#[test]
fn an_array_the_expression_creates_is_consumed_and_never_shown() {
    for mode in ["never", "onRequest", "always"] {
        let stop = Stop::at("Linq", "linq", mode);
        stop.check(
            mode,
            &[
                ("new int[] { 1, 2 }.Length", "2", "int"),
                ("new[] { 1, 2, 3 }[1]", "2", "int"),
                ("new[] { \"a\", \"bb\" }[1]", "\"bb\"", "string"),
                ("new[] { \"a\", \"bb\" }[1].Length", "2", "int"),
                ("new int[3].Length", "3", "int"),
                ("(new int[3])[2]", "0", "int"),
                ("new int[2] { 4, 5 }[1]", "5", "int"),
                // The best common type, and a constant converted to a narrower element type.
                ("new[] { 1, 2L }[0]", "1", "long"),
                ("new[] { 1.5, 2 }[1]", "2", "double"),
                ("new byte[] { 1, 2 }[1]", "2", "byte"),
                // Elements read out of the program, and an object element read through.
                ("new[] { nums.Count, 7 }[0]", "5", "int"),
                ("new[] { people[0], people[1] }[1].Name", "\"Bo\"", "string"),
                ("new[] { people[0], null }[1]", "null", "Linq.Person"),
                ("new[] { 5, 6 }.Length + 1", "3", "int"),
                ("new int[0].Length", "0", "int"),
            ],
        );
        // Never shown as if the program held it.
        assert_eq!(stop.answer("new int[] { 1, 2 }"), Err(built_sentence("new int[] { 1, 2 }", "int[]")), "{mode}");
        assert_eq!(stop.answer("new string[2]"), Err(built_sentence("new string[2]", "string[]")), "{mode}");
        // What C# refuses, in its words.
        for (expression, sentence) in [
            ("new int[3] { 4, 5 }", "An array initializer of length '3' is expected"),
            ("new[] { 1, \"a\" }", "No best type found for implicitly-typed array"),
            ("new byte[] { 300 }", "Constant value '300' cannot be converted to a 'byte'"),
            // A rank specifier to C#, not an index into `new int[3]` (CS0178).
            ("new int[3][2]", "Invalid rank specifier: expected ',' or ']'"),
        ] {
            assert_eq!(stop.answer(expression), Err(sentence.to_string()), "{expression} under {mode}");
        }
        // Past the end of an array this evaluation built: what the program's `ldelem` raises,
        // answered as a throw (section 8 question 4), not refused.
        let past = "new int[] { 1, 2 }[5]";
        assert_eq!(
            stop.answer(past),
            Ok((format!("'{past}' threw an exception of type 'System.IndexOutOfRangeException'"), "System.IndexOutOfRangeException".to_string())),
            "{mode}"
        );
        if mode != "never" {
            stop.check(
                mode,
                &[("new[] { 3, 1, 2 }.OrderBy(x => x).First()", "1", "int"), ("new[] { 1, 2, 3 }.Where(x => x > 1).Count()", "2", "int")],
            );
        }
    }
}

/// A bare call with something after it walks on from the call's result. Until 2026-10-24 the
/// walk returned the call's result as the whole chain's, so `Calc1().ToString()` answered the
/// int 15. At `nc-evaluate`'s `BREAK4`, inside `test_this_t.func`.
#[test]
fn what_follows_a_bare_call_is_read_from_its_result() {
    for mode in ["never", "onRequest", "always"] {
        let stop = Stop::at("ported/VSCodeTestEvaluate", "BREAK4", mode);
        stop.check(
            mode,
            &[
                ("Calc1()", "15", "int"),
                ("Calc1().ToString()", "\"15\"", "string"),
                ("Calc2().ToString()", "\"16\"", "string"),
                ("ToString().Length", "30", "int"),
            ],
        );
    }
}

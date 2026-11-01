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
            assert!(matches!(&past, Ok((_, t)) if t == "int {System.ArgumentOutOfRangeException}"), "{mode}: {past:?}");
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
        // `Count()` over a `Where` spans the list's array (`MemoryMarshal.GetArrayDataReference`,
        // `Unsafe.Add`), answered by the interpreter since the user took them, 2026-10-31.
        ("nums.Where(n => n > 3).Count()", "3", "int"),
    ];
    for mode in ["onRequest", "always"] {
        let stop = Stop::at("Linq", "linq", mode);
        stop.check(mode, table);
        assert_eq!(stop.answer("nums.Where(n => n > 3)"), Err(built_sentence("nums.Where(n => n > 3)", "System.Linq.Enumerable.ListWhereIterator<int>")), "{mode}");
        assert_eq!(stop.answer("nums.Take(2)"), Err(built_sentence("nums.Take(2)", "System.Linq.Enumerable.IListSkipTakeIterator<int>")), "{mode}");
        // The wall a terminal operator reaches is named, never answered past: `ToList()` over a
        // `Where` copies through `Unsafe.As<TFrom, TTo>(ref ..)`, which reinterprets storage and
        // stays refused (the 2026-09-24 line). It stopped at `GetArrayDataReference` until the
        // user took that placeholder, 2026-10-31.
        let err = stop.answer("nums.Where(n => n > 3).ToList()").unwrap_err();
        assert!(err.contains("'System.Runtime.CompilerServices.Unsafe.As' is a placeholder"), "{mode}: {err}");
    }
    let stop = Stop::at("Linq", "linq", "never");
    let err = stop.answer("people.OrderBy(p => p.Age).First().Name").unwrap_err();
    assert!(err.starts_with("'people.OrderBy(p => p.Age)' is not evaluated: Environment.CurrentManagedThreadId"), "{err}");
}

/// `Sum`/`Max`/`Min`/`Average` over an iterator the previous operator built (decided by the user
/// 2026-10-25, `EVALUATOR.md` section 8, the LINQ intermediates entry). Each first asks
/// `source.GetType() == typeof(T[])` -- `Object.GetType()` on an object only this evaluation
/// has, answered in the interpreter from the type it built -- and then enumerates the iterator
/// and runs the operator's real IL; `Max`/`Min` reach `IMinMaxCalc<T>.Compare`, `Double.IsNaN`
/// and `Decimal.op_Addition` through static interface members, implemented by static methods.
/// One source per element type CoreLib writes separately (int, long, double, decimal), over a
/// `List` and an array. Every expected value is the .NET 10 runtime's, from the corpus's own
/// locals and a scratch program run 2026-10-26. Nothing is made in the program but what each
/// mode already makes for the chain's first link (`CurrentManagedThreadId`), so the answers
/// are `onRequest`'s and `always`'s; under `never` the first link refuses, as recorded.
#[test]
fn sum_max_min_and_average_over_an_iterator_ask_its_type_in_the_interpreter() {
    let table: &[(&str, &str, &str)] = &[
        ("nums.Select(x => x * 2).Max()", "18", "int"),
        ("nums.Select(n => n * 2).Sum()", "50", "int"),
        ("nums.Select(n => n * 2).Min()", "2", "int"),
        ("nums.Where(n => n > 2).Sum()", "24", "int"),
        ("nums.Where(n => n > 2).Average()", "6", "double"),
        ("nums.Where(n => n > 3).Max()", "9", "int"),
        ("nums.Take(2).Sum()", "8", "int"),
        ("nums.Take(2).Max()", "5", "int"),
        ("nums.Skip(1).Average()", "5", "double"),
        ("people.Select(p => p.Age).Max()", "41", "int"),
        ("people.Select(p => p.Age).Average()", "34", "double"),
        ("words.Select(w => w.Length).Max()", "7", "int"),
        // With a selector there is no span question at all: these answered before, and still do.
        ("people.Where(p => p.Age > 30).Sum(p => p.Age)", "75", "int"),
        ("people.Where(p => p.Age > 30).Average(p => p.Age)", "37.5", "double"),
        ("bigs.Where(b => b > 4).Sum()", "3000000012", "long"),
        ("bigs.Where(b => b > 4).Max()", "3000000000", "long"),
        ("bigs.Where(b => b > 4).Min()", "5", "long"),
        ("bigs.Where(b => b > 4).Average()", "1000000004", "double"),
        ("ratios.Where(r => r > 1).Sum()", "3.75", "double"),
        ("ratios.Where(r => r > 1).Max()", "2.25", "double"),
        ("ratios.Where(r => r > 1).Min()", "1.5", "double"),
        ("ratios.Where(r => r > 1).Average()", "1.875", "double"),
        ("prices.Skip(1).Sum()", "12.25", "decimal"),
        ("prices.Skip(1).Max()", "10", "decimal"),
        ("prices.Skip(1).Min()", "2.25", "decimal"),
        ("prices.Skip(1).Average()", "6.125", "decimal"),
        // An empty sequence: `Sum` is zero.
        ("nums.Where(n => n > 100).Sum()", "0", "int"),
    ];
    for mode in ["onRequest", "always"] {
        let stop = Stop::at("Linq", "linq", mode);
        stop.check(mode, table);
        // ... and `Max`/`Min`/`Average` throw, as the program's own code does (the corpus's
        // `emptyMax`), answered as a throw (section 8 question 4), not refused.
        // Typed `declared {thrown}` since 2026-10-31 (the binder's inference over static types;
        // `Average` of `int`s is a `double`, as the compiler's `typeof` says).
        for (expression, declared) in [
            ("nums.Where(n => n > 100).Max()", "int"),
            ("nums.Where(n => n > 100).Min()", "int"),
            ("nums.Where(n => n > 100).Average()", "double"),
            ("ratios.Where(r => r > 100).Max()", "double"),
            ("prices.Skip(3).Max()", "decimal"),
        ] {
            let threw = "System.InvalidOperationException";
            assert_eq!(
                stop.answer(expression),
                Ok((format!("'{expression}' threw an exception of type '{threw}'"), format!("{declared} {{{threw}}}"))),
                "{expression} under {mode}"
            );
        }
        // `GetType()` on a built *array* answers `int[]`, so `Sum` takes the span path, over
        // `GetArrayDataReference` and `Unsafe.Add` on the built array (taken 2026-10-31).
        stop.check(mode, &[("new int[] { 4, 6 }.Sum()", "10", "int"), ("new int[] { 4, 6 }.Max()", "6", "int")]);
        // The type value itself is not shown: nothing wider than the identity comparison.
        let err = stop.answer("nums.Select(n => n * 2).GetType()").unwrap_err();
        assert!(err.contains("'System.Type', which is not rendered yet"), "{mode}: {err}");
    }
    // A program object's `GetType()` is the program's answer, not the interpreter's: under
    // `never` it is not made, and `nums.Sum()` on the program's list still stops at the wall.
    let stop = Stop::at("Linq", "linq", "never");
    let err = stop.answer("nums.Sum()").unwrap_err();
    assert!(err.contains("RuntimeHelpers.GetMethodTable"), "{err}");
}

/// A throw's `type` (the user's decision of 2026-10-31): Visual Studio's `declared {thrown}`,
/// the declared type worked out from declarations alone (`binder::static_type_name`). Since
/// 2026-10-31 that includes a generic method whose type arguments the binder infers
/// (`ConvertAll`) and a LINQ extension method (`Select(..).Last()`), typed by the binder's own
/// overload resolution and inference over the arguments' static types, never by running them;
/// until then those named the exception alone. Each declared type is the C# compiler's, from a
/// scratch program's `typeof` over the same declarations (.NET SDK 10.0.402, 2026-10-31).
fn thrown_type(expression: &str, threw: &str) -> String {
    let declared = match expression {
        "people.FindIndex(p => 1 / (p.Age - p.Age) == 0)"
        | "nums.Select(n => 10 / (n - n)).First()"
        | "roamers.FindIndex(p => p.Home.City == \"Lima\")"
        | "trips.FindIndex(t => t.Next.Next.Name == \"x\")"
        | "trips.ConvertAll(t => t.Next.Next).Count"
        | "roamers.ConvertAll(p => p.Home.City).Count" => "int",
        "people.Exists(p => p.Age % (p.Age - p.Age) == 0)" | "roamers.Exists(p => p.Home.City == \"Lima\")" => "bool",
        "roamers.Select(p => p.Home.City).Last()" | "trips.Select(t => t.Next.Name).Last()" => "string",
        "trips.Select(t => t.Next.Next).Last()" => "Linq.Trip",
        "trips.Select(t => t.Next.Start).Last()" | "trips.Select(t => t.Next.Start.AddDays(1)).Last()" => "System.DateTime",
        other => panic!("no declared type recorded for {other}"),
    };
    format!("{declared} {{{threw}}}")
}

/// `OrderBy(..)` then an aggregate (decided by the user 2026-10-31, `EVALUATOR.md` section 8
/// question (d)). Sorting first asks `EnumerableSorter.ComputeKeys`'s `keySelector ==
/// IdentityFunction<T>.Instance`: the expression's lambda against the program's cached
/// identity delegate, which is answered `false` (never the same object). The sort then fills
/// its index map (`Enumerable.FillIncrementing`) with `Unsafe.IsAddressLessThan`, admitted for
/// two element pointers into one array (the user's decision of 2026-10-31, second round), so
/// the operators whose sort is a quick-select answer -- each value the .NET 10.0.13 runtime's,
/// from a scratch program over the corpus values. The operators that never sort (`First`,
/// `Last`, `Count()`, `Any()`, `Contains`) answered before and still do.
#[test]
fn an_order_by_s_key_selector_is_never_the_program_s_identity_delegate() {
    for mode in ["onRequest", "always"] {
        let stop = Stop::at("Linq", "linq", mode);
        stop.check(
            mode,
            &[
                ("nums.OrderBy(n => n).First()", "1", "int"),
                ("nums.OrderBy(n => n).Last()", "9", "int"),
                ("nums.OrderBy(n => n).Count()", "5", "int"),
                ("nums.OrderBy(n => n).Any()", "true", "bool"),
                ("nums.OrderBy(n => n).Contains(7)", "true", "bool"),
                // Past `IsAddressLessThan`: a quick-select over the sorter's index map.
                ("nums.OrderBy(n => n).ElementAt(2)", "5", "int"),
                ("nums.OrderBy(n => -n).ElementAt(1)", "7", "int"),
                ("nums.OrderByDescending(n => n).ElementAt(1)", "7", "int"),
                ("nums.OrderBy(n => n).Skip(1).First()", "3", "int"),
                ("nums.OrderBy(n => n).Take(2).Sum()", "4", "int"),
                ("nums.OrderBy(n => n % 3).ThenBy(n => n).ElementAt(1)", "9", "int"),
                ("people.OrderBy(p => p.Age).ElementAt(1).Name", "\"Ann\"", "string"),
            ],
        );
    }
}

/// A delegate interpreted code makes (`ldftn`, then `newobj` of a delegate type; 2026-10-31):
/// built in the interpreter's heap and invoked by interpreting its method. `OrderBy(..)`'s full
/// sort makes a `Comparison<int>` over the sorter's own `CompareAnyKeys` in
/// `EnumerableSorter.QuickSort` for `Span<int>.Sort`; a second `Where` (or `Select`) combines
/// the two lambdas into a closure LINQ's `Utilities.CombinePredicates` makes. Every value is the
/// .NET 10.0.13 runtime's, from a scratch program over the corpus values. What still refuses,
/// refuses at its own wall, by name.
#[test]
fn a_delegate_interpreted_code_makes_is_invoked_in_the_interpreter() {
    for mode in ["onRequest", "always"] {
        let stop = Stop::at("Linq", "linq", mode);
        stop.check(
            mode,
            &[
                ("nums.OrderBy(n => n).Max()", "9", "int"),
                ("nums.OrderBy(n => n).Min()", "1", "int"),
                ("nums.OrderBy(n => n).Sum()", "25", "int"),
                ("nums.OrderBy(n => n).Average()", "5", "double"),
                ("nums.OrderBy(n => n).Count(n => n > 3)", "3", "int"),
                ("nums.OrderBy(n => n).Sum(n => n * 2)", "50", "int"),
                ("nums.OrderBy(n => n).ToList()[1]", "3", "int"),
                ("nums.OrderBy(n => n).ToArray().Length", "5", "int"),
                ("nums.OrderBy(n => n).Aggregate((a, b) => a * 10 + b)", "13579", "int"),
                ("nums.OrderByDescending(n => n).Sum()", "25", "int"),
                ("nums.OrderBy(n => n % 3).ThenBy(n => n).Last()", "5", "int"),
                ("people.OrderBy(p => p.Age).Sum(p => p.Age)", "102", "int"),
                ("prices.OrderBy(p => p).Sum()", "13.75", "decimal"),
                ("ratios.OrderBy(r => r).Max()", "2.25", "double"),
                ("bigs.OrderBy(b => b).Min()", "5", "long"),
                ("nums.Where(n => n > 2).Where(n => n < 9).Count()", "3", "int"),
                ("nums.Where(n => n > 2).Where(n => n < 9).Sum()", "15", "int"),
                ("people.Where(p => p.Age > 30).Where(p => p.Home.City == \"Oslo\").Count()", "2", "int"),
                ("Spans.Some.Where(n => n > 4).Where(n => n < 15).Sum()", "8", "int"),
                ("nums.Select(n => n * 2).Select(n => n + 1).Sum()", "55", "int"),
            ],
        );
        // A lambda that throws inside the combined predicate is the program's throw; its type
        // reads `declared {thrown}`, `Count()` being `int` by the binder's inference.
        let expression = "nums.Where(n => n > 2).Where(n => 10 / (n - 5) > 0).Count()";
        let threw = "System.DivideByZeroException";
        assert_eq!(stop.answer(expression), Ok((format!("'{expression}' threw an exception of type '{threw}'"), format!("int {{{threw}}}"))), "{mode}");
        // Not these walls: each stops at its own, by name.
        for (expression, wall) in [
            ("nums.Where(n => n > 3).ToList()", "'System.Runtime.CompilerServices.Unsafe.As' is a placeholder"),
            ("nums.OrderBy(n => n).Distinct().Count()", "RuntimeHelpers.GetMethodTable"),
            ("nums.OrderBy(n => n).ToList()", "this evaluation built and the program does not have"),
        ] {
            let err = stop.answer(expression).unwrap_err();
            assert!(err.contains(wall), "{expression} under {mode}: {err}");
            assert!(!err.contains("ldftn"), "{expression} under {mode}: {err}");
        }
    }
}

/// `Vector.IsHardwareAccelerated` asked by the runtime's own code is `false` (the user's
/// request of 2026-11-01): `Enumerable.FillIncrementing`, which every `OrderBy(..)` reaches,
/// takes its vector branch from `Vector<int>.Count` elements -- 4 on arm64, 8 on x64 with
/// AVX2 -- and that branch is made of placeholders (`Vector<T>.Indices`, `Unsafe.SkipInit`).
/// So `nums` (five) answered on linux-x64 and was refused on the Mac (the sorting rows of the
/// two tests above are this test on arm64). The scalar branch is the framework's own IL, the one
/// it runs under `DOTNET_EnableHWIntrinsic=0` (measured on the Mac, 2026-11-01: the same
/// answers either way). **On x64 nothing here reaches the vector branch**: the corpus has no
/// program list of eight, and the spellings that make one (`new[] {..ten..}`,
/// `nums.Concat(nums)`) stop first at `RuntimeHelpers.GetMethodTable` on the object the
/// evaluation built -- `cil`'s `is_hardware_accelerated_is_false_only_for_the_runtime_s_own_code`
/// is the platform-free check. Asked in the expression itself the question is the program's,
/// and the program's answer stands: `true` on both arm64 and x64.
#[test]
fn the_user_s_hardware_question_is_the_program_s() {
    for mode in ["onRequest", "always"] {
        let stop = Stop::at("Linq", "linq", mode);
        stop.check(mode, &[("System.Numerics.Vector.IsHardwareAccelerated", "true", "bool")]);
    }
}

/// A lambda the expression wrote whose body throws is answered as a throw (2026-10-26,
/// `EVALUATOR.md` section 8 question 4): the body's `DivideByZeroException` is raised where
/// the delegate was invoked (`cil::Memory::delegate_threw`, the lifted branch's mechanism),
/// where until then it crossed the delegate boundary as an untyped error and the answer was a
/// refusal. The exception is one the evaluation raised itself, so there is no object
/// (reference 0), as for a built array's `IndexOutOfRangeException`. What the program says, on
/// .NET 10: `DivideByZeroException` from `First()`, `FindIndex` and `Exists` (a scratch
/// program, 2026-10-26). A `catch` around the `Invoke` is still the catch rule's refusal.
#[test]
fn a_lambda_whose_body_throws_is_answered_as_a_throw() {
    let threw = "System.DivideByZeroException";
    for mode in ["never", "onRequest", "always"] {
        let stop = Stop::at("Linq", "linq", mode);
        let mut expressions = vec!["people.FindIndex(p => 1 / (p.Age - p.Age) == 0)", "people.Exists(p => p.Age % (p.Age - p.Age) == 0)"];
        // `Select` builds an iterator, whose constructor reads `CurrentManagedThreadId`: a call
        // in the program, so not under `never`.
        if mode != "never" {
            expressions.push("nums.Select(n => 10 / (n - n)).First()");
        }
        for expression in expressions {
            let v = stop.eval(expression).unwrap_or_else(|e| panic!("{expression} under {mode} was refused: {e}"));
            assert_eq!(v.value, format!("'{expression}' threw an exception of type '{threw}'"), "{expression} under {mode}");
            let ty = thrown_type(expression, threw);
            assert_eq!((v.type_name.as_str(), v.thrown.as_deref(), v.lazy, v.reference), (ty.as_str(), Some(threw), false, 0), "{expression} under {mode}");
        }
        // The catch rule holds for a lambda's throw: `Person.Apply` catches it.
        let err = stop.answer("youngest.Apply(p => p.Age / (p.Age - 27))").unwrap_err();
        assert!(err.contains("the lambda failed inside a try block in 'Linq.Person.Apply'"), "{mode}: {err}");
    }
}

/// `MinValue / -1` and `MinValue % -1` (2026-10-31): the runtime raises `OverflowException`
/// for both, checked or unchecked, at 32 and 64 bits -- measured on linux-x64 .NET 10.0.13 (a
/// scratch program over non-constant operands), and on arm64 by the JIT's own check
/// (`SCK_ARITH_EXCPN` -> `CORINFO_HELP_OVERFLOW`, a `%` morphed to a `/` first; JIT source at
/// v10.0.13). Until then the fold wrapped silently (`int.MinValue / -1` answered
/// -2147483648 and `% -1` answered 0) and the interpreter raised ECMA's
/// `ArithmeticException`. Two literal constants are the compiler's fold, which this evaluator
/// takes unchecked as it takes every constant (`-2147483648 / -1` is -2147483648, the corpus
/// test's `uncheckedConstant`; Roslyn's checked default is CS0220 for `/`, and `0` for `%`).
#[test]
fn min_value_over_minus_one_is_the_runtimes_overflow() {
    let threw = "System.OverflowException";
    for mode in ["never", "always"] {
        let stop = Stop::at("Linq", "linq", mode);
        // The fold, at the root and in a lambda body over a parameter.
        for (expression, declared) in [
            ("int.MinValue / -1", "int"),
            ("int.MinValue % -1", "int"),
            ("long.MinValue / -1", "long"),
            ("long.MinValue % -1L", "long"),
            ("nums.FindIndex(n => int.MinValue / (n - n - 1) == 0)", "int"),
            ("nums.FindIndex(n => int.MinValue % (n - n - 1) == 0)", "int"),
            ("nums.Exists(n => long.MinValue / (n - n - 1) == 0)", "bool"),
        ] {
            let v = stop.eval(expression).unwrap_or_else(|e| panic!("{expression} under {mode} was refused: {e}"));
            assert_eq!(v.value, format!("'{expression}' threw an exception of type '{threw}'"), "{expression} under {mode}");
            assert_eq!((v.type_name.as_str(), v.thrown.as_deref()), (format!("{declared} {{{threw}}}").as_str(), Some(threw)), "{expression} under {mode}");
        }
        // Two constants: folded unchecked, as before.
        stop.check(mode, &[("-2147483648 / -1", "-2147483648", "int"), ("-2147483648 % -1", "0", "int"), ("-9223372036854775808 / -1L", "-9223372036854775808", "long")]);
        // The interpreter's `div` and `rem`, in CoreLib's own `Math.DivRem(int, int)`.
        let v = stop.eval("Math.DivRem(int.MinValue, -1)").unwrap_or_else(|e| panic!("Math.DivRem under {mode} was refused: {e}"));
        assert_eq!(v.value, format!("'Math.DivRem(int.MinValue, -1)' threw an exception of type '{threw}'"), "{mode}");
        assert_eq!(v.thrown.as_deref(), Some(threw), "{mode}");
    }
}

/// A lambda body that is a member chain **through a null** (2026-10-26, corpus `roamers` and
/// `trips`, whose second element has no `Home` / `Next`): the program's
/// `NullReferenceException`, raised where the delegate was invoked (`delegate_threw`), and a
/// chain that *ends* at a null of a class type answers that null, as the program's delegate
/// returns it. Until then a body that came to an object refused a null outright ("'t.Next.Next'
/// is a 'Linq.Trip', and a lambda's body is evaluated only when it comes to a C# primitive"),
/// so an operator that met the null before the throw (`ConvertAll` from the first element,
/// `First()`) never reached it. What the program says, on .NET 10 (the corpus's own
/// `roamersIndexLima` ... `tripsNextNextLast`, and a scratch program, 10.0.13): a throw for
/// every row of `threw`, `null` for the two `First()`/`Last()` rows, "Rome" for the other.
#[test]
fn a_lambda_body_through_a_null_is_answered_as_a_throw() {
    let threw = "System.NullReferenceException";
    for mode in ["never", "onRequest", "always"] {
        let stop = Stop::at("Linq", "linq", mode);
        let mut throws = vec![
            "roamers.FindIndex(p => p.Home.City == \"Lima\")",
            "roamers.Exists(p => p.Home.City == \"Lima\")",
            "trips.FindIndex(t => t.Next.Next.Name == \"x\")",
            // `ConvertAll` runs the body on every element: null from the first, then the throw.
            "trips.ConvertAll(t => t.Next.Next).Count",
            "roamers.ConvertAll(p => p.Home.City).Count",
        ];
        // `Select` builds an iterator, whose constructor reads `CurrentManagedThreadId`: a call
        // in the program, so not under `never`.
        if mode != "never" {
            throws.extend([
                "roamers.Select(p => p.Home.City).Last()",
                "trips.Select(t => t.Next.Next).Last()",
                "trips.Select(t => t.Next.Name).Last()",
                "trips.Select(t => t.Next.Start).Last()",
                "trips.Select(t => t.Next.Start.AddDays(1)).Last()",
            ]);
            stop.check(mode, &[("roamers.Select(p => p.Home.City).First()", "\"Rome\"", "string")]);
            // A null of a class type is the delegate's answer. Its type is the one a call's
            // null result has (`people.Find(p => p.Age > 100)` reads the same), not the
            // declared `Linq.Address`: a null the interpreter returns carries no type.
            for expression in ["roamers.Select(p => p.Home).Last()", "trips.Select(t => t.Next.Next).First()"] {
                let (value, _) = stop.answer(expression).unwrap_or_else(|e| panic!("{expression} under {mode} was refused: {e}"));
                assert_eq!(value, "null", "{expression} under {mode}");
            }
        }
        for expression in throws {
            let v = stop.eval(expression).unwrap_or_else(|e| panic!("{expression} under {mode} was refused: {e}"));
            assert_eq!(v.value, format!("'{expression}' threw an exception of type '{threw}'"), "{expression} under {mode}");
            let ty = thrown_type(expression, threw);
            assert_eq!((v.type_name.as_str(), v.thrown.as_deref(), v.lazy, v.reference), (ty.as_str(), Some(threw), false, 0), "{expression} under {mode}");
        }
    }
}

/// An object a lambda's live parameter reaches, compared with `null` (2026-10-31): C#'s
/// reference equality (§12.12.7), `Linq.Address` and `Linq.Person` declaring no `operator ==`,
/// so `p.Home != null` guards the `p.Home.City` after it. Until then the fold refused the
/// object outright ("'p.Home' is a 'Linq.Address', and a lambda's body is evaluated only when
/// it comes to a C# primitive") and the guard was never reached. The object's leaf now hands
/// the operator to the binder, as an operator over two locals is; with no operator of the
/// type's own the comparison is the reference's null check (a class that declares `==` is
/// `operators.rs`' `testClass == null`, its operator called with the null). Every value is the
/// program's, from a scratch program on .NET 10.0.13 over the same list (2026-10-31); a
/// comparison of two non-null objects still keeps the refusal, by the same sentence.
#[test]
fn a_lambda_parameter_s_object_compares_with_null() {
    for mode in ["never", "always"] {
        let stop = Stop::at("Linq", "linq", mode);
        stop.check(
            mode,
            &[
                ("roamers.FindIndex(p => p.Home != null && p.Home.City == \"Lima\")", "-1", "int"),
                ("roamers.FindIndex(p => p.Home != null && p.Home.City == \"Rome\")", "0", "int"),
                ("roamers.FindIndex(p => p.Home == null)", "1", "int"),
                ("roamers.FindIndex(p => null == p.Home)", "1", "int"),
                ("roamers.Exists(p => p.Home != null && p.Home.City == \"Rome\")", "true", "bool"),
                ("roamers.FindIndex(p => p != null)", "0", "int"),
                ("roamers.Exists(p => p == null)", "false", "bool"),
                ("roamers.FindIndex(p => (p.Home == null ? 1 : 0) == 1)", "1", "int"),
                // At the frame, a null and a non-null reference the program holds.
                ("roamers[1].Home == null", "true", "bool"),
                ("roamers[0].Home != null", "true", "bool"),
            ],
        );
        let err = stop.answer("roamers.FindIndex(p => p.Home == p.Home)").unwrap_err();
        assert!(err.contains("'p.Home' is a 'Linq.Address', and a lambda's body is evaluated only when it comes to a C# primitive"), "{mode}: {err}");
    }
}

/// A lambda whose parameter is a `decimal` reads it as the decimal it is (2026-10-26): the
/// interpreter holds a decimal element as a struct copy of `System.Decimal`, and the lambda's
/// binding now reads that copy as the C# primitive a decimal local already is, so `p > 2`
/// is decimal's comparison over the literal converted to decimal and `p * 2` keeps decimal's
/// scale (`3.0`, `27.50`); a decimal the body answers goes back as the struct the delegate
/// returns. Until then every row below was refused "read through its members ... and on its
/// own only as a C# primitive". Every expected value is the .NET 10 runtime's, from the corpus's
/// own locals (`pricesWhereSum` ...) and a scratch program run 2026-10-26. The `Where`/`Select`
/// rows need the iterator's `CurrentManagedThreadId` (`onRequest` and `always`); `Array`'s
/// loops and a selector `Sum` build no iterator and answer in every mode.
#[test]
fn a_decimal_lambda_parameter_is_read_as_the_decimal_it_is() {
    let table: &[(&str, &str, &str)] = &[
        ("prices.Where(p => p > 2).Sum()", "12.25", "decimal"),
        ("prices.Where(p => p > 2).Max()", "10", "decimal"),
        ("prices.Where(p => p > 2).Min()", "2.25", "decimal"),
        ("prices.Where(p => p > 2).Average()", "6.125", "decimal"),
        ("prices.Where(p => p > 2).First()", "2.25", "decimal"),
        ("prices.Where(p => p > 2.25m).Sum()", "10", "decimal"),
        ("prices.Where(p => p >= 2.25m).Count()", "2", "int"),
        ("prices.Select(p => p * 2).Sum()", "27.50", "decimal"),
        ("prices.Select(p => p * 2).Max()", "20", "decimal"),
        ("prices.Select(p => p * 2).Min()", "3.0", "decimal"),
        ("prices.Select(p => p * 2).First()", "3.0", "decimal"),
        ("prices.Select(p => p / 3).First()", "0.5", "decimal"),
        ("prices.Select(p => p + 0.10m).Sum()", "14.05", "decimal"),
        ("prices.Select(p => p > 2).First()", "false", "bool"),
        ("prices.Select(p => (double)p).Sum()", "13.75", "double"),
        ("prices.Max(p => p * 2)", "20", "decimal"),
    ];
    let every_mode: &[(&str, &str, &str)] = &[
        ("Array.FindIndex<decimal>(prices, p => p > 2)", "1", "int"),
        ("Array.Exists<decimal>(prices, p => p == 10)", "true", "bool"),
        // 2.25m * 4 is 9.00m, equal to 9 whatever the scale.
        ("Array.FindLastIndex<decimal>(prices, p => p * 4 == 9)", "1", "int"),
        ("prices.Sum(p => p)", "13.75", "decimal"),
    ];
    for mode in ["never", "onRequest", "always"] {
        let stop = Stop::at("Linq", "linq", mode);
        stop.check(mode, every_mode);
        if mode != "never" {
            stop.check(mode, table);
        }
        // An `int?` parameter, refused by its type's name here until the lifted operators
        // (2026-10-26, `lifted.rs`): `m > 5` is the lifted comparison, and 8 is at index 2.
        // Another struct is still refused by its type's name; the corpus has none to ask.
        assert_eq!(stop.answer("Array.FindIndex<int?>(maybes, m => m > 5)"), Ok(("2".into(), "int".into())), "{mode}");
    }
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
        // Binds in every mode; answers where its iterator can be built (2026-10-26, above).
        match stop.answer("people.Select(p => p.Age).Max()") {
            Ok(answer) => assert_eq!(answer, ("41".to_string(), "int".to_string()), "{mode}"),
            Err(err) => {
                assert_eq!(mode, "never", "{err}");
                assert!(!err.contains("cannot be inferred"), "{mode}: {err}");
            }
        }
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

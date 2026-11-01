//! The `T?` family NEXT.md's item 4 named as still refused (built 2026-10-31): a member of a
//! computed `T?` or a cast to one, a member of a lambda's `T?` parameter beyond
//! `HasValue`/`Value`/`GetValueOrDefault`, a lambda that returns a `T?`, boxing a `T?`, and the
//! `type` of a null answer. Every row was compiled and run with the .NET 10 SDK (10.0.402,
//! runtime 10.0.13) on a scratch copy of the corpus locals; the refusals are the compiler's
//! sentences (CS0029) and the runtime's throws. Two wrong answers found on the way are pinned
//! here too: `noneInt.Value` answered `0` (the field) where the getter throws, and
//! `object.Equals(noneInt, null)` answered `false` (a box of the `Nullable<int>` struct, where
//! C# boxes a null).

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
    fn at(corpus: &str, marker: &str, mode: &str) -> Stop {
        let one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let dll = built(corpus);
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
        let source = repo_root().join(format!("difftest/corpus/{corpus}/Program.cs"));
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

    /// Each row: the value and type, or `Err` with the refusal's sentence.
    fn check(&self, rows: &[(&str, Result<(&str, &str), &str>)], mode: &str) {
        for (expression, want) in rows {
            let got = self.eval(expression);
            match (want, got) {
                (Ok(want), Ok(v)) => assert_eq!((v.value.as_str(), v.type_name.as_str()), *want, "{expression} under {mode}"),
                (Err(want), Err(e)) => assert!(e.to_string().contains(want), "{expression} under {mode}: {e}"),
                (want, got) => panic!("{expression} under {mode}: wanted {want:?}, got {got:?}"),
            }
        }
    }
}

impl Drop for Stop {
    fn drop(&mut self) {
        let _ = self.engine.request(Request::Disconnect { terminate: true });
    }
}

/// A throw's value and type: the type is Visual Studio's `declared {thrown}` where the
/// expression's declared type is known (EVALUATOR.md section 8 question 4, "Built 2026-10-31"),
/// the exception's alone where it is not (`declared` empty).
fn threw(expression: &str, declared: &str, exception: &str) -> (String, String) {
    let type_name = if declared.is_empty() { exception.to_string() } else { format!("{declared} {{{exception}}}") };
    (format!("'{expression}' threw an exception of type '{exception}'"), type_name)
}

/// Corpus `Generics`: `int? someInt = 7`, `int? noneInt = null`. A member of a `T?` the
/// evaluation computed -- a cast to one, a lifted operator's answer -- is `Nullable<T>`'s own:
/// `HasValue` and `Value` from its fields (`Value` throws with no value), a method interpreted
/// against the copy. Until 2026-10-31 a cast with a member after it was refused as a cast to a
/// value type, and a parenthesised operator with one was the Phase 1 catch-all. Nothing runs in
/// the program, so `never` answers as `always` does.
#[test]
fn a_member_of_a_computed_nullable_is_nullables_own() {
    let throws = [
        threw("noneInt.Value", "int", "System.InvalidOperationException"),
        threw("noneInt.Value.ToString()", "string", "System.InvalidOperationException"),
        // `int` in C# (a scratch program's `typeof`, 2026-10-31): the throw-type walk
        // (`binder::static_type_name`) types the cast to `T?`, then the member (it named the
        // exception alone until 2026-10-31).
        threw("((int?)null).Value", "int", "System.InvalidOperationException"),
        // `int`: `noneInt + 1` is an `int?` by the lifted rules, and its `Value` an `int`.
        threw("(noneInt + 1).Value", "int", "System.InvalidOperationException"),
    ];
    let rows: &[(&str, Result<(&str, &str), &str>)] = &[
        // The wrong answer: the `value` field's zero, where `get_Value` throws.
        ("noneInt.Value", Ok((&throws[0].0, &throws[0].1))),
        ("noneInt.Value.ToString()", Ok((&throws[1].0, &throws[1].1))),
        ("someInt.Value", Ok(("7", "int"))),
        ("((int?)5).HasValue", Ok(("true", "bool"))),
        ("((int?)5).Value", Ok(("5", "int"))),
        ("((long?)someInt).HasValue", Ok(("true", "bool"))),
        ("((long?)someInt).Value", Ok(("7", "long"))),
        ("((int?)null).HasValue", Ok(("false", "bool"))),
        ("((int?)null).Value", Ok((&throws[2].0, &throws[2].1))),
        ("((long?)noneInt).GetValueOrDefault()", Ok(("0", "long"))),
        ("((int?)5).ToString()", Ok(("\"5\"", "string"))),
        ("((int?)null).ToString()", Ok(("\"\"", "string"))),
        ("((int?)5).GetHashCode()", Ok(("5", "int"))),
        ("((int?)5).Equals(5)", Ok(("true", "bool"))),
        ("((int?)null).Equals(null)", Ok(("true", "bool"))),
        ("((int?)null).GetValueOrDefault(9)", Ok(("9", "int"))),
        ("((decimal?)someInt).Value", Ok(("7", "decimal"))),
        ("((double?)someInt).ToString()", Ok(("\"7\"", "string"))),
        ("(someInt + 1).HasValue", Ok(("true", "bool"))),
        ("(someInt + 1).Value", Ok(("8", "int"))),
        ("(noneInt + 1).HasValue", Ok(("false", "bool"))),
        ("(noneInt + 1).Value", Ok((&throws[3].0, &throws[3].1))),
        ("(someInt + 1).ToString()", Ok(("\"8\"", "string"))),
        ("(noneInt + 1).ToString()", Ok(("\"\"", "string"))),
        ("(someInt + 1).Value.CompareTo(5)", Ok(("1", "int"))),
        ("(true ? someInt : 0).HasValue", Ok(("true", "bool"))),
        ("(-someInt).Value", Ok(("-7", "int"))),
        ("(someInt + 1).Value + 1", Ok(("9", "int"))),
        ("(noneInt + 1).GetValueOrDefault() + 1", Ok(("1", "int"))),
        // The same root for an operator that is not lifted: its value, walked on.
        ("(noneInt ?? 3).CompareTo(2)", Ok(("1", "int"))),
        ("(1 + 2).ToString()", Ok(("\"3\"", "string"))),
        ("((long)someInt).ToString()", Ok(("\"7\"", "string"))),
    ];
    for mode in ["never", "always"] {
        Stop::at("Generics", "generics", mode).check(rows, mode);
    }
    // A `T?` a null-conditional answered, walked into the same way: its member was "not read".
    // `int` in C#: the parenthesised `?.` group is an `int?` (§12.8.8), and its `Value` an
    // `int` (the throw-type walk types the group since 2026-10-31).
    let none = threw("(child_null?.i_child).Value", "int", "System.InvalidOperationException");
    let conditional: &[(&str, Result<(&str, &str), &str>)] = &[
        ("(child?.i_child).HasValue", Ok(("true", "bool"))),
        ("(child?.i_child).Value", Ok(("402", "int"))),
        ("(child?.i_child).ToString()", Ok(("\"402\"", "string"))),
        ("(child_null?.i_child).HasValue", Ok(("false", "bool"))),
        ("(child_null?.i_child).Value", Ok((&none.0, &none.1))),
    ];
    Stop::at("ported/VSCodeTestEvaluate", "BREAK6", "never").check(conditional, "never");
}

/// The throw-type walk's shapes built 2026-10-31 beyond the four rows above: a `?.` chain that
/// ends at a value type is that type's `T?` (C# §12.8.8, `a?.Count` is an `int?`; the walk
/// did not lift it, and named the exception alone rather than guess), and a `??` is typed by
/// §12.15 -- a `T?` left with a `T` right is a `T`, two `T?` a `T?`, two `string`s a
/// `string` -- at the root and as a parenthesised receiver; a keyword-qualified static is
/// typed as a type-qualified one (`string.Empty.Substring(5)` a `string`). Each declared type
/// is the C# compiler's, from a scratch program's `typeof` over the same declarations (.NET
/// SDK 10.0.402, 2026-10-31); each row named the exception alone before.
#[test]
fn a_throw_is_typed_through_lifts_coalescing_and_keyword_statics() {
    let generics = [
        threw("noneInt ?? (int)noneInt", "int", "System.InvalidOperationException"),
        threw("(noneInt ?? noneInt).Value", "int", "System.InvalidOperationException"),
        threw("(noneText ?? noneText).Length", "int", "System.NullReferenceException"),
        threw("string.Empty.Substring(5)", "string", "System.ArgumentOutOfRangeException"),
    ];
    let exprs = ["noneInt ?? (int)noneInt", "(noneInt ?? noneInt).Value", "(noneText ?? noneText).Length", "string.Empty.Substring(5)"];
    let rows: Vec<(&str, Result<(&str, &str), &str>)> = exprs.iter().zip(&generics).map(|(e, (v, t))| (*e, Ok((v.as_str(), t.as_str())))).collect();
    Stop::at("Generics", "generics", "always").check(&rows, "always");

    let members = [
        threw("raised?.Getters.Refused", "int?", "System.InvalidOperationException"),
        threw("raised?.Getters.Quotient", "int?", "System.DivideByZeroException"),
        threw("(raised?.Getters.Quotient).Value", "int", "System.DivideByZeroException"),
    ];
    let exprs = ["raised?.Getters.Refused", "raised?.Getters.Quotient", "(raised?.Getters.Quotient).Value"];
    let rows: Vec<(&str, Result<(&str, &str), &str>)> = exprs.iter().zip(&members).map(|(e, (v, t))| (*e, Ok((v.as_str(), t.as_str())))).collect();
    Stop::at("Members", "members", "always").check(&rows, "always");
}

/// A `T?` reaching a reference type is a boxing conversion (§10.2.9), and C# boxes what it
/// holds: a null, or its `T`. A `Nullable<T>` the program holds, a computed one and a cast to
/// `object` or an interface `T` implements. Before 2026-10-31 the cast of a local was refused
/// as a struct's box, an interface was CS0030, a computed `T?` argument was refused by name,
/// and a local passed to `object` was boxed as the `Nullable<int>` struct --
/// `object.Equals(noneInt, null)` answered `false`.
#[test]
fn a_nullable_boxes_to_its_value_or_to_null() {
    let rows: &[(&str, Result<(&str, &str), &str>)] = &[
        ("(object)someInt", Ok(("7", "int"))),
        ("(object)noneInt", Ok(("null", "object"))),
        ("(object)((int?)5)", Ok(("5", "int"))),
        ("(object)(noneInt + 1)", Ok(("null", "object"))),
        ("(IComparable)someInt", Ok(("7", "int"))),
        ("(IComparable)noneInt", Ok(("null", "System.IComparable"))),
        ("object.Equals(someInt, 7)", Ok(("true", "bool"))),
        ("object.Equals(noneInt, null)", Ok(("true", "bool"))),
        ("object.ReferenceEquals(noneInt, null)", Ok(("true", "bool"))),
        ("object.ReferenceEquals(someInt, null)", Ok(("false", "bool"))),
        ("object.Equals(someInt + 1, 8)", Ok(("true", "bool"))),
        ("object.ReferenceEquals(noneInt + 1, null)", Ok(("true", "bool"))),
        ("object.Equals((long?)someInt, 7L)", Ok(("true", "bool"))),
        ("object.Equals((long?)someInt, 7)", Ok(("false", "bool"))),
    ];
    for mode in ["never", "always"] {
        Stop::at("Generics", "generics", mode).check(rows, mode);
    }
}

/// Corpus `Linq`: `maybes`, an `int?[]` of 4, null, 8. A lambda's `T?` parameter keeps the
/// `Nullable<int>` copy it was passed beside its lifted reading, so a member other than
/// `HasValue`/`Value`/`GetValueOrDefault` is `Nullable<T>`'s own, interpreted against the copy
/// (`m.ToString()` of a null is `""`), and `m.Value.CompareTo(5)` walks on from `Value`. A
/// guard that short-circuits skips a right side that would have thrown, as C# does (the fold
/// passed only a primitive's failure over until 2026-10-31). `Array.FindIndex` builds no
/// iterator, so `never` answers; `Where`/`Select` are asked under `onRequest` and `always`.
#[test]
fn a_nullable_lambda_parameter_has_nullables_members() {
    // `int` in C#: a generic method whose return type names no type parameter is typed by the
    // throw-type walk since 2026-10-31.
    let throws = threw("Array.FindIndex(maybes, m => m.Value.CompareTo(5) > 0)", "int", "System.InvalidOperationException");
    let direct: &[(&str, Result<(&str, &str), &str>)] = &[
        ("Array.FindIndex(maybes, m => m.ToString() == \"\")", Ok(("1", "int"))),
        ("Array.FindIndex(maybes, m => m.ToString() == \"8\")", Ok(("2", "int"))),
        ("Array.FindIndex(maybes, m => m.Equals(8))", Ok(("2", "int"))),
        ("Array.FindIndex(maybes, m => m.Equals(null))", Ok(("1", "int"))),
        ("Array.FindIndex(maybes, m => m.GetHashCode() == 0)", Ok(("1", "int"))),
        ("Array.FindIndex(maybes, m => m.HasValue && m.Value.CompareTo(5) > 0)", Ok(("2", "int"))),
        ("Array.FindIndex(maybes, m => !m.HasValue || m.Value.CompareTo(5) > 0)", Ok(("1", "int"))),
        ("Array.FindIndex(maybes, m => m.Value.CompareTo(5) > 0)", Ok((&throws.0, &throws.1))),
        ("Array.FindIndex(maybes, m => (m + 1).HasValue)", Ok(("0", "int"))),
        ("Array.FindIndex(maybes, m => (m * 2).GetValueOrDefault() == 16)", Ok(("2", "int"))),
    ];
    for mode in ["never", "always"] {
        Stop::at("Linq", "linq", mode).check(direct, mode);
    }
    let iterated: &[(&str, Result<(&str, &str), &str>)] = &[
        ("maybes.Where(m => m.ToString() == \"8\").Count()", Ok(("1", "int"))),
        ("maybes.Where(m => m.Equals(4)).Count()", Ok(("1", "int"))),
        ("maybes.Select(m => m.GetHashCode()).Sum()", Ok(("12", "int"))),
        ("maybes.Where(m => m.GetValueOrDefault().ToString() == \"0\").Count()", Ok(("1", "int"))),
        ("maybes.Select(m => m.ToString()).ElementAt(1)", Ok(("\"\"", "string"))),
        ("maybes.Select(m => m.Value.ToString()).First()", Ok(("\"4\"", "string"))),
        ("maybes.Select(m => m.HasValue ? m.Value : 0).Sum()", Ok(("12", "int"))),
        ("maybes.Select(m => m.HasValue ? m.Value.CompareTo(5) : 9).Sum()", Ok(("9", "int"))),
        // Passed on to `object`: boxed to its `int`, or a null.
        ("maybes.Where(m => object.Equals(m, 8)).Count()", Ok(("1", "int"))),
        ("maybes.Where(m => object.ReferenceEquals(m, null)).Count()", Ok(("1", "int"))),
    ];
    for mode in ["onRequest", "always"] {
        Stop::at("Linq", "linq", mode).check(iterated, mode);
    }
}

/// A lambda whose body C# types as a `T?` (built 2026-10-31): output type inference types it
/// as one (`Select`'s `TResult` was CS0411), betterness picks the selector returning it
/// (`Max(m => m + 1)` was ambiguous among ten), and the answer goes back to the program's
/// code as the `Nullable<U>` its delegate returns. A body the delegate's return does not take
/// is the compiler's CS0029. `ConvertAll` and a selector `Max`/`Sum` build no iterator, so
/// `never` answers them.
#[test]
fn a_lambda_returns_a_nullable_as_one() {
    let direct: &[(&str, Result<(&str, &str), &str>)] = &[
        ("maybes.Max(m => m + 1)", Ok(("9", "int?"))),
        ("maybes.Sum(m => m * 2)", Ok(("24", "int?"))),
        ("maybes.Max(m => m.HasValue ? m : -1)", Ok(("8", "int?"))),
        ("Array.ConvertAll(maybes, m => m + 1)[2]", Ok(("9", "int?"))),
        ("Array.ConvertAll(maybes, m => m + 1)[1]", Ok(("null", "int?"))),
        ("Array.ConvertAll(maybes, m => (long?)m * 2)[2]", Ok(("16", "long?"))),
        ("maybes.Where(m => m).Count()", Err("Cannot implicitly convert type 'int?' to 'bool'")),
        ("Array.FindIndex(maybes, m => m + 1)", Err("Cannot implicitly convert type 'int?' to 'bool'")),
    ];
    for mode in ["never", "always"] {
        Stop::at("Linq", "linq", mode).check(direct, mode);
    }
    let iterated: &[(&str, Result<(&str, &str), &str>)] = &[
        ("maybes.Select(m => m + 1).Sum()", Ok(("14", "int?"))),
        ("maybes.Select(m => m + 1).First()", Ok(("5", "int?"))),
        ("maybes.Select(m => m + 1).Last()", Ok(("9", "int?"))),
        ("maybes.Select(m => m * 2).Max()", Ok(("16", "int?"))),
        ("maybes.Select(m => m).Count()", Ok(("3", "int"))),
        ("maybes.Select(m => m).ElementAt(1)", Ok(("null", "int?"))),
        ("maybes.Select(m => -m).Min()", Ok(("-8", "int?"))),
        ("maybes.Select(m => m == null ? 0 : m).Sum()", Ok(("12", "int?"))),
        ("maybes.Select(m => (long?)m).Sum()", Ok(("12", "long?"))),
        ("maybes.Select(m => m + 1.5).Sum()", Ok(("15", "double?"))),
        // Not a `T?`: `??` with an `int` right side is an `int` (§12.15's `A0`).
        ("maybes.Select(m => m ?? -1).Sum()", Ok(("11", "int"))),
        ("maybes.Select(m => m > 4).Count()", Ok(("3", "int"))),
    ];
    for mode in ["onRequest", "always"] {
        Stop::at("Linq", "linq", mode).check(iterated, mode);
    }
}

/// A null an interpreted call returns reads the type the call's signature declares, as C#
/// types it (`List<Person>.Find` is a `Linq.Person`); it read `object`, the untyped literal's,
/// until 2026-10-31. It is still a null to `==` and to a member after it (the program's
/// `NullReferenceException`). `(string)null` is a null `string`.
#[test]
fn a_null_answer_reads_the_type_it_was_declared_with() {
    let member = threw("people.Find(p => p.Age > 100).Name", "string", "System.NullReferenceException");
    let rows: &[(&str, Result<(&str, &str), &str>)] = &[
        ("people.Find(p => p.Age > 100)", Ok(("null", "Linq.Person"))),
        ("people.Find(p => p.Age > 100) == null", Ok(("true", "bool"))),
        ("people.Find(p => p.Age > 100) != null", Ok(("false", "bool"))),
        ("people.Find(p => p.Age > 100).Name", Ok((&member.0, &member.1))),
        ("(string)null", Ok(("null", "string"))),
        ("(string)null + (string)null", Ok(("\"\"", "string"))),
    ];
    for mode in ["never", "always"] {
        Stop::at("Linq", "linq", mode).check(rows, mode);
    }
    let iterated: &[(&str, Result<(&str, &str), &str>)] = &[
        ("trips.Select(t => t.Next.Next).First()", Ok(("null", "Linq.Trip"))),
        ("trips.Select(t => t.Next.Next).First() == null", Ok(("true", "bool"))),
        ("roamers.Select(p => p.Home).Last()", Ok(("null", "Linq.Address"))),
        ("words.FirstOrDefault(w => w.Length > 50)", Ok(("null", "string"))),
        ("words.FirstOrDefault(w => w.Length > 50) ?? \"none\"", Ok(("\"none\"", "string"))),
    ];
    Stop::at("Linq", "linq", "always").check(iterated, "always");
}

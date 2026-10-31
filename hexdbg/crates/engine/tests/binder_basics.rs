//! Three binder defects measured on corpus `Basics` at `probe` (NEXT.md, "Found 2026-10-25"),
//! fixed 2026-10-25 (`EVALUATOR.md` section 8, "the binder's four defects"): a value type
//! reaches `object`, `System.ValueType` and its interfaces by **boxing** in argument
//! conversion (§10.2.9); **`System.Array`'s members** are bound on an array (§17.2.2); and a
//! **cast to a reference type** is evaluated (§12.9.7) rather than refused as a shape.
//!
//! Every expected value is the .NET 10 compiler's and runtime's, from a copy of the corpus
//! types compiled and run (2026-10-25); every refusal that is C#'s carries the compiler's own
//! sentence. Asked as an explicit request (`repl`), so `onRequest` makes what `always` makes.

mod common;

use std::sync::mpsc::Receiver;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use common::{built, marker_line, repo_root, wait_stopped};
use engine::{DebugEvent, Engine, Error, EvalContext, FuncEvalOverrides, LaunchConfig, LineBreakpoint, Reply, Request, Variable};

/// One debuggee at a time (`gates.rs`, 2026-09-25).
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

const MODES: [&str; 3] = ["never", "onRequest", "always"];

struct Stop {
    engine: Engine,
    _events: Receiver<DebugEvent>,
    frame_id: u32,
    _one: MutexGuard<'static, ()>,
}

impl Stop {
    fn at(mode: &str) -> Stop {
        let one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let dll = built("Basics");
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
        let source = repo_root().join("difftest/corpus/Basics/Program.cs");
        let breakpoint = LineBreakpoint { line: marker_line(&source, "probe"), ..Default::default() };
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

fn ok(value: &str, type_name: &str) -> std::result::Result<(String, String), String> {
    Ok((value.to_string(), type_name.to_string()))
}

fn refused(sentence: &str) -> std::result::Result<(String, String), String> {
    Err(sentence.to_string())
}

/// A throw is an answer (`EVALUATOR.md` section 8 question 4): the expression and the
/// exception named, the exception's type as the type.
fn threw(expression: &str, exception: &str) -> std::result::Result<(String, String), String> {
    Ok((format!("'{expression}' threw an exception of type '{exception}'"), exception.to_string()))
}

/// [`threw`] where the expression's declared type is known: the type reads as Visual
/// Studio's, `declared {exception}` (the user's decision of 2026-10-31).
fn threw_as(expression: &str, exception: &str, declared: &str) -> std::result::Result<(String, String), String> {
    Ok((format!("'{expression}' threw an exception of type '{exception}'"), format!("{declared} {{{exception}}}")))
}

/// Boxing in argument conversion: the same answer in every mode, since nothing is made in the
/// program -- the box is the interpretation's own.
fn boxing() -> Vec<Row> {
    vec![
        // The measured row: a false CS1503 until this.
        ("Basics.Probes.Id<object>(7)", ok("7", "int")),
        ("Probes.Id<object>(flag)", ok("true", "bool")),
        ("Probes.Id<object>(ratio)", ok("1.5", "double")),
        ("Probes.Id<object>('c')", ok("99 'c'", "char")),
        ("Probes.Id<object>(7L)", ok("7", "long")),
        ("Probes.Id<object>(numbers[2])", ok("4", "int")),
        ("Probes.Id<object>(numbers.Length)", ok("5", "int")),
        // `System.ValueType` and an interface the framework struct implements, generic or not.
        ("Probes.Id<System.ValueType>(7)", ok("7", "int")),
        ("Probes.Id<System.IComparable>(7)", ok("7", "int")),
        ("Probes.Id<System.IComparable<int>>(7)", ok("7", "int")),
        // A reference is not boxed, and was never refused.
        ("Probes.Id<object>(text)", ok("\"hello\"", "string")),
        // The box is a box: its runtime type is the value's, and `Object.ToString()`
        // dispatches to `Int32.ToString()`.
        ("Probes.Id<object>(7) is int", ok("true", "bool")),
        ("Probes.Id<object>(7).ToString()", ok("\"7\"", "string")),
        // `Object.Equals(object, object)` boxes both and asks `Int32.Equals(object)`;
        // `ReferenceEquals` sees two boxes, as the program would.
        ("object.Equals(1, 1)", ok("true", "bool")),
        ("object.Equals(1, 2)", ok("false", "bool")),
        ("object.ReferenceEquals(1, 1)", ok("false", "bool")),
        // What C# refuses, it still refuses: CS1503 with the compiler's types.
        ("Probes.Id<string>(7)", refused("'Probes.Id<string>(7)' is not evaluated: argument 1: cannot convert from 'int' to 'string'")),
        (
            "Probes.Id<System.IDisposable>(7)",
            refused("'Probes.Id<System.IDisposable>(7)' is not evaluated: argument 1: cannot convert from 'int' to 'System.IDisposable'"),
        ),
    ]
}

#[test]
fn a_value_type_reaches_object_and_its_interfaces_by_boxing_in_every_mode() {
    for mode in MODES {
        let stop = Stop::at(mode);
        for (expression, expected) in boxing() {
            assert_eq!(stop.answer(expression), expected, "{expression} under {mode}");
        }
    }
}

/// `System.Array`'s members on an `int[]`. Where the member's IL reaches a runtime
/// placeholder (`RuntimeHelpers.GetMethodTable`, `NativeLength`), `never` refuses by name and
/// the modes that make calls answer; the rest answer in every mode.
fn array_members() -> Vec<(&'static str, std::result::Result<(String, String), String>, bool)> {
    // (expression, the compiler's answer, answered under `never` too)
    vec![
        ("numbers.Rank", ok("1", "int"), false),
        ("numbers.LongLength", ok("5", "long"), false),
        ("numbers.GetLength(0)", ok("5", "int"), false),
        ("numbers.GetUpperBound(0)", ok("4", "int"), false),
        ("numbers.GetLowerBound(0)", ok("0", "int"), false),
        ("numbers.IsReadOnly", ok("false", "bool"), true),
        ("numbers.IsFixedSize", ok("true", "bool"), true),
        ("numbers.IsSynchronized", ok("false", "bool"), true),
        ("numbers.SyncRoot", ok("{int[5]}", "int[]"), true),
        ("numbers.ToString()", ok("\"System.Int32[]\"", "string"), true),
        ("numbers.Equals(numbers)", ok("true", "bool"), true),
        ("numbers.Equals(names)", ok("false", "bool"), true),
        ("numbers.GetEnumerator().MoveNext()", ok("true", "bool"), false),
        // `GetValue` returns the box `InternalGetValue` (made in the program) hands it, read at
        // the type it holds (2026-10-26; it was "it returns a 'object', which is not rendered
        // yet"). The .NET 10 runtime: 4, a System.Int32.
        ("numbers.GetValue(2)", ok("4", "int"), false),
        ("numbers.GetValue(2).ToString()", ok("\"4\"", "string"), false),
    ]
}

#[test]
fn an_arrays_members_are_system_arrays() {
    for mode in MODES {
        let stop = Stop::at(mode);
        for (expression, expected, under_never) in array_members() {
            let got = stop.answer(expression);
            if mode == "never" && !under_never {
                let why = got.expect_err(expression);
                assert!(why.contains("is not evaluated") && !why.contains("does not contain a definition"), "{expression} under never: {why}");
            } else {
                assert_eq!(got, expected, "{expression} under {mode}");
            }
        }
        // Under `never`, `LongLength`'s `Unsafe.As<RawArrayData>(this).Length` is refused in
        // words, where it was a bare "QueryInterface failed: E_NOINTERFACE" (2026-10-26).
        if mode == "never" {
            for expression in ["numbers.LongLength", "numbers.GetEnumerator().MoveNext()"] {
                let why = stop.answer(expression).expect_err(expression);
                assert!(
                    why.contains("reading 'System.Runtime.CompilerServices.RawArrayData.Length'")
                        && why.contains("an 'Unsafe.As' reinterpretation of its memory")
                        && !why.contains("E_NOINTERFACE"),
                    "{expression} under never: {why}"
                );
            }
        }
        // `Array.GetEnumerator()` builds an `ArrayEnumerator` in the interpretation, which is
        // refused as an answer as every object it built is (section 8 question 8) -- found
        // now, where it was "'int[]' does not contain a definition".
        let why = stop.answer("numbers.GetEnumerator()").expect_err("an enumerator the evaluation built");
        assert!(why.contains("a new 'System.ArrayEnumerator' that this evaluation built"), "{why}");
        // And a member `System.Array` does not have is still C#'s CS1061 on the array.
        assert_eq!(
            stop.answer("numbers.Foo()"),
            refused("'int[]' does not contain a definition for 'Foo' and no accessible extension method 'Foo' accepting a first argument of type 'int[]' could be found"),
        );
    }
}

/// Casts to a reference type (§12.9.7): the same in every mode, since a cast reads types and
/// runs nothing. Until 2026-10-25 every one of these was the Phase 1 catch-all.
fn casts() -> Vec<Row> {
    vec![
        // Boxing: the value, at its own type, as a box a call returns is shown.
        ("(object)5", ok("5", "int")),
        ("(object)flag", ok("true", "bool")),
        ("(System.IComparable)5", ok("5", "int")),
        ("(System.ValueType)5", ok("5", "int")),
        ("((object)5).ToString()", ok("\"5\"", "string")),
        ("(object)5 is int", ok("true", "bool")),
        // A reference is the same reference, live.
        ("(object)text", ok("\"hello\"", "string")),
        ("(object)missing", ok("null", "object")),
        ("(System.Collections.IEnumerable)numbers", ok("{int[5]}", "int[]")),
        ("(Basics.Node)(object)chain", ok("{Basics.Node}", "Basics.Node")),
        ("((Basics.Node)(object)chain).Name", ok("\"head\"", "string")),
        ("(object)chain.Next", ok("{Basics.Node}", "Basics.Node")),
        ("(string)(object)text", ok("\"hello\"", "string")),
        ("((string)(object)text).Length", ok("5", "int")),
        ("((object)numbers).ToString()", ok("\"System.Int32[]\"", "string")),
        // The rest of the chain is bound on the cast's type: an interface's members,
        // dispatched on the array or the list (`ICollection.Count` is explicit on `Array`).
        ("((System.Collections.IList)numbers).Count", ok("5", "int")),
        ("((System.Collections.ICollection)names).Count", ok("2", "int")),
        ("((System.Collections.Generic.IList<int>)numbers)[2]", ok("4", "int")),
        ("((System.Collections.Generic.ICollection<int>)numbers).Count", ok("5", "int")),
        ("((System.Collections.Generic.IReadOnlyList<int>)numbers).Count", ok("5", "int")),
        // A vector is an `IList<int>` (the runtime's interfaces, not `System.Array`'s); this
        // answered `false` until the cast found it.
        ("numbers is System.Collections.Generic.IList<int>", ok("true", "bool")),
        // A cast that fails at run time is the program's InvalidCastException.
        // A failed cast is the program's InvalidCastException, answered as a throw (EVALUATOR.md
        // section 8 question 4).
        ("(string)(object)chain", threw_as("(string)(object)chain", "System.InvalidCastException", "string")),
        ("(Basics.ILabelled)(object)chain", threw_as("(Basics.ILabelled)(object)chain", "System.InvalidCastException", "Basics.ILabelled")),
        // One the compiler rejects is its CS0030, in its words: `Node` is sealed and does not
        // implement `ILabelled`; an array implements neither `IDisposable` nor
        // `IEnumerable<long>`; an `int` does not box to `IDisposable`.
        ("(string)chain", refused("Cannot convert type 'Basics.Node' to 'string'")),
        ("(Basics.ILabelled)chain", refused("Cannot convert type 'Basics.Node' to 'Basics.ILabelled'")),
        ("(Basics.Node)text", refused("Cannot convert type 'string' to 'Basics.Node'")),
        ("(string)numbers", refused("Cannot convert type 'int[]' to 'string'")),
        ("(System.IDisposable)numbers", refused("Cannot convert type 'int[]' to 'System.IDisposable'")),
        ("(System.Collections.Generic.IEnumerable<long>)numbers", refused("Cannot convert type 'int[]' to 'System.Collections.Generic.IEnumerable<long>'")),
        ("(System.IDisposable)5", refused("Cannot convert type 'int' to 'System.IDisposable'")),
        // A boxed value keeps its static type as an argument: C#'s CS1503 from `object`, and a
        // box again where `object` is taken.
        ("Probes.Id<int>((object)5)", refused("'Probes.Id<int>((object)5)' is not evaluated: argument 1: cannot convert from 'object' to 'int'")),
        ("Probes.Id<object>((object)5)", ok("5", "int")),
        // `object` has no operator but reference equality and concatenation with a string: the
        // compiler's CS0019 and CS0023, word for word (2026-10-26; the Phase 1 catch-all).
        ("((object)5) + 1", refused("Operator '+' cannot be applied to operands of type 'object' and 'int'")),
        ("1 + (object)5", refused("Operator '+' cannot be applied to operands of type 'int' and 'object'")),
        ("((object)5) == 5", refused("Operator '==' cannot be applied to operands of type 'object' and 'int'")),
        ("((object)5) > 1", refused("Operator '>' cannot be applied to operands of type 'object' and 'int'")),
        ("-(object)5", refused("Operator '-' cannot be applied to operand of type 'object'")),
        // An unboxing is a cast to a value type, not built: refused by name, never answered by
        // a numeric conversion (`(long)(object)5` throws in C#).
        (
            "(long)(object)5",
            refused("'(long)(object)5' is not evaluated: a cast to the value type 'long' from a value that is not a C# primitive (an unboxing, or an explicit conversion) is not built"),
        ),
    ]
}

#[test]
fn a_cast_to_a_reference_type_converts_or_throws_as_csharp_does_in_every_mode() {
    for mode in MODES {
        let stop = Stop::at(mode);
        for (expression, expected) in casts() {
            assert_eq!(stop.answer(expression), expected, "{expression} under {mode}");
        }
        // Through the cast's interface, `IEnumerable.GetEnumerator()` dispatches to
        // `Array.GetEnumerator()`, whose `ArrayEnumerator` is refused as a built object.
        let why = stop.answer("((System.Collections.IEnumerable)numbers).GetEnumerator()").expect_err("a built enumerator");
        assert!(why.contains("a new 'System.ArrayEnumerator' that this evaluation built"), "{why}");
    }
}

//! A call to a method with a `params` parameter, in both forms (C# §12.6.4.2; 2026-11-13).
//! One corpus file, `difftest/corpus/Extensions/Params.cs`, whose methods answer which
//! overload ran and what it was handed; every value below is the C# compiler's, measured by
//! `difftest/tools/compiler_sweep.py --set params` over the same file (.NET 10 SDK).
//!
//! - The **normal form** hands over the collection itself and is tried first:
//!   `Gather.Count(pints)`, `Gather.Count(null)`, a `string[]` to `params object[]` (array
//!   covariance).
//! - The **expanded form** applies only where the normal form does not: the arguments are
//!   converted to the element type and gathered into the array the compiler would have built,
//!   on the interpretation's own heap -- under `never`, so no call is made in the program
//!   and nothing is allocated there.
//! - **Betterness** (§12.6.4.3 and C# 13's params collections): a normal form over an
//!   expanded one with the same parameter list, more declared parameters, the better
//!   conversions, a span over an array.
//! - **Refused, by name**: the conversions of one argument to a span (the normal form of a
//!   `params ReadOnlySpan<T>`), a `params IEnumerable<T>`, and a call that has to be made in
//!   the program with a collection the evaluation gathered.
//!
//! Until 2026-11-13 every expanded call here was refused ("takes a 'params' argument list,
//! and a call in its expanded form ... is not evaluated"), and before 2026-11-02 as CS1503/
//! CS1501; so the tables fail with the change off.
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

    fn eval(&self, expression: &str) -> Result<(String, String), String> {
        match self.engine.request(Request::Evaluate { expression: expression.into(), frame_id: Some(self.frame_id), context: EvalContext::Repl }) {
            Ok(Reply::Evaluate(Variable { value, type_name, .. })) => Ok((value, type_name)),
            Ok(other) => panic!("unexpected reply {other:?}"),
            Err(e) => Err(e.to_string()),
        }
    }

    fn check(&self, mode: &str, table: &[(&str, &str, &str)]) {
        for (expression, value, ty) in table {
            assert_eq!(self.eval(expression), Ok((value.to_string(), ty.to_string())), "{expression} under {mode}");
        }
    }

    fn refusal(&self, expression: &str) -> String {
        match self.eval(expression) {
            Err(message) => message,
            Ok(answer) => panic!("{expression} answered {answer:?}"),
        }
    }
}

impl Drop for Stop {
    fn drop(&mut self) {
        let _ = self.engine.request(Request::Disconnect { terminate: true });
    }
}

/// One method, both forms. `pints` is `{ 4, 5, 6 }`, `pwords` `{ "a", "b", "c" }`, `pobjects`
/// `{ 1, "two", null }`, `pnone` a null `int[]`, `pboxed` the `string[]` declared `object`;
/// `vi` -7, `vb` 200, `vs` -300, `vsb` -3, `vc` 'c', `vl` -9.
const ONE_METHOD: [(&str, &str, &str); 30] = [
    // Expanded: nothing, one, several; each element converted to `int` as an argument is.
    ("Gather.Count()", "0", "int"),
    ("Gather.Count(1)", "1", "int"),
    ("Gather.Count(1, 2, 3)", "3", "int"),
    ("Gather.Sum(1, 2, 3)", "6", "int"),
    ("Gather.Sum(vi, vb, vs)", "-107", "int"),
    ("Gather.Sum(vsb, vc)", "96", "int"),
    ("Gather.Sum(2 + 3, vi * 2)", "-9", "int"),
    ("Gather.Sum(pints[0], pints[2])", "10", "int"),
    ("Gather.Total(vi, vl)", "-16", "long"),
    ("Gather.Bytes(200, 100)", "300", "int"),
    ("Gather.Words(\"--\", \"a\", \"b\")", "202", "int"),
    // Normal: the array itself, null, a null local.
    ("Gather.Count(pints)", "3", "int"),
    ("Gather.Sum(pints)", "15", "int"),
    ("Gather.Count(null)", "-1", "int"),
    ("Gather.Count(pnone)", "-1", "int"),
    ("Gather.Words(\",\", pwords)", "103", "int"),
    // `params object[]`: an `int[]` is one element, a `string[]` the array (covariance),
    // and an `object` holding a `string[]` one element -- by its declared type.
    ("Gather.Objects()", "0", "int"),
    ("Gather.Objects(1, \"a\", null)", "3", "int"),
    ("Gather.Objects(pints)", "1", "int"),
    ("Gather.Objects(pwords)", "3", "int"),
    ("Gather.Objects(pobjects)", "3", "int"),
    ("Gather.Objects(null)", "-1", "int"),
    ("Gather.Objects(pboxed)", "1", "int"),
    ("Gather.Objects(pwords, pwords)", "2", "int"),
    ("Gather.Kind(pints)", "\"int[]\"", "string"),
    ("Gather.Kind(pwords)", "\"string\"", "string"),
    ("Gather.Kind(pboxed)", "\"string[]\"", "string"),
    ("Gather.Kind(vl)", "\"long\"", "string"),
    ("Gather.Kind(\"s\")", "\"string\"", "string"),
    // A params call's answer as an argument of another.
    ("Gather.Sum(Gather.Sum(1, 2), Gather.Count())", "3", "int"),
];

/// Overload sets: one rule of betterness each.
const BETTER: [(&str, &str, &str); 27] = [
    // A normal form is better than an expanded one of the same parameter list...
    ("Gather.Pick(1)", "\"one\"", "string"),
    ("Gather.Pick(1, 2)", "\"params 2\"", "string"),
    ("Gather.Pick()", "\"params 0\"", "string"),
    ("Gather.Pick(pints)", "\"params 3\"", "string"),
    ("Gather.Tell(\"x\", 1)", "\"one\"", "string"),
    ("Gather.Tell(\"x\", 1, 2)", "\"params 2\"", "string"),
    ("Gather.Tell(\"x\")", "\"params 0\"", "string"),
    ("Gather.Tell(\"x\", pwords)", "\"params 3\"", "string"),
    ("Gather.Tell(\"x\", null)", "\"params null\"", "string"),
    ("Gather.Tell(\"x\", pboxed)", "\"one\"", "string"),
    // ...but not of a better one: `int` is an identity conversion, `object` a boxing one.
    ("Gather.Wide(1)", "\"params 1\"", "string"),
    ("Gather.Wide(\"s\")", "\"object\"", "string"),
    ("Gather.Wide(vl)", "\"object\"", "string"),
    // Two expanded forms: more declared parameters; then the better conversions.
    ("Gather.More()", "\"all 0\"", "string"),
    ("Gather.More(1)", "\"first+0\"", "string"),
    ("Gather.More(1, 2, 3)", "\"first+2\"", "string"),
    ("Gather.More(pints)", "\"all 3\"", "string"),
    ("Gather.Mixed(1, 2)", "\"int 2\"", "string"),
    ("Gather.Mixed(vi, vl)", "\"long 2\"", "string"),
    ("Gather.Mixed(pints)", "\"int 3\"", "string"),
    // Type inference over the gathered arguments (§12.6.3): one bound every other reaches.
    ("Gather.Len(1, 2, 3)", "3", "int"),
    ("Gather.Len(pwords)", "3", "int"),
    ("Gather.Len(vi, vl)", "2", "int"),
    ("Gather.Len<object>(1, \"a\")", "2", "int"),
    ("Gather.After(1, 2, 3)", "2", "int"),
    // An extension method's receiver, an instance method's `this`.
    ("\"abc\".Extra(1, 2)", "302", "int"),
    ("basket.Add(1, 2, 3)", "16", "int"),
];

/// C# 13's `params` spans: gathered into an array of the evaluation's and handed over as the
/// span over it; of two expanded forms the span is the better, `ReadOnlySpan` first.
const SPANS: [(&str, &str, &str); 12] = [
    ("Gather.Ros()", "0", "int"),
    ("Gather.Ros(1, 2, 3)", "3006", "int"),
    ("Gather.Ros(vi, vb)", "2193", "int"),
    ("Gather.Spans(1, 2, 3)", "3006", "int"),
    ("Gather.Chars('a', 'b')", "2", "int"),
    ("Gather.RosObjects(1, \"a\", null)", "3", "int"),
    ("Gather.RosObjects(pints)", "1", "int"),
    ("Gather.RosObjects(pboxed)", "1", "int"),
    ("Gather.Both(1, 2)", "\"span 2\"", "string"),
    ("Gather.Both(pints)", "\"array 3\"", "string"),
    ("Gather.Three(1)", "\"readonly span 1\"", "string"),
    ("Gather.BothObjects(1, \"a\")", "\"span 2\"", "string"),
];

/// Every form, every rule, under `never`: gathering makes no call in the program.
#[test]
fn a_params_call_is_bound_and_gathered_as_the_compiler_does() {
    let stop = Stop::at_main("never");
    stop.check("never", &ONE_METHOD);
    stop.check("never", &BETTER);
    stop.check("never", &SPANS);
}

/// What C# rejects is rejected in its words, and not by gathering: an element that does not
/// convert (CS1503, against the element type), two expanded forms neither of which is better
/// (CS0121), an inference with no bound that takes the rest (CS0411).
#[test]
fn what_the_compiler_rejects_is_rejected() {
    let stop = Stop::at_main("never");
    for (expression, needle) in [
        // CS1503, named against the array where one argument stands in its place and against
        // the element where several are gathered.
        ("Gather.Count(vl)", "argument 1: cannot convert from 'long' to 'int[]'"),
        ("Gather.Count(1, vl)", "argument 2: cannot convert from 'long' to 'int'"),
        ("Gather.Count(\"a\")", "argument 1: cannot convert from 'string' to 'int[]'"),
        ("Gather.Count(pwords)", "argument 1: cannot convert from 'string[]' to 'int[]'"),
        ("Gather.Bytes(256)", "argument 1: cannot convert from 'int' to 'byte[]'"),
        ("Gather.Mixed()", "the call is ambiguous between 'Extensions.Gather.Mixed(params int[])' and 'Extensions.Gather.Mixed(params long[])'"),
        ("Gather.Len(1, \"a\")", "cannot be inferred from the usage"),
    ] {
        let message = stop.refusal(expression);
        assert!(message.contains(needle), "{expression}: {message}");
    }
}

/// What is not carried is refused as what it is -- never answered by taking the argument for
/// an element, which would be another call:
/// - one argument that reaches a `params` span **as the span** (an array, `null`, a string to
///   a `ReadOnlySpan<char>`), or the collection by a user-defined conversion: C#'s normal form,
///   through a conversion this does not make;
/// - a `params IEnumerable<T>`, which the compiler fills by calls of its own.
#[test]
fn a_form_that_is_not_carried_is_refused_by_name() {
    let stop = Stop::at_main("never");
    for (expression, needle) in [
        ("Gather.Ros(pints)", "an array converted to the span ('int[]' to 'System.ReadOnlySpan<int>')"),
        ("Gather.Ros(null)", "null converted to an empty span"),
        ("Gather.Chars(\"abc\")", "a string converted to the span of its characters"),
        ("Gather.RosObjects(pwords)", "an array converted to the span ('string[]' to 'System.ReadOnlySpan<object>')"),
        ("Gather.Count(basket)", "converted by a user-defined conversion from 'Extensions.Basket' to 'int[]'"),
        ("Gather.BothObjects(pwords)", "which overload of 'BothObjects' C# calls depends on a conversion of its last argument"),
        ("Gather.Listed(1, 2)", "a collection type that is neither an array nor a span"),
    ] {
        let message = stop.refusal(expression);
        assert!(message.contains(needle), "{expression}: {message}");
    }
    // The array overload's normal form, handed a null array: the program's own throw.
    let (value, ty) = stop.eval("Gather.Both(null)").expect("a throw is an answer");
    assert!(ty.contains("System.NullReferenceException"), "{value} {ty}");
}

/// **A call that has to be made in the program is made with what the program holds.**
/// `Locked` takes a lock, which the interpreter does not, so the whole call is made
/// (`always`): handed the program's own array (the normal form) it answers; handed the array
/// the evaluation gathered it is refused -- that array exists nowhere in the program, and
/// making one there is an allocation the engine does not make for an argument today
/// (`wip/params-expanded-2026-11-13/README.md`: the user's decision). A gathered span cannot
/// be handed to a made call at all.
#[test]
fn a_gathered_collection_is_not_handed_to_a_call_made_in_the_program() {
    let stop = Stop::at_main("always");
    stop.check("always", &[("basket.Locked(pints)", "3", "int"), ("Gather.Count(1, 2, 3)", "3", "int"), ("Gather.Ros(1, 2, 3)", "3006", "int")]);
    let message = stop.refusal("basket.Locked(1, 2, 3)");
    assert!(message.contains("is an object this evaluation built") && message.contains("which exists nowhere in the program"), "{message}");
    let message = stop.refusal("basket.LockedSpan(1, 2, 3)");
    assert!(message.contains("cannot be made in the program"), "{message}");
}

/// The default mode, `onRequest`, in a watch (an implicit read, which makes nothing in the
/// program): a gathered call that needs no call answers as it does anywhere; one that needs
/// its frame made offers it where what it takes is the program's, and is refused -- not
/// offered, since the expansion could not make it -- where it is the gathered array.
#[test]
fn a_watch_under_on_request() {
    let stop = Stop::at_main("onRequest");
    let watch = |expression: &str| match stop.engine.request(Request::Evaluate { expression: expression.into(), frame_id: Some(stop.frame_id), context: EvalContext::Watch }) {
        Ok(Reply::Evaluate(Variable { value, type_name, .. })) => Ok((value, type_name)),
        Ok(other) => panic!("unexpected reply {other:?}"),
        Err(e) => Err(e.to_string()),
    };
    assert_eq!(watch("Gather.Count(1, 2, 3)"), Ok(("3".into(), "int".into())));
    assert_eq!(watch("Gather.Ros(1, 2, 3)"), Ok(("3006".into(), "int".into())));
    assert_eq!(watch("basket.Locked(pints)"), Ok(("<not evaluated: this needs a call to 'Extensions.Basket.Locked' run in the program; expand to run it>".into(), String::new())));
    let refused = watch("basket.Locked(1, 2, 3)").expect_err("nothing to offer");
    assert!(refused.contains("is an object this evaluation built"), "{refused}");
}

/// **A box the program holds is never null, whatever it holds** (2026-11-13). `pzeros` is
/// the program's `object[] { 0, false, 0.0, null, 'z' }`, `pobjects` `{ 1, "two", null }`.
/// An element that is a boxed number used to reach the interpreter's stack as the number:
/// `xs[0]?.ToString()` and `x is not null` branch on the reference itself (`brtrue`), so a
/// boxed `0` or `false` was taken for null -- `FirstText(pzeros)` answered `"null"` where
/// the program says `"0"`, `Present(pzeros)` would have counted 2 of 4 -- and `x == null`
/// (`ldnull; ceq`) on any boxed number was refused ("comparing a 32-bit integer with an
/// object reference": `Kind(pobjects)`). It reaches the stack as the reference it is now;
/// under `never`, so nothing is called for any of these.
#[test]
fn a_box_the_program_holds_is_never_null() {
    Stop::at_main("never").check(
        "never",
        &[
            ("Gather.Present(pzeros)", "4", "int"),
            ("Gather.FirstText(pzeros)", "\"0\"", "string"),
            ("Gather.Kind(pzeros)", "\"int\"", "string"),
            ("Gather.Present(pobjects)", "2", "int"),
            ("Gather.FirstText(pobjects)", "\"1\"", "string"),
            ("Gather.Kind(pobjects)", "\"int\"", "string"),
            // The same through boxes the evaluation makes, as before.
            ("Gather.Present(0, false, null)", "2", "int"),
            ("Gather.FirstText(0)", "\"0\"", "string"),
            ("Gather.FirstText(pzeros[1])", "\"False\"", "string"),
            ("Gather.Present(pzeros[0], pzeros[3])", "1", "int"),
        ],
    );
}

/// CoreLib's own, under `always` (its bodies read statics): `string.Join` over the program's
/// array is the normal form, as it always was; `Trim('x')` is `Trim(char)`, not the `params`
/// overload; `Trim()` gathers nothing. The expanded calls a watch most often writes bind to
/// .NET 9's `params ReadOnlySpan<T>` overloads: `Split(',')` answers since the interpreter
/// runs its `stackalloc` (2026-11-13, `stackalloc_calls.rs`); `string.Join(",", a, b)` is
/// refused further in, at a wall that is not the binding's (a JIT placeholder), with a
/// sentence that no longer says `params`.
#[test]
fn corelib_params_methods() {
    let stop = Stop::at_main("always");
    stop.check(
        "always",
        &[
            ("string.Join(\"-\", pwords)", "\"a-b-c\"", "string"),
            ("string.Join(\"-\", pints)", "\"4-5-6\"", "string"),
            ("\"xxabxx\".Trim('x')", "\"ab\"", "string"),
            ("\" ab \".Trim()", "\"ab\"", "string"),
            ("\"a,b\".Split(',').Length", "2", "int"),
        ],
    );
    for expression in ["string.Join(\",\", vi, vd)"] {
        let message = stop.refusal(expression);
        assert!(!message.contains("'params' argument list") && !message.contains("cannot convert") && !message.contains("No overload"), "{expression}: {message}");
        assert!(message.contains("cannot be made in the program in its place"), "{expression}: {message}");
    }
}

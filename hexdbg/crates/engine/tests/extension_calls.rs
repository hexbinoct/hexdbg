//! Extension-method calls as C# binds them, and a replay that would have read the program at
//! the wrong moment (2026-11-01, found on Jellyfin). Four findings, one corpus program
//! (`difftest/corpus/Extensions`; its doc comment says what each part is for):
//!
//! 1. **Inference to a constructed type.** LINQ over a `Dictionary<string, int>` infers
//!    `TSource` as `KeyValuePair<string, int>`, a name the binder had no type for, so
//!    `ages.Any()`, `.Where(..)`, `.First()` on every dictionary were refused as CS0411.
//! 2. **Better conversion target between two references** (C# §12.6.4.7): `IEnumerable<int>`
//!    beats the non-generic `IEnumerable` it converts to, within one candidate set. (This said
//!    `numbers.Any()` here is LINQ's; the built IL says `Untyped.Any`, which is in the frame's
//!    own namespace and so searched first -- C#'s scope rule, `extension_scopes.rs`. Both
//!    answer `true`.)
//! 3. **Only accessible extension methods** (§12.8.10.3): System.Reflection.Metadata's
//!    internal `EnumerableExtensions.Select` has LINQ's signature, and `numbers.Select(..)`
//!    was "ambiguous" between LINQ and a method no code in the program could call.
//! 4. **A stale read in a replay.** `countdown.Last()` makes `Ticker.MoveNext` in the program
//!    (it stores into the ticker, which the program holds) once a round; each replay then
//!    read `Current` between the memoized calls from the ticker's *final* state, and `Last()`
//!    would answer 0 where the program's answer is 1 -- as `Request.Headers.Last().Key`
//!    answered null on Jellyfin. A replay now checks each read against the round that first
//!    made it, and refuses when a call made since changed it; `First()` still answers.
//! 5. **On a stale read, the frame that took the collection is made whole** (decision
//!    2a(ii-b), the user's, 2026-11-01; built 2026-11-02). `rounds.Last()`: `Rounds`'s
//!    `GetEnumerator` writes (as Kestrel's `GetEnumeratorFast` does), so it is made in the
//!    program and hands back a fresh ticker; the stale read of that ticker's `Current` makes
//!    `Enumerable.Last(rounds)` as one call, which gets a ticker of its own and answers 1.
//!    Not where the stale object was read out of the program rather than made by a call
//!    inside the frame: `countdown`'s one ticker is what `Last(countdown)` made whole would
//!    get again, already advanced -- measured, `countdown.Max()` then answered 1 and `Sum()`
//!    1 where the program's answers are 3 and 6 -- so `countdown` stays refused as in 4.
//! 6. **The outermost eligible frame for a writing frame** (prototype, parked in
//!    `wip/outermost-escalation-2026-11-02/`, the user's call): when the frame escalation would
//!    make writes to the program, the outermost frame that can be made is made instead --
//!    `Enumerable.Last(countdown)` as one real call, before any `MoveNext` is made, so no read
//!    goes stale: `countdown.Last()` 1, `Max()` 3, `Sum()` 6, as a debugger that makes calls
//!    answers, and `rounds.Last()` leaves one enumeration, not two.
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

/// The stale read's sentence, as finding 4 built it: what a stale read no frame can be made
/// in place of still answers, word for word.
const STALE: &str = "'Extensions.Ticker._current' was changed by a call this evaluation made in the program after the code read it ('Extensions.Ticker.MoveNext' is the last one made): run again, the read no longer answers what it did, so the evaluation is refused rather than answered from the wrong moment";

fn assert_stale(stop: &Stop, expression: &str, mode: &str) {
    let answer = stop.eval(expression, EvalContext::Repl);
    let Err(message) = &answer else { panic!("{expression} under {mode} answered {answer:?}; a replay cannot give the program's answer") };
    assert_eq!(message, &format!("'{expression}' is not evaluated: {STALE}"), "{expression} under {mode}");
}

/// Findings 4 and 6, over `countdown`, whose one ticker the program holds. Each expression on
/// a fresh debuggee: a call made in the program advances that ticker for good. `MoveNext`
/// writes, so the frame made is the outermost eligible one -- the aggregate itself, one call,
/// which enumerates the ticker once from the start: the program's own answers (the source: a
/// countdown from 3). Before finding 6, `Max()` and `Sum()` were refused as stale reads
/// (finding 4) after two `MoveNext`s made in the program.
#[test]
fn a_replay_does_not_read_what_a_later_call_left_behind() {
    for mode in ["onRequest", "always"] {
        for (expression, value) in [("countdown.First()", "3"), ("countdown.Max()", "3"), ("countdown.Sum()", "6")] {
            let stop = Stop::at_main(mode);
            assert_eq!(stop.eval(expression, EvalContext::Repl), Ok((value.into(), "int".into())), "{expression} under {mode}");
        }
    }
}

/// Finding 6: `countdown.Last()` is one real `Enumerable.Last` and answers 1; the ticker is
/// then spent, as after one call in the program, so a second evaluation throws what the
/// program would ("Sequence contains no elements"). Fails with the change off: the first
/// answer is the stale read's refusal.
#[test]
fn a_writing_frame_makes_the_outermost_eligible_frame_whole() {
    for mode in ["onRequest", "always"] {
        let stop = Stop::at_main(mode);
        assert_eq!(stop.eval("countdown.Last()", EvalContext::Repl), Ok(("1".into(), "int".into())), "countdown.Last() under {mode}");
        let again = stop.eval("countdown.Last()", EvalContext::Repl);
        assert!(
            matches!(&again, Ok((value, _)) if value == "'countdown.Last()' threw an exception of type 'System.InvalidOperationException'"),
            "countdown.Last() again under {mode}: {again:?}"
        );
    }
}

/// Finding 5: `rounds` hands out a fresh ticker per enumeration from a `GetEnumerator` that
/// writes, so it is made in the program; the stale read of that ticker makes the frame that
/// took `rounds` whole, which enumerates afresh. `Enumerations` counts what the program did.
#[test]
fn on_a_stale_read_the_frame_that_took_the_collection_is_made_whole() {
    for mode in ["onRequest", "always"] {
        let stop = Stop::at_main(mode);
        let eval = |expression: &str| stop.eval(expression, EvalContext::Repl);
        let int = |n: &str| Ok((n.to_string(), "int".to_string()));
        assert_eq!(eval("rounds.Enumerations"), int("0"), "under {mode}");
        assert_eq!(eval("rounds.Last()"), int("1"), "rounds.Last() under {mode}");
        // One enumeration, as one real call leaves: `GetEnumerator` writes, so (finding 6) the
        // outermost eligible frame, `Enumerable.Last(rounds)`, is made in its place and nothing
        // inside it first. (Before finding 6: two -- the `GetEnumerator` made before the read
        // went stale, abandoned two `MoveNext`s in, and the one inside `Last` made whole.)
        assert_eq!(eval("rounds.Enumerations"), int("1"), "after rounds.Last() under {mode}");
        // Every enumeration is fresh, so a second evaluation answers the same, as the program
        // would: what the made frame did is the program's own, not a second answer's input.
        assert_eq!(eval("rounds.Last()"), int("1"), "rounds.Last() again under {mode}");
        assert_eq!(eval("rounds.Enumerations"), int("2"), "under {mode}");
        // Aggregates that read `Current` between `MoveNext`s, where a frame made against the
        // advanced ticker would answer what was left (`countdown`'s 1 and 1).
        assert_eq!(eval("rounds.Max()"), int("3"), "rounds.Max() under {mode}");
        assert_eq!(eval("rounds.Sum()"), int("6"), "rounds.Sum() under {mode}");
        // A lambda the expression wrote cannot be passed into the program, and every frame
        // out to `Count` takes the iterator the interpretation built around it: refused, with
        // the stale read's sentence as before.
        assert_stale(&stop, "rounds.Where(x => x > 1).Count()", mode);
    }
    // A watch under `onRequest` makes nothing: the call that would be made is offered -- the
    // outermost eligible frame, `Enumerable.Last`, named with the store found inside it (finding
    // 6; it offered the writing `GetEnumerator` before) -- and the program is untouched.
    let stop = Stop::at_main("onRequest");
    assert_eq!(
        stop.eval("rounds.Last()", EvalContext::Watch),
        Ok(("<not evaluated: this needs a call to 'System.Linq.Enumerable.Last' (which writes to the program: a store to 'Extensions.Rounds._enumerations') run in the program; expand to run it>".into(), String::new()))
    );
    assert_eq!(stop.eval("rounds.Enumerations", EvalContext::Repl), Ok(("0".into(), "int".into())));
    drop(stop);
    // And under `never`, nothing is made at all: the store is the answer, as before.
    let stop = Stop::at_main("never");
    assert_eq!(stop.eval("rounds.Last()", EvalContext::Repl), Err("'rounds.Last()' is not evaluated: an evaluation does not write to the debuggee; the interpreter reached a field store".into()));
    assert_eq!(stop.eval("rounds.Enumerations", EvalContext::Repl), Ok(("0".into(), "int".into())));
}

/// The tail of a refusal that passed over a frame returning a struct no answer is held as.
fn refused_for(stop: &Stop, expression: &str, mode: &str, why: &str) {
    let answer = stop.eval(expression, EvalContext::Repl);
    let Err(message) = &answer else { panic!("{expression} under {mode} answered {answer:?}") };
    assert!(message.ends_with(why), "{expression} under {mode}: {message}");
}

/// **A struct a call made in the program returns** (2026-11-02; `EVALUATOR.md`, "a struct a
/// call made in the program returns"). Every frame a refusal passed through that returned a
/// struct was passed over ("returns a struct, which a func-eval's answer cannot be held as"),
/// so `Ledger`'s getters behind a `lock` were refused under every mode, and so was
/// `tally.Last()` -- `Enumerable.Last` made whole returns a `KeyValuePair`, the shape of
/// Kestrel's `Request.Headers.Last().Key`. Now the box the runtime makes for the result is held
/// by its strong handle and read into the interpreter's own copy each round. `Ledger`'s getters
/// take a `lock`, which the interpreter does not take, so each is made whole in the program;
/// `Reads` counts the getters the program ran: one per evaluation, and none under `never`. A
/// ref struct and a hardware vector stay refused.
#[test]
fn a_struct_a_call_made_in_the_program_returns_is_answered() {
    let monitor = "'System.Threading.Monitor.TryEnter_FastPath' has no IL body to interpret, and running it would be a func-eval";
    for mode in ["onRequest", "always"] {
        let stop = Stop::at_main(mode);
        let eval = |expression: &str| stop.eval(expression, EvalContext::Repl);
        let int = |n: &str| Ok((n.to_string(), "int".to_string()));
        let string = |s: &str| Ok((format!("{s:?}"), "string".to_string()));
        assert_eq!(eval("ledger.Reads"), int("0"), "under {mode}");
        // A `KeyValuePair<string, int>`: the whole struct, then a member read on the copy.
        assert_eq!(eval("ledger.Best()"), Ok(("{[bob, 42]}".into(), "System.Collections.Generic.KeyValuePair<string, int>".into())), "under {mode}");
        assert_eq!(eval("ledger.Best().Key"), string("bob"), "under {mode}");
        assert_eq!(eval("ledger.Best().Value"), int("42"), "under {mode}");
        assert_eq!(eval("ledger.Reads"), int("3"), "one call an evaluation, under {mode}");
        // A struct of the program's own: a string, a number, a nested struct.
        assert_eq!(eval("ledger.Top"), Ok(("{Extensions.Mark}".into(), "Extensions.Mark".into())), "under {mode}");
        assert_eq!(eval("ledger.Top.Label"), string("bob"), "under {mode}");
        assert_eq!(eval("ledger.Top.Score"), int("42"), "under {mode}");
        assert_eq!(eval("ledger.Top.At.Y"), int("4"), "under {mode}");
        assert_eq!(eval("ledger.Reads"), int("7"), "under {mode}");
        // `Nullable<int>`: the runtime boxes a true nullable for a result, read as the struct.
        assert_eq!(eval("ledger.Found()"), Ok(("27".into(), "int?".into())), "under {mode}");
        assert_eq!(eval("ledger.Missing()"), Ok(("null".into(), "int?".into())), "under {mode}");
        assert_eq!(eval("ledger.Missing().HasValue"), Ok(("false".into(), "bool".into())), "under {mode}");
        assert_eq!(eval("ledger.Reads"), int("10"), "under {mode}");
        // Still refused, by name, and not run: a ref struct, a hardware vector.
        refused_for(&stop, "ledger.Window().Length", mode, "'Extensions.Ledger.Window' returns 'System.ReadOnlySpan<int>', a ref struct, which cannot outlive the call: it may point into the frame the call ran on, and the runtime cannot box one to hand it back");
        refused_for(&stop, "ledger.Lanes()", mode, "'Extensions.Ledger.Lanes' returns 'System.Runtime.Intrinsics.Vector128<int>', a hardware vector, and how a func-eval copies one out of the vector registers is not measured");
        assert_eq!(eval("ledger.Reads"), int("10"), "under {mode}");
        // `Enumerable.Last` made whole, returning a struct. Until 2026-12-10 it was made on a
        // stale read, after a `GetEnumerator` and two `MoveNext`s of its own, and this read 4:
        // two enumerations an evaluation. The outermost frame is made first now, so the
        // program enumerates once for each, as it would for the call itself.
        assert_eq!(eval("tally.Last()"), Ok(("{[cy, 3]}".into(), "System.Collections.Generic.KeyValuePair<string, int>".into())), "under {mode}");
        assert_eq!(eval("tally.Last().Key"), string("cy"), "under {mode}");
        assert_eq!(eval("tally.Enumerations"), int("2"), "one an evaluation, as `rounds`, under {mode}");
    }
    // A watch under `onRequest` offers the call and makes nothing.
    let stop = Stop::at_main("onRequest");
    assert_eq!(stop.eval("ledger.Best().Key", EvalContext::Watch), Ok(("<not evaluated: this needs a call to 'Extensions.Ledger.Best' run in the program; expand to run it>".into(), String::new())));
    assert_eq!(stop.eval("ledger.Reads", EvalContext::Repl), Ok(("0".into(), "int".into())));
    drop(stop);
    // Under `never` nothing is made: the lock is the answer, as before.
    let stop = Stop::at_main("never");
    for (expression, subject) in [("ledger.Best().Key", "ledger.Best()"), ("ledger.Top.Label", "Extensions.Ledger.Top")] {
        assert_eq!(stop.eval(expression, EvalContext::Repl), Err(format!("'{subject}' is not evaluated: {monitor}")), "{expression} under never");
    }
    assert_eq!(stop.eval("tally.Last().Key", EvalContext::Repl), Err("'tally.Last()' is not evaluated: an evaluation does not write to the debuggee; the interpreter reached a field store".into()));
    assert_eq!(stop.eval("ledger.Reads", EvalContext::Repl), Ok(("0".into(), "int".into())));
    assert_eq!(stop.eval("tally.Enumerations", EvalContext::Repl), Ok(("0".into(), "int".into())));
}

/// **A `T?` a call returns, as an operand; and operands C# does not evaluate** (2026-11-02).
/// A call that returns `int?` hands back a copy of the `Nullable<int>`, which the fold refused
/// as it refuses every struct copy, and `??` refused first as CS0019 -- the operand read as a
/// non-nullable `int` (or the `null` literal); now it is the lifted operand it is, as a local
/// `int?` always was (`lifted.rs`). `Peek` is interpreted; `Found` and `Missing` take a lock,
/// so they are made. And the operand C# skips -- the right of a `&&`/`||` that short-circuits,
/// the `?:` branch not taken, the right of a `??` whose left has a value -- was evaluated for
/// its type like any other, so a call it needed was made in the program: `ledger.Reads > 100
/// && ledger.Best().Value > 0` ran `Best` (`Reads` 0 -> 1), and the next read of `Reads` in the
/// same expression went stale. Now it is read with no call made, and typed from declarations
/// where it needs one. Every answer here is C#'s, checked against the .NET 10 compiler's rules.
#[test]
fn a_nullable_a_call_returns_is_an_operand_and_a_skipped_operand_makes_no_call() {
    for mode in ["onRequest", "always"] {
        let stop = Stop::at_main(mode);
        let eval = |expression: &str| stop.eval(expression, EvalContext::Repl);
        let typed = |v: &str, t: &str| Ok((v.to_string(), t.to_string()));
        assert_eq!(eval("ledger.Peek(2) ?? 5"), typed("27", "int"), "under {mode}");
        assert_eq!(eval("ledger.Peek(5) ?? 5"), typed("5", "int"), "under {mode}");
        assert_eq!(eval("ledger.Peek(5) ?? null"), typed("null", "int?"), "under {mode}");
        assert_eq!(eval("ledger.Peek(5) ?? 2L"), typed("2", "long"), "under {mode}");
        assert_eq!(eval("ledger.Peek(2) + 1"), typed("28", "int?"), "under {mode}");
        assert_eq!(eval("ledger.Peek(5) + 1"), typed("null", "int?"), "under {mode}");
        assert_eq!(eval("ledger.Peek(5) == null"), typed("true", "bool"), "under {mode}");
        assert_eq!(eval("(ledger.Peek(5) ?? 3).CompareTo(2)"), typed("1", "int"), "under {mode}");
        assert_eq!(eval("ledger.Peek(2) ?? \"x\""), Err("Operator '??' cannot be applied to operands of type 'int?' and 'string'".into()), "under {mode}");
        assert_eq!(eval("ledger.Found() ?? 5"), typed("27", "int"), "under {mode}");
        assert_eq!(eval("ledger.Missing() ?? 2L"), typed("2", "long"), "under {mode}");
        assert_eq!(eval("ledger.Reads"), typed("2", "int"), "one call each, under {mode}");
        // Not evaluated, so not made: `Reads` does not move, and no read goes stale.
        assert_eq!(eval("ledger.Reads > 100 && ledger.Best().Value > 0"), typed("false", "bool"), "under {mode}");
        assert_eq!(eval("ledger.Reads < 100 || ledger.Best().Value > 0"), typed("true", "bool"), "under {mode}");
        assert_eq!(eval("ledger.Reads < 100 ? 1 : ledger.Best().Value"), typed("1", "int"), "under {mode}");
        assert_eq!(eval("ledger.Reads > 100 ? ledger.Best().Value : 2"), typed("2", "int"), "under {mode}");
        assert_eq!(eval("ledger.Peek(2) ?? ledger.Best().Value"), typed("27", "int"), "under {mode}");
        // The skipped operand still types the whole, as C# types it: `int` and `int?` meet as
        // `int?`, and a `string` meets `int` nowhere.
        assert_eq!(eval("ledger.Reads < 100 ? 1 : ledger.Found()"), typed("1", "int?"), "under {mode}");
        assert_eq!(eval("ledger.Reads < 100 || ledger.Best().Key"), Err("Operator '||' cannot be applied to operands of type 'bool' and 'string'".into()), "under {mode}");
        assert_eq!(eval("ledger.Reads"), typed("2", "int"), "nothing made, under {mode}");
        // Evaluated when it is needed, and made.
        assert_eq!(eval("ledger.Peek(5) ?? ledger.Best().Value"), typed("42", "int"), "under {mode}");
        assert_eq!(eval("ledger.Reads"), typed("3", "int"), "under {mode}");
    }
    // A watch under `onRequest`: nothing to offer where nothing is evaluated.
    let stop = Stop::at_main("onRequest");
    assert_eq!(stop.eval("ledger.Reads > 100 && ledger.Best().Value > 0", EvalContext::Watch), Ok(("false".into(), "bool".into())));
    assert_eq!(stop.eval("ledger.Reads", EvalContext::Repl), Ok(("0".into(), "int".into())));
}

/// **A primitive argument is converted to its parameter's type at the call site** (2026-11-02,
/// the compiler sweep's `calls` set): the compiler emits `conv.i8`/`conv.u8`/`conv.r8`, or
/// `decimal`'s `op_Implicit`, where an argument's type is not the parameter's. A live local was
/// handed over as it was, the stack trusted to widen -- which it does only within int32 --
/// so `Math.Max(vl, vi)` reached `Max(long, long)` with an int32 and the interpreter refused to
/// compare it with an int64, and `Math.Max(vi, vm)` reached `Max(decimal, decimal)` with an
/// int32 where a decimal belongs. Each answer is the program's, checked by compiling it.
#[test]
fn a_primitive_argument_is_converted_to_its_parameter() {
    let stop = Stop::at_main("always");
    let typed = |v: &str, t: &str| Ok((v.to_string(), t.to_string()));
    for (expression, answer) in [
        ("Math.Max(vl, vi)", typed("-7", "long")),
        ("Math.Max(vi, vl)", typed("-7", "long")),
        ("Math.Min(vu, vl)", typed("-9", "long")),
        ("Math.Max(vb, vul)", typed("200", "ulong")),
        ("Math.Max(vi, vm)", typed("3.5", "decimal")),
        ("Math.Min(vl, vm)", typed("-9", "decimal")),
        ("Math.Max(vs, vd)", typed("2.25", "double")),
    ] {
        assert_eq!(stop.eval(expression, EvalContext::Repl), answer, "{expression}");
    }
}

/// **A string the evaluation holds is a receiver** (2026-11-02, the compiler sweep's `strings`
/// set): `"abc".ToUpper()` was refused ("only ToString() is answered") although the
/// interpreter runs CoreLib's string bodies on a string it built; now a computed string binds on
/// `System.String` as a computed number binds on `System.Int32`. Under `always`: `ToUpper` reads
/// the current culture, whose type this small program has not initialised (under `never` that is
/// the type-initializer refusal, as for any read of an uninitialised static).
/// (This also held the `params` refusal of 2026-11-02 -- "takes a 'params' argument list, and
/// a call in its expanded form ... is not evaluated". The expanded form is built since
/// 2026-11-13; `params_calls.rs` has what `Split(',')` and `string.Join(",", a, b)` say now.)
#[test]
fn a_computed_string_is_a_receiver() {
    let stop = Stop::at_main("always");
    let string = |s: &str| Ok((format!("{s:?}"), "string".to_string()));
    let int = |n: &str| Ok((n.to_string(), "int".to_string()));
    assert_eq!(stop.eval("\"abc\".ToUpper()", EvalContext::Repl), string("ABC"));
    assert_eq!(stop.eval("\"  pad  \".Trim()", EvalContext::Repl), string("pad"));
    assert_eq!(stop.eval("\"Hello, World\".IndexOf('o')", EvalContext::Repl), int("4"));
    assert_eq!(stop.eval("\"abc\".Replace(\"a\", \"x\")", EvalContext::Repl), string("xbc"));
    assert_eq!(stop.eval("(\"ab\" + vi).Length", EvalContext::Repl), int("4"));
    // A member of a literal is the binder's too: Phase 1 refused `"abc".Length` on its shape.
    assert_eq!(stop.eval("\"abc\".Length", EvalContext::Repl), int("3"));
}

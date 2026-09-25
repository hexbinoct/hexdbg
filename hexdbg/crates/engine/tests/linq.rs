//! The `linq` corpus, live: the rows the differential harness records as gaps on hexdbg,
//! pinned here by the *wall they stop at* rather than by an answer, because that wall is
//! what distinguishes a binder that found the right method and was stopped by a JIT
//! placeholder from one that never found it. `difftest/scenarios/linq.json` diffs the same
//! expressions against two oracles; this asserts the handful of facts the oracles cannot.

mod common;

use std::time::Duration;

use common::{built, marker_line, repo_root, wait_stopped};
use engine::{Engine, LaunchConfig, LineBreakpoint, Reply, Request, StopReason};

#[test]
fn an_array_carries_the_interfaces_the_runtime_gives_it() {
    let dll = built("Linq");
    let source = repo_root().join("difftest/corpus/Linq/Program.cs");
    let line = marker_line(&source, "linq");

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
        }))
        .expect("launch");
    let Reply::Breakpoints(statuses) = engine
        .request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![LineBreakpoint { line, ..Default::default() }] })
        .unwrap()
    else {
        panic!()
    };
    assert!(statuses[0].verified, "{statuses:?}");
    engine.request(Request::ConfigurationDone).unwrap();
    let (reason, thread_id) = wait_stopped(&events, Duration::from_secs(60));
    assert_eq!(reason, StopReason::Breakpoint(vec![statuses[0].id]));
    let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
    let eval = |e: &str| engine.request(Request::Evaluate { expression: e.to_string(), frame_id: Some(frames[0].id) });

    // A golden value first, so a refusal below cannot be the engine failing to run
    // anything at all: `Last` walks the list's own fields and answers.
    let Reply::Evaluate(v) = eval("nums.Last(n => n > 4)").unwrap() else { panic!() };
    assert_eq!((v.value.as_str(), v.type_name.as_str()), ("7", "int"));

    // `words` is a `string[]`, and an array's interfaces are the runtime's, not
    // metadata's (NEXT.md resume step 9): `IEnumerable<string>` is on no `InterfaceImpl`
    // row anywhere, so before this the binder saw a receiver assignable to nothing and
    // answered "No overload for method 'Max' takes 1 arguments". Several things now have
    // to go right for the refusal below, and the sentence pins each: the receiver reaches
    // `Enumerable.Max<TSource>(IEnumerable<TSource>, …)`; of the ten `Max` overloads
    // taking a selector, C# 12.6.4.5 picks the `Func<string, int>` one because the
    // lambda's inferred return type is `int` (otherwise "ambiguous"); the interface call
    // `GetEnumerator` on the array goes where the CLR sends it, to
    // `SZArrayHelper.GetEnumerator<string>`, whose first line is `Unsafe.As<T[]>(this)`
    // (§8 admitted `As<T>(object)`, 2026-09-24); and `w.Length`, a member of a lambda
    // parameter, is read from the live string (same day). The loop then runs to its end,
    // and `MaxInteger`'s `using` leaves its `try`: `leave` runs the `finally` that disposes
    // the enumerator, read from the method's exception table in CoreLib's image. Until that
    // existed this row stopped at `leave`; now it answers, and the answer is the one the
    // program computed into `longestWord`.
    let Reply::Evaluate(v) = eval("words.Max(w => w.Length)").unwrap() else { panic!() };
    let Reply::Evaluate(expected) = eval("longestWord").unwrap() else { panic!() };
    assert_eq!((v.value.as_str(), v.type_name.as_str()), ("7", "int"));
    assert_eq!(v.value, expected.value);

    // With the same interface visible, `Count` with a predicate binds
    // `Enumerable.Count<TSource>(IEnumerable<TSource>, Func<TSource, bool>)` and not
    // `MemoryExtensions.Count<T>(ReadOnlySpan<T>, T)`, which is what it used to bind and
    // then fail to infer (CS0411). It stops where `nums.Count(n => n > 3)` stops: the
    // span fast path's `RuntimeHelpers.GetMethodTable`, a placeholder.
    let err = eval("words.Count(w => w.Length < 3)").unwrap_err().to_string();
    assert!(err.contains("RuntimeHelpers.GetMethodTable"), "{err}");
    assert!(!err.contains("MemoryExtensions"), "{err}");

    // Every LINQ iterator's base constructor stores `Environment.CurrentManagedThreadId`,
    // which §8 admitted (2026-09-24) as a read of the stopped thread's
    // `Thread._managedThreadId`. This program's main thread has no `Thread` object -- the
    // runtime makes one only when `Thread.CurrentThread` is first asked for -- so the read
    // has nothing to read, and must say so rather than leak `E_POINTER` or guess an id.
    let err = eval("nums.Take(2)").unwrap_err().to_string();
    assert!(err.contains("CurrentManagedThreadId") && err.contains("has none yet"), "{err}");
    assert!(!err.contains("E_POINTER"), "{err}");
    // A refusal sentence is data the harness fingerprints: a lost line continuation in the
    // source once put eighteen spaces in the middle of this one, recorded as-is.
    assert!(!err.contains("  "), "{err}");

    // Predicates over OBJECTS (2026-09-24): the lambda's parameter is bound to the live
    // `Person` the program's own `List<T>.FindIndex` loop passed it, and a chain rooted at
    // it walks the way a chain rooted at a local does -- a field, an auto-property's backing
    // field, a member of a member, a string's Length. Each expected value is also a local
    // the program computed.
    let answer = |e: &str| match eval(e) {
        Ok(Reply::Evaluate(v)) => v.value,
        Ok(other) => panic!("{e}: {other:?}"),
        Err(err) => panic!("{e}: {err}"),
    };
    assert_eq!(answer("people.FindIndex(p => p.Age > 40)"), answer("indexOver40"));
    assert_eq!(answer("people.Exists(p => p.Name.Length == 2)"), "true");
    assert_eq!(answer("people.FindLastIndex(p => p.Home.City == \"Oslo\")"), answer("lastInOslo"));

    // A computed property runs its getter, and `Name[0]` is `String.get_Chars`, whose body
    // is `Unsafe.Add` -- a JIT placeholder of the `typeof(T).ToString(); throw` shape that
    // the exact `newobj; throw` match missed. It must be refused by name, never run.
    let err = eval("people.FindIndex(p => p.Initial == 'C')").unwrap_err().to_string();
    assert!(err.contains("'System.Runtime.CompilerServices.Unsafe.Add' is a placeholder"), "{err}");

    // A CALL on the parameter (2026-09-25): the binder's chain walk with its root already
    // in hand, the live value the program passed the predicate, so the call binds its
    // overload against the receiver the members reached and runs through the interpreter
    // exactly as a call on a local does. The user's own method with a parameter, the
    // intrinsic ToString on a primitive member, String.ToString (a body of `ldarg.0; ret`)
    // on a string member, and ToString on a parameter the interpreter holds only as an
    // int32. Each answer is a local the program computed.
    assert_eq!(answer("people.FindIndex(p => p.IsOlderThan(30))"), answer("firstOver30"));
    assert_eq!(answer("people.FindIndex(p => p.IsOlderThan(30))"), "0");
    assert_eq!(answer("people.FindIndex(p => p.Age.ToString() == \"27\")"), answer("indexAge27"));
    assert_eq!(answer("people.FindIndex(p => p.Age.ToString() == \"27\")"), "1");
    assert_eq!(answer("people.Exists(p => p.Name.ToString() == \"Bo\")"), answer("anyNameIsBo"));
    assert_eq!(answer("people.Exists(p => p.Name.ToString() == \"Bo\")"), "true");
    assert_eq!(answer("nums.Last(n => n.ToString() == \"7\")"), answer("lastSpelt7"));
    assert_eq!(answer("nums.Last(n => n.ToString() == \"7\")"), "7");
    // A chain can go on after the call, and an overload that does not fit is C#'s CS1503.
    assert_eq!(answer("people.Find(p => p.IsOlderThan(30)).Home.City"), "\"Oslo\"");
    let err = eval("people.Exists(p => p.IsOlderThan(\"a\"))").unwrap_err().to_string();
    assert!(err.contains("cannot convert from 'string' to 'int'"), "{err}");

    // The string methods, each measured (2026-09-25, Mac) and each a wall in a CoreLib
    // body rather than in the binder -- the same wall the same call on a local meets.
    // `StartsWith(string)` reaches `CompareInfo.IsPrefix`, takes the address of the LIVE
    // string's `_firstChar` without trouble, and stops taking the address of the literal
    // "B", a string the evaluation holds as text. The recorded refusal for this row moves
    // here from "a call on one is not evaluated yet".
    let err = eval("people.Exists(p => p.Name.StartsWith(\"B\"))").unwrap_err().to_string();
    assert!(err.contains("'p.Name.StartsWith(\"B\")' is not evaluated"), "{err}");
    assert!(err.contains("a string this evaluation built"), "{err}");
    assert!(!err.contains("  ") && !err.contains("does not exist"), "{err}");
    // `StartsWith(char)` is `Length != 0 && _firstChar == value`, plain IL -- and
    // `_firstChar` is a field ICorDebug will not read out of a string (E_INVALIDARG; only
    // `_stringLength` is answered, as a pure function of the text in hand). Not a
    // placeholder: the refusal names the field.
    let err = eval("people.Exists(p => p.Name.StartsWith('B'))").unwrap_err().to_string();
    assert!(err.contains("'System.String._firstChar'"), "{err}");
    // `EndsWith(char)` indexes `this[lastPos]`: `get_Chars`, `Unsafe.Add`, a placeholder.
    let err = eval("people.FindIndex(p => p.Name.EndsWith('d'))").unwrap_err().to_string();
    assert!(err.contains("'System.Runtime.CompilerServices.Unsafe.Add' is a placeholder"), "{err}");

    // Refused by name, each: the parameter inside a call's ARGUMENT (arguments are
    // evaluated against the frame, which has never heard of `p`), and a shape neither walk
    // takes (a named argument). Neither may leak "The name 'p' does not exist".
    let err = eval("people.Exists(p => p.Name.StartsWith(p.Home.City))").unwrap_err().to_string();
    assert!(err.contains("'p.Home.City' uses it inside an argument"), "{err}");
    assert!(!err.contains("  ") && !err.contains("does not exist"), "{err}");
    let err = eval("people.Exists(p => p.IsOlderThan(age: 30))").unwrap_err().to_string();
    assert!(err.contains("in a shape neither the member walk nor the binder takes"), "{err}");
    assert!(!err.contains("  ") && !err.contains("does not exist"), "{err}");
}

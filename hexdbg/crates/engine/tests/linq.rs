//! The `linq` corpus, live: the rows the differential harness records as gaps on hexdbg,
//! pinned here by the *wall they stop at* rather than by an answer, because that wall is
//! what distinguishes a binder that found the right method and was stopped by a JIT
//! placeholder from one that never found it. `difftest/scenarios/linq.json` diffs the same
//! expressions against two oracles; this asserts the handful of facts the oracles cannot.

mod common;

use std::time::Duration;

use common::{built, marker_line, repo_root, wait_stopped};
use engine::{EvalContext, Engine, FuncEvalOverrides, LaunchConfig, LineBreakpoint, Reply, Request, StopReason};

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
            // The walls below are where the interpreter stops when it may not make a call
            // in the program: `never`, pinned so the default (`onRequest`, which offers
            // them) and a settings file cannot move them. What the other modes make of
            // them is `tests/funceval_calls.rs`'s (EVALUATOR.md section 8 question 10).
            func_eval: FuncEvalOverrides { mode: Some("never".into()), timeout_ms: None },
        }))
        .expect("launch");
    let Reply::Breakpoints(statuses) = engine
        .request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![LineBreakpoint { line, ..Default::default() }] })
        .unwrap()
    else {
        panic!()
    };
    assert!(statuses[0].verified, "{statuses:?}");
    // The debuggee is terminated however the test ends: a stopped debuggee left behind
    // holds the corpus dll open and was found thirteen at a time after a day of runs.
    let _terminate = Terminate(&engine);
    engine.request(Request::ConfigurationDone).unwrap();
    let (reason, thread_id) = wait_stopped(&events, Duration::from_secs(60));
    assert_eq!(reason, StopReason::Breakpoint(vec![statuses[0].id]));
    let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
    let eval = |e: &str| engine.request(Request::Evaluate { expression: e.to_string(), frame_id: Some(frames[0].id), context: EvalContext::Watch });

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
    // the exact `newobj; throw` match missed. It must never run. Since the user took it
    // (2026-10-31) the interpreter answers `Unsafe.Add` where the result is a pointer it
    // represents (moved by zero: the pointer itself), so index 0 reads `_firstChar` and the
    // row answers the program's `indexInitialC`. Any other index into a string was refused
    // by name until 2026-11-13; a pointer moved along a string's characters is one the
    // interpreter represents now (`funceval_spans.rs`), and "Cyd" is at 2.
    assert_eq!(answer("people.FindIndex(p => p.Initial == 'C')"), answer("indexInitialC"));
    assert_eq!(answer("people.FindIndex(p => p.Name[1] == 'y')"), "2");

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
    // here from "a call on one is not evaluated yet". Since 2026-11-13 that address is a
    // pointer the interpreter represents (`ManagedPtr::StrChar`), and the row stops one wall
    // further in, at a JIT placeholder under a `Span<T>` constructor, named.
    let err = eval("people.Exists(p => p.Name.StartsWith(\"B\"))").unwrap_err().to_string();
    assert!(err.contains("'p.Name.StartsWith(\"B\")' is not evaluated"), "{err}");
    assert!(err.contains("'System.Runtime.CompilerServices.RuntimeHelpers.IsReferenceOrContainsReferences'") && err.contains("is a placeholder"), "{err}");
    assert!(!err.contains("  ") && !err.contains("does not exist"), "{err}");
    // `StartsWith(char)` is `Length != 0 && _firstChar == value`, plain IL. `_firstChar`
    // is a field ICorDebug will not read out of a string (E_INVALIDARG), so it is answered
    // from the text in hand, as `_stringLength` is (EVALUATOR.md §8 question 9, taken
    // 2026-09-28).
    assert_eq!(answer("people.Exists(p => p.Name.StartsWith('B'))"), "true");
    assert_eq!(answer("people.FindIndex(p => p.Name.StartsWith('C'))"), "2");
    assert_eq!(answer("people.Exists(p => p.Name.StartsWith('Z'))"), "false");
    // `EndsWith(char)` indexes `this[lastPos]`: `get_Chars`, `Unsafe.Add` moved off the
    // first character -- the placeholder's refusal until 2026-11-13, a character pointer the
    // interpreter represents since ("Cyd").
    assert_eq!(answer("people.FindIndex(p => p.Name.EndsWith('d'))"), "2");
    assert_eq!(answer("people.Exists(p => p.Name.EndsWith('z'))"), "false");

    // The parameter inside an ARGUMENT (2026-09-28): the binder asks the lambda scope
    // before the frame, which has never heard of `p`. An operator over it, a chain from it,
    // the parameter itself (a reference, compared by identity), an index by it, and a
    // nested lambda that reads the outer parameter -- each the local the program computed.
    for (expression, local) in [
        ("people.TrueForAll(p => p.IsOlderThan(p.Age - 1))", "allOlderThanSelfLess1"),
        ("people.FindIndex(p => p.IsOlderThan(p.Home.City.Length * 10))", "olderThanCityTimes10"),
        ("people.FindIndex(p => ReferenceEquals(p, youngest))", "indexOfYoungest"),
        ("people.FindIndex(p => words[p.Name.Length - 2].Length > 2)", "wordByNameLength"),
        ("people.FindIndex(p => people.TrueForAll(q => q.Age <= p.Age))", "indexOfOldest"),
        ("people.FindIndex(p => people.Exists(q => q.Age > p.Age + 10))", "someoneTenOlder"),
    ] {
        assert_eq!(answer(expression), answer(local), "{expression}");
    }
    assert_eq!(answer("people.FindIndex(p => people.TrueForAll(q => q.Age <= p.Age))"), "2");
    // The inner lambda's parameters are gone once its body is done, and the outer one's
    // once the whole evaluation is: a later expression cannot see a stale `p`.
    let err = eval("p.Age").unwrap_err().to_string();
    assert!(err.contains("'p'"), "{err}");
    // An exception a catch would see is refused, never reported as thrown (the catch
    // rule's first live check, 2026-09-28): the user's own catch around a division, and
    // around a lambda that divides. The same calls that do not throw answer.
    assert_eq!(answer("youngest.AgePer(9)"), answer("agePerNine"));
    let err = eval("youngest.AgePer(0)").unwrap_err().to_string();
    assert!(err.contains("the program would have handled this: System.DivideByZeroException was thrown inside a try block in 'Linq.Person.AgePer'"), "{err}");
    assert_eq!(answer("youngest.Apply(p => p.Age / 9)"), answer("applyPerNine"));
    let err = eval("youngest.Apply(p => p.Age / (p.Age - 27))").unwrap_err().to_string();
    assert!(err.contains("the lambda failed inside a try block in 'Linq.Person.Apply'"), "{err}");
    // A parameter as the argument that throws, through the same rule.
    let err = eval("people.FindIndex(p => p.AgePer(p.Age - 27) == -1)").unwrap_err().to_string();
    assert!(err.contains("the program would have handled this"), "{err}");
    // A LIVE string as the argument of `StartsWith(string)` now has an address for its
    // first character (the runtime's `GetArrayLayout`), and the ordinal compare stops at
    // the next wall, a JIT placeholder, named -- not at a bare E_INVALIDARG.
    let err = eval("people.Exists(p => p.Name.StartsWith(p.Home.City))").unwrap_err().to_string();
    assert!(err.contains("'System.Runtime.CompilerServices.RuntimeHelpers.IsReferenceOrContainsReferences'"), "{err}");
    // Refused by name: a shape neither walk takes (a named argument), which may not leak
    // "The name 'p' does not exist".
    let err = eval("people.Exists(p => p.IsOlderThan(age: 30))").unwrap_err().to_string();
    assert!(err.contains("in a shape neither the member walk nor the binder takes"), "{err}");
    assert!(!err.contains("  ") && !err.contains("does not exist"), "{err}");
    // A static call or read through a TYPE the frame's module does not declare (2026-10-04,
    // NEXT.md 09-28 item 3). Before, `string.IsNullOrEmpty(x)` answered "The name 'string'
    // does not exist" and `System.Array.Sort(...)` named no type at all: the type lookup
    // searched the frame's own module only, and a keyword was taken as a plain name. A
    // keyword now names its framework type, and a dotted name the frame's module does not
    // resolve is read as a fully qualified type in any loaded module.
    for (expression, expected) in [
        ("string.IsNullOrEmpty(youngest.Name)", "false"),
        ("string.IsNullOrEmpty(\"\")", "true"),
        // `null` reaches a `string` parameter as itself.
        ("string.IsNullOrEmpty(null)", "true"),
        ("System.String.IsNullOrEmpty(youngest.Name)", "false"),
        ("object.ReferenceEquals(youngest, people[1])", "true"),
        ("object.ReferenceEquals(youngest, people[0])", "false"),
        ("System.Object.ReferenceEquals(youngest, people[1])", "true"),
        ("object.Equals(youngest, people[1])", "true"),
        ("System.Math.Max(youngest.Age, 30)", "30"),
        ("System.Math.Abs(-4)", "4"),
        ("int.IsNegative(-3)", "true"),
        ("string.Concat(\"a\", \"b\")", "\"ab\""),
        // A static field, and a constant: a literal field has no storage, so its value is
        // the metadata Constant row's.
        ("string.Empty", "\"\""),
        ("string.Empty.Length", "0"),
        ("youngest.Name == string.Empty", "false"),
        ("int.MaxValue", "2147483647"),
        ("long.MinValue", "-9223372036854775808"),
    ] {
        assert_eq!(answer(expression), expected, "{expression}");
    }
    // The identity row the corpus spells unqualified, in the qualified spelling it could not
    // use: the same answer as the program's local.
    assert_eq!(answer("people.FindIndex(p => object.ReferenceEquals(p, youngest))"), answer("indexOfYoungest"));
    // Found, and stopped where the same call on a local stops: inside CoreLib's body.
    let err = eval("System.Array.IndexOf(words, words[1])").unwrap_err().to_string();
    assert!(err.contains("'System.Runtime.CompilerServices.RuntimeHelpers.IsBitwiseEquatable'"), "{err}");
    // A member the type does not have is named against the type as written, and a name
    // that is no type anywhere is still the first segment's.
    let err = eval("string.Nope").unwrap_err().to_string();
    assert_eq!(err, "'string' does not contain a definition for 'Nope'");
    let err = eval("string.Nope(1)").unwrap_err().to_string();
    assert!(err.contains("'string' does not contain a definition for 'Nope'"), "{err}");
    let err = eval("System.Nope.Max(1)").unwrap_err().to_string();
    assert!(err.contains("The name 'System' does not exist in the current context"), "{err}");
    // A type named through the file's `using` directives (2026-10-04): the PDB's import
    // scopes, here the seven implicit global usings (`System`, `System.Linq`, ...). C#
    // reads `Math` as `System.Math` because of them, and so does the evaluator now.
    for (expression, expected) in [
        ("Math.Max(3, 7)", "7"),
        ("Math.Max(youngest.Age, 30)", "30"),
        ("String.IsNullOrEmpty(youngest.Name)", "false"),
        ("String.Empty", "\"\""),
        ("Int32.MaxValue", "2147483647"),
        // A `const` again, through the Phase 1 walk this time: `Math.PI` has no storage.
        ("Math.PI", "3.141592653589793"),
        ("Math.PI * 2", "6.283185307179586"),
        ("Enumerable.Count(nums)", "5"),
        ("(Int32)3", "3"),
        ("Environment.ProcessorCount > 0", "true"),
    ] {
        assert_eq!(answer(expression), expected, "{expression}");
    }
    assert_eq!(answer("people.FindIndex(p => Object.ReferenceEquals(p, youngest))"), answer("indexOfYoungest"));
    // A constant ends a chain or refuses one, and a missing member is the type's.
    let err = eval("Math.Nope").unwrap_err().to_string();
    assert!(err.contains("'System.Math' does not contain a definition for 'Nope'"), "{err}");
    let err = eval("Nope.Max(1)").unwrap_err().to_string();
    assert!(err.contains("The name 'Nope' does not exist in the current context"), "{err}");
    // A `using` brings in a namespace's types, never its nested namespaces.
    let err = eval("Collections.Generic.List<int>.Equals(1, 1)").unwrap_err().to_string();
    assert!(err.contains("The name 'Collections' does not exist in the current context"), "{err}");
}

/// Terminates the debuggee when dropped, including while a failed assertion unwinds.
struct Terminate<'a>(&'a Engine);

impl Drop for Terminate<'_> {
    fn drop(&mut self) {
        let _ = self.0.request(Request::Disconnect { terminate: true });
    }
}

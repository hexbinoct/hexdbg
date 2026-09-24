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
        .request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![LineBreakpoint { line, condition: None }] })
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
    // answered "No overload for method 'Max' takes 1 arguments". Three things now have to
    // go right for the refusal below, and the sentence pins each: the receiver reaches
    // `Enumerable.Max<TSource>(IEnumerable<TSource>, …)`; of the ten `Max` overloads
    // taking a selector, C# 12.6.4.5 picks the `Func<string, int>` one because the
    // lambda's inferred return type is `int` (otherwise "ambiguous"); and the interface
    // call `GetEnumerator` on the array goes where the CLR sends it, to
    // `SZArrayHelper.GetEnumerator<string>`, whose first line is `Unsafe.As<T[]>(this)`.
    // That placeholder was the wall until `EVALUATOR.md` §8 admitted `As<T>(object)`
    // (2026-09-24); now the enumerator runs, `MaxInteger` pulls the first element, and the
    // evaluation reaches the *user's* lambda body -- where `w.Length`, a member of a lambda
    // parameter, is the next thing not built. Reaching the lambda at all is what proves the
    // enumeration went through.
    let err = eval("words.Max(w => w.Length)").unwrap_err().to_string();
    assert!(err.contains("a member of one is not evaluated yet"), "{err}");
    assert!(!err.contains("placeholder"), "{err}");
    assert!(!err.contains("ambiguous") && !err.contains("No overload"), "{err}");

    // With the same interface visible, `Count` with a predicate binds
    // `Enumerable.Count<TSource>(IEnumerable<TSource>, Func<TSource, bool>)` and not
    // `MemoryExtensions.Count<T>(ReadOnlySpan<T>, T)`, which is what it used to bind and
    // then fail to infer (CS0411). It stops where `nums.Count(n => n > 3)` stops: the
    // span fast path's `RuntimeHelpers.GetMethodTable`, a placeholder.
    // Every LINQ iterator's base constructor stores `Environment.CurrentManagedThreadId`,
    // which §8 admitted (2026-09-24) as a read of the stopped thread's
    // `Thread._managedThreadId`. This program's main thread has no `Thread` object -- the
    // runtime makes one only when `Thread.CurrentThread` is first asked for -- so the read
    // has nothing to read, and must say so rather than leak `E_POINTER` or guess an id.
    let err = eval("nums.Take(2)").unwrap_err().to_string();
    assert!(err.contains("CurrentManagedThreadId") && err.contains("has none yet"), "{err}");
    assert!(!err.contains("E_POINTER"), "{err}");

    let err = eval("words.Count(w => w.Length < 3)").unwrap_err().to_string();
    assert!(err.contains("RuntimeHelpers.GetMethodTable"), "{err}");
    assert!(!err.contains("MemoryExtensions"), "{err}");
}

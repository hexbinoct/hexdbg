//! The `usings` corpus, live: a type name looked up through the file's `using` directives,
//! which the PDB records as import scopes. `difftest/scenarios/usings.json` diffs the same
//! expressions against two oracles; this pins what each must say, including the refusals.

mod common;

use std::time::Duration;

use common::{built, marker_line, repo_root, wait_stopped};
use engine::{EvalContext, FuncEvalOverrides, Engine, LaunchConfig, LineBreakpoint, Reply, Request, StopReason};

#[test]
fn a_type_name_resolves_through_the_files_using_directives() {
    let dll = built("Usings");
    let source = repo_root().join("difftest/corpus/Usings/Program.cs");
    let line = marker_line(&source, "usings");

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
            // The refusals below are the engine's answer when it may not run a type
            // initializer: `never`, pinned so a settings file on the box cannot move them.
            // The other two modes are `tests/funceval.rs`'s.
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
    let _terminate = Terminate(&engine);
    engine.request(Request::ConfigurationDone).unwrap();
    let (reason, thread_id) = wait_stopped(&events, Duration::from_secs(60));
    assert_eq!(reason, StopReason::Breakpoint(vec![statuses[0].id]));
    let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
    let eval = |e: &str| engine.request(Request::Evaluate { expression: e.to_string(), frame_id: Some(frames[0].id), context: EvalContext::Watch });

    let answer = |e: &str| match eval(e) {
        Ok(Reply::Evaluate(v)) => v.value,
        Ok(other) => panic!("{e}: {other:?}"),
        Err(err) => panic!("{e}: {err}"),
    };
    let refusal = |e: &str| match eval(e) {
        Ok(other) => panic!("{e} answered: {other:?}"),
        Err(err) => err.to_string(),
    };

    // `using static System.Math;`: members by simple name, after everything the frame
    // declares. `PI` and `E` are constants, answered from their metadata Constant rows.
    assert_eq!(answer("PI"), "3.141592653589793");
    assert_eq!(answer("E"), "2.718281828459045");
    assert_eq!(answer("PI * radius * radius"), answer("area"));
    assert_eq!(answer("Max(3, 7)"), answer("biggest"));
    assert_eq!(answer("Abs(-4)"), "4");
    // `using M = System.Math;`, a type alias; `using Sys = System;`, a namespace alias;
    // `using Inner = System.Math;` inside the namespace declaration, an inner import scope.
    assert_eq!(answer("M.Max(4, 9)"), answer("aliased"));
    assert_eq!(answer("M.PI"), "3.141592653589793");
    assert_eq!(answer("Sys.Math.Max(4, 9)"), "9");
    assert_eq!(answer("Inner.Abs(-4)"), "4");
    // Two imported namespaces that both supply `Thing` are C#'s CS0104, in its words; each
    // is still reachable by a name that is not ambiguous.
    assert_eq!(refusal("Thing.Value"), "'Thing' is an ambiguous reference between 'Usings.Left.Thing' and 'Usings.Right.Thing'");
    assert_eq!(answer("Left.Thing.Value"), "1");
    assert_eq!(answer("Usings.Right.Thing.Value"), "2");
    // A framework type's static the program has read itself answers; one nothing in the
    // program has touched is refused (EVALUATOR.md section 8 question 3), and the refusal
    // now says what was asked and which static could not be read before saying why.
    assert_eq!(answer("DateTime.MaxValue.Year"), "9999");
    let err = refusal("TimeSpan.MaxValue");
    assert!(
        err.starts_with("'TimeSpan.MaxValue' is not evaluated: reading the static 'System.TimeSpan.MaxValue' failed: the runtime answered "),
        "{err}"
    );
    // Each HRESULT has its own `never` sentence: Windows' STATIC_VAR_NOT_AVAILABLE and the
    // Mac's E_FAIL end "will not run a type initializer", Linux's CLASS_NOT_LOADED ends "a
    // func-eval, which is Phase 3". This line asked only for the first until linux-x64
    // (2026-10-19), where it failed on the commit before the setting too.
    assert!(err.contains("will not run a type initializer") || err.contains("a func-eval, which is Phase 3"), "{err}");
    // Names that resolve to nothing still say so.
    assert_eq!(refusal("Nope"), "The name 'Nope' does not exist in the current context");
    assert_eq!(refusal("M.Nope"), "'System.Math' does not contain a definition for 'Nope'");
}

/// Terminates the debuggee when dropped, including while a failed assertion unwinds.
struct Terminate<'a>(&'a Engine);

impl Drop for Terminate<'_> {
    fn drop(&mut self) {
        let _ = self.0.request(Request::Disconnect { terminate: true });
    }
}

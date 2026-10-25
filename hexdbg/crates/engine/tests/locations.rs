//! DAP `valueLocationReference` / `locations` (`src/locations.rs`): a delegate value links to
//! its target method's source, so VS Code renders it as a link that opens the lambda. At
//! `corpus/Stepping`'s `call_lambda`, `twice` holds `v => v * 2` from the line above: its
//! location is that line, at the lambda body's column. `total`, an `int`, links to nothing,
//! and a reference from this stop answers nothing once the program has run on. The
//! delegate's `Target` row, offered under `onRequest`, names what its read waits on truly.
//!
//! Needs `dotnet` and dbgshim; fails rather than skips without them.

mod common;

use std::time::Duration;

use common::{built, marker_line, repo_root, var, variables, wait_stopped};
use engine::{Engine, LaunchConfig, LineBreakpoint, Reply, Request, StopReason};

#[test]
fn a_delegate_links_to_its_lambda() {
    let dll = built("Stepping");
    let source = repo_root().join("difftest/corpus/Stepping/Program.cs");
    let (engine, events) = Engine::start().expect("engine (needs dbgshim)");
    engine
        .request(Request::Launch(LaunchConfig { program: dll.clone(), args: vec![], cwd: Some(dll.parent().unwrap().to_path_buf()), env: vec![], stop_at_entry: false, just_my_code: true, step_filtering: true, func_eval: Default::default() }))
        .expect("launch");
    let line = marker_line(&source, "call_lambda");
    let path = source.to_string_lossy().into_owned();
    engine.request(Request::SetBreakpoints { path: path.clone(), breakpoints: vec![LineBreakpoint { line, ..Default::default() }] }).unwrap();
    engine.request(Request::ConfigurationDone).unwrap();
    let (reason, thread_id) = wait_stopped(&events, Duration::from_secs(60));
    assert!(matches!(reason, StopReason::Breakpoint(_)), "{reason:?}");
    let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
    let Reply::Scopes(scopes) = engine.request(Request::Scopes { frame_id: frames[0].id }).unwrap() else { panic!() };
    let locals = variables(&engine, scopes[0].reference);

    let twice = var(&locals, "twice");
    let reference = twice.value_location.unwrap_or_else(|| panic!("a delegate links to its target: {twice:?}"));
    let Reply::Location(at) = engine.request(Request::Location { reference }).unwrap() else { panic!() };
    let lambda_line = marker_line(&source, "lambda_body");
    let text = std::fs::read_to_string(&source).unwrap();
    let body_column = text.lines().nth(lambda_line as usize - 1).unwrap().find("v * 2").unwrap() as u32 + 1;
    assert_eq!((at.line, at.column), (lambda_line, body_column), "the lambda's body, not the declaring statement: {at:?}");
    assert!(at.path.ends_with("Program.cs"), "{at:?}");
    assert_eq!(var(&locals, "total").value_location, None, "an int links to nothing");

    // Its `Target` row reads `IntPtr.Zero`, whose storage the runtime has not allocated (the
    // JIT folds the constant): offered under `onRequest`, and saying what is missing -- `nint`
    // declares no type initializer, so the row does not name one (`funceval::missing_phrase`).
    let rows = variables(&engine, twice.reference);
    let target = var(&rows, "Target");
    assert!(target.lazy, "{target:?}");
    assert_eq!(target.value, "<not read: this may need 'nint' to be initialised (it declares no type initializer; the runtime allocates its statics then) first; expand to run it>");
    let expanded = variables(&engine, target.reference);
    assert_eq!(expanded[0].type_name, "Stepping.Program.<>c", "expanding it answers: {expanded:?}");

    // A reference is this stop's: after the program runs on, it names nothing.
    engine.request(Request::SetBreakpoints { path, breakpoints: vec![LineBreakpoint { line: marker_line(&source, "done"), ..Default::default() }] }).unwrap();
    engine.request(Request::Continue).unwrap();
    let _ = wait_stopped(&events, Duration::from_secs(60));
    assert!(engine.request(Request::Location { reference }).is_err(), "an earlier stop's location answers nothing");
    let _ = engine.request(Request::Disconnect { terminate: true });
}

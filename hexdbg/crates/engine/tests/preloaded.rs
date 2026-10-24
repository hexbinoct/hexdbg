//! A static read as its default in a type the program loaded and never initialised, then
//! dereferenced by interpreted code: `corpus/Preloaded`'s `small[1]`, whose
//! `EqualityComparer<int>.Default` the program never read (the JIT devirtualized it). Under
//! `onRequest` the evaluation is offered as one initializer away and expanding the offer
//! answers `"one"`; it is never "the call threw System.NullReferenceException", which would be
//! a false sentence about the program (`funceval::threw_null_reference`). Under `always` the
//! initializer is run and the value answered.
//!
//! Needs `dotnet` and dbgshim (NuGet `Microsoft.Diagnostics.DbgShim.<rid>`); fails rather
//! than skips without them.

mod common;

use std::sync::Mutex;
use std::time::Duration;

use common::{built, marker_line, repo_root, variables, wait_stopped};
use engine::{Engine, EvalContext, FuncEvalOverrides, LaunchConfig, LineBreakpoint, Reply, Request};

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn at_loaded(mode: &str) -> (Engine, u32) {
    let dll = built("Preloaded");
    let source = repo_root().join("difftest/corpus/Preloaded/Program.cs");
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
    let line = marker_line(&source, "loaded");
    engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![LineBreakpoint { line, ..Default::default() }] }).unwrap();
    engine.request(Request::ConfigurationDone).unwrap();
    let (_, thread_id) = wait_stopped(&events, Duration::from_secs(60));
    let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
    std::mem::forget(events);
    (engine, frames[0].id)
}

fn eval(engine: &Engine, frame_id: u32, expression: &str) -> engine::Variable {
    match engine.request(Request::Evaluate { expression: expression.into(), frame_id: Some(frame_id), context: EvalContext::Watch }) {
        Ok(Reply::Evaluate(v)) => v,
        other => panic!("{expression}: {other:?}"),
    }
}

#[test]
fn a_null_from_an_uninitialised_static_is_an_offer_not_a_throw() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
    let (engine, frame) = at_loaded("onRequest");
    let offered = eval(&engine, frame, "small[1]");
    assert!(offered.lazy, "{offered:?}");
    assert!(offered.value.contains("type initializer of 'System.Collections.Generic.EqualityComparer<int>'"), "{}", offered.value);
    let rows = variables(&engine, offered.reference);
    assert_eq!(rows[0].value, "\"one\"", "expanding the offer runs it: {rows:?}");
    let _ = engine.request(Request::Disconnect { terminate: true });
    drop(engine);

    let (engine, frame) = at_loaded("always");
    assert_eq!(eval(&engine, frame, "small[2]").value, "\"two\"");
    let _ = engine.request(Request::Disconnect { terminate: true });
}

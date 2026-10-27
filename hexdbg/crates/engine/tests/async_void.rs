//! An exception escaping an `async void` method is user-unhandled. Roslyn wraps the
//! `MoveNext` body in a catch that hands the exception to the builder, which rethrows it on the
//! thread pool, where the process dies of it; that catch is in user code, so by the frame's
//! just-my-code status alone the exception looks handled and the `user-unhandled` filter never
//! stopped -- the first stop was the process dying (`unhandled`), on a pool thread, past the
//! method. The PDB records that catch's offset for async void methods only
//! (`ppdb::AsyncInfo::catch_handler`); a handler found there is not the user's
//! (`session::is_async_void_builder_catch`). `corpus/AsyncVoid`. A catch the method writes
//! itself is still the user's: with `handled`, no stop.
//!
//! Needs `dotnet` and dbgshim; fails rather than skips without them.

mod common;

use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use common::{built, marker_line, repo_root, wait_exit};
use engine::{DebugEvent, Engine, ExceptionFilter, LaunchConfig, Reply, Request, StopReason};

/// One debuggee at a time: two ICorDebug sessions starting at once in one test process
/// collide (`gates.rs`; `step_returns.rs` failed so in `DebugActiveProcess` under load).
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn launch(args: Vec<String>) -> (Engine, std::sync::mpsc::Receiver<DebugEvent>) {
    let dll = built("AsyncVoid");
    let (engine, events) = Engine::start().expect("engine (needs dbgshim)");
    engine
        .request(Request::Launch(LaunchConfig { program: dll.clone(), args, cwd: Some(dll.parent().unwrap().to_path_buf()), env: vec![], stop_at_entry: false, just_my_code: true, step_filtering: true, func_eval: Default::default() }))
        .expect("launch");
    engine.request(Request::SetExceptionBreakpoints(vec![ExceptionFilter { id: "user-unhandled".into(), condition: None }])).unwrap();
    engine.request(Request::ConfigurationDone).unwrap();
    (engine, events)
}

#[test]
fn an_exception_escaping_async_void_is_user_unhandled() {
    let _one = serial();
    let source = repo_root().join("difftest/corpus/AsyncVoid/Program.cs");
    let (engine, events) = launch(vec![]);
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    let (reason, thread_id) = loop {
        match events.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now())).expect("a stop") {
            DebugEvent::Stopped { reason, thread_id } => break (reason, thread_id),
            DebugEvent::Exited { code } => panic!("exited ({code}) without stopping"),
            _ => {}
        }
    };
    let StopReason::Exception { description } = &reason else { panic!("{reason:?}") };
    assert!(description.contains("was not handled in user code"), "user-unhandled, not the process dying of it: {description}");
    let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
    assert_eq!(frames[0].line, marker_line(&source, "throw"), "stopped at the throw, in the method: {:?}", frames[0]);
    let _ = engine.request(Request::Disconnect { terminate: true });
}

#[test]
fn a_catch_the_method_writes_is_still_the_users() {
    let _one = serial();
    let (engine, events) = launch(vec!["handled".into()]);
    let (code, _) = wait_exit(&events, Duration::from_secs(60));
    assert_eq!(code, 0);
    let _ = engine.request(Request::Disconnect { terminate: true });
}

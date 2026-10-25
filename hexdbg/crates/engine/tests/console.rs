//! `DebugEvent::ExceptionThrown`: every first-chance exception, stopped for or not, in
//! vsdbg's words (`Exception thrown: 'T' in M.dll`), which the protocol layer writes to the
//! console under the launch's `logging.exceptions`.
//!
//! Needs `dotnet` and dbgshim (NuGet `Microsoft.Diagnostics.DbgShim.<rid>`); fails rather
//! than skips without them.

mod common;

use std::time::Duration;

use common::built;
use engine::{DebugEvent, Engine, LaunchConfig, Request, StopReason};

#[test]
fn every_exception_thrown_is_announced_without_a_stop() {
    let dll = built("ported/VSCodeTestExceptionBreakpoint");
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
            func_eval: Default::default(),
        }))
        .expect("launch");
    // No exception filter: the handled throws stop nothing, and still each is said; the
    // program ends on an unhandled one, the only stop.
    engine.request(Request::SetExceptionBreakpoints(vec![])).unwrap();
    engine.request(Request::ConfigurationDone).unwrap();
    let mut thrown = Vec::new();
    loop {
        match events.recv_timeout(Duration::from_secs(60)).expect("an event") {
            DebugEvent::ExceptionThrown { text } => thrown.push(text),
            DebugEvent::Stopped { reason: StopReason::Exception { description }, .. } => {
                assert!(description.starts_with("An unhandled exception"), "{description}");
                break;
            }
            DebugEvent::Stopped { reason, .. } => panic!("unexpected stop {reason:?}"),
            DebugEvent::Exited { .. } | DebugEvent::Terminated => break,
            _ => {}
        }
    }
    let _ = engine.request(Request::Disconnect { terminate: true });
    assert!(thrown.len() > 1, "the handled throws too: {thrown:?}");
    assert!(thrown.iter().any(|t| t == "Exception thrown: 'System.Exception' in VSCodeTestExceptionBreakpoint.dll"), "{thrown:?}");
}

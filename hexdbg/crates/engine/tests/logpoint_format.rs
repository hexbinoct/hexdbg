//! A logpoint hole with a Visual Studio format specifier after a comma (`{count, h}`,
//! `{text, nq}`) is formatted as a watch's answer is (`session::with_specifier`), not
//! evaluated as the expression `count, h` and refused. `corpus/Goto`'s `repeat_after`, where
//! `count` is 1.
//!
//! Needs `dotnet` and dbgshim (NuGet `Microsoft.Diagnostics.DbgShim.<rid>`); fails rather
//! than skips without them.

mod common;

use std::time::Duration;

use common::{built, marker_line, repo_root};
use engine::{DebugEvent, Engine, LaunchConfig, LineBreakpoint, Request};

#[test]
fn a_logpoint_hole_takes_a_format_specifier() {
    let dll = built("Goto");
    let source = repo_root().join("difftest/corpus/Goto/Program.cs");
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
    let line = marker_line(&source, "repeat_after");
    let log = LineBreakpoint { line, log_message: Some("count={count} hex={count, h} dec={count, d}".into()), ..Default::default() };
    engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![log] }).unwrap();
    engine.request(Request::ConfigurationDone).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    let text = loop {
        let left = deadline.checked_duration_since(std::time::Instant::now()).expect("no log line");
        match events.recv_timeout(left).expect("event") {
            DebugEvent::Log { text, .. } => break text,
            DebugEvent::Stopped { reason, .. } => panic!("a logpoint does not stop: {reason:?}"),
            _ => {}
        }
    };
    assert_eq!(text.trim_end(), "count=1 hex=0x00000001 dec=1");
    let _ = engine.request(Request::Disconnect { terminate: true });
}

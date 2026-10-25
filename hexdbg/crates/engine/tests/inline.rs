//! Inline breakpoints: `LineBreakpoint::column` (DAP `SourceBreakpoint.column`, VS Code's
//! Shift+F9) on `corpus/Goto`'s `repeat_lambda` line,
//! `var doubled = new[] { count }.Select(n => n * 2).Sum();` -- one statement of `Repeat`
//! and, inside it, the body of a lambda. The line's rule binds the statement (netcoredbg's
//! rule, `resolve_line`); a column binds what starts there, the lambda's body included
//! (`PortablePdb::resolve_column`), and `breakpointLocations` offers both.
//!
//! Needs `dotnet` and dbgshim (NuGet `Microsoft.Diagnostics.DbgShim.<rid>`); fails rather
//! than skips without them.

mod common;

use std::sync::Mutex;
use std::time::Duration;

use common::{built, marker_line, repo_root, variables, wait_stopped};
use engine::{Engine, LaunchConfig, LineBreakpoint, Reply, Request, StopReason};

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// Run `corpus/Goto` with one breakpoint at `line` (and `column`): the status, then each
/// stop's top frame (name, line, column) and the locals' value of `n` when it has one.
fn stops(line_of: impl Fn(&str) -> u32, column: Option<u32>) -> (engine::BreakpointStatus, Vec<(String, u32, Option<String>)>, Vec<(u32, u32)>) {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
    let dll = built("Goto");
    let source = repo_root().join("difftest/corpus/Goto/Program.cs");
    let path = source.to_string_lossy().into_owned();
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
    let line = line_of("repeat_lambda");
    let Reply::BreakpointLocations(locations) = engine.request(Request::BreakpointLocations { path: path.clone(), line, end_line: None }).unwrap() else { panic!() };
    let locations = locations.iter().map(|l| (l.line, l.column)).collect();
    let Reply::Breakpoints(statuses) = engine.request(Request::SetBreakpoints { path, breakpoints: vec![LineBreakpoint { line, column, ..Default::default() }] }).unwrap() else { panic!() };
    engine.request(Request::ConfigurationDone).unwrap();
    let mut seen = Vec::new();
    loop {
        let (reason, thread_id) = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| wait_stopped(&events, Duration::from_secs(20)))) {
            Ok(stop) => stop,
            Err(_) => break,
        };
        assert!(matches!(reason, StopReason::Breakpoint(_)), "{reason:?}");
        let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
        let Reply::Scopes(scopes) = engine.request(Request::Scopes { frame_id: frames[0].id }).unwrap() else { panic!() };
        let n = variables(&engine, scopes[0].reference).iter().find(|v| v.name == "n").map(|v| v.value.clone());
        seen.push((frames[0].name.clone(), frames[0].line, n));
        engine.request(Request::Continue).unwrap();
        if seen.len() > 4 {
            break;
        }
    }
    let _ = engine.request(Request::Disconnect { terminate: true });
    (statuses[0].clone(), seen, locations)
}

#[test]
fn a_column_binds_the_statement_that_starts_there() {
    let source = repo_root().join("difftest/corpus/Goto/Program.cs");
    let line_of = |name: &str| marker_line(&source, name);
    let line = line_of("repeat_lambda");
    let text = std::fs::read_to_string(&source).unwrap();
    let row = text.lines().nth(line as usize - 1).unwrap();
    let statement = row.find("var doubled").unwrap() as u32 + 1;
    let body = row.find("n * 2").unwrap() as u32 + 1;

    // The line: the statement in `Repeat`, once; both places offered.
    let (status, seen, locations) = stops(line_of, None);
    assert!(status.verified && status.column.is_none(), "{status:?}");
    assert_eq!(locations, vec![(line, statement), (line, body)]);
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert!(seen[0].0.contains("Repeat") && seen[0].2.is_none(), "{seen:?}");

    // The lambda's body: inside the lambda, with its parameter.
    let (status, seen, _) = stops(line_of, Some(body));
    assert_eq!((status.verified, status.line, status.column), (true, Some(line), Some(body)), "{status:?}");
    assert_eq!(seen.len(), 1, "one element, one call: {seen:?}");
    assert!(!seen[0].0.ends_with("Repeat()") && seen[0].2.is_some(), "stopped in the lambda: {seen:?}");

    // A column inside the lambda's body binds it too; one inside the call before it, the statement.
    let (status, _, _) = stops(line_of, Some(body + 2));
    assert_eq!(status.column, Some(body));
    let (status, seen, _) = stops(line_of, Some(statement + 4));
    assert_eq!(status.column, Some(statement));
    assert!(seen[0].0.contains("Repeat"), "{seen:?}");
}

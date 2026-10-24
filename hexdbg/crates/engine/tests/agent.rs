//! The agent surface (`ROADMAP.md` section 5, Phase 4; `engine::agent`), experimental, on
//! `difftest/corpus/Agent`: `Request::Snapshot` -- a frame's tree to a depth, cut to a
//! budget, saying what the DAP variables tree says -- and `Request::Trace` -- a line's hits
//! collected as rows. Neither oracle has either operation, so these tests and the MCP front
//! door's (`crates/hexdbg/tests/mcp.rs`) are the evidence.
//!
//! Needs `dotnet` and dbgshim (NuGet `Microsoft.Diagnostics.DbgShim.<rid>`); fails rather
//! than skips without them.

mod common;

use std::sync::mpsc::Receiver;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use common::{built, marker_line, repo_root, variables, wait_stopped};
use engine::{Cell, DebugEvent, Engine, EvalContext, FuncEvalOverrides, LaunchConfig, LineBreakpoint, Reply, Request, StopReason, TraceEnd, TraceSpec, TraceTable, Variable};

const WAIT: Duration = Duration::from_secs(60);

/// One debuggee at a time: several ICorDebug instances in one test process crash it
/// (`gates.rs`, 2026-09-25, not re-derived here).
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn source() -> String {
    repo_root().join("difftest/corpus/Agent/Program.cs").to_string_lossy().into_owned()
}

fn line(name: &str) -> u32 {
    marker_line(std::path::Path::new(&source()), name)
}

/// `corpus/Agent` launched under `mode`, configured, with breakpoints on the marked lines,
/// stopped at entry when `markers` is empty and otherwise at the first breakpoint.
fn launch(mode: &str, markers: &[&str]) -> (Engine, Receiver<DebugEvent>, u32, MutexGuard<'static, ()>) {
    let one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let dll = built("Agent");
    let (engine, events) = Engine::start().expect("engine (needs dbgshim)");
    engine
        .request(Request::Launch(LaunchConfig {
            program: dll.clone(),
            args: vec![],
            cwd: Some(dll.parent().unwrap().to_path_buf()),
            env: vec![],
            stop_at_entry: markers.is_empty(),
            just_my_code: true,
            step_filtering: true,
            func_eval: FuncEvalOverrides { mode: Some(mode.into()), timeout_ms: None },
        }))
        .expect("launch");
    if !markers.is_empty() {
        let breakpoints = markers.iter().map(|m| LineBreakpoint { line: line(m), ..Default::default() }).collect();
        let Reply::Breakpoints(statuses) = engine.request(Request::SetBreakpoints { path: source(), breakpoints }).unwrap() else { panic!() };
        assert!(statuses.iter().all(|s| s.verified), "{statuses:?}");
    }
    engine.request(Request::ConfigurationDone).unwrap();
    let (reason, thread_id) = wait_stopped(&events, WAIT);
    assert!(matches!(reason, StopReason::Entry | StopReason::Breakpoint(_)), "{reason:?}");
    (engine, events, thread_id, one)
}

fn snapshot(engine: &Engine, frames: usize, depth: usize, budget: usize) -> String {
    match engine.request(Request::Snapshot { thread_id: None, frames, depth, budget }) {
        Ok(Reply::Snapshot(text)) => text,
        other => panic!("snapshot: {other:?}"),
    }
}

fn trace(engine: &Engine, expressions: &[&str], max_hits: usize, condition: Option<&str>) -> TraceTable {
    let spec = TraceSpec {
        path: source(),
        line: line("trace"),
        expressions: expressions.iter().map(|e| e.to_string()).collect(),
        max_hits,
        condition: condition.map(str::to_string),
        timeout: WAIT,
    };
    match engine.request(Request::Trace(spec)) {
        Ok(Reply::Trace(table)) => {
            eprintln!("{}", table.text());
            table
        }
        other => panic!("trace: {other:?}"),
    }
}

fn evaluate(engine: &Engine, expression: &str) -> String {
    match engine.request(Request::Evaluate { expression: expression.into(), frame_id: None, context: EvalContext::Watch }) {
        Ok(Reply::Evaluate(v)) => v.value,
        other => panic!("evaluate {expression}: {other:?}"),
    }
}

fn values(table: &TraceTable, column: usize) -> Vec<String> {
    table.rows.iter().map(|r| r.cells[column].text()).collect()
}

/// The snapshot's layout of one tree, written out here from the DAP requests a client
/// sends -- `stackTrace`, `scopes`, `variables` on every row it opens -- so the comparison
/// is with what the tree says, not with the snapshot's own code.
fn tree_text(engine: &Engine, thread_id: u32, frames: usize, depth: usize) -> String {
    fn rows(engine: &Engine, vars: &[Variable], level: usize, depth: usize, out: &mut Vec<String>) {
        for v in vars {
            let grouping = v.type_name.is_empty() && v.value.is_empty() && (v.name == "Raw View" || v.name == "Static members");
            let open = v.reference != 0 && !v.lazy && !grouping && level <= depth;
            let mut line = format!("{}{}", "  ".repeat(level), v.name);
            if !v.type_name.is_empty() {
                line += &format!(": {}", v.type_name);
            }
            if !v.value.is_empty() {
                line += &format!(" = {}", v.value);
            }
            if v.lazy {
                line += " [lazy]";
            } else if v.reference != 0 && !open {
                line += " [+]";
            }
            out.push(line);
            if open {
                rows(engine, &variables(engine, v.reference), level + 1, depth, out);
            }
        }
    }
    let Reply::StackTrace { frames: stack, total } = engine.request(Request::StackTrace { thread_id, start: 0, levels: frames }).unwrap() else { panic!() };
    let mut out = vec![format!("thread {thread_id} stopped (breakpoint); {} of {total} frames, depth {depth}", stack.len())];
    for (n, frame) in stack.iter().enumerate() {
        out.push(format!("#{n} {} at {}:{}", frame.name, frame.source.as_deref().unwrap_or(""), frame.line));
        let Reply::Scopes(scopes) = engine.request(Request::Scopes { frame_id: frame.id }).unwrap() else { panic!() };
        rows(engine, &variables(engine, scopes[0].reference), 1, depth, &mut out);
    }
    out.join("\n") + "\n"
}

fn lines_at(text: &str, indent: usize) -> usize {
    text.lines().filter(|l| l.len() - l.trim_start().len() == indent && !l.trim_start().is_empty()).count()
}

#[test]
fn a_snapshot_is_the_variables_tree_to_a_depth_and_a_budget() {
    let (engine, _events, thread_id, _one) = launch("onRequest", &["snapshot"]);

    // Depth 0: the locals, each row as the tree has it, the ones with children marked.
    let flat = snapshot(&engine, 2, 0, 8000);
    eprintln!("{flat}");
    let first = flat.lines().next().unwrap();
    assert!(first.starts_with(&format!("thread {thread_id} stopped (breakpoint); 2 of ")), "{first}");
    assert!(flat.lines().any(|l| l.starts_with("#0 Agent.Program.Price") && l.ends_with(&format!(":{}", line("snapshot")))), "{flat}");
    assert!(flat.lines().any(|l| l.starts_with("#1 Agent.Program.Main")), "{flat}");
    assert!(!flat.contains("#2 "), "two frames asked for: {flat}");
    assert!(flat.contains("  order: Agent.Order = Order 1 for \"c1\" [+]"), "the [DebuggerDisplay] text, as the tree shows it: {flat}");
    assert!(flat.contains("  discount: decimal = 0.05\n"), "{flat}");
    assert_eq!(lines_at(&flat, 4), 0, "depth 0 opens nothing: {flat}");

    // Depth 1 and 2: one more level each, and no deeper.
    let one = snapshot(&engine, 1, 1, 8000);
    eprintln!("{one}");
    assert!(one.contains("\n    Id: int = 1\n"), "{one}");
    assert!(one.contains("\n    Customer: Agent.Customer = {Agent.Customer} [+]\n"), "{one}");
    assert_eq!(lines_at(&one, 6), 0, "{one}");
    let two = snapshot(&engine, 1, 2, 8000);
    eprintln!("{two}");
    assert!(two.contains("\n      Name: string = \"c1\"\n"), "{two}");
    assert!(two.contains("\n      Home: Agent.Address = {Agent.Address} [+]\n"), "{two}");
    assert_eq!(lines_at(&two, 8), 0, "{two}");

    // The same text the DAP tree gives, request by request.
    for depth in [0, 2] {
        assert_eq!(snapshot(&engine, 2, depth, 100_000), tree_text(&engine, thread_id, 2, depth), "depth {depth}");
    }

    // The budget: honoured, inside it the marker that says the text was cut; none when it fits.
    assert!(!two.contains("[truncated"), "{two}");
    for budget in [200, 300, 450] {
        let cut = snapshot(&engine, 2, 3, budget);
        assert!(cut.chars().count() <= budget, "{} > {budget}:\n{cut}", cut.chars().count());
        assert!(cut.trim_end().ends_with(&format!("[truncated: the budget of {budget} characters is spent; ask for fewer frames, less depth or a larger budget]")), "{cut}");
        assert!(cut.starts_with("thread "), "{cut}");
    }
    let refused = engine.request(Request::Snapshot { thread_id: None, frames: 1, depth: 0, budget: 199 });
    assert!(matches!(&refused, Err(e) if e.to_string().contains("at least 200")), "{refused:?}");
}

#[test]
fn a_trace_collects_a_row_per_hit_with_refusals_as_cells() {
    // `never`: every cell is read with nothing run in the program (`log_point`'s path).
    let (engine, events, _, _one) = launch("never", &[]);
    let table = trace(&engine, &["order.Id", "order.Total", "discount", "nosuch"], 100, None);
    assert_eq!(table.end, TraceEnd::Exited(0), "the program ran to its end: {table:?}");
    assert_eq!(table.line, line("trace"));
    assert_eq!(table.rows.len(), 6);
    assert_eq!(table.rows.iter().map(|r| r.hit).collect::<Vec<_>>(), [1, 2, 3, 4, 5, 6]);
    let thread = table.rows[0].thread_id;
    assert!(thread != 0 && table.rows.iter().all(|r| r.thread_id == thread), "{table:?}");
    assert_eq!(values(&table, 0), ["1", "2", "3", "4", "5", "6"]);
    assert_eq!(values(&table, 1), ["10", "20", "30", "40", "50", "60"]);
    assert_eq!(values(&table, 2), ["0.05", "0.10", "0.00", "0.05", "0.10", "0.00"]);
    // A refusal is the row's cell, in the evaluator's words, and the trace goes on.
    for row in &table.rows {
        match &row.cells[3] {
            Cell::Refused(why) => assert!(why.contains("nosuch"), "{why}"),
            other => panic!("nosuch was answered: {other:?}"),
        }
    }
    assert!(table.text().contains("\n6 | "), "{}", table.text());
    // No stop was reported while it collected.
    let stops: Vec<DebugEvent> = events.try_iter().filter(|e| matches!(e, DebugEvent::Stopped { .. })).collect();
    assert!(stops.is_empty(), "{stops:?}");
}

#[test]
fn a_trace_ends_at_max_hits_stopped_and_honours_its_condition() {
    // `onRequest`: the cells are read on the logpoint's path with calls.
    let (engine, events, _, _one) = launch("onRequest", &[]);

    // A condition that cannot be evaluated stops at the first hit and says why; no row.
    let failed = trace(&engine, &["order.Id"], 10, Some("nosuch > 1"));
    assert!(matches!(&failed.end, TraceEnd::ConditionFailed(why) if why.contains("nosuch")), "{failed:?}");
    assert!(failed.rows.is_empty());
    assert_eq!(evaluate(&engine, "order.Id"), "1", "stopped at the hit the condition failed on");

    // Even orders only, two rows: the program is stopped at the second.
    let even = trace(&engine, &["order.Id", "order.Customer.Name"], 2, Some("order.Id % 2 == 0"));
    assert_eq!(even.end, TraceEnd::MaxHits);
    assert_eq!(values(&even, 0), ["2", "4"]);
    assert_eq!(values(&even, 1), ["\"c2\"", "\"c4\""]);
    assert_eq!(even.rows.iter().map(|r| r.hit).collect::<Vec<_>>(), [1, 2], "only hits the condition passed count");
    assert_eq!(evaluate(&engine, "order.Id"), "4", "stopped at the hit that filled the rows");
    let stops: Vec<StopReason> = events.try_iter().filter_map(|e| if let DebugEvent::Stopped { reason, .. } = e { Some(reason) } else { None }).collect();
    assert_eq!(stops.len(), 2, "one stop for each trace that ended stopped: {stops:?}");

    // From there, the rest of the run: the last trace's line is unbound, so the next trace
    // binds its own and counts from 1 again.
    let rest = trace(&engine, &["order.Id"], 100, None);
    assert_eq!(values(&rest, 0), ["5", "6"]);
    assert_eq!(rest.end, TraceEnd::Exited(0));
}

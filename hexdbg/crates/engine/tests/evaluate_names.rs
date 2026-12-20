//! `Variable::evaluate_name`, DAP's `evaluateName` (2026-12-20): what VS Code's "Add to Watch"
//! and "Copy as Expression" put in a watch. hexdbg set it on `$exception` only; hexdbg-ui's
//! dap-client found it missing everywhere else. netcoredbg sets it on every child
//! (`variables.cpp`: the parent's name, `.` and the child's, none for a name with a `(`).
//!
//! The rule is one test, applied to whole trees: **every row that has an `evaluateName`
//! evaluates, in the same frame, to the row's own value and type.** A wrong one is worse than
//! none -- a watch that reads another value under the row's name -- so a row whose path has no
//! C# spelling gets none, and the sweep checks those too: `Raw View`, `Static members`, a
//! `[DebuggerTypeProxy]`'s rows, a base member qualified by its declaring type.
//!
//! The sweep lists each stop's locals and expands them breadth first, to `DEPTH` levels and
//! `WIDTH` children a node. A row is compared only when it shows a value (not an offer, not
//! `<unavailable ...>`, not an error).
//!
//! Needs `dotnet` and dbgshim (NuGet `Microsoft.Diagnostics.DbgShim.<rid>`); fails rather
//! than skips without them.

mod common;

use std::collections::VecDeque;
use std::sync::mpsc::Receiver;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use common::{built, marker_line, repo_root, variables, wait_stopped};
use engine::{DebugEvent, Engine, EvalContext, FuncEvalOverrides, LaunchConfig, LineBreakpoint, Reply, Request, Variable};

/// One debuggee at a time (`gates.rs`, 2026-09-25).
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

const DEPTH: usize = 4;
const WIDTH: usize = 24;

struct Stop {
    engine: Engine,
    _events: Receiver<DebugEvent>,
    frame_id: u32,
    locals: u32,
    _one: MutexGuard<'static, ()>,
}

impl Stop {
    fn at(project: &str, marker: &str, mode: &str) -> Stop {
        let one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let dll = built(project);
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
        let source = repo_root().join("difftest/corpus").join(project).join("Program.cs");
        let breakpoint = LineBreakpoint { line: marker_line(&source, marker), ..Default::default() };
        engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![breakpoint] }).unwrap();
        engine.request(Request::ConfigurationDone).unwrap();
        let (_, thread_id) = wait_stopped(&events, Duration::from_secs(60));
        let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
        let frame_id = frames[0].id;
        let Reply::Scopes(scopes) = engine.request(Request::Scopes { frame_id }).unwrap() else { panic!() };
        let locals = scopes.iter().find(|s| s.name == "Locals").expect("a Locals scope").reference;
        Stop { engine, _events: events, frame_id, locals, _one: one }
    }

    fn eval(&self, expression: &str) -> Result<Variable, String> {
        match self.engine.request(Request::Evaluate { expression: expression.into(), frame_id: Some(self.frame_id), context: EvalContext::Watch }) {
            Ok(Reply::Evaluate(v)) => Ok(v),
            Ok(other) => panic!("unexpected reply {other:?}"),
            Err(e) => Err(e.to_string()),
        }
    }

    /// Every row of the tree, with the path of names it was listed under.
    fn tree(&self) -> Vec<(String, Variable)> {
        let mut out = Vec::new();
        let mut queue = VecDeque::from([(String::new(), self.locals, 0usize)]);
        while let Some((path, reference, depth)) = queue.pop_front() {
            for row in variables(&self.engine, reference).into_iter().take(WIDTH) {
                let here = if path.is_empty() { row.name.clone() } else { format!("{path} / {}", row.name) };
                if row.reference != 0 && !row.lazy && depth + 1 < DEPTH {
                    queue.push_back((here.clone(), row.reference, depth + 1));
                }
                out.push((here, row));
            }
        }
        out
    }

    /// The sweep: every `evaluate_name` read back. Returns the rows that had one.
    fn sweep(&self) -> Vec<(String, Variable)> {
        let rows = self.tree();
        let mut wrong = Vec::new();
        for (path, row) in &rows {
            let Some(expression) = &row.evaluate_name else { continue };
            if row.lazy || row.value.starts_with("<unavailable") || row.value.starts_with("<error") || row.value.starts_with("<not evaluated") {
                continue;
            }
            match self.eval(expression) {
                Ok(v) if v.value == row.value && v.type_name == row.type_name => {}
                Ok(v) => wrong.push(format!("{path}: '{expression}' reads {} {{{}}}, the row shows {} {{{}}}", v.value, v.type_name, row.value, row.type_name)),
                Err(e) => wrong.push(format!("{path}: '{expression}' is refused: {e}")),
            }
        }
        assert!(wrong.is_empty(), "{} of the rows' evaluateNames do not read back:\n{}", wrong.len(), wrong.join("\n"));
        rows.into_iter().filter(|(_, r)| r.evaluate_name.is_some()).collect()
    }
}

/// The row at `path` has `expected` for its evaluateName (`None`: has none).
#[track_caller]
fn assert_named(tree: &[(String, Variable)], path: &str, expected: Option<&str>) {
    let row = tree.iter().find(|(p, _)| p == path).unwrap_or_else(|| panic!("no row {path} in {:?}", tree.iter().map(|(p, _)| p).collect::<Vec<_>>()));
    assert_eq!(row.1.evaluate_name.as_deref(), expected, "{path}");
}

/// The rows that must have none: a synthetic node is no value, and a proxy's rows are
/// members of an object the program does not hold.
#[track_caller]
fn assert_synthetic_rows_have_none(tree: &[(String, Variable)]) {
    for (path, row) in tree {
        let last = path.rsplit(" / ").next().unwrap();
        let synthetic = matches!(last, "Raw View" | "Static members" | "Proxy View") || last.ends_with(')') && last.contains(" (");
        if synthetic {
            assert_eq!(row.evaluate_name, None, "{path} has no C# expression");
        }
    }
}

/// Every stop's tree, swept; the trees kept for the assertions below. A `[DebuggerTypeProxy]`
/// is made under `always` only, so Members is swept in both modes.
fn swept(project: &str, marker: &str, mode: &str) -> Vec<(String, Variable)> {
    let stop = Stop::at(project, marker, mode);
    let had = stop.sweep();
    let tree = stop.tree();
    assert!(!had.is_empty(), "{project} at {marker}: no row has an evaluateName");
    assert_synthetic_rows_have_none(&tree);
    eprintln!("{project} at {marker} ({mode}): {} rows, {} with an evaluateName, every one read back", tree.len(), had.len());
    tree
}

#[test]
fn members_rows_read_back_by_their_evaluate_names() {
    for mode in ["never", "always"] {
        let tree = swept("Members", "members", mode);
        dump(&tree);
        // A base's member, through the derived value; a static, through its type; a
        // `RootHidden` member's children, through the member they were lifted from.
        assert_named(&tree, "derived / BaseShown", Some("derived.BaseShown"));
        assert_named(&tree, "statics / Static members / ShownStatic", Some("Members.Statics.ShownStatic"));
        assert_named(&tree, "liftedObject / A", Some("liftedObject.Part.A"));
        assert_named(&tree, "liftedArray / [1]", Some("liftedArray.Items[1]"));
        if mode == "always" {
            // A proxy's rows are the proxy's members; the value's own are under Raw View.
            assert_named(&tree, "counted / Count", None);
            assert_named(&tree, "lazy / Value", None);
        }
    }
}

#[test]
fn collection_views_read_back_by_their_evaluate_names() {
    for marker in ["views", "wrapped5"] {
        let tree = swept("Views", marker, "never");
        dump(&tree);
        if marker == "views" {
            // An element by the route it was read: a list's backing array, a tree's nodes by
            // the properties their backing fields stand for.
            assert_named(&tree, "sortedSet / [0]", Some("sortedSet.root.Left.Item"));
        }
    }
}

#[test]
fn values_of_every_shape_read_back_by_their_evaluate_names() {
    for (project, marker) in [
        ("Shapes", "shapes"),
        ("Display", "display"),
        ("Basics", "probe"),
        ("Generics", "generics"),
        ("ported/VSCodeTestEvalArraysIndexers", "BREAK1"),
        ("ported/VSCodeTestVariables", "BREAK1"),
        ("ported/VSCodeTestEvaluate", "BREAK1"),
    ] {
        let tree = swept(project, marker, "never");
        dump(&tree);
        match project {
            "Basics" => assert_named(&tree, "numbers / [0]", Some("numbers[0]")),
            "ported/VSCodeTestEvalArraysIndexers" => assert_named(&tree, "twoDimInt / ints2dim / [0, 1]", Some("twoDimInt.ints2dim[0, 1]")),
            _ => {}
        }
    }
}

/// The tree with its names, for a reader of the test's output (`--nocapture`).
fn dump(tree: &[(String, Variable)]) {
    if std::env::var_os("HEXDBG_DUMP_NAMES").is_some() {
        for (path, row) in tree {
            eprintln!("  {path} = {} {{{}}} -> {:?}", row.value, row.type_name, row.evaluate_name);
        }
    }
}

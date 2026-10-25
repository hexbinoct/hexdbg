//! The walked collection views (2026-10-24, `engine/src/walked.rs`): `LinkedList<T>`, the
//! trees, the concurrent and immutable collections and the two array windows, read field by
//! field with nothing run in the program, checked element by element against
//! `difftest/corpus/NodeViews`, whose locals are built so that a naive reading is
//! plausibly wrong (a moved head, removals, a descending comparer, a second queue segment,
//! a hash collision, a segment that starts past slot 0). Also: the views page the DAP way
//! (`start`/`count`), a `setVariable` follows the walk's own path, a `TreeSubSet` and a
//! `PriorityQueue` are not views, and the views are the same under `never`.

mod common;

use std::sync::mpsc::Receiver;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use common::{built, marker_line, repo_root, wait_stopped};
use engine::{DebugEvent, Engine, Error, EvalContext, FuncEvalOverrides, LaunchConfig, LineBreakpoint, Reply, Request, Variable};

/// One debuggee at a time (`gates.rs`, 2026-09-25).
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

struct Stop {
    engine: Engine,
    _events: Receiver<DebugEvent>,
    frame_id: u32,
    _one: MutexGuard<'static, ()>,
}

impl Stop {
    fn at(mode: &str) -> Stop {
        let one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let dll = built("NodeViews");
        let source = repo_root().join("difftest/corpus/NodeViews/Program.cs");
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
        let line = marker_line(&source, "nodeviews");
        engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![LineBreakpoint { line, ..Default::default() }] }).unwrap();
        engine.request(Request::ConfigurationDone).unwrap();
        let (_, thread_id) = wait_stopped(&events, Duration::from_secs(60));
        let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
        Stop { engine, _events: events, frame_id: frames[0].id, _one: one }
    }

    fn eval(&self, expression: &str) -> Result<Variable, Error> {
        match self.engine.request(Request::Evaluate { expression: expression.into(), frame_id: Some(self.frame_id), context: EvalContext::Watch }) {
            Ok(Reply::Evaluate(v)) => Ok(v),
            Ok(other) => panic!("unexpected reply {other:?}"),
            Err(e) => Err(e),
        }
    }

    fn page(&self, reference: u32, start: usize, count: Option<usize>) -> Vec<Variable> {
        assert_ne!(reference, 0, "nothing to expand");
        match self.engine.request(Request::Variables { reference, start, count }).unwrap() {
            Reply::Variables(v) => v,
            other => panic!("unexpected reply {other:?}"),
        }
    }

    /// A local's view: its summary, its indexed count, and its children as (name, value)
    /// with the trailing `Raw View` checked and dropped.
    fn view(&self, local: &str) -> (String, Option<u32>, Vec<(String, String)>) {
        let v = self.eval(local).unwrap();
        let rows = self.page(v.reference, 0, None);
        let (last, elements) = rows.split_last().expect("a view has at least its Raw View");
        assert_eq!(last.name, "Raw View", "{local}: {rows:?}");
        assert_eq!(v.named, Some(1), "{local}: a view's one named child is Raw View");
        (v.value, v.indexed, elements.iter().map(|r| (r.name.clone(), r.value.clone())).collect())
    }

    fn set(&self, reference: u32, name: &str, value: &str) {
        match self.engine.request(Request::SetVariable { reference, name: name.into(), value: value.into() }) {
            Ok(Reply::Evaluate(v)) => assert_eq!(v.value, value, "{name} read back"),
            other => panic!("set {name}: {other:?}"),
        }
    }
}

impl Drop for Stop {
    fn drop(&mut self) {
        let _ = self.engine.request(Request::Disconnect { terminate: true });
    }
}

fn indexed(values: &[&str]) -> Vec<(String, String)> {
    values.iter().enumerate().map(|(i, v)| (format!("[{i}]"), v.to_string())).collect()
}

fn keyed(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs.iter().map(|(k, v)| (format!("[\"{k}\"]"), v.to_string())).collect()
}

fn values(rows: &[Variable]) -> Vec<&str> {
    rows.iter().map(|r| r.value.as_str()).collect()
}

/// The linked list, the trees and the sorted dictionary, element by element: a moved head
/// and an unlinked middle node; an in-order walk with two removals; the comparer's order,
/// not a sort; a dictionary of `KeyValuePair`s named by key; a struct element by its own
/// display.
#[test]
fn linked_lists_and_trees_read_in_their_own_order() {
    let s = Stop::at("onRequest");
    assert_eq!(s.view("linked"), ("Count = 3".into(), Some(3), indexed(&["0", "1", "3"])));
    assert_eq!(s.view("linkedWords"), ("Count = 2".into(), Some(2), indexed(&["\"alpha\"", "\"beta\""])));
    assert_eq!(s.view("emptyLinked"), ("Count = 0".into(), Some(0), vec![]));
    assert_eq!(s.view("points"), ("Count = 2".into(), Some(2), indexed(&["(1, 2)", "(3, 4)"])));
    assert_eq!(s.view("sortedSet"), ("Count = 7".into(), Some(7), indexed(&["1", "2", "4", "5", "6", "8", "9"])));
    assert_eq!(s.view("descending"), ("Count = 3".into(), Some(3), indexed(&["9", "6", "2"])));
    assert_eq!(s.view("sortedDict"), ("Count = 3".into(), Some(3), keyed(&[("a", "1"), ("b", "2"), ("d", "4")])));
    // The count is the view's, so `Count` needs no func-eval.
    assert_eq!(s.eval("linked.Count").unwrap().value, "3");
    assert_eq!(s.eval("sortedDict.Count").unwrap().value, "3");
}

/// The concurrent collections: a queue across two segments read from the first one's
/// head; a stack from its top, counted by the walk; a dictionary bucket by bucket.
#[test]
fn concurrent_collections_read_without_their_locks() {
    let s = Stop::at("onRequest");
    let expected: Vec<String> = (5..40).map(|i| i.to_string()).collect();
    let expected: Vec<&str> = expected.iter().map(String::as_str).collect();
    assert_eq!(s.view("queue"), ("Count = 35".into(), Some(35), indexed(&expected)));
    assert_eq!(s.view("stack"), ("Count = 3".into(), Some(3), indexed(&["3", "2", "1"])));
    let (summary, n, mut rows) = s.view("concurrent");
    rows.sort();
    assert_eq!((summary.as_str(), n, rows), ("Count = 2", Some(2), keyed(&[("a", "1"), ("c", "3")])));
}

/// The immutable collections and the array windows: `Length =`, the summary
/// `ImmutableArray<T>`'s own display gives; a default one, which has no view; an AVL list
/// with a removal; a hash trie whose colliding pair follows its bucket's first; a segment
/// from slot 2, and the default segment.
#[test]
fn immutable_collections_and_array_windows() {
    let s = Stop::at("onRequest");
    assert_eq!(s.view("immArray"), ("Length = 3".into(), Some(3), indexed(&["10", "20", "30"])));
    let default = s.eval("defaultArray").unwrap();
    assert_eq!((default.value.as_str(), default.indexed), ("Uninitialized", None));
    assert_eq!(s.view("immList"), ("Count = 9".into(), Some(9), indexed(&["0", "1", "2", "3", "5", "6", "7", "8", "9"])));
    assert_eq!(s.view("immDict"), ("Count = 3".into(), Some(3), keyed(&[("x", "1"), ("xx", "3"), ("y", "2")])));
    assert_eq!(s.view("segment"), ("Count = 3".into(), Some(3), indexed(&["2", "3", "4"])));
    assert_eq!(s.view("defaultSegment"), ("Count = 0".into(), Some(0), vec![]));
    // `ImmutableArray<T>.Count` is an explicit interface member, so `immArray.Count` is not
    // C# and the view's count must not answer it.
    assert!(s.eval("immArray.Count").map(|v| v.value).unwrap_or_default() != "3");
}

/// Paging: a window of a thousand-element list, tree and AVL list, by `start`/`count`, and
/// a queue window across its two segments.
#[test]
fn walked_views_page() {
    let s = Stop::at("onRequest");
    for local in ["bigLinked", "bigSorted", "bigImmList"] {
        let v = s.eval(local).unwrap();
        assert_eq!((v.value.as_str(), v.indexed), ("Count = 1000", Some(1000)), "{local}");
        let rows = s.page(v.reference, 500, Some(3));
        // Every window ends with Raw View, as every view expansion does.
        assert_eq!(values(&rows[..3]), vec!["500", "501", "502"], "{local}");
        assert_eq!(rows[3].name, "Raw View");
        assert_eq!(rows[0].name, "[500]");
        // The last window is cut at the count, and Raw View still comes last.
        let rows = s.page(v.reference, 998, Some(5));
        assert_eq!(values(&rows[..2]), vec!["998", "999"], "{local}");
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[2].name, "Raw View");
    }
    let q = s.eval("queue").unwrap();
    assert_eq!(values(&s.page(q.reference, 25, Some(4))[..4]), vec!["30", "31", "32", "33"]);
}

/// A `setVariable` on a walked view's child writes the element the read showed, through the
/// walk's own path (`Source::Walk` for a list's 900 hops), and the view reads it back.
#[test]
fn a_write_to_a_walked_child_follows_its_path() {
    let s = Stop::at("onRequest");
    let cases: [(&str, &str, &str); 7] = [
        ("linked", "[2]", "42"),
        ("bigLinked", "[900]", "-900"),
        ("sortedDict", "[\"b\"]", "20"),
        ("queue", "[30]", "350"),
        ("concurrent", "[\"a\"]", "10"),
        ("immDict", "[\"xx\"]", "30"),
        ("immList", "[4]", "55"),
    ];
    for (local, name, value) in cases {
        let v = s.eval(local).unwrap();
        s.set(v.reference, name, value);
        let again = s.eval(local).unwrap();
        let rows = s.page(again.reference, 0, None);
        let row = rows.iter().find(|r| r.name == name).unwrap_or_else(|| panic!("{local}: no {name}"));
        assert_eq!(row.value, value, "{local}{name}");
    }
    // Nothing else moved: the neighbours of the written elements read as before.
    let linked = s.eval("linked").unwrap();
    assert_eq!(values(&s.page(linked.reference, 0, Some(3))[..3]), vec!["0", "1", "42"]);
    let big = s.eval("bigLinked").unwrap();
    assert_eq!(values(&s.page(big.reference, 899, Some(3))[..3]), vec!["899", "-900", "901"]);
}

/// Not views: `GetViewBetween`'s `TreeSubSet` shares the whole set's tree, so walking it
/// would list every element of the set; a `PriorityQueue`'s array is a heap. Both are
/// shown as before. And `never`: the same views, since nothing is run for them.
#[test]
fn a_subset_and_a_heap_are_not_views_and_never_shows_the_same_views() {
    {
        let s = Stop::at("onRequest");
        let between = s.eval("between").unwrap();
        assert_eq!(between.indexed, None, "{between:?}");
        let pq = s.eval("pq").unwrap();
        assert_eq!(pq.indexed, None, "{pq:?}");
        let rows = s.page(pq.reference, 0, None);
        assert!(rows.iter().any(|r| r.name == "_nodes"), "{rows:?}");
    }
    let s = Stop::at("never");
    let expected: Vec<String> = (5..40).map(|i| i.to_string()).collect();
    let expected: Vec<&str> = expected.iter().map(String::as_str).collect();
    assert_eq!(s.view("queue"), ("Count = 35".into(), Some(35), indexed(&expected)));
    assert_eq!(s.view("immArray"), ("Length = 3".into(), Some(3), indexed(&["10", "20", "30"])));
    assert_eq!(s.view("immDict"), ("Count = 3".into(), Some(3), keyed(&[("x", "1"), ("xx", "3"), ("y", "2")])));
    assert_eq!(s.view("linked"), ("Count = 3".into(), Some(3), indexed(&["0", "1", "3"])));
}

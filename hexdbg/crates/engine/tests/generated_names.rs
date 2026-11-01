//! The compiler's own fields are hidden from an expansion (decided by the user 2026-10-31,
//! "as netcoredbg does"; `browsable::is_generated_name`), measured on corpus `Generated` at
//! `expanded`.
//!
//! Every expected list below was read off netcoredbg 3.2.0-1092 on the same stop (a throwaway
//! difftest scenario at depth 3, 2026-10-31) and is what it shows, with two differences that
//! are not this rule's and are left as they are: hexdbg lists a record's `EqualityContract`
//! after its fields where netcoredbg lists it first, and answers it `<unavailable>` (a
//! `System.Type` is not rendered). What changed is the iterator, which listed `<>1__state`,
//! `<>2__current`, `<>l__initialThreadId`, `<>3__limit`, `<>4__this` and `<i>5__1` beside
//! `limit`; the closure's display class, which listed `CS$<>8__locals1` beside `offset`; the
//! lambda cache `<>c`, whose `Static members` (`<>9`, `<>9__0_0`) made it expandable; and a
//! struct copy, which listed a primary constructor's `<factor>P`.
//!
//! What stays: an auto-property's backing field as its property (`Value`, a record's `X`),
//! an anonymous type's properties (its `<Name>i__Field` fields were already hidden by the
//! compiler's `[DebuggerBrowsable(Never)]`), a fixed buffer (the field is `Data`; only its
//! type's name is the compiler's), and every getter that reads a hidden field.

mod common;

use std::sync::mpsc::Receiver;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use common::{built, marker_line, repo_root, var, variables, wait_stopped};
use engine::{DebugEvent, Engine, EvalContext, FuncEvalOverrides, LaunchConfig, LineBreakpoint, Reply, Request, Variable};

/// One debuggee at a time (`gates.rs`, 2026-09-25).
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

struct Stop {
    engine: Engine,
    _events: Receiver<DebugEvent>,
    frame_id: u32,
    locals: Vec<Variable>,
    _one: MutexGuard<'static, ()>,
}

impl Stop {
    fn at(mode: &str) -> Stop {
        let one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let dll = built("Generated");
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
        let source = repo_root().join("difftest/corpus/Generated/Program.cs");
        let breakpoint = LineBreakpoint { line: marker_line(&source, "expanded"), ..Default::default() };
        engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![breakpoint] }).unwrap();
        engine.request(Request::ConfigurationDone).unwrap();
        let (_, thread_id) = wait_stopped(&events, Duration::from_secs(60));
        let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
        let Reply::Scopes(scopes) = engine.request(Request::Scopes { frame_id: frames[0].id }).unwrap() else { panic!() };
        let locals = variables(&engine, scopes[0].reference);
        Stop { engine, _events: events, frame_id: frames[0].id, locals, _one: one }
    }

    /// A row's children, through the one row a lazily offered value expands to.
    fn children(&self, row: &Variable) -> Vec<Variable> {
        assert_ne!(row.reference, 0, "{} is not expandable: {row:?}", row.name);
        let mut children = variables(&self.engine, row.reference);
        if row.lazy {
            assert_eq!(children.len(), 1, "{} offered lazily expands to its value: {children:?}", row.name);
            let value = children.remove(0);
            children = variables(&self.engine, value.reference);
        }
        children
    }

    fn local(&self, name: &str) -> &Variable {
        var(&self.locals, name)
    }

    fn eval(&self, expression: &str) -> Variable {
        match self.engine.request(Request::Evaluate { expression: expression.into(), frame_id: Some(self.frame_id), context: EvalContext::Watch }) {
            Ok(Reply::Evaluate(v)) => v,
            other => panic!("{expression}: {other:?}"),
        }
    }
}

impl Drop for Stop {
    fn drop(&mut self) {
        let _ = self.engine.request(Request::Disconnect { terminate: true });
    }
}

fn names(rows: &[Variable]) -> Vec<&str> {
    rows.iter().map(|v| v.name.as_str()).collect()
}

/// The expansion and its `namedVariables` hint agree: the count is the walk's, not the
/// metadata's.
fn assert_listed(stop: &Stop, row: &Variable, expected: &[&str]) {
    let children = stop.children(row);
    assert_eq!(names(&children), expected, "{}'s children", row.name);
    if !row.lazy {
        assert_eq!(row.named, Some(expected.len() as u32), "{}'s namedVariables", row.name);
    }
}

#[test]
fn an_iterator_shows_its_parameter_and_current_not_its_state() {
    let stop = Stop::at("never");
    let iterator = stop.local("iterator");
    assert_listed(&stop, iterator, &["limit", "System.Collections.Generic.IEnumerator<System.Int32>.Current", "System.Collections.IEnumerator.Current"]);
    let children = stop.children(iterator);
    assert_eq!(var(&children, "limit").value, "3");
    // `Current` reads `<>2__current`: a hidden field is still the getter's to read.
    assert_eq!(var(&children, "System.Collections.Generic.IEnumerator<System.Int32>.Current").value, "6");
    assert_eq!(stop.eval("iterator.Current").value, "6");
}

#[test]
fn a_closure_shows_its_own_scopes_captures_and_the_lambda_cache_nothing() {
    let stop = Stop::at("never");
    let closure = stop.children(stop.local("closure"));
    // `offset`, not `CS$<>8__locals1` (the outer scope's `step` and the captured `this`).
    assert_listed(&stop, var(&closure, "_target"), &["offset"]);
    // `<>c` holds only `<>9` and `<>9__0_0`: nothing to show, so not expandable.
    let stateless = stop.children(stop.local("stateless"));
    let target = var(&stateless, "_target");
    assert_eq!((target.reference, target.named), (0, None), "the lambda cache is not expandable: {target:?}");
}

#[test]
fn what_the_compiler_names_for_the_user_is_still_shown() {
    let stop = Stop::at("never");
    assert_listed(&stop, stop.local("owner"), &["Bias", "Scale"]);
    assert_listed(&stop, stop.local("anonymous"), &["Name", "Count"]);
    assert_listed(&stop, stop.local("auto"), &["Value", "Static members"]);
    let statics = stop.children(stop.local("auto"));
    assert_listed(&stop, var(&statics, "Static members"), &["Shared"]);
    assert_listed(&stop, stop.local("seeded"), &["Doubled"]);
    assert_listed(&stop, stop.local("buffer"), &["Data", "First"]);
    let buffer = stop.children(stop.local("buffer"));
    assert_listed(&stop, var(&buffer, "Data"), &["FixedElementField"]);
    // Getters over hidden fields: `<Name>i__Field`, `<seed>P`.
    assert_eq!(stop.eval("anonymous.Name").value, "\"pair\"");
    assert_eq!(stop.eval("seeded.Doubled").value, "8");
}

#[test]
fn a_record_keeps_its_positional_properties() {
    let stop = Stop::at("onRequest");
    let point = stop.children(stop.local("point"));
    assert_eq!(names(&point), ["X", "Y", "EqualityContract"]);
}

/// A struct a getter made is a copy the evaluation holds, with an expansion of its own: its
/// primary constructor's `<factor>P` is hidden there as on a live struct.
#[test]
fn a_struct_copy_hides_the_compilers_fields_too() {
    let stop = Stop::at("never");
    let scale = stop.eval("owner.Scale");
    assert_listed(&stop, &scale, &["Twice"]);
    assert_eq!(var(&stop.children(&scale), "Twice").value, "10");
}

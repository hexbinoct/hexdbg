//! The preference settings the engine reads (`settings::Preferences`, 2026-11-01), each on
//! its non-default side: the compiler's own fields shown, the call budget, a struct copy not
//! boxed, a mutable set's elements refused. Each test fails if its setting is ignored; the
//! defaults (the recorded answers) are what the rest of the suite already holds the engine to
//! (`generated_names.rs`, `funceval_rendering.rs`, `funceval_copies.rs`,
//! `funceval_dispatch.rs`, `walked_views.rs`), and two of them are checked again here beside
//! their other side where the test would otherwise prove only a refusal.

mod common;

use std::sync::mpsc::Receiver;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use common::{built, marker_line, repo_root, var, variables, wait_stopped};
use engine::{DebugEvent, Engine, Error, EvalContext, FuncEvalOverrides, LaunchConfig, LineBreakpoint, Preferences, Reply, Request, Variable};

/// One debuggee at a time (`gates.rs`, 2026-09-25).
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

struct Stop {
    engine: Engine,
    _events: Receiver<DebugEvent>,
    frame_id: u32,
    _one: MutexGuard<'static, ()>,
}

impl Stop {
    /// Stopped at `marker` of `project` under `mode`, with `preferences` sent before the
    /// launch as the protocol layer sends them.
    fn at(project: &str, marker: &str, mode: &str, preferences: Preferences) -> Stop {
        let one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let dll = built(project);
        let source = repo_root().join("difftest/corpus").join(project).join("Program.cs");
        let (engine, events) = Engine::start().expect("engine (needs dbgshim)");
        engine.request(Request::Preferences(preferences)).unwrap();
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
        let line = marker_line(&source, marker);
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

    fn value(&self, expression: &str) -> Variable {
        self.eval(expression).unwrap_or_else(|e| panic!("{expression}: {e}"))
    }

    fn expand(&self, row: &Variable) -> Vec<Variable> {
        assert_ne!(row.reference, 0, "{} is not expandable: {row:?}", row.name);
        variables(&self.engine, row.reference)
    }

    fn set(&self, reference: u32, name: &str, value: &str) -> Result<Reply, Error> {
        self.engine.request(Request::SetVariable { reference, name: name.into(), value: value.into() })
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

/// `showCompilerGeneratedMembers: true`: corpus `Generated`'s iterator lists its state
/// machine's own fields under their raw names beside `limit` and the two `Current`s, and its
/// `namedVariables` counts them; a closure's display class lists its link to the outer
/// scope; the lambda cache `<>c` is expandable again (its statics); a struct copy lists its
/// primary constructor's `<factor>P`. What the compiler hides itself with
/// `[DebuggerBrowsable(Never)]` (an anonymous type's `<Name>i__Field`, a class's `<seed>P`)
/// stays hidden, and an auto-property's backing field is still its property.
#[test]
fn the_compilers_own_fields_are_shown_when_asked() {
    let s = Stop::at("Generated", "expanded", "never", Preferences { show_compiler_generated_members: true, ..Default::default() });
    let iterator = s.value("iterator");
    let rows = s.expand(&iterator);
    for generated in ["<>1__state", "<>2__current", "<>l__initialThreadId", "<>3__limit", "<>4__this", "<i>5__1"] {
        assert!(names(&rows).contains(&generated), "{generated} in {:?}", names(&rows));
    }
    assert!(names(&rows).contains(&"limit") && names(&rows).contains(&"System.Collections.IEnumerator.Current"), "{:?}", names(&rows));
    assert_eq!(iterator.named, Some(rows.len() as u32), "namedVariables counts what the walk lists");
    assert_eq!(var(&rows, "<>2__current").value, "6");
    assert_eq!(var(&rows, "<i>5__1").value, "1");

    let closure = s.expand(&s.value("closure"));
    let target = s.expand(var(&closure, "_target"));
    assert_eq!(names(&target), ["offset", "CS$<>8__locals1"]);
    let stateless = s.expand(&s.value("stateless"));
    assert_ne!(var(&stateless, "_target").reference, 0, "the lambda cache has its statics to show");

    assert_eq!(names(&s.expand(&s.value("anonymous"))), ["Name", "Count"]);
    assert_eq!(names(&s.expand(&s.value("seeded"))), ["Doubled"]);
    assert_eq!(names(&s.expand(&s.value("auto"))), ["Value", "Static members"]);
    let scale = s.value("owner.Scale");
    assert_eq!(names(&s.expand(&scale)), ["<factor>P", "Twice"]);
}

/// `funcEvalCallBudget`: `FuncEval.Rendering.Sample.Many` holds 70 values that each need a
/// call. With 80 every one is made; with 10, ten are and the rest are offered by name
/// (the default 64 is `funceval_rendering::past_the_call_budget_every_row_is_still_offered_by_name`).
#[test]
fn the_call_budget_is_the_settings() {
    let made = |rows: &[Variable]| rows.iter().take_while(|r| !r.lazy).count();
    let s = Stop::at("FuncEval", "funceval", "always", Preferences { call_budget: 80, ..Default::default() });
    let rows = s.expand(&s.value("FuncEval.Rendering.Sample.Many"));
    assert_eq!((rows.len(), made(&rows)), (70, 70), "{:?}", rows.iter().find(|r| r.lazy));
    assert_eq!(rows[69].value, "{locked 69}");
    drop(s);
    let s = Stop::at("FuncEval", "funceval", "always", Preferences { call_budget: 10, ..Default::default() });
    let rows = s.expand(&s.value("FuncEval.Rendering.Sample.Many"));
    assert_eq!((rows.len(), made(&rows)), (70, 10));
    assert!(rows[10..].iter().all(|r| r.lazy && r.value.contains("'FuncEval.Locked.ToString'")), "{:?}", rows[10]);
    assert_eq!(variables(&s.engine, rows[69].reference)[0].value, "{locked 69}", "an offer's expansion has a budget of its own");
}

/// `funcEvalBoxStructCopies: false`: under `always`, a copy of a struct the evaluation holds
/// is not boxed in the program to be a call's receiver (`Money.Locked` takes a lock the
/// interpreter will not take alone, so it is made in the program), and a struct the program
/// holds in place is not boxed where an object is taken (`ValueType.GetHashCode`); both
/// answer under the default. What the interpreter answers alone with the copy
/// (`Copies.Total` of two, `Doubled`) needs no box and still answers.
#[test]
fn a_struct_copy_is_not_boxed_when_turned_off() {
    const LOCKED: &str = "Copies.Prices[\"tea\"].Locked";
    const HASH: &str = "FuncEval.Dispatch.Keys[0].GetHashCode()";
    let s = Stop::at("FuncEval", "funceval", "always", Preferences::default());
    assert_eq!(s.value(LOCKED).value, "103");
    assert_eq!(s.value(HASH).value, s.value("FuncEval.Dispatch.BoxedHash").value);
    drop(s);
    let s = Stop::at("FuncEval", "funceval", "always", Preferences { box_struct_copies: false, ..Default::default() });
    // Refused by name: the escalation that would have made the call says why it cannot.
    let locked = s.eval(LOCKED).map(|v| v.value).unwrap_err().to_string();
    assert!(locked.contains("its receiver is a copy of a struct the evaluation holds, not a value in the program, and boxing it there is turned off (funcEvalBoxStructCopies)"), "{locked}");
    let hash = s.eval(HASH).map(|v| v.value).unwrap_err().to_string();
    assert!(hash.contains("passed where an object is taken, and boxing a copy of it in the program is turned off (funcEvalBoxStructCopies)"), "{hash}");
    assert_eq!(s.value("Copies.Total(Copies.Prices[\"tea\"], Copies.Prices[\"cake\"])").value, "8");
    assert_eq!(s.value("Copies.Prices[\"tea\"].Doubled").value, "6");
}

/// `enableSetElementWrites: false`: an element of a `SortedSet<T>` (corpus `NodeViews`) or a
/// `HashSet<T>` (`Views`) is refused through its view, in the immutable sets' words, and
/// reads back unchanged; under the default the same write goes through.
#[test]
fn a_mutable_sets_elements_are_refused_when_turned_off() {
    let s = Stop::at("NodeViews", "nodeviews", "onRequest", Preferences::default());
    let set = s.value("sortedSet");
    assert!(s.set(set.reference, "[0]", "0").is_ok(), "the default writes");
    drop(s);
    let s = Stop::at("NodeViews", "nodeviews", "onRequest", Preferences { set_element_writes: false, ..Default::default() });
    let set = s.value("sortedSet");
    let refused = s.set(set.reference, "[0]", "0").unwrap_err().to_string();
    assert_eq!(refused, "'[0]' is an element of a set, which is filed by its value and cannot be set in place");
    assert_eq!(s.expand(&set)[0].value, "1");
    drop(s);
    let s = Stop::at("Views", "views", "onRequest", Preferences { set_element_writes: false, ..Default::default() });
    let set = s.value("set");
    let refused = s.set(set.reference, "[0]", "\"q\"").unwrap_err().to_string();
    assert!(refused.contains("is an element of a set"), "{refused}");
}

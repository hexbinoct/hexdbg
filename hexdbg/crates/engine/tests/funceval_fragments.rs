//! `[DebuggerDisplay]` fragments with arguments or operators (`EVALUATOR.md` section 8
//! question 10, "Built 2026-10-24 ... display fragments"). A fragment that is not a member
//! path -- an index, an operator, a call with arguments -- is a C# expression evaluated with
//! the value as `this`, under step 4's rules: interpreted first; under `never` nothing runs
//! and the display falls back as before; under `onRequest` a fragment that needs a call
//! offers the row by name, and its expansion makes it; under `always` the call is made in
//! the listing's replay. A fragment that throws takes its place as `<error: ...>`.
//!
//! On `corpus/FuncEval`'s `Fragments` (appended for this), at the `funceval` stop.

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
    events: Receiver<DebugEvent>,
    frame_id: u32,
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
        Stop { engine, events, frame_id: frames[0].id, _one: one }
    }

    fn eval(&self, expression: &str, context: EvalContext) -> Result<Variable, Error> {
        match self.engine.request(Request::Evaluate { expression: expression.into(), frame_id: Some(self.frame_id), context }) {
            Ok(Reply::Evaluate(v)) => Ok(v),
            Ok(other) => panic!("unexpected reply {other:?}"),
            Err(e) => Err(e),
        }
    }

    fn value(&self, expression: &str, context: EvalContext) -> Variable {
        self.eval(expression, context).unwrap_or_else(|e| panic!("{expression}: {e}"))
    }

    fn expand(&self, reference: u32) -> Vec<Variable> {
        assert_ne!(reference, 0, "nothing to expand");
        match self.engine.request(Request::Variables { reference, start: 0, count: None }).unwrap() {
            Reply::Variables(v) => v,
            other => panic!("unexpected reply {other:?}"),
        }
    }
}

impl Drop for Stop {
    fn drop(&mut self) {
        let _ = self.engine.request(Request::Disconnect { terminate: true });
        let _ = &self.events;
    }
}

fn row<'a>(rows: &'a [Variable], name: &str) -> &'a Variable {
    rows.iter().find(|v| v.name == name).unwrap_or_else(|| panic!("no row {name}: {:?}", rows.iter().map(|v| (&v.name, &v.value)).collect::<Vec<_>>()))
}

/// The listing of `Fragments.Sample`, a watch: an implicit read, so under `onRequest` what
/// needs a call is offered.
fn sample(s: &Stop) -> Vec<Variable> {
    let sample = s.value("FuncEval.Fragments.Sample", EvalContext::Watch);
    s.expand(sample.reference)
}

fn bumped(s: &Stop) -> String {
    s.value("FuncEval.Fragments.Sample.Bumping.Count", EvalContext::Watch).value
}

/// What the interpreter answers alone, in both modes that run presentation code: an index
/// into an array and into a `List<T>` (by an expression, `this.` spelt and not), operators
/// over a field and over a property with a body (`Count` is `this.Count`), a conditional, a
/// call with an argument, a struct's own fields; and a fragment that throws, in its place.
const INTERPRETED: [(&str, &str); 6] = [
    ("Indexed", "first 4, last 6, b"),
    ("Operators", "7 false less"),
    ("Argued", "picked second"),
    ("Throwing", "ok <error: 'Divide(0)' is not evaluated: the call threw System.DivideByZeroException> 5"),
    ("Pair", "7"),
    // `local` is `Main`'s, not in the type's scope: refused, and the display falls back.
    ("Scoped", "{FuncEval.Scoped}"),
];

/// `always`: every fragment is evaluated, and the calls the interpretation cannot make are
/// made in the listing's replay -- `Add(3)` behind its lock, and `Bump(2)`, which writes to
/// the program (decided 2026-10-20: made under `always`), leaving the program as the call
/// leaves it. The same presentation as an evaluation's result.
#[test]
fn always_evaluates_each_fragment_making_the_calls_it_needs() {
    let s = Stop::at("FuncEval", "funceval", "always");
    let rows = sample(&s);
    for (name, value) in INTERPRETED {
        assert_eq!((row(&rows, name).value.as_str(), row(&rows, name).lazy), (value, false), "{name}");
    }
    assert_eq!((row(&rows, "Locked").value.as_str(), row(&rows, "Locked").lazy), ("sum 10", false));
    assert_eq!(row(&rows, "Bumping").value, "bumped 2");
    assert_eq!(bumped(&s), "2", "the write the call made");
    assert_eq!(s.value("FuncEval.Fragments.Sample.Locked", EvalContext::Hover).value, "sum 10");
}

/// `never` is the engine before this, word for word: every display with such a fragment falls
/// back to `{Ns.Type}` and nothing runs. `onRequest` interprets what it can and offers by name
/// the rows whose fragment needs a call -- the one that writes saying so, and writing nothing
/// until its expansion, which makes it.
#[test]
fn never_falls_back_and_on_request_offers_what_needs_a_call() {
    let s = Stop::at("FuncEval", "funceval", "never");
    let rows = sample(&s);
    for (name, ty) in [
        ("Indexed", "Indexed"),
        ("Operators", "Operators"),
        ("Argued", "Argued"),
        ("Locked", "LockedArgument"),
        ("Throwing", "Throwing"),
        ("Bumping", "Bumping"),
        ("Pair", "Pair"),
        ("Scoped", "Scoped"),
    ] {
        assert_eq!((row(&rows, name).value.clone(), row(&rows, name).lazy), (format!("{{FuncEval.{ty}}}"), false), "{name}");
    }
    assert_eq!(bumped(&s), "0");
    drop(s);

    let s = Stop::at("FuncEval", "funceval", "onRequest");
    let rows = sample(&s);
    for (name, value) in INTERPRETED {
        assert_eq!((row(&rows, name).value.as_str(), row(&rows, name).lazy), (value, false), "{name}");
    }
    let locked = row(&rows, "Locked");
    assert!(locked.lazy, "{locked:?}");
    assert_eq!(locked.value, "<not evaluated: this needs a call to 'FuncEval.LockedArgument.Add' run in the program; expand to run it>");
    assert_eq!(locked.type_name, "FuncEval.LockedArgument");
    assert_eq!(s.expand(locked.reference)[0].value, "sum 10");
    let bumping = row(&rows, "Bumping");
    assert!(bumping.lazy, "{bumping:?}");
    assert_eq!(
        bumping.value,
        "<not evaluated: this needs a call to 'FuncEval.Bumping.Bump' (which writes to the program: a store to 'FuncEval.Bumping.Count') run in the program; expand to run it>"
    );
    assert_eq!(bumped(&s), "0", "an offer writes nothing");
    assert_eq!(s.expand(bumping.reference)[0].value, "bumped 2");
    assert_eq!(bumped(&s), "2", "the expansion made it");
}

/// A display path through a computed value (`{Full.Length}`) and a specifier after a space
/// (`{Full, nq}`): evaluated where code may run, the type under `never` (2026-10-24).
#[test]
fn a_display_path_through_a_computed_value() {
    for (mode, want) in [("always", "12 Ada Lovelace"), ("onRequest", "12 Ada Lovelace"), ("never", "{FuncEval.Named}")] {
        let s = Stop::at("FuncEval", "funceval", mode);
        assert_eq!(s.value("FuncEval.Paths.Sample", EvalContext::Watch).value, want, "{mode}");
    }
}

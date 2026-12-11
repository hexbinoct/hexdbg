//! Func-eval's second slice, step 4 (`EVALUATOR.md` section 8 question 10): rendering. A
//! value's presentation that needs code -- a `ToString()` override, a `[DebuggerDisplay]`
//! member with a body, a `[DebuggerTypeProxy]`, an exception's `Message` -- is interpreted
//! first; a call is made in the program only where that refuses, and only as the setting
//! says: `never` renders as before, `onRequest` offers the value by name (its expansion makes
//! the call), `always` makes it. A call proved to write is refused by name in both modes.
//!
//! On `corpus/FuncEval`'s `Rendering` (appended for this step), `corpus/Display`,
//! `corpus/Members` and the ported `VSCodeTestExceptionBreakpoint`.

mod common;

use std::sync::mpsc::Receiver;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use common::{built, marker_line, repo_root, wait_stopped};
use engine::{DebugEvent, Engine, Error, EvalContext, ExceptionFilter, FuncEvalOverrides, LaunchConfig, LineBreakpoint, Reply, Request, Variable};

/// One debuggee at a time (`gates.rs`, 2026-09-25).
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

struct Stop {
    engine: Engine,
    events: Receiver<DebugEvent>,
    thread_id: u32,
    frame_id: u32,
    _one: MutexGuard<'static, ()>,
}

impl Stop {
    fn launch(project: &str, mode: &str) -> (Engine, Receiver<DebugEvent>, MutexGuard<'static, ()>) {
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
        (engine, events, one)
    }

    fn at(project: &str, marker: &str, mode: &str) -> Stop {
        let (engine, events, one) = Stop::launch(project, mode);
        let source = repo_root().join("difftest/corpus").join(project).join("Program.cs");
        let breakpoint = LineBreakpoint { line: marker_line(&source, marker), ..Default::default() };
        engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![breakpoint] }).unwrap();
        Stop::configured(engine, events, one)
    }

    /// Stopped at the first exception thrown, under the `all` filter.
    fn at_first_exception(project: &str, mode: &str) -> Stop {
        let (engine, events, one) = Stop::launch(project, mode);
        engine.request(Request::SetExceptionBreakpoints(vec![ExceptionFilter { id: "all".into(), condition: None }])).unwrap();
        Stop::configured(engine, events, one)
    }

    fn configured(engine: Engine, events: Receiver<DebugEvent>, one: MutexGuard<'static, ()>) -> Stop {
        engine.request(Request::ConfigurationDone).unwrap();
        let (_, thread_id) = wait_stopped(&events, Duration::from_secs(60));
        let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
        Stop { engine, events, thread_id, frame_id: frames[0].id, _one: one }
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

    fn locals(&self) -> Vec<Variable> {
        let Reply::Scopes(scopes) = self.engine.request(Request::Scopes { frame_id: self.frame_id }).unwrap() else { panic!() };
        self.expand(scopes[0].reference)
    }

    fn exception_message(&self) -> (Option<String>, String) {
        match self.engine.request(Request::ExceptionInfo { thread_id: self.thread_id }).unwrap() {
            Reply::ExceptionInfo(info) => (info.details.message, info.description),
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

/// The writing `ToString` offered under `onRequest` (decided 2026-10-20): by name, saying it
/// writes.
const CACHING_OFFERED: &str = "<not evaluated: this needs a call to 'FuncEval.Caching.ToString' (which writes to the program: a store to 'FuncEval.Caching._text') run in the program; expand to run it>";

/// `always`: every presentation that needs code gets it -- a `ToString` the interpreter
/// answers alone, one behind a lock made whole in the program, a `[DebuggerDisplay]`
/// property behind a lock, a display method, a proxy constructed in the program (its public
/// members, then `Raw View`) -- and the `ToString` that writes is made too (decided
/// 2026-10-20), the program left as the call leaves it.
#[test]
fn always_renders_each_presentation_making_the_calls_it_needs() {
    let s = Stop::at("FuncEval", "funceval", "always");
    let sample = s.value("FuncEval.Rendering.Sample", EvalContext::Watch);
    let rows = s.expand(sample.reference);
    assert_eq!(row(&rows, "Plain").value, "{plain one}");
    assert_eq!(row(&rows, "Locked").value, "{locked 3}");
    assert_eq!(row(&rows, "Caching").value, "{cached}");
    assert_eq!(row(&rows, "Summed").value, "sum 42");
    assert_eq!(row(&rows, "Described").value, "described one");
    let proxied = row(&rows, "Proxied");
    assert_eq!((proxied.value.as_str(), proxied.named), ("{FuncEval.Proxied}", None));
    let view = s.expand(proxied.reference);
    assert_eq!(view.iter().map(|v| (v.name.as_str(), v.value.as_str())).collect::<Vec<_>>(), [("Doubled", "10"), ("Raw View", "")]);
    let raw = s.expand(row(&view, "Raw View").reference);
    assert_eq!(row(&raw, "Real").value, "5");
    // The same presentations as an evaluation's result.
    assert_eq!(s.value("FuncEval.Rendering.Sample.Locked", EvalContext::Hover).value, "{locked 3}");
    assert_eq!(s.value("FuncEval.Rendering.Sample.Caching._text", EvalContext::Watch).value, "\"cached\"", "the write the call made");
}

/// `onRequest`: an implicit listing interprets what it can (`Plain`, `Described`) and offers
/// by name what needs a call -- the `ToString` behind a lock, the display property behind a
/// lock, the proxy's construction as a `Proxy View` row beside the raw members -- and each
/// expansion makes it. The writing `ToString` is offered the same way, saying it writes, and
/// nothing is written until its expansion.
#[test]
fn on_request_offers_by_name_each_presentation_that_needs_a_call() {
    let s = Stop::at("FuncEval", "funceval", "onRequest");
    // The user's request runs the type initializer; the listing below, a watch of another
    // spelling (a trailing space), is implicit.
    s.value("FuncEval.Rendering.Sample", EvalContext::Repl);
    let sample = s.value("FuncEval.Rendering.Sample ", EvalContext::Watch);
    let rows = s.expand(sample.reference);
    assert_eq!(row(&rows, "Plain").value, "{plain one}");
    assert_eq!(row(&rows, "Described").value, "described one");
    let caching = row(&rows, "Caching");
    assert!(caching.lazy && caching.value == CACHING_OFFERED, "{caching:?}");
    assert_eq!(s.value("FuncEval.Rendering.Sample.Caching._text", EvalContext::Watch).value, "null", "an offer writes nothing");
    assert_eq!(s.expand(caching.reference)[0].value, "{cached}");
    assert_eq!(s.value("FuncEval.Rendering.Sample.Caching._text", EvalContext::Watch).value, "\"cached\"", "the expansion made it");
    let locked = row(&rows, "Locked");
    assert!(locked.lazy, "{locked:?}");
    assert_eq!(locked.value, "<not evaluated: this needs a call to 'FuncEval.Locked.ToString' run in the program; expand to run it>");
    assert_eq!(locked.type_name, "FuncEval.Locked");
    let summed = row(&rows, "Summed");
    assert!(summed.lazy && summed.value.contains("'FuncEval.Summed.get_Sum'"), "{summed:?}");
    assert_eq!(s.expand(locked.reference)[0].value, "{locked 3}");
    assert_eq!(s.expand(summed.reference)[0].value, "sum 42");
    // The proxy: the raw members as before, and the offer.
    let proxied = s.expand(row(&rows, "Proxied").reference);
    assert_eq!(row(&proxied, "Real").value, "5");
    let offer = row(&proxied, "Proxy View");
    assert!(offer.lazy && offer.value.contains("'FuncEval.Proxied.View..ctor'"), "{offer:?}");
    let made = s.expand(offer.reference);
    assert_eq!(made.len(), 1);
    assert_eq!(s.expand(made[0].reference).iter().map(|v| (v.name.as_str(), v.value.as_str())).collect::<Vec<_>>(), [("Doubled", "10")]);
}

/// The per-request call budget (64) over a listing of 70 values that each need one: the
/// first 64 are made, and the six past it are offered by name -- not shown with the wall
/// they stopped on, and not dropped. Each offer's expansion is a request with a budget of
/// its own.
#[test]
fn past_the_call_budget_every_row_is_still_offered_by_name() {
    let s = Stop::at("FuncEval", "funceval", "always");
    let many = s.value("FuncEval.Rendering.Sample.Many", EvalContext::Watch);
    let rows = s.expand(many.reference);
    assert_eq!(rows.len(), 70);
    for (i, r) in rows.iter().enumerate().take(64) {
        assert_eq!((r.value.clone(), r.lazy), (format!("{{locked {i}}}"), false), "[{i}]");
    }
    for r in &rows[64..] {
        assert!(r.lazy && r.value == "<not evaluated: this needs a call to 'FuncEval.Locked.ToString' run in the program; expand to run it>", "{r:?}");
    }
    assert_eq!(s.expand(rows[69].reference)[0].value, "{locked 69}");
}

/// `never` is the engine before step 4, word for word: a `[DebuggerDisplay]` member with a
/// body abandons the display, a proxy is not constructed (no `Proxy View`, the count
/// promised), and nothing else changes. `onRequest` interprets the display's members
/// (`corpus/Display`'s `{Sum}` answers with no call, `{Describe()}` is offered for the call
/// its interpolation needs) and offers the proxy it would have to construct; `always`
/// constructs it.
#[test]
fn never_renders_as_before_and_the_other_modes_interpret_first() {
    let s = Stop::at("Display", "display", "never");
    let locals = s.locals();
    assert_eq!(row(&locals, "computed").value, "{Display.Summed}");
    assert_eq!(row(&locals, "called").value, "{Display.Called}");
    drop(s);
    let s = Stop::at("Display", "display", "onRequest");
    let locals = s.locals();
    assert_eq!(row(&locals, "computed").value, "42");
    // `$"called {Value}"` reaches the interpolation handler's walls: a call is offered, and
    // made on expansion. A string fragment without `,nq` is quoted (`display.rs`). **Which
    // call the offer names moved 2026-11-13**: it was `Display.Called.Describe`, the nearest
    // frame that could be made when the handler stopped at the address of the literal
    // `"called "` (a string the evaluation holds). That address is a pointer the interpreter
    // represents now, so the interpretation runs on into `int`'s formatting and stops at
    // the first call it cannot answer -- a JIT placeholder that takes no arguments, which
    // is offered itself, as the innermost call always is. On x64 that was `Lzcnt.IsSupported`
    // (`BitOperations.Log2`, under `FormattingHelpers.CountDigits`) until 2026-12-11, when the
    // `Isa.IsSupported` family began to be answered `false` for the runtime's own code
    // (`EVALUATOR.md`, the `IsHardwareAccelerated` entry): the scalar branch runs on to the
    // next call, `RuntimeHelpers.IsReferenceOrContainsReferences`. Pinned on x64 only; the
    // expansion's answer is the check that matters on every architecture.
    let called = row(&locals, "called");
    assert!(called.lazy && called.value.starts_with("<not evaluated: this needs a call to '") && called.value.ends_with("' run in the program; expand to run it>"), "{}", called.value);
    #[cfg(target_arch = "x86_64")]
    assert!(called.value.contains("'System.Runtime.CompilerServices.RuntimeHelpers.IsReferenceOrContainsReferences'"), "{}", called.value);
    assert_eq!(s.expand(called.reference)[0].value, "\"called 5\"");
    drop(s);

    let s = Stop::at("Members", "members", "never");
    let counted = row(&s.locals(), "counted").clone();
    assert_eq!(counted.named, Some(1));
    assert_eq!(s.expand(counted.reference).iter().map(|v| v.name.as_str()).collect::<Vec<_>>(), ["Raw"]);
    drop(s);
    let s = Stop::at("Members", "members", "onRequest");
    let counted = row(&s.locals(), "counted").clone();
    let rows = s.expand(counted.reference);
    assert_eq!(rows.iter().map(|v| (v.name.as_str(), v.lazy)).collect::<Vec<_>>(), [("Raw", false), ("Proxy View", true)]);
    drop(s);
    let s = Stop::at("Members", "members", "always");
    let counted = row(&s.locals(), "counted").clone();
    let rows = s.expand(counted.reference);
    assert_eq!(rows.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(), ["Count", "First", "Raw View"]);
    // A proxy whose constructor throws: the raw members, and why there is no view.
    let angry = row(&s.locals(), "angry").clone();
    let rows = s.expand(angry.reference);
    let why = row(&rows, "Proxy View");
    assert!(why.value.contains("threw System.InvalidOperationException"), "{why:?}");
}

/// A property row whose getter throws is answered as a throw (`EVALUATOR.md` section 8
/// question 4, 2026-10-26), as Visual Studio answers one: the row's full expression and the
/// exception's type (Roslyn's `ResultProvider`, `Resources.ExceptionThrown`), typed, marked a
/// failed evaluation, and opening to the exception where the program holds one. Until then the
/// row read `<unavailable: the getter threw ...>`. Per mode, on `corpus/Members`'s `Raising` (under `raised.Getters`):
/// a getter the interpreter runs to its end (`Refused` constructs and throws, `Quotient`
/// divides by zero) is the throw in every mode; nothing ran in the program, so under `never`
/// and an implicit listing under `onRequest` there is no exception object, and under `always`
/// -- where a call into the program is allowed -- the exception is made in the program (the
/// user's decision (g) of 2026-10-31) and the row opens to it; one that needs a call made in
/// the program (`Loaded`, a P/Invoke whose library does not exist) is refused under `never`,
/// offered under `onRequest` until the offer is taken, and under `always` is the program's
/// `DllNotFoundException`, to be opened. Every row's `type` is Visual Studio's `declared
/// {thrown}`, the property's `int` and then the exception (the user's decision (b)), and an
/// opened throw's `namedVariables` counts its rows (decision (f)).
#[test]
fn a_property_row_whose_getter_throws_is_answered_as_a_throw() {
    let interpreted = |s: &Stop, rows: &[Variable], mode: &str| {
        for (name, exception, message) in [
            ("Refused", "System.InvalidOperationException", "\"getter refused\""),
            ("Quotient", "System.DivideByZeroException", "\"Attempted to divide by zero.\""),
        ] {
            let r = row(rows, name);
            assert_eq!(r.value, format!("'raised.Getters.{name}' threw an exception of type '{exception}'"), "{mode}: {r:?}");
            let ty = format!("int {{{exception}}}");
            assert_eq!((r.type_name.as_str(), r.thrown.as_deref(), r.lazy), (ty.as_str(), Some(exception), false), "{mode}: {r:?}");
            if mode != "always" {
                assert_eq!((r.reference, r.named), (0, None), "{mode}: nothing is made for an implicit read: {r:?}");
                continue;
            }
            let opened = s.expand(r.reference);
            let made = opened.iter().find(|v| v.name == "_message").unwrap_or_else(|| panic!("{mode}: no _message under {r:?}: {opened:?}"));
            assert_eq!(made.value, message, "{mode}: the made exception carries the interpretation's message: {opened:?}");
            assert_eq!(r.named, Some(opened.len() as u32), "{mode}: {r:?}");
        }
        // The field rows beside them are untouched.
        assert_eq!(row(rows, "Kept").value, "60", "{mode}");
    };
    let opens_to_the_exception = |s: &Stop, r: &Variable| {
        assert_ne!(r.reference, 0, "the program's exception is offered: {r:?}");
        let message = s.expand(r.reference).into_iter().find(|v| v.name == "_message").unwrap_or_else(|| panic!("no _message under {r:?}"));
        assert!(message.value.contains("hexdbg-no-such-library"), "{message:?}");
    };

    let s = Stop::at("Members", "members", "never");
    let raised = row(&s.locals(), "raised").clone();
    let getters = row(&s.expand(raised.reference), "Getters").clone();
    let rows = s.expand(getters.reference);
    interpreted(&s, &rows, "never");
    let loaded = row(&rows, "Loaded");
    assert!(loaded.value.starts_with("<unavailable: ") && loaded.thrown.is_none(), "never makes no call, so there is no throw to show: {loaded:?}");
    drop(s);

    let s = Stop::at("Members", "members", "onRequest");
    let raised = row(&s.locals(), "raised").clone();
    let getters = row(&s.expand(raised.reference), "Getters").clone();
    let rows = s.expand(getters.reference);
    interpreted(&s, &rows, "onRequest");
    let loaded = row(&rows, "Loaded");
    assert!(loaded.lazy && loaded.thrown.is_none(), "a getter a call away is an offer until it is taken: {loaded:?}");
    let taken = s.expand(loaded.reference);
    assert_eq!(taken.len(), 1, "{taken:?}");
    assert_eq!(taken[0].value, "'raised.Getters.Loaded' threw an exception of type 'System.DllNotFoundException'", "{taken:?}");
    assert_eq!(taken[0].thrown.as_deref(), Some("System.DllNotFoundException"), "{taken:?}");
    opens_to_the_exception(&s, &taken[0]);
    drop(s);

    let s = Stop::at("Members", "members", "always");
    let raised = row(&s.locals(), "raised").clone();
    let getters = row(&s.expand(raised.reference), "Getters").clone();
    let rows = s.expand(getters.reference);
    interpreted(&s, &rows, "always");
    let loaded = row(&rows, "Loaded");
    assert_eq!(loaded.value, "'raised.Getters.Loaded' threw an exception of type 'System.DllNotFoundException'", "{loaded:?}");
    assert_eq!((loaded.type_name.as_str(), loaded.thrown.as_deref(), loaded.lazy), ("int {System.DllNotFoundException}", Some("System.DllNotFoundException"), false), "{loaded:?}");
    opens_to_the_exception(&s, loaded);
}

/// `exceptionInfo`'s message is the `Message` property where the setting lets it be read: a
/// `new Exception()` stores no `_message`, and the getter's own default needs `SR`'s resource
/// lookup, which takes a lock -- so only `always` answers it (the call made), as sharpdbg
/// does; `onRequest`, an implicit read, keeps the stored field, and so does `never`.
#[test]
fn an_exception_message_is_its_message_property_under_always() {
    for (mode, expected) in [("never", None), ("onRequest", None), ("always", Some("Exception of type 'System.Exception' was thrown."))] {
        let s = Stop::at_first_exception("ported/VSCodeTestExceptionBreakpoint", mode);
        let (message, description) = s.exception_message();
        assert_eq!(message.as_deref(), expected, "{mode}");
        match expected {
            Some(m) => assert!(description.ends_with(&format!(": '{m}'")), "{mode}: {description}"),
            None => assert!(description.ends_with("in VSCodeTestExceptionBreakpoint.dll"), "{mode}: {description}"),
        }
    }
}

/// `exceptionInfo`'s `details.stackTrace` is the `StackTrace` property where the setting lets
/// `exceptionInfo` make a call (`always`): the getter builds it with a
/// `System.Diagnostics.StackTrace`, whose frames come from the runtime. Under `onRequest` and
/// `never` it is the runtime's record of the same frames, read without a call
/// (`render::exception_call_stack`, 2026-10-25; until then absent) -- never the stop's frames.
/// Either way it names the throw's method, file and line.
#[test]
fn an_exception_stack_trace_is_its_stack_trace_property_under_always() {
    for mode in ["never", "onRequest", "always"] {
        let s = Stop::at_first_exception("ported/VSCodeTestExceptionBreakpoint", mode);
        let Reply::ExceptionInfo(info) = s.engine.request(Request::ExceptionInfo { thread_id: s.thread_id }).unwrap() else { panic!() };
        let trace = info.details.stack_trace.unwrap_or_else(|| panic!("{mode}: a stack trace"));
        assert!(trace.trim_start().starts_with("at VSCodeTestExceptionBreakpoint."), "{mode}: {trace}");
        assert!(trace.contains("Program.cs:line "), "{mode}: with file and line: {trace}");
    }
}

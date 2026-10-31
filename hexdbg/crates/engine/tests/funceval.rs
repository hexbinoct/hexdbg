//! The func-eval setting, live (`EVALUATOR.md` section 8 question 3, decided 2026-10-19):
//! a static whose type initializer has not run, in each of the three modes, and what can go
//! wrong while the debugger runs an initializer -- one that throws, one that never ends,
//! one with a breakpoint inside it. `corpus/FuncEval` prints from every initializer, so
//! whether the debugger ran one is read from the program's own output, not inferred.

mod common;

use std::sync::mpsc::Receiver;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use common::{built, marker_line, repo_root};
use engine::{DebugEvent, Engine, Error, EvalContext, FuncEvalMode, FuncEvalOverrides, LaunchConfig, LineBreakpoint, Reply, Request, SettingSource, StopReason, Variable};

/// One debuggee at a time: several ICorDebug instances in one test process crash it
/// (`gates.rs`, 2026-09-25, not re-derived here).
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// One debuggee of `corpus/FuncEval`, stopped at `funceval`.
struct Session {
    engine: Engine,
    events: Receiver<DebugEvent>,
    output: String,
    frame_id: u32,
    breakpoints: Vec<u32>,
    /// Last, so it is released after the engine has gone.
    _one: MutexGuard<'static, ()>,
}

impl Session {
    fn start(mode: &str, timeout_ms: Option<u64>, extra_markers: &[&str]) -> Session {
        let one = serial();
        let dll = built("FuncEval");
        let source = repo_root().join("difftest/corpus/FuncEval/Program.cs");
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
                func_eval: FuncEvalOverrides { mode: Some(mode.into()), timeout_ms },
            }))
            .expect("launch");
        let mut lines = vec![LineBreakpoint { line: marker_line(&source, "funceval"), ..Default::default() }];
        for marker in extra_markers {
            lines.push(LineBreakpoint { line: marker_line(&source, marker), ..Default::default() });
        }
        let Reply::Breakpoints(statuses) = engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: lines }).unwrap() else { panic!() };
        assert!(statuses.iter().all(|s| s.verified), "{statuses:?}");
        engine.request(Request::ConfigurationDone).unwrap();
        let mut session = Session { engine, events, output: String::new(), frame_id: 0, breakpoints: statuses.iter().map(|s| s.id).collect(), _one: one };
        let (reason, thread_id) = session.wait_stopped(Duration::from_secs(60));
        assert_eq!(reason, StopReason::Breakpoint(vec![session.breakpoints[0]]));
        let Reply::StackTrace { frames, .. } = session.engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
        session.frame_id = frames[0].id;
        session
    }

    fn wait_stopped(&mut self, timeout: Duration) -> (StopReason, u32) {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.checked_duration_since(Instant::now()).expect("timed out waiting for a stop");
            match self.events.recv_timeout(left).expect("engine event") {
                DebugEvent::Stopped { reason, thread_id } => return (reason, thread_id),
                DebugEvent::Exited { code } => panic!("program exited with {code} before stopping; output:\n{}", self.output),
                DebugEvent::Output(chunk) => self.output.push_str(&chunk.text),
                _ => {}
            }
        }
    }

    /// Collect the program's output for `window`; the debuggee's writes reach the engine
    /// through a pipe and a thread, so "did not print" needs a moment to mean anything.
    fn drain(&mut self, window: Duration) {
        let deadline = Instant::now() + window;
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match self.events.recv_timeout(left) {
                Ok(DebugEvent::Output(chunk)) => self.output.push_str(&chunk.text),
                Ok(DebugEvent::Stopped { reason, .. }) => panic!("unexpected stop {reason:?}; output:\n{}", self.output),
                Ok(_) => {}
                Err(_) => break,
            }
        }
    }

    /// Wait until the program has printed `text`.
    fn printed(&mut self, text: &str, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while !self.output.contains(text) {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else { return false };
            match self.events.recv_timeout(left) {
                Ok(DebugEvent::Output(chunk)) => self.output.push_str(&chunk.text),
                Ok(DebugEvent::Stopped { reason, .. }) => panic!("unexpected stop {reason:?}; output:\n{}", self.output),
                Ok(_) => {}
                Err(_) => return false,
            }
        }
        true
    }

    fn eval(&self, expression: &str, context: EvalContext) -> Result<Variable, Error> {
        match self.engine.request(Request::Evaluate { expression: expression.into(), frame_id: Some(self.frame_id), context }) {
            Ok(Reply::Evaluate(v)) => Ok(v),
            Ok(other) => panic!("unexpected reply {other:?}"),
            Err(e) => Err(e),
        }
    }

    fn answer(&self, expression: &str, context: EvalContext) -> String {
        match self.eval(expression, context) {
            Ok(v) => {
                assert!(!v.lazy, "{expression} was offered, not answered: {}", v.value);
                v.value
            }
            Err(e) => panic!("{expression}: {e}"),
        }
    }

    fn variables(&self, reference: u32) -> Vec<Variable> {
        match self.engine.request(Request::Variables { reference, start: 0, count: None }).unwrap() {
            Reply::Variables(v) => v,
            other => panic!("unexpected reply {other:?}"),
        }
    }

    /// Run to the end: no further stop, the program's own last line printed.
    fn finish(mut self) -> String {
        self.engine.request(Request::Continue).unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let left = deadline.checked_duration_since(Instant::now()).expect("timed out waiting for exit");
            match self.events.recv_timeout(left).expect("engine event") {
                DebugEvent::Output(chunk) => self.output.push_str(&chunk.text),
                DebugEvent::Stopped { reason, .. } => panic!("unexpected stop {reason:?}; output:\n{}", self.output),
                DebugEvent::Terminated => break,
                _ => {}
            }
        }
        std::mem::take(&mut self.output)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.engine.request(Request::Disconnect { terminate: true });
    }
}

/// `never`: the engine before the setting existed. The read is refused with its HRESULT,
/// in every context, the Debug Console included, and the initializer does not run.
#[test]
fn never_refuses_and_runs_nothing() {
    let mut s = Session::start("never", None, &[]);
    let Reply::FuncEvalSettings(settings) = s.engine.request(Request::FuncEvalSettings).unwrap() else { panic!() };
    assert_eq!((settings.mode, settings.mode_from), (FuncEvalMode::Never, SettingSource::Launch));
    for context in [EvalContext::Watch, EvalContext::Repl, EvalContext::Hover] {
        let err = s.eval("Probe.Answer", context).unwrap_err().to_string();
        assert!(err.starts_with("'Probe.Answer' is not evaluated: reading the static 'FuncEval.Probe.Answer' failed: the runtime answered "), "{err}");
        assert!(err.contains("Phase 3") || err.contains("will not run a type initializer"), "the pre-setting wording: {err}");
    }
    s.drain(Duration::from_millis(300));
    assert!(!s.output.contains("Probe initializer ran"), "{}", s.output);
    // The program runs it itself later, once.
    let out = s.finish();
    assert_eq!(out.matches("Probe initializer ran").count(), 1, "{out}");
    assert!(out.contains("after probe=42"), "{out}");
}

/// `onRequest`, the default: an implicit read offers the value as a lazy node and runs
/// nothing; expanding the node is the request and runs the initializer once; a Debug
/// Console evaluation is a request too.
#[test]
fn on_request_offers_a_lazy_node_and_runs_it_when_asked() {
    let mut s = Session::start("onRequest", None, &[]);

    let offered = s.eval("Probe.Answer", EvalContext::Watch).expect("an offer, not a refusal");
    assert!(offered.lazy, "{offered:?}");
    assert_ne!(offered.reference, 0);
    assert_eq!(offered.value, "<not evaluated: this may need the type initializer of 'FuncEval.Probe' to run first; expand to run it>");
    // A hover is implicit too; so is a watch with no context at all.
    assert!(s.eval("Probe.Answer", EvalContext::Hover).unwrap().lazy);
    assert!(s.eval("Probe.Answer + 1", EvalContext::Unspecified).unwrap().lazy);
    s.drain(Duration::from_millis(300));
    assert!(!s.output.contains("Probe initializer ran"), "an implicit read ran the initializer:\n{}", s.output);

    // The expansion: one child, the value.
    let expanded = s.variables(offered.reference);
    assert_eq!(expanded.len(), 1, "{expanded:?}");
    assert_eq!((expanded[0].name.as_str(), expanded[0].value.as_str(), expanded[0].lazy), ("Probe.Answer", "42", false));
    assert!(s.printed("Probe initializer ran", Duration::from_secs(5)), "{}", s.output);
    // From here on the type is initialised and the watch is an ordinary read.
    assert_eq!(s.answer("Probe.Answer", EvalContext::Watch), "42");
    assert_eq!(s.answer("Probe.Answer + 1", EvalContext::Watch), "43");

    // The Debug Console asks, so it runs: `Later` is loaded (Main names it) and not
    // initialised, so its storage is there and reads 0 -- the doubt, offered with what it
    // reads.
    let doubt = s.eval("Later.Value", EvalContext::Watch).unwrap();
    assert!(doubt.lazy && doubt.may_be_uninitialised, "{doubt:?}");
    eprintln!("[measured] Later.Value at the stop: {}", doubt.value);
    assert_eq!(s.answer("Later.Value", EvalContext::Repl), "7");
    assert!(s.printed("Later initializer ran", Duration::from_secs(5)), "{}", s.output);

    // An initializer that throws (2026-10-26): offered like any other, and the offer taken is
    // answered with what the program's own read raises, its `TypeInitializationException`,
    // as a throw that opens to it -- until then the refusal's sentence.
    let offered = s.eval("Throws.Value", EvalContext::Watch).unwrap();
    assert!(offered.lazy, "{offered:?}");
    let taken = s.variables(offered.reference);
    assert_eq!(taken.len(), 1, "{taken:?}");
    assert_eq!(taken[0].value, "'Throws.Value' threw an exception of type 'System.TypeInitializationException'", "{taken:?}");
    assert_eq!(taken[0].thrown.as_deref(), Some("System.TypeInitializationException"), "{taken:?}");
    let opened = s.variables(taken[0].reference);
    assert!(opened.iter().any(|v| v.name == "_innerException" && v.value.contains("InvalidOperationException")), "{opened:?}");

    let out = s.finish();
    assert_eq!(out.matches("Probe initializer ran").count(), 1, "the debugger's run, and no other:\n{out}");
    assert!(out.contains("after probe=42"), "{out}");
    assert!(out.contains("later=7"), "{out}");
    // The object allocated to force the initializer was never finalized.
    assert!(!out.contains("Probe finalizer ran"), "{out}");
    assert!(out.contains("[funceval] done"), "{out}");
}

/// `onRequest` in the Locals tree: a static row of an instance's type that needs its
/// initializer is a lazy row; expanding it runs it.
#[test]
fn on_request_offers_a_static_row_in_the_tree() {
    let mut s = Session::start("onRequest", None, &[]);
    let Reply::Scopes(scopes) = s.engine.request(Request::Scopes { frame_id: s.frame_id }).unwrap() else { panic!() };
    let locals = s.variables(scopes[0].reference);
    let holder = locals.iter().find(|v| v.name == "holder").expect("holder");
    let members = s.variables(holder.reference);
    // A row whose getter throws through that static's unrun default (2026-10-26): the throw
    // is the default's, not the program's, so it is offered as the value would be -- not
    // answered as a NullReferenceException.
    let length = members.iter().find(|v| v.name == "LabelLength").expect("LabelLength");
    assert!(length.lazy && length.thrown.is_none(), "{length:?}");
    let statics = members.iter().find(|v| v.name == "Static members").expect("Static members");
    let rows = s.variables(statics.reference);
    let label = rows.iter().find(|v| v.name == "Label").expect("Label");
    s.drain(Duration::from_millis(300));
    // Two readings are possible here and the platform picks: the storage is not there
    // (refused, a `Missing` offer) or it is there and reads null (the `may_be_uninitialised`
    // doubt). `onRequest` offers both, and runs nothing until asked.
    assert!(label.lazy, "{label:?}");
    assert!(
        label.value == "<not read: this static may need the type initializer of 'FuncEval.Holder' to run first; expand to run it>"
            || label.value == "<reads null, but the type initializer of 'FuncEval.Holder' may not have run yet; expand to run it>",
        "{label:?}"
    );
    eprintln!("[measured] Holder.Label at the stop: {}", label.value);
    assert!(!s.output.contains("Holder initializer ran"), "listing ran it:\n{}", s.output);
    let expanded = s.variables(label.reference);
    assert_eq!(expanded.len(), 1, "{expanded:?}");
    assert_eq!((expanded[0].name.as_str(), expanded[0].value.as_str(), expanded[0].lazy), ("Label", "\"holder\"", false));
    assert!(s.printed("Holder initializer ran", Duration::from_secs(5)), "{}", s.output);
    // The initializer run, the getter answers the program's value.
    let members = s.variables(holder.reference);
    let length = members.iter().find(|v| v.name == "LabelLength").expect("LabelLength");
    assert_eq!((length.value.as_str(), length.lazy), ("6", false), "{length:?}");
    // Listed again, the row is an ordinary read.
    let rows = s.variables(statics.reference);
    let label = rows.iter().find(|v| v.name == "Label").expect("Label");
    assert_eq!((label.value.as_str(), label.lazy), ("\"holder\"", false));
    s.finish();
}

/// `always`: what the oracles do. Every read that needs an initializer runs it, with no
/// node to expand; one that throws says what it threw.
#[test]
fn always_runs_the_initializer_and_reports_one_that_throws() {
    let mut s = Session::start("always", None, &[]);
    assert_eq!(s.answer("Probe.Answer", EvalContext::Watch), "42");
    assert!(s.printed("Probe initializer ran", Duration::from_secs(5)), "{}", s.output);
    assert_eq!(s.answer("Later.Value * 2", EvalContext::Hover), "14");

    // A throwing initializer is the program's `TypeInitializationException` (what `Throws.Value`
    // raises in the program, .NET 10, a scratch program 2026-10-26), answered as a throw since
    // 2026-10-26 (section 8 question 4; it was a refusal), the exception behind the answer.
    let tie = "System.TypeInitializationException";
    let threw = s.eval("Throws.Value", EvalContext::Watch).unwrap_or_else(|e| panic!("refused: {e}"));
    assert_eq!(threw.value, format!("'Throws.Value' threw an exception of type '{tie}'"), "{threw:?}");
    // Typed as Visual Studio types a throw, `int {System.TypeInitializationException}` (the
    // user's decision of 2026-10-31): `Throws.Value` is declared `int`.
    assert_eq!((threw.type_name.as_str(), threw.thrown.as_deref(), threw.lazy), (format!("int {{{tie}}}").as_str(), Some(tie), false), "{threw:?}");
    assert_eq!(threw.named, Some(s.variables(threw.reference).len() as u32), "namedVariables counts the exception's rows: {threw:?}");
    let opened = s.variables(threw.reference);
    let inner = opened.iter().find(|v| v.name == "_innerException").unwrap_or_else(|| panic!("{opened:?}"));
    assert!(inner.value.contains("InvalidOperationException"), "{inner:?}");
    // A type is run once, and its failure is the answer from then on: the storage it left
    // is not a value the program will ever see, and the program's read raises again.
    let again = s.eval("Throws.Value + 1", EvalContext::Repl).unwrap_or_else(|e| panic!("refused: {e}"));
    assert_eq!(again.value, format!("'Throws.Value + 1' threw an exception of type '{tie}'"), "{again:?}");
    assert_ne!(again.reference, 0, "the same exception, still held: {again:?}");
    s.drain(Duration::from_millis(200));

    // `IntPtr.Zero` is refused without a func-eval (`nc-evaluate`'s delegate `Target` rows):
    // Windows' reading of its HRESULT was storage the runtime never allocates. Measured here
    // (linux-x64, 2026-10-19): once the debugger has run `IntPtr`'s class initialization --
    // there is no `.cctor`, but the same eval allocates the statics -- it reads 0.
    assert_eq!(s.answer("IntPtr.Zero", EvalContext::Repl), "0");
    assert_eq!(s.answer("nint.Zero", EvalContext::Watch), "0");
    // The session is still whole: the stop's own values read as before.
    assert_eq!(s.answer("local", EvalContext::Watch), "1");
    assert_eq!(s.answer("holder.Field", EvalContext::Watch), "3");
    let out = s.finish();
    assert!(out.contains("after probe=42"), "{out}");
    assert!(!out.contains("Probe finalizer ran"), "{out}");
}

/// A breakpoint inside an initializer the debugger runs is skipped, as both oracles skip
/// it: the evaluation finishes, nothing stops, and the breakpoint does not fire later
/// because the initializer has already run.
#[test]
fn a_breakpoint_inside_the_initializer_is_skipped() {
    let s = Session::start("always", None, &["inside_initializer"]);
    assert_eq!(s.answer("Trapped.Value", EvalContext::Watch), "42");
    let out = s.finish();
    assert!(out.contains("trapped=42"), "{out}");
}

/// The timeout: an initializer that never finishes is aborted at `funcEvalTimeoutMs`, the
/// answer says so, and the session goes on -- another evaluation runs, the program runs to
/// its end.
#[test]
fn an_initializer_that_never_finishes_is_aborted_at_the_timeout() {
    let mut s = Session::start("always", Some(1000), &[]);
    let started = Instant::now();
    let err = s.eval("Slow.Value", EvalContext::Repl).unwrap_err().to_string();
    let took = started.elapsed();
    assert!(
        err.starts_with("'Slow.Value' is not evaluated: the type initializer of 'FuncEval.Slow' did not finish within 1000 ms (funcEvalTimeoutMs) and was aborted"),
        "{err}"
    );
    assert!(took >= Duration::from_millis(1000) && took < Duration::from_secs(10), "{took:?}");
    eprintln!("[measured] Slow aborted after {took:?}; a second read says: {:?}", s.eval("Slow.Value", EvalContext::Repl).map(|v| v.value));

    // A loop that never leaves managed code is aborted too.
    let started = Instant::now();
    let err = s.eval("Spin.Value", EvalContext::Repl).unwrap_err().to_string();
    assert!(err.contains("did not finish within 1000 ms (funcEvalTimeoutMs) and was aborted"), "{err}");
    eprintln!("[measured] Spin aborted after {:?}", started.elapsed());

    // Still whole.
    assert_eq!(s.answer("local", EvalContext::Watch), "1");
    assert_eq!(s.answer("Probe.Answer", EvalContext::Watch), "42");
    s.drain(Duration::from_millis(100));
    s.finish();
}

/// DAP `cancel`: an evaluation running under a cancelled ticket is aborted the way a
/// timed-out one is, long before its timeout, and says it was cancelled; a request sent
/// under a ticket cancelled before it starts is refused without running; the session goes on.
#[test]
fn a_cancelled_evaluation_is_aborted_before_its_timeout() {
    let mut s = Session::start("always", Some(20_000), &[]);
    s.engine.issue_as(7);
    let started = Instant::now();
    let err = std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(500));
            s.engine.cancel(7);
        });
        s.eval("Spin.Value", EvalContext::Repl).unwrap_err().to_string()
    });
    let took = started.elapsed();
    assert!(err.contains("was cancelled and aborted"), "{err}");
    assert!(took >= Duration::from_millis(500) && took < Duration::from_secs(10), "{took:?}");
    eprintln!("[measured] Spin cancelled after {took:?}");

    // Ticket 7 is still the cancelled one: a request under it is refused before it runs.
    let err = s.eval("local", EvalContext::Watch).unwrap_err().to_string();
    assert_eq!(err, engine::CANCELLED);
    // Another ticket runs.
    s.engine.issue_as(8);
    assert_eq!(s.answer("local", EvalContext::Watch), "1");
    assert_eq!(s.answer("Probe.Answer", EvalContext::Watch), "42");
    s.engine.issue_as(0);
    s.drain(Duration::from_millis(100));
    s.finish();
}

/// A bad mode is the launch's error, before anything starts.
#[test]
fn an_unknown_mode_fails_the_launch() {
    let _one = serial();
    let dll = built("FuncEval");
    let (engine, _events) = Engine::start().expect("engine (needs dbgshim)");
    let err = engine
        .request(Request::Launch(LaunchConfig {
            program: dll.clone(),
            args: vec![],
            cwd: Some(dll.parent().unwrap().to_path_buf()),
            env: vec![],
            stop_at_entry: false,
            just_my_code: true,
            step_filtering: true,
            func_eval: FuncEvalOverrides { mode: Some("sometimes".into()), timeout_ms: None },
        }))
        .unwrap_err()
        .to_string();
    assert_eq!(err, "unknown funcEval mode 'sometimes' in the launch configuration; expected 'never', 'onRequest' or 'always'");
    // Nothing was launched: the session is still idle and will take a good launch.
    let Reply::FuncEvalSettings(_) = engine.request(Request::FuncEvalSettings).unwrap() else { panic!() };
    assert!(matches!(engine.request(Request::Threads).unwrap(), Reply::Threads(t) if t.is_empty()));
}

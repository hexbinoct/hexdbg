//! What the `hexdbg-always/net10.0` difftest arm found (2026-10-19), each at the stop and
//! with the expression the harness found it on, in netcoredbg's own ported test programs
//! (`difftest/corpus/ported`): three engine bugs that `funcEval: always` exposed, and that
//! the oracles' answers pin.
//!
//! 1. `decimal.One` was never initialised: a struct-typed static arrives as a reference to
//!    its box, and the default test read the reference (`values::reads_as_default`).
//! 2. A string key whose hash has bit 31 set was not found: `conv.u8` sign-extended the
//!    `uint` hash in `HashHelpers.FastMod` (`cil::interp::convert`).
//! 3. `str[2 + 2]` passed the program's string as a copy of its text, and the indexer's
//!    hashing refused the copy (`binder::argument`).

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
    fn at(project: &str, marker: &str, mode: &str) -> Stop {
        let one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let dll = built(project);
        let source = repo_root().join("difftest/corpus").join(project).join("Program.cs");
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
        let line = marker_line(&source, marker);
        let Reply::Breakpoints(statuses) = engine
            .request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![LineBreakpoint { line, ..Default::default() }] })
            .unwrap()
        else {
            panic!()
        };
        assert!(statuses.iter().all(|s| s.verified), "{statuses:?}");
        engine.request(Request::ConfigurationDone).unwrap();
        let (_, thread_id) = wait_stopped(&events, Duration::from_secs(60));
        let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
        Stop { engine, _events: events, frame_id: frames[0].id, _one: one }
    }

    fn eval(&self, expression: &str, context: EvalContext) -> Result<Variable, Error> {
        match self.engine.request(Request::Evaluate { expression: expression.into(), frame_id: Some(self.frame_id), context }) {
            Ok(Reply::Evaluate(v)) => Ok(v),
            Ok(other) => panic!("unexpected reply {other:?}"),
            Err(e) => Err(e),
        }
    }

    fn answer(&self, expression: &str) -> String {
        match self.eval(expression, EvalContext::Watch) {
            Ok(v) => {
                assert!(!v.lazy, "{expression} was offered, not answered: {}", v.value);
                v.value
            }
            Err(e) => panic!("{expression}: {e}"),
        }
    }

    fn expand(&self, reference: u32) -> Vec<Variable> {
        match self.engine.request(Request::Variables { reference, start: 0, count: None }).unwrap() {
            Reply::Variables(v) => v,
            other => panic!("unexpected reply {other:?}"),
        }
    }
}

impl Drop for Stop {
    fn drop(&mut self) {
        let _ = self.engine.request(Request::Disconnect { terminate: true });
    }
}

/// Bug 1 under `always`: `d + 1` compiles to `decimal.op_Addition(d, decimal.One)`, and
/// `decimal.One` is a `static readonly` the `.cctor` of `System.Decimal` fills (C#'s
/// `const decimal` is not a metadata constant). Before the fix it read 0 and no initializer
/// ran: `mcTest3.Calc1(1.0M)` answered 1.0, both oracles 2.0.
#[test]
fn always_initialises_decimal_before_d_plus_one_reads_it() {
    let s = Stop::at("ported/VSCodeTestEvaluate", "BREAK11", "always");
    assert_eq!(s.answer("mcTest3.Calc1(1.0M)"), "2.0");
    assert_eq!(s.answer("decimal.One"), "1");
    assert_eq!(s.answer("decimal.MaxValue"), "79228162514264337593543950335");
}

/// Bug 1 under `onRequest`: a value computed from a static that read as its default in a
/// type whose initializer may not have run is never a silent answer. Where `System.Decimal`
/// is not initialised at this stop (this box, 2026-10-19) the watch is offered with what it
/// reads, and expanding the offer runs the initializer and answers; where the platform has
/// initialised it already, the answer is simply right. 1.0 is wrong either way.
#[test]
fn on_request_never_answers_d_plus_one_from_an_unrun_decimal() {
    let s = Stop::at("ported/VSCodeTestEvaluate", "BREAK11", "onRequest");
    let v = s.eval("mcTest3.Calc1(1.0M)", EvalContext::Watch).expect("an answer or an offer");
    eprintln!("[measured] mcTest3.Calc1(1.0M) in a watch: {:?} lazy={}", v.value, v.lazy);
    if v.lazy {
        assert_eq!(v.value, "<reads 1.0, but the type initializer of 'decimal' may not have run yet; expand to run it>");
        let expanded = s.expand(v.reference);
        assert_eq!(expanded.len(), 1, "{expanded:?}");
        assert_eq!((expanded[0].value.as_str(), expanded[0].lazy), ("2.0", false));
    }
    // After the expansion, or on a platform that had run it, the watch answers.
    assert_eq!(s.answer("mcTest3.Calc1(1.0M)"), "2.0");
}

/// Bug 2: the keys of `dictsi` and `IndexAsString.digits` are the program's own strings,
/// every one present. `conv.u8` sign-extended the `uint` hash in `HashHelpers.FastMod`, so
/// the keys whose non-randomized hash has bit 31 set ("two" 0x956f05bb, "five", "six") were
/// looked for outside the bucket array (`IndexOutOfRangeException`) or in the wrong bucket
/// (`KeyNotFoundException`), while "zero", "one", "three", "four" answered.
#[test]
fn a_present_string_key_is_found_whatever_its_hash() {
    let s = Stop::at("ported/VSCodeTestEvalArraysIndexers", "BREAK1", "always");
    for k in 0..5 {
        assert_eq!(s.answer(&format!("dictsi[str[{k}]]")), k.to_string(), "dictsi[str[{k}]]");
    }
    for k in 0..10 {
        assert_eq!(s.answer(&format!("indexAsString[2, str[{k}]]")), (2 * k).to_string(), "indexAsString[2, str[{k}]]");
    }
}

/// Bug 3: `str[2 + 2]` is the same read as `str[4]` -- the program's own `"four"` -- and
/// only the operator sends it through the binder rather than the chain walk. The binder
/// handed the indexer a copy of its text, refused as "a string this evaluation built".
#[test]
fn an_index_expression_passes_the_programs_own_string() {
    let s = Stop::at("ported/VSCodeTestEvalArraysIndexers", "BREAK1", "always");
    assert_eq!(s.answer("dictsi[str[2 + 2]]"), "4");
    assert_eq!(s.answer("dictsi[str[ 2+2 ]]"), "4");
    assert_eq!(s.answer("dictsi[str[1 + 1]]"), "2");
    // A `SortedList` compares with the culture's collation, a native call the interpreter
    // does not make: still refused, and now for that reason, the same as `slist[str[4]]`.
    let err = s.eval("slist[str[2 + 2]]", EvalContext::Watch).unwrap_err().to_string();
    assert!(!err.contains("a string this evaluation built"), "{err}");
    let direct = s.eval("slist[str[4]]", EvalContext::Watch).unwrap_err().to_string();
    assert_eq!(err.replace("slist[str[2 + 2]]", "X"), direct.replace("slist[str[4]]", "X"));
}

//! Value formatting a client asks for (2026-10-24, `format.rs`): DAP's `format.hex` on an
//! `evaluate` or a `variables`, and Visual Studio's watch specifiers `, h`, `, d` and `, nq`.
//! On `nc-variables`' own corpus (`VSCodeTestVariables`) at `BREAK1`; nothing here needs a
//! call, so `never`.

mod common;

use std::sync::mpsc::Receiver;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use common::{built, marker_line, repo_root, wait_stopped};
use engine::{DebugEvent, Engine, EvalContext, FuncEvalOverrides, LaunchConfig, LineBreakpoint, Reply, Request, Variable};

const PROJECT: &str = "ported/VSCodeTestVariables";

/// One debuggee at a time (`gates.rs`, 2026-09-25): two launched together can hang.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

struct Stop {
    engine: Engine,
    _events: Receiver<DebugEvent>,
    frame_id: u32,
    _one: MutexGuard<'static, ()>,
}

impl Stop {
    fn at() -> Stop {
        let one = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let dll = built(PROJECT);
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
                func_eval: FuncEvalOverrides { mode: Some("never".into()), timeout_ms: None },
            }))
            .expect("launch");
        let source = repo_root().join("difftest/corpus").join(PROJECT).join("Program.cs");
        let breakpoint = LineBreakpoint { line: marker_line(&source, "BREAK1"), ..Default::default() };
        engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![breakpoint] }).unwrap();
        engine.request(Request::ConfigurationDone).unwrap();
        let (_, thread_id) = wait_stopped(&events, Duration::from_secs(60));
        let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
        Stop { engine, _events: events, frame_id: frames[0].id, _one: one }
    }

    fn eval(&self, expression: &str, hex: bool) -> Variable {
        let inner = Request::Evaluate { expression: expression.into(), frame_id: Some(self.frame_id), context: EvalContext::Watch };
        let request = if hex { Request::Formatted { hex: true, request: Box::new(inner) } } else { inner };
        match self.engine.request(request) {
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

/// Visual Studio's specifiers: hex at the type's width in two's complement, a char as its
/// code point with the character, a computed value too; `nq` drops a string's quotes; the
/// answer is named as the user wrote it.
#[test]
fn a_watch_specifier_formats_its_answer() {
    let s = Stop::at();
    let v = s.eval("testInt, h", false);
    assert_eq!((v.name.as_str(), v.value.as_str(), v.type_name.as_str()), ("testInt, h", "0xfffffffb", "int"));
    assert_eq!(s.eval("testByte,h", false).value, "0x01");
    assert_eq!(s.eval("testChar, h", false).value, "0x314e 'ㅎ'");
    assert_eq!(s.eval("testInt + 1, h", false).value, "0xfffffffc");
    assert_eq!(s.eval("testString, nq", false).value, "some string that I'll test with");
    assert_eq!(s.eval("testFloat, h", false).value, s.eval("testFloat", false).value);
    assert_eq!(s.eval("testInt", false).value, "-5");
}

/// DAP's `format.hex`: every integral value of the answer in hex -- an evaluate, and a
/// scope's variables -- except an expression that asked for decimal (`, d`).
#[test]
fn a_hex_request_formats_every_integral_value() {
    let s = Stop::at();
    assert_eq!(s.eval("testInt", true).value, "0xfffffffb");
    assert_eq!(s.eval("testInt, d", true).value, "-5");
    assert_eq!(s.eval("testDouble", true).value, s.eval("testDouble", false).value);
    let Reply::Scopes(scopes) = s.engine.request(Request::Scopes { frame_id: s.frame_id }).unwrap() else { panic!() };
    let request = Request::Formatted { hex: true, request: Box::new(Request::Variables { reference: scopes[0].reference, start: 0, count: None }) };
    let Reply::Variables(vars) = s.engine.request(request).unwrap() else { panic!() };
    let value = |name: &str| vars.iter().find(|v| v.name == name).map(|v| v.value.clone()).unwrap_or_default();
    assert_eq!(value("testUShort"), "0x0004");
    assert_eq!(value("testLong"), "0xfffffffffffffff9");
    assert_eq!(value("testString"), "\"some string that I'll test with\"");
}

//! The `Isa.IsSupported` family asked by the runtime's own code is answered `false`, as
//! `IsHardwareAccelerated` is (`f49151a`): CoreLib then takes the branch it takes on a machine
//! without the instructions, which the interpreter can run. `BitOperations.PopCount` asks
//! `Popcnt.X64.IsSupported` on x64 and `AdvSimd.Arm64.IsSupported` on arm64; answered `true`
//! it reaches the intrinsic, which only a call made in the program can answer, so under
//! `funcEval: never` it was refused. Asked from the user's expression, `IsSupported` is the
//! program's answer as before.
//!
//! Needs `dotnet` and dbgshim; fails rather than skips without them.

mod common;

use std::time::Duration;

use common::{built, marker_line, repo_root, wait_stopped};
use engine::{Engine, EvalContext, FuncEvalOverrides, LaunchConfig, LineBreakpoint, Reply, Request, Variable};

fn stop(mode: &str) -> (Engine, std::sync::mpsc::Receiver<engine::DebugEvent>, u32) {
    let dll = built("Basics");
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
    let source = repo_root().join("difftest/corpus/Basics/Program.cs");
    let breakpoint = LineBreakpoint { line: marker_line(&source, "probe"), ..Default::default() };
    engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![breakpoint] }).unwrap();
    engine.request(Request::ConfigurationDone).unwrap();
    let (_, thread_id) = wait_stopped(&events, Duration::from_secs(60));
    let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
    (engine, events, frames[0].id)
}

fn eval(engine: &Engine, frame_id: u32, expression: &str) -> Result<(String, String), String> {
    match engine.request(Request::Evaluate { expression: expression.into(), frame_id: Some(frame_id), context: EvalContext::Repl }) {
        Ok(Reply::Evaluate(Variable { value, type_name, .. })) => Ok((value, type_name)),
        Ok(other) => panic!("unexpected reply {other:?}"),
        Err(e) => Err(e.to_string()),
    }
}

#[test]
fn corelib_asking_is_supported_takes_its_scalar_branch() {
    // Nothing may be made in the program: the answer is interpreted or nothing.
    let (engine, _events, frame) = stop("never");
    assert_eq!(eval(&engine, frame, "System.Numerics.BitOperations.PopCount(7UL)"), Ok(("3".into(), "int".into())));
    assert_eq!(eval(&engine, frame, "System.Numerics.BitOperations.PopCount(0xF0F0UL)"), Ok(("8".into(), "int".into())));
    let _ = engine.request(Request::Disconnect { terminate: true });
    drop(engine);
    // The user's own question is the program's answer, as before: a call under `onRequest`'s
    // repl, `true` on every machine this suite runs on (x64 with POPCNT, arm64 with AdvSimd).
    let (engine, _events, frame) = stop("onRequest");
    let asked = if cfg!(target_arch = "aarch64") { "System.Runtime.Intrinsics.Arm.AdvSimd.Arm64.IsSupported" } else { "System.Runtime.Intrinsics.X86.Popcnt.X64.IsSupported" };
    assert_eq!(eval(&engine, frame, asked), Ok(("true".into(), "bool".into())), "{asked}");
    let _ = engine.request(Request::Disconnect { terminate: true });
}

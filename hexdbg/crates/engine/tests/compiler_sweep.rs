//! hexdbg's side of `difftest/tools/compiler_sweep.py`: evaluates every line of
//! `$SWEEP_IN` at a stop in `corpus/Extensions` (under `$SWEEP_MODE`, `never` by default: most
//! of the sweep's expressions want no call; its `calls` set runs under `always`) and writes one line per expression to
//! `$SWEEP_OUT` -- `OK<TAB>type<TAB>value` or `ERR<TAB>message`. Ignored: the tool runs it,
//! with `--ignored`, after compiling the same expressions with the .NET SDK.

mod common;
use std::time::Duration;
use common::{built, marker_line, repo_root, wait_stopped};
use engine::{Engine, EvalContext, FuncEvalOverrides, LaunchConfig, LineBreakpoint, Reply, Request, Variable};
#[test]
#[ignore = "run by difftest/tools/compiler_sweep.py"]
fn evaluate_each_line() {
    let dll = built("Extensions");
    let (engine, events) = Engine::start().unwrap();
    engine.request(Request::Launch(LaunchConfig { program: dll.clone(), args: vec![], cwd: Some(dll.parent().unwrap().to_path_buf()), env: vec![], stop_at_entry: false, just_my_code: true, step_filtering: true, func_eval: FuncEvalOverrides { mode: Some(std::env::var("SWEEP_MODE").unwrap_or_else(|_| "never".into())), timeout_ms: None } })).unwrap();
    let source = repo_root().join("difftest/corpus/Extensions/Program.cs");
    engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![LineBreakpoint { line: marker_line(&source, "main"), ..Default::default() }] }).unwrap();
    engine.request(Request::ConfigurationDone).unwrap();
    let (_, thread_id) = wait_stopped(&events, Duration::from_secs(60));
    let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
    let input = std::fs::read_to_string(std::env::var("SWEEP_IN").expect("SWEEP_IN")).unwrap();
    let mut out = String::new();
    for e in input.lines() {
        let r = match engine.request(Request::Evaluate { expression: e.into(), frame_id: Some(frames[0].id), context: EvalContext::Repl }) { Ok(Reply::Evaluate(Variable { value, type_name, .. })) => format!("OK\t{type_name}\t{value}"), Ok(o) => format!("OTHER\t{o:?}"), Err(e) => format!("ERR\t{e}") };
        out.push_str(&r.replace('\n', " "));
        out.push('\n');
    }
    std::fs::write(std::env::var("SWEEP_OUT").expect("SWEEP_OUT"), out).unwrap();
    let _ = engine.request(Request::Disconnect { terminate: true });
}

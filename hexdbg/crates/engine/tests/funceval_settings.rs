//! The func-eval setting's precedence, end to end: the per-user settings file
//! (`$HEXDBG_SETTINGS` here) over the default, the launch configuration over the file, and a
//! bad file refused at launch. Its own test binary, because it sets a process-wide variable.
//! The precedence rules themselves are unit-tested in `src/settings.rs`; this proves the
//! engine reads the file a launch with no `funcEval` would.

mod common;

use std::path::Path;
use std::time::{Duration, Instant};

use common::{built, marker_line, repo_root};
use engine::{DebugEvent, Engine, EvalContext, FuncEvalMode, FuncEvalOverrides, LaunchConfig, LineBreakpoint, Reply, Request, SettingSource, StopReason};

/// Launch `corpus/FuncEval` to its stop with `overrides`, read `Probe.Answer` as a watch,
/// and report the session's setting with the answer (or refusal).
fn watch_probe(overrides: FuncEvalOverrides) -> Result<(engine::FuncEvalSettings, String), String> {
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
            func_eval: overrides,
        }))
        .map_err(|e| e.to_string())?;
    let line = marker_line(&source, "funceval");
    let Reply::Breakpoints(statuses) = engine.request(Request::SetBreakpoints { path: source.to_string_lossy().into_owned(), breakpoints: vec![LineBreakpoint { line, ..Default::default() }] }).unwrap() else { panic!() };
    engine.request(Request::ConfigurationDone).unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    let thread_id = loop {
        match events.recv_timeout(deadline.saturating_duration_since(Instant::now())).expect("a stop") {
            DebugEvent::Stopped { reason, thread_id } => {
                assert_eq!(reason, StopReason::Breakpoint(vec![statuses[0].id]));
                break thread_id;
            }
            DebugEvent::Exited { code } => panic!("exited with {code}"),
            _ => {}
        }
    };
    let Reply::FuncEvalSettings(settings) = engine.request(Request::FuncEvalSettings).unwrap() else { panic!() };
    let Reply::StackTrace { frames, .. } = engine.request(Request::StackTrace { thread_id, start: 0, levels: 1 }).unwrap() else { panic!() };
    let answer = match engine.request(Request::Evaluate { expression: "Probe.Answer".into(), frame_id: Some(frames[0].id), context: EvalContext::Watch }) {
        Ok(Reply::Evaluate(v)) if v.lazy => format!("lazy: {}", v.value),
        Ok(Reply::Evaluate(v)) => v.value,
        Ok(other) => panic!("{other:?}"),
        Err(e) => format!("refused: {e}"),
    };
    let _ = engine.request(Request::Disconnect { terminate: true });
    Ok((settings, answer))
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

#[test]
fn the_settings_file_applies_and_the_launch_configuration_overrides_it() {
    let dir = std::env::temp_dir().join(format!("hexdbg-funceval-settings-{}", std::process::id()));
    let file = dir.join("settings.json");
    std::env::set_var("HEXDBG_SETTINGS", &file);

    // No file: the default, onRequest, and a watch is offered.
    let (settings, answer) = watch_probe(FuncEvalOverrides::default()).unwrap();
    assert_eq!((settings.mode, settings.mode_from), (FuncEvalMode::OnRequest, SettingSource::Default));
    assert!(answer.starts_with("lazy: "), "{answer}");

    // The file says always: a launch that says nothing runs the initializer for a watch.
    write(&file, r#"{ "funcEval": "always", "funcEvalTimeoutMs": 4000 }"#);
    let Reply::FuncEvalSettings(before_launch) = Engine::start().unwrap().0.request(Request::FuncEvalSettings).unwrap() else { panic!() };
    assert_eq!((before_launch.mode, before_launch.mode_from.clone()), (FuncEvalMode::Always, SettingSource::File(file.clone())));
    let (settings, answer) = watch_probe(FuncEvalOverrides::default()).unwrap();
    assert_eq!((settings.mode, settings.mode_from), (FuncEvalMode::Always, SettingSource::File(file.clone())));
    assert_eq!((settings.timeout, settings.timeout_from), (Duration::from_millis(4000), SettingSource::File(file.clone())));
    assert_eq!(answer, "42");

    // The launch configuration says never: it wins, and the file's timeout stands.
    let (settings, answer) = watch_probe(FuncEvalOverrides { mode: Some("never".into()), timeout_ms: None }).unwrap();
    assert_eq!((settings.mode, settings.mode_from), (FuncEvalMode::Never, SettingSource::Launch));
    assert_eq!(settings.timeout_from, SettingSource::File(file.clone()));
    assert!(answer.starts_with("refused: 'Probe.Answer' is not evaluated: reading the static"), "{answer}");

    // A file with a mode this version does not know is the launch's error.
    write(&file, r#"{ "funcEval": "sometimes" }"#);
    let err = watch_probe(FuncEvalOverrides::default()).unwrap_err();
    assert!(err.starts_with(&format!("unknown funcEval mode 'sometimes' in the settings file {}", file.display())), "{err}");

    std::env::remove_var("HEXDBG_SETTINGS");
    let _ = std::fs::remove_dir_all(&dir);
}

//! What every live test shares: where the corpus is, building a corpus project, finding a
//! `// BREAK: name` marker, and waiting on the engine's events.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use engine::{DebugEvent, Engine, Reply, Request, StopReason, Variable};

pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(3).unwrap().to_path_buf()
}

pub fn built(project: &str) -> PathBuf {
    // `project` may be a path under the corpus (`ported/VSCodeTestEvaluate`); the assembly
    // is named for its last segment.
    let dir = repo_root().join("difftest").join("corpus").join(project);
    let name = dir.file_name().unwrap().to_string_lossy().into_owned();
    let dll = dir.join("bin").join("Debug").join("net10.0").join(format!("{name}.dll"));
    // A dll older than its source is a stale build from before a pull, and a breakpoint
    // set from the current source then lands on a line the old PDB does not have (the Mac,
    // 2026-09-25: "No symbols have been loaded for this document yet" at `verified`).
    let modified = |path: &Path| std::fs::metadata(path).and_then(|m| m.modified()).ok();
    let stale = match (modified(&dll), modified(&dir.join("Program.cs"))) {
        (Some(built), Some(edited)) => edited > built,
        _ => true,
    };
    if !dll.is_file() || stale {
        let status = Command::new("dotnet")
            .args(["build", "-f", "net10.0", "-c", "Debug", "-v", "q", "--nologo"])
            .arg(&dir)
            .status()
            .expect("dotnet must be installed to build the corpus");
        assert!(status.success(), "dotnet build failed for {project}");
    }
    dll
}

pub fn marker_line(source: &Path, name: &str) -> u32 {
    let text = std::fs::read_to_string(source).unwrap();
    text.lines()
        .position(|l| l.contains(&format!("// BREAK: {name}")))
        .map(|i| i as u32 + 1)
        .unwrap_or_else(|| panic!("no marker {name}"))
}

/// 1-based line of the first line containing `text`, for a corpus line with no marker.
pub fn line_containing(source: &Path, text: &str) -> u32 {
    let file = std::fs::read_to_string(source).unwrap();
    file.lines().position(|l| l.contains(text)).map(|i| i as u32 + 1).unwrap_or_else(|| panic!("no line containing {text:?}"))
}

/// Run to the program's exit, collecting every event on the way; a stop is a failure.
pub fn wait_exit(events: &Receiver<DebugEvent>, timeout: Duration) -> (i32, Vec<DebugEvent>) {
    let deadline = Instant::now() + timeout;
    let mut seen = Vec::new();
    let mut exited = None;
    let mut terminated = false;
    while exited.is_none() || !terminated {
        let left = deadline.checked_duration_since(Instant::now()).expect("timed out waiting for exit");
        match events.recv_timeout(left).expect("engine event") {
            DebugEvent::Exited { code } => exited = Some(code),
            DebugEvent::Terminated => terminated = true,
            DebugEvent::Stopped { reason, .. } => panic!("unexpected stop {reason:?}"),
            DebugEvent::Output(chunk) => eprint!("[debuggee] {}", chunk.text),
            other => seen.push(other),
        }
    }
    (exited.unwrap(), seen)
}

pub fn wait_stopped(events: &Receiver<DebugEvent>, timeout: Duration) -> (StopReason, u32) {
    let deadline = Instant::now() + timeout;
    loop {
        let left = deadline.checked_duration_since(Instant::now()).expect("timed out waiting for a stop");
        match events.recv_timeout(left).expect("engine event") {
            DebugEvent::Stopped { reason, thread_id } => return (reason, thread_id),
            DebugEvent::Exited { code } => panic!("program exited with {code} before stopping"),
            DebugEvent::Output(chunk) => eprint!("[debuggee] {}", chunk.text),
            _ => {}
        }
    }
}

pub fn variables(engine: &Engine, reference: u32) -> Vec<Variable> {
    match engine.request(Request::Variables { reference, start: 0, count: None }).unwrap() {
        Reply::Variables(v) => v,
        other => panic!("unexpected reply {other:?}"),
    }
}

pub fn var<'a>(vars: &'a [Variable], name: &str) -> &'a Variable {
    vars.iter().find(|v| v.name == name).unwrap_or_else(|| panic!("no variable {name} in {:?}", vars.iter().map(|v| &v.name).collect::<Vec<_>>()))
}

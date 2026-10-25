//! `noDebug` (`src/nodebug.rs`): VS Code's "Run Without Debugging" sends the launch with
//! `noDebug: true`, and the program must run, not be debugged. The breakpoint set here is on
//! a line the program runs; the control launch without the flag stops there, so the run
//! that does not is the flag's doing. Also the console line naming a setting the adapter
//! does not read (`src/settings.rs`). Needs dotnet and dbgshim.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(3).unwrap().to_path_buf()
}

fn built(project: &str) -> PathBuf {
    let dir = repo_root().join("difftest").join("corpus").join(project);
    let dll = dir.join("bin").join("Debug").join("net10.0").join(format!("{project}.dll"));
    if !dll.is_file() {
        let status = Command::new("dotnet").args(["build", "-f", "net10.0", "-c", "Debug", "-v", "q", "--nologo"]).arg(&dir).status().expect("dotnet");
        assert!(status.success(), "dotnet build failed for {project}");
    }
    dll
}

struct Session {
    child: Child,
    input: ChildStdin,
    messages: Receiver<Value>,
    seq: i64,
}

impl Session {
    fn start() -> Session {
        let mut child = Command::new(env!("CARGO_BIN_EXE_hexdbg")).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().expect("hexdbg");
        let input = child.stdin.take().unwrap();
        let output = child.stdout.take().unwrap();
        let (tx, messages) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(output);
            while let Some(m) = read(&mut reader) {
                if tx.send(m).is_err() {
                    break;
                }
            }
        });
        Session { child, input, messages, seq: 0 }
    }

    fn send(&mut self, command: &str, arguments: Value) -> i64 {
        self.seq += 1;
        let body = json!({ "seq": self.seq, "type": "request", "command": command, "arguments": arguments }).to_string();
        write!(self.input, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
        self.input.flush().unwrap();
        self.seq
    }

    /// Every message up to and including the first `until` accepts, or a failure at the deadline.
    fn until(&mut self, timeout: Duration, until: impl Fn(&Value) -> bool) -> Vec<Value> {
        let deadline = Instant::now() + timeout;
        let mut seen = Vec::new();
        loop {
            match self.messages.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(m) => {
                    let done = until(&m);
                    seen.push(m);
                    if done {
                        return seen;
                    }
                }
                Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => panic!("timed out; saw {seen:#?}"),
            }
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn read(reader: &mut BufReader<ChildStdout>) -> Option<Value> {
    let mut length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some(n) = line.strip_prefix("Content-Length:") {
            length = n.trim().parse().ok()?;
        }
    }
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

fn is_event(m: &Value, name: &str) -> bool {
    m["type"] == "event" && m["event"] == name
}

/// initialize, launch with `extra`, a breakpoint on the `read` marker, configurationDone.
fn launch(extra: Value) -> (Session, Vec<Value>) {
    let dll = built("Terminal");
    let source = repo_root().join("difftest/corpus/Terminal/Program.cs");
    let line = std::fs::read_to_string(&source).unwrap().lines().position(|l| l.contains("// BREAK: read")).unwrap() + 1;
    let mut s = Session::start();
    let init = s.send("initialize", json!({ "adapterID": "hexdbg", "linesStartAt1": true, "columnsStartAt1": true }));
    let mut seen = s.until(Duration::from_secs(30), |m| m["request_seq"] == init);
    let mut config = json!({ "type": "hexdbg", "request": "launch", "name": "t", "program": dll, "__sessionId": "x" });
    for (k, v) in extra.as_object().unwrap() {
        config[k] = v.clone();
    }
    let launched = s.send("launch", config);
    seen.extend(s.until(Duration::from_secs(60), |m| m["request_seq"] == launched));
    assert_eq!(seen.last().unwrap()["success"], true, "{seen:#?}");
    let set = s.send("setBreakpoints", json!({ "source": { "path": source }, "breakpoints": [{ "line": line }] }));
    seen.extend(s.until(Duration::from_secs(30), |m| m["request_seq"] == set));
    let done = s.send("configurationDone", json!({}));
    seen.extend(s.until(Duration::from_secs(30), |m| m["request_seq"] == done));
    (s, seen)
}

#[test]
fn no_debug_runs_the_program_past_its_breakpoint() {
    let (mut s, mut seen) = launch(json!({ "noDebug": true, "stopAtEntyr": true }));
    seen.extend(s.until(Duration::from_secs(60), |m| is_event(m, "terminated") || is_event(m, "stopped")));
    assert!(!seen.iter().any(|m| is_event(m, "stopped")), "a run without the debugger stopped: {seen:#?}");
    let stdout: String = seen.iter().filter(|m| is_event(m, "output") && m["body"]["category"] == "stdout").filter_map(|m| m["body"]["output"].as_str()).collect();
    assert!(stdout.contains("[terminal] hello (end of input)"), "{stdout:?}");
    let exited = seen.iter().find(|m| is_event(m, "exited")).unwrap_or_else(|| panic!("no exited: {seen:#?}"));
    // "(end of input)".Length: stdin is closed, as under the internal console.
    assert_eq!(exited["body"]["exitCode"], 14);
    let console: String = seen.iter().filter(|m| is_event(m, "output") && m["body"]["category"] == "console").filter_map(|m| m["body"]["output"].as_str()).collect();
    assert!(console.contains("'stopAtEntyr' is not a launch setting this version reads, and is ignored"), "{console:?}");
    assert!(!console.contains("__sessionId") && !console.contains("'name'"), "{console:?}");
    let bye = s.send("disconnect", json!({}));
    s.until(Duration::from_secs(30), |m| m["request_seq"] == bye);
}

#[test]
fn the_same_launch_debugged_stops_there() {
    let (mut s, mut seen) = launch(json!({}));
    seen.extend(s.until(Duration::from_secs(60), |m| is_event(m, "terminated") || is_event(m, "stopped")));
    let stop = seen.last().unwrap();
    assert!(is_event(stop, "stopped") && stop["body"]["reason"] == "breakpoint", "{seen:#?}");
    let bye = s.send("disconnect", json!({ "terminateDebuggee": true }));
    s.until(Duration::from_secs(30), |m| m["request_seq"] == bye);
}

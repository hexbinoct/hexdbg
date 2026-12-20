//! A DAP client over the real binary's stdio, for the tests that read the wire
//! (`throws.rs`, `preferences.rs`). `HEXDBG_BIN` points them at another build.

#![allow(dead_code)]

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

/// One debuggee at a time, as the engine's live tests run them.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(3).unwrap().to_path_buf()
}

/// The engine's live tests' corpus build, under the lock they build under.
#[path = "../../../engine/tests/common/build.rs"]
mod build;
#[allow(unused_imports)]
pub use build::{built, built_smoke};

pub fn marker_line(source: &Path, name: &str) -> u32 {
    let text = std::fs::read_to_string(source).unwrap();
    text.lines().position(|l| l.contains(&format!("// BREAK: {name}"))).map(|i| i as u32 + 1).unwrap_or_else(|| panic!("no marker {name}"))
}

pub fn line_containing(source: &Path, text: &str) -> u32 {
    let file = std::fs::read_to_string(source).unwrap();
    file.lines().position(|l| l.contains(text)).map(|i| i as u32 + 1).unwrap_or_else(|| panic!("no line containing {text:?}"))
}

/// A DAP client over the binary's stdio: requests answered in order, events kept.
pub struct Dap {
    child: Child,
    /// `None` once the test has closed it ([`Dap::close_input`]).
    stdin: Option<ChildStdin>,
    incoming: Receiver<Value>,
    pub events: Vec<Value>,
    seq: u64,
    _one: MutexGuard<'static, ()>,
}

impl Dap {
    pub fn start() -> Dap {
        let one = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
        let bin = std::env::var("HEXDBG_BIN").unwrap_or_else(|_| env!("CARGO_BIN_EXE_hexdbg").to_string());
        let mut child = Command::new(bin).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn().expect("hexdbg");
        let stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let (tx, incoming) = channel();
        std::thread::spawn(move || loop {
            let mut length = None;
            loop {
                let mut header = String::new();
                if stdout.read_line(&mut header).unwrap_or(0) == 0 {
                    return;
                }
                let header = header.trim();
                if header.is_empty() {
                    break;
                }
                if let Some(n) = header.strip_prefix("Content-Length:") {
                    length = n.trim().parse::<usize>().ok();
                }
            }
            let mut body = vec![0u8; length.expect("Content-Length")];
            if stdout.read_exact(&mut body).is_err() {
                return;
            }
            if tx.send(serde_json::from_slice::<Value>(&body).expect("json")).is_err() {
                return;
            }
        });
        Dap { child, stdin: Some(stdin), incoming, events: Vec::new(), seq: 0, _one: one }
    }

    fn next(&mut self, deadline: Instant) -> Value {
        let left = deadline.checked_duration_since(Instant::now()).expect("timed out waiting on the adapter");
        self.incoming.recv_timeout(left).expect("the adapter answered")
    }

    /// The whole response, `success` and all.
    pub fn request(&mut self, command: &str, arguments: Value) -> Value {
        self.seq += 1;
        let seq = self.seq;
        let text = json!({ "seq": seq, "type": "request", "command": command, "arguments": arguments }).to_string();
        let stdin = self.stdin.as_mut().expect("the adapter's input is open");
        write!(stdin, "Content-Length: {}\r\n\r\n{text}", text.len()).unwrap();
        stdin.flush().unwrap();
        let deadline = Instant::now() + Duration::from_secs(90);
        loop {
            let msg = self.next(deadline);
            if msg["type"] == "response" && msg["request_seq"] == seq {
                return msg;
            }
            if msg["type"] == "event" {
                self.events.push(msg);
            }
        }
    }

    /// The first event named `name` not taken yet.
    pub fn event(&mut self, name: &str) -> Value {
        let deadline = Instant::now() + Duration::from_secs(90);
        loop {
            if let Some(i) = self.events.iter().position(|e| e["event"] == name) {
                return self.events.remove(i);
            }
            let msg = self.next(deadline);
            if msg["type"] == "event" {
                self.events.push(msg);
            }
        }
    }

    /// Launch `project`, set `lines` (DAP `SourceBreakpoint`s), and run to the first stop:
    /// the top frame's id.
    pub fn launch(project: &str, mode: &str, lines: Vec<Value>) -> (Dap, u32) {
        let (dap, frame, _) = Dap::launch_with(project, json!({}), json!({ "funcEval": mode }), lines);
        (dap, frame)
    }

    /// [`Dap::launch`] with more `initialize` arguments (the client's capabilities) and more
    /// launch settings, each merged over the defaults; also the `initialize` response.
    pub fn launch_with(project: &str, initialize: Value, settings: Value, lines: Vec<Value>) -> (Dap, u32, Value) {
        let dll = built(project);
        let source = repo_root().join("difftest/corpus").join(project).join("Program.cs");
        let mut dap = Dap::start();
        let mut init = json!({ "adapterID": "hexdbg", "linesStartAt1": true, "columnsStartAt1": true });
        merge(&mut init, initialize);
        let initialized = dap.request("initialize", init);
        assert_eq!(initialized["success"], true, "{initialized}");
        let mut args = json!({ "program": dll, "cwd": dll.parent().unwrap(), "stopAtEntry": false });
        merge(&mut args, settings);
        let launched = dap.request("launch", args);
        assert_eq!(launched["success"], true, "{launched}");
        let set = dap.request("setBreakpoints", json!({ "source": { "path": source }, "breakpoints": lines }));
        assert!(set["body"]["breakpoints"].as_array().unwrap().iter().all(|b| b["verified"] == true), "{set}");
        assert_eq!(dap.request("configurationDone", json!({}))["success"], true);
        let frame = dap.stopped();
        (dap, frame, initialized)
    }

    /// Wait for the next stop: its top frame's id.
    pub fn stopped(&mut self) -> u32 {
        let stopped = self.event("stopped");
        let trace = self.request("stackTrace", json!({ "threadId": stopped["body"]["threadId"], "startFrame": 0, "levels": 1 }));
        trace["body"]["stackFrames"][0]["id"].as_u64().unwrap() as u32
    }

    pub fn evaluate(&mut self, frame: u32, expression: &str, context: &str) -> Value {
        self.request("evaluate", json!({ "expression": expression, "frameId": frame, "context": context }))
    }
}

impl Dap {
    /// The adapter's process.
    pub fn adapter(&mut self) -> &mut Child {
        &mut self.child
    }

    /// Close the adapter's stdin, as a client that goes away without a `disconnect` does.
    pub fn close_input(&mut self) {
        self.stdin = None;
    }

    /// The adapter's exit, within `wait`; `None` if it is still running then.
    pub fn exit_within(&mut self, wait: Duration) -> Option<std::process::ExitStatus> {
        let deadline = Instant::now() + wait;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return Some(status);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Dap {
    fn drop(&mut self) {
        if self.stdin.is_some() && self.child.try_wait().ok().flatten().is_none() {
            let _ = self.request("disconnect", json!({ "terminateDebuggee": true }));
        }
        self.stdin = None;
        let _ = self.child.wait();
    }
}

/// `extra`'s keys over `base`'s (both objects).
fn merge(base: &mut Value, extra: Value) {
    if let (Some(base), Value::Object(extra)) = (base.as_object_mut(), extra) {
        base.extend(extra);
    }
}

/// A variables listing's rows.
pub fn rows_of(dap: &mut Dap, reference: &Value) -> Vec<Value> {
    let listed = dap.request("variables", json!({ "variablesReference": reference }));
    assert_eq!(listed["success"], true, "{listed}");
    listed["body"]["variables"].as_array().unwrap().clone()
}

/// The row named `name`.
#[track_caller]
pub fn named<'a>(rows: &'a [Value], name: &str) -> &'a Value {
    rows.iter().find(|r| r["name"] == name).unwrap_or_else(|| panic!("no row {name} in {rows:?}"))
}

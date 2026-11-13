//! `hexdbg mcp` end to end, over its stdio, as an MCP client drives it: the handshake, the
//! tool list, then a corpus program launched, a line traced to a table, a snapshot and an
//! evaluation at the stop the trace ended on, the run finished, the session terminated.
//! The agent surface is experimental (`engine::agent`); this test pins the wire, not the
//! wording beyond what an agent would parse.
//!
//! Needs `dotnet` and dbgshim, as the engine's live tests do.

#[path = "../../engine/tests/common/mod.rs"]
mod common;

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

use common::{built, marker_line, repo_root};
use serde_json::{json, Value};

struct Client {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
    next: i64,
}

impl Client {
    fn start() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_hexdbg")).arg("mcp").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn().expect("hexdbg mcp");
        let stdin = child.stdin.take().unwrap();
        let stdout: ChildStdout = child.stdout.take().unwrap();
        let (tx, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Self { child, stdin, lines, next: 1 }
    }

    fn send(&mut self, msg: Value) {
        let mut line = msg.to_string();
        line.push('\n');
        self.stdin.write_all(line.as_bytes()).unwrap();
        self.stdin.flush().unwrap();
    }

    /// The next message on stdout: every line must be one JSON-RPC message, nothing else.
    fn receive(&self) -> Value {
        let line = self.lines.recv_timeout(Duration::from_secs(120)).expect("a message from hexdbg mcp");
        let msg: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("stdout carried a line that is not JSON ({e}): {line}"));
        assert_eq!(msg["jsonrpc"], "2.0", "{msg}");
        msg
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next;
        self.next += 1;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        let msg = self.receive();
        assert_eq!(msg["id"], id, "responses come in order: {msg}");
        msg
    }

    /// A tool's text, which must not be an error.
    fn call(&mut self, name: &str, arguments: Value) -> String {
        let msg = self.request("tools/call", json!({ "name": name, "arguments": arguments }));
        let result = &msg["result"];
        assert_eq!(result["isError"], false, "{name}: {msg}");
        let text = result["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{name}: {msg}")).to_string();
        eprintln!("--- {name} ---\n{text}");
        text
    }
}

#[test]
fn an_agent_launches_traces_and_reads_a_program_over_mcp() {
    let dll = built("Agent");
    // Joined a component at a time: on Windows a joined "a/b" keeps its forward slash, and the
    // trace's header names the file with the platform's separator.
    let source = repo_root().join("difftest").join("corpus").join("Agent").join("Program.cs");
    let file = source.to_string_lossy().into_owned();
    let trace_line = marker_line(&source, "trace");
    let mut client = Client::start();

    // The handshake: the revision asked for is answered in kind; tools are offered.
    let init = client.request("initialize", json!({ "protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": { "name": "test", "version": "0" } }));
    assert_eq!(init["result"]["protocolVersion"], "2025-11-25", "{init}");
    assert!(init["result"]["capabilities"]["tools"].is_object(), "{init}");
    assert_eq!(init["result"]["serverInfo"]["name"], "hexdbg");
    client.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    assert_eq!(client.request("ping", json!({}))["result"], json!({}));

    let list = client.request("tools/list", json!({}));
    let names: Vec<&str> = list["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["launch", "set_breakpoint", "continue", "snapshot", "evaluate", "trace", "terminate"]);
    for tool in list["result"]["tools"].as_array().unwrap() {
        assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
    }

    // A call that does not fit a tool is a protocol error; a tool that fails says so in its result.
    let unknown = client.request("tools/call", json!({ "name": "nosuch", "arguments": {} }));
    assert_eq!(unknown["error"]["code"], -32602, "{unknown}");
    let early = client.request("tools/call", json!({ "name": "snapshot", "arguments": {} }));
    assert_eq!(early["result"]["isError"], true, "{early}");
    assert!(early["result"]["content"][0]["text"].as_str().unwrap().contains("launch one first"), "{early}");

    // Launch: stopped at entry.
    let launched = client.call("launch", json!({ "program": dll.to_string_lossy(), "funcEval": "onRequest" }));
    assert!(launched.starts_with("launched (funcEval onRequest); stopped (entry) on thread "), "{launched}");
    assert!(launched.contains("Agent.Program.Main"), "{launched}");

    // Trace the pricing line: three rows, a refusal as a cell, the program stopped at the third.
    let table = client.call("trace", json!({ "file": file, "line": trace_line, "expressions": ["order.Id", "order.Total", "discount", "nosuch"], "maxHits": 3 }));
    let lines: Vec<&str> = table.lines().collect();
    assert!(lines[0].starts_with(&format!("trace {file}:{trace_line} -- 3 rows; max_hits reached")), "{table}");
    assert_eq!(lines[1], "hit | thread | order.Id | order.Total | discount | nosuch");
    let rows: Vec<Vec<&str>> = lines[2..5].iter().map(|l| l.split(" | ").collect()).collect();
    assert_eq!(rows.iter().map(|r| (r[0], r[2], r[3], r[4])).collect::<Vec<_>>(), [("1", "1", "10", "0.05"), ("2", "2", "20", "0.10"), ("3", "3", "30", "0.00")]);
    assert!(rows.iter().all(|r| r[5].starts_with("<error: ") && r[5].contains("nosuch")), "{table}");

    // At that stop: a snapshot of the frame, and an evaluation.
    let snap = client.call("snapshot", json!({ "frames": 1, "depth": 1 }));
    assert!(snap.contains("  order: Agent.Order = Order 3 for \"c3\"\n"), "{snap}");
    assert!(snap.contains("\n    Total: decimal = 30\n"), "{snap}");
    let small = client.call("snapshot", json!({ "frames": 2, "depth": 3, "budget": 250 }));
    assert!(small.chars().count() <= 250 && small.contains("[truncated"), "{small}");
    assert_eq!(client.call("evaluate", json!({ "expression": "order.Customer.Home.City" })), "order.Customer.Home.City: string = \"City3\"");
    assert_eq!(client.call("evaluate", json!({ "expression": "orders.Count", "frameIndex": 1 })), "orders.Count: int = 6");

    // A breakpoint, continued to; then on to the end, the program's output with it.
    let bp = client.call("set_breakpoint", json!({ "file": file, "line": marker_line(&source, "snapshot"), "condition": "order.Id == 5" }));
    assert!(bp.starts_with("breakpoint ") && bp.contains(&format!(":{}", marker_line(&source, "snapshot"))), "{bp}");
    let stop = client.call("continue", json!({}));
    assert!(stop.starts_with("stopped (breakpoint) on thread ") && stop.contains("Agent.Program.Price"), "{stop}");
    assert_eq!(client.call("evaluate", json!({ "expression": "order.Id" })), "order.Id: int = 5");
    let end = client.call("continue", json!({}));
    assert!(end.starts_with("the program exited with code 0"), "{end}");
    assert!(end.contains("[agent] orders=6 sum="), "the program's output rides on the answer: {end}");
    assert!(client.call("terminate", json!({})).starts_with("terminated"));

    // Closing stdin ends the server.
    drop(client.stdin);
    let status = client.child.wait().unwrap();
    assert!(status.success(), "{status:?}");
}

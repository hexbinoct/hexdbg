//! `hexdbg --server=PORT`: DAP over TCP (`dap::serve_tcp`). Port 0 asks for any free port,
//! which the adapter prints on stderr; two sessions in a row on one listener, each answered
//! from a fresh engine. Needs dbgshim (the adapter starts an engine per session), not dotnet.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Command, Stdio};

use serde_json::{json, Value};

fn send(stream: &mut TcpStream, seq: i64, command: &str) {
    let body = json!({ "seq": seq, "type": "request", "command": command, "arguments": { "adapterID": "hexdbg" } }).to_string();
    write!(stream, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
}

fn read(reader: &mut BufReader<TcpStream>) -> Value {
    let mut length = 0usize;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some(n) = line.strip_prefix("Content-Length:") {
            length = n.trim().parse().unwrap();
        }
    }
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body).unwrap();
    serde_json::from_slice(&body).unwrap()
}

/// The response to `seq`, past any events.
fn response(reader: &mut BufReader<TcpStream>, seq: i64) -> Value {
    loop {
        let m = read(reader);
        if m["type"] == "response" && m["request_seq"] == seq {
            return m;
        }
    }
}

#[test]
fn two_sessions_in_a_row_over_one_port() {
    let mut server = Command::new(env!("CARGO_BIN_EXE_hexdbg")).arg("--server=0").stderr(Stdio::piped()).spawn().expect("hexdbg --server");
    let mut said = BufReader::new(server.stderr.take().unwrap());
    let mut line = String::new();
    said.read_line(&mut line).unwrap();
    let port: u16 = line.trim().rsplit(':').next().and_then(|p| p.parse().ok()).unwrap_or_else(|| panic!("no port in {line:?}"));
    for _ in 0..2 {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        send(&mut stream, 1, "initialize");
        let init = response(&mut reader, 1);
        assert_eq!(init["success"], true, "{init}");
        assert_eq!(init["body"]["supportsConfigurationDoneRequest"], true);
        send(&mut stream, 2, "disconnect");
        assert_eq!(response(&mut reader, 2)["success"], true);
        // The session ends: the adapter closes the connection.
        let mut rest = Vec::new();
        let _ = reader.read_to_end(&mut rest);
    }
    let _ = server.kill();
    let _ = server.wait();
}

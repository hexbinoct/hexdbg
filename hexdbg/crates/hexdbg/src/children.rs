//! `autoAttachChildProcesses`: the protocol half of debugging the .NET processes a debuggee
//! starts (the engine's half, noticing and holding them, is `engine/src/children.rs`).
//!
//! The engine announces a child held at its runtime's startup. This adapter asks the client
//! to open a session for it -- DAP's `startDebugging` reverse request, an `attach` to its pid,
//! with the parent's debugging settings -- and the client starts another adapter process for
//! that session, as VS Code does for js-debug's children. The child's adapter attaches
//! (`DebugActiveProcess` works on a runtime held at its startup announcement: it is how every
//! launch attaches) and then tells this one, through a loopback rendezvous named in the
//! configuration, to let the child go:
//!
//! ```text
//! parent adapter                         client                child adapter
//!   ChildProcess(pid, held) --startDebugging(attach pid, __hexdbgChild{addr, token})-->
//!                                          new session -----> attach pid (held)
//!   accept(addr) <-------------------------------------- "TOKEN attached" (or "failed")
//!   release: the runtime goes on --> CreateProcess, modules... in the child's session
//! ```
//!
//! The token keeps another local process from releasing a child. A child whose session did
//! not attach -- the client refused, the attach failed, no word within `engine::CHILD_HOLD`
//! -- is abandoned (`ChildProcess::abandon`): the engine attaches and detaches once, because a
//! runtime whose startup announcement was answered waits for a debugger, and it runs on
//! undebugged rather than hanging.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

/// The launch settings a child's session inherits from its parent's configuration: those
/// that say how to debug, not what to run.
pub const INHERITED: &[&str] = &[
    "justMyCode",
    "enableStepFiltering",
    "funcEval",
    "funcEvalTimeoutMs",
    "symbolOptions",
    "sourceLinkOptions",
    "sourceFileMap",
    "logging",
    "autoAttachChildProcesses",
    "showCompilerGeneratedMembers",
    "throwTypeFormat",
    "funcEvalMakeExceptions",
    "funcEvalCallBudget",
    "funcEvalBoxStructCopies",
    "enableSetElementWrites",
    "enableDebugConsoleAssignment",
    "enableWriteMemory",
    "showRegisters",
];

/// The configuration key that carries the rendezvous from the parent's adapter to the
/// child's. Not a setting a user writes.
pub const PRIVATE_KEY: &str = "__hexdbgChild";

/// The parent's side: a loopback listener the child's adapter calls back on, and the token it
/// must say.
pub struct Rendezvous {
    listener: TcpListener,
    pub token: String,
}

impl Rendezvous {
    pub fn listen() -> std::io::Result<Rendezvous> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        Ok(Rendezvous { listener, token: crate::terminal::random_token() })
    }

    pub fn addr(&self) -> String {
        self.listener.local_addr().map(|a| a.to_string()).unwrap_or_default()
    }

    /// Wait until a caller says the token, or the deadline: whether the child's session
    /// attached, `None` when no caller said the token in time.
    pub fn wait(&self, deadline: Instant) -> Option<bool> {
        loop {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if let Some(attached) = self.said_token(stream) {
                        return Some(attached);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(_) => return None,
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// `TOKEN attached` or `TOKEN failed` from a caller; `None` for one that is not the
    /// child's adapter.
    fn said_token(&self, stream: TcpStream) -> Option<bool> {
        let read = || -> std::io::Result<String> {
            stream.set_nonblocking(false)?;
            stream.set_read_timeout(Some(Duration::from_secs(5)))?;
            let mut line = String::new();
            BufReader::new(stream).read_line(&mut line)?;
            Ok(line)
        };
        let line = read().ok()?;
        let (token, word) = line.trim().split_once(' ')?;
        (token == self.token).then_some(word == "attached")
    }
}

/// The configuration a child's session is opened with: an attach to its pid, named for it,
/// with the parent's debugging settings and, for a child held at startup, the rendezvous.
pub fn child_configuration(parent: &Value, name: &str, pid: u32, rendezvous: Option<(&str, &str)>, parent_launched: bool) -> Value {
    let mut config = json!({ "name": format!("{name} ({pid})"), "processId": pid });
    for key in INHERITED {
        if !parent[*key].is_null() {
            config[*key] = parent[*key].clone();
        }
    }
    let mut private = json!({ "parentLaunched": parent_launched });
    if let Some((addr, token)) = rendezvous {
        private["release"] = json!(addr);
        private["token"] = json!(token);
    }
    config[PRIVATE_KEY] = private;
    config
}

/// The child's side, after its attach: tell the parent's adapter whether it attached, so it
/// lets the child go either way.
pub fn release_parent_hold(private: &Value, attached: bool) -> Result<(), String> {
    let (Some(addr), Some(token)) = (private["release"].as_str(), private["token"].as_str()) else { return Ok(()) };
    let mut stream = TcpStream::connect_timeout(&addr.parse().map_err(|e| format!("{addr}: {e}"))?, Duration::from_secs(5)).map_err(|e| format!("{addr}: {e}"))?;
    writeln!(stream, "{token} {}", if attached { "attached" } else { "failed" }).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_child_inherits_how_to_debug_not_what_to_run() {
        let parent = json!({ "program": "/p/Parent.dll", "args": ["x"], "justMyCode": false, "funcEval": "never", "autoAttachChildProcesses": true, "env": { "A": "1" } });
        let c = child_configuration(&parent, "Child", 42, Some(("127.0.0.1:1", "t")), true);
        assert_eq!(c["processId"], 42);
        assert_eq!(c["name"], "Child (42)");
        assert_eq!(c["justMyCode"], false);
        assert_eq!(c["funcEval"], "never");
        assert_eq!(c["autoAttachChildProcesses"], true);
        assert!(c["program"].is_null() && c["args"].is_null() && c["env"].is_null(), "{c}");
        assert_eq!(c[PRIVATE_KEY]["token"], "t");
        assert_eq!(c[PRIVATE_KEY]["parentLaunched"], true);
    }

    #[test]
    fn only_the_token_releases() {
        let r = Rendezvous::listen().unwrap();
        let addr = r.addr();
        let impostor = json!({ "release": addr, "token": "wrong" });
        let child = json!({ "release": addr, "token": r.token });
        release_parent_hold(&impostor, true).unwrap();
        assert_eq!(r.wait(Instant::now() + Duration::from_millis(200)), None, "a wrong token released the child");
        release_parent_hold(&child, false).unwrap();
        assert_eq!(r.wait(Instant::now() + Duration::from_secs(5)), Some(false));
        release_parent_hold(&child, true).unwrap();
        assert_eq!(r.wait(Instant::now() + Duration::from_secs(5)), Some(true));
    }
}

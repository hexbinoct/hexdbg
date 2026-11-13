//! `noDebug`: VS Code's "Run Without Debugging" (Ctrl+F5) sends the same `launch` with
//! `noDebug: true`, and the program is then run, not debugged -- vsdbg's behaviour, and
//! DAP's meaning for the flag. Before this the flag was not read, and Ctrl+F5 stopped at
//! breakpoints.
//!
//! The program runs as a plain child of the adapter: no runtime registration, no ICorDebug,
//! so nothing of the debugger is in the process. Its stdout and stderr are relayed as they
//! come (chunks, not lines, so a prompt without a newline shows), stdin is closed as under
//! the internal console, and its exit is the session's end (`exited` with the code, then
//! `terminated`). It starts at `configurationDone`, as a debugged launch is released there.

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};

/// How the adapter tells the client: an event name and its body.
pub type Emit = Arc<dyn Fn(&str, Value) + Send + Sync>;

/// How long the output pipes may stay open after the program has exited (a process it
/// started and left running can hold them) before the exit is reported anyway.
const DRAIN: Duration = Duration::from_secs(1);

/// A program running without the debugger.
pub struct Run {
    child: Mutex<Option<Child>>,
    /// Set for a `restart`: the end of this run is not the session's, so it is not reported.
    silenced: std::sync::atomic::AtomicBool,
}

/// Start `argv` (from `engine::program_argv`) in `cwd` with `env` added, relaying its output
/// and reporting its exit through `emit`.
pub fn start(argv: &[String], cwd: Option<&std::path::Path>, env: &[(String, String)], emit: Emit) -> std::io::Result<Arc<Run>> {
    let mut command = Command::new(&argv[0]);
    command.args(&argv[1..]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    for (k, v) in env {
        command.env(k, v);
    }
    let mut child = command.spawn()?;
    let readers: Vec<_> = [("stdout", child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>)), ("stderr", child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>))]
        .into_iter()
        .filter_map(|(category, pipe)| pipe.map(|p| relay(category, p, emit.clone())))
        .collect();
    let run = Arc::new(Run { child: Mutex::new(Some(child)), silenced: Default::default() });
    let waiter = run.clone();
    std::thread::Builder::new().name("hexdbg-nodebug".into()).spawn(move || {
        let code = waiter.wait();
        // The program's last output before its exit, when the pipes close with it.
        let deadline = std::time::Instant::now() + DRAIN;
        for (done, reader) in readers {
            while !*done.lock().unwrap() && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            if *done.lock().unwrap() {
                let _ = reader.join();
            }
        }
        if !waiter.silenced.load(std::sync::atomic::Ordering::SeqCst) {
            emit("exited", json!({ "exitCode": code }));
            emit("terminated", json!({}));
        }
    })?;
    Ok(run)
}

/// A pipe copied to `output` events as it fills; the flag says it reached its end.
fn relay(category: &'static str, mut pipe: Box<dyn Read + Send>, emit: Emit) -> (Arc<Mutex<bool>>, std::thread::JoinHandle<()>) {
    let done = Arc::new(Mutex::new(false));
    let flag = done.clone();
    let handle = std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        // A UTF-8 sequence split across two reads is held for the next one.
        let mut carry: Vec<u8> = Vec::new();
        loop {
            match pipe.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    carry.extend_from_slice(&buf[..n]);
                    let valid = match std::str::from_utf8(&carry) {
                        Ok(_) => carry.len(),
                        Err(e) if e.error_len().is_none() => e.valid_up_to(),
                        Err(_) => carry.len(),
                    };
                    let text = String::from_utf8_lossy(&carry[..valid]).into_owned();
                    carry.drain(..valid);
                    if !text.is_empty() {
                        emit("output", json!({ "category": category, "output": text }));
                    }
                }
            }
        }
        if !carry.is_empty() {
            emit("output", json!({ "category": category, "output": String::from_utf8_lossy(&carry).into_owned() }));
        }
        *flag.lock().unwrap() = true;
    });
    (done, handle)
}

impl Run {
    /// Wait for the program's exit; its code (128 plus the signal for one killed on Unix,
    /// as the debugged launch reports it).
    fn wait(&self) -> i32 {
        loop {
            {
                let mut slot = self.child.lock().unwrap();
                let Some(child) = slot.as_mut() else { return 0 };
                match child.try_wait() {
                    Ok(Some(status)) => {
                        slot.take();
                        return code_of(status);
                    }
                    Ok(None) => {}
                    Err(_) => return 0,
                }
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    /// End the program (a `disconnect` or `terminate`, a `restart`); its exit is still
    /// reported by the waiter.
    pub fn kill(&self) {
        if let Some(child) = self.child.lock().unwrap().as_mut() {
            let _ = child.kill();
        }
    }

    /// Whether the program is still running.
    pub fn running(&self) -> bool {
        self.child.lock().unwrap().is_some()
    }

    /// Its end, from here on, is not reported (a `restart` replaces it).
    pub fn silence(&self) {
        self.silenced.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Kill the program and wait, up to `limit`, for the waiter to have seen it go.
    pub fn kill_and_wait(&self, limit: Duration) {
        self.kill();
        let deadline = std::time::Instant::now() + limit;
        while self.running() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[cfg(unix)]
fn code_of(status: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status.code().or_else(|| status.signal().map(|s| 128 + s)).unwrap_or(0)
}

#[cfg(not(unix))]
fn code_of(status: std::process::ExitStatus) -> i32 {
    status.code().unwrap_or(0)
}

// Every test here runs a POSIX shell; on Windows the module would be empty.
#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn output_then_exit_then_terminated() {
        let events: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
        let sink = events.clone();
        let emit: Emit = Arc::new(move |name, body| sink.lock().unwrap().push((name.to_string(), body)));
        let argv: Vec<String> = ["sh", "-c", "printf 'a\\n'; printf 'b' >&2; printf '\\303'; printf '\\251\\n'; exit 3"].iter().map(|s| s.to_string()).collect();
        let run = start(&argv, None, &[("X".into(), "1".into())], emit).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while events.lock().unwrap().last().map(|(n, _)| n.as_str()) != Some("terminated") && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!run.running());
        let events = events.lock().unwrap();
        let stdout: String = events.iter().filter(|(n, b)| n == "output" && b["category"] == "stdout").map(|(_, b)| b["output"].as_str().unwrap().to_string()).collect();
        assert_eq!(stdout, "a\n\u{e9}\n", "a split UTF-8 sequence is joined: {events:?}");
        assert!(events.iter().any(|(n, b)| n == "output" && b["category"] == "stderr" && b["output"] == "b"));
        let names: Vec<&str> = events.iter().map(|(n, _)| n.as_str()).filter(|n| *n != "output").collect();
        assert_eq!(names, ["exited", "terminated"]);
        assert_eq!(events.iter().find(|(n, _)| n == "exited").unwrap().1["exitCode"], 3);
    }

    #[cfg(unix)]
    #[test]
    fn a_killed_program_still_ends_the_session() {
        let events: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
        let sink = events.clone();
        let emit: Emit = Arc::new(move |name, body| sink.lock().unwrap().push((name.to_string(), body)));
        let argv: Vec<String> = ["sleep", "30"].iter().map(|s| s.to_string()).collect();
        let run = start(&argv, None, &[], emit).unwrap();
        run.kill_and_wait(Duration::from_secs(5));
        assert!(!run.running());
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while events.lock().unwrap().len() < 2 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let events = events.lock().unwrap();
        assert_eq!(events[0].1["exitCode"], 128 + 9, "{events:?}");
        assert_eq!(events[1].0, "terminated");
    }
}

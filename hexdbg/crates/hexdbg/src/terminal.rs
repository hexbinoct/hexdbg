//! `console: "integratedTerminal"` / `"externalTerminal"`: the program runs in a terminal
//! the client opens (DAP `runInTerminal`), so it has a console to read from and write to --
//! under the default `internalConsole` its stdin is a pipe nobody writes to.
//!
//! The client starts what it is given; the engine must be registered for the runtime's
//! startup before the runtime loads. So the client is given this binary as a launcher:
//!
//! ```text
//! hexdbg --launch-held ADDR TOKEN -- dotnet program.dll args...
//! ```
//!
//! It connects back to the adapter at `ADDR` (loopback), says `TOKEN PID`, and waits. The
//! adapter hands the pid to the engine (`Request::LaunchHeld`), which registers for that
//! pid's runtime startup and then releases the launcher with `go`; the launcher `exec`s the
//! program, which keeps its pid (and the start time dbgshim's startup handshake is keyed
//! by), so the registration catches its runtime as it would a process it created
//! suspended. The token keeps another local process from posing as the launcher. Unix
//! only: Windows has no `exec`, and a launch asked for a terminal there falls back to the
//! internal console, saying so.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long the client has to open the terminal and the launcher to call back.
pub const CALL_BACK: Duration = Duration::from_secs(30);

/// The launcher's side: run from `main` for `--launch-held`.
pub fn launcher(args: &[String]) -> i32 {
    let (addr, token, program) = match args {
        [addr, token, dashes, program @ ..] if dashes == "--" && !program.is_empty() => (addr, token, program),
        _ => {
            eprintln!("usage: hexdbg --launch-held ADDR TOKEN -- PROGRAM [ARGS...]");
            return 2;
        }
    };
    let held = (|| -> std::io::Result<String> {
        let mut stream = TcpStream::connect(addr.as_str())?;
        writeln!(stream, "{token} {}", std::process::id())?;
        let mut answer = String::new();
        BufReader::new(stream).read_line(&mut answer)?;
        Ok(answer)
    })();
    match held {
        Ok(answer) if answer.trim() == "go" => exec(program),
        Ok(_) => {
            eprintln!("hexdbg: the debugger did not start the program (the debug session ended first)");
            1
        }
        Err(e) => {
            eprintln!("hexdbg: could not reach the debugger at {addr}: {e}");
            1
        }
    }
}

#[cfg(unix)]
fn exec(program: &[String]) -> i32 {
    use std::os::unix::process::CommandExt;
    let e = std::process::Command::new(&program[0]).args(&program[1..]).exec();
    eprintln!("hexdbg: could not run {}: {e}", program[0]);
    127
}

#[cfg(not(unix))]
fn exec(_program: &[String]) -> i32 {
    eprintln!("hexdbg: a launch in a terminal is not supported on this system");
    1
}

/// The adapter's side: a loopback listener the launcher calls back on, and the token it
/// must say.
pub struct CallBack {
    listener: TcpListener,
    pub token: String,
}

impl CallBack {
    pub fn listen() -> std::io::Result<CallBack> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        Ok(CallBack { listener, token: random_token() })
    }

    pub fn addr(&self) -> String {
        self.listener.local_addr().map(|a| a.to_string()).unwrap_or_default()
    }

    /// Wait for the launcher; its pid and a release that lets it run the program.
    pub fn accept(&self, deadline: Instant) -> Result<engine::HeldLaunch, String> {
        loop {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if let Some(held) = self.hello(stream) {
                        return Ok(held);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(format!("waiting for the program to start in the terminal: {e}")),
            }
            if Instant::now() >= deadline {
                return Err(format!("the program did not start in the terminal within {} s", CALL_BACK.as_secs()));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// One caller's `TOKEN PID`; `None` for a caller that is not the launcher.
    fn hello(&self, stream: TcpStream) -> Option<engine::HeldLaunch> {
        stream.set_nonblocking(false).ok()?;
        stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
        let mut line = String::new();
        BufReader::new(stream.try_clone().ok()?).read_line(&mut line).ok()?;
        let (token, pid) = line.trim().split_once(' ')?;
        if token != self.token {
            return None;
        }
        let pid: u32 = pid.parse().ok()?;
        let stream = Arc::new(Mutex::new(stream));
        Some(engine::HeldLaunch { pid, release: Arc::new(move || writeln!(stream.lock().unwrap(), "go")) })
    }
}

/// Unguessable enough for a loopback rendezvous that lives for seconds: std's per-process
/// random hash keys, mixed with the time and the pid.
pub(crate) fn random_token() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut out = String::new();
    for i in 0..2u64 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(i);
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
        h.write_u32(std::process::id());
        out.push_str(&format!("{:016x}", h.finish()));
    }
    out
}

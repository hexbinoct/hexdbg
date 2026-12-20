//! `hexdbg --watchdog PID IDENTITY`: the process that ends a launched program when the
//! adapter that launched it is killed outright (2026-12-20). `SIGKILL` runs no code in the
//! adapter, and the runtime does not notice its debugger go (`engine::lifeline`), so without
//! this a crashed or killed client's adapter left its program suspended at a breakpoint for
//! good -- measured at `2bb1739` with hexdbg-ui's `corpus/Sample`.
//!
//! The adapter starts one per program it launches (`dap::Adapter::arm_watchdog`), holding the
//! write end of the watchdog's stdin; no other process holds it. Three endings:
//!
//! - the adapter writes `release` and closes it: the session ended and chose to leave the
//!   program running (`disconnect` with `terminateDebuggee: false`). The watchdog exits.
//! - the stdin closes with nothing written: the adapter has gone, or ended its session
//!   terminating the program. The watchdog kills the program if it is still the process it
//!   was started for (`lifeline::kill_if_same`: the pid *and* its start time), and exits.
//! - the program ends first: the watchdog exits (looked at every 250 ms).
//!
//! It ignores `SIGINT` and `SIGHUP`: a Ctrl+C in a terminal reaches the whole process group,
//! and the adapter answers that one by ending the session itself.

use std::io::Read;
use std::time::Duration;

pub const RELEASE: &[u8] = b"release";

pub fn run(args: &[String]) -> i32 {
    let (Some(pid), Some(identity)) = (args.first().and_then(|a| a.parse::<u32>().ok()), args.get(1).and_then(|a| a.parse::<u64>().ok())) else {
        eprintln!("hexdbg --watchdog: needs a pid and its identity");
        return 2;
    };
    #[cfg(unix)]
    engine::lifeline::ignore_terminal_signals();
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(250));
        if engine::lifeline::process_identity(pid) != Some(identity) {
            std::process::exit(0);
        }
    });
    let mut said = Vec::new();
    let _ = std::io::stdin().lock().read_to_end(&mut said);
    if said == RELEASE {
        return 0;
    }
    #[cfg(unix)]
    if engine::lifeline::kill_if_same(pid, identity) {
        eprintln!("hexdbg: the debugger that launched process {pid} went away without ending its session; the process is terminated");
    }
    0
}

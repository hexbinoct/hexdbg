//! What keeps a launched program from outliving the debugger that launched it, however the
//! debugger ends (2026-12-20). The protocol layer's half is the session's ending
//! (`hexdbg/src/dap.rs`); this is the operating system's: the signals a debugger is asked to
//! end by, and the identity of a process, so that a process the debugger no longer runs in
//! can end the program without ever ending another one that took its pid.
//!
//! Measured at `2bb1739` (macOS arm64, hexdbg-ui's `corpus/Sample`, stopped at a breakpoint):
//! the adapter's stdin closing, `SIGTERM` and `SIGKILL` all left the program running and
//! suspended, the debugger it waited for gone. The runtime does not notice its debugger go:
//! its transport is a pair of FIFOs, and a stopped runtime is not reading them.

/// The signals a debugger is asked to end by, as DAP's `disconnect` would end it: `SIGTERM`
/// (what a client's `kill()` sends -- VS Code's, Node's), `SIGINT` (Ctrl+C in a terminal) and
/// `SIGHUP` (the terminal closed). `on_signal` runs on a thread of its own, once per signal
/// received, with the signal's number; the process is not ended by the signal itself.
///
/// A handler, not a blocked mask read by `sigwait`: a mask is inherited by every process
/// this one starts, and the debuggee would not end on Ctrl+C or `kill` again. A handler is
/// reset to the default by `exec`. The handler only writes the signal's number to a socket
/// (async-signal-safe); the thread reading it does the rest.
#[cfg(unix)]
pub fn on_termination_signals(on_signal: impl Fn(i32) + Send + 'static) -> std::io::Result<()> {
    use std::ffi::c_int;
    use std::io::Read;
    use std::os::fd::IntoRawFd;
    use std::sync::atomic::{AtomicI32, Ordering};

    static WRITE_END: AtomicI32 = AtomicI32::new(-1);
    extern "C" {
        fn signal(sig: c_int, handler: usize) -> usize;
        fn write(fd: c_int, buf: *const u8, count: usize) -> isize;
    }
    extern "C" fn handler(sig: c_int) {
        let fd = WRITE_END.load(Ordering::Relaxed);
        if fd >= 0 {
            let byte = sig as u8;
            // SAFETY: `write` is async-signal-safe; a full socket drops the byte, and a
            // signal already queued says the same thing.
            unsafe { write(fd, &byte, 1) };
        }
    }
    let (mut read_end, write_end) = std::os::unix::net::UnixStream::pair()?;
    write_end.set_nonblocking(true)?;
    WRITE_END.store(write_end.into_raw_fd(), Ordering::Relaxed);
    std::thread::Builder::new().name("hexdbg-signals".into()).spawn(move || {
        let mut byte = [0u8; 1];
        while read_end.read_exact(&mut byte).is_ok() {
            on_signal(i32::from(byte[0]));
        }
    })?;
    const SIGHUP: c_int = 1;
    const SIGINT: c_int = 2;
    const SIGTERM: c_int = 15;
    for sig in [SIGHUP, SIGINT, SIGTERM] {
        // SAFETY: installing a handler that only writes to a descriptor it owns.
        unsafe { signal(sig, handler as extern "C" fn(c_int) as usize) };
    }
    Ok(())
}

/// Ignore the signals a terminal sends a whole process group (`SIGINT`, `SIGHUP`): the
/// watchdog's (`hexdbg --watchdog`), which must outlive a Ctrl+C that its adapter answers by
/// ending the session itself.
#[cfg(unix)]
pub fn ignore_terminal_signals() {
    use std::ffi::c_int;
    extern "C" {
        fn signal(sig: c_int, handler: usize) -> usize;
    }
    const SIG_IGN: usize = 1;
    for sig in [1, 2] {
        // SAFETY: setting a disposition; nothing is called.
        unsafe { signal(sig, SIG_IGN) };
    }
}

/// Mark every descriptor this process holds beyond its standard streams close-on-exec
/// (`icordebug::proc::inherit_only_stdio`), before it starts a process that must hold none
/// of a debuggee's: mscordbi leaves its transport FIFOs inheritable.
pub fn inherit_only_stdio() {
    icordebug::proc::inherit_only_stdio()
}

/// Who a process is, beyond its pid, which the system hands out again once a process has
/// gone: its start time, in the system's own units (Linux: clock ticks since boot,
/// `/proc/<pid>/stat` field 22; macOS: microseconds, `proc_pidinfo`). `None` for a process
/// that is not running (gone, or a zombie), and on a system this is not built for.
pub fn process_identity(pid: u32) -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let rest = stat.rsplit_once(')')?.1;
        let mut fields = rest.split_whitespace();
        // Field 3 (the state) is the first after the name; 22 is the start time.
        if fields.next()? == "Z" {
            return None;
        }
        return fields.nth(18)?.parse().ok();
    }
    #[cfg(target_os = "macos")]
    {
        let info = crate::children::libproc::bsd_info(pid)?;
        if info.pbi_status == crate::children::libproc::SZOMB {
            return None;
        }
        return Some(info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec);
    }
    #[allow(unreachable_code)]
    {
        let _ = pid;
        None
    }
}

/// End `pid` with `SIGKILL` if it is still the process `identity` named; whether it was.
/// The check and the kill are two calls, so a process that exits between them and whose
/// pid is taken again in that window would be killed in its place: the window is one system
/// call wide, and the pid has to come round the whole pid space within it.
#[cfg(unix)]
pub fn kill_if_same(pid: u32, identity: u64) -> bool {
    use std::ffi::c_int;
    extern "C" {
        fn kill(pid: c_int, sig: c_int) -> c_int;
    }
    if pid == 0 || process_identity(pid) != Some(identity) {
        return false;
    }
    const SIGKILL: c_int = 9;
    // SAFETY: a signal to a process checked to be the one meant.
    unsafe { kill(pid as c_int, SIGKILL) == 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn a_process_is_known_by_its_start_and_is_killed_only_while_it_is_the_same() {
        let mut child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        let pid = child.id();
        let identity = process_identity(pid).expect("a running process has an identity");
        assert_eq!(process_identity(pid), Some(identity), "the identity is stable");
        assert!(!kill_if_same(pid, identity.wrapping_add(1)), "another start time is another process");
        assert!(child.try_wait().unwrap().is_none(), "and it was not killed");
        assert!(kill_if_same(pid, identity));
        let status = child.wait().unwrap();
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(status.signal(), Some(9));
        assert_eq!(process_identity(pid), None, "a process that is gone has none");
    }
}

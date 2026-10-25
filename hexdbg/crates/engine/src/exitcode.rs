//! The exit code of a launched program on Linux and macOS.
//!
//! dbgshim forks the debuggee, so the status is the parent's to reap, and the PAL inside
//! dbgshim and mscordbi reaps it with `waitpid` when it notices the process is gone -- the
//! status goes nowhere this engine can ask for, and ICorDebug's `ExitProcess` carries none.
//!
//! Linux: netcoredbg's answer (`src/debugger/waitpid.cpp`, MIT, Samsung) is to define
//! `waitpid` in the debugger's own executable: the dynamic linker binds the PAL's calls to the
//! executable's definition first, which forwards to libc's (`RTLD_NEXT`) and keeps the
//! status of the one pid it tracks. The same here, with the symbol exported from each binary
//! that links the engine (`hexdbg`'s `build.rs`, the engine's for its tests).
//!
//! macOS: the two-level namespace binds dbgshim's call to libSystem's `waitpid` however the
//! executable spells it, so the status is taken from the kernel instead: a kqueue
//! `EVFILT_PROC` filter with `NOTE_EXIT | NOTE_EXITSTATUS` on the pid, which carries the wait
//! status in its event and is valid because the debuggee is this process's own child. It does
//! not race the PAL's reap; the event is posted at the exit, whoever reaps.
//!
//! Windows has `GetExitCodeProcess`. A process killed by a signal answers 128 plus the
//! signal, the shell's convention and .NET's `Process.ExitCode`'s on Unix (netcoredbg
//! answers 1).

use std::collections::HashMap;
use std::ffi::c_int;
#[cfg(target_os = "linux")]
use std::ffi::{c_char, c_void};
use std::sync::Mutex;
#[cfg(target_os = "linux")]
use std::sync::OnceLock;

#[cfg(target_os = "linux")]
type WaitPid = unsafe extern "C" fn(c_int, *mut c_int, c_int) -> c_int;

#[cfg(target_os = "linux")]
extern "C" {
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

/// glibc's and musl's `RTLD_NEXT`.
#[cfg(target_os = "linux")]
const RTLD_NEXT: *mut c_void = -1isize as *mut c_void;

#[cfg(target_os = "linux")]
static REAL: OnceLock<usize> = OnceLock::new();
/// The pids whose status is kept, each with its exit code once reaped. A map, not one pid:
/// one process can hold several sessions at once (an engine test file's tests run in
/// parallel), and a single slot answered one session with another's code (measured: 137, a
/// killed neighbour's, for a program that returned 0).
static TRACKED: Mutex<Option<HashMap<i32, Option<i32>>>> = Mutex::new(None);

#[cfg(target_os = "linux")]
fn real() -> WaitPid {
    let f = *REAL.get_or_init(|| unsafe { dlsym(RTLD_NEXT, c"waitpid".as_ptr()) } as usize);
    assert!(f != 0, "libc's waitpid not found");
    unsafe { std::mem::transmute::<usize, WaitPid>(f) }
}

/// Keep the status of `pid`, the process a launch just created (still suspended, so alive).
pub(crate) fn track(pid: u32) {
    // Referenced here so the definition is linked into every binary that launches.
    #[cfg(target_os = "linux")]
    let _keep: unsafe extern "C" fn(c_int, *mut c_int, c_int) -> c_int = waitpid;
    TRACKED.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert_with(HashMap::new).insert(pid as i32, None);
    #[cfg(target_os = "macos")]
    kqueue::watch(pid);
}

/// The exit code a wait status `s` encodes (WIFEXITED / WEXITSTATUS, WIFSIGNALED / WTERMSIG,
/// as glibc and the BSDs spell them), or `None` for a stop.
fn decode(s: c_int) -> Option<c_int> {
    if s & 0x7f == 0 {
        Some((s >> 8) & 0xff)
    } else if ((s & 0x7f) + 1) as i8 >> 1 > 0 {
        Some(128 + (s & 0x7f))
    } else {
        None
    }
}

/// `pid`'s exit code, when it has been reaped; asked once, it is forgotten.
pub(crate) fn exit_code(pid: u32) -> Option<i32> {
    let mut tracked = TRACKED.lock().unwrap_or_else(|p| p.into_inner());
    let map = tracked.as_mut()?;
    let code = (*map.get(&(pid as i32))?)?;
    map.remove(&(pid as i32));
    Some(code)
}

/// The `waitpid` every caller in this process gets, the PAL's included: libc's, with the
/// tracked pid's status kept on the way out.
///
/// # Safety
/// As libc's `waitpid`.
#[cfg(target_os = "linux")]
#[no_mangle]
pub unsafe extern "C" fn waitpid(pid: c_int, status: *mut c_int, options: c_int) -> c_int {
    let mut own = 0;
    let out = if status.is_null() { &mut own as *mut c_int } else { status };
    let reaped = real()(pid, out, options);
    if reaped > 0 {
        if let Some(code) = decode(*out) {
            // `try_lock`: never block inside a libc call another thread may be making while
            // this one holds the lock (a fork's child, a signal-driven reap).
            // The holder of the lock only inserts or removes an entry, so a short spin finds it
            // free; a status lost to a longer hold reads as 0, as before this module.
            for _ in 0..10_000 {
                if let Ok(mut tracked) = TRACKED.try_lock() {
                    if let Some(slot) = tracked.as_mut().and_then(|m| m.get_mut(&reaped)) {
                        *slot = Some(code);
                    }
                    break;
                }
                std::hint::spin_loop();
            }
        }
    }
    reaped
}

/// macOS: one thread per launched pid, blocked in `kevent` until the pid exits.
#[cfg(target_os = "macos")]
mod kqueue {
    use std::ffi::{c_int, c_void};

    /// `<sys/event.h>`'s `struct kevent` (the 64-bit layout).
    #[repr(C)]
    struct KEvent {
        ident: usize,
        filter: i16,
        flags: u16,
        fflags: u32,
        data: isize,
        udata: *mut c_void,
    }

    const EVFILT_PROC: i16 = -5;
    const EV_ADD: u16 = 0x0001;
    const EV_ONESHOT: u16 = 0x0010;
    const EV_ERROR: u16 = 0x4000;
    const NOTE_EXIT: u32 = 0x8000_0000;
    const NOTE_EXITSTATUS: u32 = 0x0400_0000;

    extern "C" {
        fn kqueue() -> c_int;
        fn kevent(kq: c_int, changes: *const KEvent, nchanges: c_int, events: *mut KEvent, nevents: c_int, timeout: *const c_void) -> c_int;
        fn close(fd: c_int) -> c_int;
    }

    /// Register for `pid`'s exit here, before returning, so the filter is in place while the
    /// process is still suspended; the wait itself is on a thread.
    pub(super) fn watch(pid: u32) {
        let kq = unsafe { kqueue() };
        if kq < 0 {
            return;
        }
        let change = KEvent { ident: pid as usize, filter: EVFILT_PROC, flags: EV_ADD | EV_ONESHOT, fflags: NOTE_EXIT | NOTE_EXITSTATUS, data: 0, udata: std::ptr::null_mut() };
        if unsafe { kevent(kq, &change, 1, std::ptr::null_mut(), 0, std::ptr::null()) } < 0 {
            unsafe { close(kq) };
            return;
        }
        let spawned = std::thread::Builder::new().name("hexdbg-exitcode".into()).spawn(move || {
            let mut event = KEvent { ident: 0, filter: 0, flags: 0, fflags: 0, data: 0, udata: std::ptr::null_mut() };
            let n = loop {
                let n = unsafe { kevent(kq, std::ptr::null(), 0, &mut event, 1, std::ptr::null()) };
                // EINTR: wait again.
                if n >= 0 || std::io::Error::last_os_error().raw_os_error() != Some(4) {
                    break n;
                }
            };
            unsafe { close(kq) };
            if n == 1 && event.flags & EV_ERROR == 0 && event.fflags & NOTE_EXIT != 0 {
                if let Some(code) = super::decode(event.data as c_int) {
                    if let Some(slot) = super::TRACKED.lock().unwrap_or_else(|p| p.into_inner()).as_mut().and_then(|m| m.get_mut(&(pid as i32))) {
                        *slot = Some(code);
                    }
                }
            }
        });
        if spawned.is_err() {
            unsafe { close(kq) };
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    #[cfg(target_os = "linux")]
    fn a_tracked_child_keeps_its_exit_code() {
        let child = std::process::Command::new("sh").args(["-c", "exit 7"]).spawn().unwrap();
        super::track(child.id());
        let mut status = 0;
        let pid = unsafe { super::waitpid(child.id() as i32, &mut status, 0) };
        assert_eq!(pid, child.id() as i32);
        let other = std::process::Command::new("sh").args(["-c", "kill -TERM $$"]).spawn().unwrap();
        super::track(other.id());
        unsafe { super::waitpid(other.id() as i32, &mut status, 0) };
        // Each process its own code, whichever was reaped last.
        assert_eq!(super::exit_code(child.id()), Some(7));
        assert_eq!(super::exit_code(other.id()), Some(128 + 15));
    }

    /// macOS: the kernel's status for the pid, whoever reaps it (here the test, as the PAL
    /// would).
    #[test]
    #[cfg(target_os = "macos")]
    fn a_tracked_child_keeps_its_exit_code() {
        use std::time::{Duration, Instant};
        let mut child = std::process::Command::new("sh").args(["-c", "sleep 0.2; exit 7"]).spawn().unwrap();
        super::track(child.id());
        let mut other = std::process::Command::new("sh").args(["-c", "sleep 0.2; kill -TERM $$"]).spawn().unwrap();
        super::track(other.id());
        child.wait().unwrap();
        other.wait().unwrap();
        let read = |pid: u32| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                if let Some(code) = super::exit_code(pid) {
                    return Some(code);
                }
                if Instant::now() >= deadline {
                    return None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        assert_eq!(read(child.id()), Some(7));
        assert_eq!(read(other.id()), Some(128 + 15));
    }
}

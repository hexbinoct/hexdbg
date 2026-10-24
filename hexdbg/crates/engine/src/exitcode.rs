//! The exit code of a launched program on Linux.
//!
//! dbgshim forks the debuggee, so the status is the parent's to reap, and the PAL inside
//! dbgshim and mscordbi reaps it with `waitpid` when it notices the process is gone -- the
//! status goes nowhere this engine can ask for, and ICorDebug's `ExitProcess` carries none.
//! netcoredbg's answer (`src/debugger/waitpid.cpp`, MIT, Samsung) is to define `waitpid`
//! in the debugger's own executable: the dynamic linker binds the PAL's calls to the
//! executable's definition first, which forwards to libc's (`RTLD_NEXT`) and keeps the
//! status of the one pid it tracks. The same here, with the symbol exported from each binary
//! that links the engine (`hexdbg`'s `build.rs`, the engine's for its tests).
//!
//! Linux only: macOS's two-level namespace binds dbgshim's call to libSystem's `waitpid`
//! however the executable spells it, and Windows has `GetExitCodeProcess`. A process killed
//! by a signal answers 128 plus the signal, the shell's convention and .NET's
//! `Process.ExitCode`'s on Unix (netcoredbg answers 1).

use std::ffi::{c_char, c_int, c_void};
use std::sync::atomic::{AtomicI32, AtomicI64, Ordering};
use std::sync::OnceLock;

type WaitPid = unsafe extern "C" fn(c_int, *mut c_int, c_int) -> c_int;

extern "C" {
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

/// glibc's and musl's `RTLD_NEXT`.
const RTLD_NEXT: *mut c_void = -1isize as *mut c_void;

static REAL: OnceLock<usize> = OnceLock::new();
/// The pid whose status is kept; 0 for none.
static TRACKED: AtomicI32 = AtomicI32::new(0);
/// Its exit code once reaped: the code in the low 32 bits, bit 32 set when known.
static CODE: AtomicI64 = AtomicI64::new(0);
const KNOWN: i64 = 1 << 32;

fn real() -> WaitPid {
    let f = *REAL.get_or_init(|| unsafe { dlsym(RTLD_NEXT, c"waitpid".as_ptr()) } as usize);
    assert!(f != 0, "libc's waitpid not found");
    unsafe { std::mem::transmute::<usize, WaitPid>(f) }
}

/// Keep the status of `pid`, the process a launch just created.
pub(crate) fn track(pid: u32) {
    // Referenced here so the definition is linked into every binary that launches.
    let _keep: unsafe extern "C" fn(c_int, *mut c_int, c_int) -> c_int = waitpid;
    CODE.store(0, Ordering::SeqCst);
    TRACKED.store(pid as i32, Ordering::SeqCst);
}

/// The tracked process's exit code, when it has been reaped.
pub(crate) fn exit_code() -> Option<i32> {
    let v = CODE.load(Ordering::SeqCst);
    (v & KNOWN != 0).then_some(v as i32)
}

/// The `waitpid` every caller in this process gets, the PAL's included: libc's, with the
/// tracked pid's status kept on the way out.
///
/// # Safety
/// As libc's `waitpid`.
#[no_mangle]
pub unsafe extern "C" fn waitpid(pid: c_int, status: *mut c_int, options: c_int) -> c_int {
    let mut own = 0;
    let out = if status.is_null() { &mut own as *mut c_int } else { status };
    let reaped = real()(pid, out, options);
    let tracked = TRACKED.load(Ordering::SeqCst);
    if reaped > 0 && reaped == tracked {
        let s = *out;
        // WIFEXITED / WEXITSTATUS, WIFSIGNALED / WTERMSIG, as glibc spells them.
        let code = if s & 0x7f == 0 {
            Some((s >> 8) & 0xff)
        } else if ((s & 0x7f) + 1) as i8 >> 1 > 0 {
            Some(128 + (s & 0x7f))
        } else {
            None
        };
        if let Some(code) = code {
            CODE.store(KNOWN | i64::from(code as u32), Ordering::SeqCst);
        }
    }
    reaped
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_tracked_child_keeps_its_exit_code() {
        let child = std::process::Command::new("sh").args(["-c", "exit 7"]).spawn().unwrap();
        super::track(child.id());
        let mut status = 0;
        let pid = unsafe { super::waitpid(child.id() as i32, &mut status, 0) };
        assert_eq!(pid, child.id() as i32);
        assert_eq!(super::exit_code(), Some(7));
        let child = std::process::Command::new("sh").args(["-c", "kill -TERM $$"]).spawn().unwrap();
        super::track(child.id());
        unsafe { super::waitpid(child.id() as i32, &mut status, 0) };
        assert_eq!(super::exit_code(), Some(128 + 15));
    }
}

//! Host facts a debugger needs that are not ICorDebug: which file is the CoreCLR inside a
//! given process (attach needs its path), anonymous pipes, and swapping this process's
//! standard handles around a `CreateProcessForLaunch` call so the child inherits pipes
//! instead of the DAP channel.
//!
//! `find_coreclr` is ported from the spike with its macOS lessons intact (`NEXT.md`
//! hard-won fact 6): *not loaded yet* and *cannot look* are different answers.

use std::fs::File;
use std::time::{Duration, Instant};

/// The CoreCLR module mapped in `pid` now, if any: one look, no wait.
pub fn find_coreclr(pid: u32) -> Option<String> {
    imp::find_coreclr(pid)
}

/// The runtime has to be up before ICorDebug can attach. Poll the process's module list
/// rather than guessing a sleep duration.
pub fn wait_for_coreclr(pid: u32, timeout: Duration) -> Option<String> {
    let started = Instant::now();
    while started.elapsed() < timeout {
        if let Some(path) = imp::find_coreclr(pid) {
            return Some(path);
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    None
}

/// The two ends of an anonymous pipe, as `File`s.
pub struct Pipe {
    pub read: File,
    pub write: File,
}

/// Create a pipe for a child's stdout or stderr: its `write` end is the child's, handed on
/// by [`StdioSwap`]. On Windows that end is inheritable and the `read` end is not; on Unix
/// neither is (close-on-exec), since the child gets a `dup2` copy on its standard stream.
pub fn pipe_for_child_output() -> std::io::Result<Pipe> {
    imp::pipe(true)
}

/// Create a pipe for a child's stdin: its `read` end is the child's, as for
/// [`pipe_for_child_output`].
pub fn pipe_for_child_input() -> std::io::Result<Pipe> {
    imp::pipe(false)
}

/// While alive, this process's stdin/stdout/stderr are the given files, so a child created
/// meanwhile inherits them. Restored on drop. `CreateProcessForLaunch` takes no handles,
/// so this is how netcoredbg and we hand the debuggee its pipes; our own stdout is the DAP
/// channel and a debuggee that inherited it would corrupt the protocol on its first
/// `Console.WriteLine`.
pub struct StdioSwap {
    _guard: imp::StdioGuard,
}

impl StdioSwap {
    pub fn install(stdin: &File, stdout: &File, stderr: &File) -> std::io::Result<Self> {
        Ok(Self { _guard: imp::StdioGuard::install(stdin, stdout, stderr)? })
    }
}

/// Unix: mark every descriptor of this process above stderr close-on-exec, so a child
/// created next inherits its standard streams and nothing else. Call it after
/// [`StdioSwap::install`], immediately before the create.
///
/// The descriptors are not ours to close, only ours not to hand on. The one that made this
/// necessary is mscordbi's: its Unix transport opens the debuggee's
/// `clr-debug-pipe-<pid>-<key>-{in,out}` FIFOs with a bare `open` (no `O_CLOEXEC`) and never
/// closes them -- `TwoWayPipe::Disconnect` (`debug-pal/unix/twowaypipe.cpp`, v10.0.13) only
/// unlinks the names, where the Windows one closes its handles -- so each session leaves two
/// descriptors open in the debugger for good, and without this every later debuggee inherited
/// every earlier session's pair (measured 2026-10-31, linux-x64: the fourth debuggee of one
/// process held six, `tests/inherited.rs`). Closing them is not sound: mscordbi still owns
/// the numbers, and a close of a number since reused would close someone else's file.
/// Close-on-exec changes nothing for their owner. The flag is set without reading it first,
/// because `FD_CLOEXEC` is the only descriptor flag; a number closed and reused by another
/// thread meanwhile is marked too, which is the intent for that file as well. Anything a
/// thread opens between this call and the fork is not covered; this process's own pipes are
/// made close-on-exec from the start ([`pipe_for_child_output`]) and reach the child as
/// `dup2` copies, which never carry the flag.
///
/// Windows has nothing to do: a child inherits only handles made inheritable, and the
/// transport there is not this one.
pub fn inherit_only_stdio() {
    imp::inherit_only_stdio()
}

// ---------------------------------------------------------------------------- Windows
#[cfg(windows)]
mod imp {
    #![allow(non_snake_case, non_camel_case_types)]

    use std::ffi::c_void;
    use std::fs::File;
    use std::os::windows::io::{AsRawHandle, FromRawHandle};

    use crate::wide::from_wide;

    const TH32CS_SNAPMODULE: u32 = 0x0000_0008;
    const MAX_MODULE_NAME32: usize = 255;
    const MAX_PATH: usize = 260;
    const INVALID_HANDLE_VALUE: *mut c_void = -1isize as *mut c_void;
    const HANDLE_FLAG_INHERIT: u32 = 1;
    const STD_INPUT_HANDLE: u32 = -10i32 as u32;
    const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
    const STD_ERROR_HANDLE: u32 = -12i32 as u32;

    #[repr(C)]
    struct MODULEENTRY32W {
        dwSize: u32,
        th32ModuleID: u32,
        th32ProcessID: u32,
        GlblcntUsage: u32,
        ProccntUsage: u32,
        modBaseAddr: *mut u8,
        modBaseSize: u32,
        hModule: *mut c_void,
        szModule: [u16; MAX_MODULE_NAME32 + 1],
        szExePath: [u16; MAX_PATH],
    }

    #[repr(C)]
    struct SECURITY_ATTRIBUTES {
        nLength: u32,
        lpSecurityDescriptor: *mut c_void,
        bInheritHandle: i32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateToolhelp32Snapshot(dwFlags: u32, th32ProcessID: u32) -> *mut c_void;
        fn Module32FirstW(hSnapshot: *mut c_void, lpme: *mut MODULEENTRY32W) -> i32;
        fn Module32NextW(hSnapshot: *mut c_void, lpme: *mut MODULEENTRY32W) -> i32;
        fn CloseHandle(hObject: *mut c_void) -> i32;
        fn CreatePipe(
            hReadPipe: *mut *mut c_void,
            hWritePipe: *mut *mut c_void,
            lpPipeAttributes: *const SECURITY_ATTRIBUTES,
            nSize: u32,
        ) -> i32;
        fn SetHandleInformation(hObject: *mut c_void, dwMask: u32, dwFlags: u32) -> i32;
        fn GetStdHandle(nStdHandle: u32) -> *mut c_void;
        fn SetStdHandle(nStdHandle: u32, hHandle: *mut c_void) -> i32;
    }

    pub fn find_coreclr(pid: u32) -> Option<String> {
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE, pid);
            if snapshot == INVALID_HANDLE_VALUE || snapshot.is_null() {
                return None;
            }
            let mut entry: MODULEENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<MODULEENTRY32W>() as u32;

            let mut ok = Module32FirstW(snapshot, &mut entry);
            let mut found = None;
            while ok != 0 {
                if from_wide(&entry.szModule).eq_ignore_ascii_case("coreclr.dll") {
                    found = Some(from_wide(&entry.szExePath));
                    break;
                }
                ok = Module32NextW(snapshot, &mut entry);
            }
            CloseHandle(snapshot);
            found
        }
    }

    pub fn pipe(child_gets_write_end: bool) -> std::io::Result<super::Pipe> {
        unsafe {
            let sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: std::ptr::null_mut(),
                bInheritHandle: 1,
            };
            let (mut r, mut w) = (std::ptr::null_mut(), std::ptr::null_mut());
            if CreatePipe(&mut r, &mut w, &sa, 0) == 0 {
                return Err(std::io::Error::last_os_error());
            }
            // Only the child's end stays inheritable.
            let ours = if child_gets_write_end { r } else { w };
            if SetHandleInformation(ours, HANDLE_FLAG_INHERIT, 0) == 0 {
                let e = std::io::Error::last_os_error();
                CloseHandle(r);
                CloseHandle(w);
                return Err(e);
            }
            Ok(super::Pipe { read: File::from_raw_handle(r), write: File::from_raw_handle(w) })
        }
    }

    pub fn inherit_only_stdio() {}

    pub struct StdioGuard {
        saved: [*mut c_void; 3],
    }

    impl StdioGuard {
        pub fn install(stdin: &File, stdout: &File, stderr: &File) -> std::io::Result<Self> {
            let ids = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE];
            let new = [
                stdin.as_raw_handle() as *mut c_void,
                stdout.as_raw_handle() as *mut c_void,
                stderr.as_raw_handle() as *mut c_void,
            ];
            let mut saved = [std::ptr::null_mut(); 3];
            unsafe {
                for (i, id) in ids.iter().enumerate() {
                    saved[i] = GetStdHandle(*id);
                }
                for (i, id) in ids.iter().enumerate() {
                    if SetStdHandle(*id, new[i]) == 0 {
                        let e = std::io::Error::last_os_error();
                        for (j, id) in ids.iter().enumerate().take(i) {
                            SetStdHandle(*id, saved[j]);
                        }
                        return Err(e);
                    }
                }
            }
            Ok(Self { saved })
        }
    }

    impl Drop for StdioGuard {
        fn drop(&mut self) {
            unsafe {
                SetStdHandle(STD_INPUT_HANDLE, self.saved[0]);
                SetStdHandle(STD_OUTPUT_HANDLE, self.saved[1]);
                SetStdHandle(STD_ERROR_HANDLE, self.saved[2]);
            }
        }
    }
}

// ---------------------------------------------------------------------------- Unix
#[cfg(unix)]
mod imp {
    use std::fs::File;
    use std::os::unix::io::{AsRawFd, FromRawFd};

    extern "C" {
        #[link_name = "pipe"]
        fn libc_pipe(fds: *mut i32) -> i32;
        fn fcntl(fd: i32, cmd: i32, ...) -> i32;
        fn dup(fd: i32) -> i32;
        fn dup2(oldfd: i32, newfd: i32) -> i32;
        fn close(fd: i32) -> i32;
        fn sysconf(name: i32) -> std::ffi::c_long;
    }
    #[cfg(target_os = "linux")]
    const SC_OPEN_MAX: i32 = 4;
    #[cfg(not(target_os = "linux"))]
    const SC_OPEN_MAX: i32 = 5;
    const F_GETFD: i32 = 1;
    const F_SETFD: i32 = 2;
    const FD_CLOEXEC: i32 = 1;

    unsafe fn set_cloexec(fd: i32, on: bool) -> std::io::Result<()> {
        let flags = fcntl(fd, F_GETFD);
        if flags < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let flags = if on { flags | FD_CLOEXEC } else { flags & !FD_CLOEXEC };
        if fcntl(fd, F_SETFD, flags) < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn pipe(child_gets_write_end: bool) -> std::io::Result<super::Pipe> {
        unsafe {
            let mut fds = [0i32; 2];
            if libc_pipe(fds.as_mut_ptr()) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            // Both ends close-on-exec, the child's too: it receives its end as a `dup2` copy
            // onto 0, 1 or 2 (`StdioGuard`), which never carries the flag. An inheritable
            // original was a second copy in our child at its own number, and in any other
            // child created meanwhile -- a concurrent launch's, which then held this pipe open.
            let _ = child_gets_write_end;
            let pipe = super::Pipe { read: File::from_raw_fd(fds[0]), write: File::from_raw_fd(fds[1]) };
            set_cloexec(fds[0], true)?;
            set_cloexec(fds[1], true)?;
            Ok(pipe)
        }
    }

    /// Every open descriptor number above 2. `/proc/self/fd` on Linux, `/dev/fd` on macOS;
    /// listed whole before any is touched (the listing's own descriptor is among them, and
    /// closed by then). Without a listing, every number below the descriptor limit.
    fn open_descriptors() -> Vec<i32> {
        let dir = if cfg!(target_os = "linux") { "/proc/self/fd" } else { "/dev/fd" };
        match std::fs::read_dir(dir) {
            Ok(entries) => entries.flatten().filter_map(|e| e.file_name().to_str()?.parse::<i32>().ok()).filter(|&fd| fd > 2).collect(),
            Err(_) => {
                let max = unsafe { sysconf(SC_OPEN_MAX) };
                let max = if max <= 0 { 1024 } else { max.min(65536) as i32 };
                (3..max).collect()
            }
        }
    }

    pub fn inherit_only_stdio() {
        for fd in open_descriptors() {
            // EBADF for a number no longer open (the listing's own) is the only expected
            // failure, and nothing to act on.
            unsafe {
                fcntl(fd, F_SETFD, FD_CLOEXEC);
            }
        }
    }

    pub struct StdioGuard {
        saved: [i32; 3],
    }

    impl StdioGuard {
        pub fn install(stdin: &File, stdout: &File, stderr: &File) -> std::io::Result<Self> {
            let new = [stdin.as_raw_fd(), stdout.as_raw_fd(), stderr.as_raw_fd()];
            let mut saved = [-1; 3];
            unsafe {
                for i in 0..3 {
                    saved[i] = dup(i as i32);
                    if saved[i] < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    set_cloexec(saved[i], true)?;
                    if dup2(new[i], i as i32) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                }
            }
            Ok(Self { saved })
        }
    }

    impl Drop for StdioGuard {
        fn drop(&mut self) {
            unsafe {
                for i in 0..3 {
                    dup2(self.saved[i], i as i32);
                    close(self.saved[i]);
                }
            }
        }
    }

    #[cfg(target_os = "linux")]
    pub fn find_coreclr(pid: u32) -> Option<String> {
        let maps = std::fs::read_to_string(format!("/proc/{pid}/maps")).ok()?;
        maps.lines()
            .filter_map(|line| line.split_whitespace().nth(5))
            .find(|path| std::path::Path::new(path).file_name().is_some_and(|f| f == "libcoreclr.so"))
            .map(str::to_string)
    }

    /// macOS has no `/proc`, and the dyld image-list APIs only describe the *calling*
    /// process, so this shells out to `lsof` for a process we may not own and falls back to
    /// the newest installed runtime only when `lsof` cannot run at all.
    ///
    /// "Not loaded yet" must stay distinct from "cannot look": the caller polls on `None`,
    /// so answering the first poll with a guess from disk defeats the wait and hands
    /// `CreateVersionStringFromModule` a runtime that is not in that process (0x80070002).
    /// That cost an hour on the Mac's first run (`ROADMAP.md` §6.9).
    #[cfg(target_os = "macos")]
    pub fn find_coreclr(pid: u32) -> Option<String> {
        match lsof_coreclr(pid) {
            Ok(found) => found,
            Err(()) => installed_coreclr(),
        }
    }

    #[cfg(target_os = "macos")]
    fn lsof_coreclr(pid: u32) -> Result<Option<String>, ()> {
        let out = std::process::Command::new("lsof")
            .args(["-p", &pid.to_string(), "-Fn"])
            .output()
            .map_err(|_| ())?;
        Ok(out
            .stdout
            .split(|b| *b == b'\n')
            .filter_map(|line| line.strip_prefix(b"n"))
            .map(String::from_utf8_lossy)
            .find(|path| path.ends_with("libcoreclr.dylib"))
            .map(|path| path.into_owned()))
    }

    #[cfg(target_os = "macos")]
    fn installed_coreclr() -> Option<String> {
        use std::path::{Path, PathBuf};
        let mut roots = vec![PathBuf::from("/usr/local/share/dotnet")];
        if let Some(home) = std::env::var_os("HOME") {
            roots.push(PathBuf::from(home).join(".dotnet"));
        }
        if let Some(root) = std::env::var_os("DOTNET_ROOT") {
            roots.push(PathBuf::from(root));
        }
        let mut found: Vec<PathBuf> = Vec::new();
        for root in roots {
            let shared = root.join("shared").join("Microsoft.NETCore.App");
            let Ok(entries) = std::fs::read_dir(&shared) else { continue };
            for entry in entries.flatten() {
                let candidate = entry.path().join("libcoreclr.dylib");
                if candidate.is_file() {
                    found.push(candidate);
                }
            }
        }
        fn version_key(path: &Path) -> Vec<u64> {
            path.parent()
                .and_then(|dir| dir.file_name())
                .map(|name| {
                    name.to_string_lossy()
                        .split(|c: char| !c.is_ascii_digit())
                        .filter_map(|part| part.parse().ok())
                        .collect()
                })
                .unwrap_or_default()
        }
        // Numeric, per component: a lexical sort lets the root decide instead of the
        // version, and "10" sorts before "8" as text anyway.
        found.sort_by_key(|path| version_key(path));
        found.pop().map(|p| p.to_string_lossy().into_owned())
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    pub fn find_coreclr(_pid: u32) -> Option<String> {
        unimplemented!("module enumeration is implemented for Windows, Linux and macOS")
    }
}

//! Host bits the spike needs directly: finding the CoreCLR module inside the debuggee, and
//! this process's peak RSS.
//!
//! This is the only platform-specific file in the arm, and nothing in it is on the measured
//! path — it runs once at startup and once at the end. Declared by hand rather than pulled
//! from `windows-sys` / `libc`, partly because it is four functions and partly because the
//! Rust arm is an exercise in seeing what the binding layer actually costs.

use std::time::{Duration, Instant};

/// The runtime has to be up before ICorDebug can attach. Poll the child's module list
/// rather than guessing a sleep duration (RUST-ARM.md step 1).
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

pub fn peak_working_set_bytes() -> u64 {
    imp::peak_rss_bytes()
}

// ---------------------------------------------------------------------------- Windows
#[cfg(windows)]
mod imp {
    #![allow(non_snake_case, non_camel_case_types)]

    use std::ffi::c_void;

    use crate::wide::from_wide;

    const TH32CS_SNAPMODULE: u32 = 0x0000_0008;
    const MAX_MODULE_NAME32: usize = 255;
    const MAX_PATH: usize = 260;
    const INVALID_HANDLE_VALUE: *mut c_void = -1isize as *mut c_void;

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
    struct PROCESS_MEMORY_COUNTERS {
        cb: u32,
        PageFaultCount: u32,
        PeakWorkingSetSize: usize,
        WorkingSetSize: usize,
        QuotaPeakPagedPoolUsage: usize,
        QuotaPagedPoolUsage: usize,
        QuotaPeakNonPagedPoolUsage: usize,
        QuotaNonPagedPoolUsage: usize,
        PagefileUsage: usize,
        PeakPagefileUsage: usize,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateToolhelp32Snapshot(dwFlags: u32, th32ProcessID: u32) -> *mut c_void;
        fn Module32FirstW(hSnapshot: *mut c_void, lpme: *mut MODULEENTRY32W) -> i32;
        fn Module32NextW(hSnapshot: *mut c_void, lpme: *mut MODULEENTRY32W) -> i32;
        fn CloseHandle(hObject: *mut c_void) -> i32;
        fn GetCurrentProcess() -> *mut c_void;
        fn K32GetProcessMemoryInfo(
            Process: *mut c_void,
            ppsmemCounters: *mut PROCESS_MEMORY_COUNTERS,
            cb: u32,
        ) -> i32;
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

    pub fn peak_rss_bytes() -> u64 {
        unsafe {
            let mut counters: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
            counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
            if K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) == 0 {
                return 0;
            }
            counters.PeakWorkingSetSize as u64
        }
    }
}

// ---------------------------------------------------------------------------- Linux
#[cfg(target_os = "linux")]
mod imp {
    /// `/proc/<pid>/maps` is the module list. Mapped files are the last field of each line,
    /// so the first mapping of libcoreclr.so gives the path CreateVersionStringFromModule
    /// wants.
    pub fn find_coreclr(pid: u32) -> Option<String> {
        let maps = std::fs::read_to_string(format!("/proc/{pid}/maps")).ok()?;
        maps.lines()
            .filter_map(|line| line.split_whitespace().nth(5))
            .find(|path| {
                std::path::Path::new(path)
                    .file_name()
                    .is_some_and(|f| f == "libcoreclr.so")
            })
            .map(str::to_string)
    }

    /// VmHWM is the high-water mark of resident set size — the Linux counterpart of
    /// PeakWorkingSetSize, so the two platforms report the same quantity.
    pub fn peak_rss_bytes() -> u64 {
        let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
            return 0;
        };
        status
            .lines()
            .find_map(|line| line.strip_prefix("VmHWM:"))
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|kb| kb.parse::<u64>().ok())
            .map_or(0, |kb| kb * 1024)
    }
}

// ---------------------------------------------------------------------------- macOS
#[cfg(target_os = "macos")]
mod imp {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    /// macOS has no `/proc`, and the dyld image-list APIs only describe the *calling*
    /// process. Reading another process's mappings properly means `proc_pidinfo` region
    /// walking, which is a lot of unsafe surface for something that runs once at startup
    /// and is not on the measured path — so this shells out to `lsof`, which lists mapped
    /// images for a child we own, and falls back to locating the runtime on disk.
    ///
    /// Both routes yield the same file. `CreateVersionStringFromModule` takes a path, not a
    /// live mapping, so the on-disk path of the loaded runtime is equivalent.
    ///
    /// "Not loaded yet" must stay distinct from "cannot look": the caller polls on `None`,
    /// so answering the first poll with a guess from disk defeats the wait and hands
    /// `CreateVersionStringFromModule` a runtime that is not in that process (0x80070002).
    pub fn find_coreclr(pid: u32) -> Option<String> {
        match lsof_coreclr(pid) {
            Ok(found) => found,
            // `lsof` itself would not run. The on-disk scan is the only route left.
            Err(()) => installed_coreclr(),
        }
    }

    /// `Ok(None)` means `lsof` ran and the runtime is not mapped yet; `Err(())` means `lsof`
    /// could not be run at all.
    fn lsof_coreclr(pid: u32) -> std::result::Result<Option<String>, ()> {
        // -Fn gives one field per line, each mapped path prefixed with 'n'.
        let out = Command::new("lsof")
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

    /// Newest `libcoreclr.dylib` under a shared-runtime root. Only reached if `lsof` is
    /// unavailable.
    fn installed_coreclr() -> Option<String> {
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
        // Compare the version directories numerically. A lexical sort of whole paths lets
        // the *root* decide instead of the version -- `/usr/local/share/dotnet/...8.0.18`
        // sorts after `~/.dotnet/...10.0.11` -- and "10" sorts before "8" as text anyway.
        found.sort_by_key(|path| version_key(path));
        found.pop().map(|p| p.to_string_lossy().into_owned())
    }

    /// The numeric components of the runtime's version directory, e.g. `[10, 0, 11]`.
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

    #[repr(C)]
    struct Timeval {
        tv_sec: i64,
        tv_usec: i32,
        _pad: i32,
    }

    #[repr(C)]
    struct Rusage {
        ru_utime: Timeval,
        ru_stime: Timeval,
        ru_maxrss: i64,
        _rest: [i64; 14],
    }

    const RUSAGE_SELF: i32 = 0;

    extern "C" {
        fn getrusage(who: i32, usage: *mut Rusage) -> i32;
    }

    /// `ru_maxrss` is the peak resident set size. On macOS it is already in **bytes**
    /// (unlike Linux, where the same field is kilobytes), so this matches what
    /// `PeakWorkingSetSize` and `VmHWM` report on the other two platforms.
    pub fn peak_rss_bytes() -> u64 {
        unsafe {
            let mut usage: Rusage = std::mem::zeroed();
            if getrusage(RUSAGE_SELF, &mut usage) != 0 {
                return 0;
            }
            usage.ru_maxrss.max(0) as u64
        }
    }
}

// ---------------------------------------------------------------------------- other
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod imp {
    // Failing loudly beats reporting a silently wrong number.
    pub fn find_coreclr(_pid: u32) -> Option<String> {
        unimplemented!("module enumeration is implemented for Windows, Linux and macOS")
    }

    pub fn peak_rss_bytes() -> u64 {
        unimplemented!("peak RSS is implemented for Windows, Linux and macOS")
    }
}

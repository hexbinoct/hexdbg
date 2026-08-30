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

// ---------------------------------------------------------------------------- other
// macOS would need a third implementation (no /proc); it is not needed until ROADMAP 10.6.2
// extends past Linux, and failing loudly beats reporting a silently wrong number.
#[cfg(not(any(windows, target_os = "linux")))]
mod imp {
    pub fn find_coreclr(_pid: u32) -> Option<String> {
        unimplemented!("module enumeration is implemented for Windows and Linux only")
    }

    pub fn peak_rss_bytes() -> u64 {
        unimplemented!("peak RSS is implemented for Windows and Linux only")
    }
}

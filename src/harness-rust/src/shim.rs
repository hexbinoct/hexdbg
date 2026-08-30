//! dbgshim: plain C-ABI exports, so `libloading` is all this needs.
//!
//! dbgshim stopped shipping inside the shared runtime after .NET 6. It comes from the NuGet
//! package `Microsoft.Diagnostics.DbgShim.<rid>`; the newest published version is 9.0.661903
//! (there is no 10.x) and the 9.0 shim drives a .NET 10 target correctly.

#![allow(non_snake_case)]

use std::ffi::c_void;
use std::path::{Path, PathBuf};

use libloading::{Library, Symbol};

use crate::com::{check, ComPtr, Hresult, Result};
use crate::cordebug::ICorDebug;
use crate::wide::{from_wide, to_wide};

type CreateVersionStringFromModuleFn = unsafe extern "system" fn(
    pidDebuggee: u32,
    szModuleName: *const u16,
    pBuffer: *mut u16,
    cchBuffer: u32,
    pdwLength: *mut u32,
) -> Hresult;

type CreateDebuggingInterfaceFromVersionFn =
    unsafe extern "system" fn(szDebuggeeVersion: *const u16, ppCordb: *mut *mut c_void) -> Hresult;

pub struct DbgShim {
    library: Library,
}

impl DbgShim {
    pub fn load(path: &Path) -> std::result::Result<Self, libloading::Error> {
        let library = unsafe { Library::new(path)? };
        Ok(Self { library })
    }

    pub fn create_version_string_from_module(&self, pid: u32, module: &str) -> Result<Vec<u16>> {
        unsafe {
            let f: Symbol<CreateVersionStringFromModuleFn> = self
                .library
                .get(b"CreateVersionStringFromModule\0")
                .expect("dbgshim is missing CreateVersionStringFromModule");

            let module = to_wide(module);
            let mut buf = vec![0u16; 256];
            let mut length: u32 = 0;
            check(
                f(pid, module.as_ptr(), buf.as_mut_ptr(), buf.len() as u32, &mut length),
                "CreateVersionStringFromModule",
            )?;
            buf.truncate(length.max(1) as usize);
            if *buf.last().unwrap() != 0 {
                buf.push(0);
            }
            Ok(buf)
        }
    }

    pub fn create_debugging_interface(&self, version: &[u16]) -> Result<ComPtr<ICorDebug>> {
        unsafe {
            let f: Symbol<CreateDebuggingInterfaceFromVersionFn> = self
                .library
                .get(b"CreateDebuggingInterfaceFromVersion\0")
                .expect("dbgshim is missing CreateDebuggingInterfaceFromVersion");

            let mut raw = std::ptr::null_mut();
            check(
                f(version.as_ptr(), &mut raw),
                "CreateDebuggingInterfaceFromVersion",
            )?;
            ComPtr::<ICorDebug>::from_raw(raw)
        }
    }
}

pub fn version_to_string(version: &[u16]) -> String {
    from_wide(version)
}

/// Find dbgshim next to the harness, or in the NuGet package cache the C# arm restored it
/// into. Keeping both arms on the same binary keeps the comparison honest.
pub fn locate() -> Option<PathBuf> {
    let name = if cfg!(windows) {
        "dbgshim.dll"
    } else if cfg!(target_os = "macos") {
        "libdbgshim.dylib"
    } else {
        "libdbgshim.so"
    };

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let beside = dir.join(name);
            if beside.is_file() {
                return Some(beside);
            }
        }
    }

    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
    let root = PathBuf::from(home)
        .join(".nuget")
        .join("packages")
        .join(format!("microsoft.diagnostics.dbgshim.{}", runtime_identifier()));
    find_file(&root, name, 6)
}

/// The .NET RID for this host, used to name the dbgshim package directory.
pub fn runtime_identifier() -> &'static str {
    let arch = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };
    if cfg!(windows) {
        if arch == "arm64" { "win-arm64" } else { "win-x64" }
    } else if cfg!(target_os = "macos") {
        // Apple silicon is the only macOS target this project cares about (ROADMAP 0).
        if arch == "arm64" { "osx-arm64" } else { "osx-x64" }
    } else if arch == "arm64" {
        "linux-arm64"
    } else {
        "linux-x64"
    }
}

fn find_file(dir: &Path, name: &str, depth: usize) -> Option<PathBuf> {
    if depth == 0 {
        return None;
    }
    let entries = std::fs::read_dir(dir).ok()?;
    let mut subdirs = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() && path.file_name().is_some_and(|f| f == name) {
            return Some(path);
        }
        if path.is_dir() {
            subdirs.push(path);
        }
    }
    subdirs.iter().find_map(|d| find_file(d, name, depth - 1))
}

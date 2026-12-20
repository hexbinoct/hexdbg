//! dbgshim: plain C-ABI exports, so `libloading` is all this needs.
//!
//! dbgshim stopped shipping inside the shared runtime after .NET 6. It comes from the NuGet
//! package `Microsoft.Diagnostics.DbgShim.<rid>`. Every test has run with 9.0.661903, which
//! drives a .NET 10 target correctly — verified on Windows, Linux and macOS (`NEXT.md` hard-won
//! fact 3); `tools/get_dbgshim.py` pins and fetches it. 10.0.750501 has since been published
//! (sharpdbg's build restores it) and has not been through the harness.
//!
//! Two paths in:
//!
//! * **launch** — `CreateProcessForLaunch` (suspended) → `RegisterForRuntimeStartup` →
//!   `ResumeProcess`. dbgshim calls us back with an `ICorDebug` the moment the runtime is
//!   up and *before* any managed code runs, which is what makes `stopAtEntry` and
//!   breakpoints-before-`Main` possible. The registration has to precede the resume: on
//!   Linux and macOS it creates the startup semaphore the runtime looks for.
//! * **attach** — `CreateVersionStringFromModule` + `CreateDebuggingInterfaceFromVersionEx` (4.0)
//!   on a running pid, the spike's path.

#![allow(non_snake_case)]

use std::ffi::c_void;
use std::path::{Path, PathBuf};

use libloading::{Library, Symbol};

use crate::com::{check, ComError, ComPtr, Guid, Hresult, IUnknownVtbl, Result, E_FAIL, E_NOINTERFACE, E_NOTIMPL, E_POINTER, IID_IUNKNOWN, S_OK};
use crate::wide::{from_wide, to_wide};
use crate::ICorDebug;

type CreateVersionStringFromModuleFn = unsafe extern "system" fn(
    pidDebuggee: u32,
    szModuleName: *const u16,
    pBuffer: *mut u16,
    cchBuffer: u32,
    pdwLength: *mut u32,
) -> Hresult;

type CreateDebuggingInterfaceFromVersionExFn =
    unsafe extern "system" fn(iDebuggerVersion: i32, szDebuggeeVersion: *const u16, ppCordb: *mut *mut c_void) -> Hresult;

/// `CorDebugVersion_4_0`: the interface version every current debugger asks for.
/// `CreateDebuggingInterfaceFromVersion` without the `Ex` is `CorDebugVersion_2_0`, a
/// legacy mode of the same objects; the launch path never sees it (dbgshim's startup
/// callback hands over the interface), but an attach that built its ICorDebug through it
/// never fired a breakpoint set on a method that was already running. netcoredbg and
/// ClrDebug ask for 4.0.
pub const COR_DEBUG_VERSION_4_0: i32 = 4;

type CreateProcessForLaunchFn = unsafe extern "system" fn(
    lpCommandLine: *mut u16,
    bSuspendProcess: i32,
    lpEnvironment: *mut c_void,
    lpCurrentDirectory: *const u16,
    pProcessId: *mut u32,
    pResumeHandle: *mut *mut c_void,
) -> Hresult;

type ResumeProcessFn = unsafe extern "system" fn(hResumeHandle: *mut c_void) -> Hresult;
type CloseResumeHandleFn = unsafe extern "system" fn(hResumeHandle: *mut c_void) -> Hresult;

/// `typedef VOID (*PSTARTUP_CALLBACK)(IUnknown *pCordb, PVOID parameter, HRESULT hr);`
pub type StartupCallbackFn =
    unsafe extern "system" fn(pCordb: *mut c_void, parameter: *mut c_void, hr: Hresult);

type RegisterForRuntimeStartupFn = unsafe extern "system" fn(
    dwProcessId: u32,
    pfnCallback: StartupCallbackFn,
    parameter: *mut c_void,
    ppUnregisterToken: *mut *mut c_void,
) -> Hresult;

type UnregisterForRuntimeStartupFn =
    unsafe extern "system" fn(pUnregisterToken: *mut c_void) -> Hresult;

type RegisterForRuntimeStartup3Fn = unsafe extern "system" fn(
    dwProcessId: u32,
    lpApplicationGroupId: *const u16,
    pLibraryProvider: *mut c_void,
    pfnCallback: StartupCallbackFn,
    parameter: *mut c_void,
    ppUnregisterToken: *mut *mut c_void,
) -> Hresult;

/// `CORDBG_E_LIBRARY_PROVIDER_ERROR`: what dbgshim's startup callback is given when the
/// library provider refused ([`DbgShim::register_for_runtime_announcement`]).
pub const CORDBG_E_LIBRARY_PROVIDER_ERROR: Hresult = 0x8013_1C43u32 as i32;

/// `ICLRDebuggingLibraryProvider3` (`metahost.idl`), `{DE3AAB18-46A0-48B4-BF0D-2C336E69EA1B}`.
const IID_ICLR_DEBUGGING_LIBRARY_PROVIDER3: Guid =
    Guid::new(0xDE3A_AB18, 0x46A0, 0x48B4, [0xBF, 0x0D, 0x2C, 0x33, 0x6E, 0x69, 0xEA, 0x1B]);

/// `ICLRDebuggingLibraryProvider3`'s vtable: IUnknown, `ProvideWindowsLibrary`,
/// `ProvideUnixLibrary`.
#[repr(C)]
struct LibraryProvider3Vtbl {
    base: IUnknownVtbl,
    provide_windows_library: unsafe extern "system" fn(
        this: *mut c_void,
        pwszFileName: *const u16,
        pwszRuntimeModule: *const u16,
        indexType: i32,
        dwTimestamp: u32,
        dwSizeOfImage: u32,
        ppResolvedModulePath: *mut *mut u16,
    ) -> Hresult,
    provide_unix_library: unsafe extern "system" fn(
        this: *mut c_void,
        pwszFileName: *const u16,
        pwszRuntimeModule: *const u16,
        indexType: i32,
        pbBuildId: *const u8,
        iBuildIdSize: i32,
        ppResolvedModulePath: *mut *mut u16,
    ) -> Hresult,
}

/// A library provider that provides nothing: a static object, so its reference count is a
/// constant and it is never freed.
#[repr(C)]
struct NoLibraries {
    vtbl: &'static LibraryProvider3Vtbl,
}

// One immutable vtable pointer; dbgshim's threads only read it.
unsafe impl Sync for NoLibraries {}

static NO_LIBRARIES: NoLibraries = NoLibraries { vtbl: &NO_LIBRARIES_VTBL };

static NO_LIBRARIES_VTBL: LibraryProvider3Vtbl = LibraryProvider3Vtbl {
    base: IUnknownVtbl { query_interface: no_libraries_qi, add_ref: no_libraries_ref, release: no_libraries_ref },
    provide_windows_library: no_windows_library,
    provide_unix_library: no_unix_library,
};

unsafe extern "system" fn no_libraries_qi(this: *mut c_void, iid: *const Guid, out: *mut *mut c_void) -> Hresult {
    if iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    if *iid == IID_IUNKNOWN || *iid == IID_ICLR_DEBUGGING_LIBRARY_PROVIDER3 {
        *out = this;
        S_OK
    } else {
        *out = std::ptr::null_mut();
        E_NOINTERFACE
    }
}

unsafe extern "system" fn no_libraries_ref(_this: *mut c_void) -> u32 {
    1
}

unsafe extern "system" fn no_windows_library(_: *mut c_void, _: *const u16, _: *const u16, _: i32, _: u32, _: u32, out: *mut *mut u16) -> Hresult {
    if !out.is_null() {
        *out = std::ptr::null_mut();
    }
    E_NOTIMPL
}

unsafe extern "system" fn no_unix_library(_: *mut c_void, _: *const u16, _: *const u16, _: i32, _: *const u8, _: i32, out: *mut *mut u16) -> Hresult {
    if !out.is_null() {
        *out = std::ptr::null_mut();
    }
    E_NOTIMPL
}

pub struct DbgShim {
    library: Library,
    pub path: PathBuf,
}

/// A process created suspended by `CreateProcessForLaunch`. Nothing runs until
/// `resume` is called; register for runtime startup first.
pub struct SuspendedProcess {
    pub pid: u32,
    resume_handle: *mut c_void,
}

unsafe impl Send for SuspendedProcess {}

/// Token returned by `RegisterForRuntimeStartup`; unregister when the callback has fired
/// or the launch is abandoned.
pub struct StartupRegistration {
    token: *mut c_void,
}

unsafe impl Send for StartupRegistration {}

impl DbgShim {
    pub fn load(path: &Path) -> std::result::Result<Self, libloading::Error> {
        let library = unsafe { Library::new(path)? };
        Ok(Self { library, path: path.to_path_buf() })
    }

    fn sym<T>(&self, name: &'static [u8]) -> Result<Symbol<'_, T>> {
        unsafe { self.library.get(name) }.map_err(|_| ComError {
            hr: E_FAIL,
            what: "dbgshim export missing",
        })
    }

    // ------------------------------------------------------------------ attach

    pub fn create_version_string_from_module(&self, pid: u32, module: &str) -> Result<Vec<u16>> {
        unsafe {
            let f: Symbol<CreateVersionStringFromModuleFn> =
                self.sym(b"CreateVersionStringFromModule\0")?;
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
            let f: Symbol<CreateDebuggingInterfaceFromVersionExFn> =
                self.sym(b"CreateDebuggingInterfaceFromVersionEx\0")?;
            let mut raw = std::ptr::null_mut();
            check(f(COR_DEBUG_VERSION_4_0, version.as_ptr(), &mut raw), "CreateDebuggingInterfaceFromVersionEx")?;
            ComPtr::<ICorDebug>::from_raw(raw)
        }
    }

    // ------------------------------------------------------------------ launch

    /// Create the debuggee suspended. `environment`, if given, is a complete environment
    /// block (`K=V\0K=V\0\0`) that replaces ours; `None` inherits.
    pub fn create_process_for_launch(
        &self,
        command_line: &str,
        environment: Option<&[u8]>,
        cwd: Option<&Path>,
    ) -> Result<SuspendedProcess> {
        unsafe {
            let f: Symbol<CreateProcessForLaunchFn> = self.sym(b"CreateProcessForLaunch\0")?;
            let mut cmd = to_wide(command_line);
            let cwd_wide = cwd.map(|p| to_wide(&p.to_string_lossy()));
            let mut pid: u32 = 0;
            let mut resume_handle = std::ptr::null_mut();
            check(
                f(
                    cmd.as_mut_ptr(),
                    1,
                    environment.map_or(std::ptr::null_mut(), |e| e.as_ptr() as *mut c_void),
                    cwd_wide.as_ref().map_or(std::ptr::null(), |w| w.as_ptr()),
                    &mut pid,
                    &mut resume_handle,
                ),
                "CreateProcessForLaunch",
            )?;
            Ok(SuspendedProcess { pid, resume_handle })
        }
    }

    /// Ask dbgshim to call `callback(pCordb, parameter, hr)` when the runtime starts in
    /// `pid`. Must be called before the process is resumed.
    ///
    /// # Safety
    /// `parameter` must stay valid until the callback has run or the registration is
    /// unregistered; the callback runs on a dbgshim thread.
    pub unsafe fn register_for_runtime_startup(
        &self,
        pid: u32,
        callback: StartupCallbackFn,
        parameter: *mut c_void,
    ) -> Result<StartupRegistration> {
        let f: Symbol<RegisterForRuntimeStartupFn> = self.sym(b"RegisterForRuntimeStartup\0")?;
        let mut token = std::ptr::null_mut();
        check(f(pid, callback, parameter, &mut token), "RegisterForRuntimeStartup")?;
        Ok(StartupRegistration { token })
    }

    /// [`register_for_runtime_startup`](Self::register_for_runtime_startup) for a caller that
    /// wants the announcement and not an ICorDebug: `RegisterForRuntimeStartup3` with a
    /// library provider that provides nothing ([`NO_LIBRARIES`]). The runtime is held in
    /// `callback` all the same, but dbgshim never loads mscordbi for it: its startup handler
    /// asks the provider for mscordbi's path, is refused, and calls `callback(NULL,
    /// parameter, CORDBG_E_LIBRARY_PROVIDER_ERROR)` instead of `CreateCoreDbg`
    /// (`RuntimeStartupHelper::InvokeStartupCallback`, diagnostics `src/dbgshim/dbgshim.cpp`,
    /// v9.0.661903). Why that matters: every `LoadLibrary` of mscordbi runs its `DllMain`
    /// attach again, which replaces the process-wide transport target a session starting in
    /// this process may be reading (the engine's `launch.rs`, `StartGate`).
    ///
    /// # Safety
    /// As [`register_for_runtime_startup`](Self::register_for_runtime_startup).
    pub unsafe fn register_for_runtime_announcement(
        &self,
        pid: u32,
        callback: StartupCallbackFn,
        parameter: *mut c_void,
    ) -> Result<StartupRegistration> {
        let f: Symbol<RegisterForRuntimeStartup3Fn> = self.sym(b"RegisterForRuntimeStartup3\0")?;
        let mut token = std::ptr::null_mut();
        let provider = &NO_LIBRARIES as *const NoLibraries as *mut c_void;
        check(f(pid, std::ptr::null(), provider, callback, parameter, &mut token), "RegisterForRuntimeStartup3")?;
        Ok(StartupRegistration { token })
    }

    pub fn unregister_for_runtime_startup(&self, registration: StartupRegistration) -> Result<()> {
        unsafe {
            let f: Symbol<UnregisterForRuntimeStartupFn> =
                self.sym(b"UnregisterForRuntimeStartup\0")?;
            check(f(registration.token), "UnregisterForRuntimeStartup")
        }
    }

    pub fn resume_process(&self, process: &SuspendedProcess) -> Result<()> {
        unsafe {
            let resume: Symbol<ResumeProcessFn> = self.sym(b"ResumeProcess\0")?;
            let close: Symbol<CloseResumeHandleFn> = self.sym(b"CloseResumeHandle\0")?;
            check(resume(process.resume_handle), "ResumeProcess")?;
            let _ = close(process.resume_handle);
            Ok(())
        }
    }
}

pub fn version_to_string(version: &[u16]) -> String {
    from_wide(version)
}

/// The file name dbgshim has on this platform.
pub fn library_name() -> &'static str {
    if cfg!(windows) {
        "dbgshim.dll"
    } else if cfg!(target_os = "macos") {
        "libdbgshim.dylib"
    } else {
        "libdbgshim.so"
    }
}

/// Find dbgshim: `$HEXDBG_DBGSHIM`, then beside the executable, then the NuGet package
/// cache (`Microsoft.Diagnostics.DbgShim.<rid>`).
pub fn locate() -> Option<PathBuf> {
    let name = library_name();
    if let Some(explicit) = std::env::var_os("HEXDBG_DBGSHIM") {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return Some(p);
        }
    }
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
    let arm64 = cfg!(target_arch = "aarch64");
    if cfg!(windows) {
        if arm64 { "win-arm64" } else { "win-x64" }
    } else if cfg!(target_os = "macos") {
        if arm64 { "osx-arm64" } else { "osx-x64" }
    } else if arm64 {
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
    // Version directories in reverse *text* order, which is not newest first: "9.0.661903"
    // sorts above "10.0.750501", so a cache holding both serves the tested 9.0 one. Kept so
    // (tools/get_dbgshim.py pins 9.0.661903; the extension's bundle prefers it too) until 10.x
    // has been through the harness.
    subdirs.sort();
    subdirs.iter().rev().find_map(|d| find_file(d, name, depth - 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The provider answers as `ICLRDebuggingLibraryProvider3` and `IUnknown` only, and
    /// refuses both libraries with a null path: dbgshim's `ProvideLibraries` then fails
    /// without falling back to another interface or to the runtime's own directory.
    #[test]
    fn the_library_provider_provides_nothing() {
        let this = &NO_LIBRARIES as *const NoLibraries as *mut c_void;
        let vt = NO_LIBRARIES.vtbl;
        unsafe {
            let mut out = std::ptr::null_mut();
            assert_eq!((vt.base.query_interface)(this, &IID_ICLR_DEBUGGING_LIBRARY_PROVIDER3, &mut out), S_OK);
            assert_eq!(out, this);
            assert_eq!((vt.base.query_interface)(this, &IID_IUNKNOWN, &mut out), S_OK);
            // ICLRDebuggingLibraryProvider2, {E04E2FF1-DCFD-45D5-BCD1-16FFF2FAF7BA}.
            let v2 = Guid::new(0xE04E_2FF1, 0xDCFD, 0x45D5, [0xBC, 0xD1, 0x16, 0xFF, 0xF2, 0xFA, 0xF7, 0xBA]);
            assert_eq!((vt.base.query_interface)(this, &v2, &mut out), E_NOINTERFACE);
            assert!(out.is_null());
            let mut path = 1usize as *mut u16;
            assert!((vt.provide_unix_library)(this, std::ptr::null(), std::ptr::null(), 2, std::ptr::null(), 0, &mut path) < 0);
            assert!(path.is_null());
            let mut path = 1usize as *mut u16;
            assert!((vt.provide_windows_library)(this, std::ptr::null(), std::ptr::null(), 2, 0, 0, &mut path) < 0);
            assert!(path.is_null());
        }
    }
}

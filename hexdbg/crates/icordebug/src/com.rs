//! Minimal hand-rolled COM plumbing, ported unchanged in spirit from the S0 spike.
//!
//! Deliberately not `windows-rs`: on Linux and macOS `libmscordbi` exposes COM-shaped
//! vtables with no COM runtime under them, so the managed-callback object has to be
//! hand-built there regardless, and building it by hand on Windows too keeps all four
//! target platforms on one code path. The spike validated that path on x86-64 Windows,
//! x86-64 Linux and arm64 macOS (`spike-s0/RESULTS.md`, `ROADMAP.md` §6.9).

use std::ffi::c_void;
use std::fmt;
use std::marker::PhantomData;
use std::ptr::NonNull;

pub type Hresult = i32;

pub const S_OK: Hresult = 0;
pub const S_FALSE: Hresult = 1;
pub const E_FAIL: Hresult = 0x8000_4005u32 as i32;
pub const E_NOINTERFACE: Hresult = 0x8000_4002u32 as i32;
pub const E_POINTER: Hresult = 0x8000_4003u32 as i32;
pub const E_NOTIMPL: Hresult = 0x8000_4001u32 as i32;
pub const E_INVALIDARG: Hresult = 0x8007_0057u32 as i32;
// A few ICorDebug HRESULTs (corerror.h) the engine wants to name in messages. Only used to
// explain a failure, never to decide one.
pub const CORDBG_E_PROCESS_TERMINATED: Hresult = 0x8013_1301u32 as i32;
pub const CORDBG_E_PROCESS_NOT_SYNCHRONIZED: Hresult = 0x8013_1302u32 as i32;
pub const CORDBG_E_CLASS_NOT_LOADED: Hresult = 0x8013_1303u32 as i32;
pub const CORDBG_E_IL_VAR_NOT_AVAILABLE: Hresult = 0x8013_1304u32 as i32;
pub const CORDBG_E_BAD_REFERENCE_VALUE: Hresult = 0x8013_1305u32 as i32;
pub const CORDBG_E_FIELD_NOT_AVAILABLE: Hresult = 0x8013_1306u32 as i32;
pub const CORDBG_E_STATIC_VAR_NOT_AVAILABLE: Hresult = 0x8013_131Au32 as i32;
pub const CORDBG_E_OBJECT_NEUTERED: Hresult = 0x8013_134Fu32 as i32;
// What `ICorDebugILFrame::CanSetIP` and `SetIP` answer (corerror.xml at the runtime pin).
pub const CORDBG_S_BAD_START_SEQUENCE_POINT: Hresult = 0x0013_130B;
pub const CORDBG_S_BAD_END_SEQUENCE_POINT: Hresult = 0x0013_130C;
pub const CORDBG_E_CODE_NOT_AVAILABLE: Hresult = 0x8013_1309u32 as i32;
pub const CORDBG_E_CANT_SET_IP_INTO_FINALLY: Hresult = 0x8013_130Eu32 as i32;
pub const CORDBG_E_CANT_SET_IP_OUT_OF_FINALLY: Hresult = 0x8013_130Fu32 as i32;
pub const CORDBG_E_CANT_SET_IP_INTO_CATCH: Hresult = 0x8013_1310u32 as i32;
pub const CORDBG_E_SET_IP_NOT_ALLOWED_ON_NONLEAF_FRAME: Hresult = 0x8013_1311u32 as i32;
pub const CORDBG_E_SET_IP_IMPOSSIBLE: Hresult = 0x8013_1312u32 as i32;
pub const CORDBG_E_CANT_SETIP_INTO_OR_OUT_OF_FILTER: Hresult = 0x8013_131Cu32 as i32;
pub const CORDBG_E_CANT_SET_IP_OUT_OF_FINALLY_ON_WIN64: Hresult = 0x8013_131Eu32 as i32;
pub const CORDBG_E_CANT_SET_IP_OUT_OF_CATCH_ON_WIN64: Hresult = 0x8013_131Fu32 as i32;
pub const CORDBG_E_SET_IP_NOT_ALLOWED_ON_EXCEPTION: Hresult = 0x8013_1333u32 as i32;
// What starting a session can fail with (corerror.xml at the runtime pin). `CORDBG_E_TIMEOUT`
// ("a wait timed out, likely an indication of deadlock") is, on Unix, the transport's
// `WaitForSessionToOpen(10000)` giving up: in `DbgTransportPipeline::DebugActiveProcess`, in
// `BuildPlatformSpecificDataTarget` and in `NewEventChannelForThisPlatform`
// (`debug/di/dbgtransportpipeline.cpp`, `shimremotedatatarget.cpp`, `remoteeventchannel.cpp`,
// v10.0.13). Measured causes: a debuggee whose runtime has not made its debugger transport
// yet (one paused for a diagnostics client, `launch::paused_at_startup`), and two sessions
// starting at once in one process (`launch.rs`, `StartGate`).
pub const CORDBG_E_TIMEOUT: Hresult = 0x8013_1C08u32 as i32;
pub const CORDBG_E_DEBUGGER_ALREADY_ATTACHED: Hresult = 0x8013_132Eu32 as i32;
pub const CORDBG_E_INCOMPATIBLE_PROTOCOL: Hresult = 0x8013_134Bu32 as i32;
pub const CORDBG_E_DEBUG_COMPONENT_MISSING: Hresult = 0x8013_1C3Cu32 as i32;

#[repr(C)]
#[derive(Copy, Clone, PartialEq, Eq)]
pub struct Guid {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

impl Guid {
    pub const fn new(data1: u32, data2: u16, data3: u16, data4: [u8; 8]) -> Self {
        Self { data1, data2, data3, data4 }
    }
}

impl fmt::Debug for Guid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:08x}-{:04x}-{:04x}-", self.data1, self.data2, self.data3)?;
        for (i, b) in self.data4.iter().enumerate() {
            if i == 2 {
                write!(f, "-")?;
            }
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}

pub const IID_IUNKNOWN: Guid = Guid::new(0, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComError {
    pub hr: Hresult,
    pub what: &'static str,
}

/// The symbolic name of an HRESULT this crate knows, so a message never has to be a bare
/// number (`difftest/README.md` records `error: 0xADDR` as the worst thing a debugger can
/// hand an agent).
pub fn hresult_name(hr: Hresult) -> Option<&'static str> {
    Some(match hr {
        E_FAIL => "E_FAIL",
        E_NOINTERFACE => "E_NOINTERFACE",
        E_POINTER => "E_POINTER",
        E_NOTIMPL => "E_NOTIMPL",
        E_INVALIDARG => "E_INVALIDARG",
        CORDBG_E_PROCESS_TERMINATED => "CORDBG_E_PROCESS_TERMINATED",
        CORDBG_E_PROCESS_NOT_SYNCHRONIZED => "CORDBG_E_PROCESS_NOT_SYNCHRONIZED",
        CORDBG_E_CLASS_NOT_LOADED => "CORDBG_E_CLASS_NOT_LOADED",
        CORDBG_E_IL_VAR_NOT_AVAILABLE => "CORDBG_E_IL_VAR_NOT_AVAILABLE",
        CORDBG_E_BAD_REFERENCE_VALUE => "CORDBG_E_BAD_REFERENCE_VALUE",
        CORDBG_E_FIELD_NOT_AVAILABLE => "CORDBG_E_FIELD_NOT_AVAILABLE",
        CORDBG_E_STATIC_VAR_NOT_AVAILABLE => "CORDBG_E_STATIC_VAR_NOT_AVAILABLE",
        CORDBG_E_OBJECT_NEUTERED => "CORDBG_E_OBJECT_NEUTERED",
        CORDBG_S_BAD_START_SEQUENCE_POINT => "CORDBG_S_BAD_START_SEQUENCE_POINT",
        CORDBG_S_BAD_END_SEQUENCE_POINT => "CORDBG_S_BAD_END_SEQUENCE_POINT",
        CORDBG_E_CODE_NOT_AVAILABLE => "CORDBG_E_CODE_NOT_AVAILABLE",
        CORDBG_E_CANT_SET_IP_INTO_FINALLY => "CORDBG_E_CANT_SET_IP_INTO_FINALLY",
        CORDBG_E_CANT_SET_IP_OUT_OF_FINALLY => "CORDBG_E_CANT_SET_IP_OUT_OF_FINALLY",
        CORDBG_E_CANT_SET_IP_INTO_CATCH => "CORDBG_E_CANT_SET_IP_INTO_CATCH",
        CORDBG_E_SET_IP_NOT_ALLOWED_ON_NONLEAF_FRAME => "CORDBG_E_SET_IP_NOT_ALLOWED_ON_NONLEAF_FRAME",
        CORDBG_E_SET_IP_IMPOSSIBLE => "CORDBG_E_SET_IP_IMPOSSIBLE",
        CORDBG_E_CANT_SETIP_INTO_OR_OUT_OF_FILTER => "CORDBG_E_CANT_SETIP_INTO_OR_OUT_OF_FILTER",
        CORDBG_E_CANT_SET_IP_OUT_OF_FINALLY_ON_WIN64 => "CORDBG_E_CANT_SET_IP_OUT_OF_FINALLY_ON_WIN64",
        CORDBG_E_CANT_SET_IP_OUT_OF_CATCH_ON_WIN64 => "CORDBG_E_CANT_SET_IP_OUT_OF_CATCH_ON_WIN64",
        CORDBG_E_SET_IP_NOT_ALLOWED_ON_EXCEPTION => "CORDBG_E_SET_IP_NOT_ALLOWED_ON_EXCEPTION",
        CORDBG_E_TIMEOUT => "CORDBG_E_TIMEOUT",
        CORDBG_E_DEBUGGER_ALREADY_ATTACHED => "CORDBG_E_DEBUGGER_ALREADY_ATTACHED",
        CORDBG_E_INCOMPATIBLE_PROTOCOL => "CORDBG_E_INCOMPATIBLE_PROTOCOL",
        CORDBG_E_DEBUG_COMPONENT_MISSING => "CORDBG_E_DEBUG_COMPONENT_MISSING",
        _ => return None,
    })
}

impl fmt::Display for ComError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match hresult_name(self.hr) {
            Some(name) => write!(f, "{} failed: {name} (0x{:08X})", self.what, self.hr as u32),
            None => write!(f, "{} failed: 0x{:08X}", self.what, self.hr as u32),
        }
    }
}

impl std::error::Error for ComError {}

pub type Result<T> = std::result::Result<T, ComError>;

#[inline]
pub fn check(hr: Hresult, what: &'static str) -> Result<()> {
    if hr >= 0 {
        Ok(())
    } else {
        Err(ComError { hr, what })
    }
}

#[repr(C)]
pub struct IUnknownVtbl {
    pub query_interface:
        unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> Hresult,
    pub add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    pub release: unsafe extern "system" fn(*mut c_void) -> u32,
}

/// A COM interface: its vtable layout and its IID.
///
/// # Safety
/// `Vtbl` must match the interface's real vtable layout, in declaration order, including
/// every inherited method. The layouts in `bindings.rs` are generated from the IDL rather
/// than typed from memory (`tools/gen_cordebug.py`).
pub unsafe trait Interface {
    type Vtbl;
    const IID: Guid;
}

/// Owning pointer to a COM interface. Releases on drop, AddRefs on clone.
///
/// This type says nothing about *when* the object is valid. ICorDebug invalidates most of
/// its objects on `Continue`; the engine crate keeps those apart from the durable ones by
/// construction (`DESIGN.md` §4). Down here a `ComPtr` is only a reference count.
#[repr(transparent)]
pub struct ComPtr<I: Interface> {
    raw: NonNull<c_void>,
    _marker: PhantomData<I>,
}

impl<I: Interface> ComPtr<I> {
    /// Takes ownership of a reference the caller already holds (an `[out]` parameter).
    ///
    /// # Safety
    /// `raw` must point to an interface with `I`'s layout, and the caller must be giving up
    /// its reference.
    pub unsafe fn from_raw(raw: *mut c_void) -> Result<Self> {
        match NonNull::new(raw) {
            Some(raw) => Ok(Self { raw, _marker: PhantomData }),
            None => Err(ComError { hr: E_POINTER, what: "null interface pointer" }),
        }
    }

    /// Takes a new reference on a borrowed pointer — an `[in]` parameter of a callback,
    /// which is only valid for the duration of the call unless we AddRef it.
    ///
    /// # Safety
    /// As `from_raw`, except the caller keeps its own reference.
    pub unsafe fn clone_from_raw(raw: *mut c_void) -> Result<Self> {
        let this = Self::from_raw(raw)?;
        ((*this.unknown_vtbl()).add_ref)(this.raw.as_ptr());
        Ok(this)
    }

    /// `clone_from_raw` for a pointer that may legitimately be null.
    ///
    /// # Safety
    /// As `clone_from_raw`.
    pub unsafe fn clone_from_raw_opt(raw: *mut c_void) -> Option<Self> {
        Self::clone_from_raw(raw).ok()
    }

    #[inline]
    pub fn as_raw(&self) -> *mut c_void {
        self.raw.as_ptr()
    }

    #[inline]
    pub fn vtbl(&self) -> &I::Vtbl {
        unsafe { &**(self.raw.as_ptr() as *const *const I::Vtbl) }
    }

    unsafe fn unknown_vtbl(&self) -> *const IUnknownVtbl {
        *(self.raw.as_ptr() as *const *const IUnknownVtbl)
    }

    /// `QueryInterface` for another interface on the same object.
    pub fn cast<J: Interface>(&self) -> Result<ComPtr<J>> {
        let mut out = std::ptr::null_mut();
        unsafe {
            check(
                ((*self.unknown_vtbl()).query_interface)(self.raw.as_ptr(), &J::IID, &mut out),
                "QueryInterface",
            )?;
            ComPtr::from_raw(out)
        }
    }

    /// COM identity: two pointers name the same object iff their `IUnknown` is the same.
    pub fn same_object<J: Interface>(&self, other: &ComPtr<J>) -> bool {
        let a: Result<ComPtr<IUnknown>> = self.cast();
        let b: Result<ComPtr<IUnknown>> = other.cast();
        match (a, b) {
            (Ok(a), Ok(b)) => a.as_raw() == b.as_raw(),
            _ => false,
        }
    }
}

impl<I: Interface> Clone for ComPtr<I> {
    fn clone(&self) -> Self {
        unsafe {
            ((*self.unknown_vtbl()).add_ref)(self.raw.as_ptr());
        }
        Self { raw: self.raw, _marker: PhantomData }
    }
}

impl<I: Interface> Drop for ComPtr<I> {
    fn drop(&mut self) {
        unsafe {
            ((*self.unknown_vtbl()).release)(self.raw.as_ptr());
        }
    }
}

impl<I: Interface> fmt::Debug for ComPtr<I> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ComPtr({:p})", self.raw.as_ptr())
    }
}

// mscordbi's objects are free-threaded; the engine continues from a controller thread
// while callbacks arrive on mscordbi's own (DESIGN.md §3).
unsafe impl<I: Interface> Send for ComPtr<I> {}
unsafe impl<I: Interface> Sync for ComPtr<I> {}

/// Plain `IUnknown`, for identity comparisons.
pub enum IUnknown {}
unsafe impl Interface for IUnknown {
    type Vtbl = IUnknownVtbl;
    const IID: Guid = IID_IUNKNOWN;
}

/// Declares a marker type for an interface and binds it to its vtable and IID.
#[macro_export]
macro_rules! com_interface {
    ($iface:ident, $vtbl:ident, $iid:expr) => {
        pub enum $iface {}
        unsafe impl $crate::com::Interface for $iface {
            type Vtbl = $vtbl;
            const IID: $crate::com::Guid = $iid;
        }
    };
}

/// Call a vtable slot and turn its HRESULT into a `Result` naming the method.
///
/// `com_call!(module, GetBaseAddress, &mut base)` calls the slot on the interface's own
/// vtable; `com_call!(frame, base.GetFunction, &mut out)` reaches an inherited slot through
/// the embedded base vtable. Every failure carries the method name, which is what makes an
/// HRESULT from three layers down diagnosable.
#[macro_export]
macro_rules! com_call {
    ($ptr:expr, $($slot:ident).+ $(, $arg:expr)* $(,)?) => {{
        let __p = &$ptr;
        $crate::com::check(
            unsafe { (__p.vtbl().$($slot).+)(__p.as_raw() $(, $arg)*) },
            concat!(stringify!($($slot).+)),
        )
    }};
}

/// Call a slot that returns an interface pointer through its last `[out]` parameter and wrap
/// the result. `com_get!(thread, GetActiveFrame => ICorDebugFrame)`.
#[macro_export]
macro_rules! com_get {
    ($ptr:expr, $($slot:ident).+ => $iface:ty $(, $arg:expr)* $(,)?) => {{
        let mut __out: *mut ::std::ffi::c_void = ::std::ptr::null_mut();
        match $crate::com_call!($ptr, $($slot).+ $(, $arg)*, &mut __out) {
            Ok(()) => unsafe { $crate::com::ComPtr::<$iface>::from_raw(__out) },
            Err(e) => Err(e),
        }
    }};
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_start_failure_is_named() {
        let e = ComError { hr: 0x8013_1C08u32 as i32, what: "DebugActiveProcess" };
        assert_eq!(e.to_string(), "DebugActiveProcess failed: CORDBG_E_TIMEOUT (0x80131C08)");
        assert_eq!(hresult_name(0x8013_132Eu32 as i32), Some("CORDBG_E_DEBUGGER_ALREADY_ATTACHED"));
        assert_eq!(hresult_name(0x8013_134Bu32 as i32), Some("CORDBG_E_INCOMPATIBLE_PROTOCOL"));
        assert_eq!(hresult_name(0x8013_1C3Cu32 as i32), Some("CORDBG_E_DEBUG_COMPONENT_MISSING"));
    }
}

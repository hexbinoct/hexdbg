//! Minimal hand-rolled COM plumbing.
//!
//! Deliberately not `windows-rs`. The point of S0 is to learn what the ICorDebug binding
//! layer costs to build and own, and on Linux/macOS there is no `#[implement]` to lean on —
//! the managed-callback vtable has to be hand-built there regardless (RUST-ARM.md 4.2).
//! Building it by hand on Windows too keeps both platforms on one code path.

use std::ffi::c_void;
use std::fmt;
use std::marker::PhantomData;
use std::ptr::NonNull;

pub type Hresult = i32;

pub const S_OK: Hresult = 0;
pub const S_FALSE: Hresult = 1;
pub const E_NOINTERFACE: Hresult = 0x8000_4002u32 as i32;
pub const E_POINTER: Hresult = 0x8000_4003u32 as i32;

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
        for b in &self.data4 {
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}

pub const IID_IUNKNOWN: Guid = Guid::new(0, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);

#[derive(Debug, Clone, Copy)]
pub struct ComError {
    pub hr: Hresult,
    pub what: &'static str,
}

impl fmt::Display for ComError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} failed: 0x{:08X}", self.what, self.hr as u32)
    }
}

impl std::error::Error for ComError {}

pub type Result<T> = std::result::Result<T, ComError>;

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
/// every inherited method. Getting a slot wrong calls the wrong function through a raw
/// pointer, so the layouts in `cordebug.rs` are generated from the IDL rather than typed
/// from memory (`tools/idl_vtable.py`).
pub unsafe trait Interface {
    type Vtbl;
    const IID: Guid;
}

/// Owning pointer to a COM interface. Releases on drop, AddRefs on clone.
#[repr(transparent)]
pub struct ComPtr<I: Interface> {
    raw: NonNull<c_void>,
    _marker: PhantomData<I>,
}

impl<I: Interface> ComPtr<I> {
    /// Takes ownership of a reference the caller already holds (an `[out]` parameter).
    ///
    /// # Safety
    /// `raw` must be a pointer to an interface with `I`'s layout, and the caller must be
    /// giving up its reference.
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

    pub fn as_raw(&self) -> *mut c_void {
        self.raw.as_ptr()
    }

    pub fn vtbl(&self) -> &I::Vtbl {
        unsafe { &**(self.raw.as_ptr() as *const *const I::Vtbl) }
    }

    unsafe fn unknown_vtbl(&self) -> *const IUnknownVtbl {
        *(self.raw.as_ptr() as *const *const IUnknownVtbl)
    }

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

// mscordbi's objects are free-threaded; the C# arm relies on the same property when it
// continues from a pump thread rather than from the callback (RUST-ARM.md 1a).
unsafe impl<I: Interface> Send for ComPtr<I> {}
unsafe impl<I: Interface> Sync for ComPtr<I> {}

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

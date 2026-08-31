//! UTF-16 helpers. ICorDebug is a Windows COM API, so every string on the boundary is
//! null-terminated UTF-16 regardless of which platform mscordbi is running on.

use std::ptr;

use crate::com::{check, ComPtr, Result};
use crate::cordebug::ICorDebugModule;

/// Null-terminated UTF-16, for `[in] LPCWSTR` parameters.
pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// `ICorDebugModule::GetName`, using the usual two-call query-then-fetch shape.
pub fn module_name(module: &ComPtr<ICorDebugModule>) -> Result<String> {
    unsafe {
        let mut needed: u32 = 0;
        let hr = (module.vtbl().GetName)(module.as_raw(), 0, &mut needed, ptr::null_mut());
        // Some implementations dislike the null-buffer query; fall back to a fixed buffer.
        let capacity = if hr >= 0 && needed > 0 { needed as usize } else { 1024 };

        let mut buf = vec![0u16; capacity];
        let mut got: u32 = 0;
        check(
            (module.vtbl().GetName)(module.as_raw(), capacity as u32, &mut got, buf.as_mut_ptr()),
            "ICorDebugModule::GetName",
        )?;
        Ok(from_wide(&buf))
    }
}

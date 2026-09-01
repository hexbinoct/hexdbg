//! UTF-16 helpers. ICorDebug is a Windows COM API, so every string on the boundary is
//! null-terminated UTF-16 regardless of which platform mscordbi is running on.

/// Null-terminated UTF-16, for `[in] LPCWSTR` parameters.
pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// The usual two-call query-then-fetch shape for a `GetName`-style method:
/// `f(capacity, &mut needed, buffer)`.
///
/// # Safety
/// `f` must write at most `capacity` UTF-16 units into the buffer it is handed.
pub unsafe fn read_wide<F>(mut f: F) -> crate::com::Result<String>
where
    F: FnMut(u32, *mut u32, *mut u16) -> crate::com::Hresult,
{
    let mut needed: u32 = 0;
    let hr = f(0, &mut needed, std::ptr::null_mut());
    // Some implementations dislike the null-buffer query; fall back to a fixed buffer.
    let capacity = if hr >= 0 && needed > 0 { needed as usize } else { 1024 };
    let mut buf = vec![0u16; capacity];
    let mut got: u32 = 0;
    crate::com::check(f(capacity as u32, &mut got, buf.as_mut_ptr()), "read_wide")?;
    Ok(from_wide(&buf))
}

//! The multi-byte legacy encodings (Chinese, Japanese, Korean) are decoded
//! by Windows: their tables hold tens of thousands of entries that the
//! operating system already has in memory.

#[link(name = "kernel32")]
unsafe extern "system" {
    fn MultiByteToWideChar(
        code_page: u32,
        flags: u32,
        bytes: *const u8,
        byte_count: i32,
        wide: *mut u16,
        wide_count: i32,
    ) -> i32;
}

/// Decodes `bytes` from a Windows code page; bytes that are not valid in it
/// become U+FFFD. `None` when Windows does not know the code page.
pub(crate) fn decode(code_page: u32, bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() {
        return Some(String::new());
    }
    // The call takes a 32-bit length. Nothing that large is ever fetched;
    // whatever lies beyond it is left out rather than read out of bounds.
    let length = bytes.len().min(i32::MAX as usize) as i32;
    // SAFETY: `bytes` is valid for `length` bytes; a null output with size 0
    // asks only for the number of UTF-16 units needed.
    let needed = unsafe {
        MultiByteToWideChar(
            code_page,
            0,
            bytes.as_ptr(),
            length,
            std::ptr::null_mut(),
            0,
        )
    };
    if needed <= 0 {
        return None;
    }
    let mut wide = vec![0u16; needed as usize];
    // SAFETY: `wide` has room for exactly the `needed` units asked for above.
    let written = unsafe {
        MultiByteToWideChar(
            code_page,
            0,
            bytes.as_ptr(),
            length,
            wide.as_mut_ptr(),
            needed,
        )
    };
    if written <= 0 {
        return None;
    }
    wide.truncate(written as usize);
    Some(String::from_utf16_lossy(&wide))
}

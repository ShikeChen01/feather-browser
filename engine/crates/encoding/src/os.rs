//! The multi-byte legacy encodings (Chinese, Japanese, Korean) are decoded
//! by the operating system: their tables hold tens of thousands of entries
//! that the OS already has in memory (`MultiByteToWideChar` on Windows,
//! POSIX `iconv` on Linux and macOS).

#[cfg(windows)]
mod platform {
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
}

#[cfg(unix)]
mod platform {
    use std::ffi::{c_char, c_int, c_void};

    type IconvT = *mut c_void;
    const ICONV_INVALID: IconvT = usize::MAX as IconvT;

    const E2BIG: i32 = 7;
    const EINVAL: i32 = 22;
    #[cfg(target_os = "macos")]
    const EILSEQ: i32 = 92;
    #[cfg(target_os = "linux")]
    const EILSEQ: i32 = 84;
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    const EILSEQ: i32 = 86;

    // On macOS, `iconv_*` lives in `libiconv.dylib`. On Linux glibc, it is
    // part of `libc` and must not be linked with `-liconv`.
    #[cfg_attr(target_os = "macos", link(name = "iconv"))]
    unsafe extern "C" {
        fn iconv_open(tocode: *const c_char, fromcode: *const c_char) -> IconvT;
        fn iconv(
            cd: IconvT,
            inbuf: *mut *mut c_char,
            inbytesleft: *mut usize,
            outbuf: *mut *mut c_char,
            outbytesleft: *mut usize,
        ) -> usize;
        fn iconv_close(cd: IconvT) -> c_int;
    }

    struct IconvHandle(IconvT);

    impl IconvHandle {
        fn open(fromcode: &[u8]) -> Option<Self> {
            debug_assert_eq!(fromcode.last().copied(), Some(0));
            const UTF8: &[u8] = b"UTF-8\0";
            // SAFETY: Both `UTF8` and `fromcode` are NUL-terminated C strings.
            let cd = unsafe {
                iconv_open(
                    UTF8.as_ptr().cast::<c_char>(),
                    fromcode.as_ptr().cast::<c_char>(),
                )
            };
            if cd == ICONV_INVALID {
                None
            } else {
                Some(Self(cd))
            }
        }
    }

    impl Drop for IconvHandle {
        fn drop(&mut self) {
            // SAFETY: `self.0` was returned by `iconv_open` and is not
            // `ICONV_INVALID`; it is closed exactly once here.
            unsafe {
                iconv_close(self.0);
            }
        }
    }

    fn code_page_names(code_page: u32) -> &'static [&'static [u8]] {
        match code_page {
            936 => &[b"GBK\0", b"CP936\0"],
            54936 => &[b"GB18030\0"],
            950 => &[b"BIG5-HKSCS\0", b"BIG5\0"],
            20932 => &[b"EUC-JP\0"],
            50220 => &[b"ISO-2022-JP\0"],
            932 => &[b"CP932\0", b"SHIFT_JIS\0"],
            949 => &[b"CP949\0", b"EUC-KR\0"],
            _ => &[],
        }
    }

    /// Decodes `bytes` from a Windows CJK code page via POSIX `iconv`; invalid
    /// byte sequences become U+FFFD. `None` when the code page is unknown.
    pub(crate) fn decode(code_page: u32, bytes: &[u8]) -> Option<String> {
        if bytes.is_empty() {
            return Some(String::new());
        }
        let cd = code_page_names(code_page)
            .iter()
            .find_map(|name| IconvHandle::open(name))?;

        let mut result = Vec::with_capacity(bytes.len().saturating_add(bytes.len() / 2));
        let mut out_buf = [0u8; 4096];

        let mut in_ptr = bytes.as_ptr() as *mut c_char;
        let mut in_left = bytes.len();

        while in_left > 0 {
            let mut out_ptr = out_buf.as_mut_ptr().cast::<c_char>();
            let mut out_left = out_buf.len();

            // SAFETY: `cd.0` is an open `iconv_t`; `in_ptr` points within
            // `bytes` with `in_left` readable bytes (POSIX `iconv` never
            // mutates input bytes despite its `char **` signature); `out_ptr`
            // points to `out_buf` with `out_left` writable bytes.
            let rc = unsafe { iconv(cd.0, &mut in_ptr, &mut in_left, &mut out_ptr, &mut out_left) };
            let written = out_buf.len().saturating_sub(out_left);
            if written > 0 {
                result.extend_from_slice(&out_buf[..written]);
            }

            if rc != usize::MAX {
                break;
            }

            match std::io::Error::last_os_error().raw_os_error() {
                Some(E2BIG) => {
                    if written == 0 {
                        // Defensive guard against a buggy iconv returning E2BIG
                        // without consuming input or producing output.
                        result.extend_from_slice("\u{FFFD}".as_bytes());
                        // SAFETY: `in_left > 0` guarantees advancing by 1 stays
                        // within `bytes` (or one-past-end).
                        in_ptr = unsafe { in_ptr.add(1) };
                        in_left -= 1;
                    }
                }
                Some(EILSEQ | EINVAL) => {
                    result.extend_from_slice("\u{FFFD}".as_bytes());
                    if in_left > 0 {
                        // SAFETY: `in_left > 0` guarantees advancing by 1 stays
                        // within `bytes` (or one-past-end).
                        in_ptr = unsafe { in_ptr.add(1) };
                        in_left -= 1;
                    }
                }
                _ => {
                    result.extend_from_slice("\u{FFFD}".as_bytes());
                    if in_left > 0 {
                        // SAFETY: `in_left > 0` guarantees advancing by 1 stays
                        // within `bytes` (or one-past-end).
                        in_ptr = unsafe { in_ptr.add(1) };
                        in_left -= 1;
                    } else {
                        break;
                    }
                }
            }
        }

        // Flush any shift state (e.g., ISO-2022-JP) to the initial state.
        for _ in 0..16 {
            let mut out_ptr = out_buf.as_mut_ptr().cast::<c_char>();
            let mut out_left = out_buf.len();
            // SAFETY: Passing NULL `inbuf`/`inbytesleft` resets `cd.0` to its
            // initial shift state and writes any trailing output into `out_buf`.
            let rc = unsafe {
                iconv(
                    cd.0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut out_ptr,
                    &mut out_left,
                )
            };
            let written = out_buf.len().saturating_sub(out_left);
            if written > 0 {
                result.extend_from_slice(&out_buf[..written]);
            }
            if rc != usize::MAX || std::io::Error::last_os_error().raw_os_error() != Some(E2BIG) {
                break;
            }
        }

        Some(
            String::from_utf8(result)
                .unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned()),
        )
    }
}

#[cfg(not(any(windows, unix)))]
mod platform {
    pub(crate) fn decode(_code_page: u32, _bytes: &[u8]) -> Option<String> {
        None
    }
}

pub(crate) use platform::decode;

#[cfg(test)]
mod tests {
    use super::decode;

    #[test]
    fn decodes_all_seven_cjk_code_pages() {
        let japanese = "\u{65e5}\u{672c}\u{8a9e}";
        assert_eq!(
            decode(932, b"\x93\xFA\x96\x7B\x8C\xEA").as_deref(),
            Some(japanese)
        );
        assert_eq!(
            decode(20932, b"\xC6\xFC\xCB\xDC\xB8\xEC").as_deref(),
            Some(japanese)
        );
        assert_eq!(
            decode(50220, b"\x1B$BF|K\\8l\x1B(B").as_deref(),
            Some(japanese)
        );
        // ISO-2022-JP without trailing ASCII shift-out still flushes cleanly.
        assert_eq!(decode(50220, b"\x1B$BF|K\\8l").as_deref(), Some(japanese));

        let chinese = "\u{4e2d}\u{6587}";
        assert_eq!(decode(936, b"\xD6\xD0\xCE\xC4").as_deref(), Some(chinese));
        assert_eq!(decode(54936, b"\xD6\xD0\xCE\xC4").as_deref(), Some(chinese));
        assert_eq!(decode(950, b"\xA4\xA4\xA4\xE5").as_deref(), Some(chinese));
        assert_eq!(
            decode(949, b"\xC7\xD1\xB1\xB9\xBE\xEE").as_deref(),
            Some("\u{d55c}\u{ad6d}\u{c5b4}")
        );
        assert_eq!(decode(932, b"").as_deref(), Some(""));
        assert_eq!(decode(999_999, b"abc"), None);
    }

    #[test]
    fn invalid_and_truncated_sequences_recover_without_panic() {
        // Invalid byte in GB18030 followed by ASCII.
        let s = decode(54936, b"a\xFFb").unwrap();
        assert!(
            s.starts_with('a') && s.ends_with('b') && (s.contains('\u{FFFD}') || s.contains('?')),
            "unexpected decoded string: {s:?}"
        );
        // Truncated 2-byte lead byte at EOF in GB18030.
        let trunc = decode(54936, b"hi\xD6").unwrap();
        assert!(
            trunc.starts_with("hi") && (trunc.ends_with('\u{FFFD}') || trunc.ends_with('?')),
            "unexpected truncated decode: {trunc:?}"
        );

        #[cfg(unix)]
        {
            // Unix iconv backend must specifically emit U+FFFD on EILSEQ/EINVAL.
            assert_eq!(decode(54936, b"a\xFFb").as_deref(), Some("a\u{FFFD}b"));
            assert_eq!(decode(54936, b"hi\xD6").as_deref(), Some("hi\u{FFFD}"));
            assert_eq!(decode(932, b"a\xFFb").as_deref(), Some("a\u{FFFD}b"));
            assert_eq!(decode(20932, b"a\xFFb").as_deref(), Some("a\u{FFFD}b"));
            assert_eq!(decode(936, b"hi\xD6").as_deref(), Some("hi\u{FFFD}"));
        }
    }

    #[test]
    fn large_cjk_buffer_spans_multiple_iconv_chunks() {
        // 3000 Japanese characters -> 9000 UTF-8 bytes (> 4096-byte chunk buffer).
        let mut input = Vec::with_capacity(6000);
        for _ in 0..3000 {
            input.extend_from_slice(b"\x93\xFA");
        }
        let decoded = decode(932, &input).unwrap();
        assert_eq!(decoded.chars().count(), 3000);
        assert!(decoded.chars().all(|c| c == '\u{65e5}'));
    }
}

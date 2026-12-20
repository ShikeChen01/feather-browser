//! Unix cryptographic backend for `feather-wincrypto`.
//!
//! - On macOS: binds CommonCrypto (`CC_SHA*` and `CCRandomGenerateBytes`) from
//!   `libSystem` (linked automatically on Darwin).
//! - On Linux (and other Unix targets): dynamically resolves OpenSSL EVP_MD
//!   from `libcrypto.so.3` / `libcrypto.so.1.1` / `libcrypto.so` via `dlopen`
//!   and obtains random bytes from `getrandom(2)` (with `/dev/urandom`
//!   fallback on `ENOSYS`).
//!
//! Preserves the exact internal contract of `ffi.rs` (`Status`,
//! `STATUS_INVALID_PARAMETER`, `digest`, `random`, and `RawHash`).

/// Status code compatible with the Windows CNG backend. Zero is success.
pub(crate) type Status = i32;

/// `STATUS_INVALID_PARAMETER`, used for invalid algorithm IDs or wrong output lengths.
pub(crate) const STATUS_INVALID_PARAMETER: Status = 0xC000_000D_u32 as i32;

const STATUS_UNSUCCESSFUL: Status = 0xC000_0001_u32 as i32;
#[cfg(not(target_os = "macos"))]
const STATUS_NOT_FOUND: Status = 0xC000_0225_u32 as i32;

const ALG_SHA1: u32 = 1;
const ALG_SHA256: u32 = 2;
const ALG_SHA384: u32 = 3;
const ALG_SHA512: u32 = 4;

fn expected_digest_len(alg: u32) -> Option<usize> {
    match alg {
        ALG_SHA1 => Some(20),
        ALG_SHA256 => Some(32),
        ALG_SHA384 => Some(48),
        ALG_SHA512 => Some(64),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// macOS: CommonCrypto (libSystem)
// ---------------------------------------------------------------------------
#[cfg(target_os = "macos")]
mod platform {
    use super::{
        ALG_SHA1, ALG_SHA256, ALG_SHA384, ALG_SHA512, STATUS_INVALID_PARAMETER,
        STATUS_UNSUCCESSFUL, Status, expected_digest_len,
    };
    use std::ffi::{c_int, c_void};

    unsafe extern "C" {
        fn CC_SHA1_Init(c: *mut c_void) -> c_int;
        fn CC_SHA1_Update(c: *mut c_void, data: *const c_void, len: u32) -> c_int;
        fn CC_SHA1_Final(md: *mut u8, c: *mut c_void) -> c_int;

        fn CC_SHA256_Init(c: *mut c_void) -> c_int;
        fn CC_SHA256_Update(c: *mut c_void, data: *const c_void, len: u32) -> c_int;
        fn CC_SHA256_Final(md: *mut u8, c: *mut c_void) -> c_int;

        fn CC_SHA384_Init(c: *mut c_void) -> c_int;
        fn CC_SHA384_Update(c: *mut c_void, data: *const c_void, len: u32) -> c_int;
        fn CC_SHA384_Final(md: *mut u8, c: *mut c_void) -> c_int;

        fn CC_SHA512_Init(c: *mut c_void) -> c_int;
        fn CC_SHA512_Update(c: *mut c_void, data: *const c_void, len: u32) -> c_int;
        fn CC_SHA512_Final(md: *mut u8, c: *mut c_void) -> c_int;

        fn CCRandomGenerateBytes(bytes: *mut c_void, count: usize) -> i32;
    }

    // CommonCrypto SHA contexts are fixed-size POD structs with no internal
    // pointers: CC_SHA1_CTX = 96 bytes, CC_SHA256_CTX = 104 bytes,
    // CC_SHA512_CTX (shared by SHA-384 and SHA-512) = 208 bytes, max align 8.
    // A 256-byte, 8-byte-aligned buffer accommodates all four contexts cleanly
    // and supports trivial bitwise duplication for `try_clone()`.
    #[derive(Clone, Debug)]
    #[repr(C, align(8))]
    struct CcState([u64; 32]);

    #[derive(Debug)]
    pub(crate) struct RawHash {
        alg: u32,
        state: CcState,
    }

    impl RawHash {
        pub(crate) fn new(alg: u32) -> Result<Self, Status> {
            let mut state = CcState([0u64; 32]);
            let ptr = state.0.as_mut_ptr().cast::<c_void>();
            // SAFETY: `state` is 256 bytes, 8-byte aligned, which is >= the
            // size and alignment of CC_SHA1_CTX (96), CC_SHA256_CTX (104), and
            // CC_SHA512_CTX (208).
            let rc = unsafe {
                match alg {
                    ALG_SHA1 => CC_SHA1_Init(ptr),
                    ALG_SHA256 => CC_SHA256_Init(ptr),
                    ALG_SHA384 => CC_SHA384_Init(ptr),
                    ALG_SHA512 => CC_SHA512_Init(ptr),
                    _ => return Err(STATUS_INVALID_PARAMETER),
                }
            };
            if rc != 1 {
                return Err(STATUS_UNSUCCESSFUL);
            }
            Ok(Self { alg, state })
        }

        pub(crate) fn update(&mut self, mut data: &[u8]) -> Result<(), Status> {
            let ptr = self.state.0.as_mut_ptr().cast::<c_void>();
            while !data.is_empty() {
                let chunk = data.len().min(u32::MAX as usize);
                // SAFETY: `self.state` was initialized for `self.alg` in `new`
                // and is exclusively borrowed (`&mut self`); `data` is valid
                // for reads of `chunk` bytes.
                let rc = unsafe {
                    match self.alg {
                        ALG_SHA1 => {
                            CC_SHA1_Update(ptr, data.as_ptr().cast::<c_void>(), chunk as u32)
                        }
                        ALG_SHA256 => {
                            CC_SHA256_Update(ptr, data.as_ptr().cast::<c_void>(), chunk as u32)
                        }
                        ALG_SHA384 => {
                            CC_SHA384_Update(ptr, data.as_ptr().cast::<c_void>(), chunk as u32)
                        }
                        ALG_SHA512 => {
                            CC_SHA512_Update(ptr, data.as_ptr().cast::<c_void>(), chunk as u32)
                        }
                        _ => return Err(STATUS_INVALID_PARAMETER),
                    }
                };
                if rc != 1 {
                    return Err(STATUS_UNSUCCESSFUL);
                }
                data = &data[chunk..];
            }
            Ok(())
        }

        pub(crate) fn finish(&mut self, out: &mut [u8]) -> Result<(), Status> {
            let Some(expected) = expected_digest_len(self.alg) else {
                return Err(STATUS_INVALID_PARAMETER);
            };
            if out.len() != expected {
                return Err(STATUS_INVALID_PARAMETER);
            }
            let ptr = self.state.0.as_mut_ptr().cast::<c_void>();
            // SAFETY: `self.state` was initialized for `self.alg` and `out` has
            // exact length `expected` bytes required by the corresponding
            // `CC_SHA*_Final` routine.
            let rc = unsafe {
                match self.alg {
                    ALG_SHA1 => CC_SHA1_Final(out.as_mut_ptr(), ptr),
                    ALG_SHA256 => CC_SHA256_Final(out.as_mut_ptr(), ptr),
                    ALG_SHA384 => CC_SHA384_Final(out.as_mut_ptr(), ptr),
                    ALG_SHA512 => CC_SHA512_Final(out.as_mut_ptr(), ptr),
                    _ => return Err(STATUS_INVALID_PARAMETER),
                }
            };
            if rc == 1 {
                Ok(())
            } else {
                Err(STATUS_UNSUCCESSFUL)
            }
        }

        pub(crate) fn duplicate(&mut self) -> Result<Self, Status> {
            Ok(Self {
                alg: self.alg,
                state: self.state.clone(),
            })
        }
    }

    pub(crate) fn digest(alg: u32, data: &[u8], out: &mut [u8]) -> Result<(), Status> {
        let mut hasher = RawHash::new(alg)?;
        hasher.update(data)?;
        hasher.finish(out)
    }

    pub(crate) fn random(out: &mut [u8]) -> Result<(), Status> {
        if out.is_empty() {
            return Ok(());
        }
        // SAFETY: `out` is valid for writes of `out.len()` bytes; CommonCrypto
        // writes `out.len()` CSPRNG bytes and returns 0 (`kCCSuccess`) on success.
        let rc = unsafe { CCRandomGenerateBytes(out.as_mut_ptr().cast::<c_void>(), out.len()) };
        if rc == 0 {
            Ok(())
        } else {
            Err(STATUS_UNSUCCESSFUL)
        }
    }
}

// ---------------------------------------------------------------------------
// Linux & other Unix: dlopen OpenSSL libcrypto EVP_MD + getrandom / urandom
// ---------------------------------------------------------------------------
#[cfg(not(target_os = "macos"))]
mod platform {
    use super::{
        ALG_SHA1, ALG_SHA256, ALG_SHA384, ALG_SHA512, STATUS_INVALID_PARAMETER, STATUS_NOT_FOUND,
        STATUS_UNSUCCESSFUL, Status, expected_digest_len,
    };
    use std::ffi::{c_char, c_int, c_void};
    use std::ptr::NonNull;
    use std::sync::OnceLock;

    const RTLD_LAZY: c_int = 1;

    unsafe extern "C" {
        fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        fn dlclose(handle: *mut c_void) -> c_int;
    }

    type EvpMdCtxNewFn = unsafe extern "C" fn() -> *mut c_void;
    type EvpMdCtxFreeFn = unsafe extern "C" fn(*mut c_void);
    type EvpMdCtxCopyExFn = unsafe extern "C" fn(*mut c_void, *const c_void) -> c_int;
    type EvpDigestInitExFn = unsafe extern "C" fn(*mut c_void, *const c_void, *mut c_void) -> c_int;
    type EvpDigestUpdateFn = unsafe extern "C" fn(*mut c_void, *const c_void, usize) -> c_int;
    type EvpDigestFinalExFn = unsafe extern "C" fn(*mut c_void, *mut u8, *mut u32) -> c_int;
    type EvpDigestFn = unsafe extern "C" fn(
        *const c_void,
        usize,
        *mut u8,
        *mut u32,
        *const c_void,
        *mut c_void,
    ) -> c_int;
    type EvpMdFn = unsafe extern "C" fn() -> *const c_void;

    struct OpenSslApi {
        _handle: *mut c_void,
        evp_md_ctx_new: EvpMdCtxNewFn,
        evp_md_ctx_free: EvpMdCtxFreeFn,
        evp_md_ctx_copy_ex: EvpMdCtxCopyExFn,
        evp_digest_init_ex: EvpDigestInitExFn,
        evp_digest_update: EvpDigestUpdateFn,
        evp_digest_final_ex: EvpDigestFinalExFn,
        evp_digest: EvpDigestFn,
        evp_sha1: EvpMdFn,
        evp_sha256: EvpMdFn,
        evp_sha384: EvpMdFn,
        evp_sha512: EvpMdFn,
    }

    // SAFETY: `OpenSslApi` stores immutable function pointers and a `dlopen`
    // handle kept open for the lifetime of the process. OpenSSL 1.1+/3.x
    // EVP_MD descriptors and entry points are thread-safe.
    unsafe impl Send for OpenSslApi {}
    // SAFETY: See `Send` impl above; all fields are immutable after init.
    unsafe impl Sync for OpenSslApi {}

    impl OpenSslApi {
        fn md_for(&self, alg: u32) -> Result<*const c_void, Status> {
            // SAFETY: Each `evp_sha*` function pointer was resolved from
            // `libcrypto` and returns a static immutable `const EVP_MD*`.
            let md = unsafe {
                match alg {
                    ALG_SHA1 => (self.evp_sha1)(),
                    ALG_SHA256 => (self.evp_sha256)(),
                    ALG_SHA384 => (self.evp_sha384)(),
                    ALG_SHA512 => (self.evp_sha512)(),
                    _ => return Err(STATUS_INVALID_PARAMETER),
                }
            };
            if md.is_null() {
                Err(STATUS_UNSUCCESSFUL)
            } else {
                Ok(md)
            }
        }
    }

    unsafe fn load_sym<T: Copy>(handle: *mut c_void, name: &[u8]) -> Option<T> {
        debug_assert_eq!(name.last().copied(), Some(0));
        // SAFETY: Caller passes a valid `dlopen` handle and a NUL-terminated
        // symbol name.
        let sym = unsafe { dlsym(handle, name.as_ptr().cast::<c_char>()) };
        if sym.is_null() {
            return None;
        }
        debug_assert_eq!(std::mem::size_of::<T>(), std::mem::size_of::<*mut c_void>());
        // SAFETY: POSIX guarantees `dlsym` returns a function pointer
        // compatible with `void*` of identical size; caller chooses the exact
        // C ABI signature `T` exported by OpenSSL `libcrypto`.
        Some(unsafe { std::mem::transmute_copy(&sym) })
    }

    fn load_openssl() -> Option<OpenSslApi> {
        const CANDIDATES: [&[u8]; 3] = [
            b"libcrypto.so.3\0",
            b"libcrypto.so.1.1\0",
            b"libcrypto.so\0",
        ];

        for soname in CANDIDATES {
            // SAFETY: `soname` is a NUL-terminated static byte slice.
            let handle = unsafe { dlopen(soname.as_ptr().cast::<c_char>(), RTLD_LAZY) };
            if handle.is_null() {
                continue;
            }
            // SAFETY: `handle` is a live `dlopen` handle for OpenSSL libcrypto
            // and every requested symbol matches OpenSSL's public C EVP ABI.
            let loaded = unsafe {
                (|| {
                    Some(OpenSslApi {
                        _handle: handle,
                        evp_md_ctx_new: load_sym(handle, b"EVP_MD_CTX_new\0")?,
                        evp_md_ctx_free: load_sym(handle, b"EVP_MD_CTX_free\0")?,
                        evp_md_ctx_copy_ex: load_sym(handle, b"EVP_MD_CTX_copy_ex\0")?,
                        evp_digest_init_ex: load_sym(handle, b"EVP_DigestInit_ex\0")?,
                        evp_digest_update: load_sym(handle, b"EVP_DigestUpdate\0")?,
                        evp_digest_final_ex: load_sym(handle, b"EVP_DigestFinal_ex\0")?,
                        evp_digest: load_sym(handle, b"EVP_Digest\0")?,
                        evp_sha1: load_sym(handle, b"EVP_sha1\0")?,
                        evp_sha256: load_sym(handle, b"EVP_sha256\0")?,
                        evp_sha384: load_sym(handle, b"EVP_sha384\0")?,
                        evp_sha512: load_sym(handle, b"EVP_sha512\0")?,
                    })
                })()
            };
            if loaded.is_some() {
                return loaded;
            }
            // SAFETY: `handle` was opened above and is not retained on failure.
            unsafe {
                dlclose(handle);
            }
        }
        None
    }

    fn openssl() -> Result<&'static OpenSslApi, Status> {
        static API: OnceLock<Option<OpenSslApi>> = OnceLock::new();
        API.get_or_init(load_openssl)
            .as_ref()
            .ok_or(STATUS_NOT_FOUND)
    }

    #[derive(Debug)]
    pub(crate) struct RawHash {
        alg: u32,
        ctx: NonNull<c_void>,
    }

    // SAFETY: An OpenSSL `EVP_MD_CTX` is not bound to the thread that created
    // it; it only requires exclusive access during operations. `RawHash` owns
    // the context exclusively and `Hasher` guards shared `try_clone()` with a
    // `Mutex`.
    unsafe impl Send for RawHash {}

    impl RawHash {
        pub(crate) fn new(alg: u32) -> Result<Self, Status> {
            let api = openssl()?;
            let md = api.md_for(alg)?;
            // SAFETY: `evp_md_ctx_new` allocates a fresh `EVP_MD_CTX`.
            let raw = unsafe { (api.evp_md_ctx_new)() };
            let ctx = NonNull::new(raw).ok_or(STATUS_UNSUCCESSFUL)?;
            // SAFETY: `ctx` is freshly allocated and `md` is a valid static
            // `const EVP_MD*` from the same `libcrypto` instance.
            let rc = unsafe { (api.evp_digest_init_ex)(ctx.as_ptr(), md, std::ptr::null_mut()) };
            if rc != 1 {
                // SAFETY: `ctx` is owned here and not yet returned.
                unsafe { (api.evp_md_ctx_free)(ctx.as_ptr()) };
                return Err(STATUS_UNSUCCESSFUL);
            }
            Ok(Self { alg, ctx })
        }

        pub(crate) fn update(&mut self, data: &[u8]) -> Result<(), Status> {
            if data.is_empty() {
                return Ok(());
            }
            let api = openssl()?;
            // SAFETY: `self.ctx` is live and exclusively borrowed (`&mut self`);
            // `data` is valid for reads of `data.len()` bytes.
            let rc = unsafe {
                (api.evp_digest_update)(
                    self.ctx.as_ptr(),
                    data.as_ptr().cast::<c_void>(),
                    data.len(),
                )
            };
            if rc == 1 {
                Ok(())
            } else {
                Err(STATUS_UNSUCCESSFUL)
            }
        }

        pub(crate) fn finish(&mut self, out: &mut [u8]) -> Result<(), Status> {
            let Some(expected) = expected_digest_len(self.alg) else {
                return Err(STATUS_INVALID_PARAMETER);
            };
            if out.len() != expected {
                return Err(STATUS_INVALID_PARAMETER);
            }
            let api = openssl()?;
            let mut written: u32 = 0;
            // SAFETY: `self.ctx` is live and exclusively borrowed; `out` has
            // exact length `expected` matching the algorithm's digest length.
            let rc = unsafe {
                (api.evp_digest_final_ex)(self.ctx.as_ptr(), out.as_mut_ptr(), &mut written)
            };
            if rc == 1 && written as usize == expected {
                Ok(())
            } else {
                Err(STATUS_UNSUCCESSFUL)
            }
        }

        pub(crate) fn duplicate(&mut self) -> Result<Self, Status> {
            let api = openssl()?;
            // SAFETY: `evp_md_ctx_new` allocates a fresh `EVP_MD_CTX`.
            let raw = unsafe { (api.evp_md_ctx_new)() };
            let copy = NonNull::new(raw).ok_or(STATUS_UNSUCCESSFUL)?;
            // SAFETY: `copy` is freshly allocated and `self.ctx` is live and
            // exclusively borrowed (`&mut self`).
            let rc = unsafe { (api.evp_md_ctx_copy_ex)(copy.as_ptr(), self.ctx.as_ptr()) };
            if rc != 1 {
                // SAFETY: `copy` is owned here and not yet returned.
                unsafe { (api.evp_md_ctx_free)(copy.as_ptr()) };
                return Err(STATUS_UNSUCCESSFUL);
            }
            Ok(Self {
                alg: self.alg,
                ctx: copy,
            })
        }
    }

    impl Drop for RawHash {
        fn drop(&mut self) {
            if let Ok(api) = openssl() {
                // SAFETY: `self.ctx` was created by `evp_md_ctx_new`, is owned
                // exclusively by `self`, and is freed exactly once here.
                unsafe { (api.evp_md_ctx_free)(self.ctx.as_ptr()) };
            }
        }
    }

    pub(crate) fn digest(alg: u32, data: &[u8], out: &mut [u8]) -> Result<(), Status> {
        let Some(expected) = expected_digest_len(alg) else {
            return Err(STATUS_INVALID_PARAMETER);
        };
        if out.len() != expected {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let api = openssl()?;
        let md = api.md_for(alg)?;
        let empty: u8 = 0;
        let in_ptr = if data.is_empty() {
            std::ptr::addr_of!(empty).cast::<c_void>()
        } else {
            data.as_ptr().cast::<c_void>()
        };
        let mut written: u32 = 0;
        // SAFETY: `in_ptr` is valid for reads of `data.len()` bytes, `out` is
        // valid for writes of `expected` bytes, and `md` is a valid `EVP_MD*`.
        let rc = unsafe {
            (api.evp_digest)(
                in_ptr,
                data.len(),
                out.as_mut_ptr(),
                &mut written,
                md,
                std::ptr::null_mut(),
            )
        };
        if rc == 1 && written as usize == expected {
            Ok(())
        } else {
            Err(STATUS_UNSUCCESSFUL)
        }
    }

    fn fill_from_urandom(mut out: &mut [u8]) -> Result<(), Status> {
        use std::fs::File;
        use std::io::{ErrorKind, Read};

        let mut file = File::open("/dev/urandom").map_err(|_| STATUS_UNSUCCESSFUL)?;
        while !out.is_empty() {
            match file.read(out) {
                Ok(0) => return Err(STATUS_UNSUCCESSFUL),
                Ok(n) => out = &mut out[n..],
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(_) => return Err(STATUS_UNSUCCESSFUL),
            }
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn random(mut out: &mut [u8]) -> Result<(), Status> {
        use std::io::{Error, ErrorKind};

        unsafe extern "C" {
            fn getrandom(buf: *mut c_void, buflen: usize, flags: u32) -> isize;
        }

        // ENOSYS is 38 on Linux x86_64/aarch64/arm/i686/riscv64; also check
        // `ErrorKind::Unsupported` for portability across architectures.
        const LINUX_ENOSYS: i32 = 38;

        while !out.is_empty() {
            // SAFETY: `out` is valid for writes of `out.len()` bytes for the
            // duration of the syscall; `getrandom` writes at most `out.len()`.
            let n = unsafe { getrandom(out.as_mut_ptr().cast::<c_void>(), out.len(), 0) };
            if n > 0 {
                let filled = (n as usize).min(out.len());
                out = &mut out[filled..];
            } else if n == 0 {
                return Err(STATUS_UNSUCCESSFUL);
            } else {
                let err = Error::last_os_error();
                if err.kind() == ErrorKind::Interrupted {
                    continue;
                }
                if err.kind() == ErrorKind::Unsupported || err.raw_os_error() == Some(LINUX_ENOSYS)
                {
                    return fill_from_urandom(out);
                }
                return Err(STATUS_UNSUCCESSFUL);
            }
        }
        Ok(())
    }

    #[cfg(not(target_os = "linux"))]
    pub(crate) fn random(out: &mut [u8]) -> Result<(), Status> {
        fill_from_urandom(out)
    }
}

pub(crate) use platform::{RawHash, digest, random};

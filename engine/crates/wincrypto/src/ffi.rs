//! The only unsafe code in the crate: declarations for the C ABI in
//! `native/feather_crypto.h` and the thin safe wrappers over them. Keep the
//! two in step; the header is where each function's contract is written down.

use std::ffi::c_void;
use std::ptr::NonNull;

/// An NTSTATUS. Zero is success.
pub(crate) type Status = i32;

/// `STATUS_INVALID_PARAMETER`, also used here for an output of the wrong length.
pub(crate) const STATUS_INVALID_PARAMETER: Status = 0xC000_000D_u32 as i32;

unsafe extern "C" {
    fn feather_crypto_digest(
        alg: u32,
        data: *const u8,
        len: usize,
        out: *mut u8,
        out_len: usize,
    ) -> Status;
    fn feather_crypto_hash_new(alg: u32, out: *mut *mut c_void) -> Status;
    fn feather_crypto_hash_update(hash: *mut c_void, data: *const u8, len: usize) -> Status;
    fn feather_crypto_hash_finish(hash: *mut c_void, out: *mut u8, out_len: usize) -> Status;
    fn feather_crypto_hash_duplicate(hash: *mut c_void, out: *mut *mut c_void) -> Status;
    fn feather_crypto_hash_free(hash: *mut c_void);
    fn feather_crypto_random(out: *mut u8, len: usize) -> Status;
}

fn check(status: Status) -> Result<(), Status> {
    if status == 0 { Ok(()) } else { Err(status) }
}

/// One-shot digest of `data` into `out`, whose length the C side checks
/// against the algorithm's digest length.
pub(crate) fn digest(alg: u32, data: &[u8], out: &mut [u8]) -> Result<(), Status> {
    // SAFETY: `data` is valid for reads of `data.len()` bytes and `out` for
    // writes of `out.len()` bytes for the whole call; the C side reads and
    // writes only within those lengths and keeps neither pointer.
    check(unsafe {
        feather_crypto_digest(alg, data.as_ptr(), data.len(), out.as_mut_ptr(), out.len())
    })
}

/// Fills `out` from the system-preferred random number generator.
pub(crate) fn random(out: &mut [u8]) -> Result<(), Status> {
    // SAFETY: `out` is valid for writes of `out.len()` bytes for the call, and
    // the C side writes only within that length.
    check(unsafe { feather_crypto_random(out.as_mut_ptr(), out.len()) })
}

/// An owned CNG hash object (`BCRYPT_HASH_HANDLE`), destroyed on drop.
#[derive(Debug)]
pub(crate) struct RawHash(NonNull<c_void>);

// SAFETY: a CNG hash object is not tied to the thread that created it; it
// only must not be used by two threads at once. `RawHash` is owned (no
// aliasing handles exist), every operation that touches it takes `&mut self`,
// and `Hasher` puts it behind a `Mutex` for the one shared-access operation.
unsafe impl Send for RawHash {}

impl RawHash {
    pub(crate) fn new(alg: u32) -> Result<Self, Status> {
        let mut out: *mut c_void = std::ptr::null_mut();
        // SAFETY: `out` is a valid place for the C side to store a handle.
        check(unsafe { feather_crypto_hash_new(alg, &mut out) })?;
        NonNull::new(out).map(Self).ok_or(STATUS_INVALID_PARAMETER)
    }

    pub(crate) fn update(&mut self, data: &[u8]) -> Result<(), Status> {
        // SAFETY: the handle is live (owned by `self`, freed only in `drop`)
        // and used by this thread alone (`&mut self`); `data` is valid for
        // reads of `data.len()` bytes for the call.
        check(unsafe { feather_crypto_hash_update(self.0.as_ptr(), data.as_ptr(), data.len()) })
    }

    /// Writes the digest to `out`. CNG allows no further updates afterwards;
    /// callers consume the hash after calling this.
    pub(crate) fn finish(&mut self, out: &mut [u8]) -> Result<(), Status> {
        // SAFETY: the handle is live and exclusively borrowed; `out` is valid
        // for writes of `out.len()` bytes for the call.
        check(unsafe { feather_crypto_hash_finish(self.0.as_ptr(), out.as_mut_ptr(), out.len()) })
    }

    /// An independent copy with the same state. Takes `&mut self` so no other
    /// thread can use the source object during the copy.
    pub(crate) fn duplicate(&mut self) -> Result<Self, Status> {
        let mut out: *mut c_void = std::ptr::null_mut();
        // SAFETY: the source handle is live and exclusively borrowed; `out`
        // is a valid place for the C side to store the new handle.
        check(unsafe { feather_crypto_hash_duplicate(self.0.as_ptr(), &mut out) })?;
        NonNull::new(out).map(Self).ok_or(STATUS_INVALID_PARAMETER)
    }
}

impl Drop for RawHash {
    fn drop(&mut self) {
        // SAFETY: the handle came from `feather_crypto_hash_new` or
        // `_duplicate`, is owned by `self` alone and is freed exactly once here.
        unsafe { feather_crypto_hash_free(self.0.as_ptr()) }
    }
}

//! Cryptographic primitives from Windows CNG (`bcrypt.dll`) for the Feather
//! engine. Feather never implements cryptography itself: digests come from
//! `BCryptHash` / `BCryptCreateHash` and random bytes from `BCryptGenRandom`
//! with the system-preferred generator.
//!
//! ```
//! let digest = feather_wincrypto::sha256(b"abc")?;
//! assert_eq!(digest[0], 0xba);
//!
//! let mut h = feather_wincrypto::Hasher::new(feather_wincrypto::Algorithm::Sha256)?;
//! h.update(b"a")?;
//! h.update(b"bc")?;
//! assert_eq!(h.finish()?, digest.to_vec());
//!
//! let mut id = [0u8; 16];
//! feather_wincrypto::random_bytes(&mut id)?;
//! # Ok::<(), feather_wincrypto::Error>(())
//! ```
//!
//! Unsafe code lives only in the private `ffi` module.

#![deny(unsafe_code)]

#[cfg(windows)]
#[allow(unsafe_code)]
mod ffi;
#[cfg(unix)]
#[allow(unsafe_code)]
#[path = "unix.rs"]
mod ffi;

use std::fmt;
use std::sync::{Mutex, PoisonError};

/// A hash algorithm CNG provides.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Algorithm {
    /// SHA-1 (FIPS 180-4), 20-byte digest. Only for protocols that require
    /// it, such as the RFC 6455 `Sec-WebSocket-Accept` token.
    Sha1,
    /// SHA-256 (FIPS 180-4), 32-byte digest.
    Sha256,
    /// SHA-384 (FIPS 180-4), 48-byte digest.
    Sha384,
    /// SHA-512 (FIPS 180-4), 64-byte digest.
    Sha512,
}

impl Algorithm {
    /// Digest length in bytes.
    pub const fn digest_len(self) -> usize {
        match self {
            Self::Sha1 => 20,
            Self::Sha256 => 32,
            Self::Sha384 => 48,
            Self::Sha512 => 64,
        }
    }

    /// The id `native/feather_crypto.h` uses.
    const fn id(self) -> u32 {
        match self {
            Self::Sha1 => 1,
            Self::Sha256 => 2,
            Self::Sha384 => 3,
            Self::Sha512 => 4,
        }
    }
}

/// A failed CNG call, carrying its NTSTATUS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error {
    status: i32,
}

impl Error {
    /// The NTSTATUS CNG returned (negative on failure).
    pub const fn status(self) -> i32 {
        self.status
    }

    const fn invalid() -> Self {
        Self {
            status: ffi::STATUS_INVALID_PARAMETER,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        #[cfg(windows)]
        {
            write!(
                f,
                "Windows CNG call failed (NTSTATUS 0x{:08X})",
                self.status as u32
            )
        }
        #[cfg(not(windows))]
        {
            write!(
                f,
                "system crypto call failed (status 0x{:08X})",
                self.status as u32
            )
        }
    }
}

impl std::error::Error for Error {}

impl From<Error> for std::io::Error {
    fn from(err: Error) -> Self {
        std::io::Error::other(err)
    }
}

fn wrap(status: i32) -> Error {
    Error { status }
}

/// Hashes `data` with `algorithm` into `out`, which must be exactly
/// [`Algorithm::digest_len`] bytes long.
pub fn digest_into(algorithm: Algorithm, data: &[u8], out: &mut [u8]) -> Result<(), Error> {
    if out.len() != algorithm.digest_len() {
        return Err(Error::invalid());
    }
    ffi::digest(algorithm.id(), data, out).map_err(wrap)
}

/// Hashes `data` with `algorithm`.
pub fn digest(algorithm: Algorithm, data: &[u8]) -> Result<Vec<u8>, Error> {
    let mut out = vec![0u8; algorithm.digest_len()];
    digest_into(algorithm, data, &mut out)?;
    Ok(out)
}

fn fixed<const N: usize>(algorithm: Algorithm, data: &[u8]) -> Result<[u8; N], Error> {
    let mut out = [0u8; N];
    digest_into(algorithm, data, &mut out)?;
    Ok(out)
}

/// SHA-1 of `data`.
pub fn sha1(data: &[u8]) -> Result<[u8; 20], Error> {
    fixed(Algorithm::Sha1, data)
}

/// SHA-256 of `data`.
pub fn sha256(data: &[u8]) -> Result<[u8; 32], Error> {
    fixed(Algorithm::Sha256, data)
}

/// SHA-384 of `data`.
pub fn sha384(data: &[u8]) -> Result<[u8; 48], Error> {
    fixed(Algorithm::Sha384, data)
}

/// SHA-512 of `data`.
pub fn sha512(data: &[u8]) -> Result<[u8; 64], Error> {
    fixed(Algorithm::Sha512, data)
}

/// Fills `out` with cryptographically secure random bytes.
pub fn random_bytes(out: &mut [u8]) -> Result<(), Error> {
    ffi::random(out).map_err(wrap)
}

/// A streaming hash over a CNG hash object.
pub struct Hasher {
    algorithm: Algorithm,
    // Behind a mutex only so that `try_clone(&self)` cannot race another
    // `try_clone` on the same object; `update` and `finish` own the object
    // exclusively and never lock.
    raw: Mutex<ffi::RawHash>,
}

impl fmt::Debug for Hasher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Hasher")
            .field("algorithm", &self.algorithm)
            .finish_non_exhaustive()
    }
}

impl Hasher {
    /// Starts a new hash.
    pub fn new(algorithm: Algorithm) -> Result<Self, Error> {
        let raw = ffi::RawHash::new(algorithm.id()).map_err(wrap)?;
        Ok(Self {
            algorithm,
            raw: Mutex::new(raw),
        })
    }

    /// The algorithm this hash computes.
    pub const fn algorithm(&self) -> Algorithm {
        self.algorithm
    }

    /// Feeds `data` into the hash.
    pub fn update(&mut self, data: &[u8]) -> Result<(), Error> {
        self.raw
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .update(data)
            .map_err(wrap)
    }

    /// A second hash with the same state, which then goes its own way.
    pub fn try_clone(&self) -> Result<Self, Error> {
        let copy = self
            .raw
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .duplicate()
            .map_err(wrap)?;
        Ok(Self {
            algorithm: self.algorithm,
            raw: Mutex::new(copy),
        })
    }

    /// Finishes the hash into `out`, which must be exactly
    /// [`Algorithm::digest_len`] bytes long.
    pub fn finish_into(self, out: &mut [u8]) -> Result<(), Error> {
        if out.len() != self.algorithm.digest_len() {
            return Err(Error::invalid());
        }
        self.raw
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner)
            .finish(out)
            .map_err(wrap)
    }

    /// Finishes the hash.
    pub fn finish(self) -> Result<Vec<u8>, Error> {
        let mut out = vec![0u8; self.algorithm.digest_len()];
        self.finish_into(&mut out)?;
        Ok(out)
    }
}

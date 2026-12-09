//! SHA-256, SHA-384 and SHA-512 digests plus RFC 4648 Base64, for W3C
//! Subresource Integrity (SRI) and Content Security Policy (CSP Level 3)
//! hash-source verification.
//!
//! The digests are computed by Windows CNG through `feather-wincrypto`; this
//! crate implements no cryptography. Base64 is an encoding and lives here.

use std::fmt;

/// Cryptographic hash algorithms supported by W3C SRI and CSP Level 3.
///
/// Ordered from weakest to strongest (`Sha256 < Sha384 < Sha512`) per W3C SRI
/// §3.3.3.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum HashAlgorithm {
    Sha256,
    Sha384,
    Sha512,
}

impl HashAlgorithm {
    /// Parses an algorithm token ASCII case-insensitively (`sha256`, `sha384`, `sha512`).
    pub fn from_name(name: &str) -> Option<Self> {
        if name.eq_ignore_ascii_case("sha256") {
            Some(Self::Sha256)
        } else if name.eq_ignore_ascii_case("sha384") {
            Some(Self::Sha384)
        } else if name.eq_ignore_ascii_case("sha512") {
            Some(Self::Sha512)
        } else {
            None
        }
    }

    /// Canonical lowercase algorithm name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sha256 => "sha256",
            Self::Sha384 => "sha384",
            Self::Sha512 => "sha512",
        }
    }

    /// Digest length in bytes (32, 48, or 64).
    pub const fn digest_len(self) -> usize {
        match self {
            Self::Sha256 => 32,
            Self::Sha384 => 48,
            Self::Sha512 => 64,
        }
    }
}

impl fmt::Display for HashAlgorithm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A fixed-size SHA-256, SHA-384, or SHA-512 digest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Digest {
    Sha256([u8; 32]),
    Sha384([u8; 48]),
    Sha512([u8; 64]),
}

impl Digest {
    /// Constructs a `Digest` if `bytes` has the exact length required by `algorithm`.
    pub fn from_slice(algorithm: HashAlgorithm, bytes: &[u8]) -> Option<Self> {
        match algorithm {
            HashAlgorithm::Sha256 => {
                let arr: [u8; 32] = bytes.try_into().ok()?;
                Some(Self::Sha256(arr))
            }
            HashAlgorithm::Sha384 => {
                let arr: [u8; 48] = bytes.try_into().ok()?;
                Some(Self::Sha384(arr))
            }
            HashAlgorithm::Sha512 => {
                let arr: [u8; 64] = bytes.try_into().ok()?;
                Some(Self::Sha512(arr))
            }
        }
    }

    /// Decodes a Base64 (standard or URL-safe) digest for `algorithm`.
    ///
    /// Returns `None` if `encoded` is invalid Base64 or does not decode to the
    /// exact digest length of `algorithm`.
    pub fn from_base64(algorithm: HashAlgorithm, encoded: &str) -> Option<Self> {
        // Max valid base64 length for SHA-512 (64 bytes) is 88 chars.
        if encoded.is_empty() || encoded.len() > 88 {
            return None;
        }
        let decoded = base64_decode(encoded)?;
        Self::from_slice(algorithm, &decoded)
    }

    /// The algorithm that produced this digest.
    pub const fn algorithm(&self) -> HashAlgorithm {
        match self {
            Self::Sha256(_) => HashAlgorithm::Sha256,
            Self::Sha384(_) => HashAlgorithm::Sha384,
            Self::Sha512(_) => HashAlgorithm::Sha512,
        }
    }

    /// Raw digest bytes.
    pub const fn as_bytes(&self) -> &[u8] {
        match self {
            Self::Sha256(b) => b.as_slice(),
            Self::Sha384(b) => b.as_slice(),
            Self::Sha512(b) => b.as_slice(),
        }
    }

    /// Constant-time comparison against another `Digest`.
    pub fn constant_time_eq(&self, other: &Self) -> bool {
        if self.algorithm() != other.algorithm() {
            return false;
        }
        constant_time_slice_eq(self.as_bytes(), other.as_bytes())
    }

    /// Standard Base64 encoding of the digest bytes.
    pub fn to_base64(&self) -> String {
        base64_encode(self.as_bytes())
    }

    /// Lowercase hexadecimal encoding of the digest bytes.
    pub fn to_hex(&self) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let bytes = self.as_bytes();
        let mut out = String::with_capacity(bytes.len() * 2);
        for &b in bytes {
            out.push(HEX[usize::from(b >> 4)] as char);
            out.push(HEX[usize::from(b & 0x0f)] as char);
        }
        out
    }
}

/// Constant-time byte-slice equality.
#[inline]
pub(crate) fn constant_time_slice_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Computes the digest of `data` using `algorithm`.
///
/// The digest comes from Windows CNG. In the practically impossible case that
/// CNG fails, the result is all zero bytes; SRI and CSP checks in this crate do
/// not use this function and fail closed instead.
pub fn compute_digest(algorithm: HashAlgorithm, data: &[u8]) -> Digest {
    try_compute_digest(algorithm, data).unwrap_or(match algorithm {
        HashAlgorithm::Sha256 => Digest::Sha256([0; 32]),
        HashAlgorithm::Sha384 => Digest::Sha384([0; 48]),
        HashAlgorithm::Sha512 => Digest::Sha512([0; 64]),
    })
}

/// Computes the digest of `data`, or `None` if Windows CNG failed. Policy
/// checks use this so a failure never counts as a match.
pub(crate) fn try_compute_digest(algorithm: HashAlgorithm, data: &[u8]) -> Option<Digest> {
    Some(match algorithm {
        HashAlgorithm::Sha256 => Digest::Sha256(feather_wincrypto::sha256(data).ok()?),
        HashAlgorithm::Sha384 => Digest::Sha384(feather_wincrypto::sha384(data).ok()?),
        HashAlgorithm::Sha512 => Digest::Sha512(feather_wincrypto::sha512(data).ok()?),
    })
}

// =========================================================================
// FIPS 180-4 SHA-256, SHA-384 and SHA-512, computed by Windows CNG
// =========================================================================

/// A CNG hash created on first use, so the hashers' `new` stays `const`.
#[derive(Debug)]
struct CngStream {
    algorithm: feather_wincrypto::Algorithm,
    hasher: Option<feather_wincrypto::Hasher>,
    failed: bool,
}

impl CngStream {
    const fn new(algorithm: feather_wincrypto::Algorithm) -> Self {
        Self {
            algorithm,
            hasher: None,
            failed: false,
        }
    }

    fn hasher(&mut self) -> Option<&mut feather_wincrypto::Hasher> {
        if self.failed {
            return None;
        }
        if self.hasher.is_none() {
            match feather_wincrypto::Hasher::new(self.algorithm) {
                Ok(h) => self.hasher = Some(h),
                Err(_) => {
                    self.failed = true;
                    return None;
                }
            }
        }
        self.hasher.as_mut()
    }

    fn update(&mut self, data: &[u8]) {
        if let Some(h) = self.hasher()
            && h.update(data).is_err()
        {
            self.failed = true;
        }
    }

    /// Writes the digest to `out`, or leaves it all zero if CNG failed.
    fn finalize_into(mut self, out: &mut [u8]) {
        let ok = self.hasher().is_some()
            && self.hasher.take().is_some_and(|h| h.finish_into(out).is_ok());
        if !ok {
            out.fill(0);
        }
    }
}

impl Clone for CngStream {
    fn clone(&self) -> Self {
        let hasher = match &self.hasher {
            Some(h) if !self.failed => h.try_clone().ok(),
            _ => None,
        };
        Self {
            algorithm: self.algorithm,
            failed: self.failed || (self.hasher.is_some() && hasher.is_none()),
            hasher,
        }
    }
}

macro_rules! cng_hasher {
    ($(#[$doc:meta])* $name:ident, $alg:ident, $len:literal) => {
        $(#[$doc])*
        ///
        /// The digest comes from Windows CNG; if CNG fails, `finalize`
        /// returns all zero bytes.
        #[derive(Clone, Debug)]
        pub struct $name(CngStream);

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl $name {
            /// Creates a fresh hasher.
            pub const fn new() -> Self {
                Self(CngStream::new(feather_wincrypto::Algorithm::$alg))
            }

            /// Feeds `data` into the hasher.
            pub fn update(&mut self, data: &[u8]) {
                self.0.update(data);
            }

            /// Finalizes the digest.
            pub fn finalize(self) -> [u8; $len] {
                let mut out = [0u8; $len];
                self.0.finalize_into(&mut out);
                out
            }
        }
    };
}

cng_hasher!(
    /// Streaming FIPS 180-4 SHA-256 hasher.
    Sha256, Sha256, 32
);
cng_hasher!(
    /// Streaming FIPS 180-4 SHA-384 hasher.
    Sha384, Sha384, 48
);
cng_hasher!(
    /// Streaming FIPS 180-4 SHA-512 hasher.
    Sha512, Sha512, 64
);

/// Computes the FIPS 180-4 SHA-256 digest of `data` (all zero if CNG fails).
pub fn sha256(data: &[u8]) -> [u8; 32] {
    feather_wincrypto::sha256(data).unwrap_or([0; 32])
}

/// Computes the FIPS 180-4 SHA-384 digest of `data` (all zero if CNG fails).
pub fn sha384(data: &[u8]) -> [u8; 48] {
    feather_wincrypto::sha384(data).unwrap_or([0; 48])
}

/// Computes the FIPS 180-4 SHA-512 digest of `data` (all zero if CNG fails).
pub fn sha512(data: &[u8]) -> [u8; 64] {
    feather_wincrypto::sha512(data).unwrap_or([0; 64])
}

// =========================================================================
// RFC 4648 Base64 (standard & URL-safe, per W3C SRI & CSP3)
// =========================================================================

const B64_STD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const B64_URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Encodes `input` using standard RFC 4648 Base64 with `=` padding.
pub fn base64_encode(input: &[u8]) -> String {
    encode_with_alphabet(input, B64_STD, true)
}

/// Encodes `input` using URL-safe RFC 4648 Base64 (`-`, `_`) without padding.
pub fn base64url_encode(input: &[u8]) -> String {
    encode_with_alphabet(input, B64_URL, false)
}

fn encode_with_alphabet(input: &[u8], alphabet: &[u8; 64], pad: bool) -> String {
    let out_len = input.len().div_ceil(3).saturating_mul(4);
    let mut out = String::new();
    if out.try_reserve_exact(out_len).is_err() {
        return String::new();
    }

    let chunks = input.chunks_exact(3);
    let rem = chunks.remainder();
    for chunk in chunks {
        if let [b0, b1, b2] = *chunk {
            let n = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);
            out.push(alphabet[((n >> 18) & 0x3f) as usize] as char);
            out.push(alphabet[((n >> 12) & 0x3f) as usize] as char);
            out.push(alphabet[((n >> 6) & 0x3f) as usize] as char);
            out.push(alphabet[(n & 0x3f) as usize] as char);
        }
    }

    match *rem {
        [b0] => {
            let n = u32::from(b0) << 16;
            out.push(alphabet[((n >> 18) & 0x3f) as usize] as char);
            out.push(alphabet[((n >> 12) & 0x3f) as usize] as char);
            if pad {
                out.push('=');
                out.push('=');
            }
        }
        [b0, b1] => {
            let n = (u32::from(b0) << 16) | (u32::from(b1) << 8);
            out.push(alphabet[((n >> 18) & 0x3f) as usize] as char);
            out.push(alphabet[((n >> 12) & 0x3f) as usize] as char);
            out.push(alphabet[((n >> 6) & 0x3f) as usize] as char);
            if pad {
                out.push('=');
            }
        }
        _ => {}
    }

    out
}

#[inline]
const fn decode_b64_byte(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' | b'-' => Some(62),
        b'/' | b'_' => Some(63),
        _ => None,
    }
}

/// Checks whether `input` matches the W3C CSP3 / SRI `base64-value` syntax
/// (non-empty standard or URL-safe Base64 with valid optional `=` padding)
/// without allocating.
pub(crate) fn is_valid_base64_value(input: &str) -> bool {
    let bytes = input.as_bytes();
    if bytes.is_empty() {
        return false;
    }

    let mut pad_len = 0usize;
    let mut i = bytes.len();
    while i > 0 && bytes[i - 1] == b'=' {
        pad_len += 1;
        i -= 1;
    }
    if pad_len > 2 {
        return false;
    }
    if pad_len > 0 && !bytes.len().is_multiple_of(4) {
        return false;
    }

    let data = &bytes[..bytes.len() - pad_len];
    if data.is_empty() || data.len() % 4 == 1 {
        return false;
    }

    data.iter().all(|&b| decode_b64_byte(b).is_some())
}

/// Decodes standard or URL-safe Base64 (with optional `=` padding) per W3C
/// CSP3 and SRI.
///
/// Rejects invalid characters, misplaced padding, impossible trailing lengths,
/// and non-zero unused trailing bits.
pub fn base64_decode(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    if bytes.is_empty() {
        return Some(Vec::new());
    }

    let mut pad_len = 0usize;
    let mut end = bytes.len();
    while end > 0 && bytes[end - 1] == b'=' {
        pad_len += 1;
        end -= 1;
    }
    if pad_len > 2 {
        return None;
    }
    if pad_len > 0 && !bytes.len().is_multiple_of(4) {
        return None;
    }

    let data = &bytes[..end];
    let rem_len = data.len() % 4;
    if rem_len == 1 {
        return None;
    }
    if (pad_len == 1 && rem_len != 3) || (pad_len == 2 && rem_len != 2) {
        return None;
    }

    let out_len = (data.len() / 4) * 3
        + match rem_len {
            2 => 1,
            3 => 2,
            _ => 0,
        };
    let mut out = Vec::new();
    out.try_reserve_exact(out_len).ok()?;

    let chunks = data.chunks_exact(4);
    let rem = chunks.remainder();

    for chunk in chunks {
        if let [c0, c1, c2, c3] = *chunk {
            let v0 = decode_b64_byte(c0)?;
            let v1 = decode_b64_byte(c1)?;
            let v2 = decode_b64_byte(c2)?;
            let v3 = decode_b64_byte(c3)?;
            let n = (u32::from(v0) << 18)
                | (u32::from(v1) << 12)
                | (u32::from(v2) << 6)
                | u32::from(v3);
            out.push((n >> 16) as u8);
            out.push((n >> 8) as u8);
            out.push(n as u8);
        }
    }

    match *rem {
        [c0, c1] => {
            let v0 = decode_b64_byte(c0)?;
            let v1 = decode_b64_byte(c1)?;
            // Bottom 4 bits of v1 are unused padding bits and must be zero.
            if v1 & 0x0f != 0 {
                return None;
            }
            out.push((v0 << 2) | (v1 >> 4));
        }
        [c0, c1, c2] => {
            let v0 = decode_b64_byte(c0)?;
            let v1 = decode_b64_byte(c1)?;
            let v2 = decode_b64_byte(c2)?;
            // Bottom 2 bits of v2 are unused padding bits and must be zero.
            if v2 & 0x03 != 0 {
                return None;
            }
            out.push((v0 << 2) | (v1 >> 4));
            out.push((v1 << 4) | (v2 >> 2));
        }
        _ => {}
    }

    Some(out)
}

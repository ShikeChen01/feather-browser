//! W3C Subresource Integrity (SRI) metadata parsing and verification.
//!
//! Implements W3C Subresource Integrity §3.2 (parsing `integrity` attributes,
//! ignoring unknown algorithms and `?options` suffixes) and §3.3.5 (selecting
//! only the strongest recognized algorithm present: `sha512 > sha384 > sha256`).

use crate::hash::{Digest, HashAlgorithm, is_valid_base64_value, try_compute_digest};

/// Cap on the number of parsed integrity hashes retained per attribute to
/// prevent unbounded memory use on hostile inputs.
const MAX_INTEGRITY_HASHES: usize = 128;

/// Cap on total whitespace-separated tokens inspected in a single attribute.
const MAX_INTEGRITY_TOKENS: usize = 4096;

/// A single recognized integrity metadata entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct IntegrityHash {
    /// Recognized algorithm (`sha256`, `sha384`, or `sha512`).
    pub algorithm: HashAlgorithm,
    /// Decoded digest when the Base64 value decoded to the exact digest length
    /// for `algorithm`, or `None` if the Base64 syntax was valid but its
    /// decoded length did not match (so it still participates in algorithm
    /// precedence and fails verification rather than being silently ignored).
    pub digest: Option<Digest>,
}

/// Parsed W3C Subresource Integrity metadata from an `integrity` attribute.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IntegrityMetadata {
    hashes: Vec<IntegrityHash>,
}

impl IntegrityMetadata {
    /// Parses a whitespace-separated `integrity` attribute value per W3C SRI
    /// §3.2.
    ///
    /// - Splits on ASCII whitespace.
    /// - Strips any `?options` suffix from each token.
    /// - Accepts `sha256-<b64>`, `sha384-<b64>`, and `sha512-<b64>` (both
    ///   standard and URL-safe Base64).
    /// - Ignores unknown algorithms and syntactically malformed tokens.
    pub fn parse(attr: &str) -> Self {
        let mut hashes = Vec::new();

        for token in attr.split_ascii_whitespace().take(MAX_INTEGRITY_TOKENS) {
            if hashes.len() >= MAX_INTEGRITY_HASHES {
                break;
            }
            // Strip optional `?options` suffix per W3C SRI §3.2.
            let expression = match token.split_once('?') {
                Some((expr, _options)) => expr,
                None => token,
            };
            // Split on the FIRST `-` because Base64url values may contain `-`.
            let Some((alg_str, b64_str)) = expression.split_once('-') else {
                continue;
            };
            let Some(algorithm) = HashAlgorithm::from_name(alg_str) else {
                continue;
            };
            if !is_valid_base64_value(b64_str) {
                continue;
            }
            let digest = Digest::from_base64(algorithm, b64_str);
            hashes.push(IntegrityHash { algorithm, digest });
        }

        Self { hashes }
    }

    /// Returns `true` if no valid recognized integrity tokens were parsed.
    pub fn is_empty(&self) -> bool {
        self.hashes.is_empty()
    }

    /// All parsed recognized integrity tokens.
    pub fn hashes(&self) -> &[IntegrityHash] {
        &self.hashes
    }

    /// Returns the strongest recognized algorithm present (`sha512 > sha384 > sha256`).
    pub fn strongest_algorithm(&self) -> Option<HashAlgorithm> {
        self.hashes.iter().map(|h| h.algorithm).max()
    }

    /// Verifies `bytes` against this integrity metadata per W3C SRI §3.3.5.
    ///
    /// - If no valid recognized tokens are present, returns `true`.
    /// - Otherwise computes the digest ONLY for the strongest recognized
    ///   algorithm present (`sha512 > sha384 > sha256`) and returns `true` iff
    ///   at least one token of that strongest algorithm matches `bytes`.
    pub fn verify(&self, bytes: &[u8]) -> bool {
        let Some(strongest) = self.strongest_algorithm() else {
            return true;
        };

        // A digest that could not be computed matches nothing (fail closed).
        let Some(actual) = try_compute_digest(strongest, bytes) else {
            return false;
        };
        self.hashes
            .iter()
            .filter(|h| h.algorithm == strongest)
            .any(|h| matches!(h.digest, Some(ref expected) if expected.constant_time_eq(&actual)))
    }
}

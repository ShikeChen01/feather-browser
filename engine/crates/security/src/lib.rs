//! Web-platform security policy engines for the Feather browser engine.
//!
//! Safe Rust (`#![forbid(unsafe_code)]`) with no third-party dependencies;
//! it uses `feather-url`, and `feather-wincrypto` for digests, which come from
//! Windows CNG (this crate implements no cryptography):
//!
//! - [`hash`]: SHA-256, SHA-384 and SHA-512 digests (computed by Windows CNG)
//!   plus RFC 4648 standard and URL-safe Base64, for SRI and CSP3 hash checks.
//! - [`sri`]: W3C Subresource Integrity attribute parsing and strongest-algorithm
//!   verification (`sha512 > sha384 > sha256`).
//! - [`csp`]: W3C Content Security Policy Level 3 header/`<meta>` parsing,
//!   multi-policy intersection, fallback chains, source matching, inline/eval/
//!   navigation evaluation, sandbox flags, and violation reporting.
//! - [`referrer`]: W3C Referrer Policy header/meta parsing and `Referer` header
//!   computation with credential/fragment stripping and the 4,096-byte cap.
//! - [`mixed`]: W3C Secure Contexts (`is_potentially_trustworthy`), Mixed Content
//!   Level 2 checking, and `upgrade-insecure-requests`.

#![forbid(unsafe_code)]

pub mod csp;
pub mod hash;
pub mod mixed;
pub mod referrer;
pub mod sri;

pub use csp::{
    CspDecision, CspDisposition, CspSource, CspViolation, Directive, HostSource, HostSpec,
    NavigationDirective, Policy, PolicySet, PortSpec, ResourceKind, SandboxFlags, SourceExpression,
    SourceList,
};
pub use hash::{
    Digest, HashAlgorithm, Sha256, Sha384, Sha512, base64_decode, base64_encode, base64url_encode,
    compute_digest, sha256, sha384, sha512,
};
pub use mixed::{
    MixedContentDecision, MixedContentKind, check_mixed_content, check_mixed_content_with_policy,
    is_potentially_trustworthy, upgrade_if_needed,
};
pub use referrer::{MAX_REFERRER_BYTES, ReferrerPolicy, compute_referrer};
pub use sri::{IntegrityHash, IntegrityMetadata};

//! W3C Referrer Policy parsing and `Referer` header computation.
//!
//! Implements all 8 standard referrer policies (defaulting to
//! `strict-origin-when-cross-origin`), comma-separated `Referrer-Policy`
//! header parsing (last valid token wins per W3C Referrer Policy §8.1), legacy
//! `<meta name="referrer">` aliases, credential/fragment stripping, and the
//! 4,096-byte referrer length cap (§8.3–§8.4).

use feather_url::Url;

use crate::mixed::is_potentially_trustworthy;

/// Maximum serialized byte length for a full stripped referrer before
/// falling back to the origin-only referrer (W3C Referrer Policy §8.3 step 5).
pub const MAX_REFERRER_BYTES: usize = 4096;

/// Cap on comma-separated header tokens scanned to guard against hostile inputs.
const MAX_POLICY_TOKENS: usize = 1024;

/// W3C Referrer Policy values.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ReferrerPolicy {
    /// Never send a `Referer` header.
    NoReferrer,
    /// Send full stripped URL except on TLS downgrade (potentially trustworthy
    /// -> not potentially trustworthy), where nothing is sent.
    NoReferrerWhenDowngrade,
    /// Always send only the origin (`scheme://host[:port]/`).
    Origin,
    /// Send full stripped URL on same-origin requests, and origin-only on
    /// cross-origin requests (even across TLS downgrades).
    OriginWhenCrossOrigin,
    /// Send full stripped URL on same-origin requests, and nothing on
    /// cross-origin requests.
    SameOrigin,
    /// Send origin-only except on TLS downgrade, where nothing is sent.
    StrictOrigin,
    /// Default web-platform policy: full stripped URL on same-origin requests,
    /// origin-only on cross-origin requests without TLS downgrade, and nothing
    /// on TLS downgrade.
    #[default]
    StrictOriginWhenCrossOrigin,
    /// Always send the full stripped URL (including across TLS downgrades).
    UnsafeUrl,
}

impl ReferrerPolicy {
    /// Parses a comma-separated `Referrer-Policy` header value per W3C
    /// Referrer Policy §8.1, taking the **last** valid policy token.
    ///
    /// Also recognizes legacy `<meta name="referrer">` aliases (`never`,
    /// `default`, `always`, `origin-when-crossorigin`).
    ///
    /// Returns `None` if no valid policy token is present.
    pub fn parse_header(header_value: &str) -> Option<Self> {
        let mut policy = None;
        for token in header_value.split(',').take(MAX_POLICY_TOKENS) {
            let trimmed = trim_ascii_whitespace(token);
            if let Some(parsed) = Self::parse_token(trimmed) {
                policy = Some(parsed);
            }
        }
        policy
    }

    /// Parses a `Referrer-Policy` header, falling back to
    /// [`ReferrerPolicy::StrictOriginWhenCrossOrigin`] if no valid token is found.
    pub fn parse_header_or_default(header_value: &str) -> Self {
        Self::parse_header(header_value).unwrap_or_default()
    }

    /// Parses a single policy token (ASCII case-insensitive), including legacy
    /// `<meta name="referrer">` aliases.
    pub fn parse_token(token: &str) -> Option<Self> {
        let trimmed = trim_ascii_whitespace(token);
        if trimmed.eq_ignore_ascii_case("no-referrer") || trimmed.eq_ignore_ascii_case("never") {
            Some(Self::NoReferrer)
        } else if trimmed.eq_ignore_ascii_case("no-referrer-when-downgrade")
            || trimmed.eq_ignore_ascii_case("default")
        {
            Some(Self::NoReferrerWhenDowngrade)
        } else if trimmed.eq_ignore_ascii_case("origin") {
            Some(Self::Origin)
        } else if trimmed.eq_ignore_ascii_case("origin-when-cross-origin")
            || trimmed.eq_ignore_ascii_case("origin-when-crossorigin")
        {
            Some(Self::OriginWhenCrossOrigin)
        } else if trimmed.eq_ignore_ascii_case("same-origin") {
            Some(Self::SameOrigin)
        } else if trimmed.eq_ignore_ascii_case("strict-origin") {
            Some(Self::StrictOrigin)
        } else if trimmed.eq_ignore_ascii_case("strict-origin-when-cross-origin") {
            Some(Self::StrictOriginWhenCrossOrigin)
        } else if trimmed.eq_ignore_ascii_case("unsafe-url")
            || trimmed.eq_ignore_ascii_case("always")
        {
            Some(Self::UnsafeUrl)
        } else {
            None
        }
    }

    /// Canonical lowercase serialization of this policy.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoReferrer => "no-referrer",
            Self::NoReferrerWhenDowngrade => "no-referrer-when-downgrade",
            Self::Origin => "origin",
            Self::OriginWhenCrossOrigin => "origin-when-cross-origin",
            Self::SameOrigin => "same-origin",
            Self::StrictOrigin => "strict-origin",
            Self::StrictOriginWhenCrossOrigin => "strict-origin-when-cross-origin",
            Self::UnsafeUrl => "unsafe-url",
        }
    }
}

/// Computes the outgoing `Referer` header value for a navigation or subresource
/// request per W3C Referrer Policy §8.3–§8.4.
///
/// - Never sends non-HTTP(S) referrers (`file:`, `data:`, `about:`, `blob:`, etc.).
/// - Always strips username, password, and fragment from `document_url`.
/// - Origin-only referrers serialize as `scheme://host[:port]/`.
/// - If a full stripped referrer exceeds [`MAX_REFERRER_BYTES`] (4,096 bytes),
///   downgrades to the origin-only referrer (or `None` if even the origin
///   exceeds 4,096 bytes).
pub fn compute_referrer(
    policy: ReferrerPolicy,
    document_url: &Url,
    request_url: &Url,
) -> Option<String> {
    if policy == ReferrerPolicy::NoReferrer {
        return None;
    }

    // Only http: and https: documents with a non-empty host may emit a referrer.
    if !matches!(document_url.scheme(), "http" | "https")
        || !document_url.has_host()
        || document_url.hostname().is_empty()
    {
        return None;
    }

    let referrer_origin = strip_origin_only(document_url)?;
    let referrer_url = strip_full_or_origin(document_url, &referrer_origin);

    let doc_origin = document_url.origin();
    let req_origin = request_url.origin();
    let same_origin = doc_origin != "null" && doc_origin == req_origin;
    let is_downgrade =
        is_potentially_trustworthy(document_url) && !is_potentially_trustworthy(request_url);

    match policy {
        ReferrerPolicy::NoReferrer => None,
        ReferrerPolicy::NoReferrerWhenDowngrade => {
            if is_downgrade {
                None
            } else {
                Some(referrer_url)
            }
        }
        ReferrerPolicy::Origin => Some(referrer_origin),
        ReferrerPolicy::OriginWhenCrossOrigin => {
            if same_origin {
                Some(referrer_url)
            } else {
                Some(referrer_origin)
            }
        }
        ReferrerPolicy::SameOrigin => {
            if same_origin {
                Some(referrer_url)
            } else {
                None
            }
        }
        ReferrerPolicy::StrictOrigin => {
            if is_downgrade {
                None
            } else {
                Some(referrer_origin)
            }
        }
        ReferrerPolicy::StrictOriginWhenCrossOrigin => {
            if same_origin {
                Some(referrer_url)
            } else if is_downgrade {
                None
            } else {
                Some(referrer_origin)
            }
        }
        ReferrerPolicy::UnsafeUrl => Some(referrer_url),
    }
}

/// Serializes `url` stripped to origin-only (`scheme://host[:port]/`),
/// returning `None` if it exceeds [`MAX_REFERRER_BYTES`].
fn strip_origin_only(url: &Url) -> Option<String> {
    let scheme = url.scheme();
    let host = url.host();
    let len = scheme.len() + 3 + host.len() + 1;
    if len > MAX_REFERRER_BYTES {
        return None;
    }
    let mut out = String::new();
    out.try_reserve_exact(len).ok()?;
    out.push_str(scheme);
    out.push_str("://");
    out.push_str(host);
    out.push('/');
    Some(out)
}

/// Serializes `url` with username, password, and fragment stripped.
/// If the result would exceed [`MAX_REFERRER_BYTES`], returns `origin_fallback`.
fn strip_full_or_origin(url: &Url, origin_fallback: &str) -> String {
    let scheme = url.scheme();
    let host = url.host();
    let pathname = url.pathname();
    let query = url.query();
    let query_len = query.map_or(0, |q| 1 + q.len());

    let total_len = scheme
        .len()
        .saturating_add(3)
        .saturating_add(host.len())
        .saturating_add(pathname.len())
        .saturating_add(query_len);

    if total_len > MAX_REFERRER_BYTES {
        return origin_fallback.to_owned();
    }

    let mut out = String::new();
    if out.try_reserve_exact(total_len).is_err() {
        return origin_fallback.to_owned();
    }
    out.push_str(scheme);
    out.push_str("://");
    out.push_str(host);
    out.push_str(pathname);
    if let Some(q) = query {
        out.push('?');
        out.push_str(q);
    }
    out
}

fn trim_ascii_whitespace(s: &str) -> &str {
    s.trim_matches(['\t', '\n', '\x0c', '\r', ' '])
}

//! RFC 6265 (and RFC 6265bis) HTTP Cookie Jar.
//!
//! Features:
//! - Full `Set-Cookie` parsing (`Expires`, `Max-Age`, `Domain`, `Path`, `Secure`, `HttpOnly`,
//!   `SameSite=Strict|Lax|None`, `__Secure-` and `__Host-` cookie prefixes)
//! - RFC 6265 §5.1.3 domain matching, leading-dot normalization, host-only cookies, IP-literal
//!   rules, and public-suffix / suffix-spoofing rejection
//! - RFC 6265 §5.1.4 default-path calculation and path matching
//! - `Cookie` header serialization sorted by path length descending then creation time ascending
//! - `document_cookie` / `set_document_cookie` enforcing `HttpOnly` isolation from scripts
//! - Strict memory caps (4,096 bytes/cookie, 50 cookies/domain, configurable global cap
//!   defaulting to 3,000) with RFC 6265 eviction order (expired first, then oldest `last_access`)

use std::cmp::Reverse;

use feather_url::{HostKind, Url, domain_to_ascii};

use crate::cors::{Origin, is_potentially_trustworthy};
use crate::date::parse_cookie_date;

/// RFC 6265 §6.1 / RFC 6265bis maximum bytes for `name.len() + value.len()`.
pub const DEFAULT_MAX_COOKIE_BYTES: usize = 4_096;
/// RFC 6265 §6.1 minimum/standard cap of cookies per domain.
pub const DEFAULT_MAX_COOKIES_PER_DOMAIN: usize = 50;
/// RFC 6265 §6.1 default global cookie cap.
pub const DEFAULT_MAX_TOTAL_COOKIES: usize = 3_000;
/// Upper bound on raw `Set-Cookie` input length scanned to guard against DoS headers.
const MAX_RAW_SET_COOKIE_LEN: usize = 65_536;
/// Maximum attributes parsed from a single `Set-Cookie` header.
const MAX_ATTRIBUTES_PER_COOKIE: usize = 128;
/// RFC 6265bis maximum length for individual attribute values (e.g., `Path`, `Domain`).
const MAX_ATTRIBUTE_VALUE_LEN: usize = 1_024;

/// `SameSite` attribute policy on a stored cookie.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SameSite {
    /// Sent only in first-party (`SameSiteContext::SameSite`) requests.
    Strict,
    /// Sent in first-party requests and safe cross-site top-level navigations (default).
    #[default]
    Lax,
    /// Sent in all contexts; requires the `Secure` attribute.
    None,
}

/// Request context used to evaluate `SameSite` cookie eligibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SameSiteContext {
    /// Request target is same-site with the initiator (or top-level user-initiated).
    SameSite,
    /// Cross-site top-level navigation with a safe HTTP method (`GET`, `HEAD`).
    CrossSiteTopLevelNav,
    /// Cross-site subresource request (or cross-site unsafe navigation).
    CrossSiteSubresource,
}

/// Memory and capacity limits for a [`CookieJar`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CookieJarLimits {
    pub max_cookie_bytes: usize,
    pub max_cookies_per_domain: usize,
    pub max_total_cookies: usize,
}

impl Default for CookieJarLimits {
    fn default() -> Self {
        Self {
            max_cookie_bytes: DEFAULT_MAX_COOKIE_BYTES,
            max_cookies_per_domain: DEFAULT_MAX_COOKIES_PER_DOMAIN,
            max_total_cookies: DEFAULT_MAX_TOTAL_COOKIES,
        }
    }
}

/// A stored HTTP cookie (RFC 6265 §5.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    /// Normalized lowercase ASCII domain (or IP literal).
    pub domain: String,
    /// Normalized path starting with `'/'`.
    pub path: String,
    /// `true` when no valid `Domain` attribute was given (exact host match only).
    pub host_only: bool,
    /// Expiration Unix timestamp in seconds, or `None` for session cookies.
    pub expires: Option<i64>,
    pub secure: bool,
    pub http_only: bool,
    pub same_site: SameSite,
    /// Unix timestamp (seconds) when this cookie was first created.
    pub creation_time: u64,
    /// Unix timestamp (seconds) when this cookie was last accessed or created.
    pub last_access: u64,
    creation_seq: u64,
    access_seq: u64,
}

impl Cookie {
    /// Returns `true` if this cookie is expired at Unix timestamp `now`.
    pub fn is_expired(&self, now: u64) -> bool {
        is_expired_at(self.expires, now)
    }

    /// Approximate heap byte usage of this cookie's string fields.
    pub fn byte_size(&self) -> usize {
        self.name.len() + self.value.len() + self.domain.len() + self.path.len()
    }

    fn allows_same_site(&self, context: SameSiteContext) -> bool {
        match self.same_site {
            SameSite::Strict => context == SameSiteContext::SameSite,
            SameSite::Lax => matches!(
                context,
                SameSiteContext::SameSite | SameSiteContext::CrossSiteTopLevelNav
            ),
            SameSite::None => true,
        }
    }
}

/// Memory-bounded RFC 6265 cookie store.
#[derive(Debug, Clone)]
pub struct CookieJar {
    cookies: Vec<Cookie>,
    limits: CookieJarLimits,
    next_creation_seq: u64,
    next_access_seq: u64,
}

impl Default for CookieJar {
    fn default() -> Self {
        Self::new()
    }
}

impl CookieJar {
    /// Creates an empty cookie jar with default RFC 6265 limits
    /// (4,096 bytes/cookie, 50/domain, 3,000 total).
    pub fn new() -> Self {
        Self::with_limits(CookieJarLimits::default())
    }

    /// Creates a cookie jar with a custom global cookie cap and default per-cookie/per-domain limits.
    pub fn with_max_cookies(max_total_cookies: usize) -> Self {
        Self::with_limits(CookieJarLimits {
            max_total_cookies,
            ..CookieJarLimits::default()
        })
    }

    /// Creates a cookie jar with explicit [`CookieJarLimits`].
    pub fn with_limits(limits: CookieJarLimits) -> Self {
        Self {
            cookies: Vec::new(),
            limits,
            next_creation_seq: 0,
            next_access_seq: 0,
        }
    }

    /// Returns the configured limits of this cookie jar.
    pub fn limits(&self) -> CookieJarLimits {
        self.limits
    }

    /// Number of cookies currently stored.
    pub fn len(&self) -> usize {
        self.cookies.len()
    }

    /// Returns `true` if no cookies are stored.
    pub fn is_empty(&self) -> bool {
        self.cookies.is_empty()
    }

    /// Total string bytes held by stored cookies.
    pub fn bytes_used(&self) -> usize {
        self.cookies.iter().map(Cookie::byte_size).sum()
    }

    /// Returns a read-only slice of all stored cookies (for inspection/tests).
    pub fn cookies(&self) -> &[Cookie] {
        &self.cookies
    }

    /// Removes all stored cookies.
    pub fn clear(&mut self) {
        self.cookies.clear();
    }

    /// Shrinks internal storage to fit the current cookie count.
    pub fn shrink_to_fit(&mut self) {
        self.cookies.shrink_to_fit();
    }

    /// Removes all cookies expired at Unix timestamp `now`, returning the number removed.
    pub fn purge_expired(&mut self, now: u64) -> usize {
        let before = self.cookies.len();
        self.cookies.retain(|c| !c.is_expired(now));
        before - self.cookies.len()
    }

    /// Parses and stores a `Set-Cookie` header received over HTTP for `url` at time `now`.
    ///
    /// Returns `true` if the cookie was accepted (including when an expired cookie validly
    /// deleted an existing cookie), or `false` if rejected/ignored.
    pub fn set_cookie(&mut self, url: &Url, header_value: &str, now: u64) -> bool {
        self.store_cookie_internal(url, header_value, now, true)
    }

    /// Stores a cookie set via JavaScript's `document.cookie` setter for `url` at time `now`.
    ///
    /// Enforces `HttpOnly` isolation: scripts cannot create `HttpOnly` cookies and cannot
    /// overwrite or delete existing `HttpOnly` cookies.
    pub fn set_document_cookie(&mut self, url: &Url, raw: &str, now: u64) -> bool {
        self.store_cookie_internal(url, raw, now, false)
    }

    /// Builds the HTTP `Cookie` header value for an HTTP request to `url` in `context` at `now`.
    ///
    /// Includes `HttpOnly` cookies, respects `Secure` and `SameSite`, sorts matching cookies
    /// by path length descending then creation time ascending, and updates `last_access`.
    /// Returns `None` if no cookies match.
    pub fn cookie_header(
        &mut self,
        url: &Url,
        context: SameSiteContext,
        now: u64,
    ) -> Option<String> {
        let serialized = self.collect_cookie_string(url, context, now, true);
        if serialized.is_empty() {
            None
        } else {
            Some(serialized)
        }
    }

    /// Returns the JavaScript `document.cookie` getter string for `url` at `now`.
    ///
    /// Excludes all `HttpOnly` cookies while still enforcing domain, path, `Secure`, and expiry.
    pub fn document_cookie(&mut self, url: &Url, now: u64) -> String {
        self.collect_cookie_string(url, SameSiteContext::SameSite, now, false)
    }

    fn collect_cookie_string(
        &mut self,
        url: &Url,
        context: SameSiteContext,
        now: u64,
        is_http_api: bool,
    ) -> String {
        if !matches!(url.scheme(), "http" | "https") {
            return String::new();
        }
        let req_host = url.hostname();
        if req_host.is_empty() {
            return String::new();
        }
        let req_host_is_ip = matches!(url.host_kind(), HostKind::Ipv4 | HostKind::Ipv6);
        let req_path = url.pathname();
        let req_secure = is_potentially_trustworthy(url);

        let mut matched_indices: Vec<usize> = Vec::new();
        for (idx, cookie) in self.cookies.iter().enumerate() {
            if cookie.is_expired(now) {
                continue;
            }
            if cookie.http_only && !is_http_api {
                continue;
            }
            if cookie.secure && !req_secure {
                continue;
            }
            if is_http_api && !cookie.allows_same_site(context) {
                continue;
            }
            let domain_ok = if cookie.host_only {
                req_host == cookie.domain
            } else {
                domain_matches(req_host, req_host_is_ip, &cookie.domain)
            };
            if !domain_ok {
                continue;
            }
            if !path_matches(req_path, &cookie.path) {
                continue;
            }
            matched_indices.push(idx);
        }

        if matched_indices.is_empty() {
            return String::new();
        }

        // RFC 6265 §5.4 step 2: longer path first, then earlier creation time first.
        matched_indices.sort_by_key(|&idx| {
            let c = &self.cookies[idx];
            (Reverse(c.path.len()), c.creation_time, c.creation_seq)
        });

        let mut out = String::new();
        for (pos, &idx) in matched_indices.iter().enumerate() {
            self.next_access_seq = self.next_access_seq.wrapping_add(1);
            let seq = self.next_access_seq;
            let cookie = &mut self.cookies[idx];
            cookie.last_access = now;
            cookie.access_seq = seq;

            if pos > 0 {
                out.push_str("; ");
            }
            out.push_str(&cookie.name);
            out.push('=');
            out.push_str(&cookie.value);
        }
        out
    }

    fn store_cookie_internal(
        &mut self,
        url: &Url,
        raw: &str,
        now: u64,
        is_http_api: bool,
    ) -> bool {
        if raw.is_empty() || raw.len() > MAX_RAW_SET_COOKIE_LEN {
            return false;
        }
        if !matches!(url.scheme(), "http" | "https") {
            return false;
        }
        let req_host = url.hostname();
        if req_host.is_empty() {
            return false;
        }
        let req_host_is_ip = matches!(url.host_kind(), HostKind::Ipv4 | HostKind::Ipv6);
        let req_secure = is_potentially_trustworthy(url);

        // Reject NUL, CR, LF and other forbidden control bytes anywhere in the header.
        if raw.bytes().any(is_cookie_control_byte) {
            return false;
        }

        // RFC 6265 §5.2: Split name-value-pair from unparsed-attributes at first ';'.
        let (nv_pair, unparsed_attrs) = match raw.split_once(';') {
            Some((left, right)) => (left, right),
            None => (raw, ""),
        };

        let Some((raw_name, raw_value)) = nv_pair.split_once('=') else {
            return false;
        };

        let name = trim_wsp(raw_name);
        let value = trim_wsp(raw_value);
        if name.is_empty() {
            return false;
        }

        // Enforce strict per-cookie byte limit (name + value <= max_cookie_bytes).
        if name.len().saturating_add(value.len()) > self.limits.max_cookie_bytes {
            return false;
        }

        // Parse attributes (last occurrence wins per RFC 6265 §5.2).
        let mut expires_attr: Option<i64> = None;
        let mut max_age_attr: Option<i64> = None;
        let mut raw_domain_attr: Option<String> = None;
        let mut has_domain_attr = false;
        let mut path_attr: Option<String> = None;
        let mut explicit_path_attr: Option<String> = None;
        let mut secure = false;
        let mut http_only = false;
        let mut same_site: Option<SameSite> = None;

        for (attr_idx, segment) in unparsed_attrs.split(';').enumerate() {
            if attr_idx >= MAX_ATTRIBUTES_PER_COOKIE {
                break;
            }
            let (attr_name_raw, attr_val_raw) = match segment.split_once('=') {
                Some((k, v)) => (k, v),
                None => (segment, ""),
            };
            let attr_name = trim_wsp(attr_name_raw);
            let attr_val = trim_wsp(attr_val_raw);
            if attr_name.is_empty() || attr_val.len() > MAX_ATTRIBUTE_VALUE_LEN {
                continue;
            }

            if attr_name.eq_ignore_ascii_case("expires") {
                if let Some(ts) = parse_cookie_date(attr_val) {
                    expires_attr = Some(ts);
                }
            } else if attr_name.eq_ignore_ascii_case("max-age") {
                if let Some(delta) = parse_max_age(attr_val) {
                    max_age_attr = Some(delta);
                }
            } else if attr_name.eq_ignore_ascii_case("domain") {
                has_domain_attr = true;
                if attr_val.is_empty() {
                    // RFC 6265 §5.2.3: ignore empty Domain attribute (host-only).
                    raw_domain_attr = None;
                } else {
                    raw_domain_attr = Some(attr_val.to_owned());
                }
            } else if attr_name.eq_ignore_ascii_case("path") {
                explicit_path_attr = Some(attr_val.to_owned());
                if attr_val.starts_with('/') {
                    path_attr = Some(attr_val.to_owned());
                } else {
                    // RFC 6265 §5.2.4: invalid/empty Path falls back to default-path.
                    path_attr = None;
                }
            } else if attr_name.eq_ignore_ascii_case("secure") {
                secure = true;
            } else if attr_name.eq_ignore_ascii_case("httponly") {
                http_only = true;
            } else if attr_name.eq_ignore_ascii_case("samesite") {
                if attr_val.eq_ignore_ascii_case("strict") {
                    same_site = Some(SameSite::Strict);
                } else if attr_val.eq_ignore_ascii_case("lax") {
                    same_site = Some(SameSite::Lax);
                } else if attr_val.eq_ignore_ascii_case("none") {
                    same_site = Some(SameSite::None);
                }
            }
        }

        // RFC 6265 §5.3 step 10: non-HTTP APIs (document.cookie) cannot set HttpOnly cookies.
        if http_only && !is_http_api {
            return false;
        }

        // RFC 6265bis: Secure cookies require a potentially trustworthy origin.
        if secure && !req_secure {
            return false;
        }

        // RFC 6265bis: SameSite=None requires Secure; default SameSite is Lax.
        let resolved_same_site = match same_site {
            Some(SameSite::None) => {
                if !secure {
                    return false;
                }
                SameSite::None
            }
            Some(mode) => mode,
            None => SameSite::Lax,
        };

        // RFC 6265bis cookie prefix checks (case-insensitive per spec).
        let name_lower = name.to_ascii_lowercase();
        if name_lower.starts_with("__secure-") && (!secure || !req_secure) {
            return false;
        }
        if name_lower.starts_with("__host-") {
            if !secure || !req_secure {
                return false;
            }
            // __Host- forbids any Domain attribute and requires explicit Path=/.
            if has_domain_attr {
                return false;
            }
            if explicit_path_attr.as_deref() != Some("/") {
                return false;
            }
        }

        // Resolve Domain and host_only (RFC 6265 §5.2.3 & §5.3 steps 5-6).
        let (domain, host_only) = match raw_domain_attr {
            None => (req_host.to_owned(), true),
            Some(raw_dom) => {
                let Some(canonical_dom) = canonicalize_domain_attr(&raw_dom) else {
                    return false;
                };
                if is_public_suffix(&canonical_dom) {
                    if canonical_dom == req_host {
                        (req_host.to_owned(), true)
                    } else {
                        return false;
                    }
                } else if req_host_is_ip {
                    // IP literals may only match themselves exactly.
                    if canonical_dom == req_host {
                        (req_host.to_owned(), true)
                    } else {
                        return false;
                    }
                } else if domain_matches(req_host, false, &canonical_dom)
                    && reaches_registrable_domain(req_host, &canonical_dom)
                {
                    (canonical_dom, false)
                } else {
                    return false;
                }
            }
        };

        // Resolve Path (RFC 6265 §5.2.4 & §5.1.4).
        let path = path_attr.unwrap_or_else(|| default_path(url));

        // Resolve Expiration (RFC 6265 §5.3 step 3: Max-Age takes precedence over Expires).
        let expires = if let Some(delta) = max_age_attr {
            if delta <= 0 {
                Some(i64::MIN)
            } else {
                let target = now
                    .saturating_add(delta as u64)
                    .min(i64::MAX as u64) as i64;
                Some(target)
            }
        } else {
            expires_attr
        };

        // Check if an existing cookie shares (domain, path, name) (RFC 6265 §5.3 step 11).
        let existing_idx = self
            .cookies
            .iter()
            .position(|c| c.name == name && c.domain == domain && c.path == path);

        let mut preserved_creation: Option<(u64, u64)> = None;
        if let Some(idx) = existing_idx {
            let existing = &self.cookies[idx];
            // Non-HTTP APIs cannot overwrite or delete an existing HttpOnly cookie.
            if existing.http_only && !is_http_api {
                return false;
            }
            // Insecure origins cannot overwrite or delete an existing Secure cookie.
            if existing.secure && !req_secure {
                return false;
            }
            preserved_creation = Some((existing.creation_time, existing.creation_seq));
            self.cookies.swap_remove(idx);
        }

        // If the cookie is already expired (e.g. Max-Age=0 or past Expires), we've already
        // removed any matching existing cookie above and must not store the expired one.
        if is_expired_at(expires, now) {
            return true;
        }

        if self.limits.max_total_cookies == 0 || self.limits.max_cookies_per_domain == 0 {
            return false;
        }

        // Enforce per-domain limit using RFC 6265 eviction order (expired -> oldest last_access).
        self.evict_for_domain(&domain, now);
        // Enforce global cap using RFC 6265 eviction order (expired -> oldest last_access).
        self.evict_for_global_cap(now);

        let (creation_time, creation_seq) = match preserved_creation {
            Some(pair) => pair,
            None => {
                self.next_creation_seq = self.next_creation_seq.wrapping_add(1);
                (now, self.next_creation_seq)
            }
        };
        self.next_access_seq = self.next_access_seq.wrapping_add(1);
        let access_seq = self.next_access_seq;

        self.cookies.push(Cookie {
            name: name.to_owned(),
            value: value.to_owned(),
            domain,
            path,
            host_only,
            expires,
            secure,
            http_only,
            same_site: resolved_same_site,
            creation_time,
            last_access: now,
            creation_seq,
            access_seq,
        });
        true
    }

    fn evict_for_domain(&mut self, domain: &str, now: u64) {
        let domain_count = self.cookies.iter().filter(|c| c.domain == domain).count();
        if domain_count < self.limits.max_cookies_per_domain {
            return;
        }
        // First purge expired cookies for this domain.
        self.cookies
            .retain(|c| !(c.domain == domain && c.is_expired(now)));

        while self.cookies.iter().filter(|c| c.domain == domain).count()
            >= self.limits.max_cookies_per_domain
        {
            let victim = self
                .cookies
                .iter()
                .enumerate()
                .filter(|(_, c)| c.domain == domain)
                .min_by_key(|(_, c)| (c.last_access, c.access_seq, c.creation_seq))
                .map(|(idx, _)| idx);
            match victim {
                Some(idx) => {
                    self.cookies.swap_remove(idx);
                }
                None => break,
            }
        }
    }

    fn evict_for_global_cap(&mut self, now: u64) {
        if self.cookies.len() < self.limits.max_total_cookies {
            return;
        }
        // Step 1: Remove expired cookies first.
        self.purge_expired(now);

        // Step 2: Evict globally least-recently-accessed cookies.
        while self.cookies.len() >= self.limits.max_total_cookies {
            let victim = self
                .cookies
                .iter()
                .enumerate()
                .min_by_key(|(_, c)| (c.last_access, c.access_seq, c.creation_seq))
                .map(|(idx, _)| idx);
            match victim {
                Some(idx) => {
                    self.cookies.swap_remove(idx);
                }
                None => break,
            }
        }
    }
}

/// Computes the RFC 6265 §5.1.4 default-path for a URL.
pub fn default_path(url: &Url) -> String {
    let uri_path = url.pathname();
    if uri_path.is_empty() || !uri_path.starts_with('/') {
        return "/".to_owned();
    }
    match uri_path.rfind('/') {
        Some(0) | None => "/".to_owned(),
        Some(last_slash) => uri_path[..last_slash].to_owned(),
    }
}

/// RFC 6265 §5.1.4 path-match: checks whether `request_path` matches `cookie_path`.
pub fn path_matches(request_path: &str, cookie_path: &str) -> bool {
    if request_path == cookie_path {
        return true;
    }
    if let Some(rest) = request_path.strip_prefix(cookie_path) {
        return cookie_path.ends_with('/') || rest.starts_with('/');
    }
    false
}

/// RFC 6265 §5.1.3 domain-match: checks whether `request_host` domain-matches `cookie_domain`.
pub fn domain_matches(request_host: &str, request_host_is_ip: bool, cookie_domain: &str) -> bool {
    if request_host == cookie_domain {
        return true;
    }
    if request_host_is_ip || cookie_domain.is_empty() {
        return false;
    }
    if let Some(prefix) = request_host.strip_suffix(cookie_domain) {
        return prefix.ends_with('.');
    }
    false
}

/// Determines whether `origin` and `target` are schemefully same-site (RFC 6265bis / HTML).
pub fn is_same_site(origin: &Origin, target: &Url) -> bool {
    let Origin::Tuple {
        scheme: orig_scheme,
        host: orig_host,
        ..
    } = origin
    else {
        return false;
    };
    if orig_scheme != target.scheme() {
        return false;
    }
    let target_host = target.hostname();
    if target_host.is_empty() {
        return false;
    }
    if orig_host == target_host {
        return true;
    }
    if matches!(target.host_kind(), HostKind::Ipv4 | HostKind::Ipv6) {
        return false;
    }
    registrable_domain(orig_host) == registrable_domain(target_host)
}

/// Computes a host's registrable domain (eTLD+1) from the Public Suffix List
/// ([`crate::psl`]). A host that has none (a public suffix such as `co.uk` or
/// `github.io`, a single label such as `localhost`, an IP address) is its own
/// site and is returned unchanged.
pub fn registrable_domain(host: &str) -> &str {
    let trimmed = host.strip_suffix('.').unwrap_or(host);
    let is_ip = trimmed.starts_with('[') || trimmed.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    if is_ip {
        return trimmed;
    }
    crate::psl::registrable_domain(trimmed).unwrap_or(trimmed)
}

fn is_expired_at(expires: Option<i64>, now: u64) -> bool {
    let Some(exp) = expires else {
        return false;
    };
    if exp < 0 {
        return true;
    }
    (exp as u64) <= now
}

fn is_cookie_control_byte(b: u8) -> bool {
    (b <= 0x08) || (0x0A..=0x1F).contains(&b) || b == 0x7F
}

fn trim_wsp(s: &str) -> &str {
    s.trim_matches(|c: char| c == ' ' || c == '\t')
}

/// RFC 6265 §5.2.2 Max-Age parser: optional leading `-` followed by 1+ ASCII digits.
fn parse_max_age(s: &str) -> Option<i64> {
    if s.is_empty() {
        return None;
    }
    let (negative, digits) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s),
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if negative {
        return Some(-1);
    }
    let mut val: i64 = 0;
    for b in digits.bytes() {
        val = val
            .saturating_mul(10)
            .saturating_add(i64::from(b - b'0'));
    }
    Some(val)
}

/// Normalizes a `Set-Cookie` `Domain` attribute value (strips a single leading `.`,
/// lowercases ASCII / runs UTS #46 IDNA, and rejects malformed domain syntax).
fn canonicalize_domain_attr(raw: &str) -> Option<String> {
    // Strip at most one leading '.' per RFC 6265 §5.2.3.
    let stripped = raw.strip_prefix('.').unwrap_or(raw);
    if stripped.is_empty() || stripped.starts_with('.') || stripped.ends_with('.') {
        return None;
    }
    let ascii = if stripped.is_ascii() {
        stripped.to_ascii_lowercase()
    } else {
        domain_to_ascii(stripped, false)?
    };
    if ascii.is_empty()
        || ascii.contains("..")
        || ascii.bytes().any(|b| b <= 0x20 || b >= 0x7F || b == b'/')
    {
        return None;
    }
    Some(ascii)
}

/// Whether a `Domain` attribute that `req_host` domain-matches is no wider
/// than the host's registrable domain. Under a wildcard rule a name can fail
/// [`is_public_suffix`] and still lie above the registrable domain:
/// `sch.uk` for `shop.example.sch.uk` (`*.sch.uk` makes `example.sch.uk`
/// the public suffix). Browsers refuse those as well.
fn reaches_registrable_domain(req_host: &str, cookie_domain: &str) -> bool {
    crate::psl::registrable_domain(req_host).is_some_and(|site| cookie_domain.len() >= site.len())
}

/// Checks whether `domain` is a public suffix per the Public Suffix List
/// (`com`, `co.uk`, `github.io`, any `x.ck` but not `www.ck`).
fn is_public_suffix(domain: &str) -> bool {
    crate::psl::is_public_suffix(domain)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s, None).unwrap()
    }

    #[test]
    fn default_path_and_path_matching() {
        assert_eq!(default_path(&url("https://example.com")), "/");
        assert_eq!(default_path(&url("https://example.com/")), "/");
        assert_eq!(default_path(&url("https://example.com/index.html")), "/");
        assert_eq!(default_path(&url("https://example.com/a/b")), "/a");
        assert_eq!(default_path(&url("https://example.com/a/b/")), "/a/b");
        assert_eq!(default_path(&url("https://example.com/a/b/c")), "/a/b");

        assert!(path_matches("/app", "/app"));
        assert!(path_matches("/app/", "/app"));
        assert!(path_matches("/app/sub", "/app"));
        assert!(!path_matches("/apple", "/app"));
        assert!(!path_matches("/", "/app"));
        assert!(path_matches("/app/x", "/app/"));
        assert!(!path_matches("/app", "/app/"));
        assert!(path_matches("/anything", "/"));
    }

    #[test]
    fn parsing_sorting_max_age_and_expires_precedence() {
        let mut jar = CookieJar::new();
        let u = url("https://example.com/a/b/page");
        let t0 = 1_700_000_000;

        // Invalid headers are ignored without panicking.
        assert!(!jar.set_cookie(&u, "noequals", t0));
        assert!(!jar.set_cookie(&u, "=noname", t0));
        assert!(!jar.set_cookie(&u, "bad\r\n=1", t0));

        // Max-Age overrides past Expires.
        assert!(jar.set_cookie(
            &u,
            "first=1; Path=/a; Expires=Thu, 01 Jan 1970 00:00:00 GMT; Max-Age=120",
            t0
        ));
        // Longer path cookie created later still sorts BEFORE shorter path.
        assert!(jar.set_cookie(&u, "deep=2; Path=/a/b", t0 + 10));
        // Same path as `first`, created earlier -> sorts before `first`.
        assert!(jar.set_cookie(&u, "early=0; Path=/a", t0 - 5));

        assert_eq!(
            jar.cookie_header(&u, SameSiteContext::SameSite, t0 + 20)
                .as_deref(),
            Some("deep=2; early=0; first=1")
        );

        // After 120s, `first` expires.
        assert_eq!(
            jar.cookie_header(&u, SameSiteContext::SameSite, t0 + 120)
                .as_deref(),
            Some("deep=2; early=0")
        );

        // Max-Age=0 deletes an existing cookie immediately.
        assert!(jar.set_cookie(&u, "deep=; Path=/a/b; Max-Age=0", t0 + 121));
        assert_eq!(
            jar.cookie_header(&u, SameSiteContext::SameSite, t0 + 121)
                .as_deref(),
            Some("early=0")
        );
    }

    #[test]
    fn domain_matching_leading_dot_and_spoofing_rejection() {
        let mut jar = CookieJar::new();
        let now = 1_700_000_000;

        // Host-only cookie on example.com must NOT be sent to sub.example.com.
        assert!(jar.set_cookie(&url("https://example.com/"), "host=1", now));
        assert_eq!(
            jar.cookie_header(&url("https://example.com/"), SameSiteContext::SameSite, now)
                .as_deref(),
            Some("host=1")
        );
        assert_eq!(
            jar.cookie_header(
                &url("https://sub.example.com/"),
                SameSiteContext::SameSite,
                now
            ),
            None
        );

        // Leading dot normalized: sub.example.com can set Domain=.example.com.
        assert!(jar.set_cookie(
            &url("https://sub.example.com/"),
            "shared=2; Domain=.EXAMPLE.COM",
            now
        ));
        assert_eq!(
            jar.cookie_header(&url("https://other.example.com/"), SameSiteContext::SameSite, now)
                .as_deref(),
            Some("shared=2")
        );
        // Must NOT match evil-example.com!
        assert_eq!(
            jar.cookie_header(
                &url("https://evil-example.com/"),
                SameSiteContext::SameSite,
                now
            ),
            None
        );

        // Domain suffix spoofing & public suffixes MUST be rejected!
        assert!(!jar.set_cookie(
            &url("https://evil-example.com/"),
            "spoof=1; Domain=example.com",
            now
        ));
        assert!(!jar.set_cookie(
            &url("https://example.com/"),
            "tld=1; Domain=com",
            now
        ));
        assert!(!jar.set_cookie(
            &url("https://site.co.uk/"),
            "psl=1; Domain=co.uk",
            now
        ));
        assert!(!jar.set_cookie(
            &url("https://example.com/"),
            "dots=1; Domain=..example.com",
            now
        ));
        assert!(!jar.set_cookie(
            &url("https://example.com/"),
            "sub=1; Domain=sub.example.com",
            now
        ));

        // localhost with Domain=localhost becomes host-only cleanly.
        assert!(jar.set_cookie(
            &url("http://localhost:8080/"),
            "local=1; Domain=localhost",
            now
        ));
        assert_eq!(
            jar.cookie_header(&url("http://localhost:8080/"), SameSiteContext::SameSite, now)
                .as_deref(),
            Some("local=1")
        );
    }

    #[test]
    fn domain_attributes_follow_the_public_suffix_list() {
        let now = 1_700_000_000;
        let header = |jar: &mut CookieJar, at: &str| {
            jar.cookie_header(&url(at), SameSiteContext::SameSite, now)
        };

        // github.io is a (private-section) public suffix: no cookie for all of it.
        let mut jar = CookieJar::new();
        assert!(!jar.set_cookie(&url("https://alice.github.io/"), "a=1; Domain=github.io", now));
        assert!(jar.set_cookie(
            &url("https://www.alice.github.io/"),
            "a=2; Domain=alice.github.io",
            now
        ));
        assert_eq!(header(&mut jar, "https://alice.github.io/").as_deref(), Some("a=2"));
        assert_eq!(header(&mut jar, "https://bob.github.io/"), None);
        // A host that is itself a public suffix may set a host-only cookie.
        assert!(jar.set_cookie(&url("https://github.io/"), "own=1; Domain=github.io", now));
        assert_eq!(header(&mut jar, "https://github.io/").as_deref(), Some("own=1"));
        assert_eq!(header(&mut jar, "https://carol.github.io/"), None);

        // *.ck with !www.ck: any x.ck is a suffix, www.ck is registrable.
        let mut jar = CookieJar::new();
        assert!(!jar.set_cookie(&url("https://a.foo.ck/"), "c=1; Domain=foo.ck", now));
        assert!(jar.set_cookie(&url("https://a.www.ck/"), "c=2; Domain=www.ck", now));
        assert_eq!(header(&mut jar, "https://b.www.ck/").as_deref(), Some("c=2"));
        assert!(!jar.set_cookie(&url("https://a.www.ck/"), "c=3; Domain=ck", now));

        // co.uk and its siblings.
        let mut jar = CookieJar::new();
        for suffix in ["co.uk", "org.uk", "ltd.uk", "sch.uk"] {
            assert!(!jar.set_cookie(
                &url(&format!("https://shop.example.{suffix}/")),
                &format!("u=1; Domain={suffix}"),
                now
            ));
        }
        assert!(jar.set_cookie(
            &url("https://shop.example.co.uk/"),
            "u=2; Domain=example.co.uk",
            now
        ));
        assert_eq!(header(&mut jar, "https://www.example.co.uk/").as_deref(), Some("u=2"));
        assert_eq!(header(&mut jar, "https://other.co.uk/"), None);

        // blogspot.com
        let mut jar = CookieJar::new();
        assert!(!jar.set_cookie(&url("https://me.blogspot.com/"), "b=1; Domain=blogspot.com", now));

        // Sites for SameSite use the same list.
        let alice = Origin::from_url(&url("https://alice.github.io/"));
        assert!(!is_same_site(&alice, &url("https://bob.github.io/")));
        assert!(is_same_site(&alice, &url("https://www.alice.github.io/")));
        let www_ck = Origin::from_url(&url("https://a.www.ck/"));
        assert!(is_same_site(&www_ck, &url("https://b.www.ck/")));
        let foo_ck = Origin::from_url(&url("https://a.foo.ck/"));
        assert!(!is_same_site(&foo_ck, &url("https://b.foo.ck/")));
        assert_eq!(registrable_domain("a.b.example.co.uk"), "example.co.uk");
        assert_eq!(registrable_domain("co.uk"), "co.uk");
        assert_eq!(registrable_domain("127.0.0.1"), "127.0.0.1");
    }

    #[test]
    fn secure_and_cookie_prefixes_strictly_enforced() {
        let mut jar = CookieJar::new();
        let now = 1_700_000_000;
        let https = url("https://example.com/app/x");
        let http = url("http://example.com/app/x");
        let local = url("http://127.0.0.1:8080/");

        // Secure cookie accepted on https, NOT sent over plain http, accepted on 127.0.0.1.
        assert!(jar.set_cookie(&https, "sec=1; Secure; Path=/", now));
        assert_eq!(
            jar.cookie_header(&https, SameSiteContext::SameSite, now)
                .as_deref(),
            Some("sec=1")
        );
        assert_eq!(jar.cookie_header(&http, SameSiteContext::SameSite, now), None);
        // Insecure http cannot set or overwrite Secure cookies.
        assert!(!jar.set_cookie(&http, "sec=evil; Secure; Path=/", now));
        assert!(!jar.set_cookie(&http, "sec=evil; Path=/", now));
        assert!(jar.set_cookie(&local, "lsec=1; Secure; Path=/", now));
        assert_eq!(
            jar.cookie_header(&local, SameSiteContext::SameSite, now)
                .as_deref(),
            Some("lsec=1")
        );

        // __Secure- prefix rules
        assert!(!jar.set_cookie(&https, "__Secure-a=1", now));
        assert!(!jar.set_cookie(&http, "__Secure-a=1; Secure", now));
        assert!(jar.set_cookie(&https, "__Secure-a=1; Secure; Path=/", now));

        // __Host- prefix rules (Secure + no Domain + explicit Path=/)
        assert!(!jar.set_cookie(&https, "__Host-id=1; Secure", now));
        assert!(!jar.set_cookie(&https, "__Host-id=1; Secure; Path=/app", now));
        assert!(!jar.set_cookie(
            &https,
            "__Host-id=1; Secure; Path=/; Domain=example.com",
            now
        ));
        assert!(!jar.set_cookie(&https, "__host-id=1; Path=/", now));
        assert!(jar.set_cookie(&https, "__Host-id=1; Secure; Path=/", now));
    }

    #[test]
    fn http_only_and_document_cookie_isolation() {
        let mut jar = CookieJar::new();
        let u = url("https://example.com/");
        let now = 1_700_000_000;

        assert!(jar.set_cookie(&u, "sid=secret; HttpOnly; Path=/", now));
        assert!(jar.set_cookie(&u, "theme=dark; Path=/", now));

        // HTTP sees both; document.cookie only sees non-HttpOnly.
        assert_eq!(
            jar.cookie_header(&u, SameSiteContext::SameSite, now)
                .as_deref(),
            Some("sid=secret; theme=dark")
        );
        assert_eq!(jar.document_cookie(&u, now), "theme=dark");

        // JS cannot overwrite, delete, or create HttpOnly cookies.
        assert!(!jar.set_document_cookie(&u, "sid=pwned; Path=/", now));
        assert!(!jar.set_document_cookie(&u, "sid=; Path=/; Max-Age=0", now));
        assert!(!jar.set_document_cookie(&u, "js_ho=1; HttpOnly", now));

        // JS can update non-HttpOnly cookies.
        assert!(jar.set_document_cookie(&u, "theme=light; Path=/", now));
        assert_eq!(jar.document_cookie(&u, now), "theme=light");
        assert_eq!(
            jar.cookie_header(&u, SameSiteContext::SameSite, now)
                .as_deref(),
            Some("sid=secret; theme=light")
        );
    }

    #[test]
    fn same_site_contexts() {
        let mut jar = CookieJar::new();
        let u = url("https://example.com/");
        let now = 1_700_000_000;

        assert!(jar.set_cookie(&u, "s=1; SameSite=Strict", now));
        assert!(jar.set_cookie(&u, "l=2; SameSite=Lax", now));
        // SameSite=None without Secure is rejected!
        assert!(!jar.set_cookie(&u, "bad=0; SameSite=None", now));
        assert!(jar.set_cookie(&u, "n=3; SameSite=None; Secure", now));

        assert_eq!(
            jar.cookie_header(&u, SameSiteContext::SameSite, now)
                .as_deref(),
            Some("s=1; l=2; n=3")
        );
        assert_eq!(
            jar.cookie_header(&u, SameSiteContext::CrossSiteTopLevelNav, now)
                .as_deref(),
            Some("l=2; n=3")
        );
        assert_eq!(
            jar.cookie_header(&u, SameSiteContext::CrossSiteSubresource, now)
                .as_deref(),
            Some("n=3")
        );
    }

    #[test]
    fn memory_bounds_and_rfc6265_eviction_order() {
        let now = 1_700_000_000;
        let u = url("https://example.com/");

        // 4,096-byte cookie limit (name + value)
        let mut jar = CookieJar::new();
        let exact_val = "x".repeat(4095);
        assert!(jar.set_cookie(&u, &format!("a={exact_val}; Path=/"), now));
        let too_big = "x".repeat(4096);
        assert!(!jar.set_cookie(&u, &format!("a={too_big}; Path=/"), now));

        // Per-domain cap + eviction priority (expired -> oldest last_access).
        let mut bounded = CookieJar::with_limits(CookieJarLimits {
            max_cookie_bytes: 4096,
            max_cookies_per_domain: 3,
            max_total_cookies: 5,
        });
        assert!(bounded.set_cookie(&u, "c1=1; Max-Age=10", now));
        assert!(bounded.set_cookie(&u, "c2=2", now + 1));
        assert!(bounded.set_cookie(&u, "c3=3", now + 2));
        // At now+20, c1 is expired so inserting c4 evicts c1 (expired) first!
        assert!(bounded.set_cookie(&u, "c4=4", now + 20));
        assert_eq!(bounded.len(), 3);
        assert!(bounded.cookies().iter().all(|c| c.name != "c1"));

        // Touch c2 by reading it via a specific path or inspect order; make c2 newer than c3.
        let mut lru = CookieJar::with_limits(CookieJarLimits {
            max_cookie_bytes: 4096,
            max_cookies_per_domain: 2,
            max_total_cookies: 10,
        });
        assert!(lru.set_cookie(&url("https://example.com/a"), "a=1; Path=/a", now));
        assert!(lru.set_cookie(&url("https://example.com/b"), "b=2; Path=/b", now + 1));
        // Access `a` at now+5 so `b` becomes oldest last_access!
        assert_eq!(
            lru.cookie_header(&url("https://example.com/a"), SameSiteContext::SameSite, now + 5)
                .as_deref(),
            Some("a=1")
        );
        // Inserting `c` must evict `b`, keeping `a` and `c`.
        assert!(lru.set_cookie(&url("https://example.com/c"), "c=3; Path=/c", now + 6));
        assert_eq!(lru.len(), 2);
        assert!(lru.cookies().iter().any(|c| c.name == "a"));
        assert!(lru.cookies().iter().any(|c| c.name == "c"));
        assert!(!lru.cookies().iter().any(|c| c.name == "b"));

        // Global cap eviction & purge_expired / clear / shrink_to_fit.
        let mut global = CookieJar::with_max_cookies(2);
        assert!(global.set_cookie(&url("https://a.example/"), "x=1; Max-Age=5", now));
        assert!(global.set_cookie(&url("https://b.example/"), "y=2", now + 1));
        assert!(global.set_cookie(&url("https://c.example/"), "z=3", now + 10));
        assert_eq!(global.len(), 2);
        assert!(global.cookies().iter().all(|c| c.name != "x"));
        assert_eq!(global.purge_expired(now + 100), 0);
        global.clear();
        global.shrink_to_fit();
        assert!(global.is_empty());
    }

    #[test]
    fn schemeful_same_site_ip_literals_and_malformed_inputs() {
        let orig_https = Origin::from_url(&url("https://a.example.com/"));
        assert!(is_same_site(&orig_https, &url("https://b.example.com/path")));
        assert!(!is_same_site(&orig_https, &url("http://b.example.com/path")));
        assert!(!is_same_site(&orig_https, &url("https://other.com/")));

        let orig_uk = Origin::from_url(&url("https://a.site.co.uk/"));
        assert!(is_same_site(&orig_uk, &url("https://b.site.co.uk/")));
        assert!(!is_same_site(&orig_uk, &url("https://other.co.uk/")));

        // IP literals match only themselves, never subdomains.
        let mut jar = CookieJar::new();
        let now = 1_700_000_000;
        let ip = url("http://127.0.0.1:8080/");
        assert!(jar.set_cookie(&ip, "ip=1; Domain=127.0.0.1", now));
        assert!(!jar.set_cookie(&ip, "badip=1; Domain=127.0.0.2", now));
        assert_eq!(
            jar.cookie_header(&ip, SameSiteContext::SameSite, now)
                .as_deref(),
            Some("ip=1")
        );

        // Adversarial inputs never panic.
        for ugly in [
            "",
            ";;;;;;;",
            "a=1; Expires=ééééé",
            "a=1; Max-Age=99999999999999999999999999999999",
            "a=1; Max-Age=+10",
            "a=1; Domain=.",
            "a=1; Domain=...",
            "a=1; Path=",
            "a=1; SameSite=Bogus",
        ] {
            let _ = jar.set_cookie(&ip, ugly, now);
        }
    }
}

//! Fetch Standard Same-Origin Policy and CORS (Cross-Origin Resource Sharing) engine.
//!
//! Implements:
//! - Tuple vs opaque (`"null"`) [`Origin`] parsing, serialization, and same-origin checks
//! - Secure Contexts `is_potentially_trustworthy` (`https:`, `wss:`, `localhost`, `127.0.0.0/8`, `[::1]`)
//! - CORS-safelisted methods and request headers, forbidden methods and request headers
//! - Preflight requirement checks (`needs_preflight`), `OPTIONS` preflight builder,
//!   response validation, and bounded [`PreflightCache`] honoring `Access-Control-Max-Age`
//! - CORS response validation (`Access-Control-Allow-Origin`, `Access-Control-Allow-Credentials`)
//!   and response header exposure (`Access-Control-Expose-Headers`)

use std::collections::{BTreeSet, HashMap};
use std::fmt;

use feather_url::{HostKind, Url};

/// Maximum length of a single CORS-safelisted request header value (Fetch §2.2.2).
const MAX_SAFELISTED_HEADER_VALUE_LEN: usize = 128;
/// Maximum combined length of all CORS-safelisted request header values (Fetch §2.2.2).
const MAX_COMBINED_SAFELISTED_LEN: usize = 1024;
/// Default preflight cache lifetime in seconds when `Access-Control-Max-Age` is absent (Fetch §4.9).
pub const DEFAULT_PREFLIGHT_MAX_AGE: u64 = 5;
/// Upper bound on `Access-Control-Max-Age` (24 hours) to prevent unbounded retention.
pub const MAX_PREFLIGHT_AGE_CAP: u64 = 86_400;
/// Default maximum number of cached preflight entries.
pub const DEFAULT_MAX_PREFLIGHT_ENTRIES: usize = 1_000;

/// Controls whether cookies/credentials are sent and accepted on a fetch request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CredentialsMode {
    /// Never send or store cookies.
    Omit,
    /// Send and store cookies only for same-origin requests.
    #[default]
    SameOrigin,
    /// Send and store cookies for both same-origin and cross-origin requests.
    Include,
}

/// A Fetch / HTML origin: either a `(scheme, host, port)` tuple or an opaque `"null"` origin.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Origin {
    /// A network tuple origin (`http`, `https`, `ws`, `wss`, `ftp`).
    Tuple {
        scheme: String,
        host: String,
        port: u16,
    },
    /// An opaque origin (serializes to `"null"`), e.g., `file:`, `data:`, `about:blank`.
    Opaque,
}

impl Origin {
    /// Extracts the origin of a parsed [`Url`] per the WHATWG URL Standard.
    pub fn from_url(url: &Url) -> Self {
        match url.scheme() {
            "http" | "https" | "ws" | "wss" | "ftp" => {
                let host = url.hostname();
                let Some(port) = url.port_or_default() else {
                    return Self::Opaque;
                };
                if host.is_empty() {
                    return Self::Opaque;
                }
                Self::Tuple {
                    scheme: url.scheme().to_owned(),
                    host: host.to_owned(),
                    port,
                }
            }
            "blob" => match Url::parse(url.pathname(), None) {
                Ok(inner) if matches!(inner.scheme(), "http" | "https") => Self::from_url(&inner),
                _ => Self::Opaque,
            },
            _ => Self::Opaque,
        }
    }

    /// Parses a URL string into its [`Origin`]; returns [`Origin::Opaque`] for `"null"` or invalid URLs.
    pub fn parse(input: &str) -> Self {
        let trimmed = input.trim();
        if trimmed.eq_ignore_ascii_case("null") {
            return Self::Opaque;
        }
        match Url::parse(trimmed, None) {
            Ok(url) => Self::from_url(&url),
            Err(_) => Self::Opaque,
        }
    }

    /// Returns `true` if this is an opaque (`"null"`) origin.
    pub fn is_opaque(&self) -> bool {
        matches!(self, Self::Opaque)
    }

    /// Serializes the origin as `"scheme://host[:port]"` or `"null"` for opaque origins.
    pub fn serialize(&self) -> String {
        match self {
            Self::Opaque => "null".to_owned(),
            Self::Tuple { scheme, host, port } => {
                let default_port = default_port_for_scheme(scheme);
                if default_port == Some(*port) {
                    format!("{scheme}://{host}")
                } else {
                    format!("{scheme}://{host}:{port}")
                }
            }
        }
    }
}

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.serialize())
    }
}

fn default_port_for_scheme(scheme: &str) -> Option<u16> {
    match scheme {
        "http" | "ws" => Some(80),
        "https" | "wss" => Some(443),
        "ftp" => Some(21),
        _ => None,
    }
}

/// Checks whether two origins are same-origin per the HTML / Fetch Standard.
///
/// Two opaque origins are **never** considered same-origin by this comparison.
pub fn is_same_origin(a: &Origin, b: &Origin) -> bool {
    match (a, b) {
        (
            Origin::Tuple {
                scheme: s1,
                host: h1,
                port: p1,
            },
            Origin::Tuple {
                scheme: s2,
                host: h2,
                port: p2,
            },
        ) => s1 == s2 && h1 == h2 && p1 == p2,
        _ => false,
    }
}

/// Convenience helper checking whether two URLs share the same origin.
pub fn is_same_origin_url(a: &Url, b: &Url) -> bool {
    is_same_origin(&Origin::from_url(a), &Origin::from_url(b))
}

/// Checks whether a URL is potentially trustworthy (W3C Secure Contexts §3.2):
/// `https:`, `wss:`, `localhost` / `*.localhost`, IPv4 `127.0.0.0/8`, IPv6 `[::1]`,
/// or a `blob:` URL wrapping a trustworthy URL.
pub fn is_potentially_trustworthy(url: &Url) -> bool {
    match url.scheme() {
        "https" | "wss" => true,
        "http" | "ws" => match url.host_kind() {
            HostKind::Domain => {
                let host = url.hostname();
                host == "localhost" || host.ends_with(".localhost")
            }
            HostKind::Ipv4 => url.hostname().starts_with("127."),
            HostKind::Ipv6 => url.hostname() == "[::1]",
            HostKind::None | HostKind::Empty | HostKind::Opaque => false,
        },
        "blob" => Url::parse(url.pathname(), None)
            .ok()
            .is_some_and(|inner| is_potentially_trustworthy(&inner)),
        _ => false,
    }
}

/// Returns `true` if `method` is a Fetch forbidden method (`CONNECT`, `TRACE`, `TRACK`).
pub fn is_forbidden_method(method: &str) -> bool {
    method.eq_ignore_ascii_case("CONNECT")
        || method.eq_ignore_ascii_case("TRACE")
        || method.eq_ignore_ascii_case("TRACK")
}

/// Returns `true` if `method` is a CORS-safelisted method (`GET`, `HEAD`, `POST`).
pub fn is_cors_safelisted_method(method: &str) -> bool {
    method.eq_ignore_ascii_case("GET")
        || method.eq_ignore_ascii_case("HEAD")
        || method.eq_ignore_ascii_case("POST")
}

/// Normalizes standard Fetch methods (`DELETE`, `GET`, `HEAD`, `OPTIONS`, `POST`, `PUT`, `PATCH`)
/// to ASCII uppercase, leaving custom tokens intact.
pub fn normalize_method(method: &str) -> String {
    if method.eq_ignore_ascii_case("DELETE")
        || method.eq_ignore_ascii_case("GET")
        || method.eq_ignore_ascii_case("HEAD")
        || method.eq_ignore_ascii_case("OPTIONS")
        || method.eq_ignore_ascii_case("POST")
        || method.eq_ignore_ascii_case("PUT")
        || method.eq_ignore_ascii_case("PATCH")
    {
        method.to_ascii_uppercase()
    } else {
        method.to_owned()
    }
}

/// Returns `true` if `name` is unconditionally a Fetch forbidden request-header name.
pub fn is_forbidden_request_header_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower.starts_with("proxy-") || lower.starts_with("sec-") {
        return true;
    }
    matches!(
        lower.as_str(),
        "accept-charset"
            | "accept-encoding"
            | "access-control-request-headers"
            | "access-control-request-method"
            | "connection"
            | "content-length"
            | "cookie"
            | "cookie2"
            | "date"
            | "dnt"
            | "expect"
            | "host"
            | "keep-alive"
            | "origin"
            | "referer"
            | "set-cookie"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
            | "via"
    )
}

/// Returns `true` if `(name, value)` is a Fetch forbidden request header, including
/// `X-HTTP-Method*` override headers carrying a forbidden method (`CONNECT`, `TRACE`, `TRACK`).
pub fn is_forbidden_request_header(name: &str, value: &str) -> bool {
    if is_forbidden_request_header_name(name) {
        return true;
    }
    if name.eq_ignore_ascii_case("x-http-method")
        || name.eq_ignore_ascii_case("x-http-method-override")
        || name.eq_ignore_ascii_case("x-method-override")
    {
        return value
            .split(',')
            .any(|part| is_forbidden_method(part.trim()));
    }
    false
}

/// Returns `true` if `b` is a CORS-unsafe request-header byte per Fetch §2.2.2.
fn is_cors_unsafe_request_header_byte(b: u8) -> bool {
    (b < 0x20 && b != 0x09)
        || matches!(
            b,
            0x22 | 0x28
                | 0x29
                | 0x3A
                | 0x3C
                | 0x3E
                | 0x3F
                | 0x40
                | 0x5B
                | 0x5C
                | 0x5D
                | 0x7B
                | 0x7D
                | 0x7F
        )
}

/// Checks whether `b` is allowed in `Accept-Language` / `Content-Language` safelisted values.
fn is_language_safelisted_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b' ' | b'*' | b',' | b'-' | b'.' | b';' | b'=')
}

/// Returns `true` if `(name, value)` is a CORS-safelisted request header per Fetch §2.2.2.
pub fn is_cors_safelisted_request_header(name: &str, value: &str) -> bool {
    let trimmed = trim_http_whitespace(value);
    if trimmed.len() > MAX_SAFELISTED_HEADER_VALUE_LEN {
        return false;
    }
    if name.eq_ignore_ascii_case("accept") {
        return !trimmed.bytes().any(is_cors_unsafe_request_header_byte);
    }
    if name.eq_ignore_ascii_case("accept-language") || name.eq_ignore_ascii_case("content-language")
    {
        return trimmed.bytes().all(is_language_safelisted_byte);
    }
    if name.eq_ignore_ascii_case("content-type") {
        if trimmed.bytes().any(is_cors_unsafe_request_header_byte) {
            return false;
        }
        let essence = trimmed
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        return matches!(
            essence.as_str(),
            "application/x-www-form-urlencoded" | "multipart/form-data" | "text/plain"
        );
    }
    false
}

/// Returns the sorted, deduplicated, ASCII-lowercased list of CORS-unsafe request-header names.
pub fn cors_unsafe_request_header_names<K, V>(headers: &[(K, V)]) -> Vec<String>
where
    K: AsRef<str>,
    V: AsRef<str>,
{
    // Combine duplicate header names with ", " just as Fetch HeaderList does.
    let mut combined: HashMap<String, String> = HashMap::new();
    for (k, v) in headers {
        let lower = k.as_ref().to_ascii_lowercase();
        let val = trim_http_whitespace(v.as_ref());
        combined
            .entry(lower)
            .and_modify(|existing| {
                existing.push_str(", ");
                existing.push_str(val);
            })
            .or_insert_with(|| val.to_owned());
    }

    let mut unsafe_names: BTreeSet<String> = BTreeSet::new();
    let mut safelisted_names: Vec<String> = Vec::new();
    let mut combined_safelisted_len: usize = 0;

    for (name, value) in &combined {
        if is_cors_safelisted_request_header(name, value) {
            combined_safelisted_len = combined_safelisted_len.saturating_add(value.len());
            safelisted_names.push(name.clone());
        } else {
            unsafe_names.insert(name.clone());
        }
    }

    // Fetch §2.2.2: If combined safelisted values exceed 1024 bytes, treat all as unsafe.
    if combined_safelisted_len > MAX_COMBINED_SAFELISTED_LEN {
        for name in safelisted_names {
            unsafe_names.insert(name);
        }
    }

    unsafe_names.into_iter().collect()
}

/// Returns `true` if a cross-origin CORS request with `method` and `headers` requires an
/// `OPTIONS` preflight request.
pub fn needs_preflight<K, V>(method: &str, headers: &[(K, V)]) -> bool
where
    K: AsRef<str>,
    V: AsRef<str>,
{
    if !is_cors_safelisted_method(method) {
        return true;
    }
    !cors_unsafe_request_header_names(headers).is_empty()
}

/// A constructed CORS preflight `OPTIONS` request ready to send on the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreflightRequest {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub requested_method: String,
    pub requested_headers: Vec<String>,
}

/// Builds a CORS preflight `OPTIONS` request per Fetch §4.9.
pub fn build_preflight_request<K, V>(
    origin: &Origin,
    target_url: &Url,
    method: &str,
    headers: &[(K, V)],
) -> PreflightRequest
where
    K: AsRef<str>,
    V: AsRef<str>,
{
    let requested_method = normalize_method(method);
    let requested_headers = cors_unsafe_request_header_names(headers);

    let mut out_headers = Vec::with_capacity(3);
    out_headers.push(("Origin".to_owned(), origin.serialize()));
    out_headers.push((
        "Access-Control-Request-Method".to_owned(),
        requested_method.clone(),
    ));
    if !requested_headers.is_empty() {
        out_headers.push((
            "Access-Control-Request-Headers".to_owned(),
            requested_headers.join(", "),
        ));
    }

    PreflightRequest {
        url: target_url.href_without_fragment().to_owned(),
        method: "OPTIONS".to_owned(),
        headers: out_headers,
        requested_method,
        requested_headers,
    }
}

/// Why a CORS or Same-Origin Policy check failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CorsError {
    /// A `SameOrigin` request targeted a different origin.
    CrossOriginNotAllowed,
    /// A `NoCors` request used a non-safelisted HTTP method.
    DisallowedMethod(String),
    /// Response omitted `Access-Control-Allow-Origin`.
    MissingAllowOrigin,
    /// Response contained multiple or malformed `Access-Control-Allow-Origin` headers.
    InvalidAllowOrigin,
    /// `Access-Control-Allow-Origin: *` is forbidden when `CredentialsMode::Include` is active.
    WildcardWithCredentials,
    /// `Access-Control-Allow-Origin` did not match the requesting origin.
    OriginMismatch { expected: String, actual: String },
    /// `CredentialsMode::Include` requires `Access-Control-Allow-Credentials: true`.
    MissingAllowCredentials,
    /// Preflight `OPTIONS` request returned a non-2xx HTTP status.
    PreflightStatus(u16),
    /// Preflight response did not permit the requested HTTP method.
    PreflightMethodNotAllowed(String),
    /// Preflight response did not permit one or more requested headers.
    PreflightHeaderNotAllowed(String),
}

impl fmt::Display for CorsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CrossOriginNotAllowed => {
                write!(f, "cross-origin request blocked by SameOrigin mode")
            }
            Self::DisallowedMethod(m) => write!(f, "method {m:?} not allowed in NoCors mode"),
            Self::MissingAllowOrigin => write!(f, "missing Access-Control-Allow-Origin header"),
            Self::InvalidAllowOrigin => {
                write!(f, "invalid or duplicate Access-Control-Allow-Origin header")
            }
            Self::WildcardWithCredentials => write!(
                f,
                "Access-Control-Allow-Origin '*' is not allowed with credentials"
            ),
            Self::OriginMismatch { expected, actual } => write!(
                f,
                "Access-Control-Allow-Origin mismatch: expected {expected:?}, got {actual:?}"
            ),
            Self::MissingAllowCredentials => write!(
                f,
                "missing Access-Control-Allow-Credentials: true for credentialed request"
            ),
            Self::PreflightStatus(status) => {
                write!(f, "CORS preflight failed with HTTP status {status}")
            }
            Self::PreflightMethodNotAllowed(m) => {
                write!(f, "CORS preflight did not allow method {m:?}")
            }
            Self::PreflightHeaderNotAllowed(h) => {
                write!(f, "CORS preflight did not allow header {h:?}")
            }
        }
    }
}

impl std::error::Error for CorsError {}

/// Validates CORS response headers (`Access-Control-Allow-Origin` and
/// `Access-Control-Allow-Credentials`) for a cross-origin response.
pub fn validate_cors_response(
    request_origin: &Origin,
    credentials: CredentialsMode,
    headers: &[(String, String)],
) -> Result<(), CorsError> {
    let mut allow_origin: Option<&str> = None;
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("access-control-allow-origin") {
            if allow_origin.is_some() {
                return Err(CorsError::InvalidAllowOrigin);
            }
            allow_origin = Some(trim_http_whitespace(v));
        }
    }

    let Some(acao) = allow_origin else {
        return Err(CorsError::MissingAllowOrigin);
    };
    if acao.is_empty() || acao.contains(',') {
        return Err(CorsError::InvalidAllowOrigin);
    }

    let expected = request_origin.serialize();
    let include_creds = credentials == CredentialsMode::Include;

    if acao == "*" {
        if include_creds {
            return Err(CorsError::WildcardWithCredentials);
        }
        return Ok(());
    }

    if acao != expected {
        return Err(CorsError::OriginMismatch {
            expected,
            actual: acao.to_owned(),
        });
    }

    if include_creds {
        let mut creds_ok = false;
        let mut creds_count = 0usize;
        for (k, v) in headers {
            if k.eq_ignore_ascii_case("access-control-allow-credentials") {
                creds_count += 1;
                // Fetch §4.9 requires exact case-sensitive byte sequence "true".
                creds_ok = trim_http_whitespace(v) == "true";
            }
        }
        if creds_count != 1 || !creds_ok {
            return Err(CorsError::MissingAllowCredentials);
        }
    }

    Ok(())
}

/// Parsed, validated result of a CORS preflight response, ready to populate [`PreflightCache`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedPreflight {
    pub allowed_methods: Vec<String>,
    pub allow_any_method: bool,
    pub allowed_headers: Vec<String>,
    pub allow_any_header: bool,
    pub max_age: u64,
}

/// Validates a CORS preflight `OPTIONS` response per Fetch §4.9.
pub fn validate_preflight_response(
    request_origin: &Origin,
    credentials: CredentialsMode,
    requested_method: &str,
    requested_headers: &[String],
    status: u16,
    headers: &[(String, String)],
) -> Result<ValidatedPreflight, CorsError> {
    if !(200..=299).contains(&status) {
        return Err(CorsError::PreflightStatus(status));
    }

    // Must pass standard CORS check using the actual request's credentials mode.
    validate_cors_response(request_origin, credentials, headers)?;

    let include_creds = credentials == CredentialsMode::Include;

    // Parse Access-Control-Allow-Methods.
    let mut allowed_methods = Vec::new();
    let mut allow_any_method = false;
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("access-control-allow-methods") {
            for item in v.split(',') {
                let token = trim_http_whitespace(item);
                if token.is_empty() {
                    continue;
                }
                if token == "*" && !include_creds {
                    allow_any_method = true;
                } else {
                    allowed_methods.push(token.to_owned());
                }
            }
        }
    }

    let normalized_req_method = normalize_method(requested_method);
    let method_ok = allow_any_method
        || is_cors_safelisted_method(&normalized_req_method)
        || allowed_methods.iter().any(|m| m == &normalized_req_method);
    if !method_ok {
        return Err(CorsError::PreflightMethodNotAllowed(normalized_req_method));
    }

    // Parse Access-Control-Allow-Headers.
    let mut allowed_headers = Vec::new();
    let mut allow_any_header = false;
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("access-control-allow-headers") {
            for item in v.split(',') {
                let token = trim_http_whitespace(item);
                if token.is_empty() {
                    continue;
                }
                if token == "*" && !include_creds {
                    allow_any_header = true;
                } else {
                    allowed_headers.push(token.to_ascii_lowercase());
                }
            }
        }
    }

    for req_header in requested_headers {
        let lower = req_header.to_ascii_lowercase();
        let explicitly_allowed = allowed_headers.iter().any(|h| h == &lower);
        // Fetch §4.9: `*` never covers `Authorization`; it must be listed explicitly.
        let allowed_by_wildcard = allow_any_header && lower != "authorization";
        if !explicitly_allowed && !allowed_by_wildcard {
            return Err(CorsError::PreflightHeaderNotAllowed(lower));
        }
    }

    // Parse Access-Control-Max-Age (optional; defaults to 5s; capped at MAX_PREFLIGHT_AGE_CAP).
    let max_age = parse_preflight_max_age(headers);

    Ok(ValidatedPreflight {
        allowed_methods,
        allow_any_method,
        allowed_headers,
        allow_any_header,
        max_age,
    })
}

fn parse_preflight_max_age(headers: &[(String, String)]) -> u64 {
    let mut raw: Option<&str> = None;
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("access-control-max-age") {
            if raw.is_some() {
                // Multiple Access-Control-Max-Age values -> invalid, fall back to default.
                return DEFAULT_PREFLIGHT_MAX_AGE;
            }
            raw = Some(trim_http_whitespace(v));
        }
    }
    let Some(val) = raw else {
        return DEFAULT_PREFLIGHT_MAX_AGE;
    };
    if val.is_empty() || !val.bytes().all(|b| b.is_ascii_digit()) {
        return DEFAULT_PREFLIGHT_MAX_AGE;
    }
    let parsed = val.parse::<u64>().unwrap_or(MAX_PREFLIGHT_AGE_CAP);
    parsed.min(MAX_PREFLIGHT_AGE_CAP)
}

/// Returns `true` if `name` is a CORS-safelisted response-header name (Fetch §2.2.2).
pub fn is_cors_safelisted_response_header(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "cache-control"
            | "content-language"
            | "content-length"
            | "content-type"
            | "expires"
            | "last-modified"
            | "pragma"
    )
}

/// Returns `true` if `name` is a forbidden response-header name (`Set-Cookie`, `Set-Cookie2`).
pub fn is_forbidden_response_header(name: &str) -> bool {
    name.eq_ignore_ascii_case("set-cookie") || name.eq_ignore_ascii_case("set-cookie2")
}

/// Filters a cross-origin CORS response's headers to only those exposed to scripts:
/// CORS-safelisted response headers plus headers named in `Access-Control-Expose-Headers`
/// (with `*` allowed only when `credentials != CredentialsMode::Include`, and `Set-Cookie` /
/// `Set-Cookie2` always excluded).
pub fn filter_exposed_response_headers(
    headers: &[(String, String)],
    credentials: CredentialsMode,
) -> Vec<(String, String)> {
    let include_creds = credentials == CredentialsMode::Include;
    let mut expose_all = false;
    let mut exposed_names: BTreeSet<String> = BTreeSet::new();

    for (k, v) in headers {
        if k.eq_ignore_ascii_case("access-control-expose-headers") {
            for item in v.split(',') {
                let token = trim_http_whitespace(item);
                if token.is_empty() {
                    continue;
                }
                if token == "*" && !include_creds {
                    expose_all = true;
                } else {
                    exposed_names.insert(token.to_ascii_lowercase());
                }
            }
        }
    }

    headers
        .iter()
        .filter(|(k, _)| {
            if is_forbidden_response_header(k) {
                return false;
            }
            if expose_all || is_cors_safelisted_response_header(k) {
                return true;
            }
            exposed_names.contains(&k.to_ascii_lowercase())
        })
        .cloned()
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct PreflightKey {
    origin: String,
    url: String,
    credentials_include: bool,
}

#[derive(Debug, Clone)]
struct PreflightEntry {
    allowed_methods: Vec<String>,
    allow_any_method: bool,
    allowed_headers: Vec<String>,
    allow_any_header: bool,
    expires_at: u64,
    last_access: u64,
}

/// Bounded cache of validated CORS preflight results honoring `Access-Control-Max-Age`.
#[derive(Debug, Clone)]
pub struct PreflightCache {
    entries: HashMap<PreflightKey, PreflightEntry>,
    max_entries: usize,
    access_seq: u64,
}

impl Default for PreflightCache {
    fn default() -> Self {
        Self::new()
    }
}

impl PreflightCache {
    /// Creates a preflight cache with the default entry limit (`1,000`).
    pub fn new() -> Self {
        Self::with_max_entries(DEFAULT_MAX_PREFLIGHT_ENTRIES)
    }

    /// Creates a preflight cache bounded to at most `max_entries` entries.
    pub fn with_max_entries(max_entries: usize) -> Self {
        Self {
            entries: HashMap::new(),
            max_entries,
            access_seq: 0,
        }
    }

    /// Number of cached preflight entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if the preflight cache contains no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Removes all cached preflight entries.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Shrinks internal storage to fit current entries.
    pub fn shrink_to_fit(&mut self) {
        self.entries.shrink_to_fit();
    }

    /// Removes all preflight entries that have expired at `now`.
    pub fn purge_expired(&mut self, now: u64) -> usize {
        let before = self.entries.len();
        self.entries.retain(|_, entry| entry.expires_at > now);
        before - self.entries.len()
    }

    /// Checks whether a valid cached preflight already permits `method` and `unsafe_headers`.
    pub fn is_allowed(
        &mut self,
        origin: &Origin,
        target_url: &Url,
        credentials: CredentialsMode,
        method: &str,
        unsafe_headers: &[String],
        now: u64,
    ) -> bool {
        let key = PreflightKey {
            origin: origin.serialize(),
            url: target_url.href_without_fragment().to_owned(),
            credentials_include: credentials == CredentialsMode::Include,
        };
        let Some(entry) = self.entries.get_mut(&key) else {
            return false;
        };
        if entry.expires_at <= now {
            self.entries.remove(&key);
            return false;
        }
        let normalized_method = normalize_method(method);
        let method_ok = entry.allow_any_method
            || is_cors_safelisted_method(&normalized_method)
            || entry.allowed_methods.iter().any(|m| m == &normalized_method);
        if !method_ok {
            return false;
        }
        for header in unsafe_headers {
            let lower = header.to_ascii_lowercase();
            let explicit = entry.allowed_headers.iter().any(|h| h == &lower);
            let wildcard = entry.allow_any_header && lower != "authorization";
            if !explicit && !wildcard {
                return false;
            }
        }
        self.access_seq = self.access_seq.wrapping_add(1);
        entry.last_access = self.access_seq;
        true
    }

    /// Stores a validated preflight result. If `validated.max_age == 0`, any existing
    /// entry for the key is removed and nothing is cached.
    pub fn store(
        &mut self,
        origin: &Origin,
        target_url: &Url,
        credentials: CredentialsMode,
        validated: &ValidatedPreflight,
        now: u64,
    ) {
        let key = PreflightKey {
            origin: origin.serialize(),
            url: target_url.href_without_fragment().to_owned(),
            credentials_include: credentials == CredentialsMode::Include,
        };

        if validated.max_age == 0 || self.max_entries == 0 {
            self.entries.remove(&key);
            return;
        }

        if !self.entries.contains_key(&key) && self.entries.len() >= self.max_entries {
            self.purge_expired(now);
            while self.entries.len() >= self.max_entries {
                // Evict least-recently-used entry.
                let victim = self
                    .entries
                    .iter()
                    .min_by_key(|(_, e)| (e.expires_at, e.last_access))
                    .map(|(k, _)| k.clone());
                match victim {
                    Some(k) => {
                        self.entries.remove(&k);
                    }
                    None => break,
                }
            }
        }

        self.access_seq = self.access_seq.wrapping_add(1);
        self.entries.insert(
            key,
            PreflightEntry {
                allowed_methods: validated.allowed_methods.clone(),
                allow_any_method: validated.allow_any_method,
                allowed_headers: validated.allowed_headers.clone(),
                allow_any_header: validated.allow_any_header,
                expires_at: now.saturating_add(validated.max_age),
                last_access: self.access_seq,
            },
        );
    }
}

pub(crate) fn trim_http_whitespace(s: &str) -> &str {
    s.trim_matches(|c: char| matches!(c, ' ' | '\t' | '\r' | '\n'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s, None).unwrap()
    }

    #[test]
    fn origin_comparison_and_opaque_origins() {
        let a = Origin::from_url(&url("http://example.com:80/a"));
        let b = Origin::from_url(&url("http://EXAMPLE.COM/b"));
        let c = Origin::from_url(&url("https://example.com/a"));
        let d = Origin::from_url(&url("http://example.com:8080/a"));
        let f1 = Origin::from_url(&url("file:///C:/a.html"));
        let f2 = Origin::from_url(&url("file:///C:/a.html"));
        let data = Origin::from_url(&url("data:text/plain,hi"));
        let blob = Origin::from_url(&url("blob:https://example.com/uuid"));

        assert_eq!(a.serialize(), "http://example.com");
        assert_eq!(d.serialize(), "http://example.com:8080");
        assert_eq!(f1.serialize(), "null");
        assert_eq!(blob.serialize(), "https://example.com");

        assert!(is_same_origin(&a, &b));
        assert!(!is_same_origin(&a, &c));
        assert!(!is_same_origin(&a, &d));
        assert!(is_same_origin(&c, &blob));
        // Two opaque origins are NEVER same-origin.
        assert!(!is_same_origin(&f1, &f2));
        assert!(!is_same_origin(&f1, &data));
        assert!(!is_same_origin(&Origin::Opaque, &Origin::Opaque));
    }

    #[test]
    fn potentially_trustworthy_origins() {
        for good in [
            "https://example.com/",
            "wss://example.com/ws",
            "http://localhost/",
            "http://localhost:8080/api",
            "http://app.localhost/path",
            "http://127.0.0.1:9000/",
            "http://127.0.0.2/",
            "http://[::1]:8080/",
            "blob:https://example.com/uuid",
        ] {
            assert!(is_potentially_trustworthy(&url(good)), "{good}");
        }
        for bad in [
            "http://example.com/",
            "http://192.168.1.1/",
            "http://localhost.evil.com/",
            "http://notlocalhost/",
            "http://[::2]/",
            "ftp://example.com/",
            "file:///C:/test.html",
        ] {
            assert!(!is_potentially_trustworthy(&url(bad)), "{bad}");
        }
    }

    #[test]
    fn safelisted_and_forbidden_methods_and_headers() {
        assert!(is_cors_safelisted_method("GET"));
        assert!(is_cors_safelisted_method("HEAD"));
        assert!(is_cors_safelisted_method("POST"));
        assert!(!is_cors_safelisted_method("PUT"));
        assert!(!is_cors_safelisted_method("DELETE"));
        assert!(!is_cors_safelisted_method("PATCH"));

        assert!(is_forbidden_method("CONNECT"));
        assert!(is_forbidden_method("trace"));
        assert!(is_forbidden_method("Track"));
        assert!(!is_forbidden_method("GET"));

        // Safelisted request headers
        assert!(is_cors_safelisted_request_header("Accept", "*/*"));
        assert!(is_cors_safelisted_request_header("Accept-Language", "en-US, en;q=0.9"));
        assert!(is_cors_safelisted_request_header("Content-Language", "en"));
        assert!(is_cors_safelisted_request_header("Content-Type", "text/plain; charset=utf-8"));
        assert!(is_cors_safelisted_request_header(
            "Content-Type",
            "application/x-www-form-urlencoded"
        ));
        assert!(is_cors_safelisted_request_header("Content-Type", "multipart/form-data"));

        // Non-safelisted request headers
        assert!(!is_cors_safelisted_request_header("Content-Type", "application/json"));
        assert!(!is_cors_safelisted_request_header("X-Custom", "1"));
        assert!(!is_cors_safelisted_request_header("Authorization", "Bearer abc"));
        // Exceeding 128 bytes fails safelist
        assert!(!is_cors_safelisted_request_header("Accept", &"a".repeat(129)));
        // Unsafe byte in Accept fails safelist
        assert!(!is_cors_safelisted_request_header("Accept", "text/plain(bad)"));

        // Forbidden request headers
        for name in [
            "Cookie",
            "Host",
            "Origin",
            "Referer",
            "Sec-Fetch-Mode",
            "Sec-CH-UA",
            "Proxy-Authorization",
            "Content-Length",
            "Transfer-Encoding",
            "Set-Cookie",
        ] {
            assert!(is_forbidden_request_header(name, "x"), "{name}");
        }
        assert!(is_forbidden_request_header("X-HTTP-Method-Override", "TRACE"));
        assert!(!is_forbidden_request_header("X-HTTP-Method-Override", "PUT"));
        assert!(!is_forbidden_request_header("X-Api-Key", "secret"));
    }

    #[test]
    fn preflight_decision_and_builder() {
        let simple_headers = vec![
            ("Accept", "application/json"),
            ("Content-Type", "text/plain; charset=utf-8"),
        ];
        assert!(!needs_preflight("GET", &simple_headers));
        assert!(!needs_preflight("POST", &simple_headers));
        assert!(needs_preflight("PUT", &simple_headers));
        assert!(needs_preflight("DELETE", &[] as &[(&str, &str)]));

        let json_headers = vec![
            ("Content-Type", "application/json"),
            ("X-Zeta", "1"),
            ("X-Alpha", "2"),
            ("Accept", "*/*"),
        ];
        assert!(needs_preflight("POST", &json_headers));

        let origin = Origin::from_url(&url("https://app.example"));
        let target = url("https://api.example/v1/items#frag");
        let pre = build_preflight_request(&origin, &target, "post", &json_headers);
        assert_eq!(pre.method, "OPTIONS");
        assert_eq!(pre.url, "https://api.example/v1/items");
        assert_eq!(
            pre.headers,
            vec![
                ("Origin".to_owned(), "https://app.example".to_owned()),
                ("Access-Control-Request-Method".to_owned(), "POST".to_owned()),
                (
                    "Access-Control-Request-Headers".to_owned(),
                    "content-type, x-alpha, x-zeta".to_owned()
                ),
            ]
        );
    }

    #[test]
    fn cors_response_validation_and_credentials_rules() {
        let origin = Origin::from_url(&url("https://app.example"));

        // Wildcard without credentials -> OK
        assert_eq!(
            validate_cors_response(
                &origin,
                CredentialsMode::Omit,
                &[("Access-Control-Allow-Origin".into(), "*".into())]
            ),
            Ok(())
        );

        // Wildcard WITH credentials -> REJECTED
        assert_eq!(
            validate_cors_response(
                &origin,
                CredentialsMode::Include,
                &[
                    ("Access-Control-Allow-Origin".into(), "*".into()),
                    ("Access-Control-Allow-Credentials".into(), "true".into()),
                ]
            ),
            Err(CorsError::WildcardWithCredentials)
        );

        // Exact origin WITH credentials but missing/wrong ACAC -> REJECTED
        assert_eq!(
            validate_cors_response(
                &origin,
                CredentialsMode::Include,
                &[("Access-Control-Allow-Origin".into(), "https://app.example".into())]
            ),
            Err(CorsError::MissingAllowCredentials)
        );
        assert_eq!(
            validate_cors_response(
                &origin,
                CredentialsMode::Include,
                &[
                    ("Access-Control-Allow-Origin".into(), "https://app.example".into()),
                    ("Access-Control-Allow-Credentials".into(), "TRUE".into()),
                ]
            ),
            Err(CorsError::MissingAllowCredentials)
        );

        // Exact origin WITH credentials + exact "true" -> OK
        assert_eq!(
            validate_cors_response(
                &origin,
                CredentialsMode::Include,
                &[
                    ("Access-Control-Allow-Origin".into(), "https://app.example".into()),
                    ("Access-Control-Allow-Credentials".into(), "true".into()),
                ]
            ),
            Ok(())
        );

        // Duplicate ACAO -> REJECTED
        assert_eq!(
            validate_cors_response(
                &origin,
                CredentialsMode::Omit,
                &[
                    ("Access-Control-Allow-Origin".into(), "https://app.example".into()),
                    ("Access-Control-Allow-Origin".into(), "*".into()),
                ]
            ),
            Err(CorsError::InvalidAllowOrigin)
        );
    }

    #[test]
    fn preflight_validation_cache_and_exposed_headers() {
        let origin = Origin::from_url(&url("https://app.example"));
        let target = url("https://api.example/items");
        let resp_headers = vec![
            ("Access-Control-Allow-Origin".into(), "*".into()),
            ("Access-Control-Allow-Methods".into(), "PUT, DELETE".into()),
            ("Access-Control-Allow-Headers".into(), "*".into()),
            ("Access-Control-Max-Age".into(), "600".into()),
        ];

        // Wildcard ACAH allows X-Custom when credentials != Include.
        let validated = validate_preflight_response(
            &origin,
            CredentialsMode::Omit,
            "PUT",
            &["x-custom".into()],
            204,
            &resp_headers,
        )
        .unwrap();
        assert_eq!(validated.max_age, 600);

        // Wildcard ACAH must NOT cover Authorization!
        assert_eq!(
            validate_preflight_response(
                &origin,
                CredentialsMode::Omit,
                "PUT",
                &["authorization".into()],
                204,
                &resp_headers,
            ),
            Err(CorsError::PreflightHeaderNotAllowed("authorization".into()))
        );

        // Preflight cache honors Access-Control-Max-Age.
        let mut cache = PreflightCache::new();
        cache.store(&origin, &target, CredentialsMode::Omit, &validated, 1000);
        assert!(cache.is_allowed(
            &origin,
            &target,
            CredentialsMode::Omit,
            "PUT",
            &["x-custom".into()],
            1599,
        ));
        assert!(!cache.is_allowed(
            &origin,
            &target,
            CredentialsMode::Omit,
            "PUT",
            &["x-custom".into()],
            1600,
        ));

        // Exposed headers filtering
        let all_headers = vec![
            ("Content-Type".into(), "application/json".into()),
            ("X-Public".into(), "ok".into()),
            ("X-Secret".into(), "hidden".into()),
            ("Set-Cookie".into(), "sid=1".into()),
            (
                "Access-Control-Expose-Headers".into(),
                "X-Public, Set-Cookie".into(),
            ),
        ];
        let exposed = filter_exposed_response_headers(&all_headers, CredentialsMode::Include);
        assert_eq!(
            exposed,
            vec![
                ("Content-Type".into(), "application/json".into()),
                ("X-Public".into(), "ok".into()),
            ]
        );

        // Wildcard Access-Control-Expose-Headers exposes non-forbidden headers only without credentials.
        let wild_headers = vec![
            ("X-Custom".into(), "yes".into()),
            ("Set-Cookie".into(), "sid=1".into()),
            ("Access-Control-Expose-Headers".into(), "*".into()),
        ];
        let exposed_omit = filter_exposed_response_headers(&wild_headers, CredentialsMode::Omit);
        assert!(exposed_omit.iter().any(|(k, _)| k == "X-Custom"));
        assert!(!exposed_omit.iter().any(|(k, _)| k == "Set-Cookie"));

        let exposed_cred = filter_exposed_response_headers(&wild_headers, CredentialsMode::Include);
        assert!(!exposed_cred.iter().any(|(k, _)| k == "X-Custom"));
    }

    #[test]
    fn authorization_explicit_allow_max_age_zero_and_combined_safelist_cap() {
        let origin = Origin::from_url(&url("https://app.example"));
        let target = url("https://api.example/private");

        // Explicit Authorization in Access-Control-Allow-Headers passes even with credentials.
        let auth_headers = vec![
            ("Access-Control-Allow-Origin".into(), "https://app.example".into()),
            ("Access-Control-Allow-Credentials".into(), "true".into()),
            ("Access-Control-Allow-Methods".into(), "GET, POST".into()),
            ("Access-Control-Allow-Headers".into(), "Authorization, Content-Type".into()),
            ("Access-Control-Max-Age".into(), "0".into()),
        ];
        let validated = validate_preflight_response(
            &origin,
            CredentialsMode::Include,
            "POST",
            &["authorization".into(), "content-type".into()],
            204,
            &auth_headers,
        )
        .unwrap();
        assert_eq!(validated.max_age, 0);

        // Max-Age: 0 clears any previously cached preflight and stores nothing.
        let mut cache = PreflightCache::with_max_entries(2);
        let ttl_validated = ValidatedPreflight {
            max_age: 60,
            ..validated.clone()
        };
        cache.store(&origin, &target, CredentialsMode::Include, &ttl_validated, 100);
        assert_eq!(cache.len(), 1);
        cache.store(&origin, &target, CredentialsMode::Include, &validated, 101);
        assert!(cache.is_empty());

        // Combined safelisted header values > 1024 bytes triggers preflight (Fetch §2.2.2).
        // Each individual value is <= 128 bytes, so individually safelisted,
        // but 9 distinct combinations or repeated headers exceed 1024 bytes.
        let mut big_safelist: Vec<(&str, String)> = Vec::new();
        for _ in 0..10 {
            big_safelist.push(("Accept", "a".repeat(120)));
        }
        assert!(needs_preflight("GET", &big_safelist));
    }
}

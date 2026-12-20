//! HTTP Fetch orchestrator for the Feather browser engine.
//!
//! Layers standards-compliant web platform HTTP semantics cleanly over
//! [`feather_url`] and [`feather_net`]:
//!
//! - [`cookies`]: RFC 6265 / 6265bis [`CookieJar`] (`Set-Cookie`, `SameSite`,
//!   `HttpOnly`, `Secure`, `__Secure-` / `__Host-` prefixes, `document.cookie`,
//!   strict memory caps & eviction, atomic on-disk profile persistence).
//! - [`cache`]: Memory-bounded RFC 9111 [`HttpCache`] (`Cache-Control`, `Expires`,
//!   `Age`, `Vary`, `ETag`/`Last-Modified` conditional `304 Not Modified`
//!   revalidation, arena-backed O(1) LRU eviction, unsafe-method invalidation,
//!   cache-backed `206`/`416` range synthesis, atomic on-disk persistence).
//! - [`range`]: RFC 9110 §14 `Range` and `Content-Range` parser and resolver.
//! - [`blocker`]: Pure-Rust ad/tracker [`DomainBlocklist`] with exact
//!   `O(label_count)` subdomain suffix matching.
//! - [`persist`]: Dependency-free atomic file persistence & [`PersistError`].
//! - [`cors`]: Fetch Standard Same-Origin Policy & CORS engine (`Origin`,
//!   `is_potentially_trustworthy`, safelisted/forbidden methods & headers,
//!   `OPTIONS` preflight + [`PreflightCache`], response validation & header exposure).
//! - [`date`]: RFC 9110 HTTP-date and RFC 6265 cookie-date parser/formatter.
//! - [`psl`]: the Public Suffix List (public suffixes, registrable domains).
//! - [`Fetcher`]: High-level orchestrator combining [`feather_net::Client`],
//!   [`CookieJar`], [`HttpCache`], optional [`DomainBlocklist`], and CORS policy.
//!   It follows redirects itself, one hop at a time, per the Fetch standard's
//!   HTTP-redirect fetch (§4.4): cookies, CORS, `SameSite`, mixed content,
//!   blocklist checks, and the `Referer` are decided again for every URL in the chain.

#![forbid(unsafe_code)]

pub mod blocker;
pub mod cache;
pub mod cookies;
pub mod cors;
pub mod date;
pub mod persist;
pub mod psl;
mod psl_data;
pub mod range;

use std::fmt;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard};

use feather_net::Redirects;
use feather_security::{
    MixedContentDecision, check_mixed_content, compute_referrer, upgrade_if_needed,
};

pub use blocker::{DomainBlocklist, MAX_BLOCKLIST_DOMAINS, MAX_BLOCKLIST_FILE_BYTES};
pub use cache::{
    CacheControl, CacheEntryId, CacheLookup, CachedMethod, CachedResponse, DEFAULT_MAX_CACHE_BYTES,
    DEFAULT_MAX_ENTRY_BYTES, HttpCache, RangeLookup, RevalidateOutcome,
};
pub use cookies::{
    CdpCookieParams, Cookie, CookieJar, CookieJarLimits, DEFAULT_MAX_COOKIE_BYTES,
    DEFAULT_MAX_COOKIES_PER_DOMAIN, DEFAULT_MAX_TOTAL_COOKIES, MAX_COOKIE_FILE_BYTES, SameSite,
    SameSiteContext,
};
pub use cors::{
    CorsError, CredentialsMode, DEFAULT_MAX_PREFLIGHT_ENTRIES, DEFAULT_PREFLIGHT_MAX_AGE,
    MAX_PREFLIGHT_AGE_CAP, Origin, PreflightCache, PreflightRequest, ValidatedPreflight,
};
pub use feather_net::CancelToken;
pub use feather_security::{MixedContentKind, ReferrerPolicy};
pub use feather_url::Url;
pub use persist::PersistError;
pub use psl::{PSL_COMMIT, PSL_VERSION};
pub use range::{
    ByteRangeSpec, ContentRange, MAX_RANGE_SPECS, parse_content_range, parse_range_header,
};

/// Most redirects one fetch follows (Fetch §4.4 step 6): the 21st is an error.
pub const MAX_REDIRECTS: usize = 20;

/// Fetch Standard request redirect mode: what happens on a 301, 302, 303,
/// 307 or 308 with a `Location`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum RedirectMode {
    /// Follow it (up to [`MAX_REDIRECTS`]), re-deciding everything per hop.
    #[default]
    Follow,
    /// Fail the fetch with [`RedirectError::Disallowed`].
    Error,
    /// Stop and return the redirect. In [`RequestMode::Navigate`] that is the
    /// 3xx itself, `Location` included, for the navigation to handle; in other
    /// modes an opaque-redirect response (status 0, no headers, no body,
    /// [`FetchResponse::opaque_redirect`] set).
    Manual,
}

/// Why a redirect ended the fetch with an error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RedirectError {
    /// The request's redirect mode is [`RedirectMode::Error`].
    Disallowed,
    /// More than [`MAX_REDIRECTS`] redirects.
    TooMany,
    /// The `Location` value does not parse against the current URL.
    InvalidLocation(String),
    /// The redirect leads somewhere other than `http:` or `https:`.
    UnsupportedScheme(String),
    /// A CORS request was sent to a URL with a user name or password.
    CredentialsInUrl,
    /// A no-cors request went cross-origin with a redirect mode other than
    /// [`RedirectMode::Follow`].
    NoCorsNeedsFollow,
}

impl fmt::Display for RedirectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disallowed => write!(f, "the request does not allow redirects"),
            Self::TooMany => write!(f, "more than {MAX_REDIRECTS} redirects"),
            Self::InvalidLocation(l) => write!(f, "invalid Location: {l:?}"),
            Self::UnsupportedScheme(s) => write!(f, "redirect to unsupported scheme {s:?}"),
            Self::CredentialsInUrl => write!(f, "CORS redirect to a URL with credentials"),
            Self::NoCorsNeedsFollow => {
                write!(f, "a cross-origin no-cors request must follow redirects")
            }
        }
    }
}

/// Fetch Standard request mode controlling Same-Origin Policy and CORS enforcement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum RequestMode {
    /// Top-level document navigation.
    #[default]
    Navigate,
    /// Cross-origin request without CORS (only safelisted methods/headers; opaque cross-origin response).
    NoCors,
    /// Cross-origin request with full CORS preflight and response header validation.
    Cors,
    /// Rejects any cross-origin request before hitting the network.
    SameOrigin,
}

/// Fetch Standard HTTP cache mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CacheMode {
    /// Standard RFC 9111 freshness and conditional revalidation.
    #[default]
    Default,
    /// Bypass cache lookup and do not store the response.
    NoStore,
    /// Bypass cache lookup, but store the fresh response if cacheable.
    Reload,
    /// Always revalidate cached entries with the origin before reuse.
    NoCache,
    /// Serve matching cached entries even when stale; hit the network only on cache miss.
    ForceCache,
}

/// High-level HTTP request executed by [`Fetcher`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchRequest {
    pub method: String,
    pub url: String,
    /// Initiator origin (e.g., the calling document's origin). `None` represents a
    /// browser-initiated top-level navigation with no cross-origin initiator.
    pub origin: Option<Origin>,
    pub mode: RequestMode,
    pub credentials: CredentialsMode,
    pub cache_mode: CacheMode,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    /// What to do with redirects (default [`RedirectMode::Follow`]).
    pub redirect: RedirectMode,
    /// The referrer: the URL of the document or worker making the request.
    /// When set, every hop gets a `Referer` computed from it under
    /// [`FetchRequest::referrer_policy`]. When it is `None`, a `Referer`
    /// header given by the caller (navigations only) is sent as given to the
    /// first URL and recomputed from its value for every later hop.
    pub referrer: Option<String>,
    /// The referrer policy (default `strict-origin-when-cross-origin`); a
    /// redirect's `Referrer-Policy` header replaces it for the next hops.
    pub referrer_policy: ReferrerPolicy,
    /// Mixed Content: what kind of resource this is. When the initiator
    /// origin is `https:`, every hop to a URL that is not potentially
    /// trustworthy is blocked, or upgraded to `https:` for images, audio and
    /// video. `None` means [`MixedContentKind::Fetch`] for the `Cors`,
    /// `NoCors` and `SameOrigin` modes and no check for `Navigate` (a top-level
    /// navigation is never mixed content).
    pub mixed_content: Option<MixedContentKind>,
}

impl FetchRequest {
    /// Creates a new request with the given HTTP method and URL string.
    pub fn new(method: impl Into<String>, url: impl Into<String>) -> Self {
        Self {
            method: method.into(),
            url: url.into(),
            origin: None,
            mode: RequestMode::Navigate,
            credentials: CredentialsMode::SameOrigin,
            cache_mode: CacheMode::Default,
            headers: Vec::new(),
            body: None,
            redirect: RedirectMode::Follow,
            referrer: None,
            referrer_policy: ReferrerPolicy::default(),
            mixed_content: None,
        }
    }

    pub fn get(url: impl Into<String>) -> Self {
        Self::new("GET", url)
    }

    pub fn head(url: impl Into<String>) -> Self {
        Self::new("HEAD", url)
    }

    pub fn post(url: impl Into<String>) -> Self {
        Self::new("POST", url)
    }

    pub fn put(url: impl Into<String>) -> Self {
        Self::new("PUT", url)
    }

    pub fn delete(url: impl Into<String>) -> Self {
        Self::new("DELETE", url)
    }

    pub fn patch(url: impl Into<String>) -> Self {
        Self::new("PATCH", url)
    }

    /// Sets the initiator [`Origin`].
    pub fn origin(mut self, origin: Origin) -> Self {
        self.origin = Some(origin);
        self
    }

    /// Sets the initiator origin from a parsed [`Url`].
    pub fn origin_url(mut self, url: &Url) -> Self {
        self.origin = Some(Origin::from_url(url));
        self
    }

    /// Sets the [`RequestMode`].
    pub fn mode(mut self, mode: RequestMode) -> Self {
        self.mode = mode;
        self
    }

    /// Sets the [`CredentialsMode`].
    pub fn credentials(mut self, credentials: CredentialsMode) -> Self {
        self.credentials = credentials;
        self
    }

    /// Sets the [`CacheMode`].
    pub fn cache_mode(mut self, cache_mode: CacheMode) -> Self {
        self.cache_mode = cache_mode;
        self
    }

    /// Appends a request header.
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// Sets the request body bytes.
    pub fn body(mut self, body: impl Into<Vec<u8>>) -> Self {
        self.body = Some(body.into());
        self
    }

    /// Sets the [`RedirectMode`].
    pub fn redirect(mut self, redirect: RedirectMode) -> Self {
        self.redirect = redirect;
        self
    }

    /// Sets the referrer URL (see [`FetchRequest::referrer`]).
    pub fn referrer(mut self, referrer: impl Into<String>) -> Self {
        self.referrer = Some(referrer.into());
        self
    }

    /// Sets the [`ReferrerPolicy`].
    pub fn referrer_policy(mut self, policy: ReferrerPolicy) -> Self {
        self.referrer_policy = policy;
        self
    }

    /// Sets the Mixed Content resource kind (see [`FetchRequest::mixed_content`]).
    pub fn mixed_content(mut self, kind: MixedContentKind) -> Self {
        self.mixed_content = Some(kind);
        self
    }
}

/// Completed HTTP response returned by [`Fetcher::fetch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchResponse {
    /// Final URL of the response (after any redirects).
    pub url: String,
    pub status: u16,
    /// The reason phrase (`OK`); for a cached response, the standard one
    /// for its status.
    pub status_text: String,
    /// Response headers visible to the caller (filtered for cross-origin CORS/NoCors responses).
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// `true` when served from [`HttpCache`] (either directly fresh or via `304 Not Modified`).
    pub from_cache: bool,
    /// `true` when a cached entry was refreshed via `304 Not Modified`.
    pub revalidated: bool,
    /// `true` for cross-origin [`RequestMode::NoCors`] opaque filtered responses.
    pub opaque: bool,
    /// `true` for a CORS filtered response (a CORS request that left the
    /// initiator's origin): only the safelisted and exposed headers remain.
    pub cors: bool,
    /// Every URL fetched, in order, without fragments: the request URL, then
    /// each redirect target. The last one is [`FetchResponse::url`].
    pub url_list: Vec<String>,
    /// `true` for the opaque-redirect response of [`RedirectMode::Manual`]
    /// outside navigations (status 0, no headers, no body).
    pub opaque_redirect: bool,
    /// The headers of the internal response behind an opaque one (which
    /// shows none), for the caller's own checks: `Cross-Origin-Resource-Policy`,
    /// `Content-Type` and `X-Content-Type-Options` for ORB and nosniff.
    /// Empty otherwise.
    pub internal_headers: Vec<(String, String)>,
}

/// Fetch Standard response filtering type (WHATWG Fetch §2.2.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResponseType {
    /// Same-origin or navigation response; all headers are visible.
    Basic,
    /// Cross-origin CORS-filtered response; only safelisted and
    /// `Access-Control-Expose-Headers` headers are visible.
    Cors,
    /// Cross-origin `no-cors` opaque response; headers are hidden from script
    /// (retained in internal headers for caller CORP/ORB/nosniff checks).
    Opaque,
    /// Opaque-redirect response from [`RedirectMode::Manual`] outside
    /// top-level navigations (status 0, no headers, empty body).
    OpaqueRedirect,
}

impl ResponseType {
    /// Fetch Standard response type string (`"basic"`, `"cors"`, `"opaque"`,
    /// or `"opaqueredirect"`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Basic => "basic",
            Self::Cors => "cors",
            Self::Opaque => "opaque",
            Self::OpaqueRedirect => "opaqueredirect",
        }
    }
}

impl FetchResponse {
    /// Fetch Standard response filtering type corresponding to `opaque_redirect`,
    /// `opaque`, and `cors`.
    pub fn cors_type(&self) -> ResponseType {
        if self.opaque_redirect {
            ResponseType::OpaqueRedirect
        } else if self.opaque {
            ResponseType::Opaque
        } else if self.cors {
            ResponseType::Cors
        } else {
            ResponseType::Basic
        }
    }

    /// A header of the response, or of the internal response behind an
    /// opaque one.
    pub fn internal_header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .chain(self.internal_headers.iter())
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// Whether at least one redirect was followed.
    pub fn redirected(&self) -> bool {
        self.url_list.len() > 1
    }

    /// Returns the first header matching `name` (ASCII case-insensitive).
    pub fn header(&self, name: &str) -> Option<&str> {
        find_header(&self.headers, name)
    }

    /// Decodes the body as UTF-8, replacing invalid sequences.
    pub fn text_lossy(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// Lowercased media type essence from `Content-Type` (e.g. `"text/html"`).
    pub fn media_type(&self) -> Option<String> {
        parse_media_type(self.header("content-type")?)
    }

    /// Lowercased `charset` parameter of `Content-Type` (e.g. `"utf-8"`).
    pub fn charset(&self) -> Option<String> {
        parse_charset(self.header("content-type")?)
    }
}

enum StreamBody {
    Live(Box<feather_net::StreamingResponse>),
    Buffered(io::Cursor<Vec<u8>>),
}

struct StreamCacheTee {
    shared: Arc<Shared>,
    method: String,
    url: Url,
    request_headers: Vec<(String, String)>,
    status: u16,
    raw_headers: Vec<(String, String)>,
    now: u64,
    max_body_bytes: usize,
    buf: Vec<u8>,
}

/// Incremental HTTP response returned by [`Fetcher::fetch_stream`] /
/// [`Fetcher::fetch_stream_at`].
///
/// Headers, cookies, redirects, blocklist, mixed content, cache lookup, and
/// CORS checks have already completed; body bytes arrive incrementally via
/// [`read_chunk`](Self::read_chunk) or [`std::io::Read`], or can be collected
/// into a complete [`FetchResponse`] via [`read_all`](Self::read_all).
///
/// Fresh [`HttpCache`] hits (and cache-synthesized `206`/`416` responses) are
/// served from an in-memory [`std::io::Cursor`] with zero network activity.
/// Dropping a live `StreamingFetchResponse` mid-stream cleanly closes its
/// underlying network handles.
pub struct StreamingFetchResponse {
    url: String,
    status: u16,
    status_text: String,
    headers: Vec<(String, String)>,
    internal_headers: Vec<(String, String)>,
    from_cache: bool,
    revalidated: bool,
    response_type: ResponseType,
    url_list: Vec<String>,
    body: StreamBody,
    cancel: Option<CancelToken>,
    cache_tee: Option<StreamCacheTee>,
    bytes_read: u64,
    eof: bool,
}

impl StreamingFetchResponse {
    /// HTTP status code (`200`, `206`, `404`, …; `0` for opaque redirects).
    pub fn status(&self) -> u16 {
        self.status
    }

    /// The reason phrase (`OK`); for cached responses, [`reason_phrase`].
    pub fn status_text(&self) -> &str {
        &self.status_text
    }

    /// Final URL of the response (after any redirects, without fragment).
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Every URL fetched, in order, without fragments. The last entry is [`url`](Self::url).
    pub fn url_list(&self) -> &[String] {
        &self.url_list
    }

    /// Whether at least one redirect was followed.
    pub fn redirected(&self) -> bool {
        self.url_list.len() > 1
    }

    /// Response headers visible to the caller (filtered for cross-origin CORS/NoCors responses).
    pub fn headers(&self) -> &[(String, String)] {
        &self.headers
    }

    /// Returns the first visible header matching `name` (ASCII case-insensitive).
    pub fn header(&self, name: &str) -> Option<&str> {
        find_header(&self.headers, name)
    }

    /// Headers of the internal response behind an opaque response (empty otherwise).
    pub fn internal_headers(&self) -> &[(String, String)] {
        &self.internal_headers
    }

    /// A visible header of the response, or of the internal response behind an opaque one.
    pub fn internal_header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .chain(self.internal_headers.iter())
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// `true` when served from [`HttpCache`] (fresh hit, synthesized `206`/`416`, or `304`).
    pub fn from_cache(&self) -> bool {
        self.from_cache
    }

    /// `true` when a cached entry was refreshed via `304 Not Modified`.
    pub fn revalidated(&self) -> bool {
        self.revalidated
    }

    /// Fetch Standard response filtering type (`Basic`, `Cors`, `Opaque`, or `OpaqueRedirect`).
    pub fn cors_type(&self) -> ResponseType {
        self.response_type
    }

    /// `true` for cross-origin [`RequestMode::NoCors`] opaque filtered responses.
    pub fn opaque(&self) -> bool {
        self.response_type == ResponseType::Opaque
    }

    /// `true` for a CORS-filtered response.
    pub fn cors(&self) -> bool {
        self.response_type == ResponseType::Cors
    }

    /// `true` for an opaque-redirect response from [`RedirectMode::Manual`].
    pub fn opaque_redirect(&self) -> bool {
        self.response_type == ResponseType::OpaqueRedirect
    }

    /// Lowercased media type essence from visible `Content-Type` (e.g. `"text/html"`).
    pub fn media_type(&self) -> Option<String> {
        parse_media_type(self.header("content-type")?)
    }

    /// Lowercased `charset` parameter from visible `Content-Type` (e.g. `"utf-8"`).
    pub fn charset(&self) -> Option<String> {
        parse_charset(self.header("content-type")?)
    }

    /// Parsed visible `Content-Length` header value, if present and valid.
    pub fn content_length(&self) -> Option<u64> {
        self.header("content-length")
            .and_then(parse_content_length)
    }

    /// Cumulative response body bytes read so far.
    pub fn bytes_read(&self) -> u64 {
        self.bytes_read
    }

    /// Reads the next available chunk of body bytes into `buf`.
    ///
    /// Returns `Ok(0)` at EOF (or when `buf.is_empty()`), `Err(FetchError::Canceled)`
    /// if aborted via [`CancelToken`], or `Err(FetchError::Network(_))` on transport/size error.
    pub fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize, FetchError> {
        if self.eof {
            return Ok(0);
        }
        if self.cancel.as_ref().is_some_and(CancelToken::is_canceled) {
            self.cache_tee = None;
            return Err(FetchError::Canceled);
        }
        match &mut self.body {
            StreamBody::Buffered(cursor) => {
                if buf.is_empty() {
                    return Ok(0);
                }
                let n = io::Read::read(cursor, buf).unwrap_or(0);
                if n == 0 {
                    self.eof = true;
                } else {
                    self.bytes_read = self.bytes_read.saturating_add(n as u64);
                }
                Ok(n)
            }
            StreamBody::Live(stream) => match stream.read_chunk(buf) {
                Err(err) => {
                    self.cache_tee = None;
                    Err(FetchError::from(err))
                }
                Ok(0) => {
                    if !buf.is_empty() {
                        self.eof = true;
                        if let Some(tee) = self.cache_tee.take() {
                            lock(&tee.shared.cache).store(
                                &tee.method,
                                &tee.url,
                                &tee.url,
                                &tee.request_headers,
                                tee.status,
                                &tee.raw_headers,
                                &tee.buf,
                                tee.now,
                                tee.now,
                            );
                        }
                    }
                    Ok(0)
                }
                Ok(n) => {
                    self.bytes_read = self.bytes_read.saturating_add(n as u64);
                    if let Some(tee) = &mut self.cache_tee {
                        let fits = tee
                            .buf
                            .len()
                            .checked_add(n)
                            .is_some_and(|total| total <= tee.max_body_bytes);
                        if fits && tee.buf.try_reserve(n).is_ok() {
                            tee.buf.extend_from_slice(&buf[..n]);
                        } else {
                            self.cache_tee = None;
                        }
                    }
                    Ok(n)
                }
            },
        }
    }

    /// Consumes this stream and collects all remaining body bytes into a [`FetchResponse`].
    pub fn read_all(self) -> Result<FetchResponse, FetchError> {
        let Self {
            url,
            status,
            status_text,
            headers,
            internal_headers,
            from_cache,
            revalidated,
            response_type,
            url_list,
            body,
            cancel,
            cache_tee,
            bytes_read,
            eof,
        } = self;

        let body_bytes = if eof {
            Vec::new()
        } else {
            if cancel.as_ref().is_some_and(CancelToken::is_canceled) {
                return Err(FetchError::Canceled);
            }
            match body {
                StreamBody::Buffered(cursor) => {
                    let pos = usize::try_from(cursor.position()).unwrap_or(usize::MAX);
                    let mut inner = cursor.into_inner();
                    if pos > 0 {
                        if pos >= inner.len() {
                            inner.clear();
                        } else {
                            inner.drain(..pos);
                        }
                    }
                    inner
                }
                StreamBody::Live(stream) => {
                    let net_resp = stream.read_all()?;
                    if let Some(mut tee) = cache_tee {
                        if bytes_read == 0 {
                            if net_resp.body.len() <= tee.max_body_bytes {
                                lock(&tee.shared.cache).store(
                                    &tee.method,
                                    &tee.url,
                                    &tee.url,
                                    &tee.request_headers,
                                    tee.status,
                                    &tee.raw_headers,
                                    &net_resp.body,
                                    tee.now,
                                    tee.now,
                                );
                            }
                        } else if tee
                            .buf
                            .len()
                            .checked_add(net_resp.body.len())
                            .is_some_and(|total| total <= tee.max_body_bytes)
                            && tee.buf.try_reserve(net_resp.body.len()).is_ok()
                        {
                            tee.buf.extend_from_slice(&net_resp.body);
                            lock(&tee.shared.cache).store(
                                &tee.method,
                                &tee.url,
                                &tee.url,
                                &tee.request_headers,
                                tee.status,
                                &tee.raw_headers,
                                &tee.buf,
                                tee.now,
                                tee.now,
                            );
                        }
                    }
                    net_resp.body
                }
            }
        };

        Ok(FetchResponse {
            url,
            status,
            status_text,
            headers,
            body: body_bytes,
            from_cache,
            revalidated,
            opaque: response_type == ResponseType::Opaque,
            cors: response_type == ResponseType::Cors,
            url_list,
            opaque_redirect: response_type == ResponseType::OpaqueRedirect,
            internal_headers,
        })
    }
}

impl io::Read for StreamingFetchResponse {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.read_chunk(buf).map_err(io_error_from_fetch_error)
    }
}

impl fmt::Debug for StreamingFetchResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamingFetchResponse")
            .field("url", &self.url)
            .field("status", &self.status)
            .field("status_text", &self.status_text)
            .field("from_cache", &self.from_cache)
            .field("revalidated", &self.revalidated)
            .field("cors_type", &self.response_type)
            .field("bytes_read", &self.bytes_read)
            .field("eof", &self.eof)
            .finish()
    }
}

fn io_error_from_fetch_error(err: FetchError) -> io::Error {
    // Never map cancellation to `ErrorKind::Interrupted`, because `Read::read_to_end`
    // and `io::copy` retry `Interrupted` in a loop.
    let kind = match &err {
        FetchError::Canceled => io::ErrorKind::ConnectionAborted,
        FetchError::Network(net_err) => match net_err {
            feather_net::Error::Canceled => io::ErrorKind::ConnectionAborted,
            feather_net::Error::InvalidUrl | feather_net::Error::InvalidRequest => {
                io::ErrorKind::InvalidInput
            }
            feather_net::Error::TooLarge => io::ErrorKind::FileTooLarge,
            feather_net::Error::Connect { .. } => io::ErrorKind::ConnectionRefused,
            feather_net::Error::Insecure { .. } => io::ErrorKind::PermissionDenied,
            feather_net::Error::Transfer { .. } => io::ErrorKind::BrokenPipe,
            feather_net::Error::System { .. } => io::ErrorKind::Other,
        },
        _ => io::ErrorKind::Other,
    };
    io::Error::new(kind, err)
}

/// Errors returned by [`Fetcher`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    /// URL could not be parsed by `feather-url`.
    InvalidUrl(feather_url::ParseError),
    /// URL scheme is not `http:` or `https:`.
    UnsupportedScheme(String),
    /// HTTP method is not a valid RFC 9110 token.
    InvalidMethod(String),
    /// HTTP method is forbidden by Fetch (`CONNECT`, `TRACE`, `TRACK`).
    ForbiddenMethod(String),
    /// A request header name or value is not valid HTTP.
    InvalidHeader(String),
    /// A request header is forbidden by Fetch (`Cookie`, `Host`, `Origin`, `Sec-*`, `Proxy-*`, etc.).
    ForbiddenHeader(String),
    /// Same-Origin Policy or CORS validation failed.
    Cors(CorsError),
    /// Underlying transport error from `feather-net`.
    Network(feather_net::Error),
    /// A redirect could not or may not be followed.
    Redirect(RedirectError),
    /// Mixed Content blocked a hop: an `https:` initiator asked for this
    /// URL, which is not potentially trustworthy.
    MixedContent(String),
    /// Ad/tracker [`DomainBlocklist`] blocked this URL before hitting the network.
    BlockedByTracker(String),
    /// The request or response stream was canceled via a [`CancelToken`].
    Canceled,
}

impl fmt::Display for FetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl(err) => write!(f, "invalid URL: {err}"),
            Self::UnsupportedScheme(s) => write!(f, "unsupported URL scheme: {s:?}"),
            Self::InvalidMethod(m) => write!(f, "invalid HTTP method: {m:?}"),
            Self::ForbiddenMethod(m) => write!(f, "forbidden HTTP method: {m:?}"),
            Self::InvalidHeader(h) => write!(f, "invalid HTTP header: {h:?}"),
            Self::ForbiddenHeader(h) => write!(f, "forbidden request header: {h:?}"),
            Self::Cors(err) => write!(f, "CORS error: {err}"),
            Self::Network(err) => write!(f, "network error: {err}"),
            Self::Redirect(err) => write!(f, "redirect error: {err}"),
            Self::MixedContent(url) => write!(f, "blocked mixed content: {url}"),
            Self::BlockedByTracker(url) => write!(f, "blocked by tracker blocklist: {url}"),
            Self::Canceled => write!(f, "fetch was canceled"),
        }
    }
}

impl std::error::Error for FetchError {}

impl From<feather_url::ParseError> for FetchError {
    fn from(err: feather_url::ParseError) -> Self {
        Self::InvalidUrl(err)
    }
}

impl From<CorsError> for FetchError {
    fn from(err: CorsError) -> Self {
        Self::Cors(err)
    }
}

impl From<feather_net::Error> for FetchError {
    fn from(err: feather_net::Error) -> Self {
        match err {
            feather_net::Error::Canceled => Self::Canceled,
            other => Self::Network(other),
        }
    }
}

/// Sends one HTTP request and returns its response, never following a
/// redirect (the [`Fetcher`] follows them itself, hop by hop).
///
/// [`feather_net::Client`] is the transport of a browser; a test harness
/// may give the fetcher another one (an in-process server), so that the
/// same redirect, CORS, cookie and cache code is what it measures.
pub trait Transport: Send + Sync {
    fn send(&self, request: &feather_net::Request<'_>) -> Result<feather_net::Response, feather_net::Error>;

    /// Sends one HTTP request without following redirects, honoring `cancel`
    /// when the underlying transport supports in-flight cancellation.
    fn send_cancellable(
        &self,
        request: &feather_net::Request<'_>,
        cancel: &CancelToken,
    ) -> Result<feather_net::Response, feather_net::Error> {
        if cancel.is_canceled() {
            return Err(feather_net::Error::Canceled);
        }
        self.send(request)
    }
}

impl Transport for feather_net::Client {
    fn send(&self, request: &feather_net::Request<'_>) -> Result<feather_net::Response, feather_net::Error> {
        self.send_with_redirects(request, Redirects::Manual)
    }

    fn send_cancellable(
        &self,
        request: &feather_net::Request<'_>,
        cancel: &CancelToken,
    ) -> Result<feather_net::Response, feather_net::Error> {
        self.send_cancellable(request, Redirects::Manual, cancel)
    }
}

/// Locks a mutex, taking the data of a poisoned one as it is (a thread
/// that panicked while holding it left the jar or cache consistent at
/// every step that could panic).
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

struct Shared {
    client: Option<Arc<feather_net::Client>>,
    transport: Option<Arc<dyn Transport>>,
    cookies: Mutex<CookieJar>,
    cache: Mutex<HttpCache>,
    preflight_cache: Mutex<PreflightCache>,
    blocklist: Mutex<Option<Arc<DomainBlocklist>>>,
}

/// High-level browser fetch orchestrator combining [`feather_net::Client`],
/// [`CookieJar`], [`HttpCache`], and CORS preflight/response enforcement.
///
/// A `Fetcher` is a handle: clones share one cookie jar, HTTP cache,
/// preflight cache and connection pool, and may fetch from several threads
/// at once (`Send + Sync`). The jar and the caches are locked only while
/// they are read or updated, never while a request is on the network.
#[derive(Clone)]
pub struct Fetcher {
    shared: Arc<Shared>,
}

impl fmt::Debug for Fetcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Fetcher").finish_non_exhaustive()
    }
}

impl Fetcher {
    /// Creates a new [`Fetcher`] with a fresh WinHTTP client, cookie jar, HTTP cache,
    /// and CORS preflight cache using default Feather memory limits.
    pub fn new(user_agent: &str) -> Result<Self, FetchError> {
        let client = feather_net::Client::new(user_agent)?;
        Ok(Self::from_client(client))
    }

    /// Creates a [`Fetcher`] wrapping an existing [`feather_net::Client`].
    pub fn from_client(client: feather_net::Client) -> Self {
        Self {
            shared: Arc::new(Shared {
                client: Some(Arc::new(client)),
                transport: None,
                cookies: Mutex::new(CookieJar::new()),
                cache: Mutex::new(HttpCache::new()),
                preflight_cache: Mutex::new(PreflightCache::new()),
                blocklist: Mutex::new(None),
            }),
        }
    }

    /// Creates a [`Fetcher`] backed exclusively by a custom [`Transport`]
    /// without initializing a native WinHTTP client session.
    ///
    /// Suitable for zero-capability sandboxed workers (such as Windows
    /// AppContainer content processes) that proxy HTTP requests over IPC to a
    /// broker process and cannot invoke `WinHttpOpen`.
    pub fn from_transport(transport: Arc<dyn Transport>) -> Self {
        Self {
            shared: Arc::new(Shared {
                client: None,
                transport: Some(transport),
                cookies: Mutex::new(CookieJar::new()),
                cache: Mutex::new(HttpCache::new()),
                preflight_cache: Mutex::new(PreflightCache::new()),
                blocklist: Mutex::new(None),
            }),
        }
    }

    /// The shared state, made this handle's own first if other handles
    /// share it (builder methods are meant for a fetcher not yet cloned).
    fn shared_mut(&mut self) -> Option<&mut Shared> {
        if Arc::get_mut(&mut self.shared).is_none() {
            let s = &self.shared;
            let copy = Shared {
                client: s.client.as_ref().map(Arc::clone),
                transport: s.transport.clone(),
                cookies: Mutex::new(lock(&s.cookies).clone()),
                cache: Mutex::new(lock(&s.cache).clone()),
                preflight_cache: Mutex::new(lock(&s.preflight_cache).clone()),
                blocklist: Mutex::new(lock(&s.blocklist).clone()),
            };
            self.shared = Arc::new(copy);
        }
        Arc::get_mut(&mut self.shared)
    }

    /// Configures a maximum response body byte limit on the underlying [`feather_net::Client`].
    pub fn with_max_body(mut self, bytes: usize) -> Self {
        if let Some(shared) = self.shared_mut()
            && let Some(client) = shared.client.as_mut().and_then(Arc::get_mut)
        {
            client.set_max_body(bytes);
        }
        self
    }

    /// Sends every request through `transport` instead of the WinHTTP
    /// client (a test harness's in-process server).
    pub fn with_transport(mut self, transport: Arc<dyn Transport>) -> Self {
        if let Some(shared) = self.shared_mut() {
            shared.transport = Some(transport);
        }
        self
    }

    /// Replaces the [`HttpCache`] (e.g., to customize memory limits).
    pub fn with_cache(mut self, cache: HttpCache) -> Self {
        if let Some(shared) = self.shared_mut() {
            shared.cache = Mutex::new(cache);
        }
        self
    }

    /// Replaces the [`CookieJar`] (e.g., to customize cookie limits).
    pub fn with_cookies(mut self, cookies: CookieJar) -> Self {
        if let Some(shared) = self.shared_mut() {
            shared.cookies = Mutex::new(cookies);
        }
        self
    }

    /// Replaces the [`PreflightCache`].
    pub fn with_preflight_cache(mut self, preflight_cache: PreflightCache) -> Self {
        if let Some(shared) = self.shared_mut() {
            shared.preflight_cache = Mutex::new(preflight_cache);
        }
        self
    }

    /// Attaches a shared ad/tracker [`DomainBlocklist`] to this [`Fetcher`].
    ///
    /// By default no blocklist is attached (`None`). When attached and enabled,
    /// matching subresource requests (and top-level navigations when
    /// [`DomainBlocklist::blocks_top_level`] is `true`) fail immediately with
    /// [`FetchError::BlockedByTracker`] without touching the network.
    pub fn with_blocklist(mut self, blocklist: Arc<DomainBlocklist>) -> Self {
        if let Some(shared) = self.shared_mut() {
            shared.blocklist = Mutex::new(Some(blocklist));
        }
        self
    }

    /// Installs, replaces, or clears the shared [`DomainBlocklist`] on a live
    /// [`Fetcher`] (affecting all clones sharing the same underlying state).
    pub fn set_blocklist(&self, blocklist: Option<Arc<DomainBlocklist>>) {
        *lock(&self.shared.blocklist) = blocklist;
    }

    /// Returns the currently attached [`DomainBlocklist`], if any.
    pub fn blocklist(&self) -> Option<Arc<DomainBlocklist>> {
        lock(&self.shared.blocklist).clone()
    }

    /// Returns the underlying [`feather_net::Client`], or `None` when this
    /// fetcher was constructed via [`Fetcher::from_transport`].
    pub fn client(&self) -> Option<&feather_net::Client> {
        self.shared.client.as_deref()
    }

    /// Where requests go: the custom transport if set, otherwise the WinHTTP client.
    fn transport(&self) -> Option<&dyn Transport> {
        match &self.shared.transport {
            Some(t) => Some(t.as_ref()),
            None => self.shared.client.as_deref().map(|c| c as &dyn Transport),
        }
    }

    /// The cookie jar, locked while the guard lives.
    pub fn cookies(&self) -> MutexGuard<'_, CookieJar> {
        lock(&self.shared.cookies)
    }

    pub fn cookies_mut(&mut self) -> MutexGuard<'_, CookieJar> {
        lock(&self.shared.cookies)
    }

    /// The HTTP cache, locked while the guard lives.
    pub fn cache(&self) -> MutexGuard<'_, HttpCache> {
        lock(&self.shared.cache)
    }

    pub fn cache_mut(&mut self) -> MutexGuard<'_, HttpCache> {
        lock(&self.shared.cache)
    }

    pub fn preflight_cache(&self) -> MutexGuard<'_, PreflightCache> {
        lock(&self.shared.preflight_cache)
    }

    pub fn preflight_cache_mut(&mut self) -> MutexGuard<'_, PreflightCache> {
        lock(&self.shared.preflight_cache)
    }

    /// `document.cookie` for a document at `url` (no `HttpOnly` cookies).
    pub fn document_cookie(&self, url: &Url, now: u64) -> String {
        lock(&self.shared.cookies).document_cookie(url, now)
    }

    /// Sets a cookie from script (`document.cookie = ...`); `HttpOnly`
    /// cookies can be neither made nor replaced this way. Returns whether
    /// the jar took it.
    pub fn set_document_cookie(&self, url: &Url, value: &str, now: u64) -> bool {
        lock(&self.shared.cookies).set_document_cookie(url, value, now)
    }

    /// Reclaims memory across the HTTP cache, cookie jar, and preflight cache.
    pub fn trim_memory(&mut self, cache_target_bytes: usize, now: u64) {
        {
            let mut cache = lock(&self.shared.cache);
            cache.trim_to(cache_target_bytes);
            cache.shrink_to_fit();
        }
        {
            let mut cookies = lock(&self.shared.cookies);
            cookies.purge_expired(now);
            cookies.shrink_to_fit();
        }
        let mut preflight = lock(&self.shared.preflight_cache);
        preflight.purge_expired(now);
        preflight.shrink_to_fit();
    }

    /// Executes `req` using the current system Unix timestamp.
    pub fn fetch(&self, req: &FetchRequest) -> Result<FetchResponse, FetchError> {
        let now = date::current_unix_seconds();
        self.fetch_at(req, now)
    }

    /// Executes `req` using an explicit Unix timestamp `now` (seconds since epoch).
    ///
    /// Useful for deterministic freshness, cookie expiration, and preflight TTL testing.
    ///
    /// Redirects are followed here, hop by hop, as the Fetch standard's main
    /// fetch and HTTP-redirect fetch (§4.4) say; `feather-net` never follows
    /// them itself. For every URL in the chain the fetcher decides again:
    /// mixed content, same-origin / CORS (response tainting, the tainted
    /// origin, the CORS check on the redirect response itself, preflight),
    /// credentials, the `SameSite` context (cross-site if any URL so far was),
    /// the `Cookie` header from the jar for that URL, the `Referer` under the
    /// current referrer policy, and the cache. `Set-Cookie` on every hop,
    /// redirects included, is stored against that hop's URL.
    pub fn fetch_at(&self, req: &FetchRequest, now: u64) -> Result<FetchResponse, FetchError> {
        self.fetch_inner(req, now, None)
    }

    /// Executes `req` with cancellation support via `cancel`, using the current
    /// system Unix timestamp.
    ///
    /// Checks `cancel.is_canceled()` before every hop, CORS preflight, and
    /// network call, and passes `cancel` into [`feather_net::Client::send_cancellable`]
    /// so stalled requests abort promptly with [`FetchError::Canceled`].
    pub fn fetch_cancellable(
        &self,
        req: &FetchRequest,
        cancel: &CancelToken,
    ) -> Result<FetchResponse, FetchError> {
        let now = date::current_unix_seconds();
        self.fetch_cancellable_at(req, now, cancel)
    }

    /// Executes `req` with cancellation support via `cancel` and an explicit
    /// Unix timestamp `now` (seconds since epoch).
    pub fn fetch_cancellable_at(
        &self,
        req: &FetchRequest,
        now: u64,
        cancel: &CancelToken,
    ) -> Result<FetchResponse, FetchError> {
        self.fetch_inner(req, now, Some(cancel))
    }

    /// Executes `req` incrementally, returning a [`StreamingFetchResponse`] as
    /// soon as final response headers arrive (or immediately from [`HttpCache`]
    /// on a fresh hit or cache-synthesized `206`/`416`).
    ///
    /// Runs the exact same security, [`DomainBlocklist`], mixed content, cookie
    /// attachment/`Set-Cookie`, CORS preflight/response validation, and manual
    /// hop-by-hop redirect loop as [`Fetcher::fetch`].
    pub fn fetch_stream(
        &self,
        req: &FetchRequest,
        cancel: Option<&CancelToken>,
    ) -> Result<StreamingFetchResponse, FetchError> {
        let now = date::current_unix_seconds();
        self.fetch_stream_at(req, now, cancel)
    }

    /// Executes `req` incrementally using an explicit Unix timestamp `now`
    /// (seconds since epoch).
    pub fn fetch_stream_at(
        &self,
        req: &FetchRequest,
        now: u64,
        cancel: Option<&CancelToken>,
    ) -> Result<StreamingFetchResponse, FetchError> {
        check_canceled(cancel)?;
        let (mut url, mut flow) = init_request(req)?;
        let mut redirect_count = 0usize;

        loop {
            check_canceled(cancel)?;
            self.check_blocklist(req, &url)?;

            // Main fetch: mixed content may block or upgrade this URL.
            url = apply_mixed_content(req, url)?;
            flow.url_list.push(url.href_without_fragment().to_owned());

            let hop = self.fetch_hop_stream(req, &mut flow, &url, now, cancel)?;
            if !is_redirect_status(hop.status) {
                return Ok(finish_stream(req, flow, &url, hop, cancel));
            }

            // HTTP fetch: the request's redirect mode decides before `Location` is inspected.
            match req.redirect {
                RedirectMode::Error => return Err(FetchError::Redirect(RedirectError::Disallowed)),
                RedirectMode::Manual => {
                    return Ok(manual_redirect_stream(req, flow, &url, hop, cancel));
                }
                RedirectMode::Follow => {}
            }

            let Some(location_url) = advance_redirect(
                req,
                &mut flow,
                &url,
                hop.status,
                &hop.headers,
                &mut redirect_count,
            )?
            else {
                return Ok(finish_stream(req, flow, &url, hop, cancel));
            };

            // Drop the redirect response stream cleanly before opening the next hop.
            drop(hop);
            url = location_url;
        }
    }

    fn fetch_inner(
        &self,
        req: &FetchRequest,
        now: u64,
        cancel: Option<&CancelToken>,
    ) -> Result<FetchResponse, FetchError> {
        check_canceled(cancel)?;
        let (mut url, mut flow) = init_request(req)?;
        let mut redirect_count = 0usize;

        loop {
            check_canceled(cancel)?;
            self.check_blocklist(req, &url)?;

            // Main fetch: mixed content may block or upgrade this URL.
            url = apply_mixed_content(req, url)?;
            flow.url_list.push(url.href_without_fragment().to_owned());

            let hop = self.fetch_hop(req, &mut flow, &url, now, cancel)?;
            if !is_redirect_status(hop.status) {
                return Ok(finish(req, flow, &url, hop));
            }

            // HTTP fetch: the request's redirect mode decides before the
            // `Location` is even looked at.
            match req.redirect {
                RedirectMode::Error => return Err(FetchError::Redirect(RedirectError::Disallowed)),
                RedirectMode::Manual => return Ok(manual_redirect(req, flow, &url, hop)),
                RedirectMode::Follow => {}
            }

            let Some(location_url) = advance_redirect(
                req,
                &mut flow,
                &url,
                hop.status,
                &hop.headers,
                &mut redirect_count,
            )?
            else {
                return Ok(finish(req, flow, &url, hop));
            };

            url = location_url;
        }
    }

    fn check_blocklist(&self, req: &FetchRequest, url: &Url) -> Result<(), FetchError> {
        if let Some(blocklist) = lock(&self.shared.blocklist).clone() {
            let should_check = req.mode != RequestMode::Navigate || blocklist.blocks_top_level();
            if should_check && blocklist.check_and_count_host(url.hostname()) {
                return Err(FetchError::BlockedByTracker(
                    url.href_without_fragment().to_owned(),
                ));
            }
        }
        Ok(())
    }

    fn send_one(
        &self,
        request: &feather_net::Request<'_>,
        cancel: Option<&CancelToken>,
    ) -> Result<feather_net::Response, FetchError> {
        check_canceled(cancel)?;
        let transport = self
            .transport()
            .ok_or(feather_net::Error::System { code: 0 })?;
        let resp = match cancel {
            Some(token) => transport.send_cancellable(request, token)?,
            None => transport.send(request)?,
        };
        check_canceled(cancel)?;
        Ok(resp)
    }

    /// Runs the per-hop policy checks, cache lookup, CORS preflight, and wire
    /// header construction shared by buffered and streaming fetches.
    fn prepare_hop(
        &self,
        req: &FetchRequest,
        flow: &mut Flow<'_>,
        url: &Url,
        now: u64,
        cancel: Option<&CancelToken>,
    ) -> Result<PreparedHop, FetchError> {
        check_canceled(cancel)?;

        // Same-origin and site status of this URL with the initiator.
        let target_origin = Origin::from_url(url);
        let same_origin = req
            .origin
            .as_ref()
            .is_none_or(|origin| cors::is_same_origin(origin, &target_origin));
        if !same_origin {
            flow.cross_origin_seen = true;
        }
        if let Some(origin) = &req.origin
            && !cookies::is_same_site(origin, url)
        {
            flow.cross_site_seen = true;
        }

        // Main fetch step 12: response tainting. Once it leaves "basic" it
        // never comes back, even if a later hop is same-origin again.
        if !same_origin {
            match req.mode {
                RequestMode::SameOrigin => {
                    return Err(FetchError::Cors(CorsError::CrossOriginNotAllowed));
                }
                RequestMode::NoCors if flow.tainting == Tainting::Basic => {
                    if req.redirect != RedirectMode::Follow {
                        return Err(FetchError::Redirect(RedirectError::NoCorsNeedsFollow));
                    }
                    flow.tainting = Tainting::Opaque;
                }
                RequestMode::Cors if flow.tainting == Tainting::Basic => {
                    flow.tainting = Tainting::Cors;
                }
                _ => {}
            }
        }

        let send_credentials = match req.credentials {
            CredentialsMode::Omit => false,
            CredentialsMode::SameOrigin => !flow.cross_origin_seen,
            CredentialsMode::Include => true,
        };

        // RFC 6265bis: a request is same-site only if every URL so far is.
        let same_site_context = if req.origin.is_none() || !flow.cross_site_seen {
            SameSiteContext::SameSite
        } else if req.mode == RequestMode::Navigate && cache::is_safe_method(&flow.method) {
            SameSiteContext::CrossSiteTopLevelNav
        } else {
            SameSiteContext::CrossSiteSubresource
        };

        // The initiator origin as this hop sends and checks it.
        let effective_origin = req.origin.as_ref().map(|origin| {
            if flow.tainted_origin {
                Origin::Opaque
            } else {
                origin.clone()
            }
        });
        let cors_tainted = flow.tainting == Tainting::Cors;

        // Fetch §3.1 "append a request `Origin` header".
        let origin_header = effective_origin.as_ref().and_then(|origin| {
            if cors_tainted {
                return Some(origin.serialize());
            }
            if matches!(flow.method.as_str(), "GET" | "HEAD") {
                return None;
            }
            let null = match flow.referrer_policy {
                ReferrerPolicy::NoReferrer => true,
                ReferrerPolicy::NoReferrerWhenDowngrade
                | ReferrerPolicy::StrictOrigin
                | ReferrerPolicy::StrictOriginWhenCrossOrigin => {
                    matches!(origin, Origin::Tuple { scheme, .. } if scheme == "https")
                        && url.scheme() != "https"
                }
                ReferrerPolicy::SameOrigin => !same_origin,
                _ => false,
            };
            Some(if null {
                "null".to_owned()
            } else {
                origin.serialize()
            })
        });

        // The `Referer` for this URL under the current referrer policy.
        let referer = match (&req.referrer, &flow.caller_referer) {
            (Some(referrer), _) => Url::parse(referrer, None)
                .ok()
                .and_then(|referrer| compute_referrer(flow.referrer_policy, &referrer, url)),
            (None, Some(given)) if flow.url_list.len() <= 1 => Some(given.clone()),
            (None, Some(given)) => Url::parse(given, None)
                .ok()
                .and_then(|referrer| compute_referrer(flow.referrer_policy, &referrer, url)),
            (None, None) => None,
        };

        // Headers that select a cached variant (`Vary`) and go on the wire.
        let mut request_headers = flow.headers.clone();
        if let Some(referer) = referer {
            request_headers.push(("Referer".to_owned(), referer));
        }
        if let Some(origin) = origin_header {
            request_headers.push(("Origin".to_owned(), origin));
        }
        let caller_had_conditional = request_headers.iter().any(|(name, _)| {
            name.eq_ignore_ascii_case("if-none-match") || name.eq_ignore_ascii_case("if-modified-since")
        });
        let caller_had_cookie = flow
            .headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("cookie"));
        let method = flow.method.clone();
        let cors_ok = |headers: &[(String, String)]| -> bool {
            !cors_tainted
                || effective_origin.as_ref().is_some_and(|origin| {
                    cors::validate_cors_response(origin, req.credentials, headers).is_ok()
                })
        };

        // HTTP cache lookup (GET / HEAD only; GET with `Range` synthesizes 206/416 from cached 200).
        let mut revalidation: Option<(CacheEntryId, Option<String>, Option<String>)> = None;
        let req_range = if method == "GET" {
            classify_request_range(&request_headers)
        } else {
            RequestRange::None
        };
        if matches!(method.as_str(), "GET" | "HEAD")
            && !matches!(req.cache_mode, CacheMode::NoStore | CacheMode::Reload)
        {
            match req_range {
                RequestRange::Single(range_header) => {
                    let synthesized = match req.cache_mode {
                        CacheMode::ForceCache => lock(&self.shared.cache)
                            .lookup_range_force_cache(url, &request_headers, range_header),
                        CacheMode::Default => lock(&self.shared.cache)
                            .lookup_range(url, &request_headers, range_header, now),
                        CacheMode::NoCache | CacheMode::NoStore | CacheMode::Reload => {
                            RangeLookup::Miss
                        }
                    };
                    match synthesized {
                        RangeLookup::Partial { headers, body, .. } if cors_ok(&headers) => {
                            return Ok(PreparedHop::Cached(Hop {
                                status: 206,
                                status_text: reason_phrase(206).to_owned(),
                                headers,
                                body,
                                from_cache: true,
                                revalidated: false,
                            }));
                        }
                        RangeLookup::Unsatisfiable { headers, .. } if cors_ok(&headers) => {
                            return Ok(PreparedHop::Cached(Hop {
                                status: 416,
                                status_text: reason_phrase(416).to_owned(),
                                headers,
                                body: Vec::new(),
                                from_cache: true,
                                revalidated: false,
                            }));
                        }
                        RangeLookup::Partial { .. }
                        | RangeLookup::Unsatisfiable { .. }
                        | RangeLookup::Miss => {}
                    }
                }
                RequestRange::ForwardToOrigin => {}
                RequestRange::None => {
                    if req.cache_mode == CacheMode::ForceCache {
                        if let Some((_, entry)) = lock(&self.shared.cache)
                            .lookup_force_cache(&method, url, &request_headers)
                            && cors_ok(&entry.headers)
                        {
                            return Ok(PreparedHop::Cached(Hop::cached(entry, &method, false)));
                        }
                    } else {
                        match lock(&self.shared.cache).lookup(&method, url, &request_headers, now) {
                            CacheLookup::Fresh { id, entry } => {
                                if req.cache_mode == CacheMode::NoCache {
                                    if entry.has_validator() {
                                        revalidation = Some((
                                            id,
                                            entry.etag.clone(),
                                            entry.last_modified.clone(),
                                        ));
                                    }
                                } else if cors_ok(&entry.headers) {
                                    return Ok(PreparedHop::Cached(Hop::cached(
                                        entry, &method, false,
                                    )));
                                }
                            }
                            CacheLookup::Revalidate {
                                id,
                                if_none_match,
                                if_modified_since,
                                ..
                            } => {
                                revalidation = Some((
                                    id,
                                    if_none_match.map(str::to_owned),
                                    if_modified_since.map(str::to_owned),
                                ));
                            }
                            CacheLookup::Miss => {}
                        }
                    }
                }
            }
        }

        check_canceled(cancel)?;

        // CORS preflight for this URL (non-simple cross-origin requests).
        if cors_tainted
            && let Some(req_origin) = &effective_origin
            && cors::needs_preflight(&method, &flow.headers)
        {
            let unsafe_headers = cors::cors_unsafe_request_header_names(&flow.headers);
            if !lock(&self.shared.preflight_cache).is_allowed(
                req_origin,
                url,
                req.credentials,
                &method,
                &unsafe_headers,
                now,
            ) {
                check_canceled(cancel)?;
                let pre = cors::build_preflight_request(req_origin, url, &method, &flow.headers);
                let mut net_pre = feather_net::Request::new(&pre.method, &pre.url);
                for (k, v) in &pre.headers {
                    net_pre = net_pre.header(k.as_str(), v.as_str());
                }
                // A redirected preflight is not an ok status: it fails.
                let pre_resp = self.send_one(&net_pre, cancel)?;
                let validated = cors::validate_preflight_response(
                    req_origin,
                    req.credentials,
                    &pre.requested_method,
                    &pre.requested_headers,
                    pre_resp.status,
                    &pre_resp.headers,
                )?;
                lock(&self.shared.preflight_cache)
                    .store(req_origin, url, req.credentials, &validated, now);
            }
        }

        check_canceled(cancel)?;

        // Wire headers: cache validators and the jar's cookies for this URL.
        let mut wire_headers = request_headers.clone();
        if !caller_had_conditional
            && let Some((_, ref etag, ref last_modified)) = revalidation
        {
            if let Some(tag) = etag {
                wire_headers.push(("If-None-Match".to_owned(), tag.clone()));
            }
            if let Some(lm) = last_modified {
                wire_headers.push(("If-Modified-Since".to_owned(), lm.clone()));
            }
        }
        if send_credentials
            && !caller_had_cookie
            && let Some(cookie_val) =
                lock(&self.shared.cookies).cookie_header(url, same_site_context, now)
        {
            wire_headers.push(("Cookie".to_owned(), cookie_val));
        }

        Ok(PreparedHop::Network(Box::new(NetworkHopPlan {
            method,
            request_headers,
            wire_headers,
            caller_had_conditional,
            revalidation,
            send_credentials,
            cors_tainted,
            effective_origin,
        })))
    }

    fn handle_304_revalidation(
        &self,
        req: &FetchRequest,
        plan: &NetworkHopPlan,
        url: &Url,
        resp_headers: &[(String, String)],
        now: u64,
    ) -> Result<Option<Hop>, FetchError> {
        if plan.caller_had_conditional {
            return Ok(None);
        }
        let Some((entry_id, _, _)) = plan.revalidation else {
            return Ok(None);
        };
        let refreshed = match lock(&self.shared.cache)
            .revalidate_304(entry_id, resp_headers, now, now)
        {
            RevalidateOutcome::Refreshed(entry) => Some(Hop::cached(entry, &plan.method, true)),
            RevalidateOutcome::Evicted(entry) => Some(Hop {
                status: entry.status,
                status_text: reason_phrase(entry.status).to_owned(),
                body: if plan.method == "HEAD" {
                    Vec::new()
                } else {
                    entry.body
                },
                headers: entry.headers,
                from_cache: true,
                revalidated: true,
            }),
            RevalidateOutcome::Missing => None,
        };
        if let Some(refreshed) = refreshed {
            if plan.cors_tainted
                && let Some(req_origin) = &plan.effective_origin
            {
                cors::validate_cors_response(req_origin, req.credentials, &refreshed.headers)?;
            }
            if plan.send_credentials {
                ingest_set_cookies(&mut lock(&self.shared.cookies), url, resp_headers, now);
            }
            return Ok(Some(refreshed));
        }
        Ok(None)
    }

    fn invalidate_cache_on_unsafe(&self, url: &Url, status: u16, headers: &[(String, String)]) {
        if (200..400).contains(&status) {
            lock(&self.shared.cache).invalidate(url);
            // RFC 9111 §4.4: also invalidate same-origin Location / Content-Location.
            for header_name in ["location", "content-location"] {
                if let Some(raw_loc) = find_header(headers, header_name)
                    && let Ok(loc_url) = url.join(raw_loc)
                    && cors::is_same_origin_url(url, &loc_url)
                {
                    lock(&self.shared.cache).invalidate(&loc_url);
                }
            }
        }
    }

    /// One URL of a buffered fetch: the checks of main fetch, the cache, the CORS
    /// preflight, one network request with redirects off, the CORS check,
    /// cookies, and cache upkeep. Returns the response for this URL alone.
    fn fetch_hop(
        &self,
        req: &FetchRequest,
        flow: &mut Flow<'_>,
        url: &Url,
        now: u64,
        cancel: Option<&CancelToken>,
    ) -> Result<Hop, FetchError> {
        let plan = match self.prepare_hop(req, flow, url, now, cancel)? {
            PreparedHop::Cached(hop) => return Ok(hop),
            PreparedHop::Network(plan) => plan,
        };

        // One request through `feather-net`, which must not follow redirects.
        let mut net_req = feather_net::Request::new(&plan.method, url.href_without_fragment());
        for (k, v) in &plan.wire_headers {
            net_req = net_req.header(k.as_str(), v.as_str());
        }
        if let Some(body) = flow.body {
            net_req = net_req.body(body);
        }
        let net_resp = self.send_one(&net_req, cancel)?;

        // `304 Not Modified` conditional cache revalidation.
        if net_resp.status == 304
            && let Some(refreshed) =
                self.handle_304_revalidation(req, &plan, url, &net_resp.headers, now)?
        {
            return Ok(refreshed);
        }

        // The CORS check applies to every response, redirects included.
        if plan.cors_tainted
            && let Some(req_origin) = &plan.effective_origin
        {
            cors::validate_cors_response(req_origin, req.credentials, &net_resp.headers)?;
        }

        // `Set-Cookie` on this hop belongs to this hop's URL.
        if plan.send_credentials {
            ingest_set_cookies(&mut lock(&self.shared.cookies), url, &net_resp.headers, now);
        }

        // Cache invalidation (unsafe methods) or cache store (GET/HEAD).
        if !cache::is_safe_method(&plan.method) {
            self.invalidate_cache_on_unsafe(url, net_resp.status, &net_resp.headers);
        } else if req.cache_mode != CacheMode::NoStore
            && matches!(plan.method.as_str(), "GET" | "HEAD")
        {
            lock(&self.shared.cache).store(
                &plan.method,
                url,
                url,
                &plan.request_headers,
                net_resp.status,
                &net_resp.headers,
                &net_resp.body,
                now,
                now,
            );
        }

        Ok(Hop {
            status: net_resp.status,
            status_text: net_resp.status_text,
            headers: net_resp.headers,
            body: net_resp.body,
            from_cache: false,
            revalidated: false,
        })
    }

    /// One URL of a streaming fetch: identical security, cache, preflight, CORS,
    /// and cookie checks as [`fetch_hop`](Self::fetch_hop), returning an
    /// incremental [`StreamHop`] backed either by an in-memory buffer (cache hit
    /// or custom [`Transport`]) or a live [`feather_net::StreamingResponse`].
    fn fetch_hop_stream(
        &self,
        req: &FetchRequest,
        flow: &mut Flow<'_>,
        url: &Url,
        now: u64,
        cancel: Option<&CancelToken>,
    ) -> Result<StreamHop, FetchError> {
        let plan = match self.prepare_hop(req, flow, url, now, cancel)? {
            PreparedHop::Cached(hop) => return Ok(StreamHop::from_buffered_hop(hop)),
            PreparedHop::Network(plan) => plan,
        };

        let mut net_req = feather_net::Request::new(&plan.method, url.href_without_fragment());
        for (k, v) in &plan.wire_headers {
            net_req = net_req.header(k.as_str(), v.as_str());
        }
        if let Some(body) = flow.body {
            net_req = net_req.body(body);
        }

        // When a custom Transport is installed (or no WinHTTP client exists),
        // adapt its buffered response into a cursor-backed stream.
        if self.shared.transport.is_some() || self.shared.client.is_none() {
            let net_resp = self.send_one(&net_req, cancel)?;
            if net_resp.status == 304
                && let Some(refreshed) =
                    self.handle_304_revalidation(req, &plan, url, &net_resp.headers, now)?
            {
                return Ok(StreamHop::from_buffered_hop(refreshed));
            }
            if plan.cors_tainted
                && let Some(req_origin) = &plan.effective_origin
            {
                cors::validate_cors_response(req_origin, req.credentials, &net_resp.headers)?;
            }
            if plan.send_credentials {
                ingest_set_cookies(&mut lock(&self.shared.cookies), url, &net_resp.headers, now);
            }
            if !cache::is_safe_method(&plan.method) {
                self.invalidate_cache_on_unsafe(url, net_resp.status, &net_resp.headers);
            } else if req.cache_mode != CacheMode::NoStore
                && matches!(plan.method.as_str(), "GET" | "HEAD")
            {
                lock(&self.shared.cache).store(
                    &plan.method,
                    url,
                    url,
                    &plan.request_headers,
                    net_resp.status,
                    &net_resp.headers,
                    &net_resp.body,
                    now,
                    now,
                );
            }
            return Ok(StreamHop {
                status: net_resp.status,
                status_text: net_resp.status_text,
                headers: net_resp.headers,
                body: StreamBody::Buffered(io::Cursor::new(net_resp.body)),
                from_cache: false,
                revalidated: false,
                cache_tee: None,
            });
        }

        // Default network path: open a live streaming response without auto-redirects.
        check_canceled(cancel)?;
        let Some(client) = self.shared.client.as_deref() else {
            return Err(FetchError::Network(feather_net::Error::System { code: 0 }));
        };
        let stream = client.send_stream(&net_req, Redirects::Manual, cancel)?;
        check_canceled(cancel)?;

        let status = stream.status();
        let status_text = stream.status_text().to_owned();
        let headers = stream.headers().to_vec();
        let raw_content_length = stream.content_length();

        // `304 Not Modified` conditional cache revalidation.
        if status == 304
            && let Some(refreshed) = self.handle_304_revalidation(req, &plan, url, &headers, now)?
        {
            drop(stream);
            return Ok(StreamHop::from_buffered_hop(refreshed));
        }

        // The CORS check applies to every response, redirects included.
        if plan.cors_tainted
            && let Some(req_origin) = &plan.effective_origin
        {
            cors::validate_cors_response(req_origin, req.credentials, &headers)?;
        }

        // `Set-Cookie` on this hop belongs to this hop's URL.
        if plan.send_credentials {
            ingest_set_cookies(&mut lock(&self.shared.cookies), url, &headers, now);
        }

        // Cache invalidation on unsafe methods, or bounded stream cache teeing on GET/HEAD.
        let mut cache_tee = None;
        if !cache::is_safe_method(&plan.method) {
            self.invalidate_cache_on_unsafe(url, status, &headers);
        } else if req.cache_mode != CacheMode::NoStore && !is_redirect_status(status) {
            if plan.method == "HEAD" {
                lock(&self.shared.cache).store(
                    &plan.method,
                    url,
                    url,
                    &plan.request_headers,
                    status,
                    &headers,
                    &[],
                    now,
                    now,
                );
            } else if plan.method == "GET" {
                let budget = lock(&self.shared.cache).stream_cache_budget(
                    &plan.method,
                    url,
                    &plan.request_headers,
                    status,
                    &headers,
                    raw_content_length,
                    now,
                    now,
                );
                if let Some(max_body_bytes) = budget {
                    cache_tee = Some(StreamCacheTee {
                        shared: Arc::clone(&self.shared),
                        method: plan.method,
                        url: url.clone(),
                        request_headers: plan.request_headers,
                        status,
                        raw_headers: headers.clone(),
                        now,
                        max_body_bytes,
                        buf: Vec::new(),
                    });
                }
            }
        }

        Ok(StreamHop {
            status,
            status_text,
            headers,
            body: StreamBody::Live(Box::new(stream)),
            from_cache: false,
            revalidated: false,
            cache_tee,
        })
    }
}

fn check_canceled(cancel: Option<&CancelToken>) -> Result<(), FetchError> {
    if cancel.is_some_and(CancelToken::is_canceled) {
        Err(FetchError::Canceled)
    } else {
        Ok(())
    }
}

/// Validates request URL, HTTP method, and caller headers per Fetch guards,
/// returning the parsed target URL and initial mutable redirect [`Flow`].
fn init_request<'r>(req: &'r FetchRequest) -> Result<(Url, Flow<'r>), FetchError> {
    // 1. Parse and validate target URL.
    let url = Url::parse(&req.url, None)?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(FetchError::UnsupportedScheme(url.scheme().to_owned()));
    }

    // 2. Validate and normalize HTTP method.
    if !is_valid_http_token(&req.method) {
        return Err(FetchError::InvalidMethod(req.method.clone()));
    }
    if cors::is_forbidden_method(&req.method) {
        return Err(FetchError::ForbiddenMethod(req.method.clone()));
    }
    let method = cors::normalize_method(&req.method);

    // 3. Validate caller headers and enforce Fetch header guards.
    let mut caller_headers: Vec<(String, String)> = Vec::with_capacity(req.headers.len());
    let mut caller_referer = None;
    for (name, value) in &req.headers {
        if !is_valid_http_token(name) || !is_valid_header_value(value) {
            return Err(FetchError::InvalidHeader(name.clone()));
        }
        if req.mode != RequestMode::Navigate && cors::is_forbidden_request_header(name, value) {
            return Err(FetchError::ForbiddenHeader(name.clone()));
        }
        if req.mode == RequestMode::NoCors && !cors::is_cors_safelisted_request_header(name, value)
        {
            // Fetch §2.2.2 `request-no-cors` guard drops non-safelisted headers.
            continue;
        }
        if name.eq_ignore_ascii_case("referer") {
            // Recomputed per hop (only navigations may set it).
            caller_referer = Some(value.clone());
            continue;
        }
        caller_headers.push((name.clone(), value.clone()));
    }

    if req.mode == RequestMode::NoCors && !cors::is_cors_safelisted_method(&method) {
        return Err(FetchError::Cors(CorsError::DisallowedMethod(method)));
    }

    let flow = Flow {
        method,
        body: req.body.as_deref(),
        headers: caller_headers,
        caller_referer,
        tainting: Tainting::Basic,
        cross_origin_seen: false,
        cross_site_seen: false,
        tainted_origin: false,
        referrer_policy: req.referrer_policy,
        url_list: Vec::new(),
    };
    Ok((url, flow))
}

/// Applies Fetch §4.4 HTTP-redirect fetch rules for `RedirectMode::Follow`.
/// Returns `Ok(None)` when `Location` is absent (meaning the 3xx is returned as
/// a normal response), or `Ok(Some(next_url))` after mutating `flow`.
fn advance_redirect(
    req: &FetchRequest,
    flow: &mut Flow<'_>,
    url: &Url,
    status: u16,
    headers: &[(String, String)],
    redirect_count: &mut usize,
) -> Result<Option<Url>, FetchError> {
    // §4.4 steps 2-4: a redirect status without `Location` is just a response.
    let Some(location) = location_value(headers)? else {
        return Ok(None);
    };
    let mut location_url = url
        .join(location)
        .map_err(|_| FetchError::Redirect(RedirectError::InvalidLocation(location.to_owned())))?;
    if location_url.fragment().is_none()
        && let Some(fragment) = url.fragment()
    {
        location_url.set_hash(fragment);
    }

    // HTTP-redirect fetch, §4.4 steps 5-9.
    if !matches!(location_url.scheme(), "http" | "https") {
        return Err(FetchError::Redirect(RedirectError::UnsupportedScheme(
            location_url.scheme().to_owned(),
        )));
    }
    if *redirect_count >= MAX_REDIRECTS {
        return Err(FetchError::Redirect(RedirectError::TooMany));
    }
    *redirect_count += 1;
    let location_origin = Origin::from_url(&location_url);
    let has_credentials = !location_url.username().is_empty() || !location_url.password().is_empty();
    if has_credentials
        && ((req.mode == RequestMode::Cors
            && !req
                .origin
                .as_ref()
                .is_some_and(|origin| cors::is_same_origin(origin, &location_origin)))
            || flow.tainting == Tainting::Cors)
    {
        return Err(FetchError::Redirect(RedirectError::CredentialsInUrl));
    }

    // Step 11: 301/302 turn POST into GET, 303 turns everything but
    // GET/HEAD into GET; the body and its headers go.
    if (matches!(status, 301 | 302) && flow.method == "POST")
        || (status == 303 && !matches!(flow.method.as_str(), "GET" | "HEAD"))
    {
        flow.method = "GET".to_owned();
        flow.body = None;
        flow.headers.retain(|(name, _)| !is_request_body_header(name));
    }

    // Step 12: credentials the caller attached for this origin stay
    // with it. (The jar's cookies are chosen per hop anyway.)
    let current_origin = Origin::from_url(url);
    let cross_origin_redirect = !cors::is_same_origin(&current_origin, &location_origin);
    if cross_origin_redirect {
        flow.headers.retain(|(name, _)| {
            !name.eq_ignore_ascii_case("authorization") && !name.eq_ignore_ascii_case("cookie")
        });
    }

    // Tainted origin: a cross-origin hop away from a URL that was
    // already cross-origin with the initiator makes `Origin` "null".
    if cross_origin_redirect
        && let Some(origin) = &req.origin
        && !cors::is_same_origin(origin, &current_origin)
    {
        flow.tainted_origin = true;
    }

    // Step 16: set request's referrer policy on redirect.
    let policies: Vec<&str> = headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("referrer-policy"))
        .map(|(_, value)| value.as_str())
        .collect();
    if let Some(policy) = ReferrerPolicy::parse_header(&policies.join(",")) {
        flow.referrer_policy = policy;
    }

    Ok(Some(location_url))
}

enum PreparedHop {
    Cached(Hop),
    Network(Box<NetworkHopPlan>),
}

struct NetworkHopPlan {
    method: String,
    request_headers: Vec<(String, String)>,
    wire_headers: Vec<(String, String)>,
    caller_had_conditional: bool,
    revalidation: Option<(CacheEntryId, Option<String>, Option<String>)>,
    send_credentials: bool,
    cors_tainted: bool,
    effective_origin: Option<Origin>,
}

/// Fetch "response tainting": how the response is filtered for the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tainting {
    Basic,
    Cors,
    Opaque,
}

/// The parts of a request that change as it is redirected.
struct Flow<'r> {
    method: String,
    body: Option<&'r [u8]>,
    /// Caller headers still to send (minus `Referer`, which is per hop).
    headers: Vec<(String, String)>,
    caller_referer: Option<String>,
    tainting: Tainting,
    /// Some URL so far was cross-origin with the initiator.
    cross_origin_seen: bool,
    /// Some URL so far was cross-site with the initiator.
    cross_site_seen: bool,
    tainted_origin: bool,
    referrer_policy: ReferrerPolicy,
    url_list: Vec<String>,
}

/// The buffered response for one URL of the chain.
struct Hop {
    status: u16,
    status_text: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    from_cache: bool,
    revalidated: bool,
}

impl Hop {
    fn cached(entry: &CachedResponse, method: &str, revalidated: bool) -> Self {
        Self {
            status: entry.status,
            status_text: reason_phrase(entry.status).to_owned(),
            headers: entry.headers.clone(),
            body: if method == "HEAD" {
                Vec::new()
            } else {
                entry.body.clone()
            },
            from_cache: true,
            revalidated,
        }
    }
}

/// The streaming response for one URL of the chain.
struct StreamHop {
    status: u16,
    status_text: String,
    headers: Vec<(String, String)>,
    body: StreamBody,
    from_cache: bool,
    revalidated: bool,
    cache_tee: Option<StreamCacheTee>,
}

impl StreamHop {
    fn from_buffered_hop(hop: Hop) -> Self {
        Self {
            status: hop.status,
            status_text: hop.status_text,
            headers: hop.headers,
            body: StreamBody::Buffered(io::Cursor::new(hop.body)),
            from_cache: hop.from_cache,
            revalidated: hop.revalidated,
            cache_tee: None,
        }
    }
}

/// Fetch "redirect status": 301, 302, 303, 307, 308.
fn is_redirect_status(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

/// Classification of `Range` / `If-Range` headers on a `GET` request.
enum RequestRange<'a> {
    None,
    Single(&'a str),
    ForwardToOrigin,
}

fn classify_request_range(headers: &[(String, String)]) -> RequestRange<'_> {
    let mut range_val: Option<&str> = None;
    let mut has_if_range = false;
    let mut multiple_ranges = false;
    for (name, value) in headers {
        if name.eq_ignore_ascii_case("range") {
            if range_val.is_some() {
                multiple_ranges = true;
            } else {
                range_val = Some(value.as_str());
            }
        } else if name.eq_ignore_ascii_case("if-range") {
            has_if_range = true;
        }
    }
    match range_val {
        None => RequestRange::None,
        Some(_) if multiple_ranges || has_if_range => RequestRange::ForwardToOrigin,
        Some(v) => RequestRange::Single(v),
    }
}

/// Fetch "request-body-header name"s, dropped when a redirect turns the
/// request into a GET.
fn is_request_body_header(name: &str) -> bool {
    ["content-encoding", "content-language", "content-location", "content-type"]
        .iter()
        .any(|body_header| name.eq_ignore_ascii_case(body_header))
}

/// The `Location` header: `None` if absent, an error if several disagree.
fn location_value(headers: &[(String, String)]) -> Result<Option<&str>, FetchError> {
    let mut found: Option<&str> = None;
    for (name, value) in headers {
        if !name.eq_ignore_ascii_case("location") {
            continue;
        }
        match found {
            None => found = Some(value),
            Some(previous) if previous == value => {}
            Some(previous) => {
                return Err(FetchError::Redirect(RedirectError::InvalidLocation(format!(
                    "{previous}, {value}"
                ))));
            }
        }
    }
    Ok(found)
}

/// Mixed Content Level 2 for one URL of the chain: blocks it, upgrades it
/// to `https:` (images, audio, video), or lets it through.
fn apply_mixed_content(req: &FetchRequest, url: Url) -> Result<Url, FetchError> {
    let kind = match req.mixed_content {
        Some(kind) => kind,
        None if req.mode == RequestMode::Navigate => return Ok(url),
        None => MixedContentKind::Fetch,
    };
    let Some(origin @ Origin::Tuple { scheme, .. }) = &req.origin else {
        return Ok(url);
    };
    if scheme != "https" {
        return Ok(url);
    }
    let Ok(page) = Url::parse(&origin.serialize(), None) else {
        return Ok(url);
    };
    match check_mixed_content(&page, &url, kind) {
        MixedContentDecision::Allow => Ok(url),
        MixedContentDecision::AutoUpgrade => Ok(upgrade_if_needed(&url, true)),
        MixedContentDecision::Block => {
            Err(FetchError::MixedContent(url.href_without_fragment().to_owned()))
        }
    }
}

/// The caller's view of the last buffered hop.
fn finish(req: &FetchRequest, flow: Flow<'_>, url: &Url, hop: Hop) -> FetchResponse {
    build_fetch_response(
        url.href_without_fragment().to_owned(),
        hop.status,
        hop.status_text,
        &hop.headers,
        hop.body,
        flow.tainting,
        req.credentials,
        hop.from_cache,
        hop.revalidated,
        flow.url_list,
    )
}

/// [`RedirectMode::Manual`] (buffered): a navigation gets the 3xx itself;
/// anything else an opaque-redirect filtered response.
fn manual_redirect(req: &FetchRequest, flow: Flow<'_>, url: &Url, hop: Hop) -> FetchResponse {
    if req.mode == RequestMode::Navigate {
        return finish(req, flow, url, hop);
    }
    FetchResponse {
        url: url.href_without_fragment().to_owned(),
        status: 0,
        status_text: String::new(),
        headers: Vec::new(),
        body: Vec::new(),
        from_cache: hop.from_cache,
        revalidated: hop.revalidated,
        opaque: false,
        cors: false,
        url_list: flow.url_list,
        opaque_redirect: true,
        internal_headers: Vec::new(),
    }
}

/// The caller's view of the last streaming hop.
fn finish_stream(
    req: &FetchRequest,
    flow: Flow<'_>,
    url: &Url,
    hop: StreamHop,
    cancel: Option<&CancelToken>,
) -> StreamingFetchResponse {
    let filtered = filter_response_headers(&hop.headers, flow.tainting, req.credentials);
    StreamingFetchResponse {
        url: url.href_without_fragment().to_owned(),
        status: hop.status,
        status_text: hop.status_text,
        headers: filtered.headers,
        internal_headers: filtered.internal_headers,
        from_cache: hop.from_cache,
        revalidated: hop.revalidated,
        response_type: filtered.response_type,
        url_list: flow.url_list,
        body: hop.body,
        cancel: cancel.cloned(),
        cache_tee: hop.cache_tee,
        bytes_read: 0,
        eof: false,
    }
}

/// [`RedirectMode::Manual`] (streaming): a navigation gets the 3xx stream;
/// anything else drops the live stream and returns an opaque-redirect response.
fn manual_redirect_stream(
    req: &FetchRequest,
    flow: Flow<'_>,
    url: &Url,
    hop: StreamHop,
    cancel: Option<&CancelToken>,
) -> StreamingFetchResponse {
    if req.mode == RequestMode::Navigate {
        return finish_stream(req, flow, url, hop, cancel);
    }
    let from_cache = hop.from_cache;
    let revalidated = hop.revalidated;
    drop(hop);
    StreamingFetchResponse {
        url: url.href_without_fragment().to_owned(),
        status: 0,
        status_text: String::new(),
        headers: Vec::new(),
        internal_headers: Vec::new(),
        from_cache,
        revalidated,
        response_type: ResponseType::OpaqueRedirect,
        url_list: flow.url_list,
        body: StreamBody::Buffered(io::Cursor::new(Vec::new())),
        cancel: cancel.cloned(),
        cache_tee: None,
        bytes_read: 0,
        eof: true,
    }
}

fn ingest_set_cookies(
    jar: &mut CookieJar,
    url: &Url,
    headers: &[(String, String)],
    now: u64,
) {
    for (name, value) in headers {
        if name.eq_ignore_ascii_case("set-cookie") {
            jar.set_cookie(url, value, now);
        }
    }
}

struct FilteredHeaders {
    headers: Vec<(String, String)>,
    internal_headers: Vec<(String, String)>,
    response_type: ResponseType,
}

fn filter_response_headers(
    raw_headers: &[(String, String)],
    tainting: Tainting,
    credentials: CredentialsMode,
) -> FilteredHeaders {
    match tainting {
        Tainting::Cors => FilteredHeaders {
            headers: cors::filter_exposed_response_headers(raw_headers, credentials),
            internal_headers: Vec::new(),
            response_type: ResponseType::Cors,
        },
        Tainting::Opaque => FilteredHeaders {
            headers: Vec::new(),
            internal_headers: raw_headers.to_vec(),
            response_type: ResponseType::Opaque,
        },
        Tainting::Basic => FilteredHeaders {
            headers: raw_headers.to_vec(),
            internal_headers: Vec::new(),
            response_type: ResponseType::Basic,
        },
    }
}

#[allow(clippy::too_many_arguments)]
fn build_fetch_response(
    url: String,
    status: u16,
    status_text: String,
    raw_headers: &[(String, String)],
    body: Vec<u8>,
    tainting: Tainting,
    credentials: CredentialsMode,
    from_cache: bool,
    revalidated: bool,
    url_list: Vec<String>,
) -> FetchResponse {
    let filtered = filter_response_headers(raw_headers, tainting, credentials);
    FetchResponse {
        url,
        status,
        status_text,
        headers: filtered.headers,
        body,
        from_cache,
        revalidated,
        opaque: filtered.response_type == ResponseType::Opaque,
        cors: filtered.response_type == ResponseType::Cors,
        url_list,
        opaque_redirect: false,
        internal_headers: filtered.internal_headers,
    }
}

fn find_header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn parse_media_type(value: &str) -> Option<String> {
    let essence = value.split(';').next()?.trim();
    (!essence.is_empty()).then(|| essence.to_ascii_lowercase())
}

fn parse_charset(value: &str) -> Option<String> {
    value.split(';').skip(1).find_map(|parameter| {
        let (name, charset) = parameter.split_once('=')?;
        if !name.trim().eq_ignore_ascii_case("charset") {
            return None;
        }
        let charset = charset.trim().trim_matches(['"', '\'']);
        (!charset.is_empty()).then(|| charset.to_ascii_lowercase())
    })
}

fn parse_content_length(value: &str) -> Option<u64> {
    let trimmed = value.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    trimmed.parse::<u64>().ok()
}

/// The reason phrase RFC 9110 gives a status, for responses that come
/// from the cache (which does not keep the one the server sent).
pub fn reason_phrase(status: u16) -> &'static str {
    match status {
        100 => "Continue",
        101 => "Switching Protocols",
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        203 => "Non-Authoritative Information",
        204 => "No Content",
        205 => "Reset Content",
        206 => "Partial Content",
        300 => "Multiple Choices",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        406 => "Not Acceptable",
        408 => "Request Timeout",
        409 => "Conflict",
        410 => "Gone",
        411 => "Length Required",
        412 => "Precondition Failed",
        413 => "Content Too Large",
        414 => "URI Too Long",
        415 => "Unsupported Media Type",
        416 => "Range Not Satisfiable",
        417 => "Expectation Failed",
        421 => "Misdirected Request",
        422 => "Unprocessable Content",
        426 => "Upgrade Required",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        505 => "HTTP Version Not Supported",
        _ => "",
    }
}

/// RFC 9110 §5.6.2 token byte check for HTTP methods and header names.
fn is_http_token_byte(b: u8) -> bool {
    matches!(
        b,
        b'!' | b'#'
            | b'$'
            | b'%'
            | b'&'
            | b'\''
            | b'*'
            | b'+'
            | b'-'
            | b'.'
            | b'^'
            | b'_'
            | b'`'
            | b'|'
            | b'~'
            | b'0'..=b'9'
            | b'A'..=b'Z'
            | b'a'..=b'z'
    )
}

fn is_valid_http_token(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(is_http_token_byte)
}

fn is_valid_header_value(value: &str) -> bool {
    value.bytes().all(|b| b == b'\t' || (b >= 0x20 && b != 0x7F))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_validation_rejects_bad_schemes_methods_headers_and_same_origin() {
        let fetcher = Fetcher::new("FeatherFetchUnitTest/1.0").unwrap();

        // Unsupported scheme
        assert!(matches!(
            fetcher.fetch(&FetchRequest::get("file:///C:/test.html")),
            Err(FetchError::UnsupportedScheme(_))
        ));
        assert!(matches!(
            fetcher.fetch(&FetchRequest::get("not a url")),
            Err(FetchError::InvalidUrl(_))
        ));

        // Forbidden methods
        for m in ["CONNECT", "TRACE", "TRACK", "trace"] {
            assert!(matches!(
                fetcher.fetch(&FetchRequest::new(m, "http://127.0.0.1:1/")),
                Err(FetchError::ForbiddenMethod(_))
            ));
        }

        // Invalid method token
        assert!(matches!(
            fetcher.fetch(&FetchRequest::new("BAD METHOD", "http://127.0.0.1:1/")),
            Err(FetchError::InvalidMethod(_))
        ));

        // Forbidden headers rejected in Cors / SameOrigin / NoCors modes
        let req = FetchRequest::get("http://127.0.0.1:1/")
            .mode(RequestMode::Cors)
            .header("Cookie", "a=1");
        assert!(matches!(
            fetcher.fetch(&req),
            Err(FetchError::ForbiddenHeader(_))
        ));

        let req_sec = FetchRequest::get("http://127.0.0.1:1/")
            .mode(RequestMode::Cors)
            .header("Sec-Fetch-Site", "same-origin");
        assert!(matches!(
            fetcher.fetch(&req_sec),
            Err(FetchError::ForbiddenHeader(_))
        ));

        // SameOrigin blocks cross-origin before touching the network
        let origin = Origin::parse("https://app.example");
        let cross = FetchRequest::get("https://other.example/api")
            .origin(origin)
            .mode(RequestMode::SameOrigin);
        assert_eq!(
            fetcher.fetch(&cross),
            Err(FetchError::Cors(CorsError::CrossOriginNotAllowed))
        );

        // NoCors blocks non-safelisted methods before touching the network
        let no_cors_put = FetchRequest::put("https://other.example/api").mode(RequestMode::NoCors);
        assert!(matches!(
            fetcher.fetch(&no_cors_put),
            Err(FetchError::Cors(CorsError::DisallowedMethod(_)))
        ));
    }

    #[test]
    fn streaming_traits_cancel_mapping_and_pre_canceled_fast_fail() {
        fn assert_send<T: Send>() {}
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Fetcher>();
        assert_send_sync::<CancelToken>();
        assert_send::<StreamingFetchResponse>();

        assert_eq!(ResponseType::Basic.as_str(), "basic");
        assert_eq!(ResponseType::Cors.as_str(), "cors");
        assert_eq!(ResponseType::Opaque.as_str(), "opaque");
        assert_eq!(ResponseType::OpaqueRedirect.as_str(), "opaqueredirect");

        // `feather_net::Error::Canceled` maps directly to `FetchError::Canceled`.
        assert_eq!(
            FetchError::from(feather_net::Error::Canceled),
            FetchError::Canceled
        );
        assert_eq!(
            FetchError::from(feather_net::Error::TooLarge),
            FetchError::Network(feather_net::Error::TooLarge)
        );

        // `io::Read` error mapping must NEVER use `ErrorKind::Interrupted` for cancellation.
        let io_cancel = io_error_from_fetch_error(FetchError::Canceled);
        assert_ne!(io_cancel.kind(), io::ErrorKind::Interrupted);
        assert_eq!(io_cancel.kind(), io::ErrorKind::ConnectionAborted);
        assert_eq!(
            io_cancel.get_ref().and_then(|e| e.downcast_ref::<FetchError>()),
            Some(&FetchError::Canceled)
        );

        let io_large = io_error_from_fetch_error(FetchError::Network(feather_net::Error::TooLarge));
        assert_eq!(io_large.kind(), io::ErrorKind::FileTooLarge);

        // Pre-canceled token aborts immediately without touching network or blocklist.
        let blocklist = Arc::new(DomainBlocklist::parse("blocked.example\n").with_block_top_level(true));
        let fetcher = Fetcher::new("FeatherFetchUnitTest/1.0")
            .unwrap()
            .with_blocklist(Arc::clone(&blocklist));
        let cancel = CancelToken::new();
        cancel.cancel();

        let req = FetchRequest::get("http://blocked.example/resource");
        assert_eq!(fetcher.fetch_cancellable(&req, &cancel), Err(FetchError::Canceled));
        assert!(matches!(
            fetcher.fetch_stream(&req, Some(&cancel)),
            Err(FetchError::Canceled)
        ));
        assert_eq!(blocklist.blocked_count(), 0);
    }

    #[test]
    fn from_transport_operates_without_winhttp_client() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct InMemoryTransport {
            hits: AtomicUsize,
        }

        impl Transport for InMemoryTransport {
            fn send(
                &self,
                request: &feather_net::Request<'_>,
            ) -> Result<feather_net::Response, feather_net::Error> {
                self.hits.fetch_add(1, Ordering::Relaxed);
                if request.url.ends_with("/redirect") {
                    return Ok(feather_net::Response {
                        url: request.url.to_owned(),
                        status: 302,
                        status_text: "Found".to_owned(),
                        headers: vec![
                            ("Location".to_owned(), "/data".to_owned()),
                            ("Set-Cookie".to_owned(), "tok=sandboxed; Path=/".to_owned()),
                        ],
                        body: Vec::new(),
                    });
                }
                let cookie = request
                    .headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("cookie"))
                    .map(|(_, v)| *v)
                    .unwrap_or("");
                let body = format!("ok:{}:{cookie}", request.method).into_bytes();
                Ok(feather_net::Response {
                    url: request.url.to_owned(),
                    status: 200,
                    status_text: "OK".to_owned(),
                    headers: vec![
                        ("Content-Type".to_owned(), "text/plain; charset=utf-8".to_owned()),
                        ("Cache-Control".to_owned(), "max-age=60".to_owned()),
                    ],
                    body,
                })
            }
        }

        let transport = Arc::new(InMemoryTransport {
            hits: AtomicUsize::new(0),
        });
        let fetcher = Fetcher::from_transport(Arc::clone(&transport) as Arc<dyn Transport>)
            .with_max_body(1024 * 1024);
        assert!(
            fetcher.client().is_none(),
            "from_transport must not initialize a WinHTTP Client"
        );

        // Clone + builder (`shared_mut`) must preserve `client: None` and custom transport.
        let cloned = fetcher.clone().with_max_body(512 * 1024);
        assert!(cloned.client().is_none());

        // 1. Buffered fetch with redirect + Set-Cookie + Cookie replay + caching.
        let resp = fetcher
            .fetch_at(&FetchRequest::get("http://sandbox.local/redirect"), 1_000)
            .expect("from_transport fetch should succeed");
        assert_eq!(resp.status, 200);
        assert_eq!(resp.url, "http://sandbox.local/data");
        assert!(resp.redirected());
        assert_eq!(resp.body, b"ok:GET:tok=sandboxed");
        assert_eq!(transport.hits.load(Ordering::Relaxed), 2);

        // Cached hit serves without calling transport again.
        let cached = fetcher
            .fetch_at(&FetchRequest::get("http://sandbox.local/data"), 1_010)
            .expect("cached fetch should succeed");
        assert!(cached.from_cache);
        assert_eq!(cached.body, b"ok:GET:tok=sandboxed");
        assert_eq!(transport.hits.load(Ordering::Relaxed), 2);

        // 2. Streaming fetch falls back cleanly to custom transport cursor without WinHTTP client.
        let mut stream = fetcher
            .fetch_stream_at(
                &FetchRequest::get("http://sandbox.local/stream").cache_mode(CacheMode::NoStore),
                1_020,
                None,
            )
            .expect("from_transport fetch_stream should succeed");
        assert_eq!(stream.status(), 200);
        let mut first = [0u8; 6];
        let n = stream.read_chunk(&mut first).expect("read_chunk");
        assert_eq!(n, 6);
        assert_eq!(&first[..n], b"ok:GET");
        let rest = stream.read_all().expect("read_all");
        assert_eq!(rest.body, b":tok=sandboxed");
        assert_eq!(transport.hits.load(Ordering::Relaxed), 3);

        // 3. Pre-canceled token aborts before hitting transport.
        let cancel = CancelToken::new();
        cancel.cancel();
        assert_eq!(
            fetcher.fetch_cancellable(&FetchRequest::get("http://sandbox.local/cancel"), &cancel),
            Err(FetchError::Canceled)
        );
        assert!(matches!(
            fetcher.fetch_stream(&FetchRequest::get("http://sandbox.local/cancel"), Some(&cancel)),
            Err(FetchError::Canceled)
        ));
        assert_eq!(transport.hits.load(Ordering::Relaxed), 3);
    }
}

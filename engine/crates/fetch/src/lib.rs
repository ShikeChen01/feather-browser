//! HTTP Fetch orchestrator for the Feather browser engine.
//!
//! Layers standards-compliant web platform HTTP semantics cleanly over
//! [`feather_url`] and [`feather_net`]:
//!
//! - [`cookies`]: RFC 6265 / 6265bis [`CookieJar`] (`Set-Cookie`, `SameSite`,
//!   `HttpOnly`, `Secure`, `__Secure-` / `__Host-` prefixes, `document.cookie`,
//!   strict memory caps & eviction).
//! - [`cache`]: Memory-bounded RFC 9111 [`HttpCache`] (`Cache-Control`, `Expires`,
//!   `Age`, `Vary`, `ETag`/`Last-Modified` conditional `304 Not Modified`
//!   revalidation, arena-backed O(1) LRU eviction, unsafe-method invalidation).
//! - [`cors`]: Fetch Standard Same-Origin Policy & CORS engine (`Origin`,
//!   `is_potentially_trustworthy`, safelisted/forbidden methods & headers,
//!   `OPTIONS` preflight + [`PreflightCache`], response validation & header exposure).
//! - [`date`]: RFC 9110 HTTP-date and RFC 6265 cookie-date parser/formatter.
//! - [`psl`]: the Public Suffix List (public suffixes, registrable domains).
//! - [`Fetcher`]: High-level orchestrator combining [`feather_net::Client`],
//!   [`CookieJar`], [`HttpCache`], and CORS policy. It follows redirects
//!   itself, one hop at a time, per the Fetch standard's HTTP-redirect fetch
//!   (§4.4): cookies, CORS, `SameSite`, mixed content and the `Referer` are
//!   decided again for every URL in the chain.

#![forbid(unsafe_code)]

pub mod cache;
pub mod cookies;
pub mod cors;
pub mod date;
pub mod psl;
mod psl_data;

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};

use feather_net::Redirects;
use feather_security::{
    MixedContentDecision, check_mixed_content, compute_referrer, upgrade_if_needed,
};
use feather_url::Url;

pub use cache::{
    CacheControl, CacheEntryId, CacheLookup, CachedMethod, CachedResponse, DEFAULT_MAX_CACHE_BYTES,
    DEFAULT_MAX_ENTRY_BYTES, HttpCache, RevalidateOutcome,
};
pub use cookies::{
    Cookie, CookieJar, CookieJarLimits, DEFAULT_MAX_COOKIE_BYTES, DEFAULT_MAX_COOKIES_PER_DOMAIN,
    DEFAULT_MAX_TOTAL_COOKIES, SameSite, SameSiteContext,
};
pub use cors::{
    CorsError, CredentialsMode, DEFAULT_MAX_PREFLIGHT_ENTRIES, DEFAULT_PREFLIGHT_MAX_AGE,
    MAX_PREFLIGHT_AGE_CAP, Origin, PreflightCache, PreflightRequest, ValidatedPreflight,
};
pub use feather_security::{MixedContentKind, ReferrerPolicy};
pub use psl::{PSL_COMMIT, PSL_VERSION};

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

impl FetchResponse {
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
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// Decodes the body as UTF-8, replacing invalid sequences.
    pub fn text_lossy(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// Lowercased media type essence from `Content-Type` (e.g. `"text/html"`).
    pub fn media_type(&self) -> Option<String> {
        let value = self.header("content-type")?;
        let essence = value.split(';').next()?.trim();
        (!essence.is_empty()).then(|| essence.to_ascii_lowercase())
    }

    /// Lowercased `charset` parameter of `Content-Type` (e.g. `"utf-8"`).
    pub fn charset(&self) -> Option<String> {
        let value = self.header("content-type")?;
        value.split(';').skip(1).find_map(|parameter| {
            let (name, charset) = parameter.split_once('=')?;
            if !name.trim().eq_ignore_ascii_case("charset") {
                return None;
            }
            let charset = charset.trim().trim_matches(['"', '\'']);
            (!charset.is_empty()).then(|| charset.to_ascii_lowercase())
        })
    }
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
        Self::Network(err)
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
}

impl Transport for feather_net::Client {
    fn send(&self, request: &feather_net::Request<'_>) -> Result<feather_net::Response, feather_net::Error> {
        self.send_with_redirects(request, Redirects::Manual)
    }
}

/// Locks a mutex, taking the data of a poisoned one as it is (a thread
/// that panicked while holding it left the jar or cache consistent at
/// every step that could panic).
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

struct Shared {
    client: Arc<feather_net::Client>,
    transport: Option<Arc<dyn Transport>>,
    cookies: Mutex<CookieJar>,
    cache: Mutex<HttpCache>,
    preflight_cache: Mutex<PreflightCache>,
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
                client: Arc::new(client),
                transport: None,
                cookies: Mutex::new(CookieJar::new()),
                cache: Mutex::new(HttpCache::new()),
                preflight_cache: Mutex::new(PreflightCache::new()),
            }),
        }
    }

    /// The shared state, made this handle's own first if other handles
    /// share it (builder methods are meant for a fetcher not yet cloned).
    fn shared_mut(&mut self) -> Option<&mut Shared> {
        if Arc::get_mut(&mut self.shared).is_none() {
            let s = &self.shared;
            let copy = Shared {
                client: Arc::clone(&s.client),
                transport: s.transport.clone(),
                cookies: Mutex::new(lock(&s.cookies).clone()),
                cache: Mutex::new(lock(&s.cache).clone()),
                preflight_cache: Mutex::new(lock(&s.preflight_cache).clone()),
            };
            self.shared = Arc::new(copy);
        }
        Arc::get_mut(&mut self.shared)
    }

    /// Configures a maximum response body byte limit on the underlying [`feather_net::Client`].
    pub fn with_max_body(mut self, bytes: usize) -> Self {
        if let Some(shared) = self.shared_mut()
            && let Some(client) = Arc::get_mut(&mut shared.client)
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

    pub fn client(&self) -> &feather_net::Client {
        &self.shared.client
    }

    /// Where requests go: the transport given, or the client.
    fn transport(&self) -> &dyn Transport {
        match &self.shared.transport {
            Some(t) => t.as_ref(),
            None => self.shared.client.as_ref(),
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
        // 1. Parse and validate target URL.
        let mut url = Url::parse(&req.url, None)?;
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
            if req.mode == RequestMode::NoCors
                && !cors::is_cors_safelisted_request_header(name, value)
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

        let mut flow = Flow {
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
        let mut redirect_count = 0usize;

        loop {
            // Main fetch: mixed content may block or upgrade this URL.
            url = apply_mixed_content(req, url)?;
            flow.url_list.push(url.href_without_fragment().to_owned());

            let hop = self.fetch_hop(req, &mut flow, &url, now)?;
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

            // §4.4 steps 2-4: a redirect status without `Location` is just a response.
            let Some(location) = location_value(&hop.headers)? else {
                return Ok(finish(req, flow, &url, hop));
            };
            let mut location_url = url.join(location).map_err(|_| {
                FetchError::Redirect(RedirectError::InvalidLocation(location.to_owned()))
            })?;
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
            if redirect_count >= MAX_REDIRECTS {
                return Err(FetchError::Redirect(RedirectError::TooMany));
            }
            redirect_count += 1;
            let location_origin = Origin::from_url(&location_url);
            let has_credentials =
                !location_url.username().is_empty() || !location_url.password().is_empty();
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
            if (matches!(hop.status, 301 | 302) && flow.method == "POST")
                || (hop.status == 303 && !matches!(flow.method.as_str(), "GET" | "HEAD"))
            {
                flow.method = "GET".to_owned();
                flow.body = None;
                flow.headers.retain(|(name, _)| !is_request_body_header(name));
            }

            // Step 12: credentials the caller attached for this origin stay
            // with it. (The jar's cookies are chosen per hop anyway.)
            let current_origin = Origin::from_url(&url);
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
            let policies: Vec<&str> = hop
                .headers
                .iter()
                .filter(|(name, _)| name.eq_ignore_ascii_case("referrer-policy"))
                .map(|(_, value)| value.as_str())
                .collect();
            if let Some(policy) = ReferrerPolicy::parse_header(&policies.join(",")) {
                flow.referrer_policy = policy;
            }

            url = location_url;
        }
    }

    /// One URL of a fetch: the checks of main fetch, the cache, the CORS
    /// preflight, one network request with redirects off, the CORS check,
    /// cookies, and cache upkeep. Returns the response for this URL alone.
    fn fetch_hop(
        &self,
        req: &FetchRequest,
        flow: &mut Flow<'_>,
        url: &Url,
        now: u64,
    ) -> Result<Hop, FetchError> {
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

        // HTTP cache lookup (GET / HEAD only).
        let mut revalidation: Option<(CacheEntryId, Option<String>, Option<String>)> = None;
        if matches!(method.as_str(), "GET" | "HEAD")
            && !matches!(req.cache_mode, CacheMode::NoStore | CacheMode::Reload)
        {
            if req.cache_mode == CacheMode::ForceCache {
                if let Some((_, entry)) =
                    lock(&self.shared.cache)
                        .lookup_force_cache(&method, url, &request_headers)
                    && cors_ok(&entry.headers)
                {
                    return Ok(Hop::cached(entry, &method, false));
                }
            } else {
                match lock(&self.shared.cache).lookup(&method, url, &request_headers, now) {
                    CacheLookup::Fresh { id, entry } => {
                        if req.cache_mode == CacheMode::NoCache {
                            if entry.has_validator() {
                                revalidation =
                                    Some((id, entry.etag.clone(), entry.last_modified.clone()));
                            }
                        } else if cors_ok(&entry.headers) {
                            return Ok(Hop::cached(entry, &method, false));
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
                let pre = cors::build_preflight_request(req_origin, url, &method, &flow.headers);
                let mut net_pre = feather_net::Request::new(&pre.method, &pre.url);
                for (k, v) in &pre.headers {
                    net_pre = net_pre.header(k.as_str(), v.as_str());
                }
                // A redirected preflight is not an ok status: it fails.
                let pre_resp = self.transport().send(&net_pre)?;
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
            && let Some(cookie_val) = lock(&self.shared.cookies).cookie_header(url, same_site_context, now)
        {
            wire_headers.push(("Cookie".to_owned(), cookie_val));
        }

        // One request through `feather-net`, which must not follow redirects.
        let mut net_req = feather_net::Request::new(&method, url.href_without_fragment());
        for (k, v) in &wire_headers {
            net_req = net_req.header(k.as_str(), v.as_str());
        }
        if let Some(body) = flow.body {
            net_req = net_req.body(body);
        }
        let net_resp = self.transport().send(&net_req)?;

        // `304 Not Modified` conditional cache revalidation.
        if net_resp.status == 304
            && !caller_had_conditional
            && let Some((entry_id, _, _)) = revalidation
        {
            let refreshed = match lock(&self.shared.cache)
                .revalidate_304(entry_id, &net_resp.headers, now, now)
            {
                RevalidateOutcome::Refreshed(entry) => Some(Hop::cached(entry, &method, true)),
                RevalidateOutcome::Evicted(entry) => Some(Hop {
                    status: entry.status,
                    status_text: reason_phrase(entry.status).to_owned(),
                    body: if method == "HEAD" { Vec::new() } else { entry.body },
                    headers: entry.headers,
                    from_cache: true,
                    revalidated: true,
                }),
                RevalidateOutcome::Missing => None,
            };
            if let Some(refreshed) = refreshed {
                if cors_tainted && let Some(req_origin) = &effective_origin {
                    cors::validate_cors_response(req_origin, req.credentials, &refreshed.headers)?;
                }
                if send_credentials {
                    ingest_set_cookies(&mut lock(&self.shared.cookies), url, &net_resp.headers, now);
                }
                return Ok(refreshed);
            }
        }

        // The CORS check applies to every response, redirects included.
        if cors_tainted && let Some(req_origin) = &effective_origin {
            cors::validate_cors_response(req_origin, req.credentials, &net_resp.headers)?;
        }

        // `Set-Cookie` on this hop belongs to this hop's URL.
        if send_credentials {
            ingest_set_cookies(&mut lock(&self.shared.cookies), url, &net_resp.headers, now);
        }

        // Cache invalidation (unsafe methods) or cache store (GET/HEAD).
        if !cache::is_safe_method(&method) {
            if (200..400).contains(&net_resp.status) {
                lock(&self.shared.cache).invalidate(url);
                // RFC 9111 §4.4: also invalidate same-origin Location / Content-Location.
                for header_name in ["location", "content-location"] {
                    if let Some(raw_loc) = net_resp.header(header_name)
                        && let Ok(loc_url) = url.join(raw_loc)
                        && cors::is_same_origin_url(url, &loc_url)
                    {
                        lock(&self.shared.cache).invalidate(&loc_url);
                    }
                }
            }
        } else if req.cache_mode != CacheMode::NoStore && matches!(method.as_str(), "GET" | "HEAD") {
            lock(&self.shared.cache).store(
                &method,
                url,
                url,
                &request_headers,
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

/// The response for one URL of the chain.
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

/// Fetch "redirect status": 301, 302, 303, 307, 308.
fn is_redirect_status(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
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

/// The caller's view of the last hop.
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

/// [`RedirectMode::Manual`]: a navigation gets the 3xx itself; anything
/// else an opaque-redirect filtered response.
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
    let internal_headers = if tainting == Tainting::Opaque { raw_headers.to_vec() } else { Vec::new() };
    let (headers, opaque) = match tainting {
        Tainting::Cors => (
            cors::filter_exposed_response_headers(raw_headers, credentials),
            false,
        ),
        Tainting::Opaque => (Vec::new(), true),
        Tainting::Basic => (raw_headers.to_vec(), false),
    };
    FetchResponse {
        url,
        status,
        status_text,
        headers,
        body,
        from_cache,
        revalidated,
        opaque,
        cors: tainting == Tainting::Cors,
        url_list,
        opaque_redirect: false,
        internal_headers,
    }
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
}

//! Loading a page and drawing it. [`load`] takes an address and returns
//! the parsed document with its parsed stylesheets and its font files;
//! [`render`] computes styles, lays the page out and paints it.
//!
//! ```no_run
//! let client = feather_net::Client::new("Feather/0.1").unwrap();
//! let page = feather_viewer::load(&client, "https://example.com/").unwrap();
//! println!("{} nodes, {} stylesheets", page.document.node_count(), page.sheets.len());
//! let drawn =
//!     feather_viewer::render(&page, &client, &feather_viewer::RenderOptions::default()).unwrap();
//! drawn.surface.save_png("example.png").unwrap();
//! ```

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use feather_dom::{Document, NodeId, NodeKind, atom};
use feather_encoding::{Encoding, Sniffed};
use feather_fetch::{
    CacheMode, CookieJar, DomainBlocklist, FetchError, Fetcher, HttpCache, PersistError,
};
use feather_net::Client;
use feather_security::{
    CspViolation, MixedContentKind, NavigationDirective, PolicySet, ReferrerPolicy, ResourceKind,
};
use feather_url::Url;
use feather_webcore::{StorageIoError, StorageManager};

mod broker;
mod cdp;
mod fonts;
mod images;
mod interact;
mod memory;
mod pdf;
mod render;
mod resource;
mod script;
mod security;
mod socket;
mod window;
mod worker;

pub use broker::{
    BrokerError, BrokerEventObserver, CdpEvalResult, CompactMemoryResult, ConsoleLogEntry,
    DEFAULT_MAX_FRAME_HEIGHT, DEFAULT_MAX_FRAME_WIDTH, DialogRecord, ExceptionRecord,
    FetchDecision, FetchInterceptHub, FetchPattern, JsEvalResult, MAX_BROKER_FETCH_BODY_BYTES,
    MAX_RESPONSE_BODY_ENTRY_BYTES, MAX_RESPONSE_BODY_TOTAL_BYTES, NavigationHistory,
    NavigationHistoryEntry, NetworkLogEntry, PausedRequestInfo, SandboxedTab, SandboxedTabConfig,
    TabCursor, TabFrameMeta, ValidatedUploadFile, WorkerSecurityStatus,
    build_set_file_input_files_fn_declaration, cdp_eval_result_to_json, cdp_remote_object_to_json,
    parse_cdp_call_arguments, parse_cdp_eval_options, parse_fetch_continue_decision,
    parse_fetch_fail_decision, parse_fetch_fulfill_decision, parse_fetch_patterns,
    paused_request_to_cdp_json, read_validated_upload_files,
};
pub use cdp::{
    CdpViewerHandle, CdpViewerOptions, ViewerCdpBackend, start_cdp_server,
    start_cdp_server_with_options,
};
pub use fonts::{CharacterBlocks, FontFace, FontSource, Slant, font_faces};
pub use images::{MAX_IMAGE_BYTES, MAX_IMAGES, PageImages};
pub use interact::{
    Action, Changes, FormElements, Hit, Interaction, Key, Modifiers, Outcome, Pointer, PointerKind,
    hit_at, key, key_names, may_navigate,
    needs_restyle,
};
pub use memory::{ProcessMemory, process_memory};
pub use pdf::{
    MAX_PDF_COMPRESSED_BYTES, MAX_PDF_PAGES, PdfOptions, PdfWriter, parse_page_ranges,
};
pub use render::{RenderCache, RenderOptions, RenderTiming, Rendered, render, render_with_cache};
pub use resource::{
    FETCHES_AT_ONCE, MAX_FILE_BYTES, Resource, address_of_file, fetch, fetch_all_from, fetch_from,
};
pub use script::{PageScript, SCRIPT_TIME, SETTLE_TIME, ScriptLayout};
pub use security::PageSecurity;
pub use window::{Event, Window, WindowOptions, show, show_session};
pub use worker::run_content_worker;

use crate::render::{render_state, render_with_fetcher};
use crate::resource::{FetcherTransport, ResourceFetcher};
pub use feather_runtime::{
    CdpCallArgument, CdpEvalOptions, CdpEvalOutcome, CdpRemoteObject, GeolocationOverride,
    validate_timezone_id,
};
pub use feather_style::EmulatedMedia;
use crate::security::{
    compute_subresource_referrer, evaluate_subresource_url, extract_page_security, verify_sri,
};

/// Maximum number of URLs kept in a [`BrowserSession`] history stack.
pub const MAX_HISTORY: usize = 1024;

/// Stylesheets beyond this many are not fetched, imported ones included.
pub const MAX_LINKED_SHEETS: usize = 64;

/// How many `@import` rules may lead to a sheet, one inside the other.
pub const MAX_IMPORT_DEPTH: usize = 8;

/// Maximum number of client-side script redirects (`location.replace()`,
/// `location.href = ...`, `location.reload()`) automatically followed during
/// a single page load before stopping to prevent infinite redirect loops.
pub const MAX_CLIENT_REDIRECTS: usize = 5;

/// Font files beyond this many are not fetched.
pub const MAX_FONT_FILES: usize = 32;

/// A font file a page brought with it through `@font-face`.
#[derive(Debug, Clone)]
pub struct LoadedFont {
    /// The family name the page's styles use for it.
    pub family: String,
    pub weight: u16,
    pub slant: Slant,
    /// The file's address after redirects.
    pub url: String,
    /// The file as it arrived. Shared when several rules name one file.
    pub bytes: Arc<[u8]>,
}

/// Which parser reads a page. Browsers decide by the media type the server
/// sends, never by looking at the content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Syntax {
    Html,
    /// XHTML and other XML: `application/xhtml+xml`, `text/xml`, `...+xml`.
    Xml,
}

impl Syntax {
    /// From the media type of a response, lower-cased and without parameters.
    pub fn for_media_type(media_type: Option<&str>) -> Syntax {
        match media_type {
            Some("text/xml" | "application/xml") => Syntax::Xml,
            Some(other) if other.ends_with("+xml") => Syntax::Xml,
            _ => Syntax::Html,
        }
    }

    /// From a file name, the way a web server picks the media type.
    pub fn for_file_name(name: &str) -> Syntax {
        let extension = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
        match extension.as_str() {
            "xht" | "xhtml" | "xml" | "svg" => Syntax::Xml,
            _ => Syntax::Html,
        }
    }
}

/// A page's bytes turned into a tree.
pub struct Parsed {
    pub document: Document,
    pub encoding: Sniffed,
    /// For XML that is not well-formed: where and why. `document` then
    /// holds the tree up to the error, as a browser shows it.
    pub xml_error: Option<String>,
}

/// Decodes and parses a page. `transport_charset` is the `charset` of the
/// `Content-Type` header, if there was one.
pub fn parse_page(bytes: &[u8], transport_charset: Option<&str>, syntax: Syntax) -> Parsed {
    match syntax {
        Syntax::Html => {
            let (text, encoding) = feather_encoding::decode_html(bytes, transport_charset);
            Parsed {
                document: feather_html::parse_document(&text),
                encoding,
                xml_error: None,
            }
        }
        Syntax::Xml => {
            let encoding = feather_encoding::sniff_xml(
                bytes,
                transport_charset,
                feather_xml::detect_encoding(bytes),
            );
            let text = encoding.encoding.decode(bytes);
            // Browsers treat every undeclared entity as an error.
            let options = feather_xml::ParseOptions {
                strict_entities: true,
                ..Default::default()
            };
            let parsed = feather_xml::parse_document_with(&text, &options);
            Parsed {
                document: parsed.document,
                encoding,
                xml_error: parsed.error.map(|error| error.to_string()),
            }
        }
    }
}

/// Where a stylesheet came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SheetSource {
    /// A `<style>` element.
    Inline,
    /// A `<link rel=stylesheet>` or an `<?xml-stylesheet?>` instruction,
    /// with the address after redirects.
    Linked(String),
    /// Brought in by an `@import` rule of another sheet, with the address
    /// after redirects. It comes before the sheet that imports it.
    Imported(String),
}

pub struct Sheet {
    pub source: SheetSource,
    /// The `media` attribute of the element, or the media queries of the
    /// `@import` rule, if there are any.
    pub media: Option<String>,
    /// For an imported sheet: the media of the sheets and the element that
    /// led to it, outermost first. All of them must match as well.
    pub inherited_media: Vec<String>,
    /// For a sheet imported with `layer` or `layer(name)`, or by a sheet
    /// that was: the cascade layer its rules are in (empty for a layer
    /// without a name).
    pub layer: Option<String>,
    /// Length of the stylesheet's text in bytes of UTF-8.
    pub text_bytes: usize,
    pub sheet: feather_css::Stylesheet,
}

impl Sheet {
    /// The sheet as the style system takes it for a window of this size,
    /// or `None` if the sheet does not apply there at all: a sheet reached
    /// through `<link media>` or `@import ... media` applies only where
    /// every one of those conditions holds. The sheet's own condition is
    /// left to the style system, with the address its `url()`s start from.
    pub fn style_ref(
        &self,
        viewport: &feather_style::Viewport,
    ) -> Option<feather_style::SheetRef<'_>> {
        if !self
            .inherited_media
            .iter()
            .all(|media| feather_style::media_matches(media, viewport))
        {
            return None;
        }
        let mut sheet = feather_style::SheetRef::with_media(&self.sheet, self.media.as_deref());
        if let SheetSource::Linked(address) | SheetSource::Imported(address) = &self.source {
            sheet = sheet.with_base(address);
        }
        if let Some(layer) = &self.layer {
            sheet = sheet.in_layer(layer);
        }
        Some(sheet)
    }
}

/// How long each step took.
#[derive(Debug, Clone, Copy, Default)]
pub struct Timing {
    pub fetch: Duration,
    /// Always zero now: decoding is counted in `parse_html`. Kept so that
    /// code written against the earlier loader still compiles.
    pub decode: Duration,
    /// Decoding and parsing the page.
    pub parse_html: Duration,
    /// Fetching and decoding the linked stylesheets, one after another.
    pub fetch_css: Duration,
    /// Parsing every stylesheet.
    pub parse_css: Duration,
    /// Fetching the font files, one after another.
    pub fetch_fonts: Duration,
}

pub struct Page {
    /// The document's address after redirects.
    pub url: Url,
    /// What relative addresses in the page resolve against: `url`, or the
    /// page's `<base href>`.
    pub base: Url,
    pub status: u16,
    pub encoding: Sniffed,
    /// The parser that read the page.
    pub syntax: Syntax,
    /// For an XML page that is not well-formed: where and why.
    pub xml_error: Option<String>,
    /// Size of the page as it came over the network, decompressed.
    pub html_bytes: usize,
    pub document: Document,
    /// In document order.
    pub sheets: Vec<Sheet>,
    /// The fonts of the stylesheets' `@font-face` rules, in rule order.
    /// Rules whose `unicode-range` covers nothing in the page's text are
    /// left out, as are sources in formats the engine cannot read.
    pub fonts: Vec<LoadedFont>,
    /// Stylesheets and fonts that could not be loaded: address and reason.
    pub failed: Vec<(String, String)>,
    /// Document security state (CSP Level 3, Referrer-Policy, and recorded
    /// CSP violations).
    pub security: PageSecurity,
    pub timing: Timing,
    /// The page's scripts, when it was loaded with scripting on (an HTML
    /// page): timers and animation frames go on through it.
    pub script: Option<PageScript>,
    /// Whether this HTML page was loaded with scripting enabled (even when
    /// the page had no `<script>` tags and therefore skipped creating a JS
    /// runtime), so `@media (scripting: enabled)` hides `<noscript>`.
    pub scripting_enabled: bool,
    /// What the page's `<style>` and `<link rel=stylesheet>` elements said
    /// when `sheets` were made ([`sheets_signature`]).
    pub sheets_signature: u64,
}

impl Page {
    /// The document's combined Content Security Policy Level 3 policy set.
    pub fn csp(&self) -> &PolicySet {
        &self.security.csp
    }

    /// The document's effective W3C Referrer Policy.
    pub fn referrer_policy(&self) -> ReferrerPolicy {
        self.security.referrer_policy
    }

    /// CSP violations (enforced and report-only) observed while loading the page.
    pub fn csp_violations(&self) -> &[CspViolation] {
        &self.security.csp_violations
    }
}

#[derive(Debug)]
pub enum LoadError {
    /// The address is not a URL, or not one this engine can fetch.
    Address(String),
    Network(feather_net::Error),
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoadError::Address(reason) => write!(f, "{reason}"),
            LoadError::Network(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for LoadError {}

/// Fetches `address`, parses it, and fetches and parses its stylesheets.
pub fn load(client: &Client, address: &str) -> Result<Page, LoadError> {
    let mut transport = client;
    load_with_fetcher(&mut transport, address, None)
}

/// How a page's scripts run while it loads.
#[derive(Clone, Debug)]
pub struct Scripting {
    pub user_agent: String,
    /// `innerWidth` / `innerHeight`, in CSS pixels.
    pub viewport: (u32, u32),
    /// How long timers may run after `load` before the page is drawn.
    pub settle: Duration,
    /// Policy controlling `window.alert`/`confirm`/`prompt` responses.
    pub dialog_policy: feather_runtime::DialogPolicy,
    /// Optional `Accept-Language` override reflected in `navigator.language`/`languages`.
    pub accept_language: Option<String>,
    /// Optional `navigator.platform` override.
    pub platform: Option<String>,
    /// Emulated CSS media type and user-preference features.
    pub emulated_media: EmulatedMedia,
    /// Optional emulated IANA time zone identifier.
    pub timezone_override: Option<String>,
    /// Optional emulated BCP 47 locale.
    pub locale_override: Option<String>,
    /// Optional emulated geolocation coordinates.
    pub geolocation_override: Option<GeolocationOverride>,
}

impl Default for Scripting {
    fn default() -> Scripting {
        Scripting {
            user_agent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/134.0.0.0 Safari/537.36 Feather/0.1".into(),
            viewport: (1024, 768),
            settle: SETTLE_TIME,
            dialog_policy: feather_runtime::DialogPolicy::default(),
            accept_language: None,
            platform: None,
            emulated_media: EmulatedMedia::DEFAULT,
            timezone_override: None,
            locale_override: None,
            geolocation_override: None,
        }
    }
}

/// Like [`load`], running the page's scripts (HTML pages only): the
/// document is the one the scripts leave once the parser is done, `load`
/// has fired and what falls due within `scripting.settle` has run. The
/// page keeps its scripts in [`Page::script`].
pub fn load_scripted(client: &Client, address: &str, scripting: &Scripting) -> Result<Page, LoadError> {
    let mut transport = client;
    load_with_fetcher(&mut transport, address, Some(scripting))
}

pub(crate) fn load_with_fetcher(
    fetcher: &mut dyn ResourceFetcher,
    address: &str,
    scripting: Option<&Scripting>,
) -> Result<Page, LoadError> {
    let mut current_url =
        Url::parse(address, None).map_err(|_| LoadError::Address("not a valid address".into()))?;
    let mut timing = Timing::default();
    let mut hop = 0usize;

    loop {
        let started = Instant::now();
        // A page is shown whatever status the server answers with; a page in
        // a `data:` address has no status and counts as 200.
        let fetched_doc = fetcher.fetch_document(&current_url)?;
        let status = fetched_doc.status;
        let response = fetched_doc.resource;
        let response_headers = fetched_doc.headers;
        timing.fetch += started.elapsed();
        let url = Url::parse(&response.url, None).unwrap_or(current_url);

        let syntax = Syntax::for_media_type(response.media_type.as_deref());
        let scripting_enabled = scripting.is_some() && syntax == Syntax::Html;
        let cookies_before = if scripting_enabled {
            fetcher
                .session_fetcher()
                .map(|f| f.document_cookie(&url, current_unix_seconds()))
        } else {
            None
        };

        let started = Instant::now();
        let mut script = None;
        let Parsed {
            document,
            encoding,
            xml_error,
        } = match scripting {
            Some(scripting) if syntax == Syntax::Html => {
                let (text, encoding) =
                    feather_encoding::decode_html(&response.body, response.charset.as_deref());
                if !script::needs_runtime(&text) {
                    // Nothing in the page can run script: no runtime, but
                    // parsed as a page with scripting on (`<noscript>` is text).
                    let options = feather_html::ParseOptions {
                        scripting: true,
                        ..feather_html::ParseOptions::default()
                    };
                    Parsed {
                        document: feather_html::parse_document_with(&text, &options).document,
                        encoding,
                        xml_error: None,
                    }
                } else {
                    let network = page_network(
                        fetcher.session_fetcher(),
                        fetcher.local_storage(),
                        &response_headers,
                    );
                    let parsed_script = match fetcher.script_loader(&url, &scripting.user_agent) {
                        Some(loader) => {
                            PageScript::parse_with_loader(&text, &url, scripting, network, loader)
                        }
                        None => PageScript::parse(&text, &url, scripting, network),
                    };
                    match parsed_script {
                        Some((document, page_script)) => {
                            script = Some(page_script);
                            Parsed {
                                document,
                                encoding,
                                xml_error: None,
                            }
                        }
                        None => parse_page(&response.body, response.charset.as_deref(), syntax),
                    }
                }
            }
            _ => parse_page(&response.body, response.charset.as_deref(), syntax),
        };
        timing.parse_html += started.elapsed();

        let mut security = extract_page_security(&response_headers, &document);
        let base = base_url(&document, &url, &mut security);

        // Follow script-initiated client redirects (`location.replace()`,
        // `location.href = ...`, `location.assign()`, `location.reload()`,
        // `window.location = ...`) up to `MAX_CLIENT_REDIRECTS` hops without
        // pushing intermediate redirect stubs onto Back/Forward history.
        if hop < MAX_CLIENT_REDIRECTS
            && let Some(raw_target) = script
                .as_mut()
                .and_then(PageScript::take_navigation_request)
            && let Ok(next_url) = base.join(&raw_target)
            && crate::may_navigate(&url, &next_url)
        {
            let same_url = next_url.href_without_fragment() == url.href_without_fragment();
            let cookies_changed = if same_url {
                let cookies_after = fetcher
                    .session_fetcher()
                    .map(|f| f.document_cookie(&url, current_unix_seconds()));
                cookies_before != cookies_after
            } else {
                false
            };
            if !same_url || cookies_changed {
                fetcher.reset_for_redirect(if same_url {
                    CacheMode::Reload
                } else {
                    CacheMode::Default
                });
                current_url = next_url;
                hop += 1;
                continue;
            }
        }

        // What the page's scripts already did to its sheets.
        let mut document = document;
        let script_epoch = script.as_ref().map_or(0, PageScript::script_sheets_epoch);
        let script_sheets = match script.as_mut() {
            Some(s) if script_epoch != 0 => s.script_sheets(&mut document),
            _ => None,
        };
        let (sheets, mut failed) = collect_sheets(
            fetcher,
            &document,
            syntax,
            &url,
            &base,
            &mut security,
            encoding.encoding,
            &mut timing,
            script_sheets.as_ref(),
        );

        let started = Instant::now();
        let fonts = fetch_fonts(
            fetcher,
            &document,
            &url,
            &base,
            &sheets,
            &mut security,
            &mut failed,
        );
        timing.fetch_fonts = started.elapsed();

        let signature =
            sheets_signature(&document).wrapping_add(script_epoch.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        return Ok(Page {
            url,
            base,
            status,
            encoding,
            syntax,
            xml_error,
            html_bytes: response.body.len(),
            document,
            sheets,
            fonts,
            failed,
            security,
            timing,
            sheets_signature: signature,
            script,
            scripting_enabled,
        });
    }
}

/// What a page's scripts get from the session: its fetcher (cookies,
/// cache), its `localStorage`, and the policies of the document's response headers.
fn page_network(
    fetcher: Option<Fetcher>,
    local_storage: Option<feather_runtime::SharedStorage>,
    headers: &[(String, String)],
) -> feather_runtime::Network {
    let named = |name: &str| -> Vec<String> {
        headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.clone())
            .collect()
    };
    let mut csp: Vec<(String, bool)> = named("content-security-policy")
        .into_iter()
        .map(|v| (v, false))
        .collect();
    csp.extend(
        named("content-security-policy-report-only")
            .into_iter()
            .map(|v| (v, true)),
    );
    feather_runtime::Network {
        fetcher,
        sockets: Some(std::sync::Arc::new(socket::Connector)),
        local_storage: Some(local_storage.unwrap_or_else(socket::local_storage)),
        csp,
        referrer_policy: named("referrer-policy").pop(),
        ..feather_runtime::Network::default()
    }
}

/// Errors returned by [`BrowserSession::load_profile`] and
/// [`BrowserSession::save_profile`].
#[derive(Debug)]
pub enum ProfileError {
    /// Filesystem I/O failure creating or accessing the profile directory.
    Io(std::io::Error),
    /// Saving or loading `cookies.bin` or `cache.bin` failed.
    Fetch(PersistError),
    /// Saving or loading `storage.bin` failed.
    Storage(StorageIoError),
}

impl std::fmt::Display for ProfileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProfileError::Io(err) => write!(f, "profile I/O error: {err}"),
            ProfileError::Fetch(err) => write!(f, "profile fetch state error: {err}"),
            ProfileError::Storage(err) => write!(f, "profile storage error: {err}"),
        }
    }
}

impl std::error::Error for ProfileError {}

impl From<std::io::Error> for ProfileError {
    fn from(err: std::io::Error) -> Self {
        ProfileError::Io(err)
    }
}

impl From<PersistError> for ProfileError {
    fn from(err: PersistError) -> Self {
        ProfileError::Fetch(err)
    }
}

impl From<StorageIoError> for ProfileError {
    fn from(err: StorageIoError) -> Self {
        ProfileError::Storage(err)
    }
}

fn current_unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// Stateful browsing session combining a [`feather_fetch::Fetcher`] (RFC 9111
/// HTTP cache, RFC 6265 cookie jar, tracker [`DomainBlocklist`], and HTTP/2
/// connection pool), per-session `localStorage` ([`StorageManager`]), and a
/// Back/Forward URL history stack.
pub struct BrowserSession {
    fetcher: Fetcher,
    local_storage: feather_runtime::SharedStorage,
    history: Vec<String>,
    cursor: Option<usize>,
    /// Pages run their scripts (on unless turned off).
    scripting: Option<Scripting>,
    cache_disabled: bool,
    extra_headers: Vec<(String, String)>,
}

impl BrowserSession {
    /// Creates a new browsing session with a fresh [`Fetcher`].
    pub fn new(user_agent: &str) -> Result<Self, FetchError> {
        Ok(Self::from_fetcher(Fetcher::new(user_agent)?))
    }

    /// Creates a browsing session wrapping an existing [`feather_net::Client`].
    pub fn from_client(client: Client) -> Self {
        Self::from_fetcher(Fetcher::from_client(client))
    }

    /// Creates a browsing session wrapping an existing [`Fetcher`].
    pub fn from_fetcher(fetcher: Fetcher) -> Self {
        Self::from_shared(fetcher, Arc::new(Mutex::new(StorageManager::new())))
    }

    pub(crate) fn from_shared(
        fetcher: Fetcher,
        local_storage: feather_runtime::SharedStorage,
    ) -> Self {
        Self {
            fetcher,
            local_storage,
            history: Vec::new(),
            cursor: None,
            scripting: Some(Scripting::default()),
            cache_disabled: false,
            extra_headers: Vec::new(),
        }
    }

    /// Disables or re-enables HTTP caching for fetches made by this session.
    pub fn set_cache_disabled(&mut self, disabled: bool) {
        self.cache_disabled = disabled;
    }

    /// Overrides the `User-Agent`, optional `Accept-Language`, and optional
    /// `navigator.platform` for subsequent fetches and script runtimes created
    /// by this session.
    pub fn set_user_agent_override(
        &mut self,
        user_agent: String,
        accept_language: Option<String>,
        platform: Option<String>,
    ) {
        self.extra_headers.retain(|(k, _)| {
            !k.eq_ignore_ascii_case("user-agent") && !k.eq_ignore_ascii_case("accept-language")
        });
        if !user_agent.is_empty()
            && !user_agent
                .bytes()
                .any(|b| b == b'\r' || b == b'\n' || b == 0)
        {
            self.extra_headers
                .push(("User-Agent".to_owned(), user_agent.clone()));
        }
        if let Some(ref lang) = accept_language
            && !lang.is_empty()
            && !lang.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
        {
            self.extra_headers
                .push(("Accept-Language".to_owned(), lang.clone()));
        }
        if let Some(scripting) = self.scripting.as_mut() {
            if !user_agent.is_empty() {
                scripting.user_agent = user_agent;
            }
            scripting.accept_language = accept_language.filter(|s| !s.is_empty());
            scripting.platform = platform.filter(|s| !s.is_empty());
        }
    }

    /// Turns the scripts of the pages this session loads on (with these
    /// settings) or off.
    pub fn set_scripting(&mut self, scripting: Option<Scripting>) {
        self.scripting = scripting;
    }

    pub fn fetcher(&self) -> &Fetcher {
        &self.fetcher
    }

    pub fn fetcher_mut(&mut self) -> &mut Fetcher {
        &mut self.fetcher
    }

    /// Returns this session's shared `localStorage` store.
    pub fn local_storage(&self) -> &feather_runtime::SharedStorage {
        &self.local_storage
    }

    /// Attaches, replaces, or clears an ad/tracker [`DomainBlocklist`] on this
    /// session's underlying [`Fetcher`].
    pub fn set_blocklist(&mut self, blocklist: Option<Arc<DomainBlocklist>>) {
        self.fetcher.set_blocklist(blocklist);
    }

    /// Returns the currently attached [`DomainBlocklist`], if any.
    pub fn blocklist(&self) -> Option<Arc<DomainBlocklist>> {
        self.fetcher.blocklist()
    }

    /// Loads persisted profile state (`cookies.bin`, `cache.bin`, `storage.bin`)
    /// from `dir` into this session. Missing files are treated as empty; corrupt
    /// files return [`ProfileError`].
    pub fn load_profile(&mut self, dir: &Path) -> Result<(), ProfileError> {
        let now = current_unix_seconds();

        let cookies_path = dir.join("cookies.bin");
        let cookie_limits = self.fetcher.cookies().limits();
        match CookieJar::load_from_file_with_limits(&cookies_path, cookie_limits, now) {
            Ok(jar) => {
                *self.fetcher.cookies() = jar;
            }
            Err(PersistError::Io(err)) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(ProfileError::Fetch(err)),
        }

        let cache_path = dir.join("cache.bin");
        let (max_cache_bytes, max_entry_bytes) = {
            let cache = self.fetcher.cache();
            (cache.max_bytes(), cache.max_entry_bytes())
        };
        match HttpCache::load_from_file_with_limits(&cache_path, max_cache_bytes, max_entry_bytes) {
            Ok(cache) => {
                *self.fetcher.cache() = cache;
            }
            Err(PersistError::Io(err)) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(ProfileError::Fetch(err)),
        }

        let storage_path = dir.join("storage.bin");
        match StorageManager::load_from_file(&storage_path) {
            Ok(mgr) => {
                let mut guard = self
                    .local_storage
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                *guard = mgr;
            }
            Err(StorageIoError::Io(err)) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(ProfileError::Storage(err)),
        }

        Ok(())
    }

    /// Atomically persists this session's cookies (`cookies.bin`), HTTP cache
    /// (`cache.bin`), and `localStorage` (`storage.bin`) into `dir`.
    pub fn save_profile(&self, dir: &Path) -> Result<(), ProfileError> {
        std::fs::create_dir_all(dir)?;
        let now = current_unix_seconds();

        {
            let cookies = self.fetcher.cookies();
            cookies.save_to_file(dir.join("cookies.bin"), now)?;
        }
        {
            let cache = self.fetcher.cache();
            cache.save_to_file_at(dir.join("cache.bin"), now)?;
        }
        {
            let storage = self
                .local_storage
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            storage.save_to_file(&dir.join("storage.bin"))?;
        }
        Ok(())
    }

    /// Attaches a fresh [`PageScript`] wired to this session's fetcher and
    /// `localStorage` (used by CDP `Runtime.evaluate` and
    /// `Page.addScriptToEvaluateOnNewDocument` on scriptless HTML pages).
    pub(crate) fn attach_script(
        &self,
        url: &Url,
        scripting: &Scripting,
        forms: feather_forms::FormState,
    ) -> Option<PageScript> {
        let network = page_network(
            Some(self.fetcher.clone()),
            Some(Arc::clone(&self.local_storage)),
            &[],
        );
        PageScript::attach_with_network(url, scripting, forms, Some(network))
    }

    /// The current URL in the history stack, if any page has been navigated to.
    pub fn current_url(&self) -> Option<&str> {
        let idx = self.cursor?;
        self.history.get(idx).map(String::as_str)
    }

    /// All URLs in the history stack, oldest first.
    pub fn history(&self) -> &[String] {
        &self.history
    }

    /// Index of the current entry inside [`history`](Self::history).
    pub fn history_index(&self) -> Option<usize> {
        self.cursor
    }

    /// `true` if [`go_back`](Self::go_back) has a previous entry.
    pub fn can_go_back(&self) -> bool {
        self.cursor.is_some_and(|i| i > 0)
    }

    /// `true` if [`go_forward`](Self::go_forward) has a next entry.
    pub fn can_go_forward(&self) -> bool {
        self.cursor
            .is_some_and(|i| i.saturating_add(1) < self.history.len())
    }

    /// Loads `address` through this session's [`Fetcher`] (HTTP cache + cookies)
    /// without mutating the navigation history stack.
    pub fn load(&mut self, address: &str) -> Result<Page, LoadError> {
        self.load_with_cache_mode(address, CacheMode::Default)
    }

    fn load_with_cache_mode(
        &mut self,
        address: &str,
        cache_mode: CacheMode,
    ) -> Result<Page, LoadError> {
        let effective_mode = if self.cache_disabled {
            CacheMode::NoStore
        } else {
            cache_mode
        };
        let mut transport = FetcherTransport {
            fetcher: &mut self.fetcher,
            cache_mode: effective_mode,
            post: None,
            local_storage: Some(&self.local_storage),
            extra_headers: &self.extra_headers,
        };
        load_with_fetcher(&mut transport, address, self.scripting.as_ref())
    }

    /// Sends a form (HTML 4.10.21.3): a `GET` navigates to the address
    /// with the form's data in its query, a `POST` to a web address sends
    /// the data as the body of the request for the next page (a `POST`
    /// elsewhere navigates to the action address). The page that answers
    /// goes onto the Back stack under its address; going back to it or
    /// reloading it asks for it again with `GET`.
    pub fn submit(&mut self, submission: &feather_forms::FormSubmission) -> Result<Page, LoadError> {
        let (url, post) = interact::submission_request(submission);
        let Some((body, content_type)) = post else {
            return self.navigate(url.href());
        };
        let mut transport = FetcherTransport {
            fetcher: &mut self.fetcher,
            cache_mode: CacheMode::NoStore,
            post: Some((body, content_type)),
            local_storage: Some(&self.local_storage),
            extra_headers: &self.extra_headers,
        };
        let page = load_with_fetcher(&mut transport, url.href(), self.scripting.as_ref())?;
        self.push_history(page.url.href());
        Ok(page)
    }

    fn push_history(&mut self, address: &str) {
        if let Some(idx) = self.cursor {
            self.history.truncate(idx + 1);
        }
        if self.history.len() >= MAX_HISTORY {
            self.history.remove(0);
        }
        self.history.push(address.to_string());
        self.cursor = Some(self.history.len() - 1);
    }

    /// Navigates to `address`, truncating any forward history entries and
    /// pushing the loaded page's final URL onto the Back stack on success.
    pub fn navigate(&mut self, address: &str) -> Result<Page, LoadError> {
        let page = self.load_with_cache_mode(address, CacheMode::Default)?;
        self.push_history(page.url.href());
        Ok(page)
    }

    /// Navigates one step back in history (serving from HTTP cache when fresh).
    /// Returns `None` if already at the oldest entry.
    pub fn go_back(&mut self) -> Option<Result<Page, LoadError>> {
        let current = self.cursor?;
        let target = current.checked_sub(1)?;
        let url = self.history.get(target)?.clone();
        match self.load_with_cache_mode(&url, CacheMode::Default) {
            Ok(page) => {
                self.cursor = Some(target);
                Some(Ok(page))
            }
            Err(err) => Some(Err(err)),
        }
    }

    /// Navigates one step forward in history (serving from HTTP cache when fresh).
    /// Returns `None` if already at the newest entry.
    pub fn go_forward(&mut self) -> Option<Result<Page, LoadError>> {
        let current = self.cursor?;
        let target = current.checked_add(1)?;
        let url = self.history.get(target)?.clone();
        match self.load_with_cache_mode(&url, CacheMode::Default) {
            Ok(page) => {
                self.cursor = Some(target);
                Some(Ok(page))
            }
            Err(err) => Some(Err(err)),
        }
    }

    /// Navigates to the history entry at `index` (serving from HTTP cache when
    /// fresh) without truncating forward history. Returns `None` if `index` is
    /// out of bounds.
    pub fn go_to(&mut self, index: usize) -> Option<Result<Page, LoadError>> {
        let url = self.history.get(index)?.clone();
        match self.load_with_cache_mode(&url, CacheMode::Default) {
            Ok(page) => {
                self.cursor = Some(index);
                Some(Ok(page))
            }
            Err(err) => Some(Err(err)),
        }
    }

    /// Reloads the current URL bypassing HTTP cache lookup (`CacheMode::Reload`).
    /// Returns `None` if no page has been navigated to yet.
    pub fn reload(&mut self) -> Option<Result<Page, LoadError>> {
        let url = self.current_url()?.to_string();
        Some(self.load_with_cache_mode(&url, CacheMode::Reload))
    }

    /// Renders `page`, fetching any subresource pictures through this session's
    /// [`Fetcher`] (HTTP cache + cookies).
    pub fn render(
        &mut self,
        page: &Page,
        options: &RenderOptions,
    ) -> feather_gfx::Result<Rendered> {
        let mut cache = RenderCache::new();
        self.render_with_cache(page, options, &mut cache)
    }

    /// Like [`render`](Self::render), reusing assets across resizes in `cache`.
    pub fn render_with_cache(
        &mut self,
        page: &Page,
        options: &RenderOptions,
        cache: &mut RenderCache,
    ) -> feather_gfx::Result<Rendered> {
        let effective_mode = if self.cache_disabled {
            CacheMode::NoStore
        } else {
            CacheMode::Default
        };
        let mut transport = FetcherTransport {
            fetcher: &mut self.fetcher,
            cache_mode: effective_mode,
            post: None,
            local_storage: Some(&self.local_storage),
            extra_headers: &self.extra_headers,
        };
        render_with_fetcher(page, &mut transport, options, cache)
    }

    /// Like [`render_with_cache`](Self::render_with_cache), for a page
    /// somebody is using: `:hover`, `:active`, `:focus` and the form
    /// pseudo-classes match what `state` says, and form controls show what
    /// was typed, ticked and chosen. `styles`, when given, are taken as the
    /// page's styles (from [`restyle`](Self::restyle) with the same state).
    pub fn render_interactive(
        &mut self,
        page: &Page,
        options: &RenderOptions,
        cache: &mut RenderCache,
        state: &Interaction,
        styles: Option<feather_style::Styles>,
    ) -> feather_gfx::Result<Rendered> {
        let effective_mode = if self.cache_disabled {
            CacheMode::NoStore
        } else {
            CacheMode::Default
        };
        let mut transport = FetcherTransport {
            fetcher: &mut self.fetcher,
            cache_mode: effective_mode,
            post: None,
            local_storage: Some(&self.local_storage),
            extra_headers: &self.extra_headers,
        };
        render_state(page, &mut transport, options, cache, Some(state), styles)
    }

    /// Renders `page` temporarily under `@media print` into a paginated
    /// zero-dependency PDF 1.4 byte stream, restoring script viewport and
    /// emulated media before returning.
    pub fn print_to_pdf(
        &mut self,
        page: &mut Page,
        cache: &mut RenderCache,
        state: &Interaction,
        saved_options: &RenderOptions,
        pdf_options: &PdfOptions,
    ) -> Result<Vec<u8>, String> {
        let effective_mode = if self.cache_disabled {
            CacheMode::NoStore
        } else {
            CacheMode::Default
        };
        let mut transport = FetcherTransport {
            fetcher: &mut self.fetcher,
            cache_mode: effective_mode,
            post: None,
            local_storage: Some(&self.local_storage),
            extra_headers: &self.extra_headers,
        };
        crate::pdf::render_page_to_pdf_bytes(
            page,
            &mut transport,
            cache,
            state,
            saved_options,
            pdf_options,
        )
    }

    /// Fetches and parses `page`'s stylesheets again if script added,
    /// removed or changed a `<style>` or `<link rel=stylesheet>` element.
    /// Returns whether they changed.
    pub fn refresh_sheets(&mut self, page: &mut Page) -> bool {
        let effective_mode = if self.cache_disabled {
            CacheMode::NoStore
        } else {
            CacheMode::Default
        };
        let mut transport = FetcherTransport {
            fetcher: &mut self.fetcher,
            cache_mode: effective_mode,
            post: None,
            local_storage: Some(&self.local_storage),
            extra_headers: &self.extra_headers,
        };
        refresh_sheets_with_fetcher(&mut transport, page)
    }

    /// The styles of `page` with `state`, without laying it out.
    pub fn restyle(
        &mut self,
        page: &Page,
        options: &RenderOptions,
        cache: &mut RenderCache,
        state: &Interaction,
    ) -> feather_gfx::Result<feather_style::Styles> {
        render::restyle(page, options, cache, state)
    }

    /// Brings `drawn` up to date after `changes` to `state`: styles,
    /// layout and paint run again only if the change can show. A change
    /// of hover or press is styled first, and laid out only if the styles
    /// differ. Returns whether `drawn` was drawn again (at scroll 0).
    pub fn refresh(
        &mut self,
        page: &Page,
        drawn: &mut Rendered,
        options: &RenderOptions,
        cache: &mut RenderCache,
        state: &Interaction,
        changes: Changes,
    ) -> feather_gfx::Result<bool> {
        if !needs_restyle(changes, &drawn.styles) {
            return Ok(false);
        }
        let mut styles = None;
        if !changes.forms && !changes.focus {
            let fresh = self.restyle(page, options, cache, state)?;
            if fresh.same_as(&drawn.styles) {
                // Keep what the new styles depend on.
                drawn.styles = fresh;
                return Ok(false);
            }
            styles = Some(fresh);
        }
        *drawn = self.render_interactive(page, options, cache, state, styles)?;
        Ok(true)
    }
}

pub(crate) fn refresh_sheets_with_fetcher(
    fetcher: &mut dyn ResourceFetcher,
    page: &mut Page,
) -> bool {
    let epoch = page
        .script
        .as_ref()
        .map_or(0, PageScript::script_sheets_epoch);
    let signature =
        sheets_signature(&page.document).wrapping_add(epoch.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    if signature == page.sheets_signature {
        return false;
    }
    page.sheets_signature = signature;
    let script_sheets = match page.script.as_mut() {
        Some(script) if epoch != 0 => script.script_sheets(&mut page.document),
        _ => None,
    };
    let (sheets, failed) = collect_sheets(
        fetcher,
        &page.document,
        page.syntax,
        &page.url,
        &page.base,
        &mut page.security,
        page.encoding.encoding,
        &mut page.timing,
        script_sheets.as_ref(),
    );
    page.sheets = sheets;
    page.failed = failed;
    true
}

/// Walks `node` and its DOM ancestors looking for an HTML `<a href="...">` (or
/// `<area href="...">`) element and returns its trimmed non-empty `href`.
pub fn link_href_of(document: &Document, mut node: NodeId) -> Option<&str> {
    let mut guard = document.node_count().saturating_add(1);
    while guard > 0 {
        guard -= 1;
        if (document.is_html_element(node, atom::A) || document.is_html_element(node, atom::AREA))
            && let Some(href) = document.attribute(node, atom::HREF)
        {
            let trimmed = href.trim();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
        node = document.parent(node)?;
    }
    None
}

/// Hit-tests `layout` at viewport CSS coordinates `(x, y)` (with main `scroll`
/// and per-container `container_scrolls`), walks DOM ancestors for `<a href>`,
/// and resolves the link target against `page.base`.
pub fn find_link_at(
    page: &Page,
    layout: &feather_layout::Page,
    x: f32,
    y: f32,
    scroll: (f32, f32),
    container_scrolls: &[(NodeId, (f32, f32))],
) -> Option<Url> {
    let hit = layout.hit_test_with_scrolls(x, y, scroll, container_scrolls)?;
    let href = link_href_of(&page.document, hit)?;
    page.base.join(href).ok()
}

/// Where a stylesheet stands: what was said about it by whatever asked
/// for it.
#[derive(Clone, Default)]
struct SheetContext {
    media: Option<String>,
    inherited_media: Vec<String>,
    layer: Option<String>,
    nonce: Option<String>,
    integrity: Option<String>,
    referrer_policy: Option<ReferrerPolicy>,
}

/// Collects a page's stylesheets in the order the cascade wants them.
struct SheetLoader<'a> {
    fetcher: &'a mut dyn ResourceFetcher,
    page_url: &'a Url,
    security: &'a mut PageSecurity,
    document_encoding: &'static Encoding,
    sheets: Vec<Sheet>,
    failed: Vec<(String, String)>,
    timing: &'a mut Timing,
    /// Stylesheets fetched or tried so far.
    fetched: usize,
    /// Answers already here, by `(address, referer)`: each is taken once.
    ready: HashMap<(String, Option<String>), Result<Resource, String>>,
}

impl SheetLoader<'_> {
    /// Fetches the stylesheet at `href` and adds it with everything it
    /// imports. `chain` holds the addresses of the sheets whose `@import`
    /// rules led here.
    fn fetch(&mut self, base: &Url, href: &str, context: SheetContext, chain: &mut Vec<String>) {
        let mut fail = |reason: &str| self.failed.push((href.to_string(), reason.to_string()));
        let Ok(raw_address) = base.join(href) else {
            return fail("not a valid address");
        };
        let check = evaluate_subresource_url(
            self.security,
            self.page_url,
            &raw_address,
            ResourceKind::Style,
            MixedContentKind::Style,
            context.nonce.as_deref(),
            context.integrity.as_deref(),
        );
        self.security.csp_violations.extend(check.violations);
        if !check.allowed {
            return fail(
                check
                    .block_reason
                    .unwrap_or("blocked by Content-Security-Policy"),
            );
        }
        let address = check.url;
        let key = address.href_without_fragment().to_string();
        // A sheet that imports itself, directly or through others, is
        // taken once.
        if chain.contains(&key) {
            return;
        }
        if chain.len() >= MAX_IMPORT_DEPTH {
            return fail("imported too many sheets deep");
        }
        self.fetched += 1;
        if self.fetched > MAX_LINKED_SHEETS {
            return fail("too many stylesheets");
        }
        let referer = compute_subresource_referrer(
            self.security.referrer_policy,
            context.referrer_policy,
            self.page_url,
            &address,
        );
        let started = Instant::now();
        let response = match self.ready.remove(&(key.clone(), referer.clone())) {
            Some(response) => response,
            None => self
                .fetcher
                .fetch_subresource(base, &address, referer.as_deref()),
        };
        self.timing.fetch_css += started.elapsed();
        let response = match response {
            Ok(response) => response,
            Err(reason) => return fail(&reason),
        };
        if !self.security.csp.is_empty()
            && response.url != address.href_without_fragment()
            && let Ok(final_url) = Url::parse(&response.url, None)
        {
            let redirect_check = evaluate_subresource_url(
                self.security,
                self.page_url,
                &final_url,
                ResourceKind::Style,
                MixedContentKind::Style,
                context.nonce.as_deref(),
                context.integrity.as_deref(),
            );
            self.security
                .csp_violations
                .extend(redirect_check.violations);
            if !redirect_check.allowed {
                return fail(
                    redirect_check
                        .block_reason
                        .unwrap_or("blocked by Content-Security-Policy"),
                );
            }
        }
        if !verify_sri(context.integrity.as_deref(), &response.body) {
            return fail("failed Subresource Integrity check");
        }
        let css = decode_css(
            &response.body,
            response.charset.as_deref(),
            self.document_encoding,
        );
        // Addresses in the sheet are relative to where it really came from.
        let sheet_base = Url::parse(&response.url, None).unwrap_or(address);
        let source = if chain.is_empty() {
            SheetSource::Linked(response.url)
        } else {
            SheetSource::Imported(response.url)
        };
        chain.push(key);
        self.add(css, source, &sheet_base, context, chain);
        chain.pop();
    }

    /// Parses a stylesheet, fetches what it imports, and adds it after
    /// those: the rules of an imported sheet come before the rules of the
    /// sheet that imports it.
    fn add(
        &mut self,
        css: String,
        source: SheetSource,
        base: &Url,
        context: SheetContext,
        chain: &mut Vec<String>,
    ) {
        let started = Instant::now();
        let sheet = feather_css::parse_stylesheet(&css);
        self.timing.parse_css += started.elapsed();
        for import in feather_style::imports(&sheet) {
            if import
                .supports
                .as_deref()
                .is_some_and(|condition| !feather_style::supports(condition))
            {
                continue;
            }
            let layer = match (&context.layer, import.layer) {
                (Some(outer), Some(inner)) if !outer.is_empty() && !inner.is_empty() => {
                    Some(format!("{outer}.{inner}"))
                }
                (_, Some(inner)) => Some(inner),
                (outer, None) => outer.clone(),
            };
            let imported = SheetContext {
                media: import.media,
                inherited_media: context
                    .inherited_media
                    .iter()
                    .chain(&context.media)
                    .cloned()
                    .collect(),
                layer,
                nonce: None,
                integrity: None,
                referrer_policy: None,
            };
            if chain.is_empty() {
                // An inline sheet has no address of its own to guard
                // against; give the chain a place for it.
                chain.push(String::new());
                self.fetch(base, &import.url, imported, chain);
                chain.pop();
            } else {
                self.fetch(base, &import.url, imported, chain);
            }
        }
        self.sheets.push(Sheet {
            source,
            media: context.media,
            inherited_media: context.inherited_media,
            layer: context.layer,
            text_bytes: css.len(),
            sheet,
        });
    }
}

/// Fetches the font files the stylesheets declare and the page's text may
/// need. For each rule the first source that can be fetched is taken.
fn fetch_fonts(
    fetcher: &mut dyn ResourceFetcher,
    document: &Document,
    page_url: &Url,
    base: &Url,
    sheets: &[Sheet],
    security: &mut PageSecurity,
    failed: &mut Vec<(String, String)>,
) -> Vec<LoadedFont> {
    let faces: Vec<(FontFace, Url)> = sheets
        .iter()
        .flat_map(|sheet| {
            // Addresses in a stylesheet are relative to the stylesheet.
            let sheet_base = match &sheet.source {
                SheetSource::Linked(address) | SheetSource::Imported(address) => {
                    Url::parse(address, None).ok()
                }
                SheetSource::Inline => None,
            };
            let sheet_base = sheet_base.unwrap_or_else(|| base.clone());
            font_faces(&sheet.sheet)
                .into_iter()
                .map(move |face| (face, sheet_base.clone()))
        })
        .collect();
    if faces.is_empty() {
        return Vec::new();
    }
    let mut blocks = CharacterBlocks::new();
    for node in descendants(document, document.root()) {
        if let Some(text) = document.text(node) {
            blocks.add(text);
        }
    }

    // The first source the engine can read of every face the page may
    // need, fetched several at a time (skipping any blocked by CSP or Mixed
    // Content). The loop below takes the answers from here, and fetches by
    // itself only the later sources of a face whose first one failed.
    let mut first: Vec<(&Url, Url, Option<String>)> = Vec::new();
    for (face, sheet_base) in &faces {
        if !blocks.may_need(face) {
            continue;
        }
        let source = face
            .sources
            .iter()
            .filter(|source| source.is_usable())
            .find_map(|source| match source {
                FontSource::Url { url, .. } => Some(url),
                FontSource::Local(_) => None,
            });
        if let Some(url) = source
            && let Ok(raw_address) = sheet_base.join(url)
            && first.len() < MAX_FONT_FILES
        {
            let check = evaluate_subresource_url(
                security,
                page_url,
                &raw_address,
                ResourceKind::Font,
                MixedContentKind::Font,
                None,
                None,
            );
            if !check.allowed {
                continue;
            }
            let address = check.url;
            if !first
                .iter()
                .any(|(_, known, _)| known.href_without_fragment() == address.href_without_fragment())
            {
                let referer =
                    compute_subresource_referrer(security.referrer_policy, None, page_url, &address);
                first.push((sheet_base, address, referer));
            }
        }
    }
    let requests: Vec<(&Url, &Url, Option<&str>)> = first
        .iter()
        .map(|(from, address, referer)| (*from, address, referer.as_deref()))
        .collect();
    let mut ready: HashMap<String, Result<Resource, String>> = first
        .iter()
        .map(|(_, address, _)| address.href_without_fragment().to_string())
        .zip(fetcher.fetch_subresources(&requests))
        .collect();

    let mut fonts = Vec::new();
    // Files already fetched, by address: several rules may name one file.
    let mut fetched: HashMap<String, (String, Arc<[u8]>)> = HashMap::new();
    for (face, sheet_base) in faces {
        if !blocks.may_need(&face) {
            continue;
        }
        for source in face.sources.iter().filter(|source| source.is_usable()) {
            let FontSource::Url { url, .. } = source else {
                continue;
            };
            let Ok(raw_address) = sheet_base.join(url) else {
                failed.push((url.clone(), "not a valid address".into()));
                continue;
            };
            let check = evaluate_subresource_url(
                security,
                page_url,
                &raw_address,
                ResourceKind::Font,
                MixedContentKind::Font,
                None,
                None,
            );
            security.csp_violations.extend(check.violations);
            if !check.allowed {
                failed.push((
                    url.clone(),
                    check
                        .block_reason
                        .unwrap_or("blocked by Content-Security-Policy")
                        .into(),
                ));
                continue;
            }
            let address = check.url;
            let key = address.href_without_fragment().to_string();
            if !fetched.contains_key(&key) {
                if fetched.len() >= MAX_FONT_FILES {
                    failed.push((url.clone(), "too many font files".into()));
                    continue;
                }
                let referer = compute_subresource_referrer(
                    security.referrer_policy,
                    None,
                    page_url,
                    &address,
                );
                let response = match ready.remove(&key) {
                    Some(response) => response,
                    None => fetcher.fetch_subresource(&sheet_base, &address, referer.as_deref()),
                };
                match response {
                    Ok(response) => {
                        fetched.insert(key.clone(), (response.url, response.body.into()));
                    }
                    Err(reason) => {
                        failed.push((url.clone(), reason));
                        continue;
                    }
                }
            }
            let (final_url, bytes) = &fetched[&key];
            fonts.push(LoadedFont {
                family: face.family.clone(),
                weight: face.weight,
                slant: face.slant,
                url: final_url.clone(),
                bytes: Arc::clone(bytes),
            });
            break;
        }
    }
    fonts
}

/// Every element of the document in tree order. Walks with the sibling and
/// parent links, so a deep tree costs no stack.
pub fn elements(document: &Document) -> impl Iterator<Item = NodeId> + '_ {
    descendants(document, document.root()).filter(|&node| document.kind(node) == NodeKind::Element)
}

/// Every node below `root` in tree order.
pub fn descendants(document: &Document, root: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    let mut next = document.first_child(root);
    std::iter::from_fn(move || {
        let current = next?;
        next = document.first_child(current).or_else(|| {
            let mut at = current;
            loop {
                if at == root {
                    return None;
                }
                if let Some(sibling) = document.next_sibling(at) {
                    return Some(sibling);
                }
                at = document.parent(at)?;
            }
        });
        Some(current)
    })
}

/// The text of every text node below `node`, joined.
pub fn text_content(document: &Document, node: NodeId) -> String {
    descendants(document, node)
        .filter_map(|child| document.text(child))
        .collect()
}

/// The text of the first `<title>`, with white space collapsed.
pub fn title(document: &Document) -> Option<String> {
    let title = elements(document).find(|&node| document.is_html_element(node, atom::TITLE))?;
    let text = text_content(document, title);
    Some(text.split_ascii_whitespace().collect::<Vec<_>>().join(" "))
}

/// The address relative URLs resolve against: the first `<base href>` that
/// parses (and is permitted by CSP `base-uri`), or the document's own address.
fn base_url(document: &Document, url: &Url, security: &mut PageSecurity) -> Url {
    let candidate = elements(document)
        .filter(|&node| document.is_html_element(node, atom::BASE))
        .find_map(|node| url.join(document.attribute(node, atom::HREF)?).ok())
        // A page from the network cannot make its addresses start from
        // the files of this machine.
        .filter(|base| base.scheme() != "file" || url.scheme() == "file");
    let Some(candidate) = candidate else {
        return url.clone();
    };
    let decision = security
        .csp
        .check_navigation(NavigationDirective::BaseUri, &candidate, url);
    let allowed = decision.is_allowed();
    security.csp_violations.extend(decision.violations);
    if allowed {
        candidate
    } else {
        url.clone()
    }
}

/// The `href` of a `<link>` that asks for a stylesheet to be applied.
fn stylesheet_link(document: &Document, node: NodeId) -> Option<&str> {
    if !document.is_html_element(node, atom::LINK) || document.has_attribute(node, atom::DISABLED) {
        return None;
    }
    let rel = document.attribute(node, atom::REL)?;
    let has = |word: &str| {
        rel.split_ascii_whitespace()
            .any(|token| token.eq_ignore_ascii_case(word))
    };
    if !has("stylesheet") || has("alternate") {
        return None;
    }
    document
        .attribute(node, atom::HREF)
        .filter(|href| !href.is_empty())
}

/// The stylesheets an XML document asks for with `<?xml-stylesheet?>`
/// instructions before its root element: address and `media`.
fn stylesheet_instructions(document: &Document) -> Vec<(String, Option<String>)> {
    let mut found = Vec::new();
    let mut node = document.first_child(document.root());
    while let Some(current) = node {
        node = document.next_sibling(current);
        if document.kind(current) == NodeKind::Element {
            break;
        }
        let Some(instruction) = document.processing_instruction(current) else {
            continue;
        };
        if &*instruction.target != "xml-stylesheet" {
            continue;
        }
        let attributes = pseudo_attributes(&instruction.data);
        let value = |name: &str| {
            attributes
                .iter()
                .find(|(known, _)| known == name)
                .map(|(_, value)| value.as_str())
        };
        let is_css = value("type").is_none_or(|kind| {
            let essence = kind.split(';').next().unwrap_or("").trim();
            essence.is_empty() || essence.eq_ignore_ascii_case("text/css")
        });
        match value("href") {
            Some(href) if is_css && !href.is_empty() && value("alternate") != Some("yes") => {
                found.push((href.to_string(), value("media").map(str::to_string)));
            }
            _ => {}
        }
    }
    found
}

/// The `name="value"` pairs of a processing instruction's data, with the
/// five predefined entities and numeric character references decoded.
/// Anything that does not fit the pattern ends the list.
pub fn pseudo_attributes(data: &str) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    let mut rest = data.trim_start();
    while !rest.is_empty() {
        let Some((name, after)) = rest.split_once('=') else {
            break;
        };
        let after = after.trim_start();
        let Some(quote) = after
            .chars()
            .next()
            .filter(|quote| matches!(quote, '"' | '\''))
        else {
            break;
        };
        let Some((value, remaining)) = after[1..].split_once(quote) else {
            break;
        };
        pairs.push((name.trim().to_string(), decode_references(value)));
        rest = remaining.trim_start();
    }
    pairs
}

fn decode_references(value: &str) -> String {
    let mut decoded = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(start) = rest.find('&') {
        decoded.push_str(&rest[..start]);
        rest = &rest[start..];
        let known = rest.find(';').and_then(|end| {
            let name = &rest[1..end];
            let character = match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ => {
                    let number = name.strip_prefix('#')?;
                    let (digits, radix) = match number.strip_prefix('x') {
                        Some(hex) => (hex, 16),
                        None => (number, 10),
                    };
                    // Digits only: `from_str_radix` would also take a sign.
                    if !digits.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
                        return None;
                    }
                    let code = u32::from_str_radix(digits, radix).ok()?;
                    char::from_u32(code)
                }
            };
            character.map(|character| (character, end + 1))
        });
        match known {
            Some((character, length)) => {
                decoded.push(character);
                rest = &rest[length..];
            }
            None => {
                decoded.push('&');
                rest = &rest[1..];
            }
        }
    }
    decoded.push_str(rest);
    decoded
}

/// CSS Syntax section 3.2: a byte-order mark, then the HTTP charset, then a
/// leading `@charset "...";`, then the encoding of the referring document.
pub fn decode_css(
    bytes: &[u8],
    transport_charset: Option<&str>,
    document_encoding: &'static Encoding,
) -> String {
    let declared = || {
        let rest = bytes.strip_prefix(b"@charset \"")?;
        let end = rest.iter().take(1024).position(|&byte| byte == b'"')?;
        if !rest[end..].starts_with(b"\";") {
            return None;
        }
        let encoding = Encoding::for_label_bytes(&rest[..end])?;
        // The rule itself was readable as ASCII, so it is not UTF-16.
        Some(match encoding.name() {
            "UTF-16BE" | "UTF-16LE" => Encoding::utf8(),
            _ => encoding,
        })
    };
    transport_charset
        .and_then(Encoding::for_label)
        .or_else(declared)
        .unwrap_or(document_encoding)
        .decode(bytes)
}

/// Fetches and parses the page's stylesheets, in document order: XML
/// stylesheet instructions, then the `<style>` and `<link rel=stylesheet>`
/// elements (with what they import). Returns the sheets and what failed.
#[allow(clippy::too_many_arguments)]
fn collect_sheets(
    fetcher: &mut dyn ResourceFetcher,
    document: &Document,
    syntax: Syntax,
    url: &Url,
    base: &Url,
    security: &mut PageSecurity,
    document_encoding: &'static Encoding,
    timing: &mut Timing,
    script: Option<&feather_runtime::ScriptSheets>,
) -> (Vec<Sheet>, Vec<(String, String)>) {
    // What script made of an owner's sheet (CSSOM).
    let changed = |node: NodeId| script.and_then(|s| s.overrides.iter().find(|o| o.owner == node));
    // What the page asks for, in document order: XML stylesheet
    // instructions come before the root element, so before everything else.
    enum Wanted<'a> {
        Inline {
            node: NodeId,
            nonce: Option<String>,
        },
        Linked {
            href: &'a str,
            nonce: Option<String>,
            integrity: Option<String>,
            referrer_policy: Option<ReferrerPolicy>,
        },
        /// Rules script wrote (`insertRule`, `replaceSync`, ...).
        Script(String),
    }
    let instructions = match syntax {
        Syntax::Xml => stylesheet_instructions(document),
        Syntax::Html => Vec::new(),
    };
    let from_instructions = instructions.iter().map(|(href, media)| {
        (
            Wanted::Linked {
                href,
                nonce: None,
                integrity: None,
                referrer_policy: None,
            },
            media.clone(),
        )
    });
    let from_elements = elements(document).filter_map(|node| {
        let change = changed(node);
        if change.is_some_and(|c| c.disabled) {
            return None;
        }
        if let Some(text) = change.and_then(|c| c.text.clone()) {
            let media = change
                .and_then(|c| c.media.clone())
                .or_else(|| document.attribute(node, atom::MEDIA).map(str::to_string));
            return Some((Wanted::Script(text), media));
        }
        let wanted = if document.is_html_element(node, atom::STYLE) {
            Wanted::Inline {
                node,
                nonce: document.attribute(node, atom::NONCE).map(str::to_string),
            }
        } else {
            Wanted::Linked {
                href: stylesheet_link(document, node)?,
                nonce: document.attribute(node, atom::NONCE).map(str::to_string),
                integrity: document
                    .attribute(node, atom::INTEGRITY)
                    .map(str::to_string),
                referrer_policy: document
                    .attribute(node, atom::REFERRERPOLICY)
                    .and_then(ReferrerPolicy::parse_token),
            }
        };
        let media = change
            .and_then(|c| c.media.clone())
            .or_else(|| document.attribute(node, atom::MEDIA).map(str::to_string));
        Some((wanted, media))
    });

    let wanted: Vec<(Wanted, Option<String>)> = from_instructions.chain(from_elements).collect();

    // The linked sheets are fetched several at a time before any is
    // parsed (skipping any URL already blocked by CSP or Mixed Content).
    // What they import is fetched as it is found.
    let mut linked: Vec<(Url, Option<String>)> = Vec::new();
    for (wanted, _) in &wanted {
        if let Wanted::Linked {
            href,
            nonce,
            integrity,
            referrer_policy,
        } = wanted
            && let Ok(raw_address) = base.join(href)
            && linked.len() < MAX_LINKED_SHEETS
        {
            let check = evaluate_subresource_url(
                security,
                url,
                &raw_address,
                ResourceKind::Style,
                MixedContentKind::Style,
                nonce.as_deref(),
                integrity.as_deref(),
            );
            if !check.allowed {
                continue;
            }
            let address = check.url;
            let referer = compute_subresource_referrer(
                security.referrer_policy,
                *referrer_policy,
                url,
                &address,
            );
            if !linked.iter().any(|(known, known_ref)| {
                known.href_without_fragment() == address.href_without_fragment()
                    && *known_ref == referer
            }) {
                linked.push((address, referer));
            }
        }
    }
    let started = Instant::now();
    let requests: Vec<(&Url, &Url, Option<&str>)> = linked
        .iter()
        .map(|(address, referer)| (base, address, referer.as_deref()))
        .collect();
    let ready: HashMap<(String, Option<String>), Result<Resource, String>> = linked
        .iter()
        .map(|(address, referer)| (address.href_without_fragment().to_string(), referer.clone()))
        .zip(fetcher.fetch_subresources(&requests))
        .collect();
    timing.fetch_css += started.elapsed();

    let mut loader = SheetLoader {
        fetcher,
        page_url: url,
        security,
        document_encoding,
        sheets: Vec::new(),
        failed: Vec::new(),
        timing,
        fetched: 0,
        ready,
    };
    for (wanted, media) in wanted {
        match wanted {
            Wanted::Inline { node, nonce } => {
                let css = text_content(document, node);
                let decision = loader.security.csp.check_inline_style(
                    loader.page_url,
                    css.as_bytes(),
                    nonce.as_deref(),
                    false,
                );
                let allowed = decision.is_allowed();
                loader.security.csp_violations.extend(decision.violations);
                if !allowed {
                    loader.failed.push((
                        "inline <style>".into(),
                        "blocked by Content-Security-Policy".into(),
                    ));
                    continue;
                }
                let context = SheetContext {
                    media,
                    ..SheetContext::default()
                };
                loader.add(css, SheetSource::Inline, base, context, &mut Vec::new());
            }
            Wanted::Linked {
                href,
                nonce,
                integrity,
                referrer_policy,
            } => {
                let context = SheetContext {
                    media,
                    nonce,
                    integrity,
                    referrer_policy,
                    ..SheetContext::default()
                };
                loader.fetch(base, href, context, &mut Vec::new());
            }
            Wanted::Script(text) => {
                let context = SheetContext {
                    media,
                    ..SheetContext::default()
                };
                loader.add(text, SheetSource::Inline, base, context, &mut Vec::new());
            }
        }
    }
    // The document's adopted sheets come after all of its own.
    for (text, media) in script.map(|s| s.adopted.as_slice()).unwrap_or_default() {
        let context = SheetContext {
            media: media.clone(),
            ..SheetContext::default()
        };
        loader.add(text.clone(), SheetSource::Inline, base, context, &mut Vec::new());
    }
    let SheetLoader {
        sheets, failed, ..
    } = loader;
    (sheets, failed)
}

/// A hash of what decides the page's stylesheets: each `<style>`
/// element's text and each `<link>` element's `rel`, `href` and `media`,
/// in document order.
pub fn sheets_signature(document: &Document) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for node in elements(document) {
        if document.is_html_element(node, atom::STYLE) {
            node.get().hash(&mut hasher);
            text_content(document, node).hash(&mut hasher);
            document.attribute(node, atom::MEDIA).hash(&mut hasher);
        } else if document.is_html_element(node, atom::LINK) {
            node.get().hash(&mut hasher);
            document.attribute(node, atom::REL).hash(&mut hasher);
            document.attribute(node, atom::HREF).hash(&mut hasher);
            document.attribute(node, atom::MEDIA).hash(&mut hasher);
        }
    }
    hasher.finish()
}

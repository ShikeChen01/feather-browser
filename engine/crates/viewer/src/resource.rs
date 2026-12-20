//! Getting the bytes behind an address: over HTTP, out of the address
//! itself when it is a `data:` URL, or from a file of this machine.

use std::path::{Path, PathBuf};

use feather_fetch::{CacheMode, CredentialsMode, FetchError, FetchRequest, Fetcher, RequestMode};
use feather_net::Client;
use feather_url::Url;

use crate::LoadError;

/// The largest file read from this machine.
pub const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// How many addresses are fetched at the same time. Browsers open six
/// connections to a server.
pub const FETCHES_AT_ONCE: usize = 6;

/// What an address led to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resource {
    /// The address after redirects (a `data:` URL is returned as given).
    pub url: String,
    /// The media type, lower-cased and without parameters, if one was sent.
    pub media_type: Option<String>,
    /// The `charset` parameter of the media type, lower-cased.
    pub charset: Option<String>,
    pub body: Vec<u8>,
}

/// Top-level document response including HTTP headers needed for document
/// security policy extraction (CSP, Referrer-Policy).
pub(crate) struct FetchedDocument {
    pub status: u16,
    pub resource: Resource,
    pub headers: Vec<(String, String)>,
}

/// Internal transport abstraction shared between stateless [`Client`] calls
/// (`load`/`render`) and stateful [`crate::BrowserSession`] calls backed by
/// [`feather_fetch::Fetcher`] (HTTP cache + cookies).
pub(crate) trait ResourceFetcher {
    /// Fetches a top-level document. Any HTTP status code is returned as `Ok`.
    fn fetch_document(&mut self, url: &Url) -> Result<FetchedDocument, LoadError>;

    /// Fetches a subresource (stylesheet, font, image) requested by `from`,
    /// attaching `referer` as the HTTP `Referer` header when present.
    fn fetch_subresource(
        &mut self,
        from: &Url,
        url: &Url,
        referer: Option<&str>,
    ) -> Result<Resource, String>;

    /// Fetches multiple subresources, returning results in input order.
    fn fetch_subresources(
        &mut self,
        wanted: &[(&Url, &Url, Option<&str>)],
    ) -> Vec<Result<Resource, String>> {
        wanted
            .iter()
            .map(|(from, url, referer)| self.fetch_subresource(from, url, *referer))
            .collect()
    }

    /// The session's fetcher (its cookie jar and cache), for the page's
    /// scripts; `None` for a bare client.
    fn session_fetcher(&self) -> Option<Fetcher> {
        None
    }

    /// The session's shared `localStorage`, if this fetcher belongs to a
    /// stateful [`crate::BrowserSession`] or sandboxed content worker.
    fn local_storage(&self) -> Option<feather_runtime::SharedStorage> {
        None
    }

    /// Optional custom script loader (used by the sandboxed content worker so
    /// external `<script src>` fetches proxy over broker IPC without needing a
    /// direct network client).
    fn script_loader(
        &self,
        _page: &Url,
        _user_agent: &str,
    ) -> Option<Box<dyn feather_runtime::ScriptLoader>> {
        None
    }

    /// Switches subsequent document fetches to a plain `GET` with `cache_mode`
    /// (used when following a script-initiated client redirect such as
    /// `location.replace(...)` after an initial load or `POST` submission).
    fn reset_for_redirect(&mut self, _cache_mode: CacheMode) {}
}

impl ResourceFetcher for &Client {
    fn fetch_document(&mut self, url: &Url) -> Result<FetchedDocument, LoadError> {
        match url.scheme() {
            "http" | "https" => {
                let response = self
                    .get(url.href_without_fragment())
                    .map_err(LoadError::Network)?;
                let status = response.status;
                let media_type = response.media_type();
                let charset = response.charset();
                let headers = response.headers;
                let resource = Resource {
                    media_type,
                    charset,
                    url: response.url,
                    body: response.body,
                };
                Ok(FetchedDocument {
                    status,
                    resource,
                    headers,
                })
            }
            _ => Ok(FetchedDocument {
                status: 200,
                resource: fetch(self, url).map_err(LoadError::Address)?,
                headers: Vec::new(),
            }),
        }
    }

    fn fetch_subresource(
        &mut self,
        from: &Url,
        url: &Url,
        referer: Option<&str>,
    ) -> Result<Resource, String> {
        fetch_from_with_referer(self, from, url, referer)
    }

    fn fetch_subresources(
        &mut self,
        wanted: &[(&Url, &Url, Option<&str>)],
    ) -> Vec<Result<Resource, String>> {
        fetch_all_from_with_referer(self, wanted)
    }
}

/// [`ResourceFetcher`] adapter driving requests through a stateful
/// [`feather_fetch::Fetcher`] (RFC 9111 HTTP cache + RFC 6265 cookies).
pub(crate) struct FetcherTransport<'a> {
    pub fetcher: &'a mut Fetcher,
    pub cache_mode: CacheMode,
    /// The document is asked for with `POST` and this body and media type
    /// (a form being sent); subresources are always `GET`.
    pub post: Option<(&'a [u8], &'a str)>,
    /// Session-scoped `localStorage` shared across pages in the same
    /// [`crate::BrowserSession`].
    pub local_storage: Option<&'a feather_runtime::SharedStorage>,
    /// Optional per-session override headers (e.g. `User-Agent`, `Accept-Language`).
    pub extra_headers: &'a [(String, String)],
}

impl ResourceFetcher for FetcherTransport<'_> {
    fn session_fetcher(&self) -> Option<Fetcher> {
        Some(self.fetcher.clone())
    }

    fn local_storage(&self) -> Option<feather_runtime::SharedStorage> {
        self.local_storage.map(std::sync::Arc::clone)
    }

    fn reset_for_redirect(&mut self, cache_mode: CacheMode) {
        self.post = None;
        self.cache_mode = cache_mode;
    }

    fn fetch_document(&mut self, url: &Url) -> Result<FetchedDocument, LoadError> {
        match url.scheme() {
            "http" | "https" => {
                let request = match self.post {
                    Some((body, content_type)) => FetchRequest::post(url.href_without_fragment())
                        .header("Content-Type", content_type)
                        .body(body.to_vec()),
                    None => FetchRequest::get(url.href_without_fragment()),
                };
                let mut request = request
                    .mode(RequestMode::Navigate)
                    .credentials(CredentialsMode::SameOrigin)
                    .cache_mode(self.cache_mode);
                for (name, value) in self.extra_headers {
                    request = request.header(name.as_str(), value.as_str());
                }
                let response = self.fetcher.fetch(&request).map_err(|err| match err {
                    FetchError::Network(net) => LoadError::Network(net),
                    other => LoadError::Address(other.to_string()),
                })?;
                let status = response.status;
                let media_type = response.media_type();
                let charset = response.charset();
                let headers = response.headers;
                let resource = Resource {
                    media_type,
                    charset,
                    url: response.url,
                    body: response.body,
                };
                Ok(FetchedDocument {
                    status,
                    resource,
                    headers,
                })
            }
            _ => Ok(FetchedDocument {
                status: 200,
                resource: fetch_local(url).map_err(LoadError::Address)?,
                headers: Vec::new(),
            }),
        }
    }

    fn fetch_subresource(
        &mut self,
        from: &Url,
        url: &Url,
        referer: Option<&str>,
    ) -> Result<Resource, String> {
        if url.scheme() == "file" && from.scheme() != "file" {
            return Err("only a page that is a file may read files of this machine".into());
        }
        match url.scheme() {
            "http" | "https" => {
                // Enforce the session's ad/tracker blocklist for subresources
                // (when `blocks_top_level()` is true, `Fetcher::fetch` checks
                // it itself without double-counting).
                if let Some(blocklist) = self.fetcher.blocklist()
                    && !blocklist.blocks_top_level()
                    && blocklist.check_and_count_host(url.hostname())
                {
                    return Err(FetchError::BlockedByTracker(
                        url.href_without_fragment().to_owned(),
                    )
                    .to_string());
                }
                let mut request = FetchRequest::get(url.href_without_fragment())
                    .origin_url(from)
                    .mode(RequestMode::Navigate)
                    .credentials(CredentialsMode::SameOrigin)
                    .cache_mode(self.cache_mode);
                if let Some(referer) = referer {
                    request = request.header("Referer", referer);
                }
                for (name, value) in self.extra_headers {
                    request = request.header(name.as_str(), value.as_str());
                }
                let response = self
                    .fetcher
                    .fetch(&request)
                    .map_err(|error| error.to_string())?;
                if !(200..300).contains(&response.status) {
                    return Err(format!("the server answered {}", response.status));
                }
                Ok(Resource {
                    media_type: response.media_type(),
                    charset: response.charset(),
                    url: response.url,
                    body: response.body,
                })
            }
            _ => fetch_local(url),
        }
    }
}

/// Fetches what a page or stylesheet at `from` asks for.
///
/// A page from the network may not read files of this machine: only what
/// is itself a file may name one. Everything else is [`fetch`].
pub fn fetch_from(client: &Client, from: &Url, url: &Url) -> Result<Resource, String> {
    fetch_from_with_referer(client, from, url, None)
}

fn fetch_from_with_referer(
    client: &Client,
    from: &Url,
    url: &Url,
    referer: Option<&str>,
) -> Result<Resource, String> {
    if url.scheme() == "file" && from.scheme() != "file" {
        return Err("only a page that is a file may read files of this machine".into());
    }
    fetch_with_referer(client, url, referer)
}

/// [`fetch_from`] for a list of `(from, url)`, several at a time. The
/// answers are in the order of the list.
pub fn fetch_all_from(client: &Client, wanted: &[(&Url, &Url)]) -> Vec<Result<Resource, String>> {
    let with_referer: Vec<(&Url, &Url, Option<&str>)> = wanted
        .iter()
        .map(|&(from, url)| (from, url, None))
        .collect();
    fetch_all_from_with_referer(client, &with_referer)
}

fn fetch_all_from_with_referer(
    client: &Client,
    wanted: &[(&Url, &Url, Option<&str>)],
) -> Vec<Result<Resource, String>> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Mutex, PoisonError};

    if wanted.len() < 2 {
        return wanted
            .iter()
            .map(|(from, url, referer)| fetch_from_with_referer(client, from, url, *referer))
            .collect();
    }
    let next = AtomicUsize::new(0);
    let answers: Vec<Mutex<Option<Result<Resource, String>>>> =
        wanted.iter().map(|_| Mutex::new(None)).collect();
    std::thread::scope(|scope| {
        for _ in 0..FETCHES_AT_ONCE.min(wanted.len()) {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some((from, url, referer)) = wanted.get(index) else {
                        break;
                    };
                    let answer = fetch_from_with_referer(client, from, url, *referer);
                    *answers[index]
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner) = Some(answer);
                }
            });
        }
    });
    answers
        .into_iter()
        .map(|answer| {
            answer
                .into_inner()
                .unwrap_or_else(PoisonError::into_inner)
                .unwrap_or_else(|| Err("not fetched".into()))
        })
        .collect()
}

/// Fetches `url` for the user: the address they gave. An answer other
/// than a 2xx is an error, and so is an address the engine cannot fetch
/// (`blob:` and others). What a page asks for goes through [`fetch_from`].
pub fn fetch(client: &Client, url: &Url) -> Result<Resource, String> {
    fetch_with_referer(client, url, None)
}

/// Fetches a non-HTTP/HTTPS URL (`data:` or `file:`) without needing a network client.
pub(crate) fn fetch_local(url: &Url) -> Result<Resource, String> {
    match url.scheme() {
        "data" => data_url(url.href_without_fragment())
            .ok_or_else(|| "not a valid data: address".to_string()),
        "file" => file(url),
        other => Err(format!("cannot fetch {other}: addresses yet")),
    }
}

fn fetch_with_referer(
    client: &Client,
    url: &Url,
    referer: Option<&str>,
) -> Result<Resource, String> {
    match url.scheme() {
        "http" | "https" => {
            let mut request = feather_net::Request::get(url.href_without_fragment());
            if let Some(referer) = referer {
                request = request.header("Referer", referer);
            }
            let response = client.send(&request).map_err(|error| error.to_string())?;
            if !(200..300).contains(&response.status) {
                return Err(format!("the server answered {}", response.status));
            }
            Ok(Resource {
                media_type: response.media_type(),
                charset: response.charset(),
                url: response.url,
                body: response.body,
            })
        }
        _ => fetch_local(url),
    }
}

/// The path a `file:` address names on this machine: `file:///C:/a/b.html`
/// is `C:\a\b.html` on Windows, and `file:///a/b.html` is `/a/b.html` on Unix.
/// Files on other machines (`file://server/share/...`) are refused: asking
/// another machine for a file signs in to it.
#[cfg(windows)]
fn file_path(url: &Url) -> Result<PathBuf, String> {
    if !matches!(url.hostname(), "" | "localhost") {
        return Err("files on other machines are not read".into());
    }
    let path = String::from_utf8(percent_decode(url.pathname()))
        .map_err(|_| "not a valid file address".to_string())?;
    // `/C:/...`: a drive letter and an absolute path, nothing else.
    let bytes = path.as_bytes();
    let has_drive = bytes.len() >= 4
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && bytes[2] == b':'
        && bytes[3] == b'/';
    if !has_drive || path.contains(['\0', '\\']) {
        return Err("not a valid file address".into());
    }
    Ok(PathBuf::from(path[1..].replace('/', "\\")))
}

/// The path a `file:` address names on this Unix machine: `file:///a/b.html`
/// is `/a/b.html`. Non-local hosts, NUL bytes, and smuggled backslashes are
/// refused.
#[cfg(unix)]
fn file_path(url: &Url) -> Result<PathBuf, String> {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    if !matches!(url.hostname(), "" | "localhost") {
        return Err("files on other machines are not read".into());
    }
    let decoded = percent_decode(url.pathname());
    if !decoded.starts_with(b"/") || decoded.contains(&0) || decoded.contains(&b'\\') {
        return Err("not a valid file address".into());
    }
    Ok(PathBuf::from(OsString::from_vec(decoded)))
}

/// What kind of file a name says it is. A file has no server to say.
fn media_type_of(path: &Path) -> Option<&'static str> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match extension.as_str() {
        "html" | "htm" => "text/html",
        "xht" | "xhtml" => "application/xhtml+xml",
        "xml" => "application/xml",
        "svg" => "image/svg+xml",
        "css" => "text/css",
        "txt" => "text/plain",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "webp" => "image/webp",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        _ => return None,
    })
}

fn file(url: &Url) -> Result<Resource, String> {
    let path = file_path(url)?;
    // Only a plain file: not a folder, and not a device such as `CON`,
    // which would wait for the keyboard.
    let metadata = std::fs::metadata(&path).map_err(|error| error.to_string())?;
    if !metadata.is_file() {
        return Err("not a file".into());
    }
    if metadata.len() > MAX_FILE_BYTES {
        return Err("the file is too large".into());
    }
    let body = std::fs::read(&path).map_err(|error| error.to_string())?;
    Ok(Resource {
        url: url.href_without_fragment().to_string(),
        media_type: media_type_of(&path).map(str::to_string),
        charset: None,
        body,
    })
}

/// The `file:` address of a file of this machine, for a path the user
/// typed. `None` if there is no such file or it is on another machine.
#[cfg(windows)]
pub fn address_of_file(path: &Path) -> Option<String> {
    let full = std::fs::canonicalize(path).ok()?;
    if !full.is_file() {
        return None;
    }
    let full = full.to_str()?;
    // Windows answers `\\?\C:\...`; a path on a share is `\\?\UNC\...`.
    let full = full.strip_prefix("\\\\?\\").unwrap_or(full);
    let bytes = full.as_bytes();
    if bytes.len() < 3 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' || bytes[2] != b'\\' {
        return None;
    }
    let mut address = String::from("file:///");
    for (index, byte) in full.bytes().enumerate() {
        match byte {
            b'\\' => address.push('/'),
            b':' if index == 1 => address.push(':'),
            byte if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) => {
                address.push(byte as char);
            }
            byte => address.push_str(&format!("%{byte:02X}")),
        }
    }
    Some(address)
}

/// The `file:` address of a file on this Unix machine.
#[cfg(unix)]
pub fn address_of_file(path: &Path) -> Option<String> {
    use std::os::unix::ffi::OsStrExt;

    let full = std::fs::canonicalize(path).ok()?;
    if !full.is_file() {
        return None;
    }
    let bytes = full.as_os_str().as_bytes();
    if !bytes.starts_with(b"/") || bytes.contains(&0) {
        return None;
    }
    let mut address = String::from("file://");
    for &byte in bytes {
        match byte {
            b'/' => address.push('/'),
            byte if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) => {
                address.push(byte as char);
            }
            byte => address.push_str(&format!("%{byte:02X}")),
        }
    }
    Some(address)
}

/// Decodes a `data:` URL completely in memory (no network client required).
pub(crate) fn fetch_data_url(url: &Url) -> Result<Resource, String> {
    data_url(url.href_without_fragment()).ok_or_else(|| "not a valid data: address".to_string())
}

/// The Fetch standard's `data:` URL processor: `data:[type][;base64],body`.
fn data_url(address: &str) -> Option<Resource> {
    let rest = address
        .get(..5)
        .filter(|scheme| scheme.eq_ignore_ascii_case("data:"))?;
    let rest = &address[rest.len()..];
    let (kind, body) = rest.split_once(',')?;
    let mut kind = kind.trim_matches(|character: char| character.is_ascii_whitespace());
    let mut base64 = false;
    if let Some((before, last)) = kind.rsplit_once(';')
        && last.trim_matches(' ').eq_ignore_ascii_case("base64")
    {
        base64 = true;
        kind = before.trim_end_matches(' ');
    }
    let mut body = percent_decode(body);
    if base64 {
        body = forgiving_base64(&body)?;
    }

    // A missing or unusable type means text/plain in US-ASCII.
    let mut parameters = kind.split(';');
    let essence = parameters.next().unwrap_or("").trim().to_ascii_lowercase();
    let is_type = essence
        .split_once('/')
        .is_some_and(|(kind, subtype)| !kind.is_empty() && !subtype.is_empty());
    let (media_type, charset) = if is_type {
        let charset = parameters.find_map(|parameter| {
            let (name, value) = parameter.split_once('=')?;
            name.trim()
                .eq_ignore_ascii_case("charset")
                .then(|| value.trim().trim_matches(['"', '\'']).to_ascii_lowercase())
        });
        (essence, charset)
    } else {
        ("text/plain".to_string(), Some("us-ascii".to_string()))
    };
    Some(Resource {
        url: address.to_string(),
        media_type: Some(media_type),
        charset: charset.filter(|charset| !charset.is_empty()),
        body,
    })
}

fn percent_decode(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = |byte: u8| (byte as char).to_digit(16).map(|digit| digit as u8);
        match (bytes[at], bytes.get(at + 1), bytes.get(at + 2)) {
            (b'%', Some(&high), Some(&low)) if hex(high).is_some() && hex(low).is_some() => {
                decoded.push(hex(high).unwrap_or(0) << 4 | hex(low).unwrap_or(0));
                at += 3;
            }
            (byte, ..) => {
                decoded.push(byte);
                at += 1;
            }
        }
    }
    decoded
}

/// The Infra standard's forgiving-base64 decode: white space is ignored,
/// padding is optional, anything else that is not base64 is an error.
fn forgiving_base64(input: &[u8]) -> Option<Vec<u8>> {
    let mut symbols: Vec<u8> = input
        .iter()
        .copied()
        .filter(|byte| !matches!(byte, b'\t' | b'\n' | 0x0C | b'\r' | b' '))
        .collect();
    if symbols.len().is_multiple_of(4) {
        for _ in 0..2 {
            if symbols.last() == Some(&b'=') {
                symbols.pop();
            }
        }
    }
    if symbols.len() % 4 == 1 {
        return None;
    }
    let mut decoded = Vec::with_capacity(symbols.len() / 4 * 3 + 2);
    let (mut buffer, mut bits) = (0u32, 0u32);
    for symbol in symbols {
        let value = match symbol {
            b'A'..=b'Z' => symbol - b'A',
            b'a'..=b'z' => symbol - b'a' + 26,
            b'0'..=b'9' => symbol - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        buffer = buffer << 6 | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            decoded.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Some(decoded)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(address: &str) -> Option<(String, Option<String>, Vec<u8>)> {
        let resource = data_url(address)?;
        assert_eq!(resource.url, address);
        Some((resource.media_type?, resource.charset, resource.body))
    }

    fn found(
        kind: &str,
        charset: Option<&str>,
        body: &[u8],
    ) -> Option<(String, Option<String>, Vec<u8>)> {
        Some((kind.to_string(), charset.map(str::to_string), body.to_vec()))
    }

    #[test]
    fn data_addresses() {
        assert_eq!(data("data:,"), found("text/plain", Some("us-ascii"), b""));
        assert_eq!(
            data("data:,Hello%2C%20World!"),
            found("text/plain", Some("us-ascii"), b"Hello, World!")
        );
        assert_eq!(
            data("data:text/css,p%20%7B%20color:%20red%20%7D"),
            found("text/css", None, b"p { color: red }")
        );
        assert_eq!(
            data("DATA:Text/HTML;Charset=\"UTF-8\",%C3%A9"),
            found("text/html", Some("utf-8"), &[0xC3, 0xA9])
        );
        assert_eq!(
            data("data:image/png;base64,iVBORw0KGgo="),
            found(
                "image/png",
                None,
                &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]
            )
        );
        // Padding is optional and white space ignored; `; base64` may have
        // spaces around it.
        assert_eq!(
            data("data:application/octet-stream; BASE64 ,aGk%20gdGhlcmU"),
            found("application/octet-stream", None, b"hi there")
        );
        assert_eq!(
            data("data:;base64,YQ"),
            found("text/plain", Some("us-ascii"), b"a")
        );
        assert_eq!(
            data("data:;base64,YWI="),
            found("text/plain", Some("us-ascii"), b"ab")
        );
        // A stray percent sign is kept; a type that is not one falls back.
        assert_eq!(
            data("data:nonsense,100%"),
            found("text/plain", Some("us-ascii"), b"100%")
        );
        assert_eq!(
            data("data:text/plain;charset=,x"),
            found("text/plain", None, b"x")
        );
        for bad in [
            "data:",
            "data:text/plain",
            "data:;base64,a",
            "data:;base64,ab=c",
            "data:;base64,a*bc",
            "date:,x",
            "",
            "dat",
        ] {
            assert_eq!(data(bad), None, "{bad}");
        }
    }

    #[test]
    fn base64() {
        assert_eq!(forgiving_base64(b""), Some(vec![]));
        assert_eq!(forgiving_base64(b"TWFu"), Some(b"Man".to_vec()));
        assert_eq!(forgiving_base64(b"TWE="), Some(b"Ma".to_vec()));
        assert_eq!(forgiving_base64(b"TQ=="), Some(b"M".to_vec()));
        assert_eq!(forgiving_base64(b" T W\nE "), Some(b"Ma".to_vec()));
        assert_eq!(forgiving_base64(b"+/+/"), Some(vec![0xFB, 0xFF, 0xBF]));
        assert_eq!(forgiving_base64(b"T"), None);
        assert_eq!(forgiving_base64(b"TQ="), None);
        assert_eq!(forgiving_base64(b"T==="), None);
        assert_eq!(forgiving_base64(b"TW-u"), None);
    }
}

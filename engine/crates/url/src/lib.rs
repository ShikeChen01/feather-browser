//! URLs for the Feather engine, written from the WHATWG URL Standard
//! (<https://url.spec.whatwg.org/>).
//!
//! ```
//! use feather_url::Url;
//!
//! let base = Url::parse("https://example.org/a/b?x#y", None).unwrap();
//! let url = base.join("../c d").unwrap();
//! assert_eq!(url.href(), "https://example.org/c%20d");
//! assert_eq!(url.origin(), "https://example.org");
//! assert_eq!(url.port_or_default(), Some(443));
//! assert!(Url::parse("/relative", None).is_err());
//! ```
//!
//! * [`Url::parse`] is the standard's basic URL parser, state by state
//!   (`parser.rs`), with its host parser (`host.rs`) and percent-encode sets
//!   ([`percent`]).
//! * Domains go through the standard's domain parser on top of UTS #46
//!   ([`domain_to_ascii`]), with this crate's own Punycode, NFC and a
//!   generated Unicode table. Nothing is asked of the operating system.
//! * A [`Url`] is one serialised string plus `u32` offsets, 48 bytes on a
//!   64-bit target. Every accessor returns a slice of that string.
//!
//! No input makes this crate panic: every outcome is a `Url` or a
//! [`ParseError`].

#![forbid(unsafe_code)]

pub mod form_urlencoded;
mod host;
mod idna;
mod parser;
pub mod percent;
mod punycode;
#[rustfmt::skip] // generated; tools/gen_tables.py owns its layout
mod tables;
mod unicode;

use std::fmt;
use std::hash::{Hash, Hasher};
use std::str::FromStr;

pub use host::HostKind;
pub use idna::{UNICODE_VERSION, domain_to_ascii, domain_to_unicode};

use parser::{Record, State};

/// Why a string is not a URL. The standard calls all of these "failure".
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ParseError {
    /// The input has no scheme and there is no base URL to resolve it
    /// against (or the base cannot be a base, like `mailto:` and `data:`).
    RelativeUrlWithoutBase,
    /// A host is required and missing: `http://`, `https://user@/`.
    EmptyHost,
    /// The port is not a number or is above 65535.
    InvalidPort,
    /// The host ends in a number, so it must be an IPv4 address, and is not.
    InvalidIpv4Address,
    /// What stands between `[` and `]` is not an IPv6 address.
    InvalidIpv6Address,
    /// The host of a non-special URL contains a forbidden host code point.
    InvalidHostCodePoint,
    /// The domain fails IDNA processing or contains a forbidden domain code
    /// point.
    InvalidDomain,
    /// The serialised URL would be 4 GiB or longer.
    TooLong,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ParseError::RelativeUrlWithoutBase => "relative URL without a base",
            ParseError::EmptyHost => "empty host",
            ParseError::InvalidPort => "invalid port number",
            ParseError::InvalidIpv4Address => "invalid IPv4 address",
            ParseError::InvalidIpv6Address => "invalid IPv6 address",
            ParseError::InvalidHostCodePoint => "forbidden code point in host",
            ParseError::InvalidDomain => "invalid domain name",
            ParseError::TooLong => "URL too long",
        })
    }
}

impl std::error::Error for ParseError {}

/// A parsed URL: the serialisation and where its components are.
///
/// Layout of the serialisation, with the offsets that are stored:
///
/// ```text
/// https://user:pass@example.org:8080/path/to?query#fragment
///      |      |     |          |    |       |     |
///      |      |     host_start |    |       |     fragment_start
///      |      username_end     |    |       query_start
///      scheme_end              |    path_start
///                              host_end
/// ```
///
/// Without a query `query_start` equals `fragment_start`; without a
/// fragment `fragment_start` is the length. Without a host the three
/// middle offsets sit right after the colon.
#[derive(Clone)]
pub struct Url {
    serialization: Box<str>,
    scheme_end: u32,
    username_end: u32,
    host_start: u32,
    host_end: u32,
    path_start: u32,
    query_start: u32,
    fragment_start: u32,
    /// The port, when the serialisation has one.
    port: u16,
    host_kind: HostKind,
    opaque_path: bool,
}

impl Url {
    /// The basic URL parser: parses `input`, resolving it against `base`
    /// when it is a relative reference.
    pub fn parse(input: &str, base: Option<&Url>) -> Result<Url, ParseError> {
        let input = parser::clean(input, true);
        parser::with_record(|record| {
            parser::run(&input, base, record, None)?;
            record.to_url()
        })
    }

    /// Resolves `reference` against this URL.
    pub fn join(&self, reference: &str) -> Result<Url, ParseError> {
        Url::parse(reference, Some(self))
    }

    fn slice(&self, from: u32, to: u32) -> &str {
        self.serialization
            .get(from as usize..to as usize)
            .unwrap_or_default()
    }

    fn len(&self) -> u32 {
        self.serialization.len() as u32
    }

    /// The serialised URL.
    pub fn href(&self) -> &str {
        &self.serialization
    }

    /// The serialised URL; the same as [`Url::href`].
    pub fn as_str(&self) -> &str {
        &self.serialization
    }

    /// The serialised URL without its fragment, which is what is fetched.
    pub fn href_without_fragment(&self) -> &str {
        self.slice(0, self.fragment_start)
    }

    /// The scheme, lowercase, without the colon: `https`.
    pub fn scheme(&self) -> &str {
        self.slice(0, self.scheme_end)
    }

    /// The scheme with its colon: `https:`.
    pub fn protocol(&self) -> &str {
        self.slice(0, self.scheme_end + 1)
    }

    /// Whether the scheme is one of http, https, ws, wss, ftp, file.
    pub fn is_special(&self) -> bool {
        parser::is_special(self.scheme())
    }

    /// The percent-encoded username, or the empty string.
    pub fn username(&self) -> &str {
        if self.has_host() {
            self.slice(self.scheme_end + 3, self.username_end)
        } else {
            ""
        }
    }

    /// The percent-encoded password, or the empty string.
    pub fn password(&self) -> &str {
        // Between the ":" at username_end and the "@" before the host.
        if self.host_start - self.username_end > 1 {
            self.slice(self.username_end + 1, self.host_start - 1)
        } else {
            ""
        }
    }

    /// What kind of host this URL has.
    pub fn host_kind(&self) -> HostKind {
        self.host_kind
    }

    /// Whether the host is non-null. It can still be the empty host.
    pub fn has_host(&self) -> bool {
        self.host_kind != HostKind::None
    }

    /// The serialised host without the port: `example.org`, `[::1]`.
    pub fn hostname(&self) -> &str {
        self.slice(self.host_start, self.host_end)
    }

    /// The serialised host, with `:port` when the port is not the default.
    pub fn host(&self) -> &str {
        if self.has_host() {
            self.slice(self.host_start, self.path_start)
        } else {
            ""
        }
    }

    /// The port as written in the serialisation, or the empty string when
    /// there is none or it is the scheme's default.
    pub fn port(&self) -> &str {
        if self.has_port() {
            self.slice(self.host_end + 1, self.path_start)
        } else {
            ""
        }
    }

    fn has_port(&self) -> bool {
        self.has_host() && self.path_start > self.host_end
    }

    /// The port, when it is not the scheme's default.
    pub fn port_number(&self) -> Option<u16> {
        self.has_port().then_some(self.port)
    }

    /// The port to connect to: the explicit one, or the scheme's default.
    /// `None` for schemes without a default port.
    pub fn port_or_default(&self) -> Option<u16> {
        self.port_number()
            .or_else(|| parser::default_port(self.scheme()))
    }

    /// The serialised path: `/a/b`, or the opaque path of `mailto:a@b`.
    pub fn pathname(&self) -> &str {
        self.slice(self.path_start, self.query_start)
    }

    /// Whether the path is opaque (`mailto:`, `data:`, `javascript:`): such
    /// a URL cannot be a base URL except for a fragment-only reference.
    pub fn has_opaque_path(&self) -> bool {
        self.opaque_path
    }

    /// The query without the `?`; `None` if there is no `?` at all.
    pub fn query(&self) -> Option<&str> {
        (self.query_start < self.fragment_start)
            .then(|| self.slice(self.query_start + 1, self.fragment_start))
    }

    /// `?` and the query, or the empty string when the query is empty or
    /// missing.
    pub fn search(&self) -> &str {
        if self.fragment_start - self.query_start > 1 {
            self.slice(self.query_start, self.fragment_start)
        } else {
            ""
        }
    }

    /// The fragment without the `#`; `None` if there is no `#` at all.
    pub fn fragment(&self) -> Option<&str> {
        (self.fragment_start < self.len()).then(|| self.slice(self.fragment_start + 1, self.len()))
    }

    /// `#` and the fragment, or the empty string when the fragment is empty
    /// or missing.
    pub fn hash(&self) -> &str {
        if self.len() - self.fragment_start > 1 {
            self.slice(self.fragment_start, self.len())
        } else {
            ""
        }
    }

    /// The name-value pairs of the query (`URLSearchParams`).
    pub fn query_pairs(&self) -> Vec<(String, String)> {
        form_urlencoded::parse(self.query().unwrap_or_default().as_bytes())
    }

    /// The serialised origin: `scheme://host[:port]` for http, https, ws,
    /// wss and ftp, the origin of the inner URL for `blob:`, and `null`
    /// (an opaque origin) for everything else, `file:` included.
    pub fn origin(&self) -> String {
        match self.scheme() {
            "http" | "https" | "ws" | "wss" | "ftp" => {
                self.slice(0, self.scheme_end + 3).to_owned() + self.host()
            }
            "blob" => match Url::parse(self.pathname(), None) {
                Ok(inner) if matches!(inner.scheme(), "http" | "https") => inner.origin(),
                _ => "null".to_owned(),
            },
            _ => "null".to_owned(),
        }
    }

    /// Consumes the URL and returns its serialisation.
    pub fn into_string(self) -> String {
        self.serialization.into_string()
    }

    // ---- Setters (URL Standard section 6.1) --------------------------
    //
    // As in the standard, a setter that cannot apply its value leaves the
    // URL as it was (or changed as far as the standard says) and reports
    // nothing. Only `set_href` can fail.

    /// Replaces the whole URL.
    pub fn set_href(&mut self, value: &str) -> Result<(), ParseError> {
        *self = Url::parse(value, None)?;
        Ok(())
    }

    /// Runs the parser on `input` with a state override and stores what
    /// the record looks like afterwards.
    fn reparse(&mut self, mut record: Record, input: &str, state: State) {
        // A failure only means the machine stopped early; the standard
        // keeps whatever the record holds at that point.
        let _ = parser::run(&parser::clean(input, false), None, &mut record, Some(state));
        self.store(record);
    }

    fn store(&mut self, record: Record) {
        if let Ok(url) = record.to_url() {
            *self = url;
        }
    }

    /// Sets the scheme. `value` may end in a colon; what follows it is
    /// ignored.
    pub fn set_protocol(&mut self, value: &str) {
        let mut input = String::with_capacity(value.len() + 1);
        input.push_str(value);
        input.push(':');
        self.reparse(Record::from_url(self), &input, State::SchemeStart);
    }

    /// Sets the username, percent-encoding it.
    pub fn set_username(&mut self, value: &str) {
        let mut record = Record::from_url(self);
        if record.cannot_have_credentials_or_port() {
            return;
        }
        record.username = percent::encode(value, percent::USERINFO);
        self.store(record);
    }

    /// Sets the password, percent-encoding it.
    pub fn set_password(&mut self, value: &str) {
        let mut record = Record::from_url(self);
        if record.cannot_have_credentials_or_port() {
            return;
        }
        record.password = percent::encode(value, percent::USERINFO);
        self.store(record);
    }

    /// Sets the host and, if `value` has one, the port.
    pub fn set_host(&mut self, value: &str) {
        if !self.opaque_path {
            self.reparse(Record::from_url(self), value, State::Host);
        }
    }

    /// Sets the host and leaves the port alone.
    pub fn set_hostname(&mut self, value: &str) {
        if !self.opaque_path {
            self.reparse(Record::from_url(self), value, State::Hostname);
        }
    }

    /// Sets the port; the empty string removes it.
    pub fn set_port(&mut self, value: &str) {
        let mut record = Record::from_url(self);
        if record.cannot_have_credentials_or_port() {
            return;
        }
        if value.is_empty() {
            record.port = None;
            self.store(record);
        } else {
            self.reparse(record, value, State::Port);
        }
    }

    /// Sets the path.
    pub fn set_pathname(&mut self, value: &str) {
        if self.opaque_path {
            return;
        }
        let mut record = Record::from_url(self);
        record.path.clear();
        self.reparse(record, value, State::PathStart);
    }

    /// Sets the query. A leading `?` is dropped; the empty string removes
    /// the query.
    pub fn set_search(&mut self, value: &str) {
        let mut record = Record::from_url(self);
        if value.is_empty() {
            record.clear_query();
            self.store(record);
            return;
        }
        record.start_query();
        self.reparse(
            record,
            value.strip_prefix('?').unwrap_or(value),
            State::Query,
        );
    }

    /// Sets the fragment. A leading `#` is dropped; the empty string
    /// removes the fragment.
    pub fn set_hash(&mut self, value: &str) {
        let mut record = Record::from_url(self);
        if value.is_empty() {
            record.clear_fragment();
            self.store(record);
            return;
        }
        record.start_fragment();
        self.reparse(
            record,
            value.strip_prefix('#').unwrap_or(value),
            State::Fragment,
        );
    }
}

impl fmt::Display for Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.serialization)
    }
}

impl fmt::Debug for Url {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Url({:?})", &*self.serialization)
    }
}

// Two URLs are equal when their serialisations are (section 4.6); the
// offsets follow from the serialisation.
impl PartialEq for Url {
    fn eq(&self, other: &Url) -> bool {
        self.serialization == other.serialization
    }
}

impl Eq for Url {}

impl Hash for Url {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.serialization.hash(state);
    }
}

impl PartialOrd for Url {
    fn partial_cmp(&self, other: &Url) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Url {
    fn cmp(&self, other: &Url) -> std::cmp::Ordering {
        self.serialization.cmp(&other.serialization)
    }
}

impl AsRef<str> for Url {
    fn as_ref(&self) -> &str {
        &self.serialization
    }
}

impl FromStr for Url {
    type Err = ParseError;

    fn from_str(input: &str) -> Result<Url, ParseError> {
        Url::parse(input, None)
    }
}

impl From<Url> for String {
    fn from(url: Url) -> String {
        url.into_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_compact() {
        assert_eq!(std::mem::size_of::<Url>(), 48);
        assert_eq!(std::mem::size_of::<Option<Url>>(), 48);
        assert_eq!(std::mem::size_of::<Result<Url, ParseError>>(), 48);
    }

    #[test]
    fn components() {
        let url = Url::parse(
            "HTTPS://User:Pa%20ss@EXAMPLE.org:8080/a/./b/../c?q=1#frag",
            None,
        );
        let url = url.unwrap();
        assert_eq!(
            url.href(),
            "https://User:Pa%20ss@example.org:8080/a/c?q=1#frag"
        );
        assert_eq!(url.scheme(), "https");
        assert_eq!(url.protocol(), "https:");
        assert_eq!(url.username(), "User");
        assert_eq!(url.password(), "Pa%20ss");
        assert_eq!(url.host(), "example.org:8080");
        assert_eq!(url.hostname(), "example.org");
        assert_eq!(url.host_kind(), HostKind::Domain);
        assert_eq!(url.port(), "8080");
        assert_eq!(url.port_number(), Some(8080));
        assert_eq!(url.port_or_default(), Some(8080));
        assert_eq!(url.pathname(), "/a/c");
        assert_eq!(url.search(), "?q=1");
        assert_eq!(url.query(), Some("q=1"));
        assert_eq!(url.hash(), "#frag");
        assert_eq!(url.fragment(), Some("frag"));
        assert_eq!(url.origin(), "https://example.org:8080");
        assert_eq!(
            url.href_without_fragment(),
            "https://User:Pa%20ss@example.org:8080/a/c?q=1"
        );
        assert_eq!(url.to_string(), url.href());
        assert_eq!(url, url.href().parse().unwrap());
    }

    #[test]
    fn absent_and_empty_components() {
        let url = Url::parse("http://example.org:80?#", None).unwrap();
        assert_eq!(url.href(), "http://example.org/?#");
        assert_eq!((url.username(), url.password(), url.port()), ("", "", ""));
        assert_eq!(url.port_number(), None);
        assert_eq!(url.port_or_default(), Some(80));
        assert_eq!((url.search(), url.query()), ("", Some("")));
        assert_eq!((url.hash(), url.fragment()), ("", Some("")));

        let url = Url::parse("mailto:someone@example.org", None).unwrap();
        assert!(url.has_opaque_path() && !url.has_host() && !url.is_special());
        assert_eq!(url.host_kind(), HostKind::None);
        assert_eq!((url.host(), url.hostname(), url.username()), ("", "", ""));
        assert_eq!(url.pathname(), "someone@example.org");
        assert_eq!((url.query(), url.fragment()), (None, None));
        assert_eq!(url.origin(), "null");
        assert_eq!(url.port_or_default(), None);

        let url = Url::parse("web+demo:/.//not-a-host/", None).unwrap();
        assert_eq!(url.href(), "web+demo:/.//not-a-host/");
        assert_eq!((url.pathname(), url.host()), ("//not-a-host/", ""));

        let url = Url::parse("file:///C|/x", None).unwrap();
        assert_eq!(url.href(), "file:///C:/x");
        assert_eq!(url.host_kind(), HostKind::Empty);
        assert_eq!(url.origin(), "null");

        let url = Url::parse("http://user@[::1]:81/", None).unwrap();
        assert_eq!((url.username(), url.password()), ("user", ""));
        assert_eq!((url.hostname(), url.host_kind()), ("[::1]", HostKind::Ipv6));
        assert_eq!(url.origin(), "http://[::1]:81");
    }

    #[test]
    fn origins() {
        let origin = |input: &str| Url::parse(input, None).unwrap().origin();
        assert_eq!(
            origin("blob:https://example.org:444/uuid"),
            "https://example.org:444"
        );
        assert_eq!(origin("blob:ftp://example.org/uuid"), "null");
        assert_eq!(origin("blob:file:///etc/hosts"), "null");
        assert_eq!(origin("blob:blob:https://example.org/"), "null");
        assert_eq!(origin("wss://example.org:443/"), "wss://example.org");
        assert_eq!(origin("data:text/plain,hi"), "null");
    }

    #[test]
    fn join() {
        let base = Url::parse("http://example.org/a/b/c?q#f", None).unwrap();
        let join = |reference: &str| base.join(reference).unwrap().into_string();
        assert_eq!(join("d"), "http://example.org/a/b/d");
        assert_eq!(join("../d"), "http://example.org/a/d");
        assert_eq!(join("/d"), "http://example.org/d");
        assert_eq!(join("//other.example/d"), "http://other.example/d");
        assert_eq!(join("?x"), "http://example.org/a/b/c?x");
        assert_eq!(join("#x"), "http://example.org/a/b/c?q#x");
        assert_eq!(join(""), "http://example.org/a/b/c?q");
        assert_eq!(join("https:d"), "https://d/");
        assert_eq!(join("http:d"), "http://example.org/a/b/d");
        assert_eq!(join(&"../".repeat(5000)), "http://example.org/");
    }

    #[test]
    fn setters() {
        let mut url = Url::parse("https://example.org/a?b#c", None).unwrap();
        url.set_protocol("http");
        url.set_username("us er");
        url.set_password("p@ss");
        url.set_host("example.com:8080");
        url.set_pathname("/x y");
        url.set_search("?k=v w");
        url.set_hash("#frag ment");
        assert_eq!(
            url.href(),
            "http://us%20er:p%40ss@example.com:8080/x%20y?k=v%20w#frag%20ment"
        );
        url.set_hostname("[::0]");
        url.set_port("");
        url.set_search("");
        url.set_hash("");
        url.set_username("");
        url.set_password("");
        assert_eq!(url.href(), "http://[::]/x%20y");
        url.set_port("80000");
        url.set_protocol("mailto");
        url.set_host("");
        assert_eq!(url.href(), "http://[::]/x%20y");
        assert!(url.set_href("nonsense").is_err());
        url.set_href("data:text/plain,x").unwrap();
        url.set_host("example.org");
        url.set_pathname("/y");
        assert_eq!(url.href(), "data:text/plain,x");
    }
}

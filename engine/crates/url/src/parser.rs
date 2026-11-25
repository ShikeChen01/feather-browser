//! The basic URL parser (URL Standard section 4.4), state by state.
//!
//! The machine works on a [`Record`], the standard's "URL record" with one
//! simplification: a path that is a list of segments is kept as the string
//! the serializer would write for it ("/a/b" for « "a", "b" », "" for « »).
//! Segments cannot contain "/", so nothing is lost. When the machine is
//! done the record is flattened into the compact [`Url`].
//!
//! The pointer of the standard is a byte offset here. "Decrease pointer by
//! 1" always means "let the next state look at the same code point", which
//! is the `again` flag.

use std::borrow::Cow;
use std::cell::Cell;

use crate::host::{HostKind, parse_host, push_decimal};
use crate::percent::{self, encode_char};
use crate::{ParseError, Url};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    SchemeStart,
    Scheme,
    NoScheme,
    SpecialRelativeOrAuthority,
    PathOrAuthority,
    Relative,
    RelativeSlash,
    SpecialAuthoritySlashes,
    SpecialAuthorityIgnoreSlashes,
    Authority,
    Host,
    Hostname,
    Port,
    File,
    FileSlash,
    FileHost,
    PathStart,
    Path,
    OpaquePath,
    Query,
    Fragment,
}

/// Whether `scheme` is a special scheme.
pub(crate) fn is_special(scheme: &str) -> bool {
    matches!(scheme, "http" | "https" | "file" | "ws" | "wss" | "ftp")
}

/// The default port of a special scheme.
pub(crate) fn default_port(scheme: &str) -> Option<u16> {
    match scheme {
        "http" | "ws" => Some(80),
        "https" | "wss" => Some(443),
        "ftp" => Some(21),
        _ => None,
    }
}

/// A Windows drive letter: an ASCII letter, then ":" or "|".
fn is_windows_drive_letter(text: &[u8]) -> bool {
    text.len() == 2 && text[0].is_ascii_alphabetic() && matches!(text[1], b':' | b'|')
}

fn is_normalized_windows_drive_letter(text: &[u8]) -> bool {
    text.len() == 2 && text[0].is_ascii_alphabetic() && text[1] == b':'
}

fn starts_with_windows_drive_letter(text: &[u8]) -> bool {
    text.len() >= 2
        && is_windows_drive_letter(&text[..2])
        && (text.len() == 2 || matches!(text[2], b'/' | b'\\' | b'?' | b'#'))
}

fn is_single_dot(segment: &str) -> bool {
    segment == "." || segment.eq_ignore_ascii_case("%2e")
}

fn is_double_dot(segment: &str) -> bool {
    segment == ".."
        || segment.eq_ignore_ascii_case(".%2e")
        || segment.eq_ignore_ascii_case("%2e.")
        || segment.eq_ignore_ascii_case("%2e%2e")
}

/// The standard's URL record.
#[derive(Debug, Default)]
pub(crate) struct Record {
    pub(crate) scheme: String,
    /// Whether `scheme` is a special scheme; kept by `set_scheme`.
    special: bool,
    pub(crate) username: String,
    pub(crate) password: String,
    /// The serialised host; meaningless when `host_kind` is `None`.
    pub(crate) host: String,
    /// `HostKind::None` is the standard's null host.
    pub(crate) host_kind: HostKind,
    pub(crate) port: Option<u16>,
    /// An opaque path as it is, or a segment list as "/a/b".
    pub(crate) path: String,
    pub(crate) opaque_path: bool,
    /// The query, when `has_query`. The flag is apart from the string so
    /// that a record can be reused without giving its buffers back.
    query: String,
    has_query: bool,
    /// The fragment, when `has_fragment`.
    fragment: String,
    has_fragment: bool,
    /// The state machine's buffer.
    buffer: String,
    /// Where a host is parsed before it replaces `host`.
    host_buffer: String,
}

thread_local! {
    /// The record of the previous parse on this thread. Reusing its strings
    /// makes the serialisation the only allocation of an ordinary parse.
    static SPARE: Cell<Option<Record>> = const { Cell::new(None) };
}

/// Buffers larger than this in total are freed instead of kept for the next
/// parse, so one huge `data:` URL does not pin its size on the thread.
const SPARE_LIMIT: usize = 4096;

/// Runs `work` on an empty record, borrowed from the thread when possible.
pub(crate) fn with_record<T>(work: impl FnOnce(&mut Record) -> T) -> T {
    // `try_with` because a parse may run while the thread is shutting down.
    let mut record = SPARE
        .try_with(Cell::take)
        .ok()
        .flatten()
        .unwrap_or_default();
    record.reset();
    let result = work(&mut record);
    if record.capacity() <= SPARE_LIMIT {
        let _ = SPARE.try_with(|spare| spare.set(Some(record)));
    }
    result
}

impl Record {
    /// Takes a compact URL apart again, for the setters.
    pub(crate) fn from_url(url: &Url) -> Record {
        Record {
            scheme: url.scheme().to_owned(),
            special: url.is_special(),
            username: url.username().to_owned(),
            password: url.password().to_owned(),
            host: url.hostname().to_owned(),
            host_kind: url.host_kind(),
            port: url.port_number(),
            path: url.pathname().to_owned(),
            opaque_path: url.has_opaque_path(),
            query: url.query().unwrap_or_default().to_owned(),
            has_query: url.query().is_some(),
            fragment: url.fragment().unwrap_or_default().to_owned(),
            has_fragment: url.fragment().is_some(),
            buffer: String::new(),
            host_buffer: String::new(),
        }
    }

    /// Back to a new URL record, keeping the strings' capacity.
    fn reset(&mut self) {
        self.scheme.clear();
        self.special = false;
        self.username.clear();
        self.password.clear();
        self.host.clear();
        self.host_kind = HostKind::None;
        self.port = None;
        self.path.clear();
        self.opaque_path = false;
        self.clear_query();
        self.clear_fragment();
    }

    fn capacity(&self) -> usize {
        self.scheme.capacity()
            + self.username.capacity()
            + self.password.capacity()
            + self.host.capacity()
            + self.path.capacity()
            + self.query.capacity()
            + self.fragment.capacity()
            + self.buffer.capacity()
            + self.host_buffer.capacity()
    }

    /// Sets the query to null.
    pub(crate) fn clear_query(&mut self) {
        self.query.clear();
        self.has_query = false;
    }

    /// Sets the query to the empty string.
    pub(crate) fn start_query(&mut self) {
        self.query.clear();
        self.has_query = true;
    }

    fn copy_query(&mut self, base: &Url) {
        self.query.clear();
        self.has_query = base.query().is_some();
        self.query.push_str(base.query().unwrap_or_default());
    }

    /// Sets the fragment to null.
    pub(crate) fn clear_fragment(&mut self) {
        self.fragment.clear();
        self.has_fragment = false;
    }

    /// Sets the fragment to the empty string.
    pub(crate) fn start_fragment(&mut self) {
        self.fragment.clear();
        self.has_fragment = true;
    }

    fn is_special(&self) -> bool {
        self.special
    }

    fn includes_credentials(&self) -> bool {
        !self.username.is_empty() || !self.password.is_empty()
    }

    /// "A URL cannot have a username/password/port if its host is null or
    /// the empty string, or its scheme is "file"."
    pub(crate) fn cannot_have_credentials_or_port(&self) -> bool {
        matches!(self.host_kind, HostKind::None | HostKind::Empty) || self.scheme == "file"
    }

    fn set_scheme(&mut self, scheme: &str) {
        self.scheme.clear();
        self.scheme.push_str(scheme);
        self.special = is_special(scheme);
    }

    fn set_empty_host(&mut self) {
        self.host.clear();
        self.host_kind = HostKind::Empty;
    }

    fn copy_host(&mut self, base: &Url) {
        self.host.clear();
        self.host.push_str(base.hostname());
        self.host_kind = base.host_kind();
    }

    fn copy_authority(&mut self, base: &Url) {
        self.username.clear();
        self.username.push_str(base.username());
        self.password.clear();
        self.password.push_str(base.password());
        self.copy_host(base);
        self.port = base.port_number();
    }

    fn copy_path(&mut self, base: &Url) {
        self.path.clear();
        self.path.push_str(base.pathname());
        self.opaque_path = base.has_opaque_path();
    }

    /// Host parsing `buffer`, with "url is not special" as isOpaque.
    fn parse_host(&mut self, buffer: &str) -> Result<(), ParseError> {
        // Parsed on the side: a failure must leave the host as it was.
        self.host_buffer.clear();
        self.host_kind = parse_host(buffer, !self.is_special(), &mut self.host_buffer)?;
        std::mem::swap(&mut self.host, &mut self.host_buffer);
        Ok(())
    }

    /// "Shorten a URL's path."
    fn shorten_path(&mut self) {
        let path = self.path.as_bytes();
        // A path of exactly one segment that is a normalized drive letter.
        if self.scheme == "file"
            && path.len() == 3
            && path[0] == b'/'
            && is_normalized_windows_drive_letter(&path[1..])
        {
            return;
        }
        if let Some(last) = self.path.rfind('/') {
            self.path.truncate(last);
        }
    }

    fn append_segment(&mut self, segment: &str) {
        self.path.push('/');
        self.path.push_str(segment);
    }

    /// The URL serializer, recording where each component landed.
    pub(crate) fn to_url(&self) -> Result<Url, ParseError> {
        let has_host = self.host_kind != HostKind::None;
        // The serializer writes "/." in front of a path that would otherwise
        // read as "//host": no host, and a first segment that is empty with
        // more segments after it.
        let dot_slash = !has_host && !self.opaque_path && self.path.starts_with("//");
        let credentials = !self.username.is_empty() || !self.password.is_empty();
        // The exact length, so the string never has to be reallocated.
        let mut capacity = self.scheme.len()
            + 1
            + self.path.len()
            + if self.has_query {
                self.query.len() + 1
            } else {
                0
            }
            + if self.has_fragment {
                self.fragment.len() + 1
            } else {
                0
            };
        if has_host {
            capacity += 2 + self.host.len();
            if credentials {
                capacity += self.username.len() + 1;
                if !self.password.is_empty() {
                    capacity += 1 + self.password.len();
                }
            }
            if let Some(port) = self.port {
                capacity += 1 + port.checked_ilog10().unwrap_or(0) as usize + 1;
            }
        } else if dot_slash {
            capacity += 2;
        }
        if u32::try_from(capacity).is_err() {
            return Err(ParseError::TooLong);
        }
        let mut out = String::with_capacity(capacity);
        let at = |out: &String| out.len() as u32;

        out.push_str(&self.scheme);
        let scheme_end = at(&out);
        out.push(':');
        let (username_end, host_start, host_end);
        if has_host {
            out.push_str("//");
            if credentials {
                out.push_str(&self.username);
                username_end = at(&out);
                if !self.password.is_empty() {
                    out.push(':');
                    out.push_str(&self.password);
                }
                out.push('@');
            } else {
                username_end = at(&out);
            }
            host_start = at(&out);
            out.push_str(&self.host);
            host_end = at(&out);
            if let Some(port) = self.port {
                out.push(':');
                push_decimal(&mut out, u32::from(port));
            }
        } else {
            username_end = at(&out);
            host_start = username_end;
            host_end = username_end;
            if dot_slash {
                out.push_str("/.");
            }
        }
        let path_start = at(&out);
        out.push_str(&self.path);
        let query_start = at(&out);
        if self.has_query {
            out.push('?');
            out.push_str(&self.query);
        }
        let fragment_start = at(&out);
        if self.has_fragment {
            out.push('#');
            out.push_str(&self.fragment);
        }
        Ok(Url {
            serialization: out.into_boxed_str(),
            scheme_end,
            username_end,
            host_start,
            host_end,
            path_start,
            query_start,
            fragment_start,
            port: if has_host { self.port.unwrap_or(0) } else { 0 },
            host_kind: self.host_kind,
            opaque_path: self.opaque_path,
        })
    }
}

/// Removes ASCII tab and newline everywhere and, for a fresh parse, leading
/// and trailing C0 control or space.
pub(crate) fn clean(input: &str, trim: bool) -> Cow<'_, str> {
    let input = if trim {
        input.trim_matches(|c: char| c <= ' ')
    } else {
        input
    };
    if input.bytes().any(|b| matches!(b, b'\t' | b'\n' | b'\r')) {
        Cow::Owned(
            input
                .chars()
                .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
                .collect(),
        )
    } else {
        Cow::Borrowed(input)
    }
}

/// The basic URL parser's state machine. `input` has been through
/// [`clean`]. With a `state_override` the record is an existing URL being
/// changed by a setter, and an `Err` only says the setter stopped early.
pub(crate) fn run(
    input: &str,
    base: Option<&Url>,
    url: &mut Record,
    state_override: Option<State>,
) -> Result<(), ParseError> {
    // The buffer lives in the record so that its allocation is reused.
    let mut buffer = std::mem::take(&mut url.buffer);
    buffer.clear();
    let result = run_states(input, base, url, state_override, &mut buffer);
    url.buffer = buffer;
    result
}

fn run_states(
    input: &str,
    base: Option<&Url>,
    url: &mut Record,
    state_override: Option<State>,
    buffer: &mut String,
) -> Result<(), ParseError> {
    let bytes = input.as_bytes();
    let overridden = state_override.is_some();
    let mut state = state_override.unwrap_or(State::SchemeStart);
    let mut at_sign_seen = false;
    let mut inside_brackets = false;
    let mut password_token_seen = false;
    let mut pointer = 0usize;
    // In the authority state the standard's buffer is always the input from
    // here up to the pointer, so the slice stands in for it.
    let mut authority_from = 0usize;

    loop {
        // c, the EOF code point being `None`.
        let c = match bytes.get(pointer) {
            None => None,
            Some(&byte) if byte.is_ascii() => Some(byte as char),
            Some(_) => input.get(pointer..).and_then(|rest| rest.chars().next()),
        };
        let width = c.map_or(0, char::len_utf8);
        // remaining, as bytes; only looked at when c is not EOF.
        let remaining = bytes.get(pointer + width..).unwrap_or_default();
        let mut again = false;

        match state {
            State::SchemeStart => match c {
                Some(letter) if letter.is_ascii_alphabetic() => {
                    buffer.push(letter.to_ascii_lowercase());
                    state = State::Scheme;
                }
                _ if !overridden => {
                    state = State::NoScheme;
                    again = true;
                }
                // Only the protocol setter gets here; it drops the error.
                _ => return Err(ParseError::RelativeUrlWithoutBase),
            },

            State::Scheme => match c {
                Some(ch) if ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.') => {
                    buffer.push(ch.to_ascii_lowercase());
                }
                Some(':') => {
                    if overridden {
                        if url.is_special() != is_special(buffer) {
                            return Ok(());
                        }
                        if (url.includes_credentials() || url.port.is_some()) && buffer == "file" {
                            return Ok(());
                        }
                        if url.scheme == "file" && url.host_kind == HostKind::Empty {
                            return Ok(());
                        }
                    }
                    url.set_scheme(buffer);
                    if overridden {
                        if url.port == default_port(&url.scheme) {
                            url.port = None;
                        }
                        return Ok(());
                    }
                    buffer.clear();
                    if url.scheme == "file" {
                        state = State::File;
                    } else if url.is_special()
                        && base.is_some_and(|base| base.scheme() == url.scheme)
                    {
                        state = State::SpecialRelativeOrAuthority;
                    } else if url.is_special() {
                        state = State::SpecialAuthoritySlashes;
                    } else if remaining.first() == Some(&b'/') {
                        state = State::PathOrAuthority;
                        pointer += 1;
                    } else {
                        url.path.clear();
                        url.opaque_path = true;
                        state = State::OpaquePath;
                    }
                }
                _ if !overridden => {
                    // Start over from the first code point.
                    buffer.clear();
                    state = State::NoScheme;
                    pointer = 0;
                    continue;
                }
                // Only the protocol setter gets here; it drops the error.
                _ => return Err(ParseError::RelativeUrlWithoutBase),
            },

            State::NoScheme => {
                let Some(base) = base else {
                    return Err(ParseError::RelativeUrlWithoutBase);
                };
                if base.has_opaque_path() {
                    if c != Some('#') {
                        return Err(ParseError::RelativeUrlWithoutBase);
                    }
                    url.set_scheme(base.scheme());
                    url.copy_path(base);
                    url.copy_query(base);
                    url.start_fragment();
                    state = State::Fragment;
                } else if base.scheme() != "file" {
                    state = State::Relative;
                    again = true;
                } else {
                    state = State::File;
                    again = true;
                }
            }

            State::SpecialRelativeOrAuthority => {
                if c == Some('/') && remaining.first() == Some(&b'/') {
                    state = State::SpecialAuthorityIgnoreSlashes;
                    pointer += 1;
                } else {
                    state = State::Relative;
                    again = true;
                }
            }

            State::PathOrAuthority => {
                if c == Some('/') {
                    state = State::Authority;
                    authority_from = pointer + 1;
                } else {
                    state = State::Path;
                    again = true;
                }
            }

            State::Relative => {
                // Reached only with a base whose path is a list.
                let Some(base) = base else {
                    return Err(ParseError::RelativeUrlWithoutBase);
                };
                url.set_scheme(base.scheme());
                if c == Some('/') || (url.is_special() && c == Some('\\')) {
                    state = State::RelativeSlash;
                } else {
                    url.copy_authority(base);
                    url.copy_path(base);
                    match c {
                        Some('?') => {
                            url.start_query();
                            state = State::Query;
                        }
                        Some('#') => {
                            url.copy_query(base);
                            url.start_fragment();
                            state = State::Fragment;
                        }
                        Some(_) => {
                            url.clear_query();
                            url.shorten_path();
                            state = State::Path;
                            again = true;
                        }
                        None => url.copy_query(base),
                    }
                }
            }

            State::RelativeSlash => {
                if url.is_special() && matches!(c, Some('/' | '\\')) {
                    state = State::SpecialAuthorityIgnoreSlashes;
                } else if c == Some('/') {
                    state = State::Authority;
                    authority_from = pointer + 1;
                } else {
                    if let Some(base) = base {
                        url.copy_authority(base);
                    }
                    state = State::Path;
                    again = true;
                }
            }

            State::SpecialAuthoritySlashes => {
                state = State::SpecialAuthorityIgnoreSlashes;
                if c == Some('/') && remaining.first() == Some(&b'/') {
                    pointer += 1;
                } else {
                    again = true;
                }
            }

            State::SpecialAuthorityIgnoreSlashes => {
                if !matches!(c, Some('/' | '\\')) {
                    state = State::Authority;
                    authority_from = pointer;
                    again = true;
                }
            }

            State::Authority => {
                if c == Some('@') {
                    let buffer = input.get(authority_from..pointer).unwrap_or_default();
                    if at_sign_seen {
                        // Prepend "%40" to buffer; none of its three code
                        // points is in the userinfo percent-encode set.
                        let target = if password_token_seen {
                            &mut url.password
                        } else {
                            &mut url.username
                        };
                        target.push_str("%40");
                    }
                    at_sign_seen = true;
                    for code_point in buffer.chars() {
                        if code_point == ':' && !password_token_seen {
                            password_token_seen = true;
                            continue;
                        }
                        let target = if password_token_seen {
                            &mut url.password
                        } else {
                            &mut url.username
                        };
                        encode_char(code_point, percent::USERINFO, target);
                    }
                    authority_from = pointer + 1;
                } else if matches!(c, None | Some('/' | '?' | '#'))
                    || (url.is_special() && c == Some('\\'))
                {
                    if at_sign_seen && authority_from == pointer {
                        return Err(ParseError::EmptyHost);
                    }
                    // Decrease pointer by buffer's length + 1: the host
                    // state reads the buffer again from its start.
                    pointer = authority_from;
                    state = State::Host;
                    continue;
                }
                // Otherwise c joins the buffer, which is the slice.
            }

            State::Host | State::Hostname => {
                if overridden && url.scheme == "file" {
                    state = State::FileHost;
                    again = true;
                } else if c == Some(':') && !inside_brackets {
                    if buffer.is_empty() {
                        return Err(ParseError::EmptyHost);
                    }
                    if state_override == Some(State::Hostname) {
                        return Err(ParseError::InvalidHostCodePoint);
                    }
                    url.parse_host(buffer)?;
                    buffer.clear();
                    state = State::Port;
                } else if matches!(c, None | Some('/' | '?' | '#'))
                    || (url.is_special() && c == Some('\\'))
                {
                    again = true;
                    // An empty host is a failure for a special URL, and for
                    // a setter that would leave credentials or a port
                    // without a host.
                    if buffer.is_empty()
                        && (url.is_special()
                            || (overridden && (url.includes_credentials() || url.port.is_some())))
                    {
                        return Err(ParseError::EmptyHost);
                    }
                    url.parse_host(buffer)?;
                    buffer.clear();
                    state = State::PathStart;
                    if overridden {
                        return Ok(());
                    }
                } else if let Some(ch) = c {
                    if ch == '[' {
                        inside_brackets = true;
                    }
                    if ch == ']' {
                        inside_brackets = false;
                    }
                    buffer.push(ch);
                }
            }

            State::Port => {
                if let Some(digit) = c.filter(char::is_ascii_digit) {
                    buffer.push(digit);
                } else if matches!(c, None | Some('/' | '?' | '#'))
                    || (url.is_special() && c == Some('\\'))
                    || overridden
                {
                    if !buffer.is_empty() {
                        let mut port: u32 = 0;
                        for digit in buffer.bytes() {
                            port = port * 10 + u32::from(digit - b'0');
                            if port > 0xFFFF {
                                return Err(ParseError::InvalidPort);
                            }
                        }
                        let port = port as u16;
                        url.port = (default_port(&url.scheme) != Some(port)).then_some(port);
                        buffer.clear();
                        if overridden {
                            return Ok(());
                        }
                    }
                    if overridden {
                        return Err(ParseError::InvalidPort);
                    }
                    state = State::PathStart;
                    again = true;
                } else {
                    return Err(ParseError::InvalidPort);
                }
            }

            State::File => {
                url.set_scheme("file");
                url.set_empty_host();
                if matches!(c, Some('/' | '\\')) {
                    state = State::FileSlash;
                } else if let Some(base) = base.filter(|base| base.scheme() == "file") {
                    url.copy_host(base);
                    url.copy_path(base);
                    match c {
                        Some('?') => {
                            url.start_query();
                            state = State::Query;
                        }
                        Some('#') => {
                            url.copy_query(base);
                            url.start_fragment();
                            state = State::Fragment;
                        }
                        Some(_) => {
                            url.clear_query();
                            let rest = bytes.get(pointer..).unwrap_or_default();
                            if starts_with_windows_drive_letter(rest) {
                                url.path.clear();
                            } else {
                                url.shorten_path();
                            }
                            state = State::Path;
                            again = true;
                        }
                        None => url.copy_query(base),
                    }
                } else {
                    state = State::Path;
                    again = true;
                }
            }

            State::FileSlash => {
                if matches!(c, Some('/' | '\\')) {
                    state = State::FileHost;
                } else {
                    if let Some(base) = base.filter(|base| base.scheme() == "file") {
                        url.copy_host(base);
                        let rest = bytes.get(pointer..).unwrap_or_default();
                        // base's path[0], if the base has a path at all.
                        let first = base.pathname().split('/').nth(1).unwrap_or_default();
                        if !starts_with_windows_drive_letter(rest)
                            && is_normalized_windows_drive_letter(first.as_bytes())
                        {
                            url.append_segment(first);
                        }
                    }
                    state = State::Path;
                    again = true;
                }
            }

            State::FileHost => {
                if matches!(c, None | Some('/' | '\\' | '?' | '#')) {
                    again = true;
                    if !overridden && is_windows_drive_letter(buffer.as_bytes()) {
                        // The buffer is kept: the path state uses it as the
                        // first segment.
                        state = State::Path;
                    } else if buffer.is_empty() {
                        url.set_empty_host();
                        if overridden {
                            return Ok(());
                        }
                        state = State::PathStart;
                    } else {
                        url.parse_host(buffer)?;
                        if url.host == "localhost" {
                            url.set_empty_host();
                        }
                        if overridden {
                            return Ok(());
                        }
                        buffer.clear();
                        state = State::PathStart;
                    }
                } else if let Some(ch) = c {
                    buffer.push(ch);
                }
            }

            State::PathStart => {
                if url.is_special() {
                    state = State::Path;
                    if !matches!(c, Some('/' | '\\')) {
                        again = true;
                    }
                } else if !overridden && c == Some('?') {
                    url.start_query();
                    state = State::Query;
                } else if !overridden && c == Some('#') {
                    url.start_fragment();
                    state = State::Fragment;
                } else if c.is_some() {
                    state = State::Path;
                    if c != Some('/') {
                        again = true;
                    }
                } else if overridden && url.host_kind == HostKind::None {
                    url.append_segment("");
                }
            }

            State::Path => {
                let slash = c == Some('/') || (url.is_special() && c == Some('\\'));
                if slash || c.is_none() || (!overridden && matches!(c, Some('?' | '#'))) {
                    if is_double_dot(buffer) {
                        url.shorten_path();
                        if !slash {
                            url.append_segment("");
                        }
                    } else if is_single_dot(buffer) {
                        if !slash {
                            url.append_segment("");
                        }
                    } else {
                        if url.scheme == "file"
                            && url.path.is_empty()
                            && is_windows_drive_letter(buffer.as_bytes())
                        {
                            buffer.replace_range(1..2, ":");
                        }
                        url.append_segment(buffer);
                    }
                    buffer.clear();
                    if c == Some('?') {
                        url.start_query();
                        state = State::Query;
                    }
                    if c == Some('#') {
                        url.start_fragment();
                        state = State::Fragment;
                    }
                } else if let Some(ch) = c {
                    encode_char(ch, percent::PATH, buffer);
                }
            }

            State::OpaquePath => match c {
                Some('?') => {
                    url.start_query();
                    state = State::Query;
                }
                Some('#') => {
                    url.start_fragment();
                    state = State::Fragment;
                }
                Some(' ') => {
                    if matches!(remaining.first(), Some(b'?' | b'#')) {
                        url.path.push_str("%20");
                    } else {
                        url.path.push(' ');
                    }
                }
                Some(ch) => encode_char(ch, percent::C0_CONTROL, &mut url.path),
                None => {}
            },

            State::Query => {
                // The encoding is always UTF-8 here, so each code point can
                // be encoded as it arrives instead of buffering the query.
                if !overridden && c == Some('#') {
                    url.start_fragment();
                    state = State::Fragment;
                } else if let Some(ch) = c {
                    let set = if url.is_special() {
                        percent::SPECIAL_QUERY
                    } else {
                        percent::QUERY
                    };
                    encode_char(ch, set, &mut url.query);
                }
            }

            State::Fragment => {
                if let Some(ch) = c {
                    encode_char(ch, percent::FRAGMENT, &mut url.fragment);
                }
            }
        }

        if again {
            continue;
        }
        if c.is_none() {
            return Ok(());
        }
        pointer += width;
    }
}

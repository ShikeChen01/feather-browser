//! WHATWG URL §5 `application/x-www-form-urlencoded` and §6.2
//! `URLSearchParams`.
//!
//! Parsing and serializing are `feather-url`'s
//! [`form_urlencoded`](feather_url::form_urlencoded) (one implementation
//! for the engine); this module adds the `URLSearchParams` list operations
//! and the link to a [`Url`]'s query. A list holds at most [`MAX_PAIRS`]
//! pairs: parsing keeps the first `MAX_PAIRS` and `append` beyond it is
//! refused.

use std::cmp::Ordering;
use std::fmt;

use feather_url::Url;

/// Cap on the number of name-value pairs a list may hold.
pub const MAX_PAIRS: usize = 1 << 20;

/// `URLSearchParams`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UrlSearchParams {
    list: Vec<(String, String)>,
}

/// URL §5.1 `application/x-www-form-urlencoded` parser (capped at
/// [`MAX_PAIRS`]).
pub fn parse_urlencoded(input: &[u8]) -> Vec<(String, String)> {
    let mut list = feather_url::form_urlencoded::parse(input);
    list.truncate(MAX_PAIRS);
    list
}

/// URL §5.2 `application/x-www-form-urlencoded` serializer.
pub fn serialize_urlencoded<'a>(pairs: impl IntoIterator<Item = (&'a str, &'a str)>) -> String {
    feather_url::form_urlencoded::serialize(pairs)
}

/// Compares two strings by UTF-16 code units (JS string order).
pub fn cmp_utf16(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

fn owned(s: &str) -> Option<String> {
    let mut o = String::new();
    o.try_reserve_exact(s.len()).ok()?;
    o.push_str(s);
    Some(o)
}

impl UrlSearchParams {
    /// An empty list.
    pub fn new() -> Self {
        Self::default()
    }

    /// The `searchParams` of `url` (URL §6.1 "initialize" from its query).
    pub fn from_url(url: &Url) -> Self {
        Self {
            list: parse_urlencoded(url.query().unwrap_or("").as_bytes()),
        }
    }

    /// URL §6.2 "update steps": writes this list into `url`'s query (an
    /// empty list removes the query). Call after every mutating method when
    /// the list belongs to a `URL` object.
    pub fn update_url(&self, url: &mut Url) {
        // The serializer only emits characters the query state keeps as
        // they are, so the search setter stores exactly this string.
        url.set_search(&self.serialize());
    }

    /// `new URLSearchParams(string)`: strips one leading `?` and parses.
    pub fn parse(input: &str) -> Self {
        let input = input.strip_prefix('?').unwrap_or(input);
        Self {
            list: parse_urlencoded(input.as_bytes()),
        }
    }

    /// `new URLSearchParams(sequence)` / record initializer.
    pub fn from_pairs<'a>(pairs: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        let mut p = Self::new();
        for (n, v) in pairs {
            p.append(n, v);
        }
        p
    }

    /// `size`.
    pub fn size(&self) -> usize {
        self.list.len()
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// `append(name, value)`. Returns `false` if the pair cap or an
    /// allocation failure prevented it.
    pub fn append(&mut self, name: &str, value: &str) -> bool {
        if self.list.len() >= MAX_PAIRS || self.list.try_reserve(1).is_err() {
            return false;
        }
        let (Some(n), Some(v)) = (owned(name), owned(value)) else {
            return false;
        };
        self.list.push((n, v));
        true
    }

    /// `delete(name, value)`.
    pub fn delete(&mut self, name: &str, value: Option<&str>) {
        self.list
            .retain(|(n, v)| !(n == name && value.is_none_or(|val| v == val)));
    }

    /// `get(name)`.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.list
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// `getAll(name)`.
    pub fn get_all(&self, name: &str) -> Vec<&str> {
        self.list
            .iter()
            .filter(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
            .collect()
    }

    /// `has(name, value)`.
    pub fn has(&self, name: &str, value: Option<&str>) -> bool {
        self.list
            .iter()
            .any(|(n, v)| n == name && value.is_none_or(|val| v == val))
    }

    /// `set(name, value)`: replaces the first pair named `name`, removes the
    /// others, or appends.
    pub fn set(&mut self, name: &str, value: &str) {
        let Some(first) = self.list.iter().position(|(n, _)| n == name) else {
            self.append(name, value);
            return;
        };
        if let Some(v) = owned(value) {
            self.list[first].1 = v;
        }
        let mut index = 0usize;
        self.list.retain(|(n, _)| {
            let keep = index <= first || n != name;
            index += 1;
            keep
        });
    }

    /// `sort()`: stable sort by name in UTF-16 code-unit order.
    pub fn sort(&mut self) {
        self.list.sort_by(|a, b| cmp_utf16(&a.0, &b.0));
    }

    /// `entries()` / iteration.
    pub fn entries(&self) -> impl Iterator<Item = (&str, &str)> {
        self.list.iter().map(|(n, v)| (n.as_str(), v.as_str()))
    }

    /// `keys()`.
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.list.iter().map(|(n, _)| n.as_str())
    }

    /// `values()`.
    pub fn values(&self) -> impl Iterator<Item = &str> {
        self.list.iter().map(|(_, v)| v.as_str())
    }

    /// The stringifier (`toString()`); also what a URL's query becomes in
    /// the "update steps" (set the query to null when [`is_empty`](Self::is_empty)).
    pub fn serialize(&self) -> String {
        serialize_urlencoded(self.entries())
    }
}

impl fmt::Display for UrlSearchParams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.serialize())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_basic() {
        let p = UrlSearchParams::parse("?a=1&b=2&&a=3&c&=x&d=");
        let e: Vec<_> = p.entries().collect();
        assert_eq!(e, vec![("a", "1"), ("b", "2"), ("a", "3"), ("c", ""), ("", "x"), ("d", "")]);
        assert_eq!(p.get("a"), Some("1"));
        assert_eq!(p.get_all("a"), vec!["1", "3"]);
        assert_eq!(p.get("zz"), None);
        assert_eq!(p.size(), 6);
        // Only one leading '?' is stripped.
        let q = UrlSearchParams::parse("??x=1");
        assert_eq!(q.entries().collect::<Vec<_>>(), vec![("?x", "1")]);
    }

    #[test]
    fn parse_decoding() {
        let p = UrlSearchParams::parse("a+b=c+d&%41%62=%zz%4&e=%E2%82%AC&f=%FF%FE&g=a=b");
        let e: Vec<_> = p.entries().collect();
        assert_eq!(e[0], ("a b", "c d"));
        assert_eq!(e[1], ("Ab", "%zz%4"));
        assert_eq!(e[2], ("e", "\u{20AC}"));
        assert_eq!(e[3], ("f", "\u{FFFD}\u{FFFD}"));
        assert_eq!(e[4], ("g", "a=b"));
        // %2B decodes to a literal plus, not a space.
        assert_eq!(UrlSearchParams::parse("q=%2B+").get("q"), Some("+ "));
    }

    #[test]
    fn serialize_byte_set() {
        let p = UrlSearchParams::from_pairs([("a b", "c&d=e"), ("*-._~", "\u{20AC}+/?")]);
        assert_eq!(p.serialize(), "a+b=c%26d%3De&*-._%7E=%E2%82%AC%2B%2F%3F");
        assert_eq!(p.to_string(), p.serialize());
        assert_eq!(UrlSearchParams::new().serialize(), "");
    }

    #[test]
    fn round_trip() {
        let original = UrlSearchParams::from_pairs([
            ("name", "J\u{F6}rg M\u{FC}ller"),
            ("emoji", "\u{1F600}"),
            ("sym", "&=+%#?/ "),
            ("", ""),
        ]);
        let s = original.serialize();
        assert_eq!(UrlSearchParams::parse(&s), original);
        let again = UrlSearchParams::parse(&s).serialize();
        assert_eq!(again, s);
    }

    #[test]
    fn delete_has_set() {
        let mut p = UrlSearchParams::parse("a=1&b=2&a=3&a=1");
        assert!(p.has("a", None));
        assert!(p.has("a", Some("3")));
        assert!(!p.has("a", Some("4")));
        p.delete("a", Some("1"));
        assert_eq!(p.serialize(), "b=2&a=3");
        p.append("a", "5");
        p.set("a", "9");
        assert_eq!(p.serialize(), "b=2&a=9");
        p.set("c", "new");
        assert_eq!(p.serialize(), "b=2&a=9&c=new");
        p.delete("a", None);
        assert!(!p.has("a", None));
        assert_eq!(p.size(), 2);
    }

    #[test]
    fn sort_utf16_stable() {
        // U+FFFD (BMP, 0xFFFD) sorts *after* U+1F600 (surrogates 0xD83D…) in
        // UTF-16 order, although it is smaller as a code point.
        let mut p = UrlSearchParams::from_pairs([
            ("\u{FFFD}", "bmp"),
            ("z", "1"),
            ("\u{1F600}", "astral"),
            ("a", "first"),
            ("z", "2"),
            ("a", "second"),
        ]);
        p.sort();
        let e: Vec<_> = p.entries().collect();
        assert_eq!(
            e,
            vec![
                ("a", "first"),
                ("a", "second"),
                ("z", "1"),
                ("z", "2"),
                ("\u{1F600}", "astral"),
                ("\u{FFFD}", "bmp"),
            ]
        );
        assert_eq!(cmp_utf16("\u{1F600}", "\u{FFFD}"), Ordering::Less);
        assert_eq!("\u{1F600}".cmp("\u{FFFD}"), Ordering::Greater);
    }

    #[test]
    fn hostile_inputs() {
        let many = "&".repeat(100_000);
        assert!(UrlSearchParams::parse(&many).is_empty());
        let pct = "%".repeat(10_000) + "=" + &"%F0%9F".repeat(1000);
        let p = UrlSearchParams::parse(&pct);
        assert_eq!(p.size(), 1);
        assert_eq!(p.keys().next().map(str::len), Some(10_000));
        assert!(p.values().next().is_some_and(|v| v.chars().all(|c| c == '\u{FFFD}')));
    }

    #[test]
    fn linked_to_url_query() {
        let Ok(mut url) = Url::parse("https://example.com/p?b=2&a=1+x#frag", None) else {
            panic!("parse");
        };
        let mut params = UrlSearchParams::from_url(&url);
        assert_eq!(params.get("a"), Some("1 x"));
        params.sort();
        params.append("c", "\u{20AC} &");
        params.update_url(&mut url);
        assert_eq!(url.href(), "https://example.com/p?a=1+x&b=2&c=%E2%82%AC+%26#frag");
        params.delete("a", None);
        params.delete("b", None);
        params.delete("c", None);
        params.update_url(&mut url);
        assert_eq!(url.href(), "https://example.com/p#frag", "empty list removes the query");
        assert_eq!(url.query(), None);
    }
}

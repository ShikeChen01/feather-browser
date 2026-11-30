//! The Public Suffix List (<https://publicsuffix.org/list/>): public
//! suffixes and registrable domains, for cookie `Domain` checks and for
//! sites (`SameSite`).
//!
//! The rules are the official list compiled into [`crate::psl_data`] by
//! `engine/tools/psl-gen.mjs`; [`PSL_VERSION`] and [`PSL_COMMIT`] say which
//! copy. Lookups binary-search the sorted tables in place: nothing is
//! allocated, at start-up or per call.
//!
//! The algorithm is the list's own (<https://github.com/publicsuffix/list/wiki/Format>):
//! an exception rule (`!www.ck`) beats everything, otherwise the matching rule
//! with the most labels wins, a wildcard (`*.ck`) matching any one label, and
//! when no rule matches the implicit rule `*` makes the last label the
//! public suffix.

use crate::psl_data::{EXCEPTIONS, RULES, WILDCARDS};
pub use crate::psl_data::{PSL_COMMIT, PSL_VERSION};

/// Longest host this module looks at; longer names are not valid DNS names
/// and are treated label by label only up to this many bytes from the end.
const MAX_HOST_BYTES: usize = 253;

/// Binary search over a table of `\n`-terminated lines sorted by byte.
fn table_contains(table: &str, key: &str) -> bool {
    let bytes = table.as_bytes();
    let key = key.as_bytes();
    // `lo` is always the start of a line; `hi` is a line start or the end.
    let mut lo = 0usize;
    let mut hi = bytes.len();
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        // Start of the line holding `mid`.
        let start = match bytes[lo..mid].iter().rposition(|&b| b == b'\n') {
            Some(at) => lo + at + 1,
            None => lo,
        };
        let end = match bytes[start..hi].iter().position(|&b| b == b'\n') {
            Some(at) => start + at,
            None => hi,
        };
        match bytes[start..end].cmp(key) {
            std::cmp::Ordering::Equal => return true,
            std::cmp::Ordering::Less => lo = end + 1,
            std::cmp::Ordering::Greater => hi = start,
        }
    }
    false
}

/// Byte offsets at which each suffix of `host` starts, longest first:
/// `a.b.c` gives `0` (`a.b.c`), `2` (`b.c`), `4` (`c`).
fn suffix_starts(host: &str) -> impl Iterator<Item = usize> + '_ {
    std::iter::once(0).chain(
        host.bytes()
            .enumerate()
            .filter(|&(_, b)| b == b'.')
            .map(|(at, _)| at + 1),
    )
}

/// The text after the first label of `suffix` (`b.c` for `a.b.c`), if any.
fn parent(suffix: &str) -> Option<&str> {
    suffix.split_once('.').map(|(_, rest)| rest)
}

/// Normalizes the host as the tables store names: no trailing dot. Returns
/// `None` for names that cannot be domains (empty, empty labels, too long,
/// non-ASCII or upper case, which a parsed URL host never is).
fn normalize(host: &str) -> Option<&str> {
    let host = host.strip_suffix('.').unwrap_or(host);
    if host.is_empty()
        || host.len() > MAX_HOST_BYTES
        || host.starts_with('.')
        || host.contains("..")
        || host
            .bytes()
            .any(|b| !b.is_ascii() || b.is_ascii_uppercase())
    {
        return None;
    }
    Some(host)
}

/// The public suffix of `host` (a lower-case ASCII domain, as a parsed URL
/// gives it): `co.uk` for `www.example.co.uk`, `github.io` for
/// `user.github.io`, `www.ck`'s is `ck`, any `x.ck`'s is `x.ck`.
///
/// A host that is itself a public suffix is its own (`co.uk` gives
/// `co.uk`). An unlisted top-level label is a public suffix by the implicit
/// `*` rule (`localhost`, `example.test` gives `test`). Returns `None` for a
/// name that cannot be a domain (empty, `a..b`, upper case, non-ASCII).
/// IP addresses are the caller's business: they have no public suffix.
pub fn public_suffix(host: &str) -> Option<&str> {
    let host = normalize(host)?;
    // Exception rules take priority over every other rule; the public suffix
    // is then the exception with its leftmost label removed.
    for start in suffix_starts(host) {
        let suffix = &host[start..];
        if table_contains(EXCEPTIONS, suffix) {
            return Some(parent(suffix).unwrap_or(suffix));
        }
    }
    // Otherwise the longest matching normal or wildcard rule.
    for start in suffix_starts(host) {
        let suffix = &host[start..];
        if table_contains(RULES, suffix) {
            return Some(suffix);
        }
        if let Some(rest) = parent(suffix)
            && table_contains(WILDCARDS, rest)
        {
            return Some(suffix);
        }
    }
    // The implicit `*` rule: the last label.
    Some(host.rsplit('.').next().unwrap_or(host))
}

/// Whether `domain` is a public suffix: `com`, `co.uk`, `github.io`,
/// `anything.ck` (but not `www.ck`). Invalid names count as public suffixes,
/// so a cookie can never be scoped to them.
pub fn is_public_suffix(domain: &str) -> bool {
    match (normalize(domain), public_suffix(domain)) {
        (Some(host), Some(suffix)) => host.len() == suffix.len(),
        _ => true,
    }
}

/// The registrable domain (eTLD+1) of `host`: the public suffix and one more
/// label. `example.co.uk` for `www.example.co.uk`, `user.github.io` for
/// `a.user.github.io`. `None` when `host` is itself a public suffix or not a
/// valid domain name.
pub fn registrable_domain(host: &str) -> Option<&str> {
    let host = normalize(host)?;
    let suffix = public_suffix(host)?;
    if suffix.len() >= host.len() {
        return None;
    }
    // `host` ends with `.` + suffix; take one more label to the left.
    let before = host.len() - suffix.len() - 1;
    let start = host[..before].rfind('.').map_or(0, |dot| dot + 1);
    Some(&host[start..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_are_sorted_and_searchable() {
        for table in [RULES, WILDCARDS, EXCEPTIONS] {
            let lines: Vec<&str> = table.lines().collect();
            assert!(lines.windows(2).all(|w| w[0] < w[1]), "unsorted table");
            for line in &lines {
                assert!(table_contains(table, line), "{line}");
            }
        }
        assert!(RULES.lines().count() > 9000);
        assert!(!table_contains(RULES, ""));
        assert!(!table_contains(RULES, "zzzzzzzz"));
        assert!(!table_contains(RULES, "0"));
        assert!(!table_contains("", "a"));
        assert!(table_contains("a\nb\nc\n", "b"));
        assert!(table_contains("a\nb\nc", "c"));
        assert!(!table_contains("a\nc\n", "b"));
    }

    #[test]
    fn suffixes_follow_the_list() {
        let cases = [
            ("com", "com"),
            ("example.com", "com"),
            ("www.example.co.uk", "co.uk"),
            ("co.uk", "co.uk"),
            ("user.github.io", "github.io"),
            ("a.user.github.io", "github.io"),
            ("myblog.blogspot.com", "blogspot.com"),
            ("www.ck", "ck"),
            ("foo.www.ck", "ck"),
            ("other.ck", "other.ck"),
            ("a.other.ck", "other.ck"),
            ("ck", "ck"),
            ("city.kawasaki.jp", "kawasaki.jp"),
            ("x.foo.kawasaki.jp", "foo.kawasaki.jp"),
            ("localhost", "localhost"),
            ("example.test", "test"),
            ("example.com.", "com"),
            ("shop.example.sch.uk", "example.sch.uk"),
            ("sch.uk", "uk"),
            ("xn--85x722f.xn--55qx5d.cn", "xn--55qx5d.cn"),
        ];
        for (host, suffix) in cases {
            assert_eq!(public_suffix(host), Some(suffix), "{host}");
        }
        for bad in ["", ".", "a..b", ".a", "EXAMPLE.com", "exämple.com"] {
            assert_eq!(public_suffix(bad), None, "{bad:?}");
            assert!(is_public_suffix(bad), "{bad:?}");
        }
    }

    #[test]
    fn registrable_domains_and_public_suffix_checks() {
        let cases = [
            ("www.example.co.uk", Some("example.co.uk")),
            ("example.co.uk", Some("example.co.uk")),
            ("co.uk", None),
            ("a.b.user.github.io", Some("user.github.io")),
            ("github.io", None),
            ("www.ck", Some("www.ck")),
            ("a.www.ck", Some("www.ck")),
            ("x.ck", None),
            ("a.x.ck", Some("a.x.ck")),
            ("blogspot.com", None),
            ("me.blogspot.com", Some("me.blogspot.com")),
            ("sub.example.com", Some("example.com")),
            ("localhost", None),
        ];
        for (host, expected) in cases {
            assert_eq!(registrable_domain(host), expected, "{host}");
        }
        for suffix in ["com", "co.uk", "github.io", "blogspot.com", "x.ck", "ck"] {
            assert!(is_public_suffix(suffix), "{suffix}");
        }
        for not_suffix in ["example.com", "www.ck", "user.github.io", "example.co.uk"] {
            assert!(!is_public_suffix(not_suffix), "{not_suffix}");
        }
        assert!(PSL_VERSION.starts_with("20"));
        assert_eq!(PSL_COMMIT.len(), 40);
    }

    #[test]
    fn hostile_names_never_panic() {
        let long = "a.".repeat(300) + "com";
        assert_eq!(public_suffix(&long), None);
        let max = "a.".repeat(125) + "com";
        assert_eq!(public_suffix(&max), Some("com"));
        for odd in ["\n", "a\nb", "-", "*.ck", "!www.ck", "..", "a."] {
            let _ = public_suffix(odd);
            let _ = registrable_domain(odd);
            let _ = is_public_suffix(odd);
        }
    }
}

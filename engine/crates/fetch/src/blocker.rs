//! Pure-Rust ad and tracker [`DomainBlocklist`].
//!
//! Supports Feather's built-in `assets/blocklist.txt` format as well as common
//! hosts-file (`0.0.0.0 domain`, `127.0.0.1 domain`, `::1 domain`) and AdBlock
//! domain (`||domain^`) lists.
//!
//! Matching runs in `O(label_count)` hash lookups without heap allocation for
//! lowercase ASCII hostnames, blocking exact domains and all subdomains while
//! never false-matching sibling suffixes (`nottracker.com` does not match
//! `tracker.com`).

use std::borrow::Cow;
use std::collections::HashSet;
use std::fmt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use feather_url::{Url, domain_to_ascii};

use crate::persist::{PersistError, read_bounded_file};

/// Hard file size cap when loading a blocklist from disk (32 MiB).
pub const MAX_BLOCKLIST_FILE_BYTES: u64 = 32 * 1024 * 1024;
/// Hard cap on distinct domains stored in a single [`DomainBlocklist`].
pub const MAX_BLOCKLIST_DOMAINS: usize = 500_000;
/// RFC 1035 maximum length of a DNS domain name.
const MAX_DOMAIN_LEN: usize = 253;

/// Thread-safe, exact-suffix ad and tracker domain blocklist.
///
/// Designed to be wrapped in an [`std::sync::Arc`] and shared between the
/// browser UI and [`crate::Fetcher`]: toggling [`Self::set_enabled`],
/// [`Self::set_block_top_level`], and reading [`Self::blocked_count`] are all
/// lock-free atomic operations.
pub struct DomainBlocklist {
    domains: HashSet<String>,
    enabled: AtomicBool,
    block_top_level: AtomicBool,
    blocked_count: AtomicU64,
}

impl Default for DomainBlocklist {
    fn default() -> Self {
        Self::new()
    }
}

impl Clone for DomainBlocklist {
    fn clone(&self) -> Self {
        Self {
            domains: self.domains.clone(),
            enabled: AtomicBool::new(self.is_enabled()),
            block_top_level: AtomicBool::new(self.blocks_top_level()),
            blocked_count: AtomicU64::new(self.blocked_count()),
        }
    }
}

impl fmt::Debug for DomainBlocklist {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DomainBlocklist")
            .field("len", &self.domains.len())
            .field("enabled", &self.is_enabled())
            .field("block_top_level", &self.blocks_top_level())
            .field("blocked_count", &self.blocked_count())
            .finish()
    }
}

impl DomainBlocklist {
    /// Creates an empty, enabled blocklist (subresources blocked; top-level
    /// navigations allowed by default).
    pub fn new() -> Self {
        Self {
            domains: HashSet::new(),
            enabled: AtomicBool::new(true),
            block_top_level: AtomicBool::new(false),
            blocked_count: AtomicU64::new(0),
        }
    }

    /// Parses a blocklist from text (Feather plain domain lists, hosts-file
    /// lines, and `||domain^` AdBlock domain rules).
    pub fn parse(text: &str) -> Self {
        let mut list = Self::new();
        list.extend_from_str(text);
        list
    }

    /// Loads and parses a blocklist from disk, enforcing [`MAX_BLOCKLIST_FILE_BYTES`]
    /// and [`MAX_BLOCKLIST_DOMAINS`].
    pub fn load_from_file(path: impl AsRef<Path>) -> Result<Self, PersistError> {
        let raw = read_bounded_file(path.as_ref(), MAX_BLOCKLIST_FILE_BYTES)?;
        let text = String::from_utf8(raw)
            .map_err(|_| PersistError::CorruptData("blocklist file is not valid UTF-8"))?;
        Ok(Self::parse(&text))
    }

    /// Parses additional rules from `text` into this blocklist, returning the
    /// number of newly added distinct domains.
    pub fn extend_from_str(&mut self, text: &str) -> usize {
        let mut added = 0usize;
        for raw_line in text.lines() {
            if self.domains.len() >= MAX_BLOCKLIST_DOMAINS {
                break;
            }
            for candidate in parse_blocklist_line(raw_line) {
                if self.domains.len() >= MAX_BLOCKLIST_DOMAINS {
                    break;
                }
                if self.add_domain(candidate) {
                    added += 1;
                }
            }
        }
        added
    }

    /// Normalizes and inserts a single domain into the blocklist.
    ///
    /// Returns `true` if the domain was valid, within [`MAX_BLOCKLIST_DOMAINS`],
    /// and newly inserted.
    pub fn add_domain(&mut self, domain: &str) -> bool {
        if self.domains.len() >= MAX_BLOCKLIST_DOMAINS {
            return false;
        }
        let Some(normalized) = normalize_domain(domain) else {
            return false;
        };
        if self.domains.contains(&normalized) {
            return false;
        }
        if self.domains.try_reserve(1).is_err() {
            return false;
        }
        self.domains.insert(normalized)
    }

    /// Number of distinct blocked domains currently loaded.
    pub fn len(&self) -> usize {
        self.domains.len()
    }

    /// Returns `true` if no domains are loaded.
    pub fn is_empty(&self) -> bool {
        self.domains.is_empty()
    }

    /// Returns whether blocking is currently enabled.
    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// Enables or disables blocking live (even while shared via `Arc`).
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
    }

    /// Builder-style toggle for whether blocking starts enabled.
    pub fn with_enabled(self, enabled: bool) -> Self {
        self.set_enabled(enabled);
        self
    }

    /// Returns whether top-level `RequestMode::Navigate` requests are also blocked.
    pub fn blocks_top_level(&self) -> bool {
        self.block_top_level.load(Ordering::Relaxed)
    }

    /// Configures whether top-level `RequestMode::Navigate` requests are blocked.
    pub fn set_block_top_level(&self, block: bool) {
        self.block_top_level.store(block, Ordering::Relaxed);
    }

    /// Builder-style configuration for blocking top-level navigations.
    pub fn with_block_top_level(self, block: bool) -> Self {
        self.set_block_top_level(block);
        self
    }

    /// Total number of requests blocked since creation (or last reset).
    pub fn blocked_count(&self) -> u64 {
        self.blocked_count.load(Ordering::Relaxed)
    }

    /// Resets the blocked request counter to zero.
    pub fn reset_blocked_count(&self) {
        self.blocked_count.store(0, Ordering::Relaxed);
    }

    /// Returns `true` if `host` matches any rule (exact domain or subdomain suffix),
    /// ignoring [`Self::is_enabled`] and without incrementing [`Self::blocked_count`].
    pub fn contains_host(&self, host: &str) -> bool {
        if self.domains.is_empty() {
            return false;
        }
        let Some(normalized) = normalize_host_for_lookup(host) else {
            return false;
        };
        let host_str: &str = normalized.as_ref();

        // IP literals only match exact entries (never dot-separated suffixes).
        if is_ip_literal(host_str) {
            return self.domains.contains(host_str);
        }

        // Exact O(label-count) subdomain suffix walk.
        let mut candidate = host_str;
        loop {
            if self.domains.contains(candidate) {
                return true;
            }
            match candidate.find('.') {
                Some(dot) => {
                    candidate = &candidate[dot + 1..];
                    if candidate.is_empty() {
                        return false;
                    }
                }
                None => return false,
            }
        }
    }

    /// Returns `true` if this blocklist is enabled and `host` matches a rule
    /// (without incrementing [`Self::blocked_count`]).
    pub fn is_blocked(&self, host: &str) -> bool {
        self.is_enabled() && self.contains_host(host)
    }

    /// Returns `true` if this blocklist is enabled and `url`'s host matches a rule
    /// (without incrementing [`Self::blocked_count`]).
    pub fn is_url_blocked(&self, url: &Url) -> bool {
        self.is_blocked(url.hostname())
    }

    /// Checks whether `host` should be blocked; when blocked, atomically increments
    /// [`Self::blocked_count`] and returns `true`.
    pub fn check_and_count_host(&self, host: &str) -> bool {
        if self.is_blocked(host) {
            self.blocked_count.fetch_add(1, Ordering::Relaxed);
            true
        } else {
            false
        }
    }
}

/// Extracts candidate domain tokens from a single blocklist line.
fn parse_blocklist_line(raw_line: &str) -> Vec<&str> {
    let trimmed = raw_line.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('#')
        || trimmed.starts_with('!')
        || trimmed.starts_with('[')
        || trimmed.starts_with("@@")
    {
        return Vec::new();
    }

    // Strip inline `#` comments (common in hosts and plain domain files).
    let without_comment = match trimmed.split_once('#') {
        Some((before, _)) => before.trim(),
        None => trimmed,
    };
    if without_comment.is_empty() {
        return Vec::new();
    }

    // AdBlock Plus domain rule: `||domain.example^` (pure domain rules only).
    if let Some(after_pipes) = without_comment.strip_prefix("||") {
        let domain_part = after_pipes.strip_suffix('^').unwrap_or(after_pipes);
        if domain_part.is_empty()
            || domain_part.contains(['/', '*', '$', '^', ' ', '\t'])
        {
            return Vec::new();
        }
        return vec![domain_part];
    }

    let mut tokens = without_comment.split_whitespace();
    let Some(first) = tokens.next() else {
        return Vec::new();
    };

    // Hosts-file format: `0.0.0.0 ads.example.com [more.example.com ...]`
    if is_hosts_sink_ip(first) {
        let mut out = Vec::new();
        for host in tokens {
            if !is_hosts_loopback_alias(host) {
                out.push(host);
            }
        }
        return out;
    }

    // Plain domain format: single domain token on the line.
    if tokens.next().is_some() {
        // Multi-token line with non-hosts first token: ignore to avoid misparsing prose.
        return Vec::new();
    }
    vec![first]
}

fn is_hosts_sink_ip(token: &str) -> bool {
    matches!(token, "0.0.0.0" | "127.0.0.1" | "::" | "::1")
}

fn is_hosts_loopback_alias(host: &str) -> bool {
    let h = host.strip_suffix('.').unwrap_or(host);
    h.eq_ignore_ascii_case("localhost")
        || h.eq_ignore_ascii_case("localhost.localdomain")
        || h.eq_ignore_ascii_case("local")
        || h.eq_ignore_ascii_case("broadcasthost")
        || h.eq_ignore_ascii_case("ip6-localhost")
        || h.eq_ignore_ascii_case("ip6-loopback")
        || is_hosts_sink_ip(h)
}

fn is_ip_literal(host: &str) -> bool {
    host.starts_with('[')
        || (!host.is_empty() && host.bytes().all(|b| b.is_ascii_digit() || b == b'.'))
}

fn is_valid_domain_bytes(s: &str) -> bool {
    if s.is_empty() || s.len() > MAX_DOMAIN_LEN {
        return false;
    }
    if s.starts_with('.') || s.ends_with('.') || s.contains("..") {
        return false;
    }
    for label in s.split('.') {
        if label.is_empty() || label.len() > 63 {
            return false;
        }
        if !label
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        {
            return false;
        }
    }
    true
}

/// Normalizes a domain rule to lowercase ASCII (punycode for IDN) with trailing `.` stripped.
fn normalize_domain(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('.');
    if trimmed.is_empty() || trimmed.len() > MAX_DOMAIN_LEN {
        return None;
    }
    let ascii = if trimmed.is_ascii() {
        trimmed.to_ascii_lowercase()
    } else {
        domain_to_ascii(trimmed, false)?
    };
    if !is_valid_domain_bytes(&ascii) {
        return None;
    }
    Some(ascii)
}

/// Zero-allocation fast path for already-lowercase ASCII hosts without trailing dot.
fn normalize_host_for_lookup(host: &str) -> Option<Cow<'_, str>> {
    let trimmed = host.trim().trim_end_matches('.');
    if trimmed.is_empty() || trimmed.len() > MAX_DOMAIN_LEN {
        return None;
    }
    if trimmed.is_ascii() {
        if trimmed.bytes().any(|b| b.is_ascii_uppercase()) {
            Some(Cow::Owned(trimmed.to_ascii_lowercase()))
        } else {
            Some(Cow::Borrowed(trimmed))
        }
    } else {
        domain_to_ascii(trimmed, false).map(Cow::Owned)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn parses_plain_hosts_adblock_comments_and_normalization() {
        let input = r#"
            # Comment line
            ! AdBlock comment
            [Adblock Plus 2.0]

            doubleclick.net
            ADS.Example.COM. # inline comment
            0.0.0.0 tracker.net sub-ad.org
            127.0.0.1 localhost localhost.localdomain
            127.0.0.1 metrics.example.org
            ::1 ipv6-tracker.test
            ||adblock-domain.example^
            ||UPPER.AdBlock.Example.^
            @@||exception-ignored.example^
            ||path-rule.example/ads/banner.js
            ||wildcard.*.example^
            ||options.example^$third-party
        "#;

        let list = DomainBlocklist::parse(input);
        assert_eq!(list.len(), 8);
        assert!(list.is_blocked("doubleclick.net"));
        assert!(list.is_blocked("ads.example.com"));
        assert!(list.is_blocked("tracker.net"));
        assert!(list.is_blocked("sub-ad.org"));
        assert!(list.is_blocked("metrics.example.org"));
        assert!(list.is_blocked("ipv6-tracker.test"));
        assert!(list.is_blocked("adblock-domain.example"));
        assert!(list.is_blocked("upper.adblock.example"));

        // Must NOT add hosts loopback aliases, exceptions, path rules, or wildcards.
        assert!(!list.is_blocked("localhost"));
        assert!(!list.is_blocked("exception-ignored.example"));
        assert!(!list.is_blocked("path-rule.example"));
        assert!(!list.is_blocked("options.example"));
    }

    #[test]
    fn exact_subdomain_suffix_matching_without_sibling_false_positives() {
        let list = DomainBlocklist::parse("tracker.com\nads.example.org\n");

        // Exact & multi-level subdomain matches (including case and trailing dot).
        assert!(list.is_blocked("tracker.com"));
        assert!(list.is_blocked("sub.tracker.com"));
        assert!(list.is_blocked("sub.a.tracker.com"));
        assert!(list.is_blocked("SUB.A.TRACKER.COM."));
        assert!(list.is_blocked("pixel.ads.example.org"));

        // Sibling suffix and prefix spoofing must NOT match!
        assert!(!list.is_blocked("nottracker.com"));
        assert!(!list.is_blocked("my-tracker.com"));
        assert!(!list.is_blocked("tracker.com.evil.org"));
        assert!(!list.is_blocked("example.org"));
        assert!(!list.is_blocked("badads.example.org"));
        assert!(!list.is_blocked(""));
    }

    #[test]
    fn enabled_toggle_and_atomic_blocked_counter() {
        let list = DomainBlocklist::parse("tracker.com\n");
        assert!(list.is_enabled());
        assert_eq!(list.blocked_count(), 0);

        // `is_blocked` does not increment count; `check_and_count_host` does.
        assert!(list.is_blocked("a.tracker.com"));
        assert_eq!(list.blocked_count(), 0);
        assert!(list.check_and_count_host("a.tracker.com"));
        assert!(list.check_and_count_host("tracker.com"));
        assert!(!list.check_and_count_host("safe.example.com"));
        assert_eq!(list.blocked_count(), 2);

        // Disabling stops blocking while preserving rules and count.
        list.set_enabled(false);
        assert!(!list.is_enabled());
        assert!(!list.is_blocked("tracker.com"));
        assert!(!list.check_and_count_host("tracker.com"));
        assert!(list.contains_host("tracker.com"));
        assert_eq!(list.blocked_count(), 2);

        list.set_enabled(true);
        assert!(list.check_and_count_host("b.tracker.com"));
        assert_eq!(list.blocked_count(), 3);

        list.reset_blocked_count();
        assert_eq!(list.blocked_count(), 0);
    }

    #[test]
    fn parses_real_feather_assets_blocklist_if_present() {
        // `CARGO_MANIFEST_DIR` is `<repo>/engine/crates/fetch`.
        let blocklist_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
            .join("assets")
            .join("blocklist.txt");
        if !blocklist_path.exists() {
            return;
        }
        let list = DomainBlocklist::load_from_file(&blocklist_path).unwrap();
        assert!(list.len() >= 150, "expected >=150 built-in domains, got {}", list.len());
        assert!(list.is_blocked("doubleclick.net"));
        assert!(list.is_blocked("stats.g.doubleclick.net"));
        assert!(list.is_blocked("www.google-analytics.com"));
        assert!(!list.is_blocked("notdoubleclick.net"));
        assert!(!list.is_blocked("example.com"));
    }
}

//! Zero-dependency exact-host and parent-domain suffix ad/tracker blocklist.
//!
//! Parses plain domain lists and hosts-file entries (`0.0.0.0 ads.example.com`)
//! with `#` comments, trailing-dot normalization, and case-insensitive matching.

#![forbid(unsafe_code)]

use std::collections::BTreeSet;

/// In-memory set of blocked ad and tracker domains with O(label-count) suffix lookup.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DomainBlocklist {
    domains: BTreeSet<String>,
}

impl DomainBlocklist {
    /// Parses a blocklist from plain domain lines and/or hosts-file entries.
    pub fn parse(raw: &str) -> Self {
        let mut list = Self::default();
        list.extend_from_str(raw);
        list
    }

    /// Appends domains parsed from `raw` into this blocklist.
    pub fn extend_from_str(&mut self, raw: &str) {
        for line in raw.lines() {
            let trimmed = line.split('#').next().unwrap_or("").trim();
            if trimmed.is_empty() {
                continue;
            }
            let mut parts = trimmed.split_whitespace();
            let candidate = match (parts.next(), parts.next()) {
                (Some(ip), Some(host))
                    if ip == "0.0.0.0" || ip == "127.0.0.1" || ip == "::" || ip == "::1" =>
                {
                    host
                }
                (Some(host), _) => host,
                _ => continue,
            };
            let host = candidate.trim().trim_end_matches('.').to_ascii_lowercase();
            if host.is_empty()
                || host == "localhost"
                || !host.contains('.')
                || host
                    .bytes()
                    .any(|b| !(b.is_ascii_alphanumeric() || b == b'-' || b == b'.'))
            {
                continue;
            }
            self.domains.insert(host);
        }
    }

    /// Returns `true` if `host` or any parent domain suffix is in the blocklist.
    #[cfg(test)]
    pub fn is_blocked(&self, host: &str) -> bool {
        let trimmed = host.trim();
        if trimmed.is_empty() {
            return false;
        }
        // Strip optional `:port` (leave bracketed IPv6 literals unmatched).
        let host_only = if trimmed.starts_with('[') {
            return false;
        } else {
            trimmed.split(':').next().unwrap_or(trimmed)
        };
        let lower = host_only.trim_end_matches('.').to_ascii_lowercase();
        if lower.is_empty() {
            return false;
        }
        if self.domains.contains(&lower) {
            return true;
        }
        let mut rest = lower.as_str();
        while let Some(dot) = rest.find('.') {
            rest = &rest[dot + 1..];
            if self.domains.contains(rest) {
                return true;
            }
        }
        false
    }

    /// Exposes the sorted unique domain set (used for PAC script generation).
    pub fn domains(&self) -> &BTreeSet<String> {
        &self.domains
    }

    /// Number of unique domains loaded in this blocklist.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.domains.len()
    }

    /// Returns `true` if the blocklist contains no domains.
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.domains.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::DomainBlocklist;

    const BUILTIN_BLOCKLIST: &str = include_str!("../assets/blocklist.txt");

    #[test]
    fn parses_hosts_and_plain_lines_and_matches_subdomains() {
        let mut list = DomainBlocklist::parse(
            "\
            # header comment
            0.0.0.0 ads.example.com
            127.0.0.1 localhost
            ::1 localhost
            Tracker.Test. # trailing dot and uppercase
            bad domain!
            singlelabel
            ",
        );
        assert_eq!(list.len(), 2);
        assert!(!list.is_empty());

        list.extend_from_str("0.0.0.0 metrics.corp.example\n");
        assert_eq!(list.len(), 3);
        assert!(list.domains().contains("metrics.corp.example"));

        assert!(list.is_blocked("ads.example.com"));
        assert!(list.is_blocked("sub.ads.example.com"));
        assert!(list.is_blocked("a.b.TRACKER.test.:443"));
        assert!(list.is_blocked("pixel.metrics.corp.example"));

        assert!(!list.is_blocked("notads.example.com"));
        assert!(!list.is_blocked("example.com"));
        assert!(!list.is_blocked("localhost"));
        assert!(!list.is_blocked("[::1]"));
        assert!(!list.is_blocked(""));
    }

    #[test]
    fn builtin_blocklist_loads_over_4000_domains() {
        let list = DomainBlocklist::parse(BUILTIN_BLOCKLIST);
        assert!(
            list.len() > 4000,
            "expected >4000 curated domains, got {}",
            list.len()
        );
        assert!(list.is_blocked("doubleclick.net"));
        assert!(list.is_blocked("ad.doubleclick.net"));
        assert!(!list.is_blocked("github.com"));
        assert!(!list.is_blocked("python.org"));
    }
}

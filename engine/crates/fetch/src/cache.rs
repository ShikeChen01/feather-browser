//! Memory-bounded RFC 9111 HTTP Cache.
//!
//! Features:
//! - Stores `GET` and `HEAD` responses keyed by normalized URL (without fragment)
//! - RFC 9111 §4.1 `Vary` header matching (`Vary: *` is never stored or matched)
//! - Full `Cache-Control` directive parser (`no-store`, `no-cache`, `max-age`, `s-maxage`,
//!   `must-revalidate`, `immutable`, `private`, `public`)
//! - RFC 9111 §4.2 freshness lifetime (`max-age`, `Expires`, heuristic `Last-Modified`) and
//!   age (`Date`, `Age`, response delay, resident time) calculations
//! - Conditional revalidation (`If-None-Match` / `If-Modified-Since`) with in-place
//!   `304 Not Modified` header merging (no body duplication in cache)
//! - Strict byte budget (default 32 MiB total, 4 MiB per entry) with arena-backed O(1) LRU
//!   eviction, exact `bytes_used()`, `trim_to(target_bytes)`, and `shrink_to_fit()`
//! - RFC 9111 §4.4 invalidation on unsafe methods (`POST`, `PUT`, `DELETE`, `PATCH`)

use std::collections::HashMap;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::Path;

use feather_url::Url;

use crate::cors::trim_http_whitespace;
use crate::date::parse_http_date;
use crate::persist::{HashingReader, HashingWriter, atomic_write_with, open_bounded_file};
use crate::range::{ByteRangeSpec, ContentRange, parse_range_header};

pub use crate::persist::PersistError;

/// Default total memory budget for [`HttpCache`] (32 MiB).
pub const DEFAULT_MAX_CACHE_BYTES: usize = 32 * 1024 * 1024;
/// Default maximum size of a single cached entry (4 MiB).
pub const DEFAULT_MAX_ENTRY_BYTES: usize = 4 * 1024 * 1024;
/// Maximum number of `Vary` variants stored for a single URL key.
const MAX_VARIANTS_PER_URL: usize = 8;
/// Cap on heuristic freshness lifetime (24 hours).
const MAX_HEURISTIC_FRESHNESS_SECS: u64 = 86_400;
/// Binary persistence magic header for Feather HTTP cache files.
const CACHE_FILE_MAGIC: &[u8; 4] = b"FHTC";
/// Current binary persistence format version for [`HttpCache`].
const CACHE_FILE_VERSION: u8 = 1;
/// Framing/header overhead cap added on top of the byte budget for persisted cache files (8 MiB).
const CACHE_FILE_OVERHEAD_CAP: u64 = 8 * 1024 * 1024;
/// Hard entry count cap when loading a persisted cache file.
const MAX_PERSISTED_CACHE_ENTRIES: usize = 100_000;
const MAX_PERSISTED_URL_LEN: usize = 65_536;
const MAX_PERSISTED_HEADERS_PER_ENTRY: usize = 512;
const MAX_PERSISTED_HEADER_NAME_LEN: usize = 4_096;
const MAX_PERSISTED_HEADER_VALUE_LEN: usize = 65_536;
const MAX_PERSISTED_VARY_HEADERS: usize = 64;
const MAX_PERSISTED_BODY_BYTES: usize = 64 * 1024 * 1024;

/// Parsed RFC 9111 `Cache-Control` directives.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CacheControl {
    pub no_store: bool,
    pub no_cache: bool,
    pub max_age: Option<u64>,
    pub s_maxage: Option<u64>,
    pub must_revalidate: bool,
    pub immutable: bool,
    pub private: bool,
    pub public: bool,
}

impl CacheControl {
    /// Parses a single `Cache-Control` header value.
    pub fn parse(value: &str) -> Self {
        let mut cc = Self::default();
        cc.merge_header(value);
        cc
    }

    /// Parses and merges all `Cache-Control` headers from a header list.
    pub fn from_headers<K, V>(headers: &[(K, V)]) -> Self
    where
        K: AsRef<str>,
        V: AsRef<str>,
    {
        let mut cc = Self::default();
        for (k, v) in headers {
            if k.as_ref().eq_ignore_ascii_case("cache-control") {
                cc.merge_header(v.as_ref());
            }
        }
        cc
    }

    fn merge_header(&mut self, input: &str) {
        let bytes = input.as_bytes();
        let len = bytes.len();
        let mut i = 0usize;

        while i < len {
            // Skip commas and OWS.
            while i < len && (bytes[i] == b',' || bytes[i] == b' ' || bytes[i] == b'\t') {
                i += 1;
            }
            if i >= len {
                break;
            }

            // Read directive name up to '=', ',', or OWS.
            let name_start = i;
            while i < len
                && bytes[i] != b'='
                && bytes[i] != b','
                && bytes[i] != b' '
                && bytes[i] != b'\t'
            {
                i += 1;
            }
            let name = input.get(name_start..i).unwrap_or("");

            // Skip OWS after name.
            while i < len && (bytes[i] == b' ' || bytes[i] == b'\t') {
                i += 1;
            }

            // Optional `=value` (token or quoted-string).
            let value: Option<String> = if i < len && bytes[i] == b'=' {
                i += 1;
                while i < len && (bytes[i] == b' ' || bytes[i] == b'\t') {
                    i += 1;
                }
                if i < len && bytes[i] == b'"' {
                    i += 1;
                    let mut unescaped = String::new();
                    while i < len {
                        if bytes[i] == b'\\' && i + 1 < len {
                            i += 1;
                            if let Some(ch) = input.get(i..).and_then(|s| s.chars().next()) {
                                unescaped.push(ch);
                                i += ch.len_utf8();
                            } else {
                                i += 1;
                            }
                        } else if bytes[i] == b'"' {
                            i += 1;
                            break;
                        } else if let Some(ch) = input.get(i..).and_then(|s| s.chars().next()) {
                            unescaped.push(ch);
                            i += ch.len_utf8();
                        } else {
                            i += 1;
                        }
                    }
                    // Advance to next comma if any trailing garbage exists.
                    while i < len && bytes[i] != b',' {
                        i += 1;
                    }
                    Some(unescaped)
                } else {
                    let val_start = i;
                    while i < len && bytes[i] != b',' {
                        i += 1;
                    }
                    Some(trim_http_whitespace(input.get(val_start..i).unwrap_or("")).to_owned())
                }
            } else {
                // Skip to next comma if unexpected chars follow bare token.
                while i < len && bytes[i] != b',' {
                    i += 1;
                }
                None
            };

            if name.is_empty() {
                continue;
            }

            if name.eq_ignore_ascii_case("no-store") {
                self.no_store = true;
            } else if name.eq_ignore_ascii_case("no-cache") {
                self.no_cache = true;
            } else if name.eq_ignore_ascii_case("must-revalidate") {
                self.must_revalidate = true;
            } else if name.eq_ignore_ascii_case("immutable") {
                self.immutable = true;
            } else if name.eq_ignore_ascii_case("private") {
                self.private = true;
            } else if name.eq_ignore_ascii_case("public") {
                self.public = true;
            } else if name.eq_ignore_ascii_case("max-age") {
                if let Some(v) = value.as_deref().and_then(parse_delta_seconds) {
                    self.max_age = Some(v);
                }
            } else if name.eq_ignore_ascii_case("s-maxage")
                && let Some(v) = value.as_deref().and_then(parse_delta_seconds)
            {
                self.s_maxage = Some(v);
            }
        }
    }
}

/// HTTP method of a cached entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CachedMethod {
    Get,
    Head,
}

/// Generational handle identifying a specific entry inside [`HttpCache`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CacheEntryId {
    slot: usize,
    generation: u64,
}

/// A stored cached HTTP response.
#[derive(Debug, Clone)]
pub struct CachedResponse {
    pub method: CachedMethod,
    /// Normalized request URL (without fragment).
    pub url_key: String,
    /// Final response URL (after any redirects).
    pub final_url: String,
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub cache_control: CacheControl,
    /// Selecting request headers recorded from the response's `Vary` header.
    pub vary_headers: Vec<(String, Option<String>)>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    /// Computed freshness lifetime in seconds (RFC 9111 §4.2.1).
    pub freshness_lifetime: u64,
    /// Computed initial age at `response_time` in seconds (RFC 9111 §4.2.3).
    pub initial_age: u64,
    pub request_time: u64,
    pub response_time: u64,
}

impl CachedResponse {
    /// Computes RFC 9111 §4.2.3 `current_age` at Unix timestamp `now`.
    pub fn current_age(&self, now: u64) -> u64 {
        let resident_time = now.saturating_sub(self.response_time);
        self.initial_age.saturating_add(resident_time)
    }

    /// Returns `true` if this entry is fresh at `now` and does not require revalidation.
    pub fn is_fresh(&self, now: u64) -> bool {
        if self.cache_control.no_cache {
            return false;
        }
        self.current_age(now) < self.freshness_lifetime
    }

    /// Returns `true` if this entry has an `ETag` or `Last-Modified` validator.
    pub fn has_validator(&self) -> bool {
        self.etag.is_some() || self.last_modified.is_some()
    }

    /// Exact byte size accounted against [`HttpCache`]'s memory budget.
    pub fn byte_size(&self) -> usize {
        let mut total = self.url_key.len() + self.final_url.len() + self.body.len();
        for (k, v) in &self.headers {
            total += k.len() + v.len();
        }
        for (k, v) in &self.vary_headers {
            total += k.len() + v.as_ref().map_or(0, String::len);
        }
        if let Some(etag) = &self.etag {
            total += etag.len();
        }
        if let Some(lm) = &self.last_modified {
            total += lm.len();
        }
        total
    }
}

/// Result of looking up a request in [`HttpCache`].
#[derive(Debug)]
pub enum CacheLookup<'a> {
    /// No matching cached entry exists (or entry is stale without validators).
    Miss,
    /// A fresh cached response is available and may be served without hitting the network.
    Fresh {
        id: CacheEntryId,
        entry: &'a CachedResponse,
    },
    /// A cached response exists and requires conditional revalidation with the origin server.
    Revalidate {
        id: CacheEntryId,
        entry: &'a CachedResponse,
        if_none_match: Option<&'a str>,
        if_modified_since: Option<&'a str>,
    },
}

/// Outcome of applying a `304 Not Modified` response to a cached entry.
#[derive(Debug)]
pub enum RevalidateOutcome<'a> {
    /// Entry headers and freshness metadata were refreshed in place without duplicating the body.
    Refreshed(&'a CachedResponse),
    /// The `304` response carried `Cache-Control: no-store` or exceeded the byte budget,
    /// so the entry was removed from cache and returned once.
    Evicted(Box<CachedResponse>),
    /// The cached entry was already evicted or invalidated before `304` arrived.
    Missing,
}

/// Result of looking up a single-range `GET` request against [`HttpCache`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RangeLookup {
    /// No fresh full `200 OK` cached entry could satisfy this range request, or the
    /// `Range` header was invalid/multi-range and should be forwarded to the origin.
    Miss,
    /// Synthesized `206 Partial Content` response from a cached `200 OK` entry.
    Partial {
        final_url: String,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
        content_range: ContentRange,
    },
    /// Synthesized `416 Range Not Satisfiable` response from a cached `200 OK` entry.
    Unsatisfiable {
        final_url: String,
        headers: Vec<(String, String)>,
        content_range: ContentRange,
    },
}

#[derive(Debug, Clone)]
struct LruNode {
    entry: CachedResponse,
    byte_size: usize,
    prev: Option<usize>,
    next: Option<usize>,
}

#[derive(Debug, Clone)]
struct Slot {
    generation: u64,
    node: Option<LruNode>,
}

/// Memory-bounded RFC 9111 HTTP cache with arena-backed O(1) LRU eviction.
#[derive(Debug, Clone)]
pub struct HttpCache {
    slots: Vec<Slot>,
    free_slots: Vec<usize>,
    by_url: HashMap<String, Vec<usize>>,
    /// Most recently used slot index.
    head: Option<usize>,
    /// Least recently used slot index.
    tail: Option<usize>,
    bytes_used: usize,
    live_count: usize,
    max_bytes: usize,
    max_entry_bytes: usize,
    next_generation: u64,
}

impl Default for HttpCache {
    fn default() -> Self {
        Self::new()
    }
}

impl HttpCache {
    /// Creates an HTTP cache with default Feather limits (32 MiB total, 4 MiB per entry).
    pub fn new() -> Self {
        Self::with_limits(DEFAULT_MAX_CACHE_BYTES, DEFAULT_MAX_ENTRY_BYTES)
    }

    /// Creates an HTTP cache with explicit total byte budget and per-entry byte cap.
    pub fn with_limits(max_bytes: usize, max_entry_bytes: usize) -> Self {
        Self {
            slots: Vec::new(),
            free_slots: Vec::new(),
            by_url: HashMap::new(),
            head: None,
            tail: None,
            bytes_used: 0,
            live_count: 0,
            max_bytes,
            max_entry_bytes,
            next_generation: 1,
        }
    }

    /// Configured total byte budget.
    pub fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    /// Configured single-entry byte cap.
    pub fn max_entry_bytes(&self) -> usize {
        self.max_entry_bytes
    }

    /// Exact number of bytes currently held by cached entries.
    pub fn bytes_used(&self) -> usize {
        self.bytes_used
    }

    /// Number of cached response entries currently stored.
    pub fn len(&self) -> usize {
        self.live_count
    }

    /// Returns `true` if no entries are cached.
    pub fn is_empty(&self) -> bool {
        self.live_count == 0
    }

    /// Removes all cached entries and invalidates outstanding [`CacheEntryId`] handles.
    pub fn clear(&mut self) {
        self.slots.clear();
        self.free_slots.clear();
        self.by_url.clear();
        self.head = None;
        self.tail = None;
        self.bytes_used = 0;
        self.live_count = 0;
        self.next_generation = self.next_generation.wrapping_add(1).max(1);
    }

    /// Evicts least-recently-used entries until `bytes_used() <= target_bytes`.
    /// Returns the number of entries evicted.
    pub fn trim_to(&mut self, target_bytes: usize) -> usize {
        let mut evicted = 0usize;
        while self.bytes_used > target_bytes {
            let Some(victim) = self.tail else {
                break;
            };
            if self.remove_slot(victim).is_some() {
                evicted += 1;
            } else {
                break;
            }
        }
        evicted
    }

    /// Compacts internal arena storage and shrinks backing allocations to fit live entries.
    pub fn shrink_to_fit(&mut self) {
        if self.live_count == 0 {
            self.clear();
            self.slots.shrink_to_fit();
            self.free_slots.shrink_to_fit();
            self.by_url.shrink_to_fit();
            return;
        }

        // Rebuild slots in MRU -> LRU order with zero dead holes.
        let mut ordered_nodes = Vec::with_capacity(self.live_count);
        let mut cur = self.head;
        while let Some(idx) = cur {
            let next = self
                .slots
                .get(idx)
                .and_then(|s| s.node.as_ref())
                .and_then(|n| n.next);
            if let Some(slot) = self.slots.get_mut(idx)
                && let Some(node) = slot.node.take()
            {
                ordered_nodes.push(node);
            }
            cur = next;
        }

        self.slots.clear();
        self.free_slots.clear();
        self.by_url.clear();
        self.head = None;
        self.tail = None;
        self.bytes_used = 0;
        self.live_count = 0;

        let count = ordered_nodes.len();
        for (new_idx, mut node) in ordered_nodes.into_iter().enumerate() {
            node.prev = if new_idx == 0 { None } else { Some(new_idx - 1) };
            node.next = if new_idx + 1 == count {
                None
            } else {
                Some(new_idx + 1)
            };
            self.bytes_used += node.byte_size;
            self.live_count += 1;
            self.by_url
                .entry(node.entry.url_key.clone())
                .or_default()
                .push(new_idx);
            let generation = self.alloc_generation();
            self.slots.push(Slot {
                generation,
                node: Some(node),
            });
        }
        if count > 0 {
            self.head = Some(0);
            self.tail = Some(count - 1);
        }

        self.slots.shrink_to_fit();
        self.free_slots.shrink_to_fit();
        self.by_url.shrink_to_fit();
        for bucket in self.by_url.values_mut() {
            bucket.shrink_to_fit();
        }
    }

    /// Invalidates all cached entries for `url` (ignoring fragment). Returns the number removed.
    pub fn invalidate(&mut self, url: &Url) -> usize {
        let key = url.href_without_fragment();
        let Some(indices) = self.by_url.remove(key) else {
            return 0;
        };
        let mut removed = 0usize;
        for idx in indices {
            if self.remove_slot_without_bucket_cleanup(idx).is_some() {
                removed += 1;
            }
        }
        removed
    }

    /// RFC 9111 §4.4: invalidates cached entries for `url` when `method` is an unsafe method
    /// (anything other than `GET`, `HEAD`, `OPTIONS`, `TRACE`).
    pub fn invalidate_on_unsafe_method(&mut self, method: &str, url: &Url) -> usize {
        if is_safe_method(method) {
            return 0;
        }
        self.invalidate(url)
    }

    /// Looks up a matching cached response for `(method, url, req_headers)` at timestamp `now`.
    ///
    /// On a fresh or revalidatable hit, promotes the entry to MRU in O(1).
    pub fn lookup<K, V>(
        &mut self,
        method: &str,
        url: &Url,
        req_headers: &[(K, V)],
        now: u64,
    ) -> CacheLookup<'_>
    where
        K: AsRef<str>,
        V: AsRef<str>,
    {
        let req_method = if method.eq_ignore_ascii_case("GET") {
            CachedMethod::Get
        } else if method.eq_ignore_ascii_case("HEAD") {
            CachedMethod::Head
        } else {
            return CacheLookup::Miss;
        };

        let req_cc = CacheControl::from_headers(req_headers);
        if req_cc.no_store {
            return CacheLookup::Miss;
        }

        let key = url.href_without_fragment();
        let matched_slot = {
            let Some(bucket) = self.by_url.get(key) else {
                return CacheLookup::Miss;
            };
            // Search most-recently-inserted/matching variant first.
            let mut found = None;
            for &slot_idx in bucket.iter().rev() {
                let Some(node) = self.slots.get(slot_idx).and_then(|s| s.node.as_ref()) else {
                    continue;
                };
                if !method_matches(req_method, node.entry.method) {
                    continue;
                }
                if vary_matches(&node.entry.vary_headers, req_headers) {
                    found = Some(slot_idx);
                    break;
                }
            }
            found
        };

        let Some(slot_idx) = matched_slot else {
            return CacheLookup::Miss;
        };

        // Determine freshness / revalidation before promoting.
        let (is_fresh_for_req, has_validator) = {
            let Some(node) = self.slots.get(slot_idx).and_then(|s| s.node.as_ref()) else {
                return CacheLookup::Miss;
            };
            let entry = &node.entry;
            let age = entry.current_age(now);
            let req_allows_fresh = !req_cc.no_cache
                && req_cc.max_age.is_none_or(|max| age < max);
            (entry.is_fresh(now) && req_allows_fresh, entry.has_validator())
        };

        if !is_fresh_for_req && !has_validator {
            // Stale without validators cannot be served or revalidated; evict eagerly.
            let _ = self.remove_slot(slot_idx);
            return CacheLookup::Miss;
        }

        self.move_to_head(slot_idx);

        let Some(slot) = self.slots.get(slot_idx) else {
            return CacheLookup::Miss;
        };
        let generation = slot.generation;
        let Some(node) = slot.node.as_ref() else {
            return CacheLookup::Miss;
        };
        let id = CacheEntryId {
            slot: slot_idx,
            generation,
        };

        if is_fresh_for_req {
            CacheLookup::Fresh {
                id,
                entry: &node.entry,
            }
        } else {
            CacheLookup::Revalidate {
                id,
                entry: &node.entry,
                if_none_match: node.entry.etag.as_deref(),
                if_modified_since: node.entry.last_modified.as_deref(),
            }
        }
    }

    /// Looks up a cached entry regardless of staleness (used for `CacheMode::ForceCache`).
    pub fn lookup_force_cache<K, V>(
        &mut self,
        method: &str,
        url: &Url,
        req_headers: &[(K, V)],
    ) -> Option<(CacheEntryId, &CachedResponse)>
    where
        K: AsRef<str>,
        V: AsRef<str>,
    {
        let req_method = if method.eq_ignore_ascii_case("GET") {
            CachedMethod::Get
        } else if method.eq_ignore_ascii_case("HEAD") {
            CachedMethod::Head
        } else {
            return None;
        };

        let key = url.href_without_fragment();
        let matched_slot = {
            let bucket = self.by_url.get(key)?;
            let mut found = None;
            for &slot_idx in bucket.iter().rev() {
                let Some(node) = self.slots.get(slot_idx).and_then(|s| s.node.as_ref()) else {
                    continue;
                };
                if method_matches(req_method, node.entry.method)
                    && vary_matches(&node.entry.vary_headers, req_headers)
                {
                    found = Some(slot_idx);
                    break;
                }
            }
            found
        }?;

        self.move_to_head(matched_slot);
        let slot = self.slots.get(matched_slot)?;
        let node = slot.node.as_ref()?;
        Some((
            CacheEntryId {
                slot: matched_slot,
                generation: slot.generation,
            },
            &node.entry,
        ))
    }

    /// Synthesizes a `206 Partial Content` or `416 Range Not Satisfiable` response
    /// from a fresh full `200 OK` cached entry for a single `Range: bytes=...` header.
    ///
    /// Returns [`RangeLookup::Miss`] when no fresh `200 OK` entry matches, or when
    /// `range_header` is invalid or specifies multiple ranges (caller should forward
    /// to the origin server).
    pub fn lookup_range<K, V>(
        &mut self,
        url: &Url,
        req_headers: &[(K, V)],
        range_header: &str,
        now: u64,
    ) -> RangeLookup
    where
        K: AsRef<str>,
        V: AsRef<str>,
    {
        let Some(specs) = parse_range_header(range_header) else {
            return RangeLookup::Miss;
        };
        if specs.len() != 1 {
            return RangeLookup::Miss;
        }
        let Some(&spec) = specs.first() else {
            return RangeLookup::Miss;
        };
        match self.lookup("GET", url, req_headers, now) {
            CacheLookup::Fresh { entry, .. }
                if entry.method == CachedMethod::Get && entry.status == 200 =>
            {
                synthesize_range_response(entry, spec)
            }
            _ => RangeLookup::Miss,
        }
    }

    /// Synthesizes a single-range `206` or `416` response from any matching cached `200 OK`
    /// entry regardless of staleness (used for `CacheMode::ForceCache`).
    pub fn lookup_range_force_cache<K, V>(
        &mut self,
        url: &Url,
        req_headers: &[(K, V)],
        range_header: &str,
    ) -> RangeLookup
    where
        K: AsRef<str>,
        V: AsRef<str>,
    {
        let Some(specs) = parse_range_header(range_header) else {
            return RangeLookup::Miss;
        };
        if specs.len() != 1 {
            return RangeLookup::Miss;
        }
        let Some(&spec) = specs.first() else {
            return RangeLookup::Miss;
        };
        match self.lookup_force_cache("GET", url, req_headers) {
            Some((_, entry)) if entry.method == CachedMethod::Get && entry.status == 200 => {
                synthesize_range_response(entry, spec)
            }
            _ => RangeLookup::Miss,
        }
    }

    /// Checks whether a response with these headers is eligible to be stored in
    /// the cache once its body completes, returning the maximum body byte budget
    /// available for buffering (or `None` when the response is not cacheable or
    /// its declared `content_length` already exceeds the entry/cache cap).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn stream_cache_budget<K, V>(
        &self,
        method: &str,
        request_url: &Url,
        req_headers: &[(K, V)],
        status: u16,
        resp_headers: &[(String, String)],
        content_length: Option<u64>,
        request_time: u64,
        response_time: u64,
    ) -> Option<usize>
    where
        K: AsRef<str>,
        V: AsRef<str>,
    {
        if !method.eq_ignore_ascii_case("GET") && !method.eq_ignore_ascii_case("HEAD") {
            return None;
        }
        if status == 206 || status == 416 {
            return None;
        }
        let req_cc = CacheControl::from_headers(req_headers);
        let resp_cc = CacheControl::from_headers(resp_headers);
        if req_cc.no_store || resp_cc.no_store {
            return None;
        }
        let vary_names = parse_vary_headers(resp_headers)?;
        let etag = first_header(resp_headers, "etag").map(str::to_owned);
        let last_modified = first_header(resp_headers, "last-modified").map(str::to_owned);
        let has_explicit_freshness = resp_cc.max_age.is_some()
            || first_header(resp_headers, "expires").is_some()
            || resp_cc.public
            || resp_cc.private;
        if !is_heuristically_cacheable_status(status) && !has_explicit_freshness {
            return None;
        }
        let (freshness_lifetime, _) = compute_freshness_and_age(
            status,
            &resp_cc,
            resp_headers,
            request_time,
            response_time,
        );
        if (freshness_lifetime == 0 || resp_cc.no_cache)
            && etag.is_none()
            && last_modified.is_none()
        {
            return None;
        }
        let vary_headers: Vec<(String, Option<String>)> = vary_names
            .into_iter()
            .map(|name| {
                let val = combined_request_header(req_headers, &name);
                (name, val)
            })
            .collect();
        let url_key = request_url.href_without_fragment();
        let final_url_str = request_url.href();
        let base_overhead = estimate_entry_size(
            url_key,
            final_url_str,
            resp_headers,
            0,
            &vary_headers,
            etag.as_deref(),
            last_modified.as_deref(),
        );
        let cap = self.max_entry_bytes.min(self.max_bytes);
        let max_body = cap.checked_sub(base_overhead)?;
        if let Some(cl) = content_length
            && cl > max_body as u64
        {
            return None;
        }
        Some(max_body)
    }

    /// Attempts to store a response in the cache per RFC 9111 §3.
    ///
    /// Returns `true` if stored, `false` if non-cacheable or exceeding byte budgets.
    /// Never stores `206 Partial Content` or `416 Range Not Satisfiable` responses
    /// as full-resource cache entries.
    #[allow(clippy::too_many_arguments)]
    pub fn store<K, V>(
        &mut self,
        method: &str,
        request_url: &Url,
        final_url: &Url,
        req_headers: &[(K, V)],
        status: u16,
        resp_headers: &[(String, String)],
        body: &[u8],
        request_time: u64,
        response_time: u64,
    ) -> bool
    where
        K: AsRef<str>,
        V: AsRef<str>,
    {
        let cached_method = if method.eq_ignore_ascii_case("GET") {
            CachedMethod::Get
        } else if method.eq_ignore_ascii_case("HEAD") {
            CachedMethod::Head
        } else {
            return false;
        };

        // Never store partial (206) or range-error (416) responses as full cache entries;
        // doing so would corrupt or overwrite full 200 OK entries for the same URL.
        if status == 206 || status == 416 {
            return false;
        }

        let req_cc = CacheControl::from_headers(req_headers);
        let resp_cc = CacheControl::from_headers(resp_headers);
        if req_cc.no_store || resp_cc.no_store {
            return false;
        }

        // Parse Vary header(s). `Vary: *` is never cacheable (RFC 9111 §4.1).
        let Some(vary_names) = parse_vary_headers(resp_headers) else {
            return false;
        };

        let etag = first_header(resp_headers, "etag").map(str::to_owned);
        let last_modified = first_header(resp_headers, "last-modified").map(str::to_owned);
        let has_explicit_freshness = resp_cc.max_age.is_some()
            || first_header(resp_headers, "expires").is_some()
            || resp_cc.public
            || resp_cc.private;

        if !is_heuristically_cacheable_status(status) && !has_explicit_freshness {
            return false;
        }

        let (freshness_lifetime, initial_age) = compute_freshness_and_age(
            status,
            &resp_cc,
            resp_headers,
            request_time,
            response_time,
        );

        // If response has neither usable freshness nor validators, storing it has no utility.
        if (freshness_lifetime == 0 || resp_cc.no_cache)
            && etag.is_none()
            && last_modified.is_none()
        {
            return false;
        }

        let vary_headers: Vec<(String, Option<String>)> = vary_names
            .into_iter()
            .map(|name| {
                let val = combined_request_header(req_headers, &name);
                (name, val)
            })
            .collect();

        let url_key = request_url.href_without_fragment().to_owned();
        let final_url_str = final_url.href().to_owned();

        // Check byte budgets BEFORE allocating a copy of `body`!
        let estimated_size = estimate_entry_size(
            &url_key,
            &final_url_str,
            resp_headers,
            body.len(),
            &vary_headers,
            etag.as_deref(),
            last_modified.as_deref(),
        );
        if estimated_size > self.max_entry_bytes || estimated_size > self.max_bytes {
            return false;
        }

        let mut owned_body = Vec::new();
        if owned_body.try_reserve_exact(body.len()).is_err() {
            return false;
        }
        owned_body.extend_from_slice(body);

        let entry = CachedResponse {
            method: cached_method,
            url_key,
            final_url: final_url_str,
            status,
            headers: resp_headers.to_vec(),
            body: owned_body,
            cache_control: resp_cc,
            vary_headers,
            etag,
            last_modified,
            freshness_lifetime,
            initial_age,
            request_time,
            response_time,
        };
        self.insert_entry(entry)
    }

    fn insert_entry(&mut self, entry: CachedResponse) -> bool {
        let byte_size = entry.byte_size();
        if byte_size > self.max_entry_bytes || byte_size > self.max_bytes {
            return false;
        }
        let url_key = entry.url_key.clone();

        // Replace any existing variant with identical (method, vary_headers) for this URL.
        let existing_same = self.by_url.get(&url_key).and_then(|bucket| {
            bucket.iter().copied().find(|&slot_idx| {
                self.slots
                    .get(slot_idx)
                    .and_then(|s| s.node.as_ref())
                    .is_some_and(|n| {
                        n.entry.method == entry.method && n.entry.vary_headers == entry.vary_headers
                    })
            })
        });
        if let Some(old_slot) = existing_same {
            let _ = self.remove_slot(old_slot);
        }

        // Cap variants per URL to prevent unbounded growth under high-cardinality `Vary`.
        while self
            .by_url
            .get(&url_key)
            .is_some_and(|bucket| bucket.len() >= MAX_VARIANTS_PER_URL)
        {
            if let Some(oldest_variant) = self.by_url.get(&url_key).and_then(|b| b.first().copied())
            {
                let _ = self.remove_slot(oldest_variant);
            } else {
                break;
            }
        }

        // Evict LRU entries until the new entry fits within `max_bytes`.
        let target_before_insert = self.max_bytes.saturating_sub(byte_size);
        self.trim_to(target_before_insert);

        // Allocate arena slot and push at MRU head.
        let generation = self.alloc_generation();
        let node = LruNode {
            entry,
            byte_size,
            prev: None,
            next: None,
        };
        let slot_idx = if let Some(idx) = self.free_slots.pop() {
            if let Some(slot) = self.slots.get_mut(idx) {
                *slot = Slot {
                    generation,
                    node: Some(node),
                };
            }
            idx
        } else {
            let idx = self.slots.len();
            self.slots.push(Slot {
                generation,
                node: Some(node),
            });
            idx
        };

        self.attach_at_head(slot_idx);
        self.by_url.entry(url_key).or_default().push(slot_idx);
        self.bytes_used += byte_size;
        self.live_count += 1;
        true
    }

    /// Merges headers from a `304 Not Modified` response into an existing cached entry
    /// **in place** without duplicating the stored response body, recomputing freshness
    /// and updating `bytes_used()` accurately.
    pub fn revalidate_304(
        &mut self,
        id: CacheEntryId,
        resp_304_headers: &[(String, String)],
        request_time: u64,
        response_time: u64,
    ) -> RevalidateOutcome<'_> {
        let valid = self
            .slots
            .get(id.slot)
            .is_some_and(|s| s.generation == id.generation && s.node.is_some());
        if !valid {
            return RevalidateOutcome::Missing;
        }

        let Some(slot) = self.slots.get_mut(id.slot) else {
            return RevalidateOutcome::Missing;
        };
        let Some(node) = slot.node.as_mut() else {
            return RevalidateOutcome::Missing;
        };

        let old_size = node.byte_size;

        // Merge 304 headers into cached entry headers (RFC 9111 §3.2):
        // replace any header names supplied in 304, preserving all others.
        merge_304_headers(&mut node.entry.headers, resp_304_headers);

        let new_cc = CacheControl::from_headers(&node.entry.headers);
        node.entry.cache_control = new_cc.clone();
        node.entry.etag = first_header(&node.entry.headers, "etag").map(str::to_owned);
        node.entry.last_modified =
            first_header(&node.entry.headers, "last-modified").map(str::to_owned);

        let (freshness_lifetime, initial_age) = compute_freshness_and_age(
            node.entry.status,
            &node.entry.cache_control,
            &node.entry.headers,
            request_time,
            response_time,
        );
        node.entry.freshness_lifetime = freshness_lifetime;
        node.entry.initial_age = initial_age;
        node.entry.request_time = request_time;
        node.entry.response_time = response_time;

        let new_size = node.entry.byte_size();
        node.byte_size = new_size;

        self.bytes_used = self.bytes_used.saturating_sub(old_size) + new_size;

        // If 304 introduced `no-store`, `Vary: *`, or grew past budget, evict and return once.
        let vary_wildcard = parse_vary_headers(&node.entry.headers).is_none();
        if new_cc.no_store
            || vary_wildcard
            || new_size > self.max_entry_bytes
            || new_size > self.max_bytes
        {
            return match self.remove_slot(id.slot) {
                Some(entry) => RevalidateOutcome::Evicted(Box::new(entry)),
                None => RevalidateOutcome::Missing,
            };
        }

        self.move_to_head(id.slot);

        // If header growth pushed total cache bytes over budget, evict LRU entries (not head!).
        while self.bytes_used > self.max_bytes {
            let Some(victim) = self.tail else {
                break;
            };
            if victim == id.slot {
                break;
            }
            if self.remove_slot(victim).is_none() {
                break;
            }
        }

        match self.slots.get(id.slot).and_then(|s| s.node.as_ref()) {
            Some(n) => RevalidateOutcome::Refreshed(&n.entry),
            None => RevalidateOutcome::Missing,
        }
    }

    fn alloc_generation(&mut self) -> u64 {
        let g = self.next_generation;
        self.next_generation = self.next_generation.wrapping_add(1).max(1);
        g
    }

    fn attach_at_head(&mut self, idx: usize) {
        let old_head = self.head;
        if let Some(node) = self.slots.get_mut(idx).and_then(|s| s.node.as_mut()) {
            node.prev = None;
            node.next = old_head;
        }
        if let Some(old_h) = old_head {
            if let Some(h_node) = self.slots.get_mut(old_h).and_then(|s| s.node.as_mut()) {
                h_node.prev = Some(idx);
            }
        } else {
            self.tail = Some(idx);
        }
        self.head = Some(idx);
    }

    fn unlink(&mut self, idx: usize) {
        let (prev, next) = match self.slots.get(idx).and_then(|s| s.node.as_ref()) {
            Some(n) => (n.prev, n.next),
            None => return,
        };
        if let Some(p) = prev {
            if let Some(p_node) = self.slots.get_mut(p).and_then(|s| s.node.as_mut()) {
                p_node.next = next;
            }
        } else {
            self.head = next;
        }
        if let Some(n) = next {
            if let Some(n_node) = self.slots.get_mut(n).and_then(|s| s.node.as_mut()) {
                n_node.prev = prev;
            }
        } else {
            self.tail = prev;
        }
        if let Some(node) = self.slots.get_mut(idx).and_then(|s| s.node.as_mut()) {
            node.prev = None;
            node.next = None;
        }
    }

    fn move_to_head(&mut self, idx: usize) {
        if self.head == Some(idx) {
            return;
        }
        self.unlink(idx);
        self.attach_at_head(idx);
    }

    fn remove_slot(&mut self, idx: usize) -> Option<CachedResponse> {
        let entry = self.remove_slot_without_bucket_cleanup(idx)?;
        let remove_key = if let Some(bucket) = self.by_url.get_mut(&entry.url_key) {
            bucket.retain(|&slot_idx| slot_idx != idx);
            bucket.is_empty()
        } else {
            false
        };
        if remove_key {
            self.by_url.remove(&entry.url_key);
        }
        Some(entry)
    }

    fn remove_slot_without_bucket_cleanup(&mut self, idx: usize) -> Option<CachedResponse> {
        self.slots.get(idx)?.node.as_ref()?;
        self.unlink(idx);
        let slot = self.slots.get_mut(idx)?;
        let node = slot.node.take()?;
        self.bytes_used = self.bytes_used.saturating_sub(node.byte_size);
        self.live_count = self.live_count.saturating_sub(1);
        self.free_slots.push(idx);
        Some(node.entry)
    }

    /// Atomically persists all cacheable (fresh or revalidatable, non-`no-store`) entries
    /// to `path`, ordered LRU -> MRU so reloading preserves LRU priority.
    ///
    /// Streams directly into a buffered sibling temporary file with rolling CRC32 (avoiding
    /// duplicating response bodies in RAM), syncs to disk, then renames into place.
    pub fn save_to_file(&self, path: impl AsRef<Path>) -> Result<(), PersistError> {
        self.save_to_file_internal(path.as_ref(), None)
    }

    /// Like [`Self::save_to_file`], additionally omitting entries that are already stale
    /// at Unix timestamp `now` and carry no `ETag` / `Last-Modified` validator.
    pub fn save_to_file_at(&self, path: impl AsRef<Path>, now: u64) -> Result<(), PersistError> {
        self.save_to_file_internal(path.as_ref(), Some(now))
    }

    /// Serializes persistable entries into Feather's binary cache format.
    pub fn save_to_bytes(&self) -> Result<Vec<u8>, PersistError> {
        let mut out = Vec::new();
        self.write_to_writer(&mut out, None)?;
        Ok(out)
    }

    /// Loads an [`HttpCache`] from `path` using `max_bytes` as the total byte budget.
    ///
    /// Streams entries in LRU -> MRU order and enforces `max_bytes` eviction on the fly so
    /// loading a larger cache file into a smaller budget cleanly trims the oldest entries
    /// without OOM. Rejects corrupt, truncated, or oversized files with [`PersistError`].
    pub fn load_from_file(path: impl AsRef<Path>, max_bytes: usize) -> Result<Self, PersistError> {
        let max_entry_bytes = DEFAULT_MAX_ENTRY_BYTES.min(max_bytes);
        Self::load_from_file_with_limits(path, max_bytes, max_entry_bytes)
    }

    /// Loads an [`HttpCache`] from `path` with explicit total and per-entry byte budgets.
    pub fn load_from_file_with_limits(
        path: impl AsRef<Path>,
        max_bytes: usize,
        max_entry_bytes: usize,
    ) -> Result<Self, PersistError> {
        let max_file_bytes = cache_file_cap(max_bytes);
        let (file, size) = open_bounded_file(path.as_ref(), max_file_bytes)?;
        let reader = BufReader::new(file);
        Self::read_from_reader(
            reader,
            max_file_bytes,
            Some(size),
            max_bytes,
            max_entry_bytes,
        )
    }

    /// Deserializes an [`HttpCache`] from bytes produced by [`Self::save_to_bytes`]
    /// or [`Self::save_to_file`].
    pub fn load_from_bytes(
        bytes: &[u8],
        max_bytes: usize,
        max_entry_bytes: usize,
    ) -> Result<Self, PersistError> {
        let max_file_bytes = cache_file_cap(max_bytes);
        let size = bytes.len() as u64;
        if size > max_file_bytes {
            return Err(PersistError::FileTooLarge {
                size,
                max: max_file_bytes,
            });
        }
        Self::read_from_reader(bytes, max_file_bytes, Some(size), max_bytes, max_entry_bytes)
    }

    fn save_to_file_internal(&self, path: &Path, now: Option<u64>) -> Result<(), PersistError> {
        atomic_write_with(path, |file| {
            let writer = BufWriter::new(file);
            self.write_to_writer(writer, now)
        })
    }

    fn write_to_writer<W: Write>(&self, inner: W, now: Option<u64>) -> Result<(), PersistError> {
        // Walk tail -> head (LRU -> MRU) so reloading in stream order preserves exact LRU priority
        // and naturally evicts the oldest entries if loaded under a smaller `max_bytes` budget.
        let mut ordered: Vec<&CachedResponse> = Vec::new();
        ordered
            .try_reserve(self.live_count)
            .map_err(|_| PersistError::AllocationFailed)?;

        let mut cur = self.tail;
        let mut visited = 0usize;
        while let Some(idx) = cur {
            if visited > self.slots.len() {
                break;
            }
            visited += 1;
            let Some(node) = self.slots.get(idx).and_then(|s| s.node.as_ref()) else {
                break;
            };
            if is_persistable_entry(&node.entry, now) {
                ordered.push(&node.entry);
            }
            cur = node.prev;
        }

        let entry_count = u32::try_from(ordered.len())
            .map_err(|_| PersistError::CorruptData("cache entry count exceeds u32"))?;

        let mut writer = HashingWriter::new(inner);
        writer.write_bytes(CACHE_FILE_MAGIC)?;
        writer.write_u8(CACHE_FILE_VERSION)?;
        writer.write_bytes(&[0, 0, 0])?;
        writer.write_u32(entry_count)?;

        for entry in ordered {
            let method_tag = match entry.method {
                CachedMethod::Get => 0u8,
                CachedMethod::Head => 1u8,
            };
            writer.write_u8(method_tag)?;
            writer.write_u16(entry.status)?;
            writer.write_len_str(&entry.url_key)?;
            writer.write_len_str(&entry.final_url)?;

            let header_count = u32::try_from(entry.headers.len())
                .map_err(|_| PersistError::CorruptData("header count exceeds u32"))?;
            writer.write_u32(header_count)?;
            for (k, v) in &entry.headers {
                writer.write_len_str(k)?;
                writer.write_len_str(v)?;
            }

            let vary_count = u32::try_from(entry.vary_headers.len())
                .map_err(|_| PersistError::CorruptData("vary count exceeds u32"))?;
            writer.write_u32(vary_count)?;
            for (k, v) in &entry.vary_headers {
                writer.write_len_str(k)?;
                writer.write_opt_str(v.as_deref())?;
            }

            writer.write_opt_str(entry.etag.as_deref())?;
            writer.write_opt_str(entry.last_modified.as_deref())?;
            write_cache_control(&mut writer, &entry.cache_control)?;
            writer.write_u64(entry.freshness_lifetime)?;
            writer.write_u64(entry.initial_age)?;
            writer.write_u64(entry.request_time)?;
            writer.write_u64(entry.response_time)?;
            writer.write_len_bytes(&entry.body)?;
        }

        let _ = writer.finish_with_crc()?;
        Ok(())
    }

    fn read_from_reader<R: Read>(
        inner: R,
        max_file_bytes: u64,
        known_len: Option<u64>,
        max_bytes: usize,
        max_entry_bytes: usize,
    ) -> Result<Self, PersistError> {
        let mut reader = HashingReader::new(inner, max_file_bytes, known_len);
        reader.read_header(CACHE_FILE_MAGIC, CACHE_FILE_VERSION)?;

        let entry_count_u32 = reader.read_u32()?;
        let entry_count = usize::try_from(entry_count_u32)
            .map_err(|_| PersistError::CorruptData("cache entry count overflow"))?;
        if entry_count > MAX_PERSISTED_CACHE_ENTRIES {
            return Err(PersistError::CorruptData("cache entry count exceeds cap"));
        }

        let mut cache = Self::with_limits(max_bytes, max_entry_bytes);

        for _ in 0..entry_count {
            let method = match reader.read_u8()? {
                0 => CachedMethod::Get,
                1 => CachedMethod::Head,
                _ => return Err(PersistError::CorruptData("invalid cached HTTP method tag")),
            };
            let status = reader.read_u16()?;
            if !(100..=599).contains(&status) {
                return Err(PersistError::CorruptData("invalid HTTP status code"));
            }
            let url_key = reader.read_str_capped(MAX_PERSISTED_URL_LEN, "url_key too long")?;
            let final_url = reader.read_str_capped(MAX_PERSISTED_URL_LEN, "final_url too long")?;
            if url_key.is_empty() || final_url.is_empty() {
                return Err(PersistError::CorruptData("empty cached URL"));
            }

            let header_count_u32 = reader.read_u32()?;
            let header_count = usize::try_from(header_count_u32)
                .map_err(|_| PersistError::CorruptData("header count overflow"))?;
            if header_count > MAX_PERSISTED_HEADERS_PER_ENTRY {
                return Err(PersistError::CorruptData("header count exceeds cap"));
            }
            let mut headers = Vec::new();
            headers
                .try_reserve(header_count.min(64))
                .map_err(|_| PersistError::AllocationFailed)?;
            for _ in 0..header_count {
                let k =
                    reader.read_str_capped(MAX_PERSISTED_HEADER_NAME_LEN, "header name too long")?;
                let v = reader
                    .read_str_capped(MAX_PERSISTED_HEADER_VALUE_LEN, "header value too long")?;
                headers
                    .try_reserve(1)
                    .map_err(|_| PersistError::AllocationFailed)?;
                headers.push((k, v));
            }

            let vary_count_u32 = reader.read_u32()?;
            let vary_count = usize::try_from(vary_count_u32)
                .map_err(|_| PersistError::CorruptData("vary count overflow"))?;
            if vary_count > MAX_PERSISTED_VARY_HEADERS {
                return Err(PersistError::CorruptData("vary count exceeds cap"));
            }
            let mut vary_headers = Vec::new();
            vary_headers
                .try_reserve(vary_count)
                .map_err(|_| PersistError::AllocationFailed)?;
            for _ in 0..vary_count {
                let k =
                    reader.read_str_capped(MAX_PERSISTED_HEADER_NAME_LEN, "vary name too long")?;
                let v = reader
                    .read_opt_str_capped(MAX_PERSISTED_HEADER_VALUE_LEN, "vary value too long")?;
                vary_headers.push((k, v));
            }

            let etag = reader.read_opt_str_capped(MAX_PERSISTED_HEADER_VALUE_LEN, "etag too long")?;
            let last_modified = reader
                .read_opt_str_capped(MAX_PERSISTED_HEADER_VALUE_LEN, "last-modified too long")?;
            let cache_control = read_cache_control(&mut reader)?;
            let freshness_lifetime = reader.read_u64()?;
            let initial_age = reader.read_u64()?;
            let request_time = reader.read_u64()?;
            let response_time = reader.read_u64()?;

            let body_len_u32 = reader.read_u32()?;
            let body_len = usize::try_from(body_len_u32)
                .map_err(|_| PersistError::CorruptData("body length overflow"))?;
            if body_len > MAX_PERSISTED_BODY_BYTES {
                return Err(PersistError::CorruptData("body length exceeds cap"));
            }

            let parsed_cc = CacheControl::from_headers(&headers);
            let estimated_size = estimate_entry_size(
                &url_key,
                &final_url,
                &headers,
                body_len,
                &vary_headers,
                etag.as_deref(),
                last_modified.as_deref(),
            );

            // Skip non-cacheable entries or entries exceeding this cache's budget
            // without ever allocating their body bytes!
            let skip = cache_control.no_store
                || parsed_cc.no_store
                || status == 206
                || status == 416
                || parse_vary_headers(&headers).is_none()
                || estimated_size > cache.max_entry_bytes
                || estimated_size > cache.max_bytes;
            if skip {
                reader.skip_raw_bytes(body_len)?;
                continue;
            }

            let body = reader.read_raw_bytes_exact(body_len)?;
            let entry = CachedResponse {
                method,
                url_key,
                final_url,
                status,
                headers,
                body,
                cache_control,
                vary_headers,
                etag,
                last_modified,
                freshness_lifetime,
                initial_age,
                request_time,
                response_time,
            };
            let _ = cache.insert_entry(entry);
        }

        reader.verify_trailing_crc_and_eof()?;
        Ok(cache)
    }
}

fn cache_file_cap(max_bytes: usize) -> u64 {
    (max_bytes as u64)
        .max(DEFAULT_MAX_CACHE_BYTES as u64)
        .saturating_add(CACHE_FILE_OVERHEAD_CAP)
}

fn is_persistable_entry(entry: &CachedResponse, now: Option<u64>) -> bool {
    if entry.cache_control.no_store
        || entry.status == 206
        || entry.status == 416
        || CacheControl::from_headers(&entry.headers).no_store
        || parse_vary_headers(&entry.headers).is_none()
    {
        return false;
    }
    match now {
        Some(ts) => entry.is_fresh(ts) || entry.has_validator(),
        None => (entry.freshness_lifetime > 0 && !entry.cache_control.no_cache) || entry.has_validator(),
    }
}

fn write_cache_control<W: Write>(
    writer: &mut HashingWriter<W>,
    cc: &CacheControl,
) -> Result<(), PersistError> {
    let mut flags = 0u8;
    if cc.no_store {
        flags |= 0x01;
    }
    if cc.no_cache {
        flags |= 0x02;
    }
    if cc.must_revalidate {
        flags |= 0x04;
    }
    if cc.immutable {
        flags |= 0x08;
    }
    if cc.private {
        flags |= 0x10;
    }
    if cc.public {
        flags |= 0x20;
    }
    writer.write_u8(flags)?;
    match cc.max_age {
        Some(v) => {
            writer.write_u8(1)?;
            writer.write_u64(v)?;
        }
        None => writer.write_u8(0)?,
    }
    match cc.s_maxage {
        Some(v) => {
            writer.write_u8(1)?;
            writer.write_u64(v)?;
        }
        None => writer.write_u8(0)?,
    }
    Ok(())
}

fn read_cache_control<R: Read>(reader: &mut HashingReader<R>) -> Result<CacheControl, PersistError> {
    let flags = reader.read_u8()?;
    if (flags & 0xC0) != 0 {
        return Err(PersistError::CorruptData(
            "reserved Cache-Control flag bits set",
        ));
    }
    let max_age = if reader.read_bool_byte()? {
        Some(reader.read_u64()?)
    } else {
        None
    };
    let s_maxage = if reader.read_bool_byte()? {
        Some(reader.read_u64()?)
    } else {
        None
    };
    Ok(CacheControl {
        no_store: (flags & 0x01) != 0,
        no_cache: (flags & 0x02) != 0,
        must_revalidate: (flags & 0x04) != 0,
        immutable: (flags & 0x08) != 0,
        private: (flags & 0x10) != 0,
        public: (flags & 0x20) != 0,
        max_age,
        s_maxage,
    })
}

fn synthesize_range_response(entry: &CachedResponse, spec: ByteRangeSpec) -> RangeLookup {
    let total_len = entry.body.len() as u64;
    match spec.resolve(total_len) {
        Some((first, last)) => {
            let (Ok(start), Ok(end)) = (usize::try_from(first), usize::try_from(last)) else {
                return RangeLookup::Miss;
            };
            let Some(slice) = entry.body.get(start..=end) else {
                return RangeLookup::Miss;
            };
            let mut body = Vec::new();
            if body.try_reserve_exact(slice.len()).is_err() {
                return RangeLookup::Miss;
            }
            body.extend_from_slice(slice);

            let content_range = ContentRange::Range {
                first,
                last,
                complete_length: Some(total_len),
            };
            let mut headers = Vec::new();
            if headers
                .try_reserve(entry.headers.len().saturating_add(3))
                .is_err()
            {
                return RangeLookup::Miss;
            }
            for (k, v) in &entry.headers {
                if k.eq_ignore_ascii_case("content-length")
                    || k.eq_ignore_ascii_case("content-range")
                    || k.eq_ignore_ascii_case("accept-ranges")
                {
                    continue;
                }
                headers.push((k.clone(), v.clone()));
            }
            headers.push(("Content-Range".to_owned(), content_range.to_header_value()));
            headers.push(("Content-Length".to_owned(), body.len().to_string()));
            headers.push(("Accept-Ranges".to_owned(), "bytes".to_owned()));

            RangeLookup::Partial {
                final_url: entry.final_url.clone(),
                headers,
                body,
                content_range,
            }
        }
        None => {
            let content_range = ContentRange::Unsatisfied {
                complete_length: total_len,
            };
            let mut headers = Vec::new();
            if headers
                .try_reserve(entry.headers.len().saturating_add(3))
                .is_err()
            {
                return RangeLookup::Miss;
            }
            for (k, v) in &entry.headers {
                if k.eq_ignore_ascii_case("content-length")
                    || k.eq_ignore_ascii_case("content-range")
                    || k.eq_ignore_ascii_case("accept-ranges")
                    || k.eq_ignore_ascii_case("content-type")
                {
                    continue;
                }
                headers.push((k.clone(), v.clone()));
            }
            headers.push(("Content-Range".to_owned(), content_range.to_header_value()));
            headers.push(("Content-Length".to_owned(), "0".to_owned()));
            headers.push(("Accept-Ranges".to_owned(), "bytes".to_owned()));

            RangeLookup::Unsatisfiable {
                final_url: entry.final_url.clone(),
                headers,
                content_range,
            }
        }
    }
}

/// Returns `true` if `method` is an RFC 9110 safe method (`GET`, `HEAD`, `OPTIONS`, `TRACE`).
pub fn is_safe_method(method: &str) -> bool {
    method.eq_ignore_ascii_case("GET")
        || method.eq_ignore_ascii_case("HEAD")
        || method.eq_ignore_ascii_case("OPTIONS")
        || method.eq_ignore_ascii_case("TRACE")
}

fn method_matches(requested: CachedMethod, stored: CachedMethod) -> bool {
    match requested {
        CachedMethod::Get => stored == CachedMethod::Get,
        // HEAD can be satisfied from either HEAD or GET entries.
        CachedMethod::Head => true,
    }
}

fn is_heuristically_cacheable_status(status: u16) -> bool {
    matches!(status, 200 | 203 | 204 | 300 | 301 | 404 | 405 | 410 | 414 | 501)
}

fn parse_delta_seconds(raw: &str) -> Option<u64> {
    let s = trim_http_whitespace(raw);
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(s.parse::<u64>().unwrap_or(u64::MAX))
}

fn first_header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| trim_http_whitespace(v))
}

/// Parses all `Vary` response headers into deduplicated lowercase header names.
/// Returns `None` if `Vary: *` is encountered (uncacheable per RFC 9111 §4.1).
fn parse_vary_headers(headers: &[(String, String)]) -> Option<Vec<String>> {
    let mut names = Vec::new();
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("vary") {
            for item in v.split(',') {
                let token = trim_http_whitespace(item);
                if token.is_empty() {
                    continue;
                }
                if token == "*" {
                    return None;
                }
                let lower = token.to_ascii_lowercase();
                if !names.contains(&lower) {
                    names.push(lower);
                }
            }
        }
    }
    Some(names)
}

fn combined_request_header<K, V>(headers: &[(K, V)], lower_name: &str) -> Option<String>
where
    K: AsRef<str>,
    V: AsRef<str>,
{
    let mut combined: Option<String> = None;
    for (k, v) in headers {
        if k.as_ref().eq_ignore_ascii_case(lower_name) {
            let val = trim_http_whitespace(v.as_ref());
            match &mut combined {
                Some(existing) => {
                    existing.push_str(", ");
                    existing.push_str(val);
                }
                None => {
                    combined = Some(val.to_owned());
                }
            }
        }
    }
    combined
}

fn vary_matches<K, V>(
    stored_vary: &[(String, Option<String>)],
    req_headers: &[(K, V)],
) -> bool
where
    K: AsRef<str>,
    V: AsRef<str>,
{
    for (name, expected_val) in stored_vary {
        let actual = combined_request_header(req_headers, name);
        if &actual != expected_val {
            return false;
        }
    }
    true
}

fn compute_freshness_and_age(
    status: u16,
    cc: &CacheControl,
    headers: &[(String, String)],
    request_time: u64,
    response_time: u64,
) -> (u64, u64) {
    let response_time_i64 = response_time.min(i64::MAX as u64) as i64;
    let date_value = first_header(headers, "date")
        .and_then(parse_http_date)
        .unwrap_or(response_time_i64);

    // RFC 9111 §4.2.1 freshness lifetime (private cache: `max-age` > `Expires` > heuristic).
    let freshness_lifetime = if let Some(max_age) = cc.max_age {
        max_age
    } else if let Some(expires_raw) = first_header(headers, "expires") {
        // RFC 9111 §5.3: invalid Expires value represents a time in the past (0s fresh).
        match parse_http_date(expires_raw) {
            Some(exp) if exp > date_value => (exp - date_value) as u64,
            _ => 0,
        }
    } else if is_heuristically_cacheable_status(status) {
        // RFC 9111 §4.2.2: 10% of (Date - Last-Modified), capped at 24h.
        match first_header(headers, "last-modified").and_then(parse_http_date) {
            Some(lm) if date_value > lm => {
                (((date_value - lm) as u64) / 10).min(MAX_HEURISTIC_FRESHNESS_SECS)
            }
            _ => 0,
        }
    } else {
        0
    };

    // RFC 9111 §4.2.3 initial age calculation.
    let apparent_age = if response_time_i64 > date_value {
        (response_time_i64 - date_value) as u64
    } else {
        0
    };
    let response_delay = response_time.saturating_sub(request_time);
    let age_value = first_header(headers, "age")
        .and_then(parse_delta_seconds)
        .unwrap_or(0);
    let corrected_age_value = age_value.saturating_add(response_delay);
    let initial_age = apparent_age.max(corrected_age_value);

    (freshness_lifetime, initial_age)
}

fn merge_304_headers(stored: &mut Vec<(String, String)>, incoming_304: &[(String, String)]) {
    // Replace all headers whose names appear in the 304 response (excluding Set-Cookie?
    // Wait: RFC 9111 §3.2 updates all supplied header fields; Set-Cookie is processed by Fetcher).
    let mut updated_names: Vec<String> = Vec::new();
    for (k, _) in incoming_304 {
        let lower = k.to_ascii_lowercase();
        if !updated_names.contains(&lower) {
            updated_names.push(lower);
        }
    }
    stored.retain(|(k, _)| {
        let lower = k.to_ascii_lowercase();
        !updated_names.contains(&lower)
    });
    for (k, v) in incoming_304 {
        stored.push((k.clone(), v.clone()));
    }
}

fn estimate_entry_size(
    url_key: &str,
    final_url: &str,
    headers: &[(String, String)],
    body_len: usize,
    vary_headers: &[(String, Option<String>)],
    etag: Option<&str>,
    last_modified: Option<&str>,
) -> usize {
    let mut total = url_key
        .len()
        .saturating_add(final_url.len())
        .saturating_add(body_len);
    for (k, v) in headers {
        total = total.saturating_add(k.len()).saturating_add(v.len());
    }
    for (k, v) in vary_headers {
        total = total
            .saturating_add(k.len())
            .saturating_add(v.as_ref().map_or(0, String::len));
    }
    if let Some(e) = etag {
        total = total.saturating_add(e.len());
    }
    if let Some(lm) = last_modified {
        total = total.saturating_add(lm.len());
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::date::format_http_date;

    fn url(s: &str) -> Url {
        Url::parse(s, None).unwrap()
    }

    #[test]
    fn cache_control_directive_parser() {
        let cc = CacheControl::parse(
            r#"public, private, max-age="120", s-maxage=600, must-revalidate, immutable, ext="no-store, foo""#,
        );
        assert!(cc.public);
        assert!(cc.private);
        assert_eq!(cc.max_age, Some(120));
        assert_eq!(cc.s_maxage, Some(600));
        assert!(cc.must_revalidate);
        assert!(cc.immutable);
        // `no-store` inside quoted parameter of `ext` must NOT trigger `no_store`!
        assert!(!cc.no_store);
        assert!(!cc.no_cache);

        let cc2 = CacheControl::parse("no-cache=\"Set-Cookie\", no-store, max-age=-10");
        assert!(cc2.no_cache);
        assert!(cc2.no_store);
        assert_eq!(cc2.max_age, None);
    }

    #[test]
    fn freshness_age_expires_no_store_and_no_cache() {
        let mut cache = HttpCache::new();
        let u = url("https://example.com/resource#section");
        let u_same = url("https://example.com/resource#other");
        let t0 = 1_700_000_000u64;

        // no-store is never cached.
        let no_store_headers = vec![("Cache-Control".into(), "no-store, max-age=60".into())];
        assert!(!cache.store("GET", &u, &u, &[] as &[(&str, &str)], 200, &no_store_headers, b"secret", t0, t0));
        assert!(cache.is_empty());

        // max-age=60 with Age=20 -> fresh for 40 seconds.
        let headers = vec![
            ("Cache-Control".into(), "max-age=60".into()),
            ("Age".into(), "20".into()),
            ("ETag".into(), "\"v1\"".into()),
        ];
        assert!(cache.store("GET", &u, &u, &[] as &[(&str, &str)], 200, &headers, b"hello", t0, t0));

        // Fragment ignored on lookup; fresh at t0 + 39.
        match cache.lookup("GET", &u_same, &[] as &[(&str, &str)], t0 + 39) {
            CacheLookup::Fresh { entry, .. } => assert_eq!(entry.body, b"hello"),
            other => panic!("expected Fresh, got {other:?}"),
        }
        // Stale at t0 + 40 -> Revalidate with If-None-Match!
        match cache.lookup("GET", &u_same, &[] as &[(&str, &str)], t0 + 40) {
            CacheLookup::Revalidate {
                if_none_match,
                if_modified_since,
                ..
            } => {
                assert_eq!(if_none_match, Some("\"v1\""));
                assert_eq!(if_modified_since, None);
            }
            other => panic!("expected Revalidate, got {other:?}"),
        }

        // Cache-Control: no-cache stores with validator but always forces Revalidate.
        let u_nc = url("https://example.com/nc");
        let nc_headers = vec![
            ("Cache-Control".into(), "no-cache".into()),
            ("Last-Modified".into(), format_http_date(t0 as i64 - 100).unwrap()),
        ];
        assert!(cache.store("GET", &u_nc, &u_nc, &[] as &[(&str, &str)], 200, &nc_headers, b"nc", t0, t0));
        assert!(matches!(
            cache.lookup("GET", &u_nc, &[] as &[(&str, &str)], t0),
            CacheLookup::Revalidate {
                if_modified_since: Some(_),
                ..
            }
        ));

        // Expires + Date freshness calculation.
        let u_exp = url("https://example.com/exp");
        let exp_headers = vec![
            ("Date".into(), format_http_date(t0 as i64).unwrap()),
            ("Expires".into(), format_http_date(t0 as i64 + 30).unwrap()),
        ];
        assert!(cache.store("GET", &u_exp, &u_exp, &[] as &[(&str, &str)], 200, &exp_headers, b"exp", t0, t0));
        assert!(matches!(
            cache.lookup("GET", &u_exp, &[] as &[(&str, &str)], t0 + 29),
            CacheLookup::Fresh { .. }
        ));
        // Stale with no validator -> Miss (and eagerly evicted).
        assert!(matches!(
            cache.lookup("GET", &u_exp, &[] as &[(&str, &str)], t0 + 30),
            CacheLookup::Miss
        ));
    }

    #[test]
    fn vary_header_matching_and_wildcard_rejection() {
        let mut cache = HttpCache::new();
        let u = url("https://example.com/doc");
        let t0 = 1_700_000_000u64;

        // Vary: * must never be stored.
        let wild_headers = vec![
            ("Cache-Control".into(), "max-age=60".into()),
            ("Vary".into(), "*".into()),
        ];
        assert!(!cache.store("GET", &u, &u, &[("Accept-Language", "en")], 200, &wild_headers, b"x", t0, t0));

        // Vary: Accept-Language keeps distinct variants.
        let vary_headers = vec![
            ("Cache-Control".into(), "max-age=60".into()),
            ("Vary".into(), "Accept-Language".into()),
        ];
        assert!(cache.store("GET", &u, &u, &[("Accept-Language", "en-US")], 200, &vary_headers, b"english", t0, t0));
        assert!(cache.store("GET", &u, &u, &[("Accept-Language", "fr-FR")], 200, &vary_headers, b"french", t0, t0));

        match cache.lookup("GET", &u, &[("accept-language", "en-US")], t0 + 10) {
            CacheLookup::Fresh { entry, .. } => assert_eq!(entry.body, b"english"),
            other => panic!("expected english, got {other:?}"),
        }
        match cache.lookup("GET", &u, &[("Accept-Language", "fr-FR")], t0 + 10) {
            CacheLookup::Fresh { entry, .. } => assert_eq!(entry.body, b"french"),
            other => panic!("expected french, got {other:?}"),
        }
        assert!(matches!(
            cache.lookup("GET", &u, &[("Accept-Language", "de-DE")], t0 + 10),
            CacheLookup::Miss
        ));
    }

    #[test]
    fn revalidation_304_merges_headers_without_duplicating_body() {
        let mut cache = HttpCache::new();
        let u = url("https://example.com/app.js");
        let t0 = 1_700_000_000u64;

        let initial_headers = vec![
            ("Content-Type".into(), "text/javascript".into()),
            ("Cache-Control".into(), "max-age=10".into()),
            ("ETag".into(), "\"v1\"".into()),
            ("X-Keep".into(), "original".into()),
        ];
        let body = vec![b'a'; 10_000];
        assert!(cache.store("GET", &u, &u, &[] as &[(&str, &str)], 200, &initial_headers, &body, t0, t0));
        let bytes_before = cache.bytes_used();

        let id = match cache.lookup("GET", &u, &[] as &[(&str, &str)], t0 + 20) {
            CacheLookup::Revalidate { id, if_none_match, .. } => {
                assert_eq!(if_none_match, Some("\"v1\""));
                id
            }
            other => panic!("expected Revalidate, got {other:?}"),
        };

        let resp_304 = vec![
            ("Cache-Control".into(), "max-age=60".into()),
            ("ETag".into(), "\"v2\"".into()),
            ("X-Refreshed".into(), "yes".into()),
        ];
        match cache.revalidate_304(id, &resp_304, t0 + 20, t0 + 20) {
            RevalidateOutcome::Refreshed(entry) => {
                assert_eq!(entry.body.len(), 10_000);
                assert_eq!(entry.etag.as_deref(), Some("\"v2\""));
                assert!(entry.headers.iter().any(|(k, v)| k == "Content-Type" && v == "text/javascript"));
                assert!(entry.headers.iter().any(|(k, v)| k == "X-Keep" && v == "original"));
                assert!(entry.headers.iter().any(|(k, v)| k == "X-Refreshed" && v == "yes"));
                assert!(entry.is_fresh(t0 + 79));
            }
            other => panic!("expected Refreshed, got {other:?}"),
        }
        // Only 1 entry stored and bytes_used grew only by tiny header delta, NOT +10_000!
        assert_eq!(cache.len(), 1);
        assert!(cache.bytes_used() < bytes_before + 100);
    }

    #[test]
    fn byte_budget_lru_eviction_trim_to_and_unsafe_invalidation() {
        let mut cache = HttpCache::with_limits(500, 300);
        let t0 = 1_700_000_000u64;
        let headers = vec![("Cache-Control".into(), "max-age=600".into())];

        // Entry exceeding max_entry_bytes is rejected without mutating cache.
        let u_big = url("https://example.com/big");
        assert!(!cache.store("GET", &u_big, &u_big, &[] as &[(&str, &str)], 200, &headers, &[b'z'; 301], t0, t0));
        assert_eq!(cache.bytes_used(), 0);

        let u1 = url("https://example.com/1");
        let u2 = url("https://example.com/2");
        let u3 = url("https://example.com/3");
        assert!(cache.store("GET", &u1, &u1, &[] as &[(&str, &str)], 200, &headers, &[b'1'; 120], t0, t0));
        assert!(cache.store("GET", &u2, &u2, &[] as &[(&str, &str)], 200, &headers, &[b'2'; 120], t0, t0));
        assert_eq!(cache.len(), 2);

        // Touch u1 so u2 becomes LRU!
        assert!(matches!(
            cache.lookup("GET", &u1, &[] as &[(&str, &str)], t0 + 1),
            CacheLookup::Fresh { .. }
        ));

        // Storing u3 pushes total past 500 -> must evict u2 (LRU), keeping u1 and u3!
        assert!(cache.store("GET", &u3, &u3, &[] as &[(&str, &str)], 200, &headers, &[b'3'; 150], t0, t0));
        assert!(cache.bytes_used() <= 500);
        assert!(matches!(cache.lookup("GET", &u2, &[] as &[(&str, &str)], t0 + 2), CacheLookup::Miss));
        assert!(matches!(cache.lookup("GET", &u1, &[] as &[(&str, &str)], t0 + 2), CacheLookup::Fresh { .. }));
        assert!(matches!(cache.lookup("GET", &u3, &[] as &[(&str, &str)], t0 + 2), CacheLookup::Fresh { .. }));

        // Unsafe method invalidation (POST) clears u1!
        assert_eq!(cache.invalidate_on_unsafe_method("GET", &u1), 0);
        assert_eq!(cache.invalidate_on_unsafe_method("POST", &u1), 1);
        assert!(matches!(cache.lookup("GET", &u1, &[] as &[(&str, &str)], t0 + 3), CacheLookup::Miss));

        // trim_to + shrink_to_fit
        let evicted = cache.trim_to(0);
        assert_eq!(evicted, 1);
        assert_eq!(cache.bytes_used(), 0);
        assert!(cache.is_empty());
        cache.shrink_to_fit();
        assert!(cache.is_empty());
    }

    #[test]
    fn head_hits_cached_get_304_no_store_evicts_and_shrink_compacts() {
        let mut cache = HttpCache::new();
        let u1 = url("https://example.com/a");
        let u2 = url("https://example.com/b");
        let u3 = url("https://example.com/c");
        let t0 = 1_700_000_000u64;

        // no-cache without validators is not stored.
        assert!(!cache.store(
            "GET",
            &u1,
            &u1,
            &[] as &[(&str, &str)],
            200,
            &[("Cache-Control".into(), "no-cache".into())],
            b"skip",
            t0,
            t0,
        ));

        let headers = vec![
            ("Cache-Control".into(), "max-age=10".into()),
            ("ETag".into(), "\"e1\"".into()),
        ];
        assert!(cache.store("GET", &u1, &u1, &[] as &[(&str, &str)], 200, &headers, b"payload-a", t0, t0));
        assert!(cache.store("GET", &u2, &u2, &[] as &[(&str, &str)], 200, &headers, b"payload-b", t0, t0));
        assert!(cache.store("GET", &u3, &u3, &[] as &[(&str, &str)], 200, &headers, b"payload-c", t0, t0));

        // HEAD matches a cached GET entry, while a HEAD entry must NOT match a GET request.
        assert!(matches!(
            cache.lookup("HEAD", &u1, &[] as &[(&str, &str)], t0 + 5),
            CacheLookup::Fresh { .. }
        ));
        let u_head = url("https://example.com/head-only");
        assert!(cache.store("HEAD", &u_head, &u_head, &[] as &[(&str, &str)], 200, &headers, b"", t0, t0));
        assert!(matches!(
            cache.lookup("GET", &u_head, &[] as &[(&str, &str)], t0 + 5),
            CacheLookup::Miss
        ));
        assert!(matches!(
            cache.lookup("HEAD", &u_head, &[] as &[(&str, &str)], t0 + 5),
            CacheLookup::Fresh { .. }
        ));

        // 304 carrying `Cache-Control: no-store` evicts entry and returns it once.
        let id1 = match cache.lookup("GET", &u1, &[] as &[(&str, &str)], t0 + 20) {
            CacheLookup::Revalidate { id, .. } => id,
            other => panic!("expected Revalidate, got {other:?}"),
        };
        let evicted = cache.revalidate_304(
            id1,
            &[("Cache-Control".into(), "no-store".into())],
            t0 + 20,
            t0 + 20,
        );
        assert!(matches!(evicted, RevalidateOutcome::Evicted(e) if e.body == b"payload-a"));
        assert!(matches!(
            cache.lookup("GET", &u1, &[] as &[(&str, &str)], t0 + 20),
            CacheLookup::Miss
        ));

        // Compact arena with shrink_to_fit and verify live lookups and exact byte accounting.
        let bytes_before_shrink = cache.bytes_used();
        let len_before_shrink = cache.len();
        cache.shrink_to_fit();
        assert_eq!(cache.bytes_used(), bytes_before_shrink);
        assert_eq!(cache.len(), len_before_shrink);
        assert!(matches!(
            cache.lookup("GET", &u2, &[] as &[(&str, &str)], t0 + 5),
            CacheLookup::Fresh { entry, .. } if entry.body == b"payload-b"
        ));
        assert!(matches!(
            cache.lookup("GET", &u3, &[] as &[(&str, &str)], t0 + 5),
            CacheLookup::Fresh { entry, .. } if entry.body == b"payload-c"
        ));

        // Adversarial / malformed Cache-Control values never panic.
        let _ = CacheControl::parse("\"unterminated\\");
        let _ = CacheControl::parse("max-age=999999999999999999999999999999999, 🦀=\"héllo\"");
    }

    #[test]
    fn persistence_roundtrip_smaller_budget_eviction_and_corrupt_rejection() {
        let mut cache = HttpCache::new();
        let t0 = 1_700_000_000u64;

        let u1 = url("https://example.com/oldest");
        let u2 = url("https://example.com/vary-doc");
        let u3 = url("https://example.com/newest");

        // Store u1 (oldest), u2 (with Vary + ETag + Last-Modified), u3 (newest).
        assert!(cache.store(
            "GET",
            &u1,
            &u1,
            &[] as &[(&str, &str)],
            200,
            &[
                ("Cache-Control".into(), "max-age=120".into()),
                ("Content-Type".into(), "text/plain".into()),
            ],
            &[b'A'; 400],
            t0,
            t0,
        ));
        assert!(cache.store(
            "GET",
            &u2,
            &u2,
            &[("Accept-Language", "en-US")],
            200,
            &[
                ("Cache-Control".into(), "max-age=60, public".into()),
                ("Vary".into(), "Accept-Language".into()),
                ("ETag".into(), "\"v-en\"".into()),
                ("Last-Modified".into(), "Wed, 21 Oct 2015 07:28:00 GMT".into()),
            ],
            b"english-body",
            t0,
            t0,
        ));
        assert!(cache.store(
            "GET",
            &u2,
            &u2,
            &[("Accept-Language", "fr-FR")],
            200,
            &[
                ("Cache-Control".into(), "max-age=60".into()),
                ("Vary".into(), "Accept-Language".into()),
                ("ETag".into(), "\"v-fr\"".into()),
            ],
            b"french-body",
            t0,
            t0,
        ));
        assert!(cache.store(
            "GET",
            &u3,
            &u3,
            &[] as &[(&str, &str)],
            200,
            &[
                ("Cache-Control".into(), "no-cache".into()),
                ("ETag".into(), "\"reval-me\"".into()),
            ],
            b"revalidatable-body",
            t0,
            t0,
        ));
        // `no-store` is never stored.
        assert!(!cache.store(
            "GET",
            &url("https://example.com/secret"),
            &url("https://example.com/secret"),
            &[] as &[(&str, &str)],
            200,
            &[("Cache-Control".into(), "no-store, max-age=600".into())],
            b"secret",
            t0,
            t0,
        ));
        assert_eq!(cache.len(), 4);

        let dir = std::env::temp_dir().join(format!(
            "feather_fetch_cache_persist_{}",
            std::process::id()
        ));
        let path = dir.join("http_cache.bin");
        let _ = std::fs::remove_dir_all(&dir);

        cache.save_to_file(&path).unwrap();

        // Full round-trip reload preserves all 4 entries, Vary, ETag, Last-Modified, and freshness.
        let mut loaded = HttpCache::load_from_file(&path, DEFAULT_MAX_CACHE_BYTES).unwrap();
        assert_eq!(loaded.len(), 4);
        assert_eq!(loaded.bytes_used(), cache.bytes_used());

        match loaded.lookup("GET", &u2, &[("Accept-Language", "en-US")], t0 + 10) {
            CacheLookup::Fresh { entry, .. } => {
                assert_eq!(entry.body, b"english-body");
                assert_eq!(entry.etag.as_deref(), Some("\"v-en\""));
                assert_eq!(
                    entry.last_modified.as_deref(),
                    Some("Wed, 21 Oct 2015 07:28:00 GMT")
                );
                assert!(entry.cache_control.public);
            }
            other => panic!("expected Fresh en-US, got {other:?}"),
        }
        match loaded.lookup("GET", &u2, &[("Accept-Language", "fr-FR")], t0 + 10) {
            CacheLookup::Fresh { entry, .. } => assert_eq!(entry.body, b"french-body"),
            other => panic!("expected Fresh fr-FR, got {other:?}"),
        }
        match loaded.lookup("GET", &u3, &[] as &[(&str, &str)], t0 + 10) {
            CacheLookup::Revalidate { if_none_match, .. } => {
                assert_eq!(if_none_match, Some("\"reval-me\""));
            }
            other => panic!("expected Revalidate for u3, got {other:?}"),
        }

        // Reloading the SAME file into a smaller `max_bytes` budget cleanly trims oldest entries
        // (`u1`, 400+ bytes) while keeping the newer entries (`u2`, `u3`) without error!
        let mut smaller = HttpCache::load_from_file(&path, 500).unwrap();
        assert!(smaller.bytes_used() <= 500);
        assert!(matches!(
            smaller.lookup("GET", &u1, &[] as &[(&str, &str)], t0 + 10),
            CacheLookup::Miss
        ));
        assert!(matches!(
            smaller.lookup("GET", &u3, &[] as &[(&str, &str)], t0 + 10),
            CacheLookup::Revalidate { .. }
        ));

        // Atomic overwrite of existing destination file on Windows leaves no `.tmp` files.
        smaller.save_to_file(&path).unwrap();
        let entries: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .collect();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].file_name(), "http_cache.bin");

        // Corrupt / truncated / bad-magic / bad-version / bit-flipped / trailing bytes rejected.
        let valid_bytes = cache.save_to_bytes().unwrap();
        assert!(matches!(
            HttpCache::load_from_bytes(b"NOPE", DEFAULT_MAX_CACHE_BYTES, DEFAULT_MAX_ENTRY_BYTES),
            Err(PersistError::InvalidMagic)
        ));

        let mut bad_ver = valid_bytes.clone();
        bad_ver[4] = 42;
        assert!(matches!(
            HttpCache::load_from_bytes(&bad_ver, DEFAULT_MAX_CACHE_BYTES, DEFAULT_MAX_ENTRY_BYTES),
            Err(PersistError::UnsupportedVersion(42))
        ));

        for cut in [0, 3, 7, 11, valid_bytes.len() / 2, valid_bytes.len() - 1] {
            assert!(
                HttpCache::load_from_bytes(
                    &valid_bytes[..cut],
                    DEFAULT_MAX_CACHE_BYTES,
                    DEFAULT_MAX_ENTRY_BYTES,
                )
                .is_err(),
                "expected error for truncation at {cut}"
            );
        }

        let mut flipped = valid_bytes.clone();
        let mid = flipped.len() / 2;
        flipped[mid] ^= 0x80;
        assert!(
            HttpCache::load_from_bytes(&flipped, DEFAULT_MAX_CACHE_BYTES, DEFAULT_MAX_ENTRY_BYTES)
                .is_err()
        );

        let mut trailing = valid_bytes.clone();
        trailing.push(0xFF);
        assert!(matches!(
            HttpCache::load_from_bytes(
                &trailing,
                DEFAULT_MAX_CACHE_BYTES,
                DEFAULT_MAX_ENTRY_BYTES
            ),
            Err(PersistError::CorruptData(_))
        ));

        std::fs::write(&path, &valid_bytes[..valid_bytes.len() / 2]).unwrap();
        assert!(HttpCache::load_from_file(&path, DEFAULT_MAX_CACHE_BYTES).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn range_synthesis_from_cached_200_and_206_never_overwrites_cache() {
        let mut cache = HttpCache::new();
        let t0 = 1_700_000_000u64;
        let u = url("https://example.com/video.bin");

        let full_headers = vec![
            ("Content-Type".into(), "application/octet-stream".into()),
            ("Cache-Control".into(), "max-age=60".into()),
            ("Content-Length".into(), "10".into()),
            ("ETag".into(), "\"full\"".into()),
        ];
        assert!(cache.store(
            "GET",
            &u,
            &u,
            &[] as &[(&str, &str)],
            200,
            &full_headers,
            b"0123456789",
            t0,
            t0,
        ));

        // 206 Partial Content must NEVER be stored or overwrite the full 200 entry.
        assert!(!cache.store(
            "GET",
            &u,
            &u,
            &[] as &[(&str, &str)],
            206,
            &[
                ("Cache-Control".into(), "max-age=60".into()),
                ("Content-Range".into(), "bytes 0-3/10".into()),
            ],
            b"0123",
            t0,
            t0,
        ));

        // Closed range: bytes=2-5 -> "2345", Content-Range: bytes 2-5/10.
        match cache.lookup_range(&u, &[] as &[(&str, &str)], "bytes=2-5", t0 + 10) {
            RangeLookup::Partial {
                headers,
                body,
                content_range,
                ..
            } => {
                assert_eq!(body, b"2345");
                assert_eq!(content_range.to_header_value(), "bytes 2-5/10");
                assert_eq!(first_header(&headers, "content-range"), Some("bytes 2-5/10"));
                assert_eq!(first_header(&headers, "content-length"), Some("4"));
                assert_eq!(first_header(&headers, "accept-ranges"), Some("bytes"));
                assert_eq!(
                    first_header(&headers, "content-type"),
                    Some("application/octet-stream")
                );
            }
            other => panic!("expected Partial, got {other:?}"),
        }

        // Suffix range: bytes=-3 -> "789".
        match cache.lookup_range(&u, &[] as &[(&str, &str)], "bytes=-3", t0 + 10) {
            RangeLookup::Partial { body, content_range, .. } => {
                assert_eq!(body, b"789");
                assert_eq!(content_range.to_header_value(), "bytes 7-9/10");
            }
            other => panic!("expected Partial suffix, got {other:?}"),
        }

        // Clamped open/closed range: bytes=8-999 -> "89".
        match cache.lookup_range(&u, &[] as &[(&str, &str)], "bytes=8-999", t0 + 10) {
            RangeLookup::Partial { body, content_range, .. } => {
                assert_eq!(body, b"89");
                assert_eq!(content_range.to_header_value(), "bytes 8-9/10");
            }
            other => panic!("expected clamped Partial, got {other:?}"),
        }

        // Unsatisfiable range: bytes=10-20 -> 416 with Content-Range: bytes */10.
        match cache.lookup_range(&u, &[] as &[(&str, &str)], "bytes=10-20", t0 + 10) {
            RangeLookup::Unsatisfiable {
                headers,
                content_range,
                ..
            } => {
                assert_eq!(content_range.to_header_value(), "bytes */10");
                assert_eq!(first_header(&headers, "content-range"), Some("bytes */10"));
                assert_eq!(first_header(&headers, "content-length"), Some("0"));
            }
            other => panic!("expected Unsatisfiable, got {other:?}"),
        }

        // Multi-range or stale entry -> Miss (forward to origin).
        assert_eq!(
            cache.lookup_range(&u, &[] as &[(&str, &str)], "bytes=0-1, 4-5", t0 + 10),
            RangeLookup::Miss
        );
        assert_eq!(
            cache.lookup_range(&u, &[] as &[(&str, &str)], "bytes=0-1", t0 + 120),
            RangeLookup::Miss
        );
    }

    #[test]
    fn clear_resets_all_cache_state_and_allows_fresh_stores() {
        let mut cache = HttpCache::new();
        let u1 = url("https://example.com/one");
        let u2 = url("https://example.com/two");
        let t0 = 1_700_000_000;

        cache.store(
            "GET",
            &u1,
            &u1,
            &[] as &[(&str, &str)],
            200,
            &[("Cache-Control".to_owned(), "max-age=600".to_owned())],
            b"first-body",
            t0,
            t0,
        );
        cache.store(
            "GET",
            &u2,
            &u2,
            &[] as &[(&str, &str)],
            200,
            &[("Cache-Control".to_owned(), "max-age=600".to_owned())],
            b"second-body",
            t0,
            t0,
        );
        assert_eq!(cache.len(), 2);
        assert!(cache.bytes_used() > 0);

        let old_id = match cache.lookup("GET", &u1, &[] as &[(&str, &str)], t0 + 1) {
            CacheLookup::Fresh { id, .. } => id,
            other => panic!("expected Fresh hit before clear, got {other:?}"),
        };

        cache.clear();
        assert_eq!(cache.len(), 0);
        assert!(cache.is_empty());
        assert_eq!(cache.bytes_used(), 0);
        assert!(matches!(
            cache.lookup("GET", &u1, &[] as &[(&str, &str)], t0 + 2),
            CacheLookup::Miss
        ));
        assert!(matches!(
            cache.lookup("GET", &u2, &[] as &[(&str, &str)], t0 + 2),
            CacheLookup::Miss
        ));

        // Storing again after clear allocates a new generation so stale ids never match.
        cache.store(
            "GET",
            &u1,
            &u1,
            &[] as &[(&str, &str)],
            200,
            &[("Cache-Control".to_owned(), "max-age=600".to_owned())],
            b"reloaded",
            t0 + 5,
            t0 + 5,
        );
        assert_eq!(cache.len(), 1);
        match cache.lookup("GET", &u1, &[] as &[(&str, &str)], t0 + 6) {
            CacheLookup::Fresh { id, entry } => {
                assert_ne!(id, old_id);
                assert_eq!(entry.body, b"reloaded");
            }
            other => panic!("expected Fresh hit after re-store, got {other:?}"),
        }
    }
}

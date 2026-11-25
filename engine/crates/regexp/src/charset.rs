//! Character set algebra (`CharSet`) for character classes, `\p{...}`,
//! `v`-mode set operations (`--`, `&&`), case-folding closure, and compiled
//! runtime class representation.

use crate::unicode;

/// Maximum valid character value in Unicode (`u`/`v`) mode.
pub(crate) const MAX_UNICODE: u32 = 0x10_FFFF;
/// Maximum valid character value in BMP/UTF-16 code-unit mode.
pub(crate) const MAX_UTF16: u32 = 0xFFFF;

/// Sorts and merges overlapping or adjacent inclusive ranges in-place.
pub(crate) fn normalize_ranges(ranges: &mut Vec<(u32, u32)>) {
    if ranges.len() <= 1 {
        return;
    }
    ranges.sort_unstable();
    let mut write = 0usize;
    for read in 1..ranges.len() {
        let (lo, hi) = ranges[read];
        let (plo, phi) = ranges[write];
        if lo <= phi.saturating_add(1) {
            if hi > phi {
                ranges[write] = (plo, hi);
            }
        } else {
            write += 1;
            ranges[write] = (lo, hi);
        }
    }
    ranges.truncate(write + 1);
}

/// Normalizes a list of non-single-char strings (sorted, deduplicated).
fn normalize_strings(strings: &mut Vec<Vec<u32>>) {
    if strings.len() <= 1 {
        return;
    }
    strings.sort();
    strings.dedup();
}

/// A set of code points (or UTF-16 code units) plus optional strings of
/// length 0 or >= 2 (for `v`-mode `\q{...}` and properties of strings).
///
/// Invariant:
/// - `ranges` is normalized (sorted, disjoint, non-adjacent, inclusive).
/// - `strings` NEVER contains length-1 strings (single code points live in `ranges`).
/// - `strings` is sorted and deduplicated.
#[derive(Debug, Clone, Default)]
pub(crate) struct CharSet {
    pub(crate) ranges: Vec<(u32, u32)>,
    pub(crate) strings: Vec<Vec<u32>>,
}

impl CharSet {
    pub(crate) fn empty() -> Self {
        Self::default()
    }

    pub(crate) fn single(cp: u32) -> Self {
        Self {
            ranges: vec![(cp, cp)],
            strings: Vec::new(),
        }
    }

    pub(crate) fn range(lo: u32, hi: u32) -> Self {
        Self {
            ranges: vec![(lo, hi)],
            strings: Vec::new(),
        }
    }

    pub(crate) fn from_property(spec: unicode::PropertySpec) -> Self {
        let mut ranges = Vec::new();
        let mut strings = Vec::new();
        unicode::expand_property(spec, &mut ranges, &mut strings);
        normalize_ranges(&mut ranges);
        normalize_strings(&mut strings);
        Self { ranges, strings }
    }

    pub(crate) fn digits() -> Self {
        Self::range(b'0' as u32, b'9' as u32)
    }

    pub(crate) fn word() -> Self {
        Self {
            ranges: vec![
                (b'0' as u32, b'9' as u32),
                (b'A' as u32, b'Z' as u32),
                (b'_' as u32, b'_' as u32),
                (b'a' as u32, b'z' as u32),
            ],
            strings: Vec::new(),
        }
    }

    pub(crate) fn whitespace() -> Self {
        Self {
            ranges: unicode::whitespace_ranges(),
            strings: Vec::new(),
        }
    }

    /// Adds a string of code points (length 0 -> `strings`, length 1 -> `ranges`,
    /// length >= 2 -> `strings`). Caller must call `normalize()` afterward or use
    /// `union`.
    pub(crate) fn push_string(&mut self, s: Vec<u32>) {
        if s.len() == 1 {
            let cp = s[0];
            self.ranges.push((cp, cp));
        } else {
            self.strings.push(s);
        }
    }

    pub(crate) fn normalize(&mut self) {
        normalize_ranges(&mut self.ranges);
        normalize_strings(&mut self.strings);
    }

    /// `self = self ∩ other`.
    pub(crate) fn intersect_with(&mut self, other: &CharSet) {
        let mut out_ranges = Vec::new();
        let (mut i, mut j) = (0, 0);
        while i < self.ranges.len() && j < other.ranges.len() {
            let (a_lo, a_hi) = self.ranges[i];
            let (b_lo, b_hi) = other.ranges[j];
            let lo = a_lo.max(b_lo);
            let hi = a_hi.min(b_hi);
            if lo <= hi {
                out_ranges.push((lo, hi));
            }
            if a_hi < b_hi {
                i += 1;
            } else {
                j += 1;
            }
        }
        self.ranges = out_ranges;

        if self.strings.is_empty() || other.strings.is_empty() {
            self.strings.clear();
        } else {
            let mut out_strings = Vec::new();
            let (mut i, mut j) = (0, 0);
            while i < self.strings.len() && j < other.strings.len() {
                match self.strings[i].cmp(&other.strings[j]) {
                    std::cmp::Ordering::Less => i += 1,
                    std::cmp::Ordering::Greater => j += 1,
                    std::cmp::Ordering::Equal => {
                        out_strings.push(self.strings[i].clone());
                        i += 1;
                        j += 1;
                    }
                }
            }
            self.strings = out_strings;
        }
    }

    /// `self = self \ other`.
    pub(crate) fn subtract_with(&mut self, other: &CharSet) {
        if !self.ranges.is_empty() && !other.ranges.is_empty() {
            let mut out = Vec::with_capacity(self.ranges.len());
            let mut j = 0usize;
            for &(lo, hi) in &self.ranges {
                let mut cur = lo;
                while j < other.ranges.len() && other.ranges[j].1 < cur {
                    j += 1;
                }
                let mut k = j;
                while k < other.ranges.len() && other.ranges[k].0 <= hi {
                    let (blo, bhi) = other.ranges[k];
                    if blo > cur {
                        out.push((cur, blo - 1));
                    }
                    if bhi >= hi {
                        cur = hi + 1;
                        break;
                    }
                    cur = bhi + 1;
                    k += 1;
                }
                if cur <= hi {
                    out.push((cur, hi));
                }
            }
            self.ranges = out;
        }

        if !self.strings.is_empty() && !other.strings.is_empty() {
            let mut out_strings = Vec::new();
            let (mut i, mut j) = (0, 0);
            while i < self.strings.len() && j < other.strings.len() {
                match self.strings[i].cmp(&other.strings[j]) {
                    std::cmp::Ordering::Less => {
                        out_strings.push(self.strings[i].clone());
                        i += 1;
                    }
                    std::cmp::Ordering::Greater => j += 1,
                    std::cmp::Ordering::Equal => {
                        i += 1;
                        j += 1;
                    }
                }
            }
            out_strings.extend(self.strings[i..].iter().cloned());
            self.strings = out_strings;
        }
    }

    /// Raw set complement in `0..=max_cp` (without case-folding closure).
    pub(crate) fn raw_complement(&mut self, max_cp: u32) {
        let mut out = Vec::with_capacity(self.ranges.len() + 1);
        let mut cur: u32 = 0;
        for &(lo, hi) in &self.ranges {
            if cur < lo {
                out.push((cur, lo - 1));
            }
            if hi >= max_cp {
                cur = max_cp + 1;
                break;
            }
            cur = hi + 1;
        }
        if cur <= max_cp {
            out.push((cur, max_cp));
        }
        self.ranges = out;
        self.strings.clear();
    }

    /// Closes `ranges` under `Canonicalize` equivalence classes, and (in Unicode mode)
    /// canonicalizes all multi-code-point `strings`.
    pub(crate) fn close_case_fold(&mut self, unicode: bool) {
        if !self.ranges.is_empty() {
            let mut extra = Vec::new();
            if unicode {
                unicode::collect_case_fold_partners_unicode(&self.ranges, &mut extra);
            } else {
                unicode::collect_case_fold_partners_non_unicode(&self.ranges, &mut extra);
            }
            if !extra.is_empty() {
                self.ranges.extend(extra);
                normalize_ranges(&mut self.ranges);
            }
        }
        if unicode && !self.strings.is_empty() {
            for s in &mut self.strings {
                for cp in s.iter_mut() {
                    *cp = unicode::canonicalize_unicode(*cp);
                }
            }
            normalize_strings(&mut self.strings);
        }
    }

    /// ECMA-262 `CharacterComplement(rer, S)`:
    /// When `ignore_case`, closes `S` under `Canonicalize` first, then takes complement.
    pub(crate) fn character_complement(&mut self, unicode: bool, ignore_case: bool) {
        if ignore_case {
            self.close_case_fold(unicode);
        }
        let max_cp = if unicode { MAX_UNICODE } else { MAX_UTF16 };
        self.raw_complement(max_cp);
    }
}

/// Compiled single-character class optimized for fast runtime matching:
/// 128-bit ASCII bitmap + sorted non-ASCII inclusive `(lo, hi)` ranges.
#[derive(Debug, Clone)]
pub(crate) struct CompiledClass {
    /// Bit `c` set iff ASCII character `c` (0..128) is in the class.
    ascii: [u64; 2],
    /// Sorted, disjoint, non-adjacent inclusive ranges with `lo >= 128`.
    non_ascii: Vec<(u32, u32)>,
}

impl CompiledClass {
    pub(crate) fn from_ranges(ranges: &[(u32, u32)]) -> Self {
        let mut ascii = [0u64; 2];
        let mut non_ascii = Vec::new();
        for &(lo, hi) in ranges {
            if lo < 128 {
                let ascii_hi = hi.min(127);
                for c in lo..=ascii_hi {
                    ascii[(c >> 6) as usize] |= 1u64 << (c & 63);
                }
                if hi >= 128 {
                    non_ascii.push((128, hi));
                }
            } else {
                non_ascii.push((lo, hi));
            }
        }
        Self { ascii, non_ascii }
    }

    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        self.ascii[0] == 0 && self.ascii[1] == 0 && self.non_ascii.is_empty()
    }

    #[inline]
    pub(crate) fn contains(&self, cp: u32) -> bool {
        if cp < 128 {
            (self.ascii[(cp >> 6) as usize] & (1u64 << (cp & 63))) != 0
        } else if self.non_ascii.is_empty() {
            false
        } else {
            self.non_ascii
                .binary_search_by(|&(lo, hi)| {
                    if cp < lo {
                        std::cmp::Ordering::Greater
                    } else if cp > hi {
                        std::cmp::Ordering::Less
                    } else {
                        std::cmp::Ordering::Equal
                    }
                })
                .is_ok()
        }
    }
}

/// Compiled `v`-mode class that may match multi-code-point strings, single code
/// points, and/or the empty string.
///
/// Multi-code-point strings are grouped into buckets by code-point length in
/// strictly descending order; within each bucket of length `len`, the flattened
/// strings are sorted lexicographically so matching at a position is O(log N).
#[derive(Debug, Clone)]
pub(crate) struct StringBucket {
    pub(crate) cp_len: usize,
    /// Flat array of `count * cp_len` code points (canonicalized if `ignore_case`).
    pub(crate) data: Vec<u32>,
    pub(crate) count: usize,
}

impl StringBucket {
    /// Binary-searches for an exact match of `needle` (length must equal `self.cp_len`).
    pub(crate) fn contains(&self, needle: &[u32]) -> bool {
        debug_assert_eq!(needle.len(), self.cp_len);
        let len = self.cp_len;
        let mut lo = 0usize;
        let mut hi = self.count;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let entry = &self.data[mid * len..(mid + 1) * len];
            match entry.cmp(needle) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => return true,
            }
        }
        false
    }
}

#[derive(Debug, Clone)]
pub(crate) struct CompiledStringClass {
    /// Descending by `cp_len` (all `cp_len >= 2`).
    pub(crate) buckets: Vec<StringBucket>,
    /// Single-code-point matcher (may be empty).
    pub(crate) single: CompiledClass,
    /// Whether the empty string `""` is in the set.
    pub(crate) has_empty: bool,
    /// Whether `buckets` stores canonicalized code points (i.e. `i` active at this node).
    pub(crate) ignore_case: bool,
}

impl CompiledStringClass {
    pub(crate) fn from_charset(cs: &CharSet, ignore_case: bool) -> Self {
        let single = CompiledClass::from_ranges(&cs.ranges);
        let mut has_empty = false;
        let mut by_len: Vec<(usize, Vec<&[u32]>)> = Vec::new();
        for s in &cs.strings {
            if s.is_empty() {
                has_empty = true;
            } else {
                let len = s.len();
                if let Some(bucket) = by_len.iter_mut().find(|(l, _)| *l == len) {
                    bucket.1.push(s.as_slice());
                } else {
                    by_len.push((len, vec![s.as_slice()]));
                }
            }
        }
        // Sort buckets by descending length.
        by_len.sort_unstable_by(|a, b| b.0.cmp(&a.0));
        let mut buckets = Vec::with_capacity(by_len.len());
        for (cp_len, mut slices) in by_len {
            slices.sort_unstable();
            slices.dedup();
            let count = slices.len();
            let mut data = Vec::with_capacity(count * cp_len);
            for s in slices {
                data.extend_from_slice(s);
            }
            buckets.push(StringBucket {
                cp_len,
                data,
                count,
            });
        }
        Self {
            buckets,
            single,
            has_empty,
            ignore_case,
        }
    }
}

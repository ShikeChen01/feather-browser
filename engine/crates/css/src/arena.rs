//! Arena storage, string interning, and compact value handles for `feather-css`.

use crate::parser::ComponentValue;

/// Handle to an interned UTF-8 string stored in a [`CssArena`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StrId(pub(crate) u32);

impl StrId {
    /// Handle for the empty string `""`, which is always interned at index `0`.
    pub const EMPTY: Self = Self(0);

    /// Returns the underlying 32-bit index.
    #[inline]
    pub const fn index(self) -> u32 {
        self.0
    }
}

/// Handle to a numeric token payload stored in a [`CssArena`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NumId(pub(crate) u32);

impl NumId {
    /// Returns the underlying 32-bit index.
    #[inline]
    pub const fn index(self) -> u32 {
        self.0
    }
}

/// Numeric metadata for `<number-token>`, `<percentage-token>`, and `<dimension-token>`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NumericValue {
    /// Parsed floating-point numeric value.
    pub value: f64,
    /// Original source representation (e.g. `"+45.0e6"`, `"-0"`, `".67"`).
    pub repr: StrId,
    /// `true` if the token has the `"integer"` type flag, `false` for `"number"`.
    pub is_integer: bool,
}

/// Contiguous slice range of [`ComponentValue`]s stored in a [`CssArena`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct CvRange {
    /// Start index in the arena's component-value buffer.
    pub start: u32,
    /// Number of component values in this range.
    pub len: u32,
}

impl CvRange {
    /// An empty component-value range.
    pub const EMPTY: Self = Self { start: 0, len: 0 };

    /// Returns `true` if this range contains zero component values.
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.len == 0
    }

    /// Returns the number of component values in this range.
    #[inline]
    pub const fn len(self) -> usize {
        self.len as usize
    }
}

#[derive(Debug, Clone, Copy)]
struct StrSpan {
    start: u32,
    len: u32,
}

/// Safe, zero-unsafe open-addressed string interner backed by a single flat `String`.
#[derive(Debug, Clone)]
pub struct StringPool {
    buf: String,
    spans: Vec<StrSpan>,
    /// Open-addressed hash table storing `StrId.0 + 1` (`0` = empty slot).
    /// Empty after [`shrink_to_fit`](Self::shrink_to_fit): only interning
    /// needs it, and the next call to [`intern`](Self::intern) rebuilds it.
    buckets: Vec<u32>,
}

impl Default for StringPool {
    fn default() -> Self {
        Self::new()
    }
}

impl StringPool {
    /// Creates a new string pool with `StrId::EMPTY` pre-interned.
    pub fn new() -> Self {
        let mut pool = Self {
            buf: String::new(),
            spans: Vec::with_capacity(16),
            buckets: vec![0; 32],
        };
        let empty = pool.intern("");
        debug_assert_eq!(empty, StrId::EMPTY);
        pool
    }

    /// Creates a new string pool pre-sized for roughly `hint_bytes` of CSS input.
    pub fn with_capacity_hint(hint_bytes: usize) -> Self {
        let cap_spans = (hint_bytes / 16).clamp(16, 4096);
        let cap_buckets = (cap_spans * 2).next_power_of_two().max(32);
        let mut pool = Self {
            buf: String::with_capacity(hint_bytes.min(65536)),
            spans: Vec::with_capacity(cap_spans),
            buckets: vec![0; cap_buckets],
        };
        let empty = pool.intern("");
        debug_assert_eq!(empty, StrId::EMPTY);
        pool
    }

    /// Interns `s`, returning a compact 32-bit [`StrId`].
    pub fn intern(&mut self, s: &str) -> StrId {
        if s.is_empty() && !self.spans.is_empty() {
            return StrId::EMPTY;
        }
        if (self.spans.len() + 1) * 4 >= self.buckets.len() * 3 {
            self.grow_buckets();
            if self.buckets.is_empty() {
                return StrId::EMPTY;
            }
        }
        let hash = fnv1a_hash(s.as_bytes());
        let mask = self.buckets.len() - 1;
        let mut slot = (hash as usize) & mask;
        loop {
            let entry = self.buckets[slot];
            if entry == 0 {
                let id = self.spans.len();
                let Ok(id_u32) = u32::try_from(id) else {
                    return StrId::EMPTY;
                };
                let Ok(start_u32) = u32::try_from(self.buf.len()) else {
                    return StrId::EMPTY;
                };
                let Ok(len_u32) = u32::try_from(s.len()) else {
                    return StrId::EMPTY;
                };
                if start_u32.checked_add(len_u32).is_none() {
                    return StrId::EMPTY;
                }
                self.buf.push_str(s);
                self.spans.push(StrSpan {
                    start: start_u32,
                    len: len_u32,
                });
                self.buckets[slot] = id_u32 + 1;
                return StrId(id_u32);
            }
            let existing_id = StrId(entry - 1);
            if self.get(existing_id) == s {
                return existing_id;
            }
            slot = (slot + 1) & mask;
        }
    }

    /// Resolves a [`StrId`] back to its `&str`.
    #[inline]
    pub fn get(&self, id: StrId) -> &str {
        if let Some(span) = self.spans.get(id.0 as usize) {
            let start = span.start as usize;
            let end = start.saturating_add(span.len as usize);
            self.buf.get(start..end).unwrap_or("")
        } else {
            ""
        }
    }

    /// Number of unique interned strings.
    #[inline]
    pub fn len(&self) -> usize {
        self.spans.len()
    }

    /// Returns `true` if no strings have been interned.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }

    /// Gives back unused capacity and drops the lookup table, which only
    /// interning needs (the next [`intern`](Self::intern) rebuilds it).
    /// Lookups by [`StrId`] are unaffected.
    pub fn shrink_to_fit(&mut self) {
        self.buf.shrink_to_fit();
        self.spans.shrink_to_fit();
        self.buckets = Vec::new();
    }

    /// Heap bytes held by the pool (allocated capacity, not only what is used).
    pub fn heap_bytes(&self) -> usize {
        self.buf.capacity()
            + self.spans.capacity() * std::mem::size_of::<StrSpan>()
            + self.buckets.capacity() * std::mem::size_of::<u32>()
    }

    /// Total length in bytes of the interned strings.
    pub fn text_bytes(&self) -> usize {
        self.buf.len()
    }

    fn grow_buckets(&mut self) {
        let mut new_len = (self.buckets.len() * 2).max(32);
        // After `shrink_to_fit` the table is rebuilt for every string at once.
        while (self.spans.len() + 1) * 4 >= new_len * 3 {
            let Some(doubled) = new_len.checked_mul(2) else {
                return;
            };
            new_len = doubled;
        }
        let mut new_buckets = vec![0u32; new_len];
        let mask = new_len - 1;
        for (idx, span) in self.spans.iter().enumerate() {
            let start = span.start as usize;
            let end = start + span.len as usize;
            let bytes = self.buf.as_bytes().get(start..end).unwrap_or(&[]);
            let hash = fnv1a_hash(bytes);
            let mut slot = (hash as usize) & mask;
            while new_buckets[slot] != 0 {
                slot = (slot + 1) & mask;
            }
            new_buckets[slot] = (idx as u32) + 1;
        }
        self.buckets = new_buckets;
    }
}

#[inline]
fn fnv1a_hash(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Arena owning interned strings, numeric payloads, and component-value trees.
#[derive(Debug, Clone)]
pub struct CssArena {
    strings: StringPool,
    numbers: Vec<NumericValue>,
    values: Vec<ComponentValue>,
}

impl Default for CssArena {
    fn default() -> Self {
        Self::new()
    }
}

impl CssArena {
    /// Creates an empty CSS arena.
    pub fn new() -> Self {
        Self {
            strings: StringPool::new(),
            numbers: Vec::new(),
            values: Vec::new(),
        }
    }

    /// Creates an arena pre-sized for roughly `hint_bytes` of CSS input.
    pub fn with_capacity_hint(hint_bytes: usize) -> Self {
        Self {
            strings: StringPool::with_capacity_hint(hint_bytes),
            numbers: Vec::with_capacity((hint_bytes / 64).min(1024)),
            values: Vec::with_capacity((hint_bytes / 8).min(4096)),
        }
    }

    /// Interns a string and returns its [`StrId`].
    #[inline]
    pub fn intern(&mut self, s: &str) -> StrId {
        self.strings.intern(s)
    }

    /// Resolves a [`StrId`] to its string slice.
    #[inline]
    pub fn str(&self, id: StrId) -> &str {
        self.strings.get(id)
    }

    /// Allocates a [`NumericValue`] in the arena and returns its [`NumId`].
    #[inline]
    pub fn push_number(&mut self, value: NumericValue) -> NumId {
        let Ok(id) = u32::try_from(self.numbers.len()) else {
            return NumId(0);
        };
        self.numbers.push(value);
        NumId(id)
    }

    /// Resolves a [`NumId`] to its [`NumericValue`].
    #[inline]
    pub fn number(&self, id: NumId) -> NumericValue {
        self.numbers
            .get(id.0 as usize)
            .copied()
            .unwrap_or(NumericValue {
                value: 0.0,
                repr: StrId::EMPTY,
                is_integer: true,
            })
    }

    /// Appends a slice of component values contiguously into the arena.
    pub fn push_values(&mut self, slice: &[ComponentValue]) -> CvRange {
        if slice.is_empty() {
            return CvRange::EMPTY;
        }
        let Ok(start) = u32::try_from(self.values.len()) else {
            return CvRange::EMPTY;
        };
        let Ok(len) = u32::try_from(slice.len()) else {
            return CvRange::EMPTY;
        };
        if start.checked_add(len).is_none() {
            return CvRange::EMPTY;
        }
        self.values.extend_from_slice(slice);
        CvRange { start, len }
    }

    /// Gives back the unused capacity of every buffer (the parsers call this
    /// when they finish). Handles stay valid; the arena can still grow.
    pub fn shrink_to_fit(&mut self) {
        self.strings.shrink_to_fit();
        self.numbers.shrink_to_fit();
        self.values.shrink_to_fit();
    }

    /// Number of interned strings.
    pub fn string_count(&self) -> usize {
        self.strings.len()
    }

    /// Number of numeric payloads.
    pub fn number_count(&self) -> usize {
        self.numbers.len()
    }

    /// Number of component values stored (all ranges together).
    pub fn value_count(&self) -> usize {
        self.values.len()
    }

    /// Heap bytes held by the arena (allocated capacity, not only what is used).
    pub fn heap_bytes(&self) -> usize {
        self.strings.heap_bytes()
            + self.numbers.capacity() * std::mem::size_of::<NumericValue>()
            + self.values.capacity() * std::mem::size_of::<ComponentValue>()
    }

    /// The string pool.
    pub fn strings(&self) -> &StringPool {
        &self.strings
    }

    /// Resolves a [`CvRange`] to its slice of [`ComponentValue`]s.
    #[inline]
    pub fn values(&self, range: CvRange) -> &[ComponentValue] {
        let start = range.start as usize;
        let end = start.saturating_add(range.len as usize);
        self.values.get(start..end).unwrap_or(&[])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse_stylesheet;
    use crate::tokenizer::Token;

    #[test]
    fn interning_after_shrink_rebuilds_the_table() {
        let mut pool = StringPool::new();
        let ids: Vec<StrId> = (0..1000).map(|i| pool.intern(&format!("name{i}"))).collect();
        pool.shrink_to_fit();
        assert!(pool.buckets.is_empty());
        assert_eq!(pool.buf.capacity(), pool.buf.len());
        for (i, id) in ids.iter().enumerate() {
            assert_eq!(pool.get(*id), format!("name{i}"));
        }
        assert_eq!(pool.intern("name500"), ids[500]);
        let fresh = pool.intern("fresh");
        assert_eq!(fresh.index(), 1001);
        assert_eq!(pool.get(fresh), "fresh");
        assert_eq!(pool.intern(""), StrId::EMPTY);
        // A cloned, shrunk pool interns on its own.
        let mut copy = pool.clone();
        copy.shrink_to_fit();
        assert_eq!(copy.intern("name7"), ids[7]);
    }

    #[test]
    fn parsed_sheets_are_trimmed_and_share_equal_values() {
        let sheet = parse_stylesheet("a { color: red; margin: 0 0 0 0 } b { color: red; margin: 0 0 0 0 } i { margin: 0 }");
        let arena = &sheet.arena;
        assert_eq!(arena.values.capacity(), arena.values.len());
        assert_eq!(arena.numbers.capacity(), arena.numbers.len());
        assert_eq!(sheet.rules.capacity(), sheet.rules.len());
        // The four zeros and the fifth are one number.
        assert_eq!(arena.number_count(), 1);
        let blocks: Vec<CvRange> = sheet
            .rules
            .iter()
            .filter_map(|rule| match rule {
                crate::RuleItem::Rule(crate::Rule::Qualified(rule)) => Some(rule.block),
                _ => None,
            })
            .collect();
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0], blocks[1]);
        assert_ne!(blocks[0], blocks[2]);
        let first = arena.values(blocks[0]);
        assert!(matches!(first[1], ComponentValue::Token(Token::Ident(id)) if arena.str(id) == "color"));
        // The arena can still grow: style rewrites values into a copy.
        let mut copy = arena.clone();
        let range = copy.push_values(first);
        assert_eq!(copy.values(range), first);
        let color = copy.intern("color");
        assert_eq!(copy.str(color), "color");
    }
}

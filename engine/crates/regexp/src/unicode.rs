//! Unicode property lookup, case folding (`Canonicalize`), and identifier
//! classification built on the generated Unicode 17.0.0 tables.

use crate::unicode_tables as t;

/// Unicode version of the generated UCD tables.
pub const UNICODE_VERSION: &str = t::UNICODE_VERSION;

/// A resolved Unicode property expression from `\p{...}` or `\P{...}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PropertySpec {
    GeneralCategory(u16),
    Script(u16),
    ScriptExtensions(u16),
    Binary(u16),
    /// Index `0..=5` for one of the 6 base string properties, or `6` for `RGI_Emoji`.
    StringProp(u8),
}

impl PropertySpec {
    /// Whether this property is a binary property of strings (ECMA-262 Table 67).
    #[inline]
    pub(crate) fn is_string_property(self) -> bool {
        matches!(self, PropertySpec::StringProp(_))
    }
}

/// Resolves `\p{value}` (`name == None`) or `\p{name=value}` (`name == Some(name)`).
/// Returns `None` if the property name or value is not valid in ECMA-262.
pub(crate) fn lookup_property(name: Option<&str>, value: &str) -> Option<PropertySpec> {
    match name {
        Some("General_Category" | "gc") => {
            lookup_alias(&t::GC_ALIASES, value).map(PropertySpec::GeneralCategory)
        }
        Some("Script" | "sc") => lookup_alias(&t::SC_ALIASES, value).map(PropertySpec::Script),
        Some("Script_Extensions" | "scx") => {
            lookup_alias(&t::SC_ALIASES, value).map(PropertySpec::ScriptExtensions)
        }
        Some(_) => None,
        None => {
            if let Some(id) = lookup_alias(&t::GC_ALIASES, value) {
                Some(PropertySpec::GeneralCategory(id))
            } else if let Some(id) = lookup_alias(&t::BIN_ALIASES, value) {
                Some(PropertySpec::Binary(id))
            } else if let Ok(idx) = t::STR_PROP_NAMES.binary_search(&value) {
                Some(PropertySpec::StringProp(t::STR_PROP_IDS[idx]))
            } else {
                None
            }
        }
    }
}

#[inline]
fn lookup_alias(table: &[(&str, u16)], key: &str) -> Option<u16> {
    table
        .binary_search_by_key(&key, |&(k, _)| k)
        .ok()
        .map(|i| table[i].1)
}

/// Unpacks a packed range slice from `PROP_RANGES` into `out` (inclusive `(lo, hi)` pairs).
pub(crate) fn unpack_ranges(span: (u32, u16), out: &mut Vec<(u32, u32)>) {
    let start = span.0 as usize;
    let len = span.1 as usize;
    let slice = &t::PROP_RANGES[start..start + len];
    let mut i = 0;
    while i < slice.len() {
        let w = slice[i];
        if w & (1 << 31) == 0 {
            let lo = w >> 10;
            let hi = lo + (w & 0x3FF);
            out.push((lo, hi));
            i += 1;
        } else {
            let lo = w & 0x7FFF_FFFF;
            let hi = slice[i + 1];
            out.push((lo, hi));
            i += 2;
        }
    }
}

/// Tests whether `cp` is contained in a packed range slice in `PROP_RANGES`.
/// Scans the packed slice linearly or decodes; used for `ID_Start`/`ID_Continue`.
fn in_packed_span(span: (u32, u16), cp: u32) -> bool {
    let start = span.0 as usize;
    let len = span.1 as usize;
    let slice = &t::PROP_RANGES[start..start + len];
    let mut i = 0;
    while i < slice.len() {
        let w = slice[i];
        let (lo, hi) = if w & (1 << 31) == 0 {
            let lo = w >> 10;
            i += 1;
            (lo, lo + (w & 0x3FF))
        } else {
            let lo = w & 0x7FFF_FFFF;
            let hi = slice[i + 1];
            i += 2;
            (lo, hi)
        };
        if cp < lo {
            return false;
        }
        if cp <= hi {
            return true;
        }
    }
    false
}

/// Appends the code-point ranges (and for string properties, multi-code-point strings)
/// of `spec` into `ranges` and `strings`.
pub(crate) fn expand_property(
    spec: PropertySpec,
    ranges: &mut Vec<(u32, u32)>,
    strings: &mut Vec<Vec<u32>>,
) {
    match spec {
        PropertySpec::GeneralCategory(id) => {
            let mut mask = t::GC_CANON_MASKS[id as usize];
            while mask != 0 {
                let leaf = mask.trailing_zeros() as usize;
                mask &= mask - 1;
                unpack_ranges(t::GC_LEAF_SPANS[leaf], ranges);
            }
        }
        PropertySpec::Script(id) => {
            unpack_ranges(t::SC_SPANS[id as usize], ranges);
        }
        PropertySpec::ScriptExtensions(id) => {
            unpack_ranges(t::SCX_SPANS[id as usize], ranges);
        }
        PropertySpec::Binary(id) => {
            unpack_ranges(t::BIN_SPANS[id as usize], ranges);
        }
        PropertySpec::StringProp(id) => {
            if id < 6 {
                expand_base_string_prop(id as usize, ranges, strings);
            } else {
                // RGI_Emoji is the union of all 6 base properties of strings.
                for base in 0..6 {
                    expand_base_string_prop(base, ranges, strings);
                }
            }
        }
    }
}

fn expand_base_string_prop(id: usize, ranges: &mut Vec<(u32, u32)>, strings: &mut Vec<Vec<u32>>) {
    unpack_ranges(t::STR_PROP_SINGLE_SPANS[id], ranges);
    let (seq_start, seq_count) = t::STR_PROP_SEQ_SPANS[id];
    let start = seq_start as usize;
    let count = seq_count as usize;
    for &(cp_off, cp_len) in &t::STR_SEQ_ENTRIES[start..start + count] {
        let s = cp_off as usize;
        let e = s + cp_len as usize;
        strings.push(t::STR_SEQ_CPS[s..e].to_vec());
    }
}

/// ECMA-262 22.2.2.7.2 `Canonicalize` when `Unicode` (`u` or `v`) is true:
/// Unicode Simple Case Folding (`CaseFolding.txt` status `C` and `S`).
#[inline]
pub(crate) fn canonicalize_unicode(cp: u32) -> u32 {
    if cp < 128 {
        if (b'A' as u32..=b'Z' as u32).contains(&cp) {
            cp + 32
        } else {
            cp
        }
    } else {
        match t::CANON_UNICODE.binary_search_by_key(&cp, |&(k, _)| k) {
            Ok(i) => t::CANON_UNICODE[i].1,
            Err(_) => cp,
        }
    }
}

/// ECMA-262 22.2.2.7.2 `Canonicalize` when `Unicode` is false:
/// single-code-unit `toUpperCase`, rejecting non-ASCII -> ASCII folds.
#[inline]
pub(crate) fn canonicalize_non_unicode(cu: u16) -> u16 {
    if cu < 128 {
        if (b'a' as u16..=b'z' as u16).contains(&cu) {
            cu - 32
        } else {
            cu
        }
    } else {
        match t::CANON_NON_UNICODE.binary_search_by_key(&cu, |&(k, _)| k) {
            Ok(i) => t::CANON_NON_UNICODE[i].1,
            Err(_) => cu,
        }
    }
}

/// `RegExpIdentifierStart` code point test (ECMA-262 22.2.1): `$`, `_`, or `ID_Start`.
pub(crate) fn is_ident_start(cp: u32) -> bool {
    if cp < 128 {
        matches!(cp as u8, b'a'..=b'z' | b'A'..=b'Z' | b'$' | b'_')
    } else {
        in_packed_span(t::BIN_SPANS[t::BIN_ID_START], cp)
    }
}

/// `RegExpIdentifierPart` code point test (ECMA-262 22.2.1): `$`, ZWNJ, ZWJ, or `ID_Continue`.
pub(crate) fn is_ident_part(cp: u32) -> bool {
    if cp < 128 {
        matches!(cp as u8, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'$' | b'_')
    } else {
        cp == 0x200C || cp == 0x200D || in_packed_span(t::BIN_SPANS[t::BIN_ID_CONTINUE], cp)
    }
}

/// ECMA-262 `LineTerminator`: `\n`, `\r`, U+2028, U+2029.
#[inline]
pub(crate) fn is_line_terminator(cp: u32) -> bool {
    matches!(cp, 0x000A | 0x000D | 0x2028 | 0x2029)
}

/// ECMA-262 `WordCharacters` (`\w` and `\b` word-char test).
/// When `unicode && ignore_case`, also includes U+017F (ſ) and U+212A (K)
/// because their simple case fold lands in ASCII `s`/`k`.
#[inline]
pub(crate) fn is_word_char(cp: u32, unicode: bool, ignore_case: bool) -> bool {
    if cp < 128 {
        matches!(cp as u8, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_')
    } else {
        unicode && ignore_case && (cp == 0x017F || cp == 0x212A)
    }
}

/// Appends the ranges for `\s` (ECMA-262 `WhiteSpace` ∪ `LineTerminator`).
pub(crate) fn whitespace_ranges() -> Vec<(u32, u32)> {
    let mut ranges = vec![
        (0x0009, 0x000D), // \t \n \v \f \r
        (0x0020, 0x0020), // SPACE
        (0x00A0, 0x00A0), // NBSP
        (0x2028, 0x2029), // LS, PS
        (0xFEFF, 0xFEFF), // ZWNBSP
    ];
    unpack_ranges(t::GC_LEAF_SPANS[t::GC_LEAF_ZS], &mut ranges);
    crate::charset::normalize_ranges(&mut ranges);
    ranges
}

/// Appends all case-folding equivalence partners of code points in `ranges`
/// (which must be sorted and disjoint) into `extra`.
pub(crate) fn collect_case_fold_partners_unicode(ranges: &[(u32, u32)], extra: &mut Vec<(u32, u32)>) {
    if ranges.is_empty() {
        return;
    }
    let total: u64 = ranges.iter().map(|&(lo, hi)| u64::from(hi - lo) + 1).sum();
    if total <= 64 {
        for &(lo, hi) in ranges {
            for cp in lo..=hi {
                if let Ok(idx) = t::EQUIV_UNICODE_MEMBERS.binary_search_by_key(&cp, |&(c, _)| c) {
                    let g = t::EQUIV_UNICODE_MEMBERS[idx].1 as usize;
                    let s = t::EQUIV_UNICODE_OFFSETS[g] as usize;
                    let e = t::EQUIV_UNICODE_OFFSETS[g + 1] as usize;
                    for &member in &t::EQUIV_UNICODE_DATA[s..e] {
                        if member != cp {
                            extra.push((member, member));
                        }
                    }
                }
            }
        }
        return;
    }

    // Two-pointer sweep over EQUIV_UNICODE_MEMBERS and ranges.
    let num_groups = t::EQUIV_UNICODE_OFFSETS.len() - 1;
    let mut touched = vec![0u64; num_groups.div_ceil(64)];
    let mut ri = 0usize;
    for &(cp, gid) in &t::EQUIV_UNICODE_MEMBERS {
        while ri < ranges.len() && ranges[ri].1 < cp {
            ri += 1;
        }
        if ri == ranges.len() {
            break;
        }
        if cp >= ranges[ri].0 {
            let g = gid as usize;
            touched[g / 64] |= 1u64 << (g % 64);
        }
    }
    for (wi, &word) in touched.iter().enumerate() {
        let mut w = word;
        while w != 0 {
            let bit = w.trailing_zeros() as usize;
            w &= w - 1;
            let g = wi * 64 + bit;
            let s = t::EQUIV_UNICODE_OFFSETS[g] as usize;
            let e = t::EQUIV_UNICODE_OFFSETS[g + 1] as usize;
            for &member in &t::EQUIV_UNICODE_DATA[s..e] {
                extra.push((member, member));
            }
        }
    }
}

/// Non-Unicode (`!u && !v`) `i` mode case-fold closure over UTF-16 code units `0..=0xFFFF`.
pub(crate) fn collect_case_fold_partners_non_unicode(
    ranges: &[(u32, u32)],
    extra: &mut Vec<(u32, u32)>,
) {
    if ranges.is_empty() {
        return;
    }
    let total: u64 = ranges.iter().map(|&(lo, hi)| u64::from(hi - lo) + 1).sum();
    if total <= 64 {
        for &(lo, hi) in ranges {
            let hi = hi.min(0xFFFF);
            for cp in lo..=hi {
                let cu = cp as u16;
                if let Ok(idx) = t::EQUIV_NON_UNICODE_MEMBERS.binary_search_by_key(&cu, |&(c, _)| c)
                {
                    let g = t::EQUIV_NON_UNICODE_MEMBERS[idx].1 as usize;
                    let s = t::EQUIV_NON_UNICODE_OFFSETS[g] as usize;
                    let e = t::EQUIV_NON_UNICODE_OFFSETS[g + 1] as usize;
                    for &member in &t::EQUIV_NON_UNICODE_DATA[s..e] {
                        let m = u32::from(member);
                        if m != cp {
                            extra.push((m, m));
                        }
                    }
                }
            }
        }
        return;
    }

    let num_groups = t::EQUIV_NON_UNICODE_OFFSETS.len() - 1;
    let mut touched = vec![0u64; num_groups.div_ceil(64)];
    let mut ri = 0usize;
    for &(cu, gid) in &t::EQUIV_NON_UNICODE_MEMBERS {
        let cp = u32::from(cu);
        while ri < ranges.len() && ranges[ri].1 < cp {
            ri += 1;
        }
        if ri == ranges.len() {
            break;
        }
        if cp >= ranges[ri].0 {
            let g = gid as usize;
            touched[g / 64] |= 1u64 << (g % 64);
        }
    }
    for (wi, &word) in touched.iter().enumerate() {
        let mut w = word;
        while w != 0 {
            let bit = w.trailing_zeros() as usize;
            w &= w - 1;
            let g = wi * 64 + bit;
            let s = t::EQUIV_NON_UNICODE_OFFSETS[g] as usize;
            let e = t::EQUIV_NON_UNICODE_OFFSETS[g + 1] as usize;
            for &member in &t::EQUIV_NON_UNICODE_DATA[s..e] {
                let m = u32::from(member);
                extra.push((m, m));
            }
        }
    }
}

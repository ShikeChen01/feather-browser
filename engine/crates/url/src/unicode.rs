//! Readers for the generated Unicode tables, and Normalization Form C.
//!
//! Only what UTS #46 needs: the IDNA mapping table, canonical composition,
//! and the three properties the validity criteria look at.

use crate::tables::{
    CCC, COMPOSE, DECOMP, DECOMP_POOL, IDNA, IDNA_ALTERNATING, IDNA_IGNORED, IDNA_MAPPED,
    IDNA_POOL, IDNA_SEQUENTIAL, IDNA_VALID, PROPS,
};

/// What the IDNA mapping table says about one code point. Deviation code
/// points are reported as `Valid` (nontransitional processing).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Idna {
    Valid,
    Ignored,
    Disallowed,
    /// Replace by this string.
    Mapped(&'static str),
    /// Replace by this one code point.
    MappedChar(char),
}

pub(crate) fn idna_status(c: char) -> Idna {
    let cp = c as u32;
    let index = IDNA.partition_point(|&(start, _)| start & 0x1F_FFFF <= cp);
    // The table starts at 0, so `index` is at least 1.
    let Some(&(head, data)) = IDNA.get(index.wrapping_sub(1)) else {
        return Idna::Disallowed;
    };
    let start = head & 0x1F_FFFF;
    match head >> 24 {
        IDNA_VALID => Idna::Valid,
        IDNA_IGNORED => Idna::Ignored,
        IDNA_MAPPED => {
            let at = (data & 0xFFFF) as usize;
            let len = (data >> 16) as usize;
            match IDNA_POOL.get(at..at + len) {
                Some(mapping) => Idna::Mapped(mapping),
                None => Idna::Disallowed,
            }
        }
        IDNA_SEQUENTIAL => match char::from_u32(data + (cp - start)) {
            Some(target) => Idna::MappedChar(target),
            None => Idna::Disallowed,
        },
        IDNA_ALTERNATING => {
            if (cp - start).is_multiple_of(2) {
                match char::from_u32(cp + 1) {
                    Some(target) => Idna::MappedChar(target),
                    None => Idna::Disallowed,
                }
            } else {
                Idna::Valid
            }
        }
        _ => Idna::Disallowed,
    }
}

/// Looks `cp` up in a table of `start << 8 | value` runs.
fn run_value(table: &[u32], cp: u32) -> u8 {
    let index = table.partition_point(|&run| run >> 8 <= cp);
    match table.get(index.wrapping_sub(1)) {
        Some(&run) => run as u8,
        None => 0,
    }
}

/// Canonical_Combining_Class.
pub(crate) fn combining_class(c: char) -> u8 {
    let cp = c as u32;
    if cp < 0x300 {
        return 0;
    }
    run_value(&CCC, cp)
}

/// Canonical_Combining_Class=Virama.
pub(crate) const VIRAMA: u8 = 9;

/// Bidi_Class, reduced to what RFC 5893 distinguishes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Bidi {
    L,
    R,
    AL,
    AN,
    EN,
    ES,
    CS,
    ET,
    ON,
    BN,
    Nsm,
    Other,
}

/// Joining_Type, reduced to what RFC 5892 appendix A.1 distinguishes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Joining {
    None,
    Left,
    Dual,
    Right,
    Transparent,
}

/// The properties of one code point. Exact only for code points the IDNA
/// table calls valid, which is all the validity criteria need.
#[derive(Clone, Copy)]
pub(crate) struct Props(u8);

impl Props {
    pub(crate) fn of(c: char) -> Props {
        Props(run_value(&PROPS, c as u32))
    }

    pub(crate) fn bidi(self) -> Bidi {
        match self.0 & 0xF {
            0 => Bidi::L,
            1 => Bidi::R,
            2 => Bidi::AL,
            3 => Bidi::AN,
            4 => Bidi::EN,
            5 => Bidi::ES,
            6 => Bidi::CS,
            7 => Bidi::ET,
            8 => Bidi::ON,
            9 => Bidi::BN,
            10 => Bidi::Nsm,
            _ => Bidi::Other,
        }
    }

    pub(crate) fn joining(self) -> Joining {
        match (self.0 >> 4) & 7 {
            1 => Joining::Left,
            2 => Joining::Dual,
            3 => Joining::Right,
            4 => Joining::Transparent,
            _ => Joining::None,
        }
    }

    /// General_Category=Mark.
    pub(crate) fn is_mark(self) -> bool {
        self.0 & 0x80 != 0
    }
}

// Hangul syllables decompose and compose by arithmetic (Unicode 3.12).
const S_BASE: u32 = 0xAC00;
const L_BASE: u32 = 0x1100;
const V_BASE: u32 = 0x1161;
const T_BASE: u32 = 0x11A7;
const L_COUNT: u32 = 19;
const V_COUNT: u32 = 21;
const T_COUNT: u32 = 28;
const N_COUNT: u32 = V_COUNT * T_COUNT;
const S_COUNT: u32 = L_COUNT * N_COUNT;

fn push_with_class(out: &mut Vec<(char, u8)>, c: char) {
    out.push((c, combining_class(c)));
}

/// Appends the full canonical decomposition of `c`.
fn decompose(c: char, out: &mut Vec<(char, u8)>) {
    let cp = c as u32;
    if cp < 0xC0 {
        out.push((c, 0));
        return;
    }
    if (S_BASE..S_BASE + S_COUNT).contains(&cp) {
        let s = cp - S_BASE;
        let parts = [
            L_BASE + s / N_COUNT,
            V_BASE + (s % N_COUNT) / T_COUNT,
            T_BASE + s % T_COUNT,
        ];
        let count = if s.is_multiple_of(T_COUNT) { 2 } else { 3 };
        for &part in &parts[..count] {
            // Always a valid scalar value; the fallback is never taken.
            out.push((char::from_u32(part).unwrap_or(c), 0));
        }
        return;
    }
    if let Ok(index) = DECOMP.binary_search_by_key(&cp, |&(key, _)| key) {
        let data = DECOMP[index].1;
        let at = (data & 0xFFFF) as usize;
        let len = (data >> 16) as usize;
        if let Some(mapping) = DECOMP_POOL.get(at..at + len) {
            for part in mapping.chars() {
                push_with_class(out, part);
            }
            return;
        }
    }
    push_with_class(out, c);
}

/// The primary composite of `first` followed by `second`, if there is one.
fn compose(first: char, second: char) -> Option<char> {
    let (a, b) = (first as u32, second as u32);
    if (L_BASE..L_BASE + L_COUNT).contains(&a) && (V_BASE..V_BASE + V_COUNT).contains(&b) {
        return char::from_u32(S_BASE + ((a - L_BASE) * V_COUNT + (b - V_BASE)) * T_COUNT);
    }
    if (S_BASE..S_BASE + S_COUNT).contains(&a)
        && (a - S_BASE).is_multiple_of(T_COUNT)
        && (T_BASE + 1..T_BASE + T_COUNT).contains(&b)
    {
        return char::from_u32(a + (b - T_BASE));
    }
    let key = u64::from(a) << 42 | u64::from(b) << 21;
    let index = COMPOSE.partition_point(|&entry| entry < key);
    let entry = *COMPOSE.get(index)?;
    if entry >> 21 == key >> 21 {
        char::from_u32((entry & 0x1F_FFFF) as u32)
    } else {
        None
    }
}

/// Whether every code point is below U+0300. Such a string is already in
/// NFC: nothing below U+0300 decomposes into something that recomposes
/// differently, reorders, or combines with what precedes it.
fn is_trivially_nfc(input: &str) -> bool {
    // U+0300 is the first code point whose UTF-8 lead byte is 0xCC.
    input.bytes().all(|byte| byte < 0xCC)
}

/// Normalization Form C of `input`.
pub(crate) fn nfc(input: &str) -> String {
    if is_trivially_nfc(input) {
        return input.to_owned();
    }
    // Decompose.
    let mut chars: Vec<(char, u8)> = Vec::with_capacity(input.len());
    for c in input.chars() {
        decompose(c, &mut chars);
    }
    // Canonical ordering: sort each run of non-starters by class, stably.
    let mut i = 0;
    while i < chars.len() {
        if chars[i].1 == 0 {
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && chars[i].1 != 0 {
            i += 1;
        }
        chars[start..i].sort_by_key(|&(_, class)| class);
    }
    // Compose. `starter` is where the last starter sits in `out`; `last` is
    // the class of the last code point kept after it.
    let mut out: Vec<char> = Vec::with_capacity(chars.len());
    let mut starter: Option<usize> = None;
    let mut last: u8 = 0;
    for (c, class) in chars {
        if let Some(at) = starter {
            let adjacent = out.len() == at + 1;
            let blocked = !adjacent && (last == 0 || last >= class);
            if !blocked && let Some(composite) = compose(out[at], c) {
                out[at] = composite;
                continue;
            }
        }
        if class == 0 {
            starter = Some(out.len());
        }
        last = class;
        out.push(c);
    }
    out.into_iter().collect()
}

/// Whether `input` is in Normalization Form C.
pub(crate) fn is_nfc(input: &str) -> bool {
    is_trivially_nfc(input) || nfc(input) == input
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `c` is replaced by, however the table stores it.
    fn mapping(c: char) -> Option<String> {
        match idna_status(c) {
            Idna::Mapped(text) => Some(text.to_owned()),
            Idna::MappedChar(target) => Some(target.to_string()),
            _ => None,
        }
    }

    #[test]
    fn idna_statuses() {
        assert_eq!(idna_status('a'), Idna::Valid);
        assert_eq!(idna_status('A'), Idna::MappedChar('a'));
        assert_eq!(idna_status('Z'), Idna::MappedChar('z'));
        assert_eq!(idna_status('\u{DF}'), Idna::Valid); // deviation
        assert_eq!(idna_status('\u{200C}'), Idna::Valid); // deviation
        assert_eq!(idna_status('\u{AD}'), Idna::Ignored);
        assert_eq!(idna_status('\u{80}'), Idna::Disallowed);
        assert_eq!(idna_status('\u{100}'), Idna::MappedChar('\u{101}'));
        assert_eq!(idna_status('\u{101}'), Idna::Valid);
        assert_eq!(mapping('\u{1E9E}').as_deref(), Some("\u{DF}"));
        assert_eq!(mapping('\u{3002}').as_deref(), Some("."));
        assert_eq!(mapping('\u{BD}').as_deref(), Some("1\u{2044}2"));
        assert_eq!(mapping('\u{1D400}').as_deref(), Some("a"));
        assert_eq!(mapping('\u{1D419}').as_deref(), Some("z"));
        assert_eq!(
            mapping('\u{FDFA}').as_deref(),
            Some(
                "\u{635}\u{644}\u{649} \u{627}\u{644}\u{644}\u{647} \
                 \u{639}\u{644}\u{64A}\u{647} \u{648}\u{633}\u{644}\u{645}"
            )
        );
        assert_eq!(idna_status('\u{10FFFF}'), Idna::Disallowed);
        assert_eq!(idna_status('\u{FFFD}'), Idna::Disallowed);
        assert_eq!(idna_status('\u{2488}'), Idna::Disallowed);
    }

    #[test]
    fn properties() {
        assert_eq!(Props::of('a').bidi(), Bidi::L);
        assert_eq!(Props::of('1').bidi(), Bidi::EN);
        assert_eq!(Props::of('-').bidi(), Bidi::ES);
        assert_eq!(Props::of('\u{5D0}').bidi(), Bidi::R);
        assert_eq!(Props::of('\u{627}').bidi(), Bidi::AL);
        assert_eq!(Props::of('\u{660}').bidi(), Bidi::AN);
        assert_eq!(Props::of('\u{300}').bidi(), Bidi::Nsm);
        assert!(Props::of('\u{300}').is_mark());
        assert!(!Props::of('a').is_mark());
        assert_eq!(Props::of('\u{300}').joining(), Joining::Transparent);
        assert_eq!(Props::of('\u{627}').joining(), Joining::Right);
        assert_eq!(Props::of('\u{628}').joining(), Joining::Dual);
        assert_eq!(Props::of('a').joining(), Joining::None);
        assert_eq!(combining_class('\u{94D}'), VIRAMA);
        assert_eq!(combining_class('\u{300}'), 230);
        assert_eq!(combining_class('a'), 0);
    }

    #[test]
    fn nfc_basics() {
        assert_eq!(nfc("abc"), "abc");
        assert_eq!(nfc("a\u{300}"), "\u{E0}");
        assert_eq!(nfc("=\u{338}"), "\u{2260}");
        assert_eq!(nfc("\u{1100}\u{1161}\u{11A8}"), "\u{AC01}");
        assert_eq!(nfc("\u{AC00}\u{11A8}"), "\u{AC01}");
        assert_eq!(nfc("\u{212B}"), "\u{C5}");
        // Reordering: dot below (220) sorts before acute (230).
        assert_eq!(nfc("a\u{301}\u{323}"), "\u{1EA1}\u{301}");
        // A composition exclusion stays decomposed.
        assert_eq!(nfc("\u{958}"), "\u{915}\u{93C}");
        // A mark of a lower class in between does not block: c + cedilla.
        assert_eq!(nfc("c\u{5B0}\u{327}"), "\u{E7}\u{5B0}");
        // A mark of the same class does: the acute cannot reach the a.
        assert_eq!(nfc("a\u{305}\u{301}"), "a\u{305}\u{301}");
        assert_eq!(nfc("a\u{315}\u{300}"), "\u{E0}\u{315}");
        assert!(is_nfc("\u{E0}") && !is_nfc("a\u{300}"));
    }

    /// Runs the UCD's NormalizationTest.txt when FEATHER_NORMALIZATION_TEST
    /// points at it. The file is 2.7 MB and not part of the conformance
    /// folder, so without the variable this test checks nothing.
    #[test]
    fn nfc_normalization_test_file() {
        let Ok(path) = std::env::var("FEATHER_NORMALIZATION_TEST") else {
            return;
        };
        let text = std::fs::read_to_string(&path).expect("NormalizationTest.txt");
        let parse = |field: &str| -> String {
            field
                .split_whitespace()
                .map(|hex| char::from_u32(u32::from_str_radix(hex, 16).unwrap()).unwrap())
                .collect()
        };
        let mut lines = 0;
        let mut listed = std::collections::HashSet::new();
        let mut part1 = false;
        for line in text.lines() {
            let line = line.split('#').next().unwrap().trim();
            if line.starts_with("@Part") {
                part1 = line.starts_with("@Part1");
                continue;
            }
            if line.is_empty() {
                continue;
            }
            let c: Vec<String> = line.split(';').take(5).map(parse).collect();
            assert_eq!(c.len(), 5, "{line}");
            // c2 == toNFC(c1) == toNFC(c2) == toNFC(c3); c4 == toNFC(c4) == toNFC(c5)
            for source in &c[..3] {
                assert_eq!(nfc(source), c[1], "{line}");
            }
            for source in &c[3..] {
                assert_eq!(nfc(source), c[3], "{line}");
            }
            if part1 {
                listed.extend(c[0].chars());
            }
            lines += 1;
        }
        // Every code point not listed in Part 1 is unchanged by NFC.
        for cp in 0..=0x10FFFF {
            if let Some(c) = char::from_u32(cp)
                && !listed.contains(&c)
            {
                let s = c.to_string();
                assert_eq!(nfc(&s), s, "U+{cp:04X}");
            }
        }
        eprintln!("NormalizationTest.txt: {lines} lines pass");
    }
}

//! Unicode Bidirectional Algorithm (UAX #9) for CSS inline formatting
//! contexts (CSS 2.1 section 9.10, CSS Writing Modes 3 section 2).
//!
//! Resolves embedding levels over a bidi paragraph (rules P2–P3, X1–X10,
//! W1–W7, N0–N2, I1–I2), resets trailing whitespace at line ends (L1),
//! reorders visual runs (L2), and mirrors paired punctuation at odd
//! levels (L4).

/// Maximum explicit embedding depth defined by UAX #9 (BD2).
const MAX_DEPTH: u8 = 125;

/// Maximum paired-bracket stack depth defined by UAX #9 (BD16).
const MAX_BRACKET_DEPTH: usize = 63;

/// UAX #9 bidirectional character types.
#[allow(clippy::upper_case_acronyms)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(crate) enum BidiClass {
    L,
    R,
    AL,
    EN,
    ES,
    ET,
    AN,
    CS,
    NSM,
    BN,
    B,
    S,
    WS,
    ON,
    LRE,
    RLE,
    LRO,
    RLO,
    PDF,
    LRI,
    RLI,
    FSI,
    PDI,
}

impl BidiClass {
    #[inline]
    pub(crate) fn is_isolate_initiator(self) -> bool {
        matches!(self, Self::LRI | Self::RLI | Self::FSI)
    }

    #[inline]
    pub(crate) fn is_removed_by_x9(self) -> bool {
        matches!(
            self,
            Self::LRE | Self::RLE | Self::LRO | Self::RLO | Self::PDF | Self::BN
        )
    }

    #[inline]
    pub(crate) fn is_neutral_or_isolate(self) -> bool {
        matches!(
            self,
            Self::B | Self::S | Self::WS | Self::ON | Self::FSI | Self::LRI | Self::RLI | Self::PDI
        )
    }

    #[inline]
    pub(crate) fn is_strong_rtl(self) -> bool {
        matches!(self, Self::R | Self::AL)
    }
}

/// True for invisible bidi explicit formatting characters and directional
/// marks that take zero advance width, do not draw a glyph, and are
/// transparent to white-space collapsing.
#[inline]
pub(crate) fn is_control(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
    )
}

/// True if `ch` is a character that can trigger bidirectional reordering
/// inside an otherwise left-to-right inline formatting context.
#[inline]
pub(crate) fn triggers_bidi(ch: char) -> bool {
    let code = ch as u32;
    if code < 0x0590 {
        return false;
    }
    matches!(
        bidi_class(ch),
        BidiClass::R
            | BidiClass::AL
            | BidiClass::AN
            | BidiClass::LRE
            | BidiClass::RLE
            | BidiClass::LRO
            | BidiClass::RLO
            | BidiClass::PDF
            | BidiClass::LRI
            | BidiClass::RLI
            | BidiClass::FSI
            | BidiClass::PDI
    )
}

/// True for strong RTL-script characters (Hebrew, Arabic, Syriac, Thaana,
/// etc.) that DirectWrite itself lays out right-to-left when passed in
/// logical order (excluding invisible directional marks).
#[inline]
pub(crate) fn is_rtl_script_char(ch: char) -> bool {
    !is_control(ch) && bidi_class(ch).is_strong_rtl()
}

/// UAX #9 bidirectional character class for `ch`.
pub(crate) fn bidi_class(ch: char) -> BidiClass {
    use BidiClass::*;
    let c = ch as u32;
    if c < 0x80 {
        return match c as u8 {
            b'A'..=b'Z' | b'a'..=b'z' => L,
            b'0'..=b'9' => EN,
            b'+' | b'-' => ES,
            b'#' | b'$' | b'%' => ET,
            b',' | b'.' | b'/' | b':' => CS,
            0x09 | 0x0B | 0x1F => S,
            0x0A | 0x0D | 0x1C..=0x1E => B,
            0x0C | b' ' => WS,
            0x00..=0x08 | 0x0E..=0x1B | 0x7F => BN,
            _ => ON,
        };
    }
    match c {
        0x0085 => B,
        0x0080..=0x009F => BN,
        0x00A0 => CS,
        0x00A2..=0x00A5 | 0x00B0..=0x00B1 => ET,
        0x00AA | 0x00B5 | 0x00BA => L,
        0x00B2..=0x00B3 | 0x00B9 => EN,
        0x00AD => BN,
        0x00A1..=0x00BF | 0x00D7 | 0x00F7 => ON,
        0x00C0..=0x02FF => L,
        0x0300..=0x036F => NSM,
        0x0370..=0x058F => {
            if matches!(c, 0x0374..=0x0375 | 0x037E | 0x0384..=0x0385 | 0x0387 | 0x03F6) {
                ON
            } else if matches!(c, 0x0483..=0x0489) {
                NSM
            } else if c == 0x058F {
                ET
            } else if ch.is_alphabetic() {
                L
            } else {
                ON
            }
        }
        // Hebrew
        0x0591..=0x05BD | 0x05BF | 0x05C1..=0x05C2 | 0x05C4..=0x05C5 | 0x05C7 => NSM,
        0x05BE | 0x05C0 | 0x05C3 | 0x05C6 | 0x05D0..=0x05FF => R,
        // Arabic
        0x0600..=0x0605 | 0x06DD => AN,
        0x0606..=0x0607 | 0x060E..=0x060F | 0x06E9 => ON,
        0x0609..=0x060A | 0x066A => ET,
        0x060C => CS,
        0x0610..=0x061A
        | 0x064B..=0x065F
        | 0x0670
        | 0x06D6..=0x06DC
        | 0x06DF..=0x06E4
        | 0x06E7..=0x06E8
        | 0x06EA..=0x06ED => NSM,
        0x0660..=0x0669 | 0x066B..=0x066C => AN,
        0x06F0..=0x06F9 => EN,
        0x0608 | 0x060B | 0x060D | 0x061B..=0x064A | 0x066D..=0x066F | 0x0671..=0x06D5
        | 0x06DE | 0x06E5..=0x06E6 | 0x06EE..=0x06EF | 0x06FA..=0x06FF => AL,
        // Syriac
        0x0711 | 0x0730..=0x074A => NSM,
        0x0700..=0x074F => AL,
        // Arabic Supplement
        0x0750..=0x077F => AL,
        // Thaana
        0x07A6..=0x07B0 => NSM,
        0x0780..=0x07BF => AL,
        // NKo, Samaritan, Mandaic
        0x07EB..=0x07F3 | 0x07FD | 0x0816..=0x0819 | 0x081B..=0x0823 | 0x0825..=0x0827
        | 0x0829..=0x082D | 0x0859..=0x085B => NSM,
        0x07F6..=0x07F9 => ON,
        0x07C0..=0x085F => R,
        // Syriac Supplement & Arabic Extended
        0x0860..=0x08FF => {
            if matches!(c, 0x0898..=0x089F | 0x08CA..=0x08E1 | 0x08E3..=0x08FF) {
                NSM
            } else if matches!(c, 0x0890..=0x0891 | 0x08E2) {
                AN
            } else {
                AL
            }
        }
        // Combining marks
        0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F => NSM,
        // General punctuation & bidi controls
        0x1680 | 0x2000..=0x200A | 0x2028 | 0x205F | 0x3000 => WS,
        0x200B..=0x200D | 0x2060..=0x2064 | 0xFEFF => BN,
        0x200E => L,
        0x200F => R,
        0x2029 => B,
        0x202A => LRE,
        0x202B => RLE,
        0x202C => PDF,
        0x202D => LRO,
        0x202E => RLO,
        0x202F => CS,
        0x2066 => LRI,
        0x2067 => RLI,
        0x2068 => FSI,
        0x2069 => PDI,
        0x2030..=0x2034 | 0x20A0..=0x20CF => ET,
        0x2044 => CS,
        0x2070 | 0x2074..=0x2079 | 0x2080..=0x2089 => EN,
        0x207A..=0x207B | 0x208A..=0x208B | 0x2212 => ES,
        0x2213 => ET,
        0x2010..=0x20CF | 0x2190..=0x2BFF => ON,
        // Hebrew & Arabic Presentation Forms
        0xFB1E => NSM,
        0xFB29 => ES,
        0xFB1D..=0xFB4F => R,
        0xFD3E..=0xFD3F => ON,
        0xFB50..=0xFDFF | 0xFE70..=0xFEFC => AL,
        // Fullwidth ASCII forms
        0xFF03..=0xFF05 => ET,
        0xFF0B | 0xFF0D => ES,
        0xFF0C | 0xFF0E..=0xFF0F | 0xFF1A => CS,
        0xFF10..=0xFF19 => EN,
        0xFF21..=0xFF3A | 0xFF41..=0xFF5A => L,
        // Right-to-left ancient / supplementary scripts
        0x10800..=0x10FFF | 0x1E800..=0x1EFFF => R,
        // Regional Indicator Symbols (flag emoji pairs)
        0x1F1E6..=0x1F1FF => L,
        _ => {
            if ch.is_alphabetic() {
                L
            } else {
                ON
            }
        }
    }
}

/// Returns the mirrored counterpart of `ch` for UAX #9 rule L4 (at odd
/// embedding levels), or `ch` unchanged when it is not mirrored.
pub(crate) fn mirrored(ch: char) -> char {
    match ch {
        '(' => ')',
        ')' => '(',
        '<' => '>',
        '>' => '<',
        '[' => ']',
        ']' => '[',
        '{' => '}',
        '}' => '{',
        '\u{00AB}' => '\u{00BB}', // « »
        '\u{00BB}' => '\u{00AB}',
        '\u{2039}' => '\u{203A}', // ‹ ›
        '\u{203A}' => '\u{2039}',
        '\u{2045}' => '\u{2046}', // ⁅ ⁆
        '\u{2046}' => '\u{2045}',
        '\u{207D}' => '\u{207E}', // ⁽ ⁾
        '\u{207E}' => '\u{207D}',
        '\u{208D}' => '\u{208E}', // ₍ ₎
        '\u{208E}' => '\u{208D}',
        '\u{2208}' => '\u{220B}', // ∈ ∋
        '\u{220B}' => '\u{2208}',
        '\u{2209}' => '\u{220C}', // ∉ ∌
        '\u{220C}' => '\u{2209}',
        '\u{2264}' => '\u{2265}', // ≤ ≥
        '\u{2265}' => '\u{2264}',
        '\u{226A}' => '\u{226B}', // ≪ ≫
        '\u{226B}' => '\u{226A}',
        '\u{227A}' => '\u{227B}', // ≺ ≻
        '\u{227B}' => '\u{227A}',
        '\u{2282}' => '\u{2283}', // ⊂ ⊃
        '\u{2283}' => '\u{2282}',
        '\u{2286}' => '\u{2287}', // ⊆ ⊇
        '\u{2287}' => '\u{2286}',
        '\u{2308}' => '\u{2309}', // ⌈ ⌉
        '\u{2309}' => '\u{2308}',
        '\u{230A}' => '\u{230B}', // ⌊ ⌋
        '\u{230B}' => '\u{230A}',
        '\u{2329}' => '\u{232A}', // 〈 〉
        '\u{232A}' => '\u{2329}',
        '\u{2768}' => '\u{2769}', // ❨ ❩
        '\u{2769}' => '\u{2768}',
        '\u{276A}' => '\u{276B}', // ❪ ❫
        '\u{276B}' => '\u{276A}',
        '\u{276C}' => '\u{276D}', // ❬ ❭
        '\u{276D}' => '\u{276C}',
        '\u{276E}' => '\u{276F}', // ❮ ❯
        '\u{276F}' => '\u{276E}',
        '\u{2770}' => '\u{2771}', // ❰ ❱
        '\u{2771}' => '\u{2770}',
        '\u{2772}' => '\u{2773}', // ❲ ❳
        '\u{2773}' => '\u{2772}',
        '\u{2774}' => '\u{2775}', // ❴ ❵
        '\u{2775}' => '\u{2774}',
        '\u{27E6}' => '\u{27E7}', // ⟦ ⟧
        '\u{27E7}' => '\u{27E6}',
        '\u{27E8}' => '\u{27E9}', // ⟨ ⟩
        '\u{27E9}' => '\u{27E8}',
        '\u{27EA}' => '\u{27EB}', // ⟪ ⟫
        '\u{27EB}' => '\u{27EA}',
        '\u{2983}' => '\u{2984}', // ⦃ ⦄
        '\u{2984}' => '\u{2983}',
        '\u{2985}' => '\u{2986}', // ⦅ ⦆
        '\u{2986}' => '\u{2985}',
        '\u{3008}' => '\u{3009}', // 〈 〉
        '\u{3009}' => '\u{3008}',
        '\u{300A}' => '\u{300B}', // 《 》
        '\u{300B}' => '\u{300A}',
        '\u{300C}' => '\u{300D}', // 「 」
        '\u{300D}' => '\u{300C}',
        '\u{300E}' => '\u{300F}', // 『 』
        '\u{300F}' => '\u{300E}',
        '\u{3010}' => '\u{3011}', // 【 】
        '\u{3011}' => '\u{3010}',
        '\u{3014}' => '\u{3015}', // 〔 〕
        '\u{3015}' => '\u{3014}',
        '\u{FF08}' => '\u{FF09}', // （ ）
        '\u{FF09}' => '\u{FF08}',
        '\u{FF1C}' => '\u{FF1E}', // ＜ ＞
        '\u{FF1E}' => '\u{FF1C}',
        '\u{FF3B}' => '\u{FF3D}', // ［ ］
        '\u{FF3D}' => '\u{FF3B}',
        '\u{FF5B}' => '\u{FF5D}', // ｛ ｝
        '\u{FF5D}' => '\u{FF5B}',
        _ => ch,
    }
}

/// Paired bracket classification for UAX #9 rule N0 (`BidiBrackets.txt`).
fn bracket_info(ch: char) -> Option<(bool, char)> {
    match ch {
        '(' => Some((true, ')')),
        ')' => Some((false, '(')),
        '[' => Some((true, ']')),
        ']' => Some((false, '[')),
        '{' => Some((true, '}')),
        '}' => Some((false, '{')),
        '\u{2045}' => Some((true, '\u{2046}')),
        '\u{2046}' => Some((false, '\u{2045}')),
        '\u{207D}' => Some((true, '\u{207E}')),
        '\u{207E}' => Some((false, '\u{207D}')),
        '\u{208D}' => Some((true, '\u{208E}')),
        '\u{208E}' => Some((false, '\u{208D}')),
        '\u{2308}' => Some((true, '\u{2309}')),
        '\u{2309}' => Some((false, '\u{2308}')),
        '\u{230A}' => Some((true, '\u{230B}')),
        '\u{230B}' => Some((false, '\u{230A}')),
        '\u{2329}' => Some((true, '\u{232A}')),
        '\u{232A}' => Some((false, '\u{2329}')),
        '\u{27E6}' => Some((true, '\u{27E7}')),
        '\u{27E7}' => Some((false, '\u{27E6}')),
        '\u{27E8}' => Some((true, '\u{27E9}')),
        '\u{27E9}' => Some((false, '\u{27E8}')),
        '\u{27EA}' => Some((true, '\u{27EB}')),
        '\u{27EB}' => Some((false, '\u{27EA}')),
        '\u{3008}' => Some((true, '\u{3009}')),
        '\u{3009}' => Some((false, '\u{3008}')),
        '\u{300A}' => Some((true, '\u{300B}')),
        '\u{300B}' => Some((false, '\u{300A}')),
        '\u{300C}' => Some((true, '\u{300D}')),
        '\u{300D}' => Some((false, '\u{300C}')),
        '\u{300E}' => Some((true, '\u{300F}')),
        '\u{300F}' => Some((false, '\u{300E}')),
        '\u{3010}' => Some((true, '\u{3011}')),
        '\u{3011}' => Some((false, '\u{3010}')),
        '\u{FF08}' => Some((true, '\u{FF09}')),
        '\u{FF09}' => Some((false, '\u{FF08}')),
        '\u{FF3B}' => Some((true, '\u{FF3D}')),
        '\u{FF3D}' => Some((false, '\u{FF3B}')),
        '\u{FF5B}' => Some((true, '\u{FF5D}')),
        '\u{FF5D}' => Some((false, '\u{FF5B}')),
        _ => None,
    }
}

/// One token fed into UAX #9 paragraph resolution.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BidiInput {
    pub class: BidiClass,
    /// Original character (used by rule N0 for paired brackets; `'\0'` for
    /// synthetic CSS embedding/override/isolate controls and atomic boxes).
    pub ch: char,
}

/// Resolved level of one token in a bidi paragraph.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Resolved {
    pub level: u8,
    pub para_level: u8,
    pub orig_class: u8,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Override {
    Neutral,
    L,
    R,
}

#[derive(Clone, Copy)]
struct Status {
    level: u8,
    override_status: Override,
    isolate_status: bool,
}

#[inline]
fn next_odd(level: u8) -> u8 {
    (level + 1) | 1
}

#[inline]
fn next_even(level: u8) -> u8 {
    (level + 2) & !1
}

#[inline]
fn level_dir(level: u8) -> BidiClass {
    if level & 1 == 1 {
        BidiClass::R
    } else {
        BidiClass::L
    }
}

/// UAX #9 rules P2–P3 over `slice`, skipping nested isolate pairs.
fn first_strong_level(slice: &[BidiInput]) -> u8 {
    let mut isolate_depth = 0u32;
    for item in slice {
        match item.class {
            BidiClass::LRI | BidiClass::RLI | BidiClass::FSI => isolate_depth += 1,
            BidiClass::PDI => {
                if isolate_depth == 0 {
                    break;
                }
                isolate_depth -= 1;
            }
            BidiClass::L if isolate_depth == 0 => return 0,
            BidiClass::R | BidiClass::AL if isolate_depth == 0 => return 1,
            _ => {}
        }
    }
    0
}

/// Resolves UAX #9 embedding levels for a single bidi paragraph.
///
/// `base_level`: `Some(0)` for LTR, `Some(1)` for RTL, or `None` for
/// `unicode-bidi: plaintext` (rules P2–P3).
pub(crate) fn resolve_paragraph(
    input: &[BidiInput],
    base_level: Option<u8>,
    out: &mut Vec<Resolved>,
) {
    let len = input.len();
    out.clear();
    if len == 0 {
        return;
    }
    let para_level = base_level.unwrap_or_else(|| first_strong_level(input));

    let mut types: Vec<BidiClass> = input.iter().map(|i| i.class).collect();
    let mut levels: Vec<u8> = vec![para_level; len];

    // X1–X8: explicit levels and directions.
    let base_status = Status {
        level: para_level,
        override_status: Override::Neutral,
        isolate_status: false,
    };
    let mut stack: Vec<Status> = Vec::with_capacity(16);
    stack.push(base_status);
    let mut overflow_isolate = 0u32;
    let mut overflow_embedding = 0u32;
    let mut valid_isolate = 0u32;

    for i in 0..len {
        let orig = input[i].class;
        let top = stack.last().copied().unwrap_or(base_status);
        match orig {
            BidiClass::RLE | BidiClass::LRE | BidiClass::RLO | BidiClass::LRO => {
                let rtl = matches!(orig, BidiClass::RLE | BidiClass::RLO);
                let ov = match orig {
                    BidiClass::RLO => Override::R,
                    BidiClass::LRO => Override::L,
                    _ => Override::Neutral,
                };
                let next = if rtl {
                    next_odd(top.level)
                } else {
                    next_even(top.level)
                };
                levels[i] = top.level;
                if next <= MAX_DEPTH && overflow_isolate == 0 && overflow_embedding == 0 {
                    stack.push(Status {
                        level: next,
                        override_status: ov,
                        isolate_status: false,
                    });
                } else if overflow_isolate == 0 {
                    overflow_embedding += 1;
                }
            }
            BidiClass::RLI | BidiClass::LRI | BidiClass::FSI => {
                levels[i] = top.level;
                match top.override_status {
                    Override::L => types[i] = BidiClass::L,
                    Override::R => types[i] = BidiClass::R,
                    Override::Neutral => {}
                }
                let rtl = match orig {
                    BidiClass::RLI => true,
                    BidiClass::LRI => false,
                    _ => first_strong_level(&input[i + 1..]) == 1,
                };
                let next = if rtl {
                    next_odd(top.level)
                } else {
                    next_even(top.level)
                };
                if next <= MAX_DEPTH && overflow_isolate == 0 && overflow_embedding == 0 {
                    valid_isolate += 1;
                    stack.push(Status {
                        level: next,
                        override_status: Override::Neutral,
                        isolate_status: true,
                    });
                } else {
                    overflow_isolate += 1;
                }
            }
            BidiClass::PDI => {
                if overflow_isolate > 0 {
                    overflow_isolate -= 1;
                } else if valid_isolate > 0 {
                    overflow_embedding = 0;
                    while stack.len() > 1 && stack.last().is_some_and(|s| !s.isolate_status) {
                        stack.pop();
                    }
                    if stack.len() > 1 {
                        stack.pop();
                    }
                    valid_isolate -= 1;
                }
                let cur = stack.last().copied().unwrap_or(base_status);
                levels[i] = cur.level;
                match cur.override_status {
                    Override::L => types[i] = BidiClass::L,
                    Override::R => types[i] = BidiClass::R,
                    Override::Neutral => {}
                }
            }
            BidiClass::PDF => {
                levels[i] = top.level;
                if overflow_isolate == 0 {
                    if overflow_embedding > 0 {
                        overflow_embedding -= 1;
                    } else if !top.isolate_status && stack.len() > 1 {
                        stack.pop();
                    }
                }
            }
            BidiClass::B => {
                levels[i] = para_level;
            }
            BidiClass::BN => {
                levels[i] = top.level;
            }
            _ => {
                levels[i] = top.level;
                match top.override_status {
                    Override::L => types[i] = BidiClass::L,
                    Override::R => types[i] = BidiClass::R,
                    Override::Neutral => {}
                }
            }
        }
    }

    // X9–X10: build level runs (ignoring characters removed by X9) and
    // connect isolate initiators to their matching PDIs into isolating
    // run sequences.
    #[derive(Clone, Copy)]
    struct LevelRun {
        start: usize,
        end: usize,
        level: u8,
        prev_level: u8,
        next_level: u8,
    }

    let mut runs: Vec<LevelRun> = Vec::new();
    let mut i = 0;
    while i < len {
        if input[i].class.is_removed_by_x9() {
            i += 1;
            continue;
        }
        let run_level = levels[i];
        let start = i;
        i += 1;
        while i < len {
            if input[i].class.is_removed_by_x9() {
                i += 1;
                continue;
            }
            if levels[i] != run_level {
                break;
            }
            i += 1;
        }
        // Trim trailing X9 characters from the run's end index.
        let mut end = i;
        while end > start && input[end - 1].class.is_removed_by_x9() {
            end -= 1;
        }
        runs.push(LevelRun {
            start,
            end,
            level: run_level,
            prev_level: para_level,
            next_level: para_level,
        });
    }
    for r in 0..runs.len() {
        if r > 0 {
            runs[r].prev_level = runs[r - 1].level;
        }
        if r + 1 < runs.len() {
            runs[r].next_level = runs[r + 1].level;
        }
    }

    // Match each isolate initiator with its PDI at the same level.
    let mut matching_pdi: Vec<Option<usize>> = vec![None; runs.len()];
    let mut has_matching_init: Vec<bool> = vec![false; runs.len()];
    let mut iso_stack: Vec<(u8, usize)> = Vec::new();
    for (r_idx, run) in runs.iter().enumerate() {
        if input[run.start].class == BidiClass::PDI
            && let Some(pos) = iso_stack.iter().rposition(|&(lvl, _)| lvl == run.level)
        {
            let (_, init_run) = iso_stack[pos];
            iso_stack.truncate(pos);
            matching_pdi[init_run] = Some(r_idx);
            has_matching_init[r_idx] = true;
        }
        if input[run.end - 1].class.is_isolate_initiator() {
            iso_stack.push((run.level, r_idx));
        }
    }

    // Build and resolve each isolating run sequence.
    let mut seq_indices: Vec<usize> = Vec::new();
    for r_idx in 0..runs.len() {
        if has_matching_init[r_idx] {
            continue;
        }
        seq_indices.clear();
        let seq_level = runs[r_idx].level;
        let sos = level_dir(seq_level.max(runs[r_idx].prev_level));
        let mut cur = r_idx;
        let last_run = loop {
            for (idx, item) in input
                .iter()
                .enumerate()
                .take(runs[cur].end)
                .skip(runs[cur].start)
            {
                if !item.class.is_removed_by_x9() {
                    seq_indices.push(idx);
                }
            }
            if let Some(next_r) = matching_pdi[cur] {
                cur = next_r;
            } else {
                break cur;
            }
        };
        let ends_with_open_isolate =
            input[runs[last_run].end - 1].class.is_isolate_initiator()
                && matching_pdi[last_run].is_none();
        let eos_other = if ends_with_open_isolate {
            para_level
        } else {
            runs[last_run].next_level
        };
        let eos = level_dir(seq_level.max(eos_other));
        resolve_sequence(
            input,
            &seq_indices,
            seq_level,
            sos,
            eos,
            &mut types,
            &mut levels,
        );
    }

    out.reserve(len);
    for idx in 0..len {
        out.push(Resolved {
            level: levels[idx],
            para_level,
            orig_class: input[idx].class as u8,
        });
    }
}

/// Resolves W1–W7, N0–N2, and I1–I2 on a single isolating run sequence.
fn resolve_sequence(
    input: &[BidiInput],
    seq: &[usize],
    embed_level: u8,
    sos: BidiClass,
    eos: BidiClass,
    types: &mut [BidiClass],
    levels: &mut [u8],
) {
    use BidiClass::*;
    let n = seq.len();
    if n == 0 {
        return;
    }

    // W1: NSM -> type of preceding character (or sos; ON after isolate controls).
    let mut prev = sos;
    for &idx in seq {
        let t = types[idx];
        if t == NSM {
            types[idx] = if prev.is_isolate_initiator() || prev == PDI {
                ON
            } else {
                prev
            };
        }
        prev = types[idx];
    }

    // W2: EN -> AN when last strong type is AL.
    let mut last_strong = sos;
    for &idx in seq {
        match types[idx] {
            L | R | AL => last_strong = types[idx],
            EN if last_strong == AL => types[idx] = AN,
            _ => {}
        }
    }

    // W3: AL -> R.
    for &idx in seq {
        if types[idx] == AL {
            types[idx] = R;
        }
    }

    // W4: single ES between ENs -> EN; single CS between two ENs or two ANs.
    for k in 1..n.saturating_sub(1) {
        let cur = seq[k];
        let prev_t = types[seq[k - 1]];
        let next_t = types[seq[k + 1]];
        if types[cur] == ES && prev_t == EN && next_t == EN {
            types[cur] = EN;
        } else if types[cur] == CS && ((prev_t == EN && next_t == EN) || (prev_t == AN && next_t == AN)) {
            types[cur] = prev_t;
        }
    }

    // W5: ET sequences adjacent to EN -> EN.
    let mut k = 0;
    while k < n {
        if types[seq[k]] != ET {
            k += 1;
            continue;
        }
        let start = k;
        while k < n && types[seq[k]] == ET {
            k += 1;
        }
        let adj_before = start > 0 && types[seq[start - 1]] == EN;
        let adj_after = k < n && types[seq[k]] == EN;
        if adj_before || adj_after {
            for &idx in &seq[start..k] {
                types[idx] = EN;
            }
        }
    }

    // W6: remaining ES, ET, CS -> ON.
    for &idx in seq {
        if matches!(types[idx], ES | ET | CS) {
            types[idx] = ON;
        }
    }

    // W7: EN -> L if previous strong type is L.
    let mut last_strong = sos;
    for &idx in seq {
        match types[idx] {
            L | R => last_strong = types[idx],
            EN if last_strong == L => types[idx] = L,
            _ => {}
        }
    }

    // N0: paired brackets (BD16).
    resolve_brackets(input, seq, embed_level, sos, types);

    // N1 & N2: resolve neutral and isolate characters.
    let embed_dir = level_dir(embed_level);
    let strong_for_n1 = |t: BidiClass| match t {
        L => Some(L),
        R | EN | AN => Some(R),
        _ => None,
    };
    let mut k = 0;
    while k < n {
        if !types[seq[k]].is_neutral_or_isolate() {
            k += 1;
            continue;
        }
        let start = k;
        while k < n && types[seq[k]].is_neutral_or_isolate() {
            k += 1;
        }
        let before = if start == 0 {
            sos
        } else {
            strong_for_n1(types[seq[start - 1]]).unwrap_or(embed_dir)
        };
        let after = if k == n {
            eos
        } else {
            strong_for_n1(types[seq[k]]).unwrap_or(embed_dir)
        };
        let resolved = if before == after { before } else { embed_dir };
        for &idx in &seq[start..k] {
            types[idx] = resolved;
        }
    }

    // I1 & I2: implicit levels.
    let odd = embed_level & 1 == 1;
    for &idx in seq {
        let t = types[idx];
        levels[idx] = if !odd {
            match t {
                R => embed_level + 1,
                AN | EN => embed_level + 2,
                _ => embed_level,
            }
        } else {
            match t {
                L | AN | EN => embed_level + 1,
                _ => embed_level,
            }
        };
    }
}

/// UAX #9 rule N0 (Bidirectional Paired Bracket Algorithm).
fn resolve_brackets(
    input: &[BidiInput],
    seq: &[usize],
    embed_level: u8,
    sos: BidiClass,
    types: &mut [BidiClass],
) {
    use BidiClass::*;
    let mut open_stack: Vec<(usize, char)> = Vec::new();
    let mut pairs: Vec<(usize, usize)> = Vec::new();

    for (pos, &idx) in seq.iter().enumerate() {
        if types[idx] != ON {
            continue;
        }
        let Some((is_open, mate)) = bracket_info(input[idx].ch) else {
            continue;
        };
        if is_open {
            if open_stack.len() >= MAX_BRACKET_DEPTH {
                break;
            }
            open_stack.push((pos, mate));
        } else {
            // Canonical match: U+2329/U+232A match U+3008/U+3009 as well.
            let ch = input[idx].ch;
            if let Some(found) = open_stack.iter().rposition(|&(_, expected)| {
                expected == ch
                    || (expected == '\u{232A}' && ch == '\u{3009}')
                    || (expected == '\u{3009}' && ch == '\u{232A}')
            }) {
                let (open_pos, _) = open_stack[found];
                pairs.push((open_pos, pos));
                open_stack.truncate(found);
            }
        }
    }
    if pairs.is_empty() {
        return;
    }
    pairs.sort_unstable_by_key(|&(open_pos, _)| open_pos);
    let embed_dir = level_dir(embed_level);
    let opposite_dir = if embed_dir == L { R } else { L };

    for (open_pos, close_pos) in pairs {
        let mut found_embed = false;
        let mut found_opposite = false;
        for &idx in &seq[open_pos + 1..close_pos] {
            let s = match types[idx] {
                L => Some(L),
                R | EN | AN => Some(R),
                _ => None,
            };
            if s == Some(embed_dir) {
                found_embed = true;
                break;
            }
            if s == Some(opposite_dir) {
                found_opposite = true;
            }
        }
        let set_dir = if found_embed {
            Some(embed_dir)
        } else if found_opposite {
            // Check preceding strong context before `open_pos`.
            let mut ctx = sos;
            for &idx in seq[..open_pos].iter().rev() {
                match types[idx] {
                    L => {
                        ctx = L;
                        break;
                    }
                    R | EN | AN => {
                        ctx = R;
                        break;
                    }
                    _ => {}
                }
            }
            Some(if ctx == opposite_dir {
                opposite_dir
            } else {
                embed_dir
            })
        } else {
            None
        };
        if let Some(dir) = set_dir {
            types[seq[open_pos]] = dir;
            types[seq[close_pos]] = dir;
            // N0 also updates NSM characters immediately following either bracket.
            for &bpos in &[open_pos, close_pos] {
                let mut k = bpos + 1;
                while k < seq.len() && input[seq[k]].class == NSM {
                    types[seq[k]] = dir;
                    k += 1;
                }
            }
        }
    }
}

/// UAX #9 rule L1: resets trailing whitespace and isolate controls (plus
/// those preceding a tab `S` or forced break `B`) to the paragraph level.
pub(crate) fn apply_l1(levels: &mut [u8], orig_classes: &[BidiClass], para_level: u8) {
    use BidiClass::*;
    let n = levels.len();
    for i in 0..n {
        if matches!(orig_classes[i], S | B) {
            levels[i] = para_level;
            let mut j = i;
            while j > 0 {
                j -= 1;
                if matches!(orig_classes[j], WS | FSI | LRI | RLI | PDI)
                    || orig_classes[j].is_removed_by_x9()
                {
                    levels[j] = para_level;
                } else {
                    break;
                }
            }
        }
    }
    let mut j = n;
    while j > 0 {
        j -= 1;
        if matches!(orig_classes[j], WS | FSI | LRI | RLI | PDI)
            || orig_classes[j].is_removed_by_x9()
        {
            levels[j] = para_level;
        } else {
            break;
        }
    }
}

/// UAX #9 rule L2: reverses contiguous subsequences of `items` whose level
/// is at least `lvl`, from the highest level down to the lowest odd level.
pub(crate) fn reorder_l2<T>(items: &mut [T], level_of: impl Fn(&T) -> u8) {
    let mut max_level = 0u8;
    let mut min_odd = u8::MAX;
    for item in items.iter() {
        let lvl = level_of(item);
        if lvl > max_level {
            max_level = lvl;
        }
        if lvl & 1 == 1 && lvl < min_odd {
            min_odd = lvl;
        }
    }
    if min_odd == u8::MAX || max_level == 0 {
        return;
    }
    for lvl in (min_odd..=max_level).rev() {
        let mut i = 0;
        while i < items.len() {
            if level_of(&items[i]) < lvl {
                i += 1;
                continue;
            }
            let start = i;
            while i < items.len() && level_of(&items[i]) >= lvl {
                i += 1;
            }
            items[start..i].reverse();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn visual_str(s: &str, base: Option<u8>) -> String {
        let input: Vec<BidiInput> = s
            .chars()
            .map(|ch| BidiInput {
                class: bidi_class(ch),
                ch,
            })
            .collect();
        let mut resolved = Vec::new();
        resolve_paragraph(&input, base, &mut resolved);
        let mut levels: Vec<u8> = resolved.iter().map(|r| r.level).collect();
        let orig: Vec<BidiClass> = input.iter().map(|i| i.class).collect();
        let para = resolved.first().map_or(0, |r| r.para_level);
        apply_l1(&mut levels, &orig, para);
        let mut items: Vec<(char, u8)> = s
            .chars()
            .zip(levels)
            .filter(|&(ch, _)| !is_control(ch))
            .collect();
        reorder_l2(&mut items, |&(_, lvl)| lvl);
        items
            .into_iter()
            .map(|(ch, lvl)| if lvl & 1 == 1 { mirrored(ch) } else { ch })
            .collect()
    }

    #[test]
    fn nested_rlo_lro_reorders_alphabet() {
        // Ian Hickson's bidi-005a stress sequence: a..m.
        let src = "a\u{202E}l\u{202D}c\u{202E}j\u{202D}e\u{202E}h\u{202D}g\u{202C}f\u{202C}i\u{202C}d\u{202C}k\u{202C}b\u{202C}m";
        assert_eq!(visual_str(src, Some(0)), "abcdefghijklm");
    }

    #[test]
    fn bidi_override_and_mirroring() {
        // bidi-glyph-mirroring-001
        let src = "\u{202E}.(d c) b a\u{202C}";
        assert_eq!(visual_str(src, Some(1)), "a b (c d).");
    }

    #[test]
    fn isolate_and_whitespace() {
        // white-space-collapsing-bidi-001 / 002
        let src = "x \u{2067}x \u{2069}x";
        assert_eq!(visual_str(src, Some(0)), "x  xx");
    }

    #[test]
    fn hebrew_with_neutrals_and_rlm() {
        // bidi-breaking-001 control line
        let src = "\u{200F}\u{00A0} + - \u{00D7} \u{00F7} \u{05D0}";
        assert_eq!(visual_str(src, Some(0)), "\u{05D0} \u{00F7} \u{00D7} - + \u{00A0}");
    }

    #[test]
    fn deep_embedding_overflow_does_not_panic() {
        let mut s = String::new();
        for _ in 0..200 {
            s.push('\u{202E}');
        }
        s.push_str("abc");
        for _ in 0..200 {
            s.push('\u{202C}');
        }
        assert_eq!(visual_str(&s, Some(0)), "cba");
    }
}

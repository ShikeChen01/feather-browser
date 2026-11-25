//! Counter values as text: the list styles of CSS 2.1 section 12.5.1.

use feather_style::ListStyleType;

/// The text of a counter value in a list style. Glyph styles (`disc`,
/// `circle`, `square`) give their bullet character, `none` nothing.
pub(crate) fn format_counter(value: i32, style: ListStyleType) -> String {
    match style {
        ListStyleType::None => String::new(),
        ListStyleType::Disc => "\u{2022}".to_string(),
        ListStyleType::Circle => "\u{25E6}".to_string(),
        ListStyleType::Square => "\u{25AA}".to_string(),
        ListStyleType::DisclosureOpen => "\u{25BE}".to_string(),
        ListStyleType::DisclosureClosed => "\u{25B8}".to_string(),
        ListStyleType::Decimal => value.to_string(),
        ListStyleType::DecimalLeadingZero => {
            let digits = value.unsigned_abs();
            if value < 0 {
                format!("-{digits:02}")
            } else {
                format!("{digits:02}")
            }
        }
        ListStyleType::LowerRoman => roman(value, false).unwrap_or_else(|| value.to_string()),
        ListStyleType::UpperRoman => roman(value, true).unwrap_or_else(|| value.to_string()),
        ListStyleType::LowerAlpha => {
            alphabetic(value, &LOWER_LATIN).unwrap_or_else(|| value.to_string())
        }
        ListStyleType::UpperAlpha => {
            alphabetic(value, &UPPER_LATIN).unwrap_or_else(|| value.to_string())
        }
        ListStyleType::LowerGreek => {
            alphabetic(value, &LOWER_GREEK).unwrap_or_else(|| value.to_string())
        }
        ListStyleType::Armenian => {
            additive(value, 9999, &ARMENIAN).unwrap_or_else(|| value.to_string())
        }
        ListStyleType::Georgian => {
            additive(value, 19999, &GEORGIAN).unwrap_or_else(|| value.to_string())
        }
    }
}

/// True for the styles drawn as a bullet rather than as text.
pub(crate) fn is_bullet(style: ListStyleType) -> bool {
    matches!(
        style,
        ListStyleType::Disc
            | ListStyleType::Circle
            | ListStyleType::Square
            | ListStyleType::DisclosureOpen
            | ListStyleType::DisclosureClosed
    )
}

const LOWER_LATIN: [char; 26] = [
    'a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i', 'j', 'k', 'l', 'm', 'n', 'o', 'p', 'q', 'r', 's',
    't', 'u', 'v', 'w', 'x', 'y', 'z',
];

const UPPER_LATIN: [char; 26] = [
    'A', 'B', 'C', 'D', 'E', 'F', 'G', 'H', 'I', 'J', 'K', 'L', 'M', 'N', 'O', 'P', 'Q', 'R', 'S',
    'T', 'U', 'V', 'W', 'X', 'Y', 'Z',
];

const LOWER_GREEK: [char; 24] = [
    '\u{3B1}', '\u{3B2}', '\u{3B3}', '\u{3B4}', '\u{3B5}', '\u{3B6}', '\u{3B7}', '\u{3B8}',
    '\u{3B9}', '\u{3BA}', '\u{3BB}', '\u{3BC}', '\u{3BD}', '\u{3BE}', '\u{3BF}', '\u{3C0}',
    '\u{3C1}', '\u{3C3}', '\u{3C4}', '\u{3C5}', '\u{3C6}', '\u{3C7}', '\u{3C8}', '\u{3C9}',
];

/// Value and symbol, largest first.
const ARMENIAN: [(i32, char); 36] = [
    (9000, '\u{554}'),
    (8000, '\u{553}'),
    (7000, '\u{552}'),
    (6000, '\u{551}'),
    (5000, '\u{550}'),
    (4000, '\u{54F}'),
    (3000, '\u{54E}'),
    (2000, '\u{54D}'),
    (1000, '\u{54C}'),
    (900, '\u{54B}'),
    (800, '\u{54A}'),
    (700, '\u{549}'),
    (600, '\u{548}'),
    (500, '\u{547}'),
    (400, '\u{546}'),
    (300, '\u{545}'),
    (200, '\u{544}'),
    (100, '\u{543}'),
    (90, '\u{542}'),
    (80, '\u{541}'),
    (70, '\u{540}'),
    (60, '\u{53F}'),
    (50, '\u{53E}'),
    (40, '\u{53D}'),
    (30, '\u{53C}'),
    (20, '\u{53B}'),
    (10, '\u{53A}'),
    (9, '\u{539}'),
    (8, '\u{538}'),
    (7, '\u{537}'),
    (6, '\u{536}'),
    (5, '\u{535}'),
    (4, '\u{534}'),
    (3, '\u{533}'),
    (2, '\u{532}'),
    (1, '\u{531}'),
];

const GEORGIAN: [(i32, char); 37] = [
    (10000, '\u{10F5}'),
    (9000, '\u{10F0}'),
    (8000, '\u{10EF}'),
    (7000, '\u{10F4}'),
    (6000, '\u{10EE}'),
    (5000, '\u{10ED}'),
    (4000, '\u{10EC}'),
    (3000, '\u{10EB}'),
    (2000, '\u{10EA}'),
    (1000, '\u{10E9}'),
    (900, '\u{10E8}'),
    (800, '\u{10E7}'),
    (700, '\u{10E6}'),
    (600, '\u{10E5}'),
    (500, '\u{10E4}'),
    (400, '\u{10F3}'),
    (300, '\u{10E2}'),
    (200, '\u{10E1}'),
    (100, '\u{10E0}'),
    (90, '\u{10DF}'),
    (80, '\u{10DE}'),
    (70, '\u{10DD}'),
    (60, '\u{10F2}'),
    (50, '\u{10DC}'),
    (40, '\u{10DB}'),
    (30, '\u{10DA}'),
    (20, '\u{10D9}'),
    (10, '\u{10D8}'),
    (9, '\u{10D7}'),
    (8, '\u{10F1}'),
    (7, '\u{10D6}'),
    (6, '\u{10D5}'),
    (5, '\u{10D4}'),
    (4, '\u{10D3}'),
    (3, '\u{10D2}'),
    (2, '\u{10D1}'),
    (1, '\u{10D0}'),
];

fn roman(value: i32, upper: bool) -> Option<String> {
    if !(1..=3999).contains(&value) {
        return None;
    }
    const PARTS: [(i32, &str); 13] = [
        (1000, "m"),
        (900, "cm"),
        (500, "d"),
        (400, "cd"),
        (100, "c"),
        (90, "xc"),
        (50, "l"),
        (40, "xl"),
        (10, "x"),
        (9, "ix"),
        (5, "v"),
        (4, "iv"),
        (1, "i"),
    ];
    let mut rest = value;
    let mut out = String::new();
    for (amount, symbol) in PARTS {
        while rest >= amount {
            out.push_str(symbol);
            rest -= amount;
        }
    }
    Some(if upper { out.to_uppercase() } else { out })
}

fn alphabetic(value: i32, symbols: &[char]) -> Option<String> {
    if value < 1 {
        return None;
    }
    let base = symbols.len() as i64;
    let mut rest = i64::from(value);
    let mut reversed = Vec::new();
    while rest > 0 {
        rest -= 1;
        reversed.push(symbols[(rest % base) as usize]);
        rest /= base;
    }
    Some(reversed.into_iter().rev().collect())
}

fn additive(value: i32, max: i32, symbols: &[(i32, char)]) -> Option<String> {
    if value < 1 || value > max {
        return None;
    }
    let mut rest = value;
    let mut out = String::new();
    for &(amount, symbol) in symbols {
        if rest >= amount {
            out.push(symbol);
            rest -= amount;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counters_as_text() {
        use ListStyleType::*;
        assert_eq!(format_counter(12, Decimal), "12");
        assert_eq!(format_counter(-3, Decimal), "-3");
        assert_eq!(format_counter(7, DecimalLeadingZero), "07");
        assert_eq!(format_counter(-7, DecimalLeadingZero), "-07");
        assert_eq!(format_counter(123, DecimalLeadingZero), "123");
        assert_eq!(format_counter(1994, LowerRoman), "mcmxciv");
        assert_eq!(format_counter(3999, UpperRoman), "MMMCMXCIX");
        assert_eq!(format_counter(4000, UpperRoman), "4000");
        assert_eq!(format_counter(0, LowerRoman), "0");
        assert_eq!(format_counter(1, LowerAlpha), "a");
        assert_eq!(format_counter(26, LowerAlpha), "z");
        assert_eq!(format_counter(27, LowerAlpha), "aa");
        assert_eq!(format_counter(702, UpperAlpha), "ZZ");
        assert_eq!(format_counter(703, UpperAlpha), "AAA");
        assert_eq!(format_counter(0, UpperAlpha), "0");
        assert_eq!(format_counter(1, LowerGreek), "\u{3B1}");
        assert_eq!(format_counter(24, LowerGreek), "\u{3C9}");
        assert_eq!(format_counter(25, LowerGreek), "\u{3B1}\u{3B1}");
        assert_eq!(format_counter(1, Armenian), "\u{531}");
        assert_eq!(format_counter(11, Armenian), "\u{53A}\u{531}");
        assert_eq!(format_counter(10000, Armenian), "10000");
        assert_eq!(format_counter(1, Georgian), "\u{10D0}");
        assert_eq!(format_counter(20000, Georgian), "20000");
        assert_eq!(format_counter(i32::MIN, DecimalLeadingZero), "-2147483648");
        assert_eq!(format_counter(i32::MAX, LowerAlpha), "fxshrxw");
    }
}

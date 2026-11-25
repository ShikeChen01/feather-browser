//! Character classes of XML 1.0 (Fifth Edition) and the scanners built on
//! them.

/// `Char` (production 2): what may appear in a document at all.
pub(crate) fn is_char(c: char) -> bool {
    matches!(c,
        '\t' | '\n' | '\r'
        | '\u{20}'..='\u{D7FF}'
        | '\u{E000}'..='\u{FFFD}'
        | '\u{10000}'..='\u{10FFFF}')
}

/// `NameStartChar` (production 4).
pub(crate) fn is_name_start(c: char) -> bool {
    matches!(c,
        ':' | 'A'..='Z' | '_' | 'a'..='z'
        | '\u{C0}'..='\u{D6}'
        | '\u{D8}'..='\u{F6}'
        | '\u{F8}'..='\u{2FF}'
        | '\u{370}'..='\u{37D}'
        | '\u{37F}'..='\u{1FFF}'
        | '\u{200C}'..='\u{200D}'
        | '\u{2070}'..='\u{218F}'
        | '\u{2C00}'..='\u{2FEF}'
        | '\u{3001}'..='\u{D7FF}'
        | '\u{F900}'..='\u{FDCF}'
        | '\u{FDF0}'..='\u{FFFD}'
        | '\u{10000}'..='\u{EFFFF}')
}

/// `NameChar` (production 4a).
pub(crate) fn is_name_char(c: char) -> bool {
    is_name_start(c)
        || matches!(c,
            '-' | '.' | '0'..='9' | '\u{B7}'
            | '\u{300}'..='\u{36F}'
            | '\u{203F}'..='\u{2040}')
}

/// `PubidChar` (production 13), for ASCII bytes.
pub(crate) fn is_pubid_byte(b: u8) -> bool {
    matches!(b,
        b' ' | b'\r' | b'\n'
        | b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9'
        | b'-' | b'\'' | b'(' | b')' | b'+' | b',' | b'.' | b'/' | b':'
        | b'=' | b'?' | b';' | b'!' | b'*' | b'#' | b'@' | b'$' | b'_' | b'%')
}

/// `S` (production 3), one byte of it.
pub(crate) fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r')
}

const NAME_START: u8 = 1;
const NAME: u8 = 2;
/// Bytes at which a run of character data needs a closer look: markup,
/// `]` (for `]]>`), the control characters, and 0xEF, the lead byte of
/// U+FFFE and U+FFFF.
const TEXT_STOP: u8 = 4;
/// The same for an attribute value: quotes, markup, white space to
/// normalise, controls, 0xEF.
const VALUE_STOP: u8 = 8;
/// Bytes that are not `Char`s on their own, or might start one that is not.
const SUSPECT: u8 = 16;

const fn build_classes() -> [u8; 256] {
    let mut table = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        let b = i as u8;
        let mut class = 0;
        if b.is_ascii_alphabetic() || b == b'_' || b == b':' {
            class |= NAME_START | NAME;
        }
        if b.is_ascii_digit() || b == b'-' || b == b'.' {
            class |= NAME;
        }
        if b < 0x20 && b != b'\t' && b != b'\n' && b != b'\r' {
            class |= TEXT_STOP | VALUE_STOP | SUSPECT;
        }
        if b == 0xEF {
            class |= TEXT_STOP | VALUE_STOP | SUSPECT;
        }
        if b == b'<' || b == b'&' {
            class |= TEXT_STOP | VALUE_STOP;
        }
        if b == b']' {
            class |= TEXT_STOP;
        }
        if b == b'"' || b == b'\'' || b == b'\t' || b == b'\n' || b == b'\r' {
            class |= VALUE_STOP;
        }
        table[i] = class;
        i += 1;
    }
    table
}

static CLASSES: [u8; 256] = build_classes();

fn class(b: u8) -> u8 {
    CLASSES[b as usize]
}

/// The position of the first byte at or after `pos` that ends a plain run
/// of character data, or the length of the input.
pub(crate) fn text_run(bytes: &[u8], pos: usize) -> usize {
    bytes[pos.min(bytes.len())..]
        .iter()
        .position(|&b| class(b) & TEXT_STOP != 0)
        .map_or(bytes.len(), |i| pos + i)
}

/// The same for an attribute value.
pub(crate) fn value_run(bytes: &[u8], pos: usize) -> usize {
    bytes[pos.min(bytes.len())..]
        .iter()
        .position(|&b| class(b) & VALUE_STOP != 0)
        .map_or(bytes.len(), |i| pos + i)
}

/// True if the character starting at `pos` is not a `Char`. Only called at
/// a byte for which [`class`] says `SUSPECT`, where that is a control
/// character or the first byte of U+F000..U+FFFF.
pub(crate) fn is_bad_char_at(bytes: &[u8], pos: usize) -> bool {
    match bytes.get(pos) {
        Some(0xEF) => {
            bytes.get(pos + 1) == Some(&0xBF) && matches!(bytes.get(pos + 2), Some(0xBE | 0xBF))
        }
        Some(&b) => b < 0x20 && b != b'\t' && b != b'\n' && b != b'\r',
        None => false,
    }
}

/// The position of the first character in `bytes[start..end]` that is not
/// a `Char`.
pub(crate) fn find_bad_char(bytes: &[u8], start: usize, end: usize) -> Option<usize> {
    let end = end.min(bytes.len());
    let mut pos = start;
    while pos < end {
        match bytes[pos..end]
            .iter()
            .position(|&b| class(b) & SUSPECT != 0)
        {
            None => return None,
            Some(i) => {
                pos += i;
                if is_bad_char_at(bytes, pos) {
                    return Some(pos);
                }
                pos += 1;
            }
        }
    }
    None
}

/// Skips white space.
pub(crate) fn skip_space(bytes: &[u8], mut pos: usize) -> usize {
    while bytes.get(pos).is_some_and(|&b| is_space(b)) {
        pos += 1;
    }
    pos
}

fn char_at(s: &str, pos: usize) -> Option<char> {
    s.get(pos..)?.chars().next()
}

/// The end of the `Name` (production 5) that starts at `pos`, if one does.
pub(crate) fn scan_name(s: &str, pos: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let first = *bytes.get(pos)?;
    let mut end = if first < 0x80 {
        if class(first) & NAME_START == 0 {
            return None;
        }
        pos + 1
    } else {
        let c = char_at(s, pos)?;
        if !is_name_start(c) {
            return None;
        }
        pos + c.len_utf8()
    };
    end = scan_name_chars(s, end);
    Some(end)
}

/// The end of the run of `NameChar`s that starts at `pos`.
fn scan_name_chars(s: &str, mut pos: usize) -> usize {
    let bytes = s.as_bytes();
    while let Some(&b) = bytes.get(pos) {
        if b < 0x80 {
            if class(b) & NAME == 0 {
                break;
            }
            pos += 1;
        } else {
            match char_at(s, pos) {
                Some(c) if is_name_char(c) => pos += c.len_utf8(),
                _ => break,
            }
        }
    }
    pos
}

/// The end of the `Nmtoken` (production 7) that starts at `pos`, if one
/// does.
pub(crate) fn scan_nmtoken(s: &str, pos: usize) -> Option<usize> {
    let end = scan_name_chars(s, pos);
    (end > pos).then_some(end)
}

/// True if `name`, already known to be a `Name`, is a `QName` of
/// Namespaces in XML: at most one colon, with an `NCName` on each side.
pub(crate) fn is_qname(name: &str) -> bool {
    match name.split_once(':') {
        None => true,
        Some((prefix, local)) => {
            !prefix.is_empty()
                && !local.contains(':')
                && local.chars().next().is_some_and(is_name_start)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(scan_name("abc def", 0), Some(3));
        assert_eq!(scan_name("a-b.c:d_9>", 0), Some(9));
        assert_eq!(scan_name("_x", 0), Some(2));
        assert_eq!(scan_name(":x", 0), Some(2));
        assert_eq!(scan_name("9a", 0), None);
        assert_eq!(scan_name("-a", 0), None);
        assert_eq!(scan_name(".a", 0), None);
        assert_eq!(scan_name("", 0), None);
        assert_eq!(scan_name("a", 5), None);
        assert_eq!(scan_name("é\u{300}b ", 0), Some(5));
        assert_eq!(scan_name("\u{300}b", 0), None);
        assert_eq!(scan_name("a\u{b7}b", 0), Some(4));
        assert_eq!(scan_name("\u{b7}b", 0), None);
        assert_eq!(scan_name("\u{10000}x", 0), Some(5));
        assert_eq!(scan_name("\u{f0000}x", 0), None);
        assert_eq!(scan_name("a\u{2028}", 0), Some(1));
        assert_eq!(scan_nmtoken("9-a b", 0), Some(3));
        assert_eq!(scan_nmtoken(" a", 0), None);
    }

    #[test]
    fn qnames() {
        for good in ["a", "a:b", "xml:lang", "a:_b"] {
            assert!(is_qname(good), "{good}");
        }
        for bad in [":a", "a:", "a:b:c", "a:9", "a:-b", "a::b"] {
            assert!(!is_qname(bad), "{bad}");
        }
    }

    #[test]
    fn chars() {
        assert!(is_char('\t') && is_char('a') && is_char('\u{10FFFF}'));
        assert!(!is_char('\0') && !is_char('\u{b}') && !is_char('\u{FFFE}'));
        let text = "ab\u{FFFD}c\u{FFFF}d";
        assert_eq!(find_bad_char(text.as_bytes(), 0, text.len()), Some(6));
        assert_eq!(find_bad_char(text.as_bytes(), 0, 6), None);
        assert_eq!(find_bad_char(b"a\x01", 0, 2), Some(1));
        assert_eq!(find_bad_char(b"a\tb\r\n", 0, 5), None);
        assert_eq!(find_bad_char("\u{F000}\u{FFF0}".as_bytes(), 0, 6), None);
        assert_eq!(text_run(b"abc<d", 0), 3);
        assert_eq!(text_run(b"abc", 1), 3);
        assert_eq!(text_run(b"abc", 9), 3);
        assert_eq!(value_run(b"ab'c", 0), 2);
    }
}

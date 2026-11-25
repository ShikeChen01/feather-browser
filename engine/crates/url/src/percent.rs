//! Percent-encoding: the encode sets of the URL Standard (section 1.3),
//! UTF-8 percent-encoding and percent-decoding.

/// A percent-encode set. Every set in the URL Standard contains all C0
/// controls and everything above U+007E, so a set is fully described by which
/// of the 128 ASCII code points it contains: one bit each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EncodeSet(u128);

impl EncodeSet {
    const fn with(self, chars: &[u8]) -> EncodeSet {
        let mut bits = self.0;
        let mut i = 0;
        while i < chars.len() {
            bits |= 1 << chars[i];
            i += 1;
        }
        EncodeSet(bits)
    }

    /// Whether `byte` must be written as `%XX`.
    #[inline]
    pub const fn contains(self, byte: u8) -> bool {
        byte >= 0x80 || (self.0 >> byte) & 1 != 0
    }
}

/// C0 controls (U+0000 to U+001F) and U+007F; non-ASCII is implied.
pub const C0_CONTROL: EncodeSet = EncodeSet(0xFFFF_FFFF | 1 << 0x7F);
/// The fragment percent-encode set.
pub const FRAGMENT: EncodeSet = C0_CONTROL.with(b" \"<>`");
/// The query percent-encode set.
pub const QUERY: EncodeSet = C0_CONTROL.with(b" \"#<>");
/// The special-query percent-encode set.
pub const SPECIAL_QUERY: EncodeSet = QUERY.with(b"'");
/// The path percent-encode set.
pub const PATH: EncodeSet = QUERY.with(b"?^`{}");
/// The userinfo percent-encode set.
pub const USERINFO: EncodeSet = PATH.with(b"/:;=@[\\]|");
/// The component percent-encode set (what `encodeURIComponent` uses).
pub const COMPONENT: EncodeSet = USERINFO.with(b"$%&+,");
/// The application/x-www-form-urlencoded percent-encode set.
pub const FORM_URLENCODED: EncodeSet = COMPONENT.with(b"!'()~");

const UPPER_HEX: &[u8; 16] = b"0123456789ABCDEF";

/// Appends `byte` as `%XX` with uppercase hex digits.
#[inline]
pub(crate) fn push_encoded_byte(out: &mut String, byte: u8) {
    out.push('%');
    out.push(UPPER_HEX[usize::from(byte >> 4)] as char);
    out.push(UPPER_HEX[usize::from(byte & 15)] as char);
}

/// UTF-8 percent-encodes one scalar value with `set` and appends it to `out`.
#[inline]
pub fn encode_char(c: char, set: EncodeSet, out: &mut String) {
    if c.is_ascii() {
        if set.contains(c as u8) {
            push_encoded_byte(out, c as u8);
        } else {
            out.push(c);
        }
    } else {
        let mut utf8 = [0u8; 4];
        for &byte in c.encode_utf8(&mut utf8).as_bytes() {
            push_encoded_byte(out, byte);
        }
    }
}

/// UTF-8 percent-encodes `input` with `set` and appends it to `out`.
pub fn encode_into(input: &str, set: EncodeSet, out: &mut String) {
    for &byte in input.as_bytes() {
        if set.contains(byte) {
            push_encoded_byte(out, byte);
        } else {
            out.push(byte as char);
        }
    }
}

/// UTF-8 percent-encodes `input` with `set`.
pub fn encode(input: &str, set: EncodeSet) -> String {
    let mut out = String::with_capacity(input.len());
    encode_into(input, set, &mut out);
    out
}

#[inline]
fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Percent-decodes a byte sequence. A `%` that is not followed by two hex
/// digits is kept as it is.
pub fn decode(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        let byte = input[i];
        if byte == b'%'
            && let (Some(&hi), Some(&lo)) = (input.get(i + 1), input.get(i + 2))
            && let (Some(hi), Some(lo)) = (hex_value(hi), hex_value(lo))
        {
            out.push(hi << 4 | lo);
            i += 3;
            continue;
        }
        out.push(byte);
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sets_match_the_standard() {
        // The standard notes the form set contains everything except ASCII
        // alphanumerics and "*-._".
        for byte in 0..=0x7Fu8 {
            let kept = byte.is_ascii_alphanumeric() || b"*-._".contains(&byte);
            assert_eq!(FORM_URLENCODED.contains(byte), !kept, "byte {byte:#x}");
        }
        assert!(C0_CONTROL.contains(0x1F) && C0_CONTROL.contains(0x7F));
        assert!(!C0_CONTROL.contains(b' ') && !C0_CONTROL.contains(b'~'));
        assert!(FRAGMENT.contains(b'`') && !QUERY.contains(b'`'));
        assert!(SPECIAL_QUERY.contains(b'\'') && !QUERY.contains(b'\''));
        assert!(PATH.contains(b'^') && PATH.contains(b'{') && !PATH.contains(b'|'));
        assert!(USERINFO.contains(b'|') && !USERINFO.contains(b'$'));
        assert!(COMPONENT.contains(b'%') && !COMPONENT.contains(b'!'));
    }

    #[test]
    fn examples_from_the_standard() {
        assert_eq!(encode("\u{2261}", USERINFO), "%E2%89%A1");
        assert_eq!(encode("Say what\u{203D}", USERINFO), "Say%20what%E2%80%BD");
        assert_eq!(decode(b"%25%s%1G"), b"%%s%1G");
        assert_eq!(
            decode("\u{203D}%25%2E".as_bytes()),
            [0xE2, 0x80, 0xBD, 0x25, 0x2E]
        );
        assert_eq!(decode(b"%"), b"%");
        assert_eq!(decode(b"%4"), b"%4");
        assert_eq!(decode(b"%41%"), b"A%");
    }
}

//! Host parsing and serialising (URL Standard section 3).

use crate::ParseError;
use crate::idna::{domain_to_ascii, is_forbidden_domain_byte, is_forbidden_host_byte};
use crate::percent;

/// What kind of host a URL has.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum HostKind {
    /// No host at all: `mailto:a@b`, `data:...`, `web+demo:/path`.
    #[default]
    None = 0,
    /// The empty host: `file:///etc/hosts`, `web+demo:///path`.
    Empty = 1,
    /// A domain in its ASCII form: `example.com`, `xn--fa-hia.de`.
    Domain = 2,
    /// An IPv4 address, serialised as four decimal numbers.
    Ipv4 = 3,
    /// An IPv6 address, serialised in brackets.
    Ipv6 = 4,
    /// The host of a non-special URL, kept as written: `git://Host%41`.
    Opaque = 5,
}

/// The host parser. Appends the serialised host to `out`.
///
/// `input` must not be empty unless `is_opaque` is set; the URL parser
/// handles empty hosts before it gets here.
pub(crate) fn parse_host(
    input: &str,
    is_opaque: bool,
    out: &mut String,
) -> Result<HostKind, ParseError> {
    if let Some(rest) = input.strip_prefix('[') {
        let Some(inner) = rest.strip_suffix(']') else {
            return Err(ParseError::InvalidIpv6Address);
        };
        let address = parse_ipv6(inner.as_bytes()).ok_or(ParseError::InvalidIpv6Address)?;
        out.push('[');
        serialize_ipv6(&address, out);
        out.push(']');
        return Ok(HostKind::Ipv6);
    }
    if is_opaque {
        return parse_opaque_host(input, out);
    }
    if input.is_empty() {
        return Err(ParseError::EmptyHost);
    }
    let start = out.len();
    if input.is_ascii() && !input.as_bytes().contains(&b'%') {
        // The domain parser on an ASCII string: lowercase it, and reject
        // forbidden domain code points. Written here so that the common
        // host costs no allocation.
        if input.bytes().any(is_forbidden_domain_byte) {
            return Err(ParseError::InvalidDomain);
        }
        out.extend(input.bytes().map(|byte| byte.to_ascii_lowercase() as char));
    } else {
        // "UTF-8 decode without BOM" turns bad sequences into U+FFFD, which
        // the domain parser then rejects.
        let decoded = percent::decode(input.as_bytes());
        let domain = String::from_utf8_lossy(&decoded);
        out.push_str(&domain_to_ascii(&domain, false).ok_or(ParseError::InvalidDomain)?);
    }
    let ascii_domain = out.get(start..).unwrap_or_default();
    if ends_in_a_number(ascii_domain) {
        let address = parse_ipv4(ascii_domain).ok_or(ParseError::InvalidIpv4Address)?;
        out.truncate(start);
        serialize_ipv4(address, out);
        return Ok(HostKind::Ipv4);
    }
    Ok(HostKind::Domain)
}

/// The opaque-host parser.
fn parse_opaque_host(input: &str, out: &mut String) -> Result<HostKind, ParseError> {
    if input.bytes().any(is_forbidden_host_byte) {
        return Err(ParseError::InvalidHostCodePoint);
    }
    percent::encode_into(input, percent::C0_CONTROL, out);
    Ok(if input.is_empty() {
        HostKind::Empty
    } else {
        HostKind::Opaque
    })
}

/// The ends in a number checker.
fn ends_in_a_number(input: &str) -> bool {
    let input = input.strip_suffix('.').unwrap_or(input);
    let last = match input.rfind('.') {
        Some(dot) => &input[dot + 1..],
        None => input,
    };
    if !last.is_empty() && last.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    parse_ipv4_number(last).is_some()
}

/// The IPv4 number parser. Numbers too large for `u64` saturate; every
/// caller only asks whether the value is above some bound below that.
fn parse_ipv4_number(input: &str) -> Option<u64> {
    if input.is_empty() {
        return None;
    }
    let bytes = input.as_bytes();
    let (digits, radix) = if bytes.len() >= 2 && bytes[0] == b'0' && (bytes[1] | 0x20) == b'x' {
        (&bytes[2..], 16)
    } else if bytes.len() >= 2 && bytes[0] == b'0' {
        (&bytes[1..], 8)
    } else {
        (bytes, 10)
    };
    let mut value: u64 = 0;
    for &byte in digits {
        let digit = (byte as char).to_digit(radix)?;
        value = value
            .saturating_mul(u64::from(radix))
            .saturating_add(u64::from(digit));
    }
    Some(value)
}

/// The IPv4 parser.
fn parse_ipv4(input: &str) -> Option<u32> {
    // A last part that is empty is dropped (once): "1.2.3.4." is an address.
    let input = input.strip_suffix('.').unwrap_or(input);
    let mut numbers = [0u64; 4];
    let mut count = 0;
    for part in input.split('.') {
        if count == 4 {
            return None;
        }
        numbers[count] = parse_ipv4_number(part)?;
        count += 1;
    }
    let (last, rest) = numbers[..count].split_last()?;
    if rest.iter().any(|&n| n > 255) {
        return None;
    }
    // The last number fills whatever the others leave: 256^(5 - count).
    if *last >= 1u64 << (8 * (5 - count)) {
        return None;
    }
    let mut ipv4 = *last;
    for (i, &n) in rest.iter().enumerate() {
        ipv4 += n << (8 * (3 - i));
    }
    u32::try_from(ipv4).ok()
}

fn serialize_ipv4(address: u32, out: &mut String) {
    let [a, b, c, d] = address.to_be_bytes();
    push_decimal(out, u32::from(a));
    for part in [b, c, d] {
        out.push('.');
        push_decimal(out, u32::from(part));
    }
}

pub(crate) fn push_decimal(out: &mut String, value: u32) {
    let mut digits = [0u8; 10];
    let mut at = digits.len();
    let mut rest = value;
    loop {
        at -= 1;
        digits[at] = b'0' + (rest % 10) as u8;
        rest /= 10;
        if rest == 0 {
            break;
        }
    }
    for &digit in &digits[at..] {
        out.push(digit as char);
    }
}

/// The IPv6 parser. `input` is what stood between the brackets.
fn parse_ipv6(input: &[u8]) -> Option<[u16; 8]> {
    let mut address = [0u16; 8];
    let mut piece_index = 0usize;
    let mut compress: Option<usize> = None;
    let mut pointer = 0usize;
    let at = |pointer: usize| input.get(pointer).copied();

    if at(pointer) == Some(b':') {
        if at(pointer + 1) != Some(b':') {
            return None;
        }
        pointer += 2;
        piece_index += 1;
        compress = Some(piece_index);
    }
    while let Some(c) = at(pointer) {
        if piece_index == 8 {
            return None;
        }
        if c == b':' {
            if compress.is_some() {
                return None;
            }
            pointer += 1;
            piece_index += 1;
            compress = Some(piece_index);
            continue;
        }
        let mut value: u16 = 0;
        let mut length = 0;
        while length < 4
            && let Some(digit) = at(pointer).and_then(|c| (c as char).to_digit(16))
        {
            value = value * 0x10 + digit as u16;
            pointer += 1;
            length += 1;
        }
        match at(pointer) {
            Some(b'.') => {
                if length == 0 {
                    return None;
                }
                pointer -= length;
                if piece_index > 6 {
                    return None;
                }
                let mut numbers_seen = 0;
                while let Some(c) = at(pointer) {
                    let mut ipv4_piece: Option<u16> = None;
                    if numbers_seen > 0 {
                        if c == b'.' && numbers_seen < 4 {
                            pointer += 1;
                        } else {
                            return None;
                        }
                    }
                    if !at(pointer).is_some_and(|c| c.is_ascii_digit()) {
                        return None;
                    }
                    while let Some(c) = at(pointer).filter(u8::is_ascii_digit) {
                        let number = u16::from(c - b'0');
                        ipv4_piece = Some(match ipv4_piece {
                            None => number,
                            Some(0) => return None,
                            Some(piece) => piece * 10 + number,
                        });
                        if ipv4_piece > Some(255) {
                            return None;
                        }
                        pointer += 1;
                    }
                    address[piece_index] = address[piece_index] * 0x100 + ipv4_piece?;
                    numbers_seen += 1;
                    if numbers_seen == 2 || numbers_seen == 4 {
                        piece_index += 1;
                    }
                }
                if numbers_seen != 4 {
                    return None;
                }
                break;
            }
            Some(b':') => {
                pointer += 1;
                at(pointer)?;
            }
            Some(_) => return None,
            None => {}
        }
        address[piece_index] = value;
        piece_index += 1;
    }
    if let Some(compress) = compress {
        let mut swaps = piece_index - compress;
        piece_index = 7;
        while piece_index != 0 && swaps > 0 {
            address.swap(piece_index, compress + swaps - 1);
            piece_index -= 1;
            swaps -= 1;
        }
    } else if piece_index != 8 {
        return None;
    }
    Some(address)
}

/// The IPv6 serializer, with the longest run of zero pieces compressed.
fn serialize_ipv6(address: &[u16; 8], out: &mut String) {
    // Find the first longest run of two or more zero pieces.
    let mut compress: Option<usize> = None;
    let mut longest = 1;
    let mut i = 0;
    while i < 8 {
        if address[i] != 0 {
            i += 1;
            continue;
        }
        let start = i;
        while i < 8 && address[i] == 0 {
            i += 1;
        }
        if i - start > longest {
            longest = i - start;
            compress = Some(start);
        }
    }
    let mut ignore0 = false;
    for (piece_index, &piece) in address.iter().enumerate() {
        if ignore0 && piece == 0 {
            continue;
        }
        ignore0 = false;
        if compress == Some(piece_index) {
            out.push_str(if piece_index == 0 { "::" } else { ":" });
            ignore0 = true;
            continue;
        }
        push_hex(out, piece);
        if piece_index != 7 {
            out.push(':');
        }
    }
}

fn push_hex(out: &mut String, value: u16) {
    let mut started = false;
    for shift in [12, 8, 4, 0] {
        let digit = (value >> shift) & 0xF;
        if digit != 0 || started || shift == 0 {
            started = true;
            out.push(char::from_digit(u32::from(digit), 16).unwrap_or('0'));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(input: &str, is_opaque: bool) -> Result<(String, HostKind), ParseError> {
        let mut out = String::new();
        parse_host(input, is_opaque, &mut out).map(|kind| (out, kind))
    }

    fn special(input: &str) -> Option<String> {
        host(input, false).ok().map(|(text, _)| text)
    }

    /// The round-trip table at the top of section 3 of the standard.
    #[test]
    fn table_from_the_standard() {
        assert_eq!(special("EXAMPLE.COM").as_deref(), Some("example.com"));
        assert_eq!(host("EXAMPLE.COM", true).unwrap().0, "EXAMPLE.COM");
        assert_eq!(special("example%2Ecom").as_deref(), Some("example.com"));
        assert_eq!(host("example%2Ecom", true).unwrap().0, "example%2Ecom");
        assert_eq!(
            special("fa\u{DF}.example").as_deref(),
            Some("xn--fa-hia.example")
        );
        assert_eq!(
            host("fa\u{DF}.example", true).unwrap().0,
            "fa%C3%9F.example"
        );
        assert_eq!(
            host("0", false).unwrap(),
            ("0.0.0.0".to_owned(), HostKind::Ipv4)
        );
        assert_eq!(host("0", true).unwrap(), ("0".to_owned(), HostKind::Opaque));
        assert_eq!(special("%30").as_deref(), Some("0.0.0.0"));
        assert_eq!(host("%30", true).unwrap().0, "%30");
        assert_eq!(special("0x").as_deref(), Some("0.0.0.0"));
        assert_eq!(special("0xffffffff").as_deref(), Some("255.255.255.255"));
        assert_eq!(
            host("[0:0::1]", false).unwrap(),
            ("[::1]".to_owned(), HostKind::Ipv6)
        );
        assert_eq!(
            host("[0:0::1]", true).unwrap(),
            ("[::1]".to_owned(), HostKind::Ipv6)
        );
        assert!(host("[0:0::1%5D", false).is_err());
        assert!(host("[0:0::%31]", true).is_err());
        assert_eq!(special("09"), None);
        assert_eq!(host("09", true).unwrap().0, "09");
        assert_eq!(special("example.255"), None);
        assert_eq!(host("example.255", true).unwrap().0, "example.255");
        assert_eq!(special("example^example"), None);
        assert!(host("example^example", true).is_err());
    }

    #[test]
    fn ipv4() {
        assert_eq!(special("192.168.0.1").as_deref(), Some("192.168.0.1"));
        assert_eq!(special("0300.0250.0.01").as_deref(), Some("192.168.0.1"));
        assert_eq!(special("0xC0.0xA8.0.1").as_deref(), Some("192.168.0.1"));
        assert_eq!(special("192.168.1").as_deref(), Some("192.168.0.1"));
        assert_eq!(special("192.11010049").as_deref(), Some("192.168.0.1"));
        assert_eq!(special("3232235521").as_deref(), Some("192.168.0.1"));
        assert_eq!(special("1.2.3.4.").as_deref(), Some("1.2.3.4"));
        assert_eq!(special("4294967295").as_deref(), Some("255.255.255.255"));
        assert_eq!(special("4294967296"), None);
        assert_eq!(special("256.1.1.1"), None);
        assert_eq!(special("1.2.3.256"), None);
        assert_eq!(special("1.2.3.4.5"), None);
        assert_eq!(special("1..2"), None);
        assert_eq!(special("1.2.3.08"), None);
        assert_eq!(special("99999999999999999999999999999999"), None);
        assert_eq!(special("0x100000000000000000000"), None);
        assert_eq!(special("1.2.3.4x").as_deref(), Some("1.2.3.4x"));
        assert_eq!(special("a.b").as_deref(), Some("a.b"));
        // The last label is empty even after dropping one dot: a domain.
        assert_eq!(special("1.2.3.4..").as_deref(), Some("1.2.3.4.."));
    }

    #[test]
    fn ipv6() {
        let v6 = |input: &str| special(input);
        assert_eq!(v6("[::]").as_deref(), Some("[::]"));
        assert_eq!(v6("[1:0:0:2:0:0:0:3]").as_deref(), Some("[1:0:0:2::3]"));
        assert_eq!(v6("[1:0:0:2:0:0:3:4]").as_deref(), Some("[1::2:0:0:3:4]"));
        assert_eq!(v6("[0:f:0:0:f:f:0:0]").as_deref(), Some("[0:f::f:f:0:0]"));
        assert_eq!(v6("[2001:DB8::1]").as_deref(), Some("[2001:db8::1]"));
        assert_eq!(
            v6("[::ffff:192.168.0.1]").as_deref(),
            Some("[::ffff:c0a8:1]")
        );
        assert_eq!(
            v6("[1:2:3:4:5:6:1.2.3.4]").as_deref(),
            Some("[1:2:3:4:5:6:102:304]")
        );
        assert_eq!(
            v6("[1:2:3:4:5:6:7:8]").as_deref(),
            Some("[1:2:3:4:5:6:7:8]")
        );
        assert_eq!(
            v6("[1:0:3:4:5:6:7:8]").as_deref(),
            Some("[1:0:3:4:5:6:7:8]")
        );
        for bad in [
            "[",
            "[]",
            "[:]",
            "[1]",
            "[1:2:3:4:5:6:7]",
            "[1:2:3:4:5:6:7:8:9]",
            "[1::2::3]",
            "[12345::]",
            "[::g]",
            "[1:2:3:4:5:6:7:1.2.3.4]",
            "[::1.2.3]",
            "[::1.2.3.4.5]",
            "[::01.2.3.4]",
            "[::256.1.1.1]",
            "[::.1.2.3]",
            "[1:]",
            "[:1]",
            "[::1",
            "[::1]x",
            "[::1.]",
            "[::1.2.3.]",
        ] {
            assert_eq!(v6(bad), None, "{bad}");
        }
    }
}

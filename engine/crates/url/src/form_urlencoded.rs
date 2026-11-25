//! application/x-www-form-urlencoded (URL Standard section 5): the format
//! of query strings and form submissions, and what `URLSearchParams` reads
//! and writes.

use crate::percent;

/// The application/x-www-form-urlencoded parser.
pub fn parse(input: &[u8]) -> Vec<(String, String)> {
    let mut output = Vec::new();
    for bytes in input.split(|&byte| byte == b'&') {
        if bytes.is_empty() {
            continue;
        }
        let (name, value) = match bytes.iter().position(|&byte| byte == b'=') {
            Some(at) => (&bytes[..at], &bytes[at + 1..]),
            None => (bytes, &bytes[..0]),
        };
        output.push((decode(name), decode(value)));
    }
    output
}

fn decode(bytes: &[u8]) -> String {
    let spaced: Vec<u8> = bytes
        .iter()
        .map(|&b| if b == b'+' { b' ' } else { b })
        .collect();
    String::from_utf8_lossy(&percent::decode(&spaced)).into_owned()
}

/// The application/x-www-form-urlencoded serializer.
pub fn serialize<'a>(pairs: impl IntoIterator<Item = (&'a str, &'a str)>) -> String {
    let mut output = String::new();
    for (name, value) in pairs {
        if !output.is_empty() {
            output.push('&');
        }
        encode(name, &mut output);
        output.push('=');
        encode(value, &mut output);
    }
    output
}

fn encode(text: &str, output: &mut String) {
    for &byte in text.as_bytes() {
        // One byte at a time is right for non-ASCII too: each byte of the
        // UTF-8 form is written as its own %XX.
        if byte == b' ' {
            output.push('+');
        } else if percent::FORM_URLENCODED.contains(byte) {
            percent::push_encoded_byte(output, byte);
        } else {
            output.push(byte as char);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(input: &str) -> Vec<(String, String)> {
        parse(input.as_bytes())
    }

    fn owned(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|&(n, v)| (n.to_owned(), v.to_owned()))
            .collect()
    }

    #[test]
    fn parsing() {
        assert_eq!(pairs("a=b&c=d"), owned(&[("a", "b"), ("c", "d")]));
        assert_eq!(
            pairs("&&a&=b&c=&d=e=f"),
            owned(&[("a", ""), ("", "b"), ("c", ""), ("d", "e=f")])
        );
        assert_eq!(
            pairs("a+b=%20c%2B&%zz=%"),
            owned(&[("a b", " c+"), ("%zz", "%")])
        );
        assert_eq!(pairs("%E2%82%AC=%FF"), owned(&[("\u{20AC}", "\u{FFFD}")]));
        assert_eq!(pairs(""), owned(&[]));
    }

    #[test]
    fn serializing() {
        assert_eq!(
            serialize([("a b", "c&d"), ("\u{20AC}", "*-._~")]),
            "a+b=c%26d&%E2%82%AC=*-._%7E"
        );
        assert_eq!(serialize([("", "")]), "=");
        assert_eq!(serialize(std::iter::empty()), "");
    }
}

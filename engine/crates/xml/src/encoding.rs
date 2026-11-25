//! Finding out which encoding an XML entity is in before decoding it
//! (XML 1.0, 4.3.3 and Appendix F, "Autodetection of Character Encodings").

/// What the first bytes of an entity say, before any declaration is read.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Signature {
    /// A byte-order mark, and the encoding it stands for.
    Bom(&'static str),
    /// No mark, but `<?` or `<` in a UTF-16 or UTF-32 form.
    Wide(&'static str),
    /// `<?xm` in bytes: an encoding in which ASCII is ASCII, to be named by
    /// the declaration.
    Ascii,
    /// A form Appendix F lists but nobody decodes: UCS-4 in the byte
    /// orders 2143 and 3412, EBCDIC.
    Unsupported,
    /// Nothing recognisable: UTF-8 unless something outside the document
    /// says otherwise.
    Unknown,
}

fn signature(bytes: &[u8]) -> Signature {
    // The table of Appendix F.1, in its order: the four-byte forms first,
    // because FF FE 00 00 also begins with the UTF-16 mark FF FE.
    match bytes {
        [0x00, 0x00, 0xFE, 0xFF, ..] => Signature::Bom("UTF-32BE"),
        [0xFF, 0xFE, 0x00, 0x00, ..] => Signature::Bom("UTF-32LE"),
        [0x00, 0x00, 0xFF, 0xFE, ..] | [0xFE, 0xFF, 0x00, 0x00, ..] => Signature::Unsupported,
        [0xFE, 0xFF, ..] => Signature::Bom("UTF-16BE"),
        [0xFF, 0xFE, ..] => Signature::Bom("UTF-16LE"),
        [0xEF, 0xBB, 0xBF, ..] => Signature::Bom("UTF-8"),
        [0x00, 0x00, 0x00, 0x3C, ..] => Signature::Wide("UTF-32BE"),
        [0x3C, 0x00, 0x00, 0x00, ..] => Signature::Wide("UTF-32LE"),
        [0x00, 0x00, 0x3C, 0x00, ..] | [0x00, 0x3C, 0x00, 0x00, ..] => Signature::Unsupported,
        [0x00, 0x3C, 0x00, 0x3F, ..] => Signature::Wide("UTF-16BE"),
        [0x3C, 0x00, 0x3F, 0x00, ..] => Signature::Wide("UTF-16LE"),
        [0x3C, 0x3F, 0x78, 0x6D, ..] => Signature::Ascii,
        [0x4C, 0x6F, 0xA7, 0x94, ..] => Signature::Unsupported,
        _ => Signature::Unknown,
    }
}

/// The value of the `encoding` pseudo-attribute of the XML (or text)
/// declaration that `text` starts with, if it has one. `text` is the
/// entity in an encoding where ASCII characters are single ASCII bytes.
fn declared(text: &[u8]) -> Option<&str> {
    let mut rest = text.strip_prefix(b"<?xml")?;
    loop {
        let trimmed = rest.trim_ascii_start();
        if trimmed.len() == rest.len() {
            // No white space: `<?xml-stylesheet`, or the end of the
            // declaration.
            return None;
        }
        let name_len = trimmed
            .iter()
            .position(|b| !b.is_ascii_alphabetic())
            .unwrap_or(trimmed.len());
        let (name, after) = trimmed.split_at(name_len);
        let after = after.trim_ascii_start().strip_prefix(b"=")?;
        let after = after.trim_ascii_start();
        let (&quote, after) = after.split_first()?;
        if quote != b'"' && quote != b'\'' {
            return None;
        }
        let value_len = after.iter().position(|&b| b == quote)?;
        let (value, after) = after.split_at(value_len);
        if name == b"encoding" {
            // `EncName` (production 81).
            let valid = value.first().is_some_and(u8::is_ascii_alphabetic)
                && value
                    .iter()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
            return valid.then(|| std::str::from_utf8(value).ok()).flatten();
        }
        if name.is_empty() {
            return None;
        }
        rest = &after[1..];
    }
}

/// The start of a UTF-16 entity as ASCII, for reading its declaration:
/// `out` is filled with the code units below 128 and the number of them is
/// returned. Stops at the first code unit that is not ASCII, at `>`, or
/// when `out` is full.
fn narrow(bytes: &[u8], big_endian: bool, out: &mut [u8]) -> usize {
    let mut len = 0;
    for pair in bytes.chunks_exact(2) {
        let (high, low) = if big_endian {
            (pair[0], pair[1])
        } else {
            (pair[1], pair[0])
        };
        if high != 0 || low >= 0x80 || len == out.len() {
            break;
        }
        out[len] = low;
        len += 1;
        if low == b'>' {
            break;
        }
    }
    len
}

/// The encoding label an XML document declares for itself, for the loader
/// to decode it with before parsing: from a byte-order mark, from the way
/// its first characters are encoded, or from the `encoding`
/// pseudo-attribute of its XML declaration (XML 1.0, Appendix F).
///
/// `None` means the document does not say; it is then UTF-8, unless
/// something outside it (an HTTP `charset`) says otherwise. The label is
/// returned as written (`ISO-8859-1`, `Shift_JIS`, ...) and is not checked
/// against any list of encodings. A byte-order mark wins over the
/// declaration, and a UTF-16 document without a mark is recognised by its
/// first two characters.
///
/// ```
/// use feather_xml::detect_encoding;
/// assert_eq!(detect_encoding(b"<?xml version='1.0' encoding='ISO-8859-1'?><a/>"), Some("ISO-8859-1"));
/// assert_eq!(detect_encoding(b"\xEF\xBB\xBF<a/>"), Some("UTF-8"));
/// assert_eq!(detect_encoding(b"\xFF\xFE<\0a\0/\0>\0"), Some("UTF-16LE"));
/// assert_eq!(detect_encoding(b"<a/>"), None);
/// ```
pub fn detect_encoding(bytes: &[u8]) -> Option<&str> {
    match signature(bytes) {
        Signature::Bom(label) | Signature::Wide(label) => Some(label),
        Signature::Ascii => declared(bytes),
        Signature::Unsupported | Signature::Unknown => None,
    }
}

/// True if the document has a byte-order mark and an `encoding`
/// declaration that contradict each other: a UTF-8 mark on a document that
/// declares `ISO-8859-1`, say, or a UTF-16 mark on one that declares
/// `UTF-8`.
///
/// XML makes this a fatal error (4.3.3: an entity "presented to the XML
/// processor in an encoding other than that named in the declaration").
/// Browsers let the mark win and say nothing, which is what
/// [`detect_encoding`] does; a loader that wants to be strict asks here.
pub fn encoding_declaration_conflicts(bytes: &[u8]) -> bool {
    let mut buffer = [0u8; 256];
    let (family, declared) = match signature(bytes) {
        Signature::Bom("UTF-8") => ("UTF-8", declared(&bytes[3..])),
        Signature::Bom(label @ ("UTF-16BE" | "UTF-16LE")) => {
            let len = narrow(&bytes[2..], label == "UTF-16BE", &mut buffer);
            (label, declared(&buffer[..len]))
        }
        _ => return false,
    };
    let Some(declared) = declared else {
        return false;
    };
    let matches = |names: &[&str]| names.iter().any(|name| declared.eq_ignore_ascii_case(name));
    if family == "UTF-8" {
        !matches(&["UTF-8", "UTF8"])
    } else {
        // "UTF-16" is the name for either byte order when there is a mark.
        !matches(&["UTF-16", family, "ISO-10646-UCS-2", "UCS-2"])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf16(text: &str, big_endian: bool, bom: bool) -> Vec<u8> {
        let mut out = Vec::new();
        let units = bom.then_some(0xFEFF).into_iter().chain(text.encode_utf16());
        for unit in units {
            out.extend(if big_endian {
                unit.to_be_bytes()
            } else {
                unit.to_le_bytes()
            });
        }
        out
    }

    #[test]
    fn byte_order_marks() {
        assert_eq!(detect_encoding(b"\xEF\xBB\xBF<a/>"), Some("UTF-8"));
        assert_eq!(detect_encoding(b"\xFE\xFF\0<\0a"), Some("UTF-16BE"));
        assert_eq!(detect_encoding(b"\xFF\xFE<\0a\0"), Some("UTF-16LE"));
        assert_eq!(detect_encoding(b"\0\0\xFE\xFF\0\0\0<"), Some("UTF-32BE"));
        assert_eq!(detect_encoding(b"\xFF\xFE\0\0<\0\0\0"), Some("UTF-32LE"));
        assert_eq!(detect_encoding(b"\0\0\xFF\xFE"), None);
        assert_eq!(detect_encoding(b"\xFE\xFF\0\0"), None);
        // The mark wins over the declaration.
        assert_eq!(
            detect_encoding(b"\xEF\xBB\xBF<?xml version='1.0' encoding='latin1'?>"),
            Some("UTF-8")
        );
    }

    #[test]
    fn without_a_mark() {
        assert_eq!(
            detect_encoding(&utf16("<?xml version='1.0'?>", true, false)),
            Some("UTF-16BE")
        );
        assert_eq!(
            detect_encoding(&utf16("<?xml version='1.0'?>", false, false)),
            Some("UTF-16LE")
        );
        assert_eq!(detect_encoding(b"\0\0\0<\0\0\0?"), Some("UTF-32BE"));
        assert_eq!(detect_encoding(b"<\0\0\0?\0\0\0"), Some("UTF-32LE"));
        assert_eq!(detect_encoding(b"\x4C\x6F\xA7\x94"), None);
        assert_eq!(detect_encoding(b""), None);
        assert_eq!(detect_encoding(b"<"), None);
        assert_eq!(detect_encoding(b"<doc/>"), None);
        assert_eq!(
            detect_encoding(b"  <?xml version='1.0' encoding='x'?>"),
            None
        );
    }

    #[test]
    fn declarations() {
        let cases: [(&[u8], Option<&str>); 14] = [
            (
                b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><a/>",
                Some("UTF-8"),
            ),
            (
                b"<?xml version='1.0' encoding='Shift_JIS' standalone='yes'?>",
                Some("Shift_JIS"),
            ),
            (
                b"<?xml  version = '1.0'\n\tencoding\n=\n'iso-8859-1'  ?>",
                Some("iso-8859-1"),
            ),
            (b"<?xml encoding='EUC-JP'?>", Some("EUC-JP")),
            (b"<?xml version='1.0'?><a encoding='x'/>", None),
            (b"<?xml version='1.0' standalone='yes'?>", None),
            (b"<?xml version='1.0' encoding='utf-8", None),
            (b"<?xml version='1.0' encoding=utf-8?>", None),
            (b"<?xml version='1.0' encoding=''?>", None),
            (b"<?xml version='1.0' encoding='8859'?>", None),
            (b"<?xml version='1.0' encoding='a b'?>", None),
            (b"<?xml version='1.0'encoding='utf-8'?>", None),
            (b"<?xml-stylesheet encoding='utf-8'?>", None),
            (b"<?xml", None),
        ];
        for (input, expected) in cases {
            assert_eq!(
                detect_encoding(input),
                expected,
                "{}",
                String::from_utf8_lossy(input)
            );
        }
    }

    #[test]
    fn conflicts() {
        assert!(encoding_declaration_conflicts(
            b"\xEF\xBB\xBF<?xml version='1.0' encoding='iso-8859-1'?><a/>"
        ));
        assert!(!encoding_declaration_conflicts(
            b"\xEF\xBB\xBF<?xml version='1.0' encoding='utf-8'?><a/>"
        ));
        assert!(!encoding_declaration_conflicts(b"\xEF\xBB\xBF<a/>"));
        assert!(!encoding_declaration_conflicts(
            b"<?xml version='1.0' encoding='iso-8859-1'?><a/>"
        ));
        let declares = |label: &str| format!("<?xml version='1.0' encoding='{label}'?><a/>");
        for big_endian in [true, false] {
            assert!(encoding_declaration_conflicts(&utf16(
                &declares("utf-8"),
                big_endian,
                true
            )));
            assert!(!encoding_declaration_conflicts(&utf16(
                &declares("UTF-16"),
                big_endian,
                true
            )));
            assert!(!encoding_declaration_conflicts(&utf16(
                "<a/>", big_endian, true
            )));
        }
        assert!(!encoding_declaration_conflicts(&utf16(
            &declares("utf-16le"),
            false,
            true
        )));
        assert!(encoding_declaration_conflicts(&utf16(
            &declares("utf-16le"),
            true,
            true
        )));
        // A declaration longer than the buffer it is read into.
        let long = format!("<?xml version='1.0' {} encoding='utf-8'?>", " ".repeat(600));
        assert!(!encoding_declaration_conflicts(&utf16(&long, true, true)));
        assert!(!encoding_declaration_conflicts(b"\xFF\xFE<"));
        assert!(!encoding_declaration_conflicts(b"\xFF\xFE"));
    }
}

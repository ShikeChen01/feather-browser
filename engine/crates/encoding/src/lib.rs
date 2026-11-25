//! Character encodings: which one a page is in, and its bytes as text.
//!
//! Follows the WHATWG Encoding Standard for names, labels and decoders, and
//! the HTML standard's encoding sniffing for pages. UTF-8, UTF-16 and the 28
//! single-byte encodings are decoded here (tables generated from the
//! standard's own index files); the seven Chinese, Japanese and Korean
//! multi-byte encodings are decoded by Windows.
//!
//! ```
//! let (text, found) = feather_encoding::decode_html(b"<meta charset=latin2>\xB1", None);
//! assert_eq!(found.encoding.name(), "ISO-8859-2");
//! assert!(text.ends_with('\u{105}'));
//! ```

mod os;
mod prescan;
mod tables;

pub use prescan::{prescan, prescan_head};

/// How far into a page [`sniff_html`] always looks for a `<meta>`
/// declaration; beyond it, only while the page is still in its head.
pub const PRESCAN_BYTES: usize = 1024;

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Utf8,
    Utf16Be,
    Utf16Le,
    /// Bytes 0x80 to 0xFF through a table; U+FFFD marks an unused byte.
    SingleByte(&'static [u16; 128]),
    /// A Windows code page.
    CodePage(u32),
    Replacement,
    UserDefined,
}

/// One of the encodings of the Encoding Standard. There is exactly one
/// `Encoding` per name, so references can be compared.
pub struct Encoding {
    name: &'static str,
    kind: Kind,
}

impl PartialEq for Encoding {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

impl Eq for Encoding {}

impl std::fmt::Debug for Encoding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name)
    }
}

impl Encoding {
    /// The standard's name, such as `UTF-8`, `windows-1252` or `Shift_JIS`.
    pub fn name(&self) -> &'static str {
        self.name
    }

    pub fn utf8() -> &'static Encoding {
        &tables::ENCODINGS[tables::UTF_8]
    }

    pub fn windows_1252() -> &'static Encoding {
        &tables::ENCODINGS[tables::WINDOWS_1252]
    }

    /// Every encoding of the standard.
    pub fn all() -> &'static [Encoding] {
        &tables::ENCODINGS
    }

    /// "Get an encoding": the encoding a label such as `latin1`, ` UTF8 ` or
    /// `x-sjis` stands for.
    pub fn for_label(label: &str) -> Option<&'static Encoding> {
        Self::for_label_bytes(label.as_bytes())
    }

    pub fn for_label_bytes(label: &[u8]) -> Option<&'static Encoding> {
        let label = label.trim_ascii();
        // The longest label has 19 bytes; nothing longer can match.
        let mut lower = [0u8; 24];
        let lower = lower.get_mut(..label.len())?;
        lower.copy_from_slice(label);
        lower.make_ascii_lowercase();
        let found = tables::LABELS
            .binary_search_by(|(known, _)| known.as_bytes().cmp(lower))
            .ok()?;
        Some(&tables::ENCODINGS[tables::LABELS[found].1 as usize])
    }

    /// "Decode": `bytes` as text. A byte-order mark at the start decides the
    /// encoding over `self` and is not part of the text. Bytes that are not
    /// valid become U+FFFD; this never fails.
    pub fn decode(&'static self, bytes: &[u8]) -> String {
        match byte_order_mark(bytes) {
            Some((encoding, mark)) => encoding.decode_without_mark(&bytes[mark..]),
            None => self.decode_without_mark(bytes),
        }
    }

    /// Decodes every byte as this encoding, a leading byte-order mark included.
    pub fn decode_without_mark(&self, bytes: &[u8]) -> String {
        match self.kind {
            Kind::Utf8 => String::from_utf8_lossy(bytes).into_owned(),
            Kind::Utf16Be => utf16(bytes, u16::from_be_bytes),
            Kind::Utf16Le => utf16(bytes, u16::from_le_bytes),
            Kind::SingleByte(index) => bytes
                .iter()
                .map(|&byte| match byte {
                    0..0x80 => char::from(byte),
                    _ => char::from_u32(u32::from(index[usize::from(byte - 0x80)]))
                        .unwrap_or(char::REPLACEMENT_CHARACTER),
                })
                .collect(),
            // A code page Windows lacks: every page still yields text.
            Kind::CodePage(code_page) => os::decode(code_page, bytes)
                .unwrap_or_else(|| Self::windows_1252().decode_without_mark(bytes)),
            Kind::Replacement if bytes.is_empty() => String::new(),
            Kind::Replacement => char::REPLACEMENT_CHARACTER.to_string(),
            Kind::UserDefined => bytes
                .iter()
                .map(|&byte| match byte {
                    0..0x80 => char::from(byte),
                    _ => char::from_u32(0xF780 + u32::from(byte - 0x80))
                        .unwrap_or(char::REPLACEMENT_CHARACTER),
                })
                .collect(),
        }
    }
}

fn utf16(bytes: &[u8], unit: fn([u8; 2]) -> u16) -> String {
    let pairs = bytes.chunks_exact(2);
    let odd_byte = !pairs.remainder().is_empty();
    let units = pairs.map(|pair| unit([pair[0], pair[1]]));
    let mut text: String = char::decode_utf16(units)
        .map(|unit| unit.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect();
    if odd_byte {
        text.push(char::REPLACEMENT_CHARACTER);
    }
    text
}

/// The encoding a byte-order mark at the start of `bytes` names, and the
/// mark's length.
pub fn byte_order_mark(bytes: &[u8]) -> Option<(&'static Encoding, usize)> {
    match bytes {
        [0xEF, 0xBB, 0xBF, ..] => Some((Encoding::utf8(), 3)),
        [0xFE, 0xFF, ..] => Some((&tables::ENCODINGS[tables::UTF_16BE], 2)),
        [0xFF, 0xFE, ..] => Some((&tables::ENCODINGS[tables::UTF_16LE], 2)),
        _ => None,
    }
}

/// What told [`sniff_html`] the encoding, strongest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// A byte-order mark at the start of the page.
    ByteOrderMark,
    /// The `charset` of the HTTP `Content-Type` header.
    Transport,
    /// A `<meta>` element near the start of the page.
    Meta,
    /// The `encoding` of an XML declaration, or the shape of the first
    /// bytes of an XML document without a byte-order mark.
    XmlDeclaration,
    /// Nothing was declared, but the page is valid UTF-8 that is not plain
    /// ASCII. The standard leaves such guessing to the browser.
    LooksLikeUtf8,
    /// Nothing was declared: windows-1252 for HTML (the fallback for Western
    /// locales), UTF-8 for XML.
    Fallback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sniffed {
    pub encoding: &'static Encoding,
    pub source: Source,
}

/// The encoding of an XML document: a byte-order mark, then the HTTP
/// charset, then `declared`, which is what the XML parser read from the
/// document's first bytes (its XML declaration, or UTF-16 without a mark),
/// then UTF-8.
pub fn sniff_xml(bytes: &[u8], transport_charset: Option<&str>, declared: Option<&str>) -> Sniffed {
    let found = |encoding, source| Sniffed { encoding, source };
    if let Some((encoding, _)) = byte_order_mark(bytes) {
        return found(encoding, Source::ByteOrderMark);
    }
    if let Some(encoding) = transport_charset.and_then(Encoding::for_label) {
        return found(encoding, Source::Transport);
    }
    if let Some(encoding) = declared.and_then(Encoding::for_label) {
        return found(encoding, Source::XmlDeclaration);
    }
    found(Encoding::utf8(), Source::Fallback)
}

/// The HTML standard's encoding sniffing for a complete page.
/// `transport_charset` is the `charset` parameter of `Content-Type`, if the
/// server sent one.
pub fn sniff_html(bytes: &[u8], transport_charset: Option<&str>) -> Sniffed {
    let found = |encoding, source| Sniffed { encoding, source };
    if let Some((encoding, _)) = byte_order_mark(bytes) {
        return found(encoding, Source::ByteOrderMark);
    }
    if let Some(encoding) = transport_charset.and_then(Encoding::for_label) {
        return found(encoding, Source::Transport);
    }
    if let Some(encoding) = prescan_head(bytes, PRESCAN_BYTES) {
        return found(encoding, Source::Meta);
    }
    if !bytes.is_ascii() && std::str::from_utf8(bytes).is_ok() {
        return found(Encoding::utf8(), Source::LooksLikeUtf8);
    }
    found(Encoding::windows_1252(), Source::Fallback)
}

/// Sniffs the encoding of a page and decodes it.
pub fn decode_html(bytes: &[u8], transport_charset: Option<&str>) -> (String, Sniffed) {
    let sniffed = sniff_html(bytes, transport_charset);
    (sniffed.encoding.decode(bytes), sniffed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(label: &str, bytes: &[u8]) -> String {
        Encoding::for_label(label).unwrap().decode(bytes)
    }

    #[test]
    fn labels_ignore_case_and_surrounding_space() {
        assert_eq!(Encoding::for_label("utf8").unwrap().name(), "UTF-8");
        assert_eq!(
            Encoding::for_label("\t Latin1\r\n").unwrap().name(),
            "windows-1252"
        );
        assert_eq!(Encoding::for_label("X-SJIS").unwrap().name(), "Shift_JIS");
        assert_eq!(Encoding::for_label("utf-7"), None);
        assert_eq!(Encoding::for_label("utf 8"), None);
        assert_eq!(Encoding::for_label(""), None);
        assert_eq!(Encoding::for_label(&"x".repeat(5000)), None);
        assert_eq!(Encoding::for_label("utf8\u{a0}"), None);
    }

    #[test]
    fn utf8_replaces_what_is_not_valid() {
        assert_eq!(decode("utf-8", b"a\xC3\xA9z"), "a\u{e9}z");
        assert_eq!(decode("utf-8", b"a\xFFz"), "a\u{fffd}z");
        assert_eq!(decode("utf-8", b"\xE2\x82"), "\u{fffd}", "cut short");
        assert_eq!(decode("utf-8", b"\xED\xA0\x80"), "\u{fffd}\u{fffd}\u{fffd}");
        assert_eq!(decode("utf-8", b""), "");
    }

    #[test]
    fn utf16_in_both_orders() {
        assert_eq!(decode("utf-16le", b"h\0i\0"), "hi");
        assert_eq!(decode("utf-16be", b"\0h\0i"), "hi");
        assert_eq!(decode("utf-16le", b"\x3D\xD8\x00\xDE"), "\u{1F600}");
        assert_eq!(decode("utf-16le", b"\x3D\xD8a\0"), "\u{fffd}a", "lone half");
        assert_eq!(decode("utf-16le", b"a\0b"), "a\u{fffd}", "odd byte");
    }

    #[test]
    fn a_byte_order_mark_wins_and_is_removed() {
        assert_eq!(decode("windows-1252", b"\xEF\xBB\xBF\xC3\xA9"), "\u{e9}");
        assert_eq!(decode("utf-8", b"\xFF\xFEa\0"), "a");
        assert_eq!(decode("utf-8", b"\xFE\xFF\0a"), "a");
        let utf8 = Encoding::utf8();
        assert_eq!(utf8.decode_without_mark(b"\xEF\xBB\xBFa"), "\u{feff}a");
    }

    #[test]
    fn single_bytes_and_the_odd_ones() {
        assert_eq!(
            decode("windows-1252", b"\x80\x93x\x94"),
            "\u{20ac}\u{201c}x\u{201d}"
        );
        assert_eq!(decode("windows-1252", b"\x81"), "\u{81}");
        assert_eq!(decode("koi8-r", b"\xF0\xD2\xC9"), "\u{41f}\u{440}\u{438}");
        assert_eq!(decode("iso-8859-8-i", b"\xE0"), "\u{5d0}");
        assert_eq!(decode("iso-8859-8", b"\xA1"), "\u{fffd}", "unused byte");
        assert_eq!(decode("x-user-defined", b"a\x80\xFF"), "a\u{f780}\u{f7ff}");
        assert_eq!(decode("iso-2022-kr", b"anything"), "\u{fffd}");
        assert_eq!(decode("hz-gb-2312", b""), "");
    }

    #[test]
    fn multi_byte_encodings_through_windows() {
        let japanese = "\u{65e5}\u{672c}\u{8a9e}";
        assert_eq!(decode("shift_jis", b"\x93\xFA\x96\x7B\x8C\xEA"), japanese);
        assert_eq!(decode("euc-jp", b"\xC6\xFC\xCB\xDC\xB8\xEC"), japanese);
        assert_eq!(decode("iso-2022-jp", b"\x1B$BF|K\\8l\x1B(B"), japanese);
        let chinese = "\u{4e2d}\u{6587}";
        assert_eq!(decode("gbk", b"\xD6\xD0\xCE\xC4"), chinese);
        assert_eq!(decode("gb18030", b"\xD6\xD0\xCE\xC4"), chinese);
        assert_eq!(decode("big5", b"\xA4\xA4\xA4\xE5"), chinese);
        assert_eq!(
            decode("euc-kr", b"\xC7\xD1\xB1\xB9\xBE\xEE"),
            "\u{d55c}\u{ad6d}\u{c5b4}"
        );
        assert_eq!(decode("shift_jis", b"plain"), "plain");
    }

    #[test]
    fn sniffing_order() {
        let meta = b"<meta charset=koi8-r>";
        let sniff = |bytes: &[u8], transport| {
            let sniffed = sniff_html(bytes, transport);
            (sniffed.encoding.name(), sniffed.source)
        };
        assert_eq!(sniff(meta, None), ("KOI8-R", Source::Meta));
        assert_eq!(
            sniff(meta, Some("big5")),
            ("Big5", Source::Transport),
            "the header beats the page"
        );
        assert_eq!(
            sniff(meta, Some("nonsense")),
            ("KOI8-R", Source::Meta),
            "an unknown header label is ignored"
        );
        assert_eq!(
            sniff(b"\xEF\xBB\xBF<meta charset=koi8-r>", Some("big5")),
            ("UTF-8", Source::ByteOrderMark)
        );
        assert_eq!(sniff(b"<p>plain", None), ("windows-1252", Source::Fallback));
        assert_eq!(
            sniff("<p>caf\u{e9}".as_bytes(), None),
            ("UTF-8", Source::LooksLikeUtf8)
        );
        assert_eq!(
            sniff(b"<p>caf\xE9", None),
            ("windows-1252", Source::Fallback)
        );
        assert_eq!(sniff(b"", None), ("windows-1252", Source::Fallback));

        // Far into the page a declaration still counts in the head section,
        // but not once the body has begun.
        let padding = format!("<!--{}-->", "x".repeat(PRESCAN_BYTES * 8));
        let in_head = format!("<title>t</title>{padding}<meta charset=koi8-r>");
        assert_eq!(sniff(in_head.as_bytes(), None), ("KOI8-R", Source::Meta));
        let in_body = format!("<p>text{padding}<meta charset=koi8-r>");
        assert_eq!(sniff(in_body.as_bytes(), None).1, Source::Fallback);
        let early_body = b"<p>text<meta charset=koi8-r>";
        assert_eq!(sniff(early_body, None), ("KOI8-R", Source::Meta));
    }

    #[test]
    fn prescan_details() {
        let name = |bytes: &[u8]| prescan(bytes).map(Encoding::name);
        assert_eq!(name(b"<meta charset='UTF-8'>"), Some("UTF-8"));
        assert_eq!(name(b"<META CHARSET=utf-8 >"), Some("UTF-8"));
        assert_eq!(name(b"<meta/charset=utf-8>"), Some("UTF-8"));
        assert_eq!(name(b"<metacharset=utf-8>"), None);
        assert_eq!(name(b"<!-- <meta charset=utf-8> -->"), None);
        assert_eq!(name(b"<!--><meta charset=utf-8>"), Some("UTF-8"));
        assert_eq!(
            name(b"<p title='<meta charset=big5>'><meta charset=gbk>"),
            Some("GBK")
        );
        assert_eq!(
            name(b"<meta http-equiv=Content-Type content='text/html; charset=euc-kr'>"),
            Some("EUC-KR")
        );
        assert_eq!(
            name(b"<meta content='text/html; charset=euc-kr'>"),
            None,
            "content alone is not a declaration"
        );
        assert_eq!(
            name(b"<meta content='charset=euc-kr' http-equiv=content-type>"),
            Some("EUC-KR")
        );
        assert_eq!(
            name(b"<meta http-equiv=content-type content='charset charset = \"gbk\"'>"),
            Some("GBK")
        );
        assert_eq!(name(b"<meta charset=utf-16>"), Some("UTF-8"));
        assert_eq!(name(b"<meta charset=x-user-defined>"), Some("windows-1252"));
        assert_eq!(name(b"<meta charset=bogus><meta charset=gbk>"), Some("GBK"));
        assert_eq!(name(b"<meta charset=utf-8"), None, "tag never closed");
        assert_eq!(name(b"<meta charset=\"utf-8"), None);
        assert_eq!(name(b"<"), None);
        assert_eq!(name(b"<meta "), None);
    }
}

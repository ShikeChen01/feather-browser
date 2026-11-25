//! "Prescan a byte stream to determine its encoding" from the HTML standard
//! (section 13.2.3.2): a look through the first bytes of a page for
//! `<meta charset>` or `<meta http-equiv="content-type">`, before any real
//! parsing has happened.

use crate::Encoding;

fn is_space(byte: u8) -> bool {
    matches!(byte, 0x09 | 0x0A | 0x0C | 0x0D | 0x20)
}

/// Elements that belong in `<head>`: seeing any other tag means the part of
/// the page where a declaration is expected is over.
const HEAD_TAGS: [&[u8]; 10] = [
    b"script",
    b"noscript",
    b"style",
    b"link",
    b"meta",
    b"object",
    b"title",
    b"base",
    b"head",
    b"html",
];

/// Returns the encoding a `<meta>` in `bytes` declares, if any: the
/// standard's algorithm over exactly the bytes given.
pub fn prescan(bytes: &[u8]) -> Option<&'static Encoding> {
    scan(bytes, usize::MAX)
}

/// As [`prescan`], but past the first `always` bytes the search goes on only
/// while the page is still in its head section. This is how Chromium bounds
/// the search: a declaration after a long comment or script in `<head>` is
/// found, the body of a large page is not searched.
pub fn prescan_head(bytes: &[u8], always: usize) -> Option<&'static Encoding> {
    scan(bytes, always)
}

fn scan(bytes: &[u8], always: usize) -> Option<&'static Encoding> {
    let mut at = 0;
    let mut in_head = true;
    while at < bytes.len() {
        if !in_head && at >= always {
            return None;
        }
        let rest = &bytes[at..];
        if rest.starts_with(b"<!--") {
            // To the '>' of the first "-->"; its dashes may be the comment's own.
            let end = find(&bytes[at + 2..], b"-->")?;
            at += 2 + end + 2;
        } else if is_meta_start(rest) {
            at += 5;
            if let Some(encoding) = meta(bytes, &mut at) {
                return Some(encoding);
            }
        } else if is_tag_start(rest) {
            let closing = rest[1] == b'/';
            let name_at = at + 1 + usize::from(closing);
            while at < bytes.len() && !is_space(bytes[at]) && bytes[at] != b'>' {
                at += 1;
            }
            let name = bytes[name_at..at].to_ascii_lowercase();
            let name = name.strip_suffix(b"/").unwrap_or(&name);
            in_head &= HEAD_TAGS.contains(&name) && !(closing && name == b"html");
            while attribute(bytes, &mut at).is_some() {}
        } else if rest.starts_with(b"<!") || rest.starts_with(b"</") || rest.starts_with(b"<?") {
            at += rest.iter().position(|&byte| byte == b'>')?;
        }
        at += 1;
    }
    None
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// `<meta` followed by a space or a slash, in any letter case.
fn is_meta_start(rest: &[u8]) -> bool {
    rest.len() >= 6
        && rest[0] == b'<'
        && rest[1..5].eq_ignore_ascii_case(b"meta")
        && (is_space(rest[5]) || rest[5] == b'/')
}

/// `<x` or `</x` where x is a letter.
fn is_tag_start(rest: &[u8]) -> bool {
    match rest {
        [b'<', b'/', letter, ..] | [b'<', letter, ..] => letter.is_ascii_alphabetic(),
        _ => false,
    }
}

/// Reads the attributes of a `<meta` whose name ends just before `*at`.
fn meta(bytes: &[u8], at: &mut usize) -> Option<&'static Encoding> {
    let mut seen: Vec<Vec<u8>> = Vec::new();
    let mut got_pragma = false;
    let mut need_pragma: Option<bool> = None;
    // Outer `None`: nothing declared yet. Inner `None`: an unknown label.
    let mut charset: Option<Option<&'static Encoding>> = None;

    while let Some((name, value)) = attribute(bytes, at) {
        if seen.contains(&name) {
            continue;
        }
        match name.as_slice() {
            b"http-equiv" => got_pragma |= value == b"content-type",
            b"content" => {
                if charset.is_none()
                    && let Some(encoding) = from_content(&value)
                {
                    charset = Some(Some(encoding));
                    need_pragma = Some(true);
                }
            }
            b"charset" => {
                charset = Some(Encoding::for_label_bytes(&value));
                need_pragma = Some(false);
            }
            _ => {}
        }
        seen.push(name);
    }

    if need_pragma? && !got_pragma {
        return None;
    }
    let encoding = charset??;
    // A page that this scan could read is not UTF-16, whatever it claims.
    Some(match encoding.name() {
        "UTF-16BE" | "UTF-16LE" => Encoding::utf8(),
        "x-user-defined" => Encoding::windows_1252(),
        _ => encoding,
    })
}

/// "Get an attribute": the next name and value at `*at`, both lower-cased.
/// `None` at the end of the tag or of the bytes.
fn attribute(bytes: &[u8], at: &mut usize) -> Option<(Vec<u8>, Vec<u8>)> {
    let byte = |at: usize| bytes.get(at).copied();
    while is_space(byte(*at)?) || byte(*at)? == b'/' {
        *at += 1;
    }
    if byte(*at)? == b'>' {
        return None;
    }
    let (mut name, mut value) = (Vec::new(), Vec::new());
    loop {
        match byte(*at)? {
            b'=' if !name.is_empty() => {
                *at += 1;
                break;
            }
            space if is_space(space) => {
                while is_space(byte(*at)?) {
                    *at += 1;
                }
                if byte(*at)? != b'=' {
                    return Some((name, value));
                }
                *at += 1;
                break;
            }
            b'/' | b'>' => return Some((name, value)),
            other => name.push(other.to_ascii_lowercase()),
        }
        *at += 1;
    }
    while is_space(byte(*at)?) {
        *at += 1;
    }
    match byte(*at)? {
        quote @ (b'"' | b'\'') => loop {
            *at += 1;
            let next = byte(*at)?;
            if next == quote {
                *at += 1;
                return Some((name, value));
            }
            value.push(next.to_ascii_lowercase());
        },
        b'>' => return Some((name, value)),
        other => {
            value.push(other.to_ascii_lowercase());
            *at += 1;
        }
    }
    loop {
        let next = byte(*at)?;
        if is_space(next) || next == b'>' {
            return Some((name, value));
        }
        value.push(next.to_ascii_lowercase());
        *at += 1;
    }
}

/// "Extracting a character encoding from a meta element": the `charset=`
/// inside a `content` value such as `text/html; charset=utf-8`.
fn from_content(value: &[u8]) -> Option<&'static Encoding> {
    let mut at = 0;
    loop {
        at += find(&value[at..].to_ascii_lowercase(), b"charset")? + 7;
        while value.get(at).is_some_and(|&byte| is_space(byte)) {
            at += 1;
        }
        if value.get(at) == Some(&b'=') {
            at += 1;
            break;
        }
    }
    while value.get(at).is_some_and(|&byte| is_space(byte)) {
        at += 1;
    }
    let rest = &value[at..];
    let label = match *rest.first()? {
        quote @ (b'"' | b'\'') => {
            let end = rest[1..].iter().position(|&byte| byte == quote)?;
            &rest[1..1 + end]
        }
        _ => {
            let end = rest
                .iter()
                .position(|&byte| is_space(byte) || byte == b';')
                .unwrap_or(rest.len());
            &rest[..end]
        }
    };
    Encoding::for_label_bytes(label)
}

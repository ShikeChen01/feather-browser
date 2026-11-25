//! Domain names: the URL Standard's domain parser (section 3.3) on top of
//! Unicode IDNA Compatibility Processing (UTS #46, nontransitional).

use crate::punycode;
use crate::unicode::{
    Bidi, Idna, Joining, Props, VIRAMA, combining_class, idna_status, is_nfc, nfc,
};

/// The Unicode version of the IDNA tables.
pub const UNICODE_VERSION: &str = crate::tables::UNICODE_VERSION;

const fn ascii_set(chars: &[u8]) -> u128 {
    let mut bits = 0;
    let mut i = 0;
    while i < chars.len() {
        bits |= 1 << chars[i];
        i += 1;
    }
    bits
}

const FORBIDDEN_HOST: u128 = ascii_set(b"\0\t\n\r #/:<>?@[\\]^|");
/// Forbidden host code points, all C0 controls, `%` and U+007F.
const FORBIDDEN_DOMAIN: u128 = FORBIDDEN_HOST | 0xFFFF_FFFF | ascii_set(b"%\x7F");

/// Whether `byte` is a forbidden host code point.
pub(crate) fn is_forbidden_host_byte(byte: u8) -> bool {
    byte < 0x80 && (FORBIDDEN_HOST >> byte) & 1 != 0
}

/// Whether `byte` is a forbidden domain code point.
pub(crate) fn is_forbidden_domain_byte(byte: u8) -> bool {
    byte < 0x80 && (FORBIDDEN_DOMAIN >> byte) & 1 != 0
}

/// The URL Standard's domain parser: turns a domain as typed into the ASCII
/// form stored in a URL, or `None` if it is not a usable domain.
///
/// With `be_strict` false (what the URL parser uses) an all-ASCII domain is
/// only lowercased, as browsers do; anything else goes through UTS #46
/// ToASCII with CheckBidi and CheckJoiners. With `be_strict` true the
/// result also obeys CheckHyphens, UseSTD3ASCIIRules and VerifyDnsLength,
/// which is what "is this a valid domain to register or type" means.
pub fn domain_to_ascii(domain: &str, be_strict: bool) -> Option<String> {
    if be_strict {
        return to_ascii(domain, true);
    }
    let result = if domain.is_ascii() {
        domain.to_ascii_lowercase()
    } else {
        to_ascii(domain, false)?
    };
    if result.is_empty() || result.bytes().any(is_forbidden_domain_byte) {
        return None;
    }
    Some(result)
}

/// The URL Standard's domain to Unicode: the form to show a person. Returns
/// the input unchanged if it does not pass UTS #46 processing.
pub fn domain_to_unicode(domain: &str) -> String {
    match process(domain, false) {
        Some(labels) => labels.join("."),
        None => domain.to_owned(),
    }
}

/// UTS #46 section 4.2, ToASCII.
fn to_ascii(domain: &str, strict: bool) -> Option<String> {
    let labels = process(domain, strict)?;
    let mut out = String::with_capacity(domain.len() + 8);
    for (i, label) in labels.iter().enumerate() {
        if i > 0 {
            out.push('.');
        }
        let start = out.len();
        if label.is_ascii() {
            out.push_str(label);
        } else {
            out.push_str("xn--");
            out.push_str(&punycode::encode(label)?);
        }
        // VerifyDnsLength: every label, the root label included, is 1 to 63.
        if strict && !(1..=63).contains(&(out.len() - start)) {
            return None;
        }
    }
    if strict && !(1..=253).contains(&out.len()) {
        return None;
    }
    Some(out)
}

/// UTS #46 section 4, Processing: map, normalize, break, convert and
/// validate. Returns the labels in Unicode form, or `None` if an error was
/// recorded. `strict` turns on CheckHyphens and UseSTD3ASCIIRules.
fn process(domain: &str, strict: bool) -> Option<Vec<String>> {
    // Step 1, Map. Disallowed code points stay in place and fail validation
    // later, after normalization has had its say.
    let mut mapped = String::with_capacity(domain.len());
    for c in domain.chars() {
        if matches!(c, 'a'..='z' | '0'..='9' | '-' | '.') {
            mapped.push(c);
            continue;
        }
        match idna_status(c) {
            Idna::Valid | Idna::Disallowed => mapped.push(c),
            Idna::Ignored => {}
            Idna::Mapped(replacement) => mapped.push_str(replacement),
            Idna::MappedChar(replacement) => mapped.push(replacement),
        }
    }
    // Step 2, Normalize.
    let normalized = nfc(&mapped);

    // Steps 3 and 4, Break and Convert/Validate.
    let mut labels: Vec<String> = Vec::new();
    for label in normalized.split('.') {
        if let Some(encoded) = label.strip_prefix("xn--") {
            if !label.is_ascii() {
                return None;
            }
            let decoded = punycode::decode(encoded)?;
            if decoded.is_empty() || decoded.is_ascii() {
                return None;
            }
            if !is_nfc(&decoded) || !is_valid_label(&decoded, strict) {
                return None;
            }
            labels.push(decoded);
        } else {
            if !is_valid_label(label, strict) {
                return None;
            }
            labels.push(label.to_owned());
        }
    }

    // CheckBidi: in a Bidi domain name every label obeys the Bidi rule.
    let is_bidi = labels.iter().any(|label| {
        !label.is_ascii()
            && label
                .chars()
                .any(|c| matches!(Props::of(c).bidi(), Bidi::R | Bidi::AL | Bidi::AN))
    });
    if is_bidi && !labels.iter().all(|label| satisfies_bidi_rule(label)) {
        return None;
    }
    Some(labels)
}

/// UTS #46 section 4.1, Validity Criteria, without the NFC check (criterion
/// 1, which only labels decoded from Punycode can fail) and without the
/// Bidi rule (criterion 9, which needs the whole domain).
fn is_valid_label(label: &str, strict: bool) -> bool {
    let Some(first) = label.chars().next() else {
        // The criteria are for non-empty labels.
        return true;
    };
    let bytes = label.as_bytes();
    if strict {
        // Criteria 2 and 3, CheckHyphens.
        if bytes.first() == Some(&b'-') || bytes.last() == Some(&b'-') {
            return false;
        }
        let mut chars = label.chars().skip(2);
        if chars.next() == Some('-') && chars.next() == Some('-') {
            return false;
        }
    } else if label.starts_with("xn--") {
        // Criterion 4.
        return false;
    }
    // Criterion 6.
    if !first.is_ascii() && Props::of(first).is_mark() {
        return false;
    }
    let mut has_joiner = false;
    for c in label.chars() {
        if matches!(c, 'a'..='z' | '0'..='9' | '-') {
            continue;
        }
        // Criterion 5.
        if c == '.' {
            return false;
        }
        // Criterion 7.
        if c.is_ascii() && strict {
            return false;
        }
        if idna_status(c) != Idna::Valid {
            return false;
        }
        has_joiner |= matches!(c, '\u{200C}' | '\u{200D}');
    }
    // Criterion 8, CheckJoiners.
    !has_joiner || satisfies_context_j(label)
}

/// The ContextJ rules of RFC 5892 appendix A.1 (ZERO WIDTH NON-JOINER) and
/// A.2 (ZERO WIDTH JOINER).
fn satisfies_context_j(label: &str) -> bool {
    let chars: Vec<char> = label.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if c != '\u{200C}' && c != '\u{200D}' {
            continue;
        }
        // If Canonical_Combining_Class(Before(cp)) .eq. Virama Then True;
        if i > 0 && combining_class(chars[i - 1]) == VIRAMA {
            continue;
        }
        if c == '\u{200D}' {
            return false;
        }
        // If RegExpMatch((Joining_Type:{L,D})(Joining_Type:T)*‌
        //     (Joining_Type:T)*(Joining_Type:{R,D})) Then True;
        let before = chars[..i]
            .iter()
            .rev()
            .map(|&c| Props::of(c).joining())
            .find(|&joining| joining != Joining::Transparent);
        if !matches!(before, Some(Joining::Left | Joining::Dual)) {
            return false;
        }
        let after = chars[i + 1..]
            .iter()
            .map(|&c| Props::of(c).joining())
            .find(|&joining| joining != Joining::Transparent);
        if !matches!(after, Some(Joining::Right | Joining::Dual)) {
            return false;
        }
    }
    true
}

/// The Bidi rule of RFC 5893 section 2, conditions 1 to 6.
fn satisfies_bidi_rule(label: &str) -> bool {
    let mut classes = label.chars().map(|c| Props::of(c).bidi());
    let Some(first) = classes.next() else {
        return true;
    };
    // 1. The first character must be a character with Bidi property L, R,
    //    or AL.
    let rtl = match first {
        Bidi::R | Bidi::AL => true,
        Bidi::L => false,
        _ => return false,
    };
    let mut last = first;
    let (mut has_en, mut has_an) = (false, false);
    for class in classes {
        match class {
            Bidi::Nsm => continue,
            Bidi::EN => has_en = true,
            Bidi::AN if rtl => has_an = true,
            Bidi::ES | Bidi::CS | Bidi::ET | Bidi::ON | Bidi::BN => {}
            // 2. In an RTL label, only R, AL, AN, EN, ES, CS, ET, ON, BN,
            //    or NSM are allowed.
            Bidi::R | Bidi::AL if rtl => {}
            // 5. In an LTR label, only L, EN, ES, CS, ET, ON, BN, or NSM
            //    are allowed.
            Bidi::L if !rtl => {}
            _ => return false,
        }
        last = class;
    }
    if rtl {
        // 3. The end is R, AL, EN, or AN, followed by zero or more NSM.
        // 4. If an EN is present, no AN may be present, and vice versa.
        matches!(last, Bidi::R | Bidi::AL | Bidi::EN | Bidi::AN) && !(has_en && has_an)
    } else {
        // 6. The end is L or EN, followed by zero or more NSM.
        matches!(last, Bidi::L | Bidi::EN)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loose(domain: &str) -> Option<String> {
        domain_to_ascii(domain, false)
    }

    #[test]
    fn ascii_is_only_lowercased() {
        assert_eq!(loose("EXAMPLE.com").as_deref(), Some("example.com"));
        // Not valid Punycode, but browsers pass ASCII through.
        assert_eq!(loose("xn--a").as_deref(), Some("xn--a"));
        assert_eq!(loose("a..b_c").as_deref(), Some("a..b_c"));
        assert_eq!(loose(""), None);
        assert_eq!(loose("a b"), None);
        assert_eq!(loose("a%b"), None);
    }

    #[test]
    fn mapping_and_punycode() {
        assert_eq!(loose("fa\u{DF}.de").as_deref(), Some("xn--fa-hia.de"));
        assert_eq!(loose("B\u{FC}cher.de").as_deref(), Some("xn--bcher-kva.de"));
        assert_eq!(
            loose("\u{65E5}\u{672C}\u{8A9E}\u{3002}\u{FF2A}\u{FF30}").as_deref(),
            { Some("xn--wgv71a119e.jp") }
        );
        assert_eq!(loose("a\u{AD}b").as_deref(), Some("ab"));
        assert_eq!(loose("=\u{338}").as_deref(), Some("xn--1ch"));
        // Punycode is validated when the domain is not all ASCII.
        assert_eq!(loose("xn--a.\u{DF}"), None);
        assert_eq!(loose("xn--u-ccb.\u{DF}"), None); // decodes to non-NFC
        assert_eq!(loose("xn--zca.\u{DF}").as_deref(), Some("xn--zca.xn--zca"));
        assert_eq!(loose("\u{FFFD}.com"), None);
        assert_eq!(loose("a\u{2488}com"), None);
    }

    #[test]
    fn joiners_and_bidi() {
        assert_eq!(loose("\u{200D}.example"), None);
        assert_eq!(
            loose("a\u{94D}\u{200C}b").as_deref(),
            Some("xn--ab-fsf604u")
        );
        assert_eq!(loose("a\u{200C}b"), None);
        assert_eq!(loose("\u{64A}a"), None);
        assert_eq!(loose("\u{5D0}.a1").as_deref(), Some("xn--4db.a1"));
        assert_eq!(loose("\u{5D0}.1a"), None);
        assert_eq!(loose("\u{627}1\u{661}"), None); // EN and AN together
    }

    #[test]
    fn strict() {
        let strict = |domain: &str| domain_to_ascii(domain, true);
        assert_eq!(strict("Example.COM").as_deref(), Some("example.com"));
        assert_eq!(strict("a_b.com"), None);
        assert_eq!(strict("-a.com"), None);
        assert_eq!(strict("ab--c.com"), None);
        assert_eq!(strict("example.com."), None);
        assert_eq!(strict(""), None);
        assert_eq!(strict(&"a".repeat(64)), None);
        assert_eq!(
            strict(&"a".repeat(63)).as_deref(),
            Some("a".repeat(63).as_str())
        );
        assert_eq!(strict("xn--a.com"), None);
        assert_eq!(strict("fa\u{DF}.de").as_deref(), Some("xn--fa-hia.de"));
    }

    #[test]
    fn to_unicode() {
        assert_eq!(domain_to_unicode("xn--fa-hia.de"), "fa\u{DF}.de");
        assert_eq!(domain_to_unicode("example.com"), "example.com");
        assert_eq!(domain_to_unicode("xn--a.com"), "xn--a.com");
    }

    /// Runs the Unicode Consortium's IdnaTestV2.txt when FEATHER_IDNA_TEST
    /// points at it: UTS #46 ToASCII with every flag on, and with the flags
    /// the URL Standard turns off.
    #[test]
    fn idna_test_v2_file() {
        let Ok(path) = std::env::var("FEATHER_IDNA_TEST") else {
            return;
        };
        let text = std::fs::read_to_string(&path).expect("IdnaTestV2.txt");
        let unescape = |field: &str| -> String {
            let mut out = String::new();
            let mut rest = field;
            while let Some(at) = rest.find('\\') {
                out.push_str(&rest[..at]);
                rest = &rest[at + 1..];
                let (hex, tail) = if let Some(braced) = rest.strip_prefix("x{") {
                    braced.split_once('}').unwrap()
                } else {
                    rest.strip_prefix('u').unwrap().split_at(4)
                };
                // The file has two lone surrogates, which a `&str` cannot
                // hold; a caller would have turned them into U+FFFD.
                let code_point = u32::from_str_radix(hex, 16).unwrap();
                out.push(char::from_u32(code_point).unwrap_or('\u{FFFD}'));
                rest = tail;
            }
            out.push_str(rest);
            if out == "\"\"" { String::new() } else { out }
        };
        let codes = |field: &str| -> Vec<String> {
            field
                .trim_matches(|c| c == '[' || c == ']')
                .split(',')
                .map(|code| code.trim().to_owned())
                .filter(|code| !code.is_empty())
                .collect()
        };
        let (mut lines, mut wrong) = (0, 0);
        for line in text.lines() {
            let line = line.split('#').next().unwrap().trim();
            if line.is_empty() {
                continue;
            }
            let fields: Vec<&str> = line.split(';').map(str::trim).collect();
            let source = unescape(fields[0]);
            let to_unicode = if fields[1].is_empty() {
                source.clone()
            } else {
                unescape(fields[1])
            };
            let unicode_status = codes(fields[2]);
            let expected = if fields[3].is_empty() {
                to_unicode
            } else {
                unescape(fields[3])
            };
            let status = if fields[4].is_empty() {
                unicode_status
            } else {
                codes(fields[4])
            };
            lines += 1;

            let strict = to_ascii(&source, true);
            let want_strict = status.is_empty().then_some(expected.clone());
            let relaxed = ["A4_1", "A4_2", "V2", "V3", "U1"];
            let loose_ok = status.iter().all(|code| relaxed.contains(&code.as_str()));
            let loose = to_ascii(&source, false);
            // The file gives the converted string even when one of the
            // relaxed checks fails, so it can be compared in both cases.
            let loose_matches = match (&loose, loose_ok) {
                (None, false) => true,
                (Some(got), true) => *got == expected,
                _ => false,
            };
            if strict != want_strict || !loose_matches {
                wrong += 1;
                eprintln!("{line}\n  strict {strict:?} loose {loose:?}");
            }
        }
        eprintln!("IdnaTestV2.txt: {} of {lines} lines pass", lines - wrong);
        assert_eq!(wrong, 0);
    }
}

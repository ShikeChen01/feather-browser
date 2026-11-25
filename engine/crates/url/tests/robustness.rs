//! No input may panic, and whatever parses must be internally consistent.
//!
//!     cargo test -p feather-url --target-dir target/url --test robustness

mod suites;

use feather_url::{HostKind, Url, domain_to_ascii, domain_to_unicode, form_urlencoded, percent};

/// Checks that hold for every URL the parser returns.
fn check_invariants(url: &Url) {
    let href = url.href();
    assert!(href.is_ascii(), "not ASCII: {href:?}");

    // The components put back together are the serialisation.
    let mut rebuilt = String::new();
    rebuilt.push_str(url.protocol());
    if url.has_host() {
        rebuilt.push_str("//");
        if !url.username().is_empty() || !url.password().is_empty() {
            rebuilt.push_str(url.username());
            if !url.password().is_empty() {
                rebuilt.push(':');
                rebuilt.push_str(url.password());
            }
            rebuilt.push('@');
        }
        rebuilt.push_str(url.host());
    } else if !url.has_opaque_path() && url.pathname().starts_with("//") {
        rebuilt.push_str("/.");
    }
    rebuilt.push_str(url.pathname());
    if let Some(query) = url.query() {
        rebuilt.push('?');
        rebuilt.push_str(query);
    }
    if let Some(fragment) = url.fragment() {
        rebuilt.push('#');
        rebuilt.push_str(fragment);
    }
    assert_eq!(rebuilt, href, "components do not add up");

    assert_eq!(url.protocol(), format!("{}:", url.scheme()));
    assert_eq!(url.has_host(), url.host_kind() != HostKind::None);
    assert_eq!(
        url.hostname().is_empty(),
        matches!(url.host_kind(), HostKind::None | HostKind::Empty)
    );
    match url.port_number() {
        Some(port) => {
            assert_eq!(url.port(), port.to_string());
            assert_eq!(url.host(), format!("{}:{port}", url.hostname()));
            assert_eq!(url.port_or_default(), Some(port));
        }
        None => {
            assert_eq!(url.port(), "");
            assert_eq!(url.host(), url.hostname());
        }
    }
    if url.is_special() {
        assert!(!url.has_opaque_path() && url.has_host() && url.pathname().starts_with('/'));
    }
    assert_eq!(
        url.search().len() > 1,
        url.query().is_some_and(|query| !query.is_empty())
    );
    assert_eq!(
        url.hash().len() > 1,
        url.fragment().is_some_and(|fragment| !fragment.is_empty())
    );
    assert!(href.starts_with(url.href_without_fragment()));
    let _ = url.origin();
    let _ = url.query_pairs();

    // Parsing the serialisation gives the same URL back.
    match Url::parse(href, None) {
        Ok(again) => {
            assert_eq!(again.href(), href, "not idempotent");
            assert_eq!(
                again.host_kind(),
                url.host_kind(),
                "host kind changed for {href:?}"
            );
            assert_eq!(again.has_opaque_path(), url.has_opaque_path(), "{href:?}");
        }
        Err(error) => panic!("{href:?} does not parse again: {error}"),
    }
}

fn parse_and_check(input: &str, base: Option<&Url>) -> Option<Url> {
    let url = Url::parse(input, base).ok()?;
    check_invariants(&url);
    Some(url)
}

const SETTERS: [&str; 10] = [
    "href", "protocol", "username", "password", "host", "hostname", "port", "pathname", "search",
    "hash",
];

/// A small deterministic generator (xorshift64*), so failures reproduce.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len())]
    }
}

#[test]
fn suite_inputs_whole_and_truncated() {
    let mut parsed = 0usize;
    for (input, base) in suites::every_input() {
        let base = base.and_then(|base| parse_and_check(&base, None));
        parsed += usize::from(parse_and_check(&input, base.as_ref()).is_some());
        // Every prefix and every suffix that starts on a char boundary.
        for (at, _) in input.char_indices() {
            parse_and_check(&input[..at], base.as_ref());
            parse_and_check(&input[at..], base.as_ref());
            parse_and_check(&input[..at], None);
        }
    }
    assert!(parsed > 2000, "only {parsed} suite inputs parsed");
}

#[test]
fn suite_setters_with_truncated_values() {
    for (_, href, value) in suites::every_setter_case() {
        let Some(url) = parse_and_check(&href, None) else {
            continue;
        };
        for property in SETTERS {
            for (at, _) in value.char_indices().chain([(value.len(), ' ')]) {
                let mut changed = url.clone();
                suites::apply_setter(&mut changed, property, &value[..at]);
                check_invariants(&changed);
            }
        }
    }
}

/// Pieces that steer the parser into every state, and Unicode that is
/// awkward for IDNA, normalization and percent-encoding. (A `&str` cannot
/// hold a lone surrogate, so the nearest code points stand in.)
const PIECES: [&str; 96] = [
    "http",
    "https",
    "file",
    "ws",
    "wss",
    "ftp",
    "blob",
    "data",
    "mailto",
    "javascript",
    "about",
    "web+demo",
    "x",
    ":",
    ":",
    "/",
    "/",
    "//",
    "///",
    "\\",
    "\\\\",
    "?",
    "#",
    "@",
    "@",
    "[",
    "]",
    "[::1]",
    "[1:2:3:4:5:6:7:8]",
    "[::ffff:1.2.3.4]",
    "::",
    ".",
    "..",
    "../",
    "./",
    "%2e",
    "%2E%2e",
    "%",
    "%4",
    "%41",
    "%zz",
    "%00",
    "%80",
    "%ff",
    "%C3%9F",
    "%E2%80%8D",
    " ",
    "\t",
    "\n",
    "\r",
    "\0",
    "\u{1F}",
    "\u{7F}",
    "\u{80}",
    "\u{A0}",
    "\u{AD}",
    "a",
    "b",
    "C|",
    "c:",
    "z",
    "0",
    "1",
    "9",
    "0x",
    "0xFF",
    "08",
    "255",
    "256",
    "4294967296",
    "65535",
    "65536",
    "80",
    "443",
    "xn--",
    "xn--a",
    "xn--zca",
    "XN--FA-HIA",
    "localhost",
    "example.com",
    "\u{DF}",
    "\u{130}",
    "\u{300}",
    "\u{338}",
    "\u{5D0}",
    "\u{627}",
    "\u{660}",
    "\u{94D}",
    "\u{200C}",
    "\u{200D}",
    "\u{3002}",
    "\u{FF0E}",
    "\u{2488}",
    "\u{AC00}",
    "\u{1100}\u{1161}",
    "\u{D7FF}\u{E000}",
];

const ODD: [&str; 12] = [
    "\u{FDD0}",
    "\u{FFFD}",
    "\u{FFFE}",
    "\u{FFFF}",
    "\u{10000}",
    "\u{1F600}",
    "\u{2F868}",
    "\u{3D000}",
    "\u{E0001}",
    "\u{10FFFF}",
    "\u{202E}",
    "\u{FEFF}",
];

const BASES: [&str; 12] = [
    "http://example.org/a/b?c#d",
    "https://user:pass@example.org:8443/a/b/",
    "file:///C:/dir/file",
    "file://host/share/",
    "file:///",
    "ws://example.org",
    "mailto:someone@example.org?subject=x",
    "data:text/plain,hello#frag",
    "web+demo://host:1/path/",
    "web+demo:/.//path/..//x",
    "web+demo:///x",
    "blob:https://example.org/uuid",
];

fn random_text(random: &mut Random, pieces: usize) -> String {
    let mut text = String::new();
    for _ in 0..pieces {
        if random.below(16) == 0 {
            text.push_str(random.pick(&ODD));
        } else if random.below(24) == 0 {
            // Any scalar value at all.
            let code_point = random.below(0x11_0000) as u32;
            text.push(char::from_u32(code_point).unwrap_or('\u{FFFD}'));
        } else {
            text.push_str(random.pick(&PIECES));
        }
    }
    text
}

#[test]
fn pseudo_random_strings() {
    let bases: Vec<Url> = BASES
        .iter()
        .map(|base| parse_and_check(base, None).expect("bases parse"))
        .collect();
    let mut random = Random(0x9E37_79B9_7F4A_7C15);
    let mut parsed = 0usize;
    for round in 0..150_000 {
        let pieces = 1 + random.below(12);
        let text = random_text(&mut random, pieces);
        let base = (round % 3 != 0).then(|| &bases[random.below(bases.len())]);
        if let Some(mut url) = parse_and_check(&text, base) {
            parsed += 1;
            let property = random.pick(&SETTERS);
            let pieces = random.below(6);
            let value = random_text(&mut random, pieces);
            suites::apply_setter(&mut url, property, &value);
            check_invariants(&url);
        }
        // The pieces below the URL parser, on their own.
        let _ = domain_to_ascii(&text, round % 2 == 0);
        let _ = domain_to_unicode(&text);
        let _ = form_urlencoded::parse(text.as_bytes());
        let _ = percent::decode(text.as_bytes());
        let _ = percent::encode(&text, percent::COMPONENT);
    }
    assert!(parsed > 20_000, "only {parsed} random strings parsed");
}

/// Hosts built from pieces only, so that most rounds get past the host
/// parser's first check and into IDNA, IPv4 or IPv6.
#[test]
fn pseudo_random_hosts() {
    const HOST_PIECES: [&str; 40] = [
        "a",
        "b",
        "z",
        "0",
        "1",
        "9",
        "-",
        "--",
        ".",
        ".",
        "xn--",
        "xn--zca",
        "xn--a",
        "xn--0",
        "0x",
        "f",
        "255",
        "256",
        "%2e",
        "%41",
        "[",
        "]",
        ":",
        "::",
        "1.2.3.4",
        "\u{DF}",
        "\u{E9}",
        "e\u{301}",
        "\u{5D0}",
        "\u{627}",
        "\u{661}",
        "\u{94D}",
        "\u{200C}",
        "\u{200D}",
        "\u{3002}",
        "\u{AD}",
        "\u{300}",
        "\u{4E00}",
        "\u{1F600}",
        "A",
    ];
    let mut random = Random(0xD1B5_4A32_D192_ED03);
    let mut parsed = 0usize;
    for _ in 0..150_000 {
        let mut host = String::new();
        for _ in 0..1 + random.below(8) {
            host.push_str(random.pick(&HOST_PIECES));
        }
        for scheme in ["https", "web+demo", "file"] {
            parsed += usize::from(parse_and_check(&format!("{scheme}://{host}/p"), None).is_some());
        }
        if let Some(ascii) = domain_to_ascii(&host, false) {
            // What comes out is stable: it is ASCII, so it is only lowercased.
            assert_eq!(
                domain_to_ascii(&ascii, false).as_deref(),
                Some(ascii.as_str()),
                "{host:?}"
            );
        }
        let _ = domain_to_ascii(&host, true);
        let _ = domain_to_unicode(&host);
    }
    assert!(parsed > 50_000, "only {parsed} random hosts parsed");
}

/// Sizes at which anything quadratic would take minutes: every component
/// in turn is tens of thousands of code points long.
#[test]
fn long_inputs() {
    let base = Url::parse("http://example.org/a/b/c/d/e/f/g?q#f", None).unwrap();
    let file_base = Url::parse("file:///C:/a/b/c", None).unwrap();
    let n = 60_000;

    // Thousands of dot segments, from several starting points.
    for unit in [
        "../", "./", "..\\", "%2e%2E/", "a/../", "../a/", "/..", "//",
    ] {
        let reference = unit.repeat(n / unit.len());
        for base in [&base, &file_base] {
            parse_and_check(&reference, Some(base));
        }
        parse_and_check(&format!("http://h/{reference}"), None);
        parse_and_check(&format!("file:///{reference}"), None);
        parse_and_check(&format!("web+demo:/{reference}"), None);
    }
    assert_eq!(
        base.join(&"../".repeat(n)).unwrap().href(),
        "http://example.org/"
    );
    assert_eq!(
        file_base.join(&"../".repeat(n)).unwrap().href(),
        "file:///C:/"
    );

    // One very long component each.
    let a = "a".repeat(n);
    let e_acute = "\u{E9}".repeat(n);
    let emoji = "\u{1F600}".repeat(n / 4);
    for filler in [
        &a,
        &e_acute,
        &emoji,
        &"%".repeat(n),
        &" ".repeat(n),
        &"%41".repeat(n / 3),
    ] {
        for template in [
            "http://{}/",
            "http://h/{}",
            "http://h/?{}",
            "http://h/#{}",
            "http://{}@h/",
            "http://u:{}@h/",
            "http://h:{}/",
            "web+demo://{}/",
            "web+demo:{}",
            "{}://h/",
            "{}",
            "file://{}/",
            "blob:{}",
        ] {
            parse_and_check(&template.replace("{}", filler), Some(&base));
        }
    }

    // Long hosts: many labels, many numbers, one huge label of each kind.
    let distinct: String = (0..n as u32)
        .filter_map(|i| char::from_u32(0x4E00 + i % 20_000))
        .collect();
    let marks = format!("a{}", "\u{301}\u{323}".repeat(n / 2));
    let joiners = format!("\u{628}{}", "\u{94D}\u{200C}\u{628}".repeat(n / 3));
    let rtl = "\u{5D0}".repeat(n);
    let hangul = "\u{1100}\u{1161}\u{11A8}".repeat(n / 3);
    let puny = format!("xn--{}", "a".repeat(n));
    let hosts = [
        "a.".repeat(n),
        "1.".repeat(n),
        "0x1.".repeat(n / 4),
        "\u{E9}.".repeat(n),
        "xn--zca.".repeat(n / 8),
        "\u{3002}".repeat(n),
        "9".repeat(n),
        "0".repeat(n),
        format!("[{}]", "1:".repeat(n)),
        format!("[{}]", ":".repeat(n)),
        format!("[::{}]", "1.".repeat(n)),
        "[".repeat(n),
        "@".repeat(n),
        ":".repeat(n),
        "a@".repeat(n),
        "a:".repeat(n),
        distinct,
        marks,
        joiners,
        rtl,
        hangul,
        puny,
    ];
    for host in &hosts {
        for scheme in ["http", "web+demo", "file"] {
            parse_and_check(&format!("{scheme}://{host}/"), None);
        }
        let _ = domain_to_ascii(host, false);
        let _ = domain_to_ascii(host, true);
        let _ = domain_to_unicode(host);
    }

    // A long label of distinct code points makes it through, and back.
    let long_label: String = (0..5_000u32)
        .filter_map(|i| char::from_u32(0x4E00 + i))
        .collect();
    let ascii = domain_to_ascii(&long_label, false).expect("5000 ideographs are a domain");
    assert!(ascii.starts_with("xn--") && ascii.is_ascii());
    assert_eq!(domain_to_unicode(&ascii), long_label);

    // Setters with long values.
    let mut url = base.clone();
    for property in SETTERS {
        for value in [
            &a,
            &e_acute,
            &"../".repeat(n / 3),
            &"@".repeat(n),
            &":".repeat(n),
        ] {
            suites::apply_setter(&mut url, property, value);
            check_invariants(&url);
        }
    }
}

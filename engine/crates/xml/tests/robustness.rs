//! "Never panic on input": every file of the W3C suite, prefixes of them
//! and of the `.xht` pages, pseudo-random markup, nesting far deeper than
//! any call stack, and documents built to expand without end.
//!
//! A panic anywhere fails the test. Beyond that the tests check what must
//! hold for any input at all: the options that only add errors only add
//! errors, the error position is inside the text, and a prefix of a
//! document is accepted only if it is the whole root element.
//!
//! Prefixes are sampled so that the tests stay quick in a debug build. Set
//! `FEATHER_XML_EXHAUSTIVE=1` to cut at every character boundary instead
//! (run that with `--release`; the README says how long it takes).

mod support;

use std::time::Instant;

use feather_dom::Document;
use feather_xml::{ParseOptions, parse_document_with};

fn exhaustive() -> bool {
    std::env::var_os("FEATHER_XML_EXHAUSTIVE").is_some_and(|v| v != "0")
}

/// Walks the whole tree, through the serializer and through the harness's
/// own walkers.
fn touch(doc: &Document) {
    std::hint::black_box(doc.outer_html(doc.root()).len());
    std::hint::black_box(support::canonical_form(doc).len());
}

const VARIANTS: [ParseOptions; 4] = [
    // The default.
    ParseOptions {
        namespaces: true,
        strict_entities: false,
        max_entity_expansion: 10_000_000,
        max_entity_depth: 32,
        max_element_depth: usize::MAX,
    },
    ParseOptions {
        namespaces: false,
        strict_entities: false,
        max_entity_expansion: 10_000_000,
        max_entity_depth: 32,
        max_element_depth: usize::MAX,
    },
    ParseOptions {
        namespaces: true,
        strict_entities: true,
        max_entity_expansion: 10_000_000,
        max_entity_depth: 32,
        max_element_depth: usize::MAX,
    },
    // Limits small enough to be met.
    ParseOptions {
        namespaces: true,
        strict_entities: false,
        max_entity_expansion: 64,
        max_entity_depth: 2,
        max_element_depth: 4,
    },
];

/// Parses `input` under every variant and checks what holds for any input.
/// Returns whether the default options accept it.
fn parse_everything(input: &str) -> bool {
    assert_eq!(VARIANTS[0], ParseOptions::default());
    let lines = input.split('\n').count() + input.matches('\r').count();
    let mut accepted = [false; VARIANTS.len()];
    for (i, options) in VARIANTS.iter().enumerate() {
        let parsed = parse_document_with(input, options);
        touch(&parsed.document);
        match &parsed.error {
            None => accepted[i] = true,
            Some(error) => {
                assert!(!error.message.is_empty());
                assert!(error.line >= 1 && error.column >= 1, "{error}");
                assert!(
                    error.line as usize <= lines,
                    "{error}: the text has {lines} lines"
                );
            }
        }
    }
    // Each of the other variants only adds errors to one that accepts.
    assert!(!accepted[0] || accepted[1], "accepted with namespaces only");
    assert!(
        !accepted[2] || accepted[0],
        "accepted with strict entities only"
    );
    assert!(
        !accepted[3] || accepted[0],
        "accepted with small limits only"
    );
    accepted[0]
}

/// The byte offsets to cut `text` at: every character boundary if there
/// are no more than `budget` of them, else `budget` of them, evenly
/// spread.
fn cuts(text: &str, budget: usize) -> Vec<usize> {
    let all: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
    if all.len() <= budget {
        return all;
    }
    (0..budget).map(|k| all[k * all.len() / budget]).collect()
}

/// Parses prefixes of `text`. If the whole text is a well-formed document
/// then a prefix is one only if it has the whole root element: nothing may
/// be accepted that was cut short.
fn truncate(text: &str, budget: usize, name: &str) -> usize {
    let whole = parse_document_with(text, &ParseOptions::default());
    let whole_form = whole
        .error
        .is_none()
        .then(|| support::canonical_form(&whole.document));
    let points = cuts(text, budget);
    for &cut in &points {
        let prefix = &text[..cut];
        let parsed = parse_document_with(prefix, &ParseOptions::default());
        let form = support::canonical_form(&parsed.document);
        if let (None, Some(whole_form)) = (&parsed.error, &whole_form) {
            assert!(
                whole_form.starts_with(&form),
                "{name}: accepted when cut at byte {cut}"
            );
        }
        // A cut may leave a lone CR, half an entity reference, an open
        // DOCTYPE declaration: all of them with namespaces off as well.
        let plain = parse_document_with(prefix, &VARIANTS[1]);
        assert!(
            parsed.error.is_some() || plain.error.is_none(),
            "{name}: {cut}"
        );
    }
    points.len()
}

fn read_lossy(path: &std::path::Path) -> String {
    let bytes = std::fs::read(path).unwrap_or_default();
    match support::decode(&bytes) {
        Ok(text) => text,
        // What a lenient loader would hand over.
        Err(_) => String::from_utf8_lossy(&bytes).into_owned(),
    }
}

/// Every file of the suite, whatever it is: documents, external entities,
/// DTDs, expected outputs, catalogues, and a few images.
fn suite_files() -> Option<Vec<std::path::PathBuf>> {
    Some(support::all_files(&support::xmlconf_dir()?))
}

#[test]
fn every_suite_file() {
    let Some(files) = suite_files() else {
        eprintln!("skipped: the W3C XML Conformance Test Suite is not there (see the README)");
        return;
    };
    assert!(files.len() > 3000, "{} files", files.len());
    let mut accepted = 0;
    for path in &files {
        let bytes = std::fs::read(path).unwrap_or_default();
        // As the loader decodes it, as a lenient loader would, and as
        // Latin-1 (so that every byte value reaches the parser).
        accepted += usize::from(parse_everything(&read_lossy(path)));
        parse_everything(&String::from_utf8_lossy(&bytes));
        parse_everything(&bytes.iter().map(|&b| b as char).collect::<String>());
    }
    eprintln!(
        "{} suite files, {accepted} of them well-formed documents",
        files.len()
    );
}

#[test]
fn truncated_suite_files() {
    let Some(files) = suite_files() else {
        eprintln!("skipped: the W3C XML Conformance Test Suite is not there (see the README)");
        return;
    };
    let started = Instant::now();
    let (mut prefixes, mut whole) = (0usize, 0usize);
    for path in &files {
        let text = read_lossy(path);
        // Every character boundary of the files up to 600 bytes and 48
        // places in the longer ones; when exhaustive, every boundary of
        // the files up to 64 KiB.
        let every = text.len() <= if exhaustive() { 65_536 } else { 600 };
        whole += usize::from(every);
        let budget = if every { usize::MAX } else { 48 };
        prefixes += truncate(&text, budget, &path.to_string_lossy());
    }
    eprintln!(
        "{prefixes} prefixes of {} suite files ({whole} of them cut at every character) in {:.1?}",
        files.len(),
        started.elapsed()
    );
}

#[test]
fn truncated_pages() {
    let Some(dir) = support::css2_dir() else {
        eprintln!("skipped: conformance/wpt-css2 is not there");
        return;
    };
    let started = Instant::now();
    let files = support::files_under(&dir, "xht");
    let mut prefixes = 0usize;
    let mut pages = 0usize;
    for (i, path) in files.iter().enumerate() {
        // Every page at 12 places, every 40th at 400; every page at every
        // character boundary when exhaustive.
        let budget = match i % 40 {
            _ if exhaustive() => usize::MAX,
            0 => 400,
            _ => 12,
        };
        prefixes += truncate(&read_lossy(path), budget, &path.to_string_lossy());
        pages += 1;
    }
    eprintln!(
        "{prefixes} prefixes of {pages} pages in {:.1?}",
        started.elapsed()
    );
}

/// xorshift64*: the same strings on every run.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() >> 33) as usize % n.max(1)
    }
}

/// What XML is made of, and what it must not contain.
const PIECES: &[&str] = &[
    "<",
    ">",
    "</",
    "/>",
    "<a",
    "<b",
    "</a>",
    "</b>",
    "<a>",
    "<b>",
    "<c/>",
    "a",
    "b",
    "x",
    "=",
    "\"",
    "'",
    " ",
    "\n",
    "\r",
    "\t",
    "&",
    ";",
    "#",
    "&#",
    "&#x",
    "&amp;",
    "&lt;",
    "&e;",
    "&f;",
    "&nbsp;",
    "%",
    "%p;",
    "%q;",
    "0",
    "9",
    "A",
    "<!--",
    "-->",
    "--",
    "-",
    "<![CDATA[",
    "]]>",
    "]",
    "[",
    "<?",
    "?>",
    "<?xml",
    "<?xml version='1.0'?>",
    " version='1.0'",
    " encoding='UTF-8'",
    " standalone='yes'",
    "<!DOCTYPE",
    "<!DOCTYPE a [",
    "]>",
    "<!ENTITY",
    "<!ENTITY e '",
    "<!ENTITY % p '",
    "<!ENTITY f \"",
    "<!ELEMENT",
    "<!ATTLIST",
    "<!ATTLIST a b CDATA '",
    "<!NOTATION",
    "<![INCLUDE[",
    "<![IGNORE[",
    " SYSTEM 's'",
    " PUBLIC 'p' 's'",
    " PUBLIC \"-//W3C//DTD XHTML 1.0 Strict//EN\" 's'",
    " NDATA n",
    "#PCDATA",
    "(",
    ")",
    "|",
    ",",
    "*",
    "+",
    "?",
    " CDATA ",
    " ID ",
    " NMTOKENS ",
    "#IMPLIED",
    "#REQUIRED",
    "#FIXED",
    "EMPTY",
    "ANY",
    " xmlns='urn:a'",
    " xmlns=''",
    " xmlns:p='urn:p'",
    " xmlns:p=''",
    " xmlns:xml='x'",
    " xmlns:xmlns='x'",
    "p:",
    "xml:",
    "xmlns:",
    ":",
    " xml:lang='en'",
    " b='1'",
    " p:b='2'",
    "template",
    " xmlns='http://www.w3.org/1999/xhtml'",
    "<template>",
    "</template>",
    "&#38;",
    "&#60;",
    "&#37;",
    "&#0;",
    "&#xD800;",
    "&#x10FFFF;",
    "&#x110000;",
    "\u{0}",
    "\u{1}",
    "\u{b}",
    "\u{7f}",
    "\u{85}",
    "\u{a0}",
    "é",
    "\u{300}",
    "\u{37e}",
    "\u{2028}",
    "\u{d7ff}",
    "\u{e000}",
    "\u{fffd}",
    "\u{fffe}",
    "\u{ffff}",
    "\u{feff}",
    "\u{10000}",
    "\u{1f600}",
    "\u{10ffff}",
    "·",
    "名",
];

const SEEDS: &[&str] = &[
    "<?xml version='1.0' encoding='UTF-8' standalone='no'?>\n<!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.0 Strict//EN\" \"http://www.w3.org/TR/xhtml1/DTD/xhtml1-strict.dtd\">\n<html xmlns='http://www.w3.org/1999/xhtml' xml:lang='en'><head><title>T &amp; t&nbsp;</title><style type='text/css'><![CDATA[ p > a { color: green } ]]></style></head><body class=\"a b\"><p>one<br/>two</p><!-- c --><?pi d?><template><i/></template></body></html>\n",
    "<!DOCTYPE a [\n<!ELEMENT a (#PCDATA|b)*>\n<!ATTLIST a x CDATA 'd&e;' y NMTOKENS #IMPLIED xmlns:p CDATA 'urn:p'>\n<!ENTITY e 'E<b>&f;</b>'>\n<!ENTITY f '&#38;#60;&#38;amp;'>\n<!ENTITY % p '<!ENTITY g \"G\">'>\n%p;\n<!NOTATION n SYSTEM 'n'>\n<!ENTITY u SYSTEM 'u' NDATA n>\n<!-- c --><?pi d?>\n]>\n<a y=' 1  2 '>&e;&g;<p:b p:c='&lt;'/>]]&gt;</a>\n<!-- end -->",
    "<!DOCTYPE a [<!ENTITY % p '<![INCLUDE[<!ENTITY e \"v\"><![IGNORE[<![x]]>]]>]]>'>%p;<!ENTITY % q SYSTEM 'q'>%q;<!ENTITY late 'l'>]><a>&e;&late;&unknown;</a>",
    "<svg xmlns='http://www.w3.org/2000/svg' xmlns:xlink='http://www.w3.org/1999/xlink'><a xlink:href='#x'><text>t</text></a><m:math xmlns:m='http://www.w3.org/1998/Math/MathML'><m:mi>x</m:mi></m:math></svg>",
];

#[test]
fn pseudo_random_strings() {
    let rounds = if exhaustive() { 400_000 } else { 30_000 };
    let mut random = Random(0x9E37_79B9_7F4A_7C15);
    let mut accepted = 0usize;
    let mut text = String::new();
    for round in 0..rounds {
        text.clear();
        match round % 4 {
            // Pieces in any order.
            0 | 1 => {
                for _ in 0..random.below(40) + 1 {
                    text.push_str(PIECES[random.below(PIECES.len())]);
                }
            }
            // A document with pieces put in, taken out, or repeated.
            2 => {
                text.push_str(SEEDS[random.below(SEEDS.len())]);
                for _ in 0..random.below(4) + 1 {
                    let boundaries: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
                    let at = boundaries[random.below(boundaries.len())];
                    match random.below(3) {
                        0 => text.insert_str(at, PIECES[random.below(PIECES.len())]),
                        1 => {
                            let end = (at + random.below(40)).min(text.len());
                            let end = (end..=text.len())
                                .find(|&i| text.is_char_boundary(i))
                                .unwrap_or(text.len());
                            text.replace_range(at..end, "");
                        }
                        _ => {
                            let piece = text[at..]
                                .chars()
                                .take(random.below(30))
                                .collect::<String>();
                            text.insert_str(at, &piece);
                        }
                    }
                }
            }
            // Any characters at all.
            _ => {
                for _ in 0..random.below(60) {
                    let c = match random.below(4) {
                        0 => random.below(0x80) as u32,
                        1 => random.below(0x800) as u32,
                        2 => random.below(0x1_0000) as u32,
                        _ => random.below(0x11_0000) as u32,
                    };
                    text.push(char::from_u32(c).unwrap_or('<'));
                }
            }
        }
        accepted += usize::from(parse_everything(&text));
    }
    eprintln!("{rounds} strings, {accepted} of them well-formed documents");
    // The generator is no use if it never makes a document.
    assert!(accepted > rounds / 200, "{accepted}");
}

#[test]
fn deep_nesting() {
    const DEPTH: usize = 500_000;
    // Elements: closed, left open, and with a namespace declaration each.
    let open = "<a>".repeat(DEPTH);
    let closed = format!("{open}{}", "</a>".repeat(DEPTH));
    let parsed = parse_document_with(&closed, &ParseOptions::default());
    assert!(parsed.error.is_none());
    touch(&parsed.document);
    drop(parsed);
    let parsed = parse_document_with(&open, &ParseOptions::default());
    let error = parsed.error.as_ref().expect("an error");
    assert_eq!(
        (error.line as usize, error.column as usize),
        (1, 3 * DEPTH + 1)
    );
    touch(&parsed.document);
    drop(parsed);
    let declared = format!(
        "{}{}",
        "<p:a xmlns:p='urn:p' xmlns='urn:d'>".repeat(DEPTH / 10),
        "</p:a>".repeat(DEPTH / 10)
    );
    assert!(
        parse_document_with(&declared, &ParseOptions::default())
            .error
            .is_none()
    );
    // End tags with nothing open, and one element opened again and again.
    assert!(
        parse_document_with(&"</a>".repeat(DEPTH), &ParseOptions::default())
            .error
            .is_some()
    );
    let siblings = format!("<r>{}</r>", "<a/>".repeat(DEPTH));
    assert!(
        parse_document_with(&siblings, &ParseOptions::default())
            .error
            .is_none()
    );
    // HTML templates, each of which holds a fragment.
    let templates = format!(
        "<html xmlns='http://www.w3.org/1999/xhtml'>{}{}</html>",
        "<template>".repeat(DEPTH / 10),
        "</template>".repeat(DEPTH / 10)
    );
    let parsed = parse_document_with(&templates, &ParseOptions::default());
    assert!(parsed.error.is_none());
    std::hint::black_box(support::canonical_form(&parsed.document).len());

    // Content models, conditional sections and ignored sections.
    let model = format!(
        "<!DOCTYPE a [<!ELEMENT a {}b{}>]><a/>",
        "(".repeat(DEPTH),
        ")".repeat(DEPTH)
    );
    assert!(
        parse_document_with(&model, &ParseOptions::default())
            .error
            .is_none()
    );
    let unbalanced = format!("<!DOCTYPE a [<!ELEMENT a {}b>]><a/>", "(".repeat(DEPTH));
    assert!(
        parse_document_with(&unbalanced, &ParseOptions::default())
            .error
            .is_some()
    );
    for keyword in ["INCLUDE", "IGNORE"] {
        let sections = format!(
            "<!DOCTYPE a [<!ENTITY % p '{}{}'>%p;]><a/>",
            format!("<![{keyword}[").repeat(DEPTH / 10),
            "]]>".repeat(DEPTH / 10)
        );
        let parsed = parse_document_with(&sections, &ParseOptions::default());
        assert!(parsed.error.is_none(), "{keyword}: {:?}", parsed.error);
        let open = format!(
            "<!DOCTYPE a [<!ENTITY % p '{}'>%p;]><a/>",
            format!("<![{keyword}[").repeat(DEPTH / 10)
        );
        assert!(
            parse_document_with(&open, &ParseOptions::default())
                .error
                .is_some()
        );
    }

    // Entities: the one thing the parser follows by recursion, and so the
    // one thing with a depth it will not go beyond, whatever the options.
    // At that depth it must fit in a small stack: 256 KiB here, a quarter
    // of a Windows main thread's.
    let deepest = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let unlimited = ParseOptions {
                max_entity_depth: usize::MAX,
                max_entity_expansion: usize::MAX,
                ..ParseOptions::default()
            };
            for chain in [50, 64, 65, 5000] {
                let mut general =
                    String::from("<!DOCTYPE a [<!ENTITY e0 '<b c=\"d\">x</b>'><!ENTITY v0 'x'>");
                let mut parameter = String::from("<!DOCTYPE a [<!ENTITY % p0 '<!-- x -->'>");
                for i in 1..chain {
                    general.push_str(&format!(
                        "<!ENTITY e{i} '<b>&e{};</b>'><!ENTITY v{i} '&v{};'>",
                        i - 1,
                        i - 1
                    ));
                    parameter.push_str(&format!("<!ENTITY % p{i} '&#37;p{};'>", i - 1));
                }
                let last = chain - 1;
                let fits = chain <= 64;
                for document in [
                    format!("{general}]><a>&e{last};</a>"),
                    format!("{general}]><a b='&v{last};'/>"),
                    format!("{general}<!ATTLIST a b CDATA '&v{last};'>]><a/>"),
                    format!("{parameter}%p{last};]><a/>"),
                ] {
                    let parsed = parse_document_with(&document, &unlimited);
                    assert_eq!(parsed.error.is_none(), fits, "{chain}: {:?}", parsed.error);
                    touch(&parsed.document);
                }
            }
        })
        .expect("a thread");
    deepest
        .join()
        .expect("entities at the greatest depth fit in the stack");
}

#[test]
fn expansion_is_bounded() {
    let started = Instant::now();
    // Thirty entities, each two of the one before: a gigabyte of text if
    // it were expanded. In content, in an attribute value, in a default
    // value, and as parameter entities.
    let mut general = String::from("<!DOCTYPE a [<!ENTITY e0 'x'>");
    let mut parameter = String::from("<!DOCTYPE a [<!ENTITY % p0 '<!-- x -->'>");
    for i in 1..=30 {
        general.push_str(&format!("<!ENTITY e{i} '&e{};&e{};'>", i - 1, i - 1));
        parameter.push_str(&format!(
            "<!ENTITY % p{i} '&#37;p{};&#37;p{};'>",
            i - 1,
            i - 1
        ));
    }
    for document in [
        format!("{general}]><a>&e30;</a>"),
        format!("{general}]><a b='&e30;'/>"),
        format!("{general}<!ATTLIST a b CDATA '&e30;'>]><a/>"),
        format!(
            "{general}<!ATTLIST b c CDATA '&e18;'>]><a>{}</a>",
            "<b/>".repeat(100_000)
        ),
        format!("{parameter}%p30;]><a/>"),
    ] {
        for options in &VARIANTS {
            let parsed = parse_document_with(&document, options);
            let error = parsed.error.expect("an error");
            assert!(
                error.message.contains("expands entities") || error.message.contains("too deeply"),
                "{error}"
            );
        }
    }
    // Elements out of an entity count as well: the tree is bounded, not
    // only the text.
    let mut elements = String::from("<!DOCTYPE a [<!ENTITY e0 '<b/>'>");
    for i in 1..=30 {
        elements.push_str(&format!("<!ENTITY e{i} '&e{};&e{};'>", i - 1, i - 1));
    }
    let parsed = parse_document_with(
        &format!("{elements}]><a>&e30;</a>"),
        &ParseOptions::default(),
    );
    assert!(parsed.error.is_some());
    assert!(parsed.document.node_count() < 10_000_000);
    // Many references to one large entity.
    let large = format!(
        "<!DOCTYPE a [<!ENTITY e '{}'>]><a>{}</a>",
        "x".repeat(100_000),
        "&e;".repeat(100_000)
    );
    assert!(
        parse_document_with(&large, &ParseOptions::default())
            .error
            .is_some()
    );
    // A document within the limit is read in full, and one may raise it.
    let within = format!(
        "<!DOCTYPE a [<!ENTITY e '{}'>]><a>{}</a>",
        "x".repeat(1000),
        "&e;".repeat(9000)
    );
    assert!(
        parse_document_with(&within, &ParseOptions::default())
            .error
            .is_none()
    );
    let raised = ParseOptions {
        max_entity_expansion: 100_000_000,
        ..ParseOptions::default()
    };
    let more = format!(
        "<!DOCTYPE a [<!ENTITY e '{}'>]><a>{}</a>",
        "x".repeat(1000),
        "&e;".repeat(20_000)
    );
    assert!(
        parse_document_with(&more, &ParseOptions::default())
            .error
            .is_some()
    );
    assert!(parse_document_with(&more, &raised).error.is_none());
    assert!(started.elapsed().as_secs() < 120, "{:?}", started.elapsed());
}

/// Input that is long in one dimension: nothing may be quadratic in it.
#[test]
fn long_inputs_take_linear_time() {
    const N: usize = 200_000;
    let started = Instant::now();
    let attributes: String = (0..N).map(|i| format!(" a{i}='v'")).collect();
    let declarations: String = (0..N).map(|i| format!(" a{i} CDATA 'v'")).collect();
    let entities: String = (0..N).map(|i| format!("<!ENTITY e{i} 'v'>")).collect();
    let prefixes: String = (0..N).map(|i| format!(" xmlns:p{i}='urn:{i}'")).collect();
    let prefixed: String = (0..N).map(|i| format!(" p{i}:x='v'")).collect();
    for document in [
        format!("<a{attributes}/>"),
        format!("<!DOCTYPE a [<!ATTLIST a{declarations}>]><a/>"),
        format!("<!DOCTYPE a [{entities}]><a>&e0;&e{};</a>", N - 1),
        format!("<a{prefixes}><p0:b/><p{}:c/></a>", N - 1),
        // More (namespace, prefix) pairs than the tree has numbers for.
        format!("<a{prefixes}{prefixed}/>"),
        format!("<a>{}</a>", "x".repeat(N * 10)),
        format!("<a>{}</a>", "&#65;".repeat(N)),
        format!("<a>{}</a>", "<!---->".repeat(N)),
        format!("<a>{}</a>", "<![CDATA[]]>".repeat(N)),
        format!("<a b='{}'/>", " \n\t".repeat(N)),
        format!("<a><!--{}--></a>", "- ".repeat(N)),
        format!("<a><![CDATA[{}]]></a>", "]]".repeat(N)),
        format!("<a>{}</a>", "]]".repeat(N)),
        format!(
            "<!DOCTYPE a [<!ENTITY % p '<![IGNORE[{}]]>'>%p;]><a/>",
            "<! ]] ".repeat(N)
        ),
        format!("<a>{}", "<b>".repeat(N)),
        format!("<a>{}\n<", "\n".repeat(N)),
    ] {
        for options in &VARIANTS[..2] {
            let parsed = parse_document_with(&document, options);
            std::hint::black_box(parsed.document.node_count());
        }
    }
    // Generous: a quadratic step would take minutes at this size.
    assert!(started.elapsed().as_secs() < 60, "{:?}", started.elapsed());
}

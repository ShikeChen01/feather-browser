//! "Never panic on input": every suite input, every prefix of every suite
//! input, pseudo-random markup, and nesting far deeper than any call stack.
//!
//! A panic anywhere fails the test; nothing here checks what the parser
//! produced beyond walking it once.

mod support;

use feather_dom::{Document, Namespace};
use feather_html::tokenizer::State;
use feather_html::{FragmentContext, ParseOptions, Tokenizer};

const STATES: [State; 6] = [
    State::Data,
    State::Plaintext,
    State::Rcdata,
    State::Rawtext,
    State::ScriptData,
    State::CdataSection,
];

const CONTEXTS: [(Namespace, &str); 16] = [
    (Namespace::Html, "div"),
    (Namespace::Html, "body"),
    (Namespace::Html, "html"),
    (Namespace::Html, "table"),
    (Namespace::Html, "tr"),
    (Namespace::Html, "td"),
    (Namespace::Html, "select"),
    (Namespace::Html, "template"),
    (Namespace::Html, "title"),
    (Namespace::Html, "script"),
    (Namespace::Html, "plaintext"),
    (Namespace::Html, "frameset"),
    (Namespace::Html, "colgroup"),
    (Namespace::Svg, "foreignObject"),
    (Namespace::Svg, "path"),
    (Namespace::MathMl, "annotation-xml"),
];

/// Walks the whole tree through both serializers' code paths cheaply.
fn touch(doc: &Document, root: feather_dom::NodeId) {
    let html = doc.outer_html(root);
    std::hint::black_box(html.len());
}

fn parse_everything(input: &str, context: usize) {
    let options = ParseOptions {
        collect_errors: true,
        ..ParseOptions::default()
    };
    let out = feather_html::parse_document_with(input, &options);
    touch(&out.document, out.document.root());
    let mut index = feather_html::LineIndex::new(input);
    for error in &out.errors {
        std::hint::black_box(index.position(error.offset));
    }
    let (ns, name) = CONTEXTS[context % CONTEXTS.len()];
    let parsed = feather_html::parse_fragment(input, &FragmentContext::new(ns, name));
    touch(&parsed.document, parsed.fragment);
}

fn tokenize(input: &str, state: State) {
    let mut recorder = support::Recorder {
        want_errors: true,
        ..support::Recorder::default()
    };
    let mut tokenizer = Tokenizer::new(input);
    tokenizer.set_state(state);
    tokenizer.set_last_start_tag("xmp");
    tokenizer.run(&mut recorder);
    std::hint::black_box(recorder.tokens.len());
}

fn prefixes(input: &str) -> impl Iterator<Item = &str> {
    input
        .char_indices()
        .map(|(i, _)| &input[..i])
        .chain(std::iter::once(input))
}

#[test]
fn suite_inputs_do_not_panic() {
    let mut count = 0;
    for input in support::tokenizer_inputs() {
        for state in STATES {
            tokenize(&input, state);
        }
        parse_everything(&input, count);
        count += 1;
    }
    for test in support::tree_tests() {
        for scripting in [false, true] {
            std::hint::black_box(support::run_tree_test(&test, scripting));
        }
        for context in 0..CONTEXTS.len() {
            parse_everything(&test.data, context);
        }
        tokenize(&test.data, State::Data);
        count += 1;
    }
    assert!(count > 8000, "only {count} inputs found");
}

#[test]
fn truncated_suite_inputs_do_not_panic() {
    let mut count = 0usize;
    // Every prefix of every tree-construction input, as a document and as
    // a fragment in a context that rotates with the prefix.
    for test in support::tree_tests() {
        for prefix in prefixes(&test.data) {
            parse_everything(prefix, count);
            count += 1;
        }
    }
    // Every prefix of every tokenizer input, in a state that rotates with
    // the prefix (each input still meets every state several times over).
    for input in support::tokenizer_inputs() {
        for prefix in prefixes(&input) {
            tokenize(prefix, STATES[count % STATES.len()]);
            tokenize(prefix, State::Data);
            count += 1;
        }
    }
    assert!(count > 100_000, "only {count} prefixes tried");
}

/// xorshift64*: small, fast, good enough to mix markup.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

const PIECES: [&str; 108] = [
    "selectedcontent",
    "datalist",
    " selected",
    " multiple",
    " size=4",
    " disabled",
    "<select><selectedcontent>",
    "<option selected>",
    "<",
    ">",
    "</",
    "/>",
    "<!",
    "<!--",
    "-->",
    "--!>",
    "<?",
    "?>",
    "<![CDATA[",
    "]]>",
    "&",
    "&#",
    "&#x",
    ";",
    "=",
    "\"",
    "'",
    "`",
    " ",
    "\t",
    "\n",
    "\r",
    "\r\n",
    "\x0C",
    "\0",
    "-",
    "!",
    "/",
    "a",
    "b",
    "i",
    "p",
    "x",
    "A",
    "Z",
    "0",
    "9",
    "html",
    "head",
    "body",
    "title",
    "script",
    "style",
    "table",
    "tbody",
    "tr",
    "td",
    "th",
    "caption",
    "colgroup",
    "col",
    "select",
    "option",
    "optgroup",
    "template",
    "svg",
    "math",
    "foreignObject",
    "desc",
    "annotation-xml",
    "mi",
    "mglyph",
    "font",
    "nobr",
    "form",
    "input",
    "textarea",
    "plaintext",
    "frameset",
    "frame",
    "noscript",
    "noframes",
    "li",
    "dd",
    "dt",
    "h1",
    "button",
    "applet",
    "ruby",
    "rt",
    "br",
    "hr",
    "image",
    "DOCTYPE",
    "PUBLIC",
    "SYSTEM",
    "amp;",
    "notin",
    "lt",
    "#65;",
    " type=hidden",
    " color=red",
    " encoding=text/html",
    "\u{e9}",
    "\u{FFFD}",
    "\u{1F600}",
    "\u{FDD0}",
    "\u{80}",
];

fn random_markup(rng: &mut Rng, pieces: usize) -> String {
    let mut s = String::new();
    for _ in 0..pieces {
        match rng.below(20) {
            0 => {
                // Any scalar value at all.
                let c = char::from_u32((rng.next() % 0x11_0000) as u32).unwrap_or('\u{FFFD}');
                s.push(c);
            }
            1 => s.push((rng.below(128) as u8) as char),
            _ => s.push_str(PIECES[rng.below(PIECES.len())]),
        }
    }
    s
}

#[test]
fn pseudo_random_strings_do_not_panic() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for round in 0..12_000 {
        let pieces = 1 + rng.below(if round % 50 == 0 { 2_000 } else { 60 });
        let input = random_markup(&mut rng, pieces);
        parse_everything(&input, round);
        tokenize(&input, STATES[round % STATES.len()]);
    }
}

/// Runs `f` on a thread with a stack far too small for one frame per level
/// of the nesting used below.
fn on_small_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(f)
        .expect("spawn")
        .join()
        .expect("the parser panicked or overflowed its stack");
}

fn count_nodes(doc: &Document) -> usize {
    doc.node_count()
}

#[test]
fn deep_nesting_does_not_overflow_the_stack() {
    on_small_stack(|| {
        const DEPTH: usize = 100_000;
        for open in [
            "<div>", "<b>", "<span>", "<svg>", "<math>", "<ul><li>", "<dl><dd>", "<x-y>",
        ] {
            let input = open.repeat(DEPTH);
            let doc = feather_html::parse_document(&input);
            assert!(count_nodes(&doc) >= DEPTH, "{open}");
            touch(&doc, doc.root());
        }
        // Opened and closed again.
        let input = format!("{}{}", "<div><i>".repeat(DEPTH), "</i></div>".repeat(DEPTH));
        let doc = feather_html::parse_document(&input);
        assert!(count_nodes(&doc) >= DEPTH);
        touch(&doc, doc.root());
        // End tags that match nothing, in HTML and in foreign content.
        let input = format!("<svg>{}", "</g></b></p></br>".repeat(DEPTH / 4));
        let doc = feather_html::parse_document(&input);
        touch(&doc, doc.root());
    });
}

#[test]
fn deep_tables_and_templates_do_not_overflow_the_stack() {
    on_small_stack(|| {
        const DEPTH: usize = 20_000;
        for open in [
            "<table><tr><td>",
            "<table><caption>",
            "<template>",
            "<template><tr>",
            "<select><option>",
            "<button><p>",
            "<svg><foreignObject><div>",
            "<math><mi><b>",
            "<frameset>",
            "<a><div>",
            "<font size=1><p>",
            "<nobr><table>",
            "<select><selectedcontent>",
            "<selectedcontent><option selected>",
            "<select><selectedcontent></selectedcontent><table><td>",
        ] {
            let input = open.repeat(DEPTH);
            let doc = feather_html::parse_document(&input);
            assert!(count_nodes(&doc) >= DEPTH / 2, "{open}");
            touch(&doc, doc.root());
            for (ns, name) in [(Namespace::Html, "td"), (Namespace::Svg, "g")] {
                let parsed = feather_html::parse_fragment(&input, &FragmentContext::new(ns, name));
                touch(&parsed.document, parsed.fragment);
            }
        }
        // Misnested formatting: the adoption agency algorithm at depth.
        let input = format!("{}{}", "<b><p>".repeat(DEPTH), "</b>".repeat(DEPTH));
        let doc = feather_html::parse_document(&input);
        touch(&doc, doc.root());
        // Text foster-parented out of deeply nested tables.
        let input = "<table>x<tr>y".repeat(DEPTH / 4);
        let doc = feather_html::parse_document(&input);
        touch(&doc, doc.root());
    });
}

#[test]
fn large_tokens_do_not_panic() {
    on_small_stack(|| {
        // One tag with a great many attributes, some repeated.
        let mut input = String::from("<a");
        for i in 0..100_000 {
            input.push_str(&format!(" a{}=\"{i}\"", i % 60_000));
        }
        input.push('>');
        let doc = feather_html::parse_document(&input);
        let body = doc.last_child(doc.last_child(doc.root()).unwrap()).unwrap();
        let a = doc.first_child(body).unwrap();
        assert_eq!(doc.attributes(a).len(), 60_000);
        touch(&doc, doc.root());

        // Long runs of everything else.
        let n = 1_000_000;
        for input in [
            "x".repeat(n),
            "&".repeat(n),
            "&amp".repeat(n / 4),
            "<".repeat(n),
            "\r".repeat(n),
            "\0".repeat(n),
            format!("<!--{}", "-".repeat(n)),
            format!("<!DOCTYPE {}", "h".repeat(n)),
            format!("<{}>", "t".repeat(n)),
            format!("<a {}>", "=".repeat(n)),
            format!("<script>{}", "<!--<script>".repeat(n / 16)),
            format!("<title>{}", "</titl".repeat(n / 8)),
            format!("<svg><![CDATA[{}", "]]".repeat(n / 2)),
            format!("<?{}", "p".repeat(n)),
            format!("&#{}", "9".repeat(n)),
            format!("&#x{};", "F".repeat(n)),
        ] {
            let doc = feather_html::parse_document(&input);
            touch(&doc, doc.root());
        }
    });
}

/// `selectedcontent` mirroring is the one place where the parser copies and
/// destroys nodes; push it hard.
#[test]
fn selectedcontent_mirroring_does_not_panic() {
    on_small_stack(|| {
        let n = 1_500;
        for input in [
            // Many mirrors, many selected options: every option replaces
            // the copies in every mirror.
            format!(
                "<select>{}{}",
                "<selectedcontent></selectedcontent>".repeat(n),
                "<option selected><b>x</b>".repeat(n)
            ),
            // Options that end up inside the mirror they are copied into.
            format!(
                "<select><selectedcontent>{}",
                "<option selected>x<p>".repeat(n)
            ),
            format!(
                "<select><selectedcontent><table>{}",
                "<option selected>x<td><selectedcontent>".repeat(n)
            ),
            // Deep content copied over and over.
            format!(
                "<select><selectedcontent></selectedcontent><option selected>{}{}",
                "<span>".repeat(20_000),
                "<option selected>y".repeat(20)
            ),
            // Mirrors and options through the adoption agency algorithm.
            format!(
                "<select>{}",
                "<b><selectedcontent><option selected>x<div></b>".repeat(n)
            ),
            format!(
                "<select><selectedcontent></selectedcontent>{}",
                "<a><option selected><template><option>t</template><a>x".repeat(n)
            ),
        ] {
            let doc = feather_html::parse_document(&input);
            touch(&doc, doc.root());
            let context = FragmentContext::html("select");
            let parsed = feather_html::parse_fragment(&input, &context);
            touch(&parsed.document, parsed.fragment);
        }
    });
}

#[test]
fn deep_declarative_shadow_roots_do_not_overflow_or_leak() {
    on_small_stack(|| {
        let depth = 2_000;
        let open_chain = "<div><template shadowrootmode=open>".repeat(depth);
        let close_chain = "</template></div>".repeat(depth);
        let input = format!("<!DOCTYPE html>{open_chain}<p>leaf</p>{close_chain}");
        let doc = feather_html::parse_document(&input);
        touch(&doc, doc.root());
        // Walk all 2,000 nested shadow roots iteratively.
        let body = doc.last_child(doc.last_child(doc.root()).unwrap()).unwrap();
        let mut cur = doc.first_child(body).unwrap();
        for _ in 0..depth {
            let sr = doc.shadow_root(cur).expect("nested shadow root");
            cur = doc.first_child(sr).expect("child inside shadow root");
        }
        assert!(doc.is_html_element(cur, feather_dom::atom::P));

        // Unclosed chain at EOF also cleans up all scaffolding nodes cleanly.
        let unclosed = format!("<!DOCTYPE html>{open_chain}<span>eof</span>");
        let doc_unclosed = feather_html::parse_document(&unclosed);
        touch(&doc_unclosed, doc_unclosed.root());
    });
}

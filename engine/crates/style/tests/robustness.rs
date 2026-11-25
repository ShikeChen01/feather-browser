//! Nothing a page can contain makes the engine panic, overflow the stack
//! or run away: the inputs of css-parsing-tests through the cascade,
//! truncated style sheets, random values in every property, `var()`
//! cycles, and documents and style sheets nested 10,000 deep.
//!
//! The tests run on the test harness's ordinary threads (2 MiB of stack).

mod common;

use std::path::Path;
use std::time::{Duration, Instant};

use feather_dom::{Document, NodeKind};
use feather_style::{
    LengthPercentage, SheetRef, Size, Styles, Viewport, census, compute, imports, matches,
    property_names, query_selector_all, supports, user_agent_css,
};

/// A small page with a bit of everything the user-agent sheet and the
/// presentational attributes react to.
const DOCUMENT: &str = "<!doctype html><html lang=en><head><title>t</title></head>
<body class=b bgcolor=white><div id=a class='x y' title=t style='color: red' dir=rtl>
<p class=x>one <b>two</b> <i hidden>three</i></p><ul><li>a<li class=y>b</ul>
<table border=1 cellpadding=2><tr><td width=10>x</td><th>h</th></tr></table>
<input type=checkbox checked disabled><a href='#'>l</a><img width=1 height=2>
<font size=7 color=red>f</font><q>q</q><hr size=3 noshade></div></body></html>";

/// The selectors the random declarations are attached to.
const TARGETS: &[&str] = &[
    ":root",
    "body",
    "#a",
    "p",
    "b",
    "li",
    "td",
    "input",
    "a",
    ".x::before",
    "table",
    "ul",
    "q::after",
    "*",
    "tr",
    "img",
];

fn document() -> Document {
    feather_html::parse_document(DOCUMENT)
}

fn viewport() -> Viewport {
    Viewport::new(800.0, 600.0)
}

/// Checks what must hold for every computed style, whatever the input.
fn check(doc: &Document, styles: &Styles) {
    for style in styles.unique() {
        assert!(style.font_size().is_finite() && style.font_size() >= 0.0);
        assert!(style.font.weight >= 1 && style.font.weight <= 1000);
        assert!((0.0..=1.0).contains(&style.paint.opacity));
        let widths = style.border_widths();
        for width in [widths.top, widths.right, widths.bottom, widths.left] {
            assert!(width.is_finite() && width >= 0.0, "border width {width}");
        }
        assert!(style.paint.outline_width.is_finite() && style.paint.outline_width >= 0.0);
        assert!(style.text.letter_spacing.is_finite() && style.text.word_spacing.is_finite());
        assert!(style.flex.grow.is_finite() && style.flex.grow >= 0.0);
        assert!(style.flex.shrink.is_finite() && style.flex.shrink >= 0.0);
        for padding in [
            &style.padding.top,
            &style.padding.right,
            &style.padding.bottom,
            &style.padding.left,
        ] {
            if let LengthPercentage::Px(px) = padding {
                assert!(px.is_finite() && *px >= 0.0, "padding {px}");
            }
            assert!(padding.resolve(100.0).is_finite());
        }
        for size in [&style.size.width, &style.size.height, &style.size.min_width] {
            if let Size::Px(px) = size {
                assert!(px.is_finite() && *px >= 0.0, "size {px}");
            }
            if let Some(px) = size.resolve(100.0) {
                assert!(px.is_finite());
            }
        }
        if let Some(px) = style.line_height_px() {
            assert!(px.is_finite() && px >= 0.0);
        }
        // Every field can be printed.
        assert!(!format!("{style:?}").is_empty());
    }
    // Every node has an answer.
    let mut next = doc.first_child(doc.root());
    let mut stack = Vec::new();
    while let Some(node) = next {
        let style = styles.get(node);
        if doc.kind(node) == NodeKind::Element {
            assert!(styles.try_get(node).is_some());
            let _ = (styles.before(node), styles.after(node));
            let _ = styles.custom_properties(node);
        }
        let _ = style.color();
        if let Some(child) = doc.first_child(node) {
            stack.push(node);
            next = Some(child);
            continue;
        }
        let mut at = node;
        next = loop {
            if let Some(sibling) = doc.next_sibling(at) {
                break Some(sibling);
            }
            match stack.pop() {
                Some(parent) => at = parent,
                None => break None,
            }
        };
    }
    assert!(styles.memory().total() > 0);
}

/// Parses `css` and styles `doc` with it.
fn style_with(doc: &Document, css: &str) -> Styles {
    let sheet = feather_css::parse_stylesheet(css);
    let _ = imports(&sheet);
    let sheets = [SheetRef::new(&sheet)];
    let _ = census(Some(doc), &sheets);
    let styles = compute(doc, &sheets, &viewport());
    check(doc, &styles);
    styles
}

/// A reproducible stream of numbers (xorshift).
struct Random(u64);

impl Random {
    fn next(&mut self) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize
    }

    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.next() % from.len()]
    }
}

// ----- css-parsing-tests -----

/// The input strings of one css-parsing-tests file: the even entries of
/// its top-level array (some are objects holding the string).
fn inputs_of(path: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(serde_json::Value::Array(entries)) = serde_json::from_str::<serde_json::Value>(&text)
    else {
        return Vec::new();
    };
    entries
        .iter()
        .step_by(2)
        .filter_map(|entry| match entry {
            serde_json::Value::String(input) => Some(input.clone()),
            serde_json::Value::Object(fields) => fields
                .values()
                .find_map(|value| value.as_str().map(str::to_string)),
            _ => None,
        })
        .collect()
}

fn escape_attribute(text: &str) -> String {
    text.replace('&', "&amp;").replace('"', "&quot;")
}

/// Every input of css-parsing-tests, in every place a page can put CSS:
/// as a style sheet, a declaration block, a `style` attribute, a value,
/// a selector, a media query and a supports condition.
#[test]
fn css_parsing_tests_through_the_cascade() {
    let directory =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/css-parsing-tests");
    let Ok(listing) = std::fs::read_dir(&directory) else {
        println!(
            "css-parsing-tests: not found at {}, skipped",
            directory.display()
        );
        return;
    };
    let mut files: Vec<_> = listing
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .collect();
    files.sort();
    let doc = document();
    let (mut file_count, mut input_count, mut runs) = (0, 0, 0);
    for path in &files {
        let inputs = inputs_of(path);
        if inputs.is_empty() {
            continue;
        }
        file_count += 1;
        input_count += inputs.len();
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        if name.starts_with("color_") {
            // Thousands of colours: many to a sheet, as values.
            for chunk in inputs.chunks(400) {
                let mut css = String::new();
                for (index, input) in chunk.iter().enumerate() {
                    let target = TARGETS[index % TARGETS.len()];
                    css.push_str(&format!(
                        "{target} {{ color: {input}; background: {input}; border: 1px solid {input}; --c: {input}; outline-color: var(--c) }}\n"
                    ));
                }
                style_with(&doc, &css);
                runs += 1;
            }
            continue;
        }
        for input in &inputs {
            style_with(&doc, input);
            style_with(
                &doc,
                &format!("#a {{ {input} }}\np {{ color: red; {input}; color: green }}"),
            );
            style_with(
                &doc,
                &format!(
                    "#a {{ width: {input}; font: {input}; margin: {input}; --x: {input}; background: var(--x); content: {input} }}\n\
                     p::before {{ content: {input} }} li {{ display: {input}; flex: {input} }}"
                ),
            );
            style_with(
                &doc,
                &format!(
                    "{input} {{ color: red }}\n:is({input}) {{ color: red }}\n:not({input}) b {{ color: red }}\n\
                     @media {input} {{ p {{ color: red }} }}\n@supports {input} {{ p {{ color: red }} }}\n\
                     @layer {input} {{ p {{ color: red }} }}\n@import {input};\np {{ {input} {{ color: red }} }}"
                ),
            );
            runs += 4;
            // As a selector, a media attribute and a supports condition.
            if let Ok(found) = query_selector_all(&doc, doc.root(), input) {
                for node in found {
                    assert_eq!(matches(&doc, node, input), Ok(true), "{input}");
                }
            }
            let _ = supports(input);
            let sheet = feather_css::parse_stylesheet("p { color: red }");
            let with_media = [SheetRef::with_media(&sheet, Some(input)).in_layer(input)];
            check(&doc, &compute(&doc, &with_media, &viewport()));
            // In a style attribute.
            let html = format!(
                "<!doctype html><p style=\"{0}\" class=\"{0}\" id=\"{0}\">x<b style=\"width: {0}\">y</b></p>",
                escape_attribute(input)
            );
            let attribute_doc = feather_html::parse_document(&html);
            style_with(&attribute_doc, "p { color: red } [style] { margin: 1px }");
            runs += 2;
        }
    }
    println!(
        "css-parsing-tests through the cascade: {input_count} inputs from {file_count} files, {runs} runs, no panic"
    );
    assert!(input_count > 1000, "{input_count} inputs");
}

// ----- truncated style sheets -----

const SAMPLE: &str = r#"@charset "utf-8";
@import url("a.css") layer(base) supports(display: grid) screen and (min-width: 100px);
@layer reset, base.inner;
@namespace svg url(http://www.w3.org/2000/svg);
:root { --gap: calc(1rem + 2px); --stack: "Helvetica Neue", Arial, sans-serif; --c: rgb(10 20 30 / 50%) }
html, body { margin: 0; font: italic small-caps bold 14px/1.5 var(--stack) }
#a > p.x:not(.y):nth-child(2n + 1 of .x, :is(b, i))::before { content: "\201C" attr(title) counter(item, upper-roman) url(q.png); }
a[href^="http" i]:hover, a:any-link { color: #06c !important; text-decoration: underline wavy rgba(0, 0, 0, .5) }
@media screen and (400px <= width < 1200px), print and (orientation: landscape) {
  ul li + li ~ li { margin: 0 auto calc(100% - var(--gap, 10px)) -1em; padding: min(1vw, 2%) max(1px, 1ex) }
  @supports (display: flex) and (not (display: nonsense)) { .y { display: flex; flex: 1 1 0%; gap: 4px 8px } }
}
@layer base { td, th { border: thin solid currentcolor; border-radius: 4px 8px / 50% } @layer inner { p { color: red } } }
.x { color: green; & b { font-weight: bolder } &:has(> i) { inset: 0 auto } .y & { width: fit-content } @media (width > 1px) { height: 3em } }
@font-face { font-family: "X"; src: url(x.woff2) format("woff2") }
@keyframes spin { from { transform: rotate(0) } 50% { opacity: .5 } to { transform: rotate(360deg) } }
@page :first { margin: 1in }
@unknown rule { with { nested: blocks } } p:lang(en-US) { quotes: "<" ">" }
table { border-collapse: collapse; border-spacing: 1px 2px; width: clamp(10px, 50%, 30em) }
input:checked:disabled { opacity: 50%; cursor: url(c.cur) 2 2, not-allowed; outline: 2px dashed hsl(120deg 100% 25%) }
li { list-style: square inside url("dot.png"); background: url(bg.png) no-repeat 50% / cover #fff }
"#;

/// Every prefix of a style sheet is a style sheet.
#[test]
fn truncated_stylesheets() {
    let doc = document();
    let mut runs = 0;
    for end in 0..=SAMPLE.len() {
        if SAMPLE.is_char_boundary(end) {
            style_with(&doc, &SAMPLE[..end]);
            runs += 1;
        }
    }
    // The built-in sheet as an author sheet, cut every few bytes.
    let ua = user_agent_css();
    for end in (0..=ua.len()).step_by(23) {
        if ua.is_char_boundary(end) {
            style_with(&doc, &ua[..end]);
            runs += 1;
        }
    }
    // And every suffix of the sample: starting in the middle of anything.
    for start in (0..SAMPLE.len()).step_by(3) {
        if SAMPLE.is_char_boundary(start) {
            style_with(&doc, &SAMPLE[start..]);
            runs += 1;
        }
    }
    println!("truncated style sheets: {runs} runs, no panic");
}

// ----- random values -----

const PIECES: &[&str] = &[
    "0",
    "1",
    "-1",
    "0.5",
    "1e3",
    "1e39",
    "-0",
    "+5",
    "100%",
    "-50%",
    "1e39%",
    "10px",
    "-10px",
    "1.5em",
    "2rem",
    "1ex",
    "1ch",
    "12pt",
    "1pc",
    "1in",
    "1cm",
    "1mm",
    "1Q",
    "5vw",
    "5vh",
    "5vmin",
    "5vmax",
    "1e39px",
    "-1e39em",
    "90deg",
    "1s",
    "2fr",
    "10xyz",
    "auto",
    "none",
    "normal",
    "inherit",
    "initial",
    "unset",
    "revert",
    "revert-layer",
    "red",
    "transparent",
    "currentcolor",
    "#fff",
    "#12345",
    "#12345678",
    "block",
    "inline",
    "flex",
    "grid",
    "contents",
    "table-cell",
    "list-item",
    "absolute",
    "fixed",
    "left",
    "right",
    "center",
    "both",
    "bold",
    "bolder",
    "italic",
    "small-caps",
    "serif",
    "Arial",
    "\"A B\"",
    "'x'",
    "larger",
    "xx-small",
    "solid",
    "thick",
    "hidden",
    "scroll",
    "underline",
    "wavy",
    "uppercase",
    "pre-wrap",
    "baseline",
    "super",
    "disc",
    "inside",
    "pointer",
    "row",
    "column-reverse",
    "wrap",
    "space-between",
    "stretch",
    "content",
    "min-content",
    "fit-content",
    "border-box",
    "rtl",
    "open-quote",
    "counter(a)",
    "attr(title)",
    "attr(",
    "url(a.png)",
    "url(",
    "url('a b')",
    "calc(1px + 2%)",
    "calc(1px +",
    "calc(1 / 0)",
    "calc(0 / 0 * 1px)",
    "calc(1e39px * 1e39)",
    "calc(-1e39% - 1e39px)",
    "min(1px, 2em, 3%)",
    "max()",
    "clamp(1px, 2%, 3em)",
    "clamp(1, 2, 3)",
    "rgb(1 2 3 / 50%)",
    "rgb(",
    "hsl(1e39 1e39% 50%)",
    "hwb(0 200% 200%)",
    "linear-gradient(red, blue)",
    "var(--a)",
    "var(--b, 1px)",
    "var(--nope)",
    "var(--cycle)",
    "var(--big)",
    "var(",
    "env(safe-area-inset-top)",
    "fit-content(10px)",
    "!important",
    "!",
    ",",
    "/",
    "(",
    ")",
    "[",
    "]",
    "{",
    "}",
    ";",
    ":",
    "\\",
    "\u{fffd}",
    "\u{e9}",
    "--x",
    "-",
    "+",
    "*",
    "@x",
    "<!--",
    "U+0-7F",
    "16 / 9",
    "1 1 0%",
    "2 2",
];

const JOINS: &[&str] = &[" ", " ", " ", "", ", ", " / "];

fn random_value(random: &mut Random) -> String {
    let mut value = String::new();
    for index in 0..1 + random.next() % 6 {
        if index > 0 {
            value.push_str(random.pick(JOINS));
        }
        value.push_str(random.pick(PIECES));
    }
    value
}

/// Random component values in every property the engine knows, in rules
/// and in `style` attributes.
#[test]
fn random_values_in_every_property() {
    const PRELUDE: &str = ":root { --a: 3px; --b: red; --cycle: var(--cycle2); --cycle2: var(--cycle); \
                           --big: 1e39px 1e39 1e39% } ";
    let names = property_names();
    assert!(names.len() > 150, "{} property names", names.len());
    let doc = document();
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let mut declarations = 0;
    for name in &names {
        for _ in 0..3 {
            let mut css = String::from(PRELUDE);
            for target in TARGETS {
                let value = random_value(&mut random);
                css.push_str(&format!("{target} {{ {name}: {value} }}\n"));
                declarations += 1;
            }
            style_with(&doc, &css);
        }
        // The same property several times in one style attribute, with a
        // child that inherits whatever came out.
        let mut attribute = String::new();
        for _ in 0..4 {
            attribute.push_str(&format!("{name}: {}; ", random_value(&mut random)));
            declarations += 1;
        }
        let html = format!(
            "<!doctype html><div style=\"{}\"><p style=\"{name}: inherit\">x<b>y</b></p></div>",
            escape_attribute(&attribute)
        );
        style_with(&feather_html::parse_document(&html), PRELUDE);
    }
    // Everything at once: random properties with random values.
    for _ in 0..300 {
        let mut css = String::from(PRELUDE);
        for target in TARGETS {
            css.push_str(&format!("{target} {{"));
            for _ in 0..8 {
                let name = random.pick(&names);
                css.push_str(&format!(" {name}: {};", random_value(&mut random)));
                declarations += 1;
            }
            css.push_str(" }\n");
        }
        style_with(&doc, &css);
    }
    println!(
        "random values: {declarations} declarations over {} properties, no panic",
        names.len()
    );
}

// ----- var() cycles -----

#[test]
fn var_cycles_terminate() {
    let started = Instant::now();
    let doc = document();
    // A ring of 2,000 properties, and uses of it.
    let mut css = String::from("#a {");
    for index in 0..2000 {
        css.push_str(&format!(" --p{index}: var(--p{}) x;", (index + 1) % 2000));
    }
    css.push_str(" width: var(--p0, 5px); height: var(--p1999); color: var(--p7, green) }");
    let styles = style_with(&doc, &css);
    let a = query_selector_all(&doc, doc.root(), "#a").unwrap()[0];
    assert_eq!(styles.custom_property(a, "--p0"), None);
    assert_eq!(styles.custom_property(a, "--p1000"), None);
    assert_eq!(styles.get(a).size.width, Size::Px(5.0));
    assert_eq!(styles.get(a).size.height, Size::Auto);

    for css in [
        "#a { --a: var(--a); width: var(--a) }",
        "#a { --a: var(--a, var(--a, var(--a))); width: var(--a, var(--a)) }",
        "#a { --a: var(--b); --b: var(--c); --c: var(--a) var(--b) var(--c); margin: var(--a) var(--b) }",
        "#a { --a: var(--b, var(--a)); --b: var(--nope, var(--a)); font: var(--a) }",
        // Through inheritance it is not a cycle.
        "body { --a: 1px } #a { --a: var(--a); width: var(--a) } p { --a: var(--a) var(--a) }",
        "#a { --a: calc(var(--b) + 1px); --b: calc(var(--a) + 1px); padding: var(--a, var(--b, var(--a))) }",
        "* { --x: var(--y); --y: var(--x) } *::before { content: var(--x, 'x') var(--y) }",
        "#a { --a: var(--a) !important; --a: 1px; width: var(--a) }",
        "#a { --a: inherit; --b: var(--a); --a: var(--b) }",
        "#a { --a: var(--a,); --b: var(--b, ); --c: var( --c ); width: var(--a) var(--b) }",
    ] {
        style_with(&doc, css);
    }

    // A doubling chain: the value is cut off instead of built.
    let mut css = String::from(":root { --d0: a a;");
    for index in 1..64 {
        css.push_str(&format!(" --d{index}: var(--d{0}) var(--d{0});", index - 1));
    }
    css.push_str(" } p { font-family: var(--d63); width: var(--d63, 3px) }");
    style_with(&doc, &css);
    assert!(
        started.elapsed() < Duration::from_secs(60),
        "{:?}",
        started.elapsed()
    );
}

// ----- depth -----

fn nested(open: &str, close: &str, depth: usize, middle: &str) -> String {
    format!("{}{middle}{}", open.repeat(depth), close.repeat(depth))
}

fn element_depth(doc: &Document) -> usize {
    let mut deepest = 0;
    let mut depth = 0;
    let mut node = doc.root();
    while let Some(child) = doc.first_child(node) {
        node = child;
        depth += 1;
        // Follow the last child: that is where the nesting continues.
        while let Some(sibling) = doc.next_sibling(node) {
            node = sibling;
        }
        deepest = depth;
    }
    deepest
}

/// A document nested 10,000 deep, with selectors that walk up, down and
/// sideways, lengths that compound, and custom properties that grow.
#[test]
fn document_nested_10000_deep() {
    let started = Instant::now();
    let html = format!(
        "<!doctype html><body>{}",
        nested(
            "<div class=d>",
            "</div>",
            10_000,
            "<span id=deep>deep</span>"
        )
    );
    let doc = feather_html::parse_document(&html);
    let depth = element_depth(&doc);
    let css = "div { font-size: 1.01em; margin-left: 1em; --depth: var(--depth,) x; width: 99% }
               div div { color: red } div > div > div { padding: 1px } span div { color: blue }
               div:has(> div > div) { border: 1px solid } div:not(:has(div)) { color: green }
               .d .d .d .d .d:nth-child(1 of .d):last-child { top: 1px } * * { opacity: .99 }
               #deep { color: inherit; font-size: 10px } body :is(div, p) :where(div) span { left: 0 }";
    let styles = style_with(&doc, css);
    let deep = query_selector_all(&doc, doc.root(), "#deep").unwrap();
    assert_eq!(deep.len(), 1);
    assert_eq!(styles.get(deep[0]).font_size(), 10.0);
    for selector in [
        "div",
        "div div div",
        "div:not(:has(div))",
        "body > div div:last-child span",
        "span div",
        ":root :has(#deep)",
        "div:nth-last-child(1 of .d) > span",
    ] {
        let found = query_selector_all(&doc, doc.root(), selector).unwrap();
        assert!(found.len() <= 10_002, "{selector}");
    }
    let stats = styles.stats();
    println!(
        "document nested {depth} deep: {} elements styled, {} distinct styles, {:?}",
        stats.elements,
        stats.unique_styles,
        started.elapsed()
    );
    assert!(depth >= 10_000, "the parser kept {depth} levels");
    assert!(
        started.elapsed() < Duration::from_secs(120),
        "{:?}",
        started.elapsed()
    );
}

/// Style sheets nested far beyond anything written by hand: rules,
/// conditional rules, blocks and functions in values, selectors.
#[test]
fn stylesheets_nested_10000_deep() {
    let started = Instant::now();
    let doc = document();
    for depth in [10, 250, 257, 300, 10_000] {
        for css in [
            nested("p { ", " }", depth, "color: red;"),
            nested("& p { ", " }", depth, "color: red;"),
            nested("@media screen { ", " }", depth, "p { color: red }"),
            nested("@supports (color: red) { ", " }", depth, "p { color: red }"),
            nested("@layer a { ", " }", depth, "p { color: red }"),
            format!("p {{ width: {} }}", nested("calc(", ")", depth, "1px")),
            format!("p {{ width: {} }}", nested("(", ")", depth, "1px")),
            format!(
                "p {{ width: calc(1px + {}) }}",
                nested("(", ")", depth, "1px")
            ),
            format!("p {{ width: {} }}", nested("min(1px, ", ")", depth, "2px")),
            format!("p {{ color: {} }}", nested("var(--a, ", ")", depth, "red")),
            format!(
                "p {{ --x: {}; color: var(--x) }}",
                nested("[", "]", depth, "x")
            ),
            format!(
                "p {{ --x: {}; width: var(--x) }}",
                nested("{", "}", depth, "x")
            ),
            format!("p {{ font-family: {} }}", nested("f(", ")", depth, "x")),
            format!("p {{ background: {} }}", nested("url(", ")", depth, "x")),
            format!("{} {{ color: red }}", nested(":is(", ")", depth, "p")),
            format!("{} {{ color: red }}", nested(":not(", ")", depth, "p")),
            format!("{} {{ color: red }}", nested("div:has(", ")", depth, "p")),
            format!(
                "{} {{ color: red }}",
                nested("p:nth-child(1 of ", ")", depth, "p")
            ),
            format!(
                "@media {} {{ p {{ color: red }} }}",
                nested("(", ")", depth, "width > 1px")
            ),
            format!(
                "@media {} {{ p {{ color: red }} }}",
                nested("not (", ")", depth, "width")
            ),
            format!(
                "@supports {} {{ p {{ color: red }} }}",
                nested("(", ")", depth, "color: red")
            ),
            format!(
                "@supports {} {{ p {{ color: red }} }}",
                nested("not (", ")", depth, "a: b")
            ),
            format!("p {{ color: red; {} }}", "x ".repeat(depth)),
            format!("{} p {{ color: red }}", "div ".repeat(depth)),
            format!("{} {{ color: red }}", "p,".repeat(depth) + "p"),
            format!("p{} {{ color: red }}", ".x".repeat(depth)),
            format!("p{} {{ color: red }}", ":not(.zz)".repeat(depth)),
        ] {
            style_with(&doc, &css);
            let _ = supports(&css);
            let _ = query_selector_all(&doc, doc.root(), &css);
        }
        let selector = nested(":is(", ")", depth, "p");
        let _ = query_selector_all(&doc, doc.root(), &selector);
        let sheet = feather_css::parse_stylesheet("p { color: red }");
        let media = nested("(", ")", depth, "width");
        let sheets = [SheetRef::with_media(&sheet, Some(&media))];
        check(&doc, &compute(&doc, &sheets, &viewport()));
    }
    println!(
        "style sheets nested up to 10000 deep: {:?}",
        started.elapsed()
    );
    assert!(
        started.elapsed() < Duration::from_secs(120),
        "{:?}",
        started.elapsed()
    );
}

/// Wide rather than deep: one rule with many declarations, one element
/// with many children and classes.
#[test]
fn wide_inputs() {
    let started = Instant::now();
    let mut html = String::from("<!doctype html><ul>");
    for index in 0..3000 {
        html.push_str(&format!("<li class='i c{}'>x</li>", index % 7));
    }
    html.push_str("</ul><p class='");
    for index in 0..10_000 {
        html.push_str(&format!("k{index} "));
    }
    html.push_str("'>x</p>");
    let doc = feather_html::parse_document(&html);
    let mut css = String::from(
        "li:nth-last-child(2n + 1 of .c3) { color: red } li:nth-child(odd of .i) ~ li { margin: 1px }\n p {",
    );
    for index in 0..50_000 {
        css.push_str(&format!(
            " margin-left: {index}px; --v{}: {index};",
            index % 500
        ));
    }
    css.push_str(" }\n");
    for index in 0..10_000 {
        css.push_str(&format!(".k{index}"));
    }
    css.push_str(" { color: green }\n");
    let styles = style_with(&doc, &css);
    let p = query_selector_all(&doc, doc.root(), "p").unwrap()[0];
    assert_eq!(styles.get(p).color(), common::GREEN);
    assert_eq!(
        styles.get(p).margin.left,
        feather_style::LengthPercentageAuto::Px(49_999.0)
    );
    assert_eq!(
        styles.custom_property(p, "--v499").as_deref(),
        Some("49999")
    );
    println!("wide inputs: {:?}", started.elapsed());
    assert!(
        started.elapsed() < Duration::from_secs(120),
        "{:?}",
        started.elapsed()
    );
}

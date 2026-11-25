//! The robustness tests of `robustness.rs`, for what CSS 2.1 added to the
//! style system: the background properties, `clip`, counters, quotes, the
//! paged-media properties, `::first-line`, `::first-letter` and
//! `::marker`, quirks-mode values, base addresses, and font metrics and
//! the other options of `compute_with`. Nothing a page, a font or a
//! caller can supply makes the engine panic, overflow the stack or put a
//! number that is not finite into a style.

mod common;

use std::cell::Cell;
use std::path::Path;
use std::time::{Duration, Instant};

use feather_dom::{Document, NodeId, NodeKind};
use feather_style::{
    BackgroundImage, BorderStyle, Clip, Color, ComputedStyle, Content, Display, Float, FontFamily,
    FontMetrics, FontStyle, LengthPercentage, LengthPercentageAuto, ListStyleImage, Options,
    Position, Rgba, SheetRef, Size, Styles, Viewport, census, compute, compute_with, media_matches,
    property_names, supports,
};

/// A page in standards mode, with lists, a table, links and the
/// attributes the new presentational hints read.
const DOCUMENT: &str = "<!doctype html><html lang=en><head><title>t</title></head>
<body class=b bgcolor=white background=bg.png link=red vlink=#00f alink=nonsense text=black>
<div id=a class='x y' title=t style='color: red; background: url(i.png) no-repeat 1px 2px' dir=rtl>
<p class=x>one <b>two</b> <i hidden>three</i></p><ul><li>a<li class=y value=3>b</ul>
<ol start=5 reversed><li value=-2>c</li><li value=x>d</li></ol><ol start=99999999999999999999><li>e</ol>
<table border=1 cellpadding=2><tr><td width=10 nowrap>x</td><th nowrap>h</th></tr></table>
<pre>p <code>c</code></pre><a href='#'>l</a><img width=1 height=2 align=left>
<details><summary>s</summary>d</details><q>q</q></div></body></html>";

/// The selectors the random declarations are attached to: elements and
/// every pseudo-element, in both spellings.
const TARGETS: &[&str] = &[
    ":root",
    "body",
    "#a",
    "p",
    "li",
    "ol",
    "td",
    "a",
    "pre",
    "code",
    "*",
    ".x::before",
    "q::after",
    "p::first-line",
    "p:first-line",
    "#a::first-line",
    "*::first-line",
    "p::first-letter",
    "p:first-letter",
    "li::first-letter",
    "*::first-letter",
    "li::marker",
    "summary::marker",
    "*::marker",
    ":root::first-line",
    ":root::first-letter",
    "li:before",
    "li:after",
];

/// The properties this work added or changed the parsing of.
const NEW_PROPERTIES: &[&str] = &[
    "background",
    "background-repeat",
    "background-position",
    "background-attachment",
    "background-image",
    "background-color",
    "clip",
    "counter-reset",
    "counter-increment",
    "counter-set",
    "quotes",
    "orphans",
    "widows",
    "page-break-before",
    "page-break-after",
    "page-break-inside",
    "content",
    "list-style",
    "list-style-image",
    "font",
    "font-size",
    "font-family",
    "line-height",
    "width",
    "border-spacing",
    "vertical-align",
    "color",
    "border-color",
];

const PIECES: &[&str] = &[
    "0",
    "1",
    "-1",
    "0.5",
    "1e3",
    "1e39",
    "-1e39",
    "2147483648",
    "-2147483649",
    "99999999999999999999",
    "+5",
    "100%",
    "-50%",
    "1e39%",
    "10px",
    "-10px",
    "1.5em",
    "1ex",
    "-1ex",
    "1e39ex",
    "1ch",
    "1e39ch",
    "0.0001ch",
    "calc(1ex + 1ch)",
    "calc(1e39ex * 1e39)",
    "calc(0 / 0 * 1ex)",
    "min(1ex, 2ch, 3%)",
    "calc(100% - 1ex)",
    "1e39px",
    "auto",
    "none",
    "normal",
    "inherit",
    "initial",
    "unset",
    "revert",
    "red",
    "transparent",
    "currentcolor",
    "LinkText",
    "VisitedText",
    "ActiveText",
    "#fff",
    "fff",
    "00f",
    "123456",
    "1e3",
    "12abcd",
    "abcdefg",
    "left",
    "right",
    "top",
    "bottom",
    "center",
    "repeat",
    "repeat-x",
    "repeat-y",
    "no-repeat",
    "space",
    "round",
    "scroll",
    "fixed",
    "local",
    "border-box",
    "padding-box",
    "content-box",
    "text",
    "cover",
    "contain",
    "always",
    "avoid",
    "rect(1px, 2px, 3px, 4px)",
    "rect(1px 2px 3px 4px)",
    "rect(auto, auto, auto, auto)",
    "rect(1e39px, -1e39em, 1ex, 1ch)",
    "rect(1, 2, 3, 4)",
    "rect(",
    "rect()",
    "rect(1px, 2px",
    "rect(1px,,,)",
    "rect(calc(1px / 0), 0, 0, 0)",
    "a",
    "b 2",
    "list-item",
    "list-item -1",
    "none 1",
    "default",
    "\"<\"",
    "\">\"",
    "''",
    "'\u{201c}' '\u{201d}'",
    "\"unterminated",
    "open-quote",
    "close-quote",
    "no-open-quote",
    "counter(a)",
    "counter(a, upper-roman)",
    "counter(a, none)",
    "counter(a, bogus)",
    "counter(",
    "counters(a, '.')",
    "counters(a, '.', lower-greek)",
    "counters(a)",
    "attr(title)",
    "attr(value)",
    "url(a.png)",
    "url('a b')",
    "url(",
    "url()",
    "url(//host/x)",
    "url(http://[::1]:99999/)",
    "url(http://%zz/)",
    "url(../../../../../../x)",
    "url(#f)",
    "url(?q)",
    "url(data:,x)",
    "url(\\0)",
    "url(\u{fffd}\u{e9})",
    "linear-gradient(red, blue)",
    "monospace",
    "serif",
    "Ahem",
    "medium",
    "larger",
    "smaller",
    "xx-large",
    "bold",
    "italic",
    "caption",
    "disc",
    "inside",
    "var(--a)",
    "var(--b, 1ex)",
    "var(--nope)",
    "var(--cycle)",
    "var(--url)",
    "var(",
    "!important",
    ",",
    "/",
    "(",
    ")",
    "{",
    "}",
    ";",
    ":",
    "\\",
    "\u{fffd}",
];

const JOINS: &[&str] = &[" ", " ", " ", "", ", ", " / "];

const PRELUDE: &str = ":root { --a: 3ex; --b: red; --cycle: var(--cycle2); --cycle2: var(--cycle); \
                       --url: url(v.png) no-repeat right 1ex bottom 1ch } ";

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

/// A font metrics provider that answers something different every time,
/// most of it nonsense.
struct HostileFonts {
    calls: Cell<usize>,
}

impl HostileFonts {
    fn new() -> HostileFonts {
        HostileFonts {
            calls: Cell::new(0),
        }
    }
}

impl FontMetrics for HostileFonts {
    fn metrics(
        &self,
        families: &[FontFamily],
        size: f32,
        weight: u16,
        style: FontStyle,
    ) -> Option<(f32, f32)> {
        assert!(size.is_finite() && size >= 0.0, "asked about size {size}");
        assert!((1..=1000).contains(&weight), "asked about weight {weight}");
        let _ = (families.len(), style);
        let call = self.calls.get();
        self.calls.set(call + 1);
        match call % 12 {
            0 => None,
            1 => Some((f32::NAN, f32::NAN)),
            2 => Some((f32::INFINITY, f32::NEG_INFINITY)),
            3 => Some((-1.0, -1e30)),
            4 => Some((f32::MAX, f32::MAX)),
            5 => Some((0.0, 0.0)),
            6 => Some((f32::MIN_POSITIVE, 1e-40)),
            7 => Some((1e30, 1e-30)),
            8 => Some((-0.0, f32::NAN)),
            9 => Some((0.8 * size, size)),
            10 => Some((f32::NEG_INFINITY, 3.0)),
            _ => Some((size * 1e20, size * 1e20)),
        }
    }
}

fn finite_lp(value: &LengthPercentage) -> bool {
    value.resolve(100.0).is_finite() && value.resolve(0.0).is_finite()
}

fn finite_lpa(value: &LengthPercentageAuto) -> bool {
    value.resolve(100.0).is_none_or(f32::is_finite)
}

/// What must hold for every style, whatever the input.
fn check_style(style: &ComputedStyle) {
    assert!(style.font_size().is_finite() && style.font_size() >= 0.0);
    assert!(
        style
            .font
            .size_keyword()
            .is_none_or(|factor| factor.is_finite() && factor >= 0.0),
        "size keyword {:?}",
        style.font.size_keyword()
    );
    if let Some(px) = style.line_height_px() {
        assert!(px.is_finite() && px >= 0.0, "line height {px}");
    }
    assert!(finite_lp(&style.paint.extra.background_position.x));
    assert!(finite_lp(&style.paint.extra.background_position.y));
    if let Clip::Rect(rect) = &style.paint.extra.clip {
        for edge in [rect.top, rect.right, rect.bottom, rect.left] {
            assert!(edge.is_none_or(f32::is_finite), "clip edge {edge:?}");
        }
    }
    assert_eq!(
        style.paint.extra.clip.rect().is_some(),
        style.paint.extra.clip != Clip::Auto
    );
    assert!(style.text.extra.orphans >= 1 && style.text.extra.widows >= 1);
    for list in [
        &style.paint.extra.counter_reset,
        &style.paint.extra.counter_increment,
        &style.paint.extra.counter_set,
    ] {
        for counter in list.iter() {
            assert!(!counter.name.is_empty());
            assert!(!counter.name.eq_ignore_ascii_case("none"));
        }
        assert_eq!(list.as_slice().len(), list.len());
    }
    // Quotes answer at any depth.
    for depth in [0, 1, 2, 1000, usize::MAX] {
        let _ = (
            style.text.extra.quotes.open(depth),
            style.text.extra.quotes.close(depth),
        );
    }
    assert!(style.text.border_spacing.0.is_finite() && style.text.border_spacing.1.is_finite());
    assert!(style.text.letter_spacing.is_finite() && style.text.word_spacing.is_finite());
    assert!(finite_lp(&style.text.text_indent));
    for size in [&style.size.width, &style.size.height] {
        if let Size::Px(px) = size {
            assert!(px.is_finite() && *px >= 0.0, "size {px}");
        }
        assert!(size.resolve(100.0).is_none_or(f32::is_finite));
    }
    for margin in [
        &style.margin.top,
        &style.margin.right,
        &style.margin.bottom,
        &style.margin.left,
    ] {
        assert!(finite_lpa(margin));
    }
    for inset in [
        &style.layout.top,
        &style.layout.right,
        &style.layout.bottom,
        &style.layout.left,
    ] {
        assert!(finite_lpa(inset));
    }
    // Addresses are text, whatever was in `url()`.
    if let BackgroundImage::Url(address) = &style.paint.background_image {
        let _ = address.len();
    }
    if let ListStyleImage::Url(address) = &style.text.list_style_image {
        let _ = address.len();
    }
    // Every field can be printed.
    assert!(!format!("{style:?}").is_empty());
}

/// What must hold for the styles of a document, and for the
/// pseudo-element styles in particular: the properties that do not apply
/// to them are untouched.
fn check(doc: &Document, styles: &Styles) {
    for style in styles.unique() {
        check_style(style);
    }
    let zero = LengthPercentageAuto::Px(0.0);
    let mut counted = [0usize; 3];
    let mut next = Some(doc.root());
    while let Some(node) = next {
        next = next_in_tree(doc, node);
        if doc.kind(node) != NodeKind::Element {
            assert!(styles.first_line(node).is_none());
            assert!(styles.first_letter(node).is_none());
            assert!(styles.marker(node).is_none());
            continue;
        }
        let own = styles.get(node);
        if let Some(line) = styles.first_line(node) {
            counted[0] += 1;
            check_style(line);
            assert_eq!(line.layout.display, Display::Inline);
            assert_eq!(line.layout.float, Float::None);
            assert_eq!(line.layout.position, Position::Static);
            assert_eq!(line.paint.extra.clip, Clip::Auto);
            assert_eq!(line.size.width, Size::Auto);
            assert_eq!(line.margin.left, zero);
            assert_eq!(line.padding.top, LengthPercentage::Px(0.0));
            assert_eq!(line.border.top.style, BorderStyle::None);
            assert_eq!(line.paint.content, Content::Normal);
            assert!(line.paint.extra.counter_reset.is_empty());
            // Inherited properties that do not apply come from the element.
            assert_eq!(line.text.white_space, own.text.white_space);
            assert_eq!(line.text.direction, own.text.direction);
            assert_eq!(line.text.extra.quotes, own.text.extra.quotes);
            assert_eq!(line.text.text_align, own.text.text_align);
        }
        if let Some(letter) = styles.first_letter(node) {
            counted[1] += 1;
            check_style(letter);
            assert_eq!(letter.layout.position, Position::Static);
            assert_eq!(letter.paint.extra.clip, Clip::Auto);
            assert_eq!(letter.size.width, Size::Auto);
            assert_eq!(letter.size.height, Size::Auto);
            assert_eq!(letter.paint.content, Content::Normal);
            assert!(letter.paint.extra.counter_increment.is_empty());
            assert!(matches!(
                letter.layout.display,
                Display::Inline | Display::Block
            ));
            let parent = styles.first_line(node).unwrap_or(own);
            assert_eq!(letter.text.white_space, parent.text.white_space);
            assert_eq!(letter.text.extra.quotes, parent.text.extra.quotes);
        }
        if let Some(marker) = styles.marker(node) {
            counted[2] += 1;
            check_style(marker);
            assert_eq!(own.layout.display, Display::ListItem);
            assert_eq!(marker.layout.display, Display::Inline);
            assert_eq!(marker.layout.float, Float::None);
            assert_eq!(marker.layout.position, Position::Static);
            assert_eq!(marker.size.width, Size::Auto);
            assert_eq!(marker.margin.left, zero);
            assert_eq!(marker.border.top.style, BorderStyle::None);
            assert_eq!(
                marker.paint.background_color,
                Color::Rgba(Rgba::TRANSPARENT)
            );
            assert_eq!(marker.paint.background_image, BackgroundImage::None);
            assert_eq!(marker.text.extra.quotes, own.text.extra.quotes);
            assert_eq!(marker.text.list_style_type, own.text.list_style_type);
        }
        let default = styles.marker_or_default(node);
        check_style(&default);
        if styles.marker(node).is_none() {
            assert_eq!(default, ComputedStyle::marker_from(own));
        }
        let _ = (styles.before(node), styles.after(node));
    }
    let stats = styles.stats();
    assert_eq!(
        [
            stats.first_line_styles,
            stats.first_letter_styles,
            stats.marker_styles
        ],
        counted
    );
    assert!(styles.memory().total() > 0);
}

fn next_in_tree(doc: &Document, node: NodeId) -> Option<NodeId> {
    if let Some(child) = doc.first_child(node) {
        return Some(child);
    }
    let mut at = Some(node);
    while let Some(current) = at {
        if let Some(sibling) = doc.next_sibling(current) {
            return Some(sibling);
        }
        at = doc.parent(current);
    }
    None
}

fn viewport() -> Viewport {
    Viewport::new(800.0, 600.0)
}

/// Styles `doc` with `css` every way there is: `compute`, and
/// `compute_with` with a base, hostile fonts and another monospace size.
/// Returns the styles of the last.
fn style_with(doc: &Document, css: &str) -> Styles {
    let sheet = feather_css::parse_stylesheet(css);
    let plain = [SheetRef::new(&sheet)];
    let _ = census(Some(doc), &plain);
    check(doc, &compute(doc, &plain, &viewport()));
    check(
        doc,
        &compute_with(doc, &plain, &viewport(), &Options::default()),
    );
    let fonts = HostileFonts::new();
    let options = Options::new()
        .with_font_metrics(&fonts)
        .with_document_base("https://example.org/a/b/c.html?q#f")
        .with_monospace_font_size(11.5);
    let based = [SheetRef::new(&sheet).with_base("http://[::1]:8080/css/x.css")];
    let styles = compute_with(doc, &based, &viewport(), &options);
    check(doc, &styles);
    styles
}

fn documents() -> [Document; 2] {
    [
        feather_html::parse_document(DOCUMENT),
        // The same without a doctype: quirks mode.
        feather_html::parse_document(DOCUMENT.trim_start_matches("<!doctype html>")),
    ]
}

/// Random values in the new properties, on elements and on every
/// pseudo-element, in standards and in quirks mode.
#[test]
fn random_values_in_the_css2_properties() {
    let docs = documents();
    assert_eq!(docs[1].quirks_mode(), feather_dom::QuirksMode::Quirks);
    let mut random = Random(0x2545_f491_4f6c_dd1d);
    let mut declarations = 0;
    for name in NEW_PROPERTIES {
        for round in 0..6 {
            let mut css = String::from(PRELUDE);
            for target in TARGETS {
                let value = random_value(&mut random);
                css.push_str(&format!("{target} {{ {name}: {value} }}\n"));
                declarations += 1;
            }
            style_with(&docs[round % 2], &css);
        }
        // In style attributes, with a child that inherits the outcome.
        let mut attribute = String::new();
        for _ in 0..4 {
            attribute.push_str(&format!("{name}: {}; ", random_value(&mut random)));
            declarations += 1;
        }
        let attribute = attribute.replace('&', "&amp;").replace('"', "&quot;");
        for doctype in ["<!doctype html>", ""] {
            let html = format!(
                "{doctype}<ol style=\"{attribute}\"><li style=\"{name}: inherit\">x<b>y</b></li></ol>"
            );
            style_with(
                &feather_html::parse_document(&html),
                "li::marker { color: red } li::first-line { color: blue } li::first-letter { float: left }",
            );
        }
    }
    println!(
        "random values in the CSS 2 properties: {declarations} declarations over {} properties, no panic",
        NEW_PROPERTIES.len()
    );
}

/// Every property the engine knows, with random values, in rules for
/// every pseudo-element: what does not apply never shows (checked by
/// `check`), and nothing panics.
#[test]
fn every_property_on_every_pseudo_element() {
    const PSEUDO_TARGETS: &[&str] = &[
        "p::first-line",
        "*::first-line",
        "p::first-letter",
        "*:first-letter",
        "li::marker",
        "*::marker",
        "p::before",
        "li:after",
    ];
    let docs = documents();
    let names = property_names();
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let mut declarations = 0;
    for (index, name) in names.iter().enumerate() {
        let mut css = String::from(PRELUDE);
        for target in PSEUDO_TARGETS {
            css.push_str(&format!(
                "{target} {{ {name}: {}; {name}: {} !important }}\n",
                random_value(&mut random),
                random_value(&mut random)
            ));
            declarations += 2;
        }
        // The values each property is most likely to take, too.
        for value in ["inherit", "initial", "unset", "revert", "0", "auto", "none"] {
            css.push_str(&format!(
                "p::first-line, p::first-letter, li::marker {{ {name}: {value} }}\n"
            ));
            declarations += 1;
        }
        style_with(&docs[index % 2], &css);
    }
    // Everything at once.
    for round in 0..60 {
        let mut css = String::from(PRELUDE);
        for target in PSEUDO_TARGETS {
            css.push_str(&format!("{target} {{"));
            for _ in 0..10 {
                let name = random.pick(&names);
                css.push_str(&format!(" {name}: {};", random_value(&mut random)));
                declarations += 1;
            }
            css.push_str(" }\n");
        }
        style_with(&docs[round % 2], &css);
    }
    println!(
        "every property on every pseudo-element: {declarations} declarations over {} properties, no panic",
        names.len()
    );
}

/// The options of `compute_with` and the base of a sheet take anything.
#[test]
fn hostile_options() {
    let docs = documents();
    let sheet = feather_css::parse_stylesheet(
        "p { width: 3ex; height: 2ch; font: 2ex/3ch Ahem; background: url(a.png) right 1ex bottom 1ch;
             clip: rect(1ex, 1ch, 1ex, 1ch); border-spacing: 1ex 1ch; text-indent: calc(1ex - 1ch) }
         p::first-line { font-size: 5ex; line-height: 2ch } li::marker { font-size: 1ch }
         li { list-style-image: url(../b.png) } q::before { content: url(c.png) url() url(//x) }
         pre { font-size: 2em } code { font-family: monospace; width: 1ex }
         body { --u: url(v.png); background: var(--u) }",
    );
    let long = "x".repeat(100_000);
    let long_address = format!("https://example.org/{long}");
    let bases: [&str; 22] = [
        "",
        " ",
        "x",
        "/",
        "//",
        "///",
        "//host/path",
        "relative/path.css",
        "http://",
        "http:///",
        "https://example.org",
        "https://example.org/%zz/\u{0}/\u{fffd}",
        "http://[::1",
        "http://[::1]:99999/",
        "http://a b/",
        "file:///C:/x/y.css",
        "data:text/css,p{}",
        "javascript:alert(1)",
        "about:blank",
        "blob:https://example.org/uuid",
        &long,
        &long_address,
    ];
    let sizes = [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        -1.0,
        0.0,
        -0.0,
        1e-30,
        1e30,
        f32::MAX,
        13.0,
        16.0,
    ];
    let viewports = [
        Viewport::new(800.0, 600.0),
        Viewport::new(f32::NAN, f32::INFINITY),
        Viewport::new(-5.0, 0.0),
        Viewport::new(1e30, 1e-30),
    ];
    let mut runs = 0;
    for (index, base) in bases.iter().enumerate() {
        let fonts = HostileFonts::new();
        fonts.calls.set(index);
        let options = Options::new()
            .with_font_metrics(&fonts)
            .with_document_base(bases[(index * 7 + 3) % bases.len()])
            .with_monospace_font_size(sizes[index % sizes.len()]);
        let sheets = [
            SheetRef::new(&sheet).with_base(base),
            SheetRef::with_media(&sheet, Some("screen"))
                .with_base(base)
                .in_layer("l"),
            SheetRef::new(&sheet),
        ];
        for doc in &docs {
            for viewport in &viewports {
                check(doc, &compute_with(doc, &sheets, viewport, &options));
                runs += 1;
            }
        }
        assert!(!format!("{options:?}").is_empty());
        assert!(!format!("{:?}", sheets[0]).is_empty());
    }
    for size in sizes {
        let options = Options::new().with_monospace_font_size(size);
        for doc in &docs {
            check(
                doc,
                &compute_with(doc, &[SheetRef::new(&sheet)], &viewports[0], &options),
            );
            runs += 1;
        }
    }
    println!("hostile options: {runs} runs, no panic");
}

const SAMPLE: &str = r#"body { background: #fff url("paper.png") no-repeat fixed right 1ex bottom 10%, url(b.png) }
div { background: url(a.png), url(b.png) repeat-y 50% / cover content-box padding-box red }
p { background-position: left 10px top 2em, center; background-repeat: space round, repeat-x; background-attachment: local, fixed }
#a { clip: rect(1px, 2em, 3ex, auto); clip: rect(1px 2em 3ex 4ch); width: 100; color: 00f; margin: 1 2 3 4 }
ol { counter-reset: item 3 sub -1 other; quotes: "\201C" "\201D" '<' '>'; orphans: 3; widows: 4 }
li { counter-increment: item 2 sub; counter-set: other 7; page-break-before: always; page-break-inside: avoid }
li::marker { content: counter(item, lower-roman) ". "; color: #06c; font: bold 2ex/3ch Ahem, monospace }
p::first-line { font-variant: small-caps; background: yellow url(l.png) 0 0; letter-spacing: 0.1ch }
p:first-letter { float: left; font-size: 3em; margin: 0 0.1em 0 0; border: thin solid; padding: 1ex }
q:before { content: open-quote counters(item, ".", upper-latin) attr(title) url(q.png) } q:after { content: close-quote no-close-quote }
@media screen { pre, code { font: medium/1.2 monospace; width: 80ch } }
@supports (width: 5) { td { width: 50 } }
"#;

/// Every prefix and many suffixes of a sheet that uses all of the new
/// syntax, in standards and in quirks mode.
#[test]
fn truncated_css2_stylesheets() {
    let docs = documents();
    let mut runs = 0;
    for end in 0..=SAMPLE.len() {
        if SAMPLE.is_char_boundary(end) {
            style_with(&docs[end % 2], &SAMPLE[..end]);
            runs += 1;
        }
    }
    for start in (0..SAMPLE.len()).step_by(3) {
        if SAMPLE.is_char_boundary(start) {
            style_with(&docs[start % 2], &SAMPLE[start..]);
            runs += 1;
        }
    }
    println!("truncated CSS 2 style sheets: {runs} runs, no panic");
}

/// The inputs of css-parsing-tests as values of the new properties, as
/// the bodies of pseudo-element rules, as base addresses and as media
/// queries.
#[test]
fn css_parsing_tests_in_the_css2_properties() {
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
    let docs = documents();
    let plain = feather_css::parse_stylesheet("p { background: url(a.png) }");
    let (mut input_count, mut runs) = (0, 0);
    for path in &files {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        // The colour files are thousands of colours and tried elsewhere.
        if name.starts_with("color_") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        let Ok(serde_json::Value::Array(entries)) =
            serde_json::from_str::<serde_json::Value>(&text)
        else {
            continue;
        };
        let inputs: Vec<String> = entries
            .iter()
            .step_by(2)
            .filter_map(|entry| match entry {
                serde_json::Value::String(input) => Some(input.clone()),
                serde_json::Value::Object(fields) => fields
                    .values()
                    .find_map(|value| value.as_str().map(str::to_string)),
                _ => None,
            })
            .collect();
        for (index, input) in inputs.iter().enumerate() {
            input_count += 1;
            let doc = &docs[index % 2];
            style_with(
                doc,
                &format!(
                    "#a {{ background: {input}; background-position: {input}; background-repeat: {input}; \
                     clip: {input}; clip: rect({input}); counter-reset: {input}; counter-increment: {input}; \
                     counter-set: {input}; quotes: {input}; orphans: {input}; page-break-after: {input} }}\n\
                     p::first-line {{ {input} }} p::first-letter {{ {input} }} li::marker {{ {input} }}\n\
                     li::marker {{ content: {input} }} p::first-line {{ font: {input}; background: {input} }}\n\
                     p::{input} {{ color: red }} p:first-line{input} {{ color: red }}\n\
                     li {{ list-style: url({input}); content: counter({input}) counters(a, {input}) }}"
                ),
            );
            // As a base address, and as media.
            let options = Options::new().with_document_base(input);
            let sheets = [SheetRef::new(&plain).with_base(input)];
            check(doc, &compute_with(doc, &sheets, &viewport(), &options));
            let _ = media_matches(input, &viewport());
            let _ = media_matches(input, &Viewport::new(f32::NAN, -1.0));
            let _ = supports(&format!("clip: {input}"));
            runs += 2;
        }
    }
    println!(
        "css-parsing-tests in the CSS 2 properties: {input_count} inputs, {runs} runs, no panic"
    );
    assert!(input_count > 250, "{input_count} inputs");
}

fn nested(open: &str, close: &str, depth: usize, middle: &str) -> String {
    format!("{}{middle}{}", open.repeat(depth), close.repeat(depth))
}

/// Deep and wide: values nested 10,000 deep in the new properties, lists
/// of 50,000 counters, quotes and layers, and a document 10,000 deep in
/// which every element has every pseudo-element.
#[test]
fn deep_and_wide_css2_inputs() {
    let started = Instant::now();
    let docs = documents();
    for depth in [10, 257, 10_000] {
        for css in [
            format!("p {{ clip: {} }}", nested("rect(", ")", depth, "1px")),
            format!(
                "p {{ clip: rect({}, 0, 0, 0) }}",
                nested("calc(", ")", depth, "1ex")
            ),
            format!(
                "p {{ background-position: {} {} }}",
                nested("calc(", ")", depth, "1ch"),
                nested("(", ")", depth, "1px")
            ),
            format!("p {{ background: {} }}", nested("url(", ")", depth, "x")),
            format!(
                "p {{ background: {} red }}",
                "url(a.png) no-repeat 1px 1px,".repeat(depth)
            ),
            format!(
                "p {{ background-repeat: {}repeat }}",
                "repeat,".repeat(depth)
            ),
            format!(
                "p {{ background-position: {}0 0 }}",
                "left 1ex top 1ch,".repeat(depth)
            ),
            format!("ol {{ counter-reset: {} }}", "c 1 ".repeat(depth)),
            format!("li {{ counter-increment: {} }}", "c ".repeat(depth)),
            format!("li {{ counter-set: {} }}", "c -1 d ".repeat(depth)),
            format!("q {{ quotes: {} }}", "'a' 'b' ".repeat(depth)),
            format!("q {{ quotes: {} }}", "'a' ".repeat(depth)),
            format!(
                "q::before {{ content: {} }}",
                "open-quote counter(c) ".repeat(depth)
            ),
            format!(
                "p::first-line {{ {} }}",
                "color: red; background: blue; ".repeat(depth)
            ),
            format!("p{} {{ color: red }}", "::first-line".repeat(depth)),
            format!("p{} {{ color: red }}", ":first-letter".repeat(depth)),
            format!(
                "{} {{ color: red }}",
                nested(":is(", ")", depth, "li::marker")
            ),
            nested("p::first-line { ", " }", depth, "color: red;"),
        ] {
            style_with(&docs[depth % 2], &css);
        }
    }
    // Long lists are kept whole.
    let doc = &docs[0];
    let styles = style_with(
        doc,
        &format!(
            "ol {{ counter-reset: {} }} q {{ quotes: {} }}",
            "c 1 ".repeat(50_000),
            "'a' 'b' ".repeat(50_000)
        ),
    );
    let ol = feather_style::query_selector(doc, doc.root(), "ol")
        .unwrap()
        .unwrap();
    assert_eq!(styles.get(ol).paint.extra.counter_reset.len(), 50_000);

    // A deep document where everything has every pseudo-element.
    let html = format!(
        "<!doctype html><body>{}",
        nested(
            "<ul><li class=d>",
            "</li></ul>",
            5_000,
            "<span id=deep>deep</span>"
        )
    );
    let deep = feather_html::parse_document(&html);
    let styles = style_with(
        &deep,
        "li { font-size: 1.001em; counter-increment: c; background-position: 1ex 1ch }
         *::first-line { font-size: 1.01em; background: url(l.png) }
         *::first-letter { font-size: 2ex; float: left; margin: 1ch }
         *::marker { font-size: 0.9em; content: counter(c) }
         li::before { content: counters(c, '.') } li::after { content: close-quote }
         li li li:nth-child(odd)::first-line { color: red }",
    );
    let stats = styles.stats();
    assert!(stats.marker_styles >= 5_000, "{}", stats.marker_styles);
    assert!(stats.first_line_styles >= 10_000);
    assert!(stats.first_letter_styles >= 10_000);
    println!(
        "deep and wide CSS 2 inputs: {} elements, {} first lines, {} first letters, {} markers, {:?}",
        stats.elements,
        stats.first_line_styles,
        stats.first_letter_styles,
        stats.marker_styles,
        started.elapsed()
    );
    assert!(
        started.elapsed() < Duration::from_secs(180),
        "{:?}",
        started.elapsed()
    );
}

/// `media_matches` answers for anything.
#[test]
fn media_matches_takes_anything() {
    let viewport = viewport();
    let long = "(".repeat(100_000);
    for query in [
        "",
        " \t\n",
        "screen",
        "not all",
        "(",
        ")",
        ",",
        ",,,",
        "screen and",
        "and",
        "(width: 1e39px)",
        "(min-width: calc(1px / 0))",
        "(width: 1ex)",
        "not (width)",
        "only",
        "\u{0}",
        "\u{fffd}",
        "screen, print, (",
        long.as_str(),
    ] {
        for viewport in [
            viewport,
            Viewport::new(f32::NAN, f32::NAN),
            Viewport::new(f32::INFINITY, -1.0),
        ] {
            let _ = media_matches(query, &viewport);
        }
    }
    assert!(media_matches("", &viewport));
    assert!(media_matches("  ", &viewport));
    assert!(media_matches("screen", &viewport));
    assert!(!media_matches("print", &viewport));
    assert!(!media_matches("(", &viewport));
    assert!(media_matches("print, screen", &viewport));
    // It is the test `SheetRef::with_media` makes.
    let doc = feather_html::parse_document("<!doctype html><p>x</p>");
    let sheet = feather_css::parse_stylesheet("p { color: red }");
    let p = feather_style::query_selector(&doc, doc.root(), "p")
        .unwrap()
        .unwrap();
    for query in [
        "",
        "screen",
        "print",
        "(min-width: 801px)",
        "(max-width: 50em)",
        "screen and",
        "not print",
        "(orientation: landscape)",
        "tv, (",
    ] {
        let sheets = [SheetRef::with_media(&sheet, Some(query))];
        let styles = compute(&doc, &sheets, &viewport);
        assert_eq!(
            styles.get(p).color() == common::RED,
            media_matches(query, &viewport),
            "{query}"
        );
    }
}

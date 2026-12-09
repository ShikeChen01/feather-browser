//! Coverage of CSS 2.1 measured by its own property table: every property
//! of Appendix F (https://www.w3.org/TR/CSS21/propidx.html) except the
//! aural ones, with every keyword value, representative lengths,
//! percentages and colours, and `inherit`. Each value has to be
//! understood (not dropped) and to compute to the value written beside it.
//!
//! ```text
//! cargo test -p feather-style --target-dir target/style --test css21 -- --nocapture
//! ```
//!
//! prints the numbers.

mod common;

use common::*;
use feather_style::{
    BackgroundImage, Clip, Color, ComputedStyle, Content, ContentItem, FontFamily,
    LengthPercentage as LP, LengthPercentageAuto as LPA, LineHeight, ListStyleImage, MaxSize,
    Quotes, Rgba, SheetRef, Size, VerticalAlign, ZIndex, census, property_names,
};

/// The properties of Appendix F that are not for aural media, in the
/// order of the table: 95 of its 115.
const APPENDIX_F: [&str; 95] = [
    "background-attachment",
    "background-color",
    "background-image",
    "background-position",
    "background-repeat",
    "background",
    "border-collapse",
    "border-color",
    "border-spacing",
    "border-style",
    "border-top",
    "border-right",
    "border-bottom",
    "border-left",
    "border-top-color",
    "border-right-color",
    "border-bottom-color",
    "border-left-color",
    "border-top-style",
    "border-right-style",
    "border-bottom-style",
    "border-left-style",
    "border-top-width",
    "border-right-width",
    "border-bottom-width",
    "border-left-width",
    "border-width",
    "border",
    "bottom",
    "caption-side",
    "clear",
    "clip",
    "color",
    "content",
    "counter-increment",
    "counter-reset",
    "cursor",
    "direction",
    "display",
    "empty-cells",
    "float",
    "font-family",
    "font-size",
    "font-style",
    "font-variant",
    "font-weight",
    "font",
    "height",
    "left",
    "letter-spacing",
    "line-height",
    "list-style-image",
    "list-style-position",
    "list-style-type",
    "list-style",
    "margin-right",
    "margin-left",
    "margin-top",
    "margin-bottom",
    "margin",
    "max-height",
    "max-width",
    "min-height",
    "min-width",
    "orphans",
    "outline-color",
    "outline-style",
    "outline-width",
    "outline",
    "overflow",
    "padding-top",
    "padding-right",
    "padding-bottom",
    "padding-left",
    "padding",
    "page-break-after",
    "page-break-before",
    "page-break-inside",
    "position",
    "quotes",
    "right",
    "table-layout",
    "text-align",
    "text-decoration",
    "text-indent",
    "text-transform",
    "top",
    "unicode-bidi",
    "vertical-align",
    "visibility",
    "white-space",
    "widows",
    "width",
    "word-spacing",
    "z-index",
];

/// The aural properties of Appendix F, which this engine leaves out.
const AURAL: [&str; 20] = [
    "azimuth",
    "cue-after",
    "cue-before",
    "cue",
    "elevation",
    "pause-after",
    "pause-before",
    "pause",
    "pitch-range",
    "pitch",
    "play-during",
    "richness",
    "speak-header",
    "speak-numeral",
    "speak-punctuation",
    "speak",
    "speech-rate",
    "stress",
    "voice-family",
    "volume",
];

/// One property: the values to try, each with the computed value expected
/// (in the notation of [`value_of`]), and declarations the values need
/// beside them to show (a border width is 0 without a border style).
struct Entry {
    name: String,
    context: &'static str,
    values: Vec<(String, String)>,
}

fn entry(name: &str, context: &'static str, values: &[(&str, &str)]) -> Entry {
    Entry {
        name: name.to_string(),
        context,
        values: values
            .iter()
            .map(|(value, expected)| (value.to_string(), expected.to_string()))
            .collect(),
    }
}

/// An entry whose values compute to themselves.
fn keywords(name: &str, values: &[&str]) -> Entry {
    Entry {
        name: name.to_string(),
        context: "",
        values: values
            .iter()
            .map(|value| (value.to_string(), value.to_string()))
            .collect(),
    }
}

const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];

const BORDER_STYLES: [&str; 10] = [
    "none", "hidden", "dotted", "dashed", "solid", "double", "groove", "ridge", "inset", "outset",
];

/// CSS 2.1 section 4.3.6: the seventeen colour keywords.
const COLOURS: [(&str, &str); 17] = [
    ("maroon", "rgb(128, 0, 0)"),
    ("red", "rgb(255, 0, 0)"),
    ("orange", "rgb(255, 165, 0)"),
    ("yellow", "rgb(255, 255, 0)"),
    ("olive", "rgb(128, 128, 0)"),
    ("purple", "rgb(128, 0, 128)"),
    ("fuchsia", "rgb(255, 0, 255)"),
    ("white", "rgb(255, 255, 255)"),
    ("lime", "rgb(0, 255, 0)"),
    ("green", "rgb(0, 128, 0)"),
    ("navy", "rgb(0, 0, 128)"),
    ("blue", "rgb(0, 0, 255)"),
    ("aqua", "rgb(0, 255, 255)"),
    ("teal", "rgb(0, 128, 128)"),
    ("black", "rgb(0, 0, 0)"),
    ("silver", "rgb(192, 192, 192)"),
    ("gray", "rgb(128, 128, 128)"),
];

/// CSS 2.1 section 18.2: the system colours. What they are is up to the
/// user agent; they have to be colours.
const SYSTEM_COLOURS: [&str; 28] = [
    "ActiveBorder",
    "ActiveCaption",
    "AppWorkspace",
    "Background",
    "ButtonFace",
    "ButtonHighlight",
    "ButtonShadow",
    "ButtonText",
    "CaptionText",
    "GrayText",
    "Highlight",
    "HighlightText",
    "InactiveBorder",
    "InactiveCaption",
    "InactiveCaptionText",
    "InfoBackground",
    "InfoText",
    "Menu",
    "MenuText",
    "Scrollbar",
    "ThreeDDarkShadow",
    "ThreeDFace",
    "ThreeDHighlight",
    "ThreeDLightShadow",
    "ThreeDShadow",
    "Window",
    "WindowFrame",
    "WindowText",
];

/// The table. The element the values are tried on is a `span` (so that
/// the user-agent sheet says nothing about it) in a `div`, both with a
/// 16px font.
fn table() -> Vec<Entry> {
    let mut t: Vec<Entry> = Vec::new();
    let colours = |more: &[(&str, &str)]| -> Vec<(String, String)> {
        COLOURS
            .iter()
            .chain(more)
            .map(|(value, expected)| (value.to_string(), expected.to_string()))
            .collect()
    };
    let hex_and_rgb: [(&str, &str); 8] = [
        ("#f00", "rgb(255, 0, 0)"),
        ("#00FF00", "rgb(0, 255, 0)"),
        ("#1a2B3c", "rgb(26, 43, 60)"),
        ("rgb(1, 2, 3)", "rgb(1, 2, 3)"),
        ("rgb(100%, 0%, 50%)", "rgb(255, 0, 128)"),
        ("rgb(300, -5, 128)", "rgb(255, 0, 128)"),
        ("rgb(110%, 0%, 0%)", "rgb(255, 0, 0)"),
        ("RED", "rgb(255, 0, 0)"),
    ];

    t.push(keywords("background-attachment", &["scroll", "fixed"]));
    let mut background_colours = colours(&hex_and_rgb);
    background_colours.push(("transparent".into(), "rgba(0, 0, 0, 0)".into()));
    t.push(Entry {
        name: "background-color".into(),
        context: "",
        values: background_colours,
    });
    t.push(entry(
        "background-image",
        "",
        &[
            ("none", "none"),
            ("url(a.png)", "url(\"a.png\")"),
            ("url(\"b c.png\")", "url(\"b c.png\")"),
            ("url( 'd.png' )", "url(\"d.png\")"),
        ],
    ));
    t.push(entry(
        "background-position",
        "",
        &[
            ("0% 0%", "0% 0%"),
            ("10px 20px", "10px 20px"),
            ("25% 75%", "25% 75%"),
            ("2em 10%", "32px 10%"),
            ("-1px -2px", "-1px -2px"),
            ("10px", "10px 50%"),
            ("30%", "30% 50%"),
            ("left", "0% 50%"),
            ("center", "50% 50%"),
            ("right", "100% 50%"),
            ("top", "50% 0%"),
            ("bottom", "50% 100%"),
            ("left top", "0% 0%"),
            ("top left", "0% 0%"),
            ("center top", "50% 0%"),
            ("top center", "50% 0%"),
            ("right top", "100% 0%"),
            ("top right", "100% 0%"),
            ("left center", "0% 50%"),
            ("center left", "0% 50%"),
            ("center center", "50% 50%"),
            ("right center", "100% 50%"),
            ("center right", "100% 50%"),
            ("left bottom", "0% 100%"),
            ("bottom left", "0% 100%"),
            ("center bottom", "50% 100%"),
            ("bottom center", "50% 100%"),
            ("right bottom", "100% 100%"),
            ("bottom right", "100% 100%"),
            ("left 10px", "0% 10px"),
            ("center 20%", "50% 20%"),
            ("right 1em", "100% 16px"),
            ("10px top", "10px 0%"),
            ("20% center", "20% 50%"),
            ("1em bottom", "16px 100%"),
        ],
    ));
    t.push(keywords(
        "background-repeat",
        &["repeat", "repeat-x", "repeat-y", "no-repeat"],
    ));
    // color image repeat attachment position
    t.push(entry(
        "background",
        "",
        &[
            ("red", "rgb(255, 0, 0) none repeat scroll 0% 0%"),
            ("transparent", "rgba(0, 0, 0, 0) none repeat scroll 0% 0%"),
            ("none", "rgba(0, 0, 0, 0) none repeat scroll 0% 0%"),
            (
                "url(a.png)",
                "rgba(0, 0, 0, 0) url(\"a.png\") repeat scroll 0% 0%",
            ),
            ("no-repeat", "rgba(0, 0, 0, 0) none no-repeat scroll 0% 0%"),
            ("repeat-x", "rgba(0, 0, 0, 0) none repeat-x scroll 0% 0%"),
            ("fixed", "rgba(0, 0, 0, 0) none repeat fixed 0% 0%"),
            ("scroll", "rgba(0, 0, 0, 0) none repeat scroll 0% 0%"),
            ("10px 20px", "rgba(0, 0, 0, 0) none repeat scroll 10px 20px"),
            ("bottom", "rgba(0, 0, 0, 0) none repeat scroll 50% 100%"),
            ("50%", "rgba(0, 0, 0, 0) none repeat scroll 50% 50%"),
            (
                "#00f url(a.png) no-repeat fixed right top",
                "rgb(0, 0, 255) url(\"a.png\") no-repeat fixed 100% 0%",
            ),
            (
                "right top fixed no-repeat url(a.png) #00f",
                "rgb(0, 0, 255) url(\"a.png\") no-repeat fixed 100% 0%",
            ),
            (
                "url(a.png) 10% repeat-y green",
                "rgb(0, 128, 0) url(\"a.png\") repeat-y scroll 10% 50%",
            ),
            (
                "fixed center rgb(1, 2, 3)",
                "rgb(1, 2, 3) none repeat fixed 50% 50%",
            ),
        ],
    ));
    t.push(keywords("border-collapse", &["collapse", "separate"]));
    t.push(entry(
        "border-color",
        "",
        &[
            (
                "red",
                "rgb(255, 0, 0) rgb(255, 0, 0) rgb(255, 0, 0) rgb(255, 0, 0)",
            ),
            (
                "red lime",
                "rgb(255, 0, 0) rgb(0, 255, 0) rgb(255, 0, 0) rgb(0, 255, 0)",
            ),
            (
                "red lime blue",
                "rgb(255, 0, 0) rgb(0, 255, 0) rgb(0, 0, 255) rgb(0, 255, 0)",
            ),
            (
                "red lime blue #fff",
                "rgb(255, 0, 0) rgb(0, 255, 0) rgb(0, 0, 255) rgb(255, 255, 255)",
            ),
            (
                "transparent",
                "rgba(0, 0, 0, 0) rgba(0, 0, 0, 0) rgba(0, 0, 0, 0) rgba(0, 0, 0, 0)",
            ),
        ],
    ));
    t.push(entry(
        "border-spacing",
        "",
        &[
            ("0", "0px 0px"),
            ("2px", "2px 2px"),
            ("1px 3px", "1px 3px"),
            ("1em 0", "16px 0px"),
            ("0.5in 1pt", "48px 1.333px"),
        ],
    ));
    let mut styles: Vec<(String, String)> = BORDER_STYLES
        .iter()
        .map(|style| (style.to_string(), [*style; 4].join(" ")))
        .collect();
    styles.push(("solid dotted".into(), "solid dotted solid dotted".into()));
    styles.push((
        "solid dotted dashed".into(),
        "solid dotted dashed dotted".into(),
    ));
    styles.push((
        "solid dotted dashed double".into(),
        "solid dotted dashed double".into(),
    ));
    t.push(Entry {
        name: "border-style".into(),
        context: "",
        values: styles,
    });
    // width style color
    let side_values: [(&str, &str); 9] = [
        ("2px solid red", "2px solid rgb(255, 0, 0)"),
        ("red solid 2px", "2px solid rgb(255, 0, 0)"),
        ("solid", "3px solid currentcolor"),
        ("thin dashed", "1px dashed currentcolor"),
        ("thick dotted blue", "5px dotted rgb(0, 0, 255)"),
        ("medium double transparent", "3px double rgba(0, 0, 0, 0)"),
        ("1em groove", "16px groove currentcolor"),
        ("red", "0px none rgb(255, 0, 0)"),
        ("none", "0px none currentcolor"),
    ];
    for side in SIDES {
        t.push(entry(&format!("border-{side}"), "", &side_values));
    }
    for side in SIDES {
        let mut values = colours(&hex_and_rgb);
        values.push(("transparent".into(), "rgba(0, 0, 0, 0)".into()));
        t.push(Entry {
            name: format!("border-{side}-color"),
            context: "",
            values,
        });
    }
    for side in SIDES {
        t.push(keywords(&format!("border-{side}-style"), &BORDER_STYLES));
    }
    for side in SIDES {
        t.push(entry(
            &format!("border-{side}-width"),
            "border-style: solid",
            &[
                ("thin", "1px"),
                ("medium", "3px"),
                ("thick", "5px"),
                ("0", "0px"),
                ("2px", "2px"),
                ("1em", "16px"),
                ("0.5cm", "18.898px"),
            ],
        ));
    }
    t.push(entry(
        "border-width",
        "border-style: solid",
        &[
            ("1px", "1px 1px 1px 1px"),
            ("1px 2px", "1px 2px 1px 2px"),
            ("1px 2px 3px", "1px 2px 3px 2px"),
            ("1px 2px 3px 4px", "1px 2px 3px 4px"),
            ("thin thick", "1px 5px 1px 5px"),
            ("medium", "3px 3px 3px 3px"),
            ("1em 0", "16px 0px 16px 0px"),
        ],
    ));
    t.push(entry("border", "", &side_values));
    for name in ["bottom", "left", "right", "top"] {
        t.push(entry(
            name,
            "",
            &[
                ("auto", "auto"),
                ("0", "0px"),
                ("10px", "10px"),
                ("-5px", "-5px"),
                ("50%", "50%"),
                ("-10%", "-10%"),
                ("2em", "32px"),
                ("1in", "96px"),
            ],
        ));
    }
    t.push(keywords("caption-side", &["top", "bottom"]));
    t.push(keywords("clear", &["none", "left", "right", "both"]));
    t.push(entry(
        "clip",
        "",
        &[
            ("auto", "auto"),
            ("rect(1px, 2px, 3px, 4px)", "rect(1px, 2px, 3px, 4px)"),
            ("rect(1px 2px 3px 4px)", "rect(1px, 2px, 3px, 4px)"),
            (
                "rect(auto, auto, auto, auto)",
                "rect(auto, auto, auto, auto)",
            ),
            ("rect(1em, auto, 2em, auto)", "rect(16px, auto, 32px, auto)"),
            ("rect(-1px, 0, 0, -1px)", "rect(-1px, 0px, 0px, -1px)"),
        ],
    ));
    t.push(Entry {
        name: "color".into(),
        context: "",
        values: colours(&hex_and_rgb),
    });
    // Tried on `::before`; "none" also stands for "no box".
    t.push(entry(
        "content",
        "",
        &[
            ("normal", "none"),
            ("none", "none"),
            ("\"x\"", "\"x\""),
            ("'a' \"b\"", "\"a\" \"b\""),
            ("url(i.png)", "url(\"i.png\")"),
            ("counter(c)", "counter(c, decimal)"),
            ("counter(c, upper-roman)", "counter(c, upper-roman)"),
            ("counter(c, none)", "counter(c, none)"),
            ("counters(c, \".\")", "counters(c, \".\", decimal)"),
            (
                "counters(c, \".\", lower-greek)",
                "counters(c, \".\", lower-greek)",
            ),
            ("attr(title)", "\"T\""),
            ("attr(missing)", "\"\""),
            ("open-quote", "open-quote"),
            ("close-quote", "close-quote"),
            ("no-open-quote", "no-open-quote"),
            ("no-close-quote", "no-close-quote"),
            (
                "open-quote \"x\" counter(c) attr(title) url(i.png) close-quote",
                "open-quote \"x\" counter(c, decimal) \"T\" url(\"i.png\") close-quote",
            ),
        ],
    ));
    t.push(entry(
        "counter-increment",
        "",
        &[
            ("none", "none"),
            ("a", "a 1"),
            ("a 2", "a 2"),
            ("a -1 b", "a -1 b 1"),
            ("a 2 b 3 c", "a 2 b 3 c 1"),
        ],
    ));
    t.push(entry(
        "counter-reset",
        "",
        &[
            ("none", "none"),
            ("a", "a 0"),
            ("a 2", "a 2"),
            ("a -1 b", "a -1 b 0"),
            ("a 2 b 3 c", "a 2 b 3 c 0"),
        ],
    ));
    let cursors = [
        "auto",
        "crosshair",
        "default",
        "pointer",
        "move",
        "e-resize",
        "ne-resize",
        "nw-resize",
        "n-resize",
        "se-resize",
        "sw-resize",
        "s-resize",
        "w-resize",
        "text",
        "wait",
        "help",
        "progress",
    ];
    let mut cursor = keywords("cursor", &cursors);
    // The addresses before the keyword are not kept.
    cursor
        .values
        .push(("url(c.cur), pointer".into(), "pointer".into()));
    cursor
        .values
        .push(("url(a.cur), url(b.cur), text".into(), "text".into()));
    t.push(cursor);
    t.push(keywords("direction", &["ltr", "rtl"]));
    t.push(keywords(
        "display",
        &[
            "inline",
            "block",
            "list-item",
            "inline-block",
            "table",
            "inline-table",
            "table-row-group",
            "table-header-group",
            "table-footer-group",
            "table-row",
            "table-column-group",
            "table-column",
            "table-cell",
            "table-caption",
            "none",
        ],
    ));
    t.push(keywords("empty-cells", &["show", "hide"]));
    t.push(keywords("float", &["left", "right", "none"]));
    t.push(entry(
        "font-family",
        "",
        &[
            ("serif", "serif"),
            ("sans-serif", "sans-serif"),
            ("cursive", "cursive"),
            ("fantasy", "fantasy"),
            ("monospace", "monospace"),
            ("Arial", "\"Arial\""),
            ("Arial, sans-serif", "\"Arial\", sans-serif"),
            (
                "\"Times New Roman\", Times, serif",
                "\"Times New Roman\", \"Times\", serif",
            ),
            (
                "New   Century Schoolbook, 'serif'",
                "\"New Century Schoolbook\", \"serif\"",
            ),
        ],
    ));
    t.push(entry(
        "font-size",
        "",
        &[
            ("xx-small", "9.6px"),
            ("x-small", "12px"),
            ("small", "14.222px"),
            ("medium", "16px"),
            ("large", "19.2px"),
            ("x-large", "24px"),
            ("xx-large", "32px"),
            ("larger", "19.2px"),
            ("smaller", "13.333px"),
            ("20px", "20px"),
            ("12pt", "16px"),
            ("2em", "32px"),
            ("1ex", "8px"),
            ("150%", "24px"),
            ("0", "0px"),
        ],
    ));
    t.push(keywords("font-style", &["normal", "italic", "oblique"]));
    t.push(keywords("font-variant", &["normal", "small-caps"]));
    t.push(entry(
        "font-weight",
        "",
        &[
            ("normal", "400"),
            ("bold", "700"),
            ("bolder", "700"),
            ("lighter", "100"),
            ("100", "100"),
            ("200", "200"),
            ("300", "300"),
            ("400", "400"),
            ("500", "500"),
            ("600", "600"),
            ("700", "700"),
            ("800", "800"),
            ("900", "900"),
        ],
    ));
    // style variant weight size/line-height family
    t.push(entry(
        "font",
        "",
        &[
            ("12px serif", "normal normal 400 12px/normal serif"),
            (
                "italic small-caps bold 2em/1.5 Arial, sans-serif",
                "italic small-caps 700 32px/1.5 \"Arial\", sans-serif",
            ),
            (
                "bold italic 10px/20px monospace",
                "italic normal 700 10px/20px monospace",
            ),
            (
                "normal normal normal large/normal fantasy",
                "normal normal 400 19.2px/normal fantasy",
            ),
            (
                "oblique 120%/120% cursive",
                "oblique normal 400 19.2px/23.04px cursive",
            ),
            (
                "small-caps 900 x-small \"Some Font\"",
                "normal small-caps 900 12px/normal \"Some Font\"",
            ),
            (
                "lighter smaller/2em a b c",
                "normal normal 100 13.333px/26.667px \"a b c\"",
            ),
            ("caption", "normal normal 400 13px/normal system-ui"),
            ("icon", "normal normal 400 13px/normal system-ui"),
            ("menu", "normal normal 400 13px/normal system-ui"),
            ("message-box", "normal normal 400 13px/normal system-ui"),
            ("small-caption", "normal normal 400 13px/normal system-ui"),
            ("status-bar", "normal normal 400 13px/normal system-ui"),
        ],
    ));
    for name in ["height", "width"] {
        t.push(entry(
            name,
            "",
            &[
                ("auto", "auto"),
                ("0", "0px"),
                ("100px", "100px"),
                ("50%", "50%"),
                ("2em", "32px"),
                ("1cm", "37.795px"),
            ],
        ));
    }
    for name in ["letter-spacing", "word-spacing"] {
        t.push(entry(
            name,
            "",
            &[
                ("normal", "0px"),
                ("0", "0px"),
                ("2px", "2px"),
                ("-1px", "-1px"),
                ("0.5em", "8px"),
            ],
        ));
    }
    t.push(entry(
        "line-height",
        "",
        &[
            ("normal", "normal"),
            ("1.5", "1.5"),
            ("0", "0"),
            ("20px", "20px"),
            ("2em", "32px"),
            ("150%", "24px"),
            ("1in", "96px"),
        ],
    ));
    t.push(entry(
        "list-style-image",
        "",
        &[("none", "none"), ("url(b.gif)", "url(\"b.gif\")")],
    ));
    t.push(keywords("list-style-position", &["inside", "outside"]));
    t.push(entry(
        "list-style-type",
        "",
        &[
            ("disc", "disc"),
            ("circle", "circle"),
            ("square", "square"),
            ("decimal", "decimal"),
            ("decimal-leading-zero", "decimal-leading-zero"),
            ("lower-roman", "lower-roman"),
            ("upper-roman", "upper-roman"),
            ("lower-greek", "lower-greek"),
            // "lower-latin or lower-alpha": one numbering, kept under one
            // name.
            ("lower-latin", "lower-alpha"),
            ("upper-latin", "upper-alpha"),
            ("armenian", "armenian"),
            ("georgian", "georgian"),
            ("lower-alpha", "lower-alpha"),
            ("upper-alpha", "upper-alpha"),
            ("none", "none"),
        ],
    ));
    // type position image
    t.push(entry(
        "list-style",
        "",
        &[
            ("square", "square outside none"),
            ("inside", "disc inside none"),
            ("outside", "disc outside none"),
            ("url(b.gif)", "disc outside url(\"b.gif\")"),
            ("none", "none outside none"),
            (
                "lower-roman inside url(b.gif)",
                "lower-roman inside url(\"b.gif\")",
            ),
            (
                "url(b.gif) inside upper-latin",
                "upper-alpha inside url(\"b.gif\")",
            ),
            ("none inside", "none inside none"),
            ("none url(b.gif)", "none outside url(\"b.gif\")"),
            ("circle none", "circle outside none"),
            ("none none", "none outside none"),
        ],
    ));
    for side in ["right", "left", "top", "bottom"] {
        t.push(entry(
            &format!("margin-{side}"),
            "",
            &[
                ("auto", "auto"),
                ("0", "0px"),
                ("10px", "10px"),
                ("-10px", "-10px"),
                ("10%", "10%"),
                ("1em", "16px"),
            ],
        ));
    }
    t.push(entry(
        "margin",
        "",
        &[
            ("1px", "1px 1px 1px 1px"),
            ("1px 2px", "1px 2px 1px 2px"),
            ("1px 2px 3px", "1px 2px 3px 2px"),
            ("1px 2px 3px 4px", "1px 2px 3px 4px"),
            ("auto", "auto auto auto auto"),
            ("0 auto", "0px auto 0px auto"),
            ("-1em 10%", "-16px 10% -16px 10%"),
        ],
    ));
    for name in ["max-height", "max-width"] {
        t.push(entry(
            name,
            "",
            &[
                ("none", "none"),
                ("0", "0px"),
                ("100px", "100px"),
                ("50%", "50%"),
                ("2em", "32px"),
            ],
        ));
    }
    for name in ["min-height", "min-width"] {
        t.push(entry(
            name,
            "",
            &[
                ("0", "0px"),
                ("100px", "100px"),
                ("50%", "50%"),
                ("2em", "32px"),
            ],
        ));
    }
    t.push(entry("orphans", "", &[("2", "2"), ("1", "1"), ("5", "5")]));
    let mut outline_colours = colours(&hex_and_rgb);
    // `invert` is drawn in the text colour.
    outline_colours.push(("invert".into(), "currentcolor".into()));
    t.push(Entry {
        name: "outline-color".into(),
        context: "",
        values: outline_colours,
    });
    t.push(keywords(
        "outline-style",
        &[
            "none", "dotted", "dashed", "solid", "double", "groove", "ridge", "inset", "outset",
        ],
    ));
    t.push(entry(
        "outline-width",
        "outline-style: solid",
        &[
            ("thin", "1px"),
            ("medium", "3px"),
            ("thick", "5px"),
            ("0", "0px"),
            ("2px", "2px"),
            ("1em", "16px"),
        ],
    ));
    // color style width
    t.push(entry(
        "outline",
        "",
        &[
            ("1px solid red", "rgb(255, 0, 0) solid 1px"),
            ("red solid 1px", "rgb(255, 0, 0) solid 1px"),
            ("dotted", "currentcolor dotted 3px"),
            ("invert dashed thick", "currentcolor dashed 5px"),
            ("thin double", "currentcolor double 1px"),
            ("blue", "rgb(0, 0, 255) none 0px"),
            ("none", "currentcolor none 0px"),
        ],
    ));
    t.push(keywords(
        "overflow",
        &["visible", "hidden", "scroll", "auto"],
    ));
    for side in SIDES {
        t.push(entry(
            &format!("padding-{side}"),
            "",
            &[
                ("0", "0px"),
                ("10px", "10px"),
                ("10%", "10%"),
                ("1em", "16px"),
            ],
        ));
    }
    t.push(entry(
        "padding",
        "",
        &[
            ("1px", "1px 1px 1px 1px"),
            ("1px 2px", "1px 2px 1px 2px"),
            ("1px 2px 3px", "1px 2px 3px 2px"),
            ("1px 2px 3px 4px", "1px 2px 3px 4px"),
            ("1em 10%", "16px 10% 16px 10%"),
        ],
    ));
    for name in ["page-break-after", "page-break-before"] {
        t.push(keywords(
            name,
            &["auto", "always", "avoid", "left", "right"],
        ));
    }
    t.push(keywords("page-break-inside", &["avoid", "auto"]));
    t.push(keywords(
        "position",
        &["static", "relative", "absolute", "fixed"],
    ));
    t.push(entry(
        "quotes",
        "",
        &[
            ("none", "none"),
            ("\"<\" \">\"", "\"<\" \">\""),
            (
                "'\u{ab}' '\u{bb}' '\u{2039}' '\u{203a}'",
                "\"\u{ab}\" \"\u{bb}\" \"\u{2039}\" \"\u{203a}\"",
            ),
        ],
    ));
    t.push(keywords("table-layout", &["auto", "fixed"]));
    t.push(keywords(
        "text-align",
        &["left", "right", "center", "justify"],
    ));
    t.push(entry(
        "text-decoration",
        "",
        &[
            ("none", "none"),
            ("underline", "underline"),
            ("overline", "overline"),
            ("line-through", "line-through"),
            // "Conforming user agents may simply not blink the text."
            ("blink", "none"),
            ("underline overline", "underline overline"),
            ("line-through underline", "underline line-through"),
            (
                "underline overline line-through blink",
                "underline overline line-through",
            ),
        ],
    ));
    t.push(entry(
        "text-indent",
        "",
        &[
            ("0", "0px"),
            ("2em", "32px"),
            ("10%", "10%"),
            ("-1em", "-16px"),
            ("5px", "5px"),
        ],
    ));
    t.push(keywords(
        "text-transform",
        &["capitalize", "uppercase", "lowercase", "none"],
    ));
    t.push(keywords(
        "unicode-bidi",
        &["normal", "embed", "bidi-override"],
    ));
    t.push(entry(
        "vertical-align",
        "",
        &[
            ("baseline", "baseline"),
            ("sub", "sub"),
            ("super", "super"),
            ("top", "top"),
            ("text-top", "text-top"),
            ("middle", "middle"),
            ("bottom", "bottom"),
            ("text-bottom", "text-bottom"),
            ("10%", "10%"),
            ("-50%", "-50%"),
            ("5px", "5px"),
            ("-0.5em", "-8px"),
        ],
    ));
    t.push(keywords("visibility", &["visible", "hidden", "collapse"]));
    t.push(keywords(
        "white-space",
        &["normal", "pre", "nowrap", "pre-wrap", "pre-line"],
    ));
    t.push(entry("widows", "", &[("2", "2"), ("1", "1"), ("5", "5")]));
    t.push(entry(
        "z-index",
        "",
        &[("auto", "auto"), ("0", "0"), ("5", "5"), ("-3", "-3")],
    ));
    t
}

// ----- computed values as text -----

/// A number with at most three decimals.
fn n(value: f32) -> String {
    let rounded = (value * 1000.0).round() / 1000.0;
    let text = format!("{rounded}");
    if text == "-0" { "0".into() } else { text }
}

fn px(value: f32) -> String {
    format!("{}px", n(value))
}

fn lp(value: &LP) -> String {
    match value {
        LP::Px(v) => px(*v),
        LP::Percent(v) => format!("{}%", n(*v)),
        LP::Calc(node) => format!("calc({} of 100)", n(node.resolve(100.0))),
    }
}

fn lpa(value: &LPA) -> String {
    match value {
        LPA::Auto => "auto".into(),
        LPA::Px(v) => px(*v),
        LPA::Percent(v) => format!("{}%", n(*v)),
        LPA::Calc(node) => format!("calc({} of 100)", n(node.resolve(100.0))),
    }
}

fn size(value: &Size) -> String {
    match value {
        Size::Auto => "auto".into(),
        Size::Px(v) => px(*v),
        Size::Percent(v) => format!("{}%", n(*v)),
        other => format!("{other:?}"),
    }
}

fn max_size(value: &MaxSize) -> String {
    match value {
        MaxSize::None => "none".into(),
        MaxSize::Px(v) => px(*v),
        MaxSize::Percent(v) => format!("{}%", n(*v)),
        other => format!("{other:?}"),
    }
}

fn rgba(value: Rgba) -> String {
    if value.a == 255 {
        format!("rgb({}, {}, {})", value.r, value.g, value.b)
    } else {
        format!(
            "rgba({}, {}, {}, {})",
            value.r,
            value.g,
            value.b,
            n(f32::from(value.a) / 255.0)
        )
    }
}

fn color(value: Color) -> String {
    match value {
        Color::CurrentColor => "currentcolor".into(),
        Color::Rgba(value) => rgba(value),
    }
}

fn url(address: &str) -> String {
    format!("url(\"{address}\")")
}

fn content(style: Option<&ComputedStyle>) -> String {
    let Some(style) = style else {
        return "none".into();
    };
    match &style.paint.content {
        Content::Normal => "normal".into(),
        Content::None => "none".into(),
        Content::Items(items) => items
            .iter()
            .map(|item| match item {
                ContentItem::Text(text) => format!("\"{text}\""),
                ContentItem::Image(address) => url(address),
                ContentItem::OpenQuote => "open-quote".into(),
                ContentItem::CloseQuote => "close-quote".into(),
                ContentItem::NoOpenQuote => "no-open-quote".into(),
                ContentItem::NoCloseQuote => "no-close-quote".into(),
                ContentItem::Counter { name, style } => {
                    format!("counter({name}, {})", style.as_css())
                }
                ContentItem::Counters {
                    name,
                    separator,
                    style,
                } => format!("counters({name}, \"{separator}\", {})", style.as_css()),
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

fn four(parts: [String; 4]) -> String {
    parts.join(" ")
}

/// The computed value of a CSS 2.1 property as text: lengths in `px`,
/// colours as `rgb()`, keywords as written, shorthands as their longhands
/// in a fixed order.
fn value_of(style: &ComputedStyle, property: &str) -> String {
    let border_side = |side: &feather_style::BorderSide| {
        format!(
            "{} {} {}",
            px(side.width),
            side.style.as_css(),
            color(side.color)
        )
    };
    let image = |image: &BackgroundImage| match image {
        BackgroundImage::None => "none".to_string(),
        BackgroundImage::Url(address) => url(address),
        BackgroundImage::Gradient(_) => "gradient".to_string(),
        BackgroundImage::Other => "other".to_string(),
    };
    let bullet = |image: &ListStyleImage| match image {
        ListStyleImage::None => "none".to_string(),
        ListStyleImage::Url(address) => url(address),
    };
    let position = || {
        format!(
            "{} {}",
            lp(&style.paint.extra.background_position.x),
            lp(&style.paint.extra.background_position.y)
        )
    };
    let families = || {
        style
            .font
            .family
            .iter()
            .map(|family| match family {
                FontFamily::Named(name) => format!("\"{name}\""),
                FontFamily::Generic(generic) => generic.as_css().to_string(),
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let line_height = || match style.font.line_height {
        LineHeight::Normal => "normal".to_string(),
        LineHeight::Number(number) => n(number),
        LineHeight::Px(v) => px(v),
    };
    let counters = |list: &feather_style::CounterList| {
        if list.is_empty() {
            "none".to_string()
        } else {
            list.iter()
                .map(|counter| format!("{} {}", counter.name, counter.value))
                .collect::<Vec<_>>()
                .join(" ")
        }
    };
    let border = &style.border;
    match property {
        "background-attachment" => style.paint.background_attachment.as_css().into(),
        "background-color" => color(style.paint.background_color),
        "background-image" => image(&style.paint.background_image),
        "background-position" => position(),
        "background-repeat" => style.paint.background_repeat.as_css().into(),
        "background" => format!(
            "{} {} {} {} {}",
            color(style.paint.background_color),
            image(&style.paint.background_image),
            style.paint.background_repeat.as_css(),
            style.paint.background_attachment.as_css(),
            position()
        ),
        "border-collapse" => style.text.border_collapse.as_css().into(),
        "border-color" => four([
            color(border.top.color),
            color(border.right.color),
            color(border.bottom.color),
            color(border.left.color),
        ]),
        "border-spacing" => format!(
            "{} {}",
            px(style.text.border_spacing.0),
            px(style.text.border_spacing.1)
        ),
        "border-style" => four([
            border.top.style.as_css().into(),
            border.right.style.as_css().into(),
            border.bottom.style.as_css().into(),
            border.left.style.as_css().into(),
        ]),
        "border-top" => border_side(&border.top),
        "border-right" => border_side(&border.right),
        "border-bottom" => border_side(&border.bottom),
        "border-left" => border_side(&border.left),
        "border-top-color" => color(border.top.color),
        "border-right-color" => color(border.right.color),
        "border-bottom-color" => color(border.bottom.color),
        "border-left-color" => color(border.left.color),
        "border-top-style" => border.top.style.as_css().into(),
        "border-right-style" => border.right.style.as_css().into(),
        "border-bottom-style" => border.bottom.style.as_css().into(),
        "border-left-style" => border.left.style.as_css().into(),
        "border-top-width" => px(border.top.width),
        "border-right-width" => px(border.right.width),
        "border-bottom-width" => px(border.bottom.width),
        "border-left-width" => px(border.left.width),
        "border-width" => four([
            px(border.top.width),
            px(border.right.width),
            px(border.bottom.width),
            px(border.left.width),
        ]),
        "border" => {
            let sides = [
                border_side(&border.top),
                border_side(&border.right),
                border_side(&border.bottom),
                border_side(&border.left),
            ];
            if sides.iter().all(|side| *side == sides[0]) {
                sides[0].clone()
            } else {
                sides.join(" / ")
            }
        }
        "bottom" => lpa(&style.layout.bottom),
        "left" => lpa(&style.layout.left),
        "right" => lpa(&style.layout.right),
        "top" => lpa(&style.layout.top),
        "caption-side" => style.text.caption_side.as_css().into(),
        "clear" => style.layout.clear.as_css().into(),
        "clip" => match &style.paint.extra.clip {
            Clip::Auto => "auto".into(),
            Clip::Rect(rect) => {
                let edge = |edge: Option<f32>| edge.map_or("auto".to_string(), px);
                format!(
                    "rect({}, {}, {}, {})",
                    edge(rect.top),
                    edge(rect.right),
                    edge(rect.bottom),
                    edge(rect.left)
                )
            }
        },
        "color" => rgba(style.color()),
        "content" => content(Some(style)),
        "counter-increment" => counters(&style.paint.extra.counter_increment),
        "counter-reset" => counters(&style.paint.extra.counter_reset),
        "cursor" => style.text.cursor.as_css().into(),
        "direction" => style.text.direction.as_css().into(),
        "display" => style.layout.display.as_css().into(),
        "empty-cells" => style.text.empty_cells.as_css().into(),
        "float" => style.layout.float.as_css().into(),
        "font-family" => families(),
        "font-size" => px(style.font.size),
        "font-style" => style.font.style.as_css().into(),
        "font-variant" => style.font.variant_caps.as_css().into(),
        "font-weight" => style.font.weight.to_string(),
        "font" => format!(
            "{} {} {} {}/{} {}",
            style.font.style.as_css(),
            style.font.variant_caps.as_css(),
            style.font.weight,
            px(style.font.size),
            line_height(),
            families()
        ),
        "height" => size(&style.size.height),
        "width" => size(&style.size.width),
        "letter-spacing" => px(style.text.letter_spacing),
        "word-spacing" => px(style.text.word_spacing),
        "line-height" => line_height(),
        "list-style-image" => bullet(&style.text.list_style_image),
        "list-style-position" => style.text.list_style_position.as_css().into(),
        "list-style-type" => style.text.list_style_type.as_css().into(),
        "list-style" => format!(
            "{} {} {}",
            style.text.list_style_type.as_css(),
            style.text.list_style_position.as_css(),
            bullet(&style.text.list_style_image)
        ),
        "margin-top" => lpa(&style.margin.top),
        "margin-right" => lpa(&style.margin.right),
        "margin-bottom" => lpa(&style.margin.bottom),
        "margin-left" => lpa(&style.margin.left),
        "margin" => four([
            lpa(&style.margin.top),
            lpa(&style.margin.right),
            lpa(&style.margin.bottom),
            lpa(&style.margin.left),
        ]),
        "max-height" => max_size(&style.size.max_height),
        "max-width" => max_size(&style.size.max_width),
        "min-height" => size(&style.size.min_height),
        "min-width" => size(&style.size.min_width),
        "orphans" => style.text.extra.orphans.to_string(),
        "widows" => style.text.extra.widows.to_string(),
        "outline-color" => color(style.paint.outline_color),
        "outline-style" => style.paint.outline_style.as_css().into(),
        "outline-width" => px(style.paint.outline_width),
        "outline" => format!(
            "{} {} {}",
            color(style.paint.outline_color),
            style.paint.outline_style.as_css(),
            px(style.paint.outline_width)
        ),
        "overflow" => {
            let (x, y) = (style.layout.overflow_x, style.layout.overflow_y);
            if x == y {
                x.as_css().into()
            } else {
                format!("{} {}", x.as_css(), y.as_css())
            }
        }
        "padding-top" => lp(&style.padding.top),
        "padding-right" => lp(&style.padding.right),
        "padding-bottom" => lp(&style.padding.bottom),
        "padding-left" => lp(&style.padding.left),
        "padding" => four([
            lp(&style.padding.top),
            lp(&style.padding.right),
            lp(&style.padding.bottom),
            lp(&style.padding.left),
        ]),
        "page-break-after" => style.paint.extra.page_break_after.as_css().into(),
        "page-break-before" => style.paint.extra.page_break_before.as_css().into(),
        "page-break-inside" => style.paint.extra.page_break_inside.as_css().into(),
        "position" => style.layout.position.as_css().into(),
        "quotes" => match &style.text.extra.quotes {
            Quotes::None => "none".into(),
            Quotes::Pairs(pairs) => pairs
                .iter()
                .map(|(open, close)| format!("\"{open}\" \"{close}\""))
                .collect::<Vec<_>>()
                .join(" "),
        },
        "table-layout" => style.layout.table_layout.as_css().into(),
        "text-align" => style.text.text_align.as_css().into(),
        "text-decoration" => {
            let line = style.paint.text_decoration_line;
            let mut words: Vec<&str> = Vec::new();
            if line.underline() {
                words.push("underline");
            }
            if line.overline() {
                words.push("overline");
            }
            if line.line_through() {
                words.push("line-through");
            }
            if words.is_empty() {
                "none".into()
            } else {
                words.join(" ")
            }
        }
        "text-indent" => lp(&style.text.text_indent),
        "text-transform" => style.text.text_transform.as_css().into(),
        "unicode-bidi" => style.layout.unicode_bidi.as_css().into(),
        "vertical-align" => match &style.layout.vertical_align {
            VerticalAlign::Baseline => "baseline".into(),
            VerticalAlign::Sub => "sub".into(),
            VerticalAlign::Super => "super".into(),
            VerticalAlign::TextTop => "text-top".into(),
            VerticalAlign::TextBottom => "text-bottom".into(),
            VerticalAlign::Middle => "middle".into(),
            VerticalAlign::Top => "top".into(),
            VerticalAlign::Bottom => "bottom".into(),
            VerticalAlign::Offset(offset) => lp(offset),
        },
        "visibility" => style.text.visibility.as_css().into(),
        "white-space" => style.text.white_space.as_css().into(),
        "z-index" => match style.layout.z_index {
            ZIndex::Auto => "auto".into(),
            ZIndex::Index(index) => index.to_string(),
        },
        other => panic!("no serialization for {other}"),
    }
}

const HTML: &str = "<div id=parent><span id=t title=T>x</span></div>";

/// Whether the style system keeps the declarations: none is dropped.
fn understood(declarations: &str, expected: usize) -> bool {
    let sheet = feather_css::parse_stylesheet(&format!("#t {{ {declarations} }}"));
    let counts = census(None, &[SheetRef::new(&sheet)]);
    counts.dropped() == 0 && counts.parsed == expected
}

/// The computed value of `name` on the test element with this sheet;
/// for `content`, on its `::before`.
fn computed(css: &str, name: &str) -> String {
    let page = page(HTML, css);
    let node = page.node("#t");
    if name == "content" {
        content(page.styles.before(node))
    } else {
        value_of(page.styles.get(node), name)
    }
}

#[test]
fn appendix_f_property_table() {
    let table = table();
    // The table has every property of the appendix, once.
    let names: Vec<&str> = table.iter().map(|entry| entry.name.as_str()).collect();
    for name in APPENDIX_F {
        assert_eq!(
            names.iter().filter(|listed| **listed == name).count(),
            1,
            "{name} in the table"
        );
    }
    assert_eq!(names.len(), APPENDIX_F.len());
    let supported = property_names();
    let mut failures: Vec<String> = Vec::new();
    let mut values = 0;
    let mut values_understood = 0;
    let mut values_computed = 0;
    let mut inherits = 0;
    let mut inherits_right = 0;
    let mut properties_complete = 0;
    for entry in &table {
        let name = entry.name.as_str();
        let before = failures.len();
        if !supported.contains(&name) {
            failures.push(format!("{name}: not a supported property"));
        }
        let context = if entry.context.is_empty() {
            String::new()
        } else {
            format!("{}; ", entry.context)
        };
        let context_count = usize::from(!entry.context.is_empty());
        for (value, expected) in &entry.values {
            values += 1;
            let declaration = format!("{name}: {value}");
            // Understood: the declaration is kept.
            if understood(&format!("{context}{declaration}"), 1 + context_count) {
                values_understood += 1;
            } else {
                failures.push(format!("{declaration}: dropped"));
            }
            // And computes to the expected value.
            let selector = if name == "content" {
                "#t::before"
            } else {
                "#t"
            };
            let actual = computed(&format!("{selector} {{ {context}{declaration} }}"), name);
            if actual == *expected {
                values_computed += 1;
            } else {
                failures.push(format!(
                    "{declaration}: computes to `{actual}`, expected `{expected}`"
                ));
            }
            // `inherit`: the element takes its parent's computed value.
            inherits += 1;
            let actual = if name == "content" {
                // CSS 2.1 has "on elements, always computes to
                // 'normal'", which on a `::before` is `none`: no box.
                // CSS Content 3 keeps the value on the element, and so
                // does this engine; either answer is taken.
                let css = format!("#t {{ {declaration} }} #t::before {{ content: inherit }}");
                let inherited = computed(&css, name);
                if inherited == "none" {
                    expected.clone()
                } else {
                    inherited
                }
            } else {
                computed(
                    &format!(
                        "#parent {{ {context}{declaration} }} #t {{ {context}{name}: inherit }}"
                    ),
                    name,
                )
            };
            if actual == *expected {
                inherits_right += 1;
            } else {
                failures.push(format!(
                    "{declaration} on the parent and `{name}: inherit`: `{actual}`, expected `{expected}`"
                ));
            }
        }
        // `inherit` is understood, and so is it in capitals.
        for keyword in ["inherit", "INHERIT"] {
            if !understood(&format!("{name}: {keyword}"), 1) {
                failures.push(format!("{name}: {keyword}: dropped"));
            }
        }
        if failures.len() == before {
            properties_complete += 1;
        }
    }
    // The aural properties are left out, and say so.
    let aural_supported = AURAL
        .iter()
        .filter(|name| supported.contains(*name))
        .count();
    // The system colours of section 18.2 are colours.
    let system_colours = SYSTEM_COLOURS
        .iter()
        .filter(|name| understood(&format!("color: {name}"), 1))
        .count();

    println!(
        "CSS 2.1 Appendix F: {} properties in the table ({} aural ones left out, {} of them supported)",
        table.len(),
        AURAL.len(),
        aural_supported
    );
    println!(
        "  properties with every value right: {properties_complete} of {}",
        table.len()
    );
    println!("  values understood:                 {values_understood} of {values}");
    println!("  values computing as expected:      {values_computed} of {values}");
    println!("  inherit taking the parent's value: {inherits_right} of {inherits}");
    println!(
        "  system colours understood:         {system_colours} of {}",
        SYSTEM_COLOURS.len()
    );
    for failure in &failures {
        println!("  FAILED {failure}");
    }
    assert!(failures.is_empty(), "{} failures", failures.len());
    assert_eq!(system_colours, SYSTEM_COLOURS.len());
    assert_eq!(aural_supported, 0);
}

/// What the table's notation says about values the style system is asked
/// to reject: a sample of invalid values for each kind of property, none
/// of which may change the computed value.
#[test]
fn invalid_values_are_dropped() {
    let cases: [(&str, &[&str]); 30] = [
        ("background-attachment", &["none", "scroll fixed", "1"]),
        (
            "background-color",
            &["#12", "#12345", "rgb(1, 2)", "redd", "1px", "\"red\""],
        ),
        (
            "background-image",
            &["a.png", "url(a.png) url(b.png)", "1px"],
        ),
        (
            "background-repeat",
            &["repeat-z", "none", "repeat-x repeat-y"],
        ),
        ("border-collapse", &["none", "collapsed"]),
        ("border-spacing", &["-1px", "1px 2px 3px", "10%", "auto"]),
        ("border-top-style", &["thin", "solid dotted", "auto"]),
        ("border-top-width", &["-1px", "10%", "auto", "1"]),
        ("bottom", &["none", "10", "1px 2px"]),
        ("caption-side", &["left", "none"]),
        ("clear", &["all", "top"]),
        (
            "color",
            &["transparentt", "#gggggg", "rgb(1 2 3 4 5)", "invert"],
        ),
        ("counter-increment", &["1", "a b c 1.5", "a, b"]),
        ("cursor", &["url(a.cur)", "hand-wave", "pointer, auto"]),
        ("direction", &["auto", "ttb"]),
        ("display", &["inline block", "run-inn", "true"]),
        ("float", &["center", "both"]),
        ("font-size", &["-1px", "-10%", "medium large", "1"]),
        ("font-weight", &["0", "1001", "boldest", "100.5px"]),
        ("height", &["-1px", "-1%", "none", "10"]),
        ("letter-spacing", &["auto", "1"]),
        ("line-height", &["-1", "-1px", "-10%", "auto"]),
        ("list-style-position", &["left", "none"]),
        ("max-width", &["auto", "-1px", "-5%"]),
        ("padding-left", &["-1px", "-1%", "auto"]),
        ("position", &["center", "none"]),
        ("text-align", &["middle", "top"]),
        ("visibility", &["none", "show"]),
        ("white-space", &["wrap-pre", "none"]),
        ("z-index", &["1.5", "1px", "none"]),
    ];
    let mut tried = 0;
    let mut failures: Vec<String> = Vec::new();
    for (name, values) in cases {
        let initial = computed("", name);
        for value in values {
            tried += 1;
            let declaration = format!("{name}: {value}");
            let sheet = feather_css::parse_stylesheet(&format!("#t {{ {declaration} }}"));
            let counts = census(None, &[SheetRef::new(&sheet)]);
            let actual = computed(&format!("#t {{ {declaration} }}"), name);
            if counts.dropped() != 1 || actual != initial {
                failures.push(format!("{declaration}: kept, computes to `{actual}`"));
            }
        }
    }
    println!(
        "CSS 2.1 invalid values: {} of {tried} dropped",
        tried - failures.len()
    );
    for failure in &failures {
        println!("  FAILED {failure}");
    }
    assert!(failures.is_empty(), "{} failures", failures.len());
}

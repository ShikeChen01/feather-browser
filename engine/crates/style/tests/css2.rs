//! What CSS 2.1 has beyond the box model: the background properties,
//! `clip`, counters and quotes, `::first-line`, `::first-letter` and
//! `::marker`, font metrics for `ex` and `ch`, the browsers' defaults, the
//! quirks-mode values and base addresses for `url()`.

mod common;

use common::*;
use feather_dom::Document;
use feather_style::{
    BackgroundAttachment, BackgroundImage, BackgroundPosition, BackgroundRepeat, BorderStyle, Clip,
    ClipRect, Color, ComputedStyle, Content, ContentItem, CounterValue, Display, Float, FontFamily,
    FontMetrics, FontStyle, GenericFamily, LengthPercentage as LP, LengthPercentageAuto as LPA,
    LineHeight, ListStyleImage, ListStyleType, Options, PageBreak, PageBreakInside, Quotes, Rgba,
    SheetRef, Size, Styles, TextTransform, UnicodeBidi, VerticalAlign, Viewport, WhiteSpace,
    compute, compute_with, query_selector,
};

/// The style of `<p id=t>` inside `<div id=parent>` with the given
/// declarations.
fn styled(declarations: &str) -> ComputedStyle {
    let page = page(
        "<div id=parent><p id=t>x</p></div>",
        &format!("#t {{ {declarations} }}"),
    );
    page.style("#t").clone()
}

/// A document styled with [`compute_with`].
struct With {
    doc: Document,
    styles: Styles,
}

impl With {
    fn new(html: &str, sheets: &[SheetRef<'_>], options: &Options<'_>) -> With {
        let doc = feather_html::parse_document(html);
        let styles = compute_with(&doc, sheets, &Viewport::new(800.0, 600.0), options);
        With { doc, styles }
    }

    /// One author sheet without an address.
    fn sheet(html: &str, css: &str, options: &Options<'_>) -> With {
        let sheet = feather_css::parse_stylesheet(css);
        With::new(html, &[SheetRef::new(&sheet)], options)
    }

    fn node(&self, selector: &str) -> feather_dom::NodeId {
        query_selector(&self.doc, self.doc.root(), selector)
            .unwrap()
            .unwrap_or_else(|| panic!("no element matches `{selector}`"))
    }

    fn style(&self, selector: &str) -> &ComputedStyle {
        self.styles.get(self.node(selector))
    }
}

fn width_of(style: &ComputedStyle) -> f32 {
    match style.size.width {
        Size::Px(px) => px,
        ref other => panic!("width is {other:?}"),
    }
}

// ----- 1. backgrounds -----

fn position(declarations: &str) -> BackgroundPosition {
    styled(declarations).paint.extra.background_position.clone()
}

fn at(x: LP, y: LP) -> BackgroundPosition {
    BackgroundPosition { x, y }
}

/// CSS 2.1 section 14.2.1: the initial values.
#[test]
fn background_initial_values() {
    let style = styled("");
    assert_eq!(style.paint.background_repeat, BackgroundRepeat::Repeat);
    assert_eq!(
        style.paint.background_attachment,
        BackgroundAttachment::Scroll
    );
    assert_eq!(
        style.paint.extra.background_position,
        BackgroundPosition::INITIAL
    );
    assert_eq!(
        style.paint.extra.background_position,
        at(LP::Percent(0.0), LP::Percent(0.0))
    );
}

#[test]
fn background_repeat() {
    let repeat = |value: &str| {
        styled(&format!("background-repeat: {value}"))
            .paint
            .background_repeat
    };
    assert_eq!(repeat("repeat"), BackgroundRepeat::Repeat);
    assert_eq!(repeat("repeat-x"), BackgroundRepeat::RepeatX);
    assert_eq!(repeat("repeat-y"), BackgroundRepeat::RepeatY);
    assert_eq!(repeat("no-repeat"), BackgroundRepeat::NoRepeat);
    assert_eq!(repeat("NO-REPEAT"), BackgroundRepeat::NoRepeat);
    // The two-value form of CSS Backgrounds 3: horizontal, vertical.
    assert_eq!(repeat("repeat no-repeat"), BackgroundRepeat::RepeatX);
    assert_eq!(repeat("no-repeat repeat"), BackgroundRepeat::RepeatY);
    assert_eq!(repeat("no-repeat no-repeat"), BackgroundRepeat::NoRepeat);
    assert_eq!(repeat("space"), BackgroundRepeat::Repeat);
    assert_eq!(repeat("round no-repeat"), BackgroundRepeat::RepeatX);
    // One value per layer: the first layer's is kept.
    assert_eq!(repeat("no-repeat, repeat-x"), BackgroundRepeat::NoRepeat);
    // Invalid: dropped.
    assert_eq!(repeat("repeat-x repeat"), BackgroundRepeat::Repeat);
    assert_eq!(repeat("none"), BackgroundRepeat::Repeat);
    assert_eq!(repeat("no-repeat,"), BackgroundRepeat::Repeat);
    assert!(BackgroundRepeat::RepeatX.repeats_x() && !BackgroundRepeat::RepeatX.repeats_y());
    assert!(BackgroundRepeat::Repeat.repeats_x() && BackgroundRepeat::Repeat.repeats_y());
    assert!(!BackgroundRepeat::NoRepeat.repeats_x() && !BackgroundRepeat::NoRepeat.repeats_y());
    // Not inherited, unless asked.
    let page = page(
        "<div id=parent><p id=t>x</p><p id=u>x</p></div>",
        "#parent { background-repeat: no-repeat; background-attachment: fixed;
                   background-position: 1px 2px }
         #u { background-repeat: inherit; background-attachment: inherit;
              background-position: inherit }",
    );
    assert_eq!(
        page.style("#t").paint.background_repeat,
        BackgroundRepeat::Repeat
    );
    assert_eq!(
        page.style("#u").paint.background_repeat,
        BackgroundRepeat::NoRepeat
    );
    assert_eq!(
        page.style("#u").paint.background_attachment,
        BackgroundAttachment::Fixed
    );
    assert_eq!(
        page.style("#u").paint.extra.background_position,
        at(LP::Px(1.0), LP::Px(2.0))
    );
}

#[test]
fn background_attachment() {
    let attachment = |value: &str| {
        styled(&format!("background-attachment: {value}"))
            .paint
            .background_attachment
    };
    assert_eq!(attachment("scroll"), BackgroundAttachment::Scroll);
    assert_eq!(attachment("fixed"), BackgroundAttachment::Fixed);
    assert_eq!(attachment("local"), BackgroundAttachment::Local);
    assert_eq!(attachment("fixed, scroll"), BackgroundAttachment::Fixed);
    assert_eq!(attachment("fixed scroll"), BackgroundAttachment::Scroll);
    assert_eq!(attachment("auto"), BackgroundAttachment::Scroll);
}

/// CSS 2.1 section 14.2.1, 'background-position': one value, two values,
/// keywords in either order, and what a missing value is.
#[test]
fn background_position_css21() {
    let p = |value: &str| position(&format!("background-position: {value}"));
    let pc = |x: f32, y: f32| at(LP::Percent(x), LP::Percent(y));
    // Two lengths or percentages: horizontal, then vertical.
    assert_eq!(p("10px 20px"), at(LP::Px(10.0), LP::Px(20.0)));
    assert_eq!(p("25% 75%"), pc(25.0, 75.0));
    assert_eq!(p("2em 10%"), at(LP::Px(32.0), LP::Percent(10.0)));
    assert_eq!(p("-5px -10%"), at(LP::Px(-5.0), LP::Percent(-10.0)));
    assert_eq!(p("0 0"), at(LP::Px(0.0), LP::Px(0.0)));
    // "If only one value is specified, the second value is assumed to be
    // 'center'."
    assert_eq!(p("10px"), at(LP::Px(10.0), LP::Percent(50.0)));
    assert_eq!(p("30%"), pc(30.0, 50.0));
    assert_eq!(p("left"), pc(0.0, 50.0));
    assert_eq!(p("right"), pc(100.0, 50.0));
    assert_eq!(p("center"), pc(50.0, 50.0));
    assert_eq!(p("top"), pc(50.0, 0.0));
    assert_eq!(p("bottom"), pc(50.0, 100.0));
    // The keyword pairs of the specification's list, in both orders.
    assert_eq!(p("top left"), pc(0.0, 0.0));
    assert_eq!(p("left top"), pc(0.0, 0.0));
    assert_eq!(p("top center"), pc(50.0, 0.0));
    assert_eq!(p("center top"), pc(50.0, 0.0));
    assert_eq!(p("right top"), pc(100.0, 0.0));
    assert_eq!(p("top right"), pc(100.0, 0.0));
    assert_eq!(p("left center"), pc(0.0, 50.0));
    assert_eq!(p("center left"), pc(0.0, 50.0));
    assert_eq!(p("center center"), pc(50.0, 50.0));
    assert_eq!(p("right center"), pc(100.0, 50.0));
    assert_eq!(p("center right"), pc(100.0, 50.0));
    assert_eq!(p("bottom left"), pc(0.0, 100.0));
    assert_eq!(p("left bottom"), pc(0.0, 100.0));
    assert_eq!(p("bottom center"), pc(50.0, 100.0));
    assert_eq!(p("center bottom"), pc(50.0, 100.0));
    assert_eq!(p("bottom right"), pc(100.0, 100.0));
    assert_eq!(p("RIGHT Bottom"), pc(100.0, 100.0));
    // "If at least one value is not a keyword, then the first value
    // represents the horizontal position and the second represents the
    // vertical position."
    assert_eq!(p("left 10px"), at(LP::Percent(0.0), LP::Px(10.0)));
    assert_eq!(p("center 10px"), at(LP::Percent(50.0), LP::Px(10.0)));
    assert_eq!(p("10px top"), at(LP::Px(10.0), LP::Percent(0.0)));
    assert_eq!(p("10px center"), at(LP::Px(10.0), LP::Percent(50.0)));
    assert_eq!(p("20% bottom"), pc(20.0, 100.0));
    // Invalid, so the initial value stays.
    for invalid in [
        "top 10px",
        "10px left",
        "bottom 5%",
        "left right",
        "top bottom",
        "left left",
        "top top",
        "10px 20px 30px",
        "1px 2px 3px 4px 5px",
        "auto",
        "10",
        "left, ",
        "",
    ] {
        assert_eq!(p(invalid), BackgroundPosition::INITIAL, "{invalid}");
    }
    // A list has one position per layer; the first is kept.
    assert_eq!(p("1px 2px, 3px 4px"), at(LP::Px(1.0), LP::Px(2.0)));
    // calc().
    let calc = p("calc(100% - 10px) calc(1em + 2px)");
    assert_close(calc.x.resolve(200.0), 190.0);
    assert_eq!(calc.y, LP::Px(18.0));
}

/// The three- and four-value forms of CSS Backgrounds 3: offsets from a
/// named edge.
#[test]
fn background_position_from_edges() {
    let p = |value: &str| position(&format!("background-position: {value}"));
    assert_eq!(p("left 10px top 20px"), at(LP::Px(10.0), LP::Px(20.0)));
    assert_eq!(p("top 20px left 10px"), at(LP::Px(10.0), LP::Px(20.0)));
    let far = p("right 10px bottom 20px");
    assert_close(far.x.resolve(300.0), 290.0);
    assert_close(far.y.resolve(100.0), 80.0);
    assert_close(far.x.resolve(0.0), -10.0);
    assert_eq!(
        p("right 25% bottom 10%"),
        at(LP::Percent(75.0), LP::Percent(90.0))
    );
    assert_eq!(
        p("right 0 bottom 0"),
        at(LP::Percent(100.0), LP::Percent(100.0))
    );
    let three = p("right 10px top");
    assert_close(three.x.resolve(100.0), 90.0);
    assert_eq!(three.y, LP::Percent(0.0));
    assert_eq!(p("left top 5px"), at(LP::Percent(0.0), LP::Px(5.0)));
    assert_eq!(p("center top 5px"), at(LP::Percent(50.0), LP::Px(5.0)));
    assert_eq!(p("left 5px center"), at(LP::Px(5.0), LP::Percent(50.0)));
    assert_eq!(p("top 5px right"), at(LP::Percent(100.0), LP::Px(5.0)));
    for invalid in [
        "center 5px top",
        "left 5px right 5px",
        "top 5px bottom",
        "left 5px 10px",
        "5px left top",
        "left top 5px 5px",
    ] {
        assert_eq!(p(invalid), BackgroundPosition::INITIAL, "{invalid}");
    }
}

/// The `background` shorthand: the five CSS 2.1 parts in any order, and
/// every one it leaves out reset to its initial value.
#[test]
fn background_shorthand_sets_all_five() {
    let url = |address: &str| BackgroundImage::Url(address.into());
    let all = |value: &str| {
        let style = styled(&format!("background: {value}"));
        (
            style.paint.background_color,
            style.paint.background_image.clone(),
            style.paint.background_repeat,
            style.paint.background_attachment,
            style.paint.extra.background_position.clone(),
        )
    };
    let red = Color::Rgba(RED);
    let transparent = Color::Rgba(Rgba::TRANSPARENT);
    let far = at(LP::Percent(100.0), LP::Percent(0.0));
    let expected = (
        red,
        url("a.png"),
        BackgroundRepeat::NoRepeat,
        BackgroundAttachment::Fixed,
        far.clone(),
    );
    // Every order of the five parts.
    let parts = ["red", "url(a.png)", "no-repeat", "fixed", "right top"];
    let mut orders = 0;
    for a in 0..5 {
        for b in 0..5 {
            for c in 0..5 {
                for d in 0..5 {
                    for e in 0..5 {
                        let order = [a, b, c, d, e];
                        if (0..5).any(|part| !order.contains(&part)) {
                            continue;
                        }
                        let value = order.map(|part| parts[part]).join(" ");
                        assert_eq!(all(&value), expected, "{value}");
                        orders += 1;
                    }
                }
            }
        }
    }
    assert_eq!(orders, 120);
    // What is left out is initial.
    assert_eq!(
        all("red"),
        (
            red,
            BackgroundImage::None,
            BackgroundRepeat::Repeat,
            BackgroundAttachment::Scroll,
            BackgroundPosition::INITIAL
        )
    );
    assert_eq!(
        all("url(a.png)"),
        (
            transparent,
            url("a.png"),
            BackgroundRepeat::Repeat,
            BackgroundAttachment::Scroll,
            BackgroundPosition::INITIAL
        )
    );
    assert_eq!(
        all("repeat-y"),
        (
            transparent,
            BackgroundImage::None,
            BackgroundRepeat::RepeatY,
            BackgroundAttachment::Scroll,
            BackgroundPosition::INITIAL
        )
    );
    assert_eq!(all("fixed").3, BackgroundAttachment::Fixed);
    assert_eq!(all("10px").4, at(LP::Px(10.0), LP::Percent(50.0)));
    assert_eq!(all("10px 20%").4, at(LP::Px(10.0), LP::Percent(20.0)));
    assert_eq!(all("bottom").4, at(LP::Percent(50.0), LP::Percent(100.0)));
    assert_eq!(
        all("none").1,
        BackgroundImage::None,
        "none is an image value"
    );
    assert_eq!(all("left 10px red").0, red);
    assert_eq!(all("left 10px red").4, at(LP::Percent(0.0), LP::Px(10.0)));
    // The position's two values stay together.
    assert_eq!(
        all("10px red 20px"),
        all(""),
        "a second position is invalid"
    );
    // The shorthand resets the longhands declared before it.
    let reset = styled(
        "background-repeat: no-repeat; background-attachment: fixed;
         background-position: 3px 4px; background-image: url(b.png);
         background-color: blue; background: green",
    );
    assert_eq!(reset.paint.background_color, Color::Rgba(GREEN));
    assert_eq!(reset.paint.background_image, BackgroundImage::None);
    assert_eq!(reset.paint.background_repeat, BackgroundRepeat::Repeat);
    assert_eq!(
        reset.paint.background_attachment,
        BackgroundAttachment::Scroll
    );
    assert_eq!(
        reset.paint.extra.background_position,
        BackgroundPosition::INITIAL
    );
    // And a longhand after it wins.
    let after = styled("background: url(a.png) fixed; background-attachment: scroll");
    assert_eq!(
        after.paint.background_attachment,
        BackgroundAttachment::Scroll
    );
    assert_eq!(after.paint.background_image, url("a.png"));
    // CSS-wide keywords and `!important`.
    let page = page(
        "<div id=parent><p id=t>x</p></div>",
        "#parent { background: url(p.png) repeat-x fixed 5px 6px yellow }
         #t { background: inherit }",
    );
    let inherited = page.style("#t");
    assert_eq!(inherited.paint.background_image, url("p.png"));
    assert_eq!(inherited.paint.background_repeat, BackgroundRepeat::RepeatX);
    assert_eq!(
        inherited.paint.background_attachment,
        BackgroundAttachment::Fixed
    );
    assert_eq!(
        inherited.paint.extra.background_position,
        at(LP::Px(5.0), LP::Px(6.0))
    );
    let important =
        styled("background: no-repeat red !important; background-repeat: repeat-x; color: blue");
    assert_eq!(
        important.paint.background_repeat,
        BackgroundRepeat::NoRepeat
    );
    // Invalid shorthands leave everything alone.
    for invalid in [
        "red blue",
        "fixed scroll",
        "no-repeat repeat-x",
        "url(a.png) url(b.png)",
        "red, url(a.png)",
        "url(a.png),",
        ", red",
        "frob",
        "10px 20px 30px 40px 50px",
        "left / ",
        "/ cover",
        "top 10px",
    ] {
        let style = styled(&format!(
            "background-repeat: repeat-y; background: {invalid}"
        ));
        assert_eq!(
            style.paint.background_repeat,
            BackgroundRepeat::RepeatY,
            "{invalid}"
        );
        assert_eq!(style.paint.background_color, transparent, "{invalid}");
    }
}

/// Several layers (CSS Backgrounds 3): every layer has to be valid, the
/// first one's image, repeat, attachment and position are kept, and the
/// colour comes from the last.
#[test]
fn background_layers() {
    let style = styled(
        "background: url(a.png) no-repeat fixed 1px 2px, url(b.png) repeat-y 50% 50% / cover red",
    );
    assert_eq!(
        style.paint.background_image,
        BackgroundImage::Url("a.png".into())
    );
    assert_eq!(style.paint.background_repeat, BackgroundRepeat::NoRepeat);
    assert_eq!(
        style.paint.background_attachment,
        BackgroundAttachment::Fixed
    );
    assert_eq!(
        style.paint.extra.background_position,
        at(LP::Px(1.0), LP::Px(2.0))
    );
    assert_eq!(style.paint.background_color, Color::Rgba(RED));
    // The parts of CSS Backgrounds 3 that are not kept are still valid.
    let modern =
        styled("background: center / 50% auto no-repeat padding-box content-box url(a.png) blue");
    assert_eq!(modern.paint.background_color, Color::Rgba(BLUE));
    assert_eq!(modern.paint.background_repeat, BackgroundRepeat::NoRepeat);
    assert_eq!(
        modern.paint.extra.background_position,
        at(LP::Percent(50.0), LP::Percent(50.0))
    );
    let longhands = styled(
        "background-image: url(a.png), url(b.png); background-repeat: repeat-x, no-repeat;
         background-position: 1px 1px, right bottom; background-attachment: local, fixed",
    );
    assert_eq!(longhands.paint.background_repeat, BackgroundRepeat::RepeatX);
    assert_eq!(
        longhands.paint.background_attachment,
        BackgroundAttachment::Local
    );
    assert_eq!(
        longhands.paint.extra.background_position,
        at(LP::Px(1.0), LP::Px(1.0))
    );
}

// ----- 2. clip -----

/// CSS 2.1 section 11.1.2.
#[test]
fn clip() {
    let clip = |value: &str| styled(&format!("clip: {value}")).paint.extra.clip.clone();
    let rect = |top, right, bottom, left| {
        Clip::Rect(Box::new(ClipRect {
            top,
            right,
            bottom,
            left,
        }))
    };
    assert_eq!(styled("").paint.extra.clip, Clip::Auto);
    assert_eq!(clip("auto"), Clip::Auto);
    assert_eq!(
        clip("rect(1px, 2px, 3px, 4px)"),
        rect(Some(1.0), Some(2.0), Some(3.0), Some(4.0))
    );
    // "User agents must support separation with commas, but may also
    // support separation without commas".
    assert_eq!(
        clip("rect(1px 2px 3px 4px)"),
        rect(Some(1.0), Some(2.0), Some(3.0), Some(4.0))
    );
    assert_eq!(
        clip("rect(auto, 2em, auto, 1in)"),
        rect(None, Some(32.0), None, Some(96.0))
    );
    assert_eq!(
        clip("rect(auto auto auto auto)"),
        rect(None, None, None, None)
    );
    assert_eq!(
        clip("RECT(0, 0, 0, 0)"),
        rect(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
    );
    // "Negative lengths are permitted."
    assert_eq!(
        clip("rect(-5px, 10px, 10px, -5px)"),
        rect(Some(-5.0), Some(10.0), Some(10.0), Some(-5.0))
    );
    assert_eq!(
        clip("rect(calc(1px + 1em), 0, 0, 0)"),
        rect(Some(17.0), Some(0.0), Some(0.0), Some(0.0))
    );
    assert_eq!(
        clip("rect(1px, 2px, 3px, 4px)").rect(),
        Some(&ClipRect {
            top: Some(1.0),
            right: Some(2.0),
            bottom: Some(3.0),
            left: Some(4.0),
        })
    );
    assert_eq!(Clip::Auto.rect(), None);
    for invalid in [
        "rect(1px, 2px 3px, 4px)",
        "rect(1px 2px, 3px, 4px)",
        "rect(1px, 2px, 3px)",
        "rect(1px, 2px, 3px, 4px, 5px)",
        "rect(1px, 2px, 3px, 4px,)",
        "rect(10%, 2px, 3px, 4px)",
        "rect(1, 2, 3, 4)",
        "rect()",
        "rect(1px, 2px, 3px, 4px) auto",
        "inset(1px)",
        "none",
        "1px",
    ] {
        assert_eq!(clip(invalid), Clip::Auto, "{invalid}");
    }
    // Not inherited, unless asked.
    let page = page(
        "<div id=parent><p id=t>x</p><p id=u>x</p></div>",
        "#parent { clip: rect(1px, 2px, 3px, 4px) } #u { clip: inherit }",
    );
    assert_eq!(page.style("#t").paint.extra.clip, Clip::Auto);
    assert_eq!(
        page.style("#u").paint.extra.clip,
        rect(Some(1.0), Some(2.0), Some(3.0), Some(4.0))
    );
}

// ----- 3. counters and quotes -----

fn counter(name: &str, value: i32) -> CounterValue {
    CounterValue {
        name: name.into(),
        value,
    }
}

/// CSS 2.1 section 12.4.
#[test]
fn counter_properties() {
    let style = styled("");
    assert!(style.paint.extra.counter_reset.is_empty());
    assert!(style.paint.extra.counter_increment.is_empty());
    assert!(style.paint.extra.counter_set.is_empty());
    let reset = |value: &str| {
        styled(&format!("counter-reset: {value}"))
            .paint
            .extra
            .counter_reset
            .to_vec()
    };
    let increment = |value: &str| {
        styled(&format!("counter-increment: {value}"))
            .paint
            .extra
            .counter_increment
            .to_vec()
    };
    let set = |value: &str| {
        styled(&format!("counter-set: {value}"))
            .paint
            .extra
            .counter_set
            .to_vec()
    };
    // "The default reset value is 0", the default increment 1.
    assert_eq!(reset("chapter"), [counter("chapter", 0)]);
    assert_eq!(increment("chapter"), [counter("chapter", 1)]);
    assert_eq!(set("chapter"), [counter("chapter", 0)]);
    assert_eq!(reset("section 3"), [counter("section", 3)]);
    assert_eq!(increment("section -2"), [counter("section", -2)]);
    assert_eq!(set("section 7"), [counter("section", 7)]);
    assert_eq!(
        reset("a b 2 c -1 d"),
        [
            counter("a", 0),
            counter("b", 2),
            counter("c", -1),
            counter("d", 0)
        ]
    );
    assert_eq!(
        increment("a 2 b a 10"),
        [counter("a", 2), counter("b", 1), counter("a", 10)]
    );
    // Names are case-sensitive identifiers.
    assert_eq!(reset("Item item"), [counter("Item", 0), counter("item", 0)]);
    assert_eq!(reset("a +5"), [counter("a", 5)]);
    assert!(reset("none").is_empty());
    assert!(increment("NONE").is_empty());
    for invalid in [
        "3",
        "a 1.5",
        "a 1 2",
        "none a",
        "a none",
        "inherit a",
        "a initial",
        "a, b",
        "'a'",
        "a 1px",
        "default",
    ] {
        let style = styled(&format!(
            "counter-reset: keep 1; counter-increment: keep 1; counter-set: keep 1;
             counter-reset: {invalid}; counter-increment: {invalid}; counter-set: {invalid}"
        ));
        assert_eq!(
            style.paint.extra.counter_reset.to_vec(),
            [counter("keep", 1)]
        );
        assert_eq!(
            style.paint.extra.counter_increment.to_vec(),
            [counter("keep", 1)]
        );
        assert_eq!(style.paint.extra.counter_set.to_vec(), [counter("keep", 1)]);
    }
    // Not inherited; `inherit` and `none` work.
    let page = page(
        "<div id=parent><p id=t>x</p><p id=u>x</p><p id=v>x</p></div>",
        "#parent { counter-reset: a 1 b; counter-increment: c 4 }
         #u { counter-reset: inherit; counter-increment: inherit }
         p { counter-increment: p }
         #v { counter-increment: none }",
    );
    assert!(page.style("#t").paint.extra.counter_reset.is_empty());
    assert_eq!(
        page.style("#t").paint.extra.counter_increment.to_vec(),
        [counter("p", 1)]
    );
    assert_eq!(
        page.style("#u").paint.extra.counter_reset.to_vec(),
        [counter("a", 1), counter("b", 0)]
    );
    assert_eq!(
        page.style("#u").paint.extra.counter_increment.as_slice(),
        [counter("c", 4)]
    );
    assert!(page.style("#v").paint.extra.counter_increment.is_empty());
    // On generated content, where counters are mostly used.
    let page = page_at(
        "<!doctype html><h1 id=h>x</h1>",
        &["h1::before { counter-increment: chapter; content: counter(chapter) '. ' }"],
        800.0,
        600.0,
    );
    let before = page.styles.before(page.node("#h")).unwrap();
    assert_eq!(
        before.paint.extra.counter_increment.to_vec(),
        [counter("chapter", 1)]
    );
}

/// `counter()` and `counters()` take every `list-style-type` of CSS 2.1.
#[test]
fn counter_styles_of_css21() {
    let types = [
        ("disc", ListStyleType::Disc),
        ("circle", ListStyleType::Circle),
        ("square", ListStyleType::Square),
        ("decimal", ListStyleType::Decimal),
        ("decimal-leading-zero", ListStyleType::DecimalLeadingZero),
        ("lower-roman", ListStyleType::LowerRoman),
        ("upper-roman", ListStyleType::UpperRoman),
        ("lower-greek", ListStyleType::LowerGreek),
        ("lower-latin", ListStyleType::LowerAlpha),
        ("upper-latin", ListStyleType::UpperAlpha),
        ("armenian", ListStyleType::Armenian),
        ("georgian", ListStyleType::Georgian),
        ("lower-alpha", ListStyleType::LowerAlpha),
        ("upper-alpha", ListStyleType::UpperAlpha),
        ("none", ListStyleType::None),
    ];
    for (name, expected) in types {
        let page = page(
            "<p id=t>x</p>",
            &format!(
                "#t::before {{ content: counter(c, {name}) counters(d, '.', {name}) }}
                 #t {{ list-style-type: {name} }}"
            ),
        );
        let node = page.node("#t");
        assert_eq!(page.styles.get(node).text.list_style_type, expected);
        let before = page.styles.before(node).unwrap();
        assert_eq!(
            before.paint.content,
            Content::Items(
                vec![
                    ContentItem::Counter {
                        name: "c".into(),
                        style: expected
                    },
                    ContentItem::Counters {
                        name: "d".into(),
                        separator: ".".into(),
                        style: expected
                    },
                ]
                .into()
            ),
            "{name}"
        );
    }
    // The default style is decimal.
    let page = page(
        "<p id=t>x</p>",
        "#t::after { content: counter(c) counters(d, '-') }",
    );
    let after = page.styles.after(page.node("#t")).unwrap();
    assert_eq!(
        after.paint.content,
        Content::Items(
            vec![
                ContentItem::Counter {
                    name: "c".into(),
                    style: ListStyleType::Decimal
                },
                ContentItem::Counters {
                    name: "d".into(),
                    separator: "-".into(),
                    style: ListStyleType::Decimal
                },
            ]
            .into()
        )
    );
}

/// CSS 2.1 section 12.3.1.
#[test]
fn quotes() {
    // The initial value "depends on user agent": the English marks.
    let initial = styled("").text.extra.quotes.clone();
    assert_eq!(initial, Quotes::english());
    assert_eq!(initial.open(0), "\u{201c}");
    assert_eq!(initial.close(0), "\u{201d}");
    assert_eq!(initial.open(1), "\u{2018}");
    assert_eq!(initial.close(1), "\u{2019}");
    // Deeper levels repeat the last pair.
    assert_eq!(initial.open(7), "\u{2018}");
    let quotes = |value: &str| {
        styled(&format!("quotes: {value}"))
            .text
            .extra
            .quotes
            .clone()
    };
    let custom = quotes("'\u{ab}' '\u{bb}' \"<\" \">\"");
    assert_eq!(
        custom,
        Quotes::Pairs(vec![("\u{ab}".into(), "\u{bb}".into()), ("<".into(), ">".into())].into())
    );
    assert_eq!(custom.open(0), "\u{ab}");
    assert_eq!(custom.close(1), ">");
    assert_eq!(custom.close(2), ">");
    let none = quotes("none");
    assert_eq!(none, Quotes::None);
    assert_eq!(none.open(0), "");
    assert_eq!(none.close(3), "");
    assert_eq!(quotes("auto"), Quotes::english());
    assert_eq!(
        quotes("'' ''"),
        Quotes::Pairs(vec![("".into(), "".into())].into())
    );
    for invalid in [
        "'a'",
        "'a' 'b' 'c'",
        "a b",
        "none 'a' 'b'",
        "'a' 'b' none",
        "1 2",
    ] {
        assert_eq!(
            styled(&format!("quotes: '1' '2'; quotes: {invalid}"))
                .text
                .extra
                .quotes
                .open(0),
            "1",
            "{invalid}"
        );
    }
    // Inherited, also by generated content.
    let page = page(
        "<div id=parent><q id=t>x</q></div>",
        "#parent { quotes: '<<' '>>' } q::before { content: open-quote }",
    );
    assert_eq!(page.style("#t").text.extra.quotes.open(0), "<<");
    let before = page.styles.before(page.node("#t")).unwrap();
    assert_eq!(before.text.extra.quotes.close(0), ">>");
    assert_eq!(
        before.paint.content,
        Content::Items(vec![ContentItem::OpenQuote].into())
    );
}

/// The paged-media properties of CSS 2.1 chapter 13 are parsed and kept.
#[test]
fn paged_media_properties() {
    let style = styled("");
    assert_eq!(style.paint.extra.page_break_before, PageBreak::Auto);
    assert_eq!(style.paint.extra.page_break_after, PageBreak::Auto);
    assert_eq!(style.paint.extra.page_break_inside, PageBreakInside::Auto);
    assert_eq!((style.text.extra.orphans, style.text.extra.widows), (2, 2));
    for (name, value) in [
        ("auto", PageBreak::Auto),
        ("always", PageBreak::Always),
        ("avoid", PageBreak::Avoid),
        ("left", PageBreak::Left),
        ("right", PageBreak::Right),
    ] {
        let style = styled(&format!(
            "page-break-before: {name}; page-break-after: {name}"
        ));
        assert_eq!(style.paint.extra.page_break_before, value);
        assert_eq!(style.paint.extra.page_break_after, value);
    }
    let style = styled("page-break-inside: avoid; orphans: 3; widows: 4");
    assert_eq!(style.paint.extra.page_break_inside, PageBreakInside::Avoid);
    assert_eq!((style.text.extra.orphans, style.text.extra.widows), (3, 4));
    // Invalid values.
    let style = styled(
        "page-break-inside: always; page-break-before: page; orphans: 0; widows: -1;
         orphans: 1.5; widows: 2px",
    );
    assert_eq!(style.paint.extra.page_break_inside, PageBreakInside::Auto);
    assert_eq!(style.paint.extra.page_break_before, PageBreak::Auto);
    assert_eq!((style.text.extra.orphans, style.text.extra.widows), (2, 2));
    // `orphans` and `widows` are inherited, the breaks are not.
    let page = page(
        "<div id=parent><p id=t>x</p></div>",
        "#parent { orphans: 5; widows: 6; page-break-before: always }",
    );
    assert_eq!(page.style("#t").text.extra.orphans, 5);
    assert_eq!(page.style("#t").text.extra.widows, 6);
    assert_eq!(
        page.style("#t").paint.extra.page_break_before,
        PageBreak::Auto
    );
}

// ----- 4. pseudo-elements -----

/// CSS 2.1 section 5.12.1.
#[test]
fn first_line() {
    let page = page(
        "<div id=parent><p id=t>x</p><p id=none>x</p><p id=old>x</p></div>",
        "#parent { color: blue; font-size: 20px; letter-spacing: 1px }
         #t { text-transform: lowercase; margin-left: 9px }
         #t::first-line {
           color: red; font-size: 2em; font-weight: bold; font-style: italic;
           font-family: serif; line-height: 3; background: url(a.png) no-repeat green;
           word-spacing: 2px; text-decoration: underline; vertical-align: super;
           text-transform: uppercase;
           /* These do not apply to a first line. */
           margin-left: 50px; padding: 5px; border: 1px solid; display: block;
           float: left; width: 100px; position: absolute; text-align: center;
           white-space: pre; direction: rtl; content: 'x'; clip: rect(1px, 1px, 1px, 1px);
         }
         #old:first-line { color: green }",
    );
    let node = page.node("#t");
    let line = page.styles.first_line(node).expect("a first-line style");
    // The properties that apply.
    assert_eq!(line.color(), RED);
    assert_close(line.font_size(), 40.0);
    assert_eq!(line.font.weight, 700);
    assert_eq!(line.font.style, FontStyle::Italic);
    assert_eq!(
        *line.font.family,
        [FontFamily::Generic(GenericFamily::Serif)]
    );
    assert_eq!(line.font.line_height, LineHeight::Number(3.0));
    assert_eq!(line.paint.background_color, Color::Rgba(GREEN));
    assert_eq!(
        line.paint.background_image,
        BackgroundImage::Url("a.png".into())
    );
    assert_eq!(line.paint.background_repeat, BackgroundRepeat::NoRepeat);
    assert_close(line.text.word_spacing, 2.0);
    assert!(line.paint.text_decoration_line.underline());
    assert_eq!(line.layout.vertical_align, VerticalAlign::Super);
    assert_eq!(line.text.text_transform, TextTransform::Uppercase);
    // Inherited from the element.
    assert_close(line.text.letter_spacing, 1.0);
    // The properties that do not apply keep what a box inside the element
    // would have.
    assert_eq!(line.margin.left, LPA::Px(0.0));
    assert_eq!(line.padding.top, LP::Px(0.0));
    assert_eq!(line.border.top.style, BorderStyle::None);
    assert_eq!(line.layout.display, Display::Inline);
    assert_eq!(line.layout.float, Float::None);
    assert_eq!(line.size.width, Size::Auto);
    assert_eq!(line.text.white_space, WhiteSpace::Normal);
    assert_eq!(line.paint.content, Content::Normal);
    assert_eq!(line.paint.extra.clip, Clip::Auto);
    assert_eq!(
        line.text.direction,
        page.styles.get(node).text.direction,
        "direction is inherited, not set"
    );
    // The element itself is untouched.
    let own = page.styles.get(node);
    assert_eq!(own.color(), BLUE);
    assert_close(own.font_size(), 20.0);
    assert_eq!(own.text.text_transform, TextTransform::Lowercase);
    // No rule, no style.
    assert!(page.styles.first_line(page.node("#none")).is_none());
    assert!(page.styles.first_letter(node).is_none());
    assert!(page.styles.marker(node).is_none());
    // The CSS 2 spelling with one colon.
    let old = page.styles.first_line(page.node("#old")).unwrap();
    assert_eq!(old.color(), GREEN);
    assert_eq!(page.styles.stats().first_line_styles, 2);
    assert_eq!(page.styles.stats().first_letter_styles, 0);
    // The pseudo-element count is of generated boxes.
    assert_eq!(page.styles.stats().pseudo_elements, 0);
}

/// CSS 2.1 section 5.12.2.
#[test]
fn first_letter() {
    let page = page(
        "<div id=parent><p id=t>x</p><p id=both>x</p><p id=old>x</p><p id=float>x</p></div>",
        "#parent { color: blue; font-size: 10px }
         #t::first-letter {
           color: red; font-size: 3em; font-weight: bold; float: left; margin: 1px 2px 3px 4px;
           padding: 5px; border: 2px solid green; text-transform: uppercase; line-height: 1;
           background-color: yellow; letter-spacing: 1px; text-decoration: underline;
           vertical-align: top;
           /* These do not apply to a first letter. */
           width: 100px; height: 50px; position: absolute; display: table; white-space: pre;
           text-align: right; overflow: hidden; content: 'y'; opacity: 0.5;
         }
         #both::first-line { color: green; font-size: 20px; font-variant: small-caps }
         #both::first-letter { font-size: 2em }
         #old:first-letter { color: green }
         #float:first-letter { float: right }",
    );
    let node = page.node("#t");
    let letter = page
        .styles
        .first_letter(node)
        .expect("a first-letter style");
    assert_eq!(letter.color(), RED);
    assert_close(letter.font_size(), 30.0);
    assert_eq!(letter.font.weight, 700);
    assert_eq!(letter.layout.float, Float::Left);
    assert_eq!(letter.margin.top, LPA::Px(1.0));
    assert_eq!(letter.margin.right, LPA::Px(2.0));
    assert_eq!(letter.margin.bottom, LPA::Px(3.0));
    assert_eq!(letter.margin.left, LPA::Px(4.0));
    assert_eq!(letter.padding.left, LP::Px(5.0));
    assert_eq!(letter.border.top.style, BorderStyle::Solid);
    assert_close(letter.border.top.width, 2.0);
    assert_eq!(letter.border.left.color, Color::Rgba(GREEN));
    assert_eq!(letter.text.text_transform, TextTransform::Uppercase);
    assert_eq!(letter.font.line_height, LineHeight::Number(1.0));
    assert_eq!(
        letter.paint.background_color,
        Color::Rgba(Rgba::rgb(255, 255, 0))
    );
    assert_close(letter.text.letter_spacing, 1.0);
    assert!(letter.paint.text_decoration_line.underline());
    assert_eq!(letter.layout.vertical_align, VerticalAlign::Top);
    // What does not apply.
    assert_eq!(letter.size.width, Size::Auto);
    assert_eq!(letter.size.height, Size::Auto);
    assert_eq!(letter.text.white_space, WhiteSpace::Normal);
    assert_eq!(letter.paint.content, Content::Normal);
    assert_close(letter.paint.opacity, 1.0);
    // A floated letter is a block box (CSS 2.1 section 9.7); `display`
    // itself cannot be set.
    assert_eq!(letter.layout.display, Display::Block);
    let right = page.styles.first_letter(page.node("#float")).unwrap();
    assert_eq!(right.layout.float, Float::Right);
    // The first letter is inside the first line and inherits from it.
    let both = page.node("#both");
    let line = page.styles.first_line(both).unwrap();
    let letter = page.styles.first_letter(both).unwrap();
    assert_close(line.font_size(), 20.0);
    assert_close(letter.font_size(), 40.0);
    assert_eq!(letter.color(), GREEN);
    assert_eq!(letter.font.variant_caps, line.font.variant_caps);
    assert_eq!(letter.layout.display, Display::Inline);
    // Without a first-line rule it inherits from the element.
    let old = page.styles.first_letter(page.node("#old")).unwrap();
    assert_eq!(old.color(), GREEN);
    assert_close(old.font_size(), 10.0);
    assert_eq!(page.styles.stats().first_letter_styles, 4);
    assert_eq!(page.styles.stats().first_line_styles, 1);
}

/// CSS Lists 3 section 3.1.
#[test]
fn marker() {
    let page = page(
        "<ul id=list><li id=a>x</li><li id=b>x</li><li id=c>x</li></ul><p id=p>x</p>",
        "ul { color: blue; font-size: 20px; white-space: nowrap; text-transform: uppercase;
              list-style: square inside }
         #a::marker {
           color: red; font-size: 2em; font-weight: bold; content: '>';
           /* These do not apply to a marker. */
           margin-left: 10px; background: green; width: 50px; display: block; float: left;
           text-align: center; text-indent: 5px; border: 1px solid;
         }
         #c::marker { white-space: normal; text-transform: capitalize; unicode-bidi: normal;
                      direction: rtl; letter-spacing: 2px; word-spacing: 3px; font-family: serif;
                      line-height: 2; content: none }
         #p::marker { color: red }",
    );
    let a = page.node("#a");
    let marker = page.styles.marker(a).expect("a marker style");
    assert_eq!(marker.color(), RED);
    assert_close(marker.font_size(), 40.0);
    assert_eq!(marker.font.weight, 700);
    assert_eq!(
        marker.paint.content,
        Content::Items(vec![ContentItem::Text(">".into())].into())
    );
    // The user agent's rule for markers.
    assert_eq!(marker.layout.unicode_bidi, UnicodeBidi::Isolate);
    assert_eq!(marker.text.white_space, WhiteSpace::Pre);
    assert_eq!(marker.text.text_transform, TextTransform::None);
    // What does not apply.
    assert_eq!(marker.margin.left, LPA::Px(0.0));
    assert_eq!(
        marker.paint.background_color,
        Color::Rgba(Rgba::TRANSPARENT)
    );
    assert_eq!(marker.size.width, Size::Auto);
    assert_eq!(marker.layout.display, Display::Inline);
    assert_eq!(marker.layout.float, Float::None);
    assert_eq!(marker.border.top.style, BorderStyle::None);
    assert_eq!(
        marker.text.text_align,
        page.styles.get(a).text.text_align,
        "inherited, not set"
    );
    // Inherited from the list item, which says where and what the marker
    // is.
    assert_eq!(marker.text.list_style_type, ListStyleType::Square);
    // The rule's own values for the user agent's three.
    let c = page.styles.marker(page.node("#c")).unwrap();
    assert_eq!(c.text.white_space, WhiteSpace::Normal);
    assert_eq!(c.text.text_transform, TextTransform::Capitalize);
    assert_eq!(c.layout.unicode_bidi, UnicodeBidi::Normal);
    assert_eq!(c.text.direction, feather_style::Direction::Rtl);
    assert_close(c.text.letter_spacing, 2.0);
    assert_close(c.text.word_spacing, 3.0);
    assert_eq!(c.font.line_height, LineHeight::Number(2.0));
    assert_eq!(c.paint.content, Content::None);
    assert_eq!(c.color(), BLUE);
    // No rule: no style, and the default follows from the list item.
    let b = page.node("#b");
    assert!(page.styles.marker(b).is_none());
    let default = page.styles.marker_or_default(b);
    assert_eq!(default, ComputedStyle::marker_from(page.styles.get(b)));
    assert_eq!(default.color(), BLUE);
    assert_close(default.font_size(), 20.0);
    assert_eq!(default.text.white_space, WhiteSpace::Pre);
    assert_eq!(default.text.text_transform, TextTransform::None);
    assert_eq!(default.layout.unicode_bidi, UnicodeBidi::Isolate);
    assert_eq!(default.paint.content, Content::Normal);
    assert_eq!(default.layout.display, Display::Inline);
    assert_eq!(page.styles.marker_or_default(a), *marker);
    // Only list items have markers.
    assert!(page.styles.marker(page.node("#p")).is_none());
    assert_eq!(page.styles.stats().marker_styles, 2);
}

/// The pseudo-elements take part in the cascade like elements do.
#[test]
fn pseudo_element_cascade() {
    let page = page(
        "<div id=parent><p id=t class=c>x</p><p id=u class=c>x</p></div>",
        "p::first-line { color: red; font-size: 30px }
         .c::first-line { color: green }
         #t::first-line { color: blue !important }
         #t.c::first-line { color: red }
         p::first-line { font-size: 10px }
         p:first-child::first-letter { color: red }
         p:not(:first-child)::first-letter { color: green }
         #u::first-line { --tint: blue }
         #u::first-letter { background-color: var(--tint) }
         @media (min-width: 5000px) { p::first-line { color: black } }",
    );
    let t = page.styles.first_line(page.node("#t")).unwrap();
    assert_eq!(t.color(), BLUE);
    assert_close(t.font_size(), 10.0);
    let u = page.styles.first_line(page.node("#u")).unwrap();
    assert_eq!(u.color(), GREEN);
    assert_eq!(
        page.styles
            .first_letter(page.node("#t"))
            .map(ComputedStyle::color),
        Some(RED)
    );
    let letter = page.styles.first_letter(page.node("#u")).unwrap();
    assert_eq!(letter.color(), GREEN);
    // Custom properties come down from the first line.
    assert_eq!(letter.paint.background_color, Color::Rgba(BLUE));
    // Elements with the same rules and parent share a pseudo-element
    // style like they share their own.
    let page = page_at(
        "<!doctype html><p>a</p><p>b</p><p>c</p>",
        &["p::first-line { color: red } p::first-letter { color: blue }"],
        800.0,
        600.0,
    );
    let nodes: Vec<_> = feather_style::query_selector_all(&page.doc, page.doc.root(), "p").unwrap();
    assert_eq!(nodes.len(), 3);
    let first = page.styles.first_line(nodes[0]).unwrap();
    for node in &nodes {
        let line = page.styles.first_line(*node).unwrap();
        assert!(std::sync::Arc::ptr_eq(&first.text, &line.text));
        assert_eq!(
            page.styles.first_letter(*node).map(ComputedStyle::color),
            Some(BLUE)
        );
    }
}

// ----- 5. font metrics -----

/// A font whose x-height is 0.8em and whose "0" is 1em wide, like Ahem;
/// "Narrow" is a second family with other measures.
struct Fonts {
    asked: std::cell::RefCell<Vec<(String, f32, u16, FontStyle)>>,
}

impl Fonts {
    fn new() -> Fonts {
        Fonts {
            asked: Default::default(),
        }
    }
}

impl FontMetrics for Fonts {
    fn metrics(
        &self,
        families: &[FontFamily],
        size: f32,
        weight: u16,
        style: FontStyle,
    ) -> Option<(f32, f32)> {
        let name = match families.first() {
            Some(FontFamily::Named(name)) => name.to_string(),
            Some(FontFamily::Generic(generic)) => format!("{generic:?}"),
            None => String::new(),
        };
        self.asked
            .borrow_mut()
            .push((name.clone(), size, weight, style));
        match name.as_str() {
            "Ahem" => Some((0.8 * size, size)),
            "Narrow" => Some((0.4 * size, 0.25 * size)),
            "Bold" if weight >= 700 => Some((0.6 * size, 0.7 * size)),
            "Broken" => Some((f32::NAN, -1.0)),
            "Huge" => Some((f32::INFINITY, 1e30)),
            _ => None,
        }
    }
}

#[test]
fn ex_and_ch_from_font_metrics() {
    let fonts = Fonts::new();
    let options = Options::new().with_font_metrics(&fonts);
    let page = With::sheet(
        "<!doctype html><div id=parent><p id=t>x</p><p id=u>x</p><p id=v>x</p>
         <p id=w>x</p><p id=broken>x</p><p id=bold>x</p><p id=huge>x</p></div>",
        "#parent { font: 10px Narrow }
         #t { font: 20px Ahem; width: 5ex; height: 3ch; margin-left: calc(1ex + 1ch + 1px);
              text-indent: 2ex; line-height: 2ex; border-spacing: 1ex 1ch;
              background-position: 1ex 1ch; clip: rect(1ex, 1ch, auto, 2ex);
              letter-spacing: 0.5ch; padding-top: min(1ex, 100px) }
         /* In font-size, ex and ch are the parent's font's. */
         #u { font-family: Ahem; font-size: 5ex; width: 1ex }
         #v { font-size: 4ch; width: 2ch }
         /* A font without metrics: half an em. */
         #w { font: 20px Unknown; width: 5ex; height: 5ch }
         #broken { font: 20px Broken; width: 5ex; height: 5ch }
         #bold { font: bold 20px Bold; width: 1ex; height: 1ch }
         #huge { font: 20px Huge; width: 1ex; height: 1ch }",
        &options,
    );
    let t = page.style("#t");
    // Ahem's x-height is 0.8em: 5ex at 20px is 80px.
    assert_close(width_of(t), 80.0);
    assert_eq!(t.size.height, Size::Px(60.0));
    assert_eq!(t.margin.left, LPA::Px(16.0 + 20.0 + 1.0));
    assert_eq!(t.text.text_indent, LP::Px(32.0));
    assert_eq!(t.font.line_height, LineHeight::Px(32.0));
    assert_eq!(t.text.border_spacing, (16.0, 20.0));
    assert_eq!(
        t.paint.extra.background_position,
        at(LP::Px(16.0), LP::Px(20.0))
    );
    assert_eq!(
        t.paint.extra.clip,
        Clip::Rect(Box::new(ClipRect {
            top: Some(16.0),
            right: Some(20.0),
            bottom: None,
            left: Some(32.0),
        }))
    );
    assert_close(t.text.letter_spacing, 10.0);
    assert_eq!(t.padding.top, LP::Px(16.0));
    // #u: font-size is 5 x-heights of the parent's font (Narrow at 10px:
    // 4px), and its own ex is Ahem's at that size.
    let u = page.style("#u");
    assert_close(u.font_size(), 20.0);
    assert_close(width_of(u), 16.0);
    // #v: 4ch of Narrow at 10px is 10px; the font is still Narrow.
    let v = page.style("#v");
    assert_close(v.font_size(), 10.0);
    assert_close(width_of(v), 5.0);
    // No metrics, or unusable ones: half an em.
    for selector in ["#w", "#broken"] {
        let style = page.style(selector);
        assert_close(width_of(style), 50.0);
        assert_eq!(style.size.height, Size::Px(50.0));
    }
    // The weight is passed on.
    let bold = page.style("#bold");
    assert_close(width_of(bold), 12.0);
    assert_eq!(bold.size.height, Size::Px(14.0));
    // Unreasonable answers do not get NaN or infinity into a style.
    let huge = page.style("#huge");
    assert!(width_of(huge).is_finite());
    assert!(matches!(huge.size.height, Size::Px(px) if px.is_finite()));
    // Each font is asked about once.
    let asked = fonts.asked.borrow();
    for (index, question) in asked.iter().enumerate() {
        assert!(
            !asked[..index].contains(question),
            "asked twice: {question:?}"
        );
    }
    assert!(asked.contains(&("Ahem".to_string(), 20.0, 400, FontStyle::Normal)));
    assert!(asked.contains(&("Narrow".to_string(), 10.0, 400, FontStyle::Normal)));
    assert!(asked.contains(&("Bold".to_string(), 20.0, 700, FontStyle::Normal)));
}

/// The task's example, and that `compute` and a provider-less
/// `compute_with` still take `ex` and `ch` for half an em.
#[test]
fn ex_without_and_with_a_provider() {
    let html = "<!doctype html><p id=t>x</p>";
    let css = "#t { font: 20px Ahem; width: 5ex; height: 5ch }";
    let fonts = Fonts::new();
    let with = With::sheet(html, css, &Options::new().with_font_metrics(&fonts));
    assert_close(width_of(with.style("#t")), 80.0);
    assert_eq!(with.style("#t").size.height, Size::Px(100.0));
    let without = With::sheet(html, css, &Options::default());
    assert_close(width_of(without.style("#t")), 50.0);
    assert_eq!(without.style("#t").size.height, Size::Px(50.0));
    let plain = page("<p id=t>x</p>", css);
    assert_close(width_of(plain.style("#t")), 50.0);
    // Elements that use neither unit never reach the provider.
    let fonts = Fonts::new();
    With::sheet(
        html,
        "#t { font: 20px Ahem; width: 5em; height: 10px }",
        &Options::new().with_font_metrics(&fonts),
    );
    assert!(fonts.asked.borrow().is_empty());
    // `var()` and inline styles are measured too.
    let fonts = Fonts::new();
    let page = With::sheet(
        "<!doctype html><p id=t style='height: 2ex'>x</p>",
        "#t { font: 10px Ahem; --w: 3ex; width: var(--w) }",
        &Options::new().with_font_metrics(&fonts),
    );
    assert_close(width_of(page.style("#t")), 24.0);
    assert_eq!(page.style("#t").size.height, Size::Px(16.0));
}

// ----- 6. browser defaults -----

/// `font-size: medium` is 13px when the family is `monospace` alone.
#[test]
fn monospace_is_thirteen_pixels() {
    let html = "<!doctype html><body><pre id=pre>x <code id=nested>y</code>
        <span id=serif style='font-family: serif'>z</span></pre>
        <p id=p>a <code id=code>b</code> <kbd id=kbd>c</kbd> <samp id=samp>d</samp>
        <tt id=tt>e</tt></p>
        <p id=mixed style='font-family: Courier, monospace'>x</p>
        <p id=twice style='font-family: monospace, monospace'>x</p>
        <p id=fallback style='font-family: monospace, serif'>x</p>
        <p id=large style='font-family: monospace; font-size: large'>x</p>
        <p id=em style='font-family: monospace; font-size: 2em'>x</p>
        <p id=percent style='font-family: monospace; font-size: 150%'>x</p>
        <p id=smaller style='font-family: monospace; font-size: smaller'>x</p>
        <p id=px style='font-family: monospace; font-size: 16px'>x</p>
        <p id=initial style='font-family: monospace; font-size: initial'>x</p>
        <p id=inherit style='font-family: monospace; font-size: inherit'>x</p>
        <div id=twenty style='font-size: 20px'><code id=in20>x</code>
          <code id=em20 style='font-size: 1em'>x</code></div>
        <div id=big style='font-size: x-large'><code id=inbig>x</code></div>
        <div id=mono style='font: medium monospace'>x
          <span id=back style='font-family: sans-serif'>y</span>
          <span id=backem style='font-family: sans-serif; font-size: 2em'>y</span>
          <span id=same>z</span></div>
        <p id=shorthand style='font: 1em monospace'>x</p>
        <p id=line style='font-family: monospace; line-height: 2em; width: 10em'>x</p>
        </body>";
    let page = With::sheet(html, "", &Options::default());
    let size = |selector: &str| page.style(selector).font_size();
    assert_close(size("#p"), 16.0);
    for selector in ["#pre", "#nested", "#code", "#kbd", "#samp", "#tt"] {
        assert_close(size(selector), 13.0);
    }
    // Back to a proportional font: back to 16px.
    assert_close(size("#serif"), 16.0);
    // Not "monospace alone".
    assert_close(size("#mixed"), 16.0);
    assert_close(size("#twice"), 16.0);
    assert_close(size("#fallback"), 16.0);
    // Sizes that are multiples of `medium` follow.
    assert_close(size("#large"), 13.0 * 1.2);
    assert_close(size("#em"), 26.0);
    assert_close(size("#percent"), 19.5);
    assert_close(size("#smaller"), 13.0 / 1.2);
    assert_close(size("#initial"), 13.0);
    assert_close(size("#inherit"), 13.0);
    assert_close(size("#shorthand"), 13.0);
    // A size given in other units does not.
    assert_close(size("#px"), 16.0);
    assert_close(size("#in20"), 20.0);
    assert_close(size("#em20"), 20.0);
    // 16px * 1.5 becomes 13px * 1.5.
    assert_close(size("#big"), 24.0);
    assert_close(size("#inbig"), 19.5);
    assert_close(size("#mono"), 13.0);
    assert_close(size("#back"), 16.0);
    assert_close(size("#backem"), 32.0);
    assert_close(size("#same"), 13.0);
    // `em` in other properties is the resulting size.
    let line = page.style("#line");
    assert_eq!(line.font.line_height, LineHeight::Px(26.0));
    assert_close(width_of(line), 130.0);
    // `pre` has `margin-block: 1em`.
    assert_eq!(page.style("#pre").margin.top, LPA::Px(13.0));

    // The size is an option; 16 turns the rule off, as `compute` does.
    let fifteen = With::sheet(html, "", &Options::new().with_monospace_font_size(15.0));
    assert_close(fifteen.style("#code").font_size(), 15.0);
    assert_close(fifteen.style("#em").font_size(), 30.0);
    let off = With::sheet(html, "", &Options::new().with_monospace_font_size(16.0));
    let plain = common::page_at(html, &[""], 800.0, 600.0);
    for selector in ["#pre", "#code", "#em", "#large", "#serif", "#inbig"] {
        assert_close(
            off.style(selector).font_size(),
            plain.style(selector).font_size(),
        );
    }
    assert_close(plain.style("#pre").font_size(), 16.0);
    assert_close(plain.style("#em").font_size(), 32.0);
    // Nonsense sizes turn the rule off rather than break anything.
    for size in [f32::NAN, f32::INFINITY, -3.0, 0.0] {
        let page = With::sheet(html, "", &Options::new().with_monospace_font_size(size));
        assert_close(page.style("#code").font_size(), 16.0);
    }
}

/// The `link`, `vlink` and `alink` attributes of `body` (HTML, section
/// 15.3.2) with the ones that were there already.
#[test]
fn body_colour_attributes() {
    let page = page_at(
        "<!doctype html><body link=#ff0000 vlink=green alink=blue text=#00f bgcolor=#fff
         background=paper.png><a id=a href=x>link</a><a id=anchor>no link</a>
         <p id=p>text</p><p id=system style='color: LinkText; background-color: VisitedText;
         border: 1px solid ActiveText'>x</p></body>",
        &[""],
        800.0,
        600.0,
    );
    assert_eq!(page.color("#a"), RED);
    // Not a link: the text colour.
    assert_eq!(page.color("#anchor"), BLUE);
    assert_eq!(page.color("#p"), BLUE);
    let body = page.style("body");
    assert_eq!(body.paint.background_color, Color::Rgba(WHITE));
    assert_eq!(
        body.paint.background_image,
        BackgroundImage::Url("paper.png".into())
    );
    // The attributes set the system colours for the whole document.
    let system = page.style("#system");
    assert_eq!(system.color(), RED);
    assert_eq!(system.paint.background_color, Color::Rgba(GREEN));
    assert_eq!(system.border.top.color, Color::Rgba(BLUE));
    // An author rule still wins over the attribute.
    let page = page_at(
        "<!doctype html><body link=red><a id=a href=x>link</a></body>",
        &["a:link { color: green }"],
        800.0,
        600.0,
    );
    assert_eq!(page.color("#a"), GREEN);
    // Without the attribute, and with one that is no colour: the default.
    for html in [
        "<!doctype html><body><a id=a href=x>link</a></body>",
        "<!doctype html><body link=''><a id=a href=x>link</a></body>",
    ] {
        let page = page_at(html, &[""], 800.0, 600.0);
        assert_eq!(page.color("#a"), Rgba::rgb(0, 0, 238));
    }
    // Only the body element's attributes count.
    let page = page_at(
        "<!doctype html><body><div link=red><a id=a href=x>link</a></div></body>",
        &[""],
        800.0,
        600.0,
    );
    assert_eq!(page.color("#a"), Rgba::rgb(0, 0, 238));
}

/// HTML, section 15.3.7: lists number themselves through the `list-item`
/// counter.
#[test]
fn list_counters() {
    let page = page(
        "<ol id=ol><li id=li>a</li><li id=seven value=7>b</li><li id=bad value=x>c</li></ol>
         <ol id=start start=5><li>a</li></ol><ol id=neg start=-3></ol>
         <ol id=reversed reversed start=5></ol><ul id=ul></ul><menu id=menu></menu>
         <ol id=bad-start start=abc></ol><dl id=dl></dl>
         <details><summary id=summary>s</summary></details>",
        "",
    );
    let list_item = |value: i32| vec![counter("list-item", value)];
    assert_eq!(
        page.style("#ol").paint.extra.counter_reset.to_vec(),
        list_item(0)
    );
    assert_eq!(
        page.style("#ul").paint.extra.counter_reset.to_vec(),
        list_item(0)
    );
    assert_eq!(
        page.style("#menu").paint.extra.counter_reset.to_vec(),
        list_item(0)
    );
    assert!(page.style("#dl").paint.extra.counter_reset.is_empty());
    // "decrement value by 1 and return list-item value".
    assert_eq!(
        page.style("#start").paint.extra.counter_reset.to_vec(),
        list_item(4)
    );
    assert_eq!(
        page.style("#neg").paint.extra.counter_reset.to_vec(),
        list_item(-4)
    );
    assert_eq!(
        page.style("#bad-start").paint.extra.counter_reset.to_vec(),
        list_item(0)
    );
    // `reversed` needs `reversed(list-item)`, which is not there: no hint.
    assert_eq!(
        page.style("#reversed").paint.extra.counter_reset.to_vec(),
        list_item(0)
    );
    // "a presentational hint for the 'counter-set' property of the form
    // list-item value".
    assert!(page.style("#li").paint.extra.counter_set.is_empty());
    assert_eq!(
        page.style("#seven").paint.extra.counter_set.to_vec(),
        list_item(7)
    );
    assert!(page.style("#bad").paint.extra.counter_set.is_empty());
    // The implied increment of a list item is not a declaration.
    assert!(page.style("#li").paint.extra.counter_increment.is_empty());
    assert_eq!(
        page.style("#summary")
            .paint
            .extra
            .counter_increment
            .to_vec(),
        list_item(0)
    );
    // An author declaration wins over the hint.
    let page = common::page(
        "<ol id=start start=5><li id=seven value=7>a</li></ol>",
        "ol { counter-reset: mine } li { counter-set: none }",
    );
    assert_eq!(
        page.style("#start").paint.extra.counter_reset.to_vec(),
        [counter("mine", 0)]
    );
    assert!(page.style("#seven").paint.extra.counter_set.is_empty());
}

// ----- 7. quirks mode -----

/// A page without a doctype (quirks mode) and the same with one.
fn quirks_and_standards(body: &str, css: &str) -> (Page, Page) {
    let quirks = page_at(body, &[css], 800.0, 600.0);
    let standards = page_at(&format!("<!doctype html>{body}"), &[css], 800.0, 600.0);
    assert_eq!(quirks.doc.quirks_mode(), feather_dom::QuirksMode::Quirks);
    assert_eq!(
        standards.doc.quirks_mode(),
        feather_dom::QuirksMode::NoQuirks
    );
    (quirks, standards)
}

/// Quirks Mode Standard section 3.2 (now CSS Values 4, appendix C): a
/// number is a length in pixels in the listed properties.
#[test]
fn quirks_unitless_lengths() {
    let css = "#t {
        width: 100; height: 50; min-width: 1; min-height: 2; max-width: 300; max-height: 400;
        margin-top: 3; margin-right: 4; margin-bottom: 5; margin-left: 6;
        padding-top: 7; padding-right: 8; padding-bottom: 9; padding-left: 10;
        border-style: solid; border-top-width: 11; border-right-width: 12;
        border-bottom-width: 13; border-left-width: 14;
        top: 15; right: 16; bottom: 17; left: 18;
        font-size: 30; letter-spacing: 2; word-spacing: 3; text-indent: 19;
        vertical-align: 5; border-spacing: 6 7; background-position: 8 9;
        clip: rect(1, 2, 3, 4);
      }
      #shorthands { margin: 1 2 3 4; padding: 5 6; border-width: 7 8 9; border-style: solid }
      /* Not on the list: still invalid. */
      #not {
        line-height: 3px; line-height: 0; outline: solid; outline-width: 5; outline-offset: 5;
        border-radius: 5; flex-basis: 5; column-gap: 5; row-gap: 5; tab-size: 4px;
        margin-inline-start: 7; padding-inline-end: 7; inset-inline-start: 7; inset: 7;
        border: 5 solid; border-top: 5 solid; font: 20 serif; background: 5 5;
        border-inline-start-width: 9; border-image-width: 5;
        width: calc(5 + 5); height: min(5, 6); max-width: -5;
      }";
    let body = "<div id=t>x</div><div id=shorthands>x</div><div id=not>x</div>";
    let (quirks, standards) = quirks_and_standards(body, css);
    let t = quirks.style("#t");
    assert_eq!(t.size.width, Size::Px(100.0));
    assert_eq!(t.size.height, Size::Px(50.0));
    assert_eq!(t.size.min_width, Size::Px(1.0));
    assert_eq!(t.size.min_height, Size::Px(2.0));
    assert_eq!(t.size.max_width.resolve(0.0), Some(300.0));
    assert_eq!(t.size.max_height.resolve(0.0), Some(400.0));
    assert_eq!(t.margin.top, LPA::Px(3.0));
    assert_eq!(t.margin.right, LPA::Px(4.0));
    assert_eq!(t.margin.bottom, LPA::Px(5.0));
    assert_eq!(t.margin.left, LPA::Px(6.0));
    assert_eq!(t.padding.top, LP::Px(7.0));
    assert_eq!(t.padding.right, LP::Px(8.0));
    assert_eq!(t.padding.bottom, LP::Px(9.0));
    assert_eq!(t.padding.left, LP::Px(10.0));
    assert_close(t.border.top.width, 11.0);
    assert_close(t.border.right.width, 12.0);
    assert_close(t.border.bottom.width, 13.0);
    assert_close(t.border.left.width, 14.0);
    assert_eq!(t.layout.top, LPA::Px(15.0));
    assert_eq!(t.layout.right, LPA::Px(16.0));
    assert_eq!(t.layout.bottom, LPA::Px(17.0));
    assert_eq!(t.layout.left, LPA::Px(18.0));
    assert_close(t.font_size(), 30.0);
    assert_close(t.text.letter_spacing, 2.0);
    assert_close(t.text.word_spacing, 3.0);
    assert_eq!(t.text.text_indent, LP::Px(19.0));
    assert_eq!(t.layout.vertical_align, VerticalAlign::Offset(LP::Px(5.0)));
    assert_eq!(t.text.border_spacing, (6.0, 7.0));
    assert_eq!(
        t.paint.extra.background_position,
        at(LP::Px(8.0), LP::Px(9.0))
    );
    assert_eq!(
        t.paint.extra.clip,
        Clip::Rect(Box::new(ClipRect {
            top: Some(1.0),
            right: Some(2.0),
            bottom: Some(3.0),
            left: Some(4.0),
        }))
    );
    let s = quirks.style("#shorthands");
    assert_eq!(
        (
            &s.margin.top,
            &s.margin.right,
            &s.margin.bottom,
            &s.margin.left
        ),
        (&LPA::Px(1.0), &LPA::Px(2.0), &LPA::Px(3.0), &LPA::Px(4.0))
    );
    assert_eq!(
        (&s.padding.top, &s.padding.left),
        (&LP::Px(5.0), &LP::Px(6.0))
    );
    assert_close(s.border.top.width, 7.0);
    assert_close(s.border.left.width, 8.0);
    assert_close(s.border.bottom.width, 9.0);

    // The same sheet in a standards-mode document: nothing of it applies.
    let t = standards.style("#t");
    assert_eq!(t.size.width, Size::Auto);
    assert_eq!(t.size.height, Size::Auto);
    assert_eq!(t.margin.top, LPA::Px(0.0));
    assert_eq!(t.padding.top, LP::Px(0.0));
    assert_close(t.border.top.width, 3.0);
    assert_eq!(t.layout.top, LPA::Auto);
    assert_close(t.font_size(), 16.0);
    assert_close(t.text.letter_spacing, 0.0);
    assert_eq!(t.text.text_indent, LP::Px(0.0));
    assert_eq!(t.layout.vertical_align, VerticalAlign::Baseline);
    assert_eq!(t.text.border_spacing, (0.0, 0.0));
    assert_eq!(
        t.paint.extra.background_position,
        BackgroundPosition::INITIAL
    );
    assert_eq!(t.paint.extra.clip, Clip::Auto);
    let s = standards.style("#shorthands");
    assert_eq!(s.margin.top, LPA::Px(0.0));
    assert_eq!(s.padding.top, LP::Px(0.0));
    assert_close(s.border.top.width, 3.0);

    // The properties and places the quirk is not for, in both modes.
    for page in [&quirks, &standards] {
        let not = page.style("#not");
        // `line-height: 0` is a number in any mode; the point is that
        // nothing else below changed anything.
        assert_eq!(not.font.line_height, LineHeight::Number(0.0));
        assert_close(not.paint.outline_width, 3.0);
        assert_close(not.paint.outline_offset, 0.0);
        assert_eq!(not.border.top_left_radius.horizontal, LP::Px(0.0));
        assert_eq!(not.margin.left, LPA::Px(0.0));
        assert_eq!(not.padding.right, LP::Px(0.0));
        assert_eq!(not.layout.left, LPA::Auto);
        assert_eq!(not.layout.top, LPA::Auto);
        assert_eq!(not.border.top.style, BorderStyle::None);
        assert_eq!(not.border.left.style, BorderStyle::None);
        assert_close(not.font_size(), 16.0);
        assert_eq!(
            not.paint.extra.background_position,
            BackgroundPosition::INITIAL
        );
        assert_eq!(not.size.width, Size::Auto);
        assert_eq!(not.size.height, Size::Auto);
        assert!(matches!(not.size.max_width, feather_style::MaxSize::None));
    }
}

/// Quirks Mode Standard section 3.1 (now CSS Color 4, appendix B): a hex
/// colour without `#` in the listed properties.
#[test]
fn quirks_hashless_colours() {
    let css = "#a { color: ff0000; background-color: 00f; border: 1px solid;
                    border-top-color: 008000; border-right-color: 0000FF;
                    border-bottom-color: fff; border-left-color: abcdef }
               /* Number and dimension tokens. */
               #b { color: 123; background-color: 123456; border: 1px solid;
                    border-color: 1 00012 1a 12abcd }
               #c { color: 0f0; background-color: 11111e }
               #d { color: 1e3; background-color: 1e0f0f }
               /* Not a quirky colour. */
               #e { color: ff00; color: ff00000; color: ggg; color: -123; color: 1.5;
                    color: 1234567; color: 12px3; color: 'fff'; background-color: 12abcg }
               /* Not a property with the quirk. */
               #f { outline: solid; outline-color: ff0000; text-decoration-color: ff0000;
                    background: ff0000; border: 1px solid; border: 1px solid ff0000;
                    border-top: 1px solid 00f; border-inline-start-color: f00;
                    color: rgb(ff0000) }";
    let body = "<div id=a>x</div><div id=b>x</div><div id=c>x</div><div id=d>x</div>
                <div id=e>x</div><div id=f>x</div>";
    let (quirks, standards) = quirks_and_standards(body, css);
    let rgba = |r, g, b| Color::Rgba(Rgba::rgb(r, g, b));
    let a = quirks.style("#a");
    assert_eq!(a.color(), RED);
    // Not blue: `00f` is the number 0 with the unit `f`, so "0f", so
    // #00000f. Blue without the hash is `0000ff` (0 with the unit `ff`).
    assert_eq!(a.paint.background_color, rgba(0, 0, 0x0f));
    assert_eq!(a.border.top.color, rgba(0, 128, 0));
    assert_eq!(a.border.right.color, rgba(0, 0, 255));
    assert_eq!(a.border.bottom.color, rgba(255, 255, 255));
    assert_eq!(a.border.left.color, rgba(0xab, 0xcd, 0xef));
    // "123" is the three digits; "123456" the six; a number is padded
    // with zeros on the left: 1 is #000001, 00012 is 12 is #000012; the
    // dimension 1a is #00001a.
    let b = quirks.style("#b");
    assert_eq!(b.color(), Rgba::rgb(0x00, 0x01, 0x23));
    assert_eq!(b.paint.background_color, rgba(0x12, 0x34, 0x56));
    assert_eq!(b.border.top.color, rgba(0, 0, 1));
    assert_eq!(b.border.right.color, rgba(0, 0, 0x12));
    assert_eq!(b.border.bottom.color, rgba(0, 0, 0x1a));
    assert_eq!(b.border.left.color, rgba(0x12, 0xab, 0xcd));
    // 0f0 is the dimension 0 with unit f0: #0000f0. 11111e likewise.
    let c = quirks.style("#c");
    assert_eq!(c.color(), Rgba::rgb(0, 0, 0xf0));
    assert_eq!(c.paint.background_color, rgba(0x11, 0x11, 0x1e));
    // 1e3 is the number 1000, which is not an integer token; 1e0f0f is
    // not hex once written out as a number and a unit.
    let d = quirks.style("#d");
    assert_eq!(d.color(), BLACK);
    assert_eq!(d.paint.background_color, rgba_transparent());
    let e = quirks.style("#e");
    assert_eq!(e.color(), BLACK);
    assert_eq!(e.paint.background_color, rgba_transparent());
    let f = quirks.style("#f");
    assert_eq!(f.paint.outline_color, Color::CurrentColor);
    assert_eq!(f.paint.text_decoration_color, Color::CurrentColor);
    assert_eq!(f.paint.background_color, rgba_transparent());
    assert_eq!(f.border.top.color, Color::CurrentColor);
    assert_eq!(f.border.left.color, Color::CurrentColor);
    assert_eq!(f.color(), BLACK);
    // In standards mode none of it is a colour.
    for selector in ["#a", "#b", "#c", "#d", "#e", "#f"] {
        let style = standards.style(selector);
        assert_eq!(style.color(), BLACK, "{selector}");
        assert_eq!(style.paint.background_color, rgba_transparent());
        assert_eq!(style.border.top.color, Color::CurrentColor);
    }
}

fn rgba_transparent() -> Color {
    Color::Rgba(Rgba::TRANSPARENT)
}

/// The quirks are for style attributes, `var()` and `@supports` too, and
/// the census counts with them.
#[test]
fn quirks_everywhere_a_declaration_is() {
    let body =
        "<div id=t style='width: 40; color: 0000ff'>x</div><div id=v>x</div><div id=s>x</div>";
    let css = "#v { --w: 60; width: var(--w); --c: f00; color: var(--c) }
               @supports (width: 5) { #s { height: 5px } }
               @supports (color: fff) { #s { min-height: 6px } }
               @supports (outline-width: 5) { #s { max-height: 7px } }";
    let (quirks, standards) = quirks_and_standards(body, css);
    assert_eq!(quirks.style("#t").size.width, Size::Px(40.0));
    assert_eq!(quirks.color("#t"), BLUE);
    assert_eq!(quirks.style("#v").size.width, Size::Px(60.0));
    assert_eq!(quirks.color("#v"), RED);
    assert_eq!(quirks.style("#s").size.height, Size::Px(5.0));
    assert_eq!(quirks.style("#s").size.min_height, Size::Px(6.0));
    assert!(matches!(
        quirks.style("#s").size.max_height,
        feather_style::MaxSize::None
    ));
    assert_eq!(standards.style("#t").size.width, Size::Auto);
    assert_eq!(standards.color("#t"), BLACK);
    assert_eq!(standards.style("#v").size.width, Size::Auto);
    assert_eq!(standards.color("#v"), BLACK);
    assert_eq!(standards.style("#s").size.height, Size::Auto);
    assert_eq!(standards.style("#s").size.min_height, Size::Auto);
    // The census.
    let sheet = feather_css::parse_stylesheet("p { width: 5; color: abc; height: 5px }");
    let sheets = [SheetRef::new(&sheet)];
    let in_quirks = feather_style::census(Some(&quirks.doc), &sheets);
    let in_standards = feather_style::census(Some(&standards.doc), &sheets);
    let without = feather_style::census(None, &sheets);
    assert_eq!(in_quirks.dropped(), 0);
    // Two in the sheet and two in the style attribute.
    assert_eq!(in_standards.dropped(), 4);
    assert_eq!(without.dropped(), 2);
}

/// HTML, section 15.3.8 and 15.4.2: what quirks mode does beyond values.
#[test]
fn quirks_rendering_rules() {
    let body =
        "<table><tr><td id=both nowrap width=100>x</td><td id=percent nowrap width=50%>x</td>
                <td id=nowrap nowrap>x</td><td id=zero nowrap width=0>x</td></tr></table>
                <img id=left align=left><img id=right align=right>";
    let (quirks, standards) = quirks_and_standards(body, "");
    // "a td element or a th element that has a nowrap attribute but also
    // has a width attribute whose value ... is found to be a length ...
    // 'white-space' property to 'normal'".
    assert_eq!(quirks.style("#both").text.white_space, WhiteSpace::Normal);
    assert_eq!(
        quirks.style("#percent").text.white_space,
        WhiteSpace::Nowrap
    );
    assert_eq!(quirks.style("#nowrap").text.white_space, WhiteSpace::Nowrap);
    assert_eq!(quirks.style("#zero").text.white_space, WhiteSpace::Nowrap);
    assert_eq!(
        standards.style("#both").text.white_space,
        WhiteSpace::Nowrap
    );
    // "The following CSS rules are expected to apply when the Document is
    // in quirks mode: img[align=left i] { margin-right: 3px; }".
    assert_eq!(quirks.style("#left").margin.right, LPA::Px(3.0));
    assert_eq!(quirks.style("#right").margin.left, LPA::Px(3.0));
    assert_eq!(standards.style("#left").margin.right, LPA::Px(0.0));
    assert_eq!(standards.style("#right").margin.left, LPA::Px(0.0));
    assert_eq!(standards.style("#left").layout.float, Float::Left);
}

// ----- 8. base addresses -----

/// `url()` values are stored absolute when the sheet's address, or the
/// document's, is known.
#[test]
fn urls_are_resolved_against_their_base() {
    let html = "<!doctype html><body background=bg/paper.png>
        <p id=linked>x</p><p id=embedded>x</p>
        <p id=inline style='background: url(../inline.png)'>x</p>
        <ul id=list><li id=item>x</li></ul><p id=var>x</p><p id=abs>x</p><p id=odd>x</p></body>";
    let linked = feather_css::parse_stylesheet(
        "#linked { background-image: url(img/a.png) }
         #linked::before { content: url('../b.png') 'text' url(/c.png) }
         #list { list-style-image: url(./bullet.gif) }
         #item { list-style: url(\"x y.gif\") square }
         #var { --image: url(v.png); background: var(--image) no-repeat }
         #abs { background: url(https://other.example/z.png); list-style-image: url(//cdn.example/q.png) }
         #odd { background-image: url(); list-style-image: url(data:image/png;base64,AAAA) }",
    );
    let embedded = feather_css::parse_stylesheet(
        "#embedded { background: url(e.png); list-style-image: url(#fragment) }",
    );
    let sheets = [
        SheetRef::new(&linked).with_base("https://example.org/css/main/site.css?v=2"),
        SheetRef::new(&embedded),
    ];
    let options = Options::new().with_document_base("https://example.org/a/b/page.html?q#top");
    let page = With::new(html, &sheets, &options);
    let image = |selector: &str| match &page.style(selector).paint.background_image {
        BackgroundImage::Url(address) => address.to_string(),
        other => panic!("{selector}: {other:?}"),
    };
    let bullet = |selector: &str| match &page.style(selector).text.list_style_image {
        ListStyleImage::Url(address) => address.to_string(),
        other => panic!("{selector}: {other:?}"),
    };
    // A linked sheet: against its own address.
    assert_eq!(image("#linked"), "https://example.org/css/main/img/a.png");
    let before = page.styles.before(page.node("#linked")).unwrap();
    assert_eq!(
        before.paint.content,
        Content::Items(
            vec![
                ContentItem::Image("https://example.org/css/b.png".into()),
                ContentItem::Text("text".into()),
                ContentItem::Image("https://example.org/c.png".into()),
            ]
            .into()
        )
    );
    assert_eq!(bullet("#list"), "https://example.org/css/main/bullet.gif");
    assert_eq!(bullet("#item"), "https://example.org/css/main/x%20y.gif");
    // Through `var()`: the base is that of the declaration using it.
    assert_eq!(image("#var"), "https://example.org/css/main/v.png");
    // Absolute and scheme-relative addresses.
    assert_eq!(image("#abs"), "https://other.example/z.png");
    assert_eq!(bullet("#abs"), "https://cdn.example/q.png");
    // An empty address names nothing and stays empty; `data:` is itself.
    assert_eq!(image("#odd"), "");
    assert_eq!(bullet("#odd"), "data:image/png;base64,AAAA");
    // A sheet without an address, a style attribute and the `background`
    // attribute: against the document's.
    assert_eq!(image("#embedded"), "https://example.org/a/b/e.png");
    assert_eq!(
        bullet("#embedded"),
        "https://example.org/a/b/page.html?q#fragment"
    );
    assert_eq!(image("#inline"), "https://example.org/a/inline.png");
    assert_eq!(image("body"), "https://example.org/a/b/bg/paper.png");

    // Without a document base, only the sheet with an address resolves.
    let page = With::new(html, &sheets, &Options::default());
    let image = |selector: &str| match &page.style(selector).paint.background_image {
        BackgroundImage::Url(address) => address.to_string(),
        other => panic!("{selector}: {other:?}"),
    };
    assert_eq!(image("#linked"), "https://example.org/css/main/img/a.png");
    assert_eq!(image("#embedded"), "e.png");
    assert_eq!(image("#inline"), "../inline.png");
    assert_eq!(image("body"), "bg/paper.png");

    // `compute` with plain sheets stores every address as written.
    let doc = feather_html::parse_document(html);
    let plain = [SheetRef::new(&linked), SheetRef::new(&embedded)];
    let styles = compute(&doc, &plain, &Viewport::new(800.0, 600.0));
    let find = |selector: &str| query_selector(&doc, doc.root(), selector).unwrap().unwrap();
    assert_eq!(
        styles.get(find("#linked")).paint.background_image,
        BackgroundImage::Url("img/a.png".into())
    );
    assert_eq!(
        styles.get(find("#item")).text.list_style_image,
        ListStyleImage::Url("x y.gif".into())
    );
    assert_eq!(
        styles.get(find("body")).paint.background_image,
        BackgroundImage::Url("bg/paper.png".into())
    );
    assert_eq!(
        styles.get(find("#abs")).text.list_style_image,
        ListStyleImage::Url("//cdn.example/q.png".into())
    );

    // A base that is not an absolute URL counts as none.
    for base in ["", "not a url", "/relative/path.css", "//host/x.css"] {
        let sheets = [SheetRef::new(&linked).with_base(base)];
        let page = With::new(html, &sheets, &Options::new().with_document_base(base));
        assert_eq!(
            page.style("#linked").paint.background_image,
            BackgroundImage::Url("img/a.png".into()),
            "{base}"
        );
        assert_eq!(
            page.style("#inline").paint.background_image,
            BackgroundImage::Url("../inline.png".into())
        );
    }
}

/// Two sheets with the same text at different addresses, and elements
/// with the same `style` attribute, keep their own addresses.
#[test]
fn bases_do_not_leak_between_sheets() {
    let text = "#a { background-image: url(x.png) } #b { list-style-image: url(x.png) }";
    let first = feather_css::parse_stylesheet(text);
    let second = feather_css::parse_stylesheet("#b { background-image: url(x.png) }");
    let third = feather_css::parse_stylesheet("#c { background-image: url(x.png) }");
    let sheets = [
        SheetRef::new(&first).with_base("https://one.example/css/a.css"),
        SheetRef::new(&second).with_base("https://two.example/b.css"),
        SheetRef::new(&third),
        SheetRef::new(&second).with_base("https://one.example/css/other.css"),
    ];
    let page = With::new(
        "<!doctype html><p id=a>x</p><p id=b>x</p><p id=c>x</p>",
        &sheets,
        &Options::default(),
    );
    assert_eq!(
        page.style("#a").paint.background_image,
        BackgroundImage::Url("https://one.example/css/x.png".into())
    );
    // The last sheet wins for #b's background; the list image is from the
    // first.
    assert_eq!(
        page.style("#b").paint.background_image,
        BackgroundImage::Url("https://one.example/css/x.png".into())
    );
    assert_eq!(
        page.style("#b").text.list_style_image,
        ListStyleImage::Url("https://one.example/css/x.png".into())
    );
    assert_eq!(
        page.style("#c").paint.background_image,
        BackgroundImage::Url("x.png".into())
    );
}

/// `compute_with` with the options `compute` uses gives what `compute`
/// gives.
#[test]
fn compute_is_compute_with_its_own_options() {
    let html = "<!doctype html><body link=red><pre id=pre>x <code>y</code></pre>
        <ol start=3><li value=2>a</li></ol><p style='width: 3ex; background: url(a.png)'>b</p>
        <table><tr><td nowrap width=10>c</td></tr></table></body>";
    let css = "p::first-line { color: red } li::marker { color: blue } pre { font-size: 2em }";
    let sheet = feather_css::parse_stylesheet(css);
    let sheets = [SheetRef::new(&sheet)];
    let doc = feather_html::parse_document(html);
    let viewport = Viewport::new(800.0, 600.0);
    let plain = compute(&doc, &sheets, &viewport);
    let options = Options::new().with_monospace_font_size(feather_style::DEFAULT_FONT_SIZE);
    let with = compute_with(&doc, &sheets, &viewport, &options);
    assert_eq!(plain.unique().len(), with.unique().len());
    let mut next = Some(doc.root());
    while let Some(node) = next {
        assert_eq!(plain.get(node), with.get(node));
        assert_eq!(plain.first_line(node), with.first_line(node));
        assert_eq!(plain.marker(node), with.marker(node));
        next = doc.first_child(node).or_else(|| {
            let mut at = Some(node);
            while let Some(current) = at {
                if let Some(sibling) = doc.next_sibling(current) {
                    return Some(sibling);
                }
                at = doc.parent(current);
            }
            None
        });
    }
    assert_eq!(plain.memory(), with.memory());
    // And the defaults are what the documentation says.
    let defaults = Options::default();
    assert!(defaults.font_metrics.is_none());
    assert!(defaults.document_base.is_none());
    assert_eq!(defaults.monospace_font_size, 13.0);
    assert_eq!(
        defaults.monospace_font_size,
        feather_style::DEFAULT_MONOSPACE_FONT_SIZE
    );
    assert!(format!("{defaults:?}").contains("monospace_font_size"));
}

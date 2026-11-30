//! Property parsing and computed values: units, shorthand expansion,
//! fonts, `calc()` and `var()`.

mod common;

use common::*;
use feather_style::{
    AlignContent, AlignItems, BackgroundImage, BorderStyle, Color, ComputedStyle, Cursor, Display,
    FlexBasis, FlexDirection, FlexWrap, FontFamily, FontStyle, FontVariantCaps, Gap, GenericFamily,
    JustifyContent, LengthPercentage as LP, LengthPercentageAuto as LPA, LineHeight,
    ListStylePosition, ListStyleType, MaxSize, OutlineStyle, Overflow, Position, Rgba, Size,
    TextDecorationStyle, TextTransform, VerticalAlign, WhiteSpace, ZIndex,
};

/// The style of `<p id=t>` inside `<div id=parent>` with the given
/// declarations; `parent` are declarations for the div.
fn styled_in(parent: &str, declarations: &str) -> ComputedStyle {
    let page = page(
        "<div id=parent><p id=t title='a title'>x</p></div>",
        &format!("#parent {{ {parent} }} #t {{ {declarations} }}"),
    );
    page.style("#t").clone()
}

fn styled(declarations: &str) -> ComputedStyle {
    styled_in("", declarations)
}

fn px(style: &ComputedStyle) -> f32 {
    match style.size.width {
        Size::Px(px) => px,
        ref other => panic!("width is {other:?}"),
    }
}

/// The computed `width` in pixels for a declared value.
fn width(value: &str) -> f32 {
    px(&styled(&format!("width: {value}")))
}

// ----- units -----

/// CSS Values 4, section 6: the absolute units, and the relative ones
/// against a 16px font and an 800 by 600 viewport.
#[test]
fn length_units() {
    assert_close(width("1px"), 1.0);
    assert_close(width("1in"), 96.0);
    assert_close(width("1cm"), 96.0 / 2.54);
    assert_close(width("10mm"), 96.0 / 2.54);
    assert_close(width("40Q"), 96.0 / 2.54);
    assert_close(width("72pt"), 96.0);
    assert_close(width("6pc"), 96.0);
    assert_close(width("1PX"), 1.0);
    assert_close(width("2em"), 32.0);
    assert_close(width("2rem"), 32.0);
    // Without font metrics, ex and ch are half an em.
    assert_close(width("2ex"), 16.0);
    assert_close(width("2ch"), 16.0);
    assert_close(width("10vw"), 80.0);
    assert_close(width("10vh"), 60.0);
    assert_close(width("10vmin"), 60.0);
    assert_close(width("10vmax"), 80.0);
    assert_close(width("0"), 0.0);
    assert_close(width("1.5e1px"), 15.0);
    assert_eq!(styled("width: 50%").size.width, Size::Percent(50.0));
    // No such unit; a unitless number is not a length.
    assert_eq!(styled("width: 5furlongs").size.width, Size::Auto);
    assert_eq!(styled("width: 5").size.width, Size::Auto);
}

/// `em` refers to the element's own font size, except in `font-size`
/// where it refers to the parent's; `rem` to the root's.
#[test]
fn font_relative_units() {
    let style = styled_in(
        "font-size: 20px",
        "font-size: 2em; width: 2em; height: 1rem",
    );
    assert_close(style.font_size(), 40.0);
    assert_close(px(&style), 80.0);
    assert_eq!(style.size.height, Size::Px(16.0));

    let page = page(
        "<p>x</p>",
        "html { font-size: 10px; width: 2rem; height: 2em } p { width: 3rem; font-size: 2rem }",
    );
    // On the root, rem in font-size would refer to itself: it means the
    // initial size there. In other properties it is the root's own size.
    assert_close(page.style("html").font_size(), 10.0);
    assert_eq!(page.style("html").size.width, Size::Px(20.0));
    assert_eq!(page.style("html").size.height, Size::Px(20.0));
    assert_eq!(page.style("p").size.width, Size::Px(30.0));
    assert_close(page.style("p").font_size(), 20.0);
    assert_close(page.styles.root_font_size(), 10.0);

    let page = common::page("<p>x</p>", "html { font-size: 2rem }");
    assert_close(page.style("html").font_size(), 32.0);
}

// ----- sizes and offsets -----

#[test]
fn sizes() {
    let style = styled(
        "width: 10em; height: 50vh; min-width: min-content; min-height: 5px;
         max-width: none; max-height: 80%; box-sizing: border-box",
    );
    assert_eq!(style.size.width, Size::Px(160.0));
    assert_eq!(style.size.height, Size::Px(300.0));
    assert_eq!(style.size.min_width, Size::MinContent);
    assert_eq!(style.size.min_height, Size::Px(5.0));
    assert_eq!(style.size.max_width, MaxSize::None);
    assert_eq!(style.size.max_height, MaxSize::Percent(80.0));
    assert_eq!(style.size.box_sizing, feather_style::BoxSizing::BorderBox);
    let style = styled("width: fit-content; height: max-content; max-width: 30px");
    assert_eq!(style.size.width, Size::FitContent);
    assert_eq!(style.size.height, Size::MaxContent);
    assert_eq!(style.size.max_width, MaxSize::Px(30.0));
    let style = styled("inline-size: 100px; block-size: 50px; min-inline-size: 1px");
    assert_eq!(style.size.width, Size::Px(100.0));
    assert_eq!(style.size.height, Size::Px(50.0));
    assert_eq!(style.size.min_width, Size::Px(1.0));
    let style = styled("aspect-ratio: 16 / 9");
    assert!(!style.size.aspect_ratio.auto);
    assert_close(style.size.aspect_ratio.ratio.unwrap(), 16.0 / 9.0);
    let style = styled("aspect-ratio: auto 2");
    assert!(style.size.aspect_ratio.auto);
    assert_eq!(style.size.aspect_ratio.ratio, Some(2.0));
}

#[test]
fn position_and_offsets() {
    let style =
        styled("position: absolute; top: 10px; right: 5%; bottom: auto; left: -1em; z-index: 7");
    assert_eq!(style.layout.position, Position::Absolute);
    assert_eq!(style.layout.top, LPA::Px(10.0));
    assert_eq!(style.layout.right, LPA::Percent(5.0));
    assert_eq!(style.layout.bottom, LPA::Auto);
    assert_eq!(style.layout.left, LPA::Px(-16.0));
    assert_eq!(style.layout.z_index, ZIndex::Index(7));
    assert!(style.is_positioned() && style.is_out_of_flow_positioned());
    let style = styled("position: sticky; inset: 1px 2px 3px 4px; z-index: auto");
    assert_eq!(style.layout.position, Position::Sticky);
    assert_eq!(style.layout.top, LPA::Px(1.0));
    assert_eq!(style.layout.right, LPA::Px(2.0));
    assert_eq!(style.layout.bottom, LPA::Px(3.0));
    assert_eq!(style.layout.left, LPA::Px(4.0));
    assert_eq!(style.layout.z_index, ZIndex::Auto);
    let style = styled("inset: 0");
    assert_eq!(style.layout.left, LPA::Px(0.0));
    assert_eq!(style.layout.bottom, LPA::Px(0.0));
}

// ----- margin, padding, border -----

/// CSS 2.1 section 8.3: "If there is only one component value, it applies
/// to all sides. If there are two values, the top and bottom margins are
/// set to the first value and the right and left margins are set to the
/// second. If there are three values, the top is set to the first value,
/// the left and right are set to the second, and the bottom is set to the
/// third. If there are four values, they apply to the top, right, bottom,
/// and left, respectively."
#[test]
fn margin_and_padding_shorthands() {
    let m = styled("margin: 2em").margin;
    assert_eq!(
        (&m.top, &m.right, &m.bottom, &m.left),
        (
            &LPA::Px(32.0),
            &LPA::Px(32.0),
            &LPA::Px(32.0),
            &LPA::Px(32.0)
        )
    );
    let m = styled("margin: 1em 2em").margin;
    assert_eq!(
        (&m.top, &m.right, &m.bottom, &m.left),
        (
            &LPA::Px(16.0),
            &LPA::Px(32.0),
            &LPA::Px(16.0),
            &LPA::Px(32.0)
        )
    );
    let m = styled("margin: 1em 2em 3em").margin;
    assert_eq!(
        (&m.top, &m.right, &m.bottom, &m.left),
        (
            &LPA::Px(16.0),
            &LPA::Px(32.0),
            &LPA::Px(48.0),
            &LPA::Px(32.0)
        )
    );
    let m = styled("margin: 1px 2px 3px 4px").margin;
    assert_eq!(
        (&m.top, &m.right, &m.bottom, &m.left),
        (&LPA::Px(1.0), &LPA::Px(2.0), &LPA::Px(3.0), &LPA::Px(4.0))
    );
    let m = styled("margin: -5px auto 10%").margin;
    assert_eq!(
        (&m.top, &m.right, &m.bottom, &m.left),
        (&LPA::Px(-5.0), &LPA::Auto, &LPA::Percent(10.0), &LPA::Auto)
    );
    // A longhand after the shorthand changes one side.
    let m = styled("margin: 1px; margin-left: 9px").margin;
    assert_eq!((&m.top, &m.left), (&LPA::Px(1.0), &LPA::Px(9.0)));

    let p = styled_in("", "font-size: 20px; padding: 1em 2em").padding;
    assert_eq!(
        (&p.top, &p.right, &p.bottom, &p.left),
        (&LP::Px(20.0), &LP::Px(40.0), &LP::Px(20.0), &LP::Px(40.0))
    );
    let p = styled("padding: 1px 2% 3px 4px").padding;
    assert_eq!(
        (&p.top, &p.right, &p.bottom, &p.left),
        (&LP::Px(1.0), &LP::Percent(2.0), &LP::Px(3.0), &LP::Px(4.0))
    );
}

/// CSS 2.1 section 8.5: the border shorthands and what they reset.
#[test]
fn border_shorthands() {
    let style = styled("color: green; border: 1px solid red");
    for side in [
        style.border.top,
        style.border.right,
        style.border.bottom,
        style.border.left,
    ] {
        assert_eq!(side.width, 1.0);
        assert_eq!(side.style, BorderStyle::Solid);
        assert_eq!(side.color, Color::Rgba(RED));
    }
    // Omitted parts take their initial values: medium, none, currentcolor.
    let style = styled("color: green; border: 1px solid red; border: dashed");
    assert_eq!(style.border.top.width, 3.0);
    assert_eq!(style.border.top.style, BorderStyle::Dashed);
    assert_eq!(style.border.top.color, Color::CurrentColor);
    assert_eq!(style.border_colors().top, GREEN);
    let style = styled("border: thick double");
    assert_eq!(style.border.left.width, 5.0);
    assert_eq!(style.border.left.style, BorderStyle::Double);
    let style = styled("border: thin solid");
    assert_eq!(style.border.left.width, 1.0);

    // "border-top: 2px dotted blue" sets one side.
    let style = styled("border-top: 2px dotted blue; border-left: 4px");
    assert_eq!(style.border.top.width, 2.0);
    assert_eq!(style.border.top.style, BorderStyle::Dotted);
    assert_eq!(style.border.top.color, Color::Rgba(BLUE));
    assert_eq!(style.border.bottom.width, 0.0);
    // A width without a style computes to 0.
    assert_eq!(style.border.left.width, 0.0);
    assert_eq!(style.border_widths().left, 0.0);

    let style =
        styled("border-style: solid; border-width: 1px 2px 3px 4px; border-color: red green blue");
    assert_eq!(style.border.top.width, 1.0);
    assert_eq!(style.border.right.width, 2.0);
    assert_eq!(style.border.bottom.width, 3.0);
    assert_eq!(style.border.left.width, 4.0);
    assert_eq!(style.border.top.color, Color::Rgba(RED));
    assert_eq!(style.border.right.color, Color::Rgba(GREEN));
    assert_eq!(style.border.bottom.color, Color::Rgba(BLUE));
    assert_eq!(style.border.left.color, Color::Rgba(GREEN));

    let style = styled("border-style: solid dashed; border-width: thin");
    assert_eq!(style.border.top.style, BorderStyle::Solid);
    assert_eq!(style.border.right.style, BorderStyle::Dashed);
    assert_eq!(style.border.bottom.style, BorderStyle::Solid);
    assert_eq!(style.border.left.style, BorderStyle::Dashed);

    // A style alone gives the medium width; `none` takes it away again.
    assert_eq!(
        styled("border-bottom-style: solid").border.bottom.width,
        3.0
    );
    assert_eq!(
        styled("border: 5px solid; border-style: none")
            .border
            .top
            .width,
        0.0
    );
    assert_eq!(
        styled("border: 5px solid; border: none").border.top.width,
        0.0
    );
    assert_eq!(
        styled("border: 5px solid; border-style: hidden")
            .border
            .top
            .width,
        0.0
    );
    assert_eq!(
        styled("border: 5px solid; border-width: initial")
            .border
            .top
            .width,
        3.0
    );
}

#[test]
fn border_radius() {
    let style = styled("border-radius: 10px");
    assert_eq!(style.border.top_left_radius.horizontal, LP::Px(10.0));
    assert_eq!(style.border.bottom_right_radius.vertical, LP::Px(10.0));
    assert!(style.border.has_radius());
    assert!(!styled("").border.has_radius());
    // "border-radius: 1em 2em / 3em 4em": horizontal radii, then vertical.
    let b = styled("border-radius: 1px 2px 3px 4px / 5px 6px").border;
    assert_eq!(
        (&b.top_left_radius.horizontal, &b.top_left_radius.vertical),
        (&LP::Px(1.0), &LP::Px(5.0))
    );
    assert_eq!(
        (&b.top_right_radius.horizontal, &b.top_right_radius.vertical),
        (&LP::Px(2.0), &LP::Px(6.0))
    );
    assert_eq!(
        (
            &b.bottom_right_radius.horizontal,
            &b.bottom_right_radius.vertical
        ),
        (&LP::Px(3.0), &LP::Px(5.0))
    );
    assert_eq!(
        (
            &b.bottom_left_radius.horizontal,
            &b.bottom_left_radius.vertical
        ),
        (&LP::Px(4.0), &LP::Px(6.0))
    );
    let b = styled("border-radius: 50%; border-top-left-radius: 5px 10px").border;
    assert_eq!(b.top_left_radius.horizontal, LP::Px(5.0));
    assert_eq!(b.top_left_radius.vertical, LP::Px(10.0));
    assert_eq!(b.top_right_radius.horizontal, LP::Percent(50.0));
}

#[test]
fn outline() {
    let style = styled("outline: 2px dashed red; outline-offset: 3px");
    assert_eq!(style.paint.outline_width, 2.0);
    assert_eq!(style.paint.outline_style, OutlineStyle::Dashed);
    assert_eq!(style.outline_color(), RED);
    assert_eq!(style.paint.outline_offset, 3.0);
    assert_eq!(styled("outline: solid").paint.outline_width, 3.0);
    assert_eq!(
        styled("outline: 2px solid; outline: none")
            .paint
            .outline_width,
        0.0
    );
    assert_eq!(styled("outline-width: 5px").paint.outline_width, 0.0);
}

// ----- colours -----

#[test]
fn colors() {
    let color = |value: &str| styled(&format!("color: {value}")).color();
    assert_eq!(color("#abc"), Rgba::rgb(0xaa, 0xbb, 0xcc));
    assert_eq!(color("#aabbcc80"), Rgba::new(0xaa, 0xbb, 0xcc, 0x80));
    assert_eq!(color("rgb(255, 0, 0)"), RED);
    assert_eq!(color("rgb(0 128 0)"), GREEN);
    assert_eq!(color("rgba(0, 0, 255, 0.5)"), Rgba::new(0, 0, 255, 128));
    assert_eq!(color("rgb(100% 0% 0% / 50%)"), Rgba::new(255, 0, 0, 128));
    assert_eq!(color("hsl(120, 100%, 25%)"), Rgba::rgb(0, 128, 0));
    assert_eq!(color("hsl(240deg 100% 50%)"), BLUE);
    assert_eq!(color("hwb(0 0% 0%)"), RED);
    assert_eq!(color("rebeccapurple"), Rgba::rgb(102, 51, 153));
    assert_eq!(color("ReD"), RED);
    assert_eq!(color("transparent"), Rgba::TRANSPARENT);
    // Invalid colours leave the inherited black.
    assert_eq!(color("#abcde"), BLACK);
    assert_eq!(color("rgb(1, 2)"), BLACK);
    assert_eq!(color("reddish"), BLACK);

    // `currentcolor` is kept and follows `color`; on `color` itself it
    // is `inherit`.
    let style = styled_in(
        "color: blue",
        "color: currentcolor; background-color: currentColor; border: 1px solid",
    );
    assert_eq!(style.color(), BLUE);
    assert_eq!(style.paint.background_color, Color::CurrentColor);
    assert_eq!(style.background_color(), BLUE);
    assert_eq!(style.border_colors().left, BLUE);
}

/// CSS Backgrounds 3: the `background` shorthand resets what it does not
/// set; this engine keeps the colour and the first image.
#[test]
fn background_shorthand() {
    let style = styled("background: red");
    assert_eq!(style.background_color(), RED);
    assert_eq!(style.paint.background_image, BackgroundImage::None);
    let style = styled("background: url(bg.png) no-repeat center / cover #fff");
    assert_eq!(style.background_color(), WHITE);
    assert_eq!(
        style.paint.background_image,
        BackgroundImage::Url("bg.png".into())
    );
    let style = styled("background: red; background: url('x.png')");
    assert_eq!(style.background_color(), Rgba::TRANSPARENT);
    assert_eq!(
        style.paint.background_image,
        BackgroundImage::Url("x.png".into())
    );
    let style = styled("background: linear-gradient(to right, red, blue), url(second.png) green");
    assert!(matches!(
        style.paint.background_image,
        BackgroundImage::Gradient(_)
    ));
    assert_eq!(style.background_color(), GREEN);
    let style = styled("background: conic-gradient(red, blue)");
    assert_eq!(style.paint.background_image, BackgroundImage::Other);
    let style = styled("background: red; background: none");
    assert_eq!(style.background_color(), Rgba::TRANSPARENT);
    let style = styled("background-color: rgb(0 128 0 / 50%); background-image: url(a.gif)");
    assert_eq!(style.background_color(), Rgba::new(0, 128, 0, 128));
    assert_eq!(
        style.paint.background_image,
        BackgroundImage::Url("a.gif".into())
    );
    // Not a background.
    let style = styled("background: red; background: red blue");
    assert_eq!(style.background_color(), RED);
}

// ----- fonts -----

/// CSS Fonts 4, section 3.5.1: the absolute size keywords as multiples of
/// `medium`, and the relative ones.
#[test]
fn font_size_keywords() {
    let size = |value: &str| styled(&format!("font-size: {value}")).font_size();
    assert_close(size("xx-small"), 16.0 * 3.0 / 5.0);
    assert_close(size("x-small"), 12.0);
    assert_close(size("small"), 16.0 * 8.0 / 9.0);
    assert_close(size("medium"), 16.0);
    assert_close(size("large"), 19.2);
    assert_close(size("x-large"), 24.0);
    assert_close(size("xx-large"), 32.0);
    assert_close(size("xxx-large"), 48.0);
    assert_close(size("larger"), 19.2);
    assert_close(size("smaller"), 16.0 / 1.2);
    assert_close(size("150%"), 24.0);
    assert_close(size("0"), 0.0);
    // Negative sizes are invalid.
    assert_close(size("-1px"), 16.0);
    let style = styled_in("font-size: 30px", "font-size: larger");
    assert_close(style.font_size(), 36.0);
}

/// CSS Fonts 4, section 2.2: `bolder` and `lighter` step from the
/// inherited weight.
#[test]
fn font_weight() {
    let weight = |parent: &str, value: &str| {
        styled_in(
            &format!("font-weight: {parent}"),
            &format!("font-weight: {value}"),
        )
        .font
        .weight
    };
    assert_eq!(weight("normal", "normal"), 400);
    assert_eq!(weight("normal", "bold"), 700);
    assert_eq!(weight("normal", "550"), 550);
    assert_eq!(weight("normal", "bolder"), 700);
    assert_eq!(weight("bold", "bolder"), 900);
    assert_eq!(weight("900", "bolder"), 900);
    assert_eq!(weight("100", "bolder"), 400);
    assert_eq!(weight("bold", "lighter"), 400);
    assert_eq!(weight("normal", "lighter"), 100);
    assert_eq!(weight("900", "lighter"), 700);
    // Inherited: the computed number, not the keyword.
    let page = page("<b id=a><b id=b><span id=c>x</span></b></b>", "");
    assert_eq!(page.style("#a").font.weight, 700);
    assert_eq!(page.style("#b").font.weight, 900);
    assert_eq!(page.style("#c").font.weight, 900);
}

/// CSS 2.1 section 10.8.1: a number is inherited as a number, a
/// percentage or length as the computed length.
#[test]
fn line_height() {
    let page = page(
        "<div id=n><p>x</p></div><div id=p><p>x</p></div><div id=e><p>x</p></div><div id=d><p>x</p></div>",
        "div { font-size: 10px } p { font-size: 30px }
         #n { line-height: 1.5 } #p { line-height: 150% } #e { line-height: 2em }",
    );
    assert_eq!(page.style("#n").font.line_height, LineHeight::Number(1.5));
    assert_eq!(page.style("#n").line_height_px(), Some(15.0));
    assert_eq!(page.style("#n p").font.line_height, LineHeight::Number(1.5));
    assert_eq!(page.style("#n p").line_height_px(), Some(45.0));
    assert_eq!(page.style("#p").font.line_height, LineHeight::Px(15.0));
    assert_eq!(page.style("#p p").line_height_px(), Some(15.0));
    assert_eq!(page.style("#e").font.line_height, LineHeight::Px(20.0));
    assert_eq!(page.style("#e p").line_height_px(), Some(20.0));
    assert_eq!(page.style("#d p").font.line_height, LineHeight::Normal);
    assert_eq!(page.style("#d p").line_height_px(), None);
    assert_eq!(
        styled("line-height: 20px").font.line_height,
        LineHeight::Px(20.0)
    );
    assert_eq!(
        styled("line-height: -1").font.line_height,
        LineHeight::Normal
    );
}

#[test]
fn font_family() {
    let family = |value: &str| {
        styled(&format!("font-family: {value}"))
            .font
            .family
            .to_vec()
    };
    assert_eq!(
        family("\"Helvetica Neue\", Arial, sans-serif"),
        vec![
            FontFamily::Named("Helvetica Neue".into()),
            FontFamily::Named("Arial".into()),
            FontFamily::Generic(GenericFamily::SansSerif),
        ]
    );
    // Unquoted names are joined with single spaces.
    assert_eq!(
        family("Times   New Roman , serif"),
        vec![
            FontFamily::Named("Times New Roman".into()),
            FontFamily::Generic(GenericFamily::Serif),
        ]
    );
    assert_eq!(
        family("MONOSPACE"),
        vec![FontFamily::Generic(GenericFamily::Monospace)]
    );
    // A quoted generic name is a family called that.
    assert_eq!(family("'serif'"), vec![FontFamily::Named("serif".into())]);
    // Invalid lists leave the initial family.
    let initial = vec![FontFamily::Generic(GenericFamily::Serif)];
    assert_eq!(family("Arial,"), initial);
    assert_eq!(family("12px"), initial);
    assert_eq!(family("inherit, serif"), initial);
}

/// CSS 2.1 section 15.8, the examples of the `font` shorthand.
#[test]
fn font_shorthand_examples() {
    // "p { font: 12px/14px sans-serif }"
    let style = styled("font: 12px/14px sans-serif");
    assert_close(style.font_size(), 12.0);
    assert_eq!(style.font.line_height, LineHeight::Px(14.0));
    assert_eq!(
        &*style.font.family,
        &[FontFamily::Generic(GenericFamily::SansSerif)]
    );

    // "p { font: 80% sans-serif }": "the font size percentage value
    // ('80%') refers to the font size of the parent element."
    let style = styled_in("font-size: 20px", "font: 80% sans-serif");
    assert_close(style.font_size(), 16.0);
    assert_eq!(style.font.line_height, LineHeight::Normal);

    // "p { font: x-large/110% "New Century Schoolbook", serif }": "the
    // line height percentage ('110%') refers to the font size of the
    // element itself."
    let style = styled("font: x-large/110% \"New Century Schoolbook\", serif");
    assert_close(style.font_size(), 24.0);
    assert_close(style.line_height_px().unwrap(), 26.4);
    assert_eq!(
        &*style.font.family,
        &[
            FontFamily::Named("New Century Schoolbook".into()),
            FontFamily::Generic(GenericFamily::Serif)
        ]
    );

    // "p { font: bold italic large Palatino, serif }"
    let style = styled("font: bold italic large Palatino, serif");
    assert_eq!(style.font.weight, 700);
    assert_eq!(style.font.style, FontStyle::Italic);
    assert_close(style.font_size(), 19.2);
    assert_eq!(style.font.family[0], FontFamily::Named("Palatino".into()));

    // "p { font: normal small-caps 120%/120% fantasy }": "the 'normal'
    // keyword applies to the two remaining properties: 'font-style' and
    // 'font-weight'."
    let style = styled_in(
        "font-weight: bold; font-style: italic",
        "font: normal small-caps 120%/120% fantasy",
    );
    assert_eq!(style.font.style, FontStyle::Normal);
    assert_eq!(style.font.weight, 400);
    assert_eq!(style.font.variant_caps, FontVariantCaps::SmallCaps);
    assert_close(style.font_size(), 19.2);
    assert_close(style.line_height_px().unwrap(), 23.04);
    assert_eq!(
        &*style.font.family,
        &[FontFamily::Generic(GenericFamily::Fantasy)]
    );

    // "all font-related properties are first reset to their initial
    // values".
    let style = styled("font-weight: bold; font-style: italic; line-height: 3; font: 20px serif");
    assert_eq!(style.font.weight, 400);
    assert_eq!(style.font.style, FontStyle::Normal);
    assert_eq!(style.font.line_height, LineHeight::Normal);

    // Size and family are required.
    let style = styled("font: italic 12px");
    assert_eq!(style.font.style, FontStyle::Normal);
    assert_close(style.font_size(), 16.0);
    let style = styled("font: bold serif");
    assert_eq!(style.font.weight, 400);
    // A system font is a whole font.
    let style = styled("font: caption");
    assert_eq!(
        &*style.font.family,
        &[FontFamily::Generic(GenericFamily::SystemUi)]
    );
}

// ----- text -----

#[test]
fn text_properties() {
    let style = styled(
        "letter-spacing: 0.1em; word-spacing: 2px; text-indent: 5%; text-transform: uppercase;
         white-space: pre-wrap; vertical-align: -2px; cursor: pointer; tab-size: 4;
         text-align: right; visibility: hidden; word-break: break-all; overflow-wrap: anywhere",
    );
    assert_close(style.text.letter_spacing, 1.6);
    assert_eq!(style.text.word_spacing, 2.0);
    assert_eq!(style.text.text_indent, LP::Percent(5.0));
    assert_eq!(style.text.text_transform, TextTransform::Uppercase);
    assert_eq!(style.text.white_space, WhiteSpace::PreWrap);
    assert_eq!(
        style.layout.vertical_align,
        VerticalAlign::Offset(LP::Px(-2.0))
    );
    assert_eq!(style.text.cursor, Cursor::Pointer);
    assert_eq!(style.text.tab_size, 4.0);
    assert_eq!(style.text.text_align, feather_style::TextAlign::Right);
    assert_eq!(style.text.visibility, feather_style::Visibility::Hidden);
    assert_eq!(style.text.word_break, feather_style::WordBreak::BreakAll);
    assert_eq!(
        style.text.overflow_wrap,
        feather_style::OverflowWrap::Anywhere
    );
    let style = styled("letter-spacing: normal; vertical-align: 50%; word-wrap: break-word");
    assert_eq!(style.text.letter_spacing, 0.0);
    assert_eq!(
        style.layout.vertical_align,
        VerticalAlign::Offset(LP::Percent(50.0))
    );
    assert_eq!(
        style.text.overflow_wrap,
        feather_style::OverflowWrap::BreakWord
    );
    assert_eq!(
        styled("vertical-align: super").layout.vertical_align,
        VerticalAlign::Super
    );
    assert_eq!(
        styled("vertical-align: text-bottom").layout.vertical_align,
        VerticalAlign::TextBottom
    );
    assert_eq!(
        styled("cursor: url(a.cur) 1 2, url(b.png), move")
            .text
            .cursor,
        Cursor::Move
    );
    assert_eq!(styled("opacity: 50%").paint.opacity, 0.5);
    assert_eq!(styled("opacity: 2").paint.opacity, 1.0);
    assert_eq!(styled("opacity: -1").paint.opacity, 0.0);
}

/// CSS Text Decoration 3: the shorthand sets line, style and colour and
/// resets the ones it leaves out; the property is not inherited.
#[test]
fn text_decoration() {
    let style = styled("text-decoration: underline dotted red");
    assert!(style.paint.text_decoration_line.underline());
    assert!(!style.paint.text_decoration_line.line_through());
    assert_eq!(
        style.paint.text_decoration_style,
        TextDecorationStyle::Dotted
    );
    assert_eq!(style.text_decoration_color(), RED);
    let style =
        styled("color: green; text-decoration: wavy red; text-decoration: underline line-through");
    assert!(style.paint.text_decoration_line.underline());
    assert!(style.paint.text_decoration_line.line_through());
    assert!(!style.paint.text_decoration_line.overline());
    assert_eq!(
        style.paint.text_decoration_style,
        TextDecorationStyle::Solid
    );
    assert_eq!(style.text_decoration_color(), GREEN);
    assert!(
        styled("text-decoration: underline; text-decoration: none")
            .paint
            .text_decoration_line
            .is_none()
    );
    // The same line twice is invalid.
    assert!(
        styled("text-decoration: underline underline")
            .paint
            .text_decoration_line
            .is_none()
    );
    let style = styled_in("text-decoration: underline", "");
    assert!(style.paint.text_decoration_line.is_none());
}

#[test]
fn lists() {
    let style = styled("list-style: square inside");
    assert_eq!(style.text.list_style_type, ListStyleType::Square);
    assert_eq!(style.text.list_style_position, ListStylePosition::Inside);
    let style = styled("list-style: inside; list-style: none");
    assert_eq!(style.text.list_style_type, ListStyleType::None);
    assert_eq!(style.text.list_style_position, ListStylePosition::Outside);
    let style = styled("list-style: url(dot.png) lower-roman");
    assert_eq!(style.text.list_style_type, ListStyleType::LowerRoman);
    assert_eq!(
        style.text.list_style_image,
        feather_style::ListStyleImage::Url("dot.png".into())
    );
    assert_eq!(
        styled("list-style-type: upper-latin").text.list_style_type,
        ListStyleType::UpperAlpha
    );
}

// ----- display, overflow, flexbox -----

#[test]
fn display_values() {
    let display = |value: &str| styled(&format!("display: {value}")).display();
    for (text, value) in Display::ALL {
        assert_eq!(display(text), *value, "{text}");
    }
    assert_eq!(display("inline flex"), Display::InlineFlex);
    assert_eq!(display("block flow-root"), Display::FlowRoot);
    assert_eq!(display("-webkit-box"), Display::Flex);
    assert_eq!(display("INLINE-BLOCK"), Display::InlineBlock);
    // CSS 2.1 section 9.7: floats and absolutely positioned boxes are
    // blocks; position wins over float.
    assert_eq!(styled("float: left").display(), Display::Block);
    assert_eq!(
        styled("float: right; display: inline-flex").display(),
        Display::Flex
    );
    assert_eq!(
        styled("float: left; display: table-cell").display(),
        Display::Block
    );
    assert_eq!(
        styled("float: left; display: none").display(),
        Display::None
    );
    let style = styled("position: absolute; float: left; display: inline-table");
    assert_eq!(style.display(), Display::Table);
    assert!(!style.is_floating());
    assert_eq!(styled("position: fixed").display(), Display::Block);
    assert_eq!(
        styled("position: relative; display: inline").display(),
        Display::Inline
    );
    // Children of flex and grid containers are blockified.
    assert_eq!(
        styled_in("display: flex", "display: inline").display(),
        Display::Block
    );
    assert_eq!(
        styled_in("display: inline-grid", "display: inline-block").display(),
        Display::Block
    );
    assert_eq!(
        styled_in("display: block", "display: inline").display(),
        Display::Inline
    );
    // The root element is a block.
    assert_eq!(
        page("x", "html { display: inline }")
            .style("html")
            .display(),
        Display::Block
    );
    assert_eq!(
        page("x", "html { display: contents }")
            .style("html")
            .display(),
        Display::Block
    );
    assert_eq!(
        page("x", "html { display: flex }").style("html").display(),
        Display::Flex
    );
}

#[test]
fn overflow() {
    let style = styled("overflow: hidden");
    assert_eq!(
        (style.layout.overflow_x, style.layout.overflow_y),
        (Overflow::Hidden, Overflow::Hidden)
    );
    let style = styled("overflow: hidden auto");
    assert_eq!(
        (style.layout.overflow_x, style.layout.overflow_y),
        (Overflow::Hidden, Overflow::Auto)
    );
    // CSS Overflow 3: visible next to a scrolling value computes to auto,
    // clip to hidden.
    let style = styled("overflow-x: scroll");
    assert_eq!(
        (style.layout.overflow_x, style.layout.overflow_y),
        (Overflow::Scroll, Overflow::Auto)
    );
    let style = styled("overflow: clip; overflow-y: auto");
    assert_eq!(
        (style.layout.overflow_x, style.layout.overflow_y),
        (Overflow::Hidden, Overflow::Auto)
    );
    let style = styled("overflow: clip visible");
    assert_eq!(
        (style.layout.overflow_x, style.layout.overflow_y),
        (Overflow::Clip, Overflow::Visible)
    );
}

/// CSS Flexbox 1, section 7.1.1: the common values of `flex`.
#[test]
fn flex_shorthands() {
    let flex = |value: &str| {
        let style = styled(&format!("flex: {value}"));
        (style.flex.grow, style.flex.shrink, style.flex.basis.clone())
    };
    // "flex: initial" is "0 1 auto".
    assert_eq!(flex("initial"), (0.0, 1.0, FlexBasis::Size(Size::Auto)));
    // "flex: auto" is "1 1 auto".
    assert_eq!(flex("auto"), (1.0, 1.0, FlexBasis::Size(Size::Auto)));
    // "flex: none" is "0 0 auto".
    assert_eq!(flex("none"), (0.0, 0.0, FlexBasis::Size(Size::Auto)));
    // "flex: <positive-number>" is "<positive-number> 1 0".
    assert_eq!(flex("1"), (1.0, 1.0, FlexBasis::Size(Size::Percent(0.0))));
    assert_eq!(
        flex("2 3 100px"),
        (2.0, 3.0, FlexBasis::Size(Size::Px(100.0)))
    );
    assert_eq!(flex("10em"), (1.0, 1.0, FlexBasis::Size(Size::Px(160.0))));
    assert_eq!(
        flex("0 0 50%"),
        (0.0, 0.0, FlexBasis::Size(Size::Percent(50.0)))
    );
    assert_eq!(flex("1 content"), (1.0, 1.0, FlexBasis::Content));
    assert_eq!(flex("2 2"), (2.0, 2.0, FlexBasis::Size(Size::Percent(0.0))));
    // Invalid: the initial values stay.
    assert_eq!(flex("-1"), (0.0, 1.0, FlexBasis::Size(Size::Auto)));

    let style = styled(
        "display: flex; flex-flow: column wrap; justify-content: space-between;
         align-items: center; align-self: flex-end; align-content: stretch; gap: 10px 20px;
         order: -2; flex-grow: 3; flex-shrink: 0; flex-basis: 25%",
    );
    assert_eq!(style.display(), Display::Flex);
    assert_eq!(style.flex.direction, FlexDirection::Column);
    assert_eq!(style.flex.wrap, FlexWrap::Wrap);
    assert_eq!(style.flex.justify_content, JustifyContent::SpaceBetween);
    assert_eq!(style.flex.align_items, AlignItems::Center);
    assert_eq!(style.flex.align_self, AlignItems::FlexEnd);
    assert_eq!(style.flex.align_content, AlignContent::Stretch);
    assert_eq!(style.flex.row_gap, Gap::Length(LP::Px(10.0)));
    assert_eq!(style.flex.column_gap, Gap::Length(LP::Px(20.0)));
    assert_eq!(style.flex.order, -2);
    assert_eq!(style.flex.grow, 3.0);
    assert_eq!(style.flex.shrink, 0.0);
    assert_eq!(style.flex.basis, FlexBasis::Size(Size::Percent(25.0)));

    let style = styled(
        "gap: 5px; place-items: center; place-content: space-between center; place-self: end start",
    );
    assert_eq!(style.flex.row_gap, Gap::Length(LP::Px(5.0)));
    assert_eq!(style.flex.column_gap, Gap::Length(LP::Px(5.0)));
    assert_eq!(style.flex.align_items, AlignItems::Center);
    assert_eq!(style.flex.justify_items, JustifyContent::Center);
    assert_eq!(style.flex.align_content, AlignContent::SpaceBetween);
    assert_eq!(style.flex.justify_content, JustifyContent::Center);
    assert_eq!(style.flex.align_self, AlignItems::End);
    assert_eq!(style.flex.justify_self, JustifyContent::Start);
    assert_eq!(styled("").flex.row_gap, Gap::Normal);
    assert_eq!(
        styled("flex-direction: row-reverse; flex-wrap: wrap-reverse")
            .flex
            .direction,
        FlexDirection::RowReverse
    );
}

// ----- logical properties -----

/// CSS Logical Properties 1: inline-start is the left in left-to-right
/// text and the right in right-to-left text; the block axis is vertical.
#[test]
fn logical_properties() {
    let css = "margin-inline: 1px 2px; padding-inline-start: 3px; padding-block: 4px 5px;
               inset-inline-end: 6px; border-inline-start: 7px solid red; margin-block-start: 8px";
    let ltr = styled(css);
    assert_eq!(ltr.margin.left, LPA::Px(1.0));
    assert_eq!(ltr.margin.right, LPA::Px(2.0));
    assert_eq!(ltr.padding.left, LP::Px(3.0));
    assert_eq!(ltr.padding.right, LP::Px(0.0));
    assert_eq!(ltr.padding.top, LP::Px(4.0));
    assert_eq!(ltr.padding.bottom, LP::Px(5.0));
    assert_eq!(ltr.layout.right, LPA::Px(6.0));
    assert_eq!(ltr.border.left.width, 7.0);
    assert_eq!(ltr.border.right.width, 0.0);
    assert_eq!(ltr.margin.top, LPA::Px(8.0));

    let rtl = styled(&format!("direction: rtl; {css}"));
    assert_eq!(rtl.margin.left, LPA::Px(2.0));
    assert_eq!(rtl.margin.right, LPA::Px(1.0));
    assert_eq!(rtl.padding.right, LP::Px(3.0));
    assert_eq!(rtl.padding.left, LP::Px(0.0));
    assert_eq!(rtl.layout.left, LPA::Px(6.0));
    assert_eq!(rtl.border.right.width, 7.0);
    assert_eq!(rtl.border.left.width, 0.0);
    assert_eq!(rtl.margin.top, LPA::Px(8.0));
    // The direction can be inherited.
    let inherited = styled_in("direction: rtl", "margin-inline-start: 9px");
    assert_eq!(inherited.margin.right, LPA::Px(9.0));

    // A logical and a physical declaration for the same side: the later
    // one wins, as for any two declarations of one property.
    assert_eq!(
        styled("margin-inline-start: 1px; margin-left: 2px")
            .margin
            .left,
        LPA::Px(2.0)
    );
    assert_eq!(
        styled("margin-left: 2px; margin-inline-start: 1px")
            .margin
            .left,
        LPA::Px(1.0)
    );
    assert_eq!(
        styled("margin-left: 2px !important; margin-inline-start: 1px")
            .margin
            .left,
        LPA::Px(2.0)
    );
    assert_eq!(
        styled("margin: 5px; margin-inline: 1px").margin.left,
        LPA::Px(1.0)
    );
    assert_eq!(
        styled("margin-inline: 1px; margin: 5px").margin.right,
        LPA::Px(5.0)
    );
}

// ----- calc() -----

/// CSS Values 4, section 10: math functions over lengths are computed;
/// with a percentage they stay symbolic until the basis is known.
#[test]
fn calc_over_lengths() {
    assert_close(width("calc(1em + 2px)"), 18.0);
    assert_close(width("calc(2 * 3px)"), 6.0);
    assert_close(width("calc(3px * 2)"), 6.0);
    assert_close(width("calc(10px / 4)"), 2.5);
    assert_close(width("calc((1px + 2px) * 3)"), 9.0);
    assert_close(width("calc(calc(1px + 2px) + 3px)"), 6.0);
    assert_close(width("calc(1in - 6pc)"), 0.0);
    assert_close(width("calc(10vw + 1rem)"), 96.0);
    assert_close(width("min(10px, 20px)"), 10.0);
    assert_close(width("max(10px, 20px, 5px)"), 20.0);
    assert_close(width("clamp(10px, 5px, 20px)"), 10.0);
    assert_close(width("clamp(10px, 50px, 20px)"), 20.0);
    assert_close(width("clamp(10px, 15px, 20px)"), 15.0);
    assert_close(width("calc(min(1em, 100px) * 2)"), 32.0);
    assert_close(width("CALC(1PX + 1px)"), 2.0);
    // A negative result is clamped where negative values are not allowed.
    assert_close(width("calc(5px - 10px)"), 0.0);
    assert_eq!(styled("padding-left: calc(-5px)").padding.left, LP::Px(0.0));
    assert_eq!(
        styled("margin-left: calc(-1 * 10px)").margin.left,
        LPA::Px(-10.0)
    );
    // Division by zero gives an infinity, which is clamped to the largest
    // length.
    let huge = width("calc(1px / 0)");
    assert!(huge.is_finite() && huge > 1.0e7);
}

#[test]
fn calc_with_percentages() {
    let style = styled("width: calc(100% - 20px)");
    assert!(matches!(style.size.width, Size::Calc(_)));
    assert_close(style.size.width.resolve(200.0).unwrap(), 180.0);
    // "section { width: calc(100%/3 - 2*1em - 2*1px); }"
    let style = styled("width: calc(100%/3 - 2*1em - 2*1px)");
    assert_close(style.size.width.resolve(900.0).unwrap(), 300.0 - 32.0 - 2.0);
    let style = styled("width: min(100px, 50%)");
    assert_close(style.size.width.resolve(100.0).unwrap(), 50.0);
    assert_close(style.size.width.resolve(400.0).unwrap(), 100.0);
    let style = styled("width: clamp(10px, 50%, 30px)");
    assert_close(style.size.width.resolve(10.0).unwrap(), 10.0);
    assert_close(style.size.width.resolve(40.0).unwrap(), 20.0);
    assert_close(style.size.width.resolve(400.0).unwrap(), 30.0);
    // Only percentages: still a percentage.
    assert_eq!(
        styled("width: calc(50% + 25%)").size.width,
        Size::Percent(75.0)
    );
    assert_eq!(
        styled("width: calc(100% / 4)").size.width,
        Size::Percent(25.0)
    );
    // "p { margin: calc(1rem - 2px) calc(1rem - 1px) }"
    let style = styled("margin: calc(1rem - 2px) calc(1rem - 1px)");
    assert_eq!(style.margin.top, LPA::Px(14.0));
    assert_eq!(style.margin.left, LPA::Px(15.0));
    let style = styled("margin-left: calc(10% + 5px); top: calc(50% - 1em)");
    assert_close(style.margin.left.resolve(200.0).unwrap(), 25.0);
    assert_close(style.layout.top.resolve(100.0).unwrap(), 34.0);
    // A percentage where none is allowed.
    assert_eq!(
        styled("border: solid; border-width: calc(1px + 1%)")
            .border
            .top
            .width,
        3.0
    );
}

#[test]
fn calc_in_other_properties() {
    // font-size: 1rem + 1vw at 800px is 16 + 8.
    assert_close(styled("font-size: calc(1rem + 1vw)").font_size(), 24.0);
    // "font-size: clamp(1.2rem, 4vw, 2rem)": 4vw is 32px, the maximum.
    assert_close(
        styled("font-size: clamp(1.2rem, 4vw, 2rem)").font_size(),
        32.0,
    );
    // A percentage in font-size refers to the parent's size.
    assert_close(
        styled_in("font-size: 20px", "font-size: calc(50% + 2px)").font_size(),
        12.0,
    );
    assert_eq!(
        styled("line-height: calc(1 + 0.5)").font.line_height,
        LineHeight::Number(1.5)
    );
    assert_eq!(
        styled("line-height: calc(1em + 4px)").font.line_height,
        LineHeight::Px(20.0)
    );
    assert_eq!(styled("opacity: calc(0.25 * 2)").paint.opacity, 0.5);
    assert_eq!(
        styled("z-index: calc(1 + 2)").layout.z_index,
        ZIndex::Index(3)
    );
    assert_eq!(styled("flex-grow: calc(1 + 1)").flex.grow, 2.0);
    assert_eq!(styled("order: calc(2 * 3)").flex.order, 6);
    assert_eq!(styled("font-weight: calc(300 + 300)").font.weight, 600);
}

/// CSS Values 4, section 10.2: "white space is required on both sides of
/// the + and - operators", and the types must work out.
#[test]
fn calc_invalid() {
    for value in [
        "calc(1px+2px)",
        "calc(1px + 2)",
        "calc(1px * 2px)",
        "calc(2 / 1px)",
        "calc()",
        "calc(1px +)",
        "calc(1px 2px)",
        "calc(1 + 2)",
        "min()",
        "clamp(1px, 2px)",
        "calc(1px + 2s)",
        "calc(1px + red)",
        "frobnicate(1px)",
    ] {
        let style = styled(&format!("width: 7px; width: {value}"));
        assert_eq!(style.size.width, Size::Px(7.0), "{value}");
    }
}

// ----- var() -----

/// CSS Custom Properties 1, example 1 and section 2.
#[test]
fn var_basics() {
    let page = page(
        "<div id=foo><h1>x</h1><p id=p>x</p></div><h1 id=out>x</h1>",
        ":root { --main-color: #06c; --accent-color: #006; --Main-Color: red }
         #foo h1 { color: var(--main-color); }
         #p { --main-color: green; color: var(--main-color); background: var(--accent-color) }",
    );
    assert_eq!(page.color("#foo h1"), Rgba::rgb(0, 0x66, 0xcc));
    assert_eq!(page.color("#p"), GREEN);
    assert_eq!(page.style("#p").background_color(), Rgba::rgb(0, 0, 0x66));
    // Inherited everywhere; names are case-sensitive.
    let out = page.node("#out");
    assert_eq!(
        page.styles.custom_property(out, "--main-color").as_deref(),
        Some("#06c")
    );
    assert_eq!(
        page.styles.custom_property(out, "--Main-Color").as_deref(),
        Some("red")
    );
    assert_eq!(page.styles.custom_property(out, "--MAIN-COLOR"), None);
    assert_eq!(
        page.styles
            .custom_property(page.node("#p"), "--main-color")
            .as_deref(),
        Some("green")
    );
    let all = page.styles.custom_properties(out);
    let names: Vec<&str> = all.iter().map(|entry| entry.0.as_str()).collect();
    assert_eq!(names, ["--Main-Color", "--accent-color", "--main-color"]);
}

/// Section 3: fallbacks. ".component .header { color: var(--header-color,
/// blue); } .component .text { color: var(--text-color, black); }
/// .component { --text-color: #080; }"
#[test]
fn var_fallbacks() {
    let page = page(
        "<div class=component><p class=header>x</p><p class=text>x</p></div>",
        ".component .header { color: var(--header-color, blue); }
         .component .text { color: var(--text-color, black); }
         .component { --text-color: #080; }",
    );
    assert_eq!(page.color(".header"), BLUE);
    assert_eq!(page.color(".text"), Rgba::rgb(0, 0x88, 0));

    assert_close(width("var(--undefined, 5px)"), 5.0);
    assert_close(width("var(--a, var(--b, var(--c, 6px)))"), 6.0);
    // The fallback is everything after the first comma.
    let style = styled("font-family: var(--f, Arial, sans-serif)");
    assert_eq!(style.font.family.len(), 2);
    // An empty fallback is valid and substitutes nothing.
    assert_eq!(styled("margin: 1px var(--a,)").margin.left, LPA::Px(1.0));
    // So is an empty value.
    assert_eq!(
        styled("--empty: ; margin: 2px var(--empty)").margin.left,
        LPA::Px(2.0)
    );
    // `initial` makes the property invalid, so the fallback is used.
    let style = styled_in("--w: 9px", "--w: initial; width: var(--w, 3px)");
    assert_eq!(style.size.width, Size::Px(3.0));
    // Malformed references make the declaration invalid at parse time.
    for value in [
        "var()",
        "var(w)",
        "var(--)",
        "var(--w 1px)",
        "var(--w, var(x))",
    ] {
        let style = styled(&format!("--w: 1px; width: 7px; width: {value}"));
        assert_eq!(style.size.width, Size::Px(7.0), "{value}");
    }
}

/// Section 3.1, "invalid at computed-value time": ":root {
/// --not-a-color: 20px; } p { background-color: red; } p {
/// background-color: var(--not-a-color); }" - "the <p> elements will have
/// transparent backgrounds (the initial value for background-color),
/// rather than red backgrounds."
#[test]
fn var_invalid_at_computed_value_time() {
    let page = page(
        "<div><p>x</p></div>",
        ":root { --not-a-color: 20px; }
         div { color: green }
         p { background-color: red; color: red }
         p { background-color: var(--not-a-color); color: var(--not-a-color) }",
    );
    assert_eq!(page.style("p").background_color(), Rgba::TRANSPARENT);
    // An inherited property inherits instead.
    assert_eq!(page.color("p"), GREEN);
    // The same for a reference to nothing, without a fallback.
    let style = styled("width: 5px; width: var(--nothing)");
    assert_eq!(style.size.width, Size::Auto);
    // ".foo { --gap: 20; margin-top: var(--gap)px; }" is "20 px", which is
    // not a length.
    let style = styled("--gap: 20; margin-top: 5px; margin-top: var(--gap)px");
    assert_eq!(style.margin.top, LPA::Px(0.0));
    // "calc(var(--gap) * 1px)" is the way to do it.
    let style = styled("--gap: 20; margin-top: calc(var(--gap) * 1px)");
    assert_eq!(style.margin.top, LPA::Px(20.0));
}

/// Section 2.3, cycles: ":root { --one: calc(var(--two) + 20px); --two:
/// calc(var(--one) - 20px); }" - "both --one and --two are now invalid at
/// computed-value time".
#[test]
fn var_cycles() {
    let page = page(
        "<p>x</p>",
        ":root { --one: calc(var(--two) + 20px); --two: calc(var(--one) - 20px);
                 --self: var(--self); --ok: 4px;
                 --a: var(--b, 1px); --b: var(--c, 2px); --c: var(--a, 3px);
                 --uses-cycle: var(--one, 8px); }
         p { width: var(--one, 5px); height: var(--self, 6px); min-width: var(--a, 7px);
             min-height: var(--uses-cycle); max-width: var(--ok) }",
    );
    let root = page.node("html");
    for name in ["--one", "--two", "--self", "--a", "--b", "--c"] {
        assert_eq!(page.styles.custom_property(root, name), None, "{name}");
    }
    let p = page.style("p");
    assert_eq!(p.size.width, Size::Px(5.0));
    assert_eq!(p.size.height, Size::Px(6.0));
    assert_eq!(p.size.min_width, Size::Px(7.0));
    // Not in the cycle itself: its fallback applies.
    assert_eq!(
        page.styles.custom_property(root, "--uses-cycle").as_deref(),
        Some("8px")
    );
    assert_eq!(p.size.min_height, Size::Px(8.0));
    assert_eq!(p.size.max_width, MaxSize::Px(4.0));
}

/// Section 2.3: "<one><two><three /></two></one> one { --foo: 10px; } two
/// { --bar: calc(var(--foo) + 10px); } three { --foo: calc(var(--bar) +
/// 10px); }" - "The <three> element's --foo ... is not a cycle ... its
/// value is calc(calc(10px + 10px) + 10px)."
#[test]
fn var_is_resolved_before_inheritance() {
    let page = page(
        "<div id=one><div id=two><div id=three>x</div></div></div>",
        "#one { --foo: 10px; }
         #two { --bar: calc(var(--foo) + 10px); }
         #three { --foo: calc(var(--bar) + 10px); width: var(--foo) }",
    );
    let three = page.node("#three");
    assert_eq!(
        page.styles.custom_property(three, "--foo").as_deref(),
        Some("calc(calc(10px + 10px) + 10px)")
    );
    assert_eq!(page.style("#three").size.width, Size::Px(30.0));
    assert_eq!(
        page.styles
            .custom_property(page.node("#two"), "--foo")
            .as_deref(),
        Some("10px")
    );

    // A child that redefines what a parent's property referred to does
    // not change the parent's (already computed) property.
    let page = common::page(
        "<div><p>x</p></div>",
        ":root { --a: 1px } div { --b: var(--a) } p { --a: 5px; width: var(--b); height: var(--a) }",
    );
    assert_eq!(page.style("p").size.width, Size::Px(1.0));
    assert_eq!(page.style("p").size.height, Size::Px(5.0));
}

#[test]
fn var_in_shorthands() {
    let style = styled("--m: 5px 10px; margin: var(--m)");
    assert_eq!(style.margin.top, LPA::Px(5.0));
    assert_eq!(style.margin.left, LPA::Px(10.0));
    let style = styled("--v: 3px; margin: var(--v) auto");
    assert_eq!(style.margin.top, LPA::Px(3.0));
    assert_eq!(style.margin.left, LPA::Auto);
    let style = styled("--w: 2px; --c: red; border: var(--w) solid var(--c)");
    assert_eq!(style.border.left.width, 2.0);
    assert_eq!(style.border.left.style, BorderStyle::Solid);
    assert_eq!(style.border.left.color, Color::Rgba(RED));
    let style = styled("--f: italic bold 20px/2 serif; font: var(--f)");
    assert_eq!(style.font.style, FontStyle::Italic);
    assert_eq!(style.font.weight, 700);
    assert_close(style.font_size(), 20.0);
    assert_eq!(style.font.line_height, LineHeight::Number(2.0));
    // An invalid result resets every longhand of the shorthand.
    let style = styled("--bad: 1px 2px 3px 4px 5px; margin: 9px; margin: var(--bad)");
    assert_eq!(style.margin.left, LPA::Px(0.0));
    assert_eq!(style.margin.top, LPA::Px(0.0));
    // A longhand declared later still wins over the pending shorthand.
    let style = styled("--m: 5px; margin: var(--m); margin-left: 1px");
    assert_eq!(style.margin.left, LPA::Px(1.0));
    assert_eq!(style.margin.right, LPA::Px(5.0));
    // Logical shorthands too.
    let style = styled("--m: 1px 2px; margin-inline: var(--m); direction: rtl");
    assert_eq!(style.margin.right, LPA::Px(1.0));
    assert_eq!(style.margin.left, LPA::Px(2.0));
}

#[test]
fn var_and_the_cascade() {
    // Custom properties cascade like any other: importance, specificity.
    let page = page(
        "<p id=p class=c>x</p>",
        "p { --c: green !important; --d: red }
         #p { --c: red; --d: green }
         .c { color: var(--c); background-color: var(--d) }",
    );
    assert_eq!(page.color("p"), GREEN);
    assert_eq!(page.style("p").background_color(), GREEN);
    // The declaration using var() takes part with its own importance.
    let page = common::page(
        "<p id=p>x</p>",
        ":root { --c: green } p { color: var(--c) !important } #p { color: red }",
    );
    assert_eq!(page.color("p"), GREEN);
    // After substitution the value may be a CSS-wide keyword; it then
    // acts as one. (Invalid at computed-value time would give the initial
    // medium width here, not the parent's 2px.)
    let page = common::page(
        "<div><p>x</p></div>",
        "div { color: green; border: 2px solid }
         p { color: red; color: var(--nope, inherit); border-style: solid;
             border-top-width: var(--nope, inherit); border-left-width: var(--nope) }",
    );
    assert_eq!(page.color("p"), GREEN);
    assert_eq!(page.style("p").border.top.width, 2.0);
    assert_eq!(page.style("p").border.left.width, 3.0);
    // In a style attribute.
    let page = common::page("<p style='--w: 12px; width: var(--w)'>x</p>", "");
    assert_eq!(page.style("p").size.width, Size::Px(12.0));
    // From a media rule.
    let page = common::page(
        "<p>x</p>",
        ":root { --w: 1px } @media (min-width: 500px) { :root { --w: 2px } } p { width: var(--w) }",
    );
    assert_eq!(page.style("p").size.width, Size::Px(2.0));
}

#[test]
fn var_values_as_text() {
    let page = page(
        "<p>x</p>",
        "p { --a:  1px   solid  red ; --b: var(--a) , \"quoted\"; --c: {a:b}; --d: calc( 1px + 2px );
             --e: url(x.png) #FfF; --f:; --g: var(--nope, fallback value) }",
    );
    let p = page.node("p");
    let get = |name: &str| page.styles.custom_property(p, name);
    assert_eq!(get("--a").as_deref(), Some("1px solid red"));
    assert_eq!(get("--b").as_deref(), Some("1px solid red , \"quoted\""));
    assert_eq!(get("--c").as_deref(), Some("{a:b}"));
    assert_eq!(get("--d").as_deref(), Some("calc( 1px + 2px )"));
    assert_eq!(get("--e").as_deref(), Some("url(\"x.png\") #FfF"));
    assert_eq!(get("--f").as_deref(), Some(""));
    assert_eq!(get("--g").as_deref(), Some("fallback value"));
    assert_eq!(get("--zzz"), None);
}

/// `env()`: the safe area insets are zero; anything else is unknown and
/// takes its fallback.
#[test]
fn env_function() {
    assert_eq!(
        styled("padding-left: env(safe-area-inset-left, 20px)")
            .padding
            .left,
        LP::Px(0.0)
    );
    assert_eq!(
        styled("padding-left: env(unknown-thing, 7px)").padding.left,
        LP::Px(7.0)
    );
    assert_eq!(
        styled("padding-left: 3px; padding-left: env(unknown-thing)")
            .padding
            .left,
        LP::Px(0.0)
    );
    assert_eq!(
        styled("padding-left: calc(1px + env(safe-area-inset-left))")
            .padding
            .left,
        LP::Px(1.0)
    );
}

/// Values that grow exponentially when substituted are cut off rather
/// than built.
#[test]
fn var_expansion_is_bounded() {
    let mut css = String::from(":root { --v0: lol lol lol lol;");
    for level in 1..40 {
        css.push_str(&format!(
            " --v{level}: var(--v{prev}) var(--v{prev}) var(--v{prev});",
            prev = level - 1
        ));
    }
    css.push_str(" } p { width: 3px; font-family: var(--v39), serif; height: var(--v2, 4px) }");
    let started = std::time::Instant::now();
    let page = page("<p>x</p>", &css);
    assert!(started.elapsed().as_secs() < 5);
    let root = page.node("html");
    assert!(page.styles.custom_property(root, "--v2").is_some());
    assert_eq!(page.styles.custom_property(root, "--v39"), None);
    assert_eq!(page.style("p").size.width, Size::Px(3.0));

    // A long chain of references, each a single hop: fine up to a point,
    // and never a crash.
    let mut css = String::from(":root { --c0: 5px;");
    for level in 1..=3000 {
        css.push_str(&format!(" --c{level}: var(--c{});", level - 1));
    }
    css.push_str(" } p { width: var(--c20); height: var(--c3000, 9px) }");
    let page = common::page("<p>x</p>", &css);
    assert_eq!(page.style("p").size.width, Size::Px(5.0));
    let height = &page.style("p").size.height;
    assert!(*height == Size::Px(5.0) || *height == Size::Px(9.0));
}

#[test]
fn contain_and_container_type() {
    use feather_style::{ContainerType, Containment};
    let bits = |declarations: &str| styled(declarations).paint.extra.contain.0;
    assert_eq!(bits(""), 0);
    assert_eq!(bits("contain: none"), 0);
    assert_eq!(bits("contain: paint"), Containment::PAINT);
    assert_eq!(
        bits("contain: layout style"),
        Containment::LAYOUT | Containment::STYLE
    );
    assert_eq!(
        bits("contain: strict"),
        Containment::SIZE | Containment::LAYOUT | Containment::STYLE | Containment::PAINT
    );
    assert_eq!(
        bits("contain: content"),
        Containment::LAYOUT | Containment::STYLE | Containment::PAINT
    );
    assert_eq!(
        bits("contain: inline-size paint"),
        Containment::INLINE_SIZE | Containment::PAINT
    );
    // Invalid: repeated, both sizes, `none` or `strict` with others.
    for bad in [
        "paint paint",
        "size inline-size",
        "none paint",
        "strict layout",
        "10px",
    ] {
        assert_eq!(bits(&format!("contain: style; contain: {bad}")), Containment::STYLE, "{bad}");
    }
    // Not inherited.
    assert_eq!(styled_in("contain: paint", "").paint.extra.contain.0, 0);
    // Pages without containment pay nothing.
    assert!(styled("color: red").paint.extra.is_initial());

    let s = styled("container-type: inline-size");
    assert_eq!(s.paint.extra.container_type, ContainerType::InlineSize);
    assert!(s.paint.extra.containment().is_independent());
    assert!(s.paint.extra.containment().has(Containment::INLINE_SIZE | Containment::STYLE));
    assert!(!styled("contain: size style").paint.extra.containment().is_independent());
    assert!(styled("contain: paint").paint.extra.containment().is_independent());
}

#[test]
fn text_combine_upright_digits() {
    use feather_style::TextCombineUpright as T;
    let tcu = |declarations: &str| styled(declarations).text.text_combine_upright;
    assert_eq!(tcu(""), T::None);
    assert_eq!(tcu("text-combine-upright: all"), T::All);
    assert_eq!(tcu("text-combine-upright: digits"), T::Digits2);
    assert_eq!(tcu("text-combine-upright: digits 3"), T::Digits3);
    assert_eq!(tcu("text-combine-upright: digits +4"), T::Digits4);
    assert_eq!(T::Digits3.digits(), Some(3));
    assert_eq!(T::All.digits(), None);
    assert_eq!(T::Digits2.as_css(), "digits 2");
    for bad in ["digits 1", "digits 5", "digits 2.0", "digits all", "all 2"] {
        assert_eq!(
            tcu(&format!("text-combine-upright: all; text-combine-upright: {bad}")),
            T::All,
            "{bad}"
        );
    }
    // Inherited.
    assert_eq!(
        styled_in("text-combine-upright: digits 4", "").text.text_combine_upright,
        T::Digits4
    );
}

#[test]
fn object_position_and_image_rendering() {
    let page = page(
        "<img id=a><p id=b><img id=c></p>",
        "#a { object-position: right 10px top } #b { image-rendering: pixelated } #c { object-position: bogus }",
    );
    let a = page.style("#a");
    assert_eq!(a.paint.extra.object_position.y, feather_style::LengthPercentage::Percent(0.0));
    let c = page.style("#c");
    // Initial `50% 50%`; inherited `image-rendering`.
    assert_eq!(c.paint.extra.object_position.x, feather_style::LengthPercentage::Percent(50.0));
    assert_eq!(c.text.extra.image_rendering, feather_style::ImageRendering::Pixelated);
    assert!(c.text.extra.image_rendering.is_sharp());
}

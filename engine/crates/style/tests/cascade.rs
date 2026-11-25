//! The cascade: the examples of CSS 2.1 chapter 6 and of CSS Cascade 4
//! and 5, and the at-rules that decide which rules take part.

mod common;

use common::*;
use feather_style::{
    BorderStyle, Color, Display, FontFamily, FontStyle, GenericFamily, LengthPercentage,
    LengthPercentageAuto, Rgba, SheetRef, Size, TextAlign, Viewport, compute, imports,
};

// ----- CSS 2.1, chapter 6 -----

/// 6.2: "the 'font-size' property for the H1 element will have the
/// computed value '13pt' (130% times 10pt, the parent's value). Since the
/// computed value of 'font-size' is inherited, the EM element will have
/// the computed value '13pt' as well."
#[test]
fn css21_inheritance_example() {
    let page = page(
        "<body><h1>A <em>large</em> heading</h1></body>",
        "body { font-size: 10pt } h1 { font-size: 130% }",
    );
    let pt13 = 13.0 * 96.0 / 72.0;
    assert_close(page.style("body").font_size(), 10.0 * 96.0 / 72.0);
    assert_close(page.style("h1").font_size(), pt13);
    assert_close(page.style("em").font_size(), pt13);
}

/// 6.1.1/6.2: "Suppose there is an H1 element with an emphasizing element
/// (EM) inside ... If no color has been assigned to the EM element, the
/// emphasized 'very' will inherit the color of the parent element."
#[test]
fn css21_color_inherits() {
    let page = page(
        "<h1>The headline <em>is</em> important!</h1>",
        "h1 { color: blue }",
    );
    assert_eq!(page.color("em"), BLUE);
}

/// 6.2.1: "On all other elements, the 'color' value will be inherited and
/// the background will be transparent."
#[test]
fn css21_inherit_example() {
    let page = page(
        "<body><div><p style='color: red; background: yellow'>x</p></div></body>",
        "body { color: black !important; background: white !important; }
         * { color: inherit !important; background: transparent !important; }",
    );
    assert_eq!(page.color("p"), BLACK);
    assert_eq!(page.style("p").background_color(), Rgba::TRANSPARENT);
    // `*` also matches body and has the lower specificity.
    assert_eq!(page.style("body").background_color(), WHITE);
}

/// 6.2.1: "If the 'inherit' value is set on the root element, the
/// property is assigned its initial value."
#[test]
fn css21_inherit_on_root() {
    let page = page("<p>x</p>", "html { color: inherit; width: inherit }");
    assert_eq!(page.color("html"), BLACK);
    assert_eq!(page.style("html").size.width, Size::Auto);
}

/// 6.2.1: 'inherit' "can also be used on properties that are not normally
/// inherited".
#[test]
fn css21_inherit_of_a_property_that_does_not_inherit() {
    let page = page(
        "<div><p>x</p><span>y</span></div>",
        "div { border: 2px solid red; width: 50% } p { border: inherit; width: inherit }",
    );
    let p = page.style("p");
    assert_eq!(p.border.top.width, 2.0);
    assert_eq!(p.border.left.style, BorderStyle::Solid);
    assert_eq!(p.border.bottom.color, Color::Rgba(RED));
    assert_eq!(p.size.width, Size::Percent(50.0));
    // Without `inherit` the property has its initial value.
    assert_eq!(page.style("span").border.top.width, 0.0);
    assert_eq!(page.style("span").size.width, Size::Auto);
}

/// 6.4.2: the author half of the example. "the third author rule will
/// lose to the second author rule since the second rule is '!important'."
#[test]
fn css21_important_example() {
    let page = page(
        "<p>x</p>",
        "p { text-indent: 1.5em !important }
         p { font: normal 12pt sans-serif !important }
         p { font-size: 24pt }",
    );
    let p = page.style("p");
    assert_close(p.font_size(), 16.0);
    assert_eq!(
        &*p.font.family,
        &[FontFamily::Generic(GenericFamily::SansSerif)]
    );
    // 1.5em of the element's own 12pt.
    assert_eq!(p.text.text_indent, LengthPercentage::Px(24.0));
}

/// 6.4.2: "Declaring a shorthand property (e.g., 'background') to be
/// '!important' is equivalent to declaring all of its sub-properties to
/// be '!important'."
#[test]
fn css21_important_shorthand() {
    let page = page(
        "<p>x</p>",
        "p { margin: 10px !important } p { margin-left: 99px; margin-top: 99px }",
    );
    let p = page.style("p");
    assert_eq!(p.margin.left, LengthPercentageAuto::Px(10.0));
    assert_eq!(p.margin.top, LengthPercentageAuto::Px(10.0));
}

/// 6.4.3: the list of selectors with their specificities. Each rule sets
/// `order` to its rank in that list; the rules are written in reverse so
/// that source order cannot give the right answer by accident.
#[test]
fn css21_specificity_examples() {
    let html = "<h1>h</h1><p rel=up id=sibling>p</p>
        <ul><li id=plain>a</li>
            <ol><li id=first>skipped</li><li id=x34y class='red level'>b</li>
                <li id=second class=red>c</li></ol></ul>";
    let css = "
        #x34y         { order: 8 }
        li.red.level  { order: 7 }
        ul ol li.red  { order: 6 }
        h1 + *[rel=up]{ order: 5 }
        ul ol+li      { order: 4 }
        ul li         { order: 3 }
        li            { order: 2 }
        *             { order: 1 }";
    let page = page(html, css);
    // `*` only.
    assert_eq!(page.style("h1").flex.order, 1);
    // 0,0,1,1 beats `*`.
    assert_eq!(page.style("#sibling").flex.order, 5);
    // `ul li` (0,0,0,2) beats `li` (0,0,0,1).
    assert_eq!(page.style("#plain").flex.order, 3);
    assert_eq!(page.style("#first").flex.order, 3);
    // `ul ol li.red` (0,0,1,3) beats `ul li`.
    assert_eq!(page.style("#second").flex.order, 6);
    // The id (0,1,0,0) beats two classes (0,0,2,1).
    assert_eq!(page.style("#x34y").flex.order, 8);

    // Without the id rule, two classes beat one class and three types.
    let css = "li.red.level { order: 7 } ul ol li.red { order: 6 }";
    assert_eq!(common::page(html, css).style("#x34y").flex.order, 7);
    // `ul ol+li` (0,0,0,3) beats `ul li` (0,0,0,2).
    let html = "<ul><ol></ol><li id=after>x</li></ul>";
    let css = "ul ol+li { order: 4 } ul li { order: 3 }";
    assert_eq!(common::page(html, css).style("#after").flex.order, 4);
}

/// 6.4.3: "In the above example, the color of the P element would be
/// green. The declaration in the 'style' attribute will override the one
/// in the STYLE element".
#[test]
fn css21_style_attribute_example() {
    let page = page(
        "<body><p id=x97z style='color: green'>x</p></body>",
        "#x97z { color: red }",
    );
    assert_eq!(page.color("p"), GREEN);
}

/// 6.4.1: "if two declarations have the same weight, origin and
/// specificity, the latter specified wins."
#[test]
fn css21_order_of_appearance() {
    let page = page_at(
        "<!doctype html><p class=a>x</p>",
        &[
            "p { color: red } p { color: green }",
            ".a { margin-left: 1px }",
            ".a { margin-left: 2px }",
        ],
        800.0,
        600.0,
    );
    assert_eq!(page.color("p"), GREEN);
    // Later sheets come later.
    assert_eq!(page.style("p").margin.left, LengthPercentageAuto::Px(2.0));
}

/// 6.4.1: important author declarations beat normal ones whatever the
/// specificity, and the `style` attribute.
#[test]
fn css21_importance_beats_specificity() {
    let page = page(
        "<p id=p style='color: blue'>x</p>",
        "p { color: green !important } #p { color: red }",
    );
    assert_eq!(page.color("p"), GREEN);
}

/// 6.4.4: presentational hints "are translated to the corresponding CSS
/// rules with specificity equal to 0, and are treated as if they were
/// inserted at the start of the author style sheet. They may therefore be
/// overridden by subsequent style sheet rules."
#[test]
fn css21_presentational_hints() {
    let hinted = page("<font color=red>x</font>", "");
    assert_eq!(hinted.color("font"), RED);
    // Even the universal selector, specificity zero, comes later.
    let overridden = page("<font color=red>x</font>", "* { color: green }");
    assert_eq!(overridden.color("font"), GREEN);
    // The example: `font[color] { color: orange }` wins as an author rule.
    let orange = page("<font color=red>x</font>", "font[color] { color: orange }");
    assert_eq!(orange.color("font"), Rgba::rgb(255, 165, 0));
    // Hints beat the user-agent sheet: a link is not LinkText here.
    let link = page("<a href=x><font color=red>x</font></a>", "");
    assert_eq!(link.color("font"), RED);
    let body = page("<body text=green><a href=x>x</a></body>", "");
    assert_eq!(body.color("body"), GREEN);
    assert_ne!(body.color("a"), GREEN);
}

/// 6.3: the two spellings of `@import`, and media-dependent imports.
#[test]
fn css21_import_examples() {
    let sheet = feather_css::parse_stylesheet(
        "@import \"mystyle.css\";
         @import url(\"mystyle.css\");
         @import url(\"fineprint.css\") print;
         @import url(\"bluish.css\") projection, tv;
         p { color: red }",
    );
    let found = imports(&sheet);
    assert_eq!(found.len(), 4);
    assert_eq!(found[0].url, "mystyle.css");
    assert_eq!(found[1].url, "mystyle.css");
    assert_eq!(found[2].media.as_deref(), Some("print"));
    assert_eq!(found[3].media.as_deref(), Some("projection, tv"));
    // The cascade skips the rules and still applies what follows.
    let doc = feather_html::parse_document("<!doctype html><p>x</p>");
    let styles = compute(&doc, &[SheetRef::new(&sheet)], &Viewport::default());
    let p = feather_style::query_selector(&doc, doc.root(), "p")
        .unwrap()
        .unwrap();
    assert_eq!(styles.get(p).color(), RED);
}

// ----- CSS Cascade 4 -----

/// Section 6.1: important user-agent declarations beat important author
/// declarations, which beat normal ones.
#[test]
fn origin_and_importance() {
    // The built-in sheet has `input[type=hidden i] { display: none
    // !important }`.
    let page = page(
        "<input type=hidden id=h><input id=t>",
        "input { display: block !important }",
    );
    assert_eq!(page.style("#h").display(), Display::None);
    assert_eq!(page.style("#t").display(), Display::Block);
}

/// Section 3.2, `all`: every property except `direction` and
/// `unicode-bidi`, and not custom properties.
#[test]
fn all_shorthand() {
    let page = page(
        "<div><p dir=rtl>x</p></div>",
        "div { color: red; --x: 1px }
         p { margin: 5px; display: flex; font-size: 30px; all: initial }",
    );
    let p = page.style("p");
    assert_eq!(p.display(), Display::Inline);
    assert_eq!(p.margin.left, LengthPercentageAuto::Px(0.0));
    assert_eq!(p.color(), BLACK);
    assert_close(p.font_size(), 16.0);
    assert_eq!(p.text.direction, feather_style::Direction::Rtl);
    assert_eq!(
        page.styles
            .custom_property(page.node("p"), "--x")
            .as_deref(),
        Some("1px")
    );

    // `all: inherit` takes everything from the parent.
    let page = common::page(
        "<div><p>x</p></div>",
        "div { color: red; margin-left: 7px; display: flex } p { all: inherit }",
    );
    let p = page.style("p");
    assert_eq!(p.color(), RED);
    assert_eq!(p.margin.left, LengthPercentageAuto::Px(7.0));
    assert_eq!(p.display(), Display::Flex);

    // `all: unset`: inherited properties inherit, the others are initial.
    let page = common::page(
        "<div><p>x</p></div>",
        "div { color: red; margin-left: 7px } p { margin-left: 3px; color: blue; all: unset }",
    );
    let p = page.style("p");
    assert_eq!(p.color(), RED);
    assert_eq!(p.margin.left, LengthPercentageAuto::Px(0.0));
    assert_eq!(p.display(), Display::Inline);

    // A longhand after `all` in the same block wins.
    let page = common::page("<p>x</p>", "p { all: initial; color: green }");
    assert_eq!(page.color("p"), GREEN);
}

/// Section 7.3.1 to 7.3.3: `initial`, `inherit`, `unset`.
#[test]
fn defaulting_keywords() {
    let page = page(
        "<div><p id=a>x</p><p id=b>x</p><p id=c>x</p><p id=d>x</p></div>",
        "div { color: red; padding-left: 9px }
         p { color: blue; padding-left: 4px }
         #a { color: initial; padding-left: initial }
         #b { color: inherit; padding-left: inherit }
         #c { color: unset; padding-left: unset }",
    );
    assert_eq!(page.color("#a"), BLACK);
    assert_eq!(page.style("#a").padding.left, LengthPercentage::Px(0.0));
    assert_eq!(page.color("#b"), RED);
    assert_eq!(page.style("#b").padding.left, LengthPercentage::Px(9.0));
    assert_eq!(page.color("#c"), RED);
    assert_eq!(page.style("#c").padding.left, LengthPercentage::Px(0.0));
    assert_eq!(page.color("#d"), BLUE);
    assert_eq!(page.style("#d").padding.left, LengthPercentage::Px(4.0));
}

/// Section 7.3.4: `revert` "rolls back the cascade to the user-agent
/// level, so that the specified value is calculated as if no
/// author-origin or user-origin rules were specified for this property
/// on this element."
#[test]
fn revert() {
    let page = page(
        "<h1 id=h>x</h1><p id=p>x</p><ul id=u><li>x</li></ul><a id=a href=x>x</a>
         <span id=s style='display: revert'>x</span><div id=d style='display: revert'>x</div>",
        "h1 { font-weight: normal; display: inline; margin: 0 }
         #h { font-weight: revert; display: revert; margin: revert }
         p { color: red } #p { color: revert }
         ul { padding: 0 } #u { padding: revert }
         a { color: red; text-decoration: none } #a { color: revert; text-decoration: revert }
         span, div { display: flex }",
    );
    let h = page.style("#h");
    assert_eq!(h.font.weight, 700);
    assert_eq!(h.display(), Display::Block);
    // The user-agent sheet has `h1 { margin-block: 0.67em }` at 2em.
    assert_close(h.margin.top.resolve(0.0).unwrap(), 0.67 * 32.0);
    assert_eq!(h.margin.left, LengthPercentageAuto::Px(0.0));
    // No user-agent colour for `p`: it inherits.
    assert_eq!(page.color("#p"), BLACK);
    // The user-agent rule is the logical `padding-inline-start: 40px`.
    assert_eq!(page.style("#u").padding.left, LengthPercentage::Px(40.0));
    assert_eq!(page.style("#u").padding.right, LengthPercentage::Px(0.0));
    assert_eq!(page.color("#a"), Rgba::rgb(0, 0, 238));
    assert!(page.style("#a").paint.text_decoration_line.underline());
    // In a `style` attribute it rolls back the author rules too.
    assert_eq!(page.style("#s").display(), Display::Inline);
    assert_eq!(page.style("#d").display(), Display::Block);
}

/// `revert` rolls presentational hints back as well: they are author
/// level (section 6.4, "treated as author-level rules").
#[test]
fn revert_covers_presentational_hints() {
    let page = page(
        "<table width=300 id=t><tr><td>x</td></tr></table>",
        "#t { width: revert }",
    );
    assert_eq!(page.style("#t").size.width, Size::Auto);
}

// ----- CSS Cascade 5: layers -----

/// Section 6.4.1: "The unlayered declarations on the audio element take
/// precedence over the explicitly layered declarations on audio[controls],
/// even though the unlayered styles have a lower specificity, and come
/// first in the source order."
#[test]
fn layers_unlayered_wins() {
    let page = page(
        "<audio controls></audio>",
        "audio { display: flex; }
         @layer reset { audio[controls] { display: block; } }",
    );
    assert_eq!(page.style("audio").display(), Display::Flex);
}

/// Section 6.4.1: "cascade layers are ordered by the order in which they
/// are first declared".
#[test]
fn layers_order_of_declaration() {
    let page = page(
        "<p class=item>x</p>",
        "@layer base, special;
         @layer special { .item { color: green } }
         @layer base { #nope, p.item.item.item { color: red } }",
    );
    assert_eq!(page.color("p"), GREEN);
    // Without the statement, the first block comes first.
    let page = common::page(
        "<p class=item>x</p>",
        "@layer special { .item { color: red } }
         @layer base { .item { color: green } }",
    );
    assert_eq!(page.color("p"), GREEN);
}

/// Section 6.4.2: nested layers. "the nested framework.base layer is
/// distinct from the top-level base layer", and in the sorted order a
/// layer's own rules come after its sub-layers.
#[test]
fn layers_nested() {
    // The order is: reset.type, reset, framework.theme, framework,
    // (unlayered).
    let css = "
        @layer reset.type { strong { font-weight: 300 } }
        @layer framework {
            .title { font-weight: 100; color: maroon }
            @layer theme { h1, h2 { color: red; font-style: italic } }
        }
        @layer reset { [hidden] { display: none } strong { font-weight: 500 } }";
    let page = page("<h1 class=title id=h>x</h1><strong id=s>x</strong>", css);
    // framework's own rule beats framework.theme.
    assert_eq!(page.color("#h"), Rgba::rgb(128, 0, 0));
    assert_eq!(page.style("#h").font.weight, 100);
    assert_eq!(page.style("#h").font.style, FontStyle::Italic);
    // reset's own rule beats reset.type, though it is written later and
    // the layer was first named by the nested rule.
    assert_eq!(page.style("#s").font.weight, 500);

    // `@layer framework.theme` adds to the nested layer.
    let css = "
        @layer framework {
            @layer default { p { color: red } }
            @layer theme { p { color: red } }
        }
        @layer framework.default { p { margin-left: 1px } }
        @layer framework.theme { p { color: green; margin-left: 2px } }
        @layer theme { p { margin-right: 5px } }";
    let page = common::page("<p>x</p>", css);
    assert_eq!(page.color("p"), GREEN);
    assert_eq!(page.style("p").margin.left, LengthPercentageAuto::Px(2.0));
    assert_eq!(page.style("p").margin.right, LengthPercentageAuto::Px(5.0));
}

/// Section 6.4.2.1: "each anonymous layer is a unique layer".
#[test]
fn layers_anonymous() {
    let page = page(
        "<p>x</p>",
        "@layer { p { color: red; margin-left: 1px } }
         @layer { p { color: green } }",
    );
    assert_eq!(page.color("p"), GREEN);
    assert_eq!(page.style("p").margin.left, LengthPercentageAuto::Px(1.0));
}

/// Section 6.4.3: "@layer and @media can be mixed", and a layer first
/// named inside a block that does not apply is not declared.
#[test]
fn layers_and_media() {
    let css = "
        @media (min-width: 30em) { @layer layout { .title { color: red } } }
        @media (prefers-color-scheme: dark) { @layer theme { .title { color: blue } } }
        @layer theme, layout;
        @layer theme { .title { color: green } }";
    // 800px is at least 30em: layout was declared first, theme wins.
    assert_eq!(page("<p class=title>x</p>", css).color("p"), GREEN);
    // At 300px the statement declares theme first, and layout wins if it
    // has rules; here it has none that apply.
    let narrow = page_at("<!doctype html><p class=title>x</p>", &[css], 300.0, 600.0);
    assert_eq!(narrow.color("p"), GREEN);
}

/// Section 6.4.3, importance: "For important rules the declaration whose
/// cascade layer is first wins"; unlayered important declarations lose to
/// layered ones, and the `style` attribute's beat both.
#[test]
fn layers_and_importance() {
    let css = "
        @layer a { p { color: green !important; margin-left: 1px !important } }
        @layer b { p { color: red !important } }
        p { color: red !important; margin-left: 9px !important; margin-right: 3px !important }";
    let page = page("<p>x</p><p id=s style='color: blue !important'>x</p>", css);
    assert_eq!(page.color("p"), GREEN);
    assert_eq!(page.style("p").margin.left, LengthPercentageAuto::Px(1.0));
    assert_eq!(page.style("p").margin.right, LengthPercentageAuto::Px(3.0));
    assert_eq!(page.color("#s"), BLUE);
    // Normal `style` declarations beat every layer and lose to important
    // ones.
    let page = common::page(
        "<p id=a style='color: green'>x</p><p id=b style='color: red'>x</p>",
        "@layer a { #a { color: red } } #a { color: red } @layer a { #b { color: green !important } }",
    );
    assert_eq!(page.color("#a"), GREEN);
    assert_eq!(page.color("#b"), GREEN);
}

/// Section 7.3.5, `revert-layer`: "rolls back the cascade to the previous
/// cascade layer", and from the lowest layer to the previous origin.
#[test]
fn revert_layer() {
    let css = "
        @layer a { p { color: green; display: flex } }
        @layer b { p { color: red; color: revert-layer; display: revert-layer } }
        @layer a { h1 { display: revert-layer; color: red } }
        h1 { color: revert-layer }
        a { color: revert-layer }";
    let page = page("<p>x</p><h1>x</h1><a href=x>x</a>", css);
    assert_eq!(page.color("p"), GREEN);
    assert_eq!(page.style("p").display(), Display::Flex);
    // From the lowest author layer: the user-agent value.
    assert_eq!(page.style("h1").display(), Display::Block);
    // From the unlayered rules: layer a.
    assert_eq!(page.color("h1"), RED);
    assert_eq!(page.color("a"), Rgba::rgb(0, 0, 238));
}

/// Section 2 and 6.4.4: an imported sheet's rules go into the layer the
/// `@import` names.
#[test]
fn layers_of_imported_sheets() {
    let main = feather_css::parse_stylesheet(
        "@layer default, theme, components;
         @import url(theme.css) layer(theme);
         @layer default { p { color: red; margin-left: 1px } }
         @layer components { p { margin-right: 2px } }",
    );
    let found = imports(&main);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].layer.as_deref(), Some("theme"));
    let theme = feather_css::parse_stylesheet("p { color: green; margin-right: 9px }");
    let doc = feather_html::parse_document("<!doctype html><p>x</p>");
    // The loader passes the imported sheet in its layer. The order of the
    // layers is set by the statement in the main sheet, so here the
    // sheets can come in either order.
    let sheets = [
        SheetRef::new(&main),
        SheetRef::new(&theme).in_layer(found[0].layer.as_deref().unwrap()),
    ];
    let styles = compute(&doc, &sheets, &Viewport::default());
    let p = feather_style::query_selector(&doc, doc.root(), "p")
        .unwrap()
        .unwrap();
    assert_eq!(styles.get(p).color(), GREEN);
    assert_eq!(styles.get(p).margin.left, LengthPercentageAuto::Px(1.0));
    assert_eq!(styles.get(p).margin.right, LengthPercentageAuto::Px(2.0));
    assert!(feather_style::supports("display: grid"));
    assert!(!feather_style::supports("display: frobnicate"));
    assert!(feather_style::supports("not (display: frobnicate)"));
}

// ----- specificity of the newer selectors -----

#[test]
fn specificity_of_is_where_not_has() {
    let page = page(
        "<div id=d class=c><p class=a>x</p></div>",
        "p:where(#nope, .a) { order: 1 }
         p { order: 2 }",
    );
    // :where() adds nothing: `p` (0,0,1) twice, the later wins.
    assert_eq!(page.style("p").flex.order, 2);
    // :is() counts its most specific argument, whichever one matches.
    let page = common::page(
        "<p class=a>x</p>",
        ":is(#nope, .a) { order: 1 } .a.a { order: 2 }",
    );
    assert_eq!(page.style("p").flex.order, 1);
    // :not() likewise; :has() too.
    let page = common::page(
        "<div class=c><p class=a>x</p></div>",
        "p:not(#nope) { order: 1 } p.a.a.a { order: 2 }
         div:has(#nope, p) { color: green } div.c.c { color: red }",
    );
    assert_eq!(page.style("p").flex.order, 1);
    assert_eq!(page.color("div"), GREEN);
}

/// Rules whose selector names things the document does not have must
/// not disturb the others, and negations of them must still match.
#[test]
fn names_missing_from_the_document() {
    let page = page(
        "<p class=a>x</p>",
        "p:not(.missing) { color: green }
         p:not(nosuchelement) { margin-left: 1px }
         p:not([nosuchattribute]) { margin-right: 2px }
         p:not(#nosuchid) { margin-top: 3px }
         p:is(.missing, .a) { margin-bottom: 4px }
         .missing { color: red } #missing { color: red } nosuch { color: red }
         p[nosuchattribute] { color: red }
         :is(.missing) { color: red }",
    );
    let p = page.style("p");
    assert_eq!(p.color(), GREEN);
    assert_eq!(p.margin.left, LengthPercentageAuto::Px(1.0));
    assert_eq!(p.margin.right, LengthPercentageAuto::Px(2.0));
    assert_eq!(p.margin.top, LengthPercentageAuto::Px(3.0));
    assert_eq!(p.margin.bottom, LengthPercentageAuto::Px(4.0));
}

/// Pseudo-classes of user action never match.
#[test]
fn dynamic_pseudo_classes_never_match() {
    let page = page(
        "<a href=x id=a>x</a><input id=i autofocus>",
        "a:hover, a:active, a:focus, a:visited, a:focus-visible, a:focus-within,
         a:target { color: red }
         input:focus, input:hover { color: red }
         a:not(:hover) { margin-left: 1px }
         a:link { margin-right: 2px } a:any-link { margin-top: 3px }",
    );
    assert_eq!(page.color("#a"), Rgba::rgb(0, 0, 238));
    assert_ne!(page.color("#i"), RED);
    assert_eq!(page.style("#a").margin.left, LengthPercentageAuto::Px(1.0));
    assert_eq!(page.style("#a").margin.right, LengthPercentageAuto::Px(2.0));
    assert_eq!(page.style("#a").margin.top, LengthPercentageAuto::Px(3.0));
}

/// The form-state pseudo-classes come from attributes.
#[test]
fn form_state_pseudo_classes() {
    let page = page(
        "<input id=a type=checkbox checked><input id=b disabled><input id=c required>
         <input id=d readonly><input id=e><fieldset disabled><input id=f></fieldset>",
        "input { order: 0 }
         :checked { order: 1 } :disabled { order: 2 } :required { order: 3 }
         input:read-only { color: green } input:read-write { color: blue }
         :enabled { margin-left: 1px } :optional { margin-right: 1px }",
    );
    assert_eq!(page.style("#a").flex.order, 1);
    assert_eq!(page.style("#b").flex.order, 2);
    assert_eq!(page.style("#f").flex.order, 2);
    assert_eq!(page.style("#c").flex.order, 3);
    assert_eq!(page.color("#d"), GREEN);
    assert_eq!(page.color("#e"), BLUE);
    assert_eq!(page.style("#e").margin.left, LengthPercentageAuto::Px(1.0));
    assert_eq!(page.style("#b").margin.left, LengthPercentageAuto::Px(0.0));
    assert_eq!(page.style("#e").margin.right, LengthPercentageAuto::Px(1.0));
    assert_eq!(page.style("#c").margin.right, LengthPercentageAuto::Px(0.0));
}

// ----- names and case -----

/// Element, attribute and property names are case-insensitive in HTML;
/// classes and ids are not, except in quirks mode.
#[test]
fn case_rules() {
    let css = "P { COLOR: Red } DIV[TITLE] { margin-left: 1px }
               .Note { margin-right: 2px } #Main { margin-top: 3px }
               [type=TEXT] { order: 4 } [data-x=Y] { order: 5 }";
    let html = "<p>x</p><div title=t class=note id=main>x</div>
                <input type=text id=i><span data-x=y id=s>x</span>";
    let page = page(html, css);
    assert_eq!(page.color("p"), RED);
    let div = page.style("div");
    assert_eq!(div.margin.left, LengthPercentageAuto::Px(1.0));
    assert_eq!(div.margin.right, LengthPercentageAuto::Px(0.0));
    assert_eq!(div.margin.top, LengthPercentageAuto::Px(0.0));
    // `type` is one of the attributes HTML compares case-insensitively;
    // `data-x` is not.
    assert_eq!(page.style("#i").flex.order, 4);
    assert_eq!(page.style("#s").flex.order, 0);

    // No doctype: quirks mode.
    let quirks = page_at(html, &[css], 800.0, 600.0);
    let div = quirks.style("div");
    assert_eq!(div.margin.right, LengthPercentageAuto::Px(2.0));
    assert_eq!(div.margin.top, LengthPercentageAuto::Px(3.0));
}

// ----- invalid declarations -----

/// CSS 2.1 section 4.2: an invalid declaration is ignored, and what was
/// declared before stays in force.
#[test]
fn invalid_declarations_are_dropped() {
    let page = page(
        "<p>x</p>",
        "p { color: green; color: 12px; color: notacolor; colour: red;
             width: 10px; width: -5px; width: 5; width: 1px 2px;
             margin: 1px 2px 3px 4px; margin: 1px 2px 3px 4px 5px;
             display: block; display: sideways;
             padding-left: 3px; padding-left: -1px; padding-left: auto;
             font-weight: 600; font-weight: 0; font-weight: 1001; font-weight: bolder bold;
             opacity: 0.5; opacity: half;
             border: 2px solid; border: 2px 3px solid;
             z-index: 3; z-index: 1.5;
             text-align: center; text-align: middle }",
    );
    let p = page.style("p");
    assert_eq!(p.color(), GREEN);
    assert_eq!(p.size.width, Size::Px(10.0));
    assert_eq!(p.margin.left, LengthPercentageAuto::Px(4.0));
    assert_eq!(p.display(), Display::Block);
    assert_eq!(p.padding.left, LengthPercentage::Px(3.0));
    assert_eq!(p.font.weight, 600);
    assert_eq!(p.paint.opacity, 0.5);
    assert_eq!(p.border.top.width, 2.0);
    assert_eq!(p.layout.z_index, feather_style::ZIndex::Index(3));
    assert_eq!(p.text.text_align, TextAlign::Center);
    let counts = &page.styles.stats().declarations;
    assert_eq!(counts.unknown_property, 1);
    assert_eq!(counts.dropped_names.get("colour"), Some(&1));
    assert_eq!(counts.dropped_names.get("width"), Some(&3));
    assert_eq!(counts.total, counts.understood() + counts.dropped());
}

/// A rule with an invalid selector is dropped whole; the rules around it
/// are not.
#[test]
fn invalid_rules_are_dropped() {
    let page = page(
        "<p>x</p>",
        "p { color: green }
         p, :nonsense(x) { color: red }
         p..q { color: red }
         p { margin-left: 1px } } p { margin-right: 2px }
         @unknown-rule foo { p { color: red } }
         @font-face { font-family: x; src: url(x.woff) }
         @keyframes spin { from { color: red } to { color: blue } }
         @page { margin: 1in }
         @namespace svg url(http://www.w3.org/2000/svg);
         @charset \"utf-8\";
         p { margin-top: 3px }",
    );
    let p = page.style("p");
    assert_eq!(p.color(), GREEN);
    assert_eq!(p.margin.left, LengthPercentageAuto::Px(1.0));
    assert_eq!(p.margin.top, LengthPercentageAuto::Px(3.0));
    let stats = page.styles.stats();
    // `p, :nonsense(x)`, `p..q`, and `} p` after the stray brace.
    assert_eq!(stats.invalid_selector_rules, 3);
    assert!(stats.skipped_at_rules >= 5);
}

/// The `style` attribute is a declaration list; errors in it are local.
#[test]
fn style_attribute() {
    let page = page(
        "<p id=a style='color: green; ;; width: 5px; nonsense; height: 7px !important; top: }'>x</p>
         <p id=b style=''>x</p><p id=c style='  '>x</p><p id=d style='}{;color:green'>x</p>",
        "p { height: 1px; color: red } #a { height: 2px !important }",
    );
    let a = page.style("#a");
    assert_eq!(a.color(), GREEN);
    assert_eq!(a.size.width, Size::Px(5.0));
    assert_eq!(a.size.height, Size::Px(7.0));
    assert_eq!(page.color("#b"), RED);
    assert_eq!(page.color("#c"), RED);
}

// ----- @media -----

#[test]
fn media_rules() {
    let css = "
        p { color: red }
        @media screen { p { color: green } }
        @media print { p { color: red } }
        @media (min-width: 600px) { p { margin-left: 1px } }
        @media (max-width: 600px) { p { margin-left: 9px } }
        @media screen and (min-width: 400px) and (max-width: 1000px) { p { margin-right: 2px } }
        @media not screen { p { margin-top: 9px } }
        @media not print { p { margin-top: 3px } }
        @media (orientation: landscape) { p { margin-bottom: 4px } }
        @media (orientation: portrait) { p { margin-bottom: 9px } }
        @media (prefers-color-scheme: dark) { p { order: 9 } }
        @media (prefers-color-scheme: light) { p { order: 5 } }
        @media (prefers-reduced-motion: reduce) { p { z-index: 9 } }
        @media (400px <= width <= 800px) { p { z-index: 6 } }
        @media (width > 800px) { p { z-index: 9 } }
        @media (unknown-feature: 1) { p { opacity: 0 } }
        @media not (unknown-feature: 1) { p { opacity: 0 } }
        @media screen and (min-width: 100px) {
            @media (min-height: 500px) { p { padding-left: 7px } }
            @media (min-height: 700px) { p { padding-left: 9px } }
        }
        @media print, screen and (min-width: 50em) { p { padding-right: 8px } }
        @media { p { padding-top: 1px } }
        @media all { p { padding-bottom: 2px } }";
    let page = page("<p>x</p>", css);
    let p = page.style("p");
    assert_eq!(p.color(), GREEN);
    assert_eq!(p.margin.left, LengthPercentageAuto::Px(1.0));
    assert_eq!(p.margin.right, LengthPercentageAuto::Px(2.0));
    assert_eq!(p.margin.top, LengthPercentageAuto::Px(3.0));
    assert_eq!(p.margin.bottom, LengthPercentageAuto::Px(4.0));
    assert_eq!(p.flex.order, 5);
    assert_eq!(p.layout.z_index, feather_style::ZIndex::Index(6));
    assert_eq!(p.paint.opacity, 1.0);
    assert_eq!(p.padding.left, LengthPercentage::Px(7.0));
    assert_eq!(p.padding.right, LengthPercentage::Px(8.0));
    assert_eq!(p.padding.top, LengthPercentage::Px(1.0));
    assert_eq!(p.padding.bottom, LengthPercentage::Px(2.0));

    // The same sheet in a narrow, tall viewport.
    let page = page_at("<!doctype html><p>x</p>", &[css], 500.0, 900.0);
    let p = page.style("p");
    assert_eq!(p.margin.left, LengthPercentageAuto::Px(9.0));
    assert_eq!(p.margin.bottom, LengthPercentageAuto::Px(9.0));
    assert_eq!(p.padding.left, LengthPercentage::Px(9.0));
    assert_eq!(p.padding.right, LengthPercentage::Px(0.0));
}

/// The `media` attribute of the element that brings a sheet in.
#[test]
fn media_attribute() {
    let doc = feather_html::parse_document("<!doctype html><p>x</p>");
    let screen = feather_css::parse_stylesheet("p { color: green }");
    let print = feather_css::parse_stylesheet("p { color: red }");
    let narrow = feather_css::parse_stylesheet("p { margin-left: 9px }");
    let wide = feather_css::parse_stylesheet("p { margin-left: 1px }");
    let sheets = [
        SheetRef::with_media(&screen, Some("screen")),
        SheetRef::with_media(&print, Some("print")),
        SheetRef::with_media(&narrow, Some("(max-width: 500px)")),
        SheetRef::with_media(&wide, Some("screen and (min-width: 501px)")),
    ];
    let styles = compute(&doc, &sheets, &Viewport::new(800.0, 600.0));
    let p = feather_style::query_selector(&doc, doc.root(), "p")
        .unwrap()
        .unwrap();
    assert_eq!(styles.get(p).color(), GREEN);
    assert_eq!(styles.get(p).margin.left, LengthPercentageAuto::Px(1.0));
    let styles = compute(&doc, &sheets, &Viewport::new(400.0, 600.0));
    assert_eq!(styles.get(p).margin.left, LengthPercentageAuto::Px(9.0));
}

// ----- @supports -----

#[test]
fn supports_rules() {
    let css = "
        @supports (display: grid) { p { color: green } }
        @supports (display: frobnicate) { p { color: red } }
        @supports not (display: frobnicate) { p { margin-left: 1px } }
        @supports (display: flex) and (not (frob: 1)) { p { margin-right: 2px } }
        @supports (frob: 1) or (color: red) { p { margin-top: 3px } }
        @supports selector(:has(a)) { p { margin-bottom: 4px } }
        @supports selector(:frobnicate) { p { margin-bottom: 9px } }
        @supports (--custom: anything) { p { order: 5 } }
        @supports (width: calc(1px + 2%)) { p { z-index: 6 } }
        @supports (transform-frobnicate: rotate(1deg)) { p { z-index: 9 } }
        @supports (display: grid) { @media screen { p { padding-left: 7px } } }";
    let page = page("<p>x</p>", css);
    let p = page.style("p");
    assert_eq!(p.color(), GREEN);
    assert_eq!(p.margin.left, LengthPercentageAuto::Px(1.0));
    assert_eq!(p.margin.right, LengthPercentageAuto::Px(2.0));
    assert_eq!(p.margin.top, LengthPercentageAuto::Px(3.0));
    assert_eq!(p.margin.bottom, LengthPercentageAuto::Px(4.0));
    assert_eq!(p.flex.order, 5);
    assert_eq!(p.layout.z_index, feather_style::ZIndex::Index(6));
    assert_eq!(p.padding.left, LengthPercentage::Px(7.0));
}

// ----- CSS Nesting -----

/// CSS Nesting 1, section 2: the examples of nested rules and what they
/// are equivalent to.
#[test]
fn nesting_examples() {
    // ".foo { color: blue; & > .bar { color: red; } > .baz { color: green; } }"
    // is ".foo { color: blue; } .foo > .bar { color: red; } .foo > .baz {
    // color: green; }"
    let page = page(
        "<div class=foo id=foo><p class=bar>x</p><p class=baz>x</p>
         <div><p class=bar id=deep>x</p></div></div>",
        ".foo { color: blue; & > .bar { color: red; } > .baz { color: green; } }",
    );
    assert_eq!(page.color("#foo"), BLUE);
    assert_eq!(page.color(".bar"), RED);
    assert_eq!(page.color(".baz"), GREEN);
    assert_eq!(page.color("#deep"), BLUE);

    // ".foo { color: blue; &.bar { color: red; } }" is ".foo.bar".
    let page = common::page(
        "<p class=foo id=a>x</p><p class='foo bar' id=b>x</p>",
        ".foo { color: blue; &.bar { color: red; } }",
    );
    assert_eq!(page.color("#a"), BLUE);
    assert_eq!(page.color("#b"), RED);

    // ".foo, .bar { color: blue; + .baz, &.qux { color: red; } }" is
    // ":is(.foo, .bar) + .baz, :is(.foo, .bar).qux".
    let page = common::page(
        "<p class=foo id=a>x</p><p class=baz id=b>x</p><p class='bar qux' id=c>x</p>
         <p class=baz id=d>x</p><p class=baz id=e>x</p>",
        ".foo, .bar { color: blue; + .baz, &.qux { color: red; } }",
    );
    assert_eq!(page.color("#a"), BLUE);
    assert_eq!(page.color("#b"), RED);
    assert_eq!(page.color("#c"), RED);
    assert_eq!(page.color("#d"), RED);
    assert_eq!(page.color("#e"), BLACK);

    // ".foo { color: blue; & .bar & .baz & .qux { color: red; } }" is
    // ".foo .bar .foo .baz .foo .qux".
    let page = common::page(
        "<div class=foo><div class=bar><div class=foo><div class=baz><div class=foo>
         <p class=qux id=q>x</p></div></div></div></div></div><p class=qux id=r>x</p>",
        ".foo { color: blue; & .bar & .baz & .qux { color: red; } }",
    );
    assert_eq!(page.color("#q"), RED);
    assert_eq!(page.color("#r"), BLACK);

    // ".foo { color: blue; & { padding: 2ch; } }" is ".foo { padding: 2ch }".
    let page = common::page(
        "<p class=foo>x</p>",
        ".foo { color: blue; & { padding: 2ch; } }",
    );
    assert_eq!(page.style("p").padding.left, LengthPercentage::Px(16.0));

    // ".foo { color: blue; && { padding: 2ch; } }" is ".foo.foo".
    let page = common::page(
        "<p class=foo>x</p>",
        ".foo { color: blue; && { padding: 2ch; } }",
    );
    assert_eq!(page.style("p").padding.left, LengthPercentage::Px(16.0));

    // ".error, #404 { &:hover > .baz { color: red; } }" - invalid id, but
    // a nested rule with the parent reversed:
    // ".foo { color: red; .parent & { color: blue; } }" is ".parent .foo".
    let page = common::page(
        "<p class=foo id=a>x</p><div class=parent><p class=foo id=b>x</p></div>",
        ".foo { color: red; .parent & { color: blue; } }",
    );
    assert_eq!(page.color("#a"), RED);
    assert_eq!(page.color("#b"), BLUE);

    // ".foo { color: blue; :not(&) { color: red; } }" is ":not(.foo)".
    let page = common::page(
        "<p class=foo id=a>x</p><p id=b>x</p>",
        ".foo { color: blue; :not(&) { color: red; } }",
    );
    assert_eq!(page.color("#a"), BLUE);
    assert_eq!(page.color("#b"), RED);

    // ".foo { color: blue; + .bar + & { color: red; } }" is
    // ".foo + .bar + .foo".
    let page = common::page(
        "<p class=foo id=a>x</p><p class=bar>x</p><p class=foo id=c>x</p>",
        ".foo { color: blue; + .bar + & { color: red; } }",
    );
    assert_eq!(page.color("#a"), BLUE);
    assert_eq!(page.color("#c"), RED);
}

/// CSS Nesting 1, section 2: nesting more than one level, and at-rules
/// inside style rules.
#[test]
fn nesting_levels_and_at_rules() {
    // "figure { margin: 0; > figcaption { background: hsl(0 0% 0% / 50%);
    // > p { font-size: .9rem; } } }"
    let page = page(
        "<figure><figcaption><p id=in>x</p></figcaption><p id=out>x</p></figure>",
        "figure { margin: 0; > figcaption { background: hsl(0 0% 0% / 50%);
                  > p { font-size: .9rem; } } }",
    );
    assert_eq!(
        page.style("figure").margin.left,
        LengthPercentageAuto::Px(0.0)
    );
    assert_eq!(
        page.style("figcaption").background_color(),
        Rgba::new(0, 0, 0, 128)
    );
    assert_close(page.style("#in").font_size(), 14.4);
    assert_close(page.style("#out").font_size(), 16.0);

    // ".foo { display: grid; @media (orientation: landscape) {
    // grid-auto-flow: column; } }": declarations directly in a nested
    // conditional rule apply to the parent's elements.
    let css = ".foo { display: grid;
                 @media (orientation: landscape) { color: green; .bar { color: blue } }
                 @media (orientation: portrait) { color: red }
                 @supports (display: flex) { margin-left: 1px; & > .bar { margin-left: 2px } }
                 @layer low { padding-left: 9px }
                 padding-left: 3px; }";
    let page = common::page("<div class=foo><p class=bar>x</p></div>", css);
    assert_eq!(page.style(".foo").display(), Display::Grid);
    assert_eq!(page.color(".foo"), GREEN);
    assert_eq!(page.color(".bar"), BLUE);
    assert_eq!(
        page.style(".foo").margin.left,
        LengthPercentageAuto::Px(1.0)
    );
    assert_eq!(
        page.style(".bar").margin.left,
        LengthPercentageAuto::Px(2.0)
    );
    assert_eq!(page.style(".foo").padding.left, LengthPercentage::Px(3.0));
}

/// CSS Nesting 1, section 3 and 4: the specificity of `&` is that of
/// `:is()` over the parent's list, and declarations after a nested rule
/// keep their place in the order.
#[test]
fn nesting_specificity_and_order() {
    // "#a, b { & c { color: blue; } } .foo c { color: red; }": the `&`
    // has the specificity of #a even for the `b` branch, so blue wins.
    let page = page(
        "<b class=foo><c>x</c></b>",
        "#a, b { & c { color: blue; } } .foo c { color: red; }",
    );
    assert_eq!(page.color("c"), BLUE);

    // "article { color: green; & { color: blue; } color: red; }": the
    // spec's example of mixing; with equal specificity the last in order
    // wins, and the trailing declaration is after the nested rule.
    let page = common::page(
        "<article>x</article>",
        "article { color: green; & { color: blue; } color: red; }",
    );
    assert_eq!(page.color("article"), RED);

    // At the top level `&` is `:scope`, which is the root element here.
    let page = common::page("<p>x</p>", "& { color: green } & p { margin-left: 1px }");
    assert_eq!(page.color("html"), GREEN);
    assert_eq!(page.style("p").margin.left, LengthPercentageAuto::Px(1.0));
}

//! What HTML brings to the cascade: the user-agent style sheet,
//! presentational attributes, pseudo-elements, and how the result is
//! handed to layout (text nodes, sharing).

mod common;

use common::*;
use feather_dom::NodeKind;
use feather_style::{
    BackgroundImage, BorderCollapse, BorderStyle, Clear, Color, ComputedStyle, Content,
    ContentItem, Cursor, Direction, Display, Float, FontFamily, FontStyle, GenericFamily,
    LengthPercentage as LP, LengthPercentageAuto as LPA, ListStylePosition, ListStyleType, Rgba,
    Size, TextAlign, VerticalAlign, WhiteSpace,
};

fn bare(html: &str) -> Page {
    page(html, "")
}

// ----- the user-agent style sheet (HTML standard, "Rendering") -----

#[test]
fn ua_display() {
    let page = bare(
        "<html><head><title>t</title><style>p{}</style><script>1</script><meta><link>
         <template><p>t</p></template></head>
         <body><div>d</div><p>p</p><span>s</span><ul><li>l</li></ul><pre>x</pre>
         <table><caption>c</caption><colgroup><col></colgroup><thead><tr><th>h</th></tr></thead>
         <tbody><tr><td>d</td></tr></tbody><tfoot><tr><td>f</td></tr></tfoot></table>
         <a>a</a><b>b</b><img><input><button>b</button><textarea></textarea><select></select>
         <article>a</article><section>s</section><nav>n</nav><header>h</header><footer>f</footer>
         <h1>1</h1><blockquote>q</blockquote><hr><form>f</form><details><summary>s</summary>d</details>
         <p hidden id=hid>h</p><noscript>n</noscript><address>a</address><figure>f</figure>
         <dl><dt>t</dt><dd>d</dd></dl><center>c</center><fieldset><legend>l</legend></fieldset>
         <slot>s</slot><dialog>d</dialog><dialog open id=open>d</dialog></body></html>",
    );
    let display = |selector: &str| page.style(selector).display();
    for selector in [
        "head", "title", "style", "script", "meta", "link", "template", "#hid",
    ] {
        assert_eq!(display(selector), Display::None, "{selector}");
    }
    for selector in [
        "html",
        "body",
        "div",
        "p",
        "ul",
        "pre",
        "article",
        "section",
        "nav",
        "header",
        "footer",
        "h1",
        "blockquote",
        "hr",
        "form",
        "details",
        "address",
        "figure",
        "dl",
        "dt",
        "dd",
        "center",
        "fieldset",
        "legend",
        "#open",
    ] {
        assert_eq!(display(selector), Display::Block, "{selector}");
    }
    for selector in ["span", "a", "b", "img", "noscript"] {
        assert_eq!(display(selector), Display::Inline, "{selector}");
    }
    for selector in ["input", "button", "textarea", "select"] {
        assert_eq!(display(selector), Display::InlineBlock, "{selector}");
    }
    assert_eq!(display("li"), Display::ListItem);
    assert_eq!(display("summary"), Display::ListItem);
    assert_eq!(display("table"), Display::Table);
    assert_eq!(display("caption"), Display::TableCaption);
    assert_eq!(display("colgroup"), Display::TableColumnGroup);
    assert_eq!(display("col"), Display::TableColumn);
    assert_eq!(display("thead"), Display::TableHeaderGroup);
    assert_eq!(display("tbody"), Display::TableRowGroup);
    assert_eq!(display("tfoot"), Display::TableFooterGroup);
    assert_eq!(display("tr"), Display::TableRow);
    assert_eq!(display("td"), Display::TableCell);
    assert_eq!(display("th"), Display::TableCell);
    assert_eq!(display("slot"), Display::Contents);
    assert_eq!(display("dialog"), Display::None);
}

#[test]
fn ua_noscript_hidden_when_scripting_enabled() {
    let html = "<!doctype html><body><noscript id=ns>Please enable JS</noscript><p>ok</p></body>";
    let author_css = feather_css::parse_stylesheet("noscript { display: block !important; }");
    let doc = feather_html::parse_document(html);
    let ns = feather_style::query_selector(&doc, doc.root(), "#ns")
        .unwrap()
        .unwrap();

    // Default static viewport (`scripting = false`): `<noscript>` renders normally
    // (UA rule inactive; author rule applies when present, UA inline when absent).
    let off_vp = feather_style::Viewport::new(800.0, 600.0);
    let styles_off = feather_style::compute(&doc, &[], &off_vp);
    assert_eq!(styles_off.get(ns).display(), Display::Inline);

    // Scripting enabled (`scripting = true`): UA `@media (scripting: enabled)`
    // hides `<noscript>` with `display: none !important`, beating even author `!important`.
    let on_vp = feather_style::Viewport::new(800.0, 600.0).with_scripting(true);
    let styles_on = feather_style::compute(
        &doc,
        &[feather_style::SheetRef::new(&author_css)],
        &on_vp,
    );
    assert_eq!(styles_on.get(ns).display(), Display::None);
}

#[test]
fn ua_body_headings_paragraphs() {
    let page = bare(
        "<h1>1</h1><h2>2</h2><h3>3</h3><h4>4</h4><h5>5</h5><h6>6</h6><p>p</p><blockquote>q</blockquote>",
    );
    let body = page.style("body");
    assert_eq!(body.margin.top, LPA::Px(8.0));
    assert_eq!(body.margin.left, LPA::Px(8.0));
    // "h1 { margin-block: 0.67em; font-size: 2.00em; }" and so on.
    for (selector, size, margin) in [
        ("h1", 2.0, 0.67),
        ("h2", 1.5, 0.83),
        ("h3", 1.17, 1.0),
        ("h4", 1.0, 1.33),
        ("h5", 0.83, 1.67),
        ("h6", 0.67, 2.33),
    ] {
        let style = page.style(selector);
        assert_close(style.font_size(), 16.0 * size);
        assert_eq!(style.font.weight, 700, "{selector}");
        assert_close(style.margin.top.resolve(0.0).unwrap(), 16.0 * size * margin);
        assert_close(
            style.margin.bottom.resolve(0.0).unwrap(),
            16.0 * size * margin,
        );
        assert_eq!(style.margin.left, LPA::Px(0.0));
    }
    let p = page.style("p");
    assert_eq!(p.margin.top, LPA::Px(16.0));
    assert_eq!(p.margin.bottom, LPA::Px(16.0));
    assert_eq!(p.margin.left, LPA::Px(0.0));
    let quote = page.style("blockquote");
    assert_eq!(quote.margin.left, LPA::Px(40.0));
    assert_eq!(quote.margin.right, LPA::Px(40.0));
    assert_eq!(quote.margin.top, LPA::Px(16.0));
}

#[test]
fn ua_lists() {
    let page = bare(
        "<ul id=u><li id=l>a<ul id=u2><li>b<ul id=u3><li>c</li></ul></li></ul></li></ul>
         <ol id=o><li>a<ul id=ou><li>x</li></ul><ol id=oo><li>y</li></ol></li></ol>
         <ol type=a id=oa><li type=I id=li>x</li></ol><ul type=square id=sq><li>x</li></ul>
         <dl><dd id=dd>x</dd></dl><menu id=m><li>x</li></menu>",
    );
    let u = page.style("#u");
    assert_eq!(u.padding.left, LP::Px(40.0));
    assert_eq!(u.margin.top, LPA::Px(16.0));
    assert_eq!(u.text.list_style_type, ListStyleType::Disc);
    assert_eq!(page.style("#l").text.list_style_type, ListStyleType::Disc);
    assert_eq!(
        page.style("#l").text.list_style_position,
        ListStylePosition::Outside
    );
    // Nested lists: no vertical margin, and circle then square.
    assert_eq!(page.style("#u2").margin.top, LPA::Px(0.0));
    assert_eq!(
        page.style("#u2").text.list_style_type,
        ListStyleType::Circle
    );
    assert_eq!(
        page.style("#u3").text.list_style_type,
        ListStyleType::Square
    );
    assert_eq!(
        page.style("#o").text.list_style_type,
        ListStyleType::Decimal
    );
    assert_eq!(
        page.style("#ou").text.list_style_type,
        ListStyleType::Circle
    );
    assert_eq!(
        page.style("#oo").text.list_style_type,
        ListStyleType::Decimal
    );
    assert_eq!(
        page.style("#oa").text.list_style_type,
        ListStyleType::LowerAlpha
    );
    assert_eq!(
        page.style("#li").text.list_style_type,
        ListStyleType::UpperRoman
    );
    assert_eq!(
        page.style("#sq").text.list_style_type,
        ListStyleType::Square
    );
    assert_eq!(page.style("#dd").margin.left, LPA::Px(40.0));
    assert_eq!(page.style("#m").padding.left, LP::Px(40.0));
}

#[test]
fn ua_phrasing() {
    let page = bare(
        "<p><b id=b>b</b><strong id=strong>s</strong><i id=i>i</i><em id=em>e</em><u id=u>u</u>
         <s id=s>s</s><del id=del>d</del><ins id=ins>i</ins><small id=small>s</small>
         <big id=big>b</big><sub id=sub>s</sub><sup id=sup>s</sup><code id=code>c</code>
         <kbd id=kbd>k</kbd><cite id=cite>c</cite><mark id=mark>m</mark>
         <a href='/x' id=link>l</a><a id=anchor>a</a><abbr title=t id=abbr>a</abbr><q id=q>q</q></p>
         <pre id=pre>p</pre><address id=addr>a</address><h1><b id=hb>x</b></h1><nobr id=nobr>n</nobr>",
    );
    assert_eq!(page.style("#b").font.weight, 700);
    assert_eq!(page.style("#strong").font.weight, 700);
    // `bolder` inside a bold heading goes up to 900.
    assert_eq!(page.style("#hb").font.weight, 900);
    assert_eq!(page.style("#i").font.style, FontStyle::Italic);
    assert_eq!(page.style("#em").font.style, FontStyle::Italic);
    assert_eq!(page.style("#cite").font.style, FontStyle::Italic);
    assert_eq!(page.style("#addr").font.style, FontStyle::Italic);
    assert!(page.style("#u").paint.text_decoration_line.underline());
    assert!(page.style("#ins").paint.text_decoration_line.underline());
    assert!(page.style("#s").paint.text_decoration_line.line_through());
    assert!(page.style("#del").paint.text_decoration_line.line_through());
    assert_close(page.style("#small").font_size(), 16.0 / 1.2);
    assert_close(page.style("#big").font_size(), 19.2);
    let sub = page.style("#sub");
    assert_eq!(sub.layout.vertical_align, VerticalAlign::Sub);
    assert_close(sub.font_size(), 16.0 / 1.2);
    assert_eq!(
        page.style("#sup").layout.vertical_align,
        VerticalAlign::Super
    );
    let mono = [FontFamily::Generic(GenericFamily::Monospace)];
    assert_eq!(&*page.style("#code").font.family, &mono);
    assert_eq!(&*page.style("#kbd").font.family, &mono);
    assert_eq!(&*page.style("#pre").font.family, &mono);
    assert_eq!(page.style("#pre").text.white_space, WhiteSpace::Pre);
    assert_eq!(page.style("#pre").margin.top, LPA::Px(16.0));
    assert_eq!(page.style("#nobr").text.white_space, WhiteSpace::Nowrap);
    assert_eq!(
        page.style("#mark").background_color(),
        Rgba::rgb(255, 255, 0)
    );
    assert_eq!(page.color("#mark"), BLACK);
    // ":link { color: LinkText }" and ":any-link { text-decoration:
    // underline; cursor: pointer }": only with an href.
    let link = page.style("#link");
    assert_eq!(link.color(), Rgba::rgb(0, 0, 238));
    assert!(link.paint.text_decoration_line.underline());
    assert_eq!(link.text.cursor, Cursor::Pointer);
    let anchor = page.style("#anchor");
    assert_eq!(anchor.color(), BLACK);
    assert!(anchor.paint.text_decoration_line.is_none());
    assert_eq!(anchor.text.cursor, Cursor::Auto);
    assert!(page.style("#abbr").paint.text_decoration_line.underline());
}

#[test]
fn ua_tables_and_rules() {
    let page = bare(
        "<table id=t><tr id=r><th id=h>h</th><td id=d>d</td></tr></table>
         <table style='text-align: left'><tr><th id=h2>h</th></tr></table><hr id=hr>",
    );
    let table = page.style("#t");
    assert_eq!(table.text.border_spacing, (2.0, 2.0));
    assert_eq!(table.text.border_collapse, BorderCollapse::Separate);
    assert_eq!(table.size.box_sizing, feather_style::BoxSizing::BorderBox);
    assert_eq!(page.style("#d").padding.left, LP::Px(1.0));
    assert_eq!(
        page.style("#d").layout.vertical_align,
        VerticalAlign::Middle
    );
    let th = page.style("#h");
    assert_eq!(th.font.weight, 700);
    assert_eq!(th.padding.top, LP::Px(1.0));
    // "a rule ... that matches th elements that have a parent node whose
    // computed value for the 'text-align' property is its initial value,
    // whose declaration block consists of just a single declaration that
    // sets the 'text-align' property to the value 'center'."
    assert_eq!(th.text.text_align, TextAlign::Center);
    assert_eq!(page.style("#h2").text.text_align, TextAlign::Left);
    assert_eq!(page.style("#d").text.text_align, TextAlign::Start);
    // "hr { color: gray; border-style: inset; border-width: 1px;
    // margin-block: 0.5em; margin-inline: auto; overflow: hidden; }"
    let hr = page.style("#hr");
    assert_eq!(hr.color(), Rgba::rgb(128, 128, 128));
    assert_eq!(hr.border.top.style, BorderStyle::Inset);
    assert_eq!(hr.border.top.width, 1.0);
    assert_eq!(hr.margin.top, LPA::Px(8.0));
    assert_eq!(hr.margin.left, LPA::Auto);
    assert_eq!(hr.margin.right, LPA::Auto);
}

/// HTML, "Bidirectional text": `[dir]` sets `direction`, and the logical
/// margins and paddings of the sheet follow it.
#[test]
fn ua_direction() {
    let page = bare(
        "<div dir=rtl id=r><ul id=u><li>x</li></ul><blockquote id=q>q</blockquote>
         <p dir=ltr id=l>x</p><li id=li style='text-align: start'>x</li></div>
         <ul id=plain><li id=pli>x</li></ul><p dir=auto id=auto>\u{5e9}\u{5dc}\u{5d5}\u{5dd}</p>
         <p dir=auto id=auto2>hello</p>",
    );
    assert_eq!(page.style("#r").text.direction, Direction::Rtl);
    let list = page.style("#u");
    assert_eq!(list.text.direction, Direction::Rtl);
    assert_eq!(list.padding.right, LP::Px(40.0));
    assert_eq!(list.padding.left, LP::Px(0.0));
    assert_eq!(page.style("#q").margin.left, LPA::Px(40.0));
    assert_eq!(page.style("#l").text.direction, Direction::Ltr);
    assert_eq!(page.style("#plain").padding.left, LP::Px(40.0));
    // "li { text-align: match-parent }": the parent's start is a side.
    assert_eq!(page.style("#pli").text.text_align, TextAlign::Left);
    assert_eq!(page.style("#u li").text.text_align, TextAlign::Right);
    assert_eq!(page.style("#auto").text.direction, Direction::Rtl);
    assert_eq!(page.style("#auto2").text.direction, Direction::Ltr);
}

/// The rules that apply "in quirks mode" only.
#[test]
fn ua_quirks() {
    let html =
        "<body style='font-size: 30px; font-weight: bold'><table id=t><tr><td>x</td></tr></table>
                <form id=f>x</form></body>";
    let quirks = page_at(html, &[""], 800.0, 600.0);
    let table = quirks.style("#t");
    assert_close(table.font_size(), 16.0);
    assert_eq!(table.font.weight, 400);
    assert_eq!(quirks.style("#f").margin.bottom, LPA::Px(30.0));
    let standard = bare(html);
    assert_close(standard.style("#t").font_size(), 30.0);
    assert_eq!(standard.style("#t").font.weight, 700);
    assert_eq!(standard.style("#f").margin.bottom, LPA::Px(0.0));
}

// ----- presentational attributes -----

#[test]
fn hints_font_and_body() {
    let page = bare(
        "<body bgcolor=#ffcc00 text=navy marginwidth=20 marginheight=5 background=bg.png>
         <font color=red size=5 face='Arial, sans-serif' id=a>x</font>
         <font size=+2 id=b>x</font><font size=-1 id=c>x</font><font size=99 id=d>x</font>
         <font color=chucknorris id=e>x</font><font size=huge id=f>x</font></body>",
    );
    let body = page.style("body");
    assert_eq!(body.background_color(), Rgba::rgb(0xff, 0xcc, 0));
    assert_eq!(body.color(), Rgba::rgb(0, 0, 128));
    assert_eq!(body.margin.left, LPA::Px(20.0));
    assert_eq!(body.margin.right, LPA::Px(20.0));
    assert_eq!(body.margin.top, LPA::Px(5.0));
    assert_eq!(body.margin.bottom, LPA::Px(5.0));
    assert_eq!(
        body.paint.background_image,
        BackgroundImage::Url("bg.png".into())
    );
    let a = page.style("#a");
    assert_eq!(a.color(), RED);
    // size=5 is x-large.
    assert_close(a.font_size(), 24.0);
    assert_eq!(
        &*a.font.family,
        &[
            FontFamily::Named("Arial".into()),
            FontFamily::Generic(GenericFamily::SansSerif)
        ]
    );
    // +2 is 5 again; -1 is 2, small; 99 is clamped to 7, xxx-large.
    assert_close(page.style("#b").font_size(), 24.0);
    assert_close(page.style("#c").font_size(), 16.0 * 8.0 / 9.0);
    assert_close(page.style("#d").font_size(), 48.0);
    // The legacy colour parser makes a colour of anything.
    assert_eq!(page.color("#e"), Rgba::rgb(0xc0, 0, 0));
    assert_close(page.style("#f").font_size(), 16.0);
}

#[test]
fn hints_tables() {
    let page = bare(
        "<table id=t border=2 cellpadding=5 cellspacing=3 width=50% height=100 bgcolor=silver bordercolor=red>
           <tr id=r bgcolor=yellow height=30><td id=d width=120 height=40 align=center valign=top nowrap>x</td>
           <th id=h align=right>h</th><td id=z width=0>z</td></tr></table>
         <table id=b border><tr><td id=bd>x</td></tr></table>
         <table id=zero border=0 width=0 align=center><tr><td id=zd bgcolor=#00f>x</td></tr></table>
         <table id=fl align=right><caption align=bottom id=cap>c</caption><col width=40 id=col></table>",
    );
    let table = page.style("#t");
    assert_eq!(table.size.width, Size::Percent(50.0));
    assert_eq!(table.size.height, Size::Px(100.0));
    assert_eq!(table.background_color(), Rgba::rgb(192, 192, 192));
    assert_eq!(table.text.border_spacing, (3.0, 3.0));
    assert_eq!(table.border.top.width, 2.0);
    assert_eq!(table.border.top.style, BorderStyle::Outset);
    assert_eq!(table.border.left.color, Color::Rgba(RED));
    let row = page.style("#r");
    assert_eq!(row.background_color(), Rgba::rgb(255, 255, 0));
    assert_eq!(row.size.height, Size::Px(30.0));
    let cell = page.style("#d");
    assert_eq!(cell.size.width, Size::Px(120.0));
    assert_eq!(cell.size.height, Size::Px(40.0));
    assert_eq!(cell.padding.left, LP::Px(5.0));
    assert_eq!(cell.padding.top, LP::Px(5.0));
    assert_eq!(cell.border.top.width, 1.0);
    assert_eq!(cell.border.top.style, BorderStyle::Inset);
    assert_eq!(cell.text.text_align, TextAlign::Center);
    assert_eq!(cell.layout.vertical_align, VerticalAlign::Top);
    assert_eq!(cell.text.white_space, WhiteSpace::Nowrap);
    assert_eq!(page.style("#h").text.text_align, TextAlign::Right);
    // "ignoring zero".
    assert_eq!(page.style("#z").size.width, Size::Auto);
    // `border` without a number is 1.
    assert_eq!(page.style("#b").border.top.width, 1.0);
    assert_eq!(page.style("#bd").border.top.width, 1.0);
    // border=0: no border on the table or its cells.
    assert_eq!(page.style("#zero").border.top.width, 0.0);
    assert_eq!(page.style("#zd").border.top.width, 0.0);
    assert_eq!(page.style("#zd").background_color(), BLUE);
    assert_eq!(page.style("#zero").size.width, Size::Auto);
    assert_eq!(page.style("#zero").margin.left, LPA::Auto);
    assert_eq!(page.style("#zero").margin.right, LPA::Auto);
    assert_eq!(page.style("#fl").layout.float, Float::Right);
    assert_eq!(
        page.style("#cap").text.caption_side,
        feather_style::CaptionSide::Bottom
    );
    assert_eq!(page.style("#col").size.width, Size::Px(40.0));
}

#[test]
fn hints_images_and_rules() {
    let page = bare(
        "<img id=i width=100 height=50 hspace=4 vspace=2 border=3 align=right>
         <img id=p width=50% height=20><img id=bad width=abc height=-5>
         <iframe id=f width=300 height=150 frameborder=0></iframe><video id=v width=320 height=240></video>
         <canvas id=c width=200 height=100></canvas><input type=image width=20 height=10 id=in>
         <input type=text width=20 id=text>
         <hr id=h1 size=10 width=50% color=red><hr id=h2 size=10><hr id=h3 size=1><hr id=h4 noshade size=6 align=left>
         <div align=center id=dc>x</div><div align=right id=dr>x</div><p align=justify id=pj>x</p>
         <h2 align=center id=hc>x</h2><center id=cen>x</center><br clear=all id=br>
         <pre wrap id=pw>x</pre><span hidden id=hid>x</span>",
    );
    let img = page.style("#i");
    assert_eq!(img.size.width, Size::Px(100.0));
    assert_eq!(img.size.height, Size::Px(50.0));
    assert!(img.size.aspect_ratio.auto);
    assert_eq!(img.size.aspect_ratio.ratio, Some(2.0));
    assert_eq!(img.margin.left, LPA::Px(4.0));
    assert_eq!(img.margin.top, LPA::Px(2.0));
    assert_eq!(img.border.top.width, 3.0);
    assert_eq!(img.border.top.style, BorderStyle::Solid);
    assert_eq!(img.layout.float, Float::Right);
    let percent = page.style("#p");
    assert_eq!(percent.size.width, Size::Percent(50.0));
    assert_eq!(percent.size.aspect_ratio.ratio, None);
    assert_eq!(page.style("#bad").size.width, Size::Auto);
    assert_eq!(page.style("#bad").size.height, Size::Auto);
    let frame = page.style("#f");
    assert_eq!(frame.size.width, Size::Px(300.0));
    assert_eq!(frame.border.top.width, 0.0);
    assert_eq!(
        bare("<iframe></iframe>").style("iframe").border.top.width,
        2.0
    );
    assert_eq!(
        page.style("#v").size.aspect_ratio.ratio,
        Some(320.0 / 240.0)
    );
    assert_eq!(page.style("#c").size.width, Size::Auto);
    assert_eq!(page.style("#c").size.aspect_ratio.ratio, Some(2.0));
    assert_eq!(page.style("#in").size.width, Size::Px(20.0));
    assert_eq!(page.style("#text").size.width, Size::Auto);

    // "If an hr element has either a color attribute or a noshade
    // attribute, and furthermore also has a size attribute ... the parsed
    // value divided by two as a pixel length for ... 'border-*-width'".
    let hr = page.style("#h1");
    assert_eq!(hr.color(), RED);
    assert_eq!(hr.border.top.width, 5.0);
    assert_eq!(hr.border.top.style, BorderStyle::Solid);
    assert_eq!(hr.size.width, Size::Percent(50.0));
    // "otherwise, if the parsed value is greater than one, then ... the
    // parsed value minus two as a pixel length for ... 'height'".
    assert_eq!(page.style("#h2").size.height, Size::Px(8.0));
    assert_eq!(page.style("#h2").border.top.width, 1.0);
    // "if the parsed value is one ... 'border-bottom-width' to 0".
    assert_eq!(page.style("#h3").border.bottom.width, 0.0);
    assert_eq!(page.style("#h3").border.top.width, 1.0);
    let left = page.style("#h4");
    assert_eq!(left.border.top.width, 3.0);
    assert_eq!(left.margin.left, LPA::Px(0.0));
    assert_eq!(left.margin.right, LPA::Auto);

    assert_eq!(page.style("#dc").text.text_align, TextAlign::Center);
    assert_eq!(page.style("#dr").text.text_align, TextAlign::Right);
    assert_eq!(page.style("#pj").text.text_align, TextAlign::Justify);
    assert_eq!(page.style("#hc").text.text_align, TextAlign::Center);
    assert_eq!(page.style("#cen").text.text_align, TextAlign::Center);
    assert_eq!(page.style("#br").layout.clear, Clear::Both);
    assert_eq!(page.style("#pw").text.white_space, WhiteSpace::PreWrap);
    assert_eq!(page.style("#hid").display(), Display::None);
}

/// Hints sit between the user-agent sheet and the author's rules.
#[test]
fn hints_in_the_cascade() {
    let page = page(
        "<table width=300 id=a><tr><td>x</td></tr></table><img width=10 id=b><p hidden id=c>x</p>
         <img width=10 id=d style='width: 30px'>",
        "table { width: 200px } * { height: 7px } [hidden] { display: block }",
    );
    assert_eq!(page.style("#a").size.width, Size::Px(200.0));
    assert_eq!(page.style("#b").size.width, Size::Px(10.0));
    assert_eq!(page.style("#b").size.height, Size::Px(7.0));
    assert_eq!(page.style("#c").display(), Display::Block);
    assert_eq!(page.style("#d").size.width, Size::Px(30.0));
}

// ----- pseudo-elements -----

#[test]
fn before_and_after() {
    let page = page(
        "<p id=a title='T'>x</p><p id=b>x</p><p id=c>x</p><p id=d>x</p><q id=q>x</q><p id=e>x</p>",
        "p { color: green; font-size: 20px }
         #a::before { content: 'pre'; color: red; margin-right: 1em }
         #a::after { content: ' (' attr(title) ') ' url(i.png) }
         #b::before { content: none; color: red }
         #c::before { color: red }
         #c:after { content: ''; display: block }
         #d::before { content: 'x'; display: none }
         #d::after { content: normal }
         #e::before { content: counter(item) '. ' }
         #e::first-line { color: red } #e::marker { color: red } #e::selection { color: red }",
    );
    let a = page.node("#a");
    let before = page.styles.before(a).expect("#a::before");
    assert_eq!(
        before.paint.content,
        Content::Items([ContentItem::Text("pre".into())].into())
    );
    assert_eq!(before.color(), RED);
    // It inherits from its element, and its em is its own font size.
    assert_close(before.font_size(), 20.0);
    assert_eq!(before.margin.right, LPA::Px(20.0));
    assert_eq!(before.display(), Display::Inline);
    let after = page.styles.after(a).expect("#a::after");
    assert_eq!(after.color(), GREEN);
    assert_eq!(
        after.paint.content,
        Content::Items(
            [
                ContentItem::Text(" (".into()),
                ContentItem::Text("T".into()),
                ContentItem::Text(") ".into()),
                ContentItem::Image("i.png".into()),
            ]
            .into()
        )
    );
    // The element's own style has no content.
    assert_eq!(page.style("#a").paint.content, Content::Normal);
    // No box: content none, content missing, display none.
    let b = page.node("#b");
    assert!(page.styles.before(b).is_none() && page.styles.after(b).is_none());
    let c = page.node("#c");
    assert!(page.styles.before(c).is_none());
    // An empty string still makes a box (the single-colon spelling too).
    let c_after = page.styles.after(c).expect("#c::after");
    assert_eq!(c_after.display(), Display::Block);
    let d = page.node("#d");
    assert!(page.styles.before(d).is_none() && page.styles.after(d).is_none());
    // The user-agent sheet's quotes.
    let q = page.node("#q");
    assert_eq!(
        page.styles.before(q).unwrap().paint.content,
        Content::Items([ContentItem::OpenQuote].into())
    );
    assert_eq!(
        page.styles.after(q).unwrap().paint.content,
        Content::Items([ContentItem::CloseQuote].into())
    );
    let e = page.node("#e");
    assert!(matches!(
        &page.styles.before(e).unwrap().paint.content,
        Content::Items(items) if matches!(&items[0], ContentItem::Counter { name, .. } if &**name == "item")
    ));
    // Other pseudo-elements do not leak onto the element.
    assert_eq!(page.color("#e"), GREEN);
    assert_eq!(page.styles.stats().pseudo_elements, 6);
}

/// `attr()` reads the element the pseudo-element belongs to, even when
/// two elements match exactly the same rules.
#[test]
fn attr_is_per_element() {
    let page = page(
        "<a href='/one' class=l>x</a><a href='/two' class=l>x</a><a class=l>x</a>",
        ".l::after { content: attr(href) }",
    );
    let nodes = feather_style::query_selector_all(&page.doc, page.doc.root(), ".l").unwrap();
    let text = |index: usize| match &page.styles.after(nodes[index]).unwrap().paint.content {
        Content::Items(items) => match &items[0] {
            ContentItem::Text(text) => text.to_string(),
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    };
    assert_eq!(text(0), "/one");
    assert_eq!(text(1), "/two");
    assert_eq!(text(2), "");
}

// ----- what layout gets -----

/// A text node has its parent's inherited properties and the initial
/// value of the others.
#[test]
fn text_nodes() {
    let page = page(
        "<p id=p>hello <b>bold</b><!-- c --></p>",
        "p { color: green; font-size: 20px; margin: 5px; border: 1px solid; white-space: pre;
             display: flex; background: red; --x: 1 }",
    );
    let p = page.node("#p");
    let children: Vec<_> = page.doc.children(p).collect();
    let text = children[0];
    assert_eq!(page.doc.kind(text), NodeKind::Text);
    let style = page.styles.get(text);
    assert_eq!(style.color(), GREEN);
    assert_close(style.font_size(), 20.0);
    assert_eq!(style.text.white_space, WhiteSpace::Pre);
    assert_eq!(style.display(), Display::Inline);
    assert_eq!(style.margin.left, LPA::Px(0.0));
    assert_eq!(style.border.top.width, 0.0);
    assert_eq!(style.background_color(), Rgba::TRANSPARENT);
    assert_eq!(
        page.styles.custom_property(text, "--x").as_deref(),
        Some("1")
    );
    // The same as what an anonymous box would get.
    let anonymous = ComputedStyle::inherit_from(page.styles.get(p));
    assert!(style.ptr_eq(&anonymous));
    // Comments and the document have no style of their own.
    let comment = children[2];
    assert_eq!(page.doc.kind(comment), NodeKind::Comment);
    assert!(page.styles.try_get(comment).is_none());
    assert!(page.styles.try_get(page.doc.root()).is_none());
    assert!(page.styles.get(comment).ptr_eq(&ComputedStyle::initial()));
    assert!(page.styles.try_get(text).is_some());
    let stats = page.styles.stats();
    assert_eq!(stats.text_nodes, 2);
    // html, head, body, p, b.
    assert_eq!(stats.elements, 5);
}

/// Equal styles are one entry, and unchanged groups are one allocation.
#[test]
fn styles_are_shared() {
    let mut html = String::from("<ul>");
    for index in 0..500 {
        html.push_str(&format!(
            "<li class=item><a href='/{index}'>link {index}</a> <span>text</span></li>"
        ));
    }
    html.push_str("</ul><p id=first>one</p><p id=second>two</p><div id=other>three</div>");
    let page = page(
        &html,
        ".item { padding: 2px } a { color: red } span { font-weight: bold }",
    );
    let items = feather_style::query_selector_all(&page.doc, page.doc.root(), "li").unwrap();
    assert_eq!(items.len(), 500);
    let first = page.styles.id(items[0]).unwrap();
    assert!(
        items
            .iter()
            .all(|item| page.styles.id(*item) == Some(first))
    );
    // 1,500 elements and their text, and a handful of distinct styles.
    let stats = page.styles.stats();
    assert!(stats.elements > 1500);
    assert!(stats.unique_styles < 20, "{}", stats.unique_styles);
    assert_eq!(page.styles.unique().len(), stats.unique_styles);
    assert!(stats.shared_from_cache > 1400);
    // Equal styles are the same allocations.
    assert!(page.style("#first").ptr_eq(page.style("#second")));
    // Different elements with the same values share too: `div` and `p`
    // differ in margin only.
    let p = page.style("#first");
    let div = page.style("#other");
    assert!(!p.ptr_eq(div));
    assert!(std::sync::Arc::ptr_eq(&p.font, &div.font));
    assert!(std::sync::Arc::ptr_eq(&p.layout, &div.layout));
    assert!(std::sync::Arc::ptr_eq(&p.border, &div.border));
    assert!(!std::sync::Arc::ptr_eq(&p.margin, &div.margin));
    // Groups nobody touched are the initial style's.
    let initial = ComputedStyle::initial();
    assert!(std::sync::Arc::ptr_eq(&p.flex, &initial.flex));
    assert!(std::sync::Arc::ptr_eq(&p.paint, &initial.paint));
    // The memory report adds up, and is small.
    let memory = page.styles.memory();
    assert_eq!(
        memory.total(),
        memory.node_table
            + memory.styles
            + memory.groups
            + memory.pseudo_table
            + memory.custom_properties
    );
    assert_eq!(memory.custom_properties, 0);
    let per_element = page.styles.bytes_per_element();
    assert!(per_element > 4.0 && per_element < 40.0, "{per_element}");
}

/// Styles from two documents are independent, and the same input gives
/// the same result.
#[test]
fn compute_is_repeatable() {
    let html = "<div class=a><p>x</p><p style='color: red'>y</p></div>";
    let css = ".a { --gap: 4px; margin: var(--gap) } p + p { font-size: 2em }";
    let first = page(html, css);
    let second = page(html, css);
    for selector in ["html", "body", "div", "p", "p + p"] {
        assert_eq!(first.style(selector), second.style(selector), "{selector}");
    }
    assert_eq!(
        first.styles.stats().unique_styles,
        second.styles.stats().unique_styles
    );
    assert_eq!(first.styles.memory(), second.styles.memory());
    assert_eq!(first.styles.viewport().width, 800.0);
}

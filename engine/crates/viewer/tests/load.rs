//! Loads a small site from a server inside the test: every crate between the
//! socket and the parsed stylesheets takes part.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;

use feather_dom::atom;
use feather_encoding::Source;
use feather_viewer::{
    SheetSource, Slant, Syntax, decode_css, elements, load, pseudo_attributes, text_content, title,
};

/// A real PNG file, three pixels by two, made once by the drawing layer.
fn png() -> &'static [u8] {
    static PNG: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    PNG.get_or_init(|| {
        let mut surface = feather_gfx::Surface::new(3, 2, 1.0).unwrap();
        surface.clear(feather_gfx::Color::rgb(0, 128, 0)).unwrap();
        let file = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("three-by-two.png");
        surface.save_png(&file).unwrap();
        std::fs::read(file).unwrap()
    })
}

/// A real 1200 by 900 PNG file (4.12 MB uncompressed RGBA), made once by the
/// drawing layer.
fn large_png() -> &'static [u8] {
    static LARGE_PNG: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    LARGE_PNG.get_or_init(|| {
        let mut surface = feather_gfx::Surface::new(1200, 900, 1.0).unwrap();
        surface.clear(feather_gfx::Color::rgb(20, 140, 220)).unwrap();
        let file = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("large-1200x900.png");
        surface.save_png(&file).unwrap();
        std::fs::read(file).unwrap()
    })
}

fn serve() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            thread::spawn(move || answer(stream));
        }
    });
    origin
}

fn answer(mut stream: TcpStream) {
    let mut request = Vec::new();
    let mut buffer = [0u8; 1024];
    while !request.windows(4).any(|window| window == b"\r\n\r\n") {
        match stream.read(&mut buffer) {
            Ok(0) | Err(_) => return,
            Ok(read) => request.extend_from_slice(&buffer[..read]),
        }
    }
    let request = String::from_utf8_lossy(&request).into_owned();
    let path = request.split_whitespace().nth(1).unwrap_or("/");
    let (status, kind, body): (&str, &str, Vec<u8>) = match path {
        // ISO-8859-2, declared only by <meta>: 0xB1 is U+0105.
        "/page" => (
            "200 OK",
            "text/html",
            b"<!doctype html><meta charset=iso-8859-2><title> Za\xBF\xF3\xB3\xE6\n g\xEA\xB6l\xB1 </title>\
              <base href='/assets/'>\
              <link rel=stylesheet href='site.css'>\
              <link rel='alternate stylesheet' href='other.css'>\
              <link rel=STYLESHEET href='missing.css' media=print>\
              <link rel=icon href='icon.png'>\
              <style>p { color: red } @media print { p { display: none } }</style>\
              <p>text<template><style>b{}</style></template>"
                .to_vec(),
        ),
        "/assets/site.css" => (
            "200 OK",
            "text/css",
            b"@charset \"iso-8859-2\";\nbody::before { content: \"\xB1\" } a { color: blue } h1 {}".to_vec(),
        ),
        // XHTML, served as such: read by the XML parser. The same bytes at
        // /as-html are read by the HTML parser.
        "/page.xht" | "/as-html" => (
            "200 OK",
            if path == "/as-html" { "text/html" } else { "application/xhtml+xml" },
            b"<?xml version=\"1.0\" encoding=\"iso-8859-2\"?>\n\
              <?xml-stylesheet href=\"assets/site.css\" media=\"screen &amp; (min-width: 1px)\"?>\n\
              <?xml-stylesheet href='other.css' alternate='yes'?>\n\
              <?xml-stylesheet href=\"transform.xsl\" type=\"text/xsl\"?>\n\
              <html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>g\xEA\xB6l\xB1</title>\n\
              <style><![CDATA[ p > b { color: red } ]]></style></head>\n\
              <body><div/><p>after</p></body></html>"
                .to_vec(),
        ),
        "/broken.xht" => (
            "200 OK",
            "application/xhtml+xml; charset=utf-8",
            b"<html xmlns=\"http://www.w3.org/1999/xhtml\"><body><p>one</p><p>two</body></html>"
                .to_vec(),
        ),
        "/fonts-page" => (
            "200 OK",
            "text/html; charset=utf-8",
            "<!doctype html><link rel=stylesheet href=/assets/fonts.css>\
             <style>@font-face { font-family: Second; font-weight: bold; \
                    src: url(gone.ttf), url(old.eot) format('embedded-opentype'), url(/assets/f/test.ttf#x) }\
                    @font-face { font-family: Greek; src: url(/assets/f/greek.ttf); unicode-range: U+0370-03FF }\
                    @font-face { font-family: Dash; src: url(/assets/f/dash.ttf); unicode-range: U+2010-2015 }\
                    @font-face { font-family: Lost; src: local(Lost), url(lost.ttf) }</style>\
             <p>text \u{2014} and more"
                .as_bytes()
                .to_vec(),
        ),
        // The address in it is relative to the stylesheet, not to the page.
        "/assets/fonts.css" => (
            "200 OK",
            "text/css",
            b"@font-face { font-family: First; src: url(f/test.ttf) format('truetype'); font-style: italic }".to_vec(),
        ),
        "/pictures" => (
            "200 OK",
            "text/html; charset=utf-8",
            b"<!doctype html><base href=/assets/>              <style>body { background: url(bg.png) } li { list-style-image: url(\"/assets/bg.png\") }                     p::before { content: url(missing.png) \"x\" }</style>              <img src=img.png><img src=' img.png '><img src=broken.png><img src=''><img>              <input type=image src=img.png><input type=text src=never.png>              <object data=/assets/bg.png></object><ul><li>a</ul><p>t"
                .to_vec(),
        ),
        "/assets/img.png" | "/assets/bg.png" => ("200 OK", "image/png", png().to_vec()),
        "/assets/large.png" | "/assets/hidden.png" | "/assets/invisible.png" => {
            ("200 OK", "image/png", large_png().to_vec())
        }
        "/scaled-images" => (
            "200 OK",
            "text/html; charset=utf-8",
            b"<!doctype html><style>body { margin: 0 }</style>\
              <img src=/assets/large.png style='display: block; width: 120px; height: 90px'>\
              <img src=/assets/hidden.png style='display: none'>\
              <img src=/assets/invisible.png style='visibility: hidden; width: 120px; height: 90px'>"
                .to_vec(),
        ),
        "/assets/broken.png" => ("200 OK", "image/png", b"not a picture".to_vec()),
        "/imports" => (
            "200 OK",
            "text/html",
            b"<!doctype html><base href=/assets/>\
              <link rel=stylesheet href=a.css media=screen>\
              <style>@import \"b.css\" print; @import url(/assets/a.css); p {}</style><p>x</p>"
                .to_vec(),
        ),
        // Imports a sheet in a folder, itself, and a sheet that is not there.
        "/assets/a.css" => (
            "200 OK",
            "text/css",
            b"@import url(sub/c.css); @import \"a.css\"; @import url(missing.css) screen; p { margin-top: 5px }".to_vec(),
        ),
        // Imports the sheet that imported it, and one into a layer.
        "/assets/sub/c.css" => (
            "200 OK",
            "text/css",
            b"@import \"../a.css\"; @import url(d.css) layer(base); p { margin-right: 2px } c2 {}".to_vec(),
        ),
        "/assets/sub/d.css" => ("200 OK", "text/css", b"p { margin-left: 1px; margin-right: 1px } d2 {} d3 {}".to_vec()),
        "/assets/b.css" => ("200 OK", "text/css", b"p { padding-left: 9px }".to_vec()),
        "/assets/f/test.ttf" => ("200 OK", "font/ttf", b"not really a font".to_vec()),
        "/assets/f/dash.ttf" => ("200 OK", "font/ttf", b"dashes".to_vec()),
        "/moved" => ("302 Found\r\nLocation: /page", "text/plain", Vec::new()),
        _ => ("404 Not Found", "text/plain", b"nothing here".to_vec()),
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&body);
}

#[test]
fn a_page_with_its_stylesheets() {
    let origin = serve();
    let client = feather_net::Client::new("FeatherViewerTest/1.0").unwrap();
    let page = load(&client, &format!("{origin}/moved#top")).unwrap();

    assert_eq!(page.status, 200);
    assert_eq!(page.url.href(), format!("{origin}/page"));
    assert_eq!(page.base.href(), format!("{origin}/assets/"));
    assert_eq!(page.encoding.encoding.name(), "ISO-8859-2");
    assert_eq!(
        title(&page.document).as_deref(),
        Some("Za\u{17c}\u{f3}\u{142}\u{107} g\u{119}\u{15b}l\u{105}")
    );

    // In document order: the linked sheet, then the <style>. The alternate
    // sheet and the icon are not stylesheets to apply; the <style> inside
    // <template> is not part of the document.
    assert_eq!(page.sheets.len(), 2);
    assert_eq!(
        page.sheets[0].source,
        SheetSource::Linked(format!("{origin}/assets/site.css"))
    );
    // @charset is an at-rule to the syntax-level parser, plus the three real rules.
    assert_eq!(page.sheets[0].sheet.rules.len(), 4);
    assert_eq!(page.sheets[1].source, SheetSource::Inline);
    assert_eq!(page.sheets[1].sheet.rules.len(), 2);

    assert_eq!(page.failed.len(), 1);
    assert_eq!(page.failed[0].0, "missing.css");
    assert!(page.failed[0].1.contains("404"), "{}", page.failed[0].1);
}

#[test]
fn xhtml_is_read_by_the_xml_parser() {
    let origin = serve();
    let client = feather_net::Client::new("FeatherViewerTest/1.0").unwrap();
    let page = load(&client, &format!("{origin}/page.xht")).unwrap();
    let document = &page.document;

    assert_eq!(page.syntax, Syntax::Xml);
    assert_eq!(page.xml_error, None);
    assert_eq!(page.encoding.encoding.name(), "ISO-8859-2");
    assert_eq!(page.encoding.source, Source::XmlDeclaration);
    assert_eq!(title(document).as_deref(), Some("g\u{119}\u{15b}l\u{105}"));

    // The stylesheet instruction comes first; the alternate one and the
    // one that is not CSS are left alone. The CDATA markers are not part
    // of the style sheet's text.
    assert_eq!(page.sheets.len(), 2, "{:?}", page.failed);
    assert_eq!(
        page.sheets[0].source,
        SheetSource::Linked(format!("{origin}/assets/site.css"))
    );
    assert_eq!(
        page.sheets[0].media.as_deref(),
        Some("screen & (min-width: 1px)")
    );
    assert_eq!(page.sheets[1].source, SheetSource::Inline);
    assert_eq!(page.sheets[1].sheet.rules.len(), 1);
    assert!(page.failed.is_empty(), "{:?}", page.failed);

    // <div/> is a complete element in XML, so <p> is its sibling.
    let named = |name| elements(document).find(|&node| document.is_html_element(node, name));
    let (div, p) = (named(atom::DIV).unwrap(), named(atom::P).unwrap());
    assert_eq!(document.next_sibling(div), Some(p));

    // The same bytes sent as text/html: <div/> stays open, and the
    // CDATA markers end up in the style sheet.
    let page = load(&client, &format!("{origin}/as-html")).unwrap();
    let document = &page.document;
    assert_eq!(page.syntax, Syntax::Html);
    let named = |name| elements(document).find(|&node| document.is_html_element(node, name));
    let (div, p) = (named(atom::DIV).unwrap(), named(atom::P).unwrap());
    assert_eq!(document.parent(p), Some(div));
}

#[test]
fn fonts_the_page_brings() {
    let origin = serve();
    let client = feather_net::Client::new("FeatherViewerTest/1.0").unwrap();
    let page = load(&client, &format!("{origin}/fonts-page")).unwrap();

    let fonts: Vec<(&str, u16, Slant, &str, &[u8])> = page
        .fonts
        .iter()
        .map(|font| {
            (
                font.family.as_str(),
                font.weight,
                font.slant,
                font.url.strip_prefix(origin.as_str()).unwrap(),
                &*font.bytes,
            )
        })
        .collect();
    let file: &[u8] = b"not really a font";
    assert_eq!(
        fonts,
        [
            // From the linked sheet, resolved against the sheet.
            ("First", 400, Slant::Italic, "/assets/f/test.ttf", file),
            // The first source is missing and the second is in a format
            // the engine cannot read, so the third is taken.
            ("Second", 700, Slant::Normal, "/assets/f/test.ttf", file),
            // The page has a dash; it has no Greek, so that file is
            // never asked for (it does not exist and is not reported).
            (
                "Dash",
                400,
                Slant::Normal,
                "/assets/f/dash.ttf",
                &b"dashes"[..]
            ),
        ]
    );
    // One file named by two rules is held once.
    assert!(std::sync::Arc::ptr_eq(
        &page.fonts[0].bytes,
        &page.fonts[1].bytes
    ));

    let failed: Vec<&str> = page.failed.iter().map(|(href, _)| href.as_str()).collect();
    assert_eq!(failed, ["gone.ttf", "lost.ttf"], "{:?}", page.failed);
}

#[test]
fn imported_stylesheets_come_first() {
    let origin = serve();
    let client = feather_net::Client::new("FeatherViewerTest/1.0").unwrap();
    let page = load(&client, &format!("{origin}/imports")).unwrap();

    let linked = |path: &str| SheetSource::Linked(format!("{origin}{path}"));
    let imported = |path: &str| SheetSource::Imported(format!("{origin}{path}"));
    let sources: Vec<&SheetSource> = page.sheets.iter().map(|sheet| &sheet.source).collect();
    assert_eq!(
        sources,
        [
            // The <link>: what a.css imports, innermost first, then a.css.
            // Addresses are relative to the sheet that names them, and a
            // sheet met again on the way down is not taken twice.
            &imported("/assets/sub/d.css"),
            &imported("/assets/sub/c.css"),
            &linked("/assets/a.css"),
            // The <style>: its two imports, the second with all of its
            // own again, then the element's own rules.
            &imported("/assets/b.css"),
            &imported("/assets/sub/d.css"),
            &imported("/assets/sub/c.css"),
            &imported("/assets/a.css"),
            &SheetSource::Inline,
        ]
    );
    let rules: Vec<usize> = page
        .sheets
        .iter()
        .map(|sheet| sheet.sheet.rules.len())
        .collect();
    // Counting the @import rules themselves, which are rules to the parser.
    assert_eq!(rules, [3, 4, 4, 1, 3, 4, 4, 3]);

    // What each sheet depends on.
    let d = &page.sheets[0];
    assert_eq!(d.media, None);
    assert_eq!(d.inherited_media, ["screen"]);
    assert_eq!(d.layer.as_deref(), Some("base"));
    let a = &page.sheets[2];
    assert_eq!(a.media.as_deref(), Some("screen"));
    assert!(a.inherited_media.is_empty());
    assert_eq!(a.layer, None);
    let b = &page.sheets[3];
    assert_eq!(b.media.as_deref(), Some("print"));
    assert!(b.inherited_media.is_empty());
    assert_eq!(page.sheets[4].layer.as_deref(), Some("base"));
    assert!(page.sheets[4].inherited_media.is_empty());

    let failed: Vec<&str> = page.failed.iter().map(|(href, _)| href.as_str()).collect();
    assert_eq!(failed, ["missing.css", "missing.css"], "{:?}", page.failed);

    // The style system gets them in this order with their conditions. On
    // a screen: `d` applies through the screen-only link, `c` comes after
    // it and wins where both speak, and `b` (print only) does not apply.
    let options = feather_viewer::RenderOptions::default();
    let drawn = feather_viewer::render(&page, &client, &options).unwrap();
    let p = feather_style::query_selector(&page.document, page.document.root(), "p")
        .unwrap()
        .unwrap();
    let style = drawn.styles.get(p);
    assert_eq!(style.margin.left.resolve(0.0), Some(1.0));
    assert_eq!(style.margin.right.resolve(0.0), Some(2.0));
    assert_eq!(style.margin.top.resolve(0.0), Some(5.0));
    assert_eq!(style.padding.left.resolve(0.0), 0.0);
}

#[test]
fn pictures_the_page_shows() {
    use feather_layout::Images;

    // Made here, on this thread, before the server is asked for it.
    assert!(png().starts_with(&[0x89, b'P', b'N', b'G']));
    let origin = serve();
    let client = feather_net::Client::new("FeatherViewerTest/1.0").unwrap();
    let page = load(&client, &format!("{origin}/pictures")).unwrap();
    let options = feather_viewer::RenderOptions {
        width: 200,
        height: 100,
        scale: 1.0,
        ..feather_viewer::RenderOptions::default()
    };
    let drawn = feather_viewer::render(&page, &client, &options).unwrap();
    let images = &drawn.images;

    // Two files, however often and however they are named: by elements
    // (img, input type=image, object), under the address as the attribute
    // has it, and by styles (background, list marker), under the whole
    // address the style system made of `url(bg.png)` and
    // `url("/assets/bg.png")` with the page's base address.
    assert_eq!(images.len(), 2, "{:?}", images.failed);
    let from_styles = format!("{origin}/assets/bg.png");
    for address in ["img.png", " img.png ", from_styles.as_str()] {
        let image = images.image(address).unwrap_or_else(|| panic!("{address}"));
        assert_eq!((image.width(), image.height()), (3, 2), "{address}");
    }
    let body = elements(&page.document)
        .find(|&node| page.document.is_html_element(node, atom::BODY))
        .unwrap();
    assert!(
        matches!(
            &drawn.styles.get(body).paint.background_image,
            feather_style::BackgroundImage::Url(address) if **address == *from_styles
        ),
        "the style names the picture by its whole address"
    );
    assert!(images.image("never.png").is_none());
    assert!(images.image("").is_none());
    assert_eq!(images.file_bytes, 2 * png().len());

    let mut failed: Vec<(&str, &str)> = images
        .failed
        .iter()
        .map(|(address, reason)| (address.as_str(), reason.as_str()))
        .collect();
    failed.sort();
    assert_eq!(failed.len(), 2, "{failed:?}");
    assert_eq!(failed[0].0, "broken.png");
    assert!(failed[0].1.contains("not a picture"), "{failed:?}");
    // This one is named by a style, so by its whole address.
    assert_eq!(failed[1].0, format!("{origin}/assets/missing.png"));
    assert!(failed[1].1.contains("404"), "{failed:?}");
}

#[test]
fn xml_that_is_not_well_formed() {
    let origin = serve();
    let client = feather_net::Client::new("FeatherViewerTest/1.0").unwrap();
    let page = load(&client, &format!("{origin}/broken.xht")).unwrap();
    let error = page.xml_error.expect("the second <p> is never closed");
    assert!(error.starts_with("1:"), "{error}");
    // What came before the error is still there to show.
    let text: String = elements(&page.document)
        .filter(|&node| page.document.is_html_element(node, atom::P))
        .map(|node| text_content(&page.document, node))
        .collect();
    assert!(text.starts_with("one"), "{text}");
}

#[test]
fn parser_choice() {
    for (media_type, syntax) in [
        (Some("application/xhtml+xml"), Syntax::Xml),
        (Some("image/svg+xml"), Syntax::Xml),
        (Some("text/xml"), Syntax::Xml),
        (Some("application/xml"), Syntax::Xml),
        (Some("text/html"), Syntax::Html),
        (Some("text/plain"), Syntax::Html),
        (None, Syntax::Html),
    ] {
        assert_eq!(Syntax::for_media_type(media_type), syntax, "{media_type:?}");
    }
    assert_eq!(Syntax::for_file_name("a/b.c/float-001.XHT"), Syntax::Xml);
    assert_eq!(Syntax::for_file_name("index.html"), Syntax::Html);
    assert_eq!(Syntax::for_file_name("README"), Syntax::Html);

    assert_eq!(
        pseudo_attributes(
            " href=\"a&amp;b.css\"  type = 'text/css' title=\"&#x41;&#66;&bogus;&\" junk"
        ),
        [
            ("href".to_string(), "a&b.css".to_string()),
            ("type".to_string(), "text/css".to_string()),
            ("title".to_string(), "AB&bogus;&".to_string()),
        ]
    );
    assert!(pseudo_attributes("").is_empty());
    assert!(pseudo_attributes("href=unquoted").is_empty());
}

#[test]
fn addresses_that_cannot_be_loaded() {
    let client = feather_net::Client::new("FeatherViewerTest/1.0").unwrap();
    for address in ["", "not an address", "blob:nothing", "data:no-comma"] {
        assert!(load(&client, address).is_err(), "{address:?}");
    }
    // A page can be its own address.
    let page = load(
        &client,
        "data:text/html;charset=utf-8,<title>In%20the%20address</title><style>p{}</style><p>%C3%A9",
    )
    .unwrap();
    assert_eq!(page.status, 200);
    assert_eq!(title(&page.document).as_deref(), Some("In the address"));
    assert_eq!(page.encoding.encoding.name(), "UTF-8");
    assert_eq!(page.sheets.len(), 1);
}

#[test]
fn stylesheet_encoding_order() {
    let latin2 = feather_encoding::Encoding::for_label("iso-8859-2").unwrap();
    let utf8 = feather_encoding::Encoding::utf8();
    // The header wins over @charset, which wins over the document.
    assert_eq!(
        decode_css(b"@charset \"utf-8\";\xB1", Some("iso-8859-2"), utf8),
        "@charset \"utf-8\";\u{105}"
    );
    assert_eq!(
        decode_css(b"@charset \"iso-8859-2\";\xB1", None, utf8),
        "@charset \"iso-8859-2\";\u{105}"
    );
    assert_eq!(decode_css(b"a{}\xB1", None, latin2), "a{}\u{105}");
    // A byte-order mark wins over everything.
    assert_eq!(
        decode_css(b"\xEF\xBB\xBFa{}", Some("iso-8859-2"), latin2),
        "a{}"
    );
    // @charset must be the very first bytes, in exactly this form.
    assert_eq!(
        decode_css(b" @charset \"iso-8859-2\";\xB1", None, utf8),
        " @charset \"iso-8859-2\";\u{fffd}"
    );
    assert_eq!(
        decode_css(b"@charset 'iso-8859-2';\xB1", None, utf8),
        "@charset 'iso-8859-2';\u{fffd}"
    );
    assert_eq!(
        decode_css(b"@charset \"utf-16\";a", None, latin2),
        "@charset \"utf-16\";a"
    );
}

#[test]
fn scaled_image_decoding_and_hidden_images() {
    use feather_layout::Images;

    // Build the 1200x900 fixture on this thread before the server serves it.
    assert!(large_png().starts_with(&[0x89, b'P', b'N', b'G']));
    let origin = serve();
    let client = feather_net::Client::new("FeatherViewerTest/1.0").unwrap();
    let page = load(&client, &format!("{origin}/scaled-images")).unwrap();

    // Scale 1.0: 120x90 CSS px -> decoded at 120x90 (43 KB instead of 4.12 MB).
    let options = feather_viewer::RenderOptions {
        width: 200,
        height: 150,
        scale: 1.0,
        ..feather_viewer::RenderOptions::default()
    };
    let drawn = feather_viewer::render(&page, &client, &options).unwrap();
    assert_eq!(drawn.images.len(), 3, "{:?}", drawn.images.failed);
    assert_eq!(
        drawn.images.image_size("/assets/large.png"),
        Some((1200, 900))
    );
    assert_eq!(
        drawn.images.decoded_dimensions("/assets/large.png"),
        Some((120, 90)),
        "1200x900 PNG drawn in 120x90 <img> must decode at 120x90"
    );
    assert_eq!(
        drawn.images.decoded_dimensions("/assets/hidden.png"),
        None,
        "display: none image must never be decoded into pixels"
    );
    assert_eq!(
        drawn.images.decoded_dimensions("/assets/invisible.png"),
        None,
        "visibility: hidden image must never be decoded into pixels"
    );
    assert_eq!(drawn.images.decoded_count(), 1);
    assert_eq!(drawn.images.decoded_pixel_bytes(), 120 * 90 * 4);

    // Verify the scaled image actually painted its colour onto the surface.
    let pixels = drawn.surface.read_pixels().unwrap();
    let at = |x: usize, y: usize| {
        let i = (y * drawn.surface.width() as usize + x) * 4;
        [pixels[i], pixels[i + 1], pixels[i + 2]]
    };
    let center = at(60, 45);
    assert!(
        center[0].abs_diff(20) <= 2
            && center[1].abs_diff(140) <= 2
            && center[2].abs_diff(220) <= 2,
        "unexpected painted colour at (60, 45): {center:?}"
    );
    assert_eq!(at(180, 130), [255, 255, 255]);

    // Scale 2.0 (HiDPI): 120x90 CSS px -> decoded at 240x180 device pixels.
    let options_2x = feather_viewer::RenderOptions {
        width: 400,
        height: 300,
        scale: 2.0,
        ..feather_viewer::RenderOptions::default()
    };
    let drawn_2x = feather_viewer::render(&page, &client, &options_2x).unwrap();
    assert_eq!(
        drawn_2x.images.decoded_dimensions("/assets/large.png"),
        Some((240, 180))
    );
    assert_eq!(drawn_2x.images.decoded_dimensions("/assets/hidden.png"), None);
    assert_eq!(
        drawn_2x.images.decoded_dimensions("/assets/invisible.png"),
        None
    );
    assert_eq!(drawn_2x.images.decoded_pixel_bytes(), 240 * 180 * 4);
}

#[test]
fn resize_cache_avoids_refetching_images() {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    assert!(png().starts_with(&[0x89, b'P', b'N', b'G']));
    assert!(large_png().starts_with(&[0x89, b'P', b'N', b'G']));

    let counts: Arc<Mutex<HashMap<String, usize>>> = Arc::new(Mutex::new(HashMap::new()));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server_counts = Arc::clone(&counts);
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let counts = Arc::clone(&server_counts);
            thread::spawn(move || {
                let mut stream = stream;
                let mut request = Vec::new();
                let mut buffer = [0u8; 1024];
                while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                    match stream.read(&mut buffer) {
                        Ok(0) | Err(_) => return,
                        Ok(read) => request.extend_from_slice(&buffer[..read]),
                    }
                }
                let request = String::from_utf8_lossy(&request).into_owned();
                let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
                *counts.lock().unwrap().entry(path.clone()).or_default() += 1;
                let (status, kind, body): (&str, &str, Vec<u8>) = match path.as_str() {
                    "/page" => (
                        "200 OK",
                        "text/html; charset=utf-8",
                        b"<!doctype html>\
                          <style>body { margin: 0; background: url(/bg.png) no-repeat } \
                          img { display: block; width: 50% }</style>\
                          <img src=/hero.png><img src=/missing.png>"
                            .to_vec(),
                    ),
                    "/hero.png" => ("200 OK", "image/png", large_png().to_vec()),
                    "/bg.png" => ("200 OK", "image/png", png().to_vec()),
                    _ => ("404 Not Found", "text/plain", b"not found".to_vec()),
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
            });
        }
    });

    let client = feather_net::Client::new("FeatherViewerTest/1.0").unwrap();
    let page = load(&client, &format!("{origin}/page")).unwrap();
    let bg_url = format!("{origin}/bg.png");
    let mut cache = feather_viewer::RenderCache::new();

    // First render at 800x600: fetches each image once; hero.png (50% of 800px) decodes at 400x300.
    let first = feather_viewer::render_with_cache(
        &page,
        &client,
        &feather_viewer::RenderOptions {
            width: 800,
            height: 600,
            scale: 1.0,
            ..feather_viewer::RenderOptions::default()
        },
        &mut cache,
    )
    .unwrap();
    assert_eq!(first.images.decoded_dimensions("/hero.png"), Some((400, 300)));
    assert_eq!(first.images.decoded_dimensions(&bg_url), Some((3, 2)));
    assert_eq!(first.images.failed.len(), 1);
    {
        let c = counts.lock().unwrap();
        assert_eq!(c.get("/hero.png"), Some(&1));
        assert_eq!(c.get("/bg.png"), Some(&1));
        assert_eq!(c.get("/missing.png"), Some(&1));
    }

    // Second render at 400x300: ZERO additional HTTP fetches; hero.png re-decodes smaller (200x150).
    let second = feather_viewer::render_with_cache(
        &page,
        &client,
        &feather_viewer::RenderOptions {
            width: 400,
            height: 300,
            scale: 1.0,
            ..feather_viewer::RenderOptions::default()
        },
        &mut cache,
    )
    .unwrap();
    assert_eq!(
        second.images.decoded_dimensions("/hero.png"),
        Some((200, 150))
    );
    assert_eq!(second.images.decoded_dimensions(&bg_url), Some((3, 2)));
    assert_eq!(
        second.images.decoded_pixel_bytes(),
        200 * 150 * 4 + 3 * 2 * 4
    );
    assert_eq!(second.images.failed.len(), 1);
    {
        let c = counts.lock().unwrap();
        assert_eq!(
            c.get("/hero.png"),
            Some(&1),
            "resize must make 0 additional HTTP fetches for /hero.png"
        );
        assert_eq!(
            c.get("/bg.png"),
            Some(&1),
            "resize must make 0 additional HTTP fetches for /bg.png"
        );
        assert_eq!(
            c.get("/missing.png"),
            Some(&1),
            "resize must make 0 additional HTTP fetches for /missing.png"
        );
    }

    // Third render at 400x300 @ scale 2.0: still ZERO additional HTTP fetches; hero.png decodes at 400x300.
    let third = feather_viewer::render_with_cache(
        &page,
        &client,
        &feather_viewer::RenderOptions {
            width: 400,
            height: 300,
            scale: 2.0,
            ..feather_viewer::RenderOptions::default()
        },
        &mut cache,
    )
    .unwrap();
    assert_eq!(
        third.images.decoded_dimensions("/hero.png"),
        Some((400, 300))
    );
    {
        let c = counts.lock().unwrap();
        assert_eq!(c.get("/hero.png"), Some(&1));
        assert_eq!(c.get("/bg.png"), Some(&1));
        assert_eq!(c.get("/missing.png"), Some(&1));
    }
}

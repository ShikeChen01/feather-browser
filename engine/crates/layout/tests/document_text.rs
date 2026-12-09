//! A page laid out without `Input::keep_text` draws its text from the
//! document: the same pixels and the same dump as a page that keeps a
//! copy, and none of it once the text it reads changed.

mod common;

use feather_gfx::{FontLibrary, Surface};
use feather_layout::{Input, NoImages, Page};

const PAGES: &[&str] = &[
    // Collapsed white space, line feeds and tabs between words, justified
    // lines, a long paragraph broken into lines.
    "<p style='width:300px;text-align:justify;font:16px Arial'>The quick\n  brown\tfox\r\n jumps over the     lazy dog, again and again and again and \
     again, until the line is broken into several lines of text.</p>",
    // No wrapping: one piece with collapsed white space inside it.
    "<p style='white-space:nowrap;font:16px Times New Roman'>one\n two   three\tfour</p>",
    // Preserved white space and line breaks.
    "<pre style='font:14px Courier New'>  a  b\n\tc\r\n d</pre>",
    "<p style='white-space:pre-line;font:16px Arial'>line one   \n   line two</p>",
    // Transformed text, generated content, list markers, counters, quotes.
    "<style>p::before{content:'[' counter(c) '] '} p{counter-increment:c;font:16px Arial}</style>\
     <p style='text-transform:uppercase'>shout\n it</p><p style='text-transform:capitalize'>each word here</p>\
     <ol><li>first<li>second</ol><ul><li>disc</ul><q>quoted</q>",
    // First letter and first line.
    "<style>p::first-letter{font-size:200%} p::first-line{color:green}</style>\
     <p style='width:200px;font:16px Arial'>Once upon a time, in a land far away, there lived text.</p>",
    // Right-to-left and mixed text, an override.
    "<p dir=rtl style='font:16px Arial'>\u{5e9}\u{5dc}\u{5d5}\u{5dd} abc \u{5e2}\u{5d5}\u{5dc}\u{5dd}</p>\
     <p style='font:16px Arial'><bdo dir=rtl>backwards text</bdo> forwards</p>",
    // Vertical and upright text, letter spacing, form controls.
    "<div style='writing-mode:vertical-rl;text-orientation:upright;height:200px;font:16px Arial'>\u{65e5}\u{672c}abc 12</div>\
     <p style='letter-spacing:3px;font:16px Arial'>spaced   out</p><input value='typed'><button>press\n me</button>",
];

fn painted(page: &Page, paint: impl Fn(&Page, &mut Surface)) -> Vec<u8> {
    let mut surface = Surface::new(800, 600, 1.0).expect("a surface");
    paint(page, &mut surface);
    surface.read_pixels().expect("pixels")
}

fn lay_out(laid: &common::Laid, fonts: &FontLibrary, keep_text: bool) -> Page {
    feather_layout::layout(&Input {
        document: &laid.page.document,
        styles: &laid.rendered.styles,
        viewport: (800.0, 600.0),
        fonts,
        images: &NoImages,
        forms: None,
        focus: None,
        keep_text,
    })
}

#[test]
fn text_from_the_document_is_drawn_as_the_kept_copy() {
    let fonts = FontLibrary::new().expect("fonts");
    for (index, body) in PAGES.iter().enumerate() {
        let laid = common::document(&format!("<!DOCTYPE html><body>{body}"));
        let kept = lay_out(&laid, &fonts, true);
        let from_document = lay_out(&laid, &fonts, false);
        assert!(kept.keeps_text() && !from_document.keeps_text());
        let document = &laid.page.document;
        assert!(!from_document.document_changed(document));
        assert_eq!(
            kept.dump(),
            from_document.dump_document(document),
            "page {index}: {body}"
        );
        let reference = painted(&kept, |page, surface| {
            page.paint(surface, (0.0, 0.0)).expect("painted")
        });
        let drawn = painted(&from_document, |page, surface| {
            page.paint_document(document, surface, (0.0, 0.0))
                .expect("painted")
        });
        assert!(
            reference == drawn,
            "page {index} is drawn differently: {body}"
        );
    }
}

#[test]
fn text_is_not_drawn_from_a_document_whose_text_changed() {
    let fonts = FontLibrary::new().expect("fonts");
    let mut laid = common::document(
        "<!DOCTYPE html><body style='font:30px Arial'><p id=a>the whole paragraph stays as it was</p><p id=b>the whole paragraph changes later</p>",
    );
    let page = lay_out(&laid, &fonts, false);
    let blank = {
        let empty = common::document(
            "<!DOCTYPE html><body style='font:30px Arial'><p>&nbsp;</p><p>&nbsp;</p>",
        );
        let page = lay_out(&empty, &fonts, false);
        painted(&page, |page, surface| {
            page.paint_document(&empty.page.document, surface, (0.0, 0.0))
                .expect("painted")
        })
    };
    let paint = |page: &Page, document: &feather_dom::Document| {
        painted(page, |page, surface| {
            page.paint_document(document, surface, (0.0, 0.0))
                .expect("painted")
        })
    };
    let before = paint(&page, &laid.page.document);
    // Without the document, a page that keeps no text draws none.
    let no_text = painted(&page, |page, surface| {
        page.paint(surface, (0.0, 0.0)).expect("painted")
    });
    assert!(no_text == blank);
    assert!(before != blank);

    // An attribute changes: the text is still what it was, and drawn.
    let a = laid.element("a").expect("#a");
    laid.page
        .document
        .set_attribute(a, feather_dom::atom::CLASS, "x");
    assert!(page.document_changed(&laid.page.document));
    assert!(paint(&page, &laid.page.document) == before);

    // The text changes: none is drawn from the document.
    let b = laid.element("b").expect("#b");
    let text = laid.page.document.first_child(b).expect("its text");
    laid.page
        .document
        .set_text(text, "something else entirely, and longer");
    assert!(paint(&page, &laid.page.document) == blank);
    let dump = page.dump_document(&laid.page.document);
    assert!(
        !dump.contains("changes") && !dump.contains("stays"),
        "{dump}"
    );
}

#[test]
fn a_page_of_prose_keeps_little_of_its_text() {
    let fonts = FontLibrary::new().expect("fonts");
    let mut body = String::from("<!DOCTYPE html><body style='font:16px Arial'>");
    for paragraph in 0..200 {
        body.push_str("<p>Paragraph ");
        body.push_str(&paragraph.to_string());
        body.push_str(" of a long story,\nwritten over several lines of the source file\nas books often are, <i>with a word in italics</i> and more words after it.</p>\n");
    }
    let laid = common::document(&body);
    let kept = lay_out(&laid, &fonts, true);
    let from_document = lay_out(&laid, &fonts, false);
    let (kept, from_document) = (kept.memory().bytes, from_document.memory().bytes);
    // About 150 bytes of text a paragraph; three spans of 12 bytes
    // instead.
    assert!(
        from_document + 200 * 60 < kept,
        "{from_document} bytes, {kept} with the text"
    );
}

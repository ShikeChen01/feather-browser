//! Form controls and `<canvas>` as replaced boxes: their sizes, their
//! baselines, what they paint (from attributes, and from a live
//! `FormState`), and the canvas bitmap hook.

use std::cell::RefCell;

use feather_dom::{Document, NodeId};
use feather_gfx::{FontLibrary, Image, Rect, Surface};
use feather_layout::{FormState, Images, Input, NoImages, Page};

const W: u32 = 400;
const H: u32 = 300;

fn doc(html: &str) -> Document {
    feather_html::parse_document(&format!(
        "<!doctype html><body style='margin:0;background:white'>{html}"
    ))
}

fn node(doc: &Document, selector: &str) -> NodeId {
    feather_style::query_selector(doc, doc.root(), selector)
        .expect("selector parses")
        .unwrap_or_else(|| panic!("nothing matches {selector}"))
}

fn lay_out(
    doc: &Document,
    forms: Option<&FormState>,
    focus: Option<NodeId>,
    images: &dyn Images,
) -> Page {
    let styles =
        feather_style::compute(doc, &[], &feather_style::Viewport::new(W as f32, H as f32));
    let fonts = FontLibrary::new().expect("fonts");
    feather_layout::layout(&Input {
        document: doc,
        styles: &styles,
        viewport: (W as f32, H as f32),
        fonts: &fonts,
        images,
        forms,
        focus,
        keep_text: true,
    })
}

fn page(doc: &Document) -> Page {
    lay_out(doc, None, None, &NoImages)
}

fn paint(page: &Page) -> Vec<u8> {
    let mut surface = Surface::new(W, H, 1.0).expect("surface");
    page.paint(&mut surface, (0.0, 0.0)).expect("paint");
    surface.read_pixels().expect("pixels")
}

fn pixel(pixels: &[u8], x: f32, y: f32) -> [u8; 3] {
    let (x, y) = (x as usize, y as usize);
    let at = (y * W as usize + x) * 4;
    [pixels[at], pixels[at + 1], pixels[at + 2]]
}

fn near(actual: [u8; 3], expected: [u8; 3], tolerance: u8) -> bool {
    actual
        .iter()
        .zip(expected)
        .all(|(a, e)| a.abs_diff(e) <= tolerance)
}

fn rect(page: &Page, doc: &Document, selector: &str) -> Rect {
    page.border_box(node(doc, selector))
        .unwrap_or_else(|| panic!("{selector} has no box"))
}

fn center(rect: Rect) -> (f32, f32) {
    (rect.x + rect.width / 2.0, rect.y + rect.height / 2.0)
}

/// Pixels inside `rect` that differ from white.
fn inked(pixels: &[u8], rect: Rect) -> usize {
    let mut count = 0;
    for y in rect.y.ceil() as u32..(rect.y + rect.height).floor() as u32 {
        for x in rect.x.ceil() as u32..(rect.x + rect.width).floor() as u32 {
            if !near(pixel(pixels, x as f32, y as f32), [255, 255, 255], 8) {
                count += 1;
            }
        }
    }
    count
}

const ACCENT: [u8; 3] = [0x00, 0x75, 0xff];

#[test]
fn text_field_is_sized_by_its_size_attribute_and_font() {
    let d = doc("<input id=a><br><input id=b size=40><br><input id=c style='width:50px'>");
    let p = page(&d);
    let (a, b, c) = (rect(&p, &d, "#a"), rect(&p, &d, "#b"), rect(&p, &d, "#c"));
    // 20 characters wide by default, 40 with size=40: the content box
    // doubles, the 2px borders and 2px paddings stay.
    assert!(a.width > 60.0 && a.width < 300.0, "{a:?}");
    assert!(
        ((b.width - 8.0) - 2.0 * (a.width - 8.0)).abs() < 1.5,
        "{a:?} {b:?}"
    );
    // One line of 13.33px text, 1px paddings, 2px borders.
    assert!(a.height >= 18.0 && a.height <= 26.0, "{a:?}");
    // A width given in CSS wins (content-box: plus borders and paddings).
    assert_eq!(c.width, 50.0 + 8.0);
    assert_eq!(c.height, a.height);
}

#[test]
fn text_field_text_stands_on_the_line_baseline() {
    // Same font, no border or padding: the field's top is the top of the
    // span's content area, both centred on one baseline.
    let d = doc(
        "<div style='font: 20px serif; line-height: normal'><span id=s>Hg</span>\
         <input id=i value=Hg style='font: inherit; border: 0; padding: 0; margin: 0'>\
         <input id=c type=checkbox style='margin: 0'></div>",
    );
    let p = page(&d);
    let (s, i, c) = (rect(&p, &d, "#s"), rect(&p, &d, "#i"), rect(&p, &d, "#c"));
    assert!((s.y - i.y).abs() <= 1.0, "span {s:?} input {i:?}");
    assert!((s.height - i.height).abs() <= 1.0, "span {s:?} input {i:?}");
    // A checkbox stands on the baseline with its bottom edge: above the
    // bottom of the span (which goes down to the descent).
    assert_eq!((c.width, c.height), (13.0, 13.0));
    assert!(c.y + c.height < s.y + s.height, "checkbox {c:?} span {s:?}");
    assert!(
        c.y + c.height > s.y + s.height / 2.0,
        "checkbox {c:?} span {s:?}"
    );
}

#[test]
fn typed_text_caret_and_placeholder_are_drawn() {
    let d = doc("<input id=t placeholder='type here'><br><input id=e>");
    let t = node(&d, "#t");
    let e = node(&d, "#e");
    let p = page(&d);
    let pixels = paint(&p);
    let field = rect(&p, &d, "#t");
    let inner = Rect::new(
        field.x + 4.0,
        field.y + 3.0,
        field.width - 8.0,
        field.height - 6.0,
    );
    let placeholder_ink = inked(&pixels, inner);
    assert!(placeholder_ink > 10, "the placeholder is drawn");
    let empty = rect(&p, &d, "#e");
    let empty_inner = Rect::new(
        empty.x + 4.0,
        empty.y + 3.0,
        empty.width - 8.0,
        empty.height - 6.0,
    );
    assert_eq!(
        inked(&pixels, empty_inner),
        0,
        "an empty field shows nothing"
    );

    // Typed text replaces the placeholder, in the text colour.
    let mut forms = FormState::new();
    assert!(forms.insert_str(&d, t, "WWWWWWWW"));
    let typed = paint(&lay_out(&d, Some(&forms), None, &NoImages));
    assert!(
        inked(&typed, inner) > placeholder_ink,
        "typed text is drawn"
    );
    let darkest = (inner.x as u32..(inner.x + inner.width) as u32)
        .flat_map(|x| (inner.y as u32..(inner.y + inner.height) as u32).map(move |y| (x, y)))
        .map(|(x, y)| {
            pixel(&typed, x as f32, y as f32)
                .iter()
                .map(|&c| u32::from(c))
                .sum::<u32>()
        })
        .min()
        .unwrap_or(765);
    assert!(
        darkest < 200,
        "typed text is dark (FieldText), darkest sum {darkest}"
    );

    // The focused empty field shows a caret at the start of its content box.
    let focused = paint(&lay_out(&d, Some(&forms), Some(e), &NoImages));
    let caret_x = (empty.x + 4.0).floor();
    let caret_column = Rect::new(caret_x, empty.y + 3.0, 1.0, empty.height - 6.0);
    assert!(inked(&focused, caret_column) >= 5, "caret drawn");
    // Not without focus.
    assert_eq!(inked(&typed, caret_column), 0);
}

#[test]
fn password_fields_show_bullets_not_the_text() {
    let d = doc("<input id=p type=password><input id=t>");
    let (pw, t) = (node(&d, "#p"), node(&d, "#t"));
    let mut forms = FormState::new();
    forms.insert_str(&d, pw, "iiii");
    forms.insert_str(&d, t, "iiii");
    let p = lay_out(&d, Some(&forms), None, &NoImages);
    let pixels = paint(&p);
    let ink = |selector: &str| {
        let r = rect(&p, &d, selector);
        inked(
            &pixels,
            Rect::new(r.x + 4.0, r.y + 3.0, r.width - 8.0, r.height - 6.0),
        )
    };
    assert!(ink("#p") > 0 && ink("#t") > 0);
    assert_ne!(ink("#p"), ink("#t"), "bullets do not look like the letters");
}

#[test]
fn checkboxes_and_radio_buttons_follow_attributes_and_form_state() {
    let d = doc(
        "<input id=a type=checkbox><input id=b type=checkbox checked>\
         <input id=r1 type=radio name=g checked><input id=r2 type=radio name=g>\
         <input id=x type=checkbox disabled checked>",
    );
    let p = page(&d);
    let pixels = paint(&p);
    let at = |selector: &str, pixels: &[u8], page: &Page| {
        let (x, y) = center(rect(page, &d, selector));
        pixel(pixels, x, y)
    };
    // Unticked: white inside; ticked: the accent (the tick is white, so
    // probe off its strokes, near the top-left inside corner).
    assert!(near(at("#a", &pixels, &p), [255, 255, 255], 8));
    let b = rect(&p, &d, "#b");
    assert!(
        near(pixel(&pixels, b.x + 2.5, b.y + 2.5), ACCENT, 24),
        "{:?}",
        pixel(&pixels, b.x + 2.5, b.y + 2.5)
    );
    // The checked radio button has an accent dot; the other none.
    assert!(near(at("#r1", &pixels, &p), ACCENT, 24));
    assert!(near(at("#r2", &pixels, &p), [255, 255, 255], 8));
    // Disabled and ticked: grey, not the accent.
    let x = rect(&p, &d, "#x");
    let grey = pixel(&pixels, x.x + 2.5, x.y + 2.5);
    assert!(
        !near(grey, ACCENT, 40) && !near(grey, [255, 255, 255], 8),
        "{grey:?}"
    );

    // The user ticks `a` and picks `r2`: the form state wins over the
    // attributes.
    let mut forms = FormState::new();
    forms.activate_control(&d, node(&d, "#a"));
    forms.activate_control(&d, node(&d, "#r2"));
    let p = lay_out(&d, Some(&forms), None, &NoImages);
    let pixels = paint(&p);
    let a = rect(&p, &d, "#a");
    assert!(near(pixel(&pixels, a.x + 2.5, a.y + 2.5), ACCENT, 24));
    assert!(near(at("#r1", &pixels, &p), [255, 255, 255], 8));
    assert!(near(at("#r2", &pixels, &p), ACCENT, 24));
}

#[test]
fn buttons_textareas_selects_and_ranges_have_their_sizes() {
    let d = doc(
        "<input id=s1 type=submit value=A><input id=s2 type=submit value='A much longer label'>\
         <input id=sd type=submit><button id=eb></button><br>\
         <textarea id=t1 cols=10 rows=3></textarea><textarea id=t2 cols=20 rows=6></textarea><br>\
         <select id=dd><option>a<option>a much longer option</select>\
         <select id=lb size=4><option>one<option selected>two<option>three</select>\
         <input id=rg type=range>",
    );
    let p = page(&d);
    let (s1, s2, sd) = (
        rect(&p, &d, "#s1"),
        rect(&p, &d, "#s2"),
        rect(&p, &d, "#sd"),
    );
    assert!(s2.width > s1.width + 50.0, "{s1:?} {s2:?}");
    assert_eq!(s1.height, s2.height);
    // "Submit" when it has no value.
    assert!(sd.width > s1.width, "{sd:?}");
    // An empty <button> is a line of its font tall.
    let eb = rect(&p, &d, "#eb");
    assert!(eb.height >= s1.height - 1.0, "{eb:?} {s1:?}");

    let (t1, t2) = (rect(&p, &d, "#t1"), rect(&p, &d, "#t2"));
    // Twice the columns, twice the rows (borders 2 + paddings 1/2 aside).
    assert!(
        ((t2.width - 8.0) - 2.0 * (t1.width - 8.0)).abs() < 1.5,
        "{t1:?} {t2:?}"
    );
    assert!(
        ((t2.height - 6.0) - 2.0 * (t1.height - 6.0)).abs() < 1.5,
        "{t1:?} {t2:?}"
    );

    let (dd, lb) = (rect(&p, &d, "#dd"), rect(&p, &d, "#lb"));
    assert!(dd.width > 100.0, "the widest option sets the width: {dd:?}");
    assert!(lb.height > 3.0 * dd.height, "four rows: {lb:?} {dd:?}");
    let rg = rect(&p, &d, "#rg");
    assert_eq!((rg.width, rg.height), (129.0, 16.0));

    // The selected row of the list box is shaded.
    let pixels = paint(&p);
    let row = (lb.height - 6.0) / 4.0;
    let second = pixel(&pixels, lb.x + lb.width - 6.0, lb.y + 3.0 + row * 1.5);
    let first = pixel(&pixels, lb.x + lb.width - 6.0, lb.y + 3.0 + row * 0.5);
    assert!(
        !near(second, first, 8),
        "selected row {second:?} other {first:?}"
    );
}

#[test]
fn selects_show_the_chosen_option() {
    let d = doc("<select id=s><option>i<option>WWWWWWWW</select>");
    let s = node(&d, "#s");
    let p = page(&d);
    let before = paint(&p);
    let r = rect(&p, &d, "#s");
    let label = Rect::new(r.x + 4.0, r.y + 3.0, r.width - 30.0, r.height - 6.0);
    let mut forms = FormState::new();
    let second = feather_forms_options(&d, s)[1];
    assert!(forms.select_option(&d, s, second));
    let after = paint(&lay_out(&d, Some(&forms), None, &NoImages));
    assert!(inked(&after, label) > inked(&before, label) + 10);
}

fn feather_forms_options(d: &Document, select: NodeId) -> Vec<NodeId> {
    d.children(select)
        .filter(|&child| d.is_html_element(child, feather_dom::atom::OPTION))
        .collect()
}

#[test]
fn hidden_inputs_have_no_box_and_image_inputs_are_pictures() {
    let d = doc("<input id=h type=hidden value=x><input id=i type=image alt=Go>");
    let p = page(&d);
    assert!(p.border_box(node(&d, "#h")).is_none());
    assert!(p.border_box(node(&d, "#i")).is_some());
}

/// Hands out solid red canvas bitmaps and records what was asked for.
struct Canvases {
    asked: RefCell<Vec<(NodeId, u32, u32)>>,
    blank: bool,
}

impl Images for Canvases {
    fn image(&self, _address: &str) -> Option<&Image> {
        None
    }

    fn canvas_bitmap(&self, node: NodeId, width: u32, height: u32) -> Option<Image> {
        self.asked.borrow_mut().push((node, width, height));
        if self.blank {
            return None;
        }
        // A small bitmap stands for any size: it is drawn over the box.
        Image::from_rgba(2, 2, &[255, 0, 0, 255].repeat(4)).ok()
    }
}

#[test]
fn canvas_is_a_replaced_box_with_a_bitmap_hook() {
    let d = doc(
        "<canvas id=a width=50 height=20></canvas><canvas id=b></canvas>\
         <canvas id=c width=100000 height=100000 style='width:10px;height:10px'></canvas>\
         <canvas id=z width=0 height=0></canvas>\
         <canvas id=n style='display:none'></canvas><canvas id=v style='visibility:hidden'></canvas>",
    );
    let images = Canvases {
        asked: RefCell::new(Vec::new()),
        blank: false,
    };
    let p = lay_out(&d, None, None, &images);
    let a = rect(&p, &d, "#a");
    assert_eq!((a.width, a.height), (50.0, 20.0));
    let b = rect(&p, &d, "#b");
    assert_eq!((b.width, b.height), (300.0, 150.0));
    let c = rect(&p, &d, "#c");
    assert_eq!((c.width, c.height), (10.0, 10.0));
    let z = rect(&p, &d, "#z");
    assert_eq!((z.width, z.height), (0.0, 0.0));
    assert!(p.border_box(node(&d, "#n")).is_none());

    let mut asked = images.asked.borrow().clone();
    asked.sort();
    let mut expected = vec![
        (node(&d, "#a"), 50, 20),
        (node(&d, "#b"), 300, 150),
        // 8192 by 8192 (the largest canvas) has a bitmap of at most
        // 4096 by 4096 pixels.
        (node(&d, "#c"), 4096, 4096),
    ];
    expected.sort();
    // Asked for only when painted: not for the empty, the undisplayed or
    // the invisible canvas.
    assert_eq!(asked, expected);

    let pixels = paint(&p);
    let (x, y) = center(a);
    assert!(near(pixel(&pixels, x, y), [255, 0, 0], 4));

    // A blank canvas (no bitmap) is transparent.
    let blank = Canvases {
        asked: RefCell::new(Vec::new()),
        blank: true,
    };
    let p = lay_out(&d, None, None, &blank);
    let pixels = paint(&p);
    assert!(near(pixel(&pixels, x, y), [255, 255, 255], 4));
    // And with the default hook, nothing is asked and nothing drawn.
    let pixels = paint(&page(&d));
    assert!(near(pixel(&pixels, x, y), [255, 255, 255], 4));
}

#[test]
fn hostile_controls_do_not_hurt() {
    let mut html = String::new();
    html.push_str("<input size=999999999><textarea cols=4294967295 rows=99999999></textarea>");
    html.push_str("<input type=range min=1e308 max=-1e308 value=NaN>");
    html.push_str("<input type=number value='1e999999'>");
    html.push_str(&format!("<input value='{}'>", "x".repeat(100_000)));
    html.push_str("<select size=999999>");
    for index in 0..20_000 {
        html.push_str(&format!("<option>{index}"));
    }
    html.push_str("</select>");
    for _ in 0..2_000 {
        html.push_str("<input type=checkbox><input type=radio name=r><button>b</button>");
    }
    let d = doc(&html);
    let p = page(&d);
    let size = p.size();
    assert!(size.0.is_finite() && size.1.is_finite());
    let _ = paint(&p);
}

/// One video whose frames are 40 by 20 pixels of red.
struct Video;

impl Images for Video {
    fn image(&self, _address: &str) -> Option<&Image> {
        None
    }

    fn canvas_bitmap(&self, _node: NodeId, _width: u32, _height: u32) -> Option<Image> {
        Image::from_rgba(40, 20, &[255, 0, 0, 255].repeat(800)).ok()
    }

    fn video_size(&self, _node: NodeId) -> Option<(u32, u32)> {
        Some((40, 20))
    }
}

#[test]
fn video_frames_are_painted_and_placed_by_object_position() {
    let d = doc(
        "<video id=a></video><br>\
         <video id=b style='width:100px;height:100px'></video><br>\
         <video id=c style='width:100px;height:100px;object-position:0 0'></video>",
    );
    // Without frames a video is 300 by 150, empty.
    let p = page(&d);
    let a = rect(&p, &d, "#a");
    assert_eq!((a.width, a.height), (300.0, 150.0));

    let p = lay_out(&d, None, None, &Video);
    let a = rect(&p, &d, "#a");
    assert_eq!((a.width, a.height), (40.0, 20.0));
    let pixels = paint(&p);
    let (x, y) = center(a);
    assert!(near(pixel(&pixels, x, y), [255, 0, 0], 4));
    // `object-fit: contain` letterboxes: 100 by 50, centred.
    let b = rect(&p, &d, "#b");
    assert!(near(pixel(&pixels, b.x + 50.0, b.y + 50.0), [255, 0, 0], 4));
    assert!(near(pixel(&pixels, b.x + 50.0, b.y + 10.0), [255, 255, 255], 4));
    assert!(near(pixel(&pixels, b.x + 50.0, b.y + 90.0), [255, 255, 255], 4));
    // At the top with `object-position: 0 0`.
    let c = rect(&p, &d, "#c");
    assert!(near(pixel(&pixels, c.x + 50.0, c.y + 10.0), [255, 0, 0], 4));
    assert!(near(pixel(&pixels, c.x + 50.0, c.y + 90.0), [255, 255, 255], 4));
}

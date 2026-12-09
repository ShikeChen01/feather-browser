//! Pixel-probe and dynamic scrolling tests for modern CSS painting:
//! border-radius & rounded clipping, linear/radial gradients, background-size/
//! origin/clip, outer/inset box shadows, opacity layers, 2D transforms &
//! transform-origin, scrollable containers (`paint_with_scrolls`), and dynamic
//! `position: sticky` clamping.

mod common;

use feather_dom::NodeId;
use feather_gfx::{FontLibrary, Image, Surface};
use feather_layout::{Images, Input, Page};

fn pixel_of(surface: &Surface, x: u32, y: u32) -> [u8; 3] {
    let pixels = surface.read_pixels().expect("read pixels");
    let at = ((y * surface.width() + x) * 4) as usize;
    [pixels[at], pixels[at + 1], pixels[at + 2]]
}

fn near(actual: [u8; 3], expected: [u8; 3], tol: u8) -> bool {
    actual[0].abs_diff(expected[0]) <= tol
        && actual[1].abs_diff(expected[1]) <= tol
        && actual[2].abs_diff(expected[2]) <= tol
}

fn paint_page(
    page: &Page,
    w: u32,
    h: u32,
    scroll: (f32, f32),
    container_scrolls: &[(NodeId, (f32, f32))],
) -> Surface {
    let mut surface = Surface::new(w, h, 1.0).expect("surface");
    page.paint_with_scrolls(&mut surface, scroll, container_scrolls)
        .expect("paint_with_scrolls");
    surface
}

struct SolidImages {
    entries: Vec<(&'static str, Image)>,
}

impl Images for SolidImages {
    fn image(&self, address: &str) -> Option<&Image> {
        self.entries
            .iter()
            .find(|&&(name, _)| name == address)
            .map(|(_, img)| img)
    }
}

fn solid_image(w: u32, h: u32, rgba: [u8; 4]) -> Image {
    let mut buf = Vec::with_capacity((w as usize) * (h as usize) * 4);
    for _ in 0..(w as usize * h as usize) {
        buf.extend_from_slice(&rgba);
    }
    Image::from_rgba(w, h, &buf).expect("solid image")
}

fn layout_html_with_images(html: &str, viewport: (f32, f32), images: &dyn Images) -> Page {
    let client = feather_net::Client::new("FeatherLayoutModernTest/1.0").expect("client");
    let url = format!("data:text/html;charset=utf-8,{html}");
    let loaded = feather_viewer::load(&client, &url).expect("load html");
    let vp = feather_style::Viewport::new(viewport.0, viewport.1);
    let sheet_refs: Vec<_> = loaded
        .sheets
        .iter()
        .filter_map(|s| s.style_ref(&vp))
        .collect();
    let styles = feather_style::compute(&loaded.document, &sheet_refs, &vp);
    let fonts = FontLibrary::new().expect("font library");
    feather_layout::layout(&Input {
        document: &loaded.document,
        styles: &styles,
        viewport,
        fonts: &fonts,
        images,
        forms: None,
        focus: None,
        keep_text: true,
    })
}

#[test]
fn border_radius_background_border_and_rounded_overflow_clip() {
    let laid = common::page(
        "
        #card {
            width: 100px;
            height: 100px;
            background: #ff0000;
            border: 10px solid #0000ff;
            border-radius: 30px;
            box-sizing: border-box;
        }
        #clipper {
            margin-top: 20px;
            width: 100px;
            height: 100px;
            border-radius: 35px;
            overflow: hidden;
        }
        #child {
            width: 100px;
            height: 100px;
            background: #00aa00;
        }
        ",
        "<div id='card'></div><div id='clipper'><div id='child'></div></div>",
    );

    // Outer corner of #card is cut away by border-radius: stays white.
    assert!(
        near(laid.pixel(2, 2), [255, 255, 255], 4),
        "rounded outer corner should be white, got {:?}",
        laid.pixel(2, 2)
    );
    // Straight border midpoint at top edge is blue.
    assert!(
        near(laid.pixel(50, 5), [0, 0, 255], 4),
        "top border should be blue, got {:?}",
        laid.pixel(50, 5)
    );
    // Center of #card is red.
    assert!(
        near(laid.pixel(50, 50), [255, 0, 0], 4),
        "card center should be red, got {:?}",
        laid.pixel(50, 50)
    );

    // #clipper starts at y = 120; its sharp corner at (2, 122) must be clipped
    // away (white), while its interior (50, 170) is green.
    assert!(
        near(laid.pixel(2, 122), [255, 255, 255], 4),
        "rounded overflow clip corner should stay white, got {:?}",
        laid.pixel(2, 122)
    );
    assert!(
        near(laid.pixel(50, 170), [0, 170, 0], 4),
        "rounded overflow clip interior should be green, got {:?}",
        laid.pixel(50, 170)
    );
}

#[test]
fn linear_and_radial_gradients_and_background_clip() {
    let laid = common::page(
        "
        #lin {
            width: 200px;
            height: 40px;
            background-image: linear-gradient(to right, #ff0000, #0000ff);
        }
        #rep {
            width: 120px;
            height: 40px;
            background-image: repeating-linear-gradient(
                90deg,
                #ff0000 0px, #ff0000 20px,
                #0000ff 20px, #0000ff 40px
            );
        }
        #rad {
            width: 100px;
            height: 100px;
            background-image: radial-gradient(circle, #ff0000 0%, #0000ff 100%);
        }
        #clipbox {
            width: 60px;
            height: 40px;
            padding: 15px;
            border: 5px solid transparent;
            background-color: #00ff00;
            background-clip: content-box;
        }
        ",
        "<div id='lin'></div><div id='rep'></div><div id='rad'></div><div id='clipbox'></div>",
    );

    // Linear gradient: left ~ red, center ~ purple, right ~ blue.
    let left = laid.pixel(2, 20);
    let mid = laid.pixel(100, 20);
    let right = laid.pixel(198, 20);
    assert!(left[0] > 235 && left[2] < 20, "left should be red: {left:?}");
    assert!(
        (mid[0] as i16 - mid[2] as i16).abs() < 20 && mid[0] > 100 && mid[2] > 100,
        "midpoint should be purple: {mid:?}"
    );
    assert!(
        right[2] > 235 && right[0] < 20,
        "right should be blue: {right:?}"
    );

    // Repeating linear gradient (y = 40..80): stripes at [0..20]=red, [20..40]=blue,
    // [40..60]=red, [60..80]=blue.
    assert!(
        near(laid.pixel(10, 60), [255, 0, 0], 8),
        "stripe 0 red: {:?}",
        laid.pixel(10, 60)
    );
    assert!(
        near(laid.pixel(30, 60), [0, 0, 255], 8),
        "stripe 1 blue: {:?}",
        laid.pixel(30, 60)
    );
    assert!(
        near(laid.pixel(50, 60), [255, 0, 0], 8),
        "stripe 2 red: {:?}",
        laid.pixel(50, 60)
    );
    assert!(
        near(laid.pixel(70, 60), [0, 0, 255], 8),
        "stripe 3 blue: {:?}",
        laid.pixel(70, 60)
    );

    // Radial gradient (y = 80..180, center (50, 130)): red at center, blue at corner.
    let r_center = laid.pixel(50, 130);
    let r_corner = laid.pixel(2, 82);
    assert!(
        r_center[0] > 235 && r_center[2] < 20,
        "radial center should be red: {r_center:?}"
    );
    assert!(
        r_corner[2] > 220 && r_corner[0] < 40,
        "radial corner should be blue: {r_corner:?}"
    );

    // background-clip: content-box (y = 180..260; border=5, padding=15 -> content x=20..80, y=200..240).
    assert!(
        near(laid.pixel(10, 220), [255, 255, 255], 4),
        "padding area must stay unpainted with background-clip: content-box, got {:?}",
        laid.pixel(10, 220)
    );
    assert!(
        near(laid.pixel(50, 220), [0, 255, 0], 4),
        "content area must be green, got {:?}",
        laid.pixel(50, 220)
    );
}

#[test]
fn background_size_cover_contain_explicit_and_origin() {
    let images = SolidImages {
        entries: vec![("bar.png", solid_image(20, 10, [0, 200, 0, 255]))],
    };
    let html = "<!DOCTYPE html><html><head><style>\
        body { margin: 0; }\
        .box { width: 100px; height: 100px; background-color: rgb(255, 0, 0); background-image: url(bar.png); background-repeat: no-repeat; }\
        .contain { background-size: contain; background-position: center; }\
        .cover { background-size: cover; background-position: center; }\
        .explicit { box-sizing: border-box; padding: 15px; background-origin: content-box; background-size: 40px 30px; background-position: 0 0; }\
    </style></head><body>\
        <div class='box contain'></div>\
        <div class='box cover'></div>\
        <div class='box explicit'></div>\
    </body></html>";

    let page = layout_html_with_images(html, (200.0, 350.0), &images);
    let surface = paint_page(&page, 200, 350, (0.0, 0.0), &[]);

    // #contain (y = 0..100): 2:1 image scaled to 100x50 centered at y = 25..75.
    assert!(
        near(pixel_of(&surface, 50, 10), [255, 0, 0], 4),
        "contain top bar should be red: {:?}",
        pixel_of(&surface, 50, 10)
    );
    assert!(
        near(pixel_of(&surface, 50, 50), [0, 200, 0], 4),
        "contain middle should be green: {:?}",
        pixel_of(&surface, 50, 50)
    );
    assert!(
        near(pixel_of(&surface, 50, 90), [255, 0, 0], 4),
        "contain bottom bar should be red: {:?}",
        pixel_of(&surface, 50, 90)
    );

    // #cover (y = 100..200): 2:1 image scaled to 200x100 covers entire 100x100 box.
    assert!(
        near(pixel_of(&surface, 50, 105), [0, 200, 0], 4),
        "cover top should be green: {:?}",
        pixel_of(&surface, 50, 105)
    );
    assert!(
        near(pixel_of(&surface, 50, 195), [0, 200, 0], 4),
        "cover bottom should be green: {:?}",
        pixel_of(&surface, 50, 195)
    );

    // #explicit (y = 200..300): padding=15, origin=content-box, size=40x30 -> green in x=15..55, y=215..245.
    assert!(
        near(pixel_of(&surface, 5, 225), [255, 0, 0], 4),
        "explicit left padding should be red: {:?}",
        pixel_of(&surface, 5, 225)
    );
    assert!(
        near(pixel_of(&surface, 35, 230), [0, 200, 0], 4),
        "explicit image rect should be green: {:?}",
        pixel_of(&surface, 35, 230)
    );
    assert!(
        near(pixel_of(&surface, 70, 230), [255, 0, 0], 4),
        "explicit right of image should be red: {:?}",
        pixel_of(&surface, 70, 230)
    );
}

#[test]
fn box_shadow_outer_blurred_and_inset() {
    let laid = common::page(
        "
        #outer {
            margin: 20px 0 0 20px;
            width: 60px;
            height: 60px;
            box-shadow: 20px 10px 0 0 #0000ff;
        }
        #blurred {
            margin: 40px 0 0 20px;
            width: 60px;
            height: 40px;
            background: #ff0000;
            box-shadow: 0 0 16px 0 #000000;
        }
        #inset {
            margin: 40px 0 0 20px;
            width: 80px;
            height: 60px;
            background: #ffff00;
            box-shadow: inset 15px 10px 0 0 #00aa00;
        }
        ",
        "<div id='outer'></div><div id='blurred'></div><div id='inset'></div>",
    );

    // #outer at (20, 20, 60, 60) with transparent background: shadow shifted by (+20, +10)
    // occupies (40..100, 30..90) minus the box itself (20..80, 20..80).
    // Inside box (50, 50) must stay white (outer shadow excluded inside border box!).
    assert!(
        near(laid.pixel(50, 50), [255, 255, 255], 4),
        "outer shadow must not bleed inside transparent box, got {:?}",
        laid.pixel(50, 50)
    );
    // Right strip outside box (90, 50) must be blue.
    assert!(
        near(laid.pixel(90, 50), [0, 0, 255], 4),
        "outer shadow right strip should be blue, got {:?}",
        laid.pixel(90, 50)
    );

    // #blurred starts at y = 120, x = 20..80: pixel just outside right edge (83, 140)
    // should be feathered grey (darker than white, lighter than solid black), and
    // (89, 140) should be lighter than (83, 140).
    let near_edge = laid.pixel(83, 140);
    let far_edge = laid.pixel(89, 140);
    assert!(
        near_edge[0] < 230 && near_edge[0] > 40,
        "blurred shadow near edge should be feathered grey: {near_edge:?}"
    );
    assert!(
        far_edge[0] > near_edge[0],
        "blurred shadow should fade outward: near={near_edge:?}, far={far_edge:?}"
    );

    // #inset starts at y = 200, x = 20..100, h = 60:
    // Top-left inner band (25, 205) is green; center (60, 235) is yellow; outside (10, 230) is white.
    assert!(
        near(laid.pixel(25, 205), [0, 170, 0], 4),
        "inset shadow top-left band should be green, got {:?}",
        laid.pixel(25, 205)
    );
    assert!(
        near(laid.pixel(60, 235), [255, 255, 0], 4),
        "inset shadow interior should remain yellow, got {:?}",
        laid.pixel(60, 235)
    );
    assert!(
        near(laid.pixel(10, 230), [255, 255, 255], 4),
        "inset shadow must stay inside box, got {:?}",
        laid.pixel(10, 230)
    );
}

#[test]
fn opacity_group_blending_and_stacking_context() {
    let laid = common::page(
        "
        #group {
            position: relative;
            width: 100px;
            height: 100px;
            opacity: 0.5;
        }
        #a {
            position: absolute;
            left: 0; top: 0;
            width: 80px; height: 80px;
            background: #ff0000;
        }
        #b {
            position: absolute;
            left: 20px; top: 20px;
            width: 80px; height: 80px;
            background: #ff0000;
        }
        #sc {
            margin-top: 20px;
            width: 80px;
            height: 80px;
            background: #0000ff;
            opacity: 0.99;
        }
        #neg {
            position: relative;
            z-index: -1;
            width: 40px;
            height: 40px;
            background: #00ff00;
        }
        ",
        "<div id='group'><div id='a'></div><div id='b'></div></div>
         <div id='sc'><div id='neg'></div></div>",
    );

    // Where #a and #b overlap at (50, 50), group compositing blends ONE 50% red
    // layer over white -> ~(255, 128, 128), NOT 75% red ~(255, 64, 64).
    let overlap = laid.pixel(50, 50);
    assert!(
        near(overlap, [255, 128, 128], 10),
        "overlapping children inside opacity: 0.5 must group-blend to ~(255,128,128), got {overlap:?}"
    );

    // #sc has opacity: 0.99 -> creates a stacking context, so #neg (z-index: -1)
    // paints ABOVE #sc's blue background (green at (20, 140)), not behind it!
    let neg_px = laid.pixel(20, 140);
    assert!(
        neg_px[1] > 230 && neg_px[2] < 20,
        "opacity < 1 must form a stacking context trapping z-index: -1 above background, got {neg_px:?}"
    );
}

#[test]
fn transforms_origin_and_containing_block_for_abs_and_fixed() {
    let laid = common::page(
        "
        #moved {
            width: 40px;
            height: 40px;
            background: #ff0000;
            transform: translate(60px, 20px);
        }
        #scaled {
            width: 40px;
            height: 40px;
            background: #00aa00;
            transform-origin: 0 0;
            transform: scale(2);
        }
        #rot {
            position: absolute;
            left: 200px;
            top: 90px;
            width: 100px;
            height: 20px;
            background: #0000ff;
            transform-origin: 50% 50%;
            transform: rotate(90deg);
        }
        #cb {
            position: absolute;
            left: 100px;
            top: 220px;
            width: 120px;
            height: 80px;
            background: #cccccc;
            transform: translate(30px, 10px);
        }
        #abs_in_cb {
            position: absolute;
            left: 0;
            top: 0;
            width: 20px;
            height: 20px;
            background: #ff00ff;
        }
        #fixed_in_cb {
            position: fixed;
            right: 0;
            bottom: 0;
            width: 20px;
            height: 20px;
            background: #00ffff;
        }
        ",
        "<div id='moved'></div>
         <div id='scaled'></div>
         <div id='rot'></div>
         <div id='cb'><div id='abs_in_cb'></div><div id='fixed_in_cb'></div></div>",
    );

    // #moved: original [0..40, 0..40] moved to [60..100, 20..60].
    assert!(
        near(laid.pixel(20, 20), [255, 255, 255], 4),
        "untransformed #moved position should be white, got {:?}",
        laid.pixel(20, 20)
    );
    assert!(
        near(laid.pixel(80, 40), [255, 0, 0], 4),
        "translated #moved should be red at (80, 40), got {:?}",
        laid.pixel(80, 40)
    );

    // #scaled: box at [0..40, 40..80] scaled 2x around (0, 40) -> [0..80, 40..120].
    assert!(
        near(laid.pixel(70, 110), [0, 170, 0], 4),
        "scaled box should cover (70, 110), got {:?}",
        laid.pixel(70, 110)
    );
    assert!(
        near(laid.pixel(90, 110), [255, 255, 255], 4),
        "outside scaled box should stay white, got {:?}",
        laid.pixel(90, 110)
    );

    // #rot: 100x20 centered at (250, 100), rotated 90deg -> 20x100 spanning x=240..260, y=50..150.
    assert!(
        near(laid.pixel(250, 60), [0, 0, 255], 4),
        "rotated bar top should be blue, got {:?}",
        laid.pixel(250, 60)
    );
    assert!(
        near(laid.pixel(250, 140), [0, 0, 255], 4),
        "rotated bar bottom should be blue, got {:?}",
        laid.pixel(250, 140)
    );
    assert!(
        near(laid.pixel(210, 100), [255, 255, 255], 4),
        "old horizontal wing should be white after 90deg rotation, got {:?}",
        laid.pixel(210, 100)
    );

    // #cb at (100, 220, 120, 80) translated by (+30, +10) -> visual box (130..250, 230..310).
    // #abs_in_cb at (0, 0) inside #cb -> visual (130..150, 230..250) magenta.
    assert!(
        near(laid.pixel(140, 240), [255, 0, 255], 4),
        "abs child inside transformed CB should be magenta at (140, 240), got {:?}",
        laid.pixel(140, 240)
    );
    // #fixed_in_cb at right:0; bottom:0 inside #cb -> visual (230..250, 290..310) cyan!
    assert!(
        near(laid.pixel(240, 300), [0, 255, 255], 4),
        "fixed child inside transformed CB should be anchored to transformed CB at (240, 300), got {:?}",
        laid.pixel(240, 300)
    );
}

#[test]
fn scrollable_container_metadata_and_paint_with_scrolls() {
    let laid = common::page(
        "
        #scroller {
            margin: 20px 0 0 20px;
            width: 100px;
            height: 100px;
            overflow: auto;
        }
        .red { height: 100px; background: #ff0000; }
        .green { height: 100px; background: #00aa00; }
        .blue { height: 100px; background: #0000ff; }
        ",
        "<div id='scroller'>
            <div class='red'></div>
            <div class='green'></div>
            <div class='blue'></div>
         </div>",
    );

    let scroller_node = laid.element("scroller").expect("scroller node");
    let containers = laid.rendered.layout.scroll_containers();
    assert_eq!(containers.len(), 1, "expected 1 scroll container: {containers:?}");
    let sc = containers[0];
    assert_eq!(sc.node, scroller_node);
    assert_eq!(sc.viewport, [20.0, 20.0, 100.0, 100.0]);
    assert_eq!(sc.content_size, (100.0, 300.0));

    // At scroll = (0, 0): red inside viewport, clipped outside below y = 120.
    let s0 = paint_page(&laid.rendered.layout, 200, 200, (0.0, 0.0), &[]);
    assert!(near(pixel_of(&s0, 70, 70), [255, 0, 0], 4));
    assert!(near(pixel_of(&s0, 70, 140), [255, 255, 255], 4));

    // Scroll container to y = 100: green shows inside viewport, still clipped outside.
    let s1 = paint_page(
        &laid.rendered.layout,
        200,
        200,
        (0.0, 0.0),
        &[(scroller_node, (0.0, 100.0))],
    );
    assert!(
        near(pixel_of(&s1, 70, 70), [0, 170, 0], 4),
        "container scrolled to 100 should show green, got {:?}",
        pixel_of(&s1, 70, 70)
    );
    assert!(near(pixel_of(&s1, 70, 140), [255, 255, 255], 4));

    // Scroll container to y = 200 (and overscroll y = 999 clamps to 200): blue shows!
    let s2 = paint_page(
        &laid.rendered.layout,
        200,
        200,
        (0.0, 0.0),
        &[(scroller_node, (0.0, 200.0))],
    );
    assert!(
        near(pixel_of(&s2, 70, 70), [0, 0, 255], 4),
        "container scrolled to 200 should show blue, got {:?}",
        pixel_of(&s2, 70, 70)
    );
    let s_clamp = paint_page(
        &laid.rendered.layout,
        200,
        200,
        (0.0, 0.0),
        &[(scroller_node, (0.0, 999.0))],
    );
    assert!(
        near(pixel_of(&s_clamp, 70, 70), [0, 0, 255], 4),
        "overscrolled container should clamp to max scroll (blue), got {:?}",
        pixel_of(&s_clamp, 70, 70)
    );
}

#[test]
fn position_sticky_sticks_and_stops_at_containing_block_bottom() {
    let laid = common::page(
        "
        .spacer-top { height: 100px; }
        #section {
            height: 400px;
            background: #dddddd;
        }
        #header {
            position: sticky;
            top: 20px;
            height: 50px;
            background: #ff0000;
        }
        .spacer-bottom { height: 600px; }
        ",
        "<div class='spacer-top'></div>
         <div id='section'><div id='header'></div></div>
         <div class='spacer-bottom'></div>",
    );

    let page = &laid.rendered.layout;

    // 1. scroll = 0: header sits in normal flow at y = 100..150.
    let s0 = paint_page(page, 200, 300, (0.0, 0.0), &[]);
    assert!(
        near(pixel_of(&s0, 50, 35), [255, 255, 255], 4),
        "at scroll=0, y=35 should be white spacer, got {:?}",
        pixel_of(&s0, 50, 35)
    );
    assert!(
        near(pixel_of(&s0, 50, 125), [255, 0, 0], 4),
        "at scroll=0, header should be red at y=125, got {:?}",
        pixel_of(&s0, 50, 125)
    );

    // 2. scroll = 150: header sticks at top: 20px (screen y = 20..70).
    let s1 = paint_page(page, 200, 300, (0.0, 150.0), &[]);
    assert!(
        near(pixel_of(&s1, 50, 10), [0xdd, 0xdd, 0xdd], 4),
        "at scroll=150, y=10 above sticky header should be section grey, got {:?}",
        pixel_of(&s1, 50, 10)
    );
    assert!(
        near(pixel_of(&s1, 50, 45), [255, 0, 0], 4),
        "at scroll=150, sticky header should stick at y=20..70 (red at y=45), got {:?}",
        pixel_of(&s1, 50, 45)
    );

    // 3. scroll = 350: still stuck at screen y = 20..70 (cb_bottom=500 -> max_y=450 > 370).
    let s2 = paint_page(page, 200, 300, (0.0, 350.0), &[]);
    assert!(
        near(pixel_of(&s2, 50, 45), [255, 0, 0], 4),
        "at scroll=350, header should still stick at y=45, got {:?}",
        pixel_of(&s2, 50, 45)
    );

    // 4. scroll = 460: containing block bottom is at page y=500, so header stops at
    // page y=450..500 -> screen y = -10..40! Red at y=20, white below y=40!
    let s3 = paint_page(page, 200, 300, (0.0, 460.0), &[]);
    assert!(
        near(pixel_of(&s3, 50, 20), [255, 0, 0], 4),
        "at scroll=460, stopped sticky header should be visible at y=20, got {:?}",
        pixel_of(&s3, 50, 20)
    );
    assert!(
        near(pixel_of(&s3, 50, 55), [255, 255, 255], 4),
        "at scroll=460, below stopped containing block should be white, got {:?}",
        pixel_of(&s3, 50, 55)
    );

    // 5. scroll = 520: scrolled completely off-screen.
    let s4 = paint_page(page, 200, 300, (0.0, 520.0), &[]);
    assert!(
        near(pixel_of(&s4, 50, 20), [255, 255, 255], 4),
        "at scroll=520, sticky header should be off-screen (white), got {:?}",
        pixel_of(&s4, 50, 20)
    );
}

#[test]
fn position_sticky_inside_scroll_container() {
    let laid = common::page(
        "
        #scroller {
            width: 120px;
            height: 120px;
            overflow: auto;
            background: #eeeeee;
        }
        #inner-section {
            height: 300px;
            background: #cccccc;
        }
        #sticky {
            position: sticky;
            top: 10px;
            height: 30px;
            background: #ff0000;
        }
        ",
        "<div id='scroller'><div id='inner-section'><div id='sticky'></div></div></div>",
    );

    let scroller = laid.element("scroller").expect("scroller");
    let page = &laid.rendered.layout;

    // Container scroll = 0: sticky sits at y = 0..30 (top of container, not pushed down!).
    let s0 = paint_page(page, 150, 150, (0.0, 0.0), &[]);
    assert!(
        near(pixel_of(&s0, 60, 15), [255, 0, 0], 4),
        "unscrolled sticky should be red at y=15, got {:?}",
        pixel_of(&s0, 60, 15)
    );

    // Container scroll = 100: sticky sticks at top: 10px -> screen y = 10..40!
    let s1 = paint_page(page, 150, 150, (0.0, 0.0), &[(scroller, (0.0, 100.0))]);
    assert!(
        near(pixel_of(&s1, 60, 5), [0xcc, 0xcc, 0xcc], 4),
        "above sticky inside scroll container should be grey, got {:?}",
        pixel_of(&s1, 60, 5)
    );
    assert!(
        near(pixel_of(&s1, 60, 25), [255, 0, 0], 4),
        "sticky inside scroll container should stick at y=10..40 (red at y=25), got {:?}",
        pixel_of(&s1, 60, 25)
    );
}

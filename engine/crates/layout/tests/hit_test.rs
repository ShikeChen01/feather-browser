//! Tests for `Page::hit_test`, `Page::hit_test_with_scrolls`,
//! `Page::scroll_container_at`, and inline `<svg>` replaced-box hooks.

mod common;

use std::cell::RefCell;

use feather_dom::{Namespace, NodeId};
use feather_gfx::{FontLibrary, Image, Surface};
use feather_layout::{Images, Input, layout_scaled};

#[test]
fn hit_test_basic_blocks_inline_links_and_bounds() {
    let laid = common::page(
        "
        #card { width: 200px; height: 80px; }
        #btn { display: inline-block; width: 60px; height: 30px; }
        ",
        "<div id='card'><a id='link' href='/next'>Click</a> <span id='btn'>Go</span></div>",
    );
    let page = &laid.rendered.layout;
    let card = laid.element("card").unwrap();
    let link = laid.element("link").unwrap();
    let btn = laid.element("btn").unwrap();

    // Text inside <a> hits the <a> element itself (at 20px Ahem, "Click" is 100x20 at 0,0).
    assert_eq!(page.hit_test(20.0, 10.0, (0.0, 0.0)), Some(link));
    // Inline-block span after "Click " (120..180, 0..30).
    assert_eq!(page.hit_test(140.0, 15.0, (0.0, 0.0)), Some(btn));
    // Empty area inside #card below line 1 hits #card.
    assert_eq!(page.hit_test(50.0, 60.0, (0.0, 0.0)), Some(card));
    // Below document content hits nothing.
    assert_eq!(page.hit_test(50.0, 200.0, (0.0, 0.0)), None);
    // Non-finite coordinates return None cleanly.
    assert_eq!(page.hit_test(f32::NAN, 10.0, (0.0, 0.0)), None);
    assert_eq!(page.hit_test(10.0, f32::INFINITY, (0.0, 0.0)), None);
}

#[test]
fn hit_test_respects_z_index_and_stacking_order() {
    let laid = common::page(
        "
        #back { position: absolute; left: 0; top: 0; width: 100px; height: 100px; z-index: 1; }
        #top  { position: absolute; left: 0; top: 0; width: 100px; height: 100px; z-index: 10; }
        #mid  { position: absolute; left: 0; top: 0; width: 100px; height: 100px; z-index: 5; }
        #neg  { position: absolute; left: 120px; top: 0; width: 80px; height: 80px; z-index: -1; }
        #norm { margin-left: 120px; width: 80px; height: 80px; }
        ",
        "<div id='top'></div><div id='back'></div><div id='mid'></div>
         <div id='neg'></div><div id='norm'></div>",
    );
    let page = &laid.rendered.layout;
    let top = laid.element("top").unwrap();
    let norm = laid.element("norm").unwrap();

    // #top has highest z-index even though it appears first in DOM.
    assert_eq!(page.hit_test(50.0, 50.0, (0.0, 0.0)), Some(top));
    // Normal flow #norm beats z-index: -1 #neg.
    assert_eq!(page.hit_test(150.0, 40.0, (0.0, 0.0)), Some(norm));
}

#[test]
fn hit_test_skips_pointer_events_none_and_allows_auto_child() {
    let laid = common::page(
        "
        #under { position: absolute; left: 0; top: 0; width: 120px; height: 120px; z-index: 1; }
        #cover {
            position: absolute; left: 0; top: 0; width: 120px; height: 120px; z-index: 5;
            pointer-events: none;
        }
        #hole {
            width: 40px; height: 40px; margin: 40px;
            pointer-events: auto;
        }
        ",
        "<div id='under'></div><div id='cover'><div id='hole'></div></div>",
    );
    let page = &laid.rendered.layout;
    let under = laid.element("under").unwrap();
    let hole = laid.element("hole").unwrap();

    // Outside #hole, #cover has pointer-events: none -> falls through to #under.
    assert_eq!(page.hit_test(10.0, 10.0, (0.0, 0.0)), Some(under));
    // Inside #hole, pointer-events: auto overrides inherited none -> hits #hole.
    assert_eq!(page.hit_test(60.0, 60.0, (0.0, 0.0)), Some(hole));
}

#[test]
fn hit_test_skips_visibility_hidden_and_allows_visible_child() {
    let laid = common::page(
        "
        #under { position: absolute; left: 0; top: 0; width: 120px; height: 120px; z-index: 1; }
        #hidden {
            position: absolute; left: 0; top: 0; width: 120px; height: 120px; z-index: 5;
            visibility: hidden;
        }
        #shown {
            width: 40px; height: 40px; margin: 40px;
            visibility: visible;
        }
        ",
        "<div id='under'></div><div id='hidden'><div id='shown'></div></div>",
    );
    let page = &laid.rendered.layout;
    let under = laid.element("under").unwrap();
    let shown = laid.element("shown").unwrap();

    assert_eq!(page.hit_test(10.0, 10.0, (0.0, 0.0)), Some(under));
    assert_eq!(page.hit_test(60.0, 60.0, (0.0, 0.0)), Some(shown));
}

#[test]
fn hit_test_respects_overflow_clip_border_radius_and_transforms() {
    let laid = common::page(
        "
        #clip { width: 60px; height: 60px; overflow: hidden; }
        #tall { width: 60px; height: 180px; }
        #round {
            position: absolute; left: 100px; top: 0; width: 100px; height: 100px;
            border-radius: 50px;
        }
        #under-round {
            position: absolute; left: 100px; top: 0; width: 100px; height: 100px;
        }
        #shifted {
            position: absolute; left: 250px; top: 0; width: 40px; height: 40px;
            transform: translate(60px, 30px);
        }
        ",
        "<div id='clip'><div id='tall'></div></div>
         <div id='under-round'></div><div id='round'></div>
         <div id='shifted'></div>",
    );
    let page = &laid.rendered.layout;
    let tall = laid.element("tall").unwrap();
    let round = laid.element("round").unwrap();
    let under_round = laid.element("under-round").unwrap();
    let shifted = laid.element("shifted").unwrap();

    // Inside clip -> hits #tall; outside clip below y=60 -> does NOT hit #tall.
    assert_eq!(page.hit_test(30.0, 30.0, (0.0, 0.0)), Some(tall));
    assert_ne!(page.hit_test(30.0, 120.0, (0.0, 0.0)), Some(tall));

    // Rounded circle #round: center hits #round, outer square corner (102, 2) falls through to #under-round.
    assert_eq!(page.hit_test(150.0, 50.0, (0.0, 0.0)), Some(round));
    assert_eq!(page.hit_test(102.0, 2.0, (0.0, 0.0)), Some(under_round));

    // Transformed box: untransformed origin misses, translated position (310..350, 30..70) hits!
    assert_ne!(page.hit_test(270.0, 20.0, (0.0, 0.0)), Some(shifted));
    assert_eq!(page.hit_test(330.0, 50.0, (0.0, 0.0)), Some(shifted));
}

#[test]
fn hit_test_scroll_container_and_scroll_container_at() {
    let laid = common::page(
        "
        #outer {
            width: 200px; height: 160px; overflow: auto;
        }
        #item1 { height: 80px; }
        #item2 { height: 80px; }
        #item3 { height: 80px; }
        #inner {
            width: 120px; height: 60px; overflow: auto;
        }
        #inner-tall { height: 180px; }
        #nonscroll {
            margin-top: 10px; width: 100px; height: 100px; overflow: auto;
        }
        #small-child { height: 30px; }
        #overlay {
            position: absolute; left: 150px; top: 0; width: 50px; height: 50px; z-index: 10;
        }
        ",
        "<div id='outer'>
            <div id='item1'></div>
            <div id='item2'><div id='inner'><div id='inner-tall'></div></div></div>
            <div id='item3'></div>
         </div>
         <div id='nonscroll'><div id='small-child'></div></div>
         <div id='overlay'></div>",
    );
    let page = &laid.rendered.layout;
    let outer = laid.element("outer").unwrap();
    let item1 = laid.element("item1").unwrap();
    let item3 = laid.element("item3").unwrap();
    let inner = laid.element("inner").unwrap();
    let inner_tall = laid.element("inner-tall").unwrap();
    let overlay = laid.element("overlay").unwrap();

    // At container scroll = 0:
    // (50, 40) -> #item1 inside #outer; scroll_container_at -> #outer.
    assert_eq!(page.hit_test_with_scrolls(50.0, 40.0, (0.0, 0.0), &[]), Some(item1));
    assert_eq!(page.scroll_container_at(50.0, 40.0, (0.0, 0.0), &[]), Some(outer));

    // (50, 100) -> inside #inner (y=80..140) -> innermost scrollable container is #inner!
    assert_eq!(
        page.hit_test_with_scrolls(50.0, 100.0, (0.0, 0.0), &[]),
        Some(inner_tall)
    );
    assert_eq!(page.scroll_container_at(50.0, 100.0, (0.0, 0.0), &[]), Some(inner));

    // Scroll #outer by y=80: now #item3 (originally y=160..240) moves to y=80..160!
    let scrolls = [(outer, (0.0, 80.0))];
    assert_eq!(
        page.hit_test_with_scrolls(50.0, 120.0, (0.0, 0.0), &scrolls),
        Some(item3)
    );
    assert_eq!(
        page.scroll_container_at(50.0, 120.0, (0.0, 0.0), &scrolls),
        Some(outer)
    );

    // #nonscroll has overflow: auto but content (30px) <= viewport (100px) -> cannot scroll -> None!
    assert_eq!(page.scroll_container_at(50.0, 200.0, (0.0, 0.0), &[]), None);

    // #overlay sits above #outer at (175, 25) -> hits #overlay, NOT #outer as scroll container!
    assert_eq!(page.hit_test_with_scrolls(175.0, 25.0, (0.0, 0.0), &[]), Some(overlay));
    assert_eq!(page.scroll_container_at(175.0, 25.0, (0.0, 0.0), &[]), None);
}

#[test]
fn hit_test_sticky_and_fixed_across_page_scroll() {
    let laid = common::page(
        "
        .spacer-top { height: 100px; }
        #section { height: 400px; }
        #sticky { position: sticky; top: 20px; height: 50px; }
        .spacer-bottom { height: 600px; }
        #fixed { position: fixed; right: 10px; top: 10px; width: 40px; height: 40px; z-index: 20; }
        ",
        "<div class='spacer-top'></div>
         <div id='section'><div id='sticky'></div></div>
         <div class='spacer-bottom'></div>
         <div id='fixed'></div>",
    );
    let page = &laid.rendered.layout;
    let sticky = laid.element("sticky").unwrap();
    let section = laid.element("section").unwrap();
    let fixed = laid.element("fixed").unwrap();

    // scroll = 0: sticky sits at y=100..150, fixed sits at x=750..790, y=10..50.
    assert_eq!(page.hit_test(50.0, 125.0, (0.0, 0.0)), Some(sticky));
    assert_ne!(page.hit_test(50.0, 45.0, (0.0, 0.0)), Some(sticky));
    assert_eq!(page.hit_test(770.0, 30.0, (0.0, 0.0)), Some(fixed));

    // scroll = 150: sticky sticks at viewport y=20..70!
    assert_eq!(page.hit_test(50.0, 45.0, (0.0, 150.0)), Some(sticky));
    assert_eq!(page.hit_test(50.0, 10.0, (0.0, 150.0)), Some(section));
    assert_eq!(page.hit_test(770.0, 30.0, (0.0, 150.0)), Some(fixed));

    // scroll = 520: sticky scrolled completely out of view (cb bottom=500 -> y=-20).
    assert_ne!(page.hit_test(50.0, 20.0, (0.0, 520.0)), Some(sticky));
    // Fixed element is STILL at (770, 30)!
    assert_eq!(page.hit_test(770.0, 30.0, (0.0, 520.0)), Some(fixed));
}

#[test]
fn inline_svg_replaced_sizing_and_vector_scale_hook() {
    struct MockInlineSvg {
        svg_node: NodeId,
        intrinsic: (u32, u32),
        rasterized: RefCell<Vec<(NodeId, u32, u32)>>,
    }

    impl Images for MockInlineSvg {
        fn image(&self, _address: &str) -> Option<&Image> {
            None
        }

        fn inline_svg_size(&self, node: NodeId) -> Option<(u32, u32)> {
            (node == self.svg_node).then_some(self.intrinsic)
        }

        fn inline_svg_scaled(&self, node: NodeId, width: u32, height: u32) -> Option<Image> {
            if node != self.svg_node {
                return None;
            }
            self.rasterized.borrow_mut().push((node, width, height));
            let mut rgba = Vec::with_capacity((width as usize) * (height as usize) * 4);
            for _ in 0..(width as usize * height as usize) {
                rgba.extend_from_slice(&[0, 180, 90, 255]);
            }
            Image::from_rgba(width, height, &rgba).ok()
        }
    }

    let html = br#"<!doctype html><style>body { margin: 0; }</style>
        <svg id="icon" width="40" height="20" style="display: block; width: 80px"></svg>"#;
    let parsed = feather_viewer::parse_page(html, Some("utf-8"), feather_viewer::Syntax::Html);
    let svg_node = feather_viewer::elements(&parsed.document)
        .find(|&n| parsed.document.known_namespace(n) == Some(Namespace::Svg))
        .expect("svg element");
    let vp = feather_style::Viewport::new(200.0, 200.0);
    let styles = feather_style::compute(&parsed.document, &[], &vp);
    let fonts = FontLibrary::new().unwrap();
    let mock = MockInlineSvg {
        svg_node,
        intrinsic: (40, 20),
        rasterized: RefCell::new(Vec::new()),
    };

    // CSS width=80px + intrinsic 40x20 (2:1 ratio) -> laid out at 80x40;
    // at scale 2.0 -> vector rasterized at 160x80 (NOT clamped to 40x20!).
    let page = layout_scaled(
        &Input {
            document: &parsed.document,
            styles: &styles,
            viewport: (200.0, 200.0),
            fonts: &fonts,
            images: &mock,
            forms: None,
            focus: None,
            keep_text: true,
        },
        2.0,
    );
    let rect = page.border_box(svg_node).expect("svg border box");
    assert_eq!((rect.width, rect.height), (80.0, 40.0));
    assert_eq!(
        mock.rasterized.borrow().as_slice(),
        &[(svg_node, 160, 80)],
        "inline <svg> must rasterize crisply at device-pixel target above intrinsic size"
    );

    // Hit test hits the inline <svg> element!
    assert_eq!(page.hit_test(40.0, 20.0, (0.0, 0.0)), Some(svg_node));

    // Paints the rasterized green SVG pixels onto the surface.
    let mut surface = Surface::new(100, 60, 1.0).unwrap();
    page.paint(&mut surface, (0.0, 0.0)).unwrap();
    let px = surface.read_pixels().unwrap();
    let off = (20 * 100 + 40) * 4;
    assert_eq!(&px[off..off + 3], &[0, 180, 90]);
}

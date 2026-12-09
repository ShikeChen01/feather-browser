//! What painting opacity costs: groups out of view get no bitmap, groups in
//! view get one the size of their content, a group of one item gets none,
//! and the bounds layout gives a group never cut off what it draws.

mod common;

use feather_gfx::Surface;

fn near(a: [u8; 3], b: [u8; 3], tolerance: u8) -> bool {
    a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= tolerance)
}

fn pixel(surface: &Surface, x: u32, y: u32) -> [u8; 3] {
    let pixels = surface.read_pixels().expect("pixels");
    let at = ((y * surface.width() + x) * 4) as usize;
    [pixels[at], pixels[at + 1], pixels[at + 2]]
}

/// 200 faded boxes down a page 20,000 pixels long, each with two
/// overlapping parts so that it needs a bitmap of its own.
fn long_page() -> common::Laid {
    let boxes: String = (0..200)
        .map(|i| format!("<div class='f' id='f{i}'><div class='a'></div><div class='b'></div></div>"))
        .collect();
    common::page(
        "
        .f { position: relative; width: 200px; height: 50px; margin-bottom: 50px; opacity: 0.5; }
        .a { position: absolute; left: 0; top: 0; width: 120px; height: 50px; background: #f00; }
        .b { position: absolute; left: 80px; top: 0; width: 120px; height: 50px; background: #00f; }
        ",
        &boxes,
    )
}

#[test]
fn only_groups_in_view_get_a_bitmap_and_only_as_large_as_they_are() {
    let laid = long_page();
    let stats = laid.rendered.surface.layer_stats();
    // 800 by 600: boxes 0 to 5 show (each 100 pixels apart).
    assert_eq!(stats.groups, 200, "{stats:?}");
    assert!(stats.layers <= 7, "{stats:?}");
    assert!(stats.layers >= 6, "{stats:?}");
    assert!(stats.empty >= 193, "{stats:?}");
    // A 200 by 50 box and its margins, nowhere near the 1.9 MB window.
    assert!(stats.largest_layer_bytes <= 220 * 70 * 4, "{stats:?}");
    assert_eq!(stats.layer_bytes, 0);
    // Group blending is unchanged: the overlap is half blue over white.
    assert!(near(laid.pixel(100, 25), [128, 128, 255], 3), "{:?}", laid.pixel(100, 25));
    assert!(near(laid.pixel(40, 25), [255, 128, 128], 3), "{:?}", laid.pixel(40, 25));

    // Scrolled to the end, the last boxes show, the same way.
    let mut surface = Surface::new(800, 600, 1.0).unwrap();
    let height = laid.rendered.layout.size().1;
    laid.rendered
        .layout
        .paint(&mut surface, (0.0, height - 600.0))
        .unwrap();
    let stats = surface.layer_stats();
    assert!(stats.layers >= 5 && stats.layers <= 7, "{stats:?}");
    assert!(stats.largest_layer_bytes <= 220 * 70 * 4, "{stats:?}");
    let last = laid.at("f199");
    let y = (last[1] - (height - 600.0) + 25.0) as u32;
    assert!(near(pixel(&surface, 100, y), [128, 128, 255], 3), "{:?}", pixel(&surface, 100, y));
}

#[test]
fn a_faded_box_of_one_item_needs_no_bitmap() {
    let laid = common::page(
        "#f { width: 100px; height: 100px; background: #000; opacity: 0.5; }",
        "<div id='f'></div>",
    );
    let stats = laid.rendered.surface.layer_stats();
    assert_eq!((stats.groups, stats.layers, stats.single_items), (1, 0, 1), "{stats:?}");
    assert!(near(laid.pixel(50, 50), [128, 128, 128], 2), "{:?}", laid.pixel(50, 50));
}

#[test]
fn bounds_follow_transforms_shadows_and_fixed_content() {
    let laid = common::page(
        "
        #f { position: relative; width: 100px; height: 100px; opacity: 0.5; }
        #a { width: 100px; height: 100px; background: #f00; }
        #moved { position: absolute; left: 0; top: 0; width: 50px; height: 50px;
                 background: #00f; transform: translate(400px, 200px) rotate(45deg); }
        #shadow { position: absolute; left: 0; top: 0; width: 20px; height: 20px;
                  background: #0f0; box-shadow: 300px 400px 0 0 #000; }
        #pinned { position: fixed; right: 0; bottom: 0; width: 40px; height: 40px;
                  background: #0f0; }
        ",
        "<div id='f'><div id='a'></div><div id='moved'></div><div id='shadow'></div>\
         <div id='pinned'></div></div><div style='height: 3000px'></div>",
    );
    // The transformed child, 400 pixels right of its box: half blue.
    assert!(near(laid.pixel(425, 225), [128, 128, 255], 3), "{:?}", laid.pixel(425, 225));
    // The shadow, 300 and 400 pixels away: half black.
    assert!(near(laid.pixel(310, 410), [128, 128, 128], 3), "{:?}", laid.pixel(310, 410));
    // The fixed child at the window's corner.
    assert!(near(laid.pixel(780, 580), [128, 255, 128], 3), "{:?}", laid.pixel(780, 580));
    // Scrolled, the fixed child stays in the corner.
    let mut surface = Surface::new(800, 600, 1.0).unwrap();
    laid.rendered.layout.paint(&mut surface, (0.0, 1000.0)).unwrap();
    assert!(near(pixel(&surface, 780, 580), [128, 255, 128], 3), "{:?}", pixel(&surface, 780, 580));
}

#[test]
fn groups_scrolled_out_of_a_container_get_no_bitmap() {
    let rows: String = (0..100)
        .map(|_| "<div class='f'><div class='a'></div><div class='b'></div></div>".to_string())
        .collect();
    let laid = common::page(
        "
        #box { width: 300px; height: 200px; overflow: scroll; }
        .f { position: relative; width: 200px; height: 40px; opacity: 0.5; }
        .a { position: absolute; left: 0; width: 120px; height: 40px; background: #f00; }
        .b { position: absolute; left: 80px; width: 120px; height: 40px; background: #00f; }
        ",
        &format!("<div id='box'>{rows}</div>"),
    );
    let stats = laid.rendered.surface.layer_stats();
    // Five rows show in the 200 pixels of the container.
    assert!(stats.layers <= 6, "{stats:?}");
    assert!(near(laid.pixel(100, 20), [128, 128, 255], 3), "{:?}", laid.pixel(100, 20));
    // Scrolled inside, other rows show, and still only those get bitmaps.
    let container = laid.element("box").unwrap();
    let mut surface = Surface::new(800, 600, 1.0).unwrap();
    laid.rendered
        .layout
        .paint_with_scrolls(&mut surface, (0.0, 0.0), &[(container, (0.0, 2000.0))])
        .unwrap();
    let stats = surface.layer_stats();
    assert!(stats.layers <= 6 && stats.layers >= 4, "{stats:?}");
    assert!(near(pixel(&surface, 100, 20), [128, 128, 255], 3), "{:?}", pixel(&surface, 100, 20));
}

#[test]
fn three_thousand_nested_and_sibling_faded_boxes_stay_bounded() {
    let mut body = String::new();
    for _ in 0..3000 {
        body.push_str("<div class='n'><span>x</span>");
    }
    for _ in 0..3000 {
        body.push_str("</div>");
    }
    body.push_str("<div style='padding-top: 220px'>");
    for _ in 0..3000 {
        body.push_str("<div class='s'><span>x</span></div>");
    }
    body.push_str("</div>");
    let before = feather_gfx::process_private_bytes();
    let laid = common::page(
        "
        .n { position: absolute; left: 0.1px; top: 0.1px; width: 300px; height: 200px;
             opacity: 0.99; background: rgba(255, 0, 0, 0.01); }
        .s { display: inline-block; width: 20px; height: 20px; opacity: 0.5;
             background: #00f; }
        ",
        &body,
    );
    let stats = laid.rendered.surface.layer_stats();
    let grown = feather_gfx::process_private_bytes().saturating_sub(before);
    println!("{stats:?}; private bytes +{} MB", grown >> 20);
    // All of them on screen at once, one inside the other.
    assert_eq!(stats.groups, 6000, "{stats:?}");
    assert!(stats.over_budget > 0, "{stats:?}");
    assert!(stats.peak_layer_bytes <= stats.layer_budget, "{stats:?}");
    // Everything the page holds, with layers inside their budget.
    assert!(grown < 512 << 20, "{grown} bytes");
}

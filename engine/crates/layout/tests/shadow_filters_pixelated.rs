//! Rendered pixel-probe integration tests for:
//! - Declarative Shadow DOM flat-tree layout, `:host`, `::slotted()`, fallback slots,
//!   and hiding unslotted light-DOM children
//! - CSS `filter` (`invert`, `grayscale`, `blur`)
//! - CSS `clip-path` (`polygon`, `circle`, `ellipse`, `inset(... round ...)`)
//! - CSS `image-rendering: pixelated` vs bilinear `auto` (on `<img>` and `background-image`)
//! - `<video poster="...">` rendering and live-frame precedence

use feather_dom::NodeId;
use feather_gfx::{FontLibrary, Image, Surface};
use feather_layout::{Images, Input, Page};
use feather_style::{Viewport, compute, query_selector};

fn load_html(html: &str, css: &str) -> feather_viewer::Page {
    let full = format!("<!doctype html><style>{css}</style>{html}");
    let encoded = full.replace('%', "%25").replace('#', "%23");
    let client = feather_net::Client::new("FeatherLayoutShadowTest/1.0").expect("client");
    let url = format!("data:text/html;charset=utf-8,{encoded}");
    feather_viewer::load(&client, &url).expect("load html")
}

fn layout_loaded(
    loaded: &feather_viewer::Page,
    viewport: (f32, f32),
    images: &dyn Images,
) -> Page {
    let vp = Viewport::new(viewport.0, viewport.1);
    let sheet_refs: Vec<_> = loaded
        .sheets
        .iter()
        .filter_map(|s| s.style_ref(&vp))
        .collect();
    let styles = compute(&loaded.document, &sheet_refs, &vp);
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

fn layout_doc(
    html: &str,
    css: &str,
    viewport: (f32, f32),
    images: &dyn Images,
) -> (feather_viewer::Page, Page) {
    let loaded = load_html(html, css);
    let page = layout_loaded(&loaded, viewport, images);
    (loaded, page)
}

fn render(page: &Page, w: u32, h: u32) -> Vec<u8> {
    let mut surface = Surface::new(w, h, 1.0).expect("surface");
    page.paint(&mut surface, (0.0, 0.0)).expect("paint");
    surface.read_pixels().expect("read pixels")
}

fn px(rgba: &[u8], w: u32, x: u32, y: u32) -> [u8; 3] {
    let i = ((y * w + x) * 4) as usize;
    [rgba[i], rgba[i + 1], rgba[i + 2]]
}

fn near(actual: [u8; 3], expected: [u8; 3], tol: u8) -> bool {
    actual[0].abs_diff(expected[0]) <= tol
        && actual[1].abs_diff(expected[1]) <= tol
        && actual[2].abs_diff(expected[2]) <= tol
}

struct NoImages;
impl Images for NoImages {
    fn image(&self, _address: &str) -> Option<&Image> {
        None
    }
}

struct MapImages {
    entries: Vec<(&'static str, Image)>,
    live_video: Option<(NodeId, Image)>,
}

impl Images for MapImages {
    fn image(&self, address: &str) -> Option<&Image> {
        self.entries
            .iter()
            .find(|&&(name, _)| name == address)
            .map(|(_, img)| img)
    }

    fn video_size(&self, node: NodeId) -> Option<(u32, u32)> {
        self.live_video
            .as_ref()
            .filter(|(n, _)| *n == node)
            .map(|(_, img)| (img.width(), img.height()))
    }

    fn canvas_bitmap(&self, node: NodeId, _width: u32, _height: u32) -> Option<Image> {
        self.live_video
            .as_ref()
            .filter(|(n, _)| *n == node)
            .map(|(_, img)| img.clone())
    }
}

fn solid_image(w: u32, h: u32, rgba: [u8; 4]) -> Image {
    let mut buf = Vec::with_capacity((w as usize) * (h as usize) * 4);
    for _ in 0..(w as usize * h as usize) {
        buf.extend_from_slice(&rgba);
    }
    Image::from_rgba(w, h, &buf).expect("solid image")
}

#[test]
fn shadow_dom_flat_tree_renders_shadow_slotted_fallback_and_hides_unslotted() {
    let html = r#"<!doctype html>
        <div id="host">
            <template shadowrootmode="open">
                <style>
                    :host { display: block; width: 100px; }
                    .shadow-bar { height: 30px; background: #00aa00; }
                    ::slotted(.slotted-box) { display: block; height: 30px; background: #0000ff; }
                    .fallback-box { height: 30px; background: #ffff00; }
                </style>
                <div class="shadow-bar"></div>
                <slot name="main"></slot>
                <slot name="empty"><div class="fallback-box"></div></slot>
            </template>
            <div class="slotted-box" slot="main"></div>
            <div class="unslotted" slot="nowhere" style="height: 40px; background: #ff0000;"></div>
        </div>
    "#;
    let css = "body { margin: 0; }";
    let (_, page) = layout_doc(html, css, (120.0, 140.0), &NoImages);
    let buf = render(&page, 120, 140);

    // y=0..30: shadow-bar (green #00aa00).
    assert!(
        near(px(&buf, 120, 50, 15), [0, 0xaa, 0], 2),
        "expected green shadow bar, got {:?}",
        px(&buf, 120, 50, 15)
    );
    // y=30..60: slotted light-DOM child styled by `::slotted(.slotted-box)` (blue #0000ff).
    assert!(
        near(px(&buf, 120, 50, 45), [0, 0, 255], 2),
        "expected blue slotted box, got {:?}",
        px(&buf, 120, 50, 45)
    );
    // y=60..90: unassigned slot fallback (yellow #ffff00).
    assert!(
        near(px(&buf, 120, 50, 75), [255, 255, 0], 2),
        "expected yellow fallback box, got {:?}",
        px(&buf, 120, 50, 75)
    );
    // y=90..140: background white — unslotted red child must NOT render anywhere.
    assert!(
        near(px(&buf, 120, 50, 105), [255, 255, 255], 2),
        "expected white below host (unslotted hidden), got {:?}",
        px(&buf, 120, 50, 105)
    );
    for y in 0..140 {
        let p = px(&buf, 120, 50, y);
        assert!(
            !(p[0] > 220 && p[1] < 30 && p[2] < 30),
            "unslotted red pixel leaked at y={y}: {p:?}"
        );
    }
}

#[test]
fn css_filter_invert_grayscale_and_blur() {
    let html = r#"<!doctype html>
        <div id="inv"></div>
        <div id="gray"></div>
        <div id="blur"></div>
    "#;
    let css = r#"
        body { margin: 0; background: #ffffff; }
        #inv  { width: 40px; height: 40px; background: #ff0000; filter: invert(1); }
        #gray { width: 40px; height: 40px; background: #ff0000; filter: grayscale(1); }
        #blur { margin: 16px; width: 40px; height: 40px; background: #ff0000; filter: blur(4px); }
    "#;
    let (_, page) = layout_doc(html, css, (120.0, 160.0), &NoImages);
    let buf = render(&page, 120, 160);

    // `#inv` (0,0)-(40,40): red #FF0000 inverted -> cyan #00FFFF.
    let inv_px = px(&buf, 120, 20, 20);
    assert!(
        near(inv_px, [0, 255, 255], 4),
        "invert(1) on red should be cyan, got {inv_px:?}"
    );

    // `#gray` (0,40)-(40,80): red #FF0000 greyscaled -> neutral grey (R ~= G ~= B, neither 0 nor 255).
    let gray_px = px(&buf, 120, 20, 60);
    assert!(
        gray_px[0].abs_diff(gray_px[1]) <= 3 && gray_px[1].abs_diff(gray_px[2]) <= 3,
        "grayscale(1) should have R==G==B, got {gray_px:?}"
    );
    assert!(
        gray_px[0] > 20 && gray_px[0] < 160,
        "grayscale(1) on pure red should be mid-dark grey, got {gray_px:?}"
    );

    // `#blur` (16,96)-(56,136): center is red-ish; pixel 2px outside right edge (58, 116)
    // acquires a soft red halo blended with white (not pure white, not pure red).
    let blur_halo = px(&buf, 120, 58, 116);
    assert!(
        blur_halo[0] > 200 && blur_halo[1] < 245 && blur_halo[1] > 40,
        "blur(4px) should soften edge into a blended halo, got {blur_halo:?}"
    );
}

#[test]
fn css_clip_path_polygon_circle_ellipse_and_rounded_inset() {
    let html = r#"<!doctype html>
        <div id="poly"></div>
        <div id="circle"></div>
        <div id="ellipse"></div>
        <div id="inset"></div>
    "#;
    let css = r#"
        body { margin: 0; background: #ffffff; }
        #poly    { position: absolute; left: 0;   top: 0;   width: 100px; height: 100px; background: #ff0000; clip-path: polygon(0 0, 100% 0, 0 100%); }
        #circle  { position: absolute; left: 100px; top: 0; width: 100px; height: 100px; background: #0000ff; clip-path: circle(30px at 50px 50px); }
        #ellipse { position: absolute; left: 0;   top: 100px; width: 100px; height: 100px; background: #00aa00; clip-path: ellipse(40px 20px at 50px 50px); }
        #inset   { position: absolute; left: 100px; top: 100px; width: 100px; height: 100px; background: #ff0000; clip-path: inset(10px 20px 10px 20px round 16px); }
    "#;
    let (_, page) = layout_doc(html, css, (200.0, 200.0), &NoImages);
    let buf = render(&page, 200, 200);

    // Polygon triangle (0,0)-(100,0)-(0,100): top-left red, bottom-right clipped white.
    assert!(near(px(&buf, 200, 15, 15), [255, 0, 0], 2));
    assert!(near(px(&buf, 200, 85, 85), [255, 255, 255], 2));

    // Circle centered at (150, 50) radius 30: center blue, corner (105, 5) clipped white.
    assert!(near(px(&buf, 200, 150, 50), [0, 0, 255], 2));
    assert!(near(px(&buf, 200, 105, 5), [255, 255, 255], 2));

    // Ellipse centered at (50, 150) rx=40 ry=20: center & (80, 150) green, (50, 180) clipped white.
    assert!(near(px(&buf, 200, 50, 150), [0, 0xaa, 0], 2));
    assert!(near(px(&buf, 200, 80, 150), [0, 0xaa, 0], 2));
    assert!(near(px(&buf, 200, 50, 180), [255, 255, 255], 2));

    // Inset(10px 20px round 16px) in (100,100)-(200,200) -> inner rect (120,110)-(180,190):
    // center (150, 150) red; outside inset (105, 150) white; rounded corner cutout (121, 111) white.
    assert!(near(px(&buf, 200, 150, 150), [255, 0, 0], 2));
    assert!(near(px(&buf, 200, 105, 150), [255, 255, 255], 2));
    assert!(near(px(&buf, 200, 121, 111), [255, 255, 255], 2));
}

#[test]
fn image_rendering_pixelated_vs_auto_on_img_and_background() {
    // 2x1 image: left pixel pure red, right pixel pure blue.
    let two_px = Image::from_rgba(2, 1, &[255, 0, 0, 255, 0, 0, 255, 255]).expect("2x1 image");
    let images = MapImages {
        entries: vec![("split.png", two_px)],
        live_video: None,
    };
    let html = r#"<!doctype html>
        <img id="pix" src="split.png">
        <img id="smooth" src="split.png">
        <div id="bgpix"></div>
    "#;
    let css = r#"
        body { margin: 0; background: #ffffff; }
        #pix    { display: block; width: 100px; height: 20px; image-rendering: pixelated; }
        #smooth { display: block; width: 100px; height: 20px; image-rendering: auto; }
        #bgpix  { width: 100px; height: 20px; background: url(split.png) no-repeat; background-size: 100px 20px; image-rendering: pixelated; }
    "#;
    let (_, page) = layout_doc(html, css, (100.0, 60.0), &images);
    let buf = render(&page, 100, 60);

    // Pixelated `<img>` (y=0..20): x=48 must stay pure red, x=51 must stay pure blue (zero blending).
    let pix_l = px(&buf, 100, 48, 10);
    let pix_r = px(&buf, 100, 51, 10);
    assert!(
        near(pix_l, [255, 0, 0], 2),
        "pixelated img left of seam should be pure red, got {pix_l:?}"
    );
    assert!(
        near(pix_r, [0, 0, 255], 2),
        "pixelated img right of seam should be pure blue, got {pix_r:?}"
    );

    // Auto (bilinear) `<img>` (y=20..40): x=48..51 near the seam blends red + blue into purple.
    let smooth_mid = px(&buf, 100, 49, 30);
    assert!(
        smooth_mid[0] > 40 && smooth_mid[2] > 40,
        "auto bilinear img should blend red and blue near seam, got {smooth_mid:?}"
    );

    // Pixelated `background-image` (y=40..60): crisp red/blue seam with no blending.
    let bg_l = px(&buf, 100, 48, 50);
    let bg_r = px(&buf, 100, 51, 50);
    assert!(
        near(bg_l, [255, 0, 0], 2),
        "pixelated background left of seam should be pure red, got {bg_l:?}"
    );
    assert!(
        near(bg_r, [0, 0, 255], 2),
        "pixelated background right of seam should be pure blue, got {bg_r:?}"
    );
}

#[test]
fn video_poster_renders_when_no_frame_and_yields_to_live_frame() {
    let poster = solid_image(64, 48, [255, 0, 255, 255]);
    let images_poster_only = MapImages {
        entries: vec![("poster.png", poster.clone())],
        live_video: None,
    };
    let html = r#"<!doctype html><video id="v" poster="poster.png"></video>"#;
    let css = "body { margin: 0; background: #ffffff; }";

    // Case 1: No live video frame -> poster intrinsic size (64x48) and magenta pixels painted.
    let (loaded, page) = layout_doc(html, css, (120.0, 100.0), &images_poster_only);
    let video_node = query_selector(&loaded.document, loaded.document.root(), "#v")
        .unwrap()
        .unwrap();
    let rect = page.border_box(video_node).expect("video border box");
    assert!((rect.width - 64.0).abs() < 0.5, "poster width: {rect:?}");
    assert!((rect.height - 48.0).abs() < 0.5, "poster height: {rect:?}");
    let buf = render(&page, 120, 100);
    assert!(
        near(px(&buf, 120, 32, 24), [255, 0, 255], 2),
        "video should paint magenta poster, got {:?}",
        px(&buf, 120, 32, 24)
    );

    // Case 2: Live video frame present -> live frame size (80x40) and green pixels painted.
    let live_frame = solid_image(80, 40, [0, 200, 0, 255]);
    let images_live = MapImages {
        entries: vec![("poster.png", poster)],
        live_video: Some((video_node, live_frame)),
    };
    let page_live = layout_loaded(&loaded, (120.0, 100.0), &images_live);
    let rect_live = page_live.border_box(video_node).expect("live video box");
    assert!((rect_live.width - 80.0).abs() < 0.5, "live width: {rect_live:?}");
    assert!((rect_live.height - 40.0).abs() < 0.5, "live height: {rect_live:?}");
    let buf_live = render(&page_live, 120, 100);
    assert!(
        near(px(&buf_live, 120, 40, 20), [0, 200, 0], 2),
        "live video should override poster with green frame, got {:?}",
        px(&buf_live, 120, 40, 20)
    );
}

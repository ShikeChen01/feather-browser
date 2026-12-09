//! Pixel tests for style sheets, masks, patterns, markers, filters, text,
//! images and conditional processing, and caps on hostile input.

use feather_svg::{ExternalImage, ImageSource, RenderOptions, SvgDocument};

fn render(svg: &str, w: u32, h: u32) -> Vec<u8> {
    SvgDocument::parse_str(svg)
        .expect("parse")
        .render_rgba(w, h)
        .expect("render")
}

fn px(rgba: &[u8], w: u32, x: u32, y: u32) -> [u8; 4] {
    let o = ((y * w + x) * 4) as usize;
    [rgba[o], rgba[o + 1], rgba[o + 2], rgba[o + 3]]
}

fn near(a: [u8; 4], b: [u8; 4], tol: u8, label: &str) {
    for i in 0..4 {
        assert!(a[i].abs_diff(b[i]) <= tol, "{label}: got {a:?}, want {b:?}");
    }
}

const LIME: [u8; 4] = [0, 255, 0, 255];
const RED: [u8; 4] = [255, 0, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const CLEAR: [u8; 4] = [0, 0, 0, 0];

#[test]
fn style_sheets_selectors_and_cascade() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="10">
        <style>
          rect { fill: red }
          .a { fill: lime }
          #b { fill: blue }
          .c { fill: lime !important }
          @media (min-width: 1px) { .d { fill: lime } }
          g > .e { fill: lime }
        </style>
        <rect class="a" x="0" width="5" height="10" fill="blue"/>
        <rect id="b" class="a" x="5" width="5" height="10"/>
        <rect class="c" x="10" width="5" height="10" style="fill: red"/>
        <rect class="d" x="15" width="5" height="10"/>
        <g><rect class="e" x="20" width="5" height="10"/></g>
        <rect x="25" width="5" height="10" fill="blue"/>
    </svg>"##;
    let img = render(svg, 40, 10);
    near(px(&img, 40, 2, 5), LIME, 0, "class beats attribute");
    near(px(&img, 40, 7, 5), BLUE, 0, "id beats class");
    near(px(&img, 40, 12, 5), LIME, 0, "!important beats inline");
    near(px(&img, 40, 17, 5), LIME, 0, "@media");
    near(px(&img, 40, 22, 5), LIME, 0, "child combinator");
    near(px(&img, 40, 27, 5), RED, 0, "type selector beats attribute");
}

#[test]
fn extra_style_sheets_apply_before_the_documents_own() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10">
        <rect class="x" width="10" height="10"/></svg>"##;
    let doc = SvgDocument::parse_with_stylesheets(svg.as_bytes(), &[".x { fill: lime }"]).unwrap();
    let img = doc.render_rgba(10, 10).unwrap();
    near(px(&img, 10, 5, 5), LIME, 0, "page sheet");
}

#[test]
fn inheritance_and_current_color() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10">
        <g style="color: lime" fill="currentColor">
          <rect width="10" height="10"/>
          <rect x="10" width="10" height="10" style="color: blue"/>
        </g></svg>"##;
    let img = render(svg, 20, 10);
    near(px(&img, 20, 5, 5), LIME, 0, "inherited currentColor");
    near(
        px(&img, 20, 15, 5),
        BLUE,
        0,
        "currentColor uses the element's color",
    );
}

#[test]
fn masks_luminance_and_alpha() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="30" height="10">
        <mask id="m" maskUnits="userSpaceOnUse" x="0" y="0" width="30" height="10">
          <rect width="10" height="10" fill="white"/>
          <rect x="10" width="10" height="10" fill="black"/>
        </mask>
        <mask id="a" style="mask-type: alpha">
          <rect x="20" width="10" height="10" fill="black"/>
        </mask>
        <rect width="20" height="10" fill="lime" mask="url(#m)"/>
        <rect x="20" width="10" height="10" fill="lime" mask="url(#a)"/>
    </svg>"##;
    let img = render(svg, 30, 10);
    near(px(&img, 30, 5, 5), LIME, 1, "white shows");
    near(px(&img, 30, 15, 5), CLEAR, 1, "black hides");
    near(px(&img, 30, 25, 5), LIME, 1, "alpha mask ignores colour");
}

#[test]
fn patterns_tile_with_units_and_view_box() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20">
        <pattern id="p" patternUnits="userSpaceOnUse" width="10" height="10">
          <rect width="10" height="10" fill="lime"/>
          <rect width="5" height="5" fill="blue"/>
        </pattern>
        <pattern id="v" width="0.5" height="1" viewBox="0 0 1 1" preserveAspectRatio="none">
          <rect width="1" height="1" fill="lime"/>
        </pattern>
        <rect width="20" height="20" fill="url(#p)"/>
        <rect x="20" width="20" height="20" fill="url(#v)"/>
    </svg>"##;
    let img = render(svg, 40, 20);
    near(px(&img, 40, 2, 2), BLUE, 2, "tile corner");
    near(px(&img, 40, 12, 12), BLUE, 2, "next tile corner");
    near(px(&img, 40, 7, 7), LIME, 2, "tile body");
    near(px(&img, 40, 30, 10), LIME, 2, "bbox pattern with viewBox");
}

#[test]
fn markers_orient_and_units() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40">
        <marker id="m" markerWidth="4" markerHeight="4" refX="2" refY="2" orient="auto">
          <rect width="4" height="4" fill="lime"/>
        </marker>
        <path d="M 5 20 L 35 20" stroke="black" stroke-width="2" marker-end="url(#m)"/>
    </svg>"##;
    let img = render(svg, 40, 40);
    // Marker scaled by stroke width 2: an 8 by 8 square centred on (35, 20).
    near(px(&img, 40, 37, 22), LIME, 2, "marker at the end");
    near(px(&img, 40, 3, 22), CLEAR, 0, "no start marker");
}

#[test]
fn markers_do_not_recurse() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20">
        <marker id="m" markerWidth="10" markerHeight="10" markerUnits="userSpaceOnUse">
          <path d="M0 0 L5 5" stroke="lime" marker-start="url(#m)" marker-end="url(#m)"/>
        </marker>
        <path d="M 1 1 L 5 5 L 9 9 L 12 12" marker-mid="url(#m)" stroke="black"/>
    </svg>"##;
    let _ = render(svg, 20, 20);
}

#[test]
fn filters_flood_offset_blur_and_composite() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="60" height="20">
        <filter id="flood" x="0" y="0" width="1" height="1">
          <feFlood flood-color="lime"/>
        </filter>
        <filter id="off" filterUnits="userSpaceOnUse" x="20" y="0" width="20" height="20">
          <feOffset dx="5" dy="0"/>
        </filter>
        <filter id="blur" filterUnits="userSpaceOnUse" x="40" y="0" width="20" height="20">
          <feGaussianBlur stdDeviation="3"/>
        </filter>
        <rect width="20" height="20" fill="red" filter="url(#flood)"/>
        <rect x="20" width="10" height="20" fill="lime" filter="url(#off)"/>
        <rect x="45" y="5" width="10" height="10" fill="black" filter="url(#blur)"/>
    </svg>"##;
    let img = render(svg, 60, 20);
    near(px(&img, 60, 10, 10), LIME, 1, "flood fills the region");
    near(px(&img, 60, 22, 10), CLEAR, 0, "offset moves away");
    near(px(&img, 60, 33, 10), LIME, 1, "offset moves to");
    let edge = px(&img, 60, 44, 10)[3];
    let centre = px(&img, 60, 50, 10)[3];
    assert!(edge > 10 && edge < 200, "blur spreads: {edge}");
    assert!(centre > edge, "blur keeps the middle darker: {centre}");
}

#[test]
fn filters_matrix_transfer_merge_and_shadow() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40">
        <filter id="gray" color-interpolation-filters="sRGB">
          <feColorMatrix type="matrix" values="0 1 0 0 0  1 0 0 0 0  0 0 1 0 0  0 0 0 1 0"/>
        </filter>
        <filter id="tr" color-interpolation-filters="sRGB">
          <feComponentTransfer>
            <feFuncR type="linear" slope="0"/>
            <feFuncG type="table" tableValues="1 1"/>
          </feComponentTransfer>
        </filter>
        <filter id="merge" color-interpolation-filters="sRGB">
          <feFlood flood-color="blue" result="b"/>
          <feComposite in="SourceGraphic" in2="b" operator="in" result="c"/>
          <feMerge><feMergeNode in="b"/><feMergeNode in="c"/></feMerge>
        </filter>
        <filter id="shadow" filterUnits="userSpaceOnUse" x="20" y="20" width="20" height="20">
          <feDropShadow dx="4" dy="4" stdDeviation="0" flood-color="blue"/>
        </filter>
        <rect width="20" height="20" fill="red" filter="url(#gray)"/>
        <rect x="20" width="20" height="20" fill="red" filter="url(#tr)"/>
        <rect y="20" width="20" height="20" fill="lime" filter="url(#merge)"/>
        <rect x="22" y="22" width="10" height="10" fill="lime" filter="url(#shadow)"/>
    </svg>"##;
    let img = render(svg, 40, 40);
    near(px(&img, 40, 10, 10), LIME, 1, "matrix swaps red and green");
    near(px(&img, 40, 30, 10), LIME, 1, "transfer functions");
    near(
        px(&img, 40, 10, 30),
        LIME,
        1,
        "merge puts the source over the flood",
    );
    near(px(&img, 40, 25, 25), LIME, 1, "shadow under the source");
    near(px(&img, 40, 34, 34), BLUE, 1, "shadow offset");
}

#[test]
fn missing_and_empty_filters() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10">
        <filter id="empty"/>
        <rect width="10" height="10" fill="lime" filter="url(#nothing)"/>
        <rect x="10" width="10" height="10" fill="red" filter="url(#empty)"/>
    </svg>"##;
    let img = render(svg, 20, 10);
    near(
        px(&img, 20, 5, 5),
        LIME,
        0,
        "missing filter: drawn unfiltered",
    );
    near(px(&img, 20, 15, 5), CLEAR, 0, "empty filter: not drawn");
}

#[test]
fn text_draws_glyphs_and_anchors() {
    let start = r##"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="50">
        <text x="100" y="40" font-size="30" fill="black">Hello</text></svg>"##;
    let end = r##"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="50">
        <text x="100" y="40" font-size="30" fill="black" text-anchor="end">Hello</text></svg>"##;
    let ink = |img: &[u8]| -> Option<(u32, u32)> {
        let mut r: Option<(u32, u32)> = None;
        for y in 0..50 {
            for x in 0..200 {
                if px(img, 200, x, y)[3] > 128 {
                    r = Some(r.map_or((x, x), |(a, b)| (a.min(x), b.max(x))));
                }
            }
        }
        r
    };
    let Some((s0, _)) = ink(&render(start, 200, 50)) else {
        // No fonts on this machine: nothing to measure.
        return;
    };
    let (_, e1) = ink(&render(end, 200, 50)).expect("anchored text drawn");
    assert!(s0 >= 99, "start anchor begins at x: {s0}");
    assert!(e1 <= 101, "end anchor ends at x: {e1}");
}

#[test]
fn text_positions_per_character() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
        <text x="10 60" y="30 80" font-size="30" fill="black">II</text></svg>"##;
    let img = render(svg, 100, 100);
    let any = |x0: u32, y0: u32| {
        (y0..y0 + 40).any(|y| (x0..x0 + 30).any(|x| px(&img, 100, x, y)[3] > 128))
    };
    if !any(5, 0) {
        return; // No fonts.
    }
    assert!(any(55, 50), "second glyph at its own x and y");
}

struct Pictures;

impl ImageSource for Pictures {
    fn image(&self, href: &str) -> Option<ExternalImage> {
        (href == "lime.png").then(|| ExternalImage::Rgba {
            width: 2,
            height: 2,
            rgba: [0, 255, 0, 255].repeat(4),
        })
    }
}

#[test]
fn images_from_data_urls_and_the_host() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="30" height="10">
        <image width="10" height="10" href="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='4' height='4'%3E%3Crect width='4' height='4' fill='lime'/%3E%3C/svg%3E"/>
        <image x="10" width="10" height="10" xlink:href="lime.png"/>
        <image x="20" width="10" height="10" href="missing.png"/>
    </svg>"##;
    let doc = SvgDocument::parse_str(svg).unwrap();
    assert_eq!(doc.image_hrefs(), vec!["lime.png", "missing.png"]);
    let options = RenderOptions {
        images: Some(&Pictures),
        ..RenderOptions::default()
    };
    let img = doc.render_rgba_with(30, 10, &options).unwrap();
    near(px(&img, 30, 5, 5), LIME, 1, "data: SVG image");
    near(px(&img, 30, 15, 5), LIME, 1, "host image");
    near(px(&img, 30, 25, 5), CLEAR, 0, "missing image");
    let plain = doc.render_rgba(30, 10).unwrap();
    near(px(&plain, 30, 15, 5), CLEAR, 0, "no host: not drawn");
}

#[test]
fn switch_and_conditions() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10">
        <switch>
          <rect width="10" height="10" fill="red" requiredExtensions="http://example.org/none"/>
          <rect width="10" height="10" fill="lime"/>
          <rect width="10" height="10" fill="red"/>
        </switch>
        <rect x="10" width="10" height="10" fill="lime"/>
        <rect x="10" width="10" height="10" fill="red" systemLanguage="x-none"/>
    </svg>"##;
    let img = render(svg, 20, 10);
    near(px(&img, 20, 5, 5), LIME, 0, "first true child");
    near(px(&img, 20, 15, 5), LIME, 0, "false condition not drawn");
}

#[test]
fn nested_svg_clips_and_paint_order() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20">
        <svg width="10" height="10"><rect width="20" height="20" fill="lime"/></svg>
        <rect x="25" y="5" width="10" height="10" fill="lime" stroke="red" stroke-width="4" paint-order="stroke"/>
    </svg>"##;
    let img = render(svg, 40, 20);
    near(px(&img, 40, 5, 5), LIME, 0, "inside the nested viewport");
    near(
        px(&img, 40, 15, 15),
        CLEAR,
        0,
        "clipped by the nested viewport",
    );
    near(px(&img, 40, 26, 6), LIME, 0, "fill over stroke");
    near(px(&img, 40, 24, 10), RED, 0, "outer half of the stroke");
}

#[test]
fn hostile_effects_stay_bounded() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64">
        <filter id="f" x="-1e9" y="-1e9" width="1e10" height="1e10" filterUnits="userSpaceOnUse">
          <feGaussianBlur stdDeviation="1e9"/><feMorphology radius="1e9"/>
          <feOffset dx="1e300" dy="-1e300"/>
        </filter>
        <pattern id="p" patternUnits="userSpaceOnUse" width="1e-9" height="1e-9">
          <rect width="1" height="1" fill="url(#p)"/>
        </pattern>
        <pattern id="q" patternUnits="userSpaceOnUse" width="1e9" height="1e9" href="#r"/>
        <pattern id="r" href="#q"><rect width="10" height="10" fill="url(#q)"/></pattern>
        <mask id="m"><rect width="64" height="64" fill="white" mask="url(#m)"/></mask>
        <clipPath id="c" clip-path="url(#c)"><rect width="10" height="10"/></clipPath>
        <rect width="64" height="64" fill="lime" filter="url(#f)"/>
        <rect width="64" height="64" fill="url(#p)"/>
        <rect width="64" height="64" fill="url(#q)"/>
        <rect width="64" height="64" fill="url(#r)"/>
        <rect width="64" height="64" fill="lime" mask="url(#m)"/>
        <rect width="64" height="64" fill="lime" clip-path="url(#c)"/>
        <image width="64" height="64" href="data:;base64,!!!"/>
        <text x="0" y="10" rotate="1e308" dx="1e308">x</text>
    </svg>"##;
    let _ = render(svg, 64, 64);
}

#[test]
fn hostile_many_layers_and_markers() {
    let mut s = String::from(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32">
        <marker id="m" markerWidth="2" markerHeight="2"><rect width="2" height="2" opacity="0.5"/></marker>"##,
    );
    for _ in 0..200 {
        s.push_str(r#"<g opacity="0.9" filter="url(#none)" mask="url(#none)">"#);
    }
    let mut d = String::from("M0 0");
    for i in 0..5000 {
        d.push_str(&format!(" L{} {}", i % 32, (i * 7) % 32));
    }
    s.push_str(&format!(
        r#"<path d="{d}" marker-mid="url(#m)" stroke="black"/>"#
    ));
    for _ in 0..200 {
        s.push_str("</g>");
    }
    s.push_str("</svg>");
    let _ = render(&s, 32, 32);
}

#[test]
fn markup_serialized_as_html_still_parses() {
    // An inline `<svg>` serialized by an HTML serializer: void elements
    // inside `<metadata>` are left open.
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><metadata><link xmlns="http://www.w3.org/1999/xhtml" rel="match" href="a.html"><meta name="assert" content="x > y"></metadata><rect width="10" height="10" fill="lime"/></svg>"##;
    let doc = SvgDocument::parse_str(svg);
    let img = doc.expect("parsed").render_rgba(10, 10).unwrap();
    near(
        px(&img, 10, 5, 5),
        LIME,
        0,
        "drawn after the open void elements",
    );
}

#[test]
fn context_paint_from_use_and_markers() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20">
      <defs>
        <rect id="r" width="10" height="10" fill="context-fill" stroke="none"/>
        <marker id="m" markerUnits="userSpaceOnUse" markerWidth="6" markerHeight="6" refX="3" refY="3">
          <rect width="6" height="6" fill="context-stroke"/>
        </marker>
      </defs>
      <use href="#r" fill="lime"/>
      <path d="M25 5 L35 5" stroke="blue" stroke-width="1" marker-start="url(#m)"/>
      <rect x="0" y="12" width="6" height="6" fill="context-fill"/>
    </svg>"##;
    let img = render(svg, 40, 20);
    near(px(&img, 40, 5, 5), LIME, 0, "context-fill from <use>");
    near(px(&img, 40, 23, 3), BLUE, 0, "marker context-stroke");
    near(px(&img, 40, 3, 15), CLEAR, 0, "no context: none");
}

#[test]
fn mix_blend_mode_and_inner_svg_css_size() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20">
      <rect width="20" height="10" fill="#ff0000"/>
      <rect width="20" height="10" fill="#00ff00" style="mix-blend-mode: screen"/>
      <svg y="10" style="width: 2px; height: 2px"><rect width="20" height="10" fill="blue"/></svg>
    </svg>"##;
    let img = render(svg, 20, 20);
    near(
        px(&img, 20, 5, 5),
        [255, 255, 0, 255],
        1,
        "screen of red and lime",
    );
    near(
        px(&img, 20, 15, 15),
        BLUE,
        0,
        "CSS width does not size an inner svg",
    );
}

#[test]
fn image_preserve_aspect_ratio_replaces_the_svg_root() {
    // The picture's viewBox is stretched by the image's
    // preserveAspectRatio="none", not letterboxed by its own.
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="10">
      <image width="40" height="10" preserveAspectRatio="none"
        href="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 10 10'%3E%3Crect width='10' height='10' fill='lime'/%3E%3C/svg%3E"/>
    </svg>"##;
    let img = render(svg, 40, 10);
    near(px(&img, 40, 2, 5), LIME, 0, "left edge");
    near(px(&img, 40, 37, 5), LIME, 0, "right edge");
}

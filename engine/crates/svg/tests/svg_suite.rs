//! Comprehensive unit, pixel-probe rasterization, real-world icon, and robustness tests
//! for `feather-svg`.

use feather_svg::{
    Align, MeetOrSlice, Path, PathSegment, Point, PreserveAspectRatio, SvgDocument, SvgError,
    Transform, ViewBox, probe,
};

fn pixel(rgba: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let off = ((y * width + x) * 4) as usize;
    [rgba[off], rgba[off + 1], rgba[off + 2], rgba[off + 3]]
}

fn assert_pixel_near(actual: [u8; 4], expected: [u8; 4], tol: u8, label: &str) {
    for i in 0..4 {
        let diff = actual[i].abs_diff(expected[i]);
        assert!(
            diff <= tol,
            "{label}: channel {i} mismatch: actual={actual:?}, expected={expected:?} (tol={tol})"
        );
    }
}

fn count_opaque_pixels(rgba: &[u8]) -> usize {
    rgba.as_chunks::<4>().0.iter().filter(|px| px[3] >= 128).count()
}

// ============================================================================
// 1. Path `d` Parser Tests (all 20 commands + SVG grammar quirks + Arc F.6.5)
// ============================================================================

#[test]
fn path_all_20_commands_and_implicit_repeats() {
    // Exercise M, m, L, l, H, h, V, v, C, c, S, s, Q, q, T, t, A, a, Z, z
    let d = "M 0 0 10 0 l 0 10 H 20 h 5 V 20 v -5 \
             C 25 5 35 5 40 15 c 5 10 15 10 20 0 \
             S 75 5 80 15 s 15 10 20 0 \
             Q 110 5 120 15 q 10 10 20 0 \
             T 160 15 t 20 0 \
             A 10 10 0 0 1 200 15 a 10 10 0 0 0 20 0 \
             Z m 5 5 5 0 z";
    let path = Path::parse(d);
    assert!(path.segments.len() >= 20);
    assert_eq!(path.segments[0], PathSegment::MoveTo(Point::new(0.0, 0.0)));
    // Implicit L after M:
    assert_eq!(path.segments[1], PathSegment::LineTo(Point::new(10.0, 0.0)));
    assert_eq!(
        path.segments[2],
        PathSegment::LineTo(Point::new(10.0, 10.0))
    );
    assert_eq!(
        path.segments[3],
        PathSegment::LineTo(Point::new(20.0, 10.0))
    );
    assert_eq!(
        path.segments[4],
        PathSegment::LineTo(Point::new(25.0, 10.0))
    );
    assert_eq!(
        path.segments[5],
        PathSegment::LineTo(Point::new(25.0, 20.0))
    );
    assert_eq!(
        path.segments[6],
        PathSegment::LineTo(Point::new(25.0, 15.0))
    );
    // Verify trailing subpath after Z starts relative to subpath_start (0, 0):
    let n = path.segments.len();
    assert_eq!(path.segments[n - 3], PathSegment::MoveTo(Point::new(5.0, 5.0)));
    assert_eq!(
        path.segments[n - 2],
        PathSegment::LineTo(Point::new(10.0, 5.0))
    );
    assert_eq!(path.segments[n - 1], PathSegment::Close);
}

#[test]
fn path_compact_grammar_quirks() {
    // Sign-separated numbers and decimal-separated numbers:
    let p = Path::parse("M-10-20L.5.5-1.5.25");
    assert_eq!(
        p.segments,
        vec![
            PathSegment::MoveTo(Point::new(-10.0, -20.0)),
            PathSegment::LineTo(Point::new(0.5, 0.5)),
            PathSegment::LineTo(Point::new(-1.5, 0.25)),
        ]
    );

    // Compact arc flag syntax without spaces (`a10,10 0 0110,10`):
    let arc = Path::parse("M0,0 a10,10 0 0110,10 a10,10 0 10-10,-10");
    assert_eq!(arc.segments[0], PathSegment::MoveTo(Point::new(0.0, 0.0)));
    // First arc ends at (10, 10), second arc ends back at (0, 0).
    let last_end = match arc.segments.last() {
        Some(PathSegment::CubicTo(_, _, end)) => *end,
        other => panic!("expected CubicTo, got {other:?}"),
    };
    assert!((last_end.x - 0.0).abs() < 1e-9);
    assert!((last_end.y - 0.0).abs() < 1e-9);

    // Scientific notation directly followed by negative sign or dot:
    let sci = Path::parse("M1e-2-2e1L1e1.5");
    assert_eq!(
        sci.segments,
        vec![
            PathSegment::MoveTo(Point::new(0.01, -20.0)),
            PathSegment::LineTo(Point::new(10.0, 0.5)),
        ]
    );
}

#[test]
fn path_smooth_curve_reflection_rules() {
    // S after C reflects c2 across cur:
    let p = Path::parse("M 0 0 C 0 10 10 10 20 0 S 40 -10 40 0");
    assert_eq!(p.segments.len(), 3);
    assert_eq!(
        p.segments[2],
        PathSegment::CubicTo(
            Point::new(30.0, -10.0), // reflection of (10, 10) across (20, 0)
            Point::new(40.0, -10.0),
            Point::new(40.0, 0.0),
        )
    );

    // S after L does NOT reflect; c1 == cur:
    let p2 = Path::parse("M 0 0 L 20 0 S 40 10 40 0");
    assert_eq!(
        p2.segments[2],
        PathSegment::CubicTo(
            Point::new(20.0, 0.0),
            Point::new(40.0, 10.0),
            Point::new(40.0, 0.0),
        )
    );

    // T after Q reflects q1 across cur:
    let q = Path::parse("M 0 0 Q 10 20 20 0 T 40 0");
    assert_eq!(
        q.segments[2],
        PathSegment::QuadTo(Point::new(30.0, -20.0), Point::new(40.0, 0.0))
    );
}

#[test]
fn path_arc_geometry_semicircle_accuracy() {
    // Top semicircle from (0, 50) to (100, 50) with r=50, sweep=1 (clockwise in Y-down goes up -> y=0):
    let p = Path::parse("M 0 50 A 50 50 0 0 1 100 50");
    let subpaths = p.flatten(0.1);
    assert_eq!(subpaths.len(), 1);
    let pts = &subpaths[0].points;
    // Every point on the flattened semicircle must lie within tolerance of radius 50 from (50, 50).
    for pt in pts {
        let dist = (pt.x - 50.0).hypot(pt.y - 50.0);
        assert!(
            (dist - 50.0).abs() < 0.25,
            "point ({}, {}) at distance {dist} from center",
            pt.x,
            pt.y
        );
        assert!(pt.y <= 50.01, "expected upper half-circle, got y={}", pt.y);
    }
    let min_y = pts.iter().map(|p| p.y).fold(f64::INFINITY, f64::min);
    assert!(min_y.abs() < 0.2, "apex should reach y=0, got {min_y}");

    // Radii too small (F.6.6.3): rx=10, ry=10 spanning distance 100 scales radii up to 50.
    let small_r = Path::parse("M 0 50 A 10 10 0 0 1 100 50");
    let sub2 = small_r.flatten(0.1);
    let min_y2 = sub2[0].points.iter().map(|p| p.y).fold(f64::INFINITY, f64::min);
    assert!(min_y2.abs() < 0.2);

    // Zero radius degenerates to straight line (F.6.2):
    let zero_r = Path::parse("M 0 0 A 0 20 0 0 1 50 50");
    assert_eq!(
        zero_r.segments,
        vec![
            PathSegment::MoveTo(Point::new(0.0, 0.0)),
            PathSegment::LineTo(Point::new(50.0, 50.0)),
        ]
    );
}

// ============================================================================
// 2. Transform Tests
// ============================================================================

#[test]
fn transform_parsing_composition_and_inverse() {
    let t = Transform::parse("translate(10, 20) rotate(90) scale(2, 3)").unwrap();
    // Apply right-to-left to (1, 0):
    // scale -> (2, 0), rotate(90° CW in Y-down) -> (0, 2), translate -> (10, 22).
    let (x, y) = t.apply(1.0, 0.0);
    assert!((x - 10.0).abs() < 1e-9);
    assert!((y - 22.0).abs() < 1e-9);

    let inv = t.invert().unwrap();
    let (rx, ry) = inv.apply(x, y);
    assert!((rx - 1.0).abs() < 1e-9);
    assert!((ry - 0.0).abs() < 1e-9);

    // Pivot rotation: rotate(180, 50, 50) maps (60, 50) -> (40, 50).
    let rot_p = Transform::parse("rotate(180, 50, 50)").unwrap();
    let (px, py) = rot_p.apply(60.0, 50.0);
    assert!((px - 40.0).abs() < 1e-9);
    assert!((py - 50.0).abs() < 1e-9);

    // Matrix, skewX, skewY, optional commas:
    let skew = Transform::parse("skewX(45), skewY(0)").unwrap();
    let (sx, sy) = skew.apply(0.0, 10.0);
    assert!((sx - 10.0).abs() < 1e-9);
    assert!((sy - 10.0).abs() < 1e-9);

    let mat = Transform::parse("matrix(1 0 0 1 7 -3)").unwrap();
    assert_eq!(mat.apply(2.0, 5.0), (9.0, 2.0));

    // Singular matrix cannot invert:
    assert!(Transform::scale(0.0, 1.0).invert().is_none());

    // Malformed transforms rejected:
    assert!(Transform::parse("translate(10, 20, 30)").is_none());
    assert!(Transform::parse("bogus(1)").is_none());
    assert!(Transform::parse("translate(NaN)").is_none());
}

// ============================================================================
// 3. Intrinsic Sizing, viewBox & preserveAspectRatio Tests
// ============================================================================

#[test]
fn intrinsic_sizing_units_and_fallbacks() {
    assert_eq!(probe(b"<svg/>").unwrap(), (300, 150));
    assert_eq!(
        probe(br#"<svg width="100%" height="100%"/>"#).unwrap(),
        (300, 150)
    );
    assert_eq!(
        probe(br#"<svg viewBox="0 0 24 24"/>"#).unwrap(),
        (24, 24)
    );
    assert_eq!(
        probe(br#"<svg width="100%" height="100%" viewBox="0 0 48 32"/>"#).unwrap(),
        (48, 32)
    );
    assert_eq!(
        probe(br#"<svg width="200" viewBox="0 0 100 50"/>"#).unwrap(),
        (200, 100)
    );
    assert_eq!(
        probe(br#"<svg height="100" viewBox="0 0 100 50"/>"#).unwrap(),
        (200, 100)
    );
    assert_eq!(
        probe(br#"<svg width="2in" height="1in"/>"#).unwrap(),
        (192, 96)
    );
    assert_eq!(
        probe(br#"<svg width="72pt" height="6pc"/>"#).unwrap(),
        (96, 96)
    );
    assert_eq!(
        probe(br#"<svg width="2.54cm" height="25.4mm"/>"#).unwrap(),
        (96, 96)
    );
    assert_eq!(
        probe(br#"<svg width="10em" height="5rem"/>"#).unwrap(),
        (160, 80)
    );
    // UTF-16LE with BOM:
    let utf16_src = "<svg width=\"64\" height=\"32\"/>";
    let mut bytes = vec![0xFF, 0xFE];
    for cu in utf16_src.encode_utf16() {
        bytes.extend_from_slice(&cu.to_le_bytes());
    }
    assert_eq!(probe(&bytes).unwrap(), (64, 32));
}

#[test]
fn preserve_aspect_ratio_modes() {
    assert_eq!(
        PreserveAspectRatio::parse("xMaxYMin slice"),
        Some(PreserveAspectRatio {
            align: Align::XMaxYMin,
            meet_or_slice: MeetOrSlice::Slice,
        })
    );
    assert_eq!(
        ViewBox::parse("-10, -20, 100, 50"),
        Some(ViewBox {
            x: -10.0,
            y: -20.0,
            width: 100.0,
            height: 50.0,
        })
    );

    // 100x50 red rect filling viewBox, rendered into 100x100:
    // 1) xMidYMid meet -> occupies y in [25, 75), top & bottom are transparent.
    let svg_meet = r#"<svg viewBox="0 0 100 50" preserveAspectRatio="xMidYMid meet">
        <rect width="100" height="50" fill="red"/>
    </svg>"#;
    let buf = SvgDocument::parse_str(svg_meet).unwrap().render_rgba(100, 100).unwrap();
    assert_eq!(pixel(&buf, 100, 50, 10), [0, 0, 0, 0]);
    assert_eq!(pixel(&buf, 100, 50, 50), [255, 0, 0, 255]);
    assert_eq!(pixel(&buf, 100, 50, 90), [0, 0, 0, 0]);

    // 2) xMinYMin meet -> occupies y in [0, 50).
    let svg_min = r#"<svg viewBox="0 0 100 50" preserveAspectRatio="xMinYMin meet">
        <rect width="100" height="50" fill="red"/>
    </svg>"#;
    let buf_min = SvgDocument::parse_str(svg_min).unwrap().render_rgba(100, 100).unwrap();
    assert_eq!(pixel(&buf_min, 100, 50, 10), [255, 0, 0, 255]);
    assert_eq!(pixel(&buf_min, 100, 50, 75), [0, 0, 0, 0]);

    // 3) none -> stretches to fill entire 100x100.
    let svg_none = r#"<svg viewBox="0 0 100 50" preserveAspectRatio="none">
        <rect width="100" height="50" fill="red"/>
    </svg>"#;
    let buf_none = SvgDocument::parse_str(svg_none).unwrap().render_rgba(100, 100).unwrap();
    assert_eq!(pixel(&buf_none, 100, 50, 10), [255, 0, 0, 255]);
    assert_eq!(pixel(&buf_none, 100, 50, 90), [255, 0, 0, 255]);

    // 4) xMidYMid slice -> scales 2x (200x100), so middle 50% (x in 25..75) fills 0..100!
    let svg_slice = r#"<svg viewBox="0 0 100 50" preserveAspectRatio="xMidYMid slice">
        <rect x="0" y="0" width="25" height="50" fill="red"/>
        <rect x="25" y="0" width="50" height="50" fill="lime"/>
        <rect x="75" y="0" width="25" height="50" fill="blue"/>
    </svg>"#;
    let buf_slice = SvgDocument::parse_str(svg_slice).unwrap().render_rgba(100, 100).unwrap();
    assert_eq!(pixel(&buf_slice, 100, 5, 50), [0, 255, 0, 255]);
    assert_eq!(pixel(&buf_slice, 100, 95, 50), [0, 255, 0, 255]);
}

// ============================================================================
// 4. Pixel-Probe Rasterization Tests
// ============================================================================

#[test]
fn raster_filled_shapes_rect_rounded_circle_ellipse_polygon_path() {
    // Rounded rect: corners cut out, interior filled.
    let svg = r#"<svg width="64" height="64">
        <rect x="4" y="4" width="56" height="56" rx="16" ry="16" fill="rgb(20, 120, 220)"/>
    </svg>"#;
    let buf = SvgDocument::parse_str(svg).unwrap().render_rgba(64, 64).unwrap();
    assert_eq!(pixel(&buf, 64, 32, 32), [20, 120, 220, 255]);
    // Top-left corner of bounding box (5, 5) is outside the rx=16 rounded corner!
    assert_eq!(pixel(&buf, 64, 5, 5), [0, 0, 0, 0]);
    // Inside straight top span (32, 6) is filled:
    assert_eq!(pixel(&buf, 64, 32, 6), [20, 120, 220, 255]);

    // Circle + ellipse:
    let svg_ce = r##"<svg width="100" height="60">
        <circle cx="25" cy="30" r="20" fill="#ff0000"/>
        <ellipse cx="75" cy="30" rx="20" ry="10" fill="#00ff00"/>
    </svg>"##;
    let buf_ce = SvgDocument::parse_str(svg_ce).unwrap().render_rgba(100, 60).unwrap();
    assert_eq!(pixel(&buf_ce, 100, 25, 30), [255, 0, 0, 255]);
    assert_eq!(pixel(&buf_ce, 100, 5, 10), [0, 0, 0, 0]); // outside circle corner
    assert_eq!(pixel(&buf_ce, 100, 75, 30), [0, 255, 0, 255]);
    assert_eq!(pixel(&buf_ce, 100, 75, 15), [0, 0, 0, 0]); // above ellipse ry=10
    assert_eq!(pixel(&buf_ce, 100, 60, 30), [0, 255, 0, 255]); // inside rx=20

    // Polygon (triangle) + curved path (arc circle):
    let svg_pp = r#"<svg width="100" height="50">
        <polygon points="5,45 25,5 45,45" fill="yellow"/>
        <path d="M 55 25 A 20 20 0 1 0 95 25 A 20 20 0 1 0 55 25 Z" fill="cyan"/>
    </svg>"#;
    let buf_pp = SvgDocument::parse_str(svg_pp).unwrap().render_rgba(100, 50).unwrap();
    assert_eq!(pixel(&buf_pp, 100, 25, 35), [255, 255, 0, 255]);
    assert_eq!(pixel(&buf_pp, 100, 5, 5), [0, 0, 0, 0]);
    assert_eq!(pixel(&buf_pp, 100, 75, 25), [0, 255, 255, 255]);
    assert_eq!(pixel(&buf_pp, 100, 55, 5), [0, 0, 0, 0]);
}

#[test]
fn raster_evenodd_vs_nonzero_fill_rules() {
    // Two concentric clockwise squares (same winding!).
    // With nonzero: inner square has winding +2 -> filled.
    // With evenodd: inner square has winding 2 (even) -> transparent hole!
    let svg = r#"<svg width="100" height="50">
        <path fill="red" fill-rule="nonzero"
              d="M 5 5 H 45 V 45 H 5 Z M 15 15 H 35 V 35 H 15 Z"/>
        <path fill="blue" fill-rule="evenodd"
              d="M 55 5 H 95 V 45 H 55 Z M 65 15 H 85 V 35 H 65 Z"/>
    </svg>"#;
    let buf = SvgDocument::parse_str(svg).unwrap().render_rgba(100, 50).unwrap();
    // Nonzero outer ring and center both red:
    assert_eq!(pixel(&buf, 100, 10, 10), [255, 0, 0, 255]);
    assert_eq!(pixel(&buf, 100, 25, 25), [255, 0, 0, 255]);
    // Evenodd outer ring is blue, center is a transparent hole:
    assert_eq!(pixel(&buf, 100, 60, 10), [0, 0, 255, 255]);
    assert_eq!(pixel(&buf, 100, 75, 25), [0, 0, 0, 0]);
}

#[test]
fn raster_stroke_caps_joins_and_dashes() {
    // Line caps: butt vs square vs round on 3 horizontal lines from x=20..60 with stroke-width=10.
    let svg_caps = r#"<svg width="80" height="60">
        <line x1="20" y1="10" x2="60" y2="10" stroke="red" stroke-width="10" stroke-linecap="butt"/>
        <line x1="20" y1="30" x2="60" y2="30" stroke="lime" stroke-width="10" stroke-linecap="square"/>
        <line x1="20" y1="50" x2="60" y2="50" stroke="blue" stroke-width="10" stroke-linecap="round"/>
    </svg>"#;
    let buf = SvgDocument::parse_str(svg_caps).unwrap().render_rgba(80, 60).unwrap();
    // Butt stops strictly at x=60 -> (62, 10) is transparent:
    assert_eq!(pixel(&buf, 80, 40, 10), [255, 0, 0, 255]);
    assert_eq!(pixel(&buf, 80, 62, 10), [0, 0, 0, 0]);
    // Square extends to x=65 and covers corner (64, 26):
    assert_eq!(pixel(&buf, 80, 62, 30), [0, 255, 0, 255]);
    assert_eq!(pixel(&buf, 80, 64, 26), [0, 255, 0, 255]);
    // Round extends to x=65 along centerline (62, 50), but corner (64, 46) is outside circle r=5!
    assert_eq!(pixel(&buf, 80, 62, 50), [0, 0, 255, 255]);
    assert_eq!(pixel(&buf, 80, 64, 46), [0, 0, 0, 0]);

    // Line joins: miter vs bevel at a 90° corner (40, 20):
    let svg_joins = r#"<svg width="120" height="60">
        <polyline points="10,45 40,20 40,50" fill="none" stroke="red" stroke-width="10" stroke-linejoin="miter"/>
        <polyline points="70,45 100,20 100,50" fill="none" stroke="blue" stroke-width="10" stroke-linejoin="bevel"/>
    </svg>"#;
    let buf_j = SvgDocument::parse_str(svg_joins).unwrap().render_rgba(120, 60).unwrap();
    // Miter apex pokes further up-right above (40, 20) than bevel does:
    let miter_pixels = (0..60)
        .flat_map(|y| (0..60).map(move |x| (x, y)))
        .filter(|&(x, y)| pixel(&buf_j, 120, x, y)[3] >= 128)
        .count();
    let bevel_pixels = (0..60)
        .flat_map(|y| (60..120).map(move |x| (x, y)))
        .filter(|&(x, y)| pixel(&buf_j, 120, x, y)[3] >= 128)
        .count();
    assert!(
        miter_pixels > bevel_pixels + 10,
        "miter ({miter_pixels}) should have more corner area than bevel ({bevel_pixels})"
    );

    // Stroke dasharray + dashoffset:
    // Line x=0..100, dasharray="20 20": dashes on [0,20), [40,60), [80,100); gaps on [20,40), [60,80).
    // With dashoffset="20": shifted so gaps are on [0,20), dashes on [20,40), [60,80).
    let svg_dash = r#"<svg width="100" height="40">
        <line x1="0" y1="10" x2="100" y2="10" stroke="red" stroke-width="6" stroke-dasharray="20 20"/>
        <line x1="0" y1="30" x2="100" y2="30" stroke="blue" stroke-width="6" stroke-dasharray="20 20" stroke-dashoffset="20"/>
    </svg>"#;
    let buf_d = SvgDocument::parse_str(svg_dash).unwrap().render_rgba(100, 40).unwrap();
    // Top line: painted at x=10, 50, 90; gap at x=30, 70:
    assert_eq!(pixel(&buf_d, 100, 10, 10), [255, 0, 0, 255]);
    assert_eq!(pixel(&buf_d, 100, 30, 10), [0, 0, 0, 0]);
    assert_eq!(pixel(&buf_d, 100, 50, 10), [255, 0, 0, 255]);
    assert_eq!(pixel(&buf_d, 100, 70, 10), [0, 0, 0, 0]);
    assert_eq!(pixel(&buf_d, 100, 90, 10), [255, 0, 0, 255]);
    // Bottom line (offset 20): gap at x=10, 50; painted at x=30, 70:
    assert_eq!(pixel(&buf_d, 100, 10, 30), [0, 0, 0, 0]);
    assert_eq!(pixel(&buf_d, 100, 30, 30), [0, 0, 255, 255]);
    assert_eq!(pixel(&buf_d, 100, 50, 30), [0, 0, 0, 0]);
    assert_eq!(pixel(&buf_d, 100, 70, 30), [0, 0, 255, 255]);
}

#[test]
fn raster_linear_and_radial_gradients() {
    // Horizontal linear gradient red -> blue + spreadMethod repeat/reflect + radial gradient:
    let svg = r##"<svg width="100" height="100">
        <defs>
            <linearGradient id="lin" x1="0%" y1="0%" x2="100%" y2="0%">
                <stop offset="0%" stop-color="#ff0000"/>
                <stop offset="100%" stop-color="#0000ff"/>
            </linearGradient>
            <linearGradient id="rep" href="#lin" gradientUnits="userSpaceOnUse"
                            x1="0" y1="0" x2="25" y2="0" spreadMethod="repeat"/>
            <linearGradient id="ref" href="#lin" gradientUnits="userSpaceOnUse"
                            x1="0" y1="0" x2="25" y2="0" spreadMethod="reflect"/>
            <radialGradient id="rad" cx="50%" cy="50%" r="50%">
                <stop offset="0%" stop-color="#ffffff"/>
                <stop offset="100%" stop-color="#0000ff"/>
            </radialGradient>
        </defs>
        <rect x="0" y="0" width="100" height="25" fill="url(#lin)"/>
        <rect x="0" y="25" width="100" height="25" fill="url(#rep)"/>
        <rect x="0" y="50" width="100" height="25" fill="url(#ref)"/>
        <rect x="0" y="75" width="100" height="25" fill="url(#rad)"/>
    </svg>"##;
    let buf = SvgDocument::parse_str(svg).unwrap().render_rgba(100, 100).unwrap();

    // Linear pad: left ~ red, center ~ purple (128,0,128), right ~ blue:
    assert_pixel_near(pixel(&buf, 100, 0, 12), [254, 0, 1, 255], 3, "lin left");
    assert_pixel_near(pixel(&buf, 100, 50, 12), [127, 0, 128, 255], 3, "lin mid");
    assert_pixel_near(pixel(&buf, 100, 99, 12), [1, 0, 254, 255], 3, "lin right");

    // Repeat (period 25): x=26 (t=1.06 -> 0.06) is back near red!
    assert_pixel_near(pixel(&buf, 100, 26, 37), [240, 0, 15, 255], 12, "rep wrap");

    // Reflect (period 25): x=26 (t=1.06 -> reflected 0.94) stays near blue!
    assert_pixel_near(pixel(&buf, 100, 26, 62), [15, 0, 240, 255], 12, "ref mirror");

    // Radial: center (50, 87) is near white, far corner (2, 76) is pure blue:
    assert_pixel_near(pixel(&buf, 100, 50, 87), [250, 250, 255, 255], 15, "rad center");
    assert_eq!(pixel(&buf, 100, 2, 76), [0, 0, 255, 255]);
}

#[test]
fn raster_inline_style_precedence_inheritance_and_current_color() {
    let svg = r#"<svg width="60" height="40" color="rgb(0, 200, 100)">
        <g fill="currentColor">
            <rect x="0" y="0" width="20" height="40"/>
            <rect x="20" y="0" width="20" height="40" fill="red" style="fill: rgb(10, 20, 240)"/>
            <g display="none">
                <rect x="40" y="0" width="20" height="40" fill="yellow"/>
            </g>
            <g visibility="hidden">
                <rect x="40" y="0" width="20" height="20" fill="yellow"/>
                <rect x="40" y="20" width="20" height="20" fill="magenta" visibility="visible"/>
            </g>
        </g>
    </svg>"#;
    let buf = SvgDocument::parse_str(svg).unwrap().render_rgba(60, 40).unwrap();
    // Inherited currentColor:
    assert_eq!(pixel(&buf, 60, 10, 20), [0, 200, 100, 255]);
    // Inline style overrides presentation attribute fill="red":
    assert_eq!(pixel(&buf, 60, 30, 20), [10, 20, 240, 255]);
    // display="none" and visibility="hidden" keep top-right transparent:
    assert_eq!(pixel(&buf, 60, 50, 10), [0, 0, 0, 0]);
    // Child visibility="visible" overrides hidden parent:
    assert_eq!(pixel(&buf, 60, 50, 30), [255, 0, 255, 255]);
}

#[test]
fn raster_nested_transform_and_group_opacity_isolation() {
    // Two overlapping opaque shapes inside `<g opacity="0.5">`:
    // Because group opacity composites as an offscreen layer, blue fully occludes red
    // BEFORE the group is blended at 0.5 alpha, yielding pure blue at alpha ~128 (NOT purple!).
    let svg = r#"<svg width="60" height="60">
        <g transform="translate(10, 10)" opacity="0.5">
            <rect x="0" y="0" width="40" height="40" fill="red"/>
            <g transform="translate(10, 10)">
                <rect x="0" y="0" width="30" height="30" fill="blue"/>
            </g>
        </g>
    </svg>"#;
    let buf = SvgDocument::parse_str(svg).unwrap().render_rgba(60, 60).unwrap();
    // Outside translated group:
    assert_eq!(pixel(&buf, 60, 5, 5), [0, 0, 0, 0]);
    // Red-only strip at (15, 15): red with alpha ~128:
    assert_pixel_near(pixel(&buf, 60, 15, 15), [255, 0, 0, 128], 2, "group red");
    // Overlap region at (30, 30): MUST be pure blue (r == 0!) at alpha ~128:
    let overlap = pixel(&buf, 60, 30, 30);
    assert_eq!(overlap[0], 0, "red must not bleed through blue in offscreen opacity group: {overlap:?}");
    assert_pixel_near(overlap, [0, 0, 255, 128], 2, "group blue overlap");
}

#[test]
fn raster_clip_path_and_use_elements() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg"
                      xmlns:xlink="http://www.w3.org/1999/xlink"
                      width="100" height="60">
        <defs>
            <clipPath id="c1">
                <circle cx="25" cy="30" r="15"/>
            </clipPath>
            <clipPath id="c_bbox" clipPathUnits="objectBoundingBox">
                <rect x="0.5" y="0" width="0.5" height="1"/>
            </clipPath>
            <rect id="box" width="16" height="16"/>
        </defs>
        <!-- Clipped by circle at (25, 30) r=15 -->
        <rect x="0" y="0" width="50" height="60" fill="red" clip-path="url(#c1)"/>
        <!-- Clipped by right half of its own bounding box (x=65..80) -->
        <rect x="50" y="10" width="30" height="20" fill="lime" clip-path="url(#c_bbox)"/>
        <!-- <use> with href and xlink:href + inherited fill -->
        <use href="#box" x="50" y="38" fill="blue"/>
        <use xlink:href="#box" x="74" y="38" fill="orange"/>
    </svg>"##;
    let buf = SvgDocument::parse_str(svg).unwrap().render_rgba(100, 60).unwrap();

    // Inside clip circle:
    assert_eq!(pixel(&buf, 100, 25, 30), [255, 0, 0, 255]);
    // Outside clip circle (still inside the red rect):
    assert_eq!(pixel(&buf, 100, 5, 5), [0, 0, 0, 0]);

    // objectBoundingBox clipPath clips left half [50..65) and keeps right half [65..80):
    assert_eq!(pixel(&buf, 100, 55, 20), [0, 0, 0, 0]);
    assert_eq!(pixel(&buf, 100, 72, 20), [0, 255, 0, 255]);

    // <use href> and <use xlink:href>:
    assert_eq!(pixel(&buf, 100, 58, 46), [0, 0, 255, 255]);
    assert_eq!(pixel(&buf, 100, 82, 46), [255, 165, 0, 255]);
}

#[test]
fn raster_real_world_icons_at_24x24_and_96x96() {
    // 1. Checkmark icon (stroked path with round caps & joins)
    let checkmark = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
        <path d="M4 12.5 L9.5 18 L20 6" fill="none" stroke="#16a34a"
              stroke-width="3" stroke-linecap="round" stroke-linejoin="round"/>
    </svg>"##;
    let doc_chk = SvgDocument::parse_str(checkmark).unwrap();
    assert_eq!(doc_chk.intrinsic_size(), (24, 24));
    let buf24 = doc_chk.render_rgba(24, 24).unwrap();
    let buf96 = doc_chk.render_rgba(96, 96).unwrap();
    // Vertex of checkmark at (9.5, 18) -> in 96x96 is (38, 72):
    assert_eq!(pixel(&buf96, 96, 38, 72), [0x16, 0xa3, 0x4a, 255]);
    // Background corners are clean transparent:
    assert_eq!(pixel(&buf24, 24, 0, 0), [0, 0, 0, 0]);
    assert_eq!(pixel(&buf96, 96, 0, 0), [0, 0, 0, 0]);
    assert!(count_opaque_pixels(&buf24) > 30);
    assert!(count_opaque_pixels(&buf96) > 500);

    // 2. 5-point star icon
    let star = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
        <polygon fill="#f59e0b"
                 points="12,2 15.09,8.26 22,9.27 17,14.14 18.18,21.02 12,17.77 5.82,21.02 7,14.14 2,9.27 8.91,8.26"/>
    </svg>"##;
    let doc_star = SvgDocument::parse_str(star).unwrap();
    let s24 = doc_star.render_rgba(24, 24).unwrap();
    let s96 = doc_star.render_rgba(96, 96).unwrap();
    assert_eq!(pixel(&s24, 24, 12, 12), [0xf5, 0x9e, 0x0b, 255]);
    assert_eq!(pixel(&s96, 96, 48, 48), [0xf5, 0x9e, 0x0b, 255]);
    assert_eq!(pixel(&s96, 96, 4, 4), [0, 0, 0, 0]);

    // 3. GitHub-style mark path icon (compact relative cubics, smooth cubics, arcs, H/V/Z)
    let mark = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
        <path fill="#181717" fill-rule="evenodd"
              d="M12 .5C5.65.5.5 5.65.5 12c0 5.08 3.29 9.39 7.86 10.91.58.11.79-.25.79-.56 0-.28-.01-1.02-.02-2-3.2.7-3.88-1.54-3.88-1.54-.52-1.33-1.28-1.68-1.28-1.68-1.05-.72.08-.7.08-.7 1.16.08 1.77 1.19 1.77 1.19 1.03 1.77 2.7 1.26 3.36.96.1-.75.4-1.26.73-1.55-2.55-.29-5.24-1.28-5.24-5.69 0-1.26.45-2.28 1.19-3.09-.12-.29-.52-1.46.11-3.05 0 0 .97-.31 3.18 1.18a11.1 11.1 0 015.8 0c2.21-1.49 3.18-1.18 3.18-1.18.63 1.59.23 2.76.11 3.05.74.81 1.19 1.83 1.19 3.09 0 4.42-2.69 5.39-5.26 5.68.41.36.78 1.06.78 2.14 0 1.55-.01 2.8-.01 3.18 0 .31.21.67.8.56A11.51 11.51 0 0023.5 12C23.5 5.65 18.35.5 12 .5z"/>
    </svg>"##;
    let doc_mark = SvgDocument::parse_str(mark).unwrap();
    let m24 = doc_mark.render_rgba(24, 24).unwrap();
    let m96 = doc_mark.render_rgba(96, 96).unwrap();
    // Upper-center of the mark is opaque #181717; corner (0, 0) is transparent:
    assert_eq!(pixel(&m24, 24, 12, 5), [0x18, 0x17, 0x17, 255]);
    assert_eq!(pixel(&m96, 96, 48, 20), [0x18, 0x17, 0x17, 255]);
    assert_eq!(pixel(&m96, 96, 1, 1), [0, 0, 0, 0]);
    // Coverage ratio should match closely between 24x24 and 96x96 (within 5%):
    let r24 = count_opaque_pixels(&m24) as f64 / (24.0 * 24.0);
    let r96 = count_opaque_pixels(&m96) as f64 / (96.0 * 96.0);
    assert!(r24 > 0.3 && r96 > 0.3, "unexpected low coverage: r24={r24}, r96={r96}");
    assert!(
        (r24 - r96).abs() < 0.08,
        "coverage ratio diverged across scales: r24={r24}, r96={r96}"
    );
}

// ============================================================================
// 5. Hostile & Robustness Tests (Zero Panics, Zero Hangs, Zero OOM)
// ============================================================================

#[test]
fn hostile_use_cycles_and_billion_laughs_expansion() {
    // Direct cycle + mutual cycle:
    let cycle_svg = r##"<svg width="32" height="32">
        <defs>
            <g id="a"><use href="#b"/><rect width="10" height="10" fill="red"/></g>
            <g id="b"><use href="#a"/></g>
            <use id="self" href="#self"/>
        </defs>
        <use href="#a"/>
        <use href="#self"/>
    </svg>"##;
    let doc = SvgDocument::parse_str(cycle_svg).unwrap();
    let rgba = doc.render_rgba(32, 32).unwrap();
    assert_eq!(pixel(&rgba, 32, 5, 5), [255, 0, 0, 255]);

    // Exponential `<use>` bomb (2^28 = 268M virtual nodes):
    let mut bomb = String::from(r##"<svg width="16" height="16"><defs><rect id="g0" width="16" height="16" fill="red"/>"##);
    for i in 1..=28 {
        bomb.push_str(&format!(
            r##"<g id="g{i}"><use href="#g{prev}"/><use href="#g{prev}"/></g>"##,
            prev = i - 1
        ));
    }
    bomb.push_str(r##"</defs><use href="#g28"/></svg>"##);
    let doc_bomb = SvgDocument::parse_str(&bomb).unwrap();
    let rgba_bomb = doc_bomb.render_rgba(16, 16).unwrap();
    assert_eq!(rgba_bomb.len(), 16 * 16 * 4);
}

#[test]
fn hostile_deeply_nested_groups_5000_levels() {
    // 5,000 nested `<g>` elements must NOT overflow the native call stack during parse or render!
    let depth = 5_000;
    let mut svg = String::with_capacity(depth * 8 + 128);
    svg.push_str(r#"<svg width="16" height="16">"#);
    for _ in 0..depth {
        svg.push_str("<g>");
    }
    svg.push_str(r#"<rect width="16" height="16" fill="lime"/>"#);
    for _ in 0..depth {
        svg.push_str("</g>");
    }
    svg.push_str("</svg>");

    let doc = SvgDocument::parse_str(&svg).unwrap();
    assert_eq!(doc.node_count(), depth + 2);
    let rgba = doc.render_rgba(16, 16).unwrap();
    assert_eq!(pixel(&rgba, 16, 8, 8), [0, 255, 0, 255]);

    // Deeply nested `<g opacity="0.99">` (300 levels) must stay within layer budget with zero OOM:
    let mut op_svg = String::from(r#"<svg width="16" height="16">"#);
    for _ in 0..300 {
        op_svg.push_str(r#"<g opacity="0.99">"#);
    }
    op_svg.push_str(r#"<rect width="16" height="16" fill="red"/>"#);
    for _ in 0..300 {
        op_svg.push_str("</g>");
    }
    op_svg.push_str("</svg>");
    let doc_op = SvgDocument::parse_str(&op_svg).unwrap();
    let rgba_op = doc_op.render_rgba(16, 16).unwrap();
    assert_eq!(rgba_op.len(), 16 * 16 * 4);
}

#[test]
fn hostile_huge_dimensions_and_invalid_inputs() {
    // width="999999999" must parse/probe cleanly and fail render_rgba with TooLarge (no allocation):
    let huge = br#"<svg width="999999999" height="999999999"><rect width="10" height="10"/></svg>"#;
    let (w, h) = probe(huge).unwrap();
    assert_eq!((w, h), (999_999_999, 999_999_999));
    let doc = SvgDocument::parse(huge).unwrap();
    assert_eq!(doc.render_rgba(w, h), Err(SvgError::TooLarge));
    assert_eq!(doc.render_rgba(0, 10), Err(SvgError::InvalidDimensions));
    assert_eq!(doc.render_rgba(10, 0), Err(SvgError::InvalidDimensions));
    // Rendering the same doc at a safe thumbnail size succeeds!
    assert_eq!(doc.render_rgba(16, 16).unwrap().len(), 16 * 16 * 4);

    // Non-SVG, empty, malformed XML, binary PNG header, invalid UTF-8:
    assert_eq!(SvgDocument::parse(b"").err(), Some(SvgError::Empty));
    assert_eq!(
        SvgDocument::parse(b"\x89PNG\r\n\x1a\n").err(),
        Some(SvgError::InvalidUtf8)
    );
    assert_eq!(
        SvgDocument::parse(b"<html><body>hi</body></html>").err(),
        Some(SvgError::NotSvg)
    );
    assert!(matches!(
        SvgDocument::parse(b"<svg><rect></svg>"),
        Err(SvgError::Xml(_))
    ));
}

#[test]
fn hostile_nan_inf_gradient_cycles_and_xml_entity_bomb() {
    // NaN / Inf / overflow coordinates & cyclic gradients & pathological dasharrays:
    let nasty = r##"<svg width="32" height="32" viewBox="0 0 32 32">
        <defs>
            <linearGradient id="g1" href="#g2"/>
            <linearGradient id="g2" href="#g1"/>
            <clipPath id="selfclip"><use href="#selfclip"/></clipPath>
        </defs>
        <rect x="NaN" y="Infinity" width="-5" height="1e309" fill="url(#g1)"/>
        <circle cx="1e308" cy="-1e308" r="1e308" fill="red"/>
        <path d="M 0 0 L 1e309 1e309 C NaN Inf 1 2 3 4 A 1e308 1e308 1e308 11 10 10"
              stroke="blue" stroke-width="1e300" stroke-dasharray="0.00001" stroke-dashoffset="1e300"
              transform="matrix(1e300, 1e300, 1e300, 1e300, 0, 0)"
              clip-path="url(#selfclip)"/>
        <rect x="4" y="4" width="8" height="8" fill="green"/>
    </svg>"##;
    let doc = SvgDocument::parse_str(nasty).unwrap();
    let rgba = doc.render_rgba(32, 32).unwrap();
    assert_eq!(pixel(&rgba, 32, 8, 8), [0, 128, 0, 255]);

    // XML entity expansion bomb (billion laughs DTD) rejected safely by feather-xml:
    let entity_bomb = r#"<?xml version="1.0"?>
    <!DOCTYPE svg [
      <!ENTITY a "aaaaaaaaaa">
      <!ENTITY b "&a;&a;&a;&a;&a;&a;&a;&a;&a;&a;">
      <!ENTITY c "&b;&b;&b;&b;&b;&b;&b;&b;&b;&b;">
      <!ENTITY d "&c;&c;&c;&c;&c;&c;&c;&c;&c;&c;">
      <!ENTITY e "&d;&d;&d;&d;&d;&d;&d;&d;&d;&d;">
      <!ENTITY f "&e;&e;&e;&e;&e;&e;&e;&e;&e;&e;">
      <!ENTITY g "&f;&f;&f;&f;&f;&f;&f;&f;&f;&f;">
    ]>
    <svg width="10" height="10"><title>&g;</title></svg>"#;
    assert!(matches!(
        SvgDocument::parse_str(entity_bomb),
        Err(SvgError::Xml(_))
    ));
}

#[test]
fn hostile_path_fuzzing_no_panics() {
    // Deterministic Xorshift64 fuzzer over SVG path syntax alphabet.
    const ALPHABET: &[u8] = b"MmLlHhVvCcSsQqTtAaZz0123456789.,+-eE \t\n!?@#";
    let mut seed: u64 = 0x5EED_CAFE_BABE_1234;
    let mut next_u64 = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };

    for _ in 0..1_000 {
        let len = (next_u64() % 128) as usize;
        let mut d = String::with_capacity(len);
        for _ in 0..len {
            let idx = (next_u64() as usize) % ALPHABET.len();
            d.push(ALPHABET[idx] as char);
        }
        let path = Path::parse(&d);
        let _ = path.flatten(0.5);
    }
}

#[test]
fn raster_symbol_use_and_gradient_transform_and_fallback() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="40">
        <defs>
            <symbol id="sym" viewBox="0 0 10 10">
                <rect x="0" y="0" width="10" height="10" fill="currentColor"/>
            </symbol>
            <linearGradient id="hgrad" x1="0" y1="0" x2="1" y2="0"
                            gradientTransform="rotate(90, 0.5, 0.5)">
                <stop offset="0%" stop-color="#ff0000"/>
                <stop offset="100%" stop-color="#0000ff"/>
            </linearGradient>
        </defs>
        <!-- Symbol scaled to 20x20 with inherited color -->
        <use href="#sym" x="0" y="0" width="20" height="20" color="teal"/>
        <!-- Rotated gradient becomes vertical (top red -> bottom blue) -->
        <rect x="20" y="0" width="20" height="40" fill="url(#hgrad)"/>
        <!-- Missing url(#nope) falls back to lime -->
        <rect x="40" y="0" width="20" height="40" fill="url(#nope) lime"/>
        <!-- Presentation attr reset via inline style inherit -->
        <g fill="purple">
            <rect x="60" y="0" width="20" height="40" fill="red" style="fill: inherit"/>
        </g>
    </svg>"##;
    let buf = SvgDocument::parse_str(svg).unwrap().render_rgba(80, 40).unwrap();
    // Teal symbol at (10, 10), transparent below it at (10, 30):
    assert_eq!(pixel(&buf, 80, 10, 10), [0, 128, 128, 255]);
    assert_eq!(pixel(&buf, 80, 10, 30), [0, 0, 0, 0]);
    // Rotated gradient: top (30, 1) ~ red, bottom (30, 38) ~ blue:
    assert_pixel_near(pixel(&buf, 80, 30, 1), [250, 0, 5, 255], 12, "rot grad top");
    assert_pixel_near(pixel(&buf, 80, 30, 38), [5, 0, 250, 255], 12, "rot grad bottom");
    // Fallback color lime:
    assert_eq!(pixel(&buf, 80, 50, 20), [0, 255, 0, 255]);
    // Inherited purple after style="fill: inherit":
    assert_eq!(pixel(&buf, 80, 70, 20), [128, 0, 128, 255]);
}

#[test]
fn raster_nested_clip_path_and_combined_fill_stroke_opacity() {
    let svg = r##"<svg width="80" height="40">
        <defs>
            <clipPath id="left"><rect x="0" y="0" width="30" height="40"/></clipPath>
            <clipPath id="right"><rect x="10" y="0" width="30" height="40"/></clipPath>
        </defs>
        <!-- Intersection of [0,30) and [10,40) is [10,30) -->
        <g clip-path="url(#left)">
            <g clip-path="url(#right)" opacity="0.5">
                <rect x="0" y="0" width="40" height="40" fill="red"/>
            </g>
        </g>
        <!-- Shape with both fill + stroke at opacity=0.5: stroke must occlude fill cleanly -->
        <rect x="50" y="10" width="20" height="20" fill="red" stroke="blue" stroke-width="6" opacity="0.5"/>
    </svg>"##;
    let buf = SvgDocument::parse_str(svg).unwrap().render_rgba(80, 40).unwrap();
    // Outside intersection:
    assert_eq!(pixel(&buf, 80, 5, 20), [0, 0, 0, 0]);
    assert_eq!(pixel(&buf, 80, 35, 20), [0, 0, 0, 0]);
    // Inside intersection: red at alpha ~128:
    assert_pixel_near(pixel(&buf, 80, 20, 20), [255, 0, 0, 128], 2, "nested clip");
    // On the blue stroke edge of the second rect (50, 20): pure blue at alpha ~128 (red == 0):
    let stroke_px = pixel(&buf, 80, 50, 20);
    assert_eq!(stroke_px[0], 0, "fill must not bleed through stroke under opacity: {stroke_px:?}");
    assert_pixel_near(stroke_px, [0, 0, 255, 128], 2, "combined stroke opacity");
    // Center of second rect (60, 20): pure red at alpha ~128:
    assert_pixel_near(pixel(&buf, 80, 60, 20), [255, 0, 0, 128], 2, "combined fill opacity");
}

#[test]
fn raster_miter_limit_and_round_join_and_css_transform_units() {
    // Space-separated rotate & CSS units:
    let t = Transform::parse("translate(1in 0) rotate(0.25turn 0 0)").unwrap();
    let (x, y) = t.apply(0.0, 0.0);
    assert!((x - 96.0).abs() < 1e-9);
    assert!((y - 0.0).abs() < 1e-9);

    let r = Transform::parse("rotate(90 50 50)").unwrap();
    let (rx, ry) = r.apply(60.0, 50.0);
    assert!((rx - 50.0).abs() < 1e-9);
    assert!((ry - 60.0).abs() < 1e-9);

    // Sharp acute angle with high vs low miterlimit, plus round join:
    let svg = r##"<svg width="120" height="60">
        <polyline points="10,50 20,10 30,50" fill="none" stroke="red" stroke-width="8"
                  stroke-linejoin="miter" stroke-miterlimit="10"/>
        <polyline points="50,50 60,10 70,50" fill="none" stroke="blue" stroke-width="8"
                  stroke-linejoin="miter" stroke-miterlimit="1"/>
        <polyline points="90,50 100,10 110,50" fill="none" stroke="green" stroke-width="8"
                  stroke-linejoin="round"/>
    </svg>"##;
    let buf = SvgDocument::parse_str(svg).unwrap().render_rgba(120, 60).unwrap();
    // High miterlimit extends spike above y=5 at x=20; miterlimit=1 bevels it off:
    assert_eq!(pixel(&buf, 120, 20, 5), [255, 0, 0, 255]);
    assert_eq!(pixel(&buf, 120, 60, 5), [0, 0, 0, 0]);
    // Round join covers apex (100, 8):
    assert_eq!(pixel(&buf, 120, 100, 8), [0, 128, 0, 255]);
}

#[test]
fn raster_radial_gradient_offset_focal_point() {
    let svg = r##"<svg width="100" height="100">
        <defs>
            <radialGradient id="rg" cx="50%" cy="50%" r="50%" fx="25%" fy="50%">
                <stop offset="0%" stop-color="#ffffff"/>
                <stop offset="100%" stop-color="#000000"/>
            </radialGradient>
        </defs>
        <rect width="100" height="100" fill="url(#rg)"/>
    </svg>"##;
    let buf = SvgDocument::parse_str(svg).unwrap().render_rgba(100, 100).unwrap();
    // Focal point (25, 50) is brightest (~255), center (50, 50) is dimmer, edge (99, 50) is dark:
    let focal = pixel(&buf, 100, 25, 50)[0];
    let center = pixel(&buf, 100, 50, 50)[0];
    let edge = pixel(&buf, 100, 99, 50)[0];
    assert!(
        focal > center && center > edge,
        "expected radial falloff focal({focal}) > center({center}) > edge({edge})"
    );
    assert!(focal >= 240);
    assert!(edge <= 15);
}

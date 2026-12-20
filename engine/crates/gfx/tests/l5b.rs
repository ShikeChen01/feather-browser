//! Integration tests for L5b capabilities:
//! - Zero-disk in-memory WIC PNG & JPEG encoding (`Surface::encode_png`,
//!   `Surface::encode_jpeg`, `encode_rgba_png`, `encode_rgba_jpeg`)
//! - Nearest-neighbour image interpolation (`ImageInterpolation`,
//!   `draw_image_with_interpolation`, `draw_image_nearest`)
//! - Direct2D arbitrary path clipping (`PathCmd`, `FillRule`,
//!   `Surface::push_clip_path` / `pop_clip_path`)
//! - CSS Filter Effects Level 1 primitives (`FilterOp`, `apply_filters_rgba`,
//!   `Surface::push_filter_layer` / `pop_filter_layer`)

use feather_gfx::{
    Color, DisplayItem, ErrorKind, FillRule, FilterOp, Image, ImageInterpolation, MAX_CLIP_CMDS,
    MAX_ENCODE_SIDE, MAX_FILTER_OPS, PathCmd, Rect, Surface, apply_filters_rgba, encode_rgba_jpeg,
    encode_rgba_png,
};

const RED: Color = Color::rgb(255, 0, 0);
const GREEN: Color = Color::rgb(0, 255, 0);
const BLUE: Color = Color::rgb(0, 0, 255);
const WHITE: Color = Color::WHITE;
const BLACK: Color = Color::BLACK;

fn pixel_at(rgba: &[u8], width: u32, x: u32, y: u32) -> Color {
    let i = ((y * width + x) * 4) as usize;
    Color::rgba(rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3])
}

fn near(a: Color, b: Color, tol: u8) -> bool {
    a.r.abs_diff(b.r) <= tol
        && a.g.abs_diff(b.g) <= tol
        && a.b.abs_diff(b.b) <= tol
        && a.a.abs_diff(b.a) <= tol
}

fn white_surface(w: u32, h: u32, scale: f32) -> Surface {
    let mut s = Surface::new(w, h, scale).unwrap();
    s.clear(WHITE).unwrap();
    s
}

// ---- 1. Zero-Disk In-Memory PNG & JPEG Encoding -----------------------------

#[test]
fn surface_encode_png_roundtrips_opaque_and_translucent_pixels() {
    let mut surface = Surface::new(32, 24, 1.0).unwrap();
    surface
        .fill_rect(Rect::new(0.0, 0.0, 16.0, 12.0), RED)
        .unwrap();
    surface
        .fill_rect(Rect::new(16.0, 0.0, 16.0, 12.0), GREEN)
        .unwrap();
    surface
        .fill_rect(Rect::new(0.0, 12.0, 16.0, 12.0), BLUE)
        .unwrap();
    surface
        .fill_rect(
            Rect::new(16.0, 12.0, 16.0, 12.0),
            Color::rgba(255, 128, 0, 128),
        )
        .unwrap();

    let expected = surface.read_pixels().unwrap();
    let png = surface.encode_png().unwrap();
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"), "valid PNG signature");

    let decoded = Image::decode(&png).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (32, 24));
    assert_eq!(decoded.to_rgba().unwrap(), expected);
}

#[test]
fn surface_encode_jpeg_has_magic_decodes_and_respects_quality() {
    let mut surface = Surface::new(64, 64, 1.0).unwrap();
    surface.clear(WHITE).unwrap();
    for y in 0..8u32 {
        for x in 0..8u32 {
            let color = match (x + y) % 3 {
                0 => Color::rgb(220, 30, 40),
                1 => Color::rgb(30, 190, 60),
                _ => Color::rgb(35, 65, 215),
            };
            surface
                .fill_rect(Rect::new((x * 8) as f32, (y * 8) as f32, 8.0, 8.0), color)
                .unwrap();
        }
    }

    let high = surface.encode_jpeg(0.95).unwrap();
    let low = surface.encode_jpeg(0.10).unwrap();
    assert!(high.starts_with(&[0xFF, 0xD8, 0xFF]), "JPEG SOI + marker");
    assert!(low.starts_with(&[0xFF, 0xD8, 0xFF]), "JPEG SOI + marker");
    assert!(
        low.len() < high.len(),
        "lower quality should compress smaller: low={} high={}",
        low.len(),
        high.len()
    );

    let decoded = Image::decode(&high).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (64, 64));
    let px = decoded.to_rgba().unwrap();
    // Centre of first 8x8 tile (0,0) -> (220, 30, 40)
    assert!(
        near(pixel_at(&px, 64, 4, 4), Color::rgb(220, 30, 40), 12),
        "decoded tile (0,0) = {:?}",
        pixel_at(&px, 64, 4, 4)
    );
    // Out-of-range finite qualities clamp cleanly to 0..=1.
    assert!(
        surface
            .encode_jpeg(-0.5)
            .unwrap()
            .starts_with(&[0xFF, 0xD8, 0xFF])
    );
    assert!(
        surface
            .encode_jpeg(2.5)
            .unwrap()
            .starts_with(&[0xFF, 0xD8, 0xFF])
    );
    // Non-finite quality is rejected.
    assert_eq!(
        surface.encode_jpeg(f32::NAN).unwrap_err().kind(),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        surface.encode_jpeg(f32::INFINITY).unwrap_err().kind(),
        ErrorKind::InvalidArgument
    );
}

#[test]
fn standalone_encode_rgba_png_and_jpeg_roundtrip_and_validate_hostile_inputs() {
    // 17x13 (non-multiple-of-4 width exercises 24bpp BGR row stride padding!).
    let (w, h) = (17u32, 13u32);
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            if x < 9 {
                rgba[i] = 240;
                rgba[i + 1] = 20;
                rgba[i + 2] = 30;
                rgba[i + 3] = 255;
            } else {
                rgba[i] = 20;
                rgba[i + 1] = 40;
                rgba[i + 2] = 230;
                rgba[i + 3] = 255;
            }
        }
    }

    let png = encode_rgba_png(w, h, &rgba).unwrap();
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    let dec_png = Image::decode(&png).unwrap();
    assert_eq!((dec_png.width(), dec_png.height()), (w, h));
    assert_eq!(dec_png.to_rgba().unwrap(), rgba);

    let jpg = encode_rgba_jpeg(w, h, &rgba, 0.92).unwrap();
    assert!(jpg.starts_with(&[0xFF, 0xD8, 0xFF]));
    let dec_jpg = Image::decode(&jpg).unwrap();
    assert_eq!((dec_jpg.width(), dec_jpg.height()), (w, h));
    let jpg_px = dec_jpg.to_rgba().unwrap();
    assert!(near(
        pixel_at(&jpg_px, w, 3, 6),
        Color::rgb(240, 20, 30),
        16
    ));
    assert!(near(
        pixel_at(&jpg_px, w, 13, 6),
        Color::rgb(20, 40, 230),
        16
    ));

    // Translucent RGBA in JPEG composites cleanly over black without leaking RGB.
    let transparent_red = [255, 0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0];
    let jpg_t = encode_rgba_jpeg(2, 2, &transparent_red, 0.95).unwrap();
    let dec_t = Image::decode(&jpg_t).unwrap().to_rgba().unwrap();
    assert!(near(pixel_at(&dec_t, 2, 0, 0), BLACK, 4));

    // Hostile / invalid inputs.
    assert_eq!(
        encode_rgba_png(0, 4, &[]).unwrap_err().kind(),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        encode_rgba_png(4, 0, &[]).unwrap_err().kind(),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        encode_rgba_png(MAX_ENCODE_SIDE + 1, 1, &[])
            .unwrap_err()
            .kind(),
        ErrorKind::TooLarge
    );
    assert_eq!(
        encode_rgba_jpeg(1, MAX_ENCODE_SIDE + 1, &[], 0.8)
            .unwrap_err()
            .kind(),
        ErrorKind::TooLarge
    );
    assert_eq!(
        encode_rgba_png(2, 2, &[0u8; 12]).unwrap_err().kind(),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        encode_rgba_jpeg(1, 1, &[0, 0, 0, 255], f32::NAN)
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidArgument
    );

    // Probe surface rejects encoding.
    let probe = Surface::probe(16, 16, 1.0).unwrap();
    assert_eq!(
        probe.encode_png().unwrap_err().kind(),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        probe.encode_jpeg(0.8).unwrap_err().kind(),
        ErrorKind::InvalidArgument
    );
}

// ---- 2. Nearest-Neighbour Image Sampling ------------------------------------

#[test]
fn image_interpolation_nearest_preserves_crisp_blocks_while_linear_blends() {
    // 2x2 checkerboard: Red, Green / Blue, White
    let checker = Image::from_rgba(
        2,
        2,
        &[
            255, 0, 0, 255, 0, 255, 0, 255, // top row
            0, 0, 255, 255, 255, 255, 255, 255, // bottom row
        ],
    )
    .unwrap();
    let dst = Rect::new(0.0, 0.0, 40.0, 40.0);

    let mut s_nearest = Surface::new(40, 40, 1.0).unwrap();
    s_nearest
        .draw_image_with_interpolation(&checker, dst, ImageInterpolation::Nearest)
        .unwrap();
    let mut s_nearest_shorthand = Surface::new(40, 40, 1.0).unwrap();
    s_nearest_shorthand
        .draw_image_nearest(&checker, dst)
        .unwrap();

    let mut s_linear = Surface::new(40, 40, 1.0).unwrap();
    s_linear
        .draw_image_with_interpolation(&checker, dst, ImageInterpolation::Linear)
        .unwrap();
    let mut s_default = Surface::new(40, 40, 1.0).unwrap();
    s_default.draw_image(&checker, dst).unwrap();

    let px_nearest = s_nearest.read_pixels().unwrap();
    assert_eq!(px_nearest, s_nearest_shorthand.read_pixels().unwrap());

    let px_linear = s_linear.read_pixels().unwrap();
    assert_eq!(
        px_linear,
        s_default.read_pixels().unwrap(),
        "default draw_image stays 100% identical to Linear"
    );

    // Every pixel in each 20x20 block is crisp and unblended under Nearest.
    for y in 0..40u32 {
        for x in 0..40u32 {
            let expected = match (x < 20, y < 20) {
                (true, true) => RED,
                (false, true) => GREEN,
                (true, false) => BLUE,
                (false, false) => WHITE,
            };
            assert_eq!(
                pixel_at(&px_nearest, 40, x, y),
                expected,
                "nearest pixel ({x}, {y})"
            );
        }
    }

    // Linear blends across the horizontal and vertical midlines.
    let mid_left = pixel_at(&px_linear, 40, 19, 10);
    assert!(
        mid_left.r < 255 && mid_left.g > 0,
        "linear should blend red/green boundary: {mid_left:?}"
    );
    let mid_center = pixel_at(&px_linear, 40, 19, 19);
    assert!(
        mid_center.r < 255 && mid_center.b > 0,
        "linear should blend center junction: {mid_center:?}"
    );
}

// ---- 3. Direct2D Arbitrary Path Clipping ------------------------------------

#[test]
fn clip_path_triangle_masks_inside_and_outside() {
    let mut surface = white_surface(100, 100, 1.0);
    let tri = [
        PathCmd::MoveTo(50.0, 10.0),
        PathCmd::LineTo(90.0, 90.0),
        PathCmd::LineTo(10.0, 90.0),
        PathCmd::Close,
    ];
    surface
        .push_clip_path(&tri, FillRule::NonZero, Rect::new(0.0, 0.0, 100.0, 100.0))
        .unwrap();
    surface
        .fill_rect(Rect::new(0.0, 0.0, 100.0, 100.0), RED)
        .unwrap();
    surface.pop_clip_path().unwrap();

    // Unclipped again after pop.
    surface
        .fill_rect(Rect::new(0.0, 0.0, 8.0, 8.0), BLUE)
        .unwrap();

    let px = surface.read_pixels().unwrap();
    assert_eq!(pixel_at(&px, 100, 50, 60), RED, "inside triangle");
    assert_eq!(pixel_at(&px, 100, 50, 85), RED, "near triangle base");
    assert_eq!(pixel_at(&px, 100, 15, 15), WHITE, "top-left outside");
    assert_eq!(pixel_at(&px, 100, 85, 15), WHITE, "top-right outside");
    assert_eq!(pixel_at(&px, 100, 5, 85), WHITE, "left of base");
    assert_eq!(pixel_at(&px, 100, 95, 85), WHITE, "right of base");
    assert_eq!(pixel_at(&px, 100, 4, 4), BLUE, "unclipped after pop");
}

#[test]
fn clip_path_star_distinguishes_even_odd_from_non_zero() {
    // 5-pointed self-intersecting star centred at (50, 50), radius 45.
    let mut pts = [(0.0f32, 0.0f32); 5];
    for (i, pt) in pts.iter_mut().enumerate() {
        let angle = -std::f32::consts::FRAC_PI_2 + (i as f32) * 2.0 * std::f32::consts::PI / 5.0;
        *pt = (50.0 + 45.0 * angle.cos(), 50.0 + 45.0 * angle.sin());
    }
    let star = [
        PathCmd::MoveTo(pts[0].0, pts[0].1),
        PathCmd::LineTo(pts[2].0, pts[2].1),
        PathCmd::LineTo(pts[4].0, pts[4].1),
        PathCmd::LineTo(pts[1].0, pts[1].1),
        PathCmd::LineTo(pts[3].0, pts[3].1),
        PathCmd::Close,
    ];
    let bounds = Rect::new(0.0, 0.0, 100.0, 100.0);

    let mut nz = white_surface(100, 100, 1.0);
    nz.push_clip_path(&star, FillRule::NonZero, bounds).unwrap();
    nz.fill_rect(bounds, RED).unwrap();
    nz.pop_clip_path().unwrap();

    let mut eo = white_surface(100, 100, 1.0);
    eo.push_clip_path(&star, FillRule::EvenOdd, bounds).unwrap();
    eo.fill_rect(bounds, RED).unwrap();
    eo.pop_clip_path().unwrap();

    let nz_px = nz.read_pixels().unwrap();
    let eo_px = eo.read_pixels().unwrap();

    // Top point of star is filled in BOTH rules.
    assert_eq!(pixel_at(&nz_px, 100, 50, 18), RED, "star tip nonzero");
    assert_eq!(pixel_at(&eo_px, 100, 50, 18), RED, "star tip evenodd");
    // Centre pentagon has winding number 2: filled under NonZero, hole under EvenOdd!
    assert_eq!(pixel_at(&nz_px, 100, 50, 50), RED, "star centre nonzero");
    assert_eq!(pixel_at(&eo_px, 100, 50, 50), WHITE, "star centre evenodd");
    // Outside star is untouched in both.
    assert_eq!(pixel_at(&nz_px, 100, 5, 5), WHITE);
    assert_eq!(pixel_at(&eo_px, 100, 5, 5), WHITE);
}

#[test]
fn clip_path_cubic_quad_nested_opacity_transform_and_mid_read() {
    let mut surface = white_surface(100, 100, 1.0);
    // Dome built with QuadTo top and CubicTo right edge.
    let dome = [
        PathCmd::MoveTo(10.0, 70.0),
        PathCmd::QuadTo(40.0, 0.0, 70.0, 70.0),
        PathCmd::CubicTo(70.0, 80.0, 10.0, 80.0, 10.0, 70.0),
        PathCmd::Close,
    ];
    surface.push_opacity(0.5).unwrap();
    surface
        .push_transform([1.0, 0.0, 0.0, 1.0, 10.0, 10.0])
        .unwrap();
    surface
        .push_clip_path(&dome, FillRule::NonZero, Rect::new(0.0, 0.0, 80.0, 90.0))
        .unwrap();
    // Force a read while the path clip is active to verify begin/end restores it.
    let _ = surface.read_pixels().unwrap();
    surface
        .fill_rect(Rect::new(0.0, 0.0, 80.0, 90.0), RED)
        .unwrap();
    surface.pop_clip_path().unwrap();
    surface.pop_transform().unwrap();
    surface.pop_opacity().unwrap();

    let px = surface.read_pixels().unwrap();
    // Translated (+10, +10), so dome interior (40, 55) is at surface (50, 65).
    assert!(
        near(pixel_at(&px, 100, 50, 65), Color::rgb(255, 128, 128), 3),
        "inside dome at 0.5 opacity: {:?}",
        pixel_at(&px, 100, 50, 65)
    );
    // Top-left corner (15, 15) is outside the quadratic arch.
    assert_eq!(pixel_at(&px, 100, 15, 15), WHITE);
}

#[test]
fn clip_path_handles_empty_degenerate_and_hostile_inputs() {
    let mut surface = white_surface(40, 40, 1.0);
    let bounds = Rect::new(0.0, 0.0, 40.0, 40.0);

    // Empty path clips everything out.
    surface
        .push_clip_path(&[], FillRule::NonZero, bounds)
        .unwrap();
    surface.fill_rect(bounds, RED).unwrap();
    surface.pop_clip_path().unwrap();
    assert_eq!(pixel_at(&surface.read_pixels().unwrap(), 40, 20, 20), WHITE);

    // Degenerate commands (extra Close, LineTo without MoveTo, unclosed figure).
    let weird = [
        PathCmd::Close,
        PathCmd::LineTo(5.0, 5.0),
        PathCmd::LineTo(35.0, 5.0),
        PathCmd::LineTo(35.0, 35.0),
        PathCmd::LineTo(5.0, 35.0),
    ];
    surface
        .push_clip_path(&weird, FillRule::NonZero, bounds)
        .unwrap();
    surface.fill_rect(bounds, BLUE).unwrap();
    surface.pop_clip_path().unwrap();
    assert_eq!(pixel_at(&surface.read_pixels().unwrap(), 40, 20, 20), BLUE);
    assert_eq!(pixel_at(&surface.read_pixels().unwrap(), 40, 1, 1), WHITE);

    // Over MAX_CLIP_CMDS rejected with TooLarge.
    let too_many = vec![PathCmd::Close; MAX_CLIP_CMDS + 1];
    assert_eq!(
        surface
            .push_clip_path(&too_many, FillRule::NonZero, bounds)
            .unwrap_err()
            .kind(),
        ErrorKind::TooLarge
    );
    // Non-finite coords and bounds rejected with InvalidArgument.
    assert_eq!(
        surface
            .push_clip_path(&[PathCmd::MoveTo(f32::NAN, 0.0)], FillRule::NonZero, bounds)
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        surface
            .push_clip_path(
                &[PathCmd::QuadTo(0.0, 0.0, f32::INFINITY, 1.0)],
                FillRule::NonZero,
                bounds
            )
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        surface
            .push_clip_path(&[], FillRule::NonZero, Rect::new(f32::NAN, 0.0, 10.0, 10.0))
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidArgument
    );
    // Mismatched pop rejected.
    assert_eq!(
        surface.pop_clip_path().unwrap_err().kind(),
        ErrorKind::ClipStack
    );

    // DisplayItem::PushClipPath unwinds cleanly on error.
    let tri = [
        PathCmd::MoveTo(0.0, 0.0),
        PathCmd::LineTo(10.0, 0.0),
        PathCmd::LineTo(0.0, 10.0),
        PathCmd::Close,
    ];
    let err = surface
        .draw(&[
            DisplayItem::PushClipPath {
                cmds: &tri,
                fill_rule: FillRule::NonZero,
                bounds,
            },
            DisplayItem::FillRect {
                rect: Rect::new(f32::NAN, 0.0, 5.0, 5.0),
                color: RED,
            },
        ])
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidArgument);
    assert_eq!(
        surface.pop_clip_path().unwrap_err().kind(),
        ErrorKind::ClipStack
    );
}

// ---- 4. CSS Filter Effects Level 1 ------------------------------------------

fn single_pixel(color: Color, ops: &[FilterOp]) -> Color {
    let mut buf = [color.r, color.g, color.b, color.a];
    apply_filters_rgba(1, 1, &mut buf, ops).unwrap();
    Color::rgba(buf[0], buf[1], buf[2], buf[3])
}

#[test]
fn filter_ops_exact_color_primitives() {
    // grayscale(1) turns #FF0000 to neutral gray R==G==B (0.2126 * 255 = 54).
    let g = single_pixel(RED, &[FilterOp::Grayscale(1.0)]);
    assert_eq!(g.r, g.g);
    assert_eq!(g.g, g.b);
    assert!(
        near(g, Color::rgb(54, 54, 54), 1),
        "grayscale(1) red = {g:?}"
    );
    assert_eq!(single_pixel(RED, &[FilterOp::Grayscale(0.0)]), RED);

    // invert(1) turns #FF0000 to #00FFFF; invert(0.5) turns any color to mid-gray.
    assert_eq!(
        single_pixel(RED, &[FilterOp::Invert(1.0)]),
        Color::rgb(0, 255, 255)
    );
    assert!(near(
        single_pixel(RED, &[FilterOp::Invert(0.5)]),
        Color::rgb(128, 128, 128),
        1
    ));

    // brightness(0) turns pixels black; brightness(2) doubles channels clamped.
    assert_eq!(single_pixel(RED, &[FilterOp::Brightness(0.0)]), BLACK);
    assert_eq!(
        single_pixel(Color::rgb(100, 50, 20), &[FilterOp::Brightness(2.0)]),
        Color::rgb(200, 100, 40)
    );

    // contrast(0) collapses to 50% gray; contrast(2) expands away from 0.5.
    assert!(near(
        single_pixel(RED, &[FilterOp::Contrast(0.0)]),
        Color::rgb(128, 128, 128),
        1
    ));
    let hi_c = single_pixel(Color::rgb(192, 64, 128), &[FilterOp::Contrast(2.0)]);
    assert!(
        hi_c.r >= 253 && hi_c.g <= 2 && hi_c.b.abs_diff(128) <= 2,
        "contrast(2) = {hi_c:?}"
    );

    // sepia(1) shifts red/blue toward warm brown (R=100, G=89, B=69 for #FF0000).
    let sep = single_pixel(RED, &[FilterOp::Sepia(1.0)]);
    assert!(
        sep.r > sep.g && sep.g > sep.b && sep.b > 0 && near(sep, Color::rgb(100, 89, 69), 1),
        "sepia(1) red = {sep:?}"
    );

    // hue-rotate(180deg) rotates red to cyan-teal (0, 109, 109); 360deg is identity.
    let hr = single_pixel(RED, &[FilterOp::HueRotate(180.0)]);
    assert!(
        hr.r == 0 && hr.g == hr.b && near(hr, Color::rgb(0, 109, 109), 2),
        "hue-rotate(180) red = {hr:?}"
    );
    assert!(near(
        single_pixel(RED, &[FilterOp::HueRotate(360.0)]),
        RED,
        1
    ));
    assert_eq!(
        single_pixel(Color::rgb(120, 120, 120), &[FilterOp::HueRotate(90.0)]),
        Color::rgb(120, 120, 120),
        "neutral gray invariant under hue-rotate"
    );

    // saturate(0) desaturates to gray; saturate(2) increases chroma.
    let sat0 = single_pixel(RED, &[FilterOp::Saturate(0.0)]);
    assert_eq!(sat0.r, sat0.g);
    assert_eq!(sat0.g, sat0.b);
    let muted = Color::rgb(180, 100, 100);
    let sat2 = single_pixel(muted, &[FilterOp::Saturate(2.0)]);
    assert!(
        sat2.r > muted.r && sat2.g < muted.g,
        "saturate(2) = {sat2:?}"
    );

    // opacity(0.5) halves alpha; opacity(0) makes transparent black.
    let op50 = single_pixel(RED, &[FilterOp::Opacity(0.5)]);
    assert_eq!((op50.r, op50.g, op50.b), (255, 0, 0));
    assert!(op50.a.abs_diff(128) <= 1, "opacity(0.5) alpha = {}", op50.a);
    assert_eq!(
        single_pixel(RED, &[FilterOp::Opacity(0.0)]),
        Color::TRANSPARENT
    );

    // Chained filters run in order.
    let chained = single_pixel(RED, &[FilterOp::Grayscale(1.0), FilterOp::Invert(1.0)]);
    assert!(near(chained, Color::rgb(201, 201, 201), 1), "{chained:?}");
}

#[test]
fn filter_blur_spreads_edge_smoothly_and_preserves_premultiplied_alpha() {
    // 1) Sharp red/white vertical edge at x = 30.
    let (w, h) = (60u32, 16u32);
    let mut buf = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let c = if x < 30 { RED } else { WHITE };
            let i = ((y * w + x) * 4) as usize;
            buf[i..i + 4].copy_from_slice(&[c.r, c.g, c.b, c.a]);
        }
    }
    apply_filters_rgba(w, h, &mut buf, &[FilterOp::Blur(4.0)]).unwrap();

    // Far left stays pure red; far right stays pure white.
    assert_eq!(pixel_at(&buf, w, 2, 8), RED);
    assert_eq!(pixel_at(&buf, w, 57, 8), WHITE);
    // Across the edge (x = 24..36), green channel rises smoothly and monotonically.
    let mut prev_g = 0u8;
    for x in 24..=36 {
        let g = pixel_at(&buf, w, x, 8).g;
        assert!(g >= prev_g, "non-monotonic blur at x={x}: {g} < {prev_g}");
        prev_g = g;
    }
    let at_edge = pixel_at(&buf, w, 29, 8);
    assert!(
        at_edge.g > 40 && at_edge.g < 215,
        "edge pixel should be smoothly blended: {at_edge:?}"
    );

    // 2) Red square on transparent background: blur must premultiply so edge
    //    stays pure red (no dark gray/black halo).
    let mut alpha_buf = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..30 {
            let i = ((y * w + x) * 4) as usize;
            alpha_buf[i..i + 4].copy_from_slice(&[255, 0, 0, 255]);
        }
    }
    apply_filters_rgba(w, h, &mut alpha_buf, &[FilterOp::Blur(4.0)]).unwrap();
    let feather = pixel_at(&alpha_buf, w, 31, 8);
    assert!(
        feather.a > 20 && feather.a < 235 && feather.r >= 250 && feather.g == 0 && feather.b == 0,
        "premultiplied blur must keep pure red RGB in translucent edge: {feather:?}"
    );

    // 3) Sub-pixel blur (< 0.85) and huge sigma clamped to 128 on tiny buffer.
    let mut sub = [255, 0, 0, 255, 255, 255, 255, 255];
    apply_filters_rgba(2, 1, &mut sub, &[FilterOp::Blur(0.5)]).unwrap();
    assert!(sub[1] > 0 && sub[1] < 255, "sub-pixel blur blends edge");

    let mut tiny = vec![200u8; 4 * 4 * 4];
    apply_filters_rgba(4, 4, &mut tiny, &[FilterOp::Blur(9999.0)]).unwrap();
}

#[test]
fn filter_drop_shadow_casts_colored_offset_blurred_shadow() {
    let (w, h) = (80u32, 80u32);
    let mut buf = vec![0u8; (w * h * 4) as usize];
    for y in 20..40u32 {
        for x in 20..40u32 {
            let i = ((y * w + x) * 4) as usize;
            buf[i..i + 4].copy_from_slice(&[255, 0, 0, 255]);
        }
    }

    apply_filters_rgba(
        w,
        h,
        &mut buf,
        &[FilterOp::DropShadow {
            dx: 12.0,
            dy: 10.0,
            blur: 6.0,
            color: BLUE,
        }],
    )
    .unwrap();

    // Source red box remains opaque red on top of the shadow.
    assert_eq!(pixel_at(&buf, w, 30, 30), RED);
    // Offset shadow interior (box shifted to 32..52, 30..50) is strong blue.
    let sh_core = pixel_at(&buf, w, 45, 43);
    assert!(
        sh_core.r == 0 && sh_core.g == 0 && sh_core.b >= 250 && sh_core.a > 200,
        "shadow core = {sh_core:?}"
    );
    // Just outside shadow edge (x=54, y=43): blurred blue fringe.
    let sh_edge = pixel_at(&buf, w, 54, 43);
    assert!(
        sh_edge.r == 0 && sh_edge.b >= 250 && sh_edge.a > 5 && sh_edge.a < 230,
        "shadow blurred edge = {sh_edge:?}"
    );
    // Far top-left corner stays transparent.
    assert_eq!(pixel_at(&buf, w, 2, 2), Color::TRANSPARENT);
}

#[test]
fn surface_filter_layer_renders_native_d2d_subtrees_and_nests() {
    // 1) Color filters + blur + drop-shadow on a Direct2D Surface at scale 1.0 and 2.0.
    for scale in [1.0f32, 2.0f32] {
        let w = (100.0 * scale) as u32;
        let h = (100.0 * scale) as u32;
        let mut s = white_surface(w, h, scale);

        // Inverted red box -> cyan at CSS (10..30, 10..30).
        s.push_filter_layer(Rect::new(10.0, 10.0, 20.0, 20.0), &[FilterOp::Invert(1.0)])
            .unwrap();
        s.fill_rect(Rect::new(10.0, 10.0, 20.0, 20.0), RED).unwrap();
        s.pop_filter_layer().unwrap();

        // Blurred blue box at CSS (50..70, 10..30) spreads into white surroundings.
        s.push_filter_layer(Rect::new(50.0, 10.0, 20.0, 20.0), &[FilterOp::Blur(4.0)])
            .unwrap();
        s.fill_rect(Rect::new(50.0, 10.0, 20.0, 20.0), BLUE)
            .unwrap();
        s.pop_filter_layer().unwrap();

        // Drop-shadowed red box at CSS (20..40, 50..70) casting green shadow (+12, +10).
        s.push_filter_layer(
            Rect::new(20.0, 50.0, 20.0, 20.0),
            &[FilterOp::DropShadow {
                dx: 12.0,
                dy: 10.0,
                blur: 4.0,
                color: GREEN,
            }],
        )
        .unwrap();
        s.fill_rect(Rect::new(20.0, 50.0, 20.0, 20.0), RED).unwrap();
        s.pop_filter_layer().unwrap();

        let px = s.read_pixels().unwrap();
        let at_css = |cx: f32, cy: f32| pixel_at(&px, w, (cx * scale) as u32, (cy * scale) as u32);
        assert_eq!(
            at_css(20.0, 20.0),
            Color::rgb(0, 255, 255),
            "scale {scale}: inverted red -> cyan"
        );
        assert_eq!(
            at_css(5.0, 5.0),
            WHITE,
            "scale {scale}: transparent padding outside filter must not invert white bg"
        );
        let halo = at_css(48.0, 20.0);
        assert!(
            halo.b > 240 && halo.r < 250 && halo.r > 20,
            "scale {scale}: blur halo outside bounds = {halo:?}"
        );
        assert_eq!(at_css(30.0, 60.0), RED, "scale {scale}: drop-shadow source");
        let shadow = at_css(46.0, 74.0);
        assert!(
            shadow.g > 200 && shadow.r < 80 && shadow.b < 80,
            "scale {scale}: offset green drop-shadow = {shadow:?}"
        );
    }

    // 2) Nested filter layer inside transform + clip + opacity.
    let mut nested = white_surface(80, 80, 1.0);
    nested.push_clip(Rect::new(10.0, 10.0, 60.0, 60.0)).unwrap();
    nested.push_opacity(1.0).unwrap();
    nested
        .push_transform([1.0, 0.0, 0.0, 1.0, 10.0, 10.0])
        .unwrap();
    // Outer filter: invert; Inner filter: grayscale. Red -> gray(54) -> inverted gray(201).
    nested
        .push_filter_layer(Rect::new(10.0, 10.0, 40.0, 40.0), &[FilterOp::Invert(1.0)])
        .unwrap();
    nested
        .push_filter_layer(
            Rect::new(10.0, 10.0, 40.0, 40.0),
            &[FilterOp::Grayscale(1.0)],
        )
        .unwrap();
    nested
        .fill_rect(Rect::new(10.0, 10.0, 40.0, 40.0), RED)
        .unwrap();
    nested.pop_filter_layer().unwrap();
    nested.pop_filter_layer().unwrap();
    nested.pop_transform().unwrap();
    nested.pop_opacity().unwrap();
    nested.pop_clip().unwrap();

    let npx = nested.read_pixels().unwrap();
    // Local (20, 20) + transform (10, 10) = surface (30, 30).
    let got = pixel_at(&npx, 80, 30, 30);
    assert!(
        near(got, Color::rgb(201, 201, 201), 2),
        "nested grayscale -> invert on red: {got:?}"
    );
    assert_eq!(pixel_at(&npx, 80, 5, 5), WHITE);
}

#[test]
fn filter_hostile_inputs_culled_layers_and_display_list_unwind() {
    let mut buf = [255, 0, 0, 255];
    assert_eq!(
        apply_filters_rgba(0, 1, &mut [], &[]).unwrap_err().kind(),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        apply_filters_rgba(1, 1, &mut [0u8; 3], &[])
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        apply_filters_rgba(1, 1, &mut buf, &[FilterOp::Blur(f32::NAN)])
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        apply_filters_rgba(
            1,
            1,
            &mut buf,
            &[FilterOp::DropShadow {
                dx: f32::INFINITY,
                dy: 0.0,
                blur: 2.0,
                color: BLACK,
            }]
        )
        .unwrap_err()
        .kind(),
        ErrorKind::InvalidArgument
    );
    let too_many = vec![FilterOp::Invert(1.0); MAX_FILTER_OPS + 1];
    assert_eq!(
        apply_filters_rgba(1, 1, &mut buf, &too_many)
            .unwrap_err()
            .kind(),
        ErrorKind::TooLarge
    );
    // Unmutated on error.
    assert_eq!(buf, [255, 0, 0, 255]);

    // Surface filter layer errors, culling, probe, and DisplayItem unwind.
    let mut s = white_surface(40, 40, 1.0);
    assert_eq!(
        s.pop_filter_layer().unwrap_err().kind(),
        ErrorKind::ClipStack
    );
    assert_eq!(
        s.push_filter_layer(
            Rect::new(f32::NAN, 0.0, 10.0, 10.0),
            &[FilterOp::Invert(1.0)]
        )
        .unwrap_err()
        .kind(),
        ErrorKind::InvalidArgument
    );

    // Out-of-bounds culled filter layer handles nested clips/transforms cleanly.
    s.push_filter_layer(Rect::new(500.0, 500.0, 10.0, 10.0), &[FilterOp::Blur(2.0)])
        .unwrap();
    s.push_clip(Rect::new(0.0, 0.0, 40.0, 40.0)).unwrap();
    s.push_transform([1.0, 0.0, 0.0, 1.0, 5.0, 5.0]).unwrap();
    s.fill_rect(Rect::new(0.0, 0.0, 40.0, 40.0), RED).unwrap();
    s.pop_transform().unwrap();
    s.pop_clip().unwrap();
    s.pop_filter_layer().unwrap();
    assert_eq!(pixel_at(&s.read_pixels().unwrap(), 40, 10, 10), WHITE);

    // Empty ops slice is a clean passthrough.
    s.push_filter_layer(Rect::new(0.0, 0.0, 40.0, 40.0), &[])
        .unwrap();
    s.fill_rect(Rect::new(0.0, 0.0, 10.0, 10.0), BLUE).unwrap();
    s.pop_filter_layer().unwrap();
    assert_eq!(pixel_at(&s.read_pixels().unwrap(), 40, 5, 5), BLUE);

    // Probe surface supports push/pop filter layer without pixels.
    let mut probe = Surface::probe(40, 40, 1.0).unwrap();
    probe
        .push_filter_layer(Rect::new(0.0, 0.0, 40.0, 40.0), &[FilterOp::Blur(2.0)])
        .unwrap();
    probe
        .fill_rect(Rect::new(0.0, 0.0, 10.0, 10.0), RED)
        .unwrap();
    probe.pop_filter_layer().unwrap();

    // DisplayItem unwinds PushFilterLayer + nested PushTransform on mid-list error.
    let ops = [FilterOp::Invert(1.0)];
    let err = s
        .draw(&[
            DisplayItem::PushFilterLayer {
                bounds: Rect::new(0.0, 0.0, 40.0, 40.0),
                ops: &ops,
            },
            DisplayItem::PushTransform([1.0, 0.0, 0.0, 1.0, 5.0, 5.0]),
            DisplayItem::FillRect {
                rect: Rect::new(f32::NAN, 0.0, 5.0, 5.0),
                color: RED,
            },
        ])
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidArgument);
    assert_eq!(
        s.pop_filter_layer().unwrap_err().kind(),
        ErrorKind::ClipStack
    );
    assert_eq!(s.pop_transform().unwrap_err().kind(), ErrorKind::ClipStack);
}

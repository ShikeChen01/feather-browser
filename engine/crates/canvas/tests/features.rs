//! Pixel probes and numbers for the second batch of Canvas 2D features:
//! blend modes (Compositing and Blending 1), patterns, conic gradients,
//! image smoothing, filters, `reset()`, context attributes,
//! `isPointInStroke`, and text (`fillText`, `strokeText`, `measureText`)
//! measured against Ahem, whose every glyph is a 1em box.

use std::f64::consts::FRAC_PI_2;
use std::path::PathBuf;
use std::rc::Rc;

use feather_canvas::{
    Canvas2D, CanvasError, ColorSpace, CompositeOperation, ContextAttributes, Direction,
    FontKerning, FontLibrary, FontStretch, FontVariantCaps, ImageData, ImageSmoothingQuality,
    LineCap, MAX_TEXT_CHARS, Path2D, Rgba, TextAlign, TextBaseline, TextRendering,
};

fn px(c: &Canvas2D, x: u32, y: u32) -> Rgba {
    c.pixel(x, y).expect("in bounds")
}

fn near(actual: Rgba, expected: Rgba, tol: u8, label: &str) {
    let ok = actual.r.abs_diff(expected.r) <= tol
        && actual.g.abs_diff(expected.g) <= tol
        && actual.b.abs_diff(expected.b) <= tol
        && actual.a.abs_diff(expected.a) <= tol;
    assert!(
        ok,
        "{label}: expected {expected:?}, got {actual:?} (tol {tol})"
    );
}

fn approx(actual: f64, expected: f64, label: &str) {
    assert!(
        (actual - expected).abs() < 1e-3,
        "{label}: expected {expected}, got {actual}"
    );
}

fn ahem_canvas(w: u32, h: u32) -> Canvas2D {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../conformance/wpt-css2/fonts/Ahem.ttf");
    let mut library = FontLibrary::new().unwrap();
    library
        .add_file(&path)
        .unwrap_or_else(|e| panic!("{}: {e} (run node conformance/fetch.mjs)", path.display()));
    let mut c = Canvas2D::new(w, h).unwrap();
    c.set_font_library(Some(Rc::new(library)));
    assert!(c.set_font("20px Ahem"));
    c
}

// ============================================================================
// Blend modes
// ============================================================================

#[test]
fn separable_and_non_separable_blend_modes_match_compositing_1() {
    // Backdrop Cb = (0.8, 0.4, 0.2), source Cs = (0.4, 0.6, 0.8), both opaque,
    // so the result is B(Cb, Cs). Expected values worked out by hand from
    // the formulas in Compositing and Blending Level 1, §9.
    let cases: [(&str, [u8; 3]); 15] = [
        ("multiply", [82, 61, 41]),
        ("screen", [224, 194, 214]),
        ("overlay", [194, 122, 82]),
        ("darken", [102, 102, 51]),
        ("lighten", [204, 153, 204]),
        ("color-dodge", [255, 255, 255]),
        ("color-burn", [128, 0, 0]),
        ("hard-light", [163, 133, 173]),
        ("soft-light", [196, 114, 89]),
        ("difference", [102, 51, 153]),
        ("exclusion", [143, 133, 173]),
        ("hue", [65, 142, 218]),
        ("saturation", [178, 110, 76]),
        ("color", [86, 137, 188]),
        ("luminosity", [220, 118, 67]),
    ];
    for (mode, [r, g, b]) in cases {
        let mut c = Canvas2D::new(4, 4).unwrap();
        c.set_fill_style(Rgba::rgb(204, 102, 51));
        c.fill_rect(0.0, 0.0, 4.0, 4.0);
        assert!(c.set_global_composite_operation_str(mode), "{mode}");
        assert_eq!(c.global_composite_operation().as_str(), mode);
        assert!(c.global_composite_operation().is_blend());
        c.set_fill_style(Rgba::rgb(102, 153, 204));
        c.fill_rect(0.0, 0.0, 2.0, 4.0);
        near(px(&c, 1, 1), Rgba::rgb(r, g, b), 1, mode);
        // Outside the source the backdrop is untouched: blending is bounded.
        assert_eq!(px(&c, 3, 1), Rgba::rgb(204, 102, 51), "{mode} outside");
    }
}

#[test]
fn blending_with_alpha_follows_the_general_formula() {
    // co = cs (1 - ab) + cb (1 - as) + as ab B(Cb, Cs)
    let mut c = Canvas2D::new(4, 4).unwrap();
    c.set_fill_style(Rgba::rgb(204, 102, 51));
    c.fill_rect(0.0, 0.0, 2.0, 4.0);
    c.set_global_composite_operation(CompositeOperation::Multiply);
    c.set_fill_style(Rgba::new(102, 153, 204, 128));
    c.fill_rect(0.0, 0.0, 4.0, 4.0);
    // Over the opaque backdrop: 0.498 * multiply + 0.502 * backdrop.
    let a = 128.0 / 255.0;
    let expect = |cb: f64, cs: f64| ((cb * (1.0 - a) + a * cb * cs) * 255.0).round() as u8;
    near(
        px(&c, 1, 1),
        Rgba::rgb(expect(0.8, 0.4), expect(0.4, 0.6), expect(0.2, 0.8)),
        1,
        "half alpha multiply",
    );
    // Over transparent pixels the source is drawn as it is.
    near(
        px(&c, 3, 1),
        Rgba::new(102, 153, 204, 128),
        1,
        "over nothing",
    );

    // "normal" is source-over; unknown and differently cased keywords are ignored.
    assert!(c.set_global_composite_operation_str("normal"));
    assert_eq!(
        c.global_composite_operation(),
        CompositeOperation::SourceOver
    );
    assert!(!c.set_global_composite_operation_str("MULTIPLY"));
    assert!(!c.set_global_composite_operation_str(" multiply"));
    assert_eq!(
        c.global_composite_operation(),
        CompositeOperation::SourceOver
    );
}

#[test]
fn blend_modes_respect_clip_and_shadow() {
    let mut c = Canvas2D::new(20, 20).unwrap();
    c.set_fill_style(Rgba::WHITE);
    c.fill_rect(0.0, 0.0, 20.0, 20.0);
    c.rect(0.0, 0.0, 10.0, 20.0);
    c.clip(feather_canvas::FillRule::NonZero);
    c.set_global_composite_operation(CompositeOperation::Difference);
    c.set_fill_style(Rgba::rgb(255, 0, 0));
    c.fill_rect(0.0, 0.0, 20.0, 20.0);
    assert_eq!(px(&c, 5, 5), Rgba::rgb(0, 255, 255));
    assert_eq!(px(&c, 15, 5), Rgba::WHITE, "clipped out");
}

// ============================================================================
// Patterns
// ============================================================================

fn quad_image() -> ImageData {
    // red, green / blue, white
    let mut img = ImageData::new(2, 2).unwrap();
    img.set_pixel(0, 0, Rgba::rgb(255, 0, 0));
    img.set_pixel(1, 0, Rgba::rgb(0, 255, 0));
    img.set_pixel(0, 1, Rgba::rgb(0, 0, 255));
    img.set_pixel(1, 1, Rgba::WHITE);
    img
}

#[test]
fn patterns_repeat_as_asked() {
    let red = Rgba::rgb(255, 0, 0);
    let green = Rgba::rgb(0, 255, 0);
    let blue = Rgba::rgb(0, 0, 255);
    let cases = [
        ("repeat", [red, green, blue, Rgba::WHITE, red, red]),
        ("", [red, green, blue, Rgba::WHITE, red, red]),
        (
            "repeat-x",
            [red, green, blue, Rgba::WHITE, red, Rgba::TRANSPARENT],
        ),
        (
            "repeat-y",
            [red, green, blue, Rgba::WHITE, Rgba::TRANSPARENT, red],
        ),
        (
            "no-repeat",
            [
                red,
                green,
                blue,
                Rgba::WHITE,
                Rgba::TRANSPARENT,
                Rgba::TRANSPARENT,
            ],
        ),
    ];
    for (rep, expect) in cases {
        let mut c = Canvas2D::new(8, 8).unwrap();
        let pattern = c.create_pattern(&quad_image(), rep).unwrap();
        c.set_fill_style(pattern);
        c.fill_rect(0.0, 0.0, 8.0, 8.0);
        let got = [
            px(&c, 0, 0),
            px(&c, 1, 0),
            px(&c, 0, 1),
            px(&c, 1, 1),
            px(&c, 2, 0),
            px(&c, 0, 2),
        ];
        assert_eq!(got, expect, "{rep}");
    }
    let c = Canvas2D::new(8, 8).unwrap();
    for bad in ["Repeat", "repeat ", "x", "round"] {
        assert_eq!(
            c.create_pattern(&quad_image(), bad).unwrap_err(),
            CanvasError::InvalidArgument
        );
    }
}

#[test]
fn pattern_transform_and_current_transform_compose() {
    let red = Rgba::rgb(255, 0, 0);
    let green = Rgba::rgb(0, 255, 0);
    // Pattern shifted one pixel right: x = 0 shows the pattern's x = -1, green.
    let mut c = Canvas2D::new(8, 8).unwrap();
    let mut p = c.create_pattern(&quad_image(), "repeat").unwrap();
    p.set_transform([1.0, 0.0, 0.0, 1.0, 1.0, 0.0]);
    p.set_transform([f64::NAN, 0.0, 0.0, 1.0, 0.0, 0.0]); // ignored
    c.set_fill_style(p);
    c.fill_rect(0.0, 0.0, 8.0, 8.0);
    assert_eq!(px(&c, 0, 0), green);
    assert_eq!(px(&c, 1, 0), red);

    // Scaled by two through the pattern, nearest neighbour: texels are 2x2.
    let mut c = Canvas2D::new(8, 8).unwrap();
    c.set_image_smoothing_enabled(false);
    let mut p = c.create_pattern(&quad_image(), "repeat").unwrap();
    p.set_transform([2.0, 0.0, 0.0, 2.0, 0.0, 0.0]);
    c.set_fill_style(p);
    c.fill_rect(0.0, 0.0, 8.0, 8.0);
    assert_eq!(
        [px(&c, 0, 0), px(&c, 1, 1), px(&c, 2, 0), px(&c, 3, 1)],
        [red, red, green, green]
    );
    assert_eq!(px(&c, 0, 2), Rgba::rgb(0, 0, 255));

    // The current transform at fill time moves the pattern too.
    let mut c = Canvas2D::new(8, 8).unwrap();
    let p = c.create_pattern(&quad_image(), "no-repeat").unwrap();
    c.set_fill_style(p);
    c.translate(3.0, 3.0);
    c.fill_rect(-3.0, -3.0, 8.0, 8.0);
    assert_eq!(px(&c, 3, 3), red);
    assert_eq!(px(&c, 4, 4), Rgba::WHITE);
    assert_eq!(px(&c, 1, 1), Rgba::TRANSPARENT);

    // A pattern of a canvas is a snapshot.
    let mut src = Canvas2D::new(2, 2).unwrap();
    src.set_fill_style(red);
    src.fill_rect(0.0, 0.0, 2.0, 2.0);
    let snap = src.create_pattern_from_canvas("repeat").unwrap();
    src.clear_rect(0.0, 0.0, 2.0, 2.0);
    let mut c = Canvas2D::new(4, 4).unwrap();
    c.set_fill_style(snap);
    c.fill_rect(0.0, 0.0, 4.0, 4.0);
    assert_eq!(px(&c, 3, 3), red);
}

// ============================================================================
// Conic gradients
// ============================================================================

#[test]
fn conic_gradients_go_clockwise_from_the_start_angle() {
    let mut c = Canvas2D::new(100, 100).unwrap();
    let mut g = c.create_conic_gradient(0.0, 50.0, 50.0).unwrap();
    g.add_color_stop(0.0, Rgba::rgb(255, 0, 0)).unwrap();
    g.add_color_stop(1.0, Rgba::rgb(0, 0, 255)).unwrap();
    c.set_fill_style(g);
    c.fill_rect(0.0, 0.0, 100.0, 100.0);
    // Just below the positive x axis: t near 0. Below the centre: a quarter
    // turn clockwise (y is down). Left: half. Above: three quarters.
    near(px(&c, 90, 50), Rgba::rgb(255, 0, 0), 2, "east");
    near(px(&c, 50, 90), Rgba::rgb(191, 0, 64), 3, "south");
    near(px(&c, 10, 50), Rgba::rgb(128, 0, 128), 3, "west");
    near(px(&c, 50, 10), Rgba::rgb(64, 0, 191), 3, "north");

    let mut c = Canvas2D::new(100, 100).unwrap();
    let mut g = c.create_conic_gradient(FRAC_PI_2, 50.0, 50.0).unwrap();
    g.add_color_stop(0.0, Rgba::rgb(255, 0, 0)).unwrap();
    g.add_color_stop(0.5, Rgba::rgb(0, 255, 0)).unwrap();
    g.add_color_stop(1.0, Rgba::rgb(0, 0, 255)).unwrap();
    c.set_fill_style(g);
    c.fill_rect(0.0, 0.0, 100.0, 100.0);
    // Just clockwise of south (towards the west), not across the seam.
    near(px(&c, 48, 99), Rgba::rgb(255, 0, 0), 4, "start at south");
    near(px(&c, 49, 5), Rgba::rgb(0, 255, 0), 4, "half turn at north");

    assert_eq!(
        c.create_conic_gradient(f64::NAN, 0.0, 0.0).unwrap_err(),
        CanvasError::InvalidArgument
    );
    // No stops paints nothing.
    let mut c = Canvas2D::new(4, 4).unwrap();
    c.set_fill_style(c.create_conic_gradient(0.0, 2.0, 2.0).unwrap());
    c.fill_rect(0.0, 0.0, 4.0, 4.0);
    assert_eq!(px(&c, 1, 1), Rgba::TRANSPARENT);
}

// ============================================================================
// Image smoothing
// ============================================================================

#[test]
fn image_smoothing_picks_nearest_bilinear_or_averaged() {
    let mut img = ImageData::new(2, 1).unwrap();
    img.set_pixel(0, 0, Rgba::BLACK);
    img.set_pixel(1, 0, Rgba::WHITE);

    let mut c = Canvas2D::new(20, 1).unwrap();
    assert!(c.image_smoothing_enabled());
    c.draw_image_scaled(&img, 0.0, 0.0, 20.0, 1.0);
    let mid = px(&c, 10, 0);
    assert!(mid.r > 100 && mid.r < 200, "bilinear blends: {mid:?}");

    let mut c = Canvas2D::new(20, 1).unwrap();
    c.set_image_smoothing_enabled(false);
    c.draw_image_scaled(&img, 0.0, 0.0, 20.0, 1.0);
    assert_eq!(px(&c, 9, 0), Rgba::BLACK);
    assert_eq!(px(&c, 10, 0), Rgba::WHITE);

    // Shrinking 8 pixels to 1: low quality takes one bilinear tap at the
    // centre (two white pixels); high averages four taps across the source.
    let mut strip = ImageData::new(8, 1).unwrap();
    for x in 0..8 {
        strip.set_pixel(x, 0, if x < 3 { Rgba::BLACK } else { Rgba::WHITE });
    }
    let mut low = Canvas2D::new(1, 1).unwrap();
    low.draw_image_scaled(&strip, 0.0, 0.0, 1.0, 1.0);
    assert_eq!(px(&low, 0, 0), Rgba::WHITE);
    let mut high = Canvas2D::new(1, 1).unwrap();
    high.set_image_smoothing_quality(ImageSmoothingQuality::High);
    assert_eq!(high.image_smoothing_quality().as_str(), "high");
    high.draw_image_scaled(&strip, 0.0, 0.0, 1.0, 1.0);
    near(px(&high, 0, 0), Rgba::rgb(159, 159, 159), 2, "high");
    let mut medium = Canvas2D::new(1, 1).unwrap();
    medium.set_image_smoothing_quality(ImageSmoothingQuality::Medium);
    medium.draw_image_scaled(&strip, 0.0, 0.0, 1.0, 1.0);
    // Two taps at source x 2 and 6: black (pixels 1 and 2) and white.
    near(px(&medium, 0, 0), Rgba::rgb(128, 128, 128), 2, "medium");

    // Upscaling is the same at every quality.
    let mut a = Canvas2D::new(20, 1).unwrap();
    a.set_image_smoothing_quality(ImageSmoothingQuality::High);
    a.draw_image_scaled(&img, 0.0, 0.0, 20.0, 1.0);
    assert_eq!(px(&a, 10, 0), mid);
}

// ============================================================================
// Filters
// ============================================================================

fn filtered_square(filter: &str) -> Canvas2D {
    let mut c = Canvas2D::new(40, 40).unwrap();
    assert!(c.set_filter(filter), "{filter}");
    c.set_fill_style(Rgba::rgb(255, 0, 0));
    c.fill_rect(10.0, 10.0, 10.0, 10.0);
    c
}

#[test]
fn colour_filters_change_the_drawn_pixels() {
    let cases = [
        ("invert(1)", Rgba::rgb(0, 255, 255)),
        ("invert(100%)", Rgba::rgb(0, 255, 255)),
        ("grayscale(1)", Rgba::rgb(54, 54, 54)),
        ("brightness(0.5)", Rgba::rgb(128, 0, 0)),
        ("brightness(50%) invert(1)", Rgba::rgb(127, 255, 255)),
        ("contrast(0)", Rgba::rgb(128, 128, 128)),
        ("opacity(0.5)", Rgba::new(255, 0, 0, 128)),
        ("sepia(1)", Rgba::rgb(100, 89, 69)),
        ("saturate(0)", Rgba::rgb(54, 54, 54)),
        ("hue-rotate(180deg)", Rgba::rgb(0, 109, 109)),
        ("none", Rgba::rgb(255, 0, 0)),
    ];
    for (filter, expect) in cases {
        let c = filtered_square(filter);
        near(px(&c, 15, 15), expect, 1, filter);
        assert_eq!(px(&c, 5, 5), Rgba::TRANSPARENT, "{filter} outside");
    }
}

#[test]
fn blur_and_drop_shadow_reach_outside_the_shape() {
    let c = filtered_square("blur(2px)");
    // 5.5px (2.75 sigma) from each edge, the middle is all but opaque.
    assert!(px(&c, 15, 15).a > 240, "the middle stays nearly opaque");
    let edge = px(&c, 10, 15).a;
    assert!(edge > 90 && edge < 170, "the edge is half covered: {edge}");
    assert!(px(&c, 8, 15).a > 0, "blur spreads out");
    assert_eq!(px(&c, 2, 15).a, 0, "but not far");

    let c = filtered_square("drop-shadow(5px 5px 0 blue)");
    assert_eq!(px(&c, 15, 15), Rgba::rgb(255, 0, 0));
    assert_eq!(px(&c, 22, 22), Rgba::rgb(0, 0, 255));
    assert_eq!(px(&c, 12, 22), Rgba::TRANSPARENT);
    let c = filtered_square("drop-shadow(-3px 0px)");
    assert_eq!(px(&c, 8, 15), Rgba::BLACK, "black by default");

    // globalAlpha applies after the filter (HTML drawing model step 6): the
    // square covers its own shadow first, then both are halved.
    let mut c = Canvas2D::new(40, 40).unwrap();
    c.set_global_alpha(0.5);
    assert!(c.set_filter("drop-shadow(2px 2px 0 blue)"));
    c.set_fill_style(Rgba::rgb(255, 0, 0));
    c.fill_rect(10.0, 10.0, 10.0, 10.0);
    near(px(&c, 15, 15), Rgba::new(255, 0, 0, 128), 1, "square");
    near(px(&c, 21, 21), Rgba::new(0, 0, 255, 128), 1, "shadow");
}

#[test]
fn filters_work_with_shadows_clips_images_and_the_state_stack() {
    // The canvas shadow is cast by the filtered shape.
    let mut c = Canvas2D::new(40, 40).unwrap();
    assert!(c.set_filter("invert(1)"));
    c.set_shadow_color(Rgba::rgb(0, 0, 255));
    c.set_shadow_offset_x(15.0);
    c.set_fill_style(Rgba::rgb(255, 0, 0));
    c.fill_rect(5.0, 5.0, 10.0, 10.0);
    assert_eq!(px(&c, 10, 10), Rgba::rgb(0, 255, 255));
    assert_eq!(px(&c, 25, 10), Rgba::rgb(0, 0, 255));

    // Clipped.
    let mut c = Canvas2D::new(40, 40).unwrap();
    c.rect(0.0, 0.0, 15.0, 40.0);
    c.clip(feather_canvas::FillRule::NonZero);
    assert!(c.set_filter("blur(1px)"));
    c.set_fill_style(Rgba::rgb(255, 0, 0));
    c.fill_rect(10.0, 10.0, 10.0, 10.0);
    assert!(px(&c, 12, 15).a > 200);
    assert_eq!(px(&c, 17, 15), Rgba::TRANSPARENT);

    // drawImage is filtered too.
    let mut img = ImageData::new(4, 4).unwrap();
    for y in 0..4 {
        for x in 0..4 {
            img.set_pixel(x, y, Rgba::rgb(0, 0, 255));
        }
    }
    let mut c = Canvas2D::new(10, 10).unwrap();
    assert!(c.set_filter("invert(1)"));
    c.draw_image_at(&img, 2.0, 2.0);
    assert_eq!(px(&c, 3, 3), Rgba::rgb(255, 255, 0));

    // copy clears outside the filtered shape.
    let mut c = Canvas2D::new(40, 40).unwrap();
    c.set_fill_style(Rgba::rgb(0, 255, 0));
    c.fill_rect(0.0, 0.0, 40.0, 40.0);
    c.set_global_composite_operation(CompositeOperation::Copy);
    assert!(c.set_filter("opacity(1)"));
    c.set_fill_style(Rgba::rgb(255, 0, 0));
    c.fill_rect(10.0, 10.0, 10.0, 10.0);
    assert_eq!(px(&c, 15, 15), Rgba::rgb(255, 0, 0));
    assert_eq!(px(&c, 5, 5), Rgba::TRANSPARENT);

    // Getter, invalid values, save and restore.
    let mut c = Canvas2D::new(4, 4).unwrap();
    assert_eq!(c.filter(), "none");
    assert!(c.set_filter("blur(1px) invert(50%)"));
    assert_eq!(c.filter(), "blur(1px) invert(50%)");
    assert!(!c.set_filter("blur(-1px)"));
    assert!(!c.set_filter("url(#svg)"));
    assert_eq!(c.filter(), "blur(1px) invert(50%)");
    c.save();
    assert!(c.set_filter("none"));
    c.restore();
    assert_eq!(c.filter(), "blur(1px) invert(50%)");
}

// ============================================================================
// reset(), context attributes, isPointInStroke
// ============================================================================

#[test]
fn reset_restores_every_default() {
    let mut c = Canvas2D::new(10, 10).unwrap();
    c.set_fill_style(Rgba::rgb(255, 0, 0));
    c.fill_rect(0.0, 0.0, 10.0, 10.0);
    c.save();
    c.translate(5.0, 5.0);
    c.set_global_alpha(0.5);
    assert!(c.set_font("bold 30px serif"));
    c.set_text_align(TextAlign::Center);
    assert!(c.set_filter("blur(2px)"));
    assert!(c.set_letter_spacing("3px"));
    c.set_image_smoothing_enabled(false);
    c.rect(0.0, 0.0, 2.0, 2.0);
    c.clip(feather_canvas::FillRule::NonZero);
    c.move_to(1.0, 1.0);
    c.line_to(5.0, 5.0);

    c.reset();
    assert_eq!(px(&c, 5, 5), Rgba::TRANSPARENT);
    assert_eq!(c.save_depth(), 0);
    assert_eq!(c.get_transform(), [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
    assert_eq!(c.global_alpha(), 1.0);
    assert_eq!(c.font(), "10px sans-serif");
    assert_eq!(c.text_align(), TextAlign::Start);
    assert_eq!(c.filter(), "none");
    assert_eq!(c.letter_spacing(), "0px");
    assert!(c.image_smoothing_enabled());
    assert!(!c.is_point_in_path(3.0, 3.0, feather_canvas::FillRule::NonZero));
    // No clip any more, and the default black fill.
    c.fill_rect(0.0, 0.0, 10.0, 10.0);
    assert_eq!(px(&c, 8, 8), Rgba::BLACK);
}

#[test]
fn context_attributes_and_opaque_canvases() {
    let c = Canvas2D::new(4, 4).unwrap();
    let a = c.get_context_attributes();
    assert!(a.alpha && !a.desynchronized && !a.will_read_frequently);
    assert_eq!(a.color_space.as_str(), "srgb");

    let attrs = ContextAttributes {
        alpha: false,
        will_read_frequently: true,
        color_space: ColorSpace::DisplayP3,
        ..ContextAttributes::default()
    };
    let mut c = Canvas2D::with_attributes(4, 4, attrs).unwrap();
    assert_eq!(c.get_context_attributes(), attrs);
    assert_eq!(px(&c, 0, 0), Rgba::BLACK, "starts opaque black");
    c.set_fill_style(Rgba::new(255, 0, 0, 128));
    c.fill_rect(0.0, 0.0, 4.0, 4.0);
    near(
        px(&c, 1, 1),
        Rgba::rgb(128, 0, 0),
        1,
        "composited onto black",
    );
    c.clear_rect(0.0, 0.0, 2.0, 2.0);
    assert_eq!(px(&c, 0, 0), Rgba::BLACK, "cleared to opaque black");
    let mut img = ImageData::new(1, 1).unwrap();
    img.set_pixel(0, 0, Rgba::new(0, 0, 255, 0));
    c.put_image_data(&img, 3, 3);
    assert_eq!(px(&c, 3, 3).a, 255);
    c.reset();
    assert_eq!(px(&c, 2, 2), Rgba::BLACK);
}

#[test]
fn is_point_in_stroke_follows_line_styles_and_transform() {
    let mut c = Canvas2D::new(100, 100).unwrap();
    c.move_to(10.0, 10.0);
    c.line_to(90.0, 10.0);
    c.set_line_width(4.0);
    assert!(c.is_point_in_stroke(50.0, 11.0));
    assert!(c.is_point_in_stroke(50.0, 12.0), "the edge counts");
    assert!(!c.is_point_in_stroke(50.0, 13.0));
    assert!(!c.is_point_in_stroke(9.0, 10.0), "butt cap");
    c.set_line_cap(LineCap::Square);
    assert!(c.is_point_in_stroke(9.0, 10.0), "square cap");
    assert!(!c.is_point_in_stroke(f64::NAN, 10.0));
    // Dashes leave gaps.
    c.set_line_dash(&[10.0, 10.0]);
    c.set_line_cap(LineCap::Butt);
    assert!(c.is_point_in_stroke(15.0, 10.0));
    assert!(!c.is_point_in_stroke(25.0, 10.0));
    c.set_line_dash(&[]);

    // lineWidth is in user space at the time of the call.
    let mut c = Canvas2D::new(100, 100).unwrap();
    let mut path = Path2D::new();
    path.move_to(10.0, 10.0);
    path.line_to(40.0, 10.0);
    c.scale(2.0, 2.0);
    c.set_line_width(4.0);
    assert!(c.is_point_in_stroke_2d(&path, 50.0, 23.0));
    assert!(!c.is_point_in_stroke_2d(&path, 50.0, 25.0));
    assert!(!c.is_point_in_stroke_2d(&path, 90.0, 20.0), "past the end");
}

// ============================================================================
// Text, against Ahem
// ============================================================================

#[test]
fn measure_text_gives_ahem_boxes() {
    let mut c = ahem_canvas(10, 10);
    let m = c.measure_text("XXXX");
    approx(m.width, 80.0, "width");
    approx(m.actual_bounding_box_left, 0.0, "left");
    approx(m.actual_bounding_box_right, 80.0, "right");
    approx(m.actual_bounding_box_ascent, 16.0, "ascent");
    approx(m.actual_bounding_box_descent, 4.0, "descent");
    approx(m.font_bounding_box_ascent, 16.0, "font ascent");
    approx(m.font_bounding_box_descent, 4.0, "font descent");
    approx(m.em_height_ascent, 16.0, "em ascent");
    approx(m.em_height_descent, 4.0, "em descent");
    approx(m.hanging_baseline, 12.8, "hanging");
    approx(m.alphabetic_baseline, 0.0, "alphabetic");
    approx(m.ideographic_baseline, -4.0, "ideographic");

    // 'p' is the part of the box below the baseline.
    let p = c.measure_text("p");
    approx(p.actual_bounding_box_ascent, 0.0, "p ascent");
    approx(p.actual_bounding_box_descent, 4.0, "p descent");

    // A space has width and no ink.
    let s = c.measure_text(" ");
    approx(s.width, 20.0, "space");
    approx(s.actual_bounding_box_right, 0.0, "space ink");

    c.set_text_align(TextAlign::Center);
    let m = c.measure_text("XXXX");
    approx(m.actual_bounding_box_left, 40.0, "center left");
    approx(m.actual_bounding_box_right, 40.0, "center right");
    c.set_text_align(TextAlign::Right);
    let m = c.measure_text("XXXX");
    approx(m.actual_bounding_box_left, 80.0, "right left");
    approx(m.actual_bounding_box_right, 0.0, "right right");
    c.set_text_align(TextAlign::End);
    c.set_direction(Direction::Rtl);
    approx(
        c.measure_text("XXXX").actual_bounding_box_left,
        0.0,
        "rtl end is left",
    );
    c.set_direction(Direction::Ltr);
    c.set_text_align(TextAlign::Start);

    let baselines = [
        (TextBaseline::Top, 0.0, 20.0, -16.0),
        (TextBaseline::Bottom, 20.0, 0.0, 4.0),
        (TextBaseline::Middle, 10.0, 10.0, -6.0),
        (TextBaseline::Ideographic, 20.0, 0.0, 4.0),
        (TextBaseline::Hanging, 3.2, 16.8, -12.8),
        (TextBaseline::Alphabetic, 16.0, 4.0, 0.0),
    ];
    for (baseline, ascent, descent, alphabetic) in baselines {
        c.set_text_baseline(baseline);
        let m = c.measure_text("X");
        let label = baseline.as_str();
        approx(m.actual_bounding_box_ascent, ascent, label);
        approx(m.actual_bounding_box_descent, descent, label);
        approx(m.em_height_ascent, ascent, label);
        approx(m.alphabetic_baseline, alphabetic, label);
    }
}

#[test]
fn spacing_attributes_widen_the_run() {
    let mut c = ahem_canvas(10, 10);
    assert_eq!(c.letter_spacing(), "0px");
    assert!(c.set_letter_spacing("5px"));
    assert_eq!(c.letter_spacing(), "5px");
    approx(c.measure_text("XX").width, 50.0, "letter spacing");
    assert!(c.set_letter_spacing("0.5em"));
    assert_eq!(c.letter_spacing(), "0.5em");
    approx(c.measure_text("XX").width, 60.0, "em letter spacing");
    assert!(!c.set_letter_spacing("5"));
    assert!(!c.set_letter_spacing("10%"));
    assert_eq!(c.letter_spacing(), "0.5em");
    assert!(c.set_letter_spacing("0"));
    assert_eq!(c.letter_spacing(), "0px");

    assert!(c.set_word_spacing("10px"));
    assert_eq!(c.word_spacing(), "10px");
    approx(c.measure_text("X X").width, 70.0, "word spacing");
    approx(
        c.measure_text("XXX").width,
        60.0,
        "no spaces, no word spacing",
    );

    // Tabs and newlines are spaces.
    assert!(c.set_word_spacing("0px"));
    approx(c.measure_text("X\tX\nX").width, 100.0, "whitespace");
}

#[test]
fn fill_text_draws_ahem_boxes_exactly() {
    let green = Rgba::rgb(0, 128, 0);
    let mut c = ahem_canvas(100, 60);
    c.set_fill_style(green);
    c.fill_text("X", 10.0, 30.0, None);
    // The em box: x 10..30, y 14..34.
    for (x, y) in [(10, 14), (29, 14), (10, 33), (29, 33), (20, 20)] {
        assert_eq!(px(&c, x, y), green, "inside ({x}, {y})");
    }
    for (x, y) in [(9, 20), (30, 20), (20, 13), (20, 34)] {
        assert_eq!(px(&c, x, y), Rgba::TRANSPARENT, "outside ({x}, {y})");
    }

    // Alignment and baselines move the box.
    let mut c = ahem_canvas(100, 60);
    c.set_text_align(TextAlign::Center);
    c.set_text_baseline(TextBaseline::Top);
    c.fill_text("X", 50.0, 10.0, None);
    assert_eq!(px(&c, 40, 10), Rgba::BLACK);
    assert_eq!(px(&c, 59, 29), Rgba::BLACK);
    assert_eq!(px(&c, 39, 10), Rgba::TRANSPARENT);
    assert_eq!(px(&c, 60, 10), Rgba::TRANSPARENT);
    assert_eq!(px(&c, 50, 30), Rgba::TRANSPARENT);

    // Right to left, start is the right edge.
    let mut c = ahem_canvas(100, 60);
    c.set_direction(Direction::Rtl);
    c.fill_text("X", 50.0, 30.0, None);
    assert_eq!(px(&c, 30, 20), Rgba::BLACK);
    assert_eq!(px(&c, 49, 20), Rgba::BLACK);
    assert_eq!(px(&c, 50, 20), Rgba::TRANSPARENT);
    // inherit follows the element.
    let mut c = ahem_canvas(100, 60);
    c.set_element_direction_rtl(true);
    assert_eq!(c.direction(), Direction::Inherit);
    c.fill_text("X", 50.0, 30.0, None);
    assert_eq!(px(&c, 30, 20), Rgba::BLACK);

    // maxWidth squeezes; 0 and NaN draw nothing.
    let mut c = ahem_canvas(100, 60);
    c.fill_text("XXXX", 0.0, 30.0, Some(40.0));
    assert_eq!(px(&c, 39, 20), Rgba::BLACK);
    assert_eq!(px(&c, 40, 20), Rgba::TRANSPARENT);
    c.fill_text("X", 60.0, 30.0, Some(0.0));
    c.fill_text("X", 60.0, 30.0, Some(f64::NAN));
    c.fill_text("X", 60.0, 30.0, Some(-1.0));
    c.fill_text("X", f64::INFINITY, 30.0, None);
    assert_eq!(px(&c, 70, 20), Rgba::TRANSPARENT);
    c.fill_text("X", 60.0, 30.0, Some(f64::INFINITY));
    assert_eq!(px(&c, 70, 20), Rgba::BLACK);
}

#[test]
fn text_is_transformed_clipped_shadowed_and_stroked_like_paths() {
    // Scaled by two.
    let mut c = ahem_canvas(100, 100);
    c.scale(2.0, 2.0);
    c.fill_text("X", 10.0, 30.0, None);
    assert_eq!(px(&c, 20, 28), Rgba::BLACK);
    assert_eq!(px(&c, 59, 67), Rgba::BLACK);
    assert_eq!(px(&c, 60, 50), Rgba::TRANSPARENT);
    assert_eq!(px(&c, 19, 50), Rgba::TRANSPARENT);

    // Shadow.
    let mut c = ahem_canvas(100, 100);
    c.set_shadow_color(Rgba::rgb(255, 0, 0));
    c.set_shadow_offset_x(5.0);
    c.set_shadow_offset_y(5.0);
    c.fill_text("X", 10.0, 30.0, None);
    assert_eq!(px(&c, 20, 20), Rgba::BLACK);
    assert_eq!(px(&c, 32, 36), Rgba::rgb(255, 0, 0));

    // Clip.
    let mut c = ahem_canvas(100, 100);
    c.rect(0.0, 0.0, 20.0, 100.0);
    c.clip(feather_canvas::FillRule::NonZero);
    c.fill_text("X", 10.0, 30.0, None);
    assert_eq!(px(&c, 15, 20), Rgba::BLACK);
    assert_eq!(px(&c, 25, 20), Rgba::TRANSPARENT);

    // Stroke: a band around the box edge, nothing in the middle.
    let mut c = ahem_canvas(100, 100);
    c.set_line_width(2.0);
    c.set_stroke_style(Rgba::rgb(0, 0, 255));
    c.stroke_text("X", 10.0, 30.0, None);
    assert_eq!(px(&c, 9, 20), Rgba::rgb(0, 0, 255));
    assert_eq!(px(&c, 10, 20), Rgba::rgb(0, 0, 255));
    assert_eq!(px(&c, 20, 24), Rgba::TRANSPARENT);
    assert_eq!(px(&c, 7, 20), Rgba::TRANSPARENT);

    // fillText leaves the current path alone.
    let mut c = ahem_canvas(100, 100);
    c.rect(0.0, 0.0, 5.0, 5.0);
    c.fill_text("X", 10.0, 30.0, None);
    assert!(c.is_point_in_path(2.0, 2.0, feather_canvas::FillRule::NonZero));
    assert!(!c.is_point_in_path(20.0, 20.0, feather_canvas::FillRule::NonZero));

    // Gradient fill on text.
    let mut c = ahem_canvas(100, 100);
    let mut g = c.create_linear_gradient(10.0, 0.0, 30.0, 0.0).unwrap();
    g.add_color_stop(0.0, Rgba::rgb(255, 0, 0)).unwrap();
    g.add_color_stop(1.0, Rgba::rgb(0, 0, 255)).unwrap();
    c.set_fill_style(g);
    c.fill_text("X", 10.0, 30.0, None);
    assert!(px(&c, 11, 20).r > 200);
    assert!(px(&c, 28, 20).b > 200);
}

#[test]
fn font_attribute_parses_and_serialises() {
    let mut c = Canvas2D::new(10, 10).unwrap();
    assert_eq!(c.font(), "10px sans-serif");
    assert!(c.set_font("italic bold 12px/30px Georgia, serif"));
    assert_eq!(c.font(), "italic bold 12px Georgia, serif");
    assert!(!c.set_font("bogus"));
    assert!(!c.set_font("inherit"));
    assert!(!c.set_font("12px"));
    assert_eq!(c.font(), "italic bold 12px Georgia, serif");
    assert!(c.set_font("small-caps condensed 2em \"Times New Roman\""));
    assert_eq!(c.font(), "small-caps condensed 20px \"Times New Roman\"");
    assert_eq!(c.font_stretch(), FontStretch::Condensed);
    assert_eq!(c.font_variant_caps(), FontVariantCaps::SmallCaps);
    assert_eq!(c.font_value().size, 20.0);

    // The other text attributes, through save and restore.
    c.set_font_kerning(FontKerning::None);
    c.set_text_rendering(TextRendering::OptimizeSpeed);
    c.set_text_align(TextAlign::Right);
    c.set_text_baseline(TextBaseline::Middle);
    c.set_direction(Direction::Rtl);
    assert!(c.set_letter_spacing("2px"));
    c.save();
    assert!(c.set_font("30px serif"));
    c.set_font_kerning(FontKerning::Normal);
    c.set_text_rendering(TextRendering::Auto);
    c.set_text_align(TextAlign::Left);
    c.set_text_baseline(TextBaseline::Top);
    c.set_direction(Direction::Ltr);
    assert!(c.set_letter_spacing("0px"));
    c.restore();
    assert_eq!(c.font(), "small-caps condensed 20px \"Times New Roman\"");
    assert_eq!(c.font_kerning().as_str(), "none");
    assert_eq!(c.text_rendering().as_str(), "optimizeSpeed");
    assert_eq!(c.text_align().as_str(), "right");
    assert_eq!(c.text_baseline().as_str(), "middle");
    assert_eq!(c.direction().as_str(), "rtl");
    assert_eq!(c.letter_spacing(), "2px");
    assert_eq!(TextAlign::from_css_str("CENTER"), None);
    assert_eq!(
        FontStretch::from_css_str("ultra-expanded"),
        Some(FontStretch::UltraExpanded)
    );
}

#[test]
fn kerning_stretch_and_rendering_change_installed_fonts() {
    let mut c = Canvas2D::new(10, 10).unwrap();
    assert!(c.set_font("40px \"Times New Roman\""));
    let kerned = c.measure_text("AVAVAV").width;
    c.set_font_kerning(FontKerning::None);
    let plain = c.measure_text("AVAVAV").width;
    assert!(plain > kerned + 1.0, "kerned {kerned}, not {plain}");
    c.set_font_kerning(FontKerning::Auto);
    c.set_text_rendering(TextRendering::OptimizeSpeed);
    approx(
        c.measure_text("AVAVAV").width,
        plain,
        "optimizeSpeed has no kerning",
    );

    let mut c = Canvas2D::new(10, 10).unwrap();
    assert!(c.set_font("40px Bahnschrift"));
    let normal = c.measure_text("Stretch").width;
    c.set_font_stretch(FontStretch::Condensed);
    let condensed = c.measure_text("Stretch").width;
    assert!(condensed < normal - 5.0, "{normal} {condensed}");
}

#[test]
fn text_without_ahem_and_hostile_text_never_panic() {
    let mut c = Canvas2D::new(200, 50).unwrap();
    assert!(c.set_font("16px sans-serif"));
    let m = c.measure_text("Hello, world");
    assert!(m.width > 50.0 && m.width < 150.0);
    assert!(m.actual_bounding_box_ascent > 8.0);
    c.fill_text(
        "Hello \u{4F60}\u{597D} \u{5E9}\u{5DC}\u{5D5}\u{5DD} \u{1F600}",
        5.0,
        30.0,
        None,
    );
    let inked = (0..200)
        .flat_map(|x| (0..50).map(move |y| (x, y)))
        .filter(|&(x, y)| px(&c, x, y).a > 0)
        .count();
    assert!(inked > 100, "{inked}");

    // Over the cap: measured up to MAX_TEXT_CHARS characters.
    let mut c = ahem_canvas(10, 10);
    let long = "X".repeat(MAX_TEXT_CHARS + 100);
    approx(
        c.measure_text(&long).width,
        MAX_TEXT_CHARS as f64 * 20.0,
        "capped",
    );
    c.fill_text(&long, 0.0, 10.0, None);
    // Odd strings.
    for s in [
        "",
        "\0",
        "\u{FFFD}\u{FFFF}",
        "\u{202E}abc",
        "a\u{0301}\u{0301}\u{0301}",
    ] {
        c.fill_text(s, 1.0, 1.0, None);
        c.stroke_text(s, 1.0, 1.0, Some(1.0));
        let _ = c.measure_text(s);
    }
    // Odd fonts, filters and spacings.
    for f in [
        "0px Ahem",
        "10000px Ahem",
        "1e30px Ahem",
        "-0px a",
        "12px \u{0}",
        "12px ,,,",
    ] {
        let _ = c.set_font(f);
        c.fill_text("X", 1.0, 1.0, None);
        let _ = c.measure_text("X");
    }
    for f in [
        "blur(1e300px)",
        "drop-shadow(1e9px 1e9px 1e9px)",
        "hue-rotate(1e300turn)",
        "brightness(1e300)",
    ] {
        let _ = c.set_filter(f);
        c.fill_rect(0.0, 0.0, 10.0, 10.0);
    }
    for s in ["1e300px", "-1e300px", "1e300em"] {
        let _ = c.set_letter_spacing(s);
        let _ = c.measure_text("XX");
    }
}

//! Comprehensive pixel-probe, geometry, compositing, and hostile-input test suite
//! for `feather-canvas`.

use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, PI, TAU};

use feather_canvas::{
    Canvas2D, CanvasError, CompositeOperation, FillRule, ImageData, LineCap, LineJoin,
    LinearGradient, MAX_DIM, MAX_STATE_STACK, Path2D, RadialGradient, Rgba,
};

fn px(canvas: &Canvas2D, x: u32, y: u32) -> Rgba {
    canvas.pixel(x, y).expect("pixel coordinate in bounds")
}

fn assert_rgba_near(actual: Rgba, expected: Rgba, tol: u8, label: &str) {
    let dr = actual.r.abs_diff(expected.r);
    let dg = actual.g.abs_diff(expected.g);
    let db = actual.b.abs_diff(expected.b);
    let da = actual.a.abs_diff(expected.a);
    assert!(
        dr <= tol && dg <= tol && db <= tol && da <= tol,
        "{label}: expected {expected:?}, got {actual:?} (tol {tol})"
    );
}

// ============================================================================
// 1. Backing Buffer Lifecycle, CSS Color Helpers, Rects & Rotated/Scaled clear_rect
// ============================================================================

#[test]
fn fill_stroke_and_clear_rect_basic_and_transformed() {
    let mut ctx = Canvas2D::new(100, 100).unwrap();
    assert!(ctx.set_fill_style_css("#ff0000"));
    ctx.fill_rect(10.0, 10.0, 40.0, 30.0);

    assert_eq!(px(&ctx, 25, 25), Rgba::rgb(255, 0, 0));
    assert_eq!(px(&ctx, 5, 5), Rgba::TRANSPARENT);
    assert_eq!(px(&ctx, 55, 25), Rgba::TRANSPARENT);

    // Invalid CSS color is ignored per spec.
    assert!(!ctx.set_fill_style_css("not-a-color-xyz"));
    ctx.fill_rect(60.0, 10.0, 10.0, 10.0);
    assert_eq!(px(&ctx, 65, 15), Rgba::rgb(255, 0, 0));

    // Named CSS & rgb() colors via feather-css.
    assert!(ctx.set_stroke_style_css("rgb(0, 128, 255)"));
    ctx.set_line_width(4.0);
    ctx.stroke_rect(20.0, 60.0, 40.0, 20.0);
    // Top stroke edge at y=60 spans [58, 62), interior at (40, 70) stays transparent.
    assert_eq!(px(&ctx, 40, 60), Rgba::rgb(0, 128, 255));
    assert_eq!(px(&ctx, 40, 70), Rgba::TRANSPARENT);

    // Axis-aligned clear_rect.
    ctx.clear_rect(15.0, 15.0, 10.0, 10.0);
    assert_eq!(px(&ctx, 20, 20), Rgba::TRANSPARENT);
    assert_eq!(px(&ctx, 12, 12), Rgba::rgb(255, 0, 0));

    // Rotated & scaled clear_rect!
    let mut rot_ctx = Canvas2D::new(100, 100).unwrap();
    assert!(rot_ctx.set_fill_style_css("lime"));
    rot_ctx.fill_rect(0.0, 0.0, 100.0, 100.0);
    assert_eq!(px(&rot_ctx, 50, 50), Rgba::rgb(0, 255, 0));

    rot_ctx.save();
    rot_ctx.translate(50.0, 50.0);
    rot_ctx.rotate(FRAC_PI_4);
    rot_ctx.scale(2.0, 1.0);
    // Rotated 45deg and stretched 2x along local X => diagonal diamond spanning ~[-28, +28] along x=y.
    rot_ctx.clear_rect(-20.0, -10.0, 40.0, 20.0);
    rot_ctx.restore();

    // Center must be cleared to transparent black.
    assert_eq!(px(&rot_ctx, 50, 50), Rgba::TRANSPARENT);
    // Point along the stretched rotated X axis (+20, +20 from center => local (28.3/2=14.1, 0)) is cleared!
    assert_eq!(px(&rot_ctx, 70, 70), Rgba::TRANSPARENT);
    // Point along the narrow rotated Y axis (+20, -20 from center => local (0, -28.3)) is NOT cleared!
    assert_eq!(px(&rot_ctx, 70, 30), Rgba::rgb(0, 255, 0));
    // Corners untouched.
    assert_eq!(px(&rot_ctx, 5, 5), Rgba::rgb(0, 255, 0));

    // Clipped clear_rect must respect active clip mask.
    let mut clip_clear = Canvas2D::new(60, 60).unwrap();
    assert!(clip_clear.set_fill_style_css("blue"));
    clip_clear.fill_rect(0.0, 0.0, 60.0, 60.0);
    clip_clear.begin_path();
    clip_clear.rect(10.0, 10.0, 20.0, 20.0);
    clip_clear.clip(FillRule::NonZero);
    clip_clear.clear_rect(0.0, 0.0, 60.0, 60.0);
    assert_eq!(px(&clip_clear, 20, 20), Rgba::TRANSPARENT);
    assert_eq!(px(&clip_clear, 45, 45), Rgba::rgb(0, 0, 255));
}

#[test]
fn resize_resets_pixels_state_stack_and_path() {
    let mut ctx = Canvas2D::new(40, 40).unwrap();
    ctx.set_fill_style(Rgba::rgb(200, 100, 50));
    ctx.set_global_alpha(0.5);
    ctx.translate(10.0, 20.0);
    ctx.save();
    ctx.rect(0.0, 0.0, 10.0, 10.0);
    ctx.fill(FillRule::NonZero);
    assert_eq!(ctx.save_depth(), 1);
    assert!(ctx.is_point_in_path(15.0, 25.0, FillRule::NonZero));

    // Oversized resize fails cleanly without destroying existing canvas.
    assert_eq!(ctx.resize(MAX_DIM + 1, 10), Err(CanvasError::TooLarge));
    assert_eq!(ctx.width(), 40);
    assert_eq!(ctx.save_depth(), 1);

    // Valid resize clears pixels and resets all state.
    ctx.resize(20, 30).unwrap();
    assert_eq!(ctx.width(), 20);
    assert_eq!(ctx.height(), 30);
    assert_eq!(ctx.save_depth(), 0);
    assert_eq!(ctx.get_transform(), [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
    assert_eq!(ctx.global_alpha(), 1.0);
    assert!(!ctx.is_point_in_path(15.0, 25.0, FillRule::NonZero));
    assert_eq!(px(&ctx, 10, 10), Rgba::TRANSPARENT);
    assert_eq!(ctx.to_straight_rgba().len(), 20 * 30 * 4);
}

// ============================================================================
// 2. All Path Primitives, Path2D Reuse, & is_point_in_path (NonZero & EvenOdd)
// ============================================================================

#[test]
fn path_primitives_and_hit_testing() {
    let mut ctx = Canvas2D::new(120, 120).unwrap();

    // Circle via arc() + fill + hit test.
    ctx.begin_path();
    ctx.arc(60.0, 60.0, 30.0, 0.0, TAU, false).unwrap();
    assert!(ctx.is_point_in_path(60.0, 60.0, FillRule::NonZero));
    assert!(ctx.is_point_in_path(85.0, 60.0, FillRule::NonZero));
    assert!(!ctx.is_point_in_path(95.0, 60.0, FillRule::NonZero));

    // Verify is_point_in_path is in device coordinates unaffected by later transform!
    ctx.translate(500.0, 500.0);
    assert!(ctx.is_point_in_path(60.0, 60.0, FillRule::NonZero));
    assert!(!ctx.is_point_in_path(560.0, 560.0, FillRule::NonZero));
    ctx.reset_transform();

    ctx.set_fill_style(Rgba::rgb(255, 0, 0));
    ctx.fill(FillRule::NonZero);
    assert_eq!(px(&ctx, 60, 60), Rgba::rgb(255, 0, 0));
    assert_eq!(px(&ctx, 10, 10), Rgba::TRANSPARENT);

    // NonZero vs EvenOdd on concentric same-winding rectangles.
    ctx.begin_path();
    ctx.rect(10.0, 10.0, 80.0, 80.0);
    ctx.rect(30.0, 30.0, 40.0, 40.0);
    // Inside inner square: winding == 2 => NonZero is true, EvenOdd is false!
    assert!(ctx.is_point_in_path(50.0, 50.0, FillRule::NonZero));
    assert!(!ctx.is_point_in_path(50.0, 50.0, FillRule::EvenOdd));
    // Inside outer ring: winding == 1 => both true!
    assert!(ctx.is_point_in_path(20.0, 50.0, FillRule::NonZero));
    assert!(ctx.is_point_in_path(20.0, 50.0, FillRule::EvenOdd));

    // Fill with EvenOdd punches out a hole!
    let mut hole_ctx = Canvas2D::new(100, 100).unwrap();
    hole_ctx.set_fill_style(Rgba::rgb(0, 200, 0));
    hole_ctx.begin_path();
    hole_ctx.rect(10.0, 10.0, 80.0, 80.0);
    hole_ctx.rect(30.0, 30.0, 40.0, 40.0);
    hole_ctx.fill(FillRule::EvenOdd);
    assert_eq!(px(&hole_ctx, 20, 50), Rgba::rgb(0, 200, 0));
    assert_eq!(px(&hole_ctx, 50, 50), Rgba::TRANSPARENT);

    // Ellipse (rotated 90 deg so major axis is vertical!).
    let mut ell_ctx = Canvas2D::new(100, 100).unwrap();
    ell_ctx.set_fill_style(Rgba::rgb(0, 0, 255));
    ell_ctx.begin_path();
    ell_ctx
        .ellipse(50.0, 50.0, 30.0, 10.0, FRAC_PI_2, 0.0, TAU, false)
        .unwrap();
    ell_ctx.fill(FillRule::NonZero);
    assert_eq!(px(&ell_ctx, 50, 75), Rgba::rgb(0, 0, 255)); // vertical tip inside
    assert_eq!(px(&ell_ctx, 75, 50), Rgba::TRANSPARENT); // horizontal outside

    // arc_to rounds a sharp corner.
    let mut at_ctx = Canvas2D::new(100, 100).unwrap();
    at_ctx.set_fill_style(Rgba::rgb(255, 255, 0));
    at_ctx.begin_path();
    at_ctx.move_to(10.0, 10.0);
    at_ctx.arc_to(90.0, 10.0, 90.0, 90.0, 30.0).unwrap();
    at_ctx.line_to(90.0, 90.0);
    at_ctx.line_to(10.0, 90.0);
    at_ctx.close_path();
    at_ctx.fill(FillRule::NonZero);
    // Very tip of top-right corner (88, 12) is cut away by r=30 arc!
    assert_eq!(px(&at_ctx, 88, 12), Rgba::TRANSPARENT);
    // Inside center is filled!
    assert_eq!(px(&at_ctx, 50, 50), Rgba::rgb(255, 255, 0));

    // Quadratic & cubic Bezier curves.
    let mut bz_ctx = Canvas2D::new(100, 100).unwrap();
    bz_ctx.set_fill_style(Rgba::rgb(255, 0, 255));
    bz_ctx.begin_path();
    bz_ctx.move_to(10.0, 50.0);
    bz_ctx.quadratic_curve_to(50.0, 0.0, 90.0, 50.0);
    bz_ctx.bezier_curve_to(90.0, 90.0, 10.0, 90.0, 10.0, 50.0);
    bz_ctx.close_path();
    bz_ctx.fill(FillRule::NonZero);
    assert_eq!(px(&bz_ctx, 50, 50), Rgba::rgb(255, 0, 255));
    assert_eq!(px(&bz_ctx, 50, 30), Rgba::rgb(255, 0, 255));
    assert_eq!(px(&bz_ctx, 5, 5), Rgba::TRANSPARENT);

    // round_rect with oversized radii triggers CSS proportional clamping!
    let mut rr_ctx = Canvas2D::new(100, 100).unwrap();
    rr_ctx.set_fill_style(Rgba::rgb(0, 255, 255));
    rr_ctx.begin_path();
    // 60x40 rect with radii [50, 50, 50, 50] clamps proportionally to 20px corners!
    rr_ctx
        .round_rect(20.0, 30.0, 60.0, 40.0, [50.0, 50.0, 50.0, 50.0])
        .unwrap();
    rr_ctx.fill(FillRule::NonZero);
    assert_eq!(px(&rr_ctx, 50, 50), Rgba::rgb(0, 255, 255));
    // Extreme top-left corner (21, 31) is rounded off.
    assert_eq!(px(&rr_ctx, 21, 31), Rgba::TRANSPARENT);
    // Point near middle of top edge (50, 32) is filled.
    assert_eq!(px(&rr_ctx, 50, 32), Rgba::rgb(0, 255, 255));

    // Reusable Path2D + add_path with transform.
    let mut p1 = Path2D::new();
    p1.rect(0.0, 0.0, 10.0, 10.0);
    let mut p2 = Path2D::new();
    p2.add_path(&p1, Some([1.0, 0.0, 0.0, 1.0, 20.0, 30.0]));
    assert!(p2.is_point_in_path(25.0, 35.0, FillRule::NonZero));
    assert!(!p2.is_point_in_path(5.0, 5.0, FillRule::NonZero));

    let mut p2d_ctx = Canvas2D::new(50, 50).unwrap();
    p2d_ctx.set_fill_style(Rgba::rgb(10, 20, 30));
    p2d_ctx.fill_path(&p2, FillRule::NonZero);
    assert_eq!(px(&p2d_ctx, 25, 35), Rgba::rgb(10, 20, 30));
    assert_eq!(px(&p2d_ctx, 5, 5), Rgba::TRANSPARENT);
}

// ============================================================================
// 3. save/restore State & Nested clip() Intersection
// ============================================================================

#[test]
fn save_restore_and_nested_clip_intersection() {
    let mut ctx = Canvas2D::new(100, 100).unwrap();

    // restore() on empty stack is a safe no-op.
    ctx.restore();
    assert_eq!(ctx.save_depth(), 0);

    ctx.set_fill_style(Rgba::rgb(255, 0, 0));
    ctx.save();
    assert_eq!(ctx.save_depth(), 1);

    // Clip 1: [10..70, 10..70]
    ctx.begin_path();
    ctx.rect(10.0, 10.0, 60.0, 60.0);
    ctx.clip(FillRule::NonZero);

    ctx.save();
    // Clip 2 intersected with Clip 1 => [40..70, 40..70]
    ctx.begin_path();
    ctx.rect(40.0, 40.0, 50.0, 50.0);
    ctx.clip(FillRule::NonZero);
    ctx.set_fill_style(Rgba::rgb(0, 255, 0));
    ctx.fill_rect(0.0, 0.0, 100.0, 100.0);

    // Only intersection [40..70, 40..70] received green!
    assert_eq!(px(&ctx, 55, 55), Rgba::rgb(0, 255, 0));
    assert_eq!(px(&ctx, 25, 25), Rgba::TRANSPARENT);
    assert_eq!(px(&ctx, 80, 80), Rgba::TRANSPARENT);

    // Restore back to Clip 1 ([10..70, 10..70]) and red fill_style.
    ctx.restore();
    ctx.fill_rect(15.0, 15.0, 15.0, 15.0);
    ctx.fill_rect(80.0, 80.0, 15.0, 15.0); // still outside Clip 1!
    assert_eq!(px(&ctx, 20, 20), Rgba::rgb(255, 0, 0));
    assert_eq!(px(&ctx, 85, 85), Rgba::TRANSPARENT);

    // Restore back to unclipped state.
    ctx.restore();
    assert_eq!(ctx.save_depth(), 0);
    ctx.set_fill_style(Rgba::rgb(0, 0, 255));
    ctx.fill_rect(80.0, 80.0, 15.0, 15.0);
    assert_eq!(px(&ctx, 85, 85), Rgba::rgb(0, 0, 255));
}

// ============================================================================
// 4. LinearGradient & RadialGradient Color Interpolation
// ============================================================================

#[test]
fn linear_and_radial_gradients() {
    // Linear gradient: horizontal red -> blue across x in [0, 100].
    let mut ctx = Canvas2D::new(100, 20).unwrap();
    let mut lg = LinearGradient::new(0.0, 0.0, 100.0, 0.0).unwrap();
    // Add out of order to verify stable sorting.
    lg.add_color_stop_css(1.0, "#0000ff").unwrap();
    lg.add_color_stop_css(0.0, "#ff0000").unwrap();
    ctx.set_fill_style(lg);
    ctx.fill_rect(0.0, 0.0, 100.0, 20.0);

    assert_rgba_near(px(&ctx, 0, 10), Rgba::rgb(254, 0, 1), 3, "linear start");
    assert_rgba_near(px(&ctx, 50, 10), Rgba::rgb(127, 0, 128), 3, "linear mid");
    assert_rgba_near(px(&ctx, 99, 10), Rgba::rgb(1, 0, 254), 3, "linear end");

    // Stop offset outside [0, 1] returns IndexSize.
    let mut bad_lg = ctx.create_linear_gradient(0.0, 0.0, 10.0, 0.0).unwrap();
    assert_eq!(
        bad_lg.add_color_stop(1.5, Rgba::WHITE),
        Err(CanvasError::IndexSize)
    );
    assert_eq!(
        bad_lg.add_color_stop(-0.1, Rgba::WHITE),
        Err(CanvasError::IndexSize)
    );

    // Radial gradient: concentric (50, 50, r0=10) -> (50, 50, r1=50), white -> black.
    let mut rctx = Canvas2D::new(100, 100).unwrap();
    let mut rg = RadialGradient::new(50.0, 50.0, 10.0, 50.0, 50.0, 50.0).unwrap();
    rg.add_color_stop(0.0, Rgba::WHITE).unwrap();
    rg.add_color_stop(1.0, Rgba::BLACK).unwrap();
    rctx.set_fill_style(rg);
    rctx.fill_rect(0.0, 0.0, 100.0, 100.0);

    // Inside inner circle (r <= 10): clamped to white.
    assert_eq!(px(&rctx, 50, 50), Rgba::WHITE);
    assert_eq!(px(&rctx, 55, 50), Rgba::WHITE);
    // Halfway between r0=10 and r1=50 is r=30 => pixel (80, 50) center at (80.5, 50.5) => gray ~126.
    assert_rgba_near(px(&rctx, 80, 50), Rgba::rgb(126, 126, 126), 5, "radial mid");
    // Outside outer circle (r >= 50): clamped to black.
    assert_eq!(px(&rctx, 0, 0), Rgba::BLACK);

    // Negative radial gradient radius returns IndexSize.
    assert_eq!(
        RadialGradient::new(0.0, 0.0, -1.0, 0.0, 0.0, 10.0),
        Err(CanvasError::IndexSize)
    );
}

// ============================================================================
// 5. global_alpha & Porter-Duff Compositing Modes
// ============================================================================

#[test]
fn global_alpha_and_porter_duff_compositing() {
    // global_alpha ignores out-of-range and NaN per spec.
    let mut ctx = Canvas2D::new(40, 40).unwrap();
    ctx.set_global_alpha(0.5);
    ctx.set_global_alpha(1.5);
    ctx.set_global_alpha(-0.1);
    ctx.set_global_alpha(f64::NAN);
    assert!((ctx.global_alpha() - 0.5).abs() < 1e-12);

    // SourceOver with global_alpha = 0.5: red over opaque blue -> ~(128, 0, 128, 255).
    ctx.set_global_alpha(1.0);
    ctx.set_fill_style(Rgba::rgb(0, 0, 255));
    ctx.fill_rect(0.0, 0.0, 40.0, 40.0);
    ctx.set_global_alpha(0.5);
    ctx.set_fill_style(Rgba::rgb(255, 0, 0));
    ctx.fill_rect(0.0, 0.0, 40.0, 40.0);
    assert_rgba_near(
        px(&ctx, 20, 20),
        Rgba::rgb(128, 0, 128),
        2,
        "SourceOver 0.5 alpha",
    );

    // Helper: set up a 40x40 canvas with blue left-ish rect [0..30, 0..40],
    // then draw red right-ish rect [10..40, 0..40] with given CompositeOperation.
    let run_op = |op: CompositeOperation| -> (Rgba, Rgba, Rgba) {
        let mut c = Canvas2D::new(40, 40).unwrap();
        c.set_fill_style(Rgba::rgb(0, 0, 255));
        c.fill_rect(0.0, 0.0, 30.0, 40.0);
        c.set_global_composite_operation(op);
        c.set_fill_style(Rgba::rgb(255, 0, 0));
        c.fill_rect(10.0, 0.0, 30.0, 40.0);
        // (dst-only at x=5, overlap at x=20, src-only at x=35)
        (px(&c, 5, 20), px(&c, 20, 20), px(&c, 35, 20))
    };

    // Copy: replaces entire canvas; dst-only becomes transparent!
    let (dst_only, overlap, src_only) = run_op(CompositeOperation::Copy);
    assert_eq!(dst_only, Rgba::TRANSPARENT);
    assert_eq!(overlap, Rgba::rgb(255, 0, 0));
    assert_eq!(src_only, Rgba::rgb(255, 0, 0));

    // DestinationOver: existing blue stays on top of red in overlap.
    let (dst_only, overlap, src_only) = run_op(CompositeOperation::DestinationOver);
    assert_eq!(dst_only, Rgba::rgb(0, 0, 255));
    assert_eq!(overlap, Rgba::rgb(0, 0, 255));
    assert_eq!(src_only, Rgba::rgb(255, 0, 0));

    // SourceIn: only red where blue existed; everywhere else transparent!
    let (dst_only, overlap, src_only) = run_op(CompositeOperation::SourceIn);
    assert_eq!(dst_only, Rgba::TRANSPARENT);
    assert_eq!(overlap, Rgba::rgb(255, 0, 0));
    assert_eq!(src_only, Rgba::TRANSPARENT);

    // SourceOut: only red where blue did NOT exist!
    let (dst_only, overlap, src_only) = run_op(CompositeOperation::SourceOut);
    assert_eq!(dst_only, Rgba::TRANSPARENT);
    assert_eq!(overlap, Rgba::TRANSPARENT);
    assert_eq!(src_only, Rgba::rgb(255, 0, 0));

    // SourceAtop: blue in dst-only, red in overlap, transparent in src-only.
    let (dst_only, overlap, src_only) = run_op(CompositeOperation::SourceAtop);
    assert_eq!(dst_only, Rgba::rgb(0, 0, 255));
    assert_eq!(overlap, Rgba::rgb(255, 0, 0));
    assert_eq!(src_only, Rgba::TRANSPARENT);

    // DestinationIn: keeps blue ONLY in overlap!
    let (dst_only, overlap, src_only) = run_op(CompositeOperation::DestinationIn);
    assert_eq!(dst_only, Rgba::TRANSPARENT);
    assert_eq!(overlap, Rgba::rgb(0, 0, 255));
    assert_eq!(src_only, Rgba::TRANSPARENT);

    // DestinationOut: punches red shape out of blue!
    let (dst_only, overlap, src_only) = run_op(CompositeOperation::DestinationOut);
    assert_eq!(dst_only, Rgba::rgb(0, 0, 255));
    assert_eq!(overlap, Rgba::TRANSPARENT);
    assert_eq!(src_only, Rgba::TRANSPARENT);

    // DestinationAtop: transparent in dst-only, blue in overlap, red in src-only.
    let (dst_only, overlap, src_only) = run_op(CompositeOperation::DestinationAtop);
    assert_eq!(dst_only, Rgba::TRANSPARENT);
    assert_eq!(overlap, Rgba::rgb(0, 0, 255));
    assert_eq!(src_only, Rgba::rgb(255, 0, 0));

    // Xor: overlap becomes transparent; non-overlapping regions kept.
    let (dst_only, overlap, src_only) = run_op(CompositeOperation::Xor);
    assert_eq!(dst_only, Rgba::rgb(0, 0, 255));
    assert_eq!(overlap, Rgba::TRANSPARENT);
    assert_eq!(src_only, Rgba::rgb(255, 0, 0));

    // Lighter: blue + red = magenta in overlap!
    let (dst_only, overlap, src_only) = run_op(CompositeOperation::Lighter);
    assert_eq!(dst_only, Rgba::rgb(0, 0, 255));
    assert_eq!(overlap, Rgba::rgb(255, 0, 255));
    assert_eq!(src_only, Rgba::rgb(255, 0, 0));
}

// ============================================================================
// 6. Line Dashes (incl. Odd Doubling), Line Caps, Line Joins & Drop Shadows
// ============================================================================

#[test]
fn line_dashes_caps_joins_and_shadows() {
    let mut ctx = Canvas2D::new(120, 80).unwrap();

    // Odd-length dash array doubles per HTML Canvas spec!
    ctx.set_line_dash(&[10.0, 5.0, 15.0]);
    assert_eq!(ctx.get_line_dash(), &[10.0, 5.0, 15.0, 10.0, 5.0, 15.0]);
    // Negative or NaN dash list is ignored without changing current dashes.
    ctx.set_line_dash(&[10.0, -2.0]);
    assert_eq!(ctx.get_line_dash(), &[10.0, 5.0, 15.0, 10.0, 5.0, 15.0]);
    ctx.set_line_dash(&[f64::NAN]);
    assert_eq!(ctx.get_line_dash(), &[10.0, 5.0, 15.0, 10.0, 5.0, 15.0]);

    // Single odd dash [10.0] doubles to [10.0, 10.0]:
    // draws [0..10], gap [10..20], draws [20..30], gap [30..40].
    ctx.set_line_dash(&[10.0]);
    assert_eq!(ctx.get_line_dash(), &[10.0, 10.0]);
    ctx.set_line_width(6.0);
    ctx.set_stroke_style(Rgba::WHITE);
    ctx.begin_path();
    ctx.move_to(0.0, 10.0);
    ctx.line_to(40.0, 10.0);
    ctx.stroke();

    assert_eq!(px(&ctx, 5, 10), Rgba::WHITE);
    assert_eq!(px(&ctx, 15, 10), Rgba::TRANSPARENT);
    assert_eq!(px(&ctx, 25, 10), Rgba::WHITE);
    assert_eq!(px(&ctx, 35, 10), Rgba::TRANSPARENT);

    // Line caps: Butt vs Square vs Round on segment (30, y) -> (70, y), lineWidth = 20 (hw = 10).
    let mut cap_ctx = Canvas2D::new(100, 90).unwrap();
    cap_ctx.set_line_width(20.0);
    cap_ctx.set_stroke_style(Rgba::rgb(255, 0, 0));

    // Butt at y=15: (25, 15) is outside!
    cap_ctx.set_line_cap(LineCap::Butt);
    cap_ctx.begin_path();
    cap_ctx.move_to(30.0, 15.0);
    cap_ctx.line_to(70.0, 15.0);
    cap_ctx.stroke();
    assert_eq!(px(&cap_ctx, 25, 15), Rgba::TRANSPARENT);
    assert_eq!(px(&cap_ctx, 35, 15), Rgba::rgb(255, 0, 0));

    // Square at y=45: extends by hw=10 to x=20..80 including corners (22, 37)!
    cap_ctx.set_line_cap(LineCap::Square);
    cap_ctx.begin_path();
    cap_ctx.move_to(30.0, 45.0);
    cap_ctx.line_to(70.0, 45.0);
    cap_ctx.stroke();
    assert_eq!(px(&cap_ctx, 22, 45), Rgba::rgb(255, 0, 0));
    assert_eq!(px(&cap_ctx, 22, 37), Rgba::rgb(255, 0, 0));

    // Round at y=75: extends along center to (22, 75), but corner (21, 66) is outside circle!
    cap_ctx.set_line_cap(LineCap::Round);
    cap_ctx.begin_path();
    cap_ctx.move_to(30.0, 75.0);
    cap_ctx.line_to(70.0, 75.0);
    cap_ctx.stroke();
    assert_eq!(px(&cap_ctx, 22, 75), Rgba::rgb(255, 0, 0));
    assert_eq!(px(&cap_ctx, 21, 66), Rgba::TRANSPARENT);

    // Line joins: Miter vs Bevel on a 90-degree corner at (50, 50), lineWidth = 20 (hw = 10).
    let mut miter_ctx = Canvas2D::new(100, 100).unwrap();
    miter_ctx.set_line_width(20.0);
    miter_ctx.set_line_join(LineJoin::Miter);
    miter_ctx.set_stroke_style(Rgba::rgb(0, 255, 0));
    miter_ctx.begin_path();
    miter_ctx.move_to(20.0, 50.0);
    miter_ctx.line_to(50.0, 50.0);
    miter_ctx.line_to(50.0, 80.0);
    miter_ctx.stroke();
    // Outer sharp miter corner at (59, 41) is filled!
    assert_eq!(px(&miter_ctx, 59, 41), Rgba::rgb(0, 255, 0));

    let mut bevel_ctx = Canvas2D::new(100, 100).unwrap();
    bevel_ctx.set_line_width(20.0);
    bevel_ctx.set_line_join(LineJoin::Bevel);
    bevel_ctx.set_stroke_style(Rgba::rgb(0, 255, 0));
    bevel_ctx.begin_path();
    bevel_ctx.move_to(20.0, 50.0);
    bevel_ctx.line_to(50.0, 50.0);
    bevel_ctx.line_to(50.0, 80.0);
    bevel_ctx.stroke();
    // Outer sharp corner (59, 41) is sliced off by bevel!
    assert_eq!(px(&bevel_ctx, 59, 41), Rgba::TRANSPARENT);
    // Point on bevel diagonal interior (53, 47) is filled!
    assert_eq!(px(&bevel_ctx, 53, 47), Rgba::rgb(0, 255, 0));

    // Drop shadow with blur and offset.
    let mut sh_ctx = Canvas2D::new(100, 100).unwrap();
    assert!(sh_ctx.set_shadow_color_css("rgba(0, 0, 0, 1)"));
    sh_ctx.set_shadow_offset_x(10.0);
    sh_ctx.set_shadow_offset_y(10.0);
    sh_ctx.set_shadow_blur(6.0);
    sh_ctx.set_fill_style(Rgba::rgb(255, 0, 0));
    sh_ctx.fill_rect(20.0, 20.0, 30.0, 30.0);
    // Foreground rect is red.
    assert_eq!(px(&sh_ctx, 35, 35), Rgba::rgb(255, 0, 0));
    // Offset shadow area (55, 55) has dark blurred shadow alpha > 0.
    let shadow_px = px(&sh_ctx, 55, 55);
    assert!(
        shadow_px.a > 100 && shadow_px.r == 0,
        "expected dark shadow at (55, 55), got {shadow_px:?}"
    );
    // Far away pixel remains transparent.
    assert_eq!(px(&sh_ctx, 90, 90), Rgba::TRANSPARENT);
}

// ============================================================================
// 7. get_image_data / put_image_data & draw_image (Scaling, Cropping, Rotation)
// ============================================================================

#[test]
fn image_data_roundtrip_oob_clamping_and_draw_image() {
    let mut ctx = Canvas2D::new(32, 32).unwrap();
    ctx.set_fill_style(Rgba::rgb(12, 34, 56));
    ctx.fill_rect(0.0, 0.0, 16.0, 16.0);

    // Out-of-bounds get_image_data pads with transparent black.
    let img = ctx.get_image_data(-4, -4, 12, 12).unwrap();
    assert_eq!(img.width(), 12);
    assert_eq!(img.height(), 12);
    assert_eq!(img.pixel(0, 0), Some(Rgba::TRANSPARENT)); // (-4, -4) OOB
    assert_eq!(img.pixel(3, 3), Some(Rgba::TRANSPARENT)); // (-1, -1) OOB
    assert_eq!(img.pixel(4, 4), Some(Rgba::rgb(12, 34, 56))); // (0, 0) in bounds!

    // Negative sw/sh flips origin cleanly per spec.
    let neg_img = ctx.get_image_data(10, 10, -4, -4).unwrap();
    assert_eq!(neg_img.width(), 4);
    assert_eq!(neg_img.height(), 4);
    assert_eq!(neg_img.pixel(0, 0), Some(Rgba::rgb(12, 34, 56)));

    // Zero sw/sh returns IndexSize.
    assert_eq!(ctx.get_image_data(0, 0, 0, 10), Err(CanvasError::IndexSize));

    // put_image_data round-trip & dirty-rect variant (ignores CTM!).
    ctx.translate(100.0, 100.0); // must be ignored by put_image_data!
    let mut sprite = ImageData::new(4, 4).unwrap();
    for y in 0..4 {
        for x in 0..4 {
            let color = match (x < 2, y < 2) {
                (true, true) => Rgba::rgb(255, 0, 0),     // top-left: red
                (false, true) => Rgba::rgb(0, 255, 0),    // top-right: green
                (true, false) => Rgba::rgb(0, 0, 255),    // bottom-left: blue
                (false, false) => Rgba::rgb(255, 255, 0), // bottom-right: yellow
            };
            sprite.set_pixel(x, y, color);
        }
    }
    ctx.put_image_data(&sprite, 20, 20);
    assert_eq!(px(&ctx, 20, 20), Rgba::rgb(255, 0, 0));
    assert_eq!(px(&ctx, 22, 20), Rgba::rgb(0, 255, 0));
    assert_eq!(px(&ctx, 20, 22), Rgba::rgb(0, 0, 255));
    assert_eq!(px(&ctx, 22, 22), Rgba::rgb(255, 255, 0));

    // put_image_data_dirty writes only the dirty rect (2..4, 2..4) at dx+2..dx+4!
    let mut dirty_ctx = Canvas2D::new(20, 20).unwrap();
    dirty_ctx.put_image_data_dirty(&sprite, 5, 5, 2, 2, 2, 2);
    assert_eq!(px(&dirty_ctx, 5, 5), Rgba::TRANSPARENT);
    assert_eq!(px(&dirty_ctx, 7, 7), Rgba::rgb(255, 255, 0));
    assert_eq!(px(&dirty_ctx, 8, 8), Rgba::rgb(255, 255, 0));

    // draw_image: cropping top-right green quadrant (2, 0, 2, 2) and scaling to 20x20!
    let mut di_ctx = Canvas2D::new(80, 80).unwrap();
    di_ctx.draw_image(&sprite, 2.0, 0.0, 2.0, 2.0, 10.0, 10.0, 20.0, 20.0);
    assert_eq!(px(&di_ctx, 20, 20), Rgba::rgb(0, 255, 0));
    assert_eq!(px(&di_ctx, 5, 5), Rgba::TRANSPARENT);

    // draw_image with 90-degree clockwise rotation around (50, 50)!
    // Original sprite drawn in [-20..20, -20..20]:
    // top-left (-10, -10) is red -> rotated +90deg clockwise (x'=-y, y'=x) moves to (+10, -10) => (60, 40)!
    // top-right (+10, -10) is green -> rotated +90deg moves to (+10, +10) => (60, 60)!
    let mut rot_di = Canvas2D::new(100, 100).unwrap();
    rot_di.translate(50.0, 50.0);
    rot_di.rotate(FRAC_PI_2);
    rot_di.draw_image(&sprite, 0.0, 0.0, 4.0, 4.0, -20.0, -20.0, 40.0, 40.0);
    assert_rgba_near(
        px(&rot_di, 60, 40),
        Rgba::rgb(255, 0, 0),
        2,
        "rotated TL->TR red",
    );
    assert_rgba_near(
        px(&rot_di, 60, 60),
        Rgba::rgb(0, 255, 0),
        2,
        "rotated TR->BR green",
    );
    assert_rgba_near(
        px(&rot_di, 40, 40),
        Rgba::rgb(0, 0, 255),
        2,
        "rotated BL->TL blue",
    );
    assert_rgba_near(
        px(&rot_di, 40, 60),
        Rgba::rgb(255, 255, 0),
        2,
        "rotated BR->BL yellow",
    );

    // draw_image bilinear interpolation smoothly blends adjacent red & green pixels when upscaled.
    let mut strip = ImageData::new(2, 1).unwrap();
    strip.set_pixel(0, 0, Rgba::rgb(255, 0, 0));
    strip.set_pixel(1, 0, Rgba::rgb(0, 255, 0));
    let mut bi_ctx = Canvas2D::new(20, 4).unwrap();
    bi_ctx.draw_image_scaled(&strip, 0.0, 0.0, 20.0, 4.0);
    // Midpoint pixel around x=9..10 should be a blended red+green (~128, 128, 0).
    let mid = px(&bi_ctx, 10, 2);
    assert!(
        mid.r > 80 && mid.r < 180 && mid.g > 80 && mid.g < 180,
        "expected bilinear blend at midpoint, got {mid:?}"
    );
}

// ============================================================================
// 8. Hostile Inputs: Bounded Allocation, NaN/Inf, Deep Save, Negative Radii, Huge Strokes
// ============================================================================

#[test]
fn hostile_inputs_never_panic_or_oom() {
    // Oversized dimensions rejected safely without allocation or panic.
    assert_eq!(
        Canvas2D::new(100_000, 100_000).unwrap_err(),
        CanvasError::TooLarge
    );
    assert_eq!(
        Canvas2D::new(MAX_DIM, MAX_DIM).unwrap_err(),
        CanvasError::TooLarge
    );
    assert_eq!(
        Canvas2D::new(MAX_DIM + 1, 1).unwrap_err(),
        CanvasError::TooLarge
    );
    assert_eq!(ImageData::new(100_000, 100_000), Err(CanvasError::TooLarge));
    assert_eq!(ImageData::new(0, 10), Err(CanvasError::IndexSize));

    // Zero-dimension canvas is valid and all operations are panic-free no-ops.
    let mut zero = Canvas2D::new(0, 0).unwrap();
    zero.fill_rect(0.0, 0.0, 10.0, 10.0);
    zero.stroke_rect(0.0, 0.0, 10.0, 10.0);
    zero.clear_rect(0.0, 0.0, 10.0, 10.0);
    zero.clip(FillRule::NonZero);
    assert!(zero.to_straight_rgba().is_empty());

    let mut ctx = Canvas2D::new(64, 64).unwrap();

    // 2,000 nested save() calls capped cleanly at MAX_STATE_STACK.
    for _ in 0..2_000 {
        ctx.save();
    }
    assert_eq!(ctx.save_depth(), MAX_STATE_STACK);
    for _ in 0..2_500 {
        ctx.restore();
    }
    assert_eq!(ctx.save_depth(), 0);

    // Non-finite arguments ignored everywhere without panic or corrupting transform/state.
    ctx.translate(f64::NAN, 10.0);
    ctx.scale(f64::INFINITY, 1.0);
    ctx.rotate(f64::NEG_INFINITY);
    ctx.transform(f64::NAN, 0.0, 0.0, 1.0, 0.0, 0.0);
    ctx.set_transform(1.0, 0.0, 0.0, f64::INFINITY, 0.0, 0.0);
    assert_eq!(ctx.get_transform(), [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    ctx.set_line_width(f64::NAN);
    ctx.set_line_width(-5.0);
    ctx.set_line_width(0.0);
    assert_eq!(ctx.line_width(), 1.0);

    ctx.set_miter_limit(f64::INFINITY);
    ctx.set_miter_limit(-1.0);
    assert_eq!(ctx.miter_limit(), 10.0);

    ctx.set_shadow_blur(f64::NAN);
    ctx.set_shadow_blur(-10.0);
    ctx.set_shadow_offset_x(f64::INFINITY);
    ctx.set_shadow_offset_y(f64::NEG_INFINITY);

    // Non-finite path methods silently succeed/no-op.
    ctx.move_to(f64::NAN, 0.0);
    ctx.line_to(f64::INFINITY, f64::NEG_INFINITY);
    ctx.quadratic_curve_to(f64::NAN, 0.0, 10.0, 10.0);
    ctx.bezier_curve_to(0.0, f64::INFINITY, 1.0, 2.0, 3.0, 4.0);
    ctx.rect(f64::NAN, 0.0, 10.0, 10.0);
    ctx.arc(f64::NAN, 0.0, -5.0, 0.0, PI, false).unwrap(); // non-finite checked before negative radius!
    ctx.arc_to(f64::INFINITY, 0.0, 10.0, 10.0, -5.0).unwrap();
    ctx.ellipse(0.0, 0.0, f64::NAN, -1.0, 0.0, 0.0, PI, false)
        .unwrap();
    ctx.round_rect(0.0, 0.0, f64::NAN, 10.0, [-1.0, 0.0, 0.0, 0.0])
        .unwrap();
    assert!(!ctx.is_point_in_path(f64::NAN, 0.0, FillRule::NonZero));

    // Negative radii return Err(CanvasError::IndexSize).
    assert_eq!(
        ctx.arc(10.0, 10.0, -5.0, 0.0, TAU, false),
        Err(CanvasError::IndexSize)
    );
    assert_eq!(
        ctx.arc_to(10.0, 10.0, 20.0, 20.0, -1.0),
        Err(CanvasError::IndexSize)
    );
    assert_eq!(
        ctx.ellipse(10.0, 10.0, 5.0, -2.0, 0.0, 0.0, TAU, false),
        Err(CanvasError::IndexSize)
    );
    assert_eq!(
        ctx.round_rect(0.0, 0.0, 20.0, 20.0, [2.0, -1.0, 2.0, 2.0]),
        Err(CanvasError::IndexSize)
    );

    // Huge stroke widths, huge coordinates, huge shadow blur, singular CTM, and tiny dashes.
    ctx.begin_path();
    ctx.move_to(-1e8, 32.0);
    ctx.line_to(1e8, 32.0);
    ctx.set_line_width(1e12);
    ctx.set_line_cap(LineCap::Round);
    ctx.set_line_join(LineJoin::Round);
    ctx.set_line_dash(&[1.0, 1.0]);
    ctx.set_shadow_color(Rgba::BLACK);
    ctx.set_shadow_blur(1e6);
    ctx.set_shadow_offset_x(5.0);
    ctx.stroke();

    // Singular matrix (scale 0) must not panic on fill/stroke/draw_image/arc_to.
    ctx.save();
    ctx.scale(0.0, 0.0);
    ctx.fill_rect(0.0, 0.0, 10.0, 10.0);
    ctx.stroke_rect(0.0, 0.0, 10.0, 10.0);
    ctx.clear_rect(0.0, 0.0, 10.0, 10.0);
    ctx.arc_to(10.0, 10.0, 20.0, 20.0, 5.0).unwrap();
    ctx.stroke();
    let tiny = ImageData::new(2, 2).unwrap();
    ctx.draw_image(&tiny, 0.0, 0.0, 2.0, 2.0, 0.0, 0.0, 10.0, 10.0);
    ctx.restore();
}

// ============================================================================
// 9. Spec Edge Cases: Clipped Copy, Viewport-Spanning Clip, Transforms, CSS4 Colors
// ============================================================================

#[test]
fn clipped_copy_and_viewport_spanning_clip() {
    // Clipped Copy clears inside clip outside shape, but NEVER touches pixels outside clip!
    let mut ctx = Canvas2D::new(50, 50).unwrap();
    ctx.set_fill_style(Rgba::rgb(0, 0, 255));
    ctx.fill_rect(0.0, 0.0, 50.0, 50.0);

    ctx.save();
    ctx.begin_path();
    ctx.rect(10.0, 10.0, 30.0, 30.0);
    ctx.clip(FillRule::NonZero);
    ctx.set_global_composite_operation(CompositeOperation::Copy);
    ctx.set_fill_style(Rgba::rgb(255, 0, 0));
    ctx.fill_rect(20.0, 20.0, 10.0, 10.0);
    ctx.restore();

    assert_eq!(px(&ctx, 25, 25), Rgba::rgb(255, 0, 0)); // inside shape & clip
    assert_eq!(px(&ctx, 12, 12), Rgba::TRANSPARENT); // inside clip, outside shape -> cleared!
    assert_eq!(px(&ctx, 5, 5), Rgba::rgb(0, 0, 255)); // outside clip -> protected!
    assert_eq!(px(&ctx, 45, 45), Rgba::rgb(0, 0, 255)); // outside clip -> protected!

    // Clip rect extending beyond right/bottom AND all 4 edges of viewport.
    let mut big_clip = Canvas2D::new(40, 40).unwrap();
    big_clip.begin_path();
    big_clip.rect(10.0, 10.0, 200.0, 200.0);
    big_clip.clip(FillRule::NonZero);
    big_clip.set_fill_style(Rgba::rgb(0, 255, 0));
    big_clip.fill_rect(0.0, 0.0, 40.0, 40.0);
    assert_eq!(px(&big_clip, 5, 5), Rgba::TRANSPARENT);
    assert_eq!(px(&big_clip, 35, 35), Rgba::rgb(0, 255, 0));

    let mut huge_clip = Canvas2D::new(40, 40).unwrap();
    huge_clip.begin_path();
    huge_clip.rect(-50.0, -50.0, 200.0, 200.0);
    huge_clip.clip(FillRule::NonZero);
    huge_clip.set_fill_style(Rgba::rgb(255, 0, 255));
    huge_clip.fill_rect(0.0, 0.0, 40.0, 40.0);
    assert_eq!(px(&huge_clip, 0, 0), Rgba::rgb(255, 0, 255));
    assert_eq!(px(&huge_clip, 39, 39), Rgba::rgb(255, 0, 255));

    // Disjoint clip intersection blocks all drawing until restore().
    let mut disj = Canvas2D::new(60, 60).unwrap();
    disj.save();
    disj.begin_path();
    disj.rect(0.0, 0.0, 20.0, 20.0);
    disj.clip(FillRule::NonZero);
    disj.begin_path();
    disj.rect(30.0, 30.0, 20.0, 20.0);
    disj.clip(FillRule::NonZero);
    disj.set_fill_style(Rgba::WHITE);
    disj.fill_rect(0.0, 0.0, 60.0, 60.0);
    assert_eq!(px(&disj, 10, 10), Rgba::TRANSPARENT);
    assert_eq!(px(&disj, 40, 40), Rgba::TRANSPARENT);
    disj.restore();
    disj.fill_rect(0.0, 0.0, 60.0, 60.0);
    assert_eq!(px(&disj, 40, 40), Rgba::BLACK); // default fill_style restored
}

#[test]
fn transformed_gradient_stroke_and_draw_image_flip_oob() {
    // Gradient respects CTM active at draw time.
    let mut ctx = Canvas2D::new(140, 20).unwrap();
    let mut lg = LinearGradient::new(0.0, 0.0, 50.0, 0.0).unwrap();
    lg.add_color_stop(0.0, Rgba::rgb(255, 0, 0)).unwrap();
    lg.add_color_stop(1.0, Rgba::rgb(0, 0, 255)).unwrap();
    ctx.scale(2.0, 1.0);
    ctx.translate(10.0, 0.0);
    ctx.set_fill_style(lg);
    ctx.fill_rect(0.0, 0.0, 50.0, 20.0);
    // Device x=20 => user x=0 (red), device x=70 => user x=25 (mid), device x=119 => user x=49.5 (blue).
    assert_rgba_near(px(&ctx, 20, 10), Rgba::rgb(254, 0, 1), 4, "tf grad start");
    assert_rgba_near(px(&ctx, 70, 10), Rgba::rgb(127, 0, 128), 4, "tf grad mid");
    assert_rgba_near(px(&ctx, 119, 10), Rgba::rgb(1, 0, 254), 4, "tf grad end");

    // Stroke expands lineWidth in the CTM active at stroke() time!
    let mut st = Canvas2D::new(100, 100).unwrap();
    st.begin_path();
    st.move_to(10.0, 50.0);
    st.line_to(90.0, 50.0);
    st.scale(1.0, 4.0);
    st.set_line_width(2.0); // 2.0 * 4.0 = 8px tall vertically -> y in [46..54]
    st.set_stroke_style(Rgba::WHITE);
    st.stroke();
    assert_eq!(px(&st, 50, 47), Rgba::WHITE);
    assert_eq!(px(&st, 50, 52), Rgba::WHITE);
    assert_eq!(px(&st, 50, 44), Rgba::TRANSPARENT);

    // Zero-width stroke_rect draws a vertical line.
    let mut zr = Canvas2D::new(40, 40).unwrap();
    zr.set_line_width(4.0);
    zr.set_stroke_style(Rgba::rgb(255, 128, 0));
    zr.stroke_rect(20.0, 10.0, 0.0, 20.0);
    assert_eq!(px(&zr, 20, 20), Rgba::rgb(255, 128, 0));
    assert_eq!(px(&zr, 10, 20), Rgba::TRANSPARENT);

    // Miter limit fallback & line_dash_offset.
    let mut dash_off = Canvas2D::new(60, 20).unwrap();
    dash_off.set_line_width(6.0);
    dash_off.set_line_dash(&[10.0, 10.0]);
    dash_off.set_line_dash_offset(10.0); // shifts phase by 10 => [0..10] is gap, [10..20] is drawn!
    dash_off.set_stroke_style(Rgba::WHITE);
    dash_off.begin_path();
    dash_off.move_to(0.0, 10.0);
    dash_off.line_to(40.0, 10.0);
    dash_off.stroke();
    assert_eq!(px(&dash_off, 5, 10), Rgba::TRANSPARENT);
    assert_eq!(px(&dash_off, 15, 10), Rgba::WHITE);

    // draw_image with negative dw (horizontal flip) & out-of-bounds source rect proportional clip.
    let mut img = ImageData::new(2, 2).unwrap();
    img.set_pixel(0, 0, Rgba::rgb(255, 0, 0));
    img.set_pixel(0, 1, Rgba::rgb(255, 0, 0));
    img.set_pixel(1, 0, Rgba::rgb(0, 0, 255));
    img.set_pixel(1, 1, Rgba::rgb(0, 0, 255));

    let mut flip = Canvas2D::new(40, 20).unwrap();
    // dx=30, dw=-20 spans [10..30] with left=blue (x=1) and right=red (x=0)!
    flip.draw_image(&img, 0.0, 0.0, 2.0, 2.0, 30.0, 0.0, -20.0, 20.0);
    assert_eq!(px(&flip, 12, 10), Rgba::rgb(0, 0, 255));
    assert_eq!(px(&flip, 28, 10), Rgba::rgb(255, 0, 0));

    // OOB source rect sx=-2, sw=4 => left half of dest [0..10] skipped, right half [10..20] drawn!
    let mut oob = Canvas2D::new(30, 20).unwrap();
    oob.draw_image(&img, -2.0, 0.0, 4.0, 2.0, 0.0, 0.0, 20.0, 20.0);
    assert_eq!(px(&oob, 5, 10), Rgba::TRANSPARENT);
    assert_eq!(px(&oob, 11, 10), Rgba::rgb(255, 0, 0));
    assert_eq!(px(&oob, 19, 10), Rgba::rgb(0, 0, 255));

    // CSS Color Level 3/4 strings via feather-css.
    let mut css = Canvas2D::new(20, 20).unwrap();
    assert!(css.set_fill_style_css("hsl(120, 100%, 50%)"));
    css.fill_rect(0.0, 0.0, 10.0, 10.0);
    assert_eq!(px(&css, 5, 5), Rgba::rgb(0, 255, 0));
    assert!(css.set_fill_style_css("color(srgb 1 0 0 / 0.5)"));
    assert!(css.set_fill_style_css("currentColor"));
    css.fill_rect(10.0, 0.0, 10.0, 10.0);
    assert_eq!(px(&css, 15, 5), Rgba::BLACK);
}

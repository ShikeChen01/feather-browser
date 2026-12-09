//! The anti-aliased scanline rasteriser, the stroker and the pixel
//! operations this crate draws with, for other crates that draw vectors of
//! their own (`feather-svg`), so the engine has one rasteriser.
//!
//! Geometry comes in as flattened polylines ([`Subpath`]) with a
//! [`Transform2D`] to device pixels. Coverage goes out one pixel row at a
//! time; what is done with it (a colour, a gradient, a mask) is the
//! caller's.

use crate::path::Subpath;
use crate::raster;
use crate::state::{CompositeOperation, FillRule, LineCap, LineJoin, Transform2D};

pub use crate::path::Point;

/// Most edges one fill takes; the rest of a larger shape is not drawn.
pub const MAX_EDGES: usize = 131_072;

/// Fills `subpaths` (each implicitly closed) transformed by `ctm` into a
/// `width` by `height` grid with 8 sub-scanlines per row and exact
/// horizontal coverage, and calls `emit_row(y, x0, x1, coverage)` for every
/// row with something in it: `coverage[x]` for `x0 <= x < x1` is in
/// `0.0..=1.0` (sums may slightly exceed 1 and are the caller's to clamp).
///
/// `row_coverage` is scratch space of at least `width` zeros, left zeroed.
pub fn fill<F>(
    subpaths: &[Subpath],
    ctm: Transform2D,
    rule: FillRule,
    width: u32,
    height: u32,
    row_coverage: &mut [f32],
    emit_row: F,
) where
    F: FnMut(u32, u32, u32, &[f32]),
{
    raster::rasterize_subpaths(subpaths, ctm, rule, width, height, row_coverage, emit_row);
}

/// Turns the stroke of `subpaths` (user space) into positive-winding
/// polygons whose union, filled with [`FillRule::NonZero`], is the stroke:
/// `width`, caps, joins, the miter limit (as a ratio, as canvas and SVG
/// define it) and a dash pattern (`dash` as given, so an odd list must
/// already be doubled; an empty one or one summing to zero is solid).
/// `ctm_scale` (the transform's largest scale) picks how finely round caps
/// and joins are drawn.
///
/// A subpath of one point is a zero-length segment: square and round caps
/// draw a dot there.
#[allow(clippy::too_many_arguments)]
pub fn stroke(
    subpaths: &[Subpath],
    width: f64,
    cap: LineCap,
    join: LineJoin,
    miter_limit: f64,
    dash: &[f64],
    dash_offset: f64,
    ctm_scale: f64,
) -> Vec<Subpath> {
    raster::expand_stroke(
        subpaths,
        width,
        cap,
        join,
        miter_limit,
        dash,
        dash_offset,
        ctm_scale,
    )
}

/// Blurs a single-channel `w` by `h` buffer in place with a Gaussian of
/// standard deviation `sigma` (pixels), cut at `radius`: exact for small
/// radii, three box passes for larger ones. Values are clamped to `0..=1`.
pub fn blur_channel(buffer: &mut [f32], w: usize, h: usize, sigma: f64, radius: usize) {
    if buffer.len() < w.saturating_mul(h) {
        return;
    }
    raster::gaussian_blur_alpha(buffer, w, h, sigma, radius);
}

/// Composites premultiplied `source` over premultiplied `backdrop` with a
/// blend mode of Compositing and Blending 1 (`Multiply` ... `Luminosity`;
/// any other operation is `normal`): `co = cs (1 - ab) + cb (1 - as) +
/// as ab B(Cb, Cs)`, `ao = as + ab (1 - as)`. Channels are `0.0..=1.0`.
pub fn blend(source: [f32; 4], backdrop: [f32; 4], mode: CompositeOperation) -> [f32; 4] {
    raster::blend_source_over(source, backdrop, mode)
}

/// Composites premultiplied `source` onto the premultiplied RGBA8 pixel
/// `dst` (4 bytes) with Porter-Duff `operation` (or a blend mode), the
/// source scaled by `coverage` (`0..=255`) as a clip would.
pub fn composite(dst: &mut [u8], source: [f32; 4], operation: CompositeOperation, coverage: u8) {
    if dst.len() < 4 {
        return;
    }
    raster::composite_pixel(dst, source, operation, coverage);
}

//! Anti-aliased scanline rasterizer, stroke expansion, Gaussian drop shadows,
//! Porter-Duff compositing, `clear_rect`, and transformed bilinear `draw_image`.

use std::f64::consts::{PI, TAU};

use crate::ImageData;
use crate::paint::{PaintSampler, Rgba};
use crate::path::{Point, Subpath};
use crate::state::{
    ClipMask, CompositeOperation, DrawingState, FillRule, LineCap, LineJoin, MAX_SHADOW_BLUR,
    Transform2D,
};

/// Number of vertical sub-scanlines per pixel row (`8 * 0.125 == 1.0` exactly).
const SUBSAMPLES: usize = 8;
const SUBSAMPLE_WEIGHT: f32 = 1.0 / (SUBSAMPLES as f32);

/// Hard caps to guarantee bounded time and memory on hostile geometry.
const MAX_RASTER_EDGES: usize = 131_072;
const MAX_DASH_SEGMENTS: usize = 16_384;
const MAX_STROKE_RINGS: usize = 32_768;
const MAX_ARC_STEPS: usize = 48;
const MAX_SHADOW_PIXELS: usize = 16 * 1024 * 1024;
const MAX_SHADOW_KERNEL_RADIUS: usize = 64;

/// Maximum effective stroke half-width in user units to avoid floating-point overflow.
const MAX_STROKE_HALF_WIDTH: f64 = 1e6;

// ============================================================================
// Porter-Duff Compositing (11 Modes) + Clip Mask Blending
// ============================================================================

/// Composites premultiplied source `src` (`0.0..=1.0`) onto premultiplied RGBA8 `dst`
/// using Porter-Duff `op` and 8-bit `clip_alpha` (`0..=255`).
#[inline]
pub(crate) fn composite_pixel(
    dst: &mut [u8],
    src: [f32; 4],
    op: CompositeOperation,
    clip_alpha: u8,
) {
    if clip_alpha == 0 {
        return;
    }

    // Fast path for the default `source-over` operator.
    if op == CompositeOperation::SourceOver {
        let m = f32::from(clip_alpha) * (1.0 / 255.0);
        let sa = src[3] * m;
        if sa <= 0.0 {
            return;
        }
        let sr = src[0] * m;
        let sg = src[1] * m;
        let sb = src[2] * m;
        if sa >= 1.0 - 1e-6 {
            dst[0] = (sr * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            dst[1] = (sg * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            dst[2] = (sb * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            dst[3] = 255;
            return;
        }
        let inv = 1.0 - sa;
        let dr = f32::from(dst[0]) * (1.0 / 255.0);
        let dg = f32::from(dst[1]) * (1.0 / 255.0);
        let db = f32::from(dst[2]) * (1.0 / 255.0);
        let da = f32::from(dst[3]) * (1.0 / 255.0);
        write_premul(
            dst,
            sr + dr * inv,
            sg + dg * inv,
            sb + db * inv,
            sa + da * inv,
        );
        return;
    }

    if op.is_blend() {
        // Blending is bounded like source-over: scaling the source by the
        // clip coverage is the same as interpolating towards the backdrop.
        let m = f32::from(clip_alpha) * (1.0 / 255.0);
        let s = [src[0] * m, src[1] * m, src[2] * m, src[3] * m];
        if s[3] <= 0.0 {
            return;
        }
        let d = [
            f32::from(dst[0]) * (1.0 / 255.0),
            f32::from(dst[1]) * (1.0 / 255.0),
            f32::from(dst[2]) * (1.0 / 255.0),
            f32::from(dst[3]) * (1.0 / 255.0),
        ];
        let [r, g, b, a] = blend_source_over(s, d, op);
        write_premul(dst, r, g, b, a);
        return;
    }

    let [sr, sg, sb, sa] = src;
    let dr = f32::from(dst[0]) * (1.0 / 255.0);
    let dg = f32::from(dst[1]) * (1.0 / 255.0);
    let db = f32::from(dst[2]) * (1.0 / 255.0);
    let da = f32::from(dst[3]) * (1.0 / 255.0);

    let inv_sa = 1.0 - sa;
    let inv_da = 1.0 - da;

    let (cr, cg, cb, ca) = match op {
        CompositeOperation::SourceOver => (
            sr + dr * inv_sa,
            sg + dg * inv_sa,
            sb + db * inv_sa,
            sa + da * inv_sa,
        ),
        CompositeOperation::SourceIn => (sr * da, sg * da, sb * da, sa * da),
        CompositeOperation::SourceOut => (sr * inv_da, sg * inv_da, sb * inv_da, sa * inv_da),
        CompositeOperation::SourceAtop => (
            sr * da + dr * inv_sa,
            sg * da + dg * inv_sa,
            sb * da + db * inv_sa,
            da,
        ),
        CompositeOperation::DestinationOver => (
            dr + sr * inv_da,
            dg + sg * inv_da,
            db + sb * inv_da,
            da + sa * inv_da,
        ),
        CompositeOperation::DestinationIn => (dr * sa, dg * sa, db * sa, da * sa),
        CompositeOperation::DestinationOut => (dr * inv_sa, dg * inv_sa, db * inv_sa, da * inv_sa),
        CompositeOperation::DestinationAtop => (
            dr * sa + sr * inv_da,
            dg * sa + sg * inv_da,
            db * sa + sb * inv_da,
            sa,
        ),
        CompositeOperation::Lighter => (
            (sr + dr).min(1.0),
            (sg + dg).min(1.0),
            (sb + db).min(1.0),
            (sa + da).min(1.0),
        ),
        CompositeOperation::Copy => (sr, sg, sb, sa),
        CompositeOperation::Xor => (
            sr * inv_da + dr * inv_sa,
            sg * inv_da + dg * inv_sa,
            sb * inv_da + db * inv_sa,
            sa * inv_da + da * inv_sa,
        ),
        // Blend modes returned above.
        _ => (dr, dg, db, da),
    };

    if clip_alpha == 255 {
        write_premul(dst, cr, cg, cb, ca);
    } else {
        let m = f32::from(clip_alpha) * (1.0 / 255.0);
        let inv_m = 1.0 - m;
        write_premul(
            dst,
            cr * m + dr * inv_m,
            cg * m + dg * inv_m,
            cb * m + db * inv_m,
            ca * m + da * inv_m,
        );
    }
}

/// Compositing and Blending 1 §5.3 / §9.1.4: premultiplied source `s` blended
/// with `op` over premultiplied backdrop `d`, composited source-over:
///
/// `co = cs (1 - ab) + cb (1 - as) + as ab B(Cb, Cs)`, `ao = as + ab (1 - as)`.
pub(crate) fn blend_source_over(s: [f32; 4], d: [f32; 4], op: CompositeOperation) -> [f32; 4] {
    let (sa, da) = (s[3], d[3]);
    let unpremul = |c: [f32; 4]| -> [f32; 3] {
        if c[3] > 0.0 {
            [
                (c[0] / c[3]).clamp(0.0, 1.0),
                (c[1] / c[3]).clamp(0.0, 1.0),
                (c[2] / c[3]).clamp(0.0, 1.0),
            ]
        } else {
            [0.0; 3]
        }
    };
    let cs = unpremul(s);
    let cb = unpremul(d);
    let mixed = blend_colors(cb, cs, op);
    let both = sa * da;
    [
        s[0] * (1.0 - da) + d[0] * (1.0 - sa) + both * mixed[0],
        s[1] * (1.0 - da) + d[1] * (1.0 - sa) + both * mixed[1],
        s[2] * (1.0 - da) + d[2] * (1.0 - sa) + both * mixed[2],
        sa + da * (1.0 - sa),
    ]
}

/// `B(Cb, Cs)` on straight colours for the 15 blend modes.
fn blend_colors(cb: [f32; 3], cs: [f32; 3], op: CompositeOperation) -> [f32; 3] {
    let sep = |f: fn(f32, f32) -> f32| [f(cb[0], cs[0]), f(cb[1], cs[1]), f(cb[2], cs[2])];
    match op {
        CompositeOperation::Multiply => sep(|b, s| b * s),
        CompositeOperation::Screen => sep(screen),
        CompositeOperation::Overlay => sep(|b, s| hard_light(s, b)),
        CompositeOperation::Darken => sep(f32::min),
        CompositeOperation::Lighten => sep(f32::max),
        CompositeOperation::ColorDodge => sep(|b, s| {
            if b <= 0.0 {
                0.0
            } else if s >= 1.0 {
                1.0
            } else {
                (b / (1.0 - s)).min(1.0)
            }
        }),
        CompositeOperation::ColorBurn => sep(|b, s| {
            if b >= 1.0 {
                1.0
            } else if s <= 0.0 {
                0.0
            } else {
                1.0 - ((1.0 - b) / s).min(1.0)
            }
        }),
        CompositeOperation::HardLight => sep(hard_light),
        CompositeOperation::SoftLight => sep(|b, s| {
            if s <= 0.5 {
                b - (1.0 - 2.0 * s) * b * (1.0 - b)
            } else {
                let d = if b <= 0.25 {
                    ((16.0 * b - 12.0) * b + 4.0) * b
                } else {
                    b.sqrt()
                };
                b + (2.0 * s - 1.0) * (d - b)
            }
        }),
        CompositeOperation::Difference => sep(|b, s| (b - s).abs()),
        CompositeOperation::Exclusion => sep(|b, s| b + s - 2.0 * b * s),
        CompositeOperation::Hue => set_lum(set_sat(cs, sat(cb)), lum(cb)),
        CompositeOperation::Saturation => set_lum(set_sat(cb, sat(cs)), lum(cb)),
        CompositeOperation::Color => set_lum(cs, lum(cb)),
        CompositeOperation::Luminosity => set_lum(cb, lum(cs)),
        _ => cs,
    }
}

#[inline]
fn screen(b: f32, s: f32) -> f32 {
    b + s - b * s
}

#[inline]
fn hard_light(b: f32, s: f32) -> f32 {
    if s <= 0.5 {
        b * 2.0 * s
    } else {
        screen(b, 2.0 * s - 1.0)
    }
}

#[inline]
fn lum(c: [f32; 3]) -> f32 {
    0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]
}

fn clip_color(c: [f32; 3]) -> [f32; 3] {
    let l = lum(c);
    let n = c[0].min(c[1]).min(c[2]);
    let x = c[0].max(c[1]).max(c[2]);
    let mut out = c;
    if n < 0.0 && l - n > 1e-9 {
        for v in &mut out {
            *v = l + (*v - l) * l / (l - n);
        }
    }
    if x > 1.0 && x - l > 1e-9 {
        for v in &mut out {
            *v = l + (*v - l) * (1.0 - l) / (x - l);
        }
    }
    out
}

fn set_lum(c: [f32; 3], l: f32) -> [f32; 3] {
    let d = l - lum(c);
    clip_color([c[0] + d, c[1] + d, c[2] + d])
}

#[inline]
fn sat(c: [f32; 3]) -> f32 {
    c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
}

fn set_sat(c: [f32; 3], s: f32) -> [f32; 3] {
    // Indices of the largest, middle and smallest components.
    let mut idx = [0usize, 1, 2];
    idx.sort_by(|&a, &b| c[a].total_cmp(&c[b]));
    let (min_i, mid_i, max_i) = (idx[0], idx[1], idx[2]);
    let mut out = [0.0f32; 3];
    if c[max_i] > c[min_i] {
        out[mid_i] = (c[mid_i] - c[min_i]) * s / (c[max_i] - c[min_i]);
        out[max_i] = s;
    }
    out[min_i] = 0.0;
    out
}

#[inline]
fn write_premul(dst: &mut [u8], r: f32, g: f32, b: f32, a: f32) {
    let a_u8 = (a * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
    let r_u8 = ((r * 255.0 + 0.5).clamp(0.0, 255.0) as u8).min(a_u8);
    let g_u8 = ((g * 255.0 + 0.5).clamp(0.0, 255.0) as u8).min(a_u8);
    let b_u8 = ((b * 255.0 + 0.5).clamp(0.0, 255.0) as u8).min(a_u8);
    dst[0] = r_u8;
    dst[1] = g_u8;
    dst[2] = b_u8;
    dst[3] = a_u8;
}

/// Clears destination pixels inside a row range for unbounded composite ops (`src == 0`).
fn clear_row_span_with_clip(
    pixels: &mut [u8],
    width: u32,
    y: u32,
    x0: u32,
    x1: u32,
    clip: Option<&ClipMask>,
) {
    if x0 >= x1 {
        return;
    }
    let row_off = (y as usize) * (width as usize);
    match clip {
        None => {
            let start = (row_off + x0 as usize) * 4;
            let end = (row_off + x1 as usize) * 4;
            if let Some(slice) = pixels.get_mut(start..end) {
                slice.fill(0);
            }
        }
        Some(mask) => {
            for x in x0..x1 {
                let ca = mask.alpha_at(x, y);
                if ca == 0 {
                    continue;
                }
                let off = (row_off + x as usize) * 4;
                if ca == 255 {
                    pixels[off] = 0;
                    pixels[off + 1] = 0;
                    pixels[off + 2] = 0;
                    pixels[off + 3] = 0;
                } else {
                    let keep = 1.0 - f32::from(ca) * (1.0 / 255.0);
                    let r = f32::from(pixels[off]) * (1.0 / 255.0) * keep;
                    let g = f32::from(pixels[off + 1]) * (1.0 / 255.0) * keep;
                    let b = f32::from(pixels[off + 2]) * (1.0 / 255.0) * keep;
                    let a = f32::from(pixels[off + 3]) * (1.0 / 255.0) * keep;
                    write_premul(&mut pixels[off..off + 4], r, g, b, a);
                }
            }
        }
    }
}

/// Returns active `(x0, y0, x1, y1)` pixel bounds intersected with `clip`.
#[inline]
fn clip_bounds(width: u32, height: u32, clip: Option<&ClipMask>) -> (u32, u32, u32, u32) {
    match clip {
        None => (0, 0, width, height),
        Some(m) => {
            if m.is_empty() {
                (0, 0, 0, 0)
            } else {
                let x0 = m.x.min(width);
                let y0 = m.y.min(height);
                let x1 = m.x.saturating_add(m.width).min(width);
                let y1 = m.y.saturating_add(m.height).min(height);
                (x0, y0, x1, y1)
            }
        }
    }
}

// ============================================================================
// Anti-Aliased Scanline Rasterizer
// ============================================================================

#[derive(Clone, Copy)]
struct Edge {
    y0: f64,
    y1: f64,
    x0: f64,
    dx_dy: f64,
    dir: i8,
}

fn collect_edges(
    subpaths: &[Subpath],
    ctm: Transform2D,
    width: u32,
    height: u32,
) -> (Vec<Edge>, f64, f64, f64, f64) {
    let w_f = f64::from(width);
    let h_f = f64::from(height);
    let mut edges: Vec<Edge> = Vec::new();
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;

    let mut tpts: Vec<(f64, f64)> = Vec::new();

    'outer: for sp in subpaths {
        let len = sp.points.len();
        if len < 2 {
            continue;
        }
        // Transform subpath vertices once and cull subpaths completely outside the viewport.
        // Because every subpath is implicitly closed, a closed polygon entirely outside
        // [0, w_f] x [0, h_f] contributes zero net winding to every viewport pixel.
        tpts.clear();
        let mut sp_min_x = f64::INFINITY;
        let mut sp_max_x = f64::NEG_INFINITY;
        let mut sp_min_y = f64::INFINITY;
        let mut sp_max_y = f64::NEG_INFINITY;
        let mut all_finite = true;
        for &p in &sp.points {
            let (tx, ty) = ctm.apply(p.x, p.y);
            if !tx.is_finite() || !ty.is_finite() {
                all_finite = false;
                break;
            }
            sp_min_x = sp_min_x.min(tx);
            sp_max_x = sp_max_x.max(tx);
            sp_min_y = sp_min_y.min(ty);
            sp_max_y = sp_max_y.max(ty);
            tpts.push((tx, ty));
        }
        if !all_finite || sp_max_x <= 0.0 || sp_min_x >= w_f || sp_max_y <= 0.0 || sp_min_y >= h_f {
            continue;
        }
        min_x = min_x.min(sp_min_x);
        max_x = max_x.max(sp_max_x);

        // Per HTML Canvas spec, every subpath is implicitly closed for filling.
        for i in 0..len {
            if edges.len() >= MAX_RASTER_EDGES {
                break 'outer;
            }
            let (tx0, ty0) = tpts[i];
            let (tx1, ty1) = tpts[(i + 1) % len];
            // Edges strictly to the right of the viewport never affect [0, w_f).
            if tx0 >= w_f && tx1 >= w_f {
                continue;
            }
            let dy = ty1 - ty0;
            if dy.abs() < 1e-12 {
                continue;
            }
            let (y0, y1, x0, dx_dy, dir) = if ty0 < ty1 {
                (ty0, ty1, tx0, (tx1 - tx0) / dy, 1i8)
            } else {
                (ty1, ty0, tx1, (tx0 - tx1) / (-dy), -1i8)
            };
            if y1 <= 0.0 || y0 >= h_f {
                continue;
            }
            if !dx_dy.is_finite() {
                continue;
            }
            if y0 < min_y {
                min_y = y0;
            }
            if y1 > max_y {
                max_y = y1;
            }
            edges.push(Edge {
                y0,
                y1,
                x0,
                dx_dy,
                dir,
            });
        }
    }

    (edges, min_x, max_x, min_y, max_y)
}

/// Rasterizes flattened `subpaths` transformed by `ctm` and invokes `emit_row(y, min_x, max_x, covs)`
/// for each scanline row with non-zero coverage.
pub(crate) fn rasterize_subpaths<F>(
    subpaths: &[Subpath],
    ctm: Transform2D,
    fill_rule: FillRule,
    width: u32,
    height: u32,
    row_cov: &mut [f32],
    mut emit_row: F,
) where
    F: FnMut(u32, u32, u32, &[f32]),
{
    if width == 0 || height == 0 || row_cov.len() < width as usize {
        return;
    }
    let (mut edges, _min_x, _max_x, global_min_y, global_max_y) =
        collect_edges(subpaths, ctm, width, height);
    if edges.is_empty() {
        return;
    }

    rasterize_edges(
        &mut edges,
        global_min_y,
        global_max_y,
        fill_rule,
        width,
        height,
        row_cov,
        &mut emit_row,
    );
}

#[allow(clippy::too_many_arguments)]
fn rasterize_edges<F>(
    edges: &mut [Edge],
    global_min_y: f64,
    global_max_y: f64,
    fill_rule: FillRule,
    width: u32,
    height: u32,
    row_cov: &mut [f32],
    emit_row: &mut F,
) where
    F: FnMut(u32, u32, u32, &[f32]),
{
    let w_f = f64::from(width);
    let h_f = f64::from(height);
    edges.sort_unstable_by(|a, b| a.y0.total_cmp(&b.y0));

    let y_start = (global_min_y.floor().max(0.0) as u32).min(height);
    let y_end = (global_max_y.ceil().min(h_f).max(0.0) as u32).min(height);
    if y_start >= y_end {
        return;
    }

    let mut active: Vec<usize> = Vec::with_capacity(32);
    let mut crossings: Vec<(f64, i8)> = Vec::with_capacity(32);
    let mut next_edge = 0usize;

    for y in y_start..y_end {
        let mut row_min_x = width;
        let mut row_max_x = 0u32;

        for s in 0..SUBSAMPLES {
            let sy = f64::from(y) + ((s as f64) + 0.5) / (SUBSAMPLES as f64);

            while next_edge < edges.len() && edges[next_edge].y0 <= sy {
                if edges[next_edge].y1 > sy {
                    active.push(next_edge);
                }
                next_edge += 1;
            }

            crossings.clear();
            let mut initial_winding: i32 = 0;
            let mut i = 0;
            while i < active.len() {
                let e = edges[active[i]];
                if e.y1 <= sy {
                    active.swap_remove(i);
                    continue;
                }
                let x = e.x0 + (sy - e.y0) * e.dx_dy;
                if x.is_finite() {
                    if x <= 0.0 {
                        initial_winding = initial_winding.saturating_add(i32::from(e.dir));
                    } else if x < w_f {
                        crossings.push((x, e.dir));
                    }
                }
                i += 1;
            }

            if crossings.is_empty() && initial_winding == 0 {
                continue;
            }
            if crossings.len() > 1 {
                crossings.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
            }

            let mut winding: i32 = initial_winding;
            let mut inside = match fill_rule {
                FillRule::NonZero => winding != 0,
                FillRule::EvenOdd => (winding & 1) != 0,
            };
            let mut span_start = 0.0f64;

            for &(cx, dir) in &crossings {
                let prev_inside = inside;
                winding = winding.saturating_add(i32::from(dir));
                inside = match fill_rule {
                    FillRule::NonZero => winding != 0,
                    FillRule::EvenOdd => (winding & 1) != 0,
                };
                if !prev_inside && inside {
                    span_start = cx;
                } else if prev_inside && !inside {
                    accumulate_span(
                        span_start,
                        cx,
                        w_f,
                        width,
                        row_cov,
                        &mut row_min_x,
                        &mut row_max_x,
                    );
                }
            }

            if inside {
                accumulate_span(
                    span_start,
                    w_f,
                    w_f,
                    width,
                    row_cov,
                    &mut row_min_x,
                    &mut row_max_x,
                );
            }
        }

        if row_min_x < row_max_x {
            emit_row(y, row_min_x, row_max_x, row_cov);
            row_cov[(row_min_x as usize)..(row_max_x as usize)].fill(0.0);
        }
    }
}

#[inline]
fn accumulate_span(
    x0: f64,
    x1: f64,
    w_f: f64,
    width: u32,
    row_cov: &mut [f32],
    row_min_x: &mut u32,
    row_max_x: &mut u32,
) {
    let sx0 = x0.clamp(0.0, w_f);
    let sx1 = x1.clamp(0.0, w_f);
    if sx1 <= sx0 {
        return;
    }
    let ix0 = (sx0.floor() as u32).min(width);
    let ix1 = (sx1.floor() as u32).min(width);

    if ix0 < *row_min_x {
        *row_min_x = ix0;
    }
    let end_px = (sx1.ceil() as u32).min(width);
    if end_px > *row_max_x {
        *row_max_x = end_px;
    }

    if ix0 == ix1 {
        if ix0 < width {
            row_cov[ix0 as usize] += ((sx1 - sx0) as f32) * SUBSAMPLE_WEIGHT;
        }
        return;
    }

    if ix0 < width {
        let frac0 = 1.0 - (sx0 - f64::from(ix0));
        row_cov[ix0 as usize] += (frac0 as f32) * SUBSAMPLE_WEIGHT;
    }
    let mid_start = ix0.saturating_add(1).min(width);
    let mid_end = ix1.min(width);
    for slot in &mut row_cov[(mid_start as usize)..(mid_end as usize)] {
        *slot += SUBSAMPLE_WEIGHT;
    }
    if ix1 < width {
        let frac1 = sx1 - f64::from(ix1);
        if frac1 > 0.0 {
            row_cov[ix1 as usize] += (frac1 as f32) * SUBSAMPLE_WEIGHT;
        }
    }
}

// ============================================================================
// Clip Mask Rasterization
// ============================================================================

/// Rasterizes flattened `subpaths` transformed by `ctm` into a tightly bounded [`ClipMask`].
///
/// Returns `None` if allocation fails (OOM).
pub(crate) fn rasterize_clip_mask(
    subpaths: &[Subpath],
    ctm: Transform2D,
    fill_rule: FillRule,
    width: u32,
    height: u32,
    row_cov: &mut [f32],
) -> Option<ClipMask> {
    if width == 0 || height == 0 {
        return Some(ClipMask::empty());
    }
    let (mut edges, min_x, max_x, min_y, max_y) = collect_edges(subpaths, ctm, width, height);
    if edges.is_empty() {
        return Some(ClipMask::empty());
    }

    let w_f = f64::from(width);
    let h_f = f64::from(height);
    let bx0 = (min_x.floor().max(0.0) as u32).min(width);
    let bx1 = (max_x.ceil().min(w_f).max(0.0) as u32).min(width);
    let by0 = (min_y.floor().max(0.0) as u32).min(height);
    let by1 = (max_y.ceil().min(h_f).max(0.0) as u32).min(height);
    if bx0 >= bx1 || by0 >= by1 {
        return Some(ClipMask::empty());
    }

    let bw = bx1 - bx0;
    let bh = by1 - by0;
    let len = (bw as usize).checked_mul(bh as usize)?;
    let mut alpha = Vec::new();
    alpha.try_reserve_exact(len).ok()?;
    alpha.resize(len, 0);

    let mut any_nonzero = false;
    rasterize_edges(
        &mut edges,
        min_y,
        max_y,
        fill_rule,
        width,
        height,
        row_cov,
        &mut |y, rmin, rmax, covs| {
            if y < by0 || y >= by1 {
                return;
            }
            let x_start = rmin.max(bx0);
            let x_end = rmax.min(bx1);
            if x_start >= x_end {
                return;
            }
            let row_off = ((y - by0) as usize) * (bw as usize);
            for x in x_start..x_end {
                let cov = covs[x as usize].clamp(0.0, 1.0);
                let v = (cov * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                if v != 0 {
                    any_nonzero = true;
                    alpha[row_off + ((x - bx0) as usize)] = v;
                }
            }
        },
    );

    if !any_nonzero {
        return Some(ClipMask::empty());
    }

    Some(ClipMask {
        x: bx0,
        y: by0,
        width: bw,
        height: bh,
        alpha,
    })
}

// ============================================================================
// Paint Subpaths (with Solid/Gradient, Shadow, Clip, and All 11 Porter-Duff Modes)
// ============================================================================

/// Paints flattened `subpaths` (transformed by `path_ctm`) onto `pixels` using `sampler` and `state`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_subpaths(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    row_cov: &mut [f32],
    subpaths: &[Subpath],
    path_ctm: Transform2D,
    fill_rule: FillRule,
    sampler: &PaintSampler,
    state: &DrawingState,
) {
    if width == 0 || height == 0 {
        return;
    }
    let clip = state.clip_mask.as_deref();
    let (cx0, cy0, cx1, cy1) = clip_bounds(width, height, clip);
    if cx0 >= cx1 || cy0 >= cy1 {
        return;
    }

    if !state.filter.is_none()
        && paint_filtered(
            pixels, width, height, subpaths, path_ctm, fill_rule, sampler, state,
        )
    {
        return;
    }

    let op = state.global_composite_operation;

    // Render drop shadow first when enabled.
    if state.should_draw_shadow() && !matches!(sampler, PaintSampler::Empty) {
        render_subpaths_shadow(
            pixels, width, height, subpaths, path_ctm, fill_rule, sampler, state, clip,
        );
    }

    // If shadow already cleared outside area for Copy, composite foreground over shadow.
    let fg_op = if state.should_draw_shadow() && op == CompositeOperation::Copy {
        CompositeOperation::SourceOver
    } else {
        op
    };

    if matches!(sampler, PaintSampler::Empty) {
        if fg_op.clears_outside_source() {
            for y in cy0..cy1 {
                clear_row_span_with_clip(pixels, width, y, cx0, cx1, clip);
            }
        }
        return;
    }

    let clears_outside = fg_op.clears_outside_source();
    let mut next_unclear_y = cy0;

    rasterize_subpaths(
        subpaths,
        path_ctm,
        fill_rule,
        width,
        height,
        row_cov,
        |y, rmin, rmax, covs| {
            if y < cy0 || y >= cy1 {
                return;
            }
            if clears_outside {
                while next_unclear_y < y {
                    clear_row_span_with_clip(pixels, width, next_unclear_y, cx0, cx1, clip);
                    next_unclear_y += 1;
                }
                next_unclear_y = y + 1;
            }

            let row_off = (y as usize) * (width as usize);
            let py = f64::from(y) + 0.5;

            if clears_outside {
                let x_start = rmin.max(cx0);
                let x_end = rmax.min(cx1);
                if x_start > cx0 {
                    clear_row_span_with_clip(pixels, width, y, cx0, x_start.min(cx1), clip);
                }
                for x in x_start..x_end {
                    let ca = match clip {
                        Some(m) => m.alpha_at(x, y),
                        None => 255,
                    };
                    if ca == 0 {
                        continue;
                    }
                    let cov = covs[x as usize].clamp(0.0, 1.0);
                    let src = if cov > 0.0 {
                        let p = sampler.sample_premul(f64::from(x) + 0.5, py);
                        [p[0] * cov, p[1] * cov, p[2] * cov, p[3] * cov]
                    } else {
                        [0.0; 4]
                    };
                    let off = (row_off + x as usize) * 4;
                    composite_pixel(&mut pixels[off..off + 4], src, fg_op, ca);
                }
                if x_end < cx1 {
                    clear_row_span_with_clip(pixels, width, y, x_end.max(cx0), cx1, clip);
                }
            } else {
                let x_start = rmin.max(cx0);
                let x_end = rmax.min(cx1);
                for x in x_start..x_end {
                    let cov = covs[x as usize].clamp(0.0, 1.0);
                    if cov <= 0.0 {
                        continue;
                    }
                    let ca = match clip {
                        Some(m) => m.alpha_at(x, y),
                        None => 255,
                    };
                    if ca == 0 {
                        continue;
                    }
                    let p = sampler.sample_premul(f64::from(x) + 0.5, py);
                    let src = [p[0] * cov, p[1] * cov, p[2] * cov, p[3] * cov];
                    let off = (row_off + x as usize) * 4;
                    composite_pixel(&mut pixels[off..off + 4], src, fg_op, ca);
                }
            }
        },
    );

    if clears_outside {
        while next_unclear_y < cy1 {
            clear_row_span_with_clip(pixels, width, next_unclear_y, cx0, cx1, clip);
            next_unclear_y += 1;
        }
    }
}

/// Clears pixels covered by transformed `subpaths`, honoring `clip_mask`.
pub(crate) fn clear_subpaths(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    row_cov: &mut [f32],
    subpaths: &[Subpath],
    path_ctm: Transform2D,
    clip: Option<&ClipMask>,
) {
    if width == 0 || height == 0 {
        return;
    }
    let (cx0, cy0, cx1, cy1) = clip_bounds(width, height, clip);
    if cx0 >= cx1 || cy0 >= cy1 {
        return;
    }

    rasterize_subpaths(
        subpaths,
        path_ctm,
        FillRule::NonZero,
        width,
        height,
        row_cov,
        |y, rmin, rmax, covs| {
            if y < cy0 || y >= cy1 {
                return;
            }
            let x_start = rmin.max(cx0);
            let x_end = rmax.min(cx1);
            let row_off = (y as usize) * (width as usize);
            for x in x_start..x_end {
                let cov = covs[x as usize].clamp(0.0, 1.0);
                if cov <= 0.0 {
                    continue;
                }
                let ca = match clip {
                    Some(m) => m.alpha_at(x, y),
                    None => 255,
                };
                if ca == 0 {
                    continue;
                }
                let clear = (cov * f32::from(ca) * (1.0 / 255.0)).clamp(0.0, 1.0);
                let off = (row_off + x as usize) * 4;
                if clear >= 1.0 - 1e-6 {
                    pixels[off] = 0;
                    pixels[off + 1] = 0;
                    pixels[off + 2] = 0;
                    pixels[off + 3] = 0;
                } else {
                    let keep = 1.0 - clear;
                    let r = f32::from(pixels[off]) * (1.0 / 255.0) * keep;
                    let g = f32::from(pixels[off + 1]) * (1.0 / 255.0) * keep;
                    let b = f32::from(pixels[off + 2]) * (1.0 / 255.0) * keep;
                    let a = f32::from(pixels[off + 3]) * (1.0 / 255.0) * keep;
                    write_premul(&mut pixels[off..off + 4], r, g, b, a);
                }
            }
        },
    );
}

// ============================================================================
// Bounded Separable Gaussian Drop Shadow
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn render_subpaths_shadow(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    subpaths: &[Subpath],
    path_ctm: Transform2D,
    fill_rule: FillRule,
    sampler: &PaintSampler,
    state: &DrawingState,
    clip: Option<&ClipMask>,
) {
    // Compute shape bounding box in device coordinates.
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for sp in subpaths {
        for &p in &sp.points {
            let (tx, ty) = path_ctm.apply(p.x, p.y);
            if tx.is_finite() && ty.is_finite() {
                min_x = min_x.min(tx);
                min_y = min_y.min(ty);
                max_x = max_x.max(tx);
                max_y = max_y.max(ty);
            }
        }
    }
    if !(min_x < max_x && min_y < max_y) {
        return;
    }

    let blur = state.shadow_blur.clamp(0.0, MAX_SHADOW_BLUR);
    let sigma = blur * 0.5;
    let radius = if sigma > 1e-3 {
        ((sigma * 3.0).ceil() as usize).min(MAX_SHADOW_KERNEL_RADIUS)
    } else {
        0
    };
    let r_f = radius as f64;
    let ox = state.shadow_offset_x;
    let oy = state.shadow_offset_y;

    // Intersect destination shadow bounds with canvas bounds.
    let dst_x0 = ((min_x + ox - r_f).floor().max(0.0) as i64).min(i64::from(width));
    let dst_y0 = ((min_y + oy - r_f).floor().max(0.0) as i64).min(i64::from(height));
    let dst_x1 = ((max_x + ox + r_f).ceil().max(0.0) as i64).min(i64::from(width));
    let dst_y1 = ((max_y + oy + r_f).ceil().max(0.0) as i64).min(i64::from(height));
    if dst_x0 >= dst_x1 || dst_y0 >= dst_y1 {
        return;
    }

    // Source alpha scratch area shifted into positive buffer coordinates.
    let pad = radius as i64 + 1;
    let src_x0 = ((dst_x0 as f64 - ox).floor() as i64) - pad;
    let src_y0 = ((dst_y0 as f64 - oy).floor() as i64) - pad;
    let src_x1 = ((dst_x1 as f64 - ox).ceil() as i64) + pad;
    let src_y1 = ((dst_y1 as f64 - oy).ceil() as i64) + pad;

    let buf_w = usize::try_from(src_x1 - src_x0).ok();
    let buf_h = usize::try_from(src_y1 - src_y0).ok();
    let (Some(bw), Some(bh)) = (buf_w, buf_h) else {
        return;
    };
    let Some(buf_len) = bw.checked_mul(bh) else {
        return;
    };
    if buf_len == 0
        || buf_len > MAX_SHADOW_PIXELS
        || bw > u32::MAX as usize
        || bh > u32::MAX as usize
    {
        return;
    }

    let mut alpha_buf = Vec::new();
    if alpha_buf.try_reserve_exact(buf_len).is_err() {
        return;
    }
    alpha_buf.resize(buf_len, 0.0f32);

    let mut scratch_row = Vec::new();
    if scratch_row.try_reserve_exact(bw).is_err() {
        return;
    }
    scratch_row.resize(bw, 0.0f32);

    // Rasterize shape into shifted buffer coordinates.
    let shift = Transform2D::translation(-(src_x0 as f64), -(src_y0 as f64));
    let shifted_ctm = shift.multiply(path_ctm);
    rasterize_subpaths(
        subpaths,
        shifted_ctm,
        fill_rule,
        bw as u32,
        bh as u32,
        &mut scratch_row,
        |y, rmin, rmax, covs| {
            let row_off = (y as usize) * bw;
            let dev_y = (src_y0 + i64::from(y)) as f64 + 0.5;
            for x in rmin..rmax {
                let cov = covs[x as usize].clamp(0.0, 1.0);
                if cov <= 0.0 {
                    continue;
                }
                let dev_x = (src_x0 + i64::from(x)) as f64 + 0.5;
                let paint_a = sampler.sample_premul(dev_x, dev_y)[3];
                alpha_buf[row_off + x as usize] = (paint_a * cov).clamp(0.0, 1.0);
            }
        },
    );

    if radius > 0 {
        gaussian_blur_alpha(&mut alpha_buf, bw, bh, sigma, radius);
    }

    composite_shadow_alpha(
        pixels,
        width,
        height,
        &alpha_buf,
        bw,
        bh,
        src_x0,
        src_y0,
        dst_x0 as u32,
        dst_y0 as u32,
        dst_x1 as u32,
        dst_y1 as u32,
        ox,
        oy,
        state.shadow_color,
        state.global_composite_operation,
        clip,
    );
}

#[allow(clippy::too_many_arguments)]
fn composite_shadow_alpha(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    alpha_buf: &[f32],
    bw: usize,
    bh: usize,
    src_x0: i64,
    src_y0: i64,
    dst_x0: u32,
    dst_y0: u32,
    dst_x1: u32,
    dst_y1: u32,
    ox: f64,
    oy: f64,
    shadow_color: Rgba,
    op: CompositeOperation,
    clip: Option<&ClipMask>,
) {
    let sc_r = f32::from(shadow_color.r) * (1.0 / 255.0);
    let sc_g = f32::from(shadow_color.g) * (1.0 / 255.0);
    let sc_b = f32::from(shadow_color.b) * (1.0 / 255.0);
    let sc_a = f32::from(shadow_color.a) * (1.0 / 255.0);

    let (cx0, cy0, cx1, cy1) = clip_bounds(width, height, clip);
    let y0 = dst_y0.max(cy0);
    let y1 = dst_y1.min(cy1);
    let x0 = dst_x0.max(cx0);
    let x1 = dst_x1.min(cx1);

    let clears_outside = op.clears_outside_source();
    if clears_outside {
        for y in cy0..y0 {
            clear_row_span_with_clip(pixels, width, y, cx0, cx1, clip);
        }
    }

    for y in y0..y1 {
        if clears_outside && x0 > cx0 {
            clear_row_span_with_clip(pixels, width, y, cx0, x0, clip);
        }
        let fy = (f64::from(y) - oy) - (src_y0 as f64);
        let row_off = (y as usize) * (width as usize);
        for x in x0..x1 {
            let ca = match clip {
                Some(m) => m.alpha_at(x, y),
                None => 255,
            };
            if ca == 0 {
                continue;
            }
            let fx = (f64::from(x) - ox) - (src_x0 as f64);
            let a = sample_alpha_bilinear(alpha_buf, bw, bh, fx, fy) * sc_a;
            if a <= 0.0 && !clears_outside {
                continue;
            }
            let src = [sc_r * a, sc_g * a, sc_b * a, a];
            let off = (row_off + x as usize) * 4;
            composite_pixel(&mut pixels[off..off + 4], src, op, ca);
        }
        if clears_outside && x1 < cx1 {
            clear_row_span_with_clip(pixels, width, y, x1, cx1, clip);
        }
    }

    if clears_outside {
        for y in y1..cy1 {
            clear_row_span_with_clip(pixels, width, y, cx0, cx1, clip);
        }
    }
}

#[inline]
pub(crate) fn sample_alpha_bilinear(buf: &[f32], bw: usize, bh: usize, fx: f64, fy: f64) -> f32 {
    let x0 = fx.floor() as isize;
    let y0 = fy.floor() as isize;
    let wx = (fx - (x0 as f64)) as f32;
    let wy = (fy - (y0 as f64)) as f32;

    let get = |x: isize, y: isize| -> f32 {
        if x < 0 || y < 0 || (x as usize) >= bw || (y as usize) >= bh {
            0.0
        } else {
            buf[(y as usize) * bw + (x as usize)]
        }
    };

    let c00 = get(x0, y0);
    let c10 = get(x0 + 1, y0);
    let c01 = get(x0, y0 + 1);
    let c11 = get(x0 + 1, y0 + 1);

    let top = c00 + (c10 - c00) * wx;
    let bot = c01 + (c11 - c01) * wx;
    (top + (bot - top) * wy).clamp(0.0, 1.0)
}

pub(crate) fn gaussian_blur_alpha(buf: &mut [f32], w: usize, h: usize, sigma: f64, radius: usize) {
    if w == 0 || h == 0 || radius == 0 {
        return;
    }
    let mut temp = Vec::new();
    if temp.try_reserve_exact(buf.len()).is_err() {
        return;
    }
    temp.resize(buf.len(), 0.0f32);

    // Use exact separable Gaussian convolution for small kernels, and O(w*h) 3-pass
    // sliding-window box blur (independent of radius!) for large radii.
    if radius <= 10 {
        let kernel_len = radius * 2 + 1;
        let mut kernel = Vec::with_capacity(kernel_len);
        let denom = 2.0 * sigma * sigma;
        let mut sum = 0.0f64;
        for i in 0..kernel_len {
            let d = (i as isize - radius as isize) as f64;
            let v = (-d * d / denom).exp();
            kernel.push(v as f32);
            sum += v;
        }
        let inv_sum = (1.0 / sum) as f32;
        for k in &mut kernel {
            *k *= inv_sum;
        }

        for y in 0..h {
            let row = y * w;
            for x in 0..w {
                let mut acc = 0.0f32;
                for (ki, &kw) in kernel.iter().enumerate() {
                    let sx = x as isize + ki as isize - radius as isize;
                    if sx >= 0 && (sx as usize) < w {
                        acc += buf[row + sx as usize] * kw;
                    }
                }
                temp[row + x] = acc;
            }
        }
        for y in 0..h {
            let dst_row = y * w;
            for x in 0..w {
                let mut acc = 0.0f32;
                for (ki, &kw) in kernel.iter().enumerate() {
                    let sy = y as isize + ki as isize - radius as isize;
                    if sy >= 0 && (sy as usize) < h {
                        acc += temp[(sy as usize) * w + x] * kw;
                    }
                }
                buf[dst_row + x] = acc.clamp(0.0, 1.0);
            }
        }
        return;
    }

    // 3-pass sliding box blur approximating Gaussian with variance sigma^2 (O(w*h)).
    let box_r = (((12.0 * sigma * sigma / 3.0 + 1.0).sqrt() - 1.0) * 0.5)
        .round()
        .clamp(1.0, MAX_SHADOW_KERNEL_RADIUS as f64) as usize;
    let inv_win = 1.0 / ((2 * box_r + 1) as f32);
    for _ in 0..3 {
        // Horizontal sliding window.
        for y in 0..h {
            let row = y * w;
            let mut sum = 0.0f32;
            for x in 0..=box_r.min(w - 1) {
                sum += buf[row + x];
            }
            for x in 0..w {
                temp[row + x] = sum * inv_win;
                let add_x = x + box_r + 1;
                if add_x < w {
                    sum += buf[row + add_x];
                }
                if let Some(sub_x) = x.checked_sub(box_r) {
                    sum -= buf[row + sub_x];
                }
            }
        }
        // Vertical sliding window.
        for x in 0..w {
            let mut sum = 0.0f32;
            for y in 0..=box_r.min(h - 1) {
                sum += temp[y * w + x];
            }
            for y in 0..h {
                buf[y * w + x] = (sum * inv_win).clamp(0.0, 1.0);
                let add_y = y + box_r + 1;
                if add_y < h {
                    sum += temp[add_y * w + x];
                }
                if let Some(sub_y) = y.checked_sub(box_r) {
                    sum -= temp[sub_y * w + x];
                }
            }
        }
    }
}

// ============================================================================
// Stroke Expansion (Dashing, Caps, Joins, Miter Limit)
// ============================================================================

/// Expands flattened user-space `subpaths` into positive-winding polygon rings
/// ready to be rasterized with [`FillRule::NonZero`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn expand_stroke(
    subpaths: &[Subpath],
    line_width: f64,
    line_cap: LineCap,
    line_join: LineJoin,
    miter_limit: f64,
    line_dash: &[f64],
    line_dash_offset: f64,
    ctm_scale: f64,
) -> Vec<Subpath> {
    if !line_width.is_finite() || line_width <= 0.0 {
        return Vec::new();
    }
    let scale = if ctm_scale.is_finite() && ctm_scale > 1e-6 {
        ctm_scale
    } else {
        1.0
    };
    let half_w = (line_width * 0.5).min(MAX_STROKE_HALF_WIDTH);
    let ml = if miter_limit.is_finite() && miter_limit > 0.0 {
        miter_limit
    } else {
        10.0
    };

    // Apply dashing if non-empty with positive total period.
    let dashed_owned: Vec<Subpath>;
    let work: &[Subpath] = if !line_dash.is_empty() {
        let period: f64 = line_dash.iter().copied().sum();
        if period.is_finite() && period > 1e-12 {
            dashed_owned = dash_subpaths(subpaths, line_dash, line_dash_offset, period);
            &dashed_owned
        } else {
            subpaths
        }
    } else {
        subpaths
    };

    let mut rings: Vec<Subpath> = Vec::new();
    let arc_steps = ((half_w * scale * 0.5).ceil() as usize).clamp(6, MAX_ARC_STEPS);

    for sp in work {
        if rings.len() >= MAX_STROKE_RINGS {
            break;
        }
        let pts = &sp.points;
        if pts.is_empty() {
            continue;
        }

        // Collect non-degenerate segments `(p0, p1, unit_tangent)`.
        let mut segs: Vec<(Point, Point, Point)> = Vec::new();
        let seg_count = if sp.closed {
            pts.len()
        } else {
            pts.len().saturating_sub(1)
        };
        for i in 0..seg_count {
            let p0 = pts[i];
            let p1 = pts[(i + 1) % pts.len()];
            let dx = p1.x - p0.x;
            let dy = p1.y - p0.y;
            let len = dx.hypot(dy);
            if len.is_finite() && len > 1e-12 {
                segs.push((p0, p1, Point::new(dx / len, dy / len)));
            }
        }

        if segs.is_empty() {
            // Degenerate zero-length subpath: draw cap dot for Round/Square.
            let p = pts[0];
            if p.is_finite() {
                match line_cap {
                    LineCap::Butt => {}
                    LineCap::Square => {
                        push_positive_ring(
                            &mut rings,
                            vec![
                                Point::new(p.x - half_w, p.y - half_w),
                                Point::new(p.x + half_w, p.y - half_w),
                                Point::new(p.x + half_w, p.y + half_w),
                                Point::new(p.x - half_w, p.y + half_w),
                            ],
                        );
                    }
                    LineCap::Round => {
                        let circle =
                            build_circle_ring(p, half_w, (arc_steps * 2).min(MAX_ARC_STEPS));
                        push_positive_ring(&mut rings, circle);
                    }
                }
            }
            continue;
        }

        // Emit quads for every segment.
        for &(p0, p1, t) in &segs {
            if rings.len() >= MAX_STROKE_RINGS {
                break;
            }
            let nx = -t.y * half_w;
            let ny = t.x * half_w;
            push_positive_ring(
                &mut rings,
                vec![
                    Point::new(p0.x - nx, p0.y - ny),
                    Point::new(p1.x - nx, p1.y - ny),
                    Point::new(p1.x + nx, p1.y + ny),
                    Point::new(p0.x + nx, p0.y + ny),
                ],
            );
        }

        // Emit line joins between consecutive segments.
        let join_count = if sp.closed {
            segs.len()
        } else {
            segs.len().saturating_sub(1)
        };
        for i in 0..join_count {
            if rings.len() >= MAX_STROKE_RINGS {
                break;
            }
            let (_, vertex, t0) = segs[i];
            let (_, _, t1) = segs[(i + 1) % segs.len()];
            emit_join(&mut rings, vertex, t0, t1, half_w, line_join, ml, arc_steps);
        }

        // Emit line caps on open subpaths.
        if !sp.closed {
            let (start_pt, _, start_t) = segs[0];
            let (_, end_pt, end_t) = segs[segs.len() - 1];
            emit_cap(
                &mut rings,
                start_pt,
                Point::new(-start_t.x, -start_t.y),
                half_w,
                line_cap,
                arc_steps,
            );
            emit_cap(&mut rings, end_pt, end_t, half_w, line_cap, arc_steps);
        }
    }

    rings
}

fn dash_subpaths(
    subpaths: &[Subpath],
    pattern: &[f64],
    dash_offset: f64,
    period: f64,
) -> Vec<Subpath> {
    let mut out = Vec::new();
    let offset = if dash_offset.is_finite() {
        dash_offset.rem_euclid(period)
    } else {
        0.0
    };

    for sp in subpaths {
        if out.len() >= MAX_DASH_SEGMENTS {
            break;
        }
        let pts = &sp.points;
        if pts.len() < 2 {
            continue;
        }

        // Advance initial dash state by `offset` (each subpath starts fresh per spec).
        let mut dash_idx = 0usize;
        let mut rem_in_dash = pattern[0];
        let mut advance = offset;
        let mut guard = 0usize;
        while advance > 0.0 && guard < pattern.len() * 2 {
            guard += 1;
            if advance < rem_in_dash {
                rem_in_dash -= advance;
                advance = 0.0;
            } else {
                advance -= rem_in_dash;
                dash_idx = (dash_idx + 1) % pattern.len();
                rem_in_dash = pattern[dash_idx];
            }
        }

        let mut is_on = dash_idx.is_multiple_of(2);
        let mut cur_dash: Option<Vec<Point>> = is_on.then(|| vec![pts[0]]);

        let seg_count = if sp.closed { pts.len() } else { pts.len() - 1 };

        'seg_loop: for i in 0..seg_count {
            let mut a = pts[i];
            let b = pts[(i + 1) % pts.len()];
            let dx = b.x - a.x;
            let dy = b.y - a.y;
            let mut seg_rem = dx.hypot(dy);
            if !seg_rem.is_finite() || seg_rem <= 1e-12 {
                continue;
            }
            let ux = dx / seg_rem;
            let uy = dy / seg_rem;

            while seg_rem > 1e-12 {
                if out.len() >= MAX_DASH_SEGMENTS {
                    break 'seg_loop;
                }
                if rem_in_dash <= 1e-12 {
                    // Zero-length dash or gap: toggle state cleanly.
                    if is_on && let Some(dpts) = cur_dash.take() {
                        out.push(Subpath {
                            points: dpts,
                            closed: false,
                        });
                    }
                    dash_idx = (dash_idx + 1) % pattern.len();
                    rem_in_dash = pattern[dash_idx];
                    is_on = dash_idx.is_multiple_of(2);
                    if is_on {
                        cur_dash = Some(vec![a]);
                    }
                    // Guard against consecutive zero entries.
                    if rem_in_dash <= 1e-12 {
                        let start_idx = dash_idx;
                        while rem_in_dash <= 1e-12 {
                            dash_idx = (dash_idx + 1) % pattern.len();
                            rem_in_dash = pattern[dash_idx];
                            if dash_idx == start_idx {
                                break 'seg_loop;
                            }
                        }
                        is_on = dash_idx.is_multiple_of(2);
                        cur_dash = is_on.then(|| vec![a]);
                    }
                    continue;
                }

                let step = seg_rem.min(rem_in_dash);
                let next_pt = if (seg_rem - step).abs() <= 1e-12 {
                    b
                } else {
                    Point::new(a.x + ux * step, a.y + uy * step)
                };

                if is_on && let Some(dpts) = cur_dash.as_mut() {
                    dpts.push(next_pt);
                }

                a = next_pt;
                seg_rem -= step;
                rem_in_dash -= step;

                if rem_in_dash <= 1e-12 {
                    if is_on && let Some(dpts) = cur_dash.take() {
                        out.push(Subpath {
                            points: dpts,
                            closed: false,
                        });
                    }
                    dash_idx = (dash_idx + 1) % pattern.len();
                    rem_in_dash = pattern[dash_idx];
                    is_on = dash_idx.is_multiple_of(2);
                    if is_on {
                        cur_dash = Some(vec![a]);
                    }
                }
            }
        }

        if let Some(dpts) = cur_dash
            && dpts.len() >= 2
            && out.len() < MAX_DASH_SEGMENTS
        {
            out.push(Subpath {
                points: dpts,
                closed: false,
            });
        }
    }

    out
}

fn emit_cap(
    rings: &mut Vec<Subpath>,
    p: Point,
    outward_t: Point,
    half_w: f64,
    cap: LineCap,
    arc_steps: usize,
) {
    if rings.len() >= MAX_STROKE_RINGS {
        return;
    }
    match cap {
        LineCap::Butt => {}
        LineCap::Square => {
            let nx = -outward_t.y * half_w;
            let ny = outward_t.x * half_w;
            let ex = outward_t.x * half_w;
            let ey = outward_t.y * half_w;
            push_positive_ring(
                rings,
                vec![
                    Point::new(p.x - nx, p.y - ny),
                    Point::new(p.x + ex - nx, p.y + ey - ny),
                    Point::new(p.x + ex + nx, p.y + ey + ny),
                    Point::new(p.x + nx, p.y + ny),
                ],
            );
        }
        LineCap::Round => {
            let start_angle = (-outward_t.x).atan2(outward_t.y);
            let mut pts = Vec::with_capacity(arc_steps + 2);
            pts.push(p);
            for i in 0..=arc_steps {
                let frac = (i as f64) / (arc_steps as f64);
                let ang = start_angle + frac * PI;
                let (s, c) = ang.sin_cos();
                pts.push(Point::new(p.x + c * half_w, p.y + s * half_w));
            }
            push_positive_ring(rings, pts);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_join(
    rings: &mut Vec<Subpath>,
    p: Point,
    t0: Point,
    t1: Point,
    half_w: f64,
    join: LineJoin,
    miter_limit: f64,
    arc_steps: usize,
) {
    let cross = t0.x * t1.y - t0.y * t1.x;
    let dot = (t0.x * t1.x + t0.y * t1.y).clamp(-1.0, 1.0);

    if cross.abs() <= 1e-12 {
        if dot < 0.0 && join == LineJoin::Round {
            // 180-degree reversal with round join.
            emit_cap(rings, p, t0, half_w, LineCap::Round, arc_steps);
        }
        return;
    }

    let (on0, on1) = if cross > 0.0 {
        // Turning clockwise in +y down -> outer normals are -n0 and -n1.
        (Point::new(t0.y, -t0.x), Point::new(t1.y, -t1.x))
    } else {
        // Turning counter-clockwise -> outer normals are +n0 and +n1.
        (Point::new(-t0.y, t0.x), Point::new(-t1.y, t1.x))
    };

    let o0 = Point::new(p.x + on0.x * half_w, p.y + on0.y * half_w);
    let o1 = Point::new(p.x + on1.x * half_w, p.y + on1.y * half_w);

    match join {
        LineJoin::Bevel => {
            push_positive_ring(rings, vec![p, o0, o1]);
        }
        LineJoin::Miter => {
            let sin_half = ((1.0 + dot) * 0.5).max(0.0).sqrt();
            let miter_ratio = if sin_half > 1e-12 {
                1.0 / sin_half
            } else {
                f64::INFINITY
            };
            if miter_ratio <= miter_limit {
                // Intersect line (o0 + s * t0) with line (o1 + u * t1).
                let s = ((o1.x - o0.x) * t1.y - (o1.y - o0.y) * t1.x) / cross;
                let mx = o0.x + s * t0.x;
                let my = o0.y + s * t0.y;
                if mx.is_finite() && my.is_finite() {
                    push_positive_ring(rings, vec![p, o0, Point::new(mx, my), o1]);
                    return;
                }
            }
            push_positive_ring(rings, vec![p, o0, o1]);
        }
        LineJoin::Round => {
            let a0 = on0.y.atan2(on0.x);
            let a1 = on1.y.atan2(on1.x);
            let mut sweep = a1 - a0;
            if cross > 0.0 {
                if sweep < 0.0 {
                    sweep += TAU;
                }
            } else if sweep > 0.0 {
                sweep -= TAU;
            }
            let steps =
                (((sweep.abs() / PI) * (arc_steps as f64)).ceil() as usize).clamp(2, MAX_ARC_STEPS);
            let mut pts = Vec::with_capacity(steps + 2);
            pts.push(p);
            for i in 0..=steps {
                let frac = (i as f64) / (steps as f64);
                let ang = a0 + sweep * frac;
                let (s, c) = ang.sin_cos();
                pts.push(Point::new(p.x + c * half_w, p.y + s * half_w));
            }
            push_positive_ring(rings, pts);
        }
    }
}

fn build_circle_ring(center: Point, radius: f64, steps: usize) -> Vec<Point> {
    let n = steps.clamp(8, MAX_ARC_STEPS);
    let mut pts = Vec::with_capacity(n);
    for i in 0..n {
        let ang = (i as f64) * TAU / (n as f64);
        let (s, c) = ang.sin_cos();
        pts.push(Point::new(center.x + c * radius, center.y + s * radius));
    }
    pts
}

/// Ensures every emitted stroke polygon has positive signed area so `FillRule::NonZero`
/// produces their exact union without self-canceling overlaps.
fn push_positive_ring(rings: &mut Vec<Subpath>, mut pts: Vec<Point>) {
    if pts.len() < 3 || rings.len() >= MAX_STROKE_RINGS {
        return;
    }
    let mut area2 = 0.0f64;
    for i in 0..pts.len() {
        let a = pts[i];
        let b = pts[(i + 1) % pts.len()];
        if !a.is_finite() || !b.is_finite() {
            return;
        }
        area2 += a.x * b.y - b.x * a.y;
    }
    if area2.abs() <= 1e-12 {
        return;
    }
    if area2 < 0.0 {
        pts.reverse();
    }
    rings.push(Subpath {
        points: pts,
        closed: true,
    });
}

// ============================================================================
// Filtered Drawing: a Premultiplied Layer, the Filter, its Shadow, Compositing
// ============================================================================

/// Most pixels of the layer a filtered shape is drawn into (64 MiB of
/// premultiplied `f32` RGBA). A larger one is drawn without its filter.
pub(crate) const MAX_LAYER_PIXELS: usize = 4 * 1024 * 1024;

/// Device-space bounds `(min_x, min_y, max_x, max_y)` of transformed subpaths.
fn device_bounds(subpaths: &[Subpath], ctm: Transform2D) -> Option<(f64, f64, f64, f64)> {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for sp in subpaths {
        for &p in &sp.points {
            let (tx, ty) = ctm.apply(p.x, p.y);
            if tx.is_finite() && ty.is_finite() {
                min_x = min_x.min(tx);
                min_y = min_y.min(ty);
                max_x = max_x.max(tx);
                max_y = max_y.max(ty);
            }
        }
    }
    (min_x < max_x && min_y < max_y).then_some((min_x, min_y, max_x, max_y))
}

/// The HTML drawing model with a filter: the shape is rendered into layer A,
/// the filter makes B from it, B's alpha casts the shadow, and B is
/// composited. Returns `false`, having drawn nothing, if the layer would be
/// over [`MAX_LAYER_PIXELS`] or memory ran out; the caller then draws without
/// the filter.
#[allow(clippy::too_many_arguments)]
fn paint_filtered(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    subpaths: &[Subpath],
    path_ctm: Transform2D,
    fill_rule: FillRule,
    sampler: &PaintSampler,
    state: &DrawingState,
) -> bool {
    let clip = state.clip_mask.as_deref();
    let (cx0, cy0, cx1, cy1) = clip_bounds(width, height, clip);
    let op = state.global_composite_operation;
    let filter = &state.filter;
    let ga = state.global_alpha.clamp(0.0, 1.0) as f32;
    let margin = filter.margin().ceil();

    // The layer: the shape's bounds grown by what the filter can move, within
    // the canvas grown by the same (content further out cannot reach it).
    let mut layer: Vec<[f32; 4]> = Vec::new();
    let (mut lx0, mut ly0, mut lw, mut lh) = (0i64, 0i64, 0usize, 0usize);
    if let Some((min_x, min_y, max_x, max_y)) = device_bounds(subpaths, path_ctm)
        && !sampler.is_empty()
        && ga > 0.0
    {
        let x0 = (min_x - margin).floor().max(-margin);
        let y0 = (min_y - margin).floor().max(-margin);
        let x1 = (max_x + margin).ceil().min(f64::from(width) + margin);
        let y1 = (max_y + margin).ceil().min(f64::from(height) + margin);
        if x0 < x1 && y0 < y1 {
            let w = (x1 - x0) as usize;
            let h = (y1 - y0) as usize;
            let Some(n) = w.checked_mul(h) else {
                return false;
            };
            if n > MAX_LAYER_PIXELS || w > u32::MAX as usize || h > u32::MAX as usize {
                return false;
            }
            if layer.try_reserve_exact(n).is_err() {
                return false;
            }
            layer.resize(n, [0.0; 4]);
            let mut scratch = Vec::new();
            if scratch.try_reserve_exact(w).is_err() {
                return false;
            }
            scratch.resize(w, 0.0f32);
            (lx0, ly0, lw, lh) = (x0 as i64, y0 as i64, w, h);
            // Image A without global alpha: the sampler has it, so divide it out.
            let undo_ga = 1.0 / ga;
            let shift = Transform2D::translation(-(lx0 as f64), -(ly0 as f64));
            rasterize_subpaths(
                subpaths,
                shift.multiply(path_ctm),
                fill_rule,
                w as u32,
                h as u32,
                &mut scratch,
                |y, rmin, rmax, covs| {
                    let dev_y = (ly0 + i64::from(y)) as f64 + 0.5;
                    let row = (y as usize) * w;
                    for x in rmin..rmax {
                        let cov = covs[x as usize].clamp(0.0, 1.0);
                        if cov <= 0.0 {
                            continue;
                        }
                        let dev_x = (lx0 + i64::from(x)) as f64 + 0.5;
                        let p = sampler.sample_premul(dev_x, dev_y);
                        let k = cov * undo_ga;
                        layer[row + x as usize] = [
                            (p[0] * k).min(1.0),
                            (p[1] * k).min(1.0),
                            (p[2] * k).min(1.0),
                            (p[3] * k).min(1.0),
                        ];
                    }
                },
            );
            if !filter.apply(&mut layer, w, h) {
                return false;
            }
            for px in layer.iter_mut() {
                for c in px.iter_mut() {
                    *c *= ga;
                }
            }
        }
    }

    let draw_shadow = state.should_draw_shadow() && !layer.is_empty();
    if draw_shadow {
        shadow_from_layer(pixels, width, height, &layer, lx0, ly0, lw, lh, state, clip);
    }
    let fg_op = if draw_shadow && op == CompositeOperation::Copy {
        CompositeOperation::SourceOver
    } else {
        op
    };
    let clears_outside = fg_op.clears_outside_source();
    if layer.is_empty() && !clears_outside {
        return true;
    }

    for y in cy0..cy1 {
        let ly = i64::from(y) - ly0;
        let row_off = (y as usize) * (width as usize);
        for x in cx0..cx1 {
            let lx = i64::from(x) - lx0;
            let src = if !layer.is_empty()
                && (0..lw as i64).contains(&lx)
                && (0..lh as i64).contains(&ly)
            {
                layer[(ly as usize) * lw + lx as usize]
            } else {
                [0.0; 4]
            };
            if !clears_outside && src[3] <= 0.0 {
                continue;
            }
            let ca = match clip {
                Some(m) => m.alpha_at(x, y),
                None => 255,
            };
            if ca == 0 {
                continue;
            }
            let off = (row_off + x as usize) * 4;
            composite_pixel(&mut pixels[off..off + 4], src, fg_op, ca);
        }
    }
    true
}

/// The canvas shadow (shadowColor, shadowBlur, shadowOffset) of a filtered layer.
#[allow(clippy::too_many_arguments)]
fn shadow_from_layer(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    layer: &[[f32; 4]],
    lx0: i64,
    ly0: i64,
    lw: usize,
    lh: usize,
    state: &DrawingState,
    clip: Option<&ClipMask>,
) {
    let blur = state.shadow_blur.clamp(0.0, MAX_SHADOW_BLUR);
    let sigma = blur * 0.5;
    let radius = if sigma > 1e-3 {
        ((sigma * 3.0).ceil() as usize).min(MAX_SHADOW_KERNEL_RADIUS)
    } else {
        0
    };
    let pad = radius + 1;
    let bw = lw + 2 * pad;
    let bh = lh + 2 * pad;
    let Some(buf_len) = bw.checked_mul(bh) else {
        return;
    };
    if buf_len == 0 || buf_len > MAX_SHADOW_PIXELS {
        return;
    }
    let mut alpha_buf = Vec::new();
    if alpha_buf.try_reserve_exact(buf_len).is_err() {
        return;
    }
    alpha_buf.resize(buf_len, 0.0f32);
    for y in 0..lh {
        let src = &layer[y * lw..(y + 1) * lw];
        let dst = &mut alpha_buf[(y + pad) * bw + pad..(y + pad) * bw + pad + lw];
        for (d, s) in dst.iter_mut().zip(src) {
            *d = s[3];
        }
    }
    if radius > 0 {
        gaussian_blur_alpha(&mut alpha_buf, bw, bh, sigma, radius);
    }
    let src_x0 = lx0 - pad as i64;
    let src_y0 = ly0 - pad as i64;
    let ox = state.shadow_offset_x;
    let oy = state.shadow_offset_y;
    let clamp_x = |v: f64| (v.max(0.0) as i64).min(i64::from(width)) as u32;
    let clamp_y = |v: f64| (v.max(0.0) as i64).min(i64::from(height)) as u32;
    let dst_x0 = clamp_x((src_x0 as f64 + ox).floor());
    let dst_y0 = clamp_y((src_y0 as f64 + oy).floor());
    let dst_x1 = clamp_x(((src_x0 + bw as i64) as f64 + ox).ceil());
    let dst_y1 = clamp_y(((src_y0 + bh as i64) as f64 + oy).ceil());
    if dst_x0 >= dst_x1 || dst_y0 >= dst_y1 {
        return;
    }
    composite_shadow_alpha(
        pixels,
        width,
        height,
        &alpha_buf,
        bw,
        bh,
        src_x0,
        src_y0,
        dst_x0,
        dst_y0,
        dst_x1,
        dst_y1,
        ox,
        oy,
        state.shadow_color,
        state.global_composite_operation,
        clip,
    );
}

// ============================================================================
// Transformed `drawImage` (through the paint pipeline)
// ============================================================================

/// Draws a sub-rectangle `(sx, sy, sw, sh)` of `image` into `(dx, dy, dw, dh)` honoring
/// the active 2D transform, clipping mask, `global_alpha`, image smoothing, filter,
/// drop shadow, and compositing op.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_image_raster(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    row_cov: &mut [f32],
    image: &ImageData,
    sx: f64,
    sy: f64,
    sw: f64,
    sh: f64,
    dx: f64,
    dy: f64,
    dw: f64,
    dh: f64,
    state: &DrawingState,
) {
    if width == 0
        || height == 0
        || image.width() == 0
        || image.height() == 0
        || !sx.is_finite()
        || !sy.is_finite()
        || !sw.is_finite()
        || !sh.is_finite()
        || !dx.is_finite()
        || !dy.is_finite()
        || !dw.is_finite()
        || !dh.is_finite()
        || sw == 0.0
        || sh == 0.0
        || dw == 0.0
        || dh == 0.0
    {
        return;
    }

    let ctm = state.transform;
    let Some(inv_ctm) = ctm.invert() else {
        return;
    };

    // Proportionally clip source rectangle to `[0, img_w] x [0, img_h]` per HTML Canvas spec.
    let img_w = f64::from(image.width());
    let img_h = f64::from(image.height());
    let Some((u0, u1)) = clip_axis_param(sx, sw, img_w) else {
        return;
    };
    let Some((v0, v1)) = clip_axis_param(sy, sh, img_h) else {
        return;
    };

    // Clipped destination rectangle in user space.
    let cdx0 = dx + u0 * dw;
    let cdx1 = dx + u1 * dw;
    let cdy0 = dy + v0 * dh;
    let cdy1 = dy + v1 * dh;

    // Clamped source sampling rectangle in source pixel coordinates.
    let csx0 = (sx + u0 * sw).min(sx + u1 * sw).clamp(0.0, img_w);
    let csx1 = (sx + u0 * sw).max(sx + u1 * sw).clamp(0.0, img_w);
    let csy0 = (sy + v0 * sh).min(sy + v1 * sh).clamp(0.0, img_h);
    let csy1 = (sy + v0 * sh).max(sy + v1 * sh).clamp(0.0, img_h);

    let quad = [Subpath {
        points: vec![
            Point::new(cdx0, cdy0),
            Point::new(cdx1, cdy0),
            Point::new(cdx1, cdy1),
            Point::new(cdx0, cdy1),
        ],
        closed: true,
    }];

    // Device pixel -> user space -> source pixel.
    let to_source = Transform2D::translation(sx, sy)
        .multiply(Transform2D::scaling(sw / dw, sh / dh))
        .multiply(Transform2D::translation(-dx, -dy))
        .multiply(inv_ctm);
    if !to_source.is_finite() {
        return;
    }
    let sampler = PaintSampler::image(
        image,
        to_source,
        (csx0, csy0, csx1, csy1),
        state.smoothing(),
        state.global_alpha,
    );
    paint_subpaths(
        pixels,
        width,
        height,
        row_cov,
        &quad,
        ctm,
        FillRule::NonZero,
        &sampler,
        state,
    );
}

/// Computes normalized parameter range `[t0, t1] ⊆ [0, 1]` where `s0 + t * s_len ∈ [0, limit]`.
fn clip_axis_param(s0: f64, s_len: f64, limit: f64) -> Option<(f64, f64)> {
    let t_a = (0.0 - s0) / s_len;
    let t_b = (limit - s0) / s_len;
    let lo = t_a.min(t_b).max(0.0);
    let hi = t_a.max(t_b).min(1.0);
    if hi > lo + 1e-12 {
        Some((lo, hi))
    } else {
        None
    }
}

//! CSS Filter Effects Level 1 pixel filters (`apply_filters_rgba` and [`FilterOp`]).
//!
//! Pure safe Rust: exact sRGB color-matrix / transfer-function primitives plus
//! an O(W × H) separable 3-pass Gaussian-approximating box blur (with an exact
//! 3-tap Gaussian for sub-pixel sigmas). Every heap allocation uses
//! `try_reserve_exact` so hostile inputs never panic or OOM.

use crate::error::{Error, ErrorKind, Result};
use crate::surface::Color;

/// Maximum Gaussian blur standard deviation in pixels.
pub const MAX_FILTER_SIGMA: f32 = 128.0;

/// Maximum number of filter primitives in one filter list.
pub const MAX_FILTER_OPS: usize = 64;

/// Maximum pixel count accepted by [`apply_filters_rgba`] (128 megapixels).
pub const MAX_FILTER_PIXELS: usize = 1 << 27;

const INV_255: f32 = 1.0 / 255.0;

/// One CSS Filter Effects Level 1 primitive.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FilterOp {
    /// Gaussian blur with standard deviation in pixels (clamped to `0.0..=MAX_FILTER_SIGMA`).
    Blur(f32),
    /// Linear RGB multiplier (`0.0` black, `1.0` unchanged, `> 1.0` brighter; clamped `>= 0.0`).
    Brightness(f32),
    /// Linear contrast adjustment (`0.0` flat 50% grey, `1.0` unchanged; clamped `>= 0.0`).
    Contrast(f32),
    /// Desaturation amount in `0.0..=1.0` (`0.0` unchanged, `1.0` full greyscale).
    Grayscale(f32),
    /// Hue rotation angle in degrees (`hue-rotate(<angle>)`).
    HueRotate(f32),
    /// Colour inversion amount in `0.0..=1.0` (`0.0` unchanged, `1.0` full invert).
    Invert(f32),
    /// Alpha multiplier in `0.0..=1.0` (`0.0` transparent, `1.0` unchanged).
    Opacity(f32),
    /// Saturation multiplier (`0.0` greyscale, `1.0` unchanged, `> 1.0` oversaturated; clamped `>= 0.0`).
    Saturate(f32),
    /// Sepia tone amount in `0.0..=1.0` (`0.0` unchanged, `1.0` full sepia).
    Sepia(f32),
    /// Offset blurred drop shadow painted behind the source alpha mask.
    /// `dx` and `dy` are offsets in pixels; `blur` is the CSS blur radius in
    /// pixels (`sigma = blur * 0.5`, clamped to `0.0..=MAX_FILTER_SIGMA`).
    DropShadow {
        dx: f32,
        dy: f32,
        blur: f32,
        color: Color,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EdgeMode {
    Clamp,
    Zero,
}

/// Validates that `ops` is within [`MAX_FILTER_OPS`] and every numeric
/// parameter is finite.
pub(crate) fn validate_ops(ops: &[FilterOp]) -> Result<()> {
    if ops.len() > MAX_FILTER_OPS {
        return Err(Error::new(ErrorKind::TooLarge));
    }
    for &op in ops {
        let ok = match op {
            FilterOp::Blur(v)
            | FilterOp::Brightness(v)
            | FilterOp::Contrast(v)
            | FilterOp::Grayscale(v)
            | FilterOp::HueRotate(v)
            | FilterOp::Invert(v)
            | FilterOp::Opacity(v)
            | FilterOp::Saturate(v)
            | FilterOp::Sepia(v) => v.is_finite(),
            FilterOp::DropShadow { dx, dy, blur, .. } => {
                dx.is_finite() && dy.is_finite() && blur.is_finite()
            }
        };
        if !ok {
            return Err(Error::new(ErrorKind::InvalidArgument));
        }
    }
    Ok(())
}

/// Extra device-pixel margins `(left, top, right, bottom)` required around a
/// filter layer's bounds so blur halos and offset drop shadows are not clipped.
pub(crate) fn filter_margins_dev(ops: &[FilterOp], scale: f32) -> (f32, f32, f32, f32) {
    let (mut left, mut top, mut right, mut bottom) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    for &op in ops {
        match op {
            FilterOp::Blur(sigma) => {
                let s = (sigma.max(0.0) * scale).min(MAX_FILTER_SIGMA);
                if s > 0.0 {
                    let pad = (s * 3.0).ceil() + 2.0;
                    left += pad;
                    top += pad;
                    right += pad;
                    bottom += pad;
                }
            }
            FilterOp::DropShadow { dx, dy, blur, .. } => {
                let s = (blur.max(0.0) * 0.5 * scale).min(MAX_FILTER_SIGMA);
                let pad = if s > 0.0 { (s * 3.0).ceil() + 2.0 } else { 1.0 };
                let sdx = dx * scale;
                let sdy = dy * scale;
                left += (-sdx).max(0.0) + pad;
                right += sdx.max(0.0) + pad;
                top += (-sdy).max(0.0) + pad;
                bottom += sdy.max(0.0) + pad;
            }
            _ => {}
        }
    }
    (left, top, right, bottom)
}

/// Returns a copy of `ops` with CSS-pixel lengths scaled into device pixels.
pub(crate) fn scale_ops(ops: &[FilterOp], scale: f32) -> Result<Vec<FilterOp>> {
    let mut out = Vec::new();
    out.try_reserve_exact(ops.len())
        .map_err(|_| Error::new(ErrorKind::OutOfMemory))?;
    for &op in ops {
        out.push(match op {
            FilterOp::Blur(s) => FilterOp::Blur(s * scale),
            FilterOp::DropShadow {
                dx,
                dy,
                blur,
                color,
            } => FilterOp::DropShadow {
                dx: dx * scale,
                dy: dy * scale,
                blur: blur * scale,
                color,
            },
            other => other,
        });
    }
    Ok(out)
}

#[inline]
fn to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn alloc_f32_buf(len: usize) -> Result<Vec<f32>> {
    let mut buf = Vec::new();
    buf.try_reserve_exact(len)
        .map_err(|_| Error::new(ErrorKind::OutOfMemory))?;
    buf.resize(len, 0.0);
    Ok(buf)
}

fn alloc_f64_buf(len: usize) -> Result<Vec<f64>> {
    let mut buf = Vec::new();
    buf.try_reserve_exact(len)
        .map_err(|_| Error::new(ErrorKind::OutOfMemory))?;
    buf.resize(len, 0.0);
    Ok(buf)
}

fn apply_color_matrix(rgba: &mut [u8], m: [f32; 9]) {
    for px in rgba.as_chunks_mut::<4>().0 {
        if px[3] == 0 {
            continue;
        }
        let r = f32::from(px[0]) * INV_255;
        let g = f32::from(px[1]) * INV_255;
        let b = f32::from(px[2]) * INV_255;
        px[0] = to_u8(m[0] * r + m[1] * g + m[2] * b);
        px[1] = to_u8(m[3] * r + m[4] * g + m[5] * b);
        px[2] = to_u8(m[6] * r + m[7] * g + m[8] * b);
    }
}

fn apply_linear_transfer(rgba: &mut [u8], slope: f32, intercept: f32) {
    for px in rgba.as_chunks_mut::<4>().0 {
        if px[3] == 0 {
            continue;
        }
        let r = f32::from(px[0]) * INV_255;
        let g = f32::from(px[1]) * INV_255;
        let b = f32::from(px[2]) * INV_255;
        px[0] = to_u8(r * slope + intercept);
        px[1] = to_u8(g * slope + intercept);
        px[2] = to_u8(b * slope + intercept);
    }
}

#[inline]
fn sample_1d(row: &[f32], idx: isize, edge: EdgeMode) -> f32 {
    let len = row.len() as isize;
    if idx < 0 {
        match edge {
            EdgeMode::Clamp => row[0],
            EdgeMode::Zero => 0.0,
        }
    } else if idx >= len {
        match edge {
            EdgeMode::Clamp => row[row.len() - 1],
            EdgeMode::Zero => 0.0,
        }
    } else {
        row[idx as usize]
    }
}

fn box_blur_h(src: &[f32], dst: &mut [f32], w: usize, h: usize, radius: usize, edge: EdgeMode) {
    let r = radius as isize;
    let inv = 1.0 / (2 * radius + 1) as f64;
    for y in 0..h {
        let base = y * w;
        let row = &src[base..base + w];
        let out = &mut dst[base..base + w];
        let mut sum = 0.0f64;
        for k in -r..=r {
            sum += f64::from(sample_1d(row, k, edge));
        }
        out[0] = (sum * inv) as f32;
        for (x, out_px) in out.iter_mut().enumerate().skip(1) {
            let xi = x as isize;
            let leave = f64::from(sample_1d(row, xi - r - 1, edge));
            let enter = f64::from(sample_1d(row, xi + r, edge));
            sum += enter - leave;
            *out_px = (sum * inv) as f32;
        }
    }
}

#[inline]
fn resolve_row(y: isize, h: usize, edge: EdgeMode) -> Option<usize> {
    let hi = h as isize;
    if y < 0 {
        match edge {
            EdgeMode::Clamp => Some(0),
            EdgeMode::Zero => None,
        }
    } else if y >= hi {
        match edge {
            EdgeMode::Clamp => Some(h - 1),
            EdgeMode::Zero => None,
        }
    } else {
        Some(y as usize)
    }
}

fn box_blur_v(
    src: &[f32],
    dst: &mut [f32],
    sums: &mut [f64],
    w: usize,
    h: usize,
    radius: usize,
    edge: EdgeMode,
) {
    let r = radius as isize;
    let inv = 1.0 / (2 * radius + 1) as f64;
    sums.fill(0.0);
    for k in -r..=r {
        if let Some(ry) = resolve_row(k, h, edge) {
            let row = &src[ry * w..ry * w + w];
            for (sum, &val) in sums.iter_mut().zip(row) {
                *sum += f64::from(val);
            }
        }
    }
    for (out, &sum) in dst[..w].iter_mut().zip(sums.iter()) {
        *out = (sum * inv) as f32;
    }
    for y in 1..h {
        let yi = y as isize;
        let leave_row = resolve_row(yi - r - 1, h, edge);
        let enter_row = resolve_row(yi + r, h, edge);
        let out = &mut dst[y * w..y * w + w];
        match (leave_row, enter_row) {
            (Some(ly), Some(ey)) => {
                let l = &src[ly * w..ly * w + w];
                let e = &src[ey * w..ey * w + w];
                for (((sum, out_px), &ev), &lv) in sums.iter_mut().zip(out.iter_mut()).zip(e).zip(l)
                {
                    *sum += f64::from(ev) - f64::from(lv);
                    *out_px = (*sum * inv) as f32;
                }
            }
            (Some(ly), None) => {
                let l = &src[ly * w..ly * w + w];
                for ((sum, out_px), &lv) in sums.iter_mut().zip(out.iter_mut()).zip(l) {
                    *sum -= f64::from(lv);
                    *out_px = (*sum * inv) as f32;
                }
            }
            (None, Some(ey)) => {
                let e = &src[ey * w..ey * w + w];
                for ((sum, out_px), &ev) in sums.iter_mut().zip(out.iter_mut()).zip(e) {
                    *sum += f64::from(ev);
                    *out_px = (*sum * inv) as f32;
                }
            }
            (None, None) => {
                for (out_px, &sum) in out.iter_mut().zip(sums.iter()) {
                    *out_px = (sum * inv) as f32;
                }
            }
        }
    }
}

fn blur_plane(
    buf: &mut [f32],
    tmp: &mut [f32],
    sums: &mut [f64],
    w: usize,
    h: usize,
    sigma: f32,
    edge: EdgeMode,
) {
    if sigma <= 0.0 || w == 0 || h == 0 {
        return;
    }
    if sigma < 0.85 {
        // Exact 3-tap separable Gaussian kernel for sub-pixel sigmas.
        let side = (-0.5 / (sigma * sigma)).exp();
        let norm = 1.0 / (1.0 + 2.0 * side);
        let w0 = norm;
        let w1 = side * norm;
        for y in 0..h {
            let base = y * w;
            let row = &buf[base..base + w];
            let out = &mut tmp[base..base + w];
            for (x, out_px) in out.iter_mut().enumerate() {
                let xi = x as isize;
                let l = sample_1d(row, xi - 1, edge);
                let r = sample_1d(row, xi + 1, edge);
                *out_px = w1 * l + w0 * row[x] + w1 * r;
            }
        }
        for y in 0..h {
            let yi = y as isize;
            let up_idx = resolve_row(yi - 1, h, edge);
            let dn_idx = resolve_row(yi + 1, h, edge);
            let mid = &tmp[y * w..y * w + w];
            let out = &mut buf[y * w..y * w + w];
            for (x, out_px) in out.iter_mut().enumerate() {
                let u = up_idx.map_or(0.0, |ry| tmp[ry * w + x]);
                let d = dn_idx.map_or(0.0, |ry| tmp[ry * w + x]);
                *out_px = w1 * u + w0 * mid[x] + w1 * d;
            }
        }
        return;
    }

    // 3-pass separable box blur matching Gaussian variance sigma^2 (Kovesi / SVG).
    let w_ideal = (4.0 * sigma * sigma + 1.0).sqrt();
    let mut wl = w_ideal.floor() as i32;
    if wl % 2 == 0 {
        wl -= 1;
    }
    if wl < 1 {
        wl = 1;
    }
    let wu = wl + 2;
    let wl_f = wl as f32;
    let m_ideal =
        (12.0 * sigma * sigma - 3.0 * wl_f * wl_f - 12.0 * wl_f - 9.0) / (-4.0 * wl_f - 4.0);
    let m = m_ideal.round().clamp(0.0, 3.0) as i32;
    for pass in 0..3 {
        let box_w = if pass < m { wl } else { wu };
        let radius = ((box_w - 1) / 2).max(0) as usize;
        if radius == 0 {
            continue;
        }
        box_blur_h(buf, tmp, w, h, radius, edge);
        box_blur_v(tmp, buf, sums, w, h, radius, edge);
    }
}

fn apply_blur(w: usize, h: usize, rgba: &mut [u8], sigma: f32) -> Result<()> {
    let s = sigma.clamp(0.0, MAX_FILTER_SIGMA);
    if s <= 0.0 {
        return Ok(());
    }
    let pixels = w * h;
    let mut blurred_a = alloc_f32_buf(pixels)?;
    let mut plane = alloc_f32_buf(pixels)?;
    let mut tmp = alloc_f32_buf(pixels)?;
    let mut sums = alloc_f64_buf(w)?;

    // Blur alpha first (kept separate so original alpha stays available to
    // premultiply R, G, B in place without a second full RGBA copy).
    for (i, px) in rgba.as_chunks::<4>().0.iter().enumerate() {
        blurred_a[i] = f32::from(px[3]) * INV_255;
    }
    blur_plane(
        &mut blurred_a,
        &mut tmp,
        &mut sums,
        w,
        h,
        s,
        EdgeMode::Clamp,
    );

    // Premultiply each colour channel by original alpha, blur, and unpremultiply
    // against the blurred alpha.
    for ch in 0..3 {
        for (i, px) in rgba.as_chunks::<4>().0.iter().enumerate() {
            let a = f32::from(px[3]) * INV_255;
            plane[i] = f32::from(px[ch]) * INV_255 * a;
        }
        blur_plane(&mut plane, &mut tmp, &mut sums, w, h, s, EdgeMode::Clamp);
        for (i, px) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let a = blurred_a[i];
            px[ch] = if a > 1e-6 { to_u8(plane[i] / a) } else { 0 };
        }
    }

    for (i, px) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        px[3] = to_u8(blurred_a[i]);
    }
    Ok(())
}

#[inline]
fn sample_rgba_alpha(rgba: &[u8], w: usize, h: usize, x: i64, y: i64) -> f32 {
    if x < 0 || y < 0 || x >= w as i64 || y >= h as i64 {
        0.0
    } else {
        f32::from(rgba[(y as usize * w + x as usize) * 4 + 3]) * INV_255
    }
}

fn apply_drop_shadow(
    w: usize,
    h: usize,
    rgba: &mut [u8],
    dx: f32,
    dy: f32,
    blur: f32,
    color: Color,
) -> Result<()> {
    if color.a == 0 {
        return Ok(());
    }
    let pixels = w * h;
    let mut shadow_a = alloc_f32_buf(pixels)?;

    let wf = w as f32;
    let hf = h as f32;
    for y in 0..h {
        let sy = y as f32 - dy;
        if sy <= -1.0 || sy >= hf {
            continue;
        }
        let y0 = sy.floor() as i64;
        let fy = sy - y0 as f32;
        let iy = 1.0 - fy;
        let row_base = y * w;
        for x in 0..w {
            let sx = x as f32 - dx;
            if sx <= -1.0 || sx >= wf {
                continue;
            }
            let x0 = sx.floor() as i64;
            let fx = sx - x0 as f32;
            let ix = 1.0 - fx;
            let a00 = sample_rgba_alpha(rgba, w, h, x0, y0);
            let a10 = sample_rgba_alpha(rgba, w, h, x0 + 1, y0);
            let a01 = sample_rgba_alpha(rgba, w, h, x0, y0 + 1);
            let a11 = sample_rgba_alpha(rgba, w, h, x0 + 1, y0 + 1);
            shadow_a[row_base + x] = (a00 * ix + a10 * fx) * iy + (a01 * ix + a11 * fx) * fy;
        }
    }

    let sigma = (blur.max(0.0) * 0.5).min(MAX_FILTER_SIGMA);
    if sigma > 0.0 {
        let mut tmp = alloc_f32_buf(pixels)?;
        let mut sums = alloc_f64_buf(w)?;
        blur_plane(
            &mut shadow_a,
            &mut tmp,
            &mut sums,
            w,
            h,
            sigma,
            EdgeMode::Zero,
        );
    }

    let cr = f32::from(color.r) * INV_255;
    let cg = f32::from(color.g) * INV_255;
    let cb = f32::from(color.b) * INV_255;
    let ca = f32::from(color.a) * INV_255;

    // Composite original source OVER tinted blurred shadow (Porter-Duff source-over).
    for (i, px) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let sha = (shadow_a[i] * ca).clamp(0.0, 1.0);
        if sha <= 0.0 {
            continue;
        }
        let sa = f32::from(px[3]) * INV_255;
        let inv_sa = 1.0 - sa;
        let out_a = sa + sha * inv_sa;
        if out_a <= 1e-6 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
            px[3] = 0;
            continue;
        }
        let sr = f32::from(px[0]) * INV_255;
        let sg = f32::from(px[1]) * INV_255;
        let sb = f32::from(px[2]) * INV_255;
        let sha_under = sha * inv_sa;
        px[0] = to_u8((sr * sa + cr * sha_under) / out_a);
        px[1] = to_u8((sg * sa + cg * sha_under) / out_a);
        px[2] = to_u8((sb * sa + cb * sha_under) / out_a);
        px[3] = to_u8(out_a);
    }
    Ok(())
}

/// Applies CSS Filter Effects Level 1 primitives in order to a straight-alpha
/// RGBA pixel buffer (`rgba.len() == width * height * 4`).
///
/// Rejects zero dimensions, mismatched buffer lengths, non-finite parameters,
/// more than [`MAX_FILTER_OPS`] operations, or images over [`MAX_FILTER_PIXELS`]
/// pixels without modifying `rgba`.
pub fn apply_filters_rgba(
    width: u32,
    height: u32,
    rgba: &mut [u8],
    ops: &[FilterOp],
) -> Result<()> {
    validate_ops(ops)?;
    if width == 0 || height == 0 {
        return Err(Error::new(ErrorKind::InvalidArgument));
    }
    let w = width as usize;
    let h = height as usize;
    let pixels = w.checked_mul(h).ok_or(Error::new(ErrorKind::TooLarge))?;
    if pixels > MAX_FILTER_PIXELS {
        return Err(Error::new(ErrorKind::TooLarge));
    }
    let expected = pixels
        .checked_mul(4)
        .ok_or(Error::new(ErrorKind::TooLarge))?;
    if rgba.len() != expected {
        return Err(Error::new(ErrorKind::InvalidArgument));
    }

    for &op in ops {
        match op {
            FilterOp::Blur(sigma) => apply_blur(w, h, rgba, sigma)?,
            FilterOp::Brightness(amount) => {
                let a = amount.max(0.0);
                apply_linear_transfer(rgba, a, 0.0);
            }
            FilterOp::Contrast(amount) => {
                let c = amount.max(0.0);
                apply_linear_transfer(rgba, c, 0.5 * (1.0 - c));
            }
            FilterOp::Grayscale(amount) => {
                let s = 1.0 - amount.clamp(0.0, 1.0);
                apply_color_matrix(
                    rgba,
                    [
                        0.2126 + 0.7874 * s,
                        0.7152 - 0.7152 * s,
                        0.0722 - 0.0722 * s,
                        0.2126 - 0.2126 * s,
                        0.7152 + 0.2848 * s,
                        0.0722 - 0.0722 * s,
                        0.2126 - 0.2126 * s,
                        0.7152 - 0.7152 * s,
                        0.0722 + 0.9278 * s,
                    ],
                );
            }
            FilterOp::HueRotate(deg) => {
                let rad = deg.to_radians();
                let (s, c) = rad.sin_cos();
                apply_color_matrix(
                    rgba,
                    [
                        0.213 + 0.787 * c - 0.213 * s,
                        0.715 - 0.715 * c - 0.715 * s,
                        0.072 - 0.072 * c + 0.928 * s,
                        0.213 - 0.213 * c + 0.143 * s,
                        0.715 + 0.285 * c + 0.140 * s,
                        0.072 - 0.072 * c - 0.283 * s,
                        0.213 - 0.213 * c - 0.787 * s,
                        0.715 - 0.715 * c + 0.715 * s,
                        0.072 + 0.928 * c + 0.072 * s,
                    ],
                );
            }
            FilterOp::Invert(amount) => {
                let p = amount.clamp(0.0, 1.0);
                apply_linear_transfer(rgba, 1.0 - 2.0 * p, p);
            }
            FilterOp::Opacity(amount) => {
                let p = amount.clamp(0.0, 1.0);
                for px in rgba.as_chunks_mut::<4>().0 {
                    let a = to_u8(f32::from(px[3]) * INV_255 * p);
                    px[3] = a;
                    if a == 0 {
                        px[0] = 0;
                        px[1] = 0;
                        px[2] = 0;
                    }
                }
            }
            FilterOp::Saturate(amount) => {
                let s = amount.max(0.0);
                apply_color_matrix(
                    rgba,
                    [
                        0.213 + 0.787 * s,
                        0.715 - 0.715 * s,
                        0.072 - 0.072 * s,
                        0.213 - 0.213 * s,
                        0.715 + 0.285 * s,
                        0.072 - 0.072 * s,
                        0.213 - 0.213 * s,
                        0.715 - 0.715 * s,
                        0.072 + 0.928 * s,
                    ],
                );
            }
            FilterOp::Sepia(amount) => {
                let s = 1.0 - amount.clamp(0.0, 1.0);
                apply_color_matrix(
                    rgba,
                    [
                        0.393 + 0.607 * s,
                        0.769 - 0.769 * s,
                        0.189 - 0.189 * s,
                        0.349 - 0.349 * s,
                        0.686 + 0.314 * s,
                        0.168 - 0.168 * s,
                        0.272 - 0.272 * s,
                        0.534 - 0.534 * s,
                        0.131 + 0.869 * s,
                    ],
                );
            }
            FilterOp::DropShadow {
                dx,
                dy,
                blur,
                color,
            } => apply_drop_shadow(w, h, rgba, dx, dy, blur, color)?,
        }
    }
    Ok(())
}

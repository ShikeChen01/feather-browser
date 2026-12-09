//! The canvas `filter` attribute: CSS filter functions (Filter Effects 1
//! §13) parsed with `feather-css` and applied to a premultiplied layer.
//!
//! Supported: `none`, `blur()`, `brightness()`, `contrast()`, `grayscale()`,
//! `invert()`, `opacity()`, `saturate()`, `sepia()`, `hue-rotate()` and
//! `drop-shadow()`, in any number and order. `url()` references to SVG
//! filters are not: such a value is rejected and the filter is unchanged.
//! The colour functions work on sRGB values, as browsers apply CSS filter
//! functions.

use feather_css::{
    ComponentValue, CssArena, Token, parse_color_from_values, parse_component_value_list,
};

use crate::font::{LengthUnit, angle_degrees, non_whitespace, token_length};
use crate::paint::{Rgba, css_color_to_rgba};
use crate::raster::{gaussian_blur_alpha, sample_alpha_bilinear};

/// Most filter functions one `filter` value may chain.
pub const MAX_FILTER_FUNCTIONS: usize = 32;

/// Largest blur standard deviation applied, in px; larger ones are clamped.
pub const MAX_FILTER_BLUR: f64 = 64.0;

/// Kernel radius cap of the Gaussian blur, as for shadows.
const MAX_KERNEL_RADIUS: usize = 64;

/// A 4x5 colour matrix on straight-alpha RGBA in `0..=1`.
type ColorMatrix = [[f32; 5]; 4];

/// One filter function, resolved.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum FilterOp {
    /// Gaussian blur with this standard deviation in px.
    Blur(f64),
    /// A colour matrix (`brightness`, `contrast`, `grayscale`, `invert`,
    /// `opacity`, `saturate`, `sepia`, `hue-rotate`).
    Matrix(ColorMatrix),
    /// `drop-shadow`: offset, standard deviation (half the blur radius) and colour.
    DropShadow {
        dx: f64,
        dy: f64,
        sigma: f64,
        color: Rgba,
    },
}

/// A parsed `filter` value: what the getter returns and the functions.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FilterChain {
    source: String,
    pub ops: Vec<FilterOp>,
}

impl FilterChain {
    /// `none`.
    pub fn none() -> Self {
        Self {
            source: "none".to_owned(),
            ops: Vec::new(),
        }
    }

    /// The string the `filter` getter returns: the last value set.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// `true` for `none` (nothing to apply).
    pub fn is_none(&self) -> bool {
        self.ops.is_empty()
    }

    /// Parses a `filter` value; `font_size` resolves `em` lengths. `None` if
    /// the value is not valid.
    pub fn parse(input: &str, font_size: f64) -> Option<Self> {
        let list = parse_component_value_list(input);
        let arena = &list.arena;
        let values = non_whitespace(list.slice());
        if let [ComponentValue::Token(Token::Ident(id))] = values.as_slice()
            && arena.str(*id).eq_ignore_ascii_case("none")
        {
            return Some(Self {
                source: input.to_owned(),
                ops: Vec::new(),
            });
        }
        if values.is_empty() || values.len() > MAX_FILTER_FUNCTIONS {
            return None;
        }
        let mut ops = Vec::with_capacity(values.len());
        for value in &values {
            let ComponentValue::Function { name, args } = value else {
                return None;
            };
            let name = arena.str(*name).to_ascii_lowercase();
            let args = non_whitespace(arena.values(*args));
            ops.push(parse_function(&name, &args, arena, font_size)?);
        }
        Some(Self {
            source: input.to_owned(),
            ops,
        })
    }

    /// How far, in device pixels, the filters can move content: the layer a
    /// shape is filtered in must reach this far beyond it.
    pub fn margin(&self) -> f64 {
        let mut margin = 0.0f64;
        for op in &self.ops {
            margin += match *op {
                FilterOp::Blur(sigma) => kernel_radius(sigma) as f64,
                FilterOp::Matrix(_) => 0.0,
                FilterOp::DropShadow { dx, dy, sigma, .. } => {
                    dx.abs().max(dy.abs()) + kernel_radius(sigma) as f64 + 1.0
                }
            };
        }
        margin.min(4096.0)
    }

    /// Applies the functions in order to a premultiplied layer of `w * h`
    /// pixels. Returns `false` if scratch memory could not be had (the layer
    /// is then left part-way).
    pub fn apply(&self, layer: &mut [[f32; 4]], w: usize, h: usize) -> bool {
        if layer.len() != w * h {
            return false;
        }
        for op in &self.ops {
            let ok = match op {
                FilterOp::Blur(sigma) => blur_layer(layer, w, h, *sigma),
                FilterOp::Matrix(m) => {
                    for px in layer.iter_mut() {
                        apply_matrix(px, m);
                    }
                    true
                }
                FilterOp::DropShadow {
                    dx,
                    dy,
                    sigma,
                    color,
                } => drop_shadow(layer, w, h, *dx, *dy, *sigma, *color),
            };
            if !ok {
                return false;
            }
        }
        true
    }
}

fn kernel_radius(sigma: f64) -> usize {
    if sigma > 1e-3 {
        ((sigma * 3.0).ceil() as usize).min(MAX_KERNEL_RADIUS * 3)
    } else {
        0
    }
}

/// `<number> | <percentage>`, omitted meaning `default`; negative is invalid.
fn amount(args: &[ComponentValue], arena: &CssArena, default: f64) -> Option<f64> {
    let v = match args {
        [] => default,
        [ComponentValue::Token(Token::Number(n))] => arena.number(*n).value,
        [ComponentValue::Token(Token::Percentage(n))] => arena.number(*n).value / 100.0,
        _ => return None,
    };
    (v.is_finite() && v >= 0.0).then_some(v)
}

fn length_px(token: &ComponentValue, arena: &CssArena, font_size: f64) -> Option<f64> {
    let ComponentValue::Token(t) = token else {
        return None;
    };
    let (v, unit): (f64, LengthUnit) = token_length(t, arena)?;
    let px = unit.to_px(v, font_size);
    px.is_finite().then_some(px)
}

fn parse_function(
    name: &str,
    args: &[ComponentValue],
    arena: &CssArena,
    font_size: f64,
) -> Option<FilterOp> {
    let clamp1 = |v: f64| v.min(1.0) as f32;
    Some(match name {
        "blur" => {
            let r = match args {
                [] => 0.0,
                [one] => length_px(one, arena, font_size)?,
                _ => return None,
            };
            if r < 0.0 {
                return None;
            }
            FilterOp::Blur(r.min(MAX_FILTER_BLUR))
        }
        "brightness" => {
            let a = amount(args, arena, 1.0)? as f32;
            FilterOp::Matrix(linear(a, 0.0))
        }
        "contrast" => {
            let a = amount(args, arena, 1.0)? as f32;
            FilterOp::Matrix(linear(a, 0.5 - 0.5 * a))
        }
        "invert" => {
            let a = clamp1(amount(args, arena, 1.0)?);
            FilterOp::Matrix(linear(1.0 - 2.0 * a, a))
        }
        "opacity" => {
            let a = clamp1(amount(args, arena, 1.0)?);
            let mut m = linear(1.0, 0.0);
            m[3][3] = a;
            FilterOp::Matrix(m)
        }
        "grayscale" => {
            let s = 1.0 - clamp1(amount(args, arena, 1.0)?);
            FilterOp::Matrix(rgb_matrix([
                [
                    0.2126 + 0.7874 * s,
                    0.7152 - 0.7152 * s,
                    0.0722 - 0.0722 * s,
                ],
                [
                    0.2126 - 0.2126 * s,
                    0.7152 + 0.2848 * s,
                    0.0722 - 0.0722 * s,
                ],
                [
                    0.2126 - 0.2126 * s,
                    0.7152 - 0.7152 * s,
                    0.0722 + 0.9278 * s,
                ],
            ]))
        }
        "sepia" => {
            let s = 1.0 - clamp1(amount(args, arena, 1.0)?);
            FilterOp::Matrix(rgb_matrix([
                [0.393 + 0.607 * s, 0.769 - 0.769 * s, 0.189 - 0.189 * s],
                [0.349 - 0.349 * s, 0.686 + 0.314 * s, 0.168 - 0.168 * s],
                [0.272 - 0.272 * s, 0.534 - 0.534 * s, 0.131 + 0.869 * s],
            ]))
        }
        "saturate" => {
            let s = amount(args, arena, 1.0)? as f32;
            FilterOp::Matrix(rgb_matrix([
                [0.213 + 0.787 * s, 0.715 - 0.715 * s, 0.072 - 0.072 * s],
                [0.213 - 0.213 * s, 0.715 + 0.285 * s, 0.072 - 0.072 * s],
                [0.213 - 0.213 * s, 0.715 - 0.715 * s, 0.072 + 0.928 * s],
            ]))
        }
        "hue-rotate" => {
            let deg = match args {
                [] => 0.0,
                [ComponentValue::Token(Token::Number(n))] if arena.number(*n).value == 0.0 => 0.0,
                [ComponentValue::Token(Token::Dimension { num, unit })] => {
                    angle_degrees(arena.number(*num).value, arena.str(*unit))?
                }
                _ => return None,
            };
            let (sin, cos) = deg.to_radians().sin_cos();
            let (s, c) = (sin as f32, cos as f32);
            FilterOp::Matrix(rgb_matrix([
                [
                    0.213 + c * 0.787 - s * 0.213,
                    0.715 - c * 0.715 - s * 0.715,
                    0.072 - c * 0.072 + s * 0.928,
                ],
                [
                    0.213 - c * 0.213 + s * 0.143,
                    0.715 + c * 0.285 + s * 0.140,
                    0.072 - c * 0.072 - s * 0.283,
                ],
                [
                    0.213 - c * 0.213 - s * 0.787,
                    0.715 - c * 0.715 + s * 0.715,
                    0.072 + c * 0.928 + s * 0.072,
                ],
            ]))
        }
        "drop-shadow" => {
            // [ <color>? && <length>{2,3} ]: the colour first or last.
            let is_length = |v: &ComponentValue| length_px(v, arena, font_size).is_some();
            let (color_part, lengths): (Option<&ComponentValue>, &[ComponentValue]) = match args {
                [first, rest @ ..] if !is_length(first) => (Some(first), rest),
                [rest @ .., last] if !is_length(last) => (Some(last), rest),
                all => (None, all),
            };
            if !(2..=3).contains(&lengths.len()) {
                return None;
            }
            let mut px = [0.0f64; 3];
            for (slot, v) in px.iter_mut().zip(lengths) {
                *slot = length_px(v, arena, font_size)?;
            }
            if px[2] < 0.0 {
                return None;
            }
            let color = match color_part {
                None => Rgba::BLACK,
                Some(v) => {
                    css_color_to_rgba(&parse_color_from_values(std::slice::from_ref(v), arena)?)?
                }
            };
            FilterOp::DropShadow {
                dx: px[0].clamp(-4096.0, 4096.0),
                dy: px[1].clamp(-4096.0, 4096.0),
                sigma: (px[2] * 0.5).min(MAX_FILTER_BLUR),
                color,
            }
        }
        _ => return None,
    })
}

/// `C' = slope * C + intercept` on each colour channel.
fn linear(slope: f32, intercept: f32) -> ColorMatrix {
    [
        [slope, 0.0, 0.0, 0.0, intercept],
        [0.0, slope, 0.0, 0.0, intercept],
        [0.0, 0.0, slope, 0.0, intercept],
        [0.0, 0.0, 0.0, 1.0, 0.0],
    ]
}

fn rgb_matrix(m: [[f32; 3]; 3]) -> ColorMatrix {
    [
        [m[0][0], m[0][1], m[0][2], 0.0, 0.0],
        [m[1][0], m[1][1], m[1][2], 0.0, 0.0],
        [m[2][0], m[2][1], m[2][2], 0.0, 0.0],
        [0.0, 0.0, 0.0, 1.0, 0.0],
    ]
}

/// Applies `m` to one premultiplied pixel, on its straight colour, clamping.
#[inline]
pub(crate) fn apply_matrix(px: &mut [f32; 4], m: &ColorMatrix) {
    let a = px[3];
    if a <= 0.0 {
        *px = [0.0; 4];
        return;
    }
    let c = [px[0] / a, px[1] / a, px[2] / a, a];
    let mut out = [0.0f32; 4];
    for (row, o) in m.iter().zip(out.iter_mut()) {
        *o = (row[0] * c[0] + row[1] * c[1] + row[2] * c[2] + row[3] * c[3] + row[4])
            .clamp(0.0, 1.0);
    }
    let na = out[3];
    *px = [out[0] * na, out[1] * na, out[2] * na, na];
}

fn blur_layer(layer: &mut [[f32; 4]], w: usize, h: usize, sigma: f64) -> bool {
    let radius = kernel_radius(sigma).min(MAX_KERNEL_RADIUS);
    if radius == 0 {
        return true;
    }
    let mut chan = Vec::new();
    if chan.try_reserve_exact(layer.len()).is_err() {
        return false;
    }
    chan.resize(layer.len(), 0.0f32);
    for c in 0..4 {
        for (dst, px) in chan.iter_mut().zip(layer.iter()) {
            *dst = px[c];
        }
        gaussian_blur_alpha(&mut chan, w, h, sigma, radius);
        for (px, &v) in layer.iter_mut().zip(chan.iter()) {
            px[c] = v;
        }
    }
    // Keep colour within alpha after rounding in the passes.
    for px in layer.iter_mut() {
        let a = px[3];
        px[0] = px[0].min(a);
        px[1] = px[1].min(a);
        px[2] = px[2].min(a);
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn drop_shadow(
    layer: &mut [[f32; 4]],
    w: usize,
    h: usize,
    dx: f64,
    dy: f64,
    sigma: f64,
    color: Rgba,
) -> bool {
    let mut alpha = Vec::new();
    if alpha.try_reserve_exact(layer.len()).is_err() {
        return false;
    }
    alpha.extend(layer.iter().map(|px| px[3]));
    let radius = kernel_radius(sigma).min(MAX_KERNEL_RADIUS);
    if radius > 0 {
        gaussian_blur_alpha(&mut alpha, w, h, sigma, radius);
    }
    let pc = color.to_premul_f32();
    for y in 0..h {
        for x in 0..w {
            let sa = sample_alpha_bilinear(&alpha, w, h, x as f64 - dx, y as f64 - dy);
            if sa <= 0.0 {
                continue;
            }
            let px = &mut layer[y * w + x];
            let keep = 1.0 - px[3];
            for c in 0..4 {
                px[c] += pc[c] * sa * keep;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> Option<FilterChain> {
        FilterChain::parse(s, 10.0)
    }

    #[test]
    fn values_parse_or_are_rejected() {
        assert!(parse("none").unwrap().is_none());
        assert_eq!(parse(" none ").unwrap().source(), " none ");
        for ok in [
            "blur(2px)",
            "blur()",
            "brightness(50%) contrast(2)",
            "grayscale(1) sepia(100%) saturate(0.5) hue-rotate(90deg) invert() opacity(0.3)",
            "drop-shadow(2px 3px)",
            "drop-shadow(red 2px 3px 4px)",
            "drop-shadow(2px 3px 4px rgb(0 0 255 / 50%))",
            "hue-rotate(0)",
            "blur(1em)",
        ] {
            assert!(parse(ok).is_some(), "{ok}");
        }
        for bad in [
            "",
            "blur",
            "blur(-1px)",
            "blur(2)",
            "blur(5%)",
            "brightness(-1)",
            "brightness(1px)",
            "hue-rotate(10px)",
            "drop-shadow(2px)",
            "drop-shadow(1px 2px 3px 4px)",
            "drop-shadow(2px red 3px)",
            "drop-shadow(2px 3px -1px)",
            "url(#f)",
            "unknown(1)",
            "none blur(1px)",
        ] {
            assert!(parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn colour_matrices_follow_filter_effects() {
        let apply = |s: &str, mut px: [f32; 4]| {
            let chain = parse(s).unwrap();
            for op in &chain.ops {
                if let FilterOp::Matrix(m) = op {
                    apply_matrix(&mut px, m);
                }
            }
            px
        };
        let near = |a: [f32; 4], b: [f32; 4]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-3);
        // Opaque red.
        let red = [1.0, 0.0, 0.0, 1.0];
        assert!(near(apply("brightness(0.5)", red), [0.5, 0.0, 0.0, 1.0]));
        assert!(near(apply("invert(1)", red), [0.0, 1.0, 1.0, 1.0]));
        assert!(near(apply("invert(0.5)", red), [0.5, 0.5, 0.5, 1.0]));
        assert!(near(apply("contrast(0)", red), [0.5, 0.5, 0.5, 1.0]));
        assert!(near(
            apply("grayscale(1)", red),
            [0.2126, 0.2126, 0.2126, 1.0]
        ));
        assert!(near(apply("opacity(0.25)", red), [0.25, 0.0, 0.0, 0.25]));
        assert!(near(apply("hue-rotate(0deg)", red), red));
        assert!(near(apply("saturate(1)", red), red));
        assert!(near(apply("sepia(1)", red), [0.393, 0.349, 0.272, 1.0]));
        // Half-transparent green stays half transparent; its colour is filtered.
        assert!(near(
            apply("invert(1)", [0.0, 0.5, 0.0, 0.5]),
            [0.5, 0.0, 0.5, 0.5]
        ));
        // Over 100% is clamped for invert, not for brightness.
        assert!(near(apply("invert(2)", red), apply("invert(1)", red)));
        assert!(near(
            apply("brightness(3)", [0.25, 0.0, 0.0, 1.0]),
            [0.75, 0.0, 0.0, 1.0]
        ));
    }
}

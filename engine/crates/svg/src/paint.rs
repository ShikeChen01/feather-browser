//! Colors, paints, linear/radial gradients, presentation attributes, and inline CSS styles.

use std::collections::HashMap;

use feather_css::{
    BlockKind, Color as CssColor, ComponentValue, CssArena, DeclarationItem, PredefinedColorSpace,
    Token, parse_color, parse_color_from_values, parse_declaration_list,
};

use crate::path::BBox;
use crate::transform::Transform;

/// Straight-alpha 8-bit sRGB color.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Rgba {
    /// Red channel (`0..=255`).
    pub r: u8,
    /// Green channel (`0..=255`).
    pub g: u8,
    /// Blue channel (`0..=255`).
    pub b: u8,
    /// Alpha channel (`0..=255`).
    pub a: u8,
}

impl Rgba {
    /// Opaque black `#000000`.
    pub const BLACK: Self = Self::new(0, 0, 0, 255);
    /// Opaque white `#ffffff`.
    pub const WHITE: Self = Self::new(255, 255, 255, 255);
    /// Fully transparent black.
    pub const TRANSPARENT: Self = Self::new(0, 0, 0, 0);

    /// Constructs a new RGBA color.
    #[inline]
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// Returns a copy of this color with alpha multiplied by `opacity` (`0.0..=1.0`).
    #[inline]
    pub fn with_opacity(self, opacity: f64) -> Self {
        let op = opacity.clamp(0.0, 1.0);
        let a = ((f64::from(self.a) * op).round()).clamp(0.0, 255.0) as u8;
        Self {
            r: self.r,
            g: self.g,
            b: self.b,
            a,
        }
    }
}

/// Parsed CSS color value (concrete RGBA or `currentColor`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorValue {
    /// Concrete sRGB RGBA color.
    Rgba(Rgba),
    /// Dynamic `currentColor` keyword.
    CurrentColor,
}

/// Fallback paint when a `url(#id)` paint server cannot be resolved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaintFallback {
    /// `none`
    None,
    /// Concrete color
    Color(Rgba),
    /// `currentColor`
    CurrentColor,
}

/// SVG paint specification for `fill` or `stroke`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Paint {
    /// `none` (do not paint).
    None,
    /// Solid sRGB color.
    Color(Rgba),
    /// Inherited `color` property (`currentColor`).
    CurrentColor,
    /// Paint server reference (`url(#id)` with optional fallback).
    Url {
        /// Fragment identifier without leading `#`.
        id: String,
        /// Optional fallback paint if `#id` is not found.
        fallback: Option<PaintFallback>,
    },
}

/// SVG length (resolved to CSS pixels or stored as percentage).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Length {
    /// Length in CSS pixels (at 96 DPI, 1em = 16px).
    Px(f64),
    /// Percentage value (`50.0` means `50%`).
    Percent(f64),
}

impl Length {
    /// Parses an SVG length / coordinate value (e.g. `"24"`, `"24px"`, `"2in"`, `"50%"`).
    pub fn parse(input: &str) -> Option<Self> {
        let s = input.trim();
        if s.is_empty() {
            return None;
        }
        let bytes = s.as_bytes();
        let mut i = 0usize;
        if matches!(bytes.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        let mut has_digits = false;
        while bytes.get(i).is_some_and(u8::is_ascii_digit) {
            has_digits = true;
            i += 1;
        }
        if bytes.get(i) == Some(&b'.') {
            i += 1;
            while bytes.get(i).is_some_and(u8::is_ascii_digit) {
                has_digits = true;
                i += 1;
            }
        }
        if !has_digits {
            return None;
        }
        if matches!(bytes.get(i), Some(b'e' | b'E')) {
            let exp_start = i;
            i += 1;
            if matches!(bytes.get(i), Some(b'+' | b'-')) {
                i += 1;
            }
            let mut has_exp = false;
            while bytes.get(i).is_some_and(u8::is_ascii_digit) {
                has_exp = true;
                i += 1;
            }
            if !has_exp {
                i = exp_start;
            }
        }

        let num: f64 = s.get(..i)?.parse().ok()?;
        if !num.is_finite() {
            return None;
        }
        let unit = s.get(i..)?.trim();
        let resolved = match unit.to_ascii_lowercase().as_str() {
            "" | "px" => Self::Px(num),
            "pt" => Self::Px(num * (96.0 / 72.0)),
            "pc" => Self::Px(num * 16.0),
            "in" => Self::Px(num * 96.0),
            "cm" => Self::Px(num * (96.0 / 2.54)),
            "mm" => Self::Px(num * (96.0 / 25.4)),
            "em" | "rem" => Self::Px(num * 16.0),
            "ex" => Self::Px(num * 8.0),
            "%" => Self::Percent(num),
            _ => return None,
        };
        match resolved {
            Self::Px(v) | Self::Percent(v) if v.is_finite() => Some(resolved),
            _ => None,
        }
    }

    /// Resolves this length against a reference viewport extent in user units.
    #[inline]
    pub fn resolve(self, reference: f64) -> f64 {
        match self {
            Self::Px(v) => v,
            Self::Percent(p) => (p / 100.0) * reference,
        }
    }

    /// Resolves this length in `objectBoundingBox` `[0, 1]` coordinates.
    #[inline]
    pub fn resolve_bbox(self) -> f64 {
        match self {
            Self::Px(v) => v,
            Self::Percent(p) => p / 100.0,
        }
    }

    /// Returns the absolute pixel value if this is not a percentage.
    #[inline]
    pub fn as_px(self) -> Option<f64> {
        match self {
            Self::Px(v) => Some(v),
            Self::Percent(_) => None,
        }
    }
}

/// SVG fill rule (`nonzero` or `evenodd`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FillRule {
    /// Non-zero winding rule (SVG default).
    #[default]
    NonZero,
    /// Even-odd parity rule.
    EvenOdd,
}

/// SVG stroke line cap style.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LineCap {
    /// Flat cap flush with endpoint (SVG default).
    #[default]
    Butt,
    /// Semicircular cap extending by half the stroke width.
    Round,
    /// Square cap extending by half the stroke width.
    Square,
}

/// SVG stroke line join style.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LineJoin {
    /// Sharp miter join up to `stroke-miterlimit` (SVG default).
    #[default]
    Miter,
    /// Circular arc join.
    Round,
    /// Flat bevel join.
    Bevel,
}

/// SVG `display` mode (only `none` suppresses rendering of an element and its subtree).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Display {
    /// Element renders normally.
    #[default]
    Inline,
    /// Element and all descendants are not rendered.
    None,
}

/// SVG `visibility` property (inherited; descendants can override back to `Visible`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Visibility {
    /// Element is painted.
    #[default]
    Visible,
    /// Element is skipped during painting, though visible children still paint.
    Hidden,
}

/// Coordinate system units for gradients and clip paths.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Units {
    /// Coordinates relative to the element's bounding box `[0, 1] x [0, 1]`.
    #[default]
    ObjectBoundingBox,
    /// Coordinates in the current user coordinate system.
    UserSpaceOnUse,
}

/// Gradient spread method outside `[0, 1]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SpreadMethod {
    /// Clamp to endpoint colors (SVG default).
    #[default]
    Pad,
    /// Mirror gradient back and forth.
    Reflect,
    /// Tile gradient periodically.
    Repeat,
}

/// A single `<stop>` entry in a linear or radial gradient.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GradientStop {
    /// Normalized offset in `0.0..=1.0`.
    pub offset: f64,
    /// Stop color (already multiplied by `stop-opacity`).
    pub color: Rgba,
}

/// Parsed `<linearGradient>` definition.
#[derive(Clone, Debug, Default)]
pub struct LinearGradient {
    /// Optional referenced gradient id (without leading `#`).
    pub href: Option<String>,
    /// Start X (default `0%`).
    pub x1: Option<Length>,
    /// Start Y (default `0%`).
    pub y1: Option<Length>,
    /// End X (default `100%`).
    pub x2: Option<Length>,
    /// End Y (default `0%`).
    pub y2: Option<Length>,
    /// Coordinate system units (`gradientUnits`).
    pub units: Option<Units>,
    /// Spread method (`spreadMethod`).
    pub spread: Option<SpreadMethod>,
    /// Optional `gradientTransform`.
    pub transform: Option<Transform>,
    /// Declared stops on this gradient element.
    pub stops: Vec<GradientStop>,
}

/// Parsed `<radialGradient>` definition.
#[derive(Clone, Debug, Default)]
pub struct RadialGradient {
    /// Optional referenced gradient id (without leading `#`).
    pub href: Option<String>,
    /// Outer circle center X (default `50%`).
    pub cx: Option<Length>,
    /// Outer circle center Y (default `50%`).
    pub cy: Option<Length>,
    /// Outer circle radius (default `50%`).
    pub r: Option<Length>,
    /// Focal point X (default `cx`).
    pub fx: Option<Length>,
    /// Focal point Y (default `cy`).
    pub fy: Option<Length>,
    /// Focal circle radius (default `0%`).
    pub fr: Option<Length>,
    /// Coordinate system units (`gradientUnits`).
    pub units: Option<Units>,
    /// Spread method (`spreadMethod`).
    pub spread: Option<SpreadMethod>,
    /// Optional `gradientTransform`.
    pub transform: Option<Transform>,
    /// Declared stops on this gradient element.
    pub stops: Vec<GradientStop>,
}

/// A gradient paint server stored in an [`SvgDocument`](crate::SvgDocument).
#[derive(Clone, Debug)]
pub enum Gradient {
    /// Linear gradient.
    Linear(LinearGradient),
    /// Radial gradient.
    Radial(RadialGradient),
}

/// Prepared gradient evaluator for rasterizing a single shape.
#[derive(Clone, Debug)]
pub enum GradientSampler {
    /// Evaluated linear gradient.
    Linear {
        /// Device-to-gradient inverse affine transform.
        inv_transform: Transform,
        /// Start X in gradient space.
        x1: f64,
        /// Start Y in gradient space.
        y1: f64,
        /// Delta X (`x2 - x1`).
        dx: f64,
        /// Delta Y (`y2 - y1`).
        dy: f64,
        /// Squared length (`dx*dx + dy*dy`).
        len_sq: f64,
        /// Spread mode.
        spread: SpreadMethod,
        /// Monotonic stops.
        stops: Vec<GradientStop>,
        /// Extra paint opacity (`fill-opacity` or `stroke-opacity`).
        opacity: f64,
    },
    /// Evaluated radial gradient.
    Radial {
        /// Device-to-gradient inverse affine transform.
        inv_transform: Transform,
        /// Outer center X.
        cx: f64,
        /// Outer center Y.
        cy: f64,
        /// Outer radius.
        r: f64,
        /// Clamped focal point X.
        fx: f64,
        /// Clamped focal point Y.
        fy: f64,
        /// Focal radius.
        fr: f64,
        /// Spread mode.
        spread: SpreadMethod,
        /// Monotonic stops.
        stops: Vec<GradientStop>,
        /// Extra paint opacity.
        opacity: f64,
    },
}

impl GradientSampler {
    /// Resolves a gradient by `id` (following `href` chains safely with cycle detection)
    /// and prepares it for sampling in device coordinates.
    pub fn resolve(
        id: &str,
        gradients: &HashMap<String, Gradient>,
        ctm: Transform,
        bbox: Option<BBox>,
        viewport: (f64, f64),
        opacity: f64,
    ) -> Option<Self> {
        let root = gradients.get(id)?;

        // Follow href chain up to a strict depth cap to avoid cycles.
        const MAX_CHAIN: usize = 16;
        let mut chain: Vec<&Gradient> = Vec::with_capacity(4);
        let mut seen_ids: Vec<&str> = Vec::with_capacity(4);
        seen_ids.push(id);
        chain.push(root);

        let mut curr = root;
        while chain.len() < MAX_CHAIN {
            let next_id = match curr {
                Gradient::Linear(g) => g.href.as_deref(),
                Gradient::Radial(g) => g.href.as_deref(),
            };
            let Some(nid) = next_id else {
                break;
            };
            if seen_ids.contains(&nid) {
                break;
            }
            let Some(next_g) = gradients.get(nid) else {
                break;
            };
            seen_ids.push(nid);
            chain.push(next_g);
            curr = next_g;
        }

        // Common inherited attributes from the chain.
        let units = chain
            .iter()
            .find_map(|g| match g {
                Gradient::Linear(l) => l.units,
                Gradient::Radial(r) => r.units,
            })
            .unwrap_or(Units::ObjectBoundingBox);
        let spread = chain
            .iter()
            .find_map(|g| match g {
                Gradient::Linear(l) => l.spread,
                Gradient::Radial(r) => r.spread,
            })
            .unwrap_or(SpreadMethod::Pad);
        let grad_transform = chain
            .iter()
            .find_map(|g| match g {
                Gradient::Linear(l) => l.transform,
                Gradient::Radial(r) => r.transform,
            })
            .unwrap_or(Transform::IDENTITY);
        let raw_stops: &[GradientStop] = chain
            .iter()
            .find_map(|g| {
                let s = match g {
                    Gradient::Linear(l) => &l.stops,
                    Gradient::Radial(r) => &r.stops,
                };
                (!s.is_empty()).then_some(s.as_slice())
            })
            .unwrap_or(&[]);

        let stops = normalize_stops(raw_stops);

        let grad_to_device = match units {
            Units::UserSpaceOnUse => ctm.multiply(grad_transform),
            Units::ObjectBoundingBox => {
                let b = bbox?;
                let bw = b.width();
                let bh = b.height();
                if bw <= 1e-12 || bh <= 1e-12 {
                    return None;
                }
                let bbox_tf = Transform([bw, 0.0, 0.0, bh, b.min_x, b.min_y]);
                ctm.multiply(bbox_tf).multiply(grad_transform)
            }
        };
        let inv_transform = grad_to_device.invert()?;

        let (vw, vh) = viewport;
        let vdiag = (vw * vw + vh * vh).sqrt() * std::f64::consts::FRAC_1_SQRT_2;

        match root {
            Gradient::Linear(_) => {
                let x1_l = chain
                    .iter()
                    .find_map(|g| match g {
                        Gradient::Linear(l) => l.x1,
                        _ => None,
                    })
                    .unwrap_or(Length::Percent(0.0));
                let y1_l = chain
                    .iter()
                    .find_map(|g| match g {
                        Gradient::Linear(l) => l.y1,
                        _ => None,
                    })
                    .unwrap_or(Length::Percent(0.0));
                let x2_l = chain
                    .iter()
                    .find_map(|g| match g {
                        Gradient::Linear(l) => l.x2,
                        _ => None,
                    })
                    .unwrap_or(Length::Percent(100.0));
                let y2_l = chain
                    .iter()
                    .find_map(|g| match g {
                        Gradient::Linear(l) => l.y2,
                        _ => None,
                    })
                    .unwrap_or(Length::Percent(0.0));

                let (x1, y1, x2, y2) = match units {
                    Units::ObjectBoundingBox => (
                        x1_l.resolve_bbox(),
                        y1_l.resolve_bbox(),
                        x2_l.resolve_bbox(),
                        y2_l.resolve_bbox(),
                    ),
                    Units::UserSpaceOnUse => (
                        x1_l.resolve(vw),
                        y1_l.resolve(vh),
                        x2_l.resolve(vw),
                        y2_l.resolve(vh),
                    ),
                };
                let dx = x2 - x1;
                let dy = y2 - y1;
                let len_sq = dx * dx + dy * dy;
                Some(Self::Linear {
                    inv_transform,
                    x1,
                    y1,
                    dx,
                    dy,
                    len_sq,
                    spread,
                    stops,
                    opacity: opacity.clamp(0.0, 1.0),
                })
            }
            Gradient::Radial(_) => {
                let cx_l = chain
                    .iter()
                    .find_map(|g| match g {
                        Gradient::Radial(r) => r.cx,
                        _ => None,
                    })
                    .unwrap_or(Length::Percent(50.0));
                let cy_l = chain
                    .iter()
                    .find_map(|g| match g {
                        Gradient::Radial(r) => r.cy,
                        _ => None,
                    })
                    .unwrap_or(Length::Percent(50.0));
                let r_l = chain
                    .iter()
                    .find_map(|g| match g {
                        Gradient::Radial(r) => r.r,
                        _ => None,
                    })
                    .unwrap_or(Length::Percent(50.0));
                let fx_l = chain.iter().find_map(|g| match g {
                    Gradient::Radial(r) => r.fx,
                    _ => None,
                });
                let fy_l = chain.iter().find_map(|g| match g {
                    Gradient::Radial(r) => r.fy,
                    _ => None,
                });
                let fr_l = chain
                    .iter()
                    .find_map(|g| match g {
                        Gradient::Radial(r) => r.fr,
                        _ => None,
                    })
                    .unwrap_or(Length::Percent(0.0));

                let (cx, cy, r, mut fx, mut fy, fr) = match units {
                    Units::ObjectBoundingBox => {
                        let cx = cx_l.resolve_bbox();
                        let cy = cy_l.resolve_bbox();
                        let r = r_l.resolve_bbox().max(0.0);
                        let fx = fx_l.map_or(cx, Length::resolve_bbox);
                        let fy = fy_l.map_or(cy, Length::resolve_bbox);
                        let fr = fr_l.resolve_bbox().max(0.0);
                        (cx, cy, r, fx, fy, fr)
                    }
                    Units::UserSpaceOnUse => {
                        let cx = cx_l.resolve(vw);
                        let cy = cy_l.resolve(vh);
                        let r = r_l.resolve(vdiag).max(0.0);
                        let fx = fx_l.map_or(cx, |l| l.resolve(vw));
                        let fy = fy_l.map_or(cy, |l| l.resolve(vh));
                        let fr = fr_l.resolve(vdiag).max(0.0);
                        (cx, cy, r, fx, fy, fr)
                    }
                };

                // SVG 1.1: clamp focal point inside outer circle if fr == 0.
                if fr <= 1e-12 && r > 1e-12 {
                    let dfx = fx - cx;
                    let dfy = fy - cy;
                    let dist = dfx.hypot(dfy);
                    if dist >= r {
                        let scale = (r * 0.9999) / dist;
                        fx = cx + dfx * scale;
                        fy = cy + dfy * scale;
                    }
                }

                Some(Self::Radial {
                    inv_transform,
                    cx,
                    cy,
                    r,
                    fx,
                    fy,
                    fr,
                    spread,
                    stops,
                    opacity: opacity.clamp(0.0, 1.0),
                })
            }
        }
    }

    /// Evaluates the gradient color at device pixel coordinate `(px, py)`.
    #[inline]
    pub fn sample(&self, px: f64, py: f64) -> Rgba {
        match self {
            Self::Linear {
                inv_transform,
                x1,
                y1,
                dx,
                dy,
                len_sq,
                spread,
                stops,
                opacity,
            } => {
                if stops.is_empty() {
                    return Rgba::TRANSPARENT;
                }
                if *len_sq <= 1e-18 {
                    return stops
                        .last()
                        .map_or(Rgba::TRANSPARENT, |s| s.color.with_opacity(*opacity));
                }
                let (gx, gy) = inv_transform.apply(px, py);
                let t = ((gx - x1) * dx + (gy - y1) * dy) / len_sq;
                sample_stops(stops, apply_spread(t, *spread)).with_opacity(*opacity)
            }
            Self::Radial {
                inv_transform,
                cx,
                cy,
                r,
                fx,
                fy,
                fr,
                spread,
                stops,
                opacity,
            } => {
                if stops.is_empty() {
                    return Rgba::TRANSPARENT;
                }
                if *r <= 1e-12 {
                    return stops
                        .last()
                        .map_or(Rgba::TRANSPARENT, |s| s.color.with_opacity(*opacity));
                }
                let (gx, gy) = inv_transform.apply(px, py);

                let t_opt = if (*fx - cx).abs() < 1e-12
                    && (*fy - cy).abs() < 1e-12
                    && *fr <= 1e-12
                {
                    Some((gx - cx).hypot(gy - cy) / r)
                } else {
                    let cdx = cx - fx;
                    let cdy = cy - fy;
                    let dr = r - fr;
                    let pdx = gx - fx;
                    let pdy = gy - fy;

                    let a = cdx * cdx + cdy * cdy - dr * dr;
                    let b = pdx * cdx + pdy * cdy + fr * dr;
                    let c = pdx * pdx + pdy * pdy - fr * fr;

                    if a.abs() < 1e-18 {
                        if b.abs() < 1e-18 {
                            None
                        } else {
                            let t = c / (2.0 * b);
                            (fr + t * dr >= 0.0).then_some(t)
                        }
                    } else {
                        let disc = b * b - a * c;
                        if disc < 0.0 {
                            None
                        } else {
                            let sq = disc.sqrt();
                            let t1 = (b + sq) / a;
                            let t2 = (b - sq) / a;
                            let valid1 = fr + t1 * dr >= -1e-9;
                            let valid2 = fr + t2 * dr >= -1e-9;
                            match (valid1, valid2) {
                                (true, true) => Some(t1.max(t2)),
                                (true, false) => Some(t1),
                                (false, true) => Some(t2),
                                (false, false) => None,
                            }
                        }
                    }
                };

                match t_opt {
                    Some(t) if t.is_finite() => {
                        sample_stops(stops, apply_spread(t, *spread)).with_opacity(*opacity)
                    }
                    _ => Rgba::TRANSPARENT,
                }
            }
        }
    }
}

fn normalize_stops(raw: &[GradientStop]) -> Vec<GradientStop> {
    let mut out = Vec::with_capacity(raw.len());
    let mut last_offset = 0.0f64;
    for stop in raw {
        let clamped = stop.offset.clamp(0.0, 1.0).max(last_offset);
        last_offset = clamped;
        out.push(GradientStop {
            offset: clamped,
            color: stop.color,
        });
    }
    out
}

#[inline]
fn apply_spread(t: f64, spread: SpreadMethod) -> f64 {
    if !t.is_finite() {
        return 0.0;
    }
    match spread {
        SpreadMethod::Pad => t.clamp(0.0, 1.0),
        SpreadMethod::Repeat => t.rem_euclid(1.0),
        SpreadMethod::Reflect => {
            let m = t.rem_euclid(2.0);
            if m > 1.0 { 2.0 - m } else { m }
        }
    }
}

#[inline]
fn sample_stops(stops: &[GradientStop], t: f64) -> Rgba {
    if stops.is_empty() {
        return Rgba::TRANSPARENT;
    }
    if stops.len() == 1 || t <= stops[0].offset {
        return stops[0].color;
    }
    if let Some(last) = stops.last()
        && t >= last.offset
    {
        return last.color;
    }
    for pair in stops.windows(2) {
        let s0 = pair[0];
        let s1 = pair[1];
        if t <= s1.offset {
            let span = s1.offset - s0.offset;
            if span <= 1e-12 {
                return s1.color;
            }
            let frac = ((t - s0.offset) / span).clamp(0.0, 1.0);
            let lerp = |a: u8, b: u8| -> u8 {
                (f64::from(a) + (f64::from(b) - f64::from(a)) * frac)
                    .round()
                    .clamp(0.0, 255.0) as u8
            };
            return Rgba::new(
                lerp(s0.color.r, s1.color.r),
                lerp(s0.color.g, s1.color.g),
                lerp(s0.color.b, s1.color.b),
                lerp(s0.color.a, s1.color.a),
            );
        }
    }
    stops.last().map_or(Rgba::TRANSPARENT, |s| s.color)
}

/// Element-local presentation attributes and inline CSS `style="..."` overrides.
#[derive(Clone, Debug, Default)]
pub struct LocalStyle {
    /// Local `fill` override.
    pub fill: Option<Paint>,
    /// Local `fill-opacity` override.
    pub fill_opacity: Option<f64>,
    /// Local `fill-rule` override.
    pub fill_rule: Option<FillRule>,
    /// Local `stroke` override.
    pub stroke: Option<Paint>,
    /// Local `stroke-width` override.
    pub stroke_width: Option<Length>,
    /// Local `stroke-opacity` override.
    pub stroke_opacity: Option<f64>,
    /// Local `stroke-linecap` override.
    pub stroke_linecap: Option<LineCap>,
    /// Local `stroke-linejoin` override.
    pub stroke_linejoin: Option<LineJoin>,
    /// Local `stroke-miterlimit` override.
    pub stroke_miterlimit: Option<f64>,
    /// Local `stroke-dasharray` override (`Some(None)` explicitly sets `none`).
    pub stroke_dasharray: Option<Option<Vec<Length>>>,
    /// Local `stroke-dashoffset` override.
    pub stroke_dashoffset: Option<Length>,
    /// Local `opacity` (non-inherited).
    pub opacity: Option<f64>,
    /// Local `color` override (inherited, used by `currentColor`).
    pub color: Option<Rgba>,
    /// Local `display` (non-inherited).
    pub display: Option<Display>,
    /// Local `visibility` (inherited).
    pub visibility: Option<Visibility>,
    /// Local `clip-path` fragment id without `#` (non-inherited).
    pub clip_path: Option<Option<String>>,
    /// Local `clip-rule` override (inherited).
    pub clip_rule: Option<FillRule>,
    /// Local `transform` override from inline CSS `style="transform: ..."` if specified.
    pub css_transform: Option<Transform>,
}

impl LocalStyle {
    /// Returns `true` if no local overrides are present.
    pub fn is_empty(&self) -> bool {
        self.fill.is_none()
            && self.fill_opacity.is_none()
            && self.fill_rule.is_none()
            && self.stroke.is_none()
            && self.stroke_width.is_none()
            && self.stroke_opacity.is_none()
            && self.stroke_linecap.is_none()
            && self.stroke_linejoin.is_none()
            && self.stroke_miterlimit.is_none()
            && self.stroke_dasharray.is_none()
            && self.stroke_dashoffset.is_none()
            && self.opacity.is_none()
            && self.color.is_none()
            && self.display.is_none()
            && self.visibility.is_none()
            && self.clip_path.is_none()
            && self.clip_rule.is_none()
            && self.css_transform.is_none()
    }

    /// Applies one presentation attribute `(name, value)` to this local style.
    pub fn apply_property(&mut self, name: &str, value: &str) {
        let val = value.trim();
        if val.is_empty() {
            return;
        }
        let is_inherit = val.eq_ignore_ascii_case("inherit");
        match name.to_ascii_lowercase().as_str() {
            "fill" => {
                if is_inherit {
                    self.fill = None;
                } else if let Some(p) = parse_paint(val) {
                    self.fill = Some(p);
                }
            }
            "fill-opacity" => {
                if is_inherit {
                    self.fill_opacity = None;
                } else if let Some(v) = parse_opacity(val) {
                    self.fill_opacity = Some(v);
                }
            }
            "fill-rule" => {
                if is_inherit {
                    self.fill_rule = None;
                } else if let Some(r) = parse_fill_rule(val) {
                    self.fill_rule = Some(r);
                }
            }
            "stroke" => {
                if is_inherit {
                    self.stroke = None;
                } else if let Some(p) = parse_paint(val) {
                    self.stroke = Some(p);
                }
            }
            "stroke-width" => {
                if is_inherit {
                    self.stroke_width = None;
                } else if let Some(l) = Length::parse(val)
                    && matches!(l, Length::Px(v) | Length::Percent(v) if v >= 0.0)
                {
                    self.stroke_width = Some(l);
                }
            }
            "stroke-opacity" => {
                if is_inherit {
                    self.stroke_opacity = None;
                } else if let Some(v) = parse_opacity(val) {
                    self.stroke_opacity = Some(v);
                }
            }
            "stroke-linecap" => {
                if is_inherit {
                    self.stroke_linecap = None;
                } else if let Some(c) = parse_linecap(val) {
                    self.stroke_linecap = Some(c);
                }
            }
            "stroke-linejoin" => {
                if is_inherit {
                    self.stroke_linejoin = None;
                } else if let Some(j) = parse_linejoin(val) {
                    self.stroke_linejoin = Some(j);
                }
            }
            "stroke-miterlimit" => {
                if is_inherit {
                    self.stroke_miterlimit = None;
                } else if let Some(v) = parse_finite_f64(val)
                    && v >= 1.0
                {
                    self.stroke_miterlimit = Some(v);
                }
            }
            "stroke-dasharray" => {
                if is_inherit {
                    self.stroke_dasharray = None;
                } else if let Some(d) = parse_dasharray(val) {
                    self.stroke_dasharray = Some(d);
                }
            }
            "stroke-dashoffset" => {
                if is_inherit {
                    self.stroke_dashoffset = None;
                } else if let Some(l) = Length::parse(val) {
                    self.stroke_dashoffset = Some(l);
                }
            }
            "opacity" => {
                if is_inherit {
                    self.opacity = None;
                } else if let Some(v) = parse_opacity(val) {
                    self.opacity = Some(v);
                }
            }
            "color" => {
                if is_inherit {
                    self.color = None;
                } else if let Some(ColorValue::Rgba(c)) = parse_css_color(val) {
                    self.color = Some(c);
                }
            }
            "display" => {
                if is_inherit {
                    self.display = None;
                } else if val.eq_ignore_ascii_case("none") {
                    self.display = Some(Display::None);
                } else {
                    self.display = Some(Display::Inline);
                }
            }
            "visibility" => {
                if is_inherit {
                    self.visibility = None;
                } else if val.eq_ignore_ascii_case("visible") {
                    self.visibility = Some(Visibility::Visible);
                } else if val.eq_ignore_ascii_case("hidden")
                    || val.eq_ignore_ascii_case("collapse")
                {
                    self.visibility = Some(Visibility::Hidden);
                }
            }
            "clip-path" => {
                if is_inherit {
                    self.clip_path = None;
                } else if val.eq_ignore_ascii_case("none") {
                    self.clip_path = Some(None);
                } else if let Some(id) = parse_url_fragment(val) {
                    self.clip_path = Some(Some(id));
                }
            }
            "clip-rule" => {
                if is_inherit {
                    self.clip_rule = None;
                } else if let Some(r) = parse_fill_rule(val) {
                    self.clip_rule = Some(r);
                }
            }
            "transform" => {
                if is_inherit {
                    self.css_transform = None;
                } else if let Some(tf) = Transform::parse(val) {
                    self.css_transform = Some(tf);
                }
            }
            _ => {}
        }
    }

    /// Parses and applies an inline CSS `style="..."` declaration list using `feather-css`,
    /// overriding any previously applied presentation attributes.
    pub fn apply_inline_style(&mut self, style_attr: &str) {
        if style_attr.trim().is_empty() {
            return;
        }
        let decl_list = parse_declaration_list(style_attr);
        let arena = &decl_list.arena;
        for item in &decl_list.items {
            let DeclarationItem::Declaration(decl) = item else {
                continue;
            };
            let prop_name = arena.str(decl.name);
            let vals = arena.values(decl.value);
            if vals.is_empty() {
                continue;
            }
            let lower = prop_name.to_ascii_lowercase();
            // Fast path using feather_css::parse_color_from_values directly for pure color properties.
            if lower == "color"
                && let Some(c) = parse_color_from_values(vals, arena)
                && let Some(ColorValue::Rgba(rgba)) = css_color_to_value(&c)
            {
                self.color = Some(rgba);
                continue;
            }
            if (lower == "fill" || lower == "stroke")
                && let Some(c) = parse_color_from_values(vals, arena)
                && let Some(cv) = css_color_to_value(&c)
            {
                let paint = match cv {
                    ColorValue::Rgba(rgba) => Paint::Color(rgba),
                    ColorValue::CurrentColor => Paint::CurrentColor,
                };
                if lower == "fill" {
                    self.fill = Some(paint);
                } else {
                    self.stroke = Some(paint);
                }
                continue;
            }
            let serialized = serialize_component_values(vals, arena);
            self.apply_property(&lower, &serialized);
        }
    }
}

/// Fully resolved computed style for an element during rendering.
#[derive(Clone, Debug)]
pub struct ComputedStyle {
    /// Inherited fill paint (default opaque black).
    pub fill: Paint,
    /// Inherited fill opacity (`0.0..=1.0`, default `1.0`).
    pub fill_opacity: f64,
    /// Inherited fill rule (default `NonZero`).
    pub fill_rule: FillRule,
    /// Inherited stroke paint (default `None`).
    pub stroke: Paint,
    /// Inherited stroke width (default `1.0`).
    pub stroke_width: Length,
    /// Inherited stroke opacity (`0.0..=1.0`, default `1.0`).
    pub stroke_opacity: f64,
    /// Inherited stroke line cap (default `Butt`).
    pub stroke_linecap: LineCap,
    /// Inherited stroke line join (default `Miter`).
    pub stroke_linejoin: LineJoin,
    /// Inherited stroke miter limit (default `4.0`).
    pub stroke_miterlimit: f64,
    /// Inherited stroke dasharray (default `None`).
    pub stroke_dasharray: Option<Vec<Length>>,
    /// Inherited stroke dashoffset (default `0.0`).
    pub stroke_dashoffset: Length,
    /// Inherited `color` (default opaque black).
    pub color: Rgba,
    /// Inherited `visibility` (default `Visible`).
    pub visibility: Visibility,
    /// Inherited `clip-rule` (default `NonZero`).
    pub clip_rule: FillRule,
    /// Non-inherited element/group opacity (`0.0..=1.0`, default `1.0`).
    pub opacity: f64,
    /// Non-inherited `display` (default `Inline`).
    pub display: Display,
    /// Non-inherited `clip-path` id (default `None`).
    pub clip_path: Option<String>,
}

impl Default for ComputedStyle {
    fn default() -> Self {
        Self {
            fill: Paint::Color(Rgba::BLACK),
            fill_opacity: 1.0,
            fill_rule: FillRule::NonZero,
            stroke: Paint::None,
            stroke_width: Length::Px(1.0),
            stroke_opacity: 1.0,
            stroke_linecap: LineCap::Butt,
            stroke_linejoin: LineJoin::Miter,
            stroke_miterlimit: 4.0,
            stroke_dasharray: None,
            stroke_dashoffset: Length::Px(0.0),
            color: Rgba::BLACK,
            visibility: Visibility::Visible,
            clip_rule: FillRule::NonZero,
            opacity: 1.0,
            display: Display::Inline,
            clip_path: None,
        }
    }
}

impl ComputedStyle {
    /// Creates a child style inheriting inherited properties from `self`,
    /// resetting non-inherited properties, and applying `local` overrides.
    pub fn inherit_and_apply(&self, local: &LocalStyle) -> Self {
        let mut child = Self {
            fill: self.fill.clone(),
            fill_opacity: self.fill_opacity,
            fill_rule: self.fill_rule,
            stroke: self.stroke.clone(),
            stroke_width: self.stroke_width,
            stroke_opacity: self.stroke_opacity,
            stroke_linecap: self.stroke_linecap,
            stroke_linejoin: self.stroke_linejoin,
            stroke_miterlimit: self.stroke_miterlimit,
            stroke_dasharray: self.stroke_dasharray.clone(),
            stroke_dashoffset: self.stroke_dashoffset,
            color: self.color,
            visibility: self.visibility,
            clip_rule: self.clip_rule,
            // Non-inherited properties reset to initial values:
            opacity: 1.0,
            display: Display::Inline,
            clip_path: None,
        };

        if let Some(ref fill) = local.fill {
            child.fill = fill.clone();
        }
        if let Some(op) = local.fill_opacity {
            child.fill_opacity = op;
        }
        if let Some(rule) = local.fill_rule {
            child.fill_rule = rule;
        }
        if let Some(ref stroke) = local.stroke {
            child.stroke = stroke.clone();
        }
        if let Some(sw) = local.stroke_width {
            child.stroke_width = sw;
        }
        if let Some(op) = local.stroke_opacity {
            child.stroke_opacity = op;
        }
        if let Some(cap) = local.stroke_linecap {
            child.stroke_linecap = cap;
        }
        if let Some(join) = local.stroke_linejoin {
            child.stroke_linejoin = join;
        }
        if let Some(ml) = local.stroke_miterlimit {
            child.stroke_miterlimit = ml;
        }
        if let Some(ref da) = local.stroke_dasharray {
            child.stroke_dasharray = da.clone();
        }
        if let Some(doff) = local.stroke_dashoffset {
            child.stroke_dashoffset = doff;
        }
        if let Some(col) = local.color {
            child.color = col;
        }
        if let Some(vis) = local.visibility {
            child.visibility = vis;
        }
        if let Some(cr) = local.clip_rule {
            child.clip_rule = cr;
        }
        if let Some(op) = local.opacity {
            child.opacity = op;
        }
        if let Some(disp) = local.display {
            child.display = disp;
        }
        if let Some(ref cp) = local.clip_path {
            child.clip_path = cp.clone();
        }

        child
    }
}

/// Parses a CSS color string using `feather-css`.
pub fn parse_css_color(input: &str) -> Option<ColorValue> {
    let color = parse_color(input.trim())?;
    css_color_to_value(&color)
}

/// Converts a parsed `feather_css::Color` into an sRGB [`ColorValue`].
pub fn css_color_to_value(color: &CssColor) -> Option<ColorValue> {
    match color {
        CssColor::CurrentColor => Some(ColorValue::CurrentColor),
        CssColor::Srgb { r, g, b, alpha } => {
            let rv = r.unwrap_or(0.0).clamp(0.0, 255.0).round() as u8;
            let gv = g.unwrap_or(0.0).clamp(0.0, 255.0).round() as u8;
            let bv = b.unwrap_or(0.0).clamp(0.0, 255.0).round() as u8;
            let av = (alpha.unwrap_or(0.0).clamp(0.0, 1.0) * 255.0).round() as u8;
            Some(ColorValue::Rgba(Rgba::new(rv, gv, bv, av)))
        }
        CssColor::LightDark { light, .. } => css_color_to_value(light),
        CssColor::ColorFunction {
            space,
            channels,
            alpha,
        } => {
            let c0 = channels[0].unwrap_or(0.0);
            let c1 = channels[1].unwrap_or(0.0);
            let c2 = channels[2].unwrap_or(0.0);
            let a = alpha.unwrap_or(0.0).clamp(0.0, 1.0);
            let (sr, sg, sb) = match space {
                PredefinedColorSpace::Srgb => (c0, c1, c2),
                PredefinedColorSpace::SrgbLinear => {
                    (linear_to_srgb(c0), linear_to_srgb(c1), linear_to_srgb(c2))
                }
                PredefinedColorSpace::DisplayP3 => {
                    let lr = srgb_to_linear(c0);
                    let lg = srgb_to_linear(c1);
                    let lb = srgb_to_linear(c2);
                    let (r, g, b) = (
                        1.2249401 * lr - 0.2249401 * lg,
                        -0.0420569 * lr + 1.0420569 * lg,
                        -0.0196376 * lr - 0.0786361 * lg + 1.0982737 * lb,
                    );
                    (linear_to_srgb(r), linear_to_srgb(g), linear_to_srgb(b))
                }
                PredefinedColorSpace::XyzD65 => xyz_d65_to_srgb(c0, c1, c2),
                PredefinedColorSpace::XyzD50 => {
                    // Bradford D50 -> D65 chromatic adaptation, then XYZ D65 -> sRGB.
                    let x = 0.9555766 * c0 - 0.0230393 * c1 + 0.0631636 * c2;
                    let y = -0.0282895 * c0 + 1.0099416 * c1 + 0.0210077 * c2;
                    let z = 0.0122982 * c0 - 0.0204830 * c1 + 1.3299098 * c2;
                    xyz_d65_to_srgb(x, y, z)
                }
                PredefinedColorSpace::A98Rgb
                | PredefinedColorSpace::ProphotoRgb
                | PredefinedColorSpace::Rec2020 => (c0, c1, c2),
            };
            Some(ColorValue::Rgba(rgba_from_unit(sr, sg, sb, a)))
        }
        CssColor::Oklab { l, a, b, alpha } => {
            let (sr, sg, sb) = oklab_to_srgb(l.unwrap_or(0.0), a.unwrap_or(0.0), b.unwrap_or(0.0));
            Some(ColorValue::Rgba(rgba_from_unit(
                sr,
                sg,
                sb,
                alpha.unwrap_or(0.0),
            )))
        }
        CssColor::Oklch { l, c, h, alpha } => {
            let ch = c.unwrap_or(0.0);
            let hr = h.unwrap_or(0.0).to_radians();
            let (sr, sg, sb) = oklab_to_srgb(l.unwrap_or(0.0), ch * hr.cos(), ch * hr.sin());
            Some(ColorValue::Rgba(rgba_from_unit(
                sr,
                sg,
                sb,
                alpha.unwrap_or(0.0),
            )))
        }
        CssColor::Lab { l, a, b, alpha } => {
            let (sr, sg, sb) = lab_to_srgb(l.unwrap_or(0.0), a.unwrap_or(0.0), b.unwrap_or(0.0));
            Some(ColorValue::Rgba(rgba_from_unit(
                sr,
                sg,
                sb,
                alpha.unwrap_or(0.0),
            )))
        }
        CssColor::Lch { l, c, h, alpha } => {
            let ch = c.unwrap_or(0.0);
            let hr = h.unwrap_or(0.0).to_radians();
            let (sr, sg, sb) = lab_to_srgb(l.unwrap_or(0.0), ch * hr.cos(), ch * hr.sin());
            Some(ColorValue::Rgba(rgba_from_unit(
                sr,
                sg,
                sb,
                alpha.unwrap_or(0.0),
            )))
        }
        CssColor::DeviceCmyk { channels, alpha } => {
            let c = channels[0].unwrap_or(0.0).clamp(0.0, 1.0);
            let m = channels[1].unwrap_or(0.0).clamp(0.0, 1.0);
            let y = channels[2].unwrap_or(0.0).clamp(0.0, 1.0);
            let k = channels[3].unwrap_or(0.0).clamp(0.0, 1.0);
            let r = (1.0 - c) * (1.0 - k);
            let g = (1.0 - m) * (1.0 - k);
            let b = (1.0 - y) * (1.0 - k);
            Some(ColorValue::Rgba(rgba_from_unit(
                r,
                g,
                b,
                alpha.unwrap_or(0.0),
            )))
        }
        CssColor::CustomProfile { .. } => None,
    }
}

#[inline]
fn rgba_from_unit(r: f64, g: f64, b: f64, a: f64) -> Rgba {
    Rgba::new(
        (r.clamp(0.0, 1.0) * 255.0).round() as u8,
        (g.clamp(0.0, 1.0) * 255.0).round() as u8,
        (b.clamp(0.0, 1.0) * 255.0).round() as u8,
        (a.clamp(0.0, 1.0) * 255.0).round() as u8,
    )
}

#[inline]
fn linear_to_srgb(c: f64) -> f64 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

#[inline]
fn srgb_to_linear(c: f64) -> f64 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn xyz_d65_to_srgb(x: f64, y: f64, z: f64) -> (f64, f64, f64) {
    let r = 3.240_454_2 * x - 1.537_138_5 * y - 0.498_531_4 * z;
    let g = -0.969_266_0 * x + 1.876_010_8 * y + 0.041_556_0 * z;
    let b = 0.055_643_4 * x - 0.204_025_9 * y + 1.057_225_2 * z;
    (linear_to_srgb(r), linear_to_srgb(g), linear_to_srgb(b))
}

fn oklab_to_srgb(l: f64, a: f64, b: f64) -> (f64, f64, f64) {
    let l_ = l + 0.396_337_777_4 * a + 0.215_803_757_3 * b;
    let m_ = l - 0.105_561_345_8 * a - 0.063_854_172_8 * b;
    let s_ = l - 0.089_484_177_5 * a - 1.291_485_548_0 * b;
    let l3 = l_ * l_ * l_;
    let m3 = m_ * m_ * m_;
    let s3 = s_ * s_ * s_;
    let r = 4.076_741_662_1 * l3 - 3.307_711_591_3 * m3 + 0.230_969_929_2 * s3;
    let g = -1.268_438_004_6 * l3 + 2.609_757_401_1 * m3 - 0.341_319_396_5 * s3;
    let b = -0.004_196_086_3 * l3 - 0.703_418_614_7 * m3 + 1.707_614_701_0 * s3;
    (linear_to_srgb(r), linear_to_srgb(g), linear_to_srgb(b))
}

fn lab_to_srgb(l: f64, a: f64, b: f64) -> (f64, f64, f64) {
    let fy = (l + 16.0) / 116.0;
    let fx = a / 500.0 + fy;
    let fz = fy - b / 200.0;
    let inv = |f: f64| {
        let f3 = f * f * f;
        if f3 > 0.008_856 {
            f3
        } else {
            (116.0 * f - 16.0) / 903.3
        }
    };
    let x50 = inv(fx) * 0.96422;
    let y50 = inv(fy);
    let z50 = inv(fz) * 0.82521;
    let x = 0.9555766 * x50 - 0.0230393 * y50 + 0.0631636 * z50;
    let y = -0.0282895 * x50 + 1.0099416 * y50 + 0.0210077 * z50;
    let z = 0.0122982 * x50 - 0.0204830 * y50 + 1.3299098 * z50;
    xyz_d65_to_srgb(x, y, z)
}

/// Parses an SVG `<paint>` attribute (`none`, `currentColor`, CSS color, or `url(#id) [fallback]`).
pub fn parse_paint(input: &str) -> Option<Paint> {
    let s = input.trim();
    if s.is_empty() {
        return None;
    }
    if s.eq_ignore_ascii_case("none") {
        return Some(Paint::None);
    }
    if s.eq_ignore_ascii_case("currentcolor") {
        return Some(Paint::CurrentColor);
    }
    if let Some((id, rest)) = parse_url_fragment_and_rest(s) {
        let rest = rest.trim();
        let fallback = if rest.is_empty() {
            None
        } else if rest.eq_ignore_ascii_case("none") {
            Some(PaintFallback::None)
        } else if rest.eq_ignore_ascii_case("currentcolor") {
            Some(PaintFallback::CurrentColor)
        } else {
            parse_css_color(rest).map(|cv| match cv {
                ColorValue::Rgba(c) => PaintFallback::Color(c),
                ColorValue::CurrentColor => PaintFallback::CurrentColor,
            })
        };
        return Some(Paint::Url { id, fallback });
    }
    match parse_css_color(s)? {
        ColorValue::Rgba(c) => Some(Paint::Color(c)),
        ColorValue::CurrentColor => Some(Paint::CurrentColor),
    }
}

/// Parses `url(#id)` and returns `"id"`.
pub fn parse_url_fragment(input: &str) -> Option<String> {
    let (id, rest) = parse_url_fragment_and_rest(input.trim())?;
    rest.trim().is_empty().then_some(id)
}

fn parse_url_fragment_and_rest(s: &str) -> Option<(String, &str)> {
    let prefix = s.get(..4)?;
    if !prefix.eq_ignore_ascii_case("url(") {
        return None;
    }
    let after_open = &s[4..];
    let close_idx = after_open.find(')')?;
    let inner = after_open[..close_idx].trim();
    let unquoted = if (inner.starts_with('"') && inner.ends_with('"') && inner.len() >= 2)
        || (inner.starts_with('\'') && inner.ends_with('\'') && inner.len() >= 2)
    {
        inner[1..inner.len() - 1].trim()
    } else {
        inner
    };
    let id = unquoted.strip_prefix('#')?.trim();
    if id.is_empty() {
        return None;
    }
    Some((id.to_owned(), &after_open[close_idx + 1..]))
}

/// Parses an opacity or alpha value (`0.0..=1.0`, or percentage `0%..=100%`).
pub fn parse_opacity(input: &str) -> Option<f64> {
    let s = input.trim();
    if let Some(pct) = s.strip_suffix('%') {
        let v: f64 = pct.trim().parse().ok()?;
        v.is_finite().then(|| (v / 100.0).clamp(0.0, 1.0))
    } else {
        let v: f64 = s.parse().ok()?;
        v.is_finite().then(|| v.clamp(0.0, 1.0))
    }
}

/// Parses a finite floating-point number.
pub fn parse_finite_f64(input: &str) -> Option<f64> {
    let v: f64 = input.trim().parse().ok()?;
    v.is_finite().then_some(v)
}

fn parse_fill_rule(s: &str) -> Option<FillRule> {
    if s.eq_ignore_ascii_case("nonzero") {
        Some(FillRule::NonZero)
    } else if s.eq_ignore_ascii_case("evenodd") {
        Some(FillRule::EvenOdd)
    } else {
        None
    }
}

fn parse_linecap(s: &str) -> Option<LineCap> {
    if s.eq_ignore_ascii_case("butt") {
        Some(LineCap::Butt)
    } else if s.eq_ignore_ascii_case("round") {
        Some(LineCap::Round)
    } else if s.eq_ignore_ascii_case("square") {
        Some(LineCap::Square)
    } else {
        None
    }
}

fn parse_linejoin(s: &str) -> Option<LineJoin> {
    if s.eq_ignore_ascii_case("miter") {
        Some(LineJoin::Miter)
    } else if s.eq_ignore_ascii_case("round") {
        Some(LineJoin::Round)
    } else if s.eq_ignore_ascii_case("bevel") {
        Some(LineJoin::Bevel)
    } else {
        None
    }
}

/// Parses `stroke-dasharray`: `none` -> `Some(None)`, list of non-negative lengths -> `Some(Some(vec))`.
fn parse_dasharray(input: &str) -> Option<Option<Vec<Length>>> {
    let s = input.trim();
    if s.eq_ignore_ascii_case("none") {
        return Some(None);
    }
    let mut out = Vec::new();
    for token in s.split(|c: char| c.is_ascii_whitespace() || c == ',') {
        if token.is_empty() {
            continue;
        }
        if out.len() >= 1024 {
            break;
        }
        let len = Length::parse(token)?;
        match len {
            Length::Px(v) | Length::Percent(v) if v >= 0.0 => out.push(len),
            _ => return None,
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(Some(out))
    }
}

/// Parses `<stop>` attributes (`offset`, `stop-color`, `stop-opacity`, `style`).
pub fn parse_gradient_stop(
    offset_attr: Option<&str>,
    stop_color_attr: Option<&str>,
    stop_opacity_attr: Option<&str>,
    style_attr: Option<&str>,
    inherited_color: Rgba,
) -> GradientStop {
    let offset = offset_attr
        .and_then(parse_opacity)
        .unwrap_or(0.0);

    let mut color_val: Option<ColorValue> = stop_color_attr.and_then(parse_css_color);
    let mut stop_opacity: f64 = stop_opacity_attr.and_then(parse_opacity).unwrap_or(1.0);

    if let Some(style_str) = style_attr
        && !style_str.trim().is_empty()
    {
        let list = parse_declaration_list(style_str);
        let arena = &list.arena;
        for item in &list.items {
            let DeclarationItem::Declaration(decl) = item else {
                continue;
            };
            let name = arena.str(decl.name);
            let vals = arena.values(decl.value);
            if name.eq_ignore_ascii_case("stop-color") {
                if let Some(c) = parse_color_from_values(vals, arena)
                    && let Some(cv) = css_color_to_value(&c)
                {
                    color_val = Some(cv);
                }
            } else if name.eq_ignore_ascii_case("stop-opacity") {
                let s = serialize_component_values(vals, arena);
                if let Some(op) = parse_opacity(&s) {
                    stop_opacity = op;
                }
            }
        }
    }

    let base = match color_val {
        Some(ColorValue::Rgba(c)) => c,
        Some(ColorValue::CurrentColor) => inherited_color,
        None => Rgba::BLACK,
    };

    GradientStop {
        offset,
        color: base.with_opacity(stop_opacity),
    }
}

/// Serializes a slice of CSS [`ComponentValue`]s back into a normalized string
/// so inline CSS declarations share the same parsers as SVG presentation attributes.
pub fn serialize_component_values(values: &[ComponentValue], arena: &CssArena) -> String {
    let mut out = String::new();
    serialize_cv_inner(values, arena, &mut out, 0);
    out
}

fn serialize_cv_inner(
    values: &[ComponentValue],
    arena: &CssArena,
    out: &mut String,
    depth: usize,
) {
    if depth > 16 || out.len() > 65_536 {
        return;
    }
    for &cv in values {
        if out.len() > 65_536 {
            break;
        }
        match cv {
            ComponentValue::Token(tok) => match tok {
                Token::Ident(id) => out.push_str(arena.str(id)),
                Token::Function(id) => {
                    out.push_str(arena.str(id));
                    out.push('(');
                }
                Token::AtKeyword(id) => {
                    out.push('@');
                    out.push_str(arena.str(id));
                }
                Token::Hash(id) | Token::IdHash(id) => {
                    out.push('#');
                    out.push_str(arena.str(id));
                }
                Token::String(id) | Token::UnterminatedString(id) => {
                    out.push('"');
                    out.push_str(arena.str(id));
                    out.push('"');
                }
                Token::Url(id) | Token::UnterminatedUrl(id) => {
                    out.push_str("url(");
                    out.push_str(arena.str(id));
                    out.push(')');
                }
                Token::Number(n) => {
                    let nv = arena.number(n);
                    let repr = arena.str(nv.repr);
                    if repr.is_empty() {
                        out.push_str(&nv.value.to_string());
                    } else {
                        out.push_str(repr);
                    }
                }
                Token::Percentage(n) => {
                    let nv = arena.number(n);
                    let repr = arena.str(nv.repr);
                    if repr.is_empty() {
                        out.push_str(&nv.value.to_string());
                    } else {
                        out.push_str(repr);
                    }
                    out.push('%');
                }
                Token::Dimension { num, unit } => {
                    let nv = arena.number(num);
                    let repr = arena.str(nv.repr);
                    if repr.is_empty() {
                        out.push_str(&nv.value.to_string());
                    } else {
                        out.push_str(repr);
                    }
                    out.push_str(arena.str(unit));
                }
                Token::Delim(c) => out.push(c),
                Token::Whitespace => out.push(' '),
                Token::Comma => out.push(','),
                Token::Colon => out.push(':'),
                Token::Semicolon => out.push(';'),
                Token::OpenParen => out.push('('),
                Token::CloseParen => out.push(')'),
                Token::OpenSquare => out.push('['),
                Token::CloseSquare => out.push(']'),
                Token::OpenCurly => out.push('{'),
                Token::CloseCurly => out.push('}'),
                _ => {}
            },
            ComponentValue::Function { name, args } => {
                out.push_str(arena.str(name));
                out.push('(');
                serialize_cv_inner(arena.values(args), arena, out, depth + 1);
                out.push(')');
            }
            ComponentValue::SimpleBlock { kind, body } => {
                let (open, close) = match kind {
                    BlockKind::Paren => ('(', ')'),
                    BlockKind::Square => ('[', ']'),
                    BlockKind::Curly => ('{', '}'),
                };
                out.push(open);
                serialize_cv_inner(arena.values(body), arena, out, depth + 1);
                out.push(close);
            }
        }
    }
}

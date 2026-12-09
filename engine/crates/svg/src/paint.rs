//! Colors, paints, linear/radial gradients, presentation attributes, and inline CSS styles.

use std::collections::HashMap;

use feather_css::{
    BlockKind, Color as CssColor, ComponentValue, CssArena, DeclarationItem, PredefinedColorSpace,
    Token, parse_color, parse_color_from_values, parse_declaration_list,
};

use crate::path::{BBox, Path};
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
    /// `context-fill`: the fill of the context element (the shape a
    /// marker is on, or the `use` an element is drawn for).
    ContextFill,
    /// `context-stroke`: the context element's stroke.
    ContextStroke,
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

                let t_opt = if (*fx - cx).abs() < 1e-12 && (*fy - cy).abs() < 1e-12 && *fr <= 1e-12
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

/// `text-anchor`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum TextAnchor {
    /// `start` (the default).
    #[default]
    Start,
    /// `middle`.
    Middle,
    /// `end`.
    End,
}

/// `dominant-baseline` (and `alignment-baseline` treated alike).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Baseline {
    /// `auto`, `alphabetic` (the default).
    #[default]
    Alphabetic,
    /// `middle`.
    Middle,
    /// `central`.
    Central,
    /// `hanging`.
    Hanging,
    /// `text-before-edge`, `text-top`.
    TextTop,
    /// `text-after-edge`, `text-bottom`.
    TextBottom,
    /// `ideographic`.
    Ideographic,
    /// `mathematical`.
    Mathematical,
}

/// `font-size` as declared: absolute, or relative to the parent's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FontSize {
    /// Pixels.
    Px(f64),
    /// A multiple of the parent's size (`em`, `%`, `larger`, `smaller`).
    Relative(f64),
}

/// `font-weight` as declared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontWeight {
    /// `1..=1000` (`normal` is 400, `bold` 700).
    Absolute(u16),
    /// `bolder`.
    Bolder,
    /// `lighter`.
    Lighter,
}

/// One of the three things painted for a shape, in `paint-order`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaintLayer {
    /// The fill.
    Fill,
    /// The stroke.
    Stroke,
    /// The markers.
    Markers,
}

/// The default `paint-order`: fill, stroke, markers.
pub const NORMAL_PAINT_ORDER: [PaintLayer; 3] =
    [PaintLayer::Fill, PaintLayer::Stroke, PaintLayer::Markers];

/// `x`, `y`, `width`, `height`, `cx`, `cy`, `r`, `rx`, `ry` and `d` set as
/// CSS properties (SVG 2 geometry properties), which win over the
/// attributes, and `transform-origin` / `transform-box`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Geometry {
    /// `d` (`Some(None)`: `none`).
    pub d: Option<Option<Path>>,
    /// `transform-origin` `(x, y)`.
    pub origin: Option<(Length, Length)>,
    /// `transform-box`: `fill-box` (and the other box keywords) rather
    /// than `view-box`.
    pub fill_box: Option<bool>,
    /// `x`.
    pub x: Option<Length>,
    /// `y`.
    pub y: Option<Length>,
    /// `width` (`auto` is `None`).
    pub width: Option<Length>,
    /// `height`.
    pub height: Option<Length>,
    /// `cx`.
    pub cx: Option<Length>,
    /// `cy`.
    pub cy: Option<Length>,
    /// `r`.
    pub r: Option<Length>,
    /// `rx`.
    pub rx: Option<Length>,
    /// `ry`.
    pub ry: Option<Length>,
    /// `rx: auto` was given.
    pub rx_auto: bool,
    /// `ry: auto` was given.
    pub ry_auto: bool,
}

/// Element-local presentation attributes and CSS declarations, after the
/// cascade (`None`: not specified here, so inherited or initial).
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
    /// Local `transform` override from CSS (`transform: ...`).
    pub css_transform: Option<Transform>,
    /// `mask: url(#id)` (non-inherited; `Some(None)` is `none`).
    pub mask: Option<Option<String>>,
    /// `filter: url(#id)` (non-inherited; `Some(None)` is `none`).
    pub filter: Option<Option<String>>,
    /// `marker-start` (inherited).
    pub marker_start: Option<Option<String>>,
    /// `marker-mid` (inherited).
    pub marker_mid: Option<Option<String>>,
    /// `marker-end` (inherited).
    pub marker_end: Option<Option<String>>,
    /// `font-family` (inherited).
    pub font_family: Option<Vec<String>>,
    /// `font-size` (inherited).
    pub font_size: Option<FontSize>,
    /// `font-weight` (inherited).
    pub font_weight: Option<FontWeight>,
    /// `font-style: italic | oblique` (inherited).
    pub font_italic: Option<bool>,
    /// `text-anchor` (inherited).
    pub text_anchor: Option<TextAnchor>,
    /// `dominant-baseline` (inherited).
    pub dominant_baseline: Option<Baseline>,
    /// `alignment-baseline` (non-inherited).
    pub alignment_baseline: Option<Baseline>,
    /// `letter-spacing` in px (inherited).
    pub letter_spacing: Option<f64>,
    /// `word-spacing` in px (inherited).
    pub word_spacing: Option<f64>,
    /// `stop-color` (non-inherited).
    pub stop_color: Option<ColorValue>,
    /// `stop-opacity` (non-inherited).
    pub stop_opacity: Option<f64>,
    /// `flood-color` (non-inherited).
    pub flood_color: Option<ColorValue>,
    /// `flood-opacity` (non-inherited).
    pub flood_opacity: Option<f64>,
    /// `color-interpolation-filters: linearRGB` (true) or `sRGB` (inherited).
    pub filters_linear: Option<bool>,
    /// `overflow: visible | auto` (true) or `hidden | scroll | clip` (non-inherited).
    pub overflow_visible: Option<bool>,
    /// `paint-order` (inherited).
    pub paint_order: Option<[PaintLayer; 3]>,
    /// `mask-type: alpha` (true) or `luminance` (non-inherited).
    pub mask_alpha: Option<bool>,
    /// `vector-effect: non-scaling-stroke` (non-inherited).
    pub non_scaling_stroke: Option<bool>,
    /// `mix-blend-mode` (non-inherited; `normal` is `SourceOver`).
    pub blend_mode: Option<feather_canvas::CompositeOperation>,
    /// `isolation: isolate` (non-inherited).
    pub isolate: Option<bool>,
    /// Geometry properties set from CSS.
    pub geometry: Option<Box<Geometry>>,
}

/// Every property name [`LocalStyle::apply_property`] reads that is also an
/// SVG presentation attribute.
pub const PRESENTATION_ATTRIBUTES: [&str; 41] = [
    "fill",
    "fill-opacity",
    "fill-rule",
    "stroke",
    "stroke-width",
    "stroke-opacity",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-miterlimit",
    "stroke-dasharray",
    "stroke-dashoffset",
    "opacity",
    "color",
    "display",
    "visibility",
    "clip-path",
    "clip-rule",
    "mask",
    "filter",
    "marker-start",
    "marker-mid",
    "marker-end",
    "font-family",
    "font-size",
    "font-weight",
    "font-style",
    "text-anchor",
    "dominant-baseline",
    "alignment-baseline",
    "letter-spacing",
    "word-spacing",
    "stop-color",
    "stop-opacity",
    "flood-color",
    "flood-opacity",
    "color-interpolation-filters",
    "overflow",
    "paint-order",
    "mask-type",
    "vector-effect",
    "font",
];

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
            && self.mask.is_none()
            && self.filter.is_none()
            && self.marker_start.is_none()
            && self.marker_mid.is_none()
            && self.marker_end.is_none()
            && self.font_family.is_none()
            && self.font_size.is_none()
            && self.font_weight.is_none()
            && self.font_italic.is_none()
            && self.text_anchor.is_none()
            && self.dominant_baseline.is_none()
            && self.alignment_baseline.is_none()
            && self.letter_spacing.is_none()
            && self.word_spacing.is_none()
            && self.stop_color.is_none()
            && self.stop_opacity.is_none()
            && self.flood_color.is_none()
            && self.flood_opacity.is_none()
            && self.filters_linear.is_none()
            && self.overflow_visible.is_none()
            && self.paint_order.is_none()
            && self.mask_alpha.is_none()
            && self.non_scaling_stroke.is_none()
            && self.blend_mode.is_none()
            && self.isolate.is_none()
            && self.geometry.is_none()
    }

    /// Whether `name` is an SVG presentation attribute this crate reads.
    pub fn is_presentation_attribute(name: &str) -> bool {
        name != "font" && PRESENTATION_ATTRIBUTES.contains(&name)
    }

    /// Applies one presentation attribute or CSS declaration `(name, value)`.
    /// An invalid value is ignored, as CSS does.
    pub fn apply_property(&mut self, name: &str, value: &str) {
        let val = value.trim();
        if val.is_empty() {
            return;
        }
        let is_inherit = val.eq_ignore_ascii_case("inherit");
        let lname = name.to_ascii_lowercase();
        // `initial` and `unset` are what "not specified" gives here (exact
        // for inherited properties and for `unset`).
        if val.eq_ignore_ascii_case("initial") || val.eq_ignore_ascii_case("unset") {
            self.clear_property(&lname);
            return;
        }
        match lname.as_str() {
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
                if let Some(v) = parse_opacity(val) {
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
                } else if val.eq_ignore_ascii_case("hidden") || val.eq_ignore_ascii_case("collapse")
                {
                    self.visibility = Some(Visibility::Hidden);
                }
            }
            "clip-path" => {
                if let Some(v) = parse_url_or_none(val) {
                    self.clip_path = Some(v);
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
                if let Some(tf) = Transform::parse(val) {
                    self.css_transform = Some(tf);
                }
            }
            "mask" => {
                if let Some(v) = parse_url_or_none(val) {
                    self.mask = Some(v);
                }
            }
            "filter" => {
                if let Some(v) = parse_url_or_none(val) {
                    self.filter = Some(v);
                }
            }
            "marker-start" | "marker-mid" | "marker-end" | "marker" => {
                let parsed = if is_inherit {
                    None
                } else {
                    match parse_url_or_none(val) {
                        Some(v) => Some(v),
                        None => return,
                    }
                };
                match lname.as_str() {
                    "marker-start" => self.marker_start = parsed,
                    "marker-mid" => self.marker_mid = parsed,
                    "marker-end" => self.marker_end = parsed,
                    _ => {
                        self.marker_start.clone_from(&parsed);
                        self.marker_mid.clone_from(&parsed);
                        self.marker_end = parsed;
                    }
                }
            }
            "font-family" => {
                if is_inherit {
                    self.font_family = None;
                } else {
                    let families = parse_font_family(val);
                    if !families.is_empty() {
                        self.font_family = Some(families);
                    }
                }
            }
            "font-size" => {
                if is_inherit {
                    self.font_size = None;
                } else if let Some(size) = parse_font_size(val) {
                    self.font_size = Some(size);
                }
            }
            "font-weight" => {
                if is_inherit {
                    self.font_weight = None;
                } else if let Some(w) = parse_font_weight(val) {
                    self.font_weight = Some(w);
                }
            }
            "font-style" => {
                if is_inherit {
                    self.font_italic = None;
                } else if val.eq_ignore_ascii_case("normal") {
                    self.font_italic = Some(false);
                } else if val.eq_ignore_ascii_case("italic")
                    || val.to_ascii_lowercase().starts_with("oblique")
                {
                    self.font_italic = Some(true);
                }
            }
            "font" => self.apply_font_shorthand(val),
            "text-anchor" => {
                if is_inherit {
                    self.text_anchor = None;
                } else {
                    match val.to_ascii_lowercase().as_str() {
                        "start" => self.text_anchor = Some(TextAnchor::Start),
                        "middle" => self.text_anchor = Some(TextAnchor::Middle),
                        "end" => self.text_anchor = Some(TextAnchor::End),
                        _ => {}
                    }
                }
            }
            "dominant-baseline" => {
                if is_inherit {
                    self.dominant_baseline = None;
                } else if let Some(b) = parse_baseline(val) {
                    self.dominant_baseline = Some(b);
                }
            }
            "alignment-baseline" => {
                if let Some(b) = parse_baseline(val) {
                    self.alignment_baseline = Some(b);
                }
            }
            "letter-spacing" | "word-spacing" => {
                let v = if is_inherit {
                    None
                } else if val.eq_ignore_ascii_case("normal") {
                    Some(0.0)
                } else {
                    match Length::parse(val) {
                        Some(Length::Px(px)) => Some(px),
                        _ => return,
                    }
                };
                if lname == "letter-spacing" {
                    self.letter_spacing = v;
                } else {
                    self.word_spacing = v;
                }
            }
            "stop-color" => {
                if let Some(c) = parse_css_color(val) {
                    self.stop_color = Some(c);
                }
            }
            "stop-opacity" => {
                if let Some(v) = parse_opacity(val) {
                    self.stop_opacity = Some(v);
                }
            }
            "flood-color" => {
                if let Some(c) = parse_css_color(val) {
                    self.flood_color = Some(c);
                }
            }
            "flood-opacity" => {
                if let Some(v) = parse_opacity(val) {
                    self.flood_opacity = Some(v);
                }
            }
            "color-interpolation-filters" => {
                if is_inherit {
                    self.filters_linear = None;
                } else if val.eq_ignore_ascii_case("srgb") {
                    self.filters_linear = Some(false);
                } else if val.eq_ignore_ascii_case("linearrgb") || val.eq_ignore_ascii_case("auto")
                {
                    self.filters_linear = Some(true);
                }
            }
            "mix-blend-mode" => {
                if let Some(op) = feather_canvas::CompositeOperation::from_css_str(
                    &val.trim().to_ascii_lowercase(),
                )
                .filter(|op| op.is_blend() || *op == feather_canvas::CompositeOperation::SourceOver)
                {
                    self.blend_mode = Some(op);
                }
            }
            "isolation" => match val.trim().to_ascii_lowercase().as_str() {
                "isolate" => self.isolate = Some(true),
                "auto" => self.isolate = Some(false),
                _ => {}
            },
            "overflow" => match val.to_ascii_lowercase().as_str() {
                "visible" | "auto" => self.overflow_visible = Some(true),
                "hidden" | "scroll" | "clip" => self.overflow_visible = Some(false),
                _ => {}
            },
            "paint-order" => {
                if is_inherit {
                    self.paint_order = None;
                } else if let Some(order) = parse_paint_order(val) {
                    self.paint_order = Some(order);
                }
            }
            "mask-type" => {
                if val.eq_ignore_ascii_case("alpha") {
                    self.mask_alpha = Some(true);
                } else if val.eq_ignore_ascii_case("luminance") {
                    self.mask_alpha = Some(false);
                }
            }
            "vector-effect" => {
                if val.eq_ignore_ascii_case("non-scaling-stroke") {
                    self.non_scaling_stroke = Some(true);
                } else if val.eq_ignore_ascii_case("none") {
                    self.non_scaling_stroke = Some(false);
                }
            }
            "d" => {
                let v = val.trim();
                let parsed = if v.eq_ignore_ascii_case("none") {
                    Some(None)
                } else {
                    parse_css_path(v).map(Some)
                };
                if let Some(p) = parsed {
                    self.geometry.get_or_insert_with(Box::default).d = Some(p);
                }
            }
            "transform-origin" => {
                if let Some(o) = parse_transform_origin(val) {
                    self.geometry.get_or_insert_with(Box::default).origin = Some(o);
                }
            }
            "transform-box" => {
                let fill = match val.trim().to_ascii_lowercase().as_str() {
                    "view-box" => Some(false),
                    "fill-box" | "content-box" | "border-box" | "stroke-box" => Some(true),
                    _ => None,
                };
                if fill.is_some() {
                    self.geometry.get_or_insert_with(Box::default).fill_box = fill;
                }
            }
            "x" | "y" | "width" | "height" | "cx" | "cy" | "r" | "rx" | "ry" => {
                let parsed = if val.eq_ignore_ascii_case("auto") {
                    None
                } else {
                    match Length::parse(val) {
                        Some(l) => Some(l),
                        None => return,
                    }
                };
                let g = self.geometry.get_or_insert_with(Box::default);
                match lname.as_str() {
                    "x" => g.x = parsed,
                    "y" => g.y = parsed,
                    "width" => g.width = parsed,
                    "height" => g.height = parsed,
                    "cx" => g.cx = parsed,
                    "cy" => g.cy = parsed,
                    "r" => g.r = parsed,
                    "rx" => {
                        g.rx = parsed;
                        g.rx_auto = parsed.is_none();
                    }
                    _ => {
                        g.ry = parsed;
                        g.ry_auto = parsed.is_none();
                    }
                }
            }
            _ => {}
        }
    }

    fn clear_property(&mut self, lname: &str) {
        match lname {
            "fill" => self.fill = None,
            "fill-opacity" => self.fill_opacity = None,
            "fill-rule" => self.fill_rule = None,
            "stroke" => self.stroke = None,
            "stroke-width" => self.stroke_width = None,
            "stroke-opacity" => self.stroke_opacity = None,
            "stroke-linecap" => self.stroke_linecap = None,
            "stroke-linejoin" => self.stroke_linejoin = None,
            "stroke-miterlimit" => self.stroke_miterlimit = None,
            "stroke-dasharray" => self.stroke_dasharray = None,
            "stroke-dashoffset" => self.stroke_dashoffset = None,
            "opacity" => self.opacity = None,
            "color" => self.color = None,
            "display" => self.display = None,
            "visibility" => self.visibility = None,
            "clip-path" => self.clip_path = None,
            "clip-rule" => self.clip_rule = None,
            "transform" => self.css_transform = None,
            "mask" => self.mask = None,
            "filter" => self.filter = None,
            "marker-start" => self.marker_start = None,
            "marker-mid" => self.marker_mid = None,
            "marker-end" => self.marker_end = None,
            "marker" => {
                self.marker_start = None;
                self.marker_mid = None;
                self.marker_end = None;
            }
            "font-family" => self.font_family = None,
            "font-size" => self.font_size = None,
            "font-weight" => self.font_weight = None,
            "font-style" => self.font_italic = None,
            "text-anchor" => self.text_anchor = None,
            "dominant-baseline" => self.dominant_baseline = None,
            "letter-spacing" => self.letter_spacing = None,
            "word-spacing" => self.word_spacing = None,
            "stop-color" => self.stop_color = None,
            "stop-opacity" => self.stop_opacity = None,
            "flood-color" => self.flood_color = None,
            "flood-opacity" => self.flood_opacity = None,
            "overflow" => self.overflow_visible = None,
            "paint-order" => self.paint_order = None,
            "mix-blend-mode" => self.blend_mode = None,
            "isolation" => self.isolate = None,
            "x" | "y" | "width" | "height" | "cx" | "cy" | "r" | "rx" | "ry" | "d"
            | "transform-origin" | "transform-box" => {
                if let Some(g) = self.geometry.as_deref_mut() {
                    match lname {
                        "x" => g.x = None,
                        "y" => g.y = None,
                        "width" => g.width = None,
                        "height" => g.height = None,
                        "cx" => g.cx = None,
                        "cy" => g.cy = None,
                        "r" => g.r = None,
                        "rx" => {
                            g.rx = None;
                            g.rx_auto = false;
                        }
                        "ry" => {
                            g.ry = None;
                            g.ry_auto = false;
                        }
                        "d" => g.d = None,
                        "transform-origin" => g.origin = None,
                        _ => g.fill_box = None,
                    }
                }
            }
            _ => {}
        }
    }

    /// `font: [style] [variant] [weight] [stretch] size[/line-height] family`.
    fn apply_font_shorthand(&mut self, val: &str) {
        let mut italic = false;
        let mut weight = FontWeight::Absolute(400);
        let mut rest = val.trim();
        for _ in 0..8 {
            let token_end = rest
                .find(|c: char| c.is_ascii_whitespace())
                .unwrap_or(rest.len());
            let token = &rest[..token_end];
            if token.is_empty() {
                return;
            }
            let lt = token.to_ascii_lowercase();
            let size_part = token.split('/').next().unwrap_or(token);
            let is_keyword_weight = parse_font_weight(token).is_some();
            if !is_keyword_weight && let Some(size) = parse_font_size(size_part) {
                let families = parse_font_family(rest[token_end..].trim());
                if families.is_empty() {
                    return;
                }
                self.font_size = Some(size);
                self.font_family = Some(families);
                self.font_italic = Some(italic);
                self.font_weight = Some(weight);
                return;
            }
            if lt == "italic" || lt == "oblique" {
                italic = true;
            } else if let Some(w) = parse_font_weight(token) {
                weight = w;
            } else if !matches!(
                lt.as_str(),
                "normal" | "small-caps" | "condensed" | "expanded" | "semi-condensed"
            ) {
                return;
            }
            rest = rest[token_end..].trim_start();
        }
    }

    /// Parses and applies an inline CSS `style="..."` declaration list using `feather-css`,
    /// overriding any previously applied presentation attributes.
    pub fn apply_inline_style(&mut self, style_attr: &str) {
        let mut important = Vec::new();
        for (name, value, is_important) in crate::css::parse_declarations(style_attr) {
            if is_important {
                important.push((name, value));
            } else {
                self.apply_property(&name, &value);
            }
        }
        for (name, value) in important {
            self.apply_property(&name, &value);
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
    /// Non-inherited `mask` id.
    pub mask: Option<String>,
    /// Non-inherited `filter` id.
    pub filter: Option<String>,
    /// Inherited `marker-start` id.
    pub marker_start: Option<String>,
    /// Inherited `marker-mid` id.
    pub marker_mid: Option<String>,
    /// Inherited `marker-end` id.
    pub marker_end: Option<String>,
    /// Inherited `font-family` list.
    pub font_family: Vec<String>,
    /// Inherited font size in user units (default 16).
    pub font_size: f64,
    /// Inherited font weight (default 400).
    pub font_weight: u16,
    /// Inherited italic flag.
    pub font_italic: bool,
    /// Inherited `text-anchor`.
    pub text_anchor: TextAnchor,
    /// Inherited `dominant-baseline`.
    pub dominant_baseline: Baseline,
    /// Non-inherited `alignment-baseline`.
    pub alignment_baseline: Option<Baseline>,
    /// Inherited `letter-spacing` (px).
    pub letter_spacing: f64,
    /// Inherited `word-spacing` (px).
    pub word_spacing: f64,
    /// Inherited `color-interpolation-filters` (`true`: linearRGB, the default).
    pub filters_linear: bool,
    /// Non-inherited `overflow` (`None`: the element's default).
    pub overflow_visible: Option<bool>,
    /// Inherited `paint-order`.
    pub paint_order: [PaintLayer; 3],
    /// Non-inherited `mask-type: alpha`.
    pub mask_alpha: bool,
    /// Non-inherited `vector-effect: non-scaling-stroke`.
    pub non_scaling_stroke: bool,
    /// Non-inherited `mix-blend-mode` (`SourceOver`: `normal`).
    pub blend_mode: feather_canvas::CompositeOperation,
    /// Non-inherited `isolation: isolate`.
    pub isolate: bool,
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
            mask: None,
            filter: None,
            marker_start: None,
            marker_mid: None,
            marker_end: None,
            font_family: Vec::new(),
            font_size: 16.0,
            font_weight: 400,
            font_italic: false,
            text_anchor: TextAnchor::Start,
            dominant_baseline: Baseline::Alphabetic,
            alignment_baseline: None,
            letter_spacing: 0.0,
            word_spacing: 0.0,
            filters_linear: true,
            overflow_visible: None,
            paint_order: NORMAL_PAINT_ORDER,
            mask_alpha: false,
            non_scaling_stroke: false,
            blend_mode: feather_canvas::CompositeOperation::SourceOver,
            isolate: false,
        }
    }
}

impl ComputedStyle {
    /// Creates a child style inheriting inherited properties from `self`,
    /// resetting non-inherited properties, and applying `local` overrides.
    pub fn inherit_and_apply(&self, local: &LocalStyle) -> Self {
        let mut child = self.clone();
        // Non-inherited properties reset to initial values:
        child.opacity = 1.0;
        child.display = Display::Inline;
        child.clip_path = None;
        child.mask = None;
        child.filter = None;
        child.alignment_baseline = None;
        child.overflow_visible = None;
        child.mask_alpha = false;
        child.non_scaling_stroke = false;
        child.blend_mode = feather_canvas::CompositeOperation::SourceOver;
        child.isolate = false;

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
            child.stroke_dasharray.clone_from(da);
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
            child.clip_path.clone_from(cp);
        }
        if let Some(ref m) = local.mask {
            child.mask.clone_from(m);
        }
        if let Some(ref f) = local.filter {
            child.filter.clone_from(f);
        }
        if let Some(ref m) = local.marker_start {
            child.marker_start.clone_from(m);
        }
        if let Some(ref m) = local.marker_mid {
            child.marker_mid.clone_from(m);
        }
        if let Some(ref m) = local.marker_end {
            child.marker_end.clone_from(m);
        }
        if let Some(ref f) = local.font_family {
            child.font_family.clone_from(f);
        }
        if let Some(size) = local.font_size {
            let px = match size {
                FontSize::Px(px) => px,
                FontSize::Relative(k) => self.font_size * k,
            };
            child.font_size = if px.is_finite() {
                px.clamp(0.0, 10_000.0)
            } else {
                self.font_size
            };
        }
        if let Some(w) = local.font_weight {
            child.font_weight = match w {
                FontWeight::Absolute(v) => v,
                FontWeight::Bolder => match self.font_weight {
                    0..=349 => 400,
                    350..=549 => 700,
                    _ => 900,
                },
                FontWeight::Lighter => match self.font_weight {
                    0..=549 => 100,
                    550..=749 => 400,
                    _ => 700,
                },
            };
        }
        if let Some(i) = local.font_italic {
            child.font_italic = i;
        }
        if let Some(a) = local.text_anchor {
            child.text_anchor = a;
        }
        if let Some(b) = local.dominant_baseline {
            child.dominant_baseline = b;
        }
        if let Some(b) = local.alignment_baseline {
            child.alignment_baseline = Some(b);
        }
        if let Some(v) = local.letter_spacing {
            child.letter_spacing = v;
        }
        if let Some(v) = local.word_spacing {
            child.word_spacing = v;
        }
        if let Some(v) = local.filters_linear {
            child.filters_linear = v;
        }
        if let Some(v) = local.overflow_visible {
            child.overflow_visible = Some(v);
        }
        if let Some(v) = local.paint_order {
            child.paint_order = v;
        }
        if let Some(v) = local.mask_alpha {
            child.mask_alpha = v;
        }
        if let Some(v) = local.non_scaling_stroke {
            child.non_scaling_stroke = v;
        }
        if let Some(v) = local.blend_mode {
            child.blend_mode = v;
        }
        if let Some(v) = local.isolate {
            child.isolate = v;
        }
        child
    }
}

/// `url(#id)` -> `Some(Some(id))`, `none` -> `Some(None)`, anything else `None`.
pub fn parse_url_or_none(val: &str) -> Option<Option<String>> {
    if val.trim().eq_ignore_ascii_case("none") {
        return Some(None);
    }
    parse_url_fragment(val).map(Some)
}

/// `font-family`: a comma-separated list of names, quoted or not.
pub fn parse_font_family(val: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in val.split(',') {
        if out.len() >= 16 {
            break;
        }
        let p = part.trim();
        let unquoted = p
            .strip_prefix('"')
            .and_then(|q| q.strip_suffix('"'))
            .or_else(|| p.strip_prefix('\'').and_then(|q| q.strip_suffix('\'')))
            .unwrap_or(p);
        let name = unquoted
            .split_ascii_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if !name.is_empty() {
            out.push(name);
        }
    }
    out
}

/// `font-size`: a length, a percentage or `em` of the parent's, or a keyword.
pub fn parse_font_size(val: &str) -> Option<FontSize> {
    let v = val.trim().to_ascii_lowercase();
    let keyword = match v.as_str() {
        "xx-small" => Some(9.0),
        "x-small" => Some(10.0),
        "small" => Some(13.0),
        "medium" => Some(16.0),
        "large" => Some(18.0),
        "x-large" => Some(24.0),
        "xx-large" => Some(32.0),
        "xxx-large" => Some(48.0),
        _ => None,
    };
    if let Some(px) = keyword {
        return Some(FontSize::Px(px));
    }
    match v.as_str() {
        "larger" => return Some(FontSize::Relative(1.2)),
        "smaller" => return Some(FontSize::Relative(1.0 / 1.2)),
        _ => {}
    }
    if let Some(num) = v.strip_suffix("em")
        && !num.ends_with('r')
    {
        let k: f64 = num.trim().parse().ok()?;
        return (k.is_finite() && k >= 0.0).then_some(FontSize::Relative(k));
    }
    if let Some(num) = v.strip_suffix("ex") {
        let k: f64 = num.trim().parse().ok()?;
        return (k.is_finite() && k >= 0.0).then_some(FontSize::Relative(k * 0.5));
    }
    match Length::parse(&v)? {
        Length::Px(px) if px >= 0.0 => Some(FontSize::Px(px)),
        Length::Percent(p) if p >= 0.0 => Some(FontSize::Relative(p / 100.0)),
        _ => None,
    }
}

/// `font-weight`.
pub fn parse_font_weight(val: &str) -> Option<FontWeight> {
    let v = val.trim().to_ascii_lowercase();
    match v.as_str() {
        "normal" => Some(FontWeight::Absolute(400)),
        "bold" => Some(FontWeight::Absolute(700)),
        "bolder" => Some(FontWeight::Bolder),
        "lighter" => Some(FontWeight::Lighter),
        _ => {
            let n: f64 = v.parse().ok()?;
            (n.is_finite() && (1.0..=1000.0).contains(&n))
                .then(|| FontWeight::Absolute(n.round() as u16))
        }
    }
}

/// `path("...")` of the CSS `d` property.
fn parse_css_path(v: &str) -> Option<Path> {
    let inner = v
        .strip_prefix("path(")
        .or_else(|| v.strip_prefix("PATH("))?;
    let inner = inner.trim_end().strip_suffix(')')?.trim();
    let unquoted = inner
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| inner.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))?;
    Some(Path::parse(unquoted))
}

/// `transform-origin`: one or two of keywords, lengths and percentages
/// (a third, z, is ignored).
fn parse_transform_origin(val: &str) -> Option<(Length, Length)> {
    let words: Vec<&str> = val.split_ascii_whitespace().collect();
    let half = Length::Percent(50.0);
    let word = |w: &str| -> Option<(Length, char)> {
        Some(match w.to_ascii_lowercase().as_str() {
            "left" => (Length::Percent(0.0), 'x'),
            "right" => (Length::Percent(100.0), 'x'),
            "top" => (Length::Percent(0.0), 'y'),
            "bottom" => (Length::Percent(100.0), 'y'),
            "center" => (half, 'c'),
            _ => (Length::parse(w)?, 'l'),
        })
    };
    match words.as_slice() {
        [a] => {
            let (l, k) = word(a)?;
            Some(if k == 'y' { (half, l) } else { (l, half) })
        }
        [a, b] | [a, b, _] => {
            let (la, ka) = word(a)?;
            let (lb, kb) = word(b)?;
            if ka == 'y' || kb == 'x' {
                Some((lb, la))
            } else {
                Some((la, lb))
            }
        }
        _ => None,
    }
}

fn parse_baseline(val: &str) -> Option<Baseline> {
    Some(match val.trim().to_ascii_lowercase().as_str() {
        "auto" | "alphabetic" | "baseline" | "use-script" | "no-change" | "reset-size" => {
            Baseline::Alphabetic
        }
        "middle" => Baseline::Middle,
        "central" => Baseline::Central,
        "hanging" => Baseline::Hanging,
        "text-before-edge" | "text-top" | "before-edge" => Baseline::TextTop,
        "text-after-edge" | "text-bottom" | "after-edge" => Baseline::TextBottom,
        "ideographic" => Baseline::Ideographic,
        "mathematical" => Baseline::Mathematical,
        _ => return None,
    })
}

fn parse_paint_order(val: &str) -> Option<[PaintLayer; 3]> {
    if val.trim().eq_ignore_ascii_case("normal") {
        return Some(NORMAL_PAINT_ORDER);
    }
    let mut out: Vec<PaintLayer> = Vec::with_capacity(3);
    for tok in val.split_ascii_whitespace() {
        let layer = match tok.to_ascii_lowercase().as_str() {
            "fill" => PaintLayer::Fill,
            "stroke" => PaintLayer::Stroke,
            "markers" => PaintLayer::Markers,
            _ => return None,
        };
        if out.contains(&layer) || out.len() >= 3 {
            return None;
        }
        out.push(layer);
    }
    if out.is_empty() {
        return None;
    }
    for layer in NORMAL_PAINT_ORDER {
        if !out.contains(&layer) {
            out.push(layer);
        }
    }
    Some([out[0], out[1], out[2]])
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
    if s.eq_ignore_ascii_case("context-fill") {
        return Some(Paint::ContextFill);
    }
    if s.eq_ignore_ascii_case("context-stroke") {
        return Some(Paint::ContextStroke);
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
    let id = unquoted.strip_prefix('#')?;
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
    let offset = offset_attr.and_then(parse_opacity).unwrap_or(0.0);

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

fn serialize_cv_inner(values: &[ComponentValue], arena: &CssArena, out: &mut String, depth: usize) {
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

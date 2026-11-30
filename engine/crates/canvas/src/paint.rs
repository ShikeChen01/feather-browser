//! Colors, CSS color parsing via `feather-css`, linear, radial and conic gradients,
//! patterns, and paint sampling (including `drawImage` sources).

use feather_css::{Color as CssColor, PredefinedColorSpace, parse_color};

use std::sync::Arc;

use crate::state::Smoothing;
use crate::state::Transform2D;
use crate::{CanvasError, ImageData};

/// Maximum number of color stops permitted on a single gradient.
pub const MAX_GRADIENT_STOPS: usize = 4096;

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
    /// Opaque black (`#000000`).
    pub const BLACK: Self = Self::new(0, 0, 0, 255);
    /// Opaque white (`#ffffff`).
    pub const WHITE: Self = Self::new(255, 255, 255, 255);
    /// Transparent black (`rgba(0, 0, 0, 0)`).
    pub const TRANSPARENT: Self = Self::new(0, 0, 0, 0);

    /// Constructs a straight-alpha RGBA color.
    #[inline]
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// Constructs an opaque RGB color (`a = 255`).
    #[inline]
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    /// Parses a CSS `<color>` string via `feather-css`.
    #[inline]
    pub fn from_css(input: &str) -> Option<Self> {
        parse_css_color(input)
    }

    /// Converts this straight-alpha color into premultiplied normalized `[r, g, b, a]` in `0.0..=1.0`.
    #[inline]
    pub fn to_premul_f32(self) -> [f32; 4] {
        let a = f32::from(self.a) * (1.0 / 255.0);
        [
            f32::from(self.r) * (1.0 / 255.0) * a,
            f32::from(self.g) * (1.0 / 255.0) * a,
            f32::from(self.b) * (1.0 / 255.0) * a,
            a,
        ]
    }

    /// Converts this straight-alpha color into premultiplied 8-bit RGBA bytes.
    #[inline]
    pub const fn to_premul_u8(self) -> [u8; 4] {
        if self.a == 255 {
            [self.r, self.g, self.b, 255]
        } else if self.a == 0 {
            [0, 0, 0, 0]
        } else {
            let a = self.a as u16;
            [
                ((self.r as u16 * a + 127) / 255) as u8,
                ((self.g as u16 * a + 127) / 255) as u8,
                ((self.b as u16 * a + 127) / 255) as u8,
                self.a,
            ]
        }
    }

    /// Converts premultiplied 8-bit RGBA bytes back to straight-alpha [`Rgba`].
    #[inline]
    pub const fn from_premul_u8(px: [u8; 4]) -> Self {
        let a = px[3];
        if a == 0 {
            Self::TRANSPARENT
        } else if a == 255 {
            Self::new(px[0], px[1], px[2], 255)
        } else {
            let a32 = a as u32;
            let half = a32 / 2;
            let r = (px[0] as u32 * 255 + half) / a32;
            let g = (px[1] as u32 * 255 + half) / a32;
            let b = (px[2] as u32 * 255 + half) / a32;
            Self::new(
                if r > 255 { 255 } else { r as u8 },
                if g > 255 { 255 } else { g as u8 },
                if b > 255 { 255 } else { b as u8 },
                a,
            )
        }
    }
}

/// Parses a CSS `<color>` string using `feather-css` into an 8-bit sRGB [`Rgba`].
///
/// Per HTML Canvas 2D specification, `currentColor` resolves to opaque black
/// when no DOM element computed style is attached.
pub fn parse_css_color(input: &str) -> Option<Rgba> {
    let color = parse_color(input.trim())?;
    css_color_to_rgba(&color)
}

pub(crate) fn css_color_to_rgba(color: &CssColor) -> Option<Rgba> {
    match color {
        CssColor::CurrentColor => Some(Rgba::BLACK),
        CssColor::Srgb { r, g, b, alpha } => {
            let rv = r.unwrap_or(0.0).clamp(0.0, 255.0).round() as u8;
            let gv = g.unwrap_or(0.0).clamp(0.0, 255.0).round() as u8;
            let bv = b.unwrap_or(0.0).clamp(0.0, 255.0).round() as u8;
            let av = (alpha.unwrap_or(0.0).clamp(0.0, 1.0) * 255.0).round() as u8;
            Some(Rgba::new(rv, gv, bv, av))
        }
        CssColor::LightDark { light, .. } => css_color_to_rgba(light),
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
                    let r = 1.224_940_1 * lr - 0.224_940_1 * lg;
                    let g = -0.042_056_9 * lr + 1.042_056_9 * lg;
                    let b = -0.019_637_6 * lr - 0.078_636_1 * lg + 1.098_273_7 * lb;
                    (linear_to_srgb(r), linear_to_srgb(g), linear_to_srgb(b))
                }
                PredefinedColorSpace::XyzD65 => xyz_d65_to_srgb(c0, c1, c2),
                PredefinedColorSpace::XyzD50 => {
                    let x = 0.955_576_6 * c0 - 0.023_039_3 * c1 + 0.063_163_6 * c2;
                    let y = -0.028_289_5 * c0 + 1.009_941_6 * c1 + 0.021_007_7 * c2;
                    let z = 0.012_298_2 * c0 - 0.020_483_0 * c1 + 1.329_909_8 * c2;
                    xyz_d65_to_srgb(x, y, z)
                }
                PredefinedColorSpace::A98Rgb
                | PredefinedColorSpace::ProphotoRgb
                | PredefinedColorSpace::Rec2020 => (c0, c1, c2),
            };
            Some(rgba_from_unit(sr, sg, sb, a))
        }
        CssColor::Oklab { l, a, b, alpha } => {
            let (sr, sg, sb) = oklab_to_srgb(l.unwrap_or(0.0), a.unwrap_or(0.0), b.unwrap_or(0.0));
            Some(rgba_from_unit(sr, sg, sb, alpha.unwrap_or(0.0)))
        }
        CssColor::Oklch { l, c, h, alpha } => {
            let ch = c.unwrap_or(0.0);
            let hr = h.unwrap_or(0.0).to_radians();
            let (sr, sg, sb) = oklab_to_srgb(l.unwrap_or(0.0), ch * hr.cos(), ch * hr.sin());
            Some(rgba_from_unit(sr, sg, sb, alpha.unwrap_or(0.0)))
        }
        CssColor::Lab { l, a, b, alpha } => {
            let (sr, sg, sb) = lab_to_srgb(l.unwrap_or(0.0), a.unwrap_or(0.0), b.unwrap_or(0.0));
            Some(rgba_from_unit(sr, sg, sb, alpha.unwrap_or(0.0)))
        }
        CssColor::Lch { l, c, h, alpha } => {
            let ch = c.unwrap_or(0.0);
            let hr = h.unwrap_or(0.0).to_radians();
            let (sr, sg, sb) = lab_to_srgb(l.unwrap_or(0.0), ch * hr.cos(), ch * hr.sin());
            Some(rgba_from_unit(sr, sg, sb, alpha.unwrap_or(0.0)))
        }
        CssColor::DeviceCmyk { channels, alpha } => {
            let c = channels[0].unwrap_or(0.0).clamp(0.0, 1.0);
            let m = channels[1].unwrap_or(0.0).clamp(0.0, 1.0);
            let y = channels[2].unwrap_or(0.0).clamp(0.0, 1.0);
            let k = channels[3].unwrap_or(0.0).clamp(0.0, 1.0);
            let r = (1.0 - c) * (1.0 - k);
            let g = (1.0 - m) * (1.0 - k);
            let b = (1.0 - y) * (1.0 - k);
            Some(rgba_from_unit(r, g, b, alpha.unwrap_or(0.0)))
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
    let x = 0.955_576_6 * x50 - 0.023_039_3 * y50 + 0.063_163_6 * z50;
    let y = -0.028_289_5 * x50 + 1.009_941_6 * y50 + 0.021_007_7 * z50;
    let z = 0.012_298_2 * x50 - 0.020_483_0 * y50 + 1.329_909_8 * z50;
    xyz_d65_to_srgb(x, y, z)
}

/// A single gradient color stop (`offset` in `0.0..=1.0`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GradientStop {
    /// Position along the gradient in `0.0..=1.0`.
    pub offset: f64,
    /// Straight-alpha sRGB color at this stop.
    pub color: Rgba,
}

/// HTML5 Canvas 2D linear gradient between `(x0, y0)` and `(x1, y1)` in user space.
#[derive(Clone, Debug, PartialEq)]
pub struct LinearGradient {
    /// Start X coordinate.
    pub x0: f64,
    /// Start Y coordinate.
    pub y0: f64,
    /// End X coordinate.
    pub x1: f64,
    /// End Y coordinate.
    pub y1: f64,
    stops: Vec<GradientStop>,
}

impl LinearGradient {
    /// Creates a linear gradient between `(x0, y0)` and `(x1, y1)`.
    ///
    /// Returns [`CanvasError::InvalidArgument`] if any coordinate is non-finite.
    pub fn new(x0: f64, y0: f64, x1: f64, y1: f64) -> Result<Self, CanvasError> {
        if !x0.is_finite() || !y0.is_finite() || !x1.is_finite() || !y1.is_finite() {
            return Err(CanvasError::InvalidArgument);
        }
        Ok(Self {
            x0,
            y0,
            x1,
            y1,
            stops: Vec::new(),
        })
    }

    /// Adds a color stop at `offset` (`0.0..=1.0`).
    ///
    /// Returns [`CanvasError::IndexSize`] if `offset` is non-finite or outside `0.0..=1.0`,
    /// or [`CanvasError::TooLarge`] if [`MAX_GRADIENT_STOPS`] would be exceeded.
    pub fn add_color_stop(&mut self, offset: f64, color: Rgba) -> Result<&mut Self, CanvasError> {
        if !offset.is_finite() || !(0.0..=1.0).contains(&offset) {
            return Err(CanvasError::IndexSize);
        }
        if self.stops.len() >= MAX_GRADIENT_STOPS {
            return Err(CanvasError::TooLarge);
        }
        self.stops.push(GradientStop { offset, color });
        Ok(self)
    }

    /// Adds a color stop using a CSS color string parsed by `feather-css`.
    pub fn add_color_stop_css(&mut self, offset: f64, css: &str) -> Result<&mut Self, CanvasError> {
        if !offset.is_finite() || !(0.0..=1.0).contains(&offset) {
            return Err(CanvasError::IndexSize);
        }
        let color = parse_css_color(css).ok_or(CanvasError::InvalidColor)?;
        self.add_color_stop(offset, color)
    }

    /// Returns the registered stops in insertion order.
    #[inline]
    pub fn stops(&self) -> &[GradientStop] {
        &self.stops
    }
}

/// HTML5 Canvas 2D two-circle radial gradient from `(x0, y0, r0)` to `(x1, y1, r1)` in user space.
#[derive(Clone, Debug, PartialEq)]
pub struct RadialGradient {
    /// Start circle center X.
    pub x0: f64,
    /// Start circle center Y.
    pub y0: f64,
    /// Start circle radius (`>= 0.0`).
    pub r0: f64,
    /// End circle center X.
    pub x1: f64,
    /// End circle center Y.
    pub y1: f64,
    /// End circle radius (`>= 0.0`).
    pub r1: f64,
    stops: Vec<GradientStop>,
}

impl RadialGradient {
    /// Creates a radial gradient from `(x0, y0, r0)` to `(x1, y1, r1)`.
    ///
    /// Returns [`CanvasError::InvalidArgument`] if any value is non-finite, or
    /// [`CanvasError::IndexSize`] if `r0 < 0.0` or `r1 < 0.0`.
    pub fn new(x0: f64, y0: f64, r0: f64, x1: f64, y1: f64, r1: f64) -> Result<Self, CanvasError> {
        if !x0.is_finite()
            || !y0.is_finite()
            || !r0.is_finite()
            || !x1.is_finite()
            || !y1.is_finite()
            || !r1.is_finite()
        {
            return Err(CanvasError::InvalidArgument);
        }
        if r0 < 0.0 || r1 < 0.0 {
            return Err(CanvasError::IndexSize);
        }
        Ok(Self {
            x0,
            y0,
            r0,
            x1,
            y1,
            r1,
            stops: Vec::new(),
        })
    }

    /// Adds a color stop at `offset` (`0.0..=1.0`).
    pub fn add_color_stop(&mut self, offset: f64, color: Rgba) -> Result<&mut Self, CanvasError> {
        if !offset.is_finite() || !(0.0..=1.0).contains(&offset) {
            return Err(CanvasError::IndexSize);
        }
        if self.stops.len() >= MAX_GRADIENT_STOPS {
            return Err(CanvasError::TooLarge);
        }
        self.stops.push(GradientStop { offset, color });
        Ok(self)
    }

    /// Adds a color stop using a CSS color string parsed by `feather-css`.
    pub fn add_color_stop_css(&mut self, offset: f64, css: &str) -> Result<&mut Self, CanvasError> {
        if !offset.is_finite() || !(0.0..=1.0).contains(&offset) {
            return Err(CanvasError::IndexSize);
        }
        let color = parse_css_color(css).ok_or(CanvasError::InvalidColor)?;
        self.add_color_stop(offset, color)
    }

    /// Returns the registered stops in insertion order.
    #[inline]
    pub fn stops(&self) -> &[GradientStop] {
        &self.stops
    }
}

/// HTML Canvas 2D conic gradient around `(x, y)`, starting at `start_angle`
/// radians from the positive x axis and going clockwise (`createConicGradient`).
#[derive(Clone, Debug, PartialEq)]
pub struct ConicGradient {
    /// Angle in radians where offset 0 is, clockwise from the positive x axis.
    pub start_angle: f64,
    /// Center X.
    pub x: f64,
    /// Center Y.
    pub y: f64,
    stops: Vec<GradientStop>,
}

impl ConicGradient {
    /// Creates a conic gradient. Returns [`CanvasError::InvalidArgument`] if
    /// any value is non-finite.
    pub fn new(start_angle: f64, x: f64, y: f64) -> Result<Self, CanvasError> {
        if !start_angle.is_finite() || !x.is_finite() || !y.is_finite() {
            return Err(CanvasError::InvalidArgument);
        }
        Ok(Self {
            start_angle,
            x,
            y,
            stops: Vec::new(),
        })
    }

    /// Adds a color stop at `offset` (`0.0..=1.0`).
    pub fn add_color_stop(&mut self, offset: f64, color: Rgba) -> Result<&mut Self, CanvasError> {
        if !offset.is_finite() || !(0.0..=1.0).contains(&offset) {
            return Err(CanvasError::IndexSize);
        }
        if self.stops.len() >= MAX_GRADIENT_STOPS {
            return Err(CanvasError::TooLarge);
        }
        self.stops.push(GradientStop { offset, color });
        Ok(self)
    }

    /// Adds a color stop using a CSS color string parsed by `feather-css`.
    pub fn add_color_stop_css(&mut self, offset: f64, css: &str) -> Result<&mut Self, CanvasError> {
        if !offset.is_finite() || !(0.0..=1.0).contains(&offset) {
            return Err(CanvasError::IndexSize);
        }
        let color = parse_css_color(css).ok_or(CanvasError::InvalidColor)?;
        self.add_color_stop(offset, color)
    }

    /// Returns the registered stops in insertion order.
    #[inline]
    pub fn stops(&self) -> &[GradientStop] {
        &self.stops
    }
}

/// How a [`CanvasPattern`] repeats (`createPattern`'s `repetition`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Repetition {
    /// `repeat` (also the empty string): both directions.
    #[default]
    Repeat,
    /// `repeat-x`: horizontally only.
    RepeatX,
    /// `repeat-y`: vertically only.
    RepeatY,
    /// `no-repeat`: once.
    NoRepeat,
}

impl Repetition {
    /// Parses a repetition keyword (case-sensitive; `""` is `repeat`).
    /// `None` is the spec's `SyntaxError`.
    pub fn from_css_str(s: &str) -> Option<Self> {
        match s {
            "" | "repeat" => Some(Self::Repeat),
            "repeat-x" => Some(Self::RepeatX),
            "repeat-y" => Some(Self::RepeatY),
            "no-repeat" => Some(Self::NoRepeat),
            _ => None,
        }
    }

    fn repeats(self) -> (bool, bool) {
        match self {
            Self::Repeat => (true, true),
            Self::RepeatX => (true, false),
            Self::RepeatY => (false, true),
            Self::NoRepeat => (false, false),
        }
    }
}

/// A `CanvasPattern`: a snapshot of an image, how it repeats, and its own
/// transform (`setTransform`). Cloning shares the pixels.
#[derive(Clone, Debug)]
pub struct CanvasPattern {
    image: Arc<ImageData>,
    repetition: Repetition,
    transform: Transform2D,
}

impl PartialEq for CanvasPattern {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.image, &other.image)
            && self.repetition == other.repetition
            && self.transform == other.transform
    }
}

impl CanvasPattern {
    /// A pattern of `image` with the identity transform.
    pub fn new(image: ImageData, repetition: Repetition) -> Self {
        Self {
            image: Arc::new(image),
            repetition,
            transform: Transform2D::IDENTITY,
        }
    }

    /// The pattern's pixels.
    pub fn image(&self) -> &ImageData {
        &self.image
    }

    /// How it repeats.
    pub fn repetition(&self) -> Repetition {
        self.repetition
    }

    /// The pattern transform, applied before the current transform.
    pub fn transform(&self) -> Transform2D {
        self.transform
    }

    /// `setTransform(matrix)`: `[a, b, c, d, e, f]`. A matrix with a
    /// non-finite value is ignored.
    pub fn set_transform(&mut self, m: [f64; 6]) {
        let t = Transform2D::from_array(m);
        if t.is_finite() {
            self.transform = t;
        }
    }
}

/// Fill or stroke paint style.
#[derive(Clone, Debug, PartialEq)]
pub enum PaintStyle {
    /// Solid sRGB color.
    Color(Rgba),
    /// Linear gradient in user space.
    LinearGradient(LinearGradient),
    /// Two-circle radial gradient in user space.
    RadialGradient(RadialGradient),
    /// Conic gradient in user space.
    ConicGradient(ConicGradient),
    /// Image pattern in user space.
    Pattern(CanvasPattern),
}

impl Default for PaintStyle {
    #[inline]
    fn default() -> Self {
        Self::Color(Rgba::BLACK)
    }
}

impl From<Rgba> for PaintStyle {
    #[inline]
    fn from(color: Rgba) -> Self {
        Self::Color(color)
    }
}

impl From<LinearGradient> for PaintStyle {
    #[inline]
    fn from(grad: LinearGradient) -> Self {
        Self::LinearGradient(grad)
    }
}

impl From<RadialGradient> for PaintStyle {
    #[inline]
    fn from(grad: RadialGradient) -> Self {
        Self::RadialGradient(grad)
    }
}

impl From<ConicGradient> for PaintStyle {
    #[inline]
    fn from(grad: ConicGradient) -> Self {
        Self::ConicGradient(grad)
    }
}

impl From<CanvasPattern> for PaintStyle {
    #[inline]
    fn from(pattern: CanvasPattern) -> Self {
        Self::Pattern(pattern)
    }
}

/// Prepared color stop with premultiplied `[r, g, b, a]` channels for fast interpolation.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PremulStop {
    offset: f64,
    premul: [f32; 4],
}

/// How an image is mapped and filtered: device pixel centres go through
/// `inv` to image pixel coordinates.
pub(crate) struct ImageSampling<'a> {
    pub image: &'a ImageData,
    /// Device to image pixel coordinates.
    pub inv: Transform2D,
    pub smoothing: Smoothing,
    pub global_alpha: f32,
    /// Taps per axis when the mapping shrinks the image.
    taps_x: u8,
    taps_y: u8,
}

impl<'a> ImageSampling<'a> {
    fn new(
        image: &'a ImageData,
        inv: Transform2D,
        smoothing: Smoothing,
        global_alpha: f32,
    ) -> Self {
        let (taps_x, taps_y) = match smoothing {
            Smoothing::Nearest => (1, 1),
            Smoothing::Bilinear { taps } => {
                let fx = inv.a.hypot(inv.b);
                let fy = inv.c.hypot(inv.d);
                let n = |f: f64| -> u8 {
                    if f.is_finite() && f > 1.0 {
                        (f.ceil() as u8).clamp(1, taps.max(1))
                    } else {
                        1
                    }
                };
                (n(fx), n(fy))
            }
        };
        Self {
            image,
            inv,
            smoothing,
            global_alpha,
            taps_x,
            taps_y,
        }
    }

    /// Averages `taps_x * taps_y` samples of `sample` around the pixel centre.
    #[inline]
    fn supersample(
        &self,
        px: f64,
        py: f64,
        mut sample: impl FnMut(f64, f64) -> [f32; 4],
    ) -> [f32; 4] {
        if self.taps_x <= 1 && self.taps_y <= 1 {
            let (u, v) = self.inv.apply(px, py);
            return sample(u, v);
        }
        let nx = f64::from(self.taps_x);
        let ny = f64::from(self.taps_y);
        let mut acc = [0.0f32; 4];
        for j in 0..self.taps_y {
            for i in 0..self.taps_x {
                let ox = (f64::from(i) + 0.5) / nx - 0.5;
                let oy = (f64::from(j) + 0.5) / ny - 0.5;
                let (u, v) = self.inv.apply(px + ox, py + oy);
                let s = sample(u, v);
                for c in 0..4 {
                    acc[c] += s[c];
                }
            }
        }
        let inv_n = 1.0 / (nx * ny) as f32;
        [
            acc[0] * inv_n,
            acc[1] * inv_n,
            acc[2] * inv_n,
            acc[3] * inv_n,
        ]
    }
}

/// Prepared paint sampler ready for per-pixel evaluation in device coordinates.
pub(crate) enum PaintSampler<'a> {
    /// Transparent / nothing to paint (e.g. empty stops or degenerate gradient).
    Empty,
    /// Constant premultiplied color (already multiplied by `global_alpha`).
    Solid([f32; 4]),
    /// Linear gradient sampled through inverse CTM (stops already scaled by `global_alpha`).
    Linear {
        inv_ctm: Transform2D,
        x0: f64,
        y0: f64,
        dx: f64,
        dy: f64,
        len_sq: f64,
        stops: Vec<PremulStop>,
    },
    /// Radial gradient sampled through inverse CTM (stops already scaled by `global_alpha`).
    Radial {
        inv_ctm: Transform2D,
        x0: f64,
        y0: f64,
        r0: f64,
        cdx: f64,
        cdy: f64,
        dr: f64,
        a_coeff: f64,
        stops: Vec<PremulStop>,
    },
    /// Conic gradient sampled through inverse CTM (stops already scaled by `global_alpha`).
    Conic {
        inv_ctm: Transform2D,
        x: f64,
        y: f64,
        start: f64,
        stops: Vec<PremulStop>,
    },
    /// Pattern tiles; `sampling.inv` maps device pixels to pattern pixels.
    Pattern {
        sampling: ImageSampling<'a>,
        repeat_x: bool,
        repeat_y: bool,
    },
    /// `drawImage`'s source rectangle, clamped to `clamp` (image pixels).
    Image {
        sampling: ImageSampling<'a>,
        clamp: (f64, f64, f64, f64),
    },
}

impl<'a> PaintSampler<'a> {
    /// Resolves a [`PaintStyle`] with the active `ctm` and `global_alpha` (`0.0..=1.0`).
    pub fn resolve(
        style: &'a PaintStyle,
        ctm: Transform2D,
        global_alpha: f64,
        smoothing: Smoothing,
    ) -> Self {
        let ga = global_alpha.clamp(0.0, 1.0) as f32;
        if ga <= 0.0 {
            return Self::Empty;
        }
        match style {
            PaintStyle::Color(c) => {
                if c.a == 0 {
                    return Self::Empty;
                }
                let p = c.to_premul_f32();
                Self::Solid([p[0] * ga, p[1] * ga, p[2] * ga, p[3] * ga])
            }
            PaintStyle::LinearGradient(g) => {
                if g.stops.is_empty() {
                    return Self::Empty;
                }
                let dx = g.x1 - g.x0;
                let dy = g.y1 - g.y0;
                let len_sq = dx * dx + dy * dy;
                // Per HTML Canvas spec: x0 == x1 && y0 == y1 paints nothing.
                if !len_sq.is_finite() || len_sq <= 1e-24 {
                    return Self::Empty;
                }
                let Some(inv_ctm) = ctm.invert() else {
                    return Self::Empty;
                };
                let stops = prepare_stops(&g.stops, ga);
                Self::Linear {
                    inv_ctm,
                    x0: g.x0,
                    y0: g.y0,
                    dx,
                    dy,
                    len_sq,
                    stops,
                }
            }
            PaintStyle::RadialGradient(g) => {
                if g.stops.is_empty() {
                    return Self::Empty;
                }
                let cdx = g.x1 - g.x0;
                let cdy = g.y1 - g.y0;
                let dr = g.r1 - g.r0;
                // Per HTML Canvas spec: identical start & end circles paint nothing.
                if cdx.abs() <= 1e-12 && cdy.abs() <= 1e-12 && dr.abs() <= 1e-12 {
                    return Self::Empty;
                }
                let Some(inv_ctm) = ctm.invert() else {
                    return Self::Empty;
                };
                let a_coeff = cdx * cdx + cdy * cdy - dr * dr;
                if !a_coeff.is_finite() {
                    return Self::Empty;
                }
                let stops = prepare_stops(&g.stops, ga);
                Self::Radial {
                    inv_ctm,
                    x0: g.x0,
                    y0: g.y0,
                    r0: g.r0,
                    cdx,
                    cdy,
                    dr,
                    a_coeff,
                    stops,
                }
            }
            PaintStyle::ConicGradient(g) => {
                if g.stops.is_empty() {
                    return Self::Empty;
                }
                let Some(inv_ctm) = ctm.invert() else {
                    return Self::Empty;
                };
                Self::Conic {
                    inv_ctm,
                    x: g.x,
                    y: g.y,
                    start: g.start_angle,
                    stops: prepare_stops(&g.stops, ga),
                }
            }
            PaintStyle::Pattern(p) => {
                let Some(inv) = ctm.multiply(p.transform).invert() else {
                    return Self::Empty;
                };
                let (repeat_x, repeat_y) = p.repetition.repeats();
                Self::Pattern {
                    sampling: ImageSampling::new(&p.image, inv, smoothing, ga),
                    repeat_x,
                    repeat_y,
                }
            }
        }
    }

    /// The sampler of `drawImage`: device pixels go through `inv` to image
    /// pixels, clamped to the source rectangle `clamp` `(x0, y0, x1, y1)`.
    pub fn image(
        image: &'a ImageData,
        inv: Transform2D,
        clamp: (f64, f64, f64, f64),
        smoothing: Smoothing,
        global_alpha: f64,
    ) -> Self {
        let ga = global_alpha.clamp(0.0, 1.0) as f32;
        if ga <= 0.0 || image.width() == 0 || image.height() == 0 {
            return Self::Empty;
        }
        Self::Image {
            sampling: ImageSampling::new(image, inv, smoothing, ga),
            clamp,
        }
    }

    /// `true` if nothing would be painted.
    #[inline]
    pub fn is_empty(&self) -> bool {
        matches!(self, Self::Empty)
    }

    /// Evaluates premultiplied RGBA (`0.0..=1.0`, already scaled by `global_alpha`)
    /// at device pixel center `(px, py)`.
    #[inline]
    pub fn sample_premul(&self, px: f64, py: f64) -> [f32; 4] {
        match self {
            Self::Empty => [0.0; 4],
            Self::Solid(c) => *c,
            Self::Linear {
                inv_ctm,
                x0,
                y0,
                dx,
                dy,
                len_sq,
                stops,
            } => {
                let (ux, uy) = inv_ctm.apply(px, py);
                let t = ((ux - *x0) * *dx + (uy - *y0) * *dy) / *len_sq;
                if !t.is_finite() {
                    return [0.0; 4];
                }
                sample_premul_stops(stops, t.clamp(0.0, 1.0))
            }
            Self::Radial {
                inv_ctm,
                x0,
                y0,
                r0,
                cdx,
                cdy,
                dr,
                a_coeff,
                stops,
            } => {
                let (ux, uy) = inv_ctm.apply(px, py);
                let pdx = ux - *x0;
                let pdy = uy - *y0;
                let b = pdx * *cdx + pdy * *cdy + *r0 * *dr;
                let c = pdx * pdx + pdy * pdy - *r0 * *r0;

                let t_opt = if a_coeff.abs() <= 1e-12 {
                    if b.abs() <= 1e-12 {
                        None
                    } else {
                        let w = c / (2.0 * b);
                        (*r0 + w * *dr >= -1e-9).then_some(w)
                    }
                } else {
                    let disc = b * b - *a_coeff * c;
                    if disc < -1e-9 {
                        None
                    } else {
                        let sq = disc.max(0.0).sqrt();
                        let w1 = (b + sq) / *a_coeff;
                        let w2 = (b - sq) / *a_coeff;
                        let v1 = *r0 + w1 * *dr >= -1e-9;
                        let v2 = *r0 + w2 * *dr >= -1e-9;
                        match (v1, v2) {
                            (true, true) => Some(w1.max(w2)),
                            (true, false) => Some(w1),
                            (false, true) => Some(w2),
                            (false, false) => None,
                        }
                    }
                };

                match t_opt {
                    Some(w) if w.is_finite() => sample_premul_stops(stops, w.clamp(0.0, 1.0)),
                    _ => [0.0; 4],
                }
            }
            Self::Conic {
                inv_ctm,
                x,
                y,
                start,
                stops,
            } => {
                let (ux, uy) = inv_ctm.apply(px, py);
                let angle = (uy - *y).atan2(ux - *x) - *start;
                let t = (angle / std::f64::consts::TAU).rem_euclid(1.0);
                if !t.is_finite() {
                    return [0.0; 4];
                }
                sample_premul_stops(stops, t)
            }
            Self::Pattern {
                sampling,
                repeat_x,
                repeat_y,
            } => {
                let img = sampling.image;
                let (rx, ry) = (*repeat_x, *repeat_y);
                let p = sampling.supersample(px, py, |u, v| match sampling.smoothing {
                    Smoothing::Nearest => {
                        pattern_texel(img, u.floor() as i64, v.floor() as i64, rx, ry)
                    }
                    Smoothing::Bilinear { .. } => {
                        let fx = u - 0.5;
                        let fy = v - 0.5;
                        let x0 = fx.floor();
                        let y0 = fy.floor();
                        let wx = (fx - x0) as f32;
                        let wy = (fy - y0) as f32;
                        let (ix, iy) = (x0 as i64, y0 as i64);
                        let c00 = pattern_texel(img, ix, iy, rx, ry);
                        let c10 = pattern_texel(img, ix + 1, iy, rx, ry);
                        let c01 = pattern_texel(img, ix, iy + 1, rx, ry);
                        let c11 = pattern_texel(img, ix + 1, iy + 1, rx, ry);
                        bilerp(c00, c10, c01, c11, wx, wy)
                    }
                });
                scale4(p, sampling.global_alpha)
            }
            Self::Image { sampling, clamp } => {
                let img = sampling.image;
                let (x0, y0, x1, y1) = *clamp;
                let p = sampling.supersample(px, py, |u, v| match sampling.smoothing {
                    Smoothing::Nearest => sample_image_nearest_premul(img, u, v, x0, y0, x1, y1),
                    Smoothing::Bilinear { .. } => {
                        sample_image_bilinear_premul(img, u, v, x0, y0, x1, y1)
                    }
                });
                scale4(p, sampling.global_alpha)
            }
        }
    }
}

#[inline]
fn scale4(p: [f32; 4], k: f32) -> [f32; 4] {
    [p[0] * k, p[1] * k, p[2] * k, p[3] * k]
}

#[inline]
fn bilerp(
    c00: [f32; 4],
    c10: [f32; 4],
    c01: [f32; 4],
    c11: [f32; 4],
    wx: f32,
    wy: f32,
) -> [f32; 4] {
    let mut out = [0.0f32; 4];
    for c in 0..4 {
        let top = c00[c] + (c10[c] - c00[c]) * wx;
        let bot = c01[c] + (c11[c] - c01[c]) * wx;
        out[c] = top + (bot - top) * wy;
    }
    out
}

/// Premultiplied texel `(x, y)` of a pattern: wrapped on repeating axes,
/// transparent beyond the image on the others.
#[inline]
fn pattern_texel(img: &ImageData, x: i64, y: i64, repeat_x: bool, repeat_y: bool) -> [f32; 4] {
    let w = i64::from(img.width());
    let h = i64::from(img.height());
    if w == 0 || h == 0 {
        return [0.0; 4];
    }
    let x = if repeat_x {
        x.rem_euclid(w)
    } else if (0..w).contains(&x) {
        x
    } else {
        return [0.0; 4];
    };
    let y = if repeat_y {
        y.rem_euclid(h)
    } else if (0..h).contains(&y) {
        y
    } else {
        return [0.0; 4];
    };
    read_premul(img, x as usize, y as usize)
}

#[inline]
fn read_premul(img: &ImageData, x: usize, y: usize) -> [f32; 4] {
    let off = (y * img.width() as usize + x) * 4;
    let d = img.data();
    let a = f32::from(d[off + 3]) * (1.0 / 255.0);
    [
        f32::from(d[off]) * (1.0 / 255.0) * a,
        f32::from(d[off + 1]) * (1.0 / 255.0) * a,
        f32::from(d[off + 2]) * (1.0 / 255.0) * a,
        a,
    ]
}

/// Nearest-neighbour sample of straight-alpha `ImageData` at `(src_x, src_y)`
/// (pixel `(i, j)` covers `[i, i+1) x [j, j+1)`), clamped to the source rectangle.
fn sample_image_nearest_premul(
    image: &ImageData,
    src_x: f64,
    src_y: f64,
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
) -> [f32; 4] {
    let iw = image.width() as usize;
    let ih = image.height() as usize;
    let lo_x = min_x.floor().clamp(0.0, (iw - 1) as f64);
    let lo_y = min_y.floor().clamp(0.0, (ih - 1) as f64);
    let hi_x = (max_x.ceil() - 1.0).max(lo_x).min((iw - 1) as f64);
    let hi_y = (max_y.ceil() - 1.0).max(lo_y).min((ih - 1) as f64);
    let fx = if src_x.is_finite() {
        src_x.floor()
    } else {
        lo_x
    };
    let fy = if src_y.is_finite() {
        src_y.floor()
    } else {
        lo_y
    };
    let x = fx.clamp(lo_x, hi_x) as usize;
    let y = fy.clamp(lo_y, hi_y) as usize;
    read_premul(image, x, y)
}

/// Bilinearly samples straight-alpha `ImageData` at source coordinate `(src_x, src_y)`
/// (in source pixel space where pixel `(i, j)` has center `(i + 0.5, j + 0.5)`),
/// returning premultiplied `[r, g, b, a]` in `0.0..=1.0`.
pub(crate) fn sample_image_bilinear_premul(
    image: &ImageData,
    src_x: f64,
    src_y: f64,
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
) -> [f32; 4] {
    let iw = image.width() as usize;
    let ih = image.height() as usize;

    let clamp_x0 = min_x.floor().clamp(0.0, (iw - 1) as f64);
    let clamp_y0 = min_y.floor().clamp(0.0, (ih - 1) as f64);
    let clamp_x1 = (max_x - 1.0).max(clamp_x0).min((iw - 1) as f64);
    let clamp_y1 = (max_y - 1.0).max(clamp_y0).min((ih - 1) as f64);

    let fx = (src_x - 0.5).clamp(clamp_x0, clamp_x1);
    let fy = (src_y - 0.5).clamp(clamp_y0, clamp_y1);

    let x0 = (fx.floor() as usize).min(iw - 1);
    let y0 = (fy.floor() as usize).min(ih - 1);
    let x1 = (x0 + 1).min(clamp_x1.ceil() as usize).min(iw - 1);
    let y1 = (y0 + 1).min(clamp_y1.ceil() as usize).min(ih - 1);

    let wx = (fx - (x0 as f64)).clamp(0.0, 1.0) as f32;
    let wy = (fy - (y0 as f64)).clamp(0.0, 1.0) as f32;

    bilerp(
        read_premul(image, x0, y0),
        read_premul(image, x1, y0),
        read_premul(image, x0, y1),
        read_premul(image, x1, y1),
        wx,
        wy,
    )
}

fn prepare_stops(raw: &[GradientStop], global_alpha: f32) -> Vec<PremulStop> {
    let mut stops: Vec<PremulStop> = raw
        .iter()
        .map(|s| {
            let p = s.color.to_premul_f32();
            PremulStop {
                offset: s.offset.clamp(0.0, 1.0),
                premul: [
                    p[0] * global_alpha,
                    p[1] * global_alpha,
                    p[2] * global_alpha,
                    p[3] * global_alpha,
                ],
            }
        })
        .collect();
    // Stable sort preserves insertion order for duplicate offsets per HTML Canvas spec.
    stops.sort_by(|a, b| a.offset.total_cmp(&b.offset));
    stops
}

#[inline]
fn sample_premul_stops(stops: &[PremulStop], t: f64) -> [f32; 4] {
    let Some(first) = stops.first() else {
        return [0.0; 4];
    };
    if stops.len() == 1 || t <= first.offset {
        return first.premul;
    }
    let Some(last) = stops.last() else {
        return [0.0; 4];
    };
    if t >= last.offset {
        return last.premul;
    }
    for pair in stops.windows(2) {
        let s0 = pair[0];
        let s1 = pair[1];
        if t < s1.offset {
            let span = s1.offset - s0.offset;
            if span <= 1e-12 {
                return s1.premul;
            }
            let frac = ((t - s0.offset) / span).clamp(0.0, 1.0) as f32;
            let inv = 1.0 - frac;
            return [
                s0.premul[0] * inv + s1.premul[0] * frac,
                s0.premul[1] * inv + s1.premul[1] * frac,
                s0.premul[2] * inv + s1.premul[2] * frac,
                s0.premul[3] * inv + s1.premul[3] * frac,
            ];
        }
    }
    last.premul
}

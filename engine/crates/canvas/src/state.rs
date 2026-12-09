//! 2D drawing state stack, affine transforms, line/composite enums, and clip masks.

use std::sync::Arc;

use crate::paint::{PaintStyle, Rgba};

/// Maximum nesting depth of [`crate::Canvas2D::save`] frames.
pub const MAX_STATE_STACK: usize = 1024;

/// Maximum number of entries accepted in a line dash pattern (before optional doubling).
pub const MAX_LINE_DASH_LEN: usize = 1024;

/// Maximum shadow blur radius (in device pixels) to bound Gaussian blur cost.
pub const MAX_SHADOW_BLUR: f64 = 128.0;

/// 2D affine transformation matrix matching the HTML Canvas 2D / `DOMMatrix` layout:
///
/// ```text
/// | a  c  e |   | x |   | a*x + c*y + e |
/// | b  d  f | * | y | = | b*x + d*y + f |
/// | 0  0  1 |   | 1 |   |       1       |
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform2D {
    /// Horizontal scaling (`m11`).
    pub a: f64,
    /// Vertical skewing (`m12`).
    pub b: f64,
    /// Horizontal skewing (`m21`).
    pub c: f64,
    /// Vertical scaling (`m22`).
    pub d: f64,
    /// Horizontal translation (`m41`).
    pub e: f64,
    /// Vertical translation (`m42`).
    pub f: f64,
}

impl Default for Transform2D {
    #[inline]
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Transform2D {
    /// Identity transformation `[1, 0, 0, 1, 0, 0]`.
    pub const IDENTITY: Self = Self {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        e: 0.0,
        f: 0.0,
    };

    /// Constructs a transform from `[a, b, c, d, e, f]`.
    #[inline]
    pub const fn new(a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) -> Self {
        Self { a, b, c, d, e, f }
    }

    /// Constructs a transform from a 6-element array `[a, b, c, d, e, f]`.
    #[inline]
    pub const fn from_array(m: [f64; 6]) -> Self {
        Self {
            a: m[0],
            b: m[1],
            c: m[2],
            d: m[3],
            e: m[4],
            f: m[5],
        }
    }

    /// Returns `[a, b, c, d, e, f]`.
    #[inline]
    pub const fn to_array(self) -> [f64; 6] {
        [self.a, self.b, self.c, self.d, self.e, self.f]
    }

    /// Returns `true` if all six components are finite.
    #[inline]
    pub fn is_finite(self) -> bool {
        self.a.is_finite()
            && self.b.is_finite()
            && self.c.is_finite()
            && self.d.is_finite()
            && self.e.is_finite()
            && self.f.is_finite()
    }

    /// Returns `true` if this transform is the exact identity matrix.
    #[inline]
    pub fn is_identity(self) -> bool {
        (self.a - 1.0).abs() <= 1e-12
            && self.b.abs() <= 1e-12
            && self.c.abs() <= 1e-12
            && (self.d - 1.0).abs() <= 1e-12
            && self.e.abs() <= 1e-12
            && self.f.abs() <= 1e-12
    }

    /// Returns `true` if the matrix has no rotation or skew (`b == 0` and `c == 0`).
    #[inline]
    pub fn is_axis_aligned(self) -> bool {
        self.b.abs() <= 1e-12 && self.c.abs() <= 1e-12
    }

    /// Translation matrix.
    #[inline]
    pub const fn translation(tx: f64, ty: f64) -> Self {
        Self::new(1.0, 0.0, 0.0, 1.0, tx, ty)
    }

    /// Scaling matrix.
    #[inline]
    pub const fn scaling(sx: f64, sy: f64) -> Self {
        Self::new(sx, 0.0, 0.0, sy, 0.0, 0.0)
    }

    /// Clockwise rotation matrix in radians (in `+y` down canvas coordinates).
    #[inline]
    pub fn rotation(radians: f64) -> Self {
        let (sin, cos) = radians.sin_cos();
        Self::new(cos, sin, -sin, cos, 0.0, 0.0)
    }

    /// Post-multiplies `self` by `rhs` (`self * rhs`).
    #[inline]
    pub fn multiply(self, rhs: Self) -> Self {
        Self {
            a: self.a * rhs.a + self.c * rhs.b,
            b: self.b * rhs.a + self.d * rhs.b,
            c: self.a * rhs.c + self.c * rhs.d,
            d: self.b * rhs.c + self.d * rhs.d,
            e: self.a * rhs.e + self.c * rhs.f + self.e,
            f: self.b * rhs.e + self.d * rhs.f + self.f,
        }
    }

    /// Transforms point `(x, y)`.
    #[inline]
    pub fn apply(self, x: f64, y: f64) -> (f64, f64) {
        (
            self.a * x + self.c * y + self.e,
            self.b * x + self.d * y + self.f,
        )
    }

    /// Computes the inverse matrix, or `None` if the matrix is singular or non-finite.
    #[inline]
    pub fn invert(self) -> Option<Self> {
        if !self.is_finite() {
            return None;
        }
        let det = self.a * self.d - self.b * self.c;
        if !det.is_finite() || det.abs() < 1e-18 {
            return None;
        }
        let inv_det = 1.0 / det;
        let inv = Self {
            a: self.d * inv_det,
            b: -self.b * inv_det,
            c: -self.c * inv_det,
            d: self.a * inv_det,
            e: (self.c * self.f - self.d * self.e) * inv_det,
            f: (self.b * self.e - self.a * self.f) * inv_det,
        };
        inv.is_finite().then_some(inv)
    }

    /// Approximate maximum linear scale factor along either basis vector.
    #[inline]
    pub fn max_scale(self) -> f64 {
        let sx = self.a.hypot(self.b);
        let sy = self.c.hypot(self.d);
        sx.max(sy)
    }
}

/// Path fill winding rule (`nonzero` or `evenodd`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FillRule {
    /// Non-zero winding rule (HTML Canvas default).
    #[default]
    NonZero,
    /// Even-odd parity rule.
    EvenOdd,
}

/// Stroke endpoint cap style.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LineCap {
    /// Flat cap flush with the endpoint (HTML Canvas default).
    #[default]
    Butt,
    /// Semicircular cap extending by half the line width.
    Round,
    /// Square cap extending by half the line width.
    Square,
}

/// Stroke corner join style.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LineJoin {
    /// Sharp miter join up to `miter_limit` (HTML Canvas default).
    #[default]
    Miter,
    /// Circular arc join.
    Round,
    /// Flat bevel join.
    Bevel,
}

/// Porter-Duff compositing operator (`globalCompositeOperation`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum CompositeOperation {
    /// Draw new shape over existing canvas content (`source-over`, default).
    #[default]
    SourceOver,
    /// Draw new shape only where existing content is opaque (`source-in`).
    SourceIn,
    /// Draw new shape only where existing content is transparent (`source-out`).
    SourceOut,
    /// Draw new shape only where it overlaps existing content, preserving backdrop (`source-atop`).
    SourceAtop,
    /// Draw new shape behind existing content (`destination-over`).
    DestinationOver,
    /// Keep existing content only where new shape overlaps (`destination-in`).
    DestinationIn,
    /// Keep existing content only where new shape does not overlap (`destination-out`).
    DestinationOut,
    /// Keep existing content only where overlapping new shape, drawn over new shape (`destination-atop`).
    DestinationAtop,
    /// Add source and destination premultiplied color components (`lighter`).
    Lighter,
    /// Replace destination with source (`copy`).
    Copy,
    /// Exclusive-OR of source and destination (`xor`).
    Xor,
    /// Compositing and Blending 1 `multiply`, composited source-over.
    Multiply,
    /// `screen`.
    Screen,
    /// `overlay`.
    Overlay,
    /// `darken`.
    Darken,
    /// `lighten`.
    Lighten,
    /// `color-dodge`.
    ColorDodge,
    /// `color-burn`.
    ColorBurn,
    /// `hard-light`.
    HardLight,
    /// `soft-light`.
    SoftLight,
    /// `difference`.
    Difference,
    /// `exclusion`.
    Exclusion,
    /// Non-separable `hue`.
    Hue,
    /// Non-separable `saturation`.
    Saturation,
    /// Non-separable `color`.
    Color,
    /// Non-separable `luminosity`.
    Luminosity,
}

impl CompositeOperation {
    /// Parses a Canvas 2D `globalCompositeOperation` keyword: one of the 11
    /// Porter-Duff `<composite-mode>`s or the 16 `<blend-mode>`s (`normal`
    /// is `source-over`). Keywords are case-sensitive, as in the spec.
    pub fn from_css_str(s: &str) -> Option<Self> {
        match s {
            "normal" => Some(Self::SourceOver),
            "multiply" => Some(Self::Multiply),
            "screen" => Some(Self::Screen),
            "overlay" => Some(Self::Overlay),
            "darken" => Some(Self::Darken),
            "lighten" => Some(Self::Lighten),
            "color-dodge" => Some(Self::ColorDodge),
            "color-burn" => Some(Self::ColorBurn),
            "hard-light" => Some(Self::HardLight),
            "soft-light" => Some(Self::SoftLight),
            "difference" => Some(Self::Difference),
            "exclusion" => Some(Self::Exclusion),
            "hue" => Some(Self::Hue),
            "saturation" => Some(Self::Saturation),
            "color" => Some(Self::Color),
            "luminosity" => Some(Self::Luminosity),
            "source-over" => Some(Self::SourceOver),
            "source-in" => Some(Self::SourceIn),
            "source-out" => Some(Self::SourceOut),
            "source-atop" => Some(Self::SourceAtop),
            "destination-over" => Some(Self::DestinationOver),
            "destination-in" => Some(Self::DestinationIn),
            "destination-out" => Some(Self::DestinationOut),
            "destination-atop" => Some(Self::DestinationAtop),
            "lighter" => Some(Self::Lighter),
            "copy" => Some(Self::Copy),
            "xor" => Some(Self::Xor),
            _ => None,
        }
    }

    /// Returns the canonical Canvas 2D string name for this operator.
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SourceOver => "source-over",
            Self::SourceIn => "source-in",
            Self::SourceOut => "source-out",
            Self::SourceAtop => "source-atop",
            Self::DestinationOver => "destination-over",
            Self::DestinationIn => "destination-in",
            Self::DestinationOut => "destination-out",
            Self::DestinationAtop => "destination-atop",
            Self::Lighter => "lighter",
            Self::Copy => "copy",
            Self::Xor => "xor",
            Self::Multiply => "multiply",
            Self::Screen => "screen",
            Self::Overlay => "overlay",
            Self::Darken => "darken",
            Self::Lighten => "lighten",
            Self::ColorDodge => "color-dodge",
            Self::ColorBurn => "color-burn",
            Self::HardLight => "hard-light",
            Self::SoftLight => "soft-light",
            Self::Difference => "difference",
            Self::Exclusion => "exclusion",
            Self::Hue => "hue",
            Self::Saturation => "saturation",
            Self::Color => "color",
            Self::Luminosity => "luminosity",
        }
    }

    /// Returns `true` for the 15 blend modes (composited `source-over`).
    #[inline]
    pub const fn is_blend(self) -> bool {
        matches!(
            self,
            Self::Multiply
                | Self::Screen
                | Self::Overlay
                | Self::Darken
                | Self::Lighten
                | Self::ColorDodge
                | Self::ColorBurn
                | Self::HardLight
                | Self::SoftLight
                | Self::Difference
                | Self::Exclusion
                | Self::Hue
                | Self::Saturation
                | Self::Color
                | Self::Luminosity
        )
    }

    /// Returns `true` if pixels with zero source alpha clear the destination inside the clip.
    #[inline]
    pub(crate) const fn clears_outside_source(self) -> bool {
        matches!(
            self,
            Self::Copy
                | Self::SourceIn
                | Self::SourceOut
                | Self::DestinationIn
                | Self::DestinationAtop
        )
    }
}

/// Tightly bounded anti-aliased clipping mask in device coordinates.
///
/// Stored behind `Arc` in [`DrawingState`] so `save()`/`restore()` is O(1)
/// with zero pixel copying until a new `clip()` intersection is computed.
#[derive(Clone, Debug)]
pub(crate) struct ClipMask {
    /// Left edge of mask bounding box in canvas pixels.
    pub x: u32,
    /// Top edge of mask bounding box in canvas pixels.
    pub y: u32,
    /// Width of mask bounding box (`0` means empty clip region).
    pub width: u32,
    /// Height of mask bounding box (`0` means empty clip region).
    pub height: u32,
    /// 8-bit coverage mask (`width * height` bytes).
    pub alpha: Vec<u8>,
}

impl ClipMask {
    /// Creates an empty clip mask (everything clipped out).
    #[inline]
    pub const fn empty() -> Self {
        Self {
            x: 0,
            y: 0,
            width: 0,
            height: 0,
            alpha: Vec::new(),
        }
    }

    /// Returns `true` if no pixels are visible through this clip mask.
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    /// Returns the 8-bit clip coverage (`0..=255`) at canvas pixel `(px, py)`.
    #[inline]
    pub fn alpha_at(&self, px: u32, py: u32) -> u8 {
        if px < self.x || py < self.y {
            return 0;
        }
        let lx = px - self.x;
        let ly = py - self.y;
        if lx >= self.width || ly >= self.height {
            return 0;
        }
        let idx = (ly as usize) * (self.width as usize) + (lx as usize);
        self.alpha.get(idx).copied().unwrap_or(0)
    }

    /// Intersects `self` with `other` by multiplying anti-aliased coverage values.
    ///
    /// Returns `None` if allocation fails (OOM).
    pub fn intersect(&self, other: &Self) -> Option<Self> {
        if self.is_empty() || other.is_empty() {
            return Some(Self::empty());
        }
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = (self.x.saturating_add(self.width)).min(other.x.saturating_add(other.width));
        let y1 = (self.y.saturating_add(self.height)).min(other.y.saturating_add(other.height));
        if x0 >= x1 || y0 >= y1 {
            return Some(Self::empty());
        }
        let w = x1 - x0;
        let h = y1 - y0;
        let len = (w as usize).checked_mul(h as usize)?;
        let mut alpha = Vec::new();
        alpha.try_reserve_exact(len).ok()?;
        alpha.resize(len, 0);

        let mut any_nonzero = false;
        for row in 0..h {
            let py = y0 + row;
            let dst_off = (row as usize) * (w as usize);
            let a_row_off =
                ((py - self.y) as usize) * (self.width as usize) + ((x0 - self.x) as usize);
            let b_row_off =
                ((py - other.y) as usize) * (other.width as usize) + ((x0 - other.x) as usize);
            for col in 0..(w as usize) {
                let va = self.alpha[a_row_off + col];
                let vb = other.alpha[b_row_off + col];
                let prod = ((u16::from(va) * u16::from(vb) + 127) / 255) as u8;
                alpha[dst_off + col] = prod;
                if prod != 0 {
                    any_nonzero = true;
                }
            }
        }
        if !any_nonzero {
            return Some(Self::empty());
        }
        Some(Self {
            x: x0,
            y: y0,
            width: w,
            height: h,
            alpha,
        })
    }
}

/// Generates a keyword enum with `from_css_str` / `as_str` for a canvas IDL
/// enumeration (exact, case-sensitive keywords).
macro_rules! keyword_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $variant:ident = $kw:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
        pub enum $name {
            $($(#[$vmeta])* $variant,)+
        }

        impl $name {
            #[doc = concat!("Parses a `", stringify!($name), "` keyword; `None` for anything else.")]
            pub fn from_css_str(s: &str) -> Option<Self> {
                match s {
                    $($kw => Some(Self::$variant),)+
                    _ => None,
                }
            }

            /// The keyword, as the IDL attribute returns it.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $kw,)+
                }
            }
        }
    };
}

keyword_enum! {
    /// `textAlign` (`CanvasTextAlign`).
    TextAlign {
        /// `start` (the default): left for `ltr`, right for `rtl`.
        #[default]
        Start = "start",
        /// `end`.
        End = "end",
        /// `left`.
        Left = "left",
        /// `right`.
        Right = "right",
        /// `center`.
        Center = "center",
    }
}

keyword_enum! {
    /// `textBaseline` (`CanvasTextBaseline`).
    TextBaseline {
        /// `top`: the top of the em box.
        Top = "top",
        /// `hanging`.
        Hanging = "hanging",
        /// `middle`: halfway between the top and bottom of the em box.
        Middle = "middle",
        /// `alphabetic` (the default).
        #[default]
        Alphabetic = "alphabetic",
        /// `ideographic`: the ideographic-under baseline.
        Ideographic = "ideographic",
        /// `bottom`: the bottom of the em box.
        Bottom = "bottom",
    }
}

keyword_enum! {
    /// `direction` (`CanvasDirection`).
    Direction {
        /// `ltr`.
        Ltr = "ltr",
        /// `rtl`.
        Rtl = "rtl",
        /// `inherit` (the default): the canvas element's direction.
        #[default]
        Inherit = "inherit",
    }
}

keyword_enum! {
    /// `fontKerning` (`CanvasFontKerning`).
    FontKerning {
        /// `auto` (the default): kerning as the font has it.
        #[default]
        Auto = "auto",
        /// `normal`: kerning on.
        Normal = "normal",
        /// `none`: kerning off.
        None = "none",
    }
}

keyword_enum! {
    /// `fontStretch` (`CanvasFontStretch`).
    FontStretch {
        /// `ultra-condensed`.
        UltraCondensed = "ultra-condensed",
        /// `extra-condensed`.
        ExtraCondensed = "extra-condensed",
        /// `condensed`.
        Condensed = "condensed",
        /// `semi-condensed`.
        SemiCondensed = "semi-condensed",
        /// `normal` (the default).
        #[default]
        Normal = "normal",
        /// `semi-expanded`.
        SemiExpanded = "semi-expanded",
        /// `expanded`.
        Expanded = "expanded",
        /// `extra-expanded`.
        ExtraExpanded = "extra-expanded",
        /// `ultra-expanded`.
        UltraExpanded = "ultra-expanded",
    }
}

keyword_enum! {
    /// `fontVariantCaps` (`CanvasFontVariantCaps`).
    FontVariantCaps {
        /// `normal` (the default).
        #[default]
        Normal = "normal",
        /// `small-caps` (OpenType `smcp`).
        SmallCaps = "small-caps",
        /// `all-small-caps` (`smcp` and `c2sc`).
        AllSmallCaps = "all-small-caps",
        /// `petite-caps` (`pcap`).
        PetiteCaps = "petite-caps",
        /// `all-petite-caps` (`pcap` and `c2pc`).
        AllPetiteCaps = "all-petite-caps",
        /// `unicase` (`unic`).
        Unicase = "unicase",
        /// `titling-caps` (`titl`).
        TitlingCaps = "titling-caps",
    }
}

keyword_enum! {
    /// `textRendering` (`CanvasTextRendering`).
    TextRendering {
        /// `auto` (the default).
        #[default]
        Auto = "auto",
        /// `optimizeSpeed`: no kerning and no optional ligatures.
        OptimizeSpeed = "optimizeSpeed",
        /// `optimizeLegibility`: kerning and ligatures on.
        OptimizeLegibility = "optimizeLegibility",
        /// `geometricPrecision`: as `optimizeLegibility` here (outlines are never hinted).
        GeometricPrecision = "geometricPrecision",
    }
}

keyword_enum! {
    /// `imageSmoothingQuality` (`ImageSmoothingQuality`).
    ImageSmoothingQuality {
        /// `low` (the default): bilinear.
        #[default]
        Low = "low",
        /// `medium`: bilinear, averaged over up to 2x2 taps when shrinking.
        Medium = "medium",
        /// `high`: bilinear, averaged over up to 4x4 taps when shrinking.
        High = "high",
    }
}

/// How images and patterns are sampled: `imageSmoothingEnabled` and
/// `imageSmoothingQuality` together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Smoothing {
    /// Nearest neighbour (`imageSmoothingEnabled = false`).
    Nearest,
    /// Bilinear, averaging up to `taps x taps` samples per pixel when shrinking.
    Bilinear { taps: u8 },
}

/// A CSS `<length>` as `letterSpacing` and `wordSpacing` hold it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CssLength {
    pub value: f64,
    pub unit: crate::font::LengthUnit,
}

impl CssLength {
    pub const ZERO: Self = Self {
        value: 0.0,
        unit: crate::font::LengthUnit::Px,
    };
}

/// Complete Canvas 2D drawing state saved and restored by `save()` / `restore()`.
#[derive(Clone, Debug)]
pub(crate) struct DrawingState {
    pub transform: Transform2D,
    pub fill_style: PaintStyle,
    pub stroke_style: PaintStyle,
    pub global_alpha: f64,
    pub global_composite_operation: CompositeOperation,
    pub line_width: f64,
    pub line_cap: LineCap,
    pub line_join: LineJoin,
    pub miter_limit: f64,
    pub line_dash: Vec<f64>,
    pub line_dash_offset: f64,
    pub shadow_color: Rgba,
    pub shadow_blur: f64,
    pub shadow_offset_x: f64,
    pub shadow_offset_y: f64,
    pub clip_mask: Option<Arc<ClipMask>>,
    pub font: Arc<crate::font::CanvasFont>,
    pub text_align: TextAlign,
    pub text_baseline: TextBaseline,
    pub direction: Direction,
    pub letter_spacing: CssLength,
    pub word_spacing: CssLength,
    pub font_kerning: FontKerning,
    pub font_stretch: FontStretch,
    pub font_variant_caps: FontVariantCaps,
    pub text_rendering: TextRendering,
    pub filter: Arc<crate::filter::FilterChain>,
    pub image_smoothing_enabled: bool,
    pub image_smoothing_quality: ImageSmoothingQuality,
}

impl Default for DrawingState {
    fn default() -> Self {
        Self {
            transform: Transform2D::IDENTITY,
            fill_style: PaintStyle::Color(Rgba::BLACK),
            stroke_style: PaintStyle::Color(Rgba::BLACK),
            global_alpha: 1.0,
            global_composite_operation: CompositeOperation::SourceOver,
            line_width: 1.0,
            line_cap: LineCap::Butt,
            line_join: LineJoin::Miter,
            miter_limit: 10.0,
            line_dash: Vec::new(),
            line_dash_offset: 0.0,
            shadow_color: Rgba::TRANSPARENT,
            shadow_blur: 0.0,
            shadow_offset_x: 0.0,
            shadow_offset_y: 0.0,
            clip_mask: None,
            font: Arc::new(crate::font::CanvasFont::default()),
            text_align: TextAlign::Start,
            text_baseline: TextBaseline::Alphabetic,
            direction: Direction::Inherit,
            letter_spacing: CssLength::ZERO,
            word_spacing: CssLength::ZERO,
            font_kerning: FontKerning::Auto,
            font_stretch: FontStretch::Normal,
            font_variant_caps: FontVariantCaps::Normal,
            text_rendering: TextRendering::Auto,
            filter: Arc::new(crate::filter::FilterChain::none()),
            image_smoothing_enabled: true,
            image_smoothing_quality: ImageSmoothingQuality::Low,
        }
    }
}

impl DrawingState {
    /// Returns `true` if drop shadows should be rendered per HTML5 Canvas 2D spec.
    #[inline]
    pub fn should_draw_shadow(&self) -> bool {
        self.shadow_color.a > 0
            && (self.shadow_offset_x != 0.0
                || self.shadow_offset_y != 0.0
                || self.shadow_blur > 0.0)
    }

    /// How images and patterns are sampled under this state.
    #[inline]
    pub fn smoothing(&self) -> Smoothing {
        if !self.image_smoothing_enabled {
            return Smoothing::Nearest;
        }
        let taps = match self.image_smoothing_quality {
            ImageSmoothingQuality::Low => 1,
            ImageSmoothingQuality::Medium => 2,
            ImageSmoothingQuality::High => 4,
        };
        Smoothing::Bilinear { taps }
    }
}

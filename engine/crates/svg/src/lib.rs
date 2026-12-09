//! # `feather-svg`
//!
//! Pure-Rust, `#![forbid(unsafe_code)]` SVG parser, intrinsic sizing engine, and
//! anti-aliased scaled RGBA renderer for the Feather browser engine.
//!
//! Built on `feather-xml`, `feather-dom`, `feather-css` and `feather-style`
//! (style sheets and selectors), `feather-canvas` (the engine's one
//! scanline rasteriser and stroker) and `feather-gfx` (glyph outlines for
//! text, decoding embedded raster images). No third-party dependencies.
//!
//! ## Example
//! ```
//! let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32">
//!   <rect x="4" y="4" width="24" height="24" fill="red"/>
//! </svg>"#;
//!
//! assert_eq!(feather_svg::probe(svg).unwrap(), (32, 32));
//! let doc = feather_svg::SvgDocument::parse(svg).unwrap();
//! let rgba = doc.render_rgba(32, 32).unwrap();
//! assert_eq!(rgba.len(), 32 * 32 * 4);
//! // Center pixel (16, 16) is opaque red.
//! let off = (16 * 32 + 16) * 4;
//! assert_eq!(&rgba[off..off + 4], &[255, 0, 0, 255]);
//! ```

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod css;
mod filter;
pub mod paint;
pub mod path;
pub mod raster;
mod text;
pub mod transform;

use std::collections::HashMap;
use std::f64::consts::FRAC_1_SQRT_2;
use std::fmt;
use std::rc::Rc;
use std::sync::Arc;

use feather_dom::{AttrNamespace, Document, NodeId, NodeKind};
use feather_xml::{ParseOptions, parse_document_with};

pub use feather_gfx::FontLibrary;
pub use paint::{FillRule, Length, LineCap, LineJoin, Rgba, SpreadMethod, Units};
pub use path::{BBox, Path, PathSegment, Point, Subpath};
pub use raster::MAX_RENDER_PIXELS;
pub use transform::Transform;

use paint::{
    ColorValue, ComputedStyle, Gradient, GradientStop, LinearGradient, LocalStyle, RadialGradient,
};

/// Maximum SVG nodes stored in a single document arena.
const MAX_SVG_NODES: usize = 500_000;

/// Maximum XML entity expansion bytes permitted during SVG parsing.
const MAX_XML_ENTITY_EXPANSION: usize = 2 * 1024 * 1024;

/// Maximum XML entity nesting depth permitted during SVG parsing.
const MAX_XML_ENTITY_DEPTH: usize = 16;

/// Most characters of text content kept from one document.
const MAX_TEXT_CHARS: usize = 262_144;

/// Most values kept in one `x`, `y`, `dx`, `dy` or `rotate` list.
const MAX_POSITION_VALUES: usize = 4096;

/// SVG namespace URI.
const SVG_NS: &str = "http://www.w3.org/2000/svg";

/// Errors returned while parsing, probing, or rasterizing an SVG document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SvgError {
    /// Input byte slice or string is empty.
    Empty,
    /// Input bytes could not be decoded as valid UTF-8 (or UTF-16 with BOM).
    InvalidUtf8,
    /// XML parsing failed due to a well-formedness error.
    Xml(String),
    /// Root element is not an `<svg>` element.
    NotSvg,
    /// Requested render dimensions are zero or invalid.
    InvalidDimensions,
    /// Requested render dimensions exceed [`MAX_RENDER_PIXELS`].
    TooLarge,
    /// Backing pixel or mask buffer allocation failed.
    OutOfMemory,
}

impl fmt::Display for SvgError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("empty SVG input"),
            Self::InvalidUtf8 => f.write_str("invalid UTF-8/UTF-16 encoding in SVG"),
            Self::Xml(msg) => write!(f, "XML parse error: {msg}"),
            Self::NotSvg => f.write_str("root element is not <svg>"),
            Self::InvalidDimensions => f.write_str("invalid zero render dimensions"),
            Self::TooLarge => write!(
                f,
                "requested render size exceeds maximum pixel limit ({MAX_RENDER_PIXELS})"
            ),
            Self::OutOfMemory => f.write_str("out of memory allocating SVG render buffer"),
        }
    }
}

impl std::error::Error for SvgError {}

/// A picture an `<image href>` names, as the host resolved it.
#[derive(Clone, Debug)]
pub enum ExternalImage {
    /// Decoded pixels: straight-alpha RGBA8, `width * height * 4` bytes.
    Rgba {
        /// Width in pixels.
        width: u32,
        /// Height in pixels.
        height: u32,
        /// The pixels, rows top to bottom.
        rgba: Vec<u8>,
    },
    /// Another SVG document, drawn as a vector at the size it is shown.
    Svg(Arc<SvgDocument>),
}

/// What the host supplies for `<image>` addresses other than `data:` URLs,
/// which are decoded here. `href` is the attribute as written; resolving
/// it against the document's address and fetching it is the host's job
/// (see [`SvgDocument::image_hrefs`] for the addresses to fetch).
pub trait ImageSource {
    /// The picture `href` names, or `None` if it is unavailable.
    fn image(&self, href: &str) -> Option<ExternalImage>;
}

/// The host's resources for [`SvgDocument::render_rgba_with`].
#[derive(Clone, Copy, Default)]
pub struct RenderOptions<'a> {
    /// Fonts the document may use besides the installed ones (a page's
    /// `@font-face` fonts), looked up first.
    pub fonts: Option<&'a FontLibrary>,
    /// Pictures for `<image>` elements that are not `data:` URLs.
    pub images: Option<&'a dyn ImageSource>,
    /// The size, in CSS pixels, of the box the host draws the document in
    /// (an inline `<svg>`'s layout box), which the target fills. With it,
    /// a root without a `viewBox` has CSS pixels as user units and the box
    /// as its viewport (without it, the intrinsic size is stretched to the
    /// target); the root's `transform` applies to the box, in CSS pixels
    /// about its centre and outside the `viewBox`; and
    /// `vector-effect: non-scaling-stroke` strokes in the box's CSS pixels
    /// after that transform. Not used for SVG images inside.
    pub viewport: Option<(f64, f64)>,
}

impl fmt::Debug for RenderOptions<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RenderOptions")
            .field("fonts", &self.fonts.is_some())
            .field("images", &self.images.is_some())
            .field("viewport", &self.viewport)
            .finish()
    }
}

/// SVG `viewBox="minX minY width height"` rectangle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewBox {
    /// Minimum X coordinate (`min-x`).
    pub x: f64,
    /// Minimum Y coordinate (`min-y`).
    pub y: f64,
    /// Width of the viewBox.
    pub width: f64,
    /// Height of the viewBox.
    pub height: f64,
}

impl ViewBox {
    /// Parses an SVG `viewBox` attribute string.
    pub fn parse(input: &str) -> Option<Self> {
        let nums = parse_number_list(input, 5);
        if nums.len() != 4 {
            return None;
        }
        let [x, y, width, height] = [nums[0], nums[1], nums[2], nums[3]];
        if !x.is_finite() || !y.is_finite() || !width.is_finite() || !height.is_finite() {
            return None;
        }
        if width < 0.0 || height < 0.0 {
            return None;
        }
        Some(Self {
            x,
            y,
            width,
            height,
        })
    }
}

/// Alignment mode in SVG `preserveAspectRatio`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Align {
    /// Stretch non-uniformly (`none`).
    None,
    /// Align min-X, min-Y (`xMinYMin`).
    XMinYMin,
    /// Align mid-X, min-Y (`xMidYMin`).
    XMidYMin,
    /// Align max-X, min-Y (`xMaxYMin`).
    XMaxYMin,
    /// Align min-X, mid-Y (`xMinYMid`).
    XMinYMid,
    /// Center both axes (`xMidYMid`, SVG default).
    #[default]
    XMidYMid,
    /// Align max-X, mid-Y (`xMaxYMid`).
    XMaxYMid,
    /// Align min-X, max-Y (`xMinYMax`).
    XMinYMax,
    /// Align mid-X, max-Y (`xMidYMax`).
    XMidYMax,
    /// Align max-X, max-Y (`xMaxYMax`).
    XMaxYMax,
}

/// Scaling mode (`meet` or `slice`) in SVG `preserveAspectRatio`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum MeetOrSlice {
    /// Uniformly scale so entire `viewBox` fits inside viewport (`meet`, SVG default).
    #[default]
    Meet,
    /// Uniformly scale so `viewBox` covers entire viewport (`slice`).
    Slice,
}

/// Parsed SVG `preserveAspectRatio` attribute.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct PreserveAspectRatio {
    /// Alignment mode.
    pub align: Align,
    /// Meet or slice mode (ignored when `align == Align::None`).
    pub meet_or_slice: MeetOrSlice,
}

impl PreserveAspectRatio {
    /// Parses an SVG `preserveAspectRatio` attribute string.
    pub fn parse(input: &str) -> Option<Self> {
        let mut iter = input.split_ascii_whitespace();
        let mut first = iter.next()?;
        if first.eq_ignore_ascii_case("defer") {
            first = iter.next()?;
        }
        let align = match first.to_ascii_lowercase().as_str() {
            "none" => Align::None,
            "xminymin" => Align::XMinYMin,
            "xmidymin" => Align::XMidYMin,
            "xmaxymin" => Align::XMaxYMin,
            "xminymid" => Align::XMinYMid,
            "xmidymid" => Align::XMidYMid,
            "xmaxymid" => Align::XMaxYMid,
            "xminymax" => Align::XMinYMax,
            "xmidymax" => Align::XMidYMax,
            "xmaxymax" => Align::XMaxYMax,
            _ => return None,
        };
        let meet_or_slice = match iter.next() {
            None => MeetOrSlice::Meet,
            Some(tok) if tok.eq_ignore_ascii_case("meet") => MeetOrSlice::Meet,
            Some(tok) if tok.eq_ignore_ascii_case("slice") => MeetOrSlice::Slice,
            Some(_) => return None,
        };
        if iter.next().is_some() {
            return None;
        }
        Some(Self {
            align,
            meet_or_slice,
        })
    }
}

/// Computes the 2D affine transform mapping `vb` into `(target_w, target_h)` according to `par`.
pub(crate) fn compute_viewbox_transform(
    vb: ViewBox,
    target_w: f64,
    target_h: f64,
    par: PreserveAspectRatio,
) -> Transform {
    if vb.width <= 0.0 || vb.height <= 0.0 || target_w <= 0.0 || target_h <= 0.0 {
        return Transform::IDENTITY;
    }
    let sx = target_w / vb.width;
    let sy = target_h / vb.height;
    if par.align == Align::None {
        return Transform([sx, 0.0, 0.0, sy, -vb.x * sx, -vb.y * sy]);
    }
    let scale = match par.meet_or_slice {
        MeetOrSlice::Meet => sx.min(sy),
        MeetOrSlice::Slice => sx.max(sy),
    };
    let scaled_w = vb.width * scale;
    let scaled_h = vb.height * scale;

    let tx = match par.align {
        Align::XMinYMin | Align::XMinYMid | Align::XMinYMax => 0.0,
        Align::XMidYMin | Align::XMidYMid | Align::XMidYMax => (target_w - scaled_w) * 0.5,
        Align::XMaxYMin | Align::XMaxYMid | Align::XMaxYMax => target_w - scaled_w,
        Align::None => 0.0,
    };
    let ty = match par.align {
        Align::XMinYMin | Align::XMidYMin | Align::XMaxYMin => 0.0,
        Align::XMinYMid | Align::XMidYMid | Align::XMaxYMid => (target_h - scaled_h) * 0.5,
        Align::XMinYMax | Align::XMidYMax | Align::XMaxYMax => target_h - scaled_h,
        Align::None => 0.0,
    };

    Transform([scale, 0.0, 0.0, scale, tx - vb.x * scale, ty - vb.y * scale])
}

#[derive(Clone, Debug)]
pub(crate) struct SvgNode {
    pub kind: SvgNodeKind,
    pub transform: Transform,
    pub style_idx: u32,
    pub parent: Option<u32>,
    pub first_child: Option<u32>,
    pub next_sibling: Option<u32>,
    /// Conditional processing attributes (`systemLanguage`,
    /// `requiredExtensions`) hold.
    pub condition: bool,
    /// `pathLength` of a shape (positive and finite, else `None`).
    pub path_length: Option<f64>,
}

/// `x`, `y`, `dx`, `dy` and `rotate` of a text content element.
#[derive(Clone, Debug, Default)]
pub(crate) struct TextPos {
    pub x: Vec<Length>,
    pub y: Vec<Length>,
    pub dx: Vec<Length>,
    pub dy: Vec<Length>,
    pub rotate: Vec<f64>,
}

/// `markerUnits`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MarkerUnits {
    StrokeWidth,
    UserSpaceOnUse,
}

/// `orient`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Orient {
    Auto,
    AutoStartReverse,
    Angle(f64),
}

#[derive(Clone, Debug)]
pub(crate) struct MarkerDef {
    pub ref_x: Length,
    pub ref_y: Length,
    pub width: Length,
    pub height: Length,
    pub units: MarkerUnits,
    pub orient: Orient,
    pub view_box: Option<ViewBox>,
    pub par: PreserveAspectRatio,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct PatternDef {
    pub href: Option<String>,
    pub units: Option<Units>,
    pub content_units: Option<Units>,
    pub x: Option<Length>,
    pub y: Option<Length>,
    pub width: Option<Length>,
    pub height: Option<Length>,
    pub view_box: Option<ViewBox>,
    pub par: Option<PreserveAspectRatio>,
    pub transform: Option<Transform>,
}

#[derive(Clone, Debug)]
pub(crate) struct MaskDef {
    pub units: Units,
    pub content_units: Units,
    pub x: Option<Length>,
    pub y: Option<Length>,
    pub width: Option<Length>,
    pub height: Option<Length>,
}

#[derive(Clone, Debug)]
pub(crate) struct ImageDef {
    pub href: String,
    pub x: Length,
    pub y: Length,
    pub width: Option<Length>,
    pub height: Option<Length>,
    pub par: PreserveAspectRatio,
}

#[derive(Clone, Debug)]
pub(crate) struct TextPathDef {
    pub href: Option<String>,
    pub path: Option<Path>,
    pub start_offset: Length,
}

#[derive(Clone, Debug)]
pub(crate) enum SvgNodeKind {
    Viewport {
        x: Length,
        y: Length,
        width: Option<Length>,
        height: Option<Length>,
        view_box: Option<ViewBox>,
        preserve_aspect_ratio: PreserveAspectRatio,
        is_symbol: bool,
    },
    Group,
    Switch,
    Defs,
    ClipPath {
        units: Units,
    },
    Mask(Box<MaskDef>),
    Pattern(Box<PatternDef>),
    Marker(Box<MarkerDef>),
    Filter(Box<filter::FilterDef>),
    Use {
        href: String,
        x: Length,
        y: Length,
        width: Option<Length>,
        height: Option<Length>,
    },
    Shape(ShapeKind),
    Image(Box<ImageDef>),
    /// `<text>`.
    Text(Box<TextPos>),
    /// `<tspan>` (and `<a>` inside text).
    TSpan(Box<TextPos>),
    /// `<textPath>`.
    TextPath(Box<TextPathDef>),
    /// Character data inside text, whitespace already processed.
    TextRun(String),
}

#[derive(Clone, Debug)]
pub(crate) enum ShapeKind {
    /// A path, and the indices of its segments that are not marker
    /// vertices (pieces of an arc).
    Path(Path, Box<[u32]>),
    Rect {
        x: Length,
        y: Length,
        width: Length,
        height: Length,
        rx: Option<Length>,
        ry: Option<Length>,
    },
    Circle {
        cx: Length,
        cy: Length,
        r: Length,
    },
    /// `rx` / `ry` `None`: `auto` (or missing), which takes the other.
    Ellipse {
        cx: Length,
        cy: Length,
        rx: Option<Length>,
        ry: Option<Length>,
    },
    Line {
        x1: Length,
        y1: Length,
        x2: Length,
        y2: Length,
    },
}

impl ShapeKind {
    /// Whether markers apply (`path`, `line`, `polyline`, `polygon`).
    pub(crate) fn takes_markers(&self) -> bool {
        matches!(self, Self::Path(..) | Self::Line { .. })
    }

    pub(crate) fn to_path(&self, viewport: (f64, f64), geom: Option<&paint::Geometry>) -> Path {
        let (vw, vh) = viewport;
        let vdiag = (vw * vw + vh * vh).sqrt() * FRAC_1_SQRT_2;
        let pick = |own: Length, css: Option<Option<Length>>| css.flatten().unwrap_or(own);
        let g = geom.cloned().unwrap_or_default();
        match self {
            Self::Path(p, _) => match &g.d {
                Some(Some(d)) => d.clone(),
                Some(None) => Path::new(),
                None => p.clone(),
            },
            Self::Rect {
                x,
                y,
                width,
                height,
                rx,
                ry,
            } => {
                let rx = if geom.is_some_and(|g| g.rx.is_some()) {
                    g.rx
                } else {
                    *rx
                };
                let ry = if geom.is_some_and(|g| g.ry.is_some()) {
                    g.ry
                } else {
                    *ry
                };
                Path::from_rect(
                    pick(*x, Some(g.x)).resolve(vw),
                    pick(*y, Some(g.y)).resolve(vh),
                    pick(*width, Some(g.width)).resolve(vw),
                    pick(*height, Some(g.height)).resolve(vh),
                    rx.map(|l| l.resolve(vw)),
                    ry.map(|l| l.resolve(vh)),
                )
            }
            Self::Circle { cx, cy, r } => Path::from_circle(
                pick(*cx, Some(g.cx)).resolve(vw),
                pick(*cy, Some(g.cy)).resolve(vh),
                pick(*r, Some(g.r)).resolve(vdiag),
            ),
            Self::Ellipse { cx, cy, rx, ry } => {
                // CSS wins over the attribute; `auto` takes the other radius.
                let rx = if g.rx.is_some() || g.rx_auto {
                    g.rx
                } else {
                    *rx
                };
                let ry = if g.ry.is_some() || g.ry_auto {
                    g.ry
                } else {
                    *ry
                };
                let rx = rx.map(|l| l.resolve(vw));
                let ry = ry.map(|l| l.resolve(vh));
                let (rx, ry) = match (rx, ry) {
                    (Some(a), Some(b)) => (a, b),
                    (Some(a), None) => (a, a),
                    (None, Some(b)) => (b, b),
                    (None, None) => (0.0, 0.0),
                };
                Path::from_ellipse(
                    pick(*cx, Some(g.cx)).resolve(vw),
                    pick(*cy, Some(g.cy)).resolve(vh),
                    rx,
                    ry,
                )
            }
            Self::Line { x1, y1, x2, y2 } => Path::from_line(
                x1.resolve(vw),
                y1.resolve(vh),
                x2.resolve(vw),
                y2.resolve(vh),
            ),
        }
    }
}

/// Parsed, compact arena-backed SVG document ready for intrinsic sizing and rasterization.
#[derive(Clone, Debug)]
pub struct SvgDocument {
    pub(crate) nodes: Vec<SvgNode>,
    pub(crate) styles: Vec<LocalStyle>,
    pub(crate) id_map: HashMap<String, u32>,
    pub(crate) gradients: HashMap<String, Gradient>,
    pub(crate) intrinsic_width: f64,
    pub(crate) intrinsic_height: f64,
    pub(crate) root_view_box: Option<ViewBox>,
    pub(crate) root_preserve_aspect_ratio: PreserveAspectRatio,
}

/// Probes the intrinsic `(width, height)` in CSS pixels of an encoded SVG without allocating pixels.
///
/// Mirrors `feather_gfx::Image::probe` ergonomics. Falls back to `(300, 150)` when
/// neither explicit dimensions nor `viewBox` establish a size.
pub fn probe(bytes: &[u8]) -> Result<(u32, u32), SvgError> {
    let doc = SvgDocument::parse(bytes)?;
    Ok(doc.intrinsic_size())
}

impl SvgDocument {
    /// Parses an SVG document from raw bytes (UTF-8, or UTF-16LE/BE with BOM).
    pub fn parse(bytes: &[u8]) -> Result<Self, SvgError> {
        Self::parse_with_stylesheets(bytes, &[])
    }

    /// Parses an SVG document with extra author style sheets (CSS text)
    /// applied before the document's own `<style>` sheets: for an inline
    /// `<svg>`, the sheets of the page around it.
    pub fn parse_with_stylesheets(bytes: &[u8], sheets: &[&str]) -> Result<Self, SvgError> {
        if bytes.is_empty() {
            return Err(SvgError::Empty);
        }
        let owned: String;
        let text: &str = if bytes.starts_with(&[0xFF, 0xFE]) {
            owned = decode_utf16(&bytes[2..], false)?;
            &owned
        } else if bytes.starts_with(&[0xFE, 0xFF]) {
            owned = decode_utf16(&bytes[2..], true)?;
            &owned
        } else {
            let b = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
            std::str::from_utf8(b).map_err(|_| SvgError::InvalidUtf8)?
        };
        Self::parse_str_with_stylesheets(text, sheets)
    }

    /// Parses an SVG document from a UTF-8 string slice.
    pub fn parse_str(input: &str) -> Result<Self, SvgError> {
        Self::parse_str_with_stylesheets(input, &[])
    }

    fn parse_str_with_stylesheets(input: &str, sheets: &[&str]) -> Result<Self, SvgError> {
        if input.trim().is_empty() {
            return Err(SvgError::Empty);
        }
        let opts = ParseOptions {
            namespaces: true,
            strict_entities: false,
            max_entity_expansion: MAX_XML_ENTITY_EXPANSION,
            max_entity_depth: MAX_XML_ENTITY_DEPTH,
            max_element_depth: usize::MAX,
        };
        let mut parsed = parse_document_with(input, &opts);
        if let Some(err) = parsed.error {
            // Markup serialized as HTML (an inline `<svg>` taken from a
            // page) leaves void elements such as `<link>` unclosed: close
            // them and try once more.
            let Some(fixed) = close_void_elements(input) else {
                return Err(SvgError::Xml(err.to_string()));
            };
            parsed = parse_document_with(&fixed, &opts);
            if parsed.error.is_some() {
                return Err(SvgError::Xml(err.to_string()));
            }
        }
        Self::from_dom(&parsed.document, sheets)
    }

    /// Returns the intrinsic width in CSS pixels.
    #[inline]
    pub fn width(&self) -> u32 {
        dim_to_u32(self.intrinsic_width)
    }

    /// Returns the intrinsic height in CSS pixels.
    #[inline]
    pub fn height(&self) -> u32 {
        dim_to_u32(self.intrinsic_height)
    }

    /// Returns the intrinsic `(width, height)` in CSS pixels.
    #[inline]
    pub fn intrinsic_size(&self) -> (u32, u32) {
        (self.width(), self.height())
    }

    /// Returns the root `<svg>` element's `viewBox`, if valid and present.
    #[inline]
    pub fn view_box(&self) -> Option<ViewBox> {
        self.root_view_box
    }

    /// Returns the root `<svg>` element's `preserveAspectRatio`.
    #[inline]
    pub fn preserve_aspect_ratio(&self) -> PreserveAspectRatio {
        self.root_preserve_aspect_ratio
    }

    /// Returns the total number of SVG nodes stored in the compact arena.
    #[inline]
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// The `href`s of `<image>` elements that are neither `data:` URLs
    /// nor empty, in document order without repeats: the addresses a host
    /// fetches for its [`ImageSource`].
    pub fn image_hrefs(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for node in &self.nodes {
            if let SvgNodeKind::Image(def) = &node.kind {
                let href = def.href.trim();
                if href.is_empty()
                    || href.len() >= 5 && href[..5].eq_ignore_ascii_case("data:")
                    || out.contains(&href)
                {
                    continue;
                }
                out.push(href);
            }
        }
        out
    }

    /// Rasterizes this SVG into a straight-alpha RGBA8 buffer (`width * height * 4` bytes).
    ///
    /// Directly consumable by `feather_gfx::Image::from_rgba(width, height, &rgba)`.
    /// Enforces [`MAX_RENDER_PIXELS`] and fallible allocation so huge or hostile
    /// dimensions never panic or OOM. Text uses the installed fonts; only
    /// `data:` images are drawn.
    pub fn render_rgba(&self, width: u32, height: u32) -> Result<Vec<u8>, SvgError> {
        raster::render_document(self, width, height, &RenderOptions::default(), 0)
    }

    /// As [`render_rgba`](Self::render_rgba), with the host's fonts and
    /// images.
    pub fn render_rgba_with(
        &self,
        width: u32,
        height: u32,
        options: &RenderOptions<'_>,
    ) -> Result<Vec<u8>, SvgError> {
        raster::render_document(self, width, height, options, 0)
    }

    #[inline]
    pub(crate) fn style_of(&self, style_idx: u32) -> &LocalStyle {
        self.styles
            .get(style_idx as usize)
            .unwrap_or(&self.styles[0])
    }

    /// The computed style of node `idx` from its document ancestors (what
    /// the content of a marker, pattern, mask or clip path inherits).
    pub(crate) fn computed_style_of(&self, idx: u32) -> ComputedStyle {
        let mut chain: Vec<u32> = Vec::new();
        let mut cur = Some(idx);
        while let Some(i) = cur {
            if chain.len() >= 10_000 {
                break;
            }
            chain.push(i);
            cur = self.nodes.get(i as usize).and_then(|n| n.parent);
        }
        let mut style = ComputedStyle::default();
        for &i in chain.iter().rev() {
            if let Some(n) = self.nodes.get(i as usize) {
                style = style.inherit_and_apply(self.style_of(n.style_idx));
            }
        }
        style
    }

    fn from_dom(dom: &Document, extra_sheets: &[&str]) -> Result<Self, SvgError> {
        // Locate document root element.
        let root_el = dom
            .children(dom.root())
            .find(|&id| dom.kind(id) == NodeKind::Element)
            .ok_or(SvgError::NotSvg)?;

        if !is_svg_namespace(dom, root_el) {
            return Err(SvgError::NotSvg);
        }
        let root_name = dom.element_name(root_el).ok_or(SvgError::NotSvg)?;
        if dom.atom_str(root_name.local) != "svg" {
            return Err(SvgError::NotSvg);
        }

        let root_width_attr = get_attr(dom, root_el, "width").and_then(Length::parse);
        let root_height_attr = get_attr(dom, root_el, "height").and_then(Length::parse);
        let root_view_box = get_attr(dom, root_el, "viewBox").and_then(ViewBox::parse);
        let root_preserve_aspect_ratio = get_attr(dom, root_el, "preserveAspectRatio")
            .and_then(PreserveAspectRatio::parse)
            .unwrap_or_default();

        let (intrinsic_width, intrinsic_height) =
            resolve_intrinsic_size(root_width_attr, root_height_attr, root_view_box);

        // Style sheets: the host's, then every `<style>` in document order.
        let mut sheet_texts: Vec<String> = extra_sheets.iter().map(|s| (*s).to_owned()).collect();
        collect_style_elements(dom, root_el, &mut sheet_texts);
        let mut sheets = css::Sheets::parse(dom, &sheet_texts);

        let mut b = Builder {
            dom,
            sheets: &mut sheets,
            nodes: Vec::with_capacity(16),
            last_child: Vec::with_capacity(16),
            styles: vec![LocalStyle::default()],
            id_map: HashMap::new(),
            gradients: HashMap::new(),
            text_chars: 0,
        };
        b.build(root_el);
        process_text_whitespace(&mut b.nodes);

        Ok(Self {
            nodes: b.nodes,
            styles: b.styles,
            id_map: b.id_map,
            gradients: b.gradients,
            intrinsic_width,
            intrinsic_height,
            root_view_box,
            root_preserve_aspect_ratio,
        })
    }
}

/// Appends the text of every CSS `<style>` element below `root`.
fn collect_style_elements(dom: &Document, root: NodeId, out: &mut Vec<String>) {
    let mut stack = vec![root];
    let mut visits = 0usize;
    while let Some(id) = stack.pop() {
        visits += 1;
        if visits > MAX_SVG_NODES * 2 {
            break;
        }
        if dom.kind(id) != NodeKind::Element {
            continue;
        }
        let is_style = dom
            .element_name(id)
            .is_some_and(|n| dom.atom_str(n.local) == "style");
        if is_style {
            if css::is_css_type(get_attr(dom, id, "type"))
                && css::media_applies(get_attr(dom, id, "media"))
            {
                let mut text = String::new();
                for c in dom.children(id) {
                    if let Some(t) = dom.text(c) {
                        text.push_str(t);
                    }
                }
                out.push(text);
            }
            continue;
        }
        let children: Vec<NodeId> = dom.children(id).collect();
        for &c in children.iter().rev() {
            stack.push(c);
        }
    }
}

/// One element waiting to be built.
struct Pending {
    dom_id: NodeId,
    parent: Option<u32>,
    inherited: Rc<ComputedStyle>,
    /// Inside a text content element.
    in_text: bool,
    /// `xml:space="preserve"` applies.
    preserve: bool,
}

struct Builder<'a> {
    dom: &'a Document,
    sheets: &'a mut css::Sheets,
    nodes: Vec<SvgNode>,
    last_child: Vec<Option<u32>>,
    styles: Vec<LocalStyle>,
    id_map: HashMap<String, u32>,
    gradients: HashMap<String, Gradient>,
    text_chars: usize,
}

impl Builder<'_> {
    /// The cascaded local style of an element.
    fn local_style(&mut self, id: NodeId) -> LocalStyle {
        let dom = self.dom;
        let mut style = LocalStyle::default();
        let mut inline_style: Option<&str> = None;
        for attr in dom.attributes(id) {
            if attr.ns != AttrNamespace::None {
                continue;
            }
            let name = dom.atom_str(attr.name);
            if name == "style" {
                inline_style = Some(dom.attr_value(attr));
            } else if LocalStyle::is_presentation_attribute(name) {
                style.apply_property(name, dom.attr_value(attr));
            }
        }
        let inline = inline_style
            .map(css::parse_declarations)
            .unwrap_or_default();
        if self.sheets.is_empty() {
            for (n, v, imp) in &inline {
                if !imp {
                    style.apply_property(n, v);
                }
            }
            for (n, v, imp) in &inline {
                if *imp {
                    style.apply_property(n, v);
                }
            }
            return style;
        }
        let (normal, important) = self.sheets.matching(dom, id);
        for (n, v, _) in normal {
            style.apply_property(n, v);
        }
        for (n, v, imp) in &inline {
            if !imp {
                style.apply_property(n, v);
            }
        }
        for (n, v, _) in important {
            style.apply_property(n, v);
        }
        for (n, v, imp) in &inline {
            if *imp {
                style.apply_property(n, v);
            }
        }
        style
    }

    fn push_node(
        &mut self,
        kind: SvgNodeKind,
        transform: Transform,
        style: LocalStyle,
        p: &Pending,
        condition: bool,
    ) -> Option<u32> {
        if self.nodes.len() >= MAX_SVG_NODES {
            return None;
        }
        let style_idx = if style.is_empty() {
            0
        } else {
            let idx = u32::try_from(self.styles.len()).ok()?;
            self.styles.push(style);
            idx
        };
        let idx = u32::try_from(self.nodes.len()).ok()?;
        self.nodes.push(SvgNode {
            kind,
            transform,
            style_idx,
            parent: p.parent,
            first_child: None,
            next_sibling: None,
            condition,
            path_length: None,
        });
        self.last_child.push(None);
        if let Some(parent) = p.parent {
            let pi = parent as usize;
            if let Some(prev) = self.last_child[pi] {
                self.nodes[prev as usize].next_sibling = Some(idx);
            } else {
                self.nodes[pi].first_child = Some(idx);
            }
            self.last_child[pi] = Some(idx);
        }
        Some(idx)
    }

    fn build(&mut self, root_el: NodeId) {
        let dom = self.dom;
        let mut stack: Vec<Pending> = vec![Pending {
            dom_id: root_el,
            parent: None,
            inherited: Rc::new(ComputedStyle::default()),
            in_text: false,
            preserve: false,
        }];
        let mut child_buf: Vec<NodeId> = Vec::new();

        while let Some(p) = stack.pop() {
            if self.nodes.len() >= MAX_SVG_NODES {
                break;
            }
            let dom_id = p.dom_id;
            match dom.kind(dom_id) {
                NodeKind::Text => {
                    if p.in_text && self.text_chars < MAX_TEXT_CHARS {
                        let raw = dom.text(dom_id).unwrap_or("");
                        let mut s = String::new();
                        for c in raw.chars() {
                            if self.text_chars >= MAX_TEXT_CHARS {
                                break;
                            }
                            self.text_chars += 1;
                            match c {
                                '\n' | '\r' if !p.preserve => {}
                                '\n' | '\r' | '\t' => s.push(' '),
                                _ => s.push(c),
                            }
                        }
                        if !p.preserve {
                            // Collapse runs of spaces within the node.
                            let mut collapsed = String::with_capacity(s.len());
                            let mut prev_space = false;
                            for c in s.chars() {
                                if c == ' ' {
                                    if !prev_space {
                                        collapsed.push(' ');
                                    }
                                    prev_space = true;
                                } else {
                                    collapsed.push(c);
                                    prev_space = false;
                                }
                            }
                            s = collapsed;
                        }
                        if !s.is_empty() {
                            let text = if p.preserve {
                                format!("{PRESERVE_MARK}{s}")
                            } else {
                                s
                            };
                            self.push_node(
                                SvgNodeKind::TextRun(text),
                                Transform::IDENTITY,
                                LocalStyle::default(),
                                &p,
                                true,
                            );
                        }
                    }
                    continue;
                }
                NodeKind::Element => {}
                _ => continue,
            }
            if !is_svg_namespace(dom, dom_id) {
                continue;
            }
            let Some(el_name) = dom.element_name(dom_id) else {
                continue;
            };
            let tag = dom.atom_str(el_name.local);

            // Non-graphical elements and those not drawn.
            if matches!(
                tag,
                "title"
                    | "desc"
                    | "metadata"
                    | "script"
                    | "style"
                    | "foreignObject"
                    | "animate"
                    | "animateTransform"
                    | "animateMotion"
                    | "animateColor"
                    | "set"
                    | "mpath"
                    | "view"
                    | "cursor"
                    | "font"
                    | "font-face"
                    | "glyph"
                    | "missing-glyph"
                    | "hkern"
                    | "vkern"
                    | "discard"
            ) {
                continue;
            }

            let local = self.local_style(dom_id);
            let computed = Rc::new(p.inherited.inherit_and_apply(&local));
            let elem_id = element_id(dom, dom_id);

            // Gradients are kept apart from the tree.
            if tag == "linearGradient" || tag == "radialGradient" {
                if let Some(id) = elem_id {
                    let stops = self.gradient_stops(dom_id, &computed);
                    let grad = if tag == "linearGradient" {
                        Gradient::Linear(LinearGradient {
                            href: get_href_fragment(dom, dom_id),
                            x1: get_attr(dom, dom_id, "x1").and_then(Length::parse),
                            y1: get_attr(dom, dom_id, "y1").and_then(Length::parse),
                            x2: get_attr(dom, dom_id, "x2").and_then(Length::parse),
                            y2: get_attr(dom, dom_id, "y2").and_then(Length::parse),
                            units: get_attr(dom, dom_id, "gradientUnits").and_then(parse_units),
                            spread: get_attr(dom, dom_id, "spreadMethod")
                                .and_then(parse_spread_method),
                            transform: get_attr(dom, dom_id, "gradientTransform")
                                .and_then(Transform::parse),
                            stops,
                        })
                    } else {
                        Gradient::Radial(RadialGradient {
                            href: get_href_fragment(dom, dom_id),
                            cx: get_attr(dom, dom_id, "cx").and_then(Length::parse),
                            cy: get_attr(dom, dom_id, "cy").and_then(Length::parse),
                            r: get_attr(dom, dom_id, "r").and_then(Length::parse),
                            fx: get_attr(dom, dom_id, "fx").and_then(Length::parse),
                            fy: get_attr(dom, dom_id, "fy").and_then(Length::parse),
                            fr: get_attr(dom, dom_id, "fr").and_then(Length::parse),
                            units: get_attr(dom, dom_id, "gradientUnits").and_then(parse_units),
                            spread: get_attr(dom, dom_id, "spreadMethod")
                                .and_then(parse_spread_method),
                            transform: get_attr(dom, dom_id, "gradientTransform")
                                .and_then(Transform::parse),
                            stops,
                        })
                    };
                    // The first element with an id wins; an element of
                    // the tree with the same id takes it from a gradient
                    // only if it came first.
                    if !self.id_map.contains_key(&id) {
                        self.gradients.entry(id).or_insert(grad);
                    }
                }
                continue;
            }

            let in_text = p.in_text;
            let (kind, children_mode) = if in_text {
                match tag {
                    "tspan" | "a" => (
                        SvgNodeKind::TSpan(Box::new(text_pos(dom, dom_id))),
                        Children::Text,
                    ),
                    "textPath" => {
                        let href_raw = get_href(dom, dom_id);
                        let path = get_attr(dom, dom_id, "path").map(Path::parse);
                        let def = TextPathDef {
                            href: href_raw.and_then(fragment_of),
                            path,
                            start_offset: get_attr(dom, dom_id, "startOffset")
                                .and_then(Length::parse)
                                .unwrap_or(Length::Px(0.0)),
                        };
                        (SvgNodeKind::TextPath(Box::new(def)), Children::Text)
                    }
                    _ => continue,
                }
            } else {
                match self.element_kind(tag, dom_id) {
                    Some(k) => k,
                    None => continue,
                }
            };

            let transform = match tag {
                "pattern" | "linearGradient" | "radialGradient" => Transform::IDENTITY,
                _ => get_attr(dom, dom_id, "transform")
                    .and_then(Transform::parse)
                    .unwrap_or(Transform::IDENTITY),
            };
            let condition = conditions_hold(dom, dom_id);
            let filter_parent = matches!(kind, SvgNodeKind::Filter(_));
            let preserve = match get_xml_space(dom, dom_id) {
                Some(v) => v == "preserve",
                None => p.preserve,
            };

            let mut kind = kind;
            if let SvgNodeKind::Filter(def) = &mut kind {
                // Primitives are read here, with their computed styles.
                for c in dom.children(dom_id) {
                    if def.primitives.len() >= filter::MAX_PRIMITIVES {
                        break;
                    }
                    if dom.kind(c) != NodeKind::Element || !is_svg_namespace(dom, c) {
                        continue;
                    }
                    let local = self.local_style(c);
                    let style = computed.inherit_and_apply(&local);
                    if let Some(prim) = filter::parse_primitive(dom, c, &style, &local) {
                        def.primitives.push(prim);
                    }
                }
            }

            let Some(svg_idx) = self.push_node(kind, transform, local, &p, condition) else {
                break;
            };
            if let Some(id) = elem_id {
                self.id_map.entry(id).or_insert(svg_idx);
            }
            if matches!(self.nodes[svg_idx as usize].kind, SvgNodeKind::Shape(_)) {
                self.nodes[svg_idx as usize].path_length = get_attr(dom, dom_id, "pathLength")
                    .and_then(|v| v.trim().parse::<f64>().ok())
                    .filter(|v| v.is_finite() && *v > 0.0);
            }
            if filter_parent {
                continue;
            }

            let child_in_text = match children_mode {
                Children::None => continue,
                Children::Elements => false,
                Children::Text => true,
            };
            child_buf.clear();
            for c in dom.children(dom_id) {
                match dom.kind(c) {
                    NodeKind::Element => child_buf.push(c),
                    NodeKind::Text if child_in_text => child_buf.push(c),
                    _ => {}
                }
            }
            for &c in child_buf.iter().rev() {
                stack.push(Pending {
                    dom_id: c,
                    parent: Some(svg_idx),
                    inherited: Rc::clone(&computed),
                    in_text: child_in_text,
                    preserve,
                });
            }
        }
    }

    /// The node kind of an element outside text, and what its children are.
    fn element_kind(&self, tag: &str, id: NodeId) -> Option<(SvgNodeKind, Children)> {
        let dom = self.dom;
        let len = |name: &str, default: f64| {
            get_attr(dom, id, name)
                .and_then(Length::parse)
                .unwrap_or(Length::Px(default))
        };
        let opt_len = |name: &str| get_attr(dom, id, name).and_then(Length::parse);
        let par = || {
            get_attr(dom, id, "preserveAspectRatio")
                .and_then(PreserveAspectRatio::parse)
                .unwrap_or_default()
        };
        let view_box = || get_attr(dom, id, "viewBox").and_then(ViewBox::parse);
        Some(match tag {
            "svg" => (
                SvgNodeKind::Viewport {
                    x: len("x", 0.0),
                    y: len("y", 0.0),
                    width: opt_len("width"),
                    height: opt_len("height"),
                    view_box: view_box(),
                    preserve_aspect_ratio: par(),
                    is_symbol: false,
                },
                Children::Elements,
            ),
            "symbol" => (
                SvgNodeKind::Viewport {
                    x: len("x", 0.0),
                    y: len("y", 0.0),
                    width: opt_len("width"),
                    height: opt_len("height"),
                    view_box: view_box(),
                    preserve_aspect_ratio: par(),
                    is_symbol: true,
                },
                Children::Elements,
            ),
            "g" | "a" => (SvgNodeKind::Group, Children::Elements),
            "switch" => (SvgNodeKind::Switch, Children::Elements),
            "defs" => (SvgNodeKind::Defs, Children::Elements),
            "clipPath" => (
                SvgNodeKind::ClipPath {
                    units: get_attr(dom, id, "clipPathUnits")
                        .and_then(parse_units)
                        .unwrap_or(Units::UserSpaceOnUse),
                },
                Children::Elements,
            ),
            "mask" => (
                SvgNodeKind::Mask(Box::new(MaskDef {
                    units: get_attr(dom, id, "maskUnits")
                        .and_then(parse_units)
                        .unwrap_or(Units::ObjectBoundingBox),
                    content_units: get_attr(dom, id, "maskContentUnits")
                        .and_then(parse_units)
                        .unwrap_or(Units::UserSpaceOnUse),
                    x: opt_len("x"),
                    y: opt_len("y"),
                    width: opt_len("width"),
                    height: opt_len("height"),
                })),
                Children::Elements,
            ),
            "pattern" => (
                SvgNodeKind::Pattern(Box::new(PatternDef {
                    href: get_href_fragment(dom, id),
                    units: get_attr(dom, id, "patternUnits").and_then(parse_units),
                    content_units: get_attr(dom, id, "patternContentUnits").and_then(parse_units),
                    x: opt_len("x"),
                    y: opt_len("y"),
                    width: opt_len("width"),
                    height: opt_len("height"),
                    view_box: view_box(),
                    par: get_attr(dom, id, "preserveAspectRatio")
                        .and_then(PreserveAspectRatio::parse),
                    transform: get_attr(dom, id, "patternTransform").and_then(Transform::parse),
                })),
                Children::Elements,
            ),
            "marker" => {
                let units = match get_attr(dom, id, "markerUnits").map(str::trim) {
                    Some("userSpaceOnUse") => MarkerUnits::UserSpaceOnUse,
                    _ => MarkerUnits::StrokeWidth,
                };
                let orient = parse_orient(get_attr(dom, id, "orient"));
                (
                    SvgNodeKind::Marker(Box::new(MarkerDef {
                        ref_x: parse_ref(get_attr(dom, id, "refX")),
                        ref_y: parse_ref(get_attr(dom, id, "refY")),
                        width: len("markerWidth", 3.0),
                        height: len("markerHeight", 3.0),
                        units,
                        orient,
                        view_box: view_box(),
                        par: par(),
                    })),
                    Children::Elements,
                )
            }
            "filter" => (
                SvgNodeKind::Filter(Box::new(filter::FilterDef {
                    units: get_attr(dom, id, "filterUnits")
                        .and_then(parse_units)
                        .unwrap_or(Units::ObjectBoundingBox),
                    primitive_units: get_attr(dom, id, "primitiveUnits")
                        .and_then(parse_units)
                        .unwrap_or(Units::UserSpaceOnUse),
                    x: opt_len("x"),
                    y: opt_len("y"),
                    width: opt_len("width"),
                    height: opt_len("height"),
                    primitives: Vec::new(),
                })),
                Children::None,
            ),
            "use" => {
                let href = get_href_fragment(dom, id)?;
                (
                    SvgNodeKind::Use {
                        href,
                        x: len("x", 0.0),
                        y: len("y", 0.0),
                        width: opt_len("width"),
                        height: opt_len("height"),
                    },
                    Children::None,
                )
            }
            "image" => (
                SvgNodeKind::Image(Box::new(ImageDef {
                    href: get_href(dom, id).unwrap_or("").trim().to_owned(),
                    x: len("x", 0.0),
                    y: len("y", 0.0),
                    width: opt_len("width"),
                    height: opt_len("height"),
                    par: par(),
                })),
                Children::None,
            ),
            "text" => (
                SvgNodeKind::Text(Box::new(text_pos(dom, id))),
                Children::Text,
            ),
            "path" => {
                let d = get_attr(dom, id, "d").unwrap_or("");
                let mut inner = Vec::new();
                let path = Path::parse_marked(d, Some(&mut inner));
                (
                    SvgNodeKind::Shape(ShapeKind::Path(path, inner.into_boxed_slice())),
                    Children::None,
                )
            }
            "rect" => (
                SvgNodeKind::Shape(ShapeKind::Rect {
                    x: len("x", 0.0),
                    y: len("y", 0.0),
                    width: len("width", 0.0),
                    height: len("height", 0.0),
                    rx: opt_len("rx").filter(|l| l.resolve(1.0) >= 0.0),
                    ry: opt_len("ry").filter(|l| l.resolve(1.0) >= 0.0),
                }),
                Children::None,
            ),
            "circle" => (
                SvgNodeKind::Shape(ShapeKind::Circle {
                    cx: len("cx", 0.0),
                    cy: len("cy", 0.0),
                    r: len("r", 0.0),
                }),
                Children::None,
            ),
            "ellipse" => {
                // SVG 2: `auto` (or a missing radius) takes the other one.
                let rx = opt_len("rx");
                let ry = opt_len("ry");
                (
                    SvgNodeKind::Shape(ShapeKind::Ellipse {
                        cx: len("cx", 0.0),
                        cy: len("cy", 0.0),
                        rx,
                        ry,
                    }),
                    Children::None,
                )
            }
            "line" => (
                SvgNodeKind::Shape(ShapeKind::Line {
                    x1: len("x1", 0.0),
                    y1: len("y1", 0.0),
                    x2: len("x2", 0.0),
                    y2: len("y2", 0.0),
                }),
                Children::None,
            ),
            "polyline" | "polygon" => {
                let pts = get_attr(dom, id, "points").unwrap_or("");
                (
                    SvgNodeKind::Shape(ShapeKind::Path(
                        Path::from_points(pts, tag == "polygon"),
                        Box::default(),
                    )),
                    Children::None,
                )
            }
            _ => return None,
        })
    }

    /// The `<stop>` children of a gradient, with their cascaded styles.
    fn gradient_stops(&mut self, grad: NodeId, grad_style: &ComputedStyle) -> Vec<GradientStop> {
        let dom = self.dom;
        let mut stops = Vec::new();
        let children: Vec<NodeId> = dom.children(grad).collect();
        for child in children {
            if stops.len() >= 1024 {
                break;
            }
            if dom.kind(child) != NodeKind::Element || !is_svg_namespace(dom, child) {
                continue;
            }
            let Some(name) = dom.element_name(child) else {
                continue;
            };
            if dom.atom_str(name.local) != "stop" {
                continue;
            }
            let local = self.local_style(child);
            let color = local.color.unwrap_or(grad_style.color);
            let base = match local.stop_color {
                Some(ColorValue::Rgba(c)) => c,
                Some(ColorValue::CurrentColor) => color,
                None => Rgba::BLACK,
            };
            let offset = get_attr(dom, child, "offset")
                .and_then(parse_offset)
                .unwrap_or(0.0);
            stops.push(GradientStop {
                offset,
                color: base.with_opacity(local.stop_opacity.unwrap_or(1.0)),
            });
        }
        stops
    }
}

/// What an element's children are.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Children {
    None,
    Elements,
    Text,
}

/// Leading and trailing spaces of each `<text>` element are removed and
/// spaces collapse across the text nodes inside it (`xml:space="default"`);
/// runs marked preserved keep theirs.
fn process_text_whitespace(nodes: &mut [SvgNode]) {
    // Last run with characters per text root: (run index, ends with a
    // collapsible space).
    let mut last: HashMap<u32, (usize, bool)> = HashMap::new();
    for i in 0..nodes.len() {
        let SvgNodeKind::TextRun(text) = &nodes[i].kind else {
            continue;
        };
        let mut root = nodes[i].parent;
        let mut guard = 0;
        while let Some(r) = root {
            guard += 1;
            if guard > 1000 || matches!(nodes[r as usize].kind, SvgNodeKind::Text(_)) {
                break;
            }
            root = nodes[r as usize].parent;
        }
        let Some(root) = root else {
            continue;
        };
        let preserved = text.starts_with(PRESERVE_MARK);
        let mut s: String = if preserved {
            text[PRESERVE_MARK.len_utf8()..].to_owned()
        } else {
            text.clone()
        };
        if !preserved {
            let prev_space = last.get(&root).is_none_or(|&(_, sp)| sp);
            if prev_space && s.starts_with(' ') {
                s.remove(0);
            }
        }
        if !s.is_empty() {
            last.insert(root, (i, !preserved && s.ends_with(' ')));
        }
        nodes[i].kind = SvgNodeKind::TextRun(s);
    }
    for &(i, ends_space) in last.values() {
        if ends_space && let SvgNodeKind::TextRun(s) = &mut nodes[i].kind {
            s.pop();
        }
    }
}

/// Marks a text run under `xml:space="preserve"` until whitespace is processed.
const PRESERVE_MARK: char = '\u{1}';

fn text_pos(dom: &Document, id: NodeId) -> TextPos {
    let lengths = |name: &str| -> Vec<Length> {
        let Some(v) = get_attr(dom, id, name) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for tok in v.split(|c: char| c.is_ascii_whitespace() || c == ',') {
            if tok.is_empty() {
                continue;
            }
            if out.len() >= MAX_POSITION_VALUES {
                break;
            }
            match Length::parse(tok) {
                Some(l) => out.push(l),
                None => return Vec::new(),
            }
        }
        out
    };
    let rotate = get_attr(dom, id, "rotate")
        .map(|v| parse_number_list(v, MAX_POSITION_VALUES))
        .unwrap_or_default();
    TextPos {
        x: lengths("x"),
        y: lengths("y"),
        dx: lengths("dx"),
        dy: lengths("dy"),
        rotate,
    }
}

fn parse_ref(v: Option<&str>) -> Length {
    match v.map(str::trim) {
        Some("left" | "top") => Length::Percent(0.0),
        Some("center") => Length::Percent(50.0),
        Some("right" | "bottom") => Length::Percent(100.0),
        Some(s) => Length::parse(s).unwrap_or(Length::Px(0.0)),
        None => Length::Px(0.0),
    }
}

fn parse_orient(v: Option<&str>) -> Orient {
    let Some(s) = v.map(str::trim) else {
        return Orient::Angle(0.0);
    };
    if s == "auto" {
        return Orient::Auto;
    }
    if s == "auto-start-reverse" {
        return Orient::AutoStartReverse;
    }
    let lower = s.to_ascii_lowercase();
    let (num, factor) = if let Some(n) = lower.strip_suffix("deg") {
        (n, 1.0)
    } else if let Some(n) = lower.strip_suffix("grad") {
        (n, 0.9)
    } else if let Some(n) = lower.strip_suffix("rad") {
        (n, 180.0 / std::f64::consts::PI)
    } else if let Some(n) = lower.strip_suffix("turn") {
        (n, 360.0)
    } else {
        (lower.as_str(), 1.0)
    };
    match num.trim().parse::<f64>() {
        Ok(a) if a.is_finite() => Orient::Angle(a * factor),
        _ => Orient::Angle(0.0),
    }
}

/// `offset` of a `<stop>`: a number or a percentage, clamped to `0..=1`.
fn parse_offset(s: &str) -> Option<f64> {
    paint::parse_opacity(s)
}

/// `systemLanguage` and `requiredExtensions` (SVG 2 conditional processing;
/// `requiredFeatures` always holds).
fn conditions_hold(dom: &Document, id: NodeId) -> bool {
    if let Some(ext) = get_attr(dom, id, "requiredExtensions") {
        let supported = [
            "http://www.w3.org/1999/xhtml",
            "http://www.w3.org/1998/Math/MathML",
        ];
        let list: Vec<&str> = ext.split_ascii_whitespace().collect();
        if list.is_empty() || !list.iter().all(|e| supported.contains(e)) {
            return false;
        }
    }
    if let Some(langs) = get_attr(dom, id, "systemLanguage") {
        let ok = langs.split(',').any(|l| {
            let l = l.trim().to_ascii_lowercase();
            l == "en" || l.starts_with("en-")
        });
        if !ok {
            return false;
        }
    }
    true
}

fn get_xml_space(dom: &Document, id: NodeId) -> Option<&str> {
    dom.attributes(id)
        .iter()
        .find(|a| {
            dom.atom_str(a.name) == "space"
                && (a.ns == AttrNamespace::Xml || a.ns == AttrNamespace::None)
        })
        .map(|a| dom.attr_value(a).trim())
}

fn element_id(dom: &Document, id: NodeId) -> Option<String> {
    let mut found: Option<String> = None;
    for attr in dom.attributes(id) {
        let name = dom.atom_str(attr.name);
        if name != "id" {
            continue;
        }
        let v = dom.attr_value(attr).trim();
        if v.is_empty() {
            continue;
        }
        if attr.ns == AttrNamespace::None {
            return Some(v.to_owned());
        }
        if attr.ns == AttrNamespace::Xml && found.is_none() {
            found = Some(v.to_owned());
        }
    }
    found
}

fn is_svg_namespace(dom: &Document, id: NodeId) -> bool {
    match dom.namespace_uri(id) {
        None => true,
        Some(uri) => uri == SVG_NS,
    }
}

fn get_attr<'a>(dom: &'a Document, id: NodeId, name: &str) -> Option<&'a str> {
    dom.attributes(id)
        .iter()
        .find(|a| a.ns == AttrNamespace::None && dom.atom_str(a.name) == name)
        .map(|a| dom.attr_value(a))
}

/// `href`, or `xlink:href` (SVG 2: `href` takes precedence).
fn get_href(dom: &Document, id: NodeId) -> Option<&str> {
    get_attr(dom, id, "href").or_else(|| {
        dom.attributes(id)
            .iter()
            .find(|a| a.ns == AttrNamespace::XLink && dom.atom_str(a.name) == "href")
            .map(|a| dom.attr_value(a))
    })
}

/// The HTML void elements, which HTML serialization leaves unclosed.
const VOID_ELEMENTS: [&str; 13] = [
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track",
    "wbr",
];

/// `input` with every start tag of an HTML void element that is not
/// self-closed and not followed by its end tag made self-closing; `None`
/// if there is none.
fn close_void_elements(input: &str) -> Option<String> {
    let b = input.as_bytes();
    let mut out = String::with_capacity(input.len() + 64);
    let mut last = 0;
    let mut changed = false;
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'<' {
            i += 1;
            continue;
        }
        // The tag name, after an optional prefix.
        let start = i + 1;
        let mut j = start;
        while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b':' || b[j] == b'-') {
            j += 1;
        }
        let name = &input[start..j];
        let local = name.rsplit(':').next().unwrap_or(name);
        if !VOID_ELEMENTS.iter().any(|v| v.eq_ignore_ascii_case(local)) {
            i = j.max(i + 1);
            continue;
        }
        // Find the end of the tag outside quotes.
        let mut k = j;
        let mut quote = 0u8;
        while k < b.len() {
            let c = b[k];
            if quote != 0 {
                if c == quote {
                    quote = 0;
                }
            } else if c == b'"' || c == b'\'' {
                quote = c;
            } else if c == b'>' {
                break;
            }
            k += 1;
        }
        if k >= b.len() {
            break;
        }
        let self_closed = k > j && b[k - 1] == b'/';
        let closed_after = input[k + 1..]
            .trim_start()
            .strip_prefix("</")
            .and_then(|rest| rest.strip_prefix(name))
            .is_some_and(|rest| rest.starts_with(|c: char| c == '>' || c.is_ascii_whitespace()));
        if !self_closed && !closed_after {
            out.push_str(&input[last..k]);
            out.push_str("/>");
            last = k + 1;
            changed = true;
        }
        i = k + 1;
    }
    if !changed {
        return None;
    }
    out.push_str(&input[last..]);
    Some(out)
}

fn fragment_of(raw: &str) -> Option<String> {
    let frag = raw.trim().strip_prefix('#')?;
    let frag = percent_decode(frag);
    (!frag.is_empty()).then_some(frag)
}

/// Decodes `%XX` escapes (a URL fragment); invalid UTF-8 is kept escaped.
fn percent_decode(s: &str) -> String {
    if !s.contains('%') {
        return s.to_owned();
    }
    let b = s.as_bytes();
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let (Some(h), Some(l)) = (
                b.get(i + 1).and_then(|&c| hex(c)),
                b.get(i + 2).and_then(|&c| hex(c)),
            )
        {
            out.push(h << 4 | l);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_owned())
}

fn get_href_fragment(dom: &Document, id: NodeId) -> Option<String> {
    get_href(dom, id).and_then(fragment_of)
}

pub(crate) fn parse_units(s: &str) -> Option<Units> {
    match s.trim() {
        "userSpaceOnUse" => Some(Units::UserSpaceOnUse),
        "objectBoundingBox" => Some(Units::ObjectBoundingBox),
        _ => None,
    }
}

fn parse_spread_method(s: &str) -> Option<SpreadMethod> {
    match s.trim() {
        "pad" => Some(SpreadMethod::Pad),
        "reflect" => Some(SpreadMethod::Reflect),
        "repeat" => Some(SpreadMethod::Repeat),
        _ => None,
    }
}

fn resolve_intrinsic_size(
    width_attr: Option<Length>,
    height_attr: Option<Length>,
    view_box: Option<ViewBox>,
) -> (f64, f64) {
    let abs_w = width_attr
        .and_then(Length::as_px)
        .filter(|&v| v.is_finite() && v >= 0.0);
    let abs_h = height_attr
        .and_then(Length::as_px)
        .filter(|&v| v.is_finite() && v >= 0.0);
    let vb_dims = view_box.filter(|vb| vb.width > 0.0 && vb.height > 0.0);

    match (abs_w, abs_h) {
        (Some(w), Some(h)) => (w, h),
        (Some(w), None) => {
            let h = match vb_dims {
                Some(vb) => w * (vb.height / vb.width),
                None => 150.0,
            };
            (w, if h.is_finite() { h } else { 150.0 })
        }
        (None, Some(h)) => {
            let w = match vb_dims {
                Some(vb) => h * (vb.width / vb.height),
                None => 300.0,
            };
            (if w.is_finite() { w } else { 300.0 }, h)
        }
        (None, None) => match vb_dims {
            Some(vb) => (vb.width, vb.height),
            None => (300.0, 150.0),
        },
    }
}

fn dim_to_u32(v: f64) -> u32 {
    if !v.is_finite() || v <= 0.0 {
        0
    } else if v >= f64::from(u32::MAX) {
        u32::MAX
    } else {
        let r = v.round();
        if r < 1.0 { 1 } else { r as u32 }
    }
}

pub(crate) fn parse_number_list(input: &str, max_count: usize) -> Vec<f64> {
    let mut out = Vec::new();
    for tok in input.split(|c: char| c.is_ascii_whitespace() || c == ',') {
        if tok.is_empty() {
            continue;
        }
        if out.len() >= max_count {
            break;
        }
        let Ok(v) = tok.parse::<f64>() else {
            return Vec::new();
        };
        if !v.is_finite() {
            return Vec::new();
        }
        out.push(v);
    }
    out
}

fn decode_utf16(bytes: &[u8], big_endian: bool) -> Result<String, SvgError> {
    if !bytes.len().is_multiple_of(2) {
        return Err(SvgError::InvalidUtf8);
    }
    let iter = bytes.chunks_exact(2).map(|pair| {
        if big_endian {
            u16::from_be_bytes([pair[0], pair[1]])
        } else {
            u16::from_le_bytes([pair[0], pair[1]])
        }
    });
    let mut out = String::new();
    if out.try_reserve(bytes.len() / 2).is_err() {
        return Err(SvgError::OutOfMemory);
    }
    for ch in char::decode_utf16(iter) {
        let c = ch.map_err(|_| SvgError::InvalidUtf8)?;
        out.push(c);
    }
    Ok(out)
}

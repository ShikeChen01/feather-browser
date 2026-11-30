//! # `feather-svg`
//!
//! Pure-Rust, `#![forbid(unsafe_code)]` SVG parser, intrinsic sizing engine, and
//! anti-aliased scaled RGBA rasterizer for the Feather browser engine.
//!
//! Built directly on `feather-xml`, `feather-dom`, and `feather-css` with zero
//! third-party dependencies.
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

pub mod paint;
pub mod path;
pub mod raster;
pub mod transform;

use std::collections::HashMap;
use std::f64::consts::FRAC_1_SQRT_2;
use std::fmt;

use feather_dom::{AttrNamespace, Document, NodeId, NodeKind};
use feather_xml::{ParseOptions, parse_document_with};

pub use paint::{FillRule, Length, LineCap, LineJoin, Rgba, SpreadMethod, Units};
pub use path::{BBox, Path, PathSegment, Point, Subpath};
pub use raster::MAX_RENDER_PIXELS;
pub use transform::Transform;

use paint::{
    Gradient, LinearGradient, LocalStyle, RadialGradient, parse_gradient_stop,
};

/// Maximum SVG nodes stored in a single document arena.
const MAX_SVG_NODES: usize = 500_000;

/// Maximum XML entity expansion bytes permitted during SVG parsing.
const MAX_XML_ENTITY_EXPANSION: usize = 2 * 1024 * 1024;

/// Maximum XML entity nesting depth permitted during SVG parsing.
const MAX_XML_ENTITY_DEPTH: usize = 16;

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

    Transform([
        scale,
        0.0,
        0.0,
        scale,
        tx - vb.x * scale,
        ty - vb.y * scale,
    ])
}

#[derive(Clone, Debug)]
pub(crate) struct SvgNode {
    pub kind: SvgNodeKind,
    pub transform: Transform,
    pub style_idx: u32,
    pub first_child: Option<u32>,
    pub next_sibling: Option<u32>,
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
    Defs,
    ClipPath {
        units: Units,
    },
    Use {
        href: String,
        x: Length,
        y: Length,
        width: Option<Length>,
        height: Option<Length>,
    },
    Shape(ShapeKind),
}

#[derive(Clone, Debug)]
pub(crate) enum ShapeKind {
    Path(Path),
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
    Ellipse {
        cx: Length,
        cy: Length,
        rx: Length,
        ry: Length,
    },
    Line {
        x1: Length,
        y1: Length,
        x2: Length,
        y2: Length,
    },
}

impl ShapeKind {
    pub(crate) fn to_path(&self, viewport: (f64, f64)) -> Path {
        let (vw, vh) = viewport;
        let vdiag = (vw * vw + vh * vh).sqrt() * FRAC_1_SQRT_2;
        match self {
            Self::Path(p) => p.clone(),
            Self::Rect {
                x,
                y,
                width,
                height,
                rx,
                ry,
            } => Path::from_rect(
                x.resolve(vw),
                y.resolve(vh),
                width.resolve(vw),
                height.resolve(vh),
                rx.map(|l| l.resolve(vw)),
                ry.map(|l| l.resolve(vh)),
            ),
            Self::Circle { cx, cy, r } => {
                Path::from_circle(cx.resolve(vw), cy.resolve(vh), r.resolve(vdiag))
            }
            Self::Ellipse { cx, cy, rx, ry } => Path::from_ellipse(
                cx.resolve(vw),
                cy.resolve(vh),
                rx.resolve(vw),
                ry.resolve(vh),
            ),
            Self::Line { x1, y1, x2, y2 } => {
                Path::from_line(x1.resolve(vw), y1.resolve(vh), x2.resolve(vw), y2.resolve(vh))
            }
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
            std::str::from_utf8(bytes).map_err(|_| SvgError::InvalidUtf8)?
        };
        Self::parse_str(text)
    }

    /// Parses an SVG document from a UTF-8 string slice.
    pub fn parse_str(input: &str) -> Result<Self, SvgError> {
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
        let parsed = parse_document_with(input, &opts);
        if let Some(err) = parsed.error {
            return Err(SvgError::Xml(err.to_string()));
        }
        Self::from_dom(&parsed.document)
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

    /// Rasterizes this SVG into a straight-alpha RGBA8 buffer (`width * height * 4` bytes).
    ///
    /// Directly consumable by `feather_gfx::Image::from_rgba(width, height, &rgba)`.
    /// Enforces [`MAX_RENDER_PIXELS`] and fallible allocation so huge or hostile
    /// dimensions never panic or OOM.
    pub fn render_rgba(&self, width: u32, height: u32) -> Result<Vec<u8>, SvgError> {
        raster::render_document(self, width, height)
    }

    #[inline]
    pub(crate) fn style_of(&self, style_idx: u32) -> &LocalStyle {
        self.styles
            .get(style_idx as usize)
            .unwrap_or(&self.styles[0])
    }

    fn from_dom(dom: &Document) -> Result<Self, SvgError> {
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

        let mut nodes: Vec<SvgNode> = Vec::with_capacity(16);
        let mut last_child: Vec<Option<u32>> = Vec::with_capacity(16);
        let mut styles: Vec<LocalStyle> = vec![LocalStyle::default()];
        let mut id_map: HashMap<String, u32> = HashMap::new();
        let mut gradients: HashMap<String, Gradient> = HashMap::new();

        // Explicit heap stack for iterative DOM traversal (handles arbitrary nesting depth).
        let mut stack: Vec<(NodeId, Option<u32>, Rgba)> = vec![(root_el, None, Rgba::BLACK)];
        let mut child_buf: Vec<NodeId> = Vec::new();

        while let Some((dom_id, parent_svg, inherited_color)) = stack.pop() {
            if nodes.len() >= MAX_SVG_NODES {
                break;
            }
            if dom.kind(dom_id) != NodeKind::Element || !is_svg_namespace(dom, dom_id) {
                continue;
            }
            let Some(el_name) = dom.element_name(dom_id) else {
                continue;
            };
            let tag = dom.atom_str(el_name.local);

            // Skip non-graphical metadata/text-only elements.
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
                    | "set"
            ) {
                continue;
            }

            // Parse gradient paint servers into `gradients` map.
            if tag == "linearGradient" {
                if let Some((id, grad)) = parse_linear_gradient(dom, dom_id, inherited_color) {
                    gradients.entry(id).or_insert(Gradient::Linear(grad));
                }
                continue;
            }
            if tag == "radialGradient" {
                if let Some((id, grad)) = parse_radial_gradient(dom, dom_id, inherited_color) {
                    gradients.entry(id).or_insert(Gradient::Radial(grad));
                }
                continue;
            }

            let (kind, is_container) = match tag {
                "svg" => {
                    let x = get_attr(dom, dom_id, "x")
                        .and_then(Length::parse)
                        .unwrap_or(Length::Px(0.0));
                    let y = get_attr(dom, dom_id, "y")
                        .and_then(Length::parse)
                        .unwrap_or(Length::Px(0.0));
                    let width = get_attr(dom, dom_id, "width").and_then(Length::parse);
                    let height = get_attr(dom, dom_id, "height").and_then(Length::parse);
                    let view_box = get_attr(dom, dom_id, "viewBox").and_then(ViewBox::parse);
                    let preserve_aspect_ratio = get_attr(dom, dom_id, "preserveAspectRatio")
                        .and_then(PreserveAspectRatio::parse)
                        .unwrap_or_default();
                    (
                        SvgNodeKind::Viewport {
                            x,
                            y,
                            width,
                            height,
                            view_box,
                            preserve_aspect_ratio,
                            is_symbol: false,
                        },
                        true,
                    )
                }
                "symbol" => {
                    let width = get_attr(dom, dom_id, "width").and_then(Length::parse);
                    let height = get_attr(dom, dom_id, "height").and_then(Length::parse);
                    let view_box = get_attr(dom, dom_id, "viewBox").and_then(ViewBox::parse);
                    let preserve_aspect_ratio = get_attr(dom, dom_id, "preserveAspectRatio")
                        .and_then(PreserveAspectRatio::parse)
                        .unwrap_or_default();
                    (
                        SvgNodeKind::Viewport {
                            x: Length::Px(0.0),
                            y: Length::Px(0.0),
                            width,
                            height,
                            view_box,
                            preserve_aspect_ratio,
                            is_symbol: true,
                        },
                        true,
                    )
                }
                "g" | "a" => (SvgNodeKind::Group, true),
                "defs" => (SvgNodeKind::Defs, true),
                "clipPath" => {
                    let units = get_attr(dom, dom_id, "clipPathUnits")
                        .and_then(parse_units)
                        .unwrap_or(Units::UserSpaceOnUse);
                    (SvgNodeKind::ClipPath { units }, true)
                }
                "use" => {
                    let Some(href) = get_href_fragment(dom, dom_id) else {
                        continue;
                    };
                    let x = get_attr(dom, dom_id, "x")
                        .and_then(Length::parse)
                        .unwrap_or(Length::Px(0.0));
                    let y = get_attr(dom, dom_id, "y")
                        .and_then(Length::parse)
                        .unwrap_or(Length::Px(0.0));
                    let width = get_attr(dom, dom_id, "width").and_then(Length::parse);
                    let height = get_attr(dom, dom_id, "height").and_then(Length::parse);
                    (
                        SvgNodeKind::Use {
                            href,
                            x,
                            y,
                            width,
                            height,
                        },
                        false,
                    )
                }
                "path" => {
                    let d = get_attr(dom, dom_id, "d").unwrap_or("");
                    (SvgNodeKind::Shape(ShapeKind::Path(Path::parse(d))), false)
                }
                "rect" => {
                    let x = get_attr(dom, dom_id, "x")
                        .and_then(Length::parse)
                        .unwrap_or(Length::Px(0.0));
                    let y = get_attr(dom, dom_id, "y")
                        .and_then(Length::parse)
                        .unwrap_or(Length::Px(0.0));
                    let width = get_attr(dom, dom_id, "width")
                        .and_then(Length::parse)
                        .unwrap_or(Length::Px(0.0));
                    let height = get_attr(dom, dom_id, "height")
                        .and_then(Length::parse)
                        .unwrap_or(Length::Px(0.0));
                    let rx = get_attr(dom, dom_id, "rx").and_then(Length::parse);
                    let ry = get_attr(dom, dom_id, "ry").and_then(Length::parse);
                    (
                        SvgNodeKind::Shape(ShapeKind::Rect {
                            x,
                            y,
                            width,
                            height,
                            rx,
                            ry,
                        }),
                        false,
                    )
                }
                "circle" => {
                    let cx = get_attr(dom, dom_id, "cx")
                        .and_then(Length::parse)
                        .unwrap_or(Length::Px(0.0));
                    let cy = get_attr(dom, dom_id, "cy")
                        .and_then(Length::parse)
                        .unwrap_or(Length::Px(0.0));
                    let r = get_attr(dom, dom_id, "r")
                        .and_then(Length::parse)
                        .unwrap_or(Length::Px(0.0));
                    (SvgNodeKind::Shape(ShapeKind::Circle { cx, cy, r }), false)
                }
                "ellipse" => {
                    let cx = get_attr(dom, dom_id, "cx")
                        .and_then(Length::parse)
                        .unwrap_or(Length::Px(0.0));
                    let cy = get_attr(dom, dom_id, "cy")
                        .and_then(Length::parse)
                        .unwrap_or(Length::Px(0.0));
                    let rx = get_attr(dom, dom_id, "rx")
                        .and_then(Length::parse)
                        .unwrap_or(Length::Px(0.0));
                    let ry = get_attr(dom, dom_id, "ry")
                        .and_then(Length::parse)
                        .unwrap_or(Length::Px(0.0));
                    (
                        SvgNodeKind::Shape(ShapeKind::Ellipse { cx, cy, rx, ry }),
                        false,
                    )
                }
                "line" => {
                    let x1 = get_attr(dom, dom_id, "x1")
                        .and_then(Length::parse)
                        .unwrap_or(Length::Px(0.0));
                    let y1 = get_attr(dom, dom_id, "y1")
                        .and_then(Length::parse)
                        .unwrap_or(Length::Px(0.0));
                    let x2 = get_attr(dom, dom_id, "x2")
                        .and_then(Length::parse)
                        .unwrap_or(Length::Px(0.0));
                    let y2 = get_attr(dom, dom_id, "y2")
                        .and_then(Length::parse)
                        .unwrap_or(Length::Px(0.0));
                    (
                        SvgNodeKind::Shape(ShapeKind::Line { x1, y1, x2, y2 }),
                        false,
                    )
                }
                "polyline" => {
                    let pts = get_attr(dom, dom_id, "points").unwrap_or("");
                    (
                        SvgNodeKind::Shape(ShapeKind::Path(Path::from_points(pts, false))),
                        false,
                    )
                }
                "polygon" => {
                    let pts = get_attr(dom, dom_id, "points").unwrap_or("");
                    (
                        SvgNodeKind::Shape(ShapeKind::Path(Path::from_points(pts, true))),
                        false,
                    )
                }
                _ => {
                    // Unknown element: skip quietly.
                    continue;
                }
            };

            let (local_style, transform, elem_id) = parse_element_style_and_attrs(dom, dom_id);
            let next_color = local_style.color.unwrap_or(inherited_color);

            let style_idx = if local_style.is_empty() {
                0
            } else {
                let idx = u32::try_from(styles.len()).unwrap_or(0);
                styles.push(local_style);
                idx
            };

            let Ok(svg_idx) = u32::try_from(nodes.len()) else {
                break;
            };
            nodes.push(SvgNode {
                kind,
                transform,
                style_idx,
                first_child: None,
                next_sibling: None,
            });
            last_child.push(None);

            if let Some(p) = parent_svg {
                if let Some(prev) = last_child[p as usize] {
                    nodes[prev as usize].next_sibling = Some(svg_idx);
                } else {
                    nodes[p as usize].first_child = Some(svg_idx);
                }
                last_child[p as usize] = Some(svg_idx);
            }

            if let Some(id) = elem_id {
                id_map.entry(id).or_insert(svg_idx);
            }

            if is_container {
                child_buf.clear();
                for c in dom.children(dom_id) {
                    if dom.kind(c) == NodeKind::Element {
                        child_buf.push(c);
                    }
                }
                for &c in child_buf.iter().rev() {
                    stack.push((c, Some(svg_idx), next_color));
                }
            }
        }

        Ok(Self {
            nodes,
            styles,
            id_map,
            gradients,
            intrinsic_width,
            intrinsic_height,
            root_view_box,
            root_preserve_aspect_ratio,
        })
    }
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

fn get_href_fragment(dom: &Document, id: NodeId) -> Option<String> {
    // SVG 2: `href` takes precedence over `xlink:href`.
    let raw = get_attr(dom, id, "href").or_else(|| {
        dom.attributes(id)
            .iter()
            .find(|a| a.ns == AttrNamespace::XLink && dom.atom_str(a.name) == "href")
            .map(|a| dom.attr_value(a))
    })?;
    let trimmed = raw.trim();
    let frag = trimmed.strip_prefix('#')?.trim();
    (!frag.is_empty()).then(|| frag.to_owned())
}

fn parse_element_style_and_attrs(
    dom: &Document,
    id: NodeId,
) -> (LocalStyle, Transform, Option<String>) {
    let mut style = LocalStyle::default();
    let mut transform = Transform::IDENTITY;
    let mut elem_id: Option<String> = None;
    let mut inline_style: Option<&str> = None;

    for attr in dom.attributes(id) {
        let name = dom.atom_str(attr.name);
        let val = dom.attr_value(attr);
        if attr.ns == AttrNamespace::Xml && name == "id" {
            if elem_id.is_none() && !val.trim().is_empty() {
                elem_id = Some(val.trim().to_owned());
            }
            continue;
        }
        if attr.ns != AttrNamespace::None {
            continue;
        }
        match name {
            "id" => {
                if !val.trim().is_empty() {
                    elem_id = Some(val.trim().to_owned());
                }
            }
            "transform" => {
                if let Some(tf) = Transform::parse(val) {
                    transform = tf;
                }
            }
            "style" => {
                inline_style = Some(val);
            }
            "fill"
            | "fill-opacity"
            | "fill-rule"
            | "stroke"
            | "stroke-width"
            | "stroke-opacity"
            | "stroke-linecap"
            | "stroke-linejoin"
            | "stroke-miterlimit"
            | "stroke-dasharray"
            | "stroke-dashoffset"
            | "opacity"
            | "color"
            | "display"
            | "visibility"
            | "clip-path"
            | "clip-rule" => {
                style.apply_property(name, val);
            }
            _ => {}
        }
    }

    // Inline `style="..."` takes precedence over presentation attributes.
    if let Some(s) = inline_style {
        style.apply_inline_style(s);
    }

    (style, transform, elem_id)
}

fn parse_linear_gradient(
    dom: &Document,
    id: NodeId,
    inherited_color: Rgba,
) -> Option<(String, LinearGradient)> {
    let grad_id = get_attr(dom, id, "id")?.trim();
    if grad_id.is_empty() {
        return None;
    }
    let (local_style, _, _) = parse_element_style_and_attrs(dom, id);
    let color = local_style.color.unwrap_or(inherited_color);

    let grad = LinearGradient {
        href: get_href_fragment(dom, id),
        x1: get_attr(dom, id, "x1").and_then(Length::parse),
        y1: get_attr(dom, id, "y1").and_then(Length::parse),
        x2: get_attr(dom, id, "x2").and_then(Length::parse),
        y2: get_attr(dom, id, "y2").and_then(Length::parse),
        units: get_attr(dom, id, "gradientUnits").and_then(parse_units),
        spread: get_attr(dom, id, "spreadMethod").and_then(parse_spread_method),
        transform: get_attr(dom, id, "gradientTransform").and_then(Transform::parse),
        stops: parse_gradient_stops(dom, id, color),
    };
    Some((grad_id.to_owned(), grad))
}

fn parse_radial_gradient(
    dom: &Document,
    id: NodeId,
    inherited_color: Rgba,
) -> Option<(String, RadialGradient)> {
    let grad_id = get_attr(dom, id, "id")?.trim();
    if grad_id.is_empty() {
        return None;
    }
    let (local_style, _, _) = parse_element_style_and_attrs(dom, id);
    let color = local_style.color.unwrap_or(inherited_color);

    let grad = RadialGradient {
        href: get_href_fragment(dom, id),
        cx: get_attr(dom, id, "cx").and_then(Length::parse),
        cy: get_attr(dom, id, "cy").and_then(Length::parse),
        r: get_attr(dom, id, "r").and_then(Length::parse),
        fx: get_attr(dom, id, "fx").and_then(Length::parse),
        fy: get_attr(dom, id, "fy").and_then(Length::parse),
        fr: get_attr(dom, id, "fr").and_then(Length::parse),
        units: get_attr(dom, id, "gradientUnits").and_then(parse_units),
        spread: get_attr(dom, id, "spreadMethod").and_then(parse_spread_method),
        transform: get_attr(dom, id, "gradientTransform").and_then(Transform::parse),
        stops: parse_gradient_stops(dom, id, color),
    };
    Some((grad_id.to_owned(), grad))
}

fn parse_gradient_stops(
    dom: &Document,
    grad_id: NodeId,
    inherited_color: Rgba,
) -> Vec<paint::GradientStop> {
    let mut stops = Vec::new();
    for child in dom.children(grad_id) {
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
        let stop = parse_gradient_stop(
            get_attr(dom, child, "offset"),
            get_attr(dom, child, "stop-color"),
            get_attr(dom, child, "stop-opacity"),
            get_attr(dom, child, "style"),
            inherited_color,
        );
        stops.push(stop);
    }
    stops
}

fn parse_units(s: &str) -> Option<Units> {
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

fn parse_number_list(input: &str, max_count: usize) -> Vec<f64> {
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

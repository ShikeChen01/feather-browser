//! From laid-out boxes to a display list, in the painting order of CSS
//! 2.1 Appendix E, with borders drawn per CSS Backgrounds 3 section 4.
//!
//! The list is flat and holds no handle: fonts, pictures and text are
//! numbers into tables the page keeps. Coordinates are page coordinates
//! in CSS pixels and are snapped to device pixels when the list is
//! played ([`crate::Page::paint`]).

use std::cell::RefCell;

use feather_dom::NodeId;
use feather_gfx::{Color, FillRule, FilterOp, GradientStop, MAX_CLIP_CMDS, MAX_FILTER_OPS, PathCmd};
use feather_style::{
    BackgroundAttachment, BackgroundBox, BackgroundImage, BackgroundSize, BasicShape, BorderStyle,
    ClipFillRule, ClipRadius, ColorStop, ComputedStyle, EmptyCells, FilterFunction, Gradient,
    GradientDirection, ImageRendering, ListStyleType, OutlineStyle, Overflow, PointerEvents,
    Position, RadialExtent, RadialShape, RadialSize, Rgba, TextDecorationLine, TransformOp,
    Visibility, ZIndex,
};

use crate::ScrollContainer;
use crate::fonts::NO_IMAGE;
use crate::layout::{Frag, FragKind, Line, frag_flag};
use crate::table::CollapsedEdge;
use crate::tree::{BOTTOM, BoxId, Kind, LEFT, NIL, RIGHT, TOP, Tree, flag};

/// Rounded hit-test box recorded in paint order.
#[derive(Clone, Copy, Debug)]
pub(crate) struct HitRoundedBox {
    pub node: NodeId,
    pub rect: [f32; 4],
    pub radii: [f32; 4],
}

/// One command in the flat hit-test display list, mirroring Appendix E paint
/// order along with clips, scroll containers, sticky boxes, fixed layers, and
/// 2D affine transforms.
#[derive(Clone, Copy, Debug)]
pub(crate) enum HitCmd {
    Box {
        node: NodeId,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    },
    /// Index into `HitList::rounded_boxes`.
    RoundedBox(u32),
    PushClip {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    },
    PopClip,
    /// Index into `HitList::rounded_clips`.
    PushRoundedClip(u32),
    PopRoundedClip,
    /// Index into `HitList::transforms`.
    PushTransform(u32),
    PopTransform,
    FixedBegin,
    FixedEnd,
    ScrollBegin {
        node: NodeId,
        max_x: f32,
        max_y: f32,
    },
    ScrollEnd,
    /// Index into `HitList::stickies`.
    StickyBegin(u32),
    StickyEnd,
}

#[derive(Default)]
pub(crate) struct HitList {
    pub cmds: Vec<HitCmd>,
    pub rounded_boxes: Vec<HitRoundedBox>,
    pub rounded_clips: Vec<RoundedClipCmd>,
    pub transforms: Vec<TransformCmd>,
    pub stickies: Vec<StickyCmd>,
}

impl HitList {
    pub(crate) fn memory_bytes(&self) -> usize {
        self.cmds.capacity() * std::mem::size_of::<HitCmd>()
            + self.rounded_boxes.capacity() * std::mem::size_of::<HitRoundedBox>()
            + self.rounded_clips.capacity() * std::mem::size_of::<RoundedClipCmd>()
            + self.transforms.capacity() * std::mem::size_of::<TransformCmd>()
            + self.stickies.capacity() * std::mem::size_of::<StickyCmd>()
    }
}

/// One drawing command.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Cmd {
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        color: Color,
    },
    /// Index into `DisplayList::rounded_rects`.
    RoundedRect(u32),
    /// Index into the list's borders.
    Border(u32),
    /// Index into the list's tiled pictures.
    Tile(u32),
    /// Index into `DisplayList::linear_gradients`.
    LinearGradient(u32),
    /// Index into `DisplayList::radial_gradients`.
    RadialGradient(u32),
    /// Index into `DisplayList::shadows`.
    BoxShadow(u32),
    Text {
        font: u32,
        start: u32,
        len: u32,
        x: f32,
        baseline: f32,
        color: Color,
    },
    /// Index into `DisplayList::uprights`.
    Upright(u32),
    Image {
        image: u32,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        nearest: bool,
    },
    /// A filled ellipse inside the rectangle.
    Ellipse {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        color: Color,
    },
    PushClip {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    },
    PopClip,
    /// Index into `DisplayList::rounded_clips`.
    PushRoundedClip(u32),
    PopRoundedClip,
    /// Index into `DisplayList::clip_paths`.
    PushClipPath(u32),
    PopClipPath,
    /// Index into `DisplayList::filter_layers`.
    PushFilterLayer(u32),
    PopFilterLayer,
    PushOpacity(f32),
    PopOpacity,
    /// Index into `DisplayList::transforms`.
    PushTransform(u32),
    PopTransform,
    /// What follows stays where it is when the page scrolls (`position:
    /// fixed`), until the matching end. They nest.
    FixedBegin,
    FixedEnd,
    /// Applies a scrollable container's scroll offset until `ScrollEnd`.
    ScrollBegin {
        node: u32,
        max_x: f32,
        max_y: f32,
    },
    ScrollEnd,
    /// Dynamically clamps a `position: sticky` box against the current scroll
    /// offset (index into `DisplayList::stickies`) until `StickyEnd`.
    StickyBegin(u32),
    StickyEnd,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct RoundedRectCmd {
    pub rect: [f32; 4],
    pub radii: [f32; 4],
    pub color: Color,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct RoundedClipCmd {
    pub rect: [f32; 4],
    pub radii: [f32; 4],
}

/// A solid frame with mitred corners: per-side widths and colours.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BorderCmd {
    pub rect: [f32; 4],
    pub radii: [f32; 4],
    /// Top, right, bottom, left.
    pub widths: [f32; 4],
    pub colors: [Color; 4],
}

/// A background picture: copies of a picture laid side by side from an
/// origin, as far as they repeat, shown inside an area.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TileCmd {
    pub image: u32,
    /// What the picture is clipped to: x, y, width, height.
    pub area: [f32; 4],
    /// Rounded clip radii (`[0.0; 4]` for rectangular clip).
    pub radii: [f32; 4],
    /// The top left corner of the copy the position names.
    pub origin: [f32; 2],
    /// The size of one copy.
    pub size: [f32; 2],
    pub repeat_x: bool,
    pub repeat_y: bool,
    /// The area is the whole canvas.
    pub canvas: bool,
    /// `background-attachment: fixed`: the origin stays where it is in
    /// the window when the page scrolls.
    pub fixed: bool,
    /// Nearest-neighbour sampling (`image-rendering: pixelated | crisp-edges`).
    pub nearest: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct LinearGradientCmd {
    pub rect: [f32; 4],
    pub radii: [f32; 4],
    pub start: [f32; 2],
    pub end: [f32; 2],
    pub stops_start: u32,
    pub stops_len: u32,
    pub repeating: bool,
    pub canvas: bool,
    pub fixed: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct RadialGradientCmd {
    pub rect: [f32; 4],
    pub radii: [f32; 4],
    pub center: [f32; 2],
    pub radius: [f32; 2],
    pub stops_start: u32,
    pub stops_len: u32,
    pub repeating: bool,
    pub canvas: bool,
    pub fixed: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct BoxShadowCmd {
    pub rect: [f32; 4],
    pub radii: [f32; 4],
    pub offset: [f32; 2],
    pub blur: f32,
    pub spread: f32,
    pub color: Color,
    pub inset: bool,
}

/// Upright text in a vertical line: one character's glyphs standing in its
/// cell, in their vertical forms where the font has them.
#[derive(Clone, Copy, Debug)]
pub(crate) struct UprightCmd {
    pub font: u32,
    pub start: u32,
    pub len: u32,
    /// The middle of the line, across it.
    pub center: f32,
    /// The top of the character's cell.
    pub top: f32,
    /// The cell's length (one em).
    pub advance: f32,
    /// Where horizontal text centred in the cell has its baseline, below
    /// the cell's top (the font's ascent).
    pub ascent: f32,
    pub color: Color,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct TransformCmd {
    /// Local 2D affine matrix `[a, b, c, d, e, f]` around `origin`.
    pub matrix: [f32; 6],
    /// Transform origin in page coordinates.
    pub origin: [f32; 2],
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct StickyCmd {
    /// Sticky box's normal-flow border box in page coordinates.
    pub box_rect: [f32; 4],
    /// Containing block's content box in page coordinates.
    pub cb_rect: [f32; 4],
    /// Nearest scroll container's DOM node id (`0` = root viewport).
    pub scroll_node: u32,
    /// Scrollport padding box in page coordinates (unused when `scroll_node == 0`).
    pub scrollport: [f32; 4],
    /// Clamped scroll limits for `scroll_node` when `scroll_node != 0`.
    pub max_scroll: [f32; 2],
    pub top: Option<f32>,
    pub bottom: Option<f32>,
    pub left: Option<f32>,
    pub right: Option<f32>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ClipPathCmd {
    pub cmds_start: u32,
    pub cmds_len: u32,
    pub fill_rule: FillRule,
    pub bounds: [f32; 4],
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct FilterLayerCmd {
    pub ops_start: u32,
    pub ops_len: u32,
    pub bounds: [f32; 4],
}

#[derive(Default)]
pub(crate) struct DisplayList {
    pub cmds: Vec<Cmd>,
    pub rounded_rects: Vec<RoundedRectCmd>,
    pub rounded_clips: Vec<RoundedClipCmd>,
    pub clip_paths: Vec<ClipPathCmd>,
    pub clip_path_cmds: Vec<PathCmd>,
    pub filter_layers: Vec<FilterLayerCmd>,
    pub filter_ops: Vec<FilterOp>,
    pub borders: Vec<BorderCmd>,
    pub tiles: Vec<TileCmd>,
    pub linear_gradients: Vec<LinearGradientCmd>,
    pub radial_gradients: Vec<RadialGradientCmd>,
    pub gradient_stops: Vec<GradientStop>,
    pub shadows: Vec<BoxShadowCmd>,
    pub transforms: Vec<TransformCmd>,
    /// Upright characters of vertical text (empty on horizontal pages).
    pub uprights: Vec<UprightCmd>,
    pub stickies: Vec<StickyCmd>,
    /// Where the words of text commands drawn word by word go.
    pub words: crate::words::Words,
}

fn is_nearest_image(style: &ComputedStyle) -> bool {
    matches!(
        style.text.extra.image_rendering,
        ImageRendering::Pixelated | ImageRendering::CrispEdges
    )
}

/// Cubic Bézier control point ratio for a quarter-ellipse arc: `4 * (sqrt(2) - 1) / 3`.
const BEZIER_CIRCLE_KAPPA: f32 = 0.552_284_8;

fn push_ellipse_path(out: &mut Vec<PathCmd>, cx: f32, cy: f32, rx: f32, ry: f32) {
    let kx = rx * BEZIER_CIRCLE_KAPPA;
    let ky = ry * BEZIER_CIRCLE_KAPPA;
    out.push(PathCmd::MoveTo(cx + rx, cy));
    out.push(PathCmd::CubicTo(cx + rx, cy + ky, cx + kx, cy + ry, cx, cy + ry));
    out.push(PathCmd::CubicTo(cx - kx, cy + ry, cx - rx, cy + ky, cx - rx, cy));
    out.push(PathCmd::CubicTo(cx - rx, cy - ky, cx - kx, cy - ry, cx, cy - ry));
    out.push(PathCmd::CubicTo(cx + kx, cy - ry, cx + rx, cy - ky, cx + rx, cy));
    out.push(PathCmd::Close);
}

fn finite_or_zero(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

/// Resolves a CSS `<basic-shape>` against the element's border box `[x, y, w, h]`
/// into `(cmds, fill_rule, bounds)` suitable for `Surface::push_clip_path`.
fn resolve_clip_path(
    shape: &BasicShape,
    border_box: [f32; 4],
) -> Option<(Vec<PathCmd>, FillRule, [f32; 4])> {
    let [x, y, w, h] = border_box;
    if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() || w < 0.0 || h < 0.0 {
        return None;
    }
    let mut cmds = Vec::new();
    match shape {
        BasicShape::Inset {
            top,
            right,
            bottom,
            left,
            round,
        } => {
            let mut t = finite_or_zero(top.resolve(h));
            let mut r = finite_or_zero(right.resolve(w));
            let mut b = finite_or_zero(bottom.resolve(h));
            let mut l = finite_or_zero(left.resolve(w));
            // CSS Shapes 1 §6.1: clamp overlapping horizontal/vertical insets proportionally.
            if l + r > w && l + r > 0.0 {
                let f = w / (l + r);
                l *= f;
                r *= f;
            }
            if t + b > h && t + b > 0.0 {
                let f = h / (t + b);
                t *= f;
                b *= f;
            }
            let ix0 = x + l;
            let iy0 = y + t;
            let ix1 = (x + w - r).max(ix0);
            let iy1 = (y + h - b).max(iy0);
            let iw = ix1 - ix0;
            let ih = iy1 - iy0;
            if let Some(corners) = round {
                let mut rx = corners.each_ref().map(|c| finite_or_zero(c.horizontal.resolve(iw)).max(0.0));
                let mut ry = corners.each_ref().map(|c| finite_or_zero(c.vertical.resolve(ih)).max(0.0));
                if iw > 0.0 && ih > 0.0 {
                    let mut f = 1.0f32;
                    for &(sum, side) in &[
                        (rx[0] + rx[1], iw),
                        (rx[2] + rx[3], iw),
                        (ry[1] + ry[2], ih),
                        (ry[3] + ry[0], ih),
                    ] {
                        if sum > 0.0 {
                            f = f.min(side / sum);
                        }
                    }
                    if f < 1.0 {
                        for v in &mut rx {
                            *v *= f;
                        }
                        for v in &mut ry {
                            *v *= f;
                        }
                    }
                } else {
                    rx = [0.0; 4];
                    ry = [0.0; 4];
                }
                let any_round = rx.iter().chain(ry.iter()).any(|&v| v > 0.0);
                if any_round {
                    let k = 1.0 - BEZIER_CIRCLE_KAPPA;
                    cmds.push(PathCmd::MoveTo(ix0 + rx[0], iy0));
                    cmds.push(PathCmd::LineTo(ix1 - rx[1], iy0));
                    if rx[1] > 0.0 || ry[1] > 0.0 {
                        cmds.push(PathCmd::CubicTo(
                            ix1 - rx[1] * k,
                            iy0,
                            ix1,
                            iy0 + ry[1] * k,
                            ix1,
                            iy0 + ry[1],
                        ));
                    }
                    cmds.push(PathCmd::LineTo(ix1, iy1 - ry[2]));
                    if rx[2] > 0.0 || ry[2] > 0.0 {
                        cmds.push(PathCmd::CubicTo(
                            ix1,
                            iy1 - ry[2] * k,
                            ix1 - rx[2] * k,
                            iy1,
                            ix1 - rx[2],
                            iy1,
                        ));
                    }
                    cmds.push(PathCmd::LineTo(ix0 + rx[3], iy1));
                    if rx[3] > 0.0 || ry[3] > 0.0 {
                        cmds.push(PathCmd::CubicTo(
                            ix0 + rx[3] * k,
                            iy1,
                            ix0,
                            iy1 - ry[3] * k,
                            ix0,
                            iy1 - ry[3],
                        ));
                    }
                    cmds.push(PathCmd::LineTo(ix0, iy0 + ry[0]));
                    if rx[0] > 0.0 || ry[0] > 0.0 {
                        cmds.push(PathCmd::CubicTo(
                            ix0,
                            iy0 + ry[0] * k,
                            ix0 + rx[0] * k,
                            iy0,
                            ix0 + rx[0],
                            iy0,
                        ));
                    }
                    cmds.push(PathCmd::Close);
                } else {
                    cmds.push(PathCmd::MoveTo(ix0, iy0));
                    cmds.push(PathCmd::LineTo(ix1, iy0));
                    cmds.push(PathCmd::LineTo(ix1, iy1));
                    cmds.push(PathCmd::LineTo(ix0, iy1));
                    cmds.push(PathCmd::Close);
                }
            } else {
                cmds.push(PathCmd::MoveTo(ix0, iy0));
                cmds.push(PathCmd::LineTo(ix1, iy0));
                cmds.push(PathCmd::LineTo(ix1, iy1));
                cmds.push(PathCmd::LineTo(ix0, iy1));
                cmds.push(PathCmd::Close);
            }
            Some((cmds, FillRule::NonZero, [ix0, iy0, iw, ih]))
        }
        BasicShape::Circle { radius, cx, cy } => {
            let ox = x + finite_or_zero(cx.resolve(w));
            let oy = y + finite_or_zero(cy.resolve(h));
            let dx_l = (ox - x).abs();
            let dx_r = (x + w - ox).abs();
            let dy_t = (oy - y).abs();
            let dy_b = (y + h - oy).abs();
            let r = match radius {
                ClipRadius::ClosestSide => dx_l.min(dx_r).min(dy_t).min(dy_b),
                ClipRadius::FarthestSide => dx_l.max(dx_r).max(dy_t).max(dy_b),
                ClipRadius::Length(lp) => {
                    let diag = (w * w + h * h).sqrt() / std::f32::consts::SQRT_2;
                    finite_or_zero(lp.resolve(diag)).max(0.0)
                }
            };
            if r > 0.0 && r.is_finite() {
                push_ellipse_path(&mut cmds, ox, oy, r, r);
            }
            Some((cmds, FillRule::NonZero, [ox - r, oy - r, 2.0 * r, 2.0 * r]))
        }
        BasicShape::Ellipse { rx, ry, cx, cy } => {
            let ox = x + finite_or_zero(cx.resolve(w));
            let oy = y + finite_or_zero(cy.resolve(h));
            let rx_val = match rx {
                ClipRadius::ClosestSide => (ox - x).abs().min((x + w - ox).abs()),
                ClipRadius::FarthestSide => (ox - x).abs().max((x + w - ox).abs()),
                ClipRadius::Length(lp) => finite_or_zero(lp.resolve(w)).max(0.0),
            };
            let ry_val = match ry {
                ClipRadius::ClosestSide => (oy - y).abs().min((y + h - oy).abs()),
                ClipRadius::FarthestSide => (oy - y).abs().max((y + h - oy).abs()),
                ClipRadius::Length(lp) => finite_or_zero(lp.resolve(h)).max(0.0),
            };
            if rx_val > 0.0 && ry_val > 0.0 && rx_val.is_finite() && ry_val.is_finite() {
                push_ellipse_path(&mut cmds, ox, oy, rx_val, ry_val);
            }
            Some((
                cmds,
                FillRule::NonZero,
                [ox - rx_val, oy - ry_val, 2.0 * rx_val, 2.0 * ry_val],
            ))
        }
        BasicShape::Polygon { fill_rule, points } => {
            let max_pts = MAX_CLIP_CMDS.saturating_sub(2);
            let count = points.len().min(max_pts);
            if count == 0 {
                return Some((cmds, FillRule::NonZero, [x, y, 0.0, 0.0]));
            }
            let mut min_x = f32::INFINITY;
            let mut min_y = f32::INFINITY;
            let mut max_x = f32::NEG_INFINITY;
            let mut max_y = f32::NEG_INFINITY;
            for (i, (px, py)) in points.iter().take(count).enumerate() {
                let vx = x + finite_or_zero(px.resolve(w));
                let vy = y + finite_or_zero(py.resolve(h));
                min_x = min_x.min(vx);
                min_y = min_y.min(vy);
                max_x = max_x.max(vx);
                max_y = max_y.max(vy);
                if i == 0 {
                    cmds.push(PathCmd::MoveTo(vx, vy));
                } else {
                    cmds.push(PathCmd::LineTo(vx, vy));
                }
            }
            cmds.push(PathCmd::Close);
            let rule = match fill_rule {
                ClipFillRule::NonZero => FillRule::NonZero,
                ClipFillRule::EvenOdd => FillRule::EvenOdd,
            };
            let bounds = if min_x.is_finite() && min_y.is_finite() && max_x >= min_x && max_y >= min_y
            {
                [min_x, min_y, max_x - min_x, max_y - min_y]
            } else {
                [x, y, 0.0, 0.0]
            };
            Some((cmds, rule, bounds))
        }
    }
}

fn resolve_filter_ops(style: &ComputedStyle) -> Vec<FilterOp> {
    let current = style.color();
    style
        .filter()
        .iter()
        .take(MAX_FILTER_OPS)
        .map(|f| match *f {
            FilterFunction::Blur(r) => FilterOp::Blur(r.max(0.0)),
            FilterFunction::Brightness(v) => FilterOp::Brightness(v.max(0.0)),
            FilterFunction::Contrast(v) => FilterOp::Contrast(v.max(0.0)),
            FilterFunction::Grayscale(v) => FilterOp::Grayscale(v.clamp(0.0, 1.0)),
            FilterFunction::HueRotate(d) => FilterOp::HueRotate(d),
            FilterFunction::Invert(v) => FilterOp::Invert(v.clamp(0.0, 1.0)),
            FilterFunction::Opacity(v) => FilterOp::Opacity(v.clamp(0.0, 1.0)),
            FilterFunction::Saturate(v) => FilterOp::Saturate(v.max(0.0)),
            FilterFunction::Sepia(v) => FilterOp::Sepia(v.clamp(0.0, 1.0)),
            FilterFunction::DropShadow {
                dx,
                dy,
                blur,
                color,
            } => FilterOp::DropShadow {
                dx,
                dy,
                blur: blur.max(0.0),
                color: to_color(color.resolve(current)),
            },
        })
        .collect()
}

/// Conservative CSS-pixel expansion `(left, top, right, bottom)` for blur and
/// drop-shadow primitives in a filter chain (used for bounding enclosing groups).
fn filter_halo_margins(ops: &[FilterOp]) -> (f32, f32, f32, f32) {
    let (mut l, mut t, mut r, mut b) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    for op in ops {
        match *op {
            FilterOp::Blur(sigma) => {
                let pad = (sigma.clamp(0.0, feather_gfx::MAX_FILTER_SIGMA) * 3.0).ceil();
                l += pad;
                t += pad;
                r += pad;
                b += pad;
            }
            FilterOp::DropShadow { dx, dy, blur, .. } => {
                let pad = (blur.max(0.0) * 0.5).min(feather_gfx::MAX_FILTER_SIGMA) * 3.0;
                let pad = pad.ceil();
                l += (pad - dx).max(0.0);
                r += (pad + dx).max(0.0);
                t += (pad - dy).max(0.0);
                b += (pad + dy).max(0.0);
            }
            _ => {}
        }
    }
    (l, t, r, b)
}

pub(crate) fn to_color(rgba: Rgba) -> Color {
    Color::rgba(rgba.r, rgba.g, rgba.b, rgba.a)
}

/// Column-vector 2D affine matrix composition `L * R` where `[a, b, c, d, e, f]`
/// maps `(x, y)` to `(a*x + c*y + e, b*x + d*y + f)`.
pub(crate) fn mat_mul(l: [f32; 6], r: [f32; 6]) -> [f32; 6] {
    [
        l[0] * r[0] + l[2] * r[1],
        l[1] * r[0] + l[3] * r[1],
        l[0] * r[2] + l[2] * r[3],
        l[1] * r[2] + l[3] * r[3],
        l[0] * r[4] + l[2] * r[5] + l[4],
        l[1] * r[4] + l[3] * r[5] + l[5],
    ]
}

pub(crate) fn has_radii(r: [f32; 4]) -> bool {
    r[0] > 0.0 || r[1] > 0.0 || r[2] > 0.0 || r[3] > 0.0
}

fn clamp_radii_css(w: f32, h: f32, mut r: [f32; 4]) -> [f32; 4] {
    for v in &mut r {
        *v = if v.is_finite() { v.max(0.0) } else { 0.0 };
    }
    if !w.is_finite() || w <= 0.0 || !h.is_finite() || h <= 0.0 {
        return [0.0; 4];
    }
    let mut f = 1.0f32;
    for &(sum, side) in &[
        (r[0] + r[1], w),
        (r[1] + r[2], h),
        (r[2] + r[3], w),
        (r[3] + r[0], h),
    ] {
        if sum > 0.0 {
            f = f.min(side / sum);
        }
    }
    if f < 1.0 {
        for v in &mut r {
            *v *= f;
        }
    }
    r
}

fn resolve_radii(style: &ComputedStyle, rect: [f32; 4]) -> [f32; 4] {
    if !style.border.has_radius() || rect[2] <= 0.0 || rect[3] <= 0.0 {
        return [0.0; 4];
    }
    let corners = [
        &style.border.top_left_radius,
        &style.border.top_right_radius,
        &style.border.bottom_right_radius,
        &style.border.bottom_left_radius,
    ];
    let mut out = [0.0f32; 4];
    for (slot, c) in out.iter_mut().zip(corners) {
        let rx = c.horizontal.resolve(rect[2]).max(0.0);
        let ry = c.vertical.resolve(rect[3]).max(0.0);
        *slot = if rx > 0.0 && ry > 0.0 && rx.is_finite() && ry.is_finite() {
            rx.min(ry)
        } else {
            0.0
        };
    }
    clamp_radii_css(rect[2], rect[3], out)
}

fn inset_rect(rect: [f32; 4], inset: [f32; 4]) -> [f32; 4] {
    [
        rect[0] + inset[LEFT],
        rect[1] + inset[TOP],
        (rect[2] - inset[LEFT] - inset[RIGHT]).max(0.0),
        (rect[3] - inset[TOP] - inset[BOTTOM]).max(0.0),
    ]
}

fn inset_radii(outer: [f32; 4], inset: [f32; 4]) -> [f32; 4] {
    if !has_radii(outer) {
        return [0.0; 4];
    }
    [
        (outer[0] - inset[LEFT].max(inset[TOP])).max(0.0),
        (outer[1] - inset[RIGHT].max(inset[TOP])).max(0.0),
        (outer[2] - inset[RIGHT].max(inset[BOTTOM])).max(0.0),
        (outer[3] - inset[LEFT].max(inset[BOTTOM])).max(0.0),
    ]
}

fn background_clip_area(
    style: &ComputedStyle,
    rect: [f32; 4],
    bor: [f32; 4],
    pad: [f32; 4],
    outer_radii: [f32; 4],
) -> ([f32; 4], [f32; 4]) {
    match style.background_clip() {
        BackgroundBox::BorderBox => (rect, outer_radii),
        BackgroundBox::PaddingBox => (inset_rect(rect, bor), inset_radii(outer_radii, bor)),
        BackgroundBox::ContentBox => {
            let total = [
                bor[TOP] + pad[TOP],
                bor[RIGHT] + pad[RIGHT],
                bor[BOTTOM] + pad[BOTTOM],
                bor[LEFT] + pad[LEFT],
            ];
            (inset_rect(rect, total), inset_radii(outer_radii, total))
        }
    }
}

fn background_origin_area(
    style: &ComputedStyle,
    rect: [f32; 4],
    bor: [f32; 4],
    pad: [f32; 4],
    viewport: (f32, f32),
    fixed: bool,
) -> [f32; 4] {
    if fixed {
        return [0.0, 0.0, viewport.0, viewport.1];
    }
    match style.background_origin() {
        BackgroundBox::BorderBox => rect,
        BackgroundBox::PaddingBox => inset_rect(rect, bor),
        BackgroundBox::ContentBox => {
            let total = [
                bor[TOP] + pad[TOP],
                bor[RIGHT] + pad[RIGHT],
                bor[BOTTOM] + pad[BOTTOM],
                bor[LEFT] + pad[LEFT],
            ];
            inset_rect(rect, total)
        }
    }
}

fn resolve_transform(style: &ComputedStyle, rect: [f32; 4]) -> Option<TransformCmd> {
    let ops = style.transform().as_slice();
    if ops.is_empty() {
        return None;
    }
    let to = style.transform_origin();
    let ox = rect[0] + to.x.resolve(rect[2]);
    let oy = rect[1] + to.y.resolve(rect[3]);
    if !ox.is_finite() || !oy.is_finite() {
        return None;
    }
    let mut m = [1.0f32, 0.0, 0.0, 1.0, 0.0, 0.0];
    for op in ops {
        let step = match op {
            TransformOp::Translate(x, y) => {
                let tx = x.resolve(rect[2]);
                let ty = y.resolve(rect[3]);
                if !tx.is_finite() || !ty.is_finite() {
                    return None;
                }
                [1.0, 0.0, 0.0, 1.0, tx, ty]
            }
            TransformOp::Scale(sx, sy) => [*sx, 0.0, 0.0, *sy, 0.0, 0.0],
            TransformOp::Rotate(rad) => {
                let (sin, cos) = rad.sin_cos();
                [cos, sin, -sin, cos, 0.0, 0.0]
            }
            TransformOp::Skew(ax, ay) => {
                let tx = ax.tan();
                let ty = ay.tan();
                if !tx.is_finite() || !ty.is_finite() {
                    return None;
                }
                [1.0, ty, tx, 1.0, 0.0, 0.0]
            }
            TransformOp::Matrix(mat) => *mat,
        };
        m = mat_mul(m, step);
    }
    if m.iter().any(|v| !v.is_finite()) {
        return None;
    }
    Some(TransformCmd {
        matrix: m,
        origin: [ox, oy],
    })
}

/// CSS Images 3 §3.4.3 color-stop position fixup.
fn resolve_color_stops(
    stops: &[ColorStop],
    current_color: Rgba,
    axis_len: f32,
    out: &mut Vec<GradientStop>,
) -> (u32, u32) {
    let start = out.len() as u32;
    if stops.is_empty() {
        return (start, 0);
    }
    let mut pos: Vec<Option<f32>> = Vec::with_capacity(stops.len());
    let mut colors: Vec<Color> = Vec::with_capacity(stops.len());
    for stop in stops {
        colors.push(to_color(stop.color.resolve(current_color)));
        let offset = stop.position.as_ref().map(|lp| match lp {
            feather_style::LengthPercentage::Percent(p) => *p / 100.0,
            other => {
                if axis_len > 1e-6 {
                    other.resolve(axis_len) / axis_len
                } else {
                    0.0
                }
            }
        });
        pos.push(offset.filter(|v| v.is_finite()));
    }
    if pos[0].is_none() {
        pos[0] = Some(0.0);
    }
    let last = pos.len() - 1;
    if pos[last].is_none() {
        pos[last] = Some(1.0);
    }
    let mut max_so_far = f32::NEG_INFINITY;
    for v in pos.iter_mut().flatten() {
        if *v < max_so_far {
            *v = max_so_far;
        } else {
            max_so_far = *v;
        }
    }
    // Evenly space any omitted stops between their bounding explicit stops.
    let mut i = 0usize;
    while i < pos.len() {
        if pos[i].is_some() {
            i += 1;
            continue;
        }
        let prev_idx = i.saturating_sub(1);
        let prev_val = pos[prev_idx].unwrap_or(0.0);
        let mut next_idx = i + 1;
        while next_idx < pos.len() && pos[next_idx].is_none() {
            next_idx += 1;
        }
        let next_val = pos.get(next_idx).copied().flatten().unwrap_or(1.0);
        let span = (next_idx - prev_idx) as f32;
        for (step, slot) in pos[i..next_idx].iter_mut().enumerate() {
            *slot = Some(prev_val + (next_val - prev_val) * (step + 1) as f32 / span);
        }
        i = next_idx;
    }
    for (offset, color) in pos.into_iter().zip(colors) {
        out.push(GradientStop::new(offset.unwrap_or(0.0), color));
    }
    let len = out.len() as u32 - start;
    (start, len)
}

/// Makes box positions absolute (page coordinates), then those of lines
/// and fragments, and gives every inline box the rectangle around its
/// fragments. Walks without recursion.
pub(crate) fn absolutize(tree: &mut Tree, lines: &mut [Line], frags: &mut [Frag]) {
    if tree.boxes.is_empty() {
        return;
    }
    // For each box, the nearest ancestor that is not an inline box (kept
    // here so that deep nesting of inline boxes is not walked again and
    // again).
    let mut offset_parent: Vec<BoxId> = vec![NIL; tree.boxes.len()];
    let mut at: BoxId = 0;
    loop {
        // Visit `at`: its offset parent is already absolute.
        let (kind, placed) = {
            let b = &tree.boxes[at as usize];
            (b.kind, b.has(flag::PLACED))
        };
        {
            let parent = tree.boxes[at as usize].parent;
            if parent != NIL {
                offset_parent[at as usize] = if tree.boxes[parent as usize].kind == Kind::Inline {
                    offset_parent[parent as usize]
                } else {
                    parent
                };
            }
        }
        if at != 0 && kind != Kind::Inline && kind != Kind::Text && placed {
            let parent = offset_parent[at as usize];
            if parent != NIL {
                let (px, py) = {
                    let p = &tree.boxes[parent as usize];
                    (p.x, p.y)
                };
                let b = &mut tree.boxes[at as usize];
                b.x += px;
                b.y += py;
            }
        }
        if tree.boxes[at as usize].has(flag::INLINE_KIDS) && placed {
            let (bx, by, (start, count)) = {
                let b = &tree.boxes[at as usize];
                (b.x, b.y, b.lines)
            };
            for line in &mut lines[start as usize..(start + count) as usize] {
                line.x += bx;
                line.y += by;
                line.baseline += by;
                for frag in &mut frags[line.first as usize..(line.first + line.count) as usize] {
                    frag.x += bx;
                    frag.y += by;
                    // A vertical line's baseline is an x coordinate.
                    frag.baseline += if frag.flags & frag_flag::VERTICAL != 0 {
                        bx
                    } else {
                        by
                    };
                    crate::words::shift(&mut tree.joins, frag, bx);
                }
            }
        }
        // Next in document order. Boxes that were never placed keep
        // their subtree out.
        let b = &tree.boxes[at as usize];
        let descend = b.first_child != NIL && (placed || kind == Kind::Inline);
        if descend {
            at = b.first_child;
            continue;
        }
        let mut up = at;
        loop {
            if up == 0 {
                finish_inline_boxes(tree, frags);
                return;
            }
            let b = &tree.boxes[up as usize];
            if b.next != NIL {
                at = b.next;
                break;
            }
            if b.parent == NIL {
                finish_inline_boxes(tree, frags);
                return;
            }
            up = b.parent;
        }
    }
}

/// The rectangle of an inline box: the smallest around its fragments.
/// Atomic boxes and markers were positioned through their own records;
/// their fragments are brought in line with them.
fn finish_inline_boxes(tree: &mut Tree, frags: &mut [Frag]) {
    let mut seen = vec![false; tree.boxes.len()];
    for frag in frags.iter() {
        if frag.kind == FragKind::Box
            && frag.flags & frag_flag::PHANTOM != 0
            && let Some(b) = tree.boxes.get_mut(frag.box_id as usize)
        {
            // Placed again below if it has a piece on a real line.
            b.flags &= !flag::PLACED;
        }
    }
    for frag in frags.iter_mut() {
        let index = frag.box_id as usize;
        match frag.kind {
            FragKind::Box if frag.flags & frag_flag::PHANTOM != 0 => {}
            FragKind::Box | FragKind::Text => {
                let b = &mut tree.boxes[index];
                if !seen[index] {
                    seen[index] = true;
                    b.x = frag.x;
                    b.y = frag.y;
                    b.w = frag.w;
                    b.h = frag.h;
                    b.flags |= flag::PLACED;
                    // Text: the range of the page's text it shows.
                    // Inline box: the number of its pieces.
                    b.lines = if frag.kind == FragKind::Text {
                        (frag.start, frag.start + frag.len)
                    } else {
                        (1, 0)
                    };
                } else {
                    if frag.kind == FragKind::Text {
                        b.lines.0 = b.lines.0.min(frag.start);
                        b.lines.1 = b.lines.1.max(frag.start + frag.len);
                    } else {
                        b.lines.0 += 1;
                    }
                    let x0 = b.x.min(frag.x);
                    let y0 = b.y.min(frag.y);
                    let x1 = (b.x + b.w).max(frag.x + frag.w);
                    let y1 = (b.y + b.h).max(frag.y + frag.h);
                    b.x = x0;
                    b.y = y0;
                    b.w = x1 - x0;
                    b.h = y1 - y0;
                }
            }
            FragKind::Atomic | FragKind::Marker => {
                let b = &tree.boxes[index];
                frag.x = b.x;
                frag.y = b.y;
            }
        }
    }
}

struct Lists {
    negative: Vec<(i32, BoxId)>,
    zero: Vec<BoxId>,
    positive: Vec<(i32, BoxId)>,
}

/// A rectangle as left, top, right, bottom.
type Edge4 = [f32; 4];

fn intersect(a: Option<Edge4>, b: Edge4) -> Option<Edge4> {
    Some(match a {
        None => b,
        Some(a) => {
            let left = a[0].max(b[0]);
            let top = a[1].max(b[1]);
            let right = a[2].min(b[2]).max(left);
            let bottom = a[3].min(b[3]).max(top);
            [left, top, right, bottom]
        }
    })
}

#[derive(Clone, Copy)]
enum ChainItem {
    Clip(Edge4),
    RoundedClip { rect: [f32; 4], radii: [f32; 4] },
    Scroll { node: NodeId, max_x: f32, max_y: f32 },
}

#[derive(Clone, Copy)]
enum PopOp {
    Clip,
    RoundedClip,
    Scroll,
}

#[derive(Clone, Copy)]
struct ClipMark {
    list: usize,
    hit: usize,
}

enum ChainMark {
    None,
    SingleClip(ClipMark),
    Many {
        list_cmds_start: usize,
        list_cmds_after: usize,
        list_rc_start: usize,
        hit_cmds_start: usize,
        hit_cmds_after: usize,
        hit_rc_start: usize,
        pops: Vec<PopOp>,
    },
}

struct ScopeMark {
    list_cmds_start: usize,
    list_cmds_after: usize,
    list_rc_start: usize,
    hit_cmds_start: usize,
    hit_cmds_after: usize,
    hit_rc_start: usize,
    clip: Option<PopOp>,
    has_scroll: bool,
}

pub(crate) struct Painter<'a> {
    t: &'a Tree,
    lines: &'a [Line],
    frags: &'a [Frag],
    edges: &'a [CollapsedEdge],
    pub list: DisplayList,
    pub hit: HitList,
    pub scroll_containers: Vec<ScrollContainer>,
    /// Per-box scroll info `(node_id, max_x, max_y)` for scrollable boxes.
    scroll_info: Vec<Option<(NodeId, f32, f32)>>,
    /// The box whose background was given to the canvas (14.2).
    pub canvas_box: BoxId,
    /// The box whose `overflow` was given to the viewport (11.1.1).
    pub viewport_overflow_box: BoxId,
    /// What walks up the tree found, kept for boxes deep in inline
    /// boxes (made the first time a walk is long): see [`Memo`].
    memo: RefCell<Memo>,
    /// The fragments of the lines of one block that belong to positioned
    /// inline boxes, by owner, then in painting order.
    owned: Option<(BoxId, Vec<(BoxId, u32)>)>,
}

/// The walks up the tree that a page of 10,000 nested inline boxes would
/// make once per fragment (each as long as the nesting is deep), made
/// once per box. Empty until a walk takes more than `SHORT_WALK` steps.
#[derive(Default)]
struct Memo {
    /// By box: what `Painter::inline_above` gives for it, `UNKNOWN` until
    /// found.
    inline_above: Vec<BoxId>,
    /// By box: where the decorations of a walk from it are in
    /// `decoration_sets`, `UNKNOWN` until found.
    decorations: Vec<u32>,
    decoration_sets: Vec<[(bool, Rgba); 3]>,
    /// A walk's boxes, kept to be reused.
    path: Vec<BoxId>,
    /// By box that adds nothing to a containing-block chain: the first
    /// box after it on its chain that does, or ends the chain (see
    /// `Painter::chain_skip`), `UNKNOWN` until found.
    chain_skip: Vec<BoxId>,
    /// By box: its depth in the box tree, `UNKNOWN` until found.
    depth: Vec<u32>,
}

const UNKNOWN: u32 = u32::MAX - 1;

/// Steps a walk up the tree takes before it asks [`Memo`].
const SHORT_WALK: usize = 32;

impl<'a> Painter<'a> {
    pub(crate) fn new(
        tree: &'a Tree,
        lines: &'a [Line],
        frags: &'a [Frag],
        edges: &'a [CollapsedEdge],
    ) -> Painter<'a> {
        Painter {
            t: tree,
            lines,
            frags,
            edges,
            list: DisplayList::default(),
            hit: HitList::default(),
            scroll_containers: Vec::new(),
            scroll_info: vec![None; tree.boxes.len()],
            canvas_box: NIL,
            viewport_overflow_box: NIL,
            memo: RefCell::new(Memo::default()),
            owned: None,
        }
    }

    /// The root element's box, if it has one.
    pub(crate) fn root(&self) -> BoxId {
        let mut child = self.t.boxes.first().map_or(NIL, |b| b.first_child);
        while child != NIL {
            let b = &self.t.boxes[child as usize];
            if b.has(flag::ROOT) {
                return child;
            }
            child = b.next;
        }
        NIL
    }

    /// The `body` box of an HTML document.
    fn body(&self, root: BoxId) -> BoxId {
        let mut stack = vec![self.t.boxes[root as usize].first_child];
        while let Some(mut child) = stack.pop() {
            while child != NIL {
                let b = &self.t.boxes[child as usize];
                if b.has(flag::BODY) {
                    return child;
                }
                if b.first_child != NIL
                    && (b.kind == Kind::TableWrapper
                        || b.kind == Kind::Table
                        || (b.has(flag::ANON)
                            && matches!(b.kind, Kind::RowGroup | Kind::Row | Kind::Cell)))
                {
                    stack.push(b.first_child);
                }
                child = b.next;
            }
        }
        NIL
    }

    /// 14.2: the canvas takes the background of the root element, or of
    /// `body` when the root has none. Returns the box and its colour.
    pub(crate) fn find_canvas(&mut self) -> Color {
        let root = self.root();
        if root == NIL {
            return Color::TRANSPARENT;
        }
        let has_background = |style: &ComputedStyle| {
            style.background_color().a > 0
                || !matches!(style.paint.background_image, BackgroundImage::None)
        };
        let mut from = root;
        if !has_background(self.t.style(root)) {
            let body = self.body(root);
            if body != NIL && has_background(self.t.style(body)) {
                from = body;
            }
        }
        self.canvas_box = from;
        // 11.1.1: likewise the viewport takes `overflow` from the root,
        // or from `body` when the root's is `visible`.
        let clips = |style: &ComputedStyle| {
            style.layout.overflow_x != Overflow::Visible
                || style.layout.overflow_y != Overflow::Visible
        };
        self.viewport_overflow_box = if clips(self.t.style(root)) {
            root
        } else {
            let body = self.body(root);
            if body != NIL && clips(self.t.style(body)) {
                body
            } else {
                NIL
            }
        };
        to_color(self.t.style(from).background_color())
    }

    /// Discovers scrollable containers (`overflow: scroll` / `auto`) and
    /// computes their scrollport and scrollable content dimensions.
    fn collect_scroll_containers(&mut self) {
        self.scroll_containers.clear();
        self.scroll_info.clear();
        self.scroll_info.resize(self.t.boxes.len(), None);
        for id in 1..self.t.boxes.len() as u32 {
            if id == self.viewport_overflow_box {
                continue;
            }
            let b = &self.t.boxes[id as usize];
            let Some(node) = b.node else {
                continue;
            };
            if !b.has(flag::PLACED)
                || b.has(flag::DEAD | flag::ANON | flag::BEFORE | flag::AFTER)
                || !matches!(
                    b.kind,
                    Kind::Block | Kind::Flex | Kind::Grid | Kind::Cell | Kind::Caption
                )
            {
                continue;
            }
            let style = self.t.style(id);
            let scroll_x = matches!(style.layout.overflow_x, Overflow::Scroll | Overflow::Auto);
            let scroll_y = matches!(style.layout.overflow_y, Overflow::Scroll | Overflow::Auto);
            if !scroll_x && !scroll_y {
                continue;
            }
            let vx = b.x + b.bor[LEFT];
            let vy = b.y + b.bor[TOP];
            let vw = (b.w - b.bor[LEFT] - b.bor[RIGHT]).max(0.0);
            let vh = (b.h - b.bor[TOP] - b.bor[BOTTOM]).max(0.0);
            let viewport = [vx, vy, vw, vh];

            let mut inner_right = vx;
            let mut inner_bottom = vy;
            let mut stack: Vec<BoxId> = Vec::new();
            let mut child = b.first_child;
            while child != NIL {
                stack.push(child);
                child = self.t.boxes[child as usize].next;
            }
            let mut guard = self.t.boxes.len().saturating_add(1);
            while let Some(cid) = stack.pop() {
                if guard == 0 {
                    break;
                }
                guard -= 1;
                let c = &self.t.boxes[cid as usize];
                if c.has(flag::DEAD) {
                    continue;
                }
                if c.has(flag::FIXED) {
                    let cb = self.fixed_cb(cid);
                    if cb == 0 || !self.is_inside_or_eq(cb, id) {
                        continue;
                    }
                } else if c.has(flag::ABS) {
                    let cb = self.abs_cb(cid);
                    if cb == 0 || !self.is_inside_or_eq(cb, id) {
                        continue;
                    }
                }
                if c.has(flag::PLACED) {
                    let cr = c.x + c.w;
                    let cb = c.y + c.h;
                    if cr.is_finite() {
                        inner_right = inner_right.max(cr);
                    }
                    if cb.is_finite() {
                        inner_bottom = inner_bottom.max(cb);
                    }
                    if self.overflow_clip(cid).is_some() {
                        continue;
                    }
                    let mut gc = c.first_child;
                    while gc != NIL {
                        stack.push(gc);
                        gc = self.t.boxes[gc as usize].next;
                    }
                } else if c.kind == Kind::Inline {
                    let mut gc = c.first_child;
                    while gc != NIL {
                        stack.push(gc);
                        gc = self.t.boxes[gc as usize].next;
                    }
                }
            }

            let raw_w = if inner_right > vx {
                (inner_right - vx + b.pad[RIGHT]).max(vw)
            } else {
                vw
            };
            let raw_h = if inner_bottom > vy {
                (inner_bottom - vy + b.pad[BOTTOM]).max(vh)
            } else {
                vh
            };
            let content_w = if raw_w.is_finite() { raw_w } else { vw };
            let content_h = if raw_h.is_finite() { raw_h } else { vh };
            let max_x = if scroll_x {
                (content_w - vw).max(0.0)
            } else {
                0.0
            };
            let max_y = if scroll_y {
                (content_h - vh).max(0.0)
            } else {
                0.0
            };
            self.scroll_info[id as usize] = Some((node, max_x, max_y));
            if !self.scroll_containers.iter().any(|sc| sc.node == node) {
                self.scroll_containers.push(ScrollContainer {
                    node,
                    viewport,
                    content_size: (content_w, content_h),
                });
            }
        }
    }

    pub(crate) fn run(&mut self) {
        let root = self.root();
        if root == NIL || !self.t.boxes[root as usize].has(flag::PLACED) {
            return;
        }
        self.collect_scroll_containers();
        if self.canvas_box != NIL {
            // 14.2: the canvas shows the picture over its whole area,
            // positioned as for the root element.
            let r = &self.t.boxes[root as usize];
            self.background_image(self.canvas_box, [r.x, r.y, r.w, r.h], r.bor, r.pad, true);
        }
        self.stacking_context(root, NIL);
        let font_sizes: Vec<f32> = self.t.fonts.iter().map(|font| font.size).collect();
        // Sorted, so that the widths of lines of text can be looked up.
        self.list.words.finish();
        bound_opacity_groups(&mut self.list, &font_sizes);
    }

    // ----- stacking contexts (Appendix E) -----

    fn positioned(&self, id: BoxId) -> bool {
        self.t.boxes[id as usize].has(flag::REL | flag::ABS | flag::FIXED)
    }

    fn has_transform(&self, id: BoxId) -> bool {
        let b = &self.t.boxes[id as usize];
        b.kind != Kind::Inline
            && b.kind != Kind::Table
            && !b.has(flag::ANON)
            && !self.t.style(id).transform().is_none()
    }

    fn has_opacity(&self, id: BoxId) -> bool {
        let b = &self.t.boxes[id as usize];
        b.kind != Kind::Table && !b.has(flag::ANON) && self.t.style(id).paint.opacity < 1.0
    }

    fn has_clip_path(&self, id: BoxId) -> bool {
        let b = &self.t.boxes[id as usize];
        b.kind != Kind::Table && !b.has(flag::ANON) && !self.t.style(id).clip_path().is_none()
    }

    fn has_filter(&self, id: BoxId) -> bool {
        let b = &self.t.boxes[id as usize];
        b.kind != Kind::Table && !b.has(flag::ANON) && !self.t.style(id).filter().is_none()
    }

    fn is_sticky(&self, id: BoxId) -> bool {
        let b = &self.t.boxes[id as usize];
        b.kind != Kind::Table
            && !b.has(flag::ANON)
            && self.t.style(id).layout.position == Position::Sticky
    }

    fn creates_stacking_context(&self, id: BoxId) -> bool {
        self.z_index(id).is_some()
            || self.has_opacity(id)
            || self.has_transform(id)
            || self.has_clip_path(id)
            || self.has_filter(id)
            || self.is_sticky(id)
    }

    fn is_layered(&self, id: BoxId) -> bool {
        self.positioned(id) || self.creates_stacking_context(id)
    }

    fn is_inside_or_eq(&self, node: BoxId, ancestor: BoxId) -> bool {
        let mut at = node;
        let mut guard = self.t.boxes.len() + 1;
        while at != NIL && guard > 0 {
            if at == ancestor {
                return true;
            }
            if at == 0 {
                return false;
            }
            at = self.t.boxes[at as usize].parent;
            guard -= 1;
        }
        false
    }

    fn fixed_cb(&self, id: BoxId) -> BoxId {
        let mut at = self.t.boxes[id as usize].parent;
        let mut guard = self.t.boxes.len();
        while at != NIL && guard > 0 {
            if self.has_transform(at)
                || (self.has_filter(at) && !self.t.boxes[at as usize].has(flag::ROOT))
            {
                return at;
            }
            at = self.t.boxes[at as usize].parent;
            guard -= 1;
        }
        0
    }

    fn abs_cb(&self, id: BoxId) -> BoxId {
        let mut at = self.t.boxes[id as usize].parent;
        let mut guard = self.t.boxes.len();
        while at != NIL && guard > 0 {
            if self.positioned(at)
                || self.has_transform(at)
                || (self.has_filter(at) && !self.t.boxes[at as usize].has(flag::ROOT))
            {
                return at;
            }
            at = self.t.boxes[at as usize].parent;
            guard -= 1;
        }
        0
    }

    fn is_flex_or_grid_item(&self, id: BoxId) -> bool {
        let b = &self.t.boxes[id as usize];
        if b.has(flag::ABS | flag::FIXED) || b.parent == NIL {
            return false;
        }
        matches!(self.t.boxes[b.parent as usize].kind, Kind::Flex | Kind::Grid)
    }

    fn z_index(&self, id: BoxId) -> Option<i32> {
        if !self.positioned(id) && !self.is_flex_or_grid_item(id) {
            return None;
        }
        match self.t.style(id).layout.z_index {
            ZIndex::Auto => {
                if self.t.boxes[id as usize].has(flag::FIXED) {
                    Some(0)
                } else {
                    None
                }
            }
            ZIndex::Index(index) => Some(index),
        }
    }

    /// Children of a flex container in CSS `order`-modified document order.
    fn flex_children_ordered(&self, id: BoxId) -> Vec<BoxId> {
        let mut kids = Vec::new();
        let mut child = self.t.boxes[id as usize].first_child;
        while child != NIL {
            kids.push(child);
            child = self.t.boxes[child as usize].next;
        }
        kids.sort_by_key(|&c| {
            if self.t.boxes[c as usize].has(flag::ABS | flag::FIXED) {
                0
            } else {
                self.t.style(c).flex.order
            }
        });
        kids
    }

    /// The positioned descendants and stacking-context roots inside `root`
    /// that are painted by its stacking context.
    fn collect(&self, root: BoxId) -> Lists {
        let mut lists = Lists {
            negative: Vec::new(),
            zero: Vec::new(),
            positive: Vec::new(),
        };
        let mut stack: Vec<BoxId> = Vec::new();
        let push_children = |this: &Self, parent: BoxId, stack: &mut Vec<BoxId>| {
            let p = &this.t.boxes[parent as usize];
            if p.first_child == NIL {
                return;
            }
            if matches!(p.kind, Kind::Flex | Kind::Grid) {
                let kids = this.flex_children_ordered(parent);
                stack.extend(kids.into_iter().rev());
            } else {
                let mut child = p.last_child;
                while child != NIL {
                    stack.push(child);
                    child = this.t.boxes[child as usize].prev;
                }
            }
        };
        push_children(self, root, &mut stack);
        let mut guard = self.t.boxes.len().saturating_add(1);
        while let Some(at) = stack.pop() {
            if guard == 0 {
                break;
            }
            guard -= 1;
            let b = &self.t.boxes[at as usize];
            if b.has(flag::DEAD) {
                continue;
            }
            let mut descend = b.first_child != NIL;
            let z = self.z_index(at);
            let sc = self.creates_stacking_context(at);
            if self.positioned(at) || sc {
                match z {
                    None if sc => {
                        descend = false;
                        lists.zero.push(at);
                    }
                    None => lists.zero.push(at),
                    Some(index) => {
                        descend = false;
                        match index {
                            0 => lists.zero.push(at),
                            index if index < 0 => lists.negative.push((index, at)),
                            index => lists.positive.push((index, at)),
                        }
                    }
                }
            }
            if descend {
                push_children(self, at, &mut stack);
            }
        }
        lists.negative.sort_by_key(|entry| entry.0);
        lists.positive.sort_by_key(|entry| entry.0);
        lists
    }

    fn sticky_cmd(&self, id: BoxId) -> Option<StickyCmd> {
        if !self.is_sticky(id) {
            return None;
        }
        let b = &self.t.boxes[id as usize];
        let style = self.t.style(id);

        // Nearest scroll-container ancestor (overflow hidden/scroll/auto).
        let mut scroll_node = 0u32;
        let mut scrollport = [0.0, 0.0, self.t.viewport.0, self.t.viewport.1];
        let mut max_scroll = [0.0f32; 2];
        let mut at = b.parent;
        let mut guard = self.t.boxes.len();
        while at != NIL && at != 0 && guard > 0 {
            guard -= 1;
            if at != self.viewport_overflow_box
                && let Some(clip) = self.overflow_clip(at)
            {
                let st = self.t.style(at);
                let is_scroll_container = matches!(
                    st.layout.overflow_x,
                    Overflow::Hidden | Overflow::Scroll | Overflow::Auto
                ) || matches!(
                    st.layout.overflow_y,
                    Overflow::Hidden | Overflow::Scroll | Overflow::Auto
                );
                if is_scroll_container {
                    scrollport = [
                        clip[0],
                        clip[1],
                        (clip[2] - clip[0]).max(0.0),
                        (clip[3] - clip[1]).max(0.0),
                    ];
                    if let Some((node, mx, my)) =
                        self.scroll_info.get(at as usize).copied().flatten()
                    {
                        scroll_node = node.get();
                        max_scroll = [mx, my];
                    } else {
                        // `overflow: hidden` scrollport: cannot be scrolled.
                        scroll_node = u32::MAX;
                        max_scroll = [0.0, 0.0];
                    }
                    break;
                }
            }
            at = self.t.boxes[at as usize].parent;
        }

        let top = style.layout.top.resolve(scrollport[3]).filter(|v| v.is_finite());
        let bottom = style
            .layout
            .bottom
            .resolve(scrollport[3])
            .filter(|v| v.is_finite());
        let left = style
            .layout
            .left
            .resolve(scrollport[2])
            .filter(|v| v.is_finite());
        let right = style
            .layout
            .right
            .resolve(scrollport[2])
            .filter(|v| v.is_finite());
        if top.is_none() && bottom.is_none() && left.is_none() && right.is_none() {
            return None;
        }

        // Containing block is the nearest non-inline ancestor's content box.
        let mut cb = b.parent;
        let mut cb_guard = self.t.boxes.len();
        while cb != NIL && self.t.boxes[cb as usize].kind == Kind::Inline && cb_guard > 0 {
            cb = self.t.boxes[cb as usize].parent;
            cb_guard -= 1;
        }
        let (cb_x, cb_y, cb_w, cb_h) = if cb == NIL || cb == 0 {
            (0.0, 0.0, self.t.viewport.0, self.t.viewport.1)
        } else {
            let p = &self.t.boxes[cb as usize];
            (
                p.x + p.inset(LEFT),
                p.y + p.inset(TOP),
                p.content_w(),
                p.content_h(),
            )
        };
        let cb_left = cb_x + b.margin[LEFT].max(0.0);
        let cb_top = cb_y + b.margin[TOP].max(0.0);
        let cb_right = (cb_x + cb_w - b.margin[RIGHT].max(0.0)).max(cb_left);
        let cb_bottom = (cb_y + cb_h - b.margin[BOTTOM].max(0.0)).max(cb_top);

        Some(StickyCmd {
            box_rect: [b.x, b.y, b.w, b.h],
            cb_rect: [cb_left, cb_top, cb_right - cb_left, cb_bottom - cb_top],
            scroll_node,
            scrollport,
            max_scroll,
            top,
            bottom,
            left,
            right,
        })
    }

    fn stacking_context(&mut self, id: BoxId, stop_at: BoxId) {
        if !self.usable(id) {
            return;
        }
        let sticky = self.sticky_cmd(id);
        let transform = if self.has_transform(id) {
            let b = &self.t.boxes[id as usize];
            resolve_transform(self.t.style(id), [b.x, b.y, b.w, b.h])
        } else {
            None
        };
        let clip_path = if self.has_clip_path(id) {
            let b = &self.t.boxes[id as usize];
            self.t
                .style(id)
                .clip_path()
                .shape()
                .and_then(|shape| resolve_clip_path(shape, [b.x, b.y, b.w, b.h]))
        } else {
            None
        };
        let filter = if self.has_filter(id) {
            let ops = resolve_filter_ops(self.t.style(id));
            if ops.is_empty() {
                None
            } else {
                let b = &self.t.boxes[id as usize];
                Some((ops, [b.x, b.y, b.w, b.h]))
            }
        } else {
            None
        };
        let opacity = if self.has_opacity(id) {
            Some(self.t.style(id).paint.opacity.clamp(0.0, 1.0))
        } else {
            None
        };
        let wrapped = sticky.is_some()
            || transform.is_some()
            || clip_path.is_some()
            || filter.is_some()
            || opacity.is_some();

        let lists = self.collect(id);
        let (chain, fixed) = self.chain_until(id, stop_at);
        if wrapped {
            if fixed {
                self.list.cmds.push(Cmd::FixedBegin);
                self.hit.cmds.push(HitCmd::FixedBegin);
            }
            let outer_mark = self.push_chain(&chain);
            if let Some(st) = sticky {
                let idx = self.list.stickies.len() as u32;
                self.list.stickies.push(st);
                self.list.cmds.push(Cmd::StickyBegin(idx));
                let hit_idx = self.hit.stickies.len() as u32;
                self.hit.stickies.push(st);
                self.hit.cmds.push(HitCmd::StickyBegin(hit_idx));
            }
            if let Some(tx) = transform {
                let idx = self.list.transforms.len() as u32;
                self.list.transforms.push(tx);
                self.list.cmds.push(Cmd::PushTransform(idx));
                let hit_idx = self.hit.transforms.len() as u32;
                self.hit.transforms.push(tx);
                self.hit.cmds.push(HitCmd::PushTransform(hit_idx));
            }
            let has_clip_path = clip_path.is_some();
            if let Some((cmds, fill_rule, bounds)) = clip_path {
                let cmds_start = self.list.clip_path_cmds.len() as u32;
                let cmds_len = cmds.len() as u32;
                self.list.clip_path_cmds.extend(cmds);
                let idx = self.list.clip_paths.len() as u32;
                self.list.clip_paths.push(ClipPathCmd {
                    cmds_start,
                    cmds_len,
                    fill_rule,
                    bounds,
                });
                self.list.cmds.push(Cmd::PushClipPath(idx));
            }
            let has_filter = filter.is_some();
            if let Some((ops, bounds)) = filter {
                let ops_start = self.list.filter_ops.len() as u32;
                let ops_len = ops.len() as u32;
                self.list.filter_ops.extend(ops);
                let idx = self.list.filter_layers.len() as u32;
                self.list.filter_layers.push(FilterLayerCmd {
                    ops_start,
                    ops_len,
                    bounds,
                });
                self.list.cmds.push(Cmd::PushFilterLayer(idx));
            }
            if let Some(op) = opacity {
                self.list.cmds.push(Cmd::PushOpacity(op));
            }
            self.own_decor(id);
            for &(_, child) in &lists.negative {
                self.stacking_context(child, id);
            }
            self.contents(id);
            for &child in &lists.zero {
                if self.creates_stacking_context(child) {
                    self.stacking_context(child, id);
                } else {
                    self.positioned_box(child, id);
                }
            }
            for &(_, child) in &lists.positive {
                self.stacking_context(child, id);
            }
            if opacity.is_some() {
                self.list.cmds.push(Cmd::PopOpacity);
            }
            if has_filter {
                self.list.cmds.push(Cmd::PopFilterLayer);
            }
            if has_clip_path {
                self.list.cmds.push(Cmd::PopClipPath);
            }
            if transform.is_some() {
                self.list.cmds.push(Cmd::PopTransform);
                self.hit.cmds.push(HitCmd::PopTransform);
            }
            if sticky.is_some() {
                self.list.cmds.push(Cmd::StickyEnd);
                self.hit.cmds.push(HitCmd::StickyEnd);
            }
            self.pop_chain(outer_mark);
            if fixed {
                self.list.cmds.push(Cmd::FixedEnd);
                self.hit.cmds.push(HitCmd::FixedEnd);
            }
            return;
        }

        if fixed {
            self.list.cmds.push(Cmd::FixedBegin);
            self.hit.cmds.push(HitCmd::FixedBegin);
        }
        let mark = self.push_chain(&chain);
        self.own_decor(id);
        self.pop_chain(mark);
        for &(_, child) in &lists.negative {
            self.stacking_context(child, stop_at);
        }
        let mark = self.push_chain(&chain);
        self.contents(id);
        self.pop_chain(mark);
        for &child in &lists.zero {
            if self.creates_stacking_context(child) {
                self.stacking_context(child, stop_at);
            } else {
                self.positioned_box(child, stop_at);
            }
        }
        for &(_, child) in &lists.positive {
            self.stacking_context(child, stop_at);
        }
        if fixed {
            self.list.cmds.push(Cmd::FixedEnd);
            self.hit.cmds.push(HitCmd::FixedEnd);
        }
    }

    /// A positioned box without a stacking context of its own: painted
    /// as one, except that its positioned descendants are not its.
    fn positioned_box(&mut self, id: BoxId, stop_at: BoxId) {
        if !self.usable(id) {
            return;
        }
        let (chain, fixed) = self.chain_until(id, stop_at);
        if fixed {
            self.list.cmds.push(Cmd::FixedBegin);
            self.hit.cmds.push(HitCmd::FixedBegin);
        }
        let mark = self.push_chain(&chain);
        self.own_decor(id);
        self.contents(id);
        self.pop_chain(mark);
        if fixed {
            self.list.cmds.push(Cmd::FixedEnd);
            self.hit.cmds.push(HitCmd::FixedEnd);
        }
    }

    fn usable(&self, id: BoxId) -> bool {
        let b = &self.t.boxes[id as usize];
        b.has(flag::PLACED) && !b.has(flag::DEAD)
    }

    /// Ancestor clips and scroll offsets along `id`'s containing-block chain,
    /// stopping at `stop_at` (inclusive of `stop_at`'s own clip/scroll), and
    /// whether `id` is fixed to the viewport.
    fn chain_until(&self, id: BoxId, stop_at: BoxId) -> (Vec<ChainItem>, bool) {
        let mut rev_items = Vec::new();
        let mut current = id;
        let mut guard = self.t.boxes.len() + 1;
        let mut steps = 0usize;
        let deep = self.t.max_depth as usize > SHORT_WALK;
        loop {
            if guard == 0 {
                break;
            }
            guard -= 1;
            let b = &self.t.boxes[current as usize];
            let container = if b.has(flag::FIXED) {
                let cb = self.fixed_cb(current);
                if cb == 0 {
                    rev_items.reverse();
                    return (rev_items, true);
                }
                cb
            } else if b.has(flag::ABS) {
                self.abs_cb(current)
            } else {
                b.parent
            };
            steps += 1;
            // A long chain jumps over the boxes that add nothing to it.
            let container = if steps > SHORT_WALK
                && container != NIL
                && container != 0
                && !self.adds_to_chain(container)
            {
                self.chain_skip(container)
            } else {
                container
            };
            if container == NIL || container == 0 {
                break;
            }
            // Both are ancestors of `id` (`stop_at` is the stacking context
            // `id` was collected in, or one around it): in a deep tree their
            // depths tell whether one is inside the other.
            if stop_at != NIL
                && !(if deep {
                    self.depth(container) >= self.depth(stop_at)
                } else {
                    self.is_inside_or_eq(container, stop_at)
                })
            {
                break;
            }
            if let Some((node, max_x, max_y)) = self.scroll_info[container as usize] {
                rev_items.push(ChainItem::Scroll {
                    node,
                    max_x,
                    max_y,
                });
            }
            if let Some((rect, radii)) = self.overflow_clip_ex(container) {
                if has_radii(radii) {
                    rev_items.push(ChainItem::RoundedClip {
                        rect: [rect[0], rect[1], rect[2] - rect[0], rect[3] - rect[1]],
                        radii,
                    });
                } else {
                    rev_items.push(ChainItem::Clip(rect));
                }
            }
            if let Some(rect) = self.css_clip(container) {
                rev_items.push(ChainItem::Clip(rect));
            }
            if container == stop_at {
                break;
            }
            current = container;
        }
        rev_items.reverse();
        (rev_items, false)
    }

    /// Whether a container adds to a containing-block chain (a scroll
    /// offset or a clip), or has to be looked at (a fixed box).
    fn adds_to_chain(&self, id: BoxId) -> bool {
        self.t.boxes[id as usize].has(flag::FIXED)
            || self.scroll_info[id as usize].is_some()
            || self.overflow_clip(id).is_some()
            || self.css_clip(id).is_some()
    }

    /// For a box that adds nothing to a chain: the first box after it on
    /// its containing-block chain that does, or `NIL` or 0 where the chain
    /// ends. Kept per box, so that 10,000 nested positioned boxes do not
    /// each walk up through all the others.
    fn chain_skip(&self, id: BoxId) -> BoxId {
        let mut memo = self.memo.borrow_mut();
        let memo = &mut *memo;
        if memo.chain_skip.len() != self.t.boxes.len() {
            memo.chain_skip = vec![UNKNOWN; self.t.boxes.len()];
        }
        memo.path.clear();
        let mut cur = id;
        let mut guard = self.t.boxes.len() + 1;
        let found = loop {
            let known = memo.chain_skip[cur as usize];
            if known != UNKNOWN {
                break known;
            }
            memo.path.push(cur);
            guard -= 1;
            let next = if self.t.boxes[cur as usize].has(flag::ABS) {
                self.abs_cb(cur)
            } else {
                self.t.boxes[cur as usize].parent
            };
            if guard == 0 || next == NIL || next == 0 || self.adds_to_chain(next) {
                break next;
            }
            cur = next;
        };
        for &step in &memo.path {
            memo.chain_skip[step as usize] = found;
        }
        found
    }

    /// The depth of a box in the box tree, kept per box once asked for.
    fn depth(&self, id: BoxId) -> u32 {
        if id as usize >= self.t.boxes.len() {
            return 0;
        }
        let mut memo = self.memo.borrow_mut();
        let memo = &mut *memo;
        if memo.depth.len() != self.t.boxes.len() {
            memo.depth = vec![UNKNOWN; self.t.boxes.len()];
        }
        memo.path.clear();
        let mut cur = id;
        let mut guard = self.t.boxes.len() + 1;
        let mut depth = loop {
            if cur == NIL || cur as usize >= self.t.boxes.len() || guard == 0 {
                break 0;
            }
            let known = memo.depth[cur as usize];
            if known != UNKNOWN {
                break known + 1;
            }
            memo.path.push(cur);
            guard -= 1;
            cur = self.t.boxes[cur as usize].parent;
        };
        // The path runs from `id` up: its last box is the shallowest.
        for &step in memo.path.iter().rev() {
            memo.depth[step as usize] = depth;
            depth += 1;
        }
        memo.depth[id as usize]
    }

    /// The padding box of a box that clips its contents (11.1.1).
    fn overflow_clip(&self, id: BoxId) -> Option<Edge4> {
        let b = &self.t.boxes[id as usize];
        if !matches!(
            b.kind,
            Kind::Block
                | Kind::Flex
                | Kind::Grid
                | Kind::Cell
                | Kind::Caption
                | Kind::Replaced
                | Kind::Table
        ) || id == self.viewport_overflow_box
        {
            return None;
        }
        if b.kind == Kind::Cell && b.b == NIL {
            // 17.5.5: a spanning cell that intersects a collapsed column
            // clips its contents to its visible area.
            return Some([
                b.x + b.bor[LEFT],
                b.y + b.bor[TOP],
                b.x + b.w - b.bor[RIGHT],
                b.y + b.h - b.bor[BOTTOM],
            ]);
        }
        let style = self.t.style(id);
        if b.kind == Kind::Table {
            // CSS 2.1 errata 11.1.1b: `overflow` applies to table boxes only
            // for `hidden`/`clip` (not `scroll`/`auto`, which behave as visible).
            if !matches!(style.layout.overflow_x, Overflow::Hidden | Overflow::Clip)
                && !matches!(style.layout.overflow_y, Overflow::Hidden | Overflow::Clip)
            {
                return None;
            }
        } else if style.layout.overflow_x == Overflow::Visible
            && style.layout.overflow_y == Overflow::Visible
        {
            return None;
        }
        Some([
            b.x + b.bor[LEFT],
            b.y + b.bor[TOP],
            b.x + b.w - b.bor[RIGHT],
            b.y + b.h - b.bor[BOTTOM],
        ])
    }

    /// Like [`overflow_clip`](Self::overflow_clip), also returning the inner
    /// padding-box corner radii for rounded clipping.
    fn overflow_clip_ex(&self, id: BoxId) -> Option<(Edge4, [f32; 4])> {
        let edge = self.overflow_clip(id)?;
        let b = &self.t.boxes[id as usize];
        let outer = resolve_radii(self.t.style(id), [b.x, b.y, b.w, b.h]);
        Some((edge, inset_radii(outer, b.bor)))
    }

    /// The `clip` rectangle of an absolutely positioned box (11.1.2).
    fn css_clip(&self, id: BoxId) -> Option<Edge4> {
        let b = &self.t.boxes[id as usize];
        if !b.has(flag::ABS | flag::FIXED) {
            return None;
        }
        let rect = self.t.style(id).clip().rect()?;
        let left = b.x + rect.left.unwrap_or(0.0);
        let top = b.y + rect.top.unwrap_or(0.0);
        Some([
            left,
            top,
            (b.x + rect.right.unwrap_or(b.w)).max(left),
            (b.y + rect.bottom.unwrap_or(b.h)).max(top),
        ])
    }

    /// Pushes a paint-only clip (not mirrored into hit-testing).
    fn push_paint_clip(&mut self, clip: Option<Edge4>) -> Option<usize> {
        let [left, top, right, bottom] = clip?;
        self.list.cmds.push(Cmd::PushClip {
            x: left,
            y: top,
            w: right - left,
            h: bottom - top,
        });
        Some(self.list.cmds.len())
    }

    fn pop_paint_clip(&mut self, mark: Option<usize>) {
        let Some(mark) = mark else {
            return;
        };
        if self.list.cmds.len() == mark {
            self.list.cmds.pop();
        } else {
            self.list.cmds.push(Cmd::PopClip);
        }
    }

    /// Pushes a clip into both the display list and hit-test list; returns
    /// what [`pop_clip`](Self::pop_clip) needs.
    fn push_clip(&mut self, clip: Option<Edge4>) -> Option<ClipMark> {
        let [left, top, right, bottom] = clip?;
        let (w, h) = (right - left, bottom - top);
        self.list.cmds.push(Cmd::PushClip {
            x: left,
            y: top,
            w,
            h,
        });
        self.hit.cmds.push(HitCmd::PushClip {
            x: left,
            y: top,
            w,
            h,
        });
        Some(ClipMark {
            list: self.list.cmds.len(),
            hit: self.hit.cmds.len(),
        })
    }

    fn pop_clip(&mut self, mark: Option<ClipMark>) {
        let Some(mark) = mark else {
            return;
        };
        if self.list.cmds.len() == mark.list {
            // Nothing was drawn inside: the clip goes too.
            self.list.cmds.pop();
        } else {
            self.list.cmds.push(Cmd::PopClip);
        }
        if self.hit.cmds.len() == mark.hit {
            self.hit.cmds.pop();
        } else {
            self.hit.cmds.push(HitCmd::PopClip);
        }
    }

    fn push_chain(&mut self, items: &[ChainItem]) -> ChainMark {
        if items.is_empty() {
            return ChainMark::None;
        }
        if items.iter().all(|it| matches!(it, ChainItem::Clip(_))) {
            let mut merged = None;
            for item in items {
                if let ChainItem::Clip(r) = *item {
                    merged = intersect(merged, r);
                }
            }
            return match self.push_clip(merged) {
                Some(mark) => ChainMark::SingleClip(mark),
                None => ChainMark::None,
            };
        }
        let list_cmds_start = self.list.cmds.len();
        let list_rc_start = self.list.rounded_clips.len();
        let hit_cmds_start = self.hit.cmds.len();
        let hit_rc_start = self.hit.rounded_clips.len();
        let mut pops = Vec::with_capacity(items.len());
        for item in items {
            match *item {
                ChainItem::Clip([left, top, right, bottom]) => {
                    let (w, h) = (right - left, bottom - top);
                    self.list.cmds.push(Cmd::PushClip {
                        x: left,
                        y: top,
                        w,
                        h,
                    });
                    self.hit.cmds.push(HitCmd::PushClip {
                        x: left,
                        y: top,
                        w,
                        h,
                    });
                    pops.push(PopOp::Clip);
                }
                ChainItem::RoundedClip { rect, radii } => {
                    let idx = self.list.rounded_clips.len() as u32;
                    self.list.rounded_clips.push(RoundedClipCmd { rect, radii });
                    self.list.cmds.push(Cmd::PushRoundedClip(idx));
                    let hidx = self.hit.rounded_clips.len() as u32;
                    self.hit.rounded_clips.push(RoundedClipCmd { rect, radii });
                    self.hit.cmds.push(HitCmd::PushRoundedClip(hidx));
                    pops.push(PopOp::RoundedClip);
                }
                ChainItem::Scroll {
                    node,
                    max_x,
                    max_y,
                } => {
                    self.list.cmds.push(Cmd::ScrollBegin {
                        node: node.get(),
                        max_x,
                        max_y,
                    });
                    self.hit.cmds.push(HitCmd::ScrollBegin {
                        node,
                        max_x,
                        max_y,
                    });
                    pops.push(PopOp::Scroll);
                }
            }
        }
        ChainMark::Many {
            list_cmds_start,
            list_cmds_after: self.list.cmds.len(),
            list_rc_start,
            hit_cmds_start,
            hit_cmds_after: self.hit.cmds.len(),
            hit_rc_start,
            pops,
        }
    }

    fn pop_chain(&mut self, mark: ChainMark) {
        match mark {
            ChainMark::None => {}
            ChainMark::SingleClip(m) => self.pop_clip(Some(m)),
            ChainMark::Many {
                list_cmds_start,
                list_cmds_after,
                list_rc_start,
                hit_cmds_start,
                hit_cmds_after,
                hit_rc_start,
                pops,
            } => {
                if self.list.cmds.len() == list_cmds_after {
                    self.list.cmds.truncate(list_cmds_start);
                    self.list.rounded_clips.truncate(list_rc_start);
                } else {
                    for &op in pops.iter().rev() {
                        match op {
                            PopOp::Clip => self.list.cmds.push(Cmd::PopClip),
                            PopOp::RoundedClip => self.list.cmds.push(Cmd::PopRoundedClip),
                            PopOp::Scroll => self.list.cmds.push(Cmd::ScrollEnd),
                        }
                    }
                }
                if self.hit.cmds.len() == hit_cmds_after {
                    self.hit.cmds.truncate(hit_cmds_start);
                    self.hit.rounded_clips.truncate(hit_rc_start);
                } else {
                    for &op in pops.iter().rev() {
                        match op {
                            PopOp::Clip => self.hit.cmds.push(HitCmd::PopClip),
                            PopOp::RoundedClip => self.hit.cmds.push(HitCmd::PopRoundedClip),
                            PopOp::Scroll => self.hit.cmds.push(HitCmd::ScrollEnd),
                        }
                    }
                }
            }
        }
    }

    fn push_overflow_scope(&mut self, id: BoxId) -> Option<ScopeMark> {
        let clip_ex = self.overflow_clip_ex(id);
        let scroll = self.scroll_info.get(id as usize).copied().flatten();
        if clip_ex.is_none() && scroll.is_none() {
            return None;
        }
        let list_cmds_start = self.list.cmds.len();
        let list_rc_start = self.list.rounded_clips.len();
        let hit_cmds_start = self.hit.cmds.len();
        let hit_rc_start = self.hit.rounded_clips.len();
        let clip = if let Some((edge, radii)) = clip_ex {
            if has_radii(radii) {
                let rect = [edge[0], edge[1], edge[2] - edge[0], edge[3] - edge[1]];
                let idx = self.list.rounded_clips.len() as u32;
                self.list.rounded_clips.push(RoundedClipCmd { rect, radii });
                self.list.cmds.push(Cmd::PushRoundedClip(idx));
                let hidx = self.hit.rounded_clips.len() as u32;
                self.hit.rounded_clips.push(RoundedClipCmd { rect, radii });
                self.hit.cmds.push(HitCmd::PushRoundedClip(hidx));
                Some(PopOp::RoundedClip)
            } else {
                let (w, h) = (edge[2] - edge[0], edge[3] - edge[1]);
                self.list.cmds.push(Cmd::PushClip {
                    x: edge[0],
                    y: edge[1],
                    w,
                    h,
                });
                self.hit.cmds.push(HitCmd::PushClip {
                    x: edge[0],
                    y: edge[1],
                    w,
                    h,
                });
                Some(PopOp::Clip)
            }
        } else {
            None
        };
        let has_scroll = if let Some((node, max_x, max_y)) = scroll {
            self.list.cmds.push(Cmd::ScrollBegin {
                node: node.get(),
                max_x,
                max_y,
            });
            self.hit.cmds.push(HitCmd::ScrollBegin {
                node,
                max_x,
                max_y,
            });
            true
        } else {
            false
        };
        Some(ScopeMark {
            list_cmds_start,
            list_cmds_after: self.list.cmds.len(),
            list_rc_start,
            hit_cmds_start,
            hit_cmds_after: self.hit.cmds.len(),
            hit_rc_start,
            clip,
            has_scroll,
        })
    }

    fn pop_overflow_scope(&mut self, mark: Option<ScopeMark>) {
        let Some(mark) = mark else {
            return;
        };
        if self.list.cmds.len() == mark.list_cmds_after {
            self.list.cmds.truncate(mark.list_cmds_start);
            self.list.rounded_clips.truncate(mark.list_rc_start);
        } else {
            if mark.has_scroll {
                self.list.cmds.push(Cmd::ScrollEnd);
            }
            match mark.clip {
                Some(PopOp::Clip) => self.list.cmds.push(Cmd::PopClip),
                Some(PopOp::RoundedClip) => self.list.cmds.push(Cmd::PopRoundedClip),
                Some(PopOp::Scroll) | None => {}
            }
        }
        if self.hit.cmds.len() == mark.hit_cmds_after {
            self.hit.cmds.truncate(mark.hit_cmds_start);
            self.hit.rounded_clips.truncate(mark.hit_rc_start);
        } else {
            if mark.has_scroll {
                self.hit.cmds.push(HitCmd::ScrollEnd);
            }
            match mark.clip {
                Some(PopOp::Clip) => self.hit.cmds.push(HitCmd::PopClip),
                Some(PopOp::RoundedClip) => self.hit.cmds.push(HitCmd::PopRoundedClip),
                Some(PopOp::Scroll) | None => {}
            }
        }
    }

    // ----- one box -----

    fn collapsed_cell(&self, id: BoxId) -> bool {
        let b = &self.t.boxes[id as usize];
        b.kind == Kind::Cell && b.a == NIL
    }

    fn visible(&self, id: BoxId) -> bool {
        !self.collapsed_cell(id) && self.t.style(id).text.visibility == Visibility::Visible
    }

    /// Resolves the DOM element targeted when `id` is hit: element boxes
    /// target their own node; text runs, markers, and `::before`/`::after`
    /// pseudo-elements target their nearest enclosing element box.
    fn hit_node(&self, id: BoxId) -> Option<NodeId> {
        let b = &self.t.boxes[id as usize];
        if b.kind != Kind::Text
            && b.kind != Kind::Marker
            && !b.has(flag::BEFORE | flag::AFTER)
        {
            return b.node;
        }
        let mut at = b.parent;
        let mut guard = self.t.boxes.len();
        while at != NIL && guard > 0 {
            guard -= 1;
            let a = &self.t.boxes[at as usize];
            if a.kind != Kind::Text
                && a.kind != Kind::Marker
                && !a.has(flag::BEFORE | flag::AFTER)
                && let Some(node) = a.node
            {
                return Some(node);
            }
            at = a.parent;
        }
        None
    }

    fn record_hit_box(&mut self, id: BoxId, rect: [f32; 4], radii: [f32; 4]) {
        if !rect[0].is_finite()
            || !rect[1].is_finite()
            || !rect[2].is_finite()
            || !rect[3].is_finite()
            || rect[2] <= 0.0
            || rect[3] <= 0.0
        {
            return;
        }
        if self.t.style(id).text.pointer_events == PointerEvents::None {
            return;
        }
        let Some(node) = self.hit_node(id) else {
            return;
        };
        if has_radii(radii) {
            let idx = self.hit.rounded_boxes.len() as u32;
            self.hit.rounded_boxes.push(HitRoundedBox { node, rect, radii });
            self.hit.cmds.push(HitCmd::RoundedBox(idx));
        } else {
            self.hit.cmds.push(HitCmd::Box {
                node,
                x: rect[0],
                y: rect[1],
                w: rect[2],
                h: rect[3],
            });
        }
    }

    /// Background, shadows and borders of a box that is not an inline box.
    fn own_decor(&mut self, id: BoxId) {
        let b = &self.t.boxes[id as usize];
        if b.kind == Kind::Inline || b.kind == Kind::Text || b.kind == Kind::Marker {
            return;
        }
        if !self.visible(id) {
            return;
        }
        // A table wrapper has no background or border of its own: they
        // are the grid box's.
        if b.kind == Kind::TableWrapper {
            return;
        }
        // 17.6.1.1: an empty cell with `empty-cells: hide` shows nothing.
        if b.kind == Kind::Cell
            && b.has(flag::EMPTY_CELL)
            && !b.has(flag::COLLAPSED)
            && self.t.style(id).text.empty_cells == EmptyCells::Hide
        {
            self.record_hit_box(id, [b.x, b.y, b.w, b.h], [0.0; 4]);
            return;
        }
        if matches!(
            b.kind,
            Kind::Row | Kind::RowGroup | Kind::Col | Kind::ColGroup
        ) {
            if matches!(b.kind, Kind::Row | Kind::RowGroup) {
                self.record_hit_box(id, [b.x, b.y, b.w, b.h], [0.0; 4]);
            }
            self.table_part_background(id);
            return;
        }
        let mark = self.push_clip(self.css_clip(id));
        let rect = [b.x, b.y, b.w, b.h];
        let bor = b.bor;
        let pad = b.pad;
        let collapsed = b.has(flag::COLLAPSED);
        let outer_radii = resolve_radii(self.t.style(id), rect);
        self.record_hit_box(id, rect, outer_radii);
        self.outer_shadows(id, rect, outer_radii);
        if id != self.canvas_box {
            self.background(id, rect, bor, pad, outer_radii);
            self.background_image(id, rect, bor, pad, false);
        }
        self.inset_shadows(id, rect, bor, outer_radii);
        if !collapsed {
            self.box_border(id, rect, outer_radii, true, true);
        }
        self.pop_clip(mark);
    }

    fn outer_shadows(&mut self, id: BoxId, rect: [f32; 4], outer_radii: [f32; 4]) {
        let style = self.t.style(id);
        let shadows = style.box_shadows();
        if shadows.is_empty() {
            return;
        }
        let current = style.color();
        for s in shadows.iter().rev() {
            if s.inset {
                continue;
            }
            let color = to_color(s.color.resolve(current));
            if color.a == 0 {
                continue;
            }
            let idx = self.list.shadows.len() as u32;
            self.list.shadows.push(BoxShadowCmd {
                rect,
                radii: outer_radii,
                offset: [s.offset_x, s.offset_y],
                blur: s.blur.max(0.0),
                spread: s.spread,
                color,
                inset: false,
            });
            self.list.cmds.push(Cmd::BoxShadow(idx));
        }
    }

    fn inset_shadows(&mut self, id: BoxId, rect: [f32; 4], bor: [f32; 4], outer_radii: [f32; 4]) {
        let style = self.t.style(id);
        let shadows = style.box_shadows();
        if shadows.is_empty() {
            return;
        }
        let pad_rect = inset_rect(rect, bor);
        if pad_rect[2] <= 0.0 || pad_rect[3] <= 0.0 {
            return;
        }
        let pad_radii = inset_radii(outer_radii, bor);
        let current = style.color();
        for s in shadows.iter().rev() {
            if !s.inset {
                continue;
            }
            let color = to_color(s.color.resolve(current));
            if color.a == 0 {
                continue;
            }
            let idx = self.list.shadows.len() as u32;
            self.list.shadows.push(BoxShadowCmd {
                rect: pad_rect,
                radii: pad_radii,
                offset: [s.offset_x, s.offset_y],
                blur: s.blur.max(0.0),
                spread: s.spread,
                color,
                inset: true,
            });
            self.list.cmds.push(Cmd::BoxShadow(idx));
        }
    }

    /// 17.5.1: the background of a row, row group, column or column
    /// group shows where its cells are, not between them.
    fn table_part_background(&mut self, id: BoxId) {
        let style = self.t.style(id);
        let color = style.background_color();
        let image = self.t.background(id).is_some()
            || matches!(style.paint.background_image, BackgroundImage::Gradient(_));
        if color.a == 0 && !image {
            return;
        }
        let b = &self.t.boxes[id as usize];
        let rect = [b.x, b.y, b.w, b.h];
        let by_column = matches!(b.kind, Kind::Col | Kind::ColGroup);
        // The rows whose cells count: the row itself, the rows of the
        // group, or for a column every row of the table.
        let mut top = id;
        if by_column {
            let mut guard = 3;
            while top != NIL && self.t.boxes[top as usize].kind != Kind::Table && guard > 0 {
                top = self.t.boxes[top as usize].parent;
                guard -= 1;
            }
            if top == NIL || self.t.boxes[top as usize].kind != Kind::Table {
                return;
            }
        }
        let mut cells: Vec<BoxId> = Vec::new();
        let mut stack = vec![top];
        while let Some(at) = stack.pop() {
            let a = &self.t.boxes[at as usize];
            if a.kind == Kind::Row {
                let mut cell = a.first_child;
                while cell != NIL {
                    let c = &self.t.boxes[cell as usize];
                    if c.kind == Kind::Cell && c.has(flag::PLACED) && c.a != NIL {
                        cells.push(cell);
                    }
                    cell = c.next;
                }
            } else {
                let mut child = a.first_child;
                while child != NIL {
                    let c = &self.t.boxes[child as usize];
                    if matches!(c.kind, Kind::Row | Kind::RowGroup) {
                        stack.push(child);
                    }
                    child = c.next;
                }
            }
        }
        for cell in cells {
            let c = &self.t.boxes[cell as usize];
            if c.has(flag::EMPTY_CELL)
                && !c.has(flag::COLLAPSED)
                && self.t.style(cell).text.empty_cells == EmptyCells::Hide
            {
                continue;
            }
            let (mut x0, mut x1) = (c.x, c.x + c.w);
            if by_column {
                x0 = x0.max(rect[0]);
                x1 = x1.min(rect[0] + rect[2]);
            }
            if x1 <= x0 || c.h <= 0.0 {
                continue;
            }
            if color.a > 0 {
                self.list.cmds.push(Cmd::Rect {
                    x: x0,
                    y: c.y,
                    w: x1 - x0,
                    h: c.h,
                    color: to_color(color),
                });
            }
            if image {
                let mark = self.push_paint_clip(Some([x0, c.y, x1, c.y + c.h]));
                self.background_image(id, rect, [0.0; 4], [0.0; 4], false);
                self.pop_paint_clip(mark);
            }
        }
    }

    fn background(
        &mut self,
        id: BoxId,
        rect: [f32; 4],
        bor: [f32; 4],
        pad: [f32; 4],
        outer_radii: [f32; 4],
    ) {
        let style = self.t.style(id);
        let color = style.background_color();
        if color.a == 0 {
            return;
        }
        let (clip_rect, clip_radii) = background_clip_area(style, rect, bor, pad, outer_radii);
        if clip_rect[2] <= 0.0 || clip_rect[3] <= 0.0 {
            return;
        }
        if has_radii(clip_radii) {
            let idx = self.list.rounded_rects.len() as u32;
            self.list.rounded_rects.push(RoundedRectCmd {
                rect: clip_rect,
                radii: clip_radii,
                color: to_color(color),
            });
            self.list.cmds.push(Cmd::RoundedRect(idx));
        } else {
            self.list.cmds.push(Cmd::Rect {
                x: clip_rect[0],
                y: clip_rect[1],
                w: clip_rect[2],
                h: clip_rect[3],
                color: to_color(color),
            });
        }
    }

    /// The background picture or gradient of box `id` over the border box `rect`
    /// (CSS Backgrounds 3): positioned in `background-origin`, sized by
    /// `background-size`, shown in `background-clip` (or over the whole canvas).
    fn background_image(
        &mut self,
        id: BoxId,
        rect: [f32; 4],
        bor: [f32; 4],
        pad: [f32; 4],
        canvas: bool,
    ) {
        let style = self.t.style(id);
        if style.text.visibility != Visibility::Visible {
            return;
        }
        let outer_radii = if canvas {
            [0.0; 4]
        } else {
            resolve_radii(style, rect)
        };
        let (clip_rect, clip_radii) = if canvas {
            (rect, [0.0; 4])
        } else {
            background_clip_area(style, rect, bor, pad, outer_radii)
        };
        if !canvas && (clip_rect[2] <= 0.0 || clip_rect[3] <= 0.0) {
            return;
        }
        let fixed = style.paint.background_attachment == BackgroundAttachment::Fixed;
        let [ax, ay, mut aw, mut ah] =
            background_origin_area(style, rect, bor, pad, self.t.viewport, fixed);
        let position = style.background_position();
        let clean = |value: f32| if value.is_finite() { value } else { 0.0 };
        let repeat = style.paint.background_repeat;
        let bg_size = style.background_size();

        if let BackgroundImage::Gradient(grad) = &style.paint.background_image {
            if canvas {
                if aw <= 0.0 {
                    aw = self.t.viewport.0;
                }
                if ah <= 0.0 {
                    ah = self.t.viewport.1;
                }
            }
            let (gw, gh) = match bg_size {
                BackgroundSize::Cover | BackgroundSize::Contain => (aw, ah),
                BackgroundSize::Size(sw, sh) => (
                    sw.resolve(aw)
                        .filter(|v| v.is_finite())
                        .unwrap_or(aw)
                        .max(0.0),
                    sh.resolve(ah)
                        .filter(|v| v.is_finite())
                        .unwrap_or(ah)
                        .max(0.0),
                ),
            };
            if gw <= 0.0 || gh <= 0.0 {
                return;
            }
            let gx = ax + clean(position.x.resolve(aw - gw));
            let gy = ay + clean(position.y.resolve(ah - gh));
            let covers_clip = canvas
                || (gx <= clip_rect[0] + 0.01
                    && gy <= clip_rect[1] + 0.01
                    && gx + gw >= clip_rect[0] + clip_rect[2] - 0.01
                    && gy + gh >= clip_rect[1] + clip_rect[3] - 0.01);
            if covers_clip {
                self.emit_gradient(
                    grad,
                    style.color(),
                    clip_rect,
                    clip_radii,
                    [gx, gy, gw, gh],
                    canvas,
                    fixed,
                );
            } else {
                let rounded_clip = has_radii(clip_radii);
                if rounded_clip {
                    let idx = self.list.rounded_clips.len() as u32;
                    self.list.rounded_clips.push(RoundedClipCmd {
                        rect: clip_rect,
                        radii: clip_radii,
                    });
                    self.list.cmds.push(Cmd::PushRoundedClip(idx));
                } else {
                    self.list.cmds.push(Cmd::PushClip {
                        x: clip_rect[0],
                        y: clip_rect[1],
                        w: clip_rect[2],
                        h: clip_rect[3],
                    });
                }
                let (first_x, count_x) = if repeat.repeats_x() {
                    let first = gx + ((clip_rect[0] - gx) / gw).floor() * gw;
                    let count = ((clip_rect[0] + clip_rect[2] - first) / gw)
                        .ceil()
                        .clamp(0.0, 256.0) as u32;
                    (first, count)
                } else {
                    (gx, 1)
                };
                let (first_y, count_y) = if repeat.repeats_y() {
                    let first = gy + ((clip_rect[1] - gy) / gh).floor() * gh;
                    let count = ((clip_rect[1] + clip_rect[3] - first) / gh)
                        .ceil()
                        .clamp(0.0, 256.0) as u32;
                    (first, count)
                } else {
                    (gy, 1)
                };
                for row in 0..count_y {
                    let ty = first_y + row as f32 * gh;
                    if ty >= clip_rect[1] + clip_rect[3] || ty + gh <= clip_rect[1] {
                        continue;
                    }
                    for col in 0..count_x {
                        let tx = first_x + col as f32 * gw;
                        if tx >= clip_rect[0] + clip_rect[2] || tx + gw <= clip_rect[0] {
                            continue;
                        }
                        self.emit_gradient(
                            grad,
                            style.color(),
                            [tx, ty, gw, gh],
                            [0.0; 4],
                            [tx, ty, gw, gh],
                            false,
                            fixed,
                        );
                    }
                }
                self.list.cmds.push(if rounded_clip {
                    Cmd::PopRoundedClip
                } else {
                    Cmd::PopClip
                });
            }
            return;
        }

        let Some(bg) = self.t.background(id) else {
            return;
        };
        let (tile_image, img_w, img_h, tile_w, tile_h) = if *bg_size == BackgroundSize::AUTO {
            (bg.image, bg.w, bg.h, bg.tile_w, bg.tile_h)
        } else {
            let ratio = if bg.h > 0.0 { bg.w / bg.h } else { 1.0 };
            let (w, h) = match bg_size {
                BackgroundSize::Cover => {
                    if aw <= 0.0 || ah <= 0.0 || bg.w <= 0.0 || bg.h <= 0.0 {
                        return;
                    }
                    let s = (aw / bg.w).max(ah / bg.h);
                    (bg.w * s, bg.h * s)
                }
                BackgroundSize::Contain => {
                    if aw <= 0.0 || ah <= 0.0 || bg.w <= 0.0 || bg.h <= 0.0 {
                        return;
                    }
                    let s = (aw / bg.w).min(ah / bg.h);
                    (bg.w * s, bg.h * s)
                }
                BackgroundSize::Size(sw, sh) => {
                    let rw = sw.resolve(aw).filter(|v| v.is_finite());
                    let rh = sh.resolve(ah).filter(|v| v.is_finite());
                    match (rw, rh) {
                        (Some(w), Some(h)) => (w.max(0.0), h.max(0.0)),
                        (Some(w), None) => {
                            let w = w.max(0.0);
                            (w, if ratio > 0.0 { w / ratio } else { bg.h })
                        }
                        (None, Some(h)) => {
                            let h = h.max(0.0);
                            (h * ratio, h)
                        }
                        (None, None) => (bg.w, bg.h),
                    }
                }
            };
            if w <= 0.0 || h <= 0.0 || !w.is_finite() || !h.is_finite() {
                return;
            }
            (bg.raw_image, w, h, w, h)
        };
        let x = ax + clean(position.x.resolve(aw - img_w));
        let y = ay + clean(position.y.resolve(ah - img_h));
        let index = self.list.tiles.len() as u32;
        self.list.tiles.push(TileCmd {
            image: tile_image,
            area: clip_rect,
            radii: clip_radii,
            origin: [x, y],
            size: [tile_w, tile_h],
            repeat_x: repeat.repeats_x(),
            repeat_y: repeat.repeats_y(),
            canvas,
            fixed,
            nearest: is_nearest_image(style),
        });
        self.list.cmds.push(Cmd::Tile(index));
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_gradient(
        &mut self,
        grad: &Gradient,
        current_color: Rgba,
        paint_rect: [f32; 4],
        paint_radii: [f32; 4],
        grad_box: [f32; 4],
        canvas: bool,
        fixed: bool,
    ) {
        let [gx, gy, gw, gh] = grad_box;
        match grad {
            Gradient::Linear(lg) => {
                if lg.stops.is_empty() {
                    return;
                }
                let cx = gx + gw * 0.5;
                let cy = gy + gh * 0.5;
                let (ux, uy) = match lg.direction {
                    GradientDirection::Angle(deg) => {
                        let rad = deg.to_radians();
                        (rad.sin(), -rad.cos())
                    }
                    GradientDirection::ToCorner { x, y } => {
                        let vx = f32::from(x) * gh;
                        let vy = f32::from(y) * gw;
                        let len = vx.hypot(vy);
                        if len > 1e-6 {
                            (vx / len, vy / len)
                        } else {
                            (0.0, 1.0)
                        }
                    }
                };
                let axis_len = (gw * ux.abs() + gh * uy.abs()).max(0.0);
                let half = axis_len * 0.5;
                let start = [cx - ux * half, cy - uy * half];
                let end = [cx + ux * half, cy + uy * half];
                let (stops_start, stops_len) = resolve_color_stops(
                    &lg.stops,
                    current_color,
                    axis_len,
                    &mut self.list.gradient_stops,
                );
                if stops_len == 0 {
                    return;
                }
                let idx = self.list.linear_gradients.len() as u32;
                self.list.linear_gradients.push(LinearGradientCmd {
                    rect: paint_rect,
                    radii: paint_radii,
                    start,
                    end,
                    stops_start,
                    stops_len,
                    repeating: lg.repeating,
                    canvas,
                    fixed,
                });
                self.list.cmds.push(Cmd::LinearGradient(idx));
            }
            Gradient::Radial(rg) => {
                if rg.stops.is_empty() {
                    return;
                }
                let clean = |v: f32| if v.is_finite() { v } else { 0.0 };
                let cx = gx + clean(rg.position.x.resolve(gw));
                let cy = gy + clean(rg.position.y.resolve(gh));
                let dx_l = (cx - gx).abs();
                let dx_r = (gx + gw - cx).abs();
                let dy_t = (cy - gy).abs();
                let dy_b = (gy + gh - cy).abs();
                let min_dx = dx_l.min(dx_r);
                let max_dx = dx_l.max(dx_r);
                let min_dy = dy_t.min(dy_b);
                let max_dy = dy_t.max(dy_b);
                let (rx, ry) = match &rg.size {
                    RadialSize::CircleRadius(r) => {
                        let r = clean(*r).max(0.0);
                        (r, r)
                    }
                    RadialSize::EllipseRadii(rx_lp, ry_lp) => (
                        clean(rx_lp.resolve(gw)).max(0.0),
                        clean(ry_lp.resolve(gh)).max(0.0),
                    ),
                    RadialSize::Extent(extent) => match (rg.shape, extent) {
                        (RadialShape::Circle, RadialExtent::ClosestSide) => {
                            let r = min_dx.min(min_dy);
                            (r, r)
                        }
                        (RadialShape::Circle, RadialExtent::FarthestSide) => {
                            let r = max_dx.max(max_dy);
                            (r, r)
                        }
                        (RadialShape::Circle, RadialExtent::ClosestCorner) => {
                            let r = min_dx.hypot(min_dy);
                            (r, r)
                        }
                        (RadialShape::Circle, RadialExtent::FarthestCorner) => {
                            let r = max_dx.hypot(max_dy);
                            (r, r)
                        }
                        (RadialShape::Ellipse, RadialExtent::ClosestSide) => (min_dx, min_dy),
                        (RadialShape::Ellipse, RadialExtent::FarthestSide) => (max_dx, max_dy),
                        (RadialShape::Ellipse, RadialExtent::ClosestCorner) => (
                            min_dx * std::f32::consts::SQRT_2,
                            min_dy * std::f32::consts::SQRT_2,
                        ),
                        (RadialShape::Ellipse, RadialExtent::FarthestCorner) => (
                            max_dx * std::f32::consts::SQRT_2,
                            max_dy * std::f32::consts::SQRT_2,
                        ),
                    },
                };
                let axis_len = if rx > 1e-6 { rx } else { ry };
                let (stops_start, stops_len) = resolve_color_stops(
                    &rg.stops,
                    current_color,
                    axis_len,
                    &mut self.list.gradient_stops,
                );
                if stops_len == 0 {
                    return;
                }
                let idx = self.list.radial_gradients.len() as u32;
                self.list.radial_gradients.push(RadialGradientCmd {
                    rect: paint_rect,
                    radii: paint_radii,
                    center: [cx, cy],
                    radius: [rx, ry],
                    stops_start,
                    stops_len,
                    repeating: rg.repeating,
                    canvas,
                    fixed,
                });
                self.list.cmds.push(Cmd::RadialGradient(idx));
            }
        }
    }

    /// The border of a box over `rect`; `start` and `end` say whether
    /// the left and right sides are there (pieces of inline boxes).
    fn box_border(
        &mut self,
        id: BoxId,
        rect: [f32; 4],
        radii: [f32; 4],
        start: bool,
        end: bool,
    ) {
        self.box_border_cut(id, rect, radii, [false, !end, false, !start]);
    }

    /// The border of a box without the sides `cut` says (top, right,
    /// bottom, left).
    fn box_border_cut(&mut self, id: BoxId, rect: [f32; 4], radii: [f32; 4], cut: [bool; 4]) {
        let b = &self.t.boxes[id as usize];
        let style = self.t.style(id);
        let mut widths = b.bor;
        for (width, cut) in widths.iter_mut().zip(cut) {
            if cut {
                *width = 0.0;
            }
        }
        if widths.iter().all(|&width| width <= 0.0) {
            return;
        }
        let colors = style.border_colors();
        let colors = [colors.top, colors.right, colors.bottom, colors.left];
        let styles = [
            style.border.top.style,
            style.border.right.style,
            style.border.bottom.style,
            style.border.left.style,
        ];
        self.border(rect, radii, widths, styles, colors);
    }

    /// Draws a border: CSS Backgrounds 3 section 4.2.
    pub(crate) fn border(
        &mut self,
        rect: [f32; 4],
        radii: [f32; 4],
        widths: [f32; 4],
        styles: [BorderStyle; 4],
        colors: [Rgba; 4],
    ) {
        let mut plain = [Color::TRANSPARENT; 4];
        let mut any_plain = false;
        let mut any_double = false;
        let mut any_ridged = false;
        for side in 0..4 {
            if widths[side] <= 0.0 || colors[side].a == 0 {
                continue;
            }
            let dark_side = side == TOP || side == LEFT;
            match styles[side] {
                BorderStyle::None | BorderStyle::Hidden => {}
                BorderStyle::Solid => {
                    plain[side] = to_color(colors[side]);
                    any_plain = true;
                }
                BorderStyle::Inset => {
                    plain[side] = to_color(if dark_side {
                        darken(colors[side])
                    } else {
                        colors[side]
                    });
                    any_plain = true;
                }
                BorderStyle::Outset => {
                    plain[side] = to_color(if dark_side {
                        colors[side]
                    } else {
                        darken(colors[side])
                    });
                    any_plain = true;
                }
                BorderStyle::Double => {
                    if widths[side] < 3.0 {
                        plain[side] = to_color(colors[side]);
                        any_plain = true;
                    } else {
                        any_double = true;
                    }
                }
                BorderStyle::Groove | BorderStyle::Ridge => {
                    if widths[side] < 2.0 {
                        plain[side] = to_color(if dark_side {
                            darken(colors[side])
                        } else {
                            colors[side]
                        });
                        any_plain = true;
                    } else {
                        any_ridged = true;
                    }
                }
                BorderStyle::Dotted | BorderStyle::Dashed => {
                    self.dashes(rect, widths, side, styles[side], to_color(colors[side]));
                }
            }
        }
        if any_plain {
            self.frame(rect, radii, widths, plain);
        }
        if any_double {
            // Two lines of a third of the width each, the gap between.
            let mut outer = [0.0f32; 4];
            let mut inset = [0.0f32; 4];
            let mut colors_double = [Color::TRANSPARENT; 4];
            for side in 0..4 {
                let double = styles[side] == BorderStyle::Double
                    && widths[side] >= 3.0
                    && colors[side].a > 0;
                if double {
                    outer[side] = ((widths[side] + 1.0) / 3.0).floor();
                    colors_double[side] = to_color(colors[side]);
                } else {
                    outer[side] = widths[side] / 3.0;
                }
                inset[side] = widths[side] - outer[side];
            }
            self.frame(rect, radii, outer, colors_double);
            let inner_rect = [
                rect[0] + inset[LEFT],
                rect[1] + inset[TOP],
                rect[2] - inset[LEFT] - inset[RIGHT],
                rect[3] - inset[TOP] - inset[BOTTOM],
            ];
            self.frame(inner_rect, inset_radii(radii, inset), outer, colors_double);
        }
        if any_ridged {
            // Two halves: a groove looks carved (dark then light from
            // the top left), a ridge the opposite.
            let mut outer = [0.0f32; 4];
            let mut inner = [0.0f32; 4];
            let mut outer_colors = [Color::TRANSPARENT; 4];
            let mut inner_colors = [Color::TRANSPARENT; 4];
            for side in 0..4 {
                outer[side] = (widths[side] / 2.0).ceil();
                inner[side] = widths[side] - outer[side];
                let ridged = matches!(styles[side], BorderStyle::Groove | BorderStyle::Ridge)
                    && widths[side] >= 2.0
                    && colors[side].a > 0;
                if !ridged {
                    continue;
                }
                let dark_side = side == TOP || side == LEFT;
                let groove = styles[side] == BorderStyle::Groove;
                let dark = to_color(darken(colors[side]));
                let light = to_color(colors[side]);
                // Outer half of a groove: dark on top and left.
                let outer_dark = dark_side == groove;
                outer_colors[side] = if outer_dark { dark } else { light };
                inner_colors[side] = if outer_dark { light } else { dark };
            }
            self.frame(rect, radii, outer, outer_colors);
            let inner_rect = [
                rect[0] + outer[LEFT],
                rect[1] + outer[TOP],
                rect[2] - outer[LEFT] - outer[RIGHT],
                rect[3] - outer[TOP] - outer[BOTTOM],
            ];
            self.frame(inner_rect, inset_radii(radii, outer), inner, inner_colors);
        }
    }

    fn frame(&mut self, rect: [f32; 4], radii: [f32; 4], widths: [f32; 4], colors: [Color; 4]) {
        if rect[2] <= 0.0 || rect[3] <= 0.0 {
            return;
        }
        if colors.iter().all(|color| color.a == 0) {
            return;
        }
        let index = self.list.borders.len() as u32;
        self.list.borders.push(BorderCmd {
            rect,
            radii,
            widths,
            colors,
        });
        self.list.cmds.push(Cmd::Border(index));
    }

    /// A dotted or dashed side: marks of the border's width (dots) or
    /// two or three times it (dashes), spread evenly from corner to
    /// corner.
    fn dashes(
        &mut self,
        rect: [f32; 4],
        widths: [f32; 4],
        side: usize,
        style: BorderStyle,
        color: Color,
    ) {
        let thickness = widths[side];
        let horizontal = side == TOP || side == BOTTOM;
        let length = if horizontal { rect[2] } else { rect[3] };
        if thickness <= 0.0 || length <= 0.0 {
            return;
        }
        let dotted = style == BorderStyle::Dotted;
        let mark = if dotted {
            thickness
        } else if thickness >= 3.0 {
            thickness * 2.0
        } else {
            thickness * 3.0
        };
        let mark = mark.min(length);
        // Marks at both ends, the gaps between them as close to a mark's
        // length as fits a whole number.
        let count = (((length + mark) / (2.0 * mark)).floor()).max(1.0);
        let gap = if count > 1.0 {
            (length - count * mark) / (count - 1.0)
        } else {
            0.0
        };
        let count = count.min(100_000.0) as u32;
        let round_dots = dotted && thickness >= 2.0;
        for index in 0..count {
            let offset = (index as f32 * (mark + gap)).round();
            let (x, y, w, h) = match side {
                TOP => (rect[0] + offset, rect[1], mark, thickness),
                BOTTOM => (
                    rect[0] + offset,
                    rect[1] + rect[3] - thickness,
                    mark,
                    thickness,
                ),
                LEFT => (rect[0], rect[1] + offset, thickness, mark),
                _ => (
                    rect[0] + rect[2] - thickness,
                    rect[1] + offset,
                    thickness,
                    mark,
                ),
            };
            self.list.cmds.push(if round_dots {
                Cmd::Ellipse { x, y, w, h, color }
            } else {
                Cmd::Rect { x, y, w, h, color }
            });
        }
    }

    /// The outline of a box around `rect` (18.4): outside the border
    /// edge, taking no room.
    fn outline(&mut self, id: BoxId, rect: [f32; 4]) {
        let style = self.t.style(id);
        let width = crate::layout::snap_border(style.paint.outline_width);
        if width <= 0.0 || style.paint.outline_style == OutlineStyle::None {
            return;
        }
        let color = style.outline_color();
        if color.a == 0 {
            return;
        }
        let border_style = match style.paint.outline_style {
            OutlineStyle::None => return,
            OutlineStyle::Auto | OutlineStyle::Solid => BorderStyle::Solid,
            OutlineStyle::Dotted => BorderStyle::Dotted,
            OutlineStyle::Dashed => BorderStyle::Dashed,
            OutlineStyle::Double => BorderStyle::Double,
            OutlineStyle::Groove => BorderStyle::Groove,
            OutlineStyle::Ridge => BorderStyle::Ridge,
            OutlineStyle::Inset => BorderStyle::Inset,
            OutlineStyle::Outset => BorderStyle::Outset,
        };
        let offset = if style.paint.outline_offset.is_finite() {
            style.paint.outline_offset
        } else {
            0.0
        };
        let grow = width + offset;
        let outer = [
            rect[0] - grow,
            rect[1] - grow,
            rect[2] + 2.0 * grow,
            rect[3] + 2.0 * grow,
        ];
        self.border(outer, [0.0; 4], [width; 4], [border_style; 4], [color; 4]);
    }

    /// Everything inside a box: layers 4 to 7 of Appendix E (block
    /// backgrounds, floats, inline content).
    fn contents(&mut self, id: BoxId) {
        let b = &self.t.boxes[id as usize];
        if b.kind == Kind::Inline {
            self.inline_entry(id);
            return;
        }
        let mark = self.push_clip(self.css_clip(id));
        let inner = self.push_overflow_scope(id);
        self.block_backgrounds(id);
        self.floats(id);
        self.inline_layer(id);
        self.block_outlines(id);
        self.pop_overflow_scope(inner);
        if self.visible(id)
            && !matches!(b.kind, Kind::TableWrapper | Kind::Col | Kind::ColGroup)
        {
            self.outline(id, [b.x, b.y, b.w, b.h]);
        }
        self.pop_clip(mark);
    }

    /// A box painted as a whole within its parent's layer: a float, an
    /// inline-block.
    fn atomic(&mut self, id: BoxId) {
        if !self.usable(id) {
            return;
        }
        self.own_decor(id);
        self.contents(id);
    }

    /// Layer 4: backgrounds and borders of the in-flow, block-level
    /// descendants.
    fn block_backgrounds(&mut self, id: BoxId) {
        let b = &self.t.boxes[id as usize];
        if b.has(flag::INLINE_KIDS) || matches!(b.kind, Kind::Flex | Kind::Grid) {
            return;
        }
        let mut child = b.first_child;
        while child != NIL {
            let c = &self.t.boxes[child as usize];
            let next = c.next;
            if c.has(flag::PLACED)
                && !c.has(flag::DEAD | flag::FLOAT)
                && !self.is_layered(child)
                && !self.collapsed_cell(child)
                && c.kind != Kind::Inline
                && c.kind != Kind::Text
            {
                self.own_decor(child);
                let mark = self.push_overflow_scope(child);
                self.block_backgrounds(child);
                self.pop_overflow_scope(mark);
                if c.kind == Kind::Table && c.has(flag::COLLAPSED) {
                    self.collapsed_borders(child);
                }
            }
            child = next;
        }
    }

    /// The collapsed borders of a table (17.6.2), over its cells.
    fn collapsed_borders(&mut self, grid: BoxId) {
        let b = &self.t.boxes[grid as usize];
        if !self.visible(grid) {
            return;
        }
        let (start, count) = b.items;
        let Some(edges) = self.edges.get(start as usize..(start + count) as usize) else {
            return;
        };
        for edge in edges {
            let rect = [
                b.x + edge.rect[0],
                b.y + edge.rect[1],
                edge.rect[2],
                edge.rect[3],
            ];
            let side = usize::from(edge.side);
            let mut widths = [0.0f32; 4];
            widths[side] = if side == TOP { rect[3] } else { rect[2] };
            self.border(rect, [0.0; 4], widths, [edge.style; 4], [edge.color; 4]);
        }
    }

    /// Layer 5: the floats, each painted as a whole.
    fn floats(&mut self, id: BoxId) {
        if matches!(self.t.boxes[id as usize].kind, Kind::Flex | Kind::Grid) {
            return;
        }
        let mut child = self.t.boxes[id as usize].first_child;
        while child != NIL {
            let c = &self.t.boxes[child as usize];
            let next = c.next;
            if !c.has(flag::DEAD) && !self.is_layered(child) {
                if c.has(flag::FLOAT) {
                    self.atomic(child);
                } else if c.kind == Kind::Inline {
                    self.floats(child);
                } else if c.has(flag::PLACED)
                    && !c.has(flag::INLINE_LEVEL)
                    && !self.collapsed_cell(child)
                    && c.kind != Kind::Text
                    && c.kind != Kind::Marker
                    && c.first_child != NIL
                {
                    let mark = self.push_overflow_scope(child);
                    self.floats(child);
                    self.pop_overflow_scope(mark);
                }
            }
            child = next;
        }
    }

    /// Layer 7: inline content, and the pictures of replaced boxes.
    fn inline_layer(&mut self, id: BoxId) {
        let b = &self.t.boxes[id as usize];
        if b.kind == Kind::Replaced {
            self.replaced(id);
            return;
        }
        if b.has(flag::INLINE_KIDS) {
            self.lines_of(id, NIL);
            return;
        }
        if matches!(b.kind, Kind::Flex | Kind::Grid) {
            // CSS Flexbox §5.4 / CSS Grid §5.4: items paint atomically (like
            // inline-blocks) in `order`-modified document order.
            for child in self.flex_children_ordered(id) {
                let c = &self.t.boxes[child as usize];
                if c.has(flag::PLACED)
                    && !c.has(flag::DEAD | flag::FLOAT)
                    && !self.is_layered(child)
                    && !self.collapsed_cell(child)
                    && c.kind != Kind::Inline
                    && c.kind != Kind::Text
                {
                    self.atomic(child);
                }
            }
            return;
        }
        let mut child = b.first_child;
        while child != NIL {
            let c = &self.t.boxes[child as usize];
            let next = c.next;
            if c.has(flag::PLACED)
                && !c.has(flag::DEAD | flag::FLOAT)
                && !self.is_layered(child)
                && !self.collapsed_cell(child)
                && c.kind != Kind::Inline
                && c.kind != Kind::Text
            {
                let mark = self.push_overflow_scope(child);
                self.inline_layer(child);
                self.pop_overflow_scope(mark);
            }
            child = next;
        }
    }

    /// Outlines of in-flow block-level descendants, painted after Layer 7
    /// inline content (Appendix E).
    fn block_outlines(&mut self, id: BoxId) {
        let b = &self.t.boxes[id as usize];
        if matches!(b.kind, Kind::Replaced | Kind::Flex | Kind::Grid) || b.has(flag::INLINE_KIDS) {
            return;
        }
        let mut child = b.first_child;
        while child != NIL {
            let c = &self.t.boxes[child as usize];
            let next = c.next;
            if c.has(flag::PLACED)
                && !c.has(flag::DEAD | flag::FLOAT)
                && !self.is_layered(child)
                && !self.collapsed_cell(child)
                && c.kind != Kind::Inline
                && c.kind != Kind::Text
            {
                let mark = self.push_overflow_scope(child);
                self.block_outlines(child);
                self.pop_overflow_scope(mark);
                if self.visible(child)
                    && !matches!(c.kind, Kind::TableWrapper | Kind::Col | Kind::ColGroup)
                {
                    self.outline(child, [c.x, c.y, c.w, c.h]);
                }
            }
            child = next;
        }
    }

    /// The nearest positioned or stacking-context inline box around (or at) a
    /// box inside an inline formatting context: its fragments are painted with
    /// that box, in the layer of positioned boxes.
    fn positioned_inline(&self, id: BoxId) -> BoxId {
        let Some(b) = self.t.boxes.get(id as usize) else {
            return NIL;
        };
        if b.kind == Kind::Inline && (b.has(flag::REL) || self.creates_stacking_context(id)) {
            return id;
        }
        self.inline_above(b.parent)
    }

    /// `at` if it is a positioned or stacking-context inline box, else the
    /// nearest such inline box around it with only inline boxes between;
    /// `NIL` if a box that is not an inline box comes first.
    fn inline_above(&self, at: BoxId) -> BoxId {
        let owns = |at: BoxId, b: &crate::tree::LBox| {
            b.has(flag::REL) || self.creates_stacking_context(at)
        };
        // Most walks are short: no memory for them.
        let mut cur = at;
        for _ in 0..SHORT_WALK {
            let Some(b) = self.t.boxes.get(cur as usize) else {
                return NIL;
            };
            if b.kind != Kind::Inline {
                return NIL;
            }
            if owns(cur, b) {
                return cur;
            }
            cur = b.parent;
        }
        let mut memo = self.memo.borrow_mut();
        let memo = &mut *memo;
        if memo.inline_above.len() != self.t.boxes.len() {
            memo.inline_above = vec![UNKNOWN; self.t.boxes.len()];
        }
        memo.path.clear();
        let mut cur = at;
        let found = loop {
            let Some(b) = self.t.boxes.get(cur as usize) else {
                break NIL;
            };
            let known = memo.inline_above[cur as usize];
            if known != UNKNOWN {
                break known;
            }
            memo.path.push(cur);
            if b.kind != Kind::Inline {
                break NIL;
            }
            if owns(cur, b) {
                break cur;
            }
            cur = b.parent;
        };
        for &step in &memo.path {
            memo.inline_above[step as usize] = found;
        }
        found
    }

    /// Paints the fragments of the lines of block `id` that belong to
    /// the positioned inline box `owner` (`NIL`: to none).
    fn lines_of(&mut self, id: BoxId, owner: BoxId) {
        let (start, count) = self.t.boxes[id as usize].lines;
        if owner != NIL {
            // Every positioned inline box of the block asks for its own
            // fragments: sort them by owner once rather than look at all
            // the block's fragments for each one.
            if self.owned.as_ref().is_none_or(|(block, _)| *block != id) {
                let mut owned = self.owned.take().map(|(_, list)| list).unwrap_or_default();
                owned.clear();
                for line_index in start..start + count {
                    let line = self.lines[line_index as usize];
                    for frag_index in line.first..line.first + line.count {
                        let frag_owner = self.frag_owner(&self.frags[frag_index as usize]);
                        if frag_owner != NIL {
                            owned.push((frag_owner, frag_index));
                        }
                    }
                }
                // Stable: each owner's fragments stay in painting order.
                owned.sort_by_key(|&(frag_owner, _)| frag_owner);
                self.owned = Some((id, owned));
            }
            // Taken out while painting: what is painted may be another
            // block with positioned inline boxes of its own.
            let Some((block, owned)) = self.owned.take() else {
                return;
            };
            let from = owned.partition_point(|&(frag_owner, _)| frag_owner < owner);
            let to = owned.partition_point(|&(frag_owner, _)| frag_owner <= owner);
            for &(_, frag_index) in &owned[from..to] {
                let frag = self.frags[frag_index as usize];
                self.paint_frag(&frag);
            }
            self.owned = Some((block, owned));
            return;
        }
        for line_index in start..start + count {
            let line = self.lines[line_index as usize];
            for frag_index in line.first..line.first + line.count {
                let frag = self.frags[frag_index as usize];
                if self.frag_owner(&frag) == NIL {
                    self.paint_frag(&frag);
                }
            }
        }
    }

    /// The positioned inline box a fragment is painted with, or `NIL`.
    fn frag_owner(&self, frag: &Frag) -> BoxId {
        match frag.kind {
            FragKind::Text | FragKind::Atomic | FragKind::Marker => {
                self.positioned_inline(self.t.boxes[frag.box_id as usize].parent)
            }
            FragKind::Box => self.positioned_inline(frag.box_id),
        }
    }

    fn paint_frag(&mut self, frag: &Frag) {
        match frag.kind {
            FragKind::Box => self.inline_box(frag),
            FragKind::Text => self.text(frag),
            FragKind::Atomic => {
                if !self.is_layered(frag.box_id) {
                    self.atomic(frag.box_id);
                }
            }
            FragKind::Marker => self.marker(frag),
        }
    }

    /// A positioned inline box: its fragments and what is in them.
    fn inline_entry(&mut self, id: BoxId) {
        self.floats(id);
        let block = self.t.offset_parent(id);
        if block == NIL || !self.t.boxes[block as usize].has(flag::INLINE_KIDS) {
            return;
        }
        self.lines_of(block, id);
    }

    fn inline_box(&mut self, frag: &Frag) {
        if !self.visible(frag.box_id) {
            return;
        }
        let rect = [frag.x, frag.y, frag.w, frag.h];
        let start = frag.flags & frag_flag::START != 0;
        let end = frag.flags & frag_flag::END != 0;
        // The sides a piece of an inline box may lack: left and right in a
        // horizontal line, top and bottom in a vertical one.
        let (start_side, end_side) = if frag.flags & frag_flag::UPWARD != 0 {
            (BOTTOM, TOP)
        } else if frag.flags & frag_flag::VERTICAL != 0 {
            (TOP, BOTTOM)
        } else {
            (LEFT, RIGHT)
        };
        let b = &self.t.boxes[frag.box_id as usize];
        let mut bor = b.bor;
        let mut pad = b.pad;
        if !start {
            bor[start_side] = 0.0;
            pad[start_side] = 0.0;
        }
        if !end {
            bor[end_side] = 0.0;
            pad[end_side] = 0.0;
        }
        // Corners: top-left, top-right, bottom-right, bottom-left.
        let corners = |side: usize| match side {
            LEFT => [0, 3],
            RIGHT => [1, 2],
            TOP => [0, 1],
            _ => [2, 3],
        };
        let mut outer_radii = resolve_radii(self.t.style(frag.box_id), rect);
        if !start {
            for corner in corners(start_side) {
                outer_radii[corner] = 0.0;
            }
        }
        if !end {
            for corner in corners(end_side) {
                outer_radii[corner] = 0.0;
            }
        }
        if frag.flags & frag_flag::PHANTOM == 0 {
            self.record_hit_box(frag.box_id, rect, outer_radii);
        }
        self.outer_shadows(frag.box_id, rect, outer_radii);
        self.background(frag.box_id, rect, bor, pad, outer_radii);
        self.background_image(frag.box_id, rect, bor, pad, false);
        self.inset_shadows(frag.box_id, rect, bor, outer_radii);
        let mut cut = [false; 4];
        cut[start_side] = !start;
        cut[end_side] = !end;
        self.box_border_cut(frag.box_id, rect, outer_radii, cut);
        self.outline(frag.box_id, rect);
    }

    /// The lines an ancestor's `text-decoration` draws through a text
    /// (16.3.1): they pass to in-flow descendants, not into floats,
    /// positioned boxes, inline-blocks or inline tables.
    fn decorations(&self, text_box: BoxId) -> [(bool, Rgba); 3] {
        let mut result = [(false, Rgba::TRANSPARENT); 3];
        let mut at = self.t.boxes[text_box as usize].parent;
        let mut steps = 0;
        while at != NIL {
            if steps == SHORT_WALK {
                // The rest of the way: what a walk from `at` found.
                let above = self.decorations_from(at);
                for (slot, line) in result.iter_mut().zip(above) {
                    if !slot.0 {
                        *slot = line;
                    }
                }
                break;
            }
            steps += 1;
            self.add_decorations(at, &mut result);
            if self.decorations_stop(at) {
                break;
            }
            at = self.t.boxes[at as usize].parent;
        }
        result
    }

    /// Adds the lines box `at` decorates with to the kinds not set yet:
    /// the nearest decorating box wins for each kind of line.
    fn add_decorations(&self, at: BoxId, result: &mut [(bool, Rgba); 3]) {
        let b = &self.t.boxes[at as usize];
        let style = self.t.style(at);
        let lines: TextDecorationLine = style.paint.text_decoration_line;
        if !lines.is_none() && (!b.has(flag::ANON) || self.t.is_first_line_box(at)) {
            let color = style.text_decoration_color();
            if lines.underline() && !result[0].0 {
                result[0] = (true, color);
            }
            if lines.overline() && !result[1].0 {
                result[1] = (true, color);
            }
            if lines.line_through() && !result[2].0 {
                result[2] = (true, color);
            }
        }
    }

    /// Whether decorations stop passing down at box `at`.
    fn decorations_stop(&self, at: BoxId) -> bool {
        let b = &self.t.boxes[at as usize];
        b.has(flag::OUT_OF_FLOW | flag::INLINE_LEVEL | flag::ROOT)
            || matches!(b.kind, Kind::Cell | Kind::Caption | Kind::Viewport)
                && b.kind == Kind::Viewport
    }

    /// The decorations a walk from box `at` finds, kept per box.
    fn decorations_from(&self, at: BoxId) -> [(bool, Rgba); 3] {
        let mut memo = self.memo.borrow_mut();
        let memo = &mut *memo;
        if memo.decorations.len() != self.t.boxes.len() {
            memo.decorations = vec![UNKNOWN; self.t.boxes.len()];
            memo.decoration_sets.clear();
            memo.decoration_sets.push([(false, Rgba::TRANSPARENT); 3]);
        }
        // Up to a box whose answer is known or where the walk stops...
        memo.path.clear();
        let mut cur = at;
        let mut above = 0u32;
        while cur != NIL && (cur as usize) < self.t.boxes.len() {
            let known = memo.decorations[cur as usize];
            if known != UNKNOWN {
                above = known;
                break;
            }
            memo.path.push(cur);
            if self.decorations_stop(cur) {
                break;
            }
            cur = self.t.boxes[cur as usize].parent;
        }
        // ...then down again, each box adding its own lines to those above.
        for step in (0..memo.path.len()).rev() {
            let id = memo.path[step];
            let mut set = [(false, Rgba::TRANSPARENT); 3];
            self.add_decorations(id, &mut set);
            let index = if set.iter().any(|line| line.0) {
                let from_above = memo.decoration_sets[above as usize];
                for (slot, line) in set.iter_mut().zip(from_above) {
                    if !slot.0 {
                        *slot = line;
                    }
                }
                memo.decoration_sets.push(set);
                (memo.decoration_sets.len() - 1) as u32
            } else {
                above
            };
            memo.decorations[id as usize] = index;
            above = index;
        }
        memo.decoration_sets[above as usize]
    }

    fn text(&mut self, frag: &Frag) {
        if frag.flags & frag_flag::VERTICAL != 0 {
            self.vertical_text(frag);
        } else {
            self.text_with(frag, true);
        }
    }

    /// A text fragment of a vertical line: its turned runs drawn as
    /// horizontal text under a quarter turn, its upright characters (and
    /// `text-combine-upright` text) standing, centred on the line.
    fn vertical_text(&mut self, frag: &Frag) {
        let style = self.t.style(frag.box_id);
        if style.text.visibility != Visibility::Visible || frag.len == 0 {
            return;
        }
        self.record_hit_box(frag.box_id, [frag.x, frag.y, frag.w, frag.h], [0.0; 4]);
        let raw = self.t.font_raw(frag.box_id);
        let central = crate::vertical::central(style);
        let upward = frag.flags & frag_flag::UPWARD != 0;
        // Set in `vertical.rs` for the text that is combined.
        let combine = self.t.combined.contains_key(&frag.start);
        let color = to_color(style.color());
        let font = self.t.font_id(frag.box_id);
        // The alphabetic baseline: the central one moved to the under side
        // by half the difference of ascent and descent.
        let shift = if central {
            (raw.ascent - raw.descent) / 2.0
        } else {
            0.0
        };
        let base_x = if upward {
            frag.baseline + shift
        } else {
            frag.baseline - shift
        };
        let em = raw.ascent + raw.descent;
        if combine {
            let width = self
                .t
                .combined
                .get(&frag.start)
                .copied()
                .unwrap_or(em)
                .max(0.0);
            if color.a > 0 && width > 0.0 {
                let cx = frag.baseline;
                let by = frag.y + raw.ascent;
                let squeeze = width > em && em > 0.0;
                if squeeze {
                    let index = self.list.transforms.len() as u32;
                    self.list.transforms.push(TransformCmd {
                        matrix: [em / width, 0.0, 0.0, 1.0, 0.0, 0.0],
                        origin: [cx, by],
                    });
                    self.list.cmds.push(Cmd::PushTransform(index));
                }
                let start = frag.start as usize;
                let whole = self.t.text.get(start..start + frag.len as usize).unwrap_or("");
                // Without the spaces at either end (see `vertical.rs`).
                let (text, start) = if style.text.white_space.collapses_spaces() {
                    let text = whole.trim_matches(' ');
                    (text, start + whole.len() - whole.trim_start_matches(' ').len())
                } else {
                    (whole, start)
                };
                // Text under a right-to-left override comes here already
                // copied in visual order (`inline.rs`).
                self.list.cmds.push(Cmd::Text {
                    font,
                    start: start as u32,
                    len: text.len() as u32,
                    x: cx - width / 2.0,
                    baseline: by,
                    color,
                });
                if squeeze {
                    self.list.cmds.push(Cmd::PopTransform);
                }
            }
            return;
        }
        let text_start = frag.start as usize;
        let Some(text) = self
            .t
            .text
            .get(text_start..text_start + frag.len as usize)
            .map(str::to_owned)
        else {
            return;
        };
        // Runs of turned characters and single upright ones, in order.
        let mut offset = 0.0f32;
        let mut run: Option<(usize, usize, f32)> = None;
        let mut pieces: Vec<(bool, usize, usize, usize, f32, f32)> = Vec::new();
        for (index, (byte, ch)) in text.char_indices().enumerate() {
            let advance = self
                .t
                .advances
                .get(frag.adv as usize + index)
                .copied()
                .unwrap_or(0.0);
            let extra = if ch == ' ' { frag.justify } else { 0.0 };
            if crate::vertical::upright(style, ch) {
                if let Some((from, first, at)) = run.take() {
                    pieces.push((false, from, byte, first, at, offset - at));
                }
                pieces.push((true, byte, byte + ch.len_utf8(), index, offset, advance));
            } else if run.is_none() {
                run = Some((byte, index, offset));
            }
            offset += advance + extra;
        }
        if let Some((from, first, at)) = run.take() {
            pieces.push((false, from, text.len(), first, at, offset - at));
        }
        for (stands, from, to, first, at, width) in pieces {
            if stands {
                if color.a == 0 {
                    continue;
                }
                let index = self.list.uprights.len() as u32;
                self.list.uprights.push(UprightCmd {
                    font,
                    start: frag.start + from as u32,
                    len: (to - from) as u32,
                    center: frag.baseline,
                    top: frag.y + at,
                    advance: em,
                    ascent: raw.ascent,
                    color,
                });
                self.list.cmds.push(Cmd::Upright(index));
                continue;
            }
            // Drawn as a horizontal fragment whose start is the origin of
            // a quarter turn.
            let (origin_y, matrix) = if upward {
                (frag.y + frag.h - at, [0.0, -1.0, 1.0, 0.0, 0.0, 0.0])
            } else {
                (frag.y + at, [0.0, 1.0, -1.0, 0.0, 0.0, 0.0])
            };
            let local = Frag {
                kind: FragKind::Text,
                flags: frag.flags & !(frag_flag::VERTICAL | frag_flag::UPWARD),
                box_id: frag.box_id,
                x: base_x,
                y: origin_y - raw.ascent,
                w: width,
                h: em,
                baseline: origin_y,
                start: frag.start + from as u32,
                len: (to - from) as u32,
                adv: frag.adv + first as u32,
                justify: frag.justify,
                joins: 0,
            };
            let index = self.list.transforms.len() as u32;
            self.list.transforms.push(TransformCmd {
                matrix,
                origin: [base_x, origin_y],
            });
            self.list.cmds.push(Cmd::PushTransform(index));
            self.text_with(&local, false);
            self.list.cmds.push(Cmd::PopTransform);
        }
    }

    /// Draws a text fragment of a horizontal line (or, under a quarter
    /// turn, a piece of a vertical one); `hit` records it for hit testing.
    fn text_with(&mut self, frag: &Frag, hit: bool) {
        let style = self.t.style(frag.box_id);
        if style.text.visibility != Visibility::Visible || frag.len == 0 {
            return;
        }
        if hit {
            self.record_hit_box(frag.box_id, [frag.x, frag.y, frag.w, frag.h], [0.0; 4]);
        }
        let color = to_color(style.color());
        let font = self.t.font_id(frag.box_id);
        let info = self.t.font(frag.box_id);
        let decorations = self.decorations(frag.box_id);
        let thickness = info.underline_thickness.round().max(1.0);
        // Underline and overline go under the text, line-through over.
        if decorations[0].0 {
            self.list.cmds.push(Cmd::Rect {
                x: frag.x,
                y: frag.baseline + info.underline_offset.round().max(1.0),
                w: frag.w,
                h: thickness,
                color: to_color(decorations[0].1),
            });
        }
        if decorations[1].0 {
            self.list.cmds.push(Cmd::Rect {
                x: frag.x,
                y: frag.baseline - info.ascent,
                w: frag.w,
                h: thickness,
                color: to_color(decorations[1].1),
            });
        }
        let spaced =
            style.text.letter_spacing != 0.0 || frag.flags & frag_flag::CHAR_BY_CHAR != 0;
        let stretched = frag.justify != 0.0 || style.text.word_spacing != 0.0;
        if color.a > 0 {
            if !spaced {
                // One command for the fragment; see `words.rs`.
                crate::words::fragment(self.t, &mut self.list, frag, font, color, stretched);
            } else {
                // Letter by letter: the drawing layer knows nothing of
                // spacing.
                let text = &self.t.text[frag.start as usize..(frag.start + frag.len) as usize];
                let mut x = frag.x;
                let mut run_start = 0usize;
                let mut run_x = x;
                for (index, (offset, ch)) in text.char_indices().enumerate() {
                    let advance = self
                        .t
                        .advances
                        .get(frag.adv as usize + index)
                        .copied()
                        .unwrap_or(0.0);
                    let boundary = spaced || ch == ' ';
                    if boundary {
                        if offset > run_start {
                            self.list.cmds.push(Cmd::Text {
                                font,
                                start: frag.start + run_start as u32,
                                len: (offset - run_start) as u32,
                                x: run_x,
                                baseline: frag.baseline,
                                color,
                            });
                        }
                        if ch != ' ' {
                            self.list.cmds.push(Cmd::Text {
                                font,
                                start: frag.start + offset as u32,
                                len: ch.len_utf8() as u32,
                                x,
                                baseline: frag.baseline,
                                color,
                            });
                        }
                        run_start = offset + ch.len_utf8();
                        x += advance;
                        if ch == ' ' {
                            x += frag.justify;
                        }
                        run_x = x;
                    } else {
                        x += advance;
                    }
                }
                if text.len() > run_start {
                    self.list.cmds.push(Cmd::Text {
                        font,
                        start: frag.start + run_start as u32,
                        len: (text.len() - run_start) as u32,
                        x: run_x,
                        baseline: frag.baseline,
                        color,
                    });
                }
            }
        }
        if decorations[2].0 {
            self.list.cmds.push(Cmd::Rect {
                x: frag.x,
                y: frag.baseline + info.strike_offset.round(),
                w: frag.w,
                h: thickness,
                color: to_color(decorations[2].1),
            });
        }
    }

    fn marker(&mut self, frag: &Frag) {
        let b = &self.t.boxes[frag.box_id as usize];
        let style = self.t.style(frag.box_id);
        if style.text.visibility != Visibility::Visible {
            return;
        }
        self.record_hit_box(frag.box_id, [frag.x, frag.y, frag.w, frag.h], [0.0; 4]);
        if b.a != NO_IMAGE {
            self.list.cmds.push(Cmd::Image {
                image: b.a,
                x: frag.x,
                y: frag.y,
                w: frag.w,
                h: frag.h,
                nearest: is_nearest_image(style),
            });
            return;
        }
        let color = to_color(style.color());
        match style.text.list_style_type {
            ListStyleType::Disc => self.list.cmds.push(Cmd::Ellipse {
                x: frag.x,
                y: frag.y,
                w: frag.w,
                h: frag.h,
                color,
            }),
            ListStyleType::Circle => {
                // A ring one pixel thick.
                self.list.cmds.push(Cmd::Ellipse {
                    x: frag.x,
                    y: frag.y,
                    w: frag.w,
                    h: frag.h,
                    color,
                });
                let background = Color::WHITE;
                if frag.w > 2.0 && frag.h > 2.0 {
                    self.list.cmds.push(Cmd::Ellipse {
                        x: frag.x + 1.0,
                        y: frag.y + 1.0,
                        w: frag.w - 2.0,
                        h: frag.h - 2.0,
                        color: background,
                    });
                }
            }
            ListStyleType::Square
            | ListStyleType::DisclosureOpen
            | ListStyleType::DisclosureClosed => self.list.cmds.push(Cmd::Rect {
                x: frag.x,
                y: frag.y,
                w: frag.w,
                h: frag.h,
                color,
            }),
            _ => {
                if frag.len > 0 {
                    self.list.cmds.push(Cmd::Text {
                        font: self.t.font_id(frag.box_id),
                        start: frag.start,
                        len: frag.len,
                        x: frag.x,
                        baseline: frag.baseline,
                        color,
                    });
                }
            }
        }
    }

    fn replaced(&mut self, id: BoxId) {
        let b = &self.t.boxes[id as usize];
        if !self.visible(id) {
            return;
        }
        let w = b.content_w();
        let h = b.content_h();
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        if b.a == NO_IMAGE {
            if let Some(control) = self.t.control(id) {
                let input = crate::controls::PaintInput {
                    text: &self.t.text,
                    advances: &self.t.advances,
                    content: [b.x + b.inset(LEFT), b.y + b.inset(TOP), w, h],
                    color: self.t.style(id).color(),
                    font: self.t.font_id(id),
                };
                crate::controls::paint(&mut self.list, control, &input);
            }
            return;
        }
        let (x, y) = (b.x + b.inset(LEFT), b.y + b.inset(TOP));
        let image = b.a;
        let natural = self
            .t
            .images
            .get(image as usize)
            .map_or((w, h), |info| (info.width, info.height));
        let style = self.t.style(id);
        let natural = (natural.0 * style.font.zoom, natural.1 * style.font.zoom);
        let fit = style.paint.object_fit;
        let nearest = is_nearest_image(style);
        let position = &style.paint.extra.object_position;
        let (px, py) = (position.x.clone(), position.y.clone());
        match fitted(fit, natural, (w, h)) {
            None => self.list.cmds.push(Cmd::Image {
                image,
                x,
                y,
                w,
                h,
                nearest,
            }),
            Some((fw, fh)) => {
                // `object-position`: like `background-position`, against
                // the room left over.
                let (fx, fy) = (x + px.resolve(w - fw), y + py.resolve(h - fh));
                let (fx, fy) = if fx.is_finite() && fy.is_finite() {
                    (fx, fy)
                } else {
                    (x + (w - fw) / 2.0, y + (h - fh) / 2.0)
                };
                let clip = fw > w + 0.01 || fh > h + 0.01 || fx < x - 0.01 || fy < y - 0.01
                    || fx + fw > x + w + 0.01 || fy + fh > y + h + 0.01;
                if clip {
                    self.list.cmds.push(Cmd::PushClip { x, y, w, h });
                }
                self.list.cmds.push(Cmd::Image {
                    image,
                    x: fx,
                    y: fy,
                    w: fw,
                    h: fh,
                    nearest,
                });
                if clip {
                    self.list.cmds.push(Cmd::PopClip);
                }
            }
        }
    }
}

/// The size `object-fit` gives a picture of `natural` size in a `box_`
/// (`None`: it fills the box, as `fill` does).
fn fitted(fit: feather_style::ObjectFit, natural: (f32, f32), box_: (f32, f32)) -> Option<(f32, f32)> {
    let (nw, nh) = natural;
    let (w, h) = box_;
    if fit == feather_style::ObjectFit::Fill || !(nw > 0.0 && nh > 0.0 && nw.is_finite() && nh.is_finite()) {
        return None;
    }
    let contain = (w / nw).min(h / nh);
    let scale = match fit {
        feather_style::ObjectFit::Contain => contain,
        feather_style::ObjectFit::Cover => (w / nw).max(h / nh),
        feather_style::ObjectFit::None => 1.0,
        feather_style::ObjectFit::ScaleDown => contain.min(1.0),
        feather_style::ObjectFit::Fill => return None,
    };
    let size = (nw * scale, nh * scale);
    ((size.0 - w).abs() > 0.01 || (size.1 - h).abs() > 0.01).then_some(size)
}

/// The darker shade used for the shadowed sides of `inset`, `outset`,
/// `groove` and `ridge` borders.
fn darken(color: Rgba) -> Rgba {
    let (r, g, b) = (
        f32::from(color.r) / 255.0,
        f32::from(color.g) / 255.0,
        f32::from(color.b) / 255.0,
    );
    let brightest = r.max(g).max(b);
    if brightest <= 0.0 {
        // Black has nothing darker: a dark grey sets it apart.
        return Rgba::new(0x54, 0x54, 0x54, color.a);
    }
    let factor = ((brightest - 0.33) / brightest).max(0.0);
    let scale = |channel: f32| (channel * factor * 255.0).round().clamp(0.0, 255.0) as u8;
    Rgba::new(scale(r), scale(g), scale(b), color.a)
}

// ----- bounds of opacity groups -----

/// What the commands inside a group can touch, in the coordinates of the
/// group's own `PushOpacity`.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Reach {
    Nothing,
    /// Left, top, right, bottom.
    Area([f32; 4]),
    /// Unknown, or not fixed in these coordinates.
    Anywhere,
}

impl Reach {
    fn of(x0: f32, y0: f32, x1: f32, y1: f32) -> Reach {
        if !(x0.is_finite() && y0.is_finite() && x1.is_finite() && y1.is_finite()) {
            return Reach::Anywhere;
        }
        Reach::Area([x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)])
    }

    fn rect(r: [f32; 4]) -> Reach {
        Reach::of(r[0], r[1], r[0] + r[2], r[1] + r[3])
    }

    fn union(self, other: Reach) -> Reach {
        match (self, other) {
            (Reach::Nothing, o) | (o, Reach::Nothing) => o,
            (Reach::Anywhere, _) | (_, Reach::Anywhere) => Reach::Anywhere,
            (Reach::Area(a), Reach::Area(b)) => Reach::Area([
                a[0].min(b[0]),
                a[1].min(b[1]),
                a[2].max(b[2]),
                a[3].max(b[3]),
            ]),
        }
    }

    /// Cut by a clip `[x, y, w, h]`.
    fn clipped(self, clip: [f32; 4]) -> Reach {
        let Reach::Area(c) = Reach::rect(clip) else {
            return self;
        };
        match self {
            Reach::Nothing => Reach::Nothing,
            Reach::Anywhere => Reach::Area(c),
            Reach::Area(a) => {
                let r = [a[0].max(c[0]), a[1].max(c[1]), a[2].min(c[2]), a[3].min(c[3])];
                if r[2] > r[0] && r[3] > r[1] {
                    Reach::Area(r)
                } else {
                    Reach::Nothing
                }
            }
        }
    }

    /// Mapped through a transform around its origin, as `Page::paint` does.
    fn transformed(self, tx: &TransformCmd) -> Reach {
        let Reach::Area(a) = self else {
            return self;
        };
        let [m0, m1, m2, m3, m4, m5] = tx.matrix;
        let [ox, oy] = tx.origin;
        let corners = [(a[0], a[1]), (a[2], a[1]), (a[0], a[3]), (a[2], a[3])];
        let mut out = Reach::Nothing;
        for (x, y) in corners {
            let (vx, vy) = (x - ox, y - oy);
            let px = m0 * vx + m2 * vy + m4 + ox;
            let py = m1 * vx + m3 * vy + m5 + oy;
            out = out.union(Reach::of(px, py, px, py));
        }
        out
    }
}

/// What opens a nesting level in the display list, for
/// [`bound_opacity_groups`].
enum Level {
    Group(usize),
    Clip([f32; 4]),
    ClipPath([f32; 4]),
    FilterLayer(u32),
    Transform(u32),
    /// Content moved by up to this much: a scroll container's offsets.
    Scroll(f32, f32),
    /// Content whose place depends on the scroll position.
    Moving,
}

/// The extent of one drawing command; `None` for commands that open or
/// close a level.
fn cmd_reach(list: &DisplayList, cmd: &Cmd, font_sizes: &[f32]) -> Option<Reach> {
    let rect = |r: [f32; 4]| Some(Reach::rect(r));
    match *cmd {
        Cmd::Rect { x, y, w, h, .. }
        | Cmd::Image { x, y, w, h, .. }
        | Cmd::Ellipse { x, y, w, h, .. } => rect([x, y, w, h]),
        Cmd::RoundedRect(i) => Some(
            list.rounded_rects
                .get(i as usize)
                .map_or(Reach::Nothing, |r| Reach::rect(r.rect)),
        ),
        Cmd::Border(i) => Some(
            list.borders
                .get(i as usize)
                .map_or(Reach::Nothing, |b| Reach::rect(b.rect)),
        ),
        Cmd::Tile(i) => Some(list.tiles.get(i as usize).map_or(Reach::Nothing, |t| {
            if t.canvas {
                Reach::Anywhere
            } else {
                Reach::rect(t.area)
            }
        })),
        Cmd::LinearGradient(i) => Some(list.linear_gradients.get(i as usize).map_or(
            Reach::Nothing,
            |g| {
                if g.canvas {
                    Reach::Anywhere
                } else {
                    Reach::rect(g.rect)
                }
            },
        )),
        Cmd::RadialGradient(i) => Some(list.radial_gradients.get(i as usize).map_or(
            Reach::Nothing,
            |g| {
                if g.canvas {
                    Reach::Anywhere
                } else {
                    Reach::rect(g.rect)
                }
            },
        )),
        Cmd::BoxShadow(i) => Some(list.shadows.get(i as usize).map_or(Reach::Nothing, |s| {
            let own = Reach::rect(s.rect);
            if s.inset {
                return own;
            }
            // The blur reaches three sigmas, half the blur radius each.
            let reach = s.spread.abs() + s.blur.max(0.0) * 1.5 + 4.0;
            let [x, y, w, h] = s.rect;
            own.union(Reach::of(
                x + s.offset[0] - reach,
                y + s.offset[1] - reach,
                x + w + s.offset[0] + reach,
                y + h + s.offset[1] + reach,
            ))
        })),
        Cmd::Upright(index) => list.uprights.get(index as usize).map(|u| {
            let size = font_sizes.get(u.font as usize).copied().unwrap_or(16.0);
            let size = if size.is_finite() { size.max(1.0) } else { 16.0 };
            let long = u.len as f32 * u.advance.max(size);
            Reach::of(
                u.center - 2.0 * size,
                u.top - 2.0 * size,
                u.center + 2.0 * size,
                u.top + long + 2.0 * size,
            )
        }),
        Cmd::Text {
            font,
            start,
            len,
            x,
            baseline,
            ..
        } => {
            // The width of a run of one piece is not kept. One and a half
            // ems a byte is more than any glyph advances, and three ems
            // above and below the baseline more than any ink rises or falls
            // (`Page::paint` culls text by less). A run of several pieces
            // (a line) has its advance in `words`.
            let size = font_sizes.get(font as usize).copied().unwrap_or(16.0);
            let size = if size.is_finite() { size.max(1.0) } else { 16.0 };
            let estimate = len as f32 * size * 1.5;
            let width = match list.words.width(start, len) {
                Some(width) if width.is_finite() => width.clamp(0.0, estimate),
                _ => estimate,
            };
            Some(Reach::of(
                x - size,
                baseline - 3.0 * size,
                x + width + size,
                baseline + 3.0 * size,
            ))
        }
        _ => None,
    }
}

/// Puts a clip with the bounds of its content first inside every opacity
/// group whose content stays within known bounds. Clipping to them changes
/// no pixel; the clip tells the drawing layer how large the group's bitmap
/// has to be (see `feather_gfx::Surface::push_opacity`), and `Page::paint`
/// skips a group out of view whole.
///
/// Groups with `position: fixed` or sticky content inside, or a canvas-wide
/// background, are left as they are, and so is a list whose levels do not
/// match.
pub(crate) fn bound_opacity_groups(list: &mut DisplayList, font_sizes: &[f32]) {
    // Room for anti-aliasing and for the snapping of the clip's edges.
    const MARGIN: f32 = 4.0;
    let mut bounds: Vec<Reach> = Vec::new();
    let mut filter_bounds: Vec<(u32, Reach)> = Vec::new();
    let mut levels: Vec<(Level, Reach)> = Vec::new();
    let mut reach = Reach::Nothing;
    for cmd in &list.cmds {
        if let Some(r) = cmd_reach(list, cmd, font_sizes) {
            reach = reach.union(r);
            continue;
        }
        let open = match *cmd {
            Cmd::PushOpacity(_) => {
                bounds.push(Reach::Nothing);
                Some(Level::Group(bounds.len() - 1))
            }
            Cmd::PushClip { x, y, w, h } => Some(Level::Clip([x, y, w, h])),
            Cmd::PushRoundedClip(i) => Some(Level::Clip(
                list.rounded_clips
                    .get(i as usize)
                    .map_or([0.0; 4], |c| c.rect),
            )),
            Cmd::PushClipPath(i) => Some(Level::ClipPath(
                list.clip_paths
                    .get(i as usize)
                    .map_or([0.0; 4], |c| c.bounds),
            )),
            Cmd::PushFilterLayer(i) => Some(Level::FilterLayer(i)),
            Cmd::PushTransform(i) => Some(Level::Transform(i)),
            Cmd::ScrollBegin { max_x, max_y, .. } => Some(Level::Scroll(max_x, max_y)),
            Cmd::FixedBegin | Cmd::StickyBegin(_) => Some(Level::Moving),
            _ => None,
        };
        if let Some(level) = open {
            levels.push((level, reach));
            reach = Reach::Nothing;
            continue;
        }
        let Some((level, outer)) = levels.pop() else {
            return;
        };
        let matches = matches!(
            (cmd, &level),
            (Cmd::PopOpacity, Level::Group(_))
                | (Cmd::PopClip | Cmd::PopRoundedClip, Level::Clip(_))
                | (Cmd::PopClipPath, Level::ClipPath(_))
                | (Cmd::PopFilterLayer, Level::FilterLayer(_))
                | (Cmd::PopTransform, Level::Transform(_))
                | (Cmd::ScrollEnd, Level::Scroll(..))
                | (Cmd::FixedEnd | Cmd::StickyEnd, Level::Moving)
        );
        if !matches {
            return;
        }
        let inner = match level {
            Level::Group(index) => {
                bounds[index] = reach;
                reach
            }
            Level::Clip(clip) | Level::ClipPath(clip) => reach.clipped(clip),
            Level::FilterLayer(i) => {
                filter_bounds.push((i, reach));
                match (reach, list.filter_layers.get(i as usize)) {
                    (Reach::Area(a), Some(fl)) => {
                        let start = fl.ops_start as usize;
                        let end = fl.ops_start.saturating_add(fl.ops_len) as usize;
                        let ops = list.filter_ops.get(start..end).unwrap_or(&[]);
                        let (ml, mt, mr, mb) = filter_halo_margins(ops);
                        Reach::of(a[0] - ml, a[1] - mt, a[2] + mr, a[3] + mb)
                    }
                    (r, _) => r,
                }
            }
            Level::Transform(i) => match list.transforms.get(i as usize) {
                Some(tx) => reach.transformed(tx),
                None => reach,
            },
            Level::Scroll(max_x, max_y) => match reach {
                Reach::Area(a) if max_x.is_finite() && max_y.is_finite() => Reach::of(
                    a[0] - max_x.max(0.0),
                    a[1] - max_y.max(0.0),
                    a[2],
                    a[3],
                ),
                Reach::Nothing => Reach::Nothing,
                _ => Reach::Anywhere,
            },
            Level::Moving => match reach {
                Reach::Nothing => Reach::Nothing,
                _ => Reach::Anywhere,
            },
        };
        reach = outer.union(inner);
    }
    if !levels.is_empty() {
        return;
    }
    // Expand each filter layer's bounds to cover any overflowing painted children.
    for (i, r) in filter_bounds {
        if let (Some(fl), Reach::Area(a)) = (list.filter_layers.get_mut(i as usize), r) {
            let combined = Reach::rect(fl.bounds).union(Reach::Area(a));
            if let Reach::Area([x0, y0, x1, y1]) = combined {
                fl.bounds = [x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0)];
            }
        }
    }
    let bounded = bounds
        .iter()
        .filter(|b| matches!(b, Reach::Area(_)))
        .count();
    if bounded == 0 {
        return;
    }
    let mut cmds = Vec::with_capacity(list.cmds.len() + 2 * bounded);
    let mut group = 0usize;
    let mut open: Vec<bool> = Vec::new();
    for cmd in &list.cmds {
        match *cmd {
            Cmd::PushOpacity(_) => {
                cmds.push(*cmd);
                let area = match bounds.get(group) {
                    Some(Reach::Area(a)) => Some(*a),
                    _ => None,
                };
                group += 1;
                open.push(area.is_some());
                if let Some([x0, y0, x1, y1]) = area {
                    cmds.push(Cmd::PushClip {
                        x: x0 - MARGIN,
                        y: y0 - MARGIN,
                        w: x1 - x0 + 2.0 * MARGIN,
                        h: y1 - y0 + 2.0 * MARGIN,
                    });
                }
            }
            Cmd::PopOpacity => {
                if open.pop() == Some(true) {
                    cmds.push(Cmd::PopClip);
                }
                cmds.push(*cmd);
            }
            _ => cmds.push(*cmd),
        }
    }
    list.cmds = cmds;
}

//! Drawing a parsed document: the tree walk, paint servers (gradients and
//! patterns), clip paths, masks, markers, filters, text, images and
//! group effects. Geometry is filled and stroked by `feather-canvas`'s
//! rasteriser ([`feather_canvas::scan`]), the engine's only one.
//!
//! The walk is an explicit stack of operations, so documents of any depth
//! never grow the native stack. Masks, pattern tiles and SVG images are
//! drawn by a nested walk onto their own surface; nesting is capped at
//! [`MAX_NESTING`] levels, references that form a cycle are not followed,
//! and every allocation is fallible and counted against a budget.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use feather_canvas::scan;
use feather_canvas::{
    FillRule as CFillRule, LineCap as CLineCap, LineJoin as CLineJoin, Point as CPoint,
    Subpath as CSubpath, Transform2D,
};

use crate::filter::{self, Mapping};
use crate::paint::{
    ComputedStyle, Display, FillRule, GradientSampler, Length, LineCap, LineJoin, Paint,
    PaintFallback, PaintLayer, Rgba, Units, Visibility,
};
use crate::path::{BBox, Path, PathSegment, Point, Subpath};
use crate::text::{self, FontCache};
use crate::transform::Transform;
use crate::{
    ExternalImage, MarkerUnits, Orient, RenderOptions, SvgDocument, SvgError, SvgNodeKind, ViewBox,
    compute_viewbox_transform,
};

/// Maximum pixels allowed for a single `render_rgba` call (64M pixels = 256 MiB RGBA).
pub const MAX_RENDER_PIXELS: usize = 64 * 1024 * 1024;

/// Most elements visited (instances included) while drawing one document.
const MAX_RENDER_NODES: usize = 200_000;
/// Most nested `use` / marker / paint-server instances at once.
const MAX_ACTIVE: usize = 32;
/// Most offscreen layers at once in one walk.
const MAX_LAYER_DEPTH: usize = 16;
/// Most clip masks at once in one layer.
const MAX_CLIP_DEPTH: usize = 16;
/// Most nested walks at once (mask in pattern in mask ...).
const MAX_NESTING: usize = 6;
/// Most SVG images inside SVG images.
const MAX_IMAGE_DEPTH: usize = 3;
/// Most bytes of layers, masks and tiles alive at once, beyond the target.
const MAX_LIVE_BYTES: usize = 384 * 1024 * 1024;
/// Most pixels of offscreen surfaces made while drawing one document.
const MAX_OFFSCREEN_WORK: usize = 256 * 1024 * 1024;
/// Largest side and area of a pattern tile, in pixels.
const MAX_TILE_SIDE: f64 = 2048.0;
const MAX_TILE_PIXELS: f64 = 4.0 * 1024.0 * 1024.0;
/// Most marker instances drawn in one document.
const MAX_MARKERS: usize = 20_000;
/// Most pixels of one decoded image.
const MAX_IMAGE_PIXELS: usize = 16 * 1024 * 1024;
/// Most images kept decoded while drawing one document.
const MAX_CACHED_IMAGES: usize = 64;
/// Longest `href` chain followed for a pattern.
const MAX_HREF_CHAIN: usize = 16;

// ============================================================================
// Surfaces
// ============================================================================

/// A premultiplied RGBA8 surface the size of the walk's target, with the
/// rectangle drawn into so far.
struct Surface {
    data: Vec<u8>,
    dirty: Dirty,
}

#[derive(Clone, Copy, Debug)]
struct Dirty {
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
}

impl Dirty {
    const EMPTY: Self = Self {
        x0: usize::MAX,
        y0: usize::MAX,
        x1: 0,
        y1: 0,
    };

    #[inline]
    fn add(&mut self, y: usize, x0: usize, x1: usize) {
        self.x0 = self.x0.min(x0);
        self.x1 = self.x1.max(x1);
        self.y0 = self.y0.min(y);
        self.y1 = self.y1.max(y + 1);
    }

    fn is_empty(self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }
}

fn try_zeroed<T: Clone + Default>(len: usize) -> Option<Vec<T>> {
    let mut v = Vec::new();
    v.try_reserve_exact(len).ok()?;
    v.resize(len, T::default());
    Some(v)
}

/// One walk's target: its layer stack and, per layer, a stack of clip
/// masks (each already intersected with the one below it).
struct Target {
    w: u32,
    h: u32,
    layers: Vec<Surface>,
    clips: Vec<Vec<Vec<u8>>>,
    row: Vec<f32>,
}

impl Target {
    fn new(w: u32, h: u32, data: Vec<u8>) -> Option<Self> {
        Some(Self {
            w,
            h,
            layers: vec![Surface {
                data,
                dirty: Dirty::EMPTY,
            }],
            clips: vec![Vec::new()],
            row: try_zeroed(w as usize)?,
        })
    }

    fn pixels(&self) -> usize {
        self.w as usize * self.h as usize
    }

    fn clip(&self) -> Option<&[u8]> {
        self.clips
            .last()
            .and_then(|s| s.last())
            .filter(|m| !m.is_empty())
            .map(Vec::as_slice)
    }

    /// Intersects `mask` with the current clip.
    fn intersect(&self, mask: &mut [u8]) {
        if let Some(c) = self.clip() {
            for (d, &s) in mask.iter_mut().zip(c) {
                *d = mul_u8(*d, s);
            }
        }
    }
}

#[inline]
fn mul_u8(a: u8, b: u8) -> u8 {
    ((u16::from(a) * u16::from(b) + 127) / 255) as u8
}

/// Source-over of premultiplied `s` scaled by `cov` onto premultiplied `dst`.
#[inline]
fn over(dst: &mut [u8], s: [f32; 4], cov: f32) {
    let a = s[3] * cov;
    if a <= 0.0 {
        return;
    }
    let inv = 1.0 - a;
    for c in 0..3 {
        let v = s[c] * cov * 255.0 + f32::from(dst[c]) * inv;
        dst[c] = (v + 0.5).clamp(0.0, 255.0) as u8;
    }
    let v = a * 255.0 + f32::from(dst[3]) * inv;
    dst[3] = (v + 0.5).clamp(0.0, 255.0) as u8;
}

fn to_canvas_transform(t: Transform) -> Transform2D {
    let [a, b, c, d, e, f] = t.0;
    Transform2D::new(a, b, c, d, e, f)
}

fn to_canvas_subpaths(subs: &[Subpath]) -> Vec<CSubpath> {
    subs.iter()
        .map(|s| CSubpath {
            points: s.points.iter().map(|p| CPoint { x: p.x, y: p.y }).collect(),
            closed: s.closed,
        })
        .collect()
}

fn canvas_rule(r: FillRule) -> CFillRule {
    match r {
        FillRule::NonZero => CFillRule::NonZero,
        FillRule::EvenOdd => CFillRule::EvenOdd,
    }
}

/// Calls `f(y, x, coverage)` for every pixel `subs` covers.
fn cover<F: FnMut(usize, usize, f32)>(
    w: u32,
    h: u32,
    row: &mut [f32],
    subs: &[CSubpath],
    ctm: Transform,
    rule: CFillRule,
    mut f: F,
) {
    if !ctm.is_finite() || subs.is_empty() {
        return;
    }
    scan::fill(
        subs,
        to_canvas_transform(ctm),
        rule,
        w,
        h,
        row,
        |y, x0, x1, cov| {
            for (x, &c) in cov.iter().enumerate().take(x1 as usize).skip(x0 as usize) {
                let c = c.clamp(0.0, 1.0);
                if c > 0.0 {
                    f(y as usize, x, c);
                }
            }
        },
    );
}

fn rect_subpath(x: f64, y: f64, w: f64, h: f64) -> Vec<CSubpath> {
    vec![CSubpath {
        points: vec![
            CPoint { x, y },
            CPoint { x: x + w, y },
            CPoint { x: x + w, y: y + h },
            CPoint { x, y: y + h },
        ],
        closed: true,
    }]
}

// ============================================================================
// Paint sources
// ============================================================================

/// Premultiplied RGBA8 pixels drawn as a paint.
struct ImagePaint {
    px: Vec<u8>,
    w: usize,
    h: usize,
    /// Device pixels to image pixels.
    inv: Transform,
    /// Repeat (a pattern) rather than clamp at the edges.
    wrap: bool,
    opacity: f32,
}

impl ImagePaint {
    fn fetch(&self, x: i64, y: i64) -> [f32; 4] {
        let (w, h) = (self.w as i64, self.h as i64);
        let (x, y) = if self.wrap {
            (x.rem_euclid(w), y.rem_euclid(h))
        } else {
            (x.clamp(0, w - 1), y.clamp(0, h - 1))
        };
        let o = (y as usize * self.w + x as usize) * 4;
        let p = &self.px[o..o + 4];
        [
            f32::from(p[0]),
            f32::from(p[1]),
            f32::from(p[2]),
            f32::from(p[3]),
        ]
    }

    fn sample(&self, x: f64, y: f64) -> [f32; 4] {
        let (u, v) = self.inv.apply(x, y);
        if !u.is_finite() || !v.is_finite() || self.w == 0 || self.h == 0 {
            return [0.0; 4];
        }
        let (u, v) = (u - 0.5, v - 0.5);
        let (u0, v0) = (u.floor(), v.floor());
        let (fx, fy) = ((u - u0) as f32, (v - v0) as f32);
        let (u0, v0) = (u0.clamp(-1e9, 1e9) as i64, v0.clamp(-1e9, 1e9) as i64);
        let a = self.fetch(u0, v0);
        let b = self.fetch(u0 + 1, v0);
        let c = self.fetch(u0, v0 + 1);
        let d = self.fetch(u0 + 1, v0 + 1);
        let k = self.opacity / 255.0;
        let mut out = [0.0f32; 4];
        for i in 0..4 {
            let top = a[i] + (b[i] - a[i]) * fx;
            let bot = c[i] + (d[i] - c[i]) * fx;
            out[i] = (top + (bot - top) * fy) * k;
        }
        out
    }
}

enum Sampler {
    /// Premultiplied colour.
    Solid([f32; 4]),
    Gradient(GradientSampler),
    Image(ImagePaint),
}

fn premul(c: Rgba) -> [f32; 4] {
    let a = f32::from(c.a) / 255.0;
    [
        f32::from(c.r) / 255.0 * a,
        f32::from(c.g) / 255.0 * a,
        f32::from(c.b) / 255.0 * a,
        a,
    ]
}

impl Sampler {
    #[inline]
    fn sample(&self, x: f64, y: f64) -> [f32; 4] {
        match self {
            Sampler::Solid(c) => *c,
            Sampler::Gradient(g) => premul(g.sample(x, y)),
            Sampler::Image(i) => i.sample(x, y),
        }
    }
}

// ============================================================================
// The walk
// ============================================================================

#[derive(Clone)]
struct Frame {
    ctm: Transform,
    style: Rc<ComputedStyle>,
    viewport: (f64, f64),
    /// What `context-fill` and `context-stroke` mean here.
    context: Option<Rc<ContextPaint>>,
}

/// The fill and stroke of a context element. They resolve where they are
/// used: `currentColor` and bounding boxes are those of the element that
/// says `context-fill` (as browsers do).
struct ContextPaint {
    fill: Paint,
    stroke: Paint,
}

impl ContextPaint {
    /// The context `style` sets for its content; its own context paints
    /// come from `outer`.
    fn of(style: &ComputedStyle, outer: Option<&ContextPaint>) -> Self {
        let pick = |p: &Paint| -> Paint {
            match p {
                Paint::ContextFill => outer.map_or(Paint::None, |o| o.fill.clone()),
                Paint::ContextStroke => outer.map_or(Paint::None, |o| o.stroke.clone()),
                _ => p.clone(),
            }
        };
        Self {
            fill: pick(&style.fill),
            stroke: pick(&style.stroke),
        }
    }
}

/// What happens when a layer ends.
struct LayerEnd {
    opacity: f64,
    /// Per-pixel coverage `0..=255` from a `<mask>`.
    mask: Option<Vec<u8>>,
    /// A `<filter>` node and how the element maps to pixels.
    filter: Option<(u32, Mapping)>,
    /// `mix-blend-mode`.
    blend: feather_canvas::CompositeOperation,
}

enum Op {
    Enter {
        idx: u32,
        from_use: bool,
        use_size: (Option<f64>, Option<f64>),
    },
    PushFrame(Box<Frame>),
    PopFrame,
    /// Pushes a clip to the rectangle `(x, y, w, h)` under `ctm`.
    ClipRect {
        ctm: Transform,
        rect: (f64, f64, f64, f64),
    },
    PopClip,
    PopLayer(Box<LayerEnd>),
    PushActive(u32),
    PopActive,
    /// Paints one layer of the shape `idx` with the top frame.
    Shape {
        idx: u32,
        layer: PaintLayer,
    },
    Text {
        idx: u32,
    },
    Image {
        idx: u32,
    },
}

/// A picture an `<image>` shows.
enum Loaded {
    /// Premultiplied RGBA8.
    Raster {
        w: usize,
        h: usize,
        px: Vec<u8>,
    },
    Svg(Arc<SvgDocument>),
}

struct Renderer<'a> {
    doc: &'a SvgDocument,
    options: &'a RenderOptions<'a>,
    fonts: FontCache<'a>,
    image_depth: usize,
    nesting: usize,
    visited: usize,
    exhausted: bool,
    /// Resource and `use` target nodes being instantiated, for cycles.
    active: Vec<u32>,
    live_bytes: usize,
    offscreen_work: usize,
    markers: usize,
    images: HashMap<String, Option<Rc<Loaded>>>,
    /// The flattened geometry of the shape being painted.
    shape_cache: Option<ShapeGeom>,
    /// For a document drawn in a host's box ([`RenderOptions::viewport`]):
    /// device pixels per CSS pixel on each axis, and the box in CSS pixels.
    hosted: Option<(f64, f64, f64, f64)>,
    /// The host's coordinate space (CSS pixels, after the root's own
    /// transform) to device pixels: what `vector-effect:
    /// non-scaling-stroke` strokes in. Identity (device space) otherwise.
    host: Transform,
}

struct ShapeGeom {
    idx: u32,
    ctm: Transform,
    viewport: (f64, f64),
    subs: Vec<Subpath>,
    bbox: Option<BBox>,
}

/// Renders `doc` into a straight-alpha RGBA buffer of size `width * height * 4`.
pub(crate) fn render_document(
    doc: &SvgDocument,
    width: u32,
    height: u32,
    options: &RenderOptions<'_>,
    image_depth: usize,
) -> Result<Vec<u8>, SvgError> {
    render_document_par(doc, width, height, options, image_depth, None)
}

/// As [`render_document`], with `par` in place of the root's
/// `preserveAspectRatio` (an `<image>` showing the document sets it).
pub(crate) fn render_document_par(
    doc: &SvgDocument,
    width: u32,
    height: u32,
    options: &RenderOptions<'_>,
    image_depth: usize,
    par: Option<crate::PreserveAspectRatio>,
) -> Result<Vec<u8>, SvgError> {
    if width == 0 || height == 0 {
        return Err(SvgError::InvalidDimensions);
    }
    let pixels = u64::from(width) * u64::from(height);
    if pixels > MAX_RENDER_PIXELS as u64 {
        return Err(SvgError::TooLarge);
    }
    let len = (pixels as usize).checked_mul(4).ok_or(SvgError::TooLarge)?;
    let data: Vec<u8> = try_zeroed(len).ok_or(SvgError::OutOfMemory)?;
    if doc.nodes.is_empty() {
        return Ok(data);
    }
    let (tw, th) = (f64::from(width), f64::from(height));
    let hosted = match options.viewport {
        Some((vw, vh))
            if image_depth == 0 && vw.is_finite() && vh.is_finite() && vw > 0.0 && vh > 0.0 =>
        {
            Some((tw / vw, th / vh, vw, vh))
        }
        _ => None,
    };
    let (ctm, viewport) = match doc.root_view_box {
        Some(vb) => {
            if vb.width <= 0.0 || vb.height <= 0.0 {
                return Ok(data);
            }
            (
                compute_viewbox_transform(
                    vb,
                    tw,
                    th,
                    par.unwrap_or(doc.root_preserve_aspect_ratio),
                ),
                (vb.width, vb.height),
            )
        }
        None => {
            let (iw, ih) = hosted
                .map(|(_, _, vw, vh)| (vw, vh))
                .unwrap_or((doc.intrinsic_width, doc.intrinsic_height));
            if iw <= 0.0 || ih <= 0.0 {
                return Ok(data);
            }
            (Transform::scale(tw / iw, th / ih), (iw, ih))
        }
    };
    let mut target = Target::new(width, height, data).ok_or(SvgError::OutOfMemory)?;
    let mut r = Renderer {
        doc,
        options,
        fonts: FontCache::new(options),
        image_depth,
        nesting: 0,
        visited: 0,
        exhausted: false,
        active: Vec::new(),
        live_bytes: 0,
        offscreen_work: 0,
        markers: 0,
        images: HashMap::new(),
        shape_cache: None,
        hosted,
        host: Transform::IDENTITY,
    };
    let frame = Frame {
        ctm,
        style: Rc::new(ComputedStyle::default()),
        viewport,
        context: None,
    };
    r.run(
        &mut target,
        frame,
        vec![Op::Enter {
            idx: 0,
            from_use: false,
            use_size: (None, None),
        }],
    );
    let mut out = target
        .layers
        .into_iter()
        .next()
        .map(|s| s.data)
        .ok_or(SvgError::OutOfMemory)?;
    unpremultiply(&mut out);
    Ok(out)
}

fn unpremultiply(data: &mut [u8]) {
    for px in data.as_chunks_mut::<4>().0 {
        let a = px[3];
        if a == 0 {
            px[..3].fill(0);
        } else if a < 255 {
            let a32 = u32::from(a);
            for c in &mut px[..3] {
                *c = ((u32::from(*c) * 255 + a32 / 2) / a32).min(255) as u8;
            }
        }
    }
}

fn premultiply(data: &mut [u8]) {
    for px in data.as_chunks_mut::<4>().0 {
        let a = u16::from(px[3]);
        if a < 255 {
            for c in &mut px[..3] {
                *c = ((u16::from(*c) * a + 127) / 255) as u8;
            }
        }
    }
}

fn children_of(doc: &SvgDocument, idx: u32) -> Vec<u32> {
    let mut out = Vec::new();
    let mut c = doc.nodes.get(idx as usize).and_then(|n| n.first_child);
    while let Some(k) = c {
        out.push(k);
        c = doc.nodes.get(k as usize).and_then(|n| n.next_sibling);
    }
    out
}

fn vdiag(viewport: (f64, f64)) -> f64 {
    (viewport.0 * viewport.0 + viewport.1 * viewport.1).sqrt() * std::f64::consts::FRAC_1_SQRT_2
}

fn bbox_transform(b: BBox) -> Option<Transform> {
    let (w, h) = (b.width(), b.height());
    (w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite())
        .then_some(Transform([w, 0.0, 0.0, h, b.min_x, b.min_y]))
}

fn push_enter_children(ops: &mut Vec<Op>, kids: &[u32]) {
    for &k in kids.iter().rev() {
        ops.push(Op::Enter {
            idx: k,
            from_use: false,
            use_size: (None, None),
        });
    }
}

impl<'a> Renderer<'a> {
    fn reserve(&mut self, bytes: usize) -> bool {
        if self.live_bytes.saturating_add(bytes) > MAX_LIVE_BYTES {
            return false;
        }
        self.live_bytes += bytes;
        true
    }

    fn release(&mut self, bytes: usize) {
        self.live_bytes = self.live_bytes.saturating_sub(bytes);
    }

    fn node_of_kind(&self, id: &str, want: fn(&SvgNodeKind) -> bool) -> Option<u32> {
        let &idx = self.doc.id_map.get(id)?;
        let node = self.doc.nodes.get(idx as usize)?;
        want(&node.kind).then_some(idx)
    }

    fn run(&mut self, t: &mut Target, frame: Frame, mut ops: Vec<Op>) {
        let mut frames: Vec<Frame> = vec![frame];
        while let Some(op) = ops.pop() {
            match op {
                Op::Enter {
                    idx,
                    from_use,
                    use_size,
                } => {
                    if self.exhausted {
                        continue;
                    }
                    self.visited += 1;
                    if self.visited > MAX_RENDER_NODES {
                        self.exhausted = true;
                        continue;
                    }
                    self.enter(t, &mut frames, &mut ops, idx, from_use, use_size);
                }
                Op::PushFrame(f) => frames.push(*f),
                Op::PopFrame => {
                    if frames.len() > 1 {
                        frames.pop();
                    }
                }
                Op::ClipRect { ctm, rect } => {
                    let mask = self.rect_mask(t, ctm, rect);
                    push_clip(t, mask);
                }
                Op::PopClip => {
                    if let Some(scope) = t.clips.last_mut()
                        && let Some(m) = scope.pop()
                    {
                        self.release(m.len());
                    }
                }
                Op::PopLayer(end) => self.end_layer(t, *end),
                Op::PushActive(i) => self.active.push(i),
                Op::PopActive => {
                    self.active.pop();
                }
                Op::Shape { idx, layer } => {
                    if let Some(f) = frames.last().cloned() {
                        match layer {
                            PaintLayer::Markers => self.push_markers(idx, &f, &mut ops),
                            _ => self.paint_shape(t, idx, &f, layer),
                        }
                    }
                }
                Op::Text { idx } => {
                    if let Some(f) = frames.last().cloned() {
                        self.paint_text(t, idx, &f);
                    }
                }
                Op::Image { idx } => {
                    if let Some(f) = frames.last().cloned() {
                        self.paint_image(t, idx, &f);
                    }
                }
            }
        }
        // Unwind anything left (a budget stop): composite open layers.
        while t.layers.len() > 1 {
            self.end_layer(
                t,
                LayerEnd {
                    opacity: 1.0,
                    mask: None,
                    filter: None,
                    blend: feather_canvas::CompositeOperation::SourceOver,
                },
            );
        }
    }

    #[allow(clippy::too_many_lines)]
    fn enter(
        &mut self,
        t: &mut Target,
        frames: &mut Vec<Frame>,
        ops: &mut Vec<Op>,
        idx: u32,
        from_use: bool,
        use_size: (Option<f64>, Option<f64>),
    ) {
        let doc = self.doc;
        let Some(node) = doc.nodes.get(idx as usize) else {
            return;
        };
        if !node.condition {
            return;
        }
        match &node.kind {
            SvgNodeKind::Defs
            | SvgNodeKind::ClipPath { .. }
            | SvgNodeKind::Mask(_)
            | SvgNodeKind::Pattern(_)
            | SvgNodeKind::Marker(_)
            | SvgNodeKind::Filter(_)
            | SvgNodeKind::TSpan(_)
            | SvgNodeKind::TextPath(_)
            | SvgNodeKind::TextRun(_) => return,
            SvgNodeKind::Viewport {
                is_symbol: true, ..
            } if !from_use => return,
            _ => {}
        }
        let Some(parent) = frames.last().cloned() else {
            return;
        };
        let local = doc.style_of(node.style_idx);
        let style = parent.style.inherit_and_apply(local);
        if style.display == Display::None {
            return;
        }
        let viewport = parent.viewport;
        let mut tf = local.css_transform.unwrap_or(node.transform);
        if let Some(g) = local.geometry.as_deref()
            && g.origin.is_some()
            && tf != Transform::IDENTITY
        {
            let reference = if g.fill_box == Some(true) {
                self.element_bbox(idx, viewport, &style)
                    .map(|b| (b.min_x, b.min_y, b.width(), b.height()))
            } else {
                None
            };
            tf = with_origin(
                tf,
                g,
                reference.unwrap_or((0.0, 0.0, viewport.0, viewport.1)),
            );
        }
        let ctm = match self.hosted {
            // The root of a document in a host's box: its transform is the
            // box's, in CSS pixels about the box's centre, outside the
            // viewBox (`device = D * C * D^-1 * viewBox mapping`).
            Some((sx, sy, vw, vh)) if idx == 0 && !from_use => {
                let d = Transform::scale(sx, sy);
                let c = Transform::translate(vw / 2.0, vh / 2.0)
                    .multiply(local.css_transform.unwrap_or(node.transform))
                    .multiply(Transform::translate(-vw / 2.0, -vh / 2.0));
                let Some(d_inv) = d.invert() else {
                    return;
                };
                self.host = d.multiply(c);
                d.multiply(c).multiply(d_inv).multiply(parent.ctm)
            }
            _ => parent.ctm.multiply(tf),
        };
        if !ctm.is_finite() {
            return;
        }
        let opacity = style.opacity.clamp(0.0, 1.0);
        if opacity <= 0.0 {
            return;
        }

        // Group effects: filter, clip, mask, opacity.
        let mask_idx = style
            .mask
            .as_deref()
            .and_then(|id| self.node_of_kind(id, |k| matches!(k, SvgNodeKind::Mask(_))));
        let filter_idx = style
            .filter
            .as_deref()
            .and_then(|id| self.node_of_kind(id, |k| matches!(k, SvgNodeKind::Filter(_))));
        let clip_idx = style
            .clip_path
            .as_deref()
            .and_then(|id| self.node_of_kind(id, |k| matches!(k, SvgNodeKind::ClipPath { .. })));
        let mut bbox_cache: Option<Option<BBox>> = None;
        let mut bbox = |r: &mut Self| -> Option<BBox> {
            *bbox_cache.get_or_insert_with(|| r.element_bbox(idx, viewport, &style))
        };

        let mut clip = match clip_idx {
            Some(c) if t.clips.last().is_some_and(|s| s.len() < MAX_CLIP_DEPTH) => {
                let b = bbox(self);
                self.build_clip(t, c, ctm, b, viewport, 0)
            }
            _ => None,
        };
        let blends = style.blend_mode != feather_canvas::CompositeOperation::SourceOver;
        let wants_layer = opacity < 1.0
            || mask_idx.is_some()
            || filter_idx.is_some()
            || blends
            || (style.isolate
                && matches!(node.kind, SvgNodeKind::Group | SvgNodeKind::Viewport { .. }));
        let layer_bytes = t.pixels() * 4;
        let mut layered = false;
        if wants_layer && t.layers.len() < MAX_LAYER_DEPTH && self.reserve(layer_bytes) {
            if let Some(data) = try_zeroed::<u8>(layer_bytes) {
                let b = if mask_idx.is_some() || filter_idx.is_some() {
                    bbox(self)
                } else {
                    None
                };
                let mask = mask_idx.and_then(|m| self.build_mask(t, m, ctm, b, viewport));
                let filter = filter_idx.map(|f| {
                    (
                        f,
                        Mapping {
                            ctm,
                            bbox: b,
                            viewport,
                        },
                    )
                });
                if let Some(c) = clip.take() {
                    ops.push(Op::PopClip);
                    if self.reserve(c.len()) {
                        push_clip(t, c);
                    } else {
                        push_clip(t, Vec::new());
                    }
                }
                t.layers.push(Surface {
                    data,
                    dirty: Dirty::EMPTY,
                });
                t.clips.push(Vec::new());
                ops.push(Op::PopLayer(Box::new(LayerEnd {
                    opacity,
                    mask,
                    filter,
                    blend: style.blend_mode,
                })));
                layered = true;
            } else {
                self.release(layer_bytes);
            }
        }
        if !layered && let Some(c) = clip {
            if self.reserve(c.len()) {
                push_clip(t, c);
            } else {
                push_clip(t, Vec::new());
            }
            ops.push(Op::PopClip);
        }
        let style = Rc::new(style);

        match &node.kind {
            SvgNodeKind::Group => {
                frames.push(Frame {
                    ctm,
                    style,
                    viewport,
                    context: parent.context.clone(),
                });
                ops.push(Op::PopFrame);
                push_enter_children(ops, &children_of(doc, idx));
            }
            SvgNodeKind::Switch => {
                frames.push(Frame {
                    ctm,
                    style,
                    viewport,
                    context: parent.context.clone(),
                });
                ops.push(Op::PopFrame);
                let chosen = children_of(doc, idx).into_iter().find(|&k| {
                    doc.nodes
                        .get(k as usize)
                        .is_some_and(|n| n.condition && !matches!(n.kind, SvgNodeKind::TextRun(_)))
                });
                if let Some(k) = chosen {
                    push_enter_children(ops, &[k]);
                }
            }
            SvgNodeKind::Viewport {
                x,
                y,
                width,
                height,
                view_box,
                preserve_aspect_ratio,
                is_symbol,
            } => {
                if idx == 0 && !from_use {
                    frames.push(Frame {
                        ctm,
                        style,
                        viewport,
                        context: parent.context.clone(),
                    });
                    ops.push(Op::PopFrame);
                    push_enter_children(ops, &children_of(doc, idx));
                    return;
                }
                let geom = doc.style_of(node.style_idx).geometry.as_deref();
                let pick = |own: Option<Length>, css: Option<Option<Length>>| match css {
                    Some(Some(l)) => Some(l),
                    _ => own,
                };
                // CSS `width` / `height` do not size an inner `<svg>`
                // (only the attributes do); `x` / `y` apply.
                let (gx, gy, gw, gh) = match geom {
                    Some(g) => (g.x, g.y, None::<Length>, None::<Length>),
                    None => (None, None, None, None),
                };
                let (ox, oy) = if *is_symbol {
                    (
                        gx.map_or(0.0, |l| l.resolve(viewport.0)),
                        gy.map_or(0.0, |l| l.resolve(viewport.1)),
                    )
                } else {
                    (
                        pick(Some(*x), Some(gx)).map_or(0.0, |l| l.resolve(viewport.0)),
                        pick(Some(*y), Some(gy)).map_or(0.0, |l| l.resolve(viewport.1)),
                    )
                };
                let w = use_size
                    .0
                    .or_else(|| pick(*width, Some(gw)).map(|l| l.resolve(viewport.0)))
                    .unwrap_or(viewport.0);
                let h = use_size
                    .1
                    .or_else(|| pick(*height, Some(gh)).map(|l| l.resolve(viewport.1)))
                    .unwrap_or(viewport.1);
                if w <= 0.0 || h <= 0.0 {
                    return;
                }
                let base = ctm.multiply(Transform::translate(ox, oy));
                let (child_ctm, child_vp) = match view_box {
                    Some(vb) => {
                        if vb.width <= 0.0 || vb.height <= 0.0 {
                            return;
                        }
                        (
                            base.multiply(compute_viewbox_transform(
                                *vb,
                                w,
                                h,
                                *preserve_aspect_ratio,
                            )),
                            (vb.width, vb.height),
                        )
                    }
                    None => (base, (w, h)),
                };
                if style.overflow_visible != Some(true) {
                    ops.push(Op::PopClip);
                    let mask = self.rect_mask(t, base, (0.0, 0.0, w, h));
                    push_clip(t, mask);
                }
                frames.push(Frame {
                    ctm: child_ctm,
                    style,
                    viewport: child_vp,
                    context: parent.context.clone(),
                });
                ops.push(Op::PopFrame);
                push_enter_children(ops, &children_of(doc, idx));
            }
            SvgNodeKind::Use {
                href,
                x,
                y,
                width,
                height,
            } => {
                let Some(&target) = doc.id_map.get(href) else {
                    return;
                };
                if self.active.len() >= MAX_ACTIVE || self.active.contains(&target) {
                    return;
                }
                // The target must not contain this `use`.
                let mut p = Some(idx);
                let mut steps = 0;
                while let Some(i) = p {
                    if i == target || steps > 100_000 {
                        return;
                    }
                    steps += 1;
                    p = doc.nodes.get(i as usize).and_then(|n| n.parent);
                }
                let geom = doc.style_of(node.style_idx).geometry.as_deref();
                let gx = geom.and_then(|g| g.x).unwrap_or(*x);
                let gy = geom.and_then(|g| g.y).unwrap_or(*y);
                let use_ctm = ctm.multiply(Transform::translate(
                    gx.resolve(viewport.0),
                    gy.resolve(viewport.1),
                ));
                if !use_ctm.is_finite() {
                    return;
                }
                let size = (
                    width.map(|l| l.resolve(viewport.0)),
                    height.map(|l| l.resolve(viewport.1)),
                );
                self.active.push(target);
                ops.push(Op::PopActive);
                let context = Rc::new(ContextPaint::of(&style, parent.context.as_deref()));
                frames.push(Frame {
                    ctm: use_ctm,
                    style,
                    viewport,
                    context: Some(context),
                });
                ops.push(Op::PopFrame);
                ops.push(Op::Enter {
                    idx: target,
                    from_use: true,
                    use_size: size,
                });
            }
            SvgNodeKind::Shape(shape) => {
                if style.visibility != Visibility::Visible {
                    return;
                }
                let markers = shape.takes_markers()
                    && (style.marker_start.is_some()
                        || style.marker_mid.is_some()
                        || style.marker_end.is_some());
                let order = style.paint_order;
                frames.push(Frame {
                    ctm,
                    style,
                    viewport,
                    context: parent.context.clone(),
                });
                ops.push(Op::PopFrame);
                for &layer in order.iter().rev() {
                    if layer == PaintLayer::Markers && !markers {
                        continue;
                    }
                    ops.push(Op::Shape { idx, layer });
                }
            }
            SvgNodeKind::Text(_) => {
                frames.push(Frame {
                    ctm,
                    style,
                    viewport,
                    context: parent.context.clone(),
                });
                ops.push(Op::PopFrame);
                ops.push(Op::Text { idx });
            }
            SvgNodeKind::Image(_) => {
                if style.visibility != Visibility::Visible {
                    return;
                }
                frames.push(Frame {
                    ctm,
                    style,
                    viewport,
                    context: parent.context.clone(),
                });
                ops.push(Op::PopFrame);
                ops.push(Op::Image { idx });
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------------
    // Layers
    // ------------------------------------------------------------------

    fn end_layer(&mut self, t: &mut Target, end: LayerEnd) {
        if t.layers.len() < 2 {
            return;
        }
        let Some(mut layer) = t.layers.pop() else {
            return;
        };
        if let Some(scope) = t.clips.pop() {
            for m in scope {
                self.release(m.len());
            }
        }
        let layer_bytes = layer.data.len();
        let (w, h) = (t.w as usize, t.h as usize);
        if let Some(m) = &end.mask {
            self.release(m.len());
        }
        if let Some((fidx, map)) = &end.filter
            && !self.apply_filter(&mut layer, *fidx, map, w, h)
        {
            self.release(layer_bytes);
            return;
        }
        let d = layer.dirty;
        if !d.is_empty() {
            let op = end.opacity.clamp(0.0, 1.0) as f32;
            let clip = t
                .clips
                .last()
                .and_then(|s| s.last())
                .filter(|m| !m.is_empty());
            let Some(dst) = t.layers.last_mut() else {
                self.release(layer_bytes);
                return;
            };
            let (x1, y1) = (d.x1.min(w), d.y1.min(h));
            for y in d.y0..y1 {
                for x in d.x0..x1 {
                    let i = y * w + x;
                    let o = i * 4;
                    let a = layer.data[o + 3];
                    if a == 0 {
                        continue;
                    }
                    let mut f = op;
                    if let Some(m) = &end.mask {
                        f *= f32::from(m[i]) / 255.0;
                    }
                    if let Some(c) = clip {
                        f *= f32::from(c[i]) / 255.0;
                    }
                    if f <= 0.0 {
                        continue;
                    }
                    let s = [
                        f32::from(layer.data[o]) / 255.0,
                        f32::from(layer.data[o + 1]) / 255.0,
                        f32::from(layer.data[o + 2]) / 255.0,
                        f32::from(a) / 255.0,
                    ];
                    if end.blend == feather_canvas::CompositeOperation::SourceOver {
                        over(&mut dst.data[o..o + 4], s, f);
                    } else {
                        let px = &mut dst.data[o..o + 4];
                        let b = [
                            f32::from(px[0]) / 255.0,
                            f32::from(px[1]) / 255.0,
                            f32::from(px[2]) / 255.0,
                            f32::from(px[3]) / 255.0,
                        ];
                        let r = scan::blend([s[0] * f, s[1] * f, s[2] * f, s[3] * f], b, end.blend);
                        for (d, v) in px.iter_mut().zip(r) {
                            *d = (v * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
                        }
                    }
                }
            }
            dst.dirty.add(d.y0, d.x0, x1);
            dst.dirty.add(y1.saturating_sub(1).max(d.y0), d.x0, x1);
        }
        self.release(layer_bytes);
    }

    /// Runs a filter over `layer` in place. `false`: draw nothing.
    fn apply_filter(
        &mut self,
        layer: &mut Surface,
        fidx: u32,
        map: &Mapping,
        w: usize,
        h: usize,
    ) -> bool {
        let doc = self.doc;
        let Some(SvgNodeKind::Filter(def)) = doc.nodes.get(fidx as usize).map(|n| &n.kind) else {
            return true;
        };
        let Some(region) = filter::filter_region(def, map) else {
            return false;
        };
        let r = filter::device_rect(map.ctm, region);
        if !(r.0.is_finite() && r.1.is_finite() && r.2.is_finite() && r.3.is_finite()) {
            return false;
        }
        let x0 = r.0.round().clamp(0.0, w as f64) as usize;
        let y0 = r.1.round().clamp(0.0, h as f64) as usize;
        let x1 = r.2.round().clamp(0.0, w as f64) as usize;
        let y1 = r.3.round().clamp(0.0, h as f64) as usize;
        if x1 <= x0 || y1 <= y0 {
            return false;
        }
        let (fw, fh) = (x1 - x0, y1 - y0);
        if fw * fh > filter::MAX_FILTER_PIXELS {
            // Too large to filter: drawn unfiltered.
            return true;
        }
        let Some(mut src) = try_zeroed::<u8>(fw * fh * 4) else {
            return false;
        };
        for y in 0..fh {
            let so = ((y + y0) * w + x0) * 4;
            src[y * fw * 4..(y + 1) * fw * 4].copy_from_slice(&layer.data[so..so + fw * 4]);
        }
        let Some(out) = filter::apply(def, map, &src, fw as u32, fh as u32, x0 as i32, y0 as i32)
        else {
            return false;
        };
        layer.data.fill(0);
        for y in 0..fh {
            let o = ((y + y0) * w + x0) * 4;
            layer.data[o..o + fw * 4].copy_from_slice(&out[y * fw * 4..(y + 1) * fw * 4]);
        }
        layer.dirty = Dirty { x0, y0, x1, y1 };
        true
    }

    /// A clip to a rectangle under `ctm`, intersected with the current clip.
    fn rect_mask(&mut self, t: &mut Target, ctm: Transform, rect: (f64, f64, f64, f64)) -> Vec<u8> {
        let n = t.pixels();
        let mut mask: Vec<u8> = if self.reserve(n) {
            try_zeroed(n).unwrap_or_default()
        } else {
            Vec::new()
        };
        if mask.len() != n {
            // Out of budget: an unclipped copy of the current clip.
            return t.clip().map(<[u8]>::to_vec).unwrap_or_default();
        }
        let w = t.w as usize;
        let subs = rect_subpath(rect.0, rect.1, rect.2, rect.3);
        cover(
            t.w,
            t.h,
            &mut t.row,
            &subs,
            ctm,
            CFillRule::NonZero,
            |y, x, c| {
                mask[y * w + x] = (c * 255.0 + 0.5) as u8;
            },
        );
        t.intersect(&mut mask);
        mask
    }

    // ------------------------------------------------------------------
    // Painting
    // ------------------------------------------------------------------

    fn fill(
        &self,
        t: &mut Target,
        subs: &[CSubpath],
        ctm: Transform,
        rule: CFillRule,
        s: &Sampler,
    ) {
        let w = t.w as usize;
        let Some(surface) = t.layers.last_mut() else {
            return;
        };
        let clip = t
            .clips
            .last()
            .and_then(|sc| sc.last())
            .filter(|m| !m.is_empty());
        let data = &mut surface.data;
        let dirty = &mut surface.dirty;
        cover(t.w, t.h, &mut t.row, subs, ctm, rule, |y, x, c| {
            let i = y * w + x;
            let mut c = c;
            if let Some(m) = clip {
                let mv = m[i];
                if mv == 0 {
                    return;
                }
                c *= f32::from(mv) / 255.0;
            }
            let px = s.sample(x as f64 + 0.5, y as f64 + 0.5);
            if px[3] <= 0.0 {
                return;
            }
            over(&mut data[i * 4..i * 4 + 4], px, c);
            dirty.add(y, x, x + 1);
        });
    }

    /// The paint `paint` resolved for an element.
    #[allow(clippy::too_many_arguments)]
    fn sampler(
        &mut self,
        paint: &Paint,
        opacity: f64,
        current: Rgba,
        ctm: Transform,
        bbox: Option<BBox>,
        viewport: (f64, f64),
        context: Option<&ContextPaint>,
    ) -> Option<Sampler> {
        let opacity = opacity.clamp(0.0, 1.0);
        if opacity <= 0.0 {
            return None;
        }
        let solid = |c: Rgba| {
            let c = c.with_opacity(opacity);
            (c.a > 0).then(|| Sampler::Solid(premul(c)))
        };
        match paint {
            Paint::None => None,
            Paint::ContextFill | Paint::ContextStroke => {
                let c = context?;
                let p = if matches!(paint, Paint::ContextFill) {
                    &c.fill
                } else {
                    &c.stroke
                };
                if matches!(p, Paint::ContextFill | Paint::ContextStroke) {
                    return None;
                }
                let p = p.clone();
                self.sampler(&p, opacity, current, ctm, bbox, viewport, None)
            }
            Paint::Color(c) => solid(*c),
            Paint::CurrentColor => solid(current),
            Paint::Url { id, fallback } => {
                if self.doc.gradients.contains_key(id.as_str()) {
                    // A gradient that cannot be drawn (a singular
                    // transform) falls back.
                    if let Some(g) = GradientSampler::resolve(
                        id,
                        &self.doc.gradients,
                        ctm,
                        bbox,
                        viewport,
                        opacity,
                    ) {
                        return Some(Sampler::Gradient(g));
                    }
                } else if let Some(p) =
                    self.node_of_kind(id, |k| matches!(k, SvgNodeKind::Pattern(_)))
                {
                    return self.pattern(p, ctm, bbox, viewport, opacity);
                }
                match fallback {
                    Some(PaintFallback::Color(c)) => solid(*c),
                    Some(PaintFallback::CurrentColor) => solid(current),
                    Some(PaintFallback::None) | None => None,
                }
            }
        }
    }

    fn shape_geometry(&mut self, idx: u32, frame: &Frame) -> Option<(Vec<Subpath>, Option<BBox>)> {
        if let Some(g) = &self.shape_cache
            && g.idx == idx
            && g.ctm == frame.ctm
            && g.viewport == frame.viewport
        {
            return Some((g.subs.clone(), g.bbox));
        }
        let node = self.doc.nodes.get(idx as usize)?;
        let SvgNodeKind::Shape(shape) = &node.kind else {
            return None;
        };
        let geom = self.doc.style_of(node.style_idx).geometry.as_deref();
        let path = shape.to_path(frame.viewport, geom);
        let scale = frame.ctm.max_scale();
        if !scale.is_finite() || scale < 1e-9 || path.is_empty() {
            return None;
        }
        let subs = path.flatten((0.25 / scale).clamp(1e-4, 10.0));
        let bbox = Subpath::bounds(&subs);
        self.shape_cache = Some(ShapeGeom {
            idx,
            ctm: frame.ctm,
            viewport: frame.viewport,
            subs: subs.clone(),
            bbox,
        });
        Some((subs, bbox))
    }

    fn paint_shape(&mut self, t: &mut Target, idx: u32, frame: &Frame, layer: PaintLayer) {
        let Some((subs, bbox)) = self.shape_geometry(idx, frame) else {
            return;
        };
        let style = &frame.style;
        match layer {
            PaintLayer::Fill => self.fill_subpaths(t, &subs, bbox, frame, style, style.fill_rule),
            PaintLayer::Stroke => {
                // `pathLength` scales dash lengths to the real length.
                let scale = self
                    .doc
                    .nodes
                    .get(idx as usize)
                    .and_then(|n| n.path_length)
                    .map_or(1.0, |pl| polyline_length(&subs) / pl);
                self.stroke_subpaths(t, &subs, bbox, frame, style, scale);
            }
            PaintLayer::Markers => {}
        }
    }

    fn fill_subpaths(
        &mut self,
        t: &mut Target,
        subs: &[Subpath],
        bbox: Option<BBox>,
        frame: &Frame,
        style: &ComputedStyle,
        rule: FillRule,
    ) {
        if subs.is_empty() {
            return;
        }
        let Some(s) = self.sampler(
            &style.fill,
            style.fill_opacity,
            style.color,
            frame.ctm,
            bbox,
            frame.viewport,
            frame.context.as_deref(),
        ) else {
            return;
        };
        self.fill(
            t,
            &to_canvas_subpaths(subs),
            frame.ctm,
            canvas_rule(rule),
            &s,
        );
    }

    fn stroke_subpaths(
        &mut self,
        t: &mut Target,
        subs: &[Subpath],
        bbox: Option<BBox>,
        frame: &Frame,
        style: &ComputedStyle,
        dash_scale: f64,
    ) {
        let diag = vdiag(frame.viewport);
        let width = style.stroke_width.resolve(diag);
        if !(width > 0.0 && width.is_finite()) {
            return;
        }
        let Some(s) = self.sampler(
            &style.stroke,
            style.stroke_opacity,
            style.color,
            frame.ctm,
            bbox,
            frame.viewport,
            frame.context.as_deref(),
        ) else {
            return;
        };
        let mut dash: Vec<f64> = style
            .stroke_dasharray
            .as_ref()
            .map(|l| l.iter().map(|v| v.resolve(diag)).collect())
            .unwrap_or_default();
        if dash.iter().any(|v| *v < 0.0 || !v.is_finite()) || dash.iter().sum::<f64>() <= 0.0 {
            dash.clear();
        }
        if dash.len() % 2 == 1 {
            let copy = dash.clone();
            dash.extend(copy);
        }
        let dash_scale = if dash_scale.is_finite() && dash_scale > 0.0 {
            dash_scale
        } else {
            1.0
        };
        for d in &mut dash {
            *d *= dash_scale;
        }
        let offset = style.stroke_dashoffset.resolve(diag) * dash_scale;
        // A lone move-to draws nothing.
        let kept: Vec<Subpath> = subs
            .iter()
            .filter(|s| s.points.len() > 1 || s.closed)
            .cloned()
            .collect();
        if kept.is_empty() {
            return;
        }
        let cap = match style.stroke_linecap {
            LineCap::Butt => CLineCap::Butt,
            LineCap::Round => CLineCap::Round,
            LineCap::Square => CLineCap::Square,
        };
        let join = match style.stroke_linejoin {
            LineJoin::Miter => CLineJoin::Miter,
            LineJoin::Round => CLineJoin::Round,
            LineJoin::Bevel => CLineJoin::Bevel,
        };
        let (geom, ctm) = if style.non_scaling_stroke {
            // Stroked in the host's space: device pixels, or the CSS
            // pixels of the host's box after the root's transform.
            let host = self.host;
            let to_host = host
                .invert()
                .unwrap_or(Transform::IDENTITY)
                .multiply(frame.ctm);
            let dev: Vec<Subpath> = kept
                .iter()
                .map(|s| Subpath {
                    points: s
                        .points
                        .iter()
                        .map(|p| {
                            let (x, y) = to_host.apply(p.x, p.y);
                            Point::new(x, y)
                        })
                        .collect(),
                    closed: s.closed,
                })
                .collect();
            (dev, host)
        } else {
            (kept, frame.ctm)
        };
        let rings = scan::stroke(
            &to_canvas_subpaths(&geom),
            width,
            cap,
            join,
            style.stroke_miterlimit,
            &dash,
            offset,
            ctm.max_scale(),
        );
        self.fill(t, &rings, ctm, CFillRule::NonZero, &s);
    }

    // ------------------------------------------------------------------
    // Markers
    // ------------------------------------------------------------------

    fn push_markers(&mut self, idx: u32, frame: &Frame, ops: &mut Vec<Op>) {
        let doc = self.doc;
        let Some(node) = doc.nodes.get(idx as usize) else {
            return;
        };
        let SvgNodeKind::Shape(shape) = &node.kind else {
            return;
        };
        let style = &frame.style;
        let find = |id: &Option<String>| -> Option<u32> {
            id.as_deref()
                .and_then(|id| self.node_of_kind(id, |k| matches!(k, SvgNodeKind::Marker(_))))
                .filter(|m| !self.active.contains(m))
        };
        let (start, mid, end) = (
            find(&style.marker_start),
            find(&style.marker_mid),
            find(&style.marker_end),
        );
        if start.is_none() && mid.is_none() && end.is_none() {
            return;
        }
        let geom = doc.style_of(node.style_idx).geometry.as_deref();
        let path = shape.to_path(frame.viewport, geom);
        let inner: &[u32] = match shape {
            crate::ShapeKind::Path(_, inner) => inner,
            _ => &[],
        };
        let verts = marker_vertices(&path, inner);
        let n = verts.len();
        if n == 0 {
            return;
        }
        let sw = style.stroke_width.resolve(vdiag(frame.viewport));
        let mut instances: Vec<(u32, Point, (f64, f64))> = Vec::new();
        for (i, v) in verts.iter().enumerate() {
            let which = if i == 0 {
                start
            } else if i == n - 1 {
                end
            } else {
                mid
            };
            if let Some(m) = which {
                let reverse = i == 0;
                instances.push((m, v.p, v.angle(reverse)));
            }
            // A one-vertex path gets both start and end markers.
            if n == 1
                && let Some(m) = end
            {
                instances.push((m, v.p, v.angle(false)));
            }
        }
        let context = Rc::new(ContextPaint::of(&frame.style, frame.context.as_deref()));
        let mut seqs: Vec<Vec<Op>> = Vec::new();
        for (m, p, angle) in instances {
            if self.markers >= MAX_MARKERS {
                break;
            }
            self.markers += 1;
            if let Some(seq) = self.marker_instance(m, p, angle, sw, frame, &context) {
                seqs.push(seq);
            }
        }
        for seq in seqs.into_iter().rev() {
            ops.extend(seq.into_iter().rev());
        }
    }

    /// The operations (in drawing order) that draw marker `m` at `p`.
    #[allow(clippy::too_many_arguments)]
    fn marker_instance(
        &mut self,
        m: u32,
        p: Point,
        angle: (f64, f64),
        sw: f64,
        frame: &Frame,
        context: &Rc<ContextPaint>,
    ) -> Option<Vec<Op>> {
        let doc = self.doc;
        let SvgNodeKind::Marker(def) = &doc.nodes.get(m as usize)?.kind else {
            return None;
        };
        let (vw, vh) = frame.viewport;
        let mw = def.width.resolve(vw);
        let mh = def.height.resolve(vh);
        if !(mw > 0.0 && mh > 0.0) {
            return None;
        }
        let rotation = match def.orient {
            Orient::Auto => angle.0,
            Orient::AutoStartReverse => angle.1,
            Orient::Angle(a) => a,
        };
        let scale = match def.units {
            MarkerUnits::StrokeWidth => sw,
            MarkerUnits::UserSpaceOnUse => 1.0,
        };
        if !(scale > 0.0 && scale.is_finite()) {
            return None;
        }
        let (vb_tf, content_vp) = match def.view_box {
            Some(vb) if vb.width > 0.0 && vb.height > 0.0 => (
                compute_viewbox_transform(vb, mw, mh, def.par),
                (vb.width, vb.height),
            ),
            Some(_) => return None,
            None => (Transform::IDENTITY, (mw, mh)),
        };
        let (rx, ry) = vb_tf.apply(
            def.ref_x.resolve(content_vp.0),
            def.ref_y.resolve(content_vp.1),
        );
        let base = frame
            .ctm
            .multiply(Transform::translate(p.x, p.y))
            .multiply(Transform::rotate(rotation))
            .multiply(Transform::scale(scale, scale))
            .multiply(Transform::translate(-rx, -ry));
        if !base.is_finite() {
            return None;
        }
        let style = Rc::new(doc.computed_style_of(m));
        let clip = style.overflow_visible != Some(true);
        let mut seq = vec![
            Op::PushActive(m),
            Op::PushFrame(Box::new(Frame {
                ctm: base.multiply(vb_tf),
                style,
                viewport: content_vp,
                context: Some(Rc::clone(context)),
            })),
        ];
        if clip {
            seq.push(Op::ClipRect {
                ctm: base,
                rect: (0.0, 0.0, mw, mh),
            });
        }
        for k in children_of(doc, m) {
            seq.push(Op::Enter {
                idx: k,
                from_use: false,
                use_size: (None, None),
            });
        }
        if clip {
            seq.push(Op::PopClip);
        }
        seq.push(Op::PopFrame);
        seq.push(Op::PopActive);
        Some(seq)
    }

    // ------------------------------------------------------------------
    // Text
    // ------------------------------------------------------------------

    fn paint_text(&mut self, t: &mut Target, idx: u32, frame: &Frame) {
        let pieces = text::layout(self.doc, idx, &frame.style, frame.viewport, &mut self.fonts);
        if pieces.is_empty() {
            return;
        }
        let scale = frame.ctm.max_scale();
        if !scale.is_finite() || scale < 1e-9 {
            return;
        }
        let tol = (0.25 / scale).clamp(1e-4, 10.0);
        let flat: Vec<Vec<Subpath>> = pieces.iter().map(|p| p.path.flatten(tol)).collect();
        let bbox = flat
            .iter()
            .filter_map(|s| Subpath::bounds(s))
            .reduce(BBox::union);
        for (piece, subs) in pieces.iter().zip(&flat) {
            let style = &piece.style;
            if style.visibility != Visibility::Visible || subs.is_empty() {
                continue;
            }
            for layer in style.paint_order {
                match layer {
                    PaintLayer::Fill => {
                        self.fill_subpaths(t, subs, bbox, frame, style, FillRule::NonZero);
                    }
                    PaintLayer::Stroke => self.stroke_subpaths(t, subs, bbox, frame, style, 1.0),
                    PaintLayer::Markers => {}
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // Images
    // ------------------------------------------------------------------

    fn load_image(&mut self, href: &str) -> Option<Rc<Loaded>> {
        let href = href.trim();
        if href.is_empty() {
            return None;
        }
        if let Some(hit) = self.images.get(href) {
            return hit.clone();
        }
        if self.images.len() >= MAX_CACHED_IMAGES {
            self.images.clear();
        }
        let loaded = if href.len() >= 5 && href[..5].eq_ignore_ascii_case("data:") {
            decode_data_url(href).and_then(|(mime, bytes)| load_bytes(&mime, &bytes))
        } else {
            self.options
                .images
                .and_then(|src| src.image(href))
                .and_then(|img| match img {
                    ExternalImage::Rgba {
                        width,
                        height,
                        rgba,
                    } => {
                        let (w, h) = (width as usize, height as usize);
                        if w == 0 || h == 0 || w * h > MAX_IMAGE_PIXELS || rgba.len() < w * h * 4 {
                            return None;
                        }
                        let mut px = rgba;
                        px.truncate(w * h * 4);
                        premultiply(&mut px);
                        Some(Loaded::Raster { w, h, px })
                    }
                    ExternalImage::Svg(doc) => Some(Loaded::Svg(doc)),
                })
        }
        .map(Rc::new);
        self.images.insert(href.to_owned(), loaded.clone());
        loaded
    }

    fn paint_image(&mut self, t: &mut Target, idx: u32, frame: &Frame) {
        let doc = self.doc;
        let Some(node) = doc.nodes.get(idx as usize) else {
            return;
        };
        let SvgNodeKind::Image(def) = &node.kind else {
            return;
        };
        let Some(img) = self.load_image(&def.href) else {
            return;
        };
        let (iw, ih) = match &*img {
            Loaded::Raster { w, h, .. } => (*w as f64, *h as f64),
            Loaded::Svg(d) => {
                let (w, h) = (d.intrinsic_width, d.intrinsic_height);
                if w > 0.0 && h > 0.0 {
                    (w, h)
                } else {
                    (300.0, 150.0)
                }
            }
        };
        let (vw, vh) = frame.viewport;
        let geom = doc.style_of(node.style_idx).geometry.as_deref();
        let gx = geom.and_then(|g| g.x).unwrap_or(def.x);
        let gy = geom.and_then(|g| g.y).unwrap_or(def.y);
        let gw = geom.and_then(|g| g.width).or(def.width);
        let gh = geom.and_then(|g| g.height).or(def.height);
        let (x, y) = (gx.resolve(vw), gy.resolve(vh));
        let (w, h) = match (gw.map(|l| l.resolve(vw)), gh.map(|l| l.resolve(vh))) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => (w, w * ih / iw),
            (None, Some(h)) => (h * iw / ih, h),
            (None, None) => (iw, ih),
        };
        if !(w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite()) {
            return;
        }
        // What is fitted into the viewport: the picture, or the viewBox of
        // an SVG picture (whose own preserveAspectRatio the image's replaces).
        let source = match &*img {
            Loaded::Svg(sub) => sub
                .root_view_box
                .filter(|vb| vb.width > 0.0 && vb.height > 0.0)
                .unwrap_or(ViewBox {
                    x: 0.0,
                    y: 0.0,
                    width: iw,
                    height: ih,
                }),
            Loaded::Raster { .. } => ViewBox {
                x: 0.0,
                y: 0.0,
                width: iw,
                height: ih,
            },
        };
        let place = compute_viewbox_transform(source, w, h, def.par);
        let m = frame
            .ctm
            .multiply(Transform::translate(x, y))
            .multiply(place);
        if !m.is_finite() {
            return;
        }
        // The drawn rectangle: the source's, inside the viewport.
        let (ax, ay) = place.apply(source.x, source.y);
        let (bx, by) = place.apply(source.x + source.width, source.y + source.height);
        let rx0 = ax.min(bx).max(0.0);
        let ry0 = ay.min(by).max(0.0);
        let rx1 = ax.max(bx).min(w);
        let ry1 = ay.max(by).min(h);
        if rx1 <= rx0 || ry1 <= ry0 {
            return;
        }
        let paint = match &*img {
            Loaded::Raster { w: pw, h: ph, px } => {
                let Some(inv) = m.invert() else {
                    return;
                };
                ImagePaint {
                    px: px.clone(),
                    w: *pw,
                    h: *ph,
                    inv,
                    wrap: false,
                    opacity: 1.0,
                }
            }
            Loaded::Svg(sub) => {
                if self.image_depth + 1 > MAX_IMAGE_DEPTH {
                    return;
                }
                let [a, b, c, d, _, _] = m.0;
                let mut dw = (a.hypot(b) * source.width).ceil().clamp(1.0, 4096.0);
                let mut dh = (c.hypot(d) * source.height).ceil().clamp(1.0, 4096.0);
                if dw * dh > MAX_TILE_PIXELS {
                    let k = (MAX_TILE_PIXELS / (dw * dh)).sqrt();
                    dw = (dw * k).floor().max(1.0);
                    dh = (dh * k).floor().max(1.0);
                }
                let (dwu, dhu) = (dw as u32, dh as u32);
                let bytes = dwu as usize * dhu as usize * 4;
                if !self.reserve(bytes) {
                    return;
                }
                // Stretched exactly onto the pixels: the fitting is `place`.
                let stretch = crate::PreserveAspectRatio {
                    align: crate::Align::None,
                    meet_or_slice: crate::MeetOrSlice::Meet,
                };
                let rendered = render_document_par(
                    sub,
                    dwu,
                    dhu,
                    self.options,
                    self.image_depth + 1,
                    Some(stretch),
                );
                self.release(bytes);
                let Ok(mut px) = rendered else {
                    return;
                };
                premultiply(&mut px);
                let Some(inv) = m
                    .multiply(Transform::translate(source.x, source.y))
                    .multiply(Transform::scale(source.width / dw, source.height / dh))
                    .invert()
                else {
                    return;
                };
                ImagePaint {
                    px,
                    w: dwu as usize,
                    h: dhu as usize,
                    inv,
                    wrap: false,
                    opacity: 1.0,
                }
            }
        };
        let rect = rect_subpath(x + rx0, y + ry0, rx1 - rx0, ry1 - ry0);
        self.fill(
            t,
            &rect,
            frame.ctm,
            CFillRule::NonZero,
            &Sampler::Image(paint),
        );
    }

    // ------------------------------------------------------------------
    // Nested walks: patterns and masks
    // ------------------------------------------------------------------

    /// Draws `roots` (with `frame` as their parent) onto a new transparent
    /// `w` by `h` surface; `None` if over a budget or in a cycle.
    fn render_nested(
        &mut self,
        w: u32,
        h: u32,
        frame: Frame,
        roots: &[u32],
        resource: u32,
    ) -> Option<Vec<u8>> {
        if self.nesting >= MAX_NESTING
            || self.active.len() >= MAX_ACTIVE
            || self.active.contains(&resource)
            || w == 0
            || h == 0
        {
            return None;
        }
        let pixels = (w as usize).checked_mul(h as usize)?;
        if self.offscreen_work.saturating_add(pixels) > MAX_OFFSCREEN_WORK {
            return None;
        }
        self.offscreen_work += pixels;
        let bytes = pixels * 4;
        if !self.reserve(bytes) {
            return None;
        }
        let Some(data) = try_zeroed::<u8>(bytes) else {
            self.release(bytes);
            return None;
        };
        let Some(mut t) = Target::new(w, h, data) else {
            self.release(bytes);
            return None;
        };
        let saved_cache = self.shape_cache.take();
        self.nesting += 1;
        self.active.push(resource);
        let mut ops = Vec::new();
        push_enter_children(&mut ops, roots);
        self.run(&mut t, frame, ops);
        self.active.pop();
        self.nesting -= 1;
        self.shape_cache = saved_cache;
        self.release(bytes);
        t.layers.into_iter().next().map(|s| s.data)
    }

    /// A `<pattern>` as a paint for an element.
    fn pattern(
        &mut self,
        pidx: u32,
        ctm: Transform,
        bbox: Option<BBox>,
        viewport: (f64, f64),
        opacity: f64,
    ) -> Option<Sampler> {
        let doc = self.doc;
        // Follow the href chain: the first pattern giving a value wins.
        let mut chain: Vec<u32> = vec![pidx];
        let mut cur = pidx;
        while chain.len() < MAX_HREF_CHAIN {
            let SvgNodeKind::Pattern(def) = &doc.nodes.get(cur as usize)?.kind else {
                break;
            };
            let Some(next) = def
                .href
                .as_deref()
                .and_then(|h| self.node_of_kind(h, |k| matches!(k, SvgNodeKind::Pattern(_))))
            else {
                break;
            };
            if chain.contains(&next) {
                break;
            }
            chain.push(next);
            cur = next;
        }
        let defs: Vec<&crate::PatternDef> = chain
            .iter()
            .filter_map(|&i| match &doc.nodes.get(i as usize)?.kind {
                SvgNodeKind::Pattern(d) => Some(&**d),
                _ => None,
            })
            .collect();
        macro_rules! first {
            ($f:ident) => {
                defs.iter().find_map(|d| d.$f)
            };
        }
        let units = first!(units).unwrap_or(Units::ObjectBoundingBox);
        let content_units = first!(content_units).unwrap_or(Units::UserSpaceOnUse);
        let zero = Length::Px(0.0);
        let (lx, ly) = (first!(x).unwrap_or(zero), first!(y).unwrap_or(zero));
        let (lw, lh) = (
            first!(width).unwrap_or(zero),
            first!(height).unwrap_or(zero),
        );
        let view_box = first!(view_box);
        let par = first!(par).unwrap_or_default();
        let ptf = first!(transform).unwrap_or(Transform::IDENTITY);
        let content_src = chain.iter().copied().find(|&i| {
            doc.nodes
                .get(i as usize)
                .is_some_and(|n| n.first_child.is_some())
        })?;

        let (tx, ty, tw, th) = match units {
            Units::ObjectBoundingBox => {
                let b = bbox?;
                let (bw, bh) = (b.width(), b.height());
                (
                    b.min_x + lx.resolve_bbox() * bw,
                    b.min_y + ly.resolve_bbox() * bh,
                    lw.resolve_bbox() * bw,
                    lh.resolve_bbox() * bh,
                )
            }
            Units::UserSpaceOnUse => (
                lx.resolve(viewport.0),
                ly.resolve(viewport.1),
                lw.resolve(viewport.0),
                lh.resolve(viewport.1),
            ),
        };
        if !(tw > 0.0 && th > 0.0 && tw.is_finite() && th.is_finite()) {
            return None;
        }
        let (content, content_vp) = match view_box {
            Some(vb) if vb.width > 0.0 && vb.height > 0.0 => (
                compute_viewbox_transform(vb, tw, th, par),
                (vb.width, vb.height),
            ),
            Some(_) => return None,
            None => match content_units {
                Units::ObjectBoundingBox => {
                    let b = bbox?;
                    (Transform::scale(b.width(), b.height()), viewport)
                }
                Units::UserSpaceOnUse => (Transform::IDENTITY, viewport),
            },
        };
        let m = ctm.multiply(ptf).multiply(Transform::translate(tx, ty));
        if !m.is_finite() {
            return None;
        }
        let [a, b, c, d, _, _] = m.0;
        let mut pw = (a.hypot(b) * tw).ceil().clamp(1.0, MAX_TILE_SIDE);
        let mut ph = (c.hypot(d) * th).ceil().clamp(1.0, MAX_TILE_SIDE);
        if pw * ph > MAX_TILE_PIXELS {
            let k = (MAX_TILE_PIXELS / (pw * ph)).sqrt();
            pw = (pw * k).floor().max(1.0);
            ph = (ph * k).floor().max(1.0);
        }
        let tile_ctm = Transform::scale(pw / tw, ph / th).multiply(content);
        let style = Rc::new(doc.computed_style_of(content_src));
        let kids = children_of(doc, content_src);
        let px = self.render_nested(
            pw as u32,
            ph as u32,
            Frame {
                ctm: tile_ctm,
                style,
                viewport: content_vp,
                context: None,
            },
            &kids,
            pidx,
        )?;
        let inv = m.multiply(Transform::scale(tw / pw, th / ph)).invert()?;
        Some(Sampler::Image(ImagePaint {
            px,
            w: pw as usize,
            h: ph as usize,
            inv,
            wrap: true,
            opacity: opacity as f32,
        }))
    }

    /// A `<mask>` as per-pixel coverage for an element.
    fn build_mask(
        &mut self,
        t: &mut Target,
        midx: u32,
        ctm: Transform,
        bbox: Option<BBox>,
        viewport: (f64, f64),
    ) -> Option<Vec<u8>> {
        let doc = self.doc;
        let SvgNodeKind::Mask(def) = &doc.nodes.get(midx as usize)?.kind else {
            return None;
        };
        let n = t.pixels();
        let empty =
            |r: &mut Self| -> Option<Vec<u8>> { if r.reserve(n) { try_zeroed(n) } else { None } };
        if self.active.contains(&midx) {
            return empty(self);
        }
        let region = match def.units {
            Units::ObjectBoundingBox => {
                let Some(b) = bbox.filter(|b| b.width() > 0.0 && b.height() > 0.0) else {
                    return empty(self);
                };
                let f = |l: Option<Length>, d: f64| l.map_or(d, Length::resolve_bbox);
                (
                    b.min_x + f(def.x, -0.1) * b.width(),
                    b.min_y + f(def.y, -0.1) * b.height(),
                    f(def.width, 1.2) * b.width(),
                    f(def.height, 1.2) * b.height(),
                )
            }
            Units::UserSpaceOnUse => {
                let f = |l: Option<Length>, d: f64, r: f64| l.map_or(d * r, |l| l.resolve(r));
                (
                    f(def.x, -0.1, viewport.0),
                    f(def.y, -0.1, viewport.1),
                    f(def.width, 1.2, viewport.0),
                    f(def.height, 1.2, viewport.1),
                )
            }
        };
        if !(region.2 > 0.0 && region.3 > 0.0) {
            return empty(self);
        }
        let content_ctm = match def.content_units {
            Units::UserSpaceOnUse => ctm,
            Units::ObjectBoundingBox => match bbox.and_then(bbox_transform) {
                Some(bt) => ctm.multiply(bt),
                None => return empty(self),
            },
        };
        let style = Rc::new(doc.computed_style_of(midx));
        let alpha_only = style.mask_alpha;
        let kids = children_of(doc, midx);
        let rgba = self.render_nested(
            t.w,
            t.h,
            Frame {
                ctm: content_ctm,
                style,
                viewport,
                context: None,
            },
            &kids,
            midx,
        );
        let mut out: Vec<u8> = empty(self)?;
        let Some(rgba) = rgba else {
            return Some(out);
        };
        let w = t.w as usize;
        let subs = rect_subpath(region.0, region.1, region.2, region.3);
        cover(
            t.w,
            t.h,
            &mut t.row,
            &subs,
            ctm,
            CFillRule::NonZero,
            |y, x, c| {
                let i = y * w + x;
                let p = &rgba[i * 4..i * 4 + 4];
                let v = if alpha_only {
                    f32::from(p[3])
                } else {
                    0.2125 * f32::from(p[0]) + 0.7154 * f32::from(p[1]) + 0.0721 * f32::from(p[2])
                };
                out[i] = (v * c + 0.5).clamp(0.0, 255.0) as u8;
            },
        );
        Some(out)
    }

    /// A `<clipPath>` as per-pixel coverage, intersected with the current
    /// clip. `None`: no clip.
    fn build_clip(
        &mut self,
        t: &mut Target,
        cidx: u32,
        ctm: Transform,
        bbox: Option<BBox>,
        viewport: (f64, f64),
        depth: usize,
    ) -> Option<Vec<u8>> {
        let doc = self.doc;
        let cnode = doc.nodes.get(cidx as usize)?;
        let SvgNodeKind::ClipPath { units } = cnode.kind else {
            return None;
        };
        let n = t.pixels();
        if !self.reserve(n) {
            return None;
        }
        let mut mask: Vec<u8> = try_zeroed(n)?;
        self.release(n);
        if depth >= 4 || self.active.contains(&cidx) {
            // A clip path that refers to itself clips everything away.
            return Some(mask);
        }
        let clocal = doc.style_of(cnode.style_idx);
        let ctf = clocal.css_transform.unwrap_or(cnode.transform);
        let base = match units {
            Units::UserSpaceOnUse => ctm.multiply(ctf),
            Units::ObjectBoundingBox => match bbox.and_then(bbox_transform) {
                Some(bt) => ctm.multiply(bt).multiply(ctf),
                None => return Some(mask),
            },
        };
        if !base.is_finite() {
            return Some(mask);
        }
        let cstyle = doc.computed_style_of(cidx);
        let w = t.w as usize;
        // Children: shapes, text, and `use` of those.
        let mut items: Vec<(u32, Transform, ComputedStyle)> = Vec::new();
        for k in children_of(doc, cidx) {
            let Some(kn) = doc.nodes.get(k as usize) else {
                continue;
            };
            if !kn.condition {
                continue;
            }
            let ks = doc.style_of(kn.style_idx);
            let style = cstyle.inherit_and_apply(ks);
            let kctm = base.multiply(ks.css_transform.unwrap_or(kn.transform));
            match &kn.kind {
                SvgNodeKind::Shape(_) | SvgNodeKind::Text(_) => items.push((k, kctm, style)),
                SvgNodeKind::Use { href, x, y, .. } => {
                    if style.display == Display::None {
                        continue;
                    }
                    let Some(&tg) = doc.id_map.get(href) else {
                        continue;
                    };
                    let Some(tn) = doc.nodes.get(tg as usize) else {
                        continue;
                    };
                    if !matches!(tn.kind, SvgNodeKind::Shape(_) | SvgNodeKind::Text(_)) {
                        continue;
                    }
                    let ts = doc.style_of(tn.style_idx);
                    let tstyle = style.inherit_and_apply(ts);
                    let tctm = kctm
                        .multiply(Transform::translate(
                            x.resolve(viewport.0),
                            y.resolve(viewport.1),
                        ))
                        .multiply(ts.css_transform.unwrap_or(tn.transform));
                    items.push((tg, tctm, tstyle));
                }
                _ => {}
            }
        }
        self.active.push(cidx);
        for (k, kctm, style) in items {
            if style.display == Display::None
                || style.visibility != Visibility::Visible
                || !kctm.is_finite()
            {
                continue;
            }
            let scale = kctm.max_scale();
            if !scale.is_finite() || scale < 1e-9 {
                continue;
            }
            let tol = (0.25 / scale).clamp(1e-4, 10.0);
            let Some(kn) = doc.nodes.get(k as usize) else {
                continue;
            };
            let (subs, rule): (Vec<Subpath>, FillRule) = match &kn.kind {
                SvgNodeKind::Shape(shape) => {
                    let geom = doc.style_of(kn.style_idx).geometry.as_deref();
                    (shape.to_path(viewport, geom).flatten(tol), style.clip_rule)
                }
                SvgNodeKind::Text(_) => {
                    let pieces = text::layout(doc, k, &style, viewport, &mut self.fonts);
                    let mut all = Vec::new();
                    for p in pieces {
                        all.extend(p.path.flatten(tol));
                    }
                    (all, FillRule::NonZero)
                }
                _ => continue,
            };
            // An element's own clip-path inside a clipPath.
            let own_clip = style.clip_path.as_deref().and_then(|id| {
                self.node_of_kind(id, |kk| matches!(kk, SvgNodeKind::ClipPath { .. }))
            });
            let mut piece: Vec<u8> = match try_zeroed(n) {
                Some(v) => v,
                None => continue,
            };
            cover(
                t.w,
                t.h,
                &mut t.row,
                &to_canvas_subpaths(&subs),
                kctm,
                canvas_rule(rule),
                |y, x, c| {
                    piece[y * w + x] = (c * 255.0 + 0.5) as u8;
                },
            );
            if let Some(oc) = own_clip {
                let b = Subpath::bounds(&subs);
                // Without the outer clip: build against an empty scope.
                let saved = t.clips.push_scope();
                let m2 = self.build_clip(t, oc, kctm, b, viewport, depth + 1);
                t.clips.pop_scope(saved);
                if let Some(m2) = m2 {
                    for (d, s) in piece.iter_mut().zip(&m2) {
                        *d = mul_u8(*d, *s);
                    }
                }
            }
            for (d, s) in mask.iter_mut().zip(&piece) {
                // Union: a + b - ab.
                *d = d.saturating_add(*s).saturating_sub(mul_u8(*d, *s));
            }
        }
        self.active.pop();
        // The clipPath element's own clip-path.
        if let Some(oc) =
            clocal.clip_path.clone().flatten().and_then(|id| {
                self.node_of_kind(&id, |kk| matches!(kk, SvgNodeKind::ClipPath { .. }))
            })
        {
            self.active.push(cidx);
            let saved = t.clips.push_scope();
            let m2 = self.build_clip(t, oc, ctm, bbox, viewport, depth + 1);
            t.clips.pop_scope(saved);
            self.active.pop();
            if let Some(m2) = m2 {
                for (d, s) in mask.iter_mut().zip(&m2) {
                    *d = mul_u8(*d, *s);
                }
            }
        }
        t.intersect(&mut mask);
        Some(mask)
    }

    // ------------------------------------------------------------------
    // Bounding boxes
    // ------------------------------------------------------------------

    /// The bounding box of element `root` in its own user space (its
    /// transform excluded): the union of its descendants' fill geometry.
    fn element_bbox(
        &mut self,
        root: u32,
        viewport: (f64, f64),
        root_style: &ComputedStyle,
    ) -> Option<BBox> {
        let doc = self.doc;
        let mut bbox: Option<BBox> = None;
        type Item = (u32, Transform, Rc<ComputedStyle>, (f64, f64), usize);
        let mut stack: Vec<Item> = vec![(
            root,
            Transform::IDENTITY,
            Rc::new(root_style.clone()),
            viewport,
            0,
        )];
        let mut visits = 0usize;
        while let Some((nid, tf, style, vp, depth)) = stack.pop() {
            visits += 1;
            if visits > 4096 {
                break;
            }
            let Some(n) = doc.nodes.get(nid as usize) else {
                continue;
            };
            let (cur, style) = if nid == root && depth == 0 {
                (tf, style)
            } else {
                let ls = doc.style_of(n.style_idx);
                if ls.display == Some(Display::None) || !n.condition {
                    continue;
                }
                (
                    tf.multiply(ls.css_transform.unwrap_or(n.transform)),
                    Rc::new(style.inherit_and_apply(ls)),
                )
            };
            match &n.kind {
                SvgNodeKind::Shape(shape) => {
                    let geom = doc.style_of(n.style_idx).geometry.as_deref();
                    let subs = shape.to_path(vp, geom).flatten(0.1);
                    add_points(&mut bbox, cur, &subs);
                }
                SvgNodeKind::Text(_) => {
                    let pieces = text::layout(doc, nid, &style, vp, &mut self.fonts);
                    for p in pieces {
                        add_points(&mut bbox, cur, &p.path.flatten(0.5));
                    }
                }
                SvgNodeKind::Image(def) => {
                    let x = def.x.resolve(vp.0);
                    let y = def.y.resolve(vp.1);
                    if let (Some(w), Some(h)) = (def.width, def.height) {
                        let r = rect_subpath(x, y, w.resolve(vp.0), h.resolve(vp.1));
                        let subs: Vec<Subpath> = r
                            .iter()
                            .map(|s| Subpath {
                                points: s.points.iter().map(|p| Point::new(p.x, p.y)).collect(),
                                closed: true,
                            })
                            .collect();
                        add_points(&mut bbox, cur, &subs);
                    }
                }
                SvgNodeKind::Group | SvgNodeKind::Switch => {
                    for k in children_of(doc, nid).into_iter().rev() {
                        stack.push((k, cur, Rc::clone(&style), vp, depth + 1));
                    }
                }
                SvgNodeKind::Viewport { view_box, .. } if nid == root || depth > 0 => {
                    let child_vp = view_box.map_or(vp, |vb| (vb.width, vb.height));
                    for k in children_of(doc, nid).into_iter().rev() {
                        stack.push((k, cur, Rc::clone(&style), child_vp, depth + 1));
                    }
                }
                SvgNodeKind::Use { href, x, y, .. } if depth < MAX_ACTIVE => {
                    if let Some(&tid) = doc.id_map.get(href) {
                        let t =
                            cur.multiply(Transform::translate(x.resolve(vp.0), y.resolve(vp.1)));
                        stack.push((tid, t, Rc::clone(&style), vp, depth + 1));
                    }
                }
                _ => {}
            }
        }
        bbox
    }
}

/// `tf` about its `transform-origin`, whose percentages are of
/// `reference` `(x, y, width, height)`.
pub(crate) fn with_origin(
    tf: Transform,
    g: &crate::paint::Geometry,
    reference: (f64, f64, f64, f64),
) -> Transform {
    let Some((ox, oy)) = g.origin else {
        return tf;
    };
    let x = reference.0 + ox.resolve(reference.2);
    let y = reference.1 + oy.resolve(reference.3);
    Transform::translate(x, y)
        .multiply(tf)
        .multiply(Transform::translate(-x, -y))
}

/// The length of flattened subpaths, closing segments included.
pub(crate) fn polyline_length(subs: &[Subpath]) -> f64 {
    let mut total = 0.0;
    for s in subs {
        for w in s.points.windows(2) {
            total += (w[1].x - w[0].x).hypot(w[1].y - w[0].y);
        }
        if s.closed
            && let (Some(a), Some(b)) = (s.points.last(), s.points.first())
        {
            total += (b.x - a.x).hypot(b.y - a.y);
        }
    }
    total
}

fn add_points(bbox: &mut Option<BBox>, tf: Transform, subs: &[Subpath]) {
    for sp in subs {
        for p in &sp.points {
            let (x, y) = tf.apply(p.x, p.y);
            if !x.is_finite() || !y.is_finite() {
                continue;
            }
            let pb = BBox {
                min_x: x,
                min_y: y,
                max_x: x,
                max_y: y,
            };
            *bbox = Some(bbox.map_or(pb, |b| b.union(pb)));
        }
    }
}

/// Pushes an already intersected clip; an empty one (out of memory)
/// keeps the clip below it in force.
fn push_clip(t: &mut Target, mask: Vec<u8>) {
    let mask = if mask.len() == t.pixels() {
        mask
    } else {
        t.clip().map(<[u8]>::to_vec).unwrap_or_default()
    };
    if let Some(scope) = t.clips.last_mut() {
        scope.push(mask);
    }
}

/// Temporarily runs with an empty clip scope.
trait ClipScopes {
    fn push_scope(&mut self) -> usize;
    fn pop_scope(&mut self, saved: usize);
}

impl ClipScopes for Vec<Vec<Vec<u8>>> {
    fn push_scope(&mut self) -> usize {
        self.push(Vec::new());
        self.len()
    }
    fn pop_scope(&mut self, saved: usize) {
        while self.len() >= saved && self.len() > 1 {
            self.pop();
        }
    }
}

// ============================================================================
// Markers
// ============================================================================

/// A vertex of a path with the directions (radians) of the segments
/// arriving at and leaving it.
#[derive(Clone, Copy, Debug)]
struct Vertex {
    p: Point,
    din: Option<f64>,
    dout: Option<f64>,
}

impl Vertex {
    /// `(auto, auto-start-reverse)` orientation in degrees.
    fn angle(&self, start: bool) -> (f64, f64) {
        let a = match (self.din, self.dout) {
            (Some(i), Some(o)) => {
                let mut d = o - i;
                while d > std::f64::consts::PI {
                    d -= std::f64::consts::TAU;
                }
                while d <= -std::f64::consts::PI {
                    d += std::f64::consts::TAU;
                }
                i + d * 0.5
            }
            (Some(i), None) => i,
            (None, Some(o)) => o,
            (None, None) => 0.0,
        }
        .to_degrees();
        (a, if start { a + 180.0 } else { a })
    }
}

fn direction(a: Point, b: Point) -> Option<f64> {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    (dx.abs() > 1e-12 || dy.abs() > 1e-12).then(|| dy.atan2(dx))
}

/// The marker vertices of `path`; segments listed in `inner` (sorted) end
/// inside a command and give none.
fn marker_vertices(path: &Path, inner: &[u32]) -> Vec<Vertex> {
    let mut v: Vec<Vertex> = Vec::new();
    // For every vertex, whether it is a real one.
    let mut keep: Vec<bool> = Vec::new();
    let mut cur = Point::new(0.0, 0.0);
    let mut start = cur;
    let mut sub_start = 0usize;
    let segment =
        |v: &mut Vec<Vertex>, from: Point, to: Point, d0: Option<f64>, d1: Option<f64>| {
            if v.is_empty() {
                v.push(Vertex {
                    p: from,
                    din: None,
                    dout: None,
                });
            }
            if let Some(last) = v.last_mut()
                && last.dout.is_none()
            {
                last.dout = d0;
            }
            v.push(Vertex {
                p: to,
                din: d1,
                dout: None,
            });
        };
    for (si, seg) in path.segments.iter().enumerate() {
        if v.len() >= 1_000_000 {
            break;
        }
        let before = v.len();
        match *seg {
            PathSegment::MoveTo(p) => {
                v.push(Vertex {
                    p,
                    din: None,
                    dout: None,
                });
                sub_start = v.len() - 1;
                cur = p;
                start = p;
            }
            PathSegment::LineTo(p) => {
                let d = direction(cur, p);
                segment(&mut v, cur, p, d, d);
                cur = p;
            }
            PathSegment::QuadTo(c, p) => {
                let d0 = direction(cur, c).or_else(|| direction(cur, p));
                let d1 = direction(c, p).or_else(|| direction(cur, p));
                segment(&mut v, cur, p, d0, d1);
                cur = p;
            }
            PathSegment::CubicTo(c1, c2, p) => {
                let d0 = direction(cur, c1)
                    .or_else(|| direction(cur, c2))
                    .or_else(|| direction(cur, p));
                let d1 = direction(c2, p)
                    .or_else(|| direction(c1, p))
                    .or_else(|| direction(cur, p));
                segment(&mut v, cur, p, d0, d1);
                cur = p;
            }
            PathSegment::Close => {
                if v.is_empty() {
                    continue;
                }
                if direction(cur, start).is_some() {
                    let d = direction(cur, start);
                    segment(&mut v, cur, start, d, d);
                }
                let first_out = v.get(sub_start).and_then(|f| f.dout);
                let last_in = v.last().and_then(|l| l.din);
                if let Some(last) = v.last_mut() {
                    last.dout = first_out;
                }
                if let Some(f) = v.get_mut(sub_start) {
                    f.din = last_in;
                }
                cur = start;
            }
        }
        let real = inner.binary_search(&(si as u32)).is_err();
        while keep.len() < v.len() {
            keep.push(keep.len() < before || real);
        }
    }
    v.into_iter()
        .zip(keep.into_iter().chain(std::iter::repeat(true)))
        .filter_map(|(vx, k)| k.then_some(vx))
        .collect()
}

// ============================================================================
// Images
// ============================================================================

/// `data:[<mime>][;base64],<payload>` to `(mime, bytes)`.
fn decode_data_url(url: &str) -> Option<(String, Vec<u8>)> {
    let rest = url.get(5..)?;
    let comma = rest.find(',')?;
    let (meta, payload) = (&rest[..comma], &rest[comma + 1..]);
    let base64 = meta
        .rsplit(';')
        .next()
        .is_some_and(|s| s.trim().eq_ignore_ascii_case("base64"));
    let mime = meta
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let raw = percent_decode(payload);
    let bytes = if base64 { base64_decode(&raw)? } else { raw };
    Some((mime, bytes))
}

fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2]))
        {
            out.push(h << 4 | l);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

fn hex(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

fn base64_decode(input: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() / 4 * 3);
    let mut acc = 0u32;
    let mut bits = 0u32;
    for &c in input {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            c if c.is_ascii_whitespace() => continue,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

fn load_bytes(mime: &str, bytes: &[u8]) -> Option<Loaded> {
    let looks_svg = mime.contains("svg")
        || bytes
            .iter()
            .find(|b| !b.is_ascii_whitespace())
            .is_some_and(|&b| b == b'<');
    if looks_svg {
        return SvgDocument::parse(bytes)
            .ok()
            .map(|d| Loaded::Svg(Arc::new(d)));
    }
    let (w, h) = feather_gfx::Image::probe(bytes).ok()?;
    let (w, h) = (w as usize, h as usize);
    if w == 0 || h == 0 || w * h > MAX_IMAGE_PIXELS {
        return None;
    }
    let img = feather_gfx::Image::decode(bytes).ok()?;
    let mut px = img.to_rgba().ok()?;
    let (w, h) = (img.width() as usize, img.height() as usize);
    if px.len() < w * h * 4 || w == 0 || h == 0 {
        return None;
    }
    px.truncate(w * h * 4);
    premultiply(&mut px);
    Some(Loaded::Raster { w, h, px })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trip() {
        assert_eq!(base64_decode(b"aGVsbG8=").as_deref(), Some(&b"hello"[..]));
        assert_eq!(base64_decode(b"aGVs bG8").as_deref(), Some(&b"hello"[..]));
        assert!(base64_decode(b"a*b").is_none());
    }

    #[test]
    fn data_urls() {
        let (m, b) = decode_data_url("data:image/svg+xml,%3Csvg%3E").unwrap();
        assert_eq!(m, "image/svg+xml");
        assert_eq!(b, b"<svg>");
        let (m, b) = decode_data_url("data:;base64,aGk=").unwrap();
        assert_eq!(m, "");
        assert_eq!(b, b"hi");
    }

    #[test]
    fn closed_path_vertices() {
        let p = Path::parse("M0 0 L10 0 L10 10 Z");
        let v = marker_vertices(&p, &[]);
        assert_eq!(v.len(), 4);
        // The start of a closed path bisects the closing and first segments.
        let (a, _) = v[0].angle(false);
        // Closing segment heads -135 degrees, the first 0: halfway is -67.5.
        assert!((a + 67.5).abs() < 1e-9, "{a}");
        let (m, _) = v[1].angle(false);
        assert!((m - 45.0).abs() < 1e-9, "{m}");
    }
}

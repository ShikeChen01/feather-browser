//! `<filter>` (Filter Effects 1): the filter region, primitive subregions,
//! `result` / `in` chaining, `color-interpolation-filters`, and the
//! primitives `feGaussianBlur`, `feOffset`, `feFlood`, `feBlend`,
//! `feColorMatrix`, `feComposite`, `feMerge`, `feDropShadow`,
//! `feComponentTransfer`, `feTile` and `feMorphology`. Other primitives
//! produce transparent black in their subregion.
//!
//! Work happens in device pixels on premultiplied `f32` RGBA buffers the
//! size of the filter region, which the renderer caps at
//! [`MAX_FILTER_PIXELS`]; results are freed after their last use and the
//! live buffers are capped at [`MAX_FILTER_BYTES`]. A filter over its
//! budget fails, and an element whose filter fails is not drawn.

use feather_canvas::CompositeOperation;
use feather_canvas::scan;
use feather_dom::{AttrNamespace, Document, NodeId, NodeKind};

use crate::paint::{ColorValue, ComputedStyle, Length, LocalStyle, Units};
use crate::path::BBox;
use crate::transform::Transform;

/// Most primitives read from one `<filter>`.
pub(crate) const MAX_PRIMITIVES: usize = 64;
/// Most pixels in a filter region.
pub(crate) const MAX_FILTER_PIXELS: usize = 4 * 1024 * 1024;
/// Most bytes of live intermediate results while one filter runs.
const MAX_FILTER_BYTES: usize = 256 * 1024 * 1024;
/// Largest blur standard deviation and morphology radius, in device pixels.
const MAX_KERNEL: f64 = 1000.0;

/// A `<filter>` element.
#[derive(Clone, Debug)]
pub(crate) struct FilterDef {
    pub units: Units,
    pub primitive_units: Units,
    pub x: Option<Length>,
    pub y: Option<Length>,
    pub width: Option<Length>,
    pub height: Option<Length>,
    pub primitives: Vec<Primitive>,
}

/// A primitive's `in` or `in2`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Input {
    /// Not given: the previous result, or `SourceGraphic` for the first.
    Default,
    SourceGraphic,
    SourceAlpha,
    /// `BackgroundImage`, `BackgroundAlpha`, `FillPaint`, `StrokePaint`.
    Transparent,
    Named(String),
}

/// `feComposite operator`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum CompositeOp {
    Over,
    In,
    Out,
    Atop,
    Xor,
    Lighter,
    Arithmetic,
}

/// One `feFuncX`.
#[derive(Clone, Debug, PartialEq, Default)]
pub(crate) enum TransferFn {
    #[default]
    Identity,
    Table(Vec<f32>),
    Discrete(Vec<f32>),
    Linear {
        slope: f32,
        intercept: f32,
    },
    Gamma {
        amplitude: f32,
        exponent: f32,
        offset: f32,
    },
}

#[derive(Clone, Debug)]
pub(crate) enum Kind {
    Flood {
        /// Straight sRGB colour with flood-opacity applied.
        color: [f32; 4],
    },
    Offset {
        input: Input,
        dx: f64,
        dy: f64,
    },
    Blur {
        input: Input,
        sx: f64,
        sy: f64,
    },
    DropShadow {
        input: Input,
        dx: f64,
        dy: f64,
        sx: f64,
        sy: f64,
        color: [f32; 4],
    },
    Blend {
        input: Input,
        input2: Input,
        mode: CompositeOperation,
    },
    ColorMatrix {
        input: Input,
        matrix: [f32; 20],
    },
    Composite {
        input: Input,
        input2: Input,
        op: CompositeOp,
        k: [f32; 4],
    },
    Merge {
        inputs: Vec<Input>,
    },
    ComponentTransfer {
        input: Input,
        funcs: Box<[TransferFn; 4]>,
    },
    Tile {
        input: Input,
    },
    Morphology {
        input: Input,
        dilate: bool,
        rx: f64,
        ry: f64,
    },
    /// A primitive this crate does not draw: transparent black.
    Unsupported,
}

#[derive(Clone, Debug)]
pub(crate) struct Primitive {
    pub kind: Kind,
    pub x: Option<Length>,
    pub y: Option<Length>,
    pub width: Option<Length>,
    pub height: Option<Length>,
    pub result: Option<String>,
    /// `color-interpolation-filters: linearRGB`.
    pub linear: bool,
}

impl Kind {
    fn inputs(&self) -> Vec<&Input> {
        match self {
            Kind::Flood { .. } | Kind::Unsupported => Vec::new(),
            Kind::Offset { input, .. }
            | Kind::Blur { input, .. }
            | Kind::DropShadow { input, .. }
            | Kind::ColorMatrix { input, .. }
            | Kind::ComponentTransfer { input, .. }
            | Kind::Tile { input }
            | Kind::Morphology { input, .. } => vec![input],
            Kind::Blend { input, input2, .. } | Kind::Composite { input, input2, .. } => {
                vec![input, input2]
            }
            Kind::Merge { inputs } => inputs.iter().collect(),
        }
    }
}

fn attr<'a>(dom: &'a Document, id: NodeId, name: &str) -> Option<&'a str> {
    dom.attributes(id)
        .iter()
        .find(|a| a.ns == AttrNamespace::None && dom.atom_str(a.name) == name)
        .map(|a| dom.attr_value(a))
}

fn num(dom: &Document, id: NodeId, name: &str, default: f64) -> f64 {
    attr(dom, id, name)
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(default)
}

fn numbers(s: &str, max: usize) -> Option<Vec<f64>> {
    let mut out = Vec::new();
    for tok in s.split(|c: char| c.is_ascii_whitespace() || c == ',') {
        if tok.is_empty() {
            continue;
        }
        if out.len() >= max {
            break;
        }
        let v: f64 = tok.parse().ok()?;
        if !v.is_finite() {
            return None;
        }
        out.push(v);
    }
    Some(out)
}

fn parse_input(v: Option<&str>) -> Input {
    match v.map(str::trim) {
        None | Some("") => Input::Default,
        Some("SourceGraphic") => Input::SourceGraphic,
        Some("SourceAlpha") => Input::SourceAlpha,
        Some("BackgroundImage" | "BackgroundAlpha" | "FillPaint" | "StrokePaint") => {
            Input::Transparent
        }
        Some(name) => Input::Named(name.to_owned()),
    }
}

fn flood_color(style: &ComputedStyle, local: &LocalStyle) -> [f32; 4] {
    let c = match local.flood_color {
        Some(ColorValue::Rgba(c)) => c,
        Some(ColorValue::CurrentColor) => style.color,
        None => crate::Rgba::BLACK,
    };
    let op = local.flood_opacity.unwrap_or(1.0).clamp(0.0, 1.0) as f32;
    [
        f32::from(c.r) / 255.0,
        f32::from(c.g) / 255.0,
        f32::from(c.b) / 255.0,
        f32::from(c.a) / 255.0 * op,
    ]
}

/// `stdDeviation`: one or two non-negative numbers.
fn std_deviation(dom: &Document, id: NodeId) -> (f64, f64) {
    match attr(dom, id, "stdDeviation").and_then(|v| numbers(v, 2)) {
        Some(v) if v.len() == 1 => (v[0], v[0]),
        Some(v) if v.len() == 2 => (v[0], v[1]),
        _ => (0.0, 0.0),
    }
}

/// Reads a filter primitive element.
pub(crate) fn parse_primitive(
    dom: &Document,
    id: NodeId,
    style: &ComputedStyle,
    local: &LocalStyle,
) -> Option<Primitive> {
    let name = dom.element_name(id)?;
    let tag = dom.atom_str(name.local);
    let input = parse_input(attr(dom, id, "in"));
    let input2 = parse_input(attr(dom, id, "in2"));
    let kind = match tag {
        "feFlood" => Kind::Flood {
            color: flood_color(style, local),
        },
        "feOffset" => Kind::Offset {
            input,
            dx: num(dom, id, "dx", 0.0),
            dy: num(dom, id, "dy", 0.0),
        },
        "feGaussianBlur" => {
            let (sx, sy) = std_deviation(dom, id);
            Kind::Blur { input, sx, sy }
        }
        "feDropShadow" => {
            let (sx, sy) = match attr(dom, id, "stdDeviation") {
                Some(_) => std_deviation(dom, id),
                None => (2.0, 2.0),
            };
            Kind::DropShadow {
                input,
                dx: num(dom, id, "dx", 2.0),
                dy: num(dom, id, "dy", 2.0),
                sx,
                sy,
                color: flood_color(style, local),
            }
        }
        "feBlend" => {
            let mode = match attr(dom, id, "mode").map(str::trim).unwrap_or("normal") {
                "normal" => CompositeOperation::SourceOver,
                other => match CompositeOperation::from_css_str(other) {
                    Some(op) if op.is_blend() => op,
                    _ => CompositeOperation::SourceOver,
                },
            };
            Kind::Blend {
                input,
                input2,
                mode,
            }
        }
        "feColorMatrix" => Kind::ColorMatrix {
            input,
            matrix: color_matrix(
                attr(dom, id, "type").map(str::trim).unwrap_or("matrix"),
                attr(dom, id, "values"),
            ),
        },
        "feComposite" => {
            let op = match attr(dom, id, "operator").map(str::trim).unwrap_or("over") {
                "in" => CompositeOp::In,
                "out" => CompositeOp::Out,
                "atop" => CompositeOp::Atop,
                "xor" => CompositeOp::Xor,
                "lighter" => CompositeOp::Lighter,
                "arithmetic" => CompositeOp::Arithmetic,
                _ => CompositeOp::Over,
            };
            let k = [
                num(dom, id, "k1", 0.0) as f32,
                num(dom, id, "k2", 0.0) as f32,
                num(dom, id, "k3", 0.0) as f32,
                num(dom, id, "k4", 0.0) as f32,
            ];
            Kind::Composite {
                input,
                input2,
                op,
                k,
            }
        }
        "feMerge" => {
            let mut inputs = Vec::new();
            for c in dom.children(id) {
                if inputs.len() >= MAX_PRIMITIVES {
                    break;
                }
                if dom.kind(c) == NodeKind::Element
                    && dom
                        .element_name(c)
                        .is_some_and(|n| dom.atom_str(n.local) == "feMergeNode")
                {
                    inputs.push(parse_input(attr(dom, c, "in")));
                }
            }
            Kind::Merge { inputs }
        }
        "feComponentTransfer" => {
            let mut funcs: [TransferFn; 4] = Default::default();
            for c in dom.children(id) {
                if dom.kind(c) != NodeKind::Element {
                    continue;
                }
                let Some(n) = dom.element_name(c) else {
                    continue;
                };
                let channel = match dom.atom_str(n.local) {
                    "feFuncR" => 0,
                    "feFuncG" => 1,
                    "feFuncB" => 2,
                    "feFuncA" => 3,
                    _ => continue,
                };
                funcs[channel] = transfer_fn(dom, c);
            }
            Kind::ComponentTransfer {
                input,
                funcs: Box::new(funcs),
            }
        }
        "feTile" => Kind::Tile { input },
        "feMorphology" => {
            let (rx, ry) = match attr(dom, id, "radius").and_then(|v| numbers(v, 2)) {
                Some(v) if v.len() == 1 => (v[0], v[0]),
                Some(v) if v.len() == 2 => (v[0], v[1]),
                _ => (0.0, 0.0),
            };
            Kind::Morphology {
                input,
                dilate: attr(dom, id, "operator").map(str::trim) == Some("dilate"),
                rx,
                ry,
            }
        }
        "feImage" | "feTurbulence" | "feConvolveMatrix" | "feDisplacementMap"
        | "feDiffuseLighting" | "feSpecularLighting" => Kind::Unsupported,
        _ => return None,
    };
    let len = |n: &str| attr(dom, id, n).and_then(Length::parse);
    Some(Primitive {
        kind,
        x: len("x"),
        y: len("y"),
        width: len("width"),
        height: len("height"),
        result: attr(dom, id, "result")
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .map(str::to_owned),
        linear: style.filters_linear,
    })
}

fn transfer_fn(dom: &Document, id: NodeId) -> TransferFn {
    let table = || -> Vec<f32> {
        attr(dom, id, "tableValues")
            .and_then(|v| numbers(v, 1024))
            .unwrap_or_default()
            .into_iter()
            .map(|v| v as f32)
            .collect()
    };
    match attr(dom, id, "type").map(str::trim) {
        Some("table") => {
            let t = table();
            if t.is_empty() {
                TransferFn::Identity
            } else {
                TransferFn::Table(t)
            }
        }
        Some("discrete") => {
            let t = table();
            if t.is_empty() {
                TransferFn::Identity
            } else {
                TransferFn::Discrete(t)
            }
        }
        Some("linear") => TransferFn::Linear {
            slope: num(dom, id, "slope", 1.0) as f32,
            intercept: num(dom, id, "intercept", 0.0) as f32,
        },
        Some("gamma") => TransferFn::Gamma {
            amplitude: num(dom, id, "amplitude", 1.0) as f32,
            exponent: num(dom, id, "exponent", 1.0) as f32,
            offset: num(dom, id, "offset", 0.0) as f32,
        },
        _ => TransferFn::Identity,
    }
}

const IDENTITY_MATRIX: [f32; 20] = [
    1.0, 0.0, 0.0, 0.0, 0.0, //
    0.0, 1.0, 0.0, 0.0, 0.0, //
    0.0, 0.0, 1.0, 0.0, 0.0, //
    0.0, 0.0, 0.0, 1.0, 0.0,
];

fn color_matrix(kind: &str, values: Option<&str>) -> [f32; 20] {
    let vals = values.and_then(|v| numbers(v, 21));
    match kind {
        "saturate" => {
            let s = match vals.as_deref() {
                Some([s]) => *s as f32,
                _ => 1.0,
            };
            [
                0.213 + 0.787 * s,
                0.715 - 0.715 * s,
                0.072 - 0.072 * s,
                0.0,
                0.0,
                0.213 - 0.213 * s,
                0.715 + 0.285 * s,
                0.072 - 0.072 * s,
                0.0,
                0.0,
                0.213 - 0.213 * s,
                0.715 - 0.715 * s,
                0.072 + 0.928 * s,
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
                1.0,
                0.0,
            ]
        }
        "hueRotate" => {
            let deg = match vals.as_deref() {
                Some([d]) => *d,
                _ => 0.0,
            };
            let (s, c) = deg.to_radians().sin_cos();
            let (s, c) = (s as f32, c as f32);
            [
                0.213 + c * 0.787 - s * 0.213,
                0.715 - c * 0.715 - s * 0.715,
                0.072 - c * 0.072 + s * 0.928,
                0.0,
                0.0,
                0.213 - c * 0.213 + s * 0.143,
                0.715 + c * 0.285 + s * 0.140,
                0.072 - c * 0.072 - s * 0.283,
                0.0,
                0.0,
                0.213 - c * 0.213 - s * 0.787,
                0.715 - c * 0.715 + s * 0.715,
                0.072 + c * 0.928 + s * 0.072,
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
                1.0,
                0.0,
            ]
        }
        "luminanceToAlpha" => [
            0.0, 0.0, 0.0, 0.0, 0.0, //
            0.0, 0.0, 0.0, 0.0, 0.0, //
            0.0, 0.0, 0.0, 0.0, 0.0, //
            0.2125, 0.7154, 0.0721, 0.0, 0.0,
        ],
        _ => match vals {
            Some(v) if v.len() == 20 => {
                let mut m = [0.0f32; 20];
                for (d, s) in m.iter_mut().zip(v) {
                    *d = s as f32;
                }
                m
            }
            _ => IDENTITY_MATRIX,
        },
    }
}

// ============================================================================
// Running a filter
// ============================================================================

/// How the element being filtered maps to device pixels.
pub(crate) struct Mapping {
    /// User space of the element to device pixels.
    pub ctm: Transform,
    /// The element's bounding box in user space.
    pub bbox: Option<BBox>,
    /// The nearest viewport, for percentages.
    pub viewport: (f64, f64),
}

/// The filter region in user space: `(x, y, width, height)`.
pub(crate) fn filter_region(def: &FilterDef, map: &Mapping) -> Option<(f64, f64, f64, f64)> {
    let r = match def.units {
        Units::ObjectBoundingBox => {
            let b = map.bbox?;
            let (bw, bh) = (b.width(), b.height());
            if bw <= 0.0 || bh <= 0.0 {
                return None;
            }
            let f = |l: Option<Length>, d: f64| l.map_or(d, Length::resolve_bbox);
            (
                b.min_x + f(def.x, -0.1) * bw,
                b.min_y + f(def.y, -0.1) * bh,
                f(def.width, 1.2) * bw,
                f(def.height, 1.2) * bh,
            )
        }
        Units::UserSpaceOnUse => {
            let (vw, vh) = map.viewport;
            let f = |l: Option<Length>, d: f64, r: f64| l.map_or(d * r, |l| l.resolve(r));
            (
                f(def.x, -0.1, vw),
                f(def.y, -0.1, vh),
                f(def.width, 1.2, vw),
                f(def.height, 1.2, vh),
            )
        }
    };
    (r.2 > 0.0
        && r.3 > 0.0
        && r.0.is_finite()
        && r.1.is_finite()
        && r.2.is_finite()
        && r.3.is_finite())
    .then_some(r)
}

/// Device bounds `(x0, y0, x1, y1)` of a user rectangle, edges rounded.
pub(crate) fn device_rect(ctm: Transform, r: (f64, f64, f64, f64)) -> (f64, f64, f64, f64) {
    let corners = [
        ctm.apply(r.0, r.1),
        ctm.apply(r.0 + r.2, r.1),
        ctm.apply(r.0, r.1 + r.3),
        ctm.apply(r.0 + r.2, r.1 + r.3),
    ];
    let mut b = (
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    );
    for (x, y) in corners {
        b.0 = b.0.min(x);
        b.1 = b.1.min(y);
        b.2 = b.2.max(x);
        b.3 = b.3.max(y);
    }
    b
}

/// A device-pixel rectangle relative to the filter region buffer.
#[derive(Clone, Copy, Debug, PartialEq)]
struct IRect {
    x0: i64,
    y0: i64,
    x1: i64,
    y1: i64,
}

impl IRect {
    fn intersect(self, o: IRect) -> IRect {
        IRect {
            x0: self.x0.max(o.x0),
            y0: self.y0.max(o.y0),
            x1: self.x1.min(o.x1).max(self.x0.max(o.x0)),
            y1: self.y1.min(o.y1).max(self.y0.max(o.y0)),
        }
    }
    fn union(self, o: IRect) -> IRect {
        IRect {
            x0: self.x0.min(o.x0),
            y0: self.y0.min(o.y0),
            x1: self.x1.max(o.x1),
            y1: self.y1.max(o.y1),
        }
    }
    fn contains(self, x: i64, y: i64) -> bool {
        x >= self.x0 && x < self.x1 && y >= self.y0 && y < self.y1
    }
}

/// An intermediate result: premultiplied RGBA, region-sized.
struct Img {
    data: Vec<f32>,
    linear: bool,
    sub: IRect,
}

struct Run<'a> {
    w: usize,
    h: usize,
    /// Region origin in device pixels.
    ox: f64,
    oy: f64,
    map: &'a Mapping,
    prim_units: Units,
    live_bytes: usize,
    full: IRect,
}

impl Run<'_> {
    fn alloc(&mut self) -> Option<Vec<f32>> {
        let len = self.w.checked_mul(self.h)?.checked_mul(4)?;
        let bytes = len.checked_mul(4)?;
        if self.live_bytes.saturating_add(bytes) > MAX_FILTER_BYTES {
            return None;
        }
        let mut v = Vec::new();
        v.try_reserve_exact(len).ok()?;
        v.resize(len, 0.0);
        self.live_bytes += bytes;
        Some(v)
    }

    fn free(&mut self, img: Img) {
        self.live_bytes = self.live_bytes.saturating_sub(img.data.len() * 4);
    }

    /// A primitive's length in user space (`primitiveUnits`).
    fn user_scalar(&self, v: f64, horizontal: bool) -> f64 {
        match self.prim_units {
            Units::UserSpaceOnUse => v,
            Units::ObjectBoundingBox => match self.map.bbox {
                Some(b) => v * if horizontal { b.width() } else { b.height() },
                None => 0.0,
            },
        }
    }

    /// `(sx, sy)` in device pixels for a user-space pair along the axes.
    fn device_pair(&self, sx: f64, sy: f64) -> (f64, f64) {
        let [a, b, c, d, _, _] = self.map.ctm.0;
        (
            (self.user_scalar(sx, true) * a.hypot(b)).abs(),
            (self.user_scalar(sy, false) * c.hypot(d)).abs(),
        )
    }

    /// A user-space offset in device pixels.
    fn device_offset(&self, dx: f64, dy: f64) -> (f64, f64) {
        let [a, b, c, d, _, _] = self.map.ctm.0;
        let ux = self.user_scalar(dx, true);
        let uy = self.user_scalar(dy, false);
        (a * ux + c * uy, b * ux + d * uy)
    }

    /// The subregion of a primitive, defaulting to `default`.
    fn subregion(&self, p: &Primitive, default: IRect) -> IRect {
        if p.x.is_none() && p.y.is_none() && p.width.is_none() && p.height.is_none() {
            return default;
        }
        // The default rectangle in user space, from device pixels.
        let inv = self.map.ctm.invert();
        let (dux, duy, duw, duh) = match inv {
            Some(inv) => {
                let r = device_rect(
                    inv,
                    (
                        default.x0 as f64 + self.ox,
                        default.y0 as f64 + self.oy,
                        (default.x1 - default.x0) as f64,
                        (default.y1 - default.y0) as f64,
                    ),
                );
                (r.0, r.1, r.2 - r.0, r.3 - r.1)
            }
            None => return default,
        };
        let (x, y, w, h) = match self.prim_units {
            Units::UserSpaceOnUse => {
                let (vw, vh) = self.map.viewport;
                (
                    p.x.map_or(dux, |l| l.resolve(vw)),
                    p.y.map_or(duy, |l| l.resolve(vh)),
                    p.width.map_or(duw, |l| l.resolve(vw)),
                    p.height.map_or(duh, |l| l.resolve(vh)),
                )
            }
            Units::ObjectBoundingBox => {
                let Some(b) = self.map.bbox else {
                    return default;
                };
                (
                    p.x.map_or(dux, |l| b.min_x + l.resolve_bbox() * b.width()),
                    p.y.map_or(duy, |l| b.min_y + l.resolve_bbox() * b.height()),
                    p.width.map_or(duw, |l| l.resolve_bbox() * b.width()),
                    p.height.map_or(duh, |l| l.resolve_bbox() * b.height()),
                )
            }
        };
        if !(w > 0.0 && h > 0.0) {
            return IRect {
                x0: 0,
                y0: 0,
                x1: 0,
                y1: 0,
            };
        }
        let r = device_rect(self.map.ctm, (x, y, w, h));
        let to_i = |v: f64, o: f64| (v - o).round().clamp(-1e9, 1e9) as i64;
        IRect {
            x0: to_i(r.0, self.ox),
            y0: to_i(r.1, self.oy),
            x1: to_i(r.2, self.ox),
            y1: to_i(r.3, self.oy),
        }
        .intersect(self.full)
    }
}

/// Where a primitive's input comes from once names are resolved.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Src {
    Graphic,
    Alpha,
    Transparent,
    Result(usize),
}

/// Runs `def` over `source` (premultiplied RGBA8, `w * h`, the filter
/// region whose top-left device pixel is `(ox, oy)`). Returns the result
/// as premultiplied RGBA8, or `None` if the filter fails (the element is
/// then not drawn).
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply(
    def: &FilterDef,
    map: &Mapping,
    source: &[u8],
    w: u32,
    h: u32,
    ox: i32,
    oy: i32,
) -> Option<Vec<u8>> {
    let (w, h) = (w as usize, h as usize);
    if w == 0 || h == 0 || source.len() < w * h * 4 || w * h > MAX_FILTER_PIXELS {
        return None;
    }
    if def.primitives.is_empty() {
        // An empty filter makes the element transparent.
        return Some(vec![0; w * h * 4]);
    }
    let full = IRect {
        x0: 0,
        y0: 0,
        x1: w as i64,
        y1: h as i64,
    };
    let mut run = Run {
        w,
        h,
        ox: f64::from(ox),
        oy: f64::from(oy),
        map,
        prim_units: def.primitive_units,
        live_bytes: 0,
        full,
    };

    // Resolve inputs to sources, and the last use of each result.
    let n = def.primitives.len();
    let mut names: Vec<(String, usize)> = Vec::new();
    let mut srcs: Vec<Vec<Src>> = Vec::with_capacity(n);
    let mut last_use = vec![0usize; n];
    for (i, p) in def.primitives.iter().enumerate() {
        let resolve = |inp: &Input| -> Src {
            let previous = if i == 0 {
                Src::Graphic
            } else {
                Src::Result(i - 1)
            };
            match inp {
                Input::Default => previous,
                Input::SourceGraphic => Src::Graphic,
                Input::SourceAlpha => Src::Alpha,
                Input::Transparent => Src::Transparent,
                Input::Named(name) => names
                    .iter()
                    .rev()
                    .find(|(n, _)| n == name)
                    .map_or(previous, |&(_, j)| Src::Result(j)),
            }
        };
        let list: Vec<Src> = p.kind.inputs().into_iter().map(resolve).collect();
        for s in &list {
            if let Src::Result(j) = *s {
                last_use[j] = last_use[j].max(i);
            }
        }
        srcs.push(list);
        if let Some(r) = &p.result {
            names.push((r.clone(), i));
        }
    }
    last_use[n - 1] = n;

    // SourceGraphic in sRGB, premultiplied f32.
    let mut graphic = run.alloc()?;
    for (d, s) in graphic.iter_mut().zip(source.iter()) {
        *d = f32::from(*s) / 255.0;
    }
    let graphic_img = Img {
        data: graphic,
        linear: false,
        sub: full,
    };
    let mut converted_graphic: Option<Img> = None;

    let mut results: Vec<Option<Img>> = (0..n).map(|_| None).collect();
    for i in 0..n {
        let p = &def.primitives[i];
        // Fetch inputs as owned copies in this primitive's colour space.
        let mut inputs: Vec<Img> = Vec::with_capacity(srcs[i].len());
        for &s in &srcs[i] {
            let img = match s {
                Src::Graphic => {
                    if p.linear {
                        if converted_graphic.is_none() {
                            let mut data = run.alloc()?;
                            data.copy_from_slice(&graphic_img.data);
                            let mut img = Img {
                                data,
                                linear: false,
                                sub: full,
                            };
                            to_space(&mut img, true);
                            converted_graphic = Some(img);
                        }
                        clone_img(&mut run, converted_graphic.as_ref()?)?
                    } else {
                        clone_img(&mut run, &graphic_img)?
                    }
                }
                Src::Alpha => {
                    let mut data = run.alloc()?;
                    for (d, s) in data
                        .as_chunks_mut::<4>()
                        .0
                        .iter_mut()
                        .zip(graphic_img.data.as_chunks::<4>().0)
                    {
                        d[3] = s[3];
                    }
                    Img {
                        data,
                        linear: p.linear,
                        sub: full,
                    }
                }
                Src::Transparent => Img {
                    data: run.alloc()?,
                    linear: p.linear,
                    sub: full,
                },
                Src::Result(j) => {
                    let mut img = clone_img(&mut run, results[j].as_ref()?)?;
                    to_space(&mut img, p.linear);
                    img
                }
            };
            inputs.push(img);
        }
        // Default subregion: the union of the inputs' (the full region if
        // any is a standard input or there is none).
        let standard = srcs[i].iter().any(|s| !matches!(s, Src::Result(_)));
        let default = if srcs[i].is_empty() || standard || matches!(p.kind, Kind::Tile { .. }) {
            full
        } else {
            inputs
                .iter()
                .map(|im| im.sub)
                .reduce(IRect::union)
                .unwrap_or(full)
        };
        let sub = run.subregion(p, default);
        let mut out = run_primitive(&mut run, p, &mut inputs, sub)?;
        out.linear = p.linear;
        // Clip to the subregion.
        clip_to(&mut out.data, w, h, sub);
        out.sub = sub;
        for img in inputs {
            run.free(img);
        }
        results[i] = Some(out);
        // Free results no longer needed.
        for j in 0..i {
            if last_use[j] <= i
                && let Some(img) = results[j].take()
            {
                run.free(img);
            }
        }
    }

    let mut last = results[n - 1].take()?;
    to_space(&mut last, false);
    let mut out = Vec::new();
    out.try_reserve_exact(w * h * 4).ok()?;
    out.extend(
        last.data
            .iter()
            .map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8),
    );
    // Keep premultiplied invariants after rounding.
    for px in out.as_chunks_mut::<4>().0 {
        let a = px[3];
        px[0] = px[0].min(a);
        px[1] = px[1].min(a);
        px[2] = px[2].min(a);
    }
    Some(out)
}

fn clone_img(run: &mut Run<'_>, img: &Img) -> Option<Img> {
    let mut data = run.alloc()?;
    data.copy_from_slice(&img.data);
    Some(Img {
        data,
        linear: img.linear,
        sub: img.sub,
    })
}

fn clip_to(data: &mut [f32], w: usize, h: usize, sub: IRect) {
    for y in 0..h {
        for x in 0..w {
            if !sub.contains(x as i64, y as i64) {
                let o = (y * w + x) * 4;
                data[o..o + 4].fill(0.0);
            }
        }
    }
}

#[inline]
fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

#[inline]
fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// Converts `img` to linearRGB (`linear`) or sRGB in place.
fn to_space(img: &mut Img, linear: bool) {
    if img.linear == linear {
        return;
    }
    let f = if linear {
        srgb_to_linear
    } else {
        linear_to_srgb
    };
    for px in img.data.as_chunks_mut::<4>().0 {
        let a = px[3];
        if a <= 0.0 {
            px[..3].fill(0.0);
            continue;
        }
        for c in &mut px[..3] {
            *c = f((*c / a).clamp(0.0, 1.0)) * a;
        }
    }
    img.linear = linear;
}

fn run_primitive(run: &mut Run<'_>, p: &Primitive, inputs: &mut [Img], sub: IRect) -> Option<Img> {
    let (w, h) = (run.w, run.h);
    let take = |inputs: &mut [Img], i: usize| -> Option<Img> {
        let slot = inputs.get_mut(i)?;
        Some(Img {
            data: std::mem::take(&mut slot.data),
            linear: slot.linear,
            sub: slot.sub,
        })
    };
    match &p.kind {
        Kind::Flood { color } => {
            let mut data = run.alloc()?;
            let mut c = [color[0], color[1], color[2]];
            if p.linear {
                for v in &mut c {
                    *v = srgb_to_linear(*v);
                }
            }
            let a = color[3];
            let px = [c[0] * a, c[1] * a, c[2] * a, a];
            for y in sub.y0.max(0)..sub.y1.min(h as i64) {
                for x in sub.x0.max(0)..sub.x1.min(w as i64) {
                    let o = (y as usize * w + x as usize) * 4;
                    data[o..o + 4].copy_from_slice(&px);
                }
            }
            Some(Img {
                data,
                linear: p.linear,
                sub,
            })
        }
        Kind::Unsupported => Some(Img {
            data: run.alloc()?,
            linear: p.linear,
            sub,
        }),
        Kind::Offset { dx, dy, .. } => {
            let src = take(inputs, 0)?;
            let (ddx, ddy) = run.device_offset(*dx, *dy);
            let mut data = run.alloc()?;
            offset(&src.data, &mut data, w, h, ddx, ddy);
            Some(Img {
                data,
                linear: src.linear,
                sub,
            })
        }
        Kind::Blur { sx, sy, .. } => {
            let mut img = take(inputs, 0)?;
            let (dsx, dsy) = if *sx < 0.0 || *sy < 0.0 {
                (0.0, 0.0)
            } else {
                run.device_pair(*sx, *sy)
            };
            blur(
                &mut img.data,
                w,
                h,
                dsx.min(MAX_KERNEL),
                dsy.min(MAX_KERNEL),
            )?;
            Some(img)
        }
        Kind::DropShadow {
            dx,
            dy,
            sx,
            sy,
            color,
            ..
        } => {
            let src = take(inputs, 0)?;
            let mut shadow = run.alloc()?;
            let mut c = [color[0], color[1], color[2]];
            if p.linear {
                for v in &mut c {
                    *v = srgb_to_linear(*v);
                }
            }
            for (d, s) in shadow
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(src.data.as_chunks::<4>().0)
            {
                d[3] = s[3];
            }
            let (dsx, dsy) = run.device_pair(sx.max(0.0), sy.max(0.0));
            blur(&mut shadow, w, h, dsx.min(MAX_KERNEL), dsy.min(MAX_KERNEL))?;
            let (ddx, ddy) = run.device_offset(*dx, *dy);
            let mut moved = run.alloc()?;
            offset(&shadow, &mut moved, w, h, ddx, ddy);
            for px in moved.as_chunks_mut::<4>().0 {
                let a = px[3] * color[3];
                px[0] = c[0] * a;
                px[1] = c[1] * a;
                px[2] = c[2] * a;
                px[3] = a;
            }
            // The input over its shadow.
            for (d, s) in moved
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(src.data.as_chunks::<4>().0)
            {
                let inv = 1.0 - s[3];
                for k in 0..4 {
                    d[k] = s[k] + d[k] * inv;
                }
            }
            run.live_bytes = run.live_bytes.saturating_sub(shadow.len() * 4);
            Some(Img {
                data: moved,
                linear: src.linear,
                sub,
            })
        }
        Kind::Blend { mode, .. } => {
            let top = take(inputs, 0)?;
            let mut bottom = take(inputs, 1)?;
            for (d, s) in bottom
                .data
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(top.data.as_chunks::<4>().0)
            {
                let r = scan::blend([s[0], s[1], s[2], s[3]], [d[0], d[1], d[2], d[3]], *mode);
                d.copy_from_slice(&r);
            }
            run.live_bytes = run.live_bytes.saturating_sub(top.data.len() * 4);
            Some(bottom)
        }
        Kind::ColorMatrix { matrix: m, .. } => {
            let mut img = take(inputs, 0)?;
            for px in img.data.as_chunks_mut::<4>().0 {
                let a = px[3];
                let (r, g, b) = if a > 0.0 {
                    (px[0] / a, px[1] / a, px[2] / a)
                } else {
                    (0.0, 0.0, 0.0)
                };
                let row = |k: usize| {
                    (m[k] * r + m[k + 1] * g + m[k + 2] * b + m[k + 3] * a + m[k + 4])
                        .clamp(0.0, 1.0)
                };
                let (nr, ng, nb, na) = (row(0), row(5), row(10), row(15));
                px[0] = nr * na;
                px[1] = ng * na;
                px[2] = nb * na;
                px[3] = na;
            }
            Some(img)
        }
        Kind::Composite { op, k, .. } => {
            let top = take(inputs, 0)?;
            let mut bottom = take(inputs, 1)?;
            for (d, s) in bottom
                .data
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(top.data.as_chunks::<4>().0)
            {
                let (sa, da) = (s[3], d[3]);
                let mut o = [0.0f32; 4];
                match op {
                    CompositeOp::Over => {
                        for c in 0..4 {
                            o[c] = s[c] + d[c] * (1.0 - sa);
                        }
                    }
                    CompositeOp::In => {
                        for c in 0..4 {
                            o[c] = s[c] * da;
                        }
                    }
                    CompositeOp::Out => {
                        for c in 0..4 {
                            o[c] = s[c] * (1.0 - da);
                        }
                    }
                    CompositeOp::Atop => {
                        for c in 0..4 {
                            o[c] = s[c] * da + d[c] * (1.0 - sa);
                        }
                    }
                    CompositeOp::Xor => {
                        for c in 0..4 {
                            o[c] = s[c] * (1.0 - da) + d[c] * (1.0 - sa);
                        }
                    }
                    CompositeOp::Lighter => {
                        for c in 0..4 {
                            o[c] = (s[c] + d[c]).min(1.0);
                        }
                    }
                    CompositeOp::Arithmetic => {
                        for c in 0..4 {
                            o[c] = (k[0] * s[c] * d[c] + k[1] * s[c] + k[2] * d[c] + k[3])
                                .clamp(0.0, 1.0);
                        }
                        for c in 0..3 {
                            o[c] = o[c].min(o[3]);
                        }
                    }
                }
                d.copy_from_slice(&o);
            }
            run.live_bytes = run.live_bytes.saturating_sub(top.data.len() * 4);
            Some(bottom)
        }
        Kind::Merge { .. } => {
            let mut data = run.alloc()?;
            for img in inputs.iter() {
                for (d, s) in data
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(img.data.as_chunks::<4>().0)
                {
                    let inv = 1.0 - s[3];
                    for c in 0..4 {
                        d[c] = s[c] + d[c] * inv;
                    }
                }
            }
            Some(Img {
                data,
                linear: p.linear,
                sub,
            })
        }
        Kind::ComponentTransfer { funcs, .. } => {
            let mut img = take(inputs, 0)?;
            for px in img.data.as_chunks_mut::<4>().0 {
                let a = px[3];
                let mut c = if a > 0.0 {
                    [px[0] / a, px[1] / a, px[2] / a, a]
                } else {
                    [0.0, 0.0, 0.0, 0.0]
                };
                for (v, f) in c.iter_mut().zip(funcs.iter()) {
                    *v = transfer(f, *v).clamp(0.0, 1.0);
                }
                px[0] = c[0] * c[3];
                px[1] = c[1] * c[3];
                px[2] = c[2] * c[3];
                px[3] = c[3];
            }
            Some(img)
        }
        Kind::Tile { .. } => {
            let src = take(inputs, 0)?;
            let t = src.sub;
            let (tw, th) = (t.x1 - t.x0, t.y1 - t.y0);
            let mut data = run.alloc()?;
            if tw > 0 && th > 0 {
                for y in sub.y0.max(0)..sub.y1.min(h as i64) {
                    let sy = t.y0 + (y - t.y0).rem_euclid(th);
                    for x in sub.x0.max(0)..sub.x1.min(w as i64) {
                        let sx = t.x0 + (x - t.x0).rem_euclid(tw);
                        if sx < 0 || sy < 0 || sx >= w as i64 || sy >= h as i64 {
                            continue;
                        }
                        let so = (sy as usize * w + sx as usize) * 4;
                        let o = (y as usize * w + x as usize) * 4;
                        data[o..o + 4].copy_from_slice(&src.data[so..so + 4]);
                    }
                }
            }
            Some(Img {
                data,
                linear: src.linear,
                sub,
            })
        }
        Kind::Morphology { dilate, rx, ry, .. } => {
            let mut img = take(inputs, 0)?;
            if *rx < 0.0 || *ry < 0.0 || (*rx == 0.0 && *ry == 0.0) {
                // Disabled: the result is the input.
                return Some(img);
            }
            let (drx, dry) = run.device_pair(*rx, *ry);
            let rxi = drx.min(MAX_KERNEL).round() as usize;
            let ryi = dry.min(MAX_KERNEL).round() as usize;
            morphology(&mut img.data, w, h, rxi, ryi, *dilate)?;
            Some(img)
        }
    }
}

fn transfer(f: &TransferFn, c: f32) -> f32 {
    match f {
        TransferFn::Identity => c,
        TransferFn::Table(t) => {
            let n = t.len() - 1;
            if n == 0 {
                return t[0];
            }
            let pos = c.clamp(0.0, 1.0) * n as f32;
            let k = (pos.floor() as usize).min(n - 1);
            let frac = pos - k as f32;
            t[k] + (t[k + 1] - t[k]) * frac
        }
        TransferFn::Discrete(t) => {
            let n = t.len();
            let k = ((c.clamp(0.0, 1.0) * n as f32).floor() as usize).min(n - 1);
            t[k]
        }
        TransferFn::Linear { slope, intercept } => slope * c + intercept,
        TransferFn::Gamma {
            amplitude,
            exponent,
            offset,
        } => amplitude * c.max(0.0).powf(*exponent) + offset,
    }
}

/// Moves `src` by `(dx, dy)` device pixels into `dst` (transparent where
/// nothing lands), bilinearly for fractional offsets.
fn offset(src: &[f32], dst: &mut [f32], w: usize, h: usize, dx: f64, dy: f64) {
    if !dx.is_finite() || !dy.is_finite() {
        return;
    }
    // Anything moved further than the buffer is gone.
    let dx = dx.clamp(-(w as f64) - 2.0, w as f64 + 2.0);
    let dy = dy.clamp(-(h as f64) - 2.0, h as f64 + 2.0);
    let rx = dx.round();
    let ry = dy.round();
    let integral = (dx - rx).abs() < 1e-3 && (dy - ry).abs() < 1e-3;
    let get = |x: i64, y: i64| -> [f32; 4] {
        if x < 0 || y < 0 || x >= w as i64 || y >= h as i64 {
            [0.0; 4]
        } else {
            let o = (y as usize * w + x as usize) * 4;
            [src[o], src[o + 1], src[o + 2], src[o + 3]]
        }
    };
    for y in 0..h {
        for x in 0..w {
            let o = (y * w + x) * 4;
            if integral {
                let p = get(x as i64 - rx as i64, y as i64 - ry as i64);
                dst[o..o + 4].copy_from_slice(&p);
            } else {
                let sx = x as f64 - dx;
                let sy = y as f64 - dy;
                let x0 = sx.floor();
                let y0 = sy.floor();
                let fx = (sx - x0) as f32;
                let fy = (sy - y0) as f32;
                let (x0, y0) = (x0 as i64, y0 as i64);
                let a = get(x0, y0);
                let b = get(x0 + 1, y0);
                let c = get(x0, y0 + 1);
                let d = get(x0 + 1, y0 + 1);
                for k in 0..4 {
                    let top = a[k] + (b[k] - a[k]) * fx;
                    let bot = c[k] + (d[k] - c[k]) * fx;
                    dst[o + k] = top + (bot - top) * fy;
                }
            }
        }
    }
}

/// Gaussian blur of a premultiplied RGBA buffer with standard deviations
/// `(sx, sy)` in pixels, as Filter Effects 1 describes it: three box blurs
/// for a deviation of 2 or more, an exact kernel below.
fn blur(data: &mut [f32], w: usize, h: usize, sx: f64, sy: f64) -> Option<()> {
    let mut line: Vec<f32> = Vec::new();
    let mut tmp: Vec<f32> = Vec::new();
    let mut prefix: Vec<f64> = Vec::new();
    let longest = w.max(h);
    line.try_reserve_exact(longest).ok()?;
    tmp.try_reserve_exact(longest).ok()?;
    prefix.try_reserve_exact(longest + 1).ok()?;
    line.resize(longest, 0.0);
    tmp.resize(longest, 0.0);
    prefix.resize(longest + 1, 0.0);
    if sx > 0.0 {
        for y in 0..h {
            for c in 0..4 {
                for x in 0..w {
                    line[x] = data[(y * w + x) * 4 + c];
                }
                blur_line(&mut line[..w], &mut tmp[..w], &mut prefix, sx);
                for x in 0..w {
                    data[(y * w + x) * 4 + c] = line[x];
                }
            }
        }
    }
    if sy > 0.0 {
        for x in 0..w {
            for c in 0..4 {
                for y in 0..h {
                    line[y] = data[(y * w + x) * 4 + c];
                }
                blur_line(&mut line[..h], &mut tmp[..h], &mut prefix, sy);
                for y in 0..h {
                    data[(y * w + x) * 4 + c] = line[y];
                }
            }
        }
    }
    Some(())
}

#[allow(clippy::needless_range_loop)]
fn blur_line(line: &mut [f32], tmp: &mut [f32], prefix: &mut [f64], s: f64) {
    let n = line.len();
    if n == 0 {
        return;
    }
    if s < 2.0 {
        let radius = (s * 3.0).ceil() as usize;
        if radius == 0 {
            return;
        }
        let mut kernel = Vec::with_capacity(radius * 2 + 1);
        let mut sum = 0.0f64;
        for i in 0..=radius * 2 {
            let d = i as f64 - radius as f64;
            let v = (-d * d / (2.0 * s * s)).exp();
            kernel.push(v);
            sum += v;
        }
        for x in 0..n {
            let mut acc = 0.0f64;
            for (i, k) in kernel.iter().enumerate() {
                let sx = x as i64 + i as i64 - radius as i64;
                if sx >= 0 && (sx as usize) < n {
                    acc += f64::from(line[sx as usize]) * k;
                }
            }
            tmp[x] = (acc / sum) as f32;
        }
        line.copy_from_slice(tmp);
        return;
    }
    let d = (s * 3.0 * (2.0 * std::f64::consts::PI).sqrt() / 4.0 + 0.5).floor() as usize;
    let d = d.max(1);
    if d % 2 == 1 {
        let r = (d - 1) / 2;
        for _ in 0..3 {
            box_pass(line, tmp, prefix, r, r);
        }
    } else {
        let half = d / 2;
        box_pass(line, tmp, prefix, half, half - 1);
        box_pass(line, tmp, prefix, half - 1, half);
        box_pass(line, tmp, prefix, half, half);
    }
}

/// One box blur over `[x - lo, x + hi]`, transparent beyond the ends.
#[allow(clippy::needless_range_loop)]
fn box_pass(line: &mut [f32], tmp: &mut [f32], prefix: &mut [f64], lo: usize, hi: usize) {
    let n = line.len();
    prefix[0] = 0.0;
    for i in 0..n {
        prefix[i + 1] = prefix[i] + f64::from(line[i]);
    }
    let size = (lo + hi + 1) as f64;
    for x in 0..n {
        let a = x.saturating_sub(lo);
        let b = (x + hi + 1).min(n);
        tmp[x] = ((prefix[b] - prefix[a]) / size) as f32;
    }
    line.copy_from_slice(&tmp[..n]);
}

/// Erodes (minimum) or dilates (maximum) each channel over a
/// `(2 rx + 1) x (2 ry + 1)` rectangle, transparent beyond the edges, in
/// time independent of the radius (van Herk / Gil-Werman).
fn morphology(
    data: &mut [f32],
    w: usize,
    h: usize,
    rx: usize,
    ry: usize,
    dilate: bool,
) -> Option<()> {
    let longest = w.max(h);
    let r = rx.max(ry);
    let m = longest.checked_add(r.checked_mul(2)?)?;
    let mut line: Vec<f32> = Vec::new();
    let mut padded: Vec<f32> = Vec::new();
    let mut g: Vec<f32> = Vec::new();
    let mut hh: Vec<f32> = Vec::new();
    line.try_reserve_exact(longest).ok()?;
    padded.try_reserve_exact(m).ok()?;
    g.try_reserve_exact(m).ok()?;
    hh.try_reserve_exact(m).ok()?;
    line.resize(longest, 0.0);
    padded.resize(m, 0.0);
    g.resize(m, 0.0);
    hh.resize(m, 0.0);
    let mut scratch = MorphScratch {
        padded,
        g,
        h: hh,
        dilate,
    };
    if rx > 0 {
        for y in 0..h {
            for c in 0..4 {
                for x in 0..w {
                    line[x] = data[(y * w + x) * 4 + c];
                }
                scratch.line(&mut line[..w], rx);
                for x in 0..w {
                    data[(y * w + x) * 4 + c] = line[x];
                }
            }
        }
    }
    if ry > 0 {
        for x in 0..w {
            for c in 0..4 {
                for y in 0..h {
                    line[y] = data[(y * w + x) * 4 + c];
                }
                scratch.line(&mut line[..h], ry);
                for y in 0..h {
                    data[(y * w + x) * 4 + c] = line[y];
                }
            }
        }
    }
    Some(())
}

struct MorphScratch {
    padded: Vec<f32>,
    g: Vec<f32>,
    h: Vec<f32>,
    dilate: bool,
}

impl MorphScratch {
    #[allow(clippy::needless_range_loop)]
    fn line(&mut self, line: &mut [f32], r: usize) {
        let n = line.len();
        let k = 2 * r + 1;
        let m = n + 2 * r;
        let op = |a: f32, b: f32| if self.dilate { a.max(b) } else { a.min(b) };
        let a = &mut self.padded[..m];
        a.fill(0.0);
        a[r..r + n].copy_from_slice(line);
        for i in 0..m {
            self.g[i] = if i % k == 0 {
                a[i]
            } else {
                op(self.g[i - 1], a[i])
            };
        }
        for i in (0..m).rev() {
            self.h[i] = if i == m - 1 || (i + 1) % k == 0 {
                a[i]
            } else {
                op(self.h[i + 1], a[i])
            };
        }
        for (j, out) in line.iter_mut().enumerate() {
            *out = op(self.h[j], self.g[j + k - 1]);
        }
    }
}

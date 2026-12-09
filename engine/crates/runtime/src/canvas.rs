//! `<canvas>` for script: the natives behind `canvas.js` (the Web IDL side
//! of `CanvasRenderingContext2D`, `CanvasGradient`, `CanvasPattern`,
//! `Path2D`, `ImageData`, `TextMetrics`, `ImageBitmap`, `OffscreenCanvas`,
//! compiled when a page first asks for a context), over `feather-canvas`.
//!
//! Every native object script can hold (a context, a gradient, a pattern,
//! a path, a bitmap) is a slot here, reached through a small host object
//! (its "handle", tagged [`TAG_CANVAS`]) that `canvas.js` keeps privately.
//! When the handle is collected the slot goes, and with it the pixels: a
//! canvas element taken out of the document that nothing refers to any
//! more frees its bitmap at the next collection.
//!
//! Memory: a context's bitmap is allocated on the first drawing that
//! writes a pixel (`Canvas2D::new_lazy`), and given back by `reset()` and
//! by a change of `width` or `height`. A canvas over [`MAX_CANVAS_PIXELS`]
//! or one that would take the page over [`MAX_PAGE_PIXELS`] gets a context
//! whose bitmap is empty (0 by 0): drawing on it does nothing, reading it
//! gives transparent pixels, and the console says why.

use std::collections::HashMap;
use std::rc::Rc;

use feather_canvas::{
    Canvas2D, CanvasError, CanvasPattern, ColorSpace, ContextAttributes,
    Direction, FillRule, FontKerning, FontStretch, FontVariantCaps, ImageData,
    ImageSmoothingQuality, LineCap, LineJoin, PaintStyle, Path2D, Repetition, Rgba, TextAlign,
    TextBaseline, TextRendering,
};
use feather_dom::{NodeId, atom};
use feather_js::{Args, Cx, Intrinsic, JsResult, NativeSpec, ObjRef, Value};

use crate::ConsoleLevel;
use crate::binding::{host, host_opt, node_of};
use crate::host::{HostState, split, word};
use crate::util::dom_error;

/// The data word tag of a canvas handle.
pub(crate) const TAG_CANVAS: u64 = 20;

/// The most pixels one canvas may have (`16384 x 16384` is Chrome's; the
/// engine keeps to what `feather-canvas` allows: 64M pixels, 256 MiB).
pub const MAX_CANVAS_PIXELS: u64 = feather_canvas::MAX_PIXELS as u64;
/// The most pixels all the canvases of a page may have together.
pub const MAX_PAGE_PIXELS: u64 = 128 * 1024 * 1024;

pub(crate) struct Context {
    /// The canvas element (`None`: an `OffscreenCanvas`).
    pub node: Option<NodeId>,
    pub canvas: Canvas2D,
    /// The size script asked for (the bitmap may be 0 by 0 when that was
    /// refused).
    pub width: u32,
    pub height: u32,
    /// Bumps with each resize (which resets the drawing state), so the
    /// script side knows to forget its copy of it.
    pub generation: u32,
}

pub(crate) enum Slot {
    Context(Box<Context>),
    Gradient(PaintStyle),
    Pattern(CanvasPattern),
    Path(Path2D),
    /// An `ImageBitmap`; `None` once closed.
    Bitmap(Option<Rc<ImageData>>),
}

struct Entry {
    slot: Slot,
    handle: ObjRef,
}

/// The page's canvas objects.
#[derive(Default)]
pub(crate) struct CanvasState {
    entries: Vec<Option<Entry>>,
    free: Vec<u32>,
    /// The context of each canvas element that has one.
    by_node: HashMap<NodeId, u32>,
    /// Bumps whenever a canvas element's pixels may have changed.
    pub epoch: u64,
    /// Pixels of every context's bitmap at its full size.
    declared_pixels: u64,
}

impl CanvasState {
    fn add(&mut self, slot: Slot, handle: ObjRef) -> u32 {
        let entry = Some(Entry { slot, handle });
        if let Some(i) = self.free.pop() {
            self.entries[i as usize] = entry;
            i
        } else {
            self.entries.push(entry);
            (self.entries.len() - 1) as u32
        }
    }

    fn slot_mut(&mut self, i: u32) -> Option<&mut Slot> {
        self.entries.get_mut(i as usize)?.as_mut().map(|e| &mut e.slot)
    }

    fn slot(&self, i: u32) -> Option<&Slot> {
        self.entries.get(i as usize)?.as_ref().map(|e| &e.slot)
    }

    fn context_mut(&mut self, i: u32) -> Option<&mut Context> {
        match self.slot_mut(i)? {
            Slot::Context(c) => Some(c),
            _ => None,
        }
    }

    /// The canvas elements that have a context.
    pub(crate) fn nodes(&self) -> Vec<NodeId> {
        self.by_node.keys().copied().collect()
    }

    /// The context of a canvas element.
    pub(crate) fn of_node(&self, node: NodeId) -> Option<&Context> {
        match self.slot(*self.by_node.get(&node)?)? {
            Slot::Context(c) => Some(c),
            _ => None,
        }
    }

    /// Drops the slots whose handles were collected.
    pub(crate) fn after_collection(&mut self, live: &dyn Fn(ObjRef) -> bool) {
        for i in 0..self.entries.len() {
            let dead = self.entries[i].as_ref().is_some_and(|e| !live(e.handle));
            if !dead {
                continue;
            }
            if let Some(Entry { slot: Slot::Context(c), .. }) = self.entries[i].take() {
                self.declared_pixels = self
                    .declared_pixels
                    .saturating_sub(u64::from(c.width) * u64::from(c.height));
                if let Some(node) = c.node
                    && self.by_node.get(&node) == Some(&(i as u32))
                {
                    self.by_node.remove(&node);
                    self.epoch += 1;
                }
            }
            self.entries[i] = None;
            self.free.push(i as u32);
        }
    }

    /// Bytes held by canvas bitmaps.
    pub(crate) fn backing_bytes(&self) -> usize {
        self.entries
            .iter()
            .flatten()
            .map(|e| match &e.slot {
                Slot::Context(c) => c.canvas.backing_bytes(),
                Slot::Bitmap(Some(b)) => b.data().len(),
                Slot::Pattern(p) => p.image().data().len(),
                _ => 0,
            })
            .sum()
    }
}

/// A canvas element's size from its `width` and `height` attributes
/// (HTML 4.12.5: non-negative integers, 300 by 150 otherwise).
pub(crate) fn element_size(h: &HostState, node: NodeId) -> (u32, u32) {
    let get = |name, default: u32| {
        h.doc
            .attribute(node, name)
            .and_then(|v| {
                let t = v.trim_start_matches(['\t', '\n', '\x0C', '\r', ' ']);
                if t.starts_with('-') {
                    return None;
                }
                crate::util::parse_integer(t)
            })
            .and_then(|n| u32::try_from(n).ok())
            .filter(|&n| n <= i32::MAX as u32)
            .unwrap_or(default)
    };
    (get(atom::WIDTH, 300), get(atom::HEIGHT, 150))
}

fn is_canvas_element(h: &HostState, node: NodeId) -> bool {
    h.doc.element_name(node).is_some_and(|n| n.local == atom::CANVAS)
        && h.doc.known_namespace(node) == Some(feather_dom::Namespace::Html)
}

/// A canvas element's `width` or `height` was set (to anything, even the
/// value it had): its bitmap and context go back to their initial state.
pub(crate) fn dimensions_changed(h: &mut HostState, node: NodeId) {
    let Some(&slot) = h.canvas.by_node.get(&node) else {
        return;
    };
    let (w, hh) = element_size(h, node);
    resize_slot(h, slot, w, hh);
}

fn resize_slot(h: &mut HostState, slot: u32, w: u32, hh: u32) {
    let old = match h.canvas.context_mut(slot) {
        Some(c) => u64::from(c.width) * u64::from(c.height),
        None => return,
    };
    let wanted = u64::from(w) * u64::from(hh);
    let budget = h.canvas.declared_pixels.saturating_sub(old) + wanted;
    let allowed = wanted <= MAX_CANVAS_PIXELS && budget <= MAX_PAGE_PIXELS;
    let mut refused = false;
    if let Some(c) = h.canvas.context_mut(slot) {
        let (bw, bh) = if allowed { (w, hh) } else { (0, 0) };
        if c.canvas.resize(bw, bh).is_err() {
            let _ = c.canvas.resize(0, 0);
            refused = true;
        }
        refused |= !allowed;
        c.width = w;
        c.height = hh;
        c.generation = c.generation.wrapping_add(1);
    }
    h.canvas.declared_pixels = h.canvas.declared_pixels.saturating_sub(old) + wanted;
    h.canvas.epoch += 1;
    if refused {
        h.log(
            ConsoleLevel::Warn,
            format!("canvas of {w} x {hh} pixels is too large; it stays blank"),
        );
    }
}

// ----- handles -----

fn new_handle(cx: &mut Cx<'_>, slot: Slot) -> JsResult<Value> {
    let object = cx.new_host_object(Value::NULL, word(TAG_CANVAS, u32::MAX), &[]);
    let h = host!(cx);
    let i = h.canvas.add(slot, object);
    cx.set_host_data(object, word(TAG_CANVAS, i));
    Ok(Value::object(object))
}

fn handle_of(cx: &Cx<'_>, v: Value) -> Option<u32> {
    match cx.host_data(v).map(split) {
        Some((TAG_CANVAS, i)) if i != u32::MAX => Some(i),
        _ => None,
    }
}

fn arg_handle(cx: &mut Cx<'_>, args: &Args, i: usize) -> JsResult<u32> {
    let v = args.get(cx, i);
    handle_of(cx, v).ok_or_else(|| cx.type_error("Illegal invocation"))
}

fn num(cx: &Cx<'_>, args: &Args, i: usize) -> f64 {
    args.get(cx, i).as_number().unwrap_or(f64::NAN)
}

fn text(cx: &mut Cx<'_>, args: &Args, i: usize) -> JsResult<String> {
    let v = args.get(cx, i);
    cx.to_rust_string(v)
}

fn numbers(cx: &mut Cx<'_>, values: &[f64]) -> Value {
    let list: Vec<Value> = values.iter().map(|&n| Value::number(n)).collect();
    Value::object(cx.array_from(&list))
}

/// Runs `f` on the context in slot `args[0]`.
fn with_context<R>(
    cx: &mut Cx<'_>,
    args: &Args,
    f: impl FnOnce(&mut Context) -> R,
) -> JsResult<R> {
    let slot = arg_handle(cx, args, 0)?;
    let h = host!(cx);
    match h.canvas.context_mut(slot) {
        Some(c) => {
            let drawn = c.node.is_some();
            let r = f(c);
            if drawn {
                h.canvas.epoch += 1;
            }
            Ok(r)
        }
        None => Err(cx.type_error("Illegal invocation")),
    }
}

// ----- serialization -----

fn alpha_text(a: u8) -> String {
    if a == 0 {
        return "0".into();
    }
    let value = f64::from(a) / 255.0;
    for decimals in 1..=3 {
        let s = format!("{value:.decimals$}");
        let back: f64 = s.parse().unwrap_or(0.0);
        if (back * 255.0).round() as u8 == a || decimals == 3 {
            let s = s.trim_end_matches('0').trim_end_matches('.');
            return s.to_string();
        }
    }
    "0".into()
}

/// HTML's serialization of a color: `#rrggbb` when opaque, else `rgba()`.
pub(crate) fn serialize_color(c: Rgba) -> String {
    if c.a == 255 {
        format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b)
    } else {
        format!("rgba({}, {}, {}, {})", c.r, c.g, c.b, alpha_text(c.a))
    }
}

// ----- contexts -----

/// `newContext(canvas | null, width, height, alpha, colorSpace,
/// desynchronized, willReadFrequently)`: a new context's handle.
fn n_new_context(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let target = args.get(cx, 0);
    let node = node_of(cx, target);
    let attrs = ContextAttributes {
        alpha: cx.to_boolean(args.get(cx, 3)),
        color_space: if text(cx, &args, 4)? == "display-p3" { ColorSpace::DisplayP3 } else { ColorSpace::Srgb },
        desynchronized: cx.to_boolean(args.get(cx, 5)),
        will_read_frequently: cx.to_boolean(args.get(cx, 6)),
    };
    let (w, hh) = match node {
        Some(n) => element_size(host!(cx), n),
        None => (num(cx, &args, 1) as u32, num(cx, &args, 2) as u32),
    };
    let canvas = Canvas2D::new_lazy(0, 0, attrs).map_err(|_| cx.range_error("canvas"))?;
    let handle = new_handle(
        cx,
        Slot::Context(Box::new(Context {
            node,
            canvas,
            width: 0,
            height: 0,
            generation: 0,
        })),
    )?;
    if let Some(slot) = handle_of(cx, handle) {
        let h = host!(cx);
        if let Some(n) = node {
            h.canvas.by_node.insert(n, slot);
        }
        resize_slot(h, slot, w, hh);
    }
    Ok(handle)
}

fn n_resize(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let slot = arg_handle(cx, &args, 0)?;
    let (w, hh) = (num(cx, &args, 1), num(cx, &args, 2));
    let clamp = |v: f64| if v.is_finite() && v > 0.0 { v.min(f64::from(i32::MAX)) as u32 } else { 0 };
    resize_slot(host!(cx), slot, clamp(w), clamp(hh));
    Ok(Value::UNDEFINED)
}

/// `op(context | path, code, ...numbers)`: the operations without results.
/// Returns 0, or 1 for an `IndexSizeError`.
fn n_op(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let slot = arg_handle(cx, &args, 0)?;
    let code = num(cx, &args, 1) as i32;
    let a: Vec<f64> = (2..10).map(|i| num(cx, &args, i)).collect();
    let h = host!(cx);
    let ok = |r: Result<(), CanvasError>| i32::from(r.is_err());
    let result = match h.canvas.slot_mut(slot) {
        Some(Slot::Context(c)) => {
            let k = &mut c.canvas;
            let r = match code {
                0 => {
                    k.save();
                    0
                }
                1 => {
                    k.restore();
                    0
                }
                2 => {
                    k.reset();
                    0
                }
                3 => {
                    k.begin_path();
                    0
                }
                4 => {
                    k.close_path();
                    0
                }
                5 => {
                    k.move_to(a[0], a[1]);
                    0
                }
                6 => {
                    k.line_to(a[0], a[1]);
                    0
                }
                7 => {
                    k.quadratic_curve_to(a[0], a[1], a[2], a[3]);
                    0
                }
                8 => {
                    k.bezier_curve_to(a[0], a[1], a[2], a[3], a[4], a[5]);
                    0
                }
                9 => ok(k.arc_to(a[0], a[1], a[2], a[3], a[4])),
                10 => {
                    k.rect(a[0], a[1], a[2], a[3]);
                    0
                }
                11 => ok(k.round_rect(a[0], a[1], a[2], a[3], [a[4], a[5], a[6], a[7]])),
                12 => ok(k.arc(a[0], a[1], a[2], a[3], a[4], a[5] != 0.0)),
                13 => ok(k.ellipse(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7] != 0.0)),
                14 => {
                    k.scale(a[0], a[1]);
                    0
                }
                15 => {
                    k.rotate(a[0]);
                    0
                }
                16 => {
                    k.translate(a[0], a[1]);
                    0
                }
                17 => {
                    k.transform(a[0], a[1], a[2], a[3], a[4], a[5]);
                    0
                }
                18 => {
                    k.set_transform(a[0], a[1], a[2], a[3], a[4], a[5]);
                    0
                }
                19 => {
                    k.reset_transform();
                    0
                }
                20 => {
                    k.clear_rect(a[0], a[1], a[2], a[3]);
                    0
                }
                21 => {
                    k.fill_rect(a[0], a[1], a[2], a[3]);
                    0
                }
                22 => {
                    k.stroke_rect(a[0], a[1], a[2], a[3]);
                    0
                }
                _ => 0,
            };
            if c.node.is_some() && matches!(code, 2 | 20 | 21 | 22) {
                h.canvas.epoch += 1;
            }
            r
        }
        Some(Slot::Path(p)) => match code {
            4 => {
                p.close_path();
                0
            }
            5 => {
                p.move_to(a[0], a[1]);
                0
            }
            6 => {
                p.line_to(a[0], a[1]);
                0
            }
            7 => {
                p.quadratic_curve_to(a[0], a[1], a[2], a[3]);
                0
            }
            8 => {
                p.bezier_curve_to(a[0], a[1], a[2], a[3], a[4], a[5]);
                0
            }
            9 => ok(p.arc_to(a[0], a[1], a[2], a[3], a[4])),
            10 => {
                p.rect(a[0], a[1], a[2], a[3]);
                0
            }
            11 => ok(p.round_rect(a[0], a[1], a[2], a[3], [a[4], a[5], a[6], a[7]])),
            12 => ok(p.arc(a[0], a[1], a[2], a[3], a[4], a[5] != 0.0)),
            13 => ok(p.ellipse(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7] != 0.0)),
            _ => 0,
        },
        _ => return Err(cx.type_error("Illegal invocation")),
    };
    Ok(Value::int(result))
}

fn line_cap_str(c: LineCap) -> &'static str {
    match c {
        LineCap::Butt => "butt",
        LineCap::Round => "round",
        LineCap::Square => "square",
    }
}

fn line_join_str(j: LineJoin) -> &'static str {
    match j {
        LineJoin::Miter => "miter",
        LineJoin::Round => "round",
        LineJoin::Bevel => "bevel",
    }
}

fn style_color(style: &PaintStyle) -> Option<String> {
    match style {
        PaintStyle::Color(c) => Some(serialize_color(*c)),
        _ => None,
    }
}

/// `get(context, code)`: an attribute's value.
fn n_get(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    enum Out {
        N(f64),
        S(String),
        B(bool),
        L(Vec<f64>),
        Null,
    }
    let code = num(cx, &args, 1) as i32;
    let out = with_context(cx, &args, |c| {
        let k = &c.canvas;
        match code {
            0 => Out::N(k.global_alpha()),
            1 => Out::S(k.global_composite_operation().as_str().to_string()),
            2 => Out::N(k.line_width()),
            3 => Out::S(line_cap_str(k.line_cap()).into()),
            4 => Out::S(line_join_str(k.line_join()).into()),
            5 => Out::N(k.miter_limit()),
            6 => Out::N(k.line_dash_offset()),
            7 => Out::N(k.shadow_offset_x()),
            8 => Out::N(k.shadow_offset_y()),
            9 => Out::N(k.shadow_blur()),
            10 => Out::S(serialize_color(k.shadow_color())),
            11 => Out::S(k.filter().to_string()),
            12 => Out::B(k.image_smoothing_enabled()),
            13 => Out::S(k.image_smoothing_quality().as_str().into()),
            14 => Out::S(k.font().to_string()),
            15 => Out::S(k.text_align().as_str().into()),
            16 => Out::S(k.text_baseline().as_str().into()),
            17 => Out::S(k.direction().as_str().into()),
            18 => Out::S(k.letter_spacing()),
            19 => Out::S(k.word_spacing()),
            20 => Out::S(k.font_kerning().as_str().into()),
            21 => Out::S(k.font_stretch().as_str().into()),
            22 => Out::S(k.font_variant_caps().as_str().into()),
            23 => Out::S(k.text_rendering().as_str().into()),
            24 => style_color(k.fill_style()).map_or(Out::Null, Out::S),
            25 => style_color(k.stroke_style()).map_or(Out::Null, Out::S),
            26 => Out::L(k.get_line_dash().to_vec()),
            27 => Out::L(k.get_transform().to_vec()),
            28 => Out::N(f64::from(c.width)),
            29 => Out::N(f64::from(c.height)),
            30 => Out::B(k.get_context_attributes().alpha),
            31 => Out::S(k.get_context_attributes().color_space.as_str().into()),
            32 => Out::B(k.get_context_attributes().desynchronized),
            33 => Out::B(k.get_context_attributes().will_read_frequently),
            34 => Out::N(k.save_depth() as f64),
            35 => Out::N(f64::from(c.generation)),
            _ => Out::Null,
        }
    })?;
    // Reading changes nothing on screen.
    if let Some(h) = host_opt(cx) {
        h.canvas.epoch = h.canvas.epoch.wrapping_sub(1);
    }
    Ok(match out {
        Out::N(n) => Value::number(n),
        Out::S(s) => cx.string(&s),
        Out::B(b) => Value::boolean(b),
        Out::L(l) => numbers(cx, &l),
        Out::Null => Value::NULL,
    })
}

/// `set(context, code, value)`: sets an attribute (value already converted
/// by the script side); invalid values are ignored as the IDL says.
fn n_set(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let code = num(cx, &args, 1) as i32;
    let value = args.get(cx, 2);
    let n = value.as_number().unwrap_or(f64::NAN);
    let s = if value.is_string() { cx.to_rust_string(value)? } else { String::new() };
    let b = cx.to_boolean(value);
    let dash: Vec<f64> = if code == 26 && value.is_object() {
        cx.list_from_array_like(value)?
            .into_iter()
            .map(|v| v.as_number().unwrap_or(f64::NAN))
            .collect()
    } else {
        Vec::new()
    };
    with_context(cx, &args, |c| {
        let k = &mut c.canvas;
        match code {
            0 => k.set_global_alpha(n),
            1 => {
                k.set_global_composite_operation_str(&s);
            }
            2 => k.set_line_width(n),
            3 => {
                let cap = match s.as_str() {
                    "butt" => Some(LineCap::Butt),
                    "round" => Some(LineCap::Round),
                    "square" => Some(LineCap::Square),
                    _ => None,
                };
                if let Some(cap) = cap {
                    k.set_line_cap(cap);
                }
            }
            4 => {
                let join = match s.as_str() {
                    "miter" => Some(LineJoin::Miter),
                    "round" => Some(LineJoin::Round),
                    "bevel" => Some(LineJoin::Bevel),
                    _ => None,
                };
                if let Some(join) = join {
                    k.set_line_join(join);
                }
            }
            5 => k.set_miter_limit(n),
            6 => k.set_line_dash_offset(n),
            7 => k.set_shadow_offset_x(n),
            8 => k.set_shadow_offset_y(n),
            9 => k.set_shadow_blur(n),
            10 => {
                k.set_shadow_color_css(&s);
            }
            11 => {
                k.set_filter(&s);
            }
            12 => k.set_image_smoothing_enabled(b),
            13 => {
                if let Some(q) = ImageSmoothingQuality::from_css_str(&s) {
                    k.set_image_smoothing_quality(q);
                }
            }
            14 => {
                k.set_font(&s);
            }
            15 => {
                if let Some(v) = TextAlign::from_css_str(&s) {
                    k.set_text_align(v);
                }
            }
            16 => {
                if let Some(v) = TextBaseline::from_css_str(&s) {
                    k.set_text_baseline(v);
                }
            }
            17 => {
                if let Some(v) = Direction::from_css_str(&s) {
                    k.set_direction(v);
                }
            }
            18 => {
                k.set_letter_spacing(&s);
            }
            19 => {
                k.set_word_spacing(&s);
            }
            20 => {
                if let Some(v) = FontKerning::from_css_str(&s) {
                    k.set_font_kerning(v);
                }
            }
            21 => {
                if let Some(v) = FontStretch::from_css_str(&s) {
                    k.set_font_stretch(v);
                }
            }
            22 => {
                if let Some(v) = FontVariantCaps::from_css_str(&s) {
                    k.set_font_variant_caps(v);
                }
            }
            23 => {
                if let Some(v) = TextRendering::from_css_str(&s) {
                    k.set_text_rendering(v);
                }
            }
            26 => k.set_line_dash(&dash),
            _ => {}
        }
    })?;
    Ok(Value::UNDEFINED)
}

/// `setStyle(context, 0 fill | 1 stroke, color string | gradient | pattern)`:
/// whether the value was taken.
fn n_set_style(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let slot = arg_handle(cx, &args, 0)?;
    let stroke = num(cx, &args, 1) != 0.0;
    let value = args.get(cx, 2);
    let style = if let Some(i) = handle_of(cx, value) {
        match host!(cx).canvas.slot(i) {
            Some(Slot::Gradient(g)) => Some(g.clone()),
            Some(Slot::Pattern(p)) => Some(PaintStyle::Pattern(p.clone())),
            _ => None,
        }
    } else {
        let s = cx.to_rust_string(value)?;
        feather_canvas::parse_css_color(&s).map(PaintStyle::Color)
    };
    let Some(style) = style else {
        return Ok(Value::FALSE);
    };
    let h = host!(cx);
    match h.canvas.context_mut(slot) {
        Some(c) => {
            if stroke {
                c.canvas.set_stroke_style(style);
            } else {
                c.canvas.set_fill_style(style);
            }
            Ok(Value::TRUE)
        }
        None => Err(cx.type_error("Illegal invocation")),
    }
}

// ----- gradients, patterns, paths -----

/// `gradient(0 linear | 1 radial | 2 conic, ...numbers)`: a handle, or 1
/// for an `IndexSizeError`.
fn n_gradient(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let kind = num(cx, &args, 0) as i32;
    let a: Vec<f64> = (1..7).map(|i| num(cx, &args, i)).collect();
    let style = match kind {
        0 => feather_canvas::LinearGradient::new(a[0], a[1], a[2], a[3]).map(PaintStyle::from),
        1 => feather_canvas::RadialGradient::new(a[0], a[1], a[2], a[3], a[4], a[5]).map(PaintStyle::from),
        _ => feather_canvas::ConicGradient::new(a[0], a[1], a[2]).map(PaintStyle::from),
    };
    match style {
        Ok(style) => new_handle(cx, Slot::Gradient(style)),
        Err(_) => Ok(Value::int(1)),
    }
}

/// `stop(gradient, offset, color)`: 0, 1 for an `IndexSizeError`, 2 for a
/// `SyntaxError`.
fn n_stop(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let slot = arg_handle(cx, &args, 0)?;
    let offset = num(cx, &args, 1);
    let color = text(cx, &args, 2)?;
    if !(0.0..=1.0).contains(&offset) {
        return Ok(Value::int(1));
    }
    let Some(rgba) = feather_canvas::parse_css_color(&color) else {
        return Ok(Value::int(2));
    };
    let h = host!(cx);
    let r = match h.canvas.slot_mut(slot) {
        Some(Slot::Gradient(PaintStyle::LinearGradient(g))) => g.add_color_stop(offset, rgba).map(|_| ()),
        Some(Slot::Gradient(PaintStyle::RadialGradient(g))) => g.add_color_stop(offset, rgba).map(|_| ()),
        Some(Slot::Gradient(PaintStyle::ConicGradient(g))) => g.add_color_stop(offset, rgba).map(|_| ()),
        _ => return Err(cx.type_error("Illegal invocation")),
    };
    Ok(Value::int(match r {
        Ok(()) => 0,
        Err(CanvasError::IndexSize) => 1,
        Err(_) => 0,
    }))
}

/// What a `CanvasImageSource` is when it is drawn.
enum Source {
    Pixels(Rc<ImageData>),
    /// Has a size but nothing in it yet (a canvas never drawn on).
    Blank(u32, u32),
    /// Not ready (an image still loading): nothing is drawn.
    Unavailable,
}

/// Resolves an image source: a canvas element, an image or video element,
/// or a handle (a context of an `OffscreenCanvas`, an `ImageBitmap`).
/// Throws `InvalidStateError` for a source with no pixels to give (a
/// canvas 0 pixels wide, a closed bitmap, a broken image) and a
/// `TypeError` for anything else.
fn source(cx: &mut Cx<'_>, v: Value) -> JsResult<Source> {
    let bad = |cx: &mut Cx<'_>| dom_error(cx, "InvalidStateError", "The image argument is a canvas element with a width or height of 0.");
    if let Some(i) = handle_of(cx, v) {
        let h = host!(cx);
        return match h.canvas.slot(i) {
            Some(Slot::Context(c)) => {
                if c.width == 0 || c.height == 0 {
                    return Err(bad(cx));
                }
                context_pixels(c)
            }
            Some(Slot::Bitmap(Some(b))) => Ok(Source::Pixels(Rc::clone(b))),
            Some(Slot::Bitmap(None)) => Err(dom_error(cx, "InvalidStateError", "The image source is detached.")),
            _ => Err(cx.type_error("The provided value is not of a CanvasImageSource type.")),
        };
    }
    let Some(node) = node_of(cx, v) else {
        return Err(cx.type_error("The provided value is not of type '(CSSImageValue or HTMLCanvasElement or HTMLImageElement or HTMLVideoElement or ImageBitmap or OffscreenCanvas or SVGImageElement or VideoFrame)'."));
    };
    let h = host!(cx);
    if is_canvas_element(h, node) {
        if let Some(c) = h.canvas.of_node(node) {
            if c.width == 0 || c.height == 0 {
                return Err(bad(cx));
            }
            return context_pixels(c);
        }
        let (w, hh) = element_size(h, node);
        if w == 0 || hh == 0 {
            return Err(bad(cx));
        }
        return Ok(Source::Blank(w, hh));
    }
    match crate::images::pixels_of(h, node) {
        crate::images::Pixels::Ready(p) => Ok(Source::Pixels(p)),
        crate::images::Pixels::Loading => Ok(Source::Unavailable),
        crate::images::Pixels::Broken => Err(dom_error(cx, "InvalidStateError", "The HTMLImageElement provided is in the 'broken' state.")),
        crate::images::Pixels::NotAnImage => Err(cx.type_error("The provided value is not of a CanvasImageSource type.")),
    }
}

fn context_pixels(c: &Context) -> JsResult<Source> {
    if !c.canvas.is_allocated() || c.canvas.width() == 0 {
        return Ok(Source::Blank(c.width, c.height));
    }
    let (w, h) = (c.canvas.width() as i32, c.canvas.height() as i32);
    match c.canvas.get_image_data(0, 0, w, h) {
        Ok(data) => Ok(Source::Pixels(Rc::new(data))),
        Err(_) => Ok(Source::Blank(c.width, c.height)),
    }
}

fn blank_image(w: u32, h: u32) -> Option<ImageData> {
    ImageData::new(w.max(1), h.max(1)).ok()
}

/// `pattern(source, repetition)`: a handle, null when the image is not
/// ready, or throws (`SyntaxError` for a bad repetition).
fn n_pattern(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let src = args.get(cx, 0);
    let rep = text(cx, &args, 1)?;
    let src = source(cx, src)?;
    let Some(repetition) = Repetition::from_css_str(&rep) else {
        return Err(dom_error(cx, "SyntaxError", &format!("The provided type ('{rep}') is not one of 'repeat', 'no-repeat', 'repeat-x', or 'repeat-y'.")));
    };
    let image = match src {
        Source::Pixels(p) => (*p).clone(),
        Source::Blank(w, h) => match blank_image(w, h) {
            Some(i) => i,
            None => return Ok(Value::NULL),
        },
        Source::Unavailable => return Ok(Value::NULL),
    };
    new_handle(cx, Slot::Pattern(CanvasPattern::new(image, repetition)))
}

fn n_pattern_transform(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let slot = arg_handle(cx, &args, 0)?;
    let m: Vec<f64> = (1..7).map(|i| num(cx, &args, i)).collect();
    if let Some(Slot::Pattern(p)) = host!(cx).canvas.slot_mut(slot) {
        p.set_transform([m[0], m[1], m[2], m[3], m[4], m[5]]);
    }
    Ok(Value::UNDEFINED)
}

/// `path(undefined | path | svg path data)`: a new `Path2D`'s handle.
fn n_path(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let from = args.get(cx, 0);
    let path = if let Some(i) = handle_of(cx, from) {
        match host!(cx).canvas.slot(i) {
            Some(Slot::Path(p)) => p.clone(),
            _ => Path2D::new(),
        }
    } else if from.is_string() {
        let d = cx.to_rust_string(from)?;
        feather_canvas::parse_svg_path(&d)
    } else {
        Path2D::new()
    };
    new_handle(cx, Slot::Path(path))
}

/// `addPath(path, other, hasMatrix, a, b, c, d, e, f)`.
fn n_add_path(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let to = arg_handle(cx, &args, 0)?;
    let from = arg_handle(cx, &args, 1)?;
    let has = cx.to_boolean(args.get(cx, 2));
    let m: Vec<f64> = (3..9).map(|i| num(cx, &args, i)).collect();
    let h = host!(cx);
    let other = match h.canvas.slot(from) {
        Some(Slot::Path(p)) => p.clone(),
        _ => return Ok(Value::UNDEFINED),
    };
    if let Some(Slot::Path(p)) = h.canvas.slot_mut(to) {
        p.add_path(&other, has.then(|| [m[0], m[1], m[2], m[3], m[4], m[5]]));
    }
    Ok(Value::UNDEFINED)
}

fn path_arg(cx: &mut Cx<'_>, args: &Args, i: usize) -> Option<Path2D> {
    let v = args.get(cx, i);
    let slot = handle_of(cx, v)?;
    match host_opt(cx)?.canvas.slot(slot)? {
        Slot::Path(p) => Some(p.clone()),
        _ => None,
    }
}

fn rule(even_odd: bool) -> FillRule {
    if even_odd { FillRule::EvenOdd } else { FillRule::NonZero }
}

/// `draw(context, 0 fill | 1 stroke | 2 clip, path | undefined, evenodd)`.
fn n_draw(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let what = num(cx, &args, 1) as i32;
    let path = path_arg(cx, &args, 2);
    let r = rule(cx.to_boolean(args.get(cx, 3)));
    with_context(cx, &args, |c| {
        let k = &mut c.canvas;
        match (what, &path) {
            (0, Some(p)) => k.fill_path(p, r),
            (0, None) => k.fill(r),
            (1, Some(p)) => k.stroke_path(p),
            (1, None) => k.stroke(),
            (_, Some(p)) => k.clip_path(p, r),
            (_, None) => k.clip(r),
        }
    })?;
    Ok(Value::UNDEFINED)
}

/// `hit(context, 0 inPath | 1 inStroke, path | undefined, x, y, evenodd)`.
fn n_hit(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let what = num(cx, &args, 1) as i32;
    let path = path_arg(cx, &args, 2);
    let (x, y) = (num(cx, &args, 3), num(cx, &args, 4));
    let r = rule(cx.to_boolean(args.get(cx, 5)));
    let hit = with_context(cx, &args, |c| {
        let k = &c.canvas;
        if !x.is_finite() || !y.is_finite() {
            return false;
        }
        match (what, &path) {
            (0, Some(p)) => k.is_point_in_path_2d(p, x, y, r),
            (0, None) => k.is_point_in_path(x, y, r),
            (_, Some(p)) => k.is_point_in_stroke_2d(p, x, y),
            (_, None) => k.is_point_in_stroke(x, y),
        }
    })?;
    Ok(Value::boolean(hit))
}

// ----- text -----

/// `text(context, stroke, text, x, y, maxWidth | undefined)`.
fn n_text(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let stroke = cx.to_boolean(args.get(cx, 1));
    let t = text(cx, &args, 2)?;
    let (x, y) = (num(cx, &args, 3), num(cx, &args, 4));
    let max = args.get(cx, 5);
    let max = if max.is_undefined() { None } else { Some(max.as_number().unwrap_or(f64::NAN)) };
    with_context(cx, &args, |c| {
        if stroke {
            c.canvas.stroke_text(&t, x, y, max);
        } else {
            c.canvas.fill_text(&t, x, y, max);
        }
    })?;
    Ok(Value::UNDEFINED)
}

/// `measure(context, text)`: the twelve numbers of `TextMetrics`.
fn n_measure(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let t = text(cx, &args, 1)?;
    let m = with_context(cx, &args, |c| c.canvas.measure_text(&t))?;
    Ok(numbers(
        cx,
        &[
            m.width,
            m.actual_bounding_box_left,
            m.actual_bounding_box_right,
            m.font_bounding_box_ascent,
            m.font_bounding_box_descent,
            m.actual_bounding_box_ascent,
            m.actual_bounding_box_descent,
            m.em_height_ascent,
            m.em_height_descent,
            m.hanging_baseline,
            m.alphabetic_baseline,
            m.ideographic_baseline,
        ],
    ))
}

// ----- pixels -----

fn clamped_array(cx: &mut Cx<'_>, bytes: Vec<u8>) -> JsResult<Value> {
    let buffer = cx.new_array_buffer_from(bytes)?;
    let mark = cx.roots_mark();
    cx.root(Value::object(buffer));
    let ctor = Value::object(cx.intrinsic(Intrinsic::Uint8ClampedArray));
    let r = cx.construct(ctor, &[Value::object(buffer)], ctor);
    cx.reset_roots(mark);
    r
}

/// `getImageData(context, sx, sy, sw, sh)`: the pixels as a
/// `Uint8ClampedArray` (`sw` and `sh` already checked non-zero).
fn n_get_image_data(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let v: Vec<i32> = (1..5).map(|i| num(cx, &args, i) as i32).collect();
    let r = with_context(cx, &args, |c| c.canvas.get_image_data(v[0], v[1], v[2], v[3]))?;
    if let Some(h) = host_opt(cx) {
        h.canvas.epoch = h.canvas.epoch.wrapping_sub(1);
    }
    match r {
        Ok(data) => clamped_array(cx, data.into_rgba()),
        Err(CanvasError::IndexSize) => Err(dom_error(cx, "IndexSizeError", "The source width is 0.")),
        Err(_) => Err(cx.range_error("Out of memory at ImageData creation")),
    }
}

/// `putImageData(context, data, width, height, dx, dy, dirtyX, dirtyY,
/// dirtyWidth, dirtyHeight)`.
fn n_put_image_data(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let data = args.get(cx, 1);
    let bytes = cx.buffer_bytes(data).unwrap_or_default();
    let (w, h) = (num(cx, &args, 2) as u32, num(cx, &args, 3) as u32);
    let v: Vec<i32> = (4..10).map(|i| num(cx, &args, i) as i32).collect();
    let Ok(image) = ImageData::from_rgba(w, h, bytes) else {
        return Ok(Value::UNDEFINED);
    };
    with_context(cx, &args, |c| {
        c.canvas.put_image_data_dirty(&image, v[0], v[1], v[2], v[3], v[4], v[5]);
    })?;
    Ok(Value::UNDEFINED)
}

/// `sourceSize(source)`: `[width, height]` of an image source, null when
/// it is not ready; throws as [`source`] does.
fn n_source_size(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let v = args.get(cx, 0);
    if let Some(node) = node_of(cx, v) {
        let h = host!(cx);
        if is_canvas_element(h, node) && h.canvas.of_node(node).is_none() {
            let (w, hh) = element_size(h, node);
            return Ok(numbers(cx, &[f64::from(w), f64::from(hh)]));
        }
    }
    if let Some(i) = handle_of(cx, v)
        && let Some(Slot::Context(c)) = host!(cx).canvas.slot(i)
    {
        let (w, hh) = (c.width, c.height);
        return Ok(numbers(cx, &[f64::from(w), f64::from(hh)]));
    }
    match source(cx, v)? {
        Source::Pixels(p) => Ok(numbers(cx, &[f64::from(p.width()), f64::from(p.height())])),
        Source::Blank(w, h) => Ok(numbers(cx, &[f64::from(w), f64::from(h)])),
        Source::Unavailable => Ok(Value::NULL),
    }
}

/// `drawImage(context, source, sx, sy, sw, sh, dx, dy, dw, dh)` with every
/// rectangle already worked out by the script side (source in the
/// source's own pixels).
fn n_draw_image(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let src = args.get(cx, 1);
    let a: Vec<f64> = (2..10).map(|i| num(cx, &args, i)).collect();
    let image = match source(cx, src)? {
        Source::Pixels(p) => p,
        Source::Blank(w, h) => match blank_image(w, h) {
            Some(i) => Rc::new(i),
            None => return Ok(Value::UNDEFINED),
        },
        Source::Unavailable => return Ok(Value::UNDEFINED),
    };
    with_context(cx, &args, |c| {
        c.canvas.draw_image(&image, a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7]);
    })?;
    Ok(Value::UNDEFINED)
}

/// The pixels of a context (or a canvas element's) as straight RGBA.
fn snapshot(cx: &mut Cx<'_>, v: Value) -> JsResult<Option<(u32, u32, Vec<u8>)>> {
    let node = node_of(cx, v);
    let slot = match handle_of(cx, v) {
        Some(i) => Some(i),
        None => node.and_then(|n| host_opt(cx).and_then(|h| h.canvas.by_node.get(&n).copied())),
    };
    let h = host!(cx);
    if let Some(Slot::Context(c)) = slot.and_then(|i| h.canvas.slot(i)) {
        if c.width == 0 || c.height == 0 {
            return Ok(None);
        }
        if c.canvas.width() == 0 {
            return Ok(None);
        }
        return Ok(c
            .canvas
            .try_to_straight_rgba()
            .ok()
            .map(|p| (c.canvas.width(), c.canvas.height(), p)));
    }
    if let Some(n) = node {
        let (w, hh) = element_size(h, n);
        if w == 0 || hh == 0 || u64::from(w) * u64::from(hh) > MAX_CANVAS_PIXELS {
            return Ok(None);
        }
        return Ok(Some((w, hh, vec![0; w as usize * hh as usize * 4])));
    }
    Ok(None)
}

/// Encodes straight RGBA pixels to the requested image format (JPEG when
/// `mime` is ASCII case-insensitively `"image/jpeg"`, falling back to PNG).
fn encode_image(
    w: u32,
    h: u32,
    rgba: &[u8],
    mime: Option<&str>,
    quality: Value,
) -> Option<(Vec<u8>, &'static str)> {
    if mime.is_some_and(|m| m.eq_ignore_ascii_case("image/jpeg")) {
        let q = quality
            .as_number()
            .filter(|q| q.is_finite() && (0.0..=1.0).contains(q))
            .map_or(0.92f32, |q| q as f32);
        if let Ok(jpeg) = feather_gfx::encode_rgba_jpeg(w, h, rgba, q) {
            return Some((jpeg, "image/jpeg"));
        }
    }
    feather_canvas::encode_png(w, h, rgba)
        .ok()
        .map(|png| (png, "image/png"))
}

/// `encode(context | canvas element, type, quality)`: `[Uint8Array, mime]`,
/// or null for a canvas with no pixels.
fn n_encode(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let v = args.get(cx, 0);
    let mime_arg = args.get(cx, 1);
    let mime = if mime_arg.is_undefined() || mime_arg.is_null() {
        None
    } else {
        Some(cx.to_rust_string(mime_arg)?)
    };
    let quality = args.get(cx, 2);
    let Some((w, h, rgba)) = snapshot(cx, v)? else {
        return Ok(Value::NULL);
    };
    let Some((bytes, actual_mime)) = encode_image(w, h, &rgba, mime.as_deref(), quality) else {
        return Ok(Value::NULL);
    };
    let mark = cx.roots_mark();
    let arr = Value::object(cx.new_uint8_array_from(bytes)?);
    cx.root(arr);
    let mime_val = cx.string(actual_mime);
    cx.root(mime_val);
    let out = Value::object(cx.array_from(&[arr, mime_val]));
    cx.reset_roots(mark);
    Ok(out)
}

/// `dataURL(context | canvas element, type, quality)`.
fn n_data_url(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let v = args.get(cx, 0);
    let mime_arg = args.get(cx, 1);
    let mime = if mime_arg.is_undefined() || mime_arg.is_null() {
        None
    } else {
        Some(cx.to_rust_string(mime_arg)?)
    };
    let quality = args.get(cx, 2);
    let Some((w, h, rgba)) = snapshot(cx, v)? else {
        return Ok(cx.string("data:,"));
    };
    match encode_image(w, h, &rgba, mime.as_deref(), quality) {
        Some((bytes, actual_mime)) => {
            let mut s = String::from("data:");
            s.push_str(actual_mime);
            s.push_str(";base64,");
            base64(&bytes, &mut s);
            Ok(cx.string(&s))
        }
        None => Ok(cx.string("data:,")),
    }
}

fn base64(bytes: &[u8], out: &mut String) {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    for c in bytes.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
}

// ----- bitmaps -----

/// `bitmap(source, sx, sy, sw, sh)` (`sw` NaN: the whole source): an
/// `ImageBitmap`'s handle, or null when the source is not ready.
fn n_bitmap(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let src = args.get(cx, 0);
    let r: Vec<f64> = (1..5).map(|i| num(cx, &args, i)).collect();
    let image = match source(cx, src)? {
        Source::Pixels(p) => p,
        Source::Blank(w, h) => match blank_image(w, h) {
            Some(i) => Rc::new(i),
            None => return Ok(Value::NULL),
        },
        Source::Unavailable => return Ok(Value::NULL),
    };
    let image = crop(&image, &r).unwrap_or(image);
    new_handle(cx, Slot::Bitmap(Some(image)))
}

/// `bitmapFromData(data, width, height, sx, sy, sw, sh)`: an `ImageBitmap`
/// of an `ImageData`.
fn n_bitmap_from_data(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let data = args.get(cx, 0);
    let bytes = cx.buffer_bytes(data).unwrap_or_default();
    let (w, h) = (num(cx, &args, 1) as u32, num(cx, &args, 2) as u32);
    let r: Vec<f64> = (3..7).map(|i| num(cx, &args, i)).collect();
    let Ok(image) = ImageData::from_rgba(w, h, bytes) else {
        return Ok(Value::NULL);
    };
    let image = Rc::new(image);
    let image = crop(&image, &r).unwrap_or(image);
    new_handle(cx, Slot::Bitmap(Some(image)))
}

fn crop(image: &Rc<ImageData>, r: &[f64]) -> Option<Rc<ImageData>> {
    if !r[2].is_finite() {
        return None;
    }
    let (sx, sy, sw, sh) = (r[0] as i64, r[1] as i64, r[2] as i64, r[3] as i64);
    let (x0, w) = if sw < 0 { (sx + sw, -sw) } else { (sx, sw) };
    let (y0, h) = if sh < 0 { (sy + sh, -sh) } else { (sy, sh) };
    if w <= 0 || h <= 0 || w * h > MAX_CANVAS_PIXELS as i64 {
        return None;
    }
    let mut out = ImageData::new(w as u32, h as u32).ok()?;
    for y in 0..h {
        for x in 0..w {
            let (px, py) = (x0 + x, y0 + y);
            if px >= 0 && py >= 0
                && let Some(c) = image.pixel(px as u32, py as u32)
            {
                out.set_pixel(x as u32, y as u32, c);
            }
        }
    }
    Some(Rc::new(out))
}

/// `bitmapInfo(bitmap)`: `[width, height]`, or null once closed.
fn n_bitmap_info(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let slot = arg_handle(cx, &args, 0)?;
    let size = match host!(cx).canvas.slot(slot) {
        Some(Slot::Bitmap(Some(b))) => Some((b.width(), b.height())),
        _ => None,
    };
    Ok(match size {
        Some((w, h)) => numbers(cx, &[f64::from(w), f64::from(h)]),
        None => Value::NULL,
    })
}

fn n_bitmap_close(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let slot = arg_handle(cx, &args, 0)?;
    if let Some(Slot::Bitmap(b)) = host!(cx).canvas.slot_mut(slot) {
        *b = None;
    }
    Ok(Value::UNDEFINED)
}

/// `transfer(context)`: the context's pixels as a new `ImageBitmap`, the
/// context cleared (`transferToImageBitmap`).
fn n_transfer(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let image = with_context(cx, &args, |c| {
        let (w, h) = (c.canvas.width(), c.canvas.height());
        let data = if w > 0 && h > 0 {
            c.canvas.get_image_data(0, 0, w as i32, h as i32).ok()
        } else {
            None
        };
        c.canvas.reset();
        data
    })?;
    match image {
        Some(i) => new_handle(cx, Slot::Bitmap(Some(Rc::new(i)))),
        None => Ok(Value::NULL),
    }
}

// ----- elements -----

/// `isCanvas(value)`: whether it is an HTML `<canvas>` element.
fn n_is_canvas(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let v = args.get(cx, 0);
    let Some(node) = node_of(cx, v) else {
        return Ok(Value::FALSE);
    };
    Ok(Value::boolean(is_canvas_element(host!(cx), node)))
}

/// `isConnected(value)`: an element in its document (for `currentColor`
/// and the font's relative units).
fn n_canvas_dims(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let v = args.get(cx, 0);
    let Some(node) = node_of(cx, v) else {
        return Ok(Value::NULL);
    };
    let (w, h) = element_size(host!(cx), node);
    Ok(numbers(cx, &[f64::from(w), f64::from(h)]))
}

/// The script half, compiled when first needed: returns its setup function.
fn n_load(cx: &mut Cx<'_>, _this: Value, _args: Args) -> JsResult<Value> {
    let realm = cx.current_realm();
    cx.eval_script_nested(CANVAS_JS, realm)
}

const CANVAS_JS: &str = include_str!("canvas.js");

static NATIVES: &[NativeSpec] = &[
    NativeSpec::function("load", 0, n_load),
    NativeSpec::function("newContext", 7, n_new_context),
    NativeSpec::function("resize", 3, n_resize),
    NativeSpec::function("op", 10, n_op),
    NativeSpec::function("get", 2, n_get),
    NativeSpec::function("set", 3, n_set),
    NativeSpec::function("setStyle", 3, n_set_style),
    NativeSpec::function("gradient", 7, n_gradient),
    NativeSpec::function("stop", 3, n_stop),
    NativeSpec::function("pattern", 2, n_pattern),
    NativeSpec::function("patternTransform", 7, n_pattern_transform),
    NativeSpec::function("path", 1, n_path),
    NativeSpec::function("addPath", 9, n_add_path),
    NativeSpec::function("draw", 4, n_draw),
    NativeSpec::function("hit", 6, n_hit),
    NativeSpec::function("text", 6, n_text),
    NativeSpec::function("measure", 2, n_measure),
    NativeSpec::function("getImageData", 5, n_get_image_data),
    NativeSpec::function("putImageData", 10, n_put_image_data),
    NativeSpec::function("sourceSize", 1, n_source_size),
    NativeSpec::function("drawImage", 10, n_draw_image),
    NativeSpec::function("encode", 3, n_encode),
    NativeSpec::function("dataURL", 3, n_data_url),
    NativeSpec::function("bitmap", 5, n_bitmap),
    NativeSpec::function("bitmapFromData", 7, n_bitmap_from_data),
    NativeSpec::function("bitmapInfo", 1, n_bitmap_info),
    NativeSpec::function("bitmapClose", 1, n_bitmap_close),
    NativeSpec::function("transfer", 1, n_transfer),
    NativeSpec::function("isCanvas", 1, n_is_canvas),
    NativeSpec::function("canvasSize", 1, n_canvas_dims),
];

/// Puts the natives on the global as `__featherCanvas` for the prelude,
/// which takes them off again.
pub(crate) fn install(cx: &mut Cx<'_>) {
    let global = cx.global_object();
    let o = cx.new_object();
    cx.define_functions(o, NATIVES);
    cx.define_value(global, "__featherCanvas", Value::object(o), feather_js::ATTR_HIDDEN);
}

/// What the embedder paints for a canvas element: its bitmap as straight
/// RGBA, or `None` when it has no pixels yet (a transparent box).
pub(crate) fn frame(h: &HostState, node: NodeId) -> Option<crate::CanvasFrame> {
    let c = h.canvas.of_node(node)?;
    if !c.canvas.is_allocated() || c.canvas.width() == 0 || c.canvas.height() == 0 {
        return None;
    }
    let rgba = c.canvas.try_to_straight_rgba().ok()?;
    Some(crate::CanvasFrame {
        width: c.canvas.width(),
        height: c.canvas.height(),
        rgba,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_serialize_as_browsers_do() {
        assert_eq!(serialize_color(Rgba::new(255, 0, 16, 255)), "#ff0010");
        assert_eq!(serialize_color(Rgba::new(255, 255, 255, 115)), "rgba(255, 255, 255, 0.45)");
        assert_eq!(serialize_color(Rgba::new(0, 0, 0, 128)), "rgba(0, 0, 0, 0.5)");
        assert_eq!(serialize_color(Rgba::new(0, 0, 0, 0)), "rgba(0, 0, 0, 0)");
        let mut s = String::new();
        base64(b"Man", &mut s);
        base64(b"Ma", &mut s);
        assert_eq!(s, "TWFuTWE=");
    }
}

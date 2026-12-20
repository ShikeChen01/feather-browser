//! CSSOM and CSSOM View: the resolved values of `getComputedStyle` (CSSOM
//! §9), and the geometry of elements and of the window (CSSOM View:
//! `getBoundingClientRect`, `offset*`, `client*`, `scroll*`,
//! `elementFromPoint`, `scrollTo`, ...).
//!
//! The runtime styles the page itself when script first asks (the sheets
//! of the page's `<style>` elements and `<link rel=stylesheet>`, fetched
//! through the script loader), again only after the document changed.
//! Geometry comes from the embedder's [`PageLayout`](crate::PageLayout),
//! laid out with those styles; without one every element has no box.

use std::rc::Rc;
use std::time::Instant;

use feather_dom::{NodeId, NodeKind, atom};
use feather_js::{Args, Cx, JsResult, Value};
use feather_style::{
    Color, ComputedStyle, FontFamily, LengthPercentage, LengthPercentageAuto, LineHeight, MaxSize, Rgba, Size,
    Styles, ZIndex,
};

use crate::binding::{host, this_element, wrap, wrap_opt};
use crate::host::HostState;

/// The page's styles, for the document as it was at `epoch`.
pub(crate) struct StyleCache {
    epoch: u64,
    cssom: u64,
    /// What script did to animations, and the animation tick epoch.
    anim: u64,
    anim_tick: u64,
    viewport: (u32, u32),
    pub(crate) computed_at: Instant,
    styles: Styles,
}

/// A pseudo-element of `getComputedStyle`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Pseudo {
    None = 0,
    Before = 1,
    After = 2,
    Marker = 3,
    FirstLine = 4,
    FirstLetter = 5,
    /// Not a pseudo-element: every value is empty.
    Invalid = 6,
}

impl Pseudo {
    pub(crate) fn from_code(code: u8) -> Pseudo {
        match code {
            0 => Pseudo::None,
            1 => Pseudo::Before,
            2 => Pseudo::After,
            3 => Pseudo::Marker,
            4 => Pseudo::FirstLine,
            5 => Pseudo::FirstLetter,
            _ => Pseudo::Invalid,
        }
    }

    fn parse(text: &str) -> Pseudo {
        if !text.starts_with(':') {
            return Pseudo::None;
        }
        match text.to_ascii_lowercase().as_str() {
            ":before" | "::before" => Pseudo::Before,
            ":after" | "::after" => Pseudo::After,
            "::marker" => Pseudo::Marker,
            ":first-line" | "::first-line" => Pseudo::FirstLine,
            ":first-letter" | "::first-letter" => Pseudo::FirstLetter,
            _ => Pseudo::Invalid,
        }
    }
}

// ----- styling -----

/// One sheet for styling: the sheet, its media, its address, its layer.
type Gathered = (Rc<feather_css::Stylesheet>, Option<String>, Option<String>, Option<String>);

/// The sheets of the page's `<style>` and `<link rel=stylesheet>`
/// elements, in tree order (each after the sheets it imports), as script
/// left them, then the document's adopted sheets: each with its media,
/// address and layer.
fn gather_sheets(h: &mut HostState) -> Vec<Gathered> {
    let mut owners: Vec<NodeId> = Vec::new();
    {
        let doc = &h.doc;
        let root = doc.root();
        let mut at = doc.first_child(root);
        let mut steps = 0usize;
        while let Some(n) = at {
            steps += 1;
            if steps > 1_000_000 {
                break;
            }
            if doc.kind(n) == NodeKind::Element
                && crate::sheets::owner_kind(h, n).is_some()
                && !(doc.is_html_element(n, atom::LINK)
                    && (crate::sheets::is_alternate(h, n) || doc.has_attribute(n, atom::DISABLED)))
            {
                owners.push(n);
            }
            at = crate::util::next_in_tree(doc, root, n);
        }
    }
    let mut out = Vec::new();
    for n in owners {
        let Some((key, own, href)) = crate::sheets::owner_sheet(h, n) else {
            continue;
        };
        let mut media = h.doc.attribute(n, atom::MEDIA).map(str::to_string);
        let mut sheet = own;
        if let Some((changed, changed_media, disabled)) = crate::sheets::override_for(h, n, key) {
            if disabled {
                continue;
            }
            if let Some(s) = changed {
                sheet = s;
            }
            if changed_media.is_some() {
                media = changed_media;
            }
        }
        push_with_imports(h, sheet, media, href, None, &mut out, 0);
    }
    let root = h.doc.root();
    for (sheet, media) in crate::sheets::adopted_for(h, root) {
        out.push((sheet, media, None, None));
    }
    out
}

/// Adds `sheet` after the sheets its `@import` rules bring in (at most 8
/// deep, 64 sheets in all).
fn push_with_imports(
    h: &mut HostState,
    sheet: Rc<feather_css::Stylesheet>,
    media: Option<String>,
    href: Option<String>,
    layer: Option<String>,
    out: &mut Vec<Gathered>,
    depth: usize,
) {
    if out.len() >= 64 {
        return;
    }
    if depth < 8 {
        let base = match href.as_deref().and_then(|b| feather_url::Url::parse(b, None).ok()) {
            Some(b) => b,
            None => crate::util::base_url(h),
        };
        for import in feather_style::imports(&sheet) {
            if import.supports.as_deref().is_some_and(|s| !feather_style::supports(s)) {
                continue;
            }
            let Ok(url) = base.join(&import.url) else {
                continue;
            };
            let address = url.href().to_string();
            let Some(child) = crate::sheets::fetch_sheet(h, &address) else {
                continue;
            };
            let child_media = import.media.clone().or_else(|| media.clone());
            let child_layer = match (&layer, &import.layer) {
                (Some(outer), Some(inner)) if !outer.is_empty() && !inner.is_empty() => Some(format!("{outer}.{inner}")),
                (_, Some(inner)) => Some(inner.clone()),
                (outer, None) => outer.clone(),
            };
            push_with_imports(h, child, child_media, Some(address), child_layer, out, depth + 1);
        }
    }
    out.push((sheet, media, href, layer));
}

/// Styles the page unless its styles are current.
pub(crate) fn ensure_styles(h: &mut HostState) {
    let epoch = h.doc.mutation_epoch();
    let cssom = crate::sheets::epoch(h);
    let anim = crate::anim::epoch(h);
    // The timeline moves at each rendering update (or frame tick); while
    // nothing runs, it keeps up with the clock so that what starts, starts
    // now, without invalidating the cached styles.
    if h.animations.is_idle() {
        let now = h.now_ms();
        h.animations.tick(now);
    }
    let anim_tick = h.anim_tick_epoch;
    if h.styles.as_ref().is_some_and(|c| {
        c.epoch == epoch
            && c.cssom == cssom
            && c.anim == anim
            && c.anim_tick == anim_tick
            && c.viewport == h.viewport
    }) {
        return;
    }
    let mut sheets = gather_sheets(h);
    if let Some(sheet) = crate::anim::script_sheet(h) {
        sheets.push((sheet, None, None, None));
    }
    let refs: Vec<feather_style::SheetRef<'_>> = sheets
        .iter()
        .map(|(sheet, media, base, layer)| {
            let mut r = feather_style::SheetRef::with_media(sheet, media.as_deref());
            if let Some(b) = base {
                r = r.with_base(b);
            }
            if let Some(l) = layer {
                r = r.in_layer(l);
            }
            r
        })
        .collect();
    let viewport = feather_style::Viewport::new(h.viewport.0 as f32, h.viewport.1 as f32)
        .with_scripting(!h.script_disabled)
        .with_emulated_media(h.emulated_media);
    let base = crate::util::base_url(h).href().to_string();
    let options = feather_style::Options::new().with_document_base(&base);
    let styles = feather_style::compute_animated(&h.doc, &refs, &viewport, &options, None, &mut h.animations);
    let events = h.animations.take_events();
    if !h.anim_external && !events.is_empty() && h.anim_events.len() < 10_000 {
        h.anim_events.extend(events);
    }
    h.style_generation = h.style_generation.wrapping_add(1);
    h.styles = Some(StyleCache {
        epoch,
        cssom,
        anim,
        anim_tick,
        viewport: h.viewport,
        computed_at: Instant::now(),
        styles,
    });
}

/// Lays the page out unless its layout is current; false without a layout.
fn ensure_layout(h: &mut HostState) -> bool {
    if h.layout.is_none() {
        return false;
    }
    ensure_styles(h);
    let generation = h.style_generation;
    let viewport = h.viewport;
    match (h.layout.as_mut(), h.styles.as_ref()) {
        (Some(layout), Some(cache)) => {
            layout.update(&h.doc, &cache.styles, viewport, generation);
            true
        }
        _ => false,
    }
}

/// The computed style of `node` (or of its pseudo-element).
fn style_of(h: &mut HostState, node: NodeId, pseudo: Pseudo) -> Option<ComputedStyle> {
    if !h.doc.is_connected(node) || pseudo == Pseudo::Invalid {
        return None;
    }
    ensure_styles(h);
    let styles = &h.styles.as_ref()?.styles;
    let own = styles.try_get(node)?;
    let style = match pseudo {
        Pseudo::None | Pseudo::Invalid => Some(own),
        Pseudo::Before => styles.before(node),
        Pseudo::After => styles.after(node),
        Pseudo::Marker => styles.marker(node),
        Pseudo::FirstLine => styles.first_line(node),
        Pseudo::FirstLetter => styles.first_letter(node),
    };
    Some(match style {
        Some(s) => s.clone(),
        None => ComputedStyle::inherit_from(own),
    })
}

// ----- boxes -----

/// The border boxes of `node`, in page coordinates.
fn boxes(h: &mut HostState, node: NodeId) -> Vec<[f32; 4]> {
    if !h.doc.is_connected(node) || !ensure_layout(h) {
        return Vec::new();
    }
    h.layout.as_ref().map_or_else(Vec::new, |l| l.boxes(node))
}

/// The smallest rectangle around `node`'s border boxes.
fn bounds(h: &mut HostState, node: NodeId) -> Option<[f32; 4]> {
    let list = boxes(h, node);
    let mut out: Option<[f32; 4]> = None;
    for [x, y, w, hh] in list {
        out = Some(match out {
            None => [x, y, x + w, y + hh],
            Some([a, b, c, d]) => [a.min(x), b.min(y), c.max(x + w), d.max(y + hh)],
        });
    }
    out.map(|[a, b, c, d]| [a, b, c - a, d - b])
}

struct Edges4 {
    top: f32,
    right: f32,
    bottom: f32,
    left: f32,
}

fn border_widths(style: &ComputedStyle) -> Edges4 {
    let b = &style.border;
    Edges4 {
        top: b.top.width,
        right: b.right.width,
        bottom: b.bottom.width,
        left: b.left.width,
    }
}

fn padding_widths(style: &ComputedStyle, basis: f32) -> Edges4 {
    let p = &style.padding;
    Edges4 {
        top: p.top.resolve(basis),
        right: p.right.resolve(basis),
        bottom: p.bottom.resolve(basis),
        left: p.left.resolve(basis),
    }
}

/// The content box of `node`, from its layout.
fn content_box(h: &mut HostState, node: NodeId) -> Option<[f32; 4]> {
    let [x, y, w, hh] = bounds(h, node)?;
    let style = style_of(h, node, Pseudo::None)?;
    let b = border_widths(&style);
    let p = padding_widths(&style, 0.0);
    Some([
        x + b.left + p.left,
        y + b.top + p.top,
        (w - b.left - b.right - p.left - p.right).max(0.0),
        (hh - b.top - b.bottom - p.top - p.bottom).max(0.0),
    ])
}

/// The width of the containing block of `node`, roughly: its parent
/// element's content box.
fn containing_block(h: &mut HostState, node: NodeId) -> Option<[f32; 4]> {
    let parent = h.doc.parent(node).filter(|p| h.doc.kind(*p) == NodeKind::Element);
    match parent {
        Some(p) => content_box(h, p),
        None => Some([0.0, 0.0, h.viewport.0 as f32, h.viewport.1 as f32]),
    }
}

// ----- serializing -----

fn number(v: f32) -> String {
    if !v.is_finite() {
        return "0".into();
    }
    let rounded = (v as f64 * 10000.0).round() / 10000.0;
    if rounded == 0.0 {
        return "0".into();
    }
    format!("{rounded}")
}

fn px(v: f32) -> String {
    format!("{}px", number(v))
}

fn rgba(c: Rgba) -> String {
    if c.a == 255 {
        format!("rgb({}, {}, {})", c.r, c.g, c.b)
    } else {
        // The shortest alpha that maps back to the same byte.
        let two = (f32::from(c.a) / 255.0 * 100.0).round() / 100.0;
        let alpha = if (two * 255.0).round() as u8 == c.a {
            two
        } else {
            (f32::from(c.a) / 255.0 * 1000.0).round() / 1000.0
        };
        format!("rgba({}, {}, {}, {})", c.r, c.g, c.b, number(alpha))
    }
}

fn color(c: Color, current: Rgba) -> String {
    rgba(c.resolve(current))
}

fn lp(v: &LengthPercentage, basis: Option<f32>) -> String {
    match v {
        LengthPercentage::Px(p) => px(*p),
        LengthPercentage::Percent(p) => match basis {
            Some(b) => px(b * p / 100.0),
            None => format!("{}%", number(*p)),
        },
        LengthPercentage::Calc(c) => match basis {
            Some(b) => px(v.resolve(b)),
            None => c.to_css(),
        },
    }
}

fn lpa(v: &LengthPercentageAuto, basis: Option<f32>) -> String {
    match v {
        LengthPercentageAuto::Auto => "auto".into(),
        LengthPercentageAuto::Px(p) => px(*p),
        LengthPercentageAuto::Percent(p) => match basis {
            Some(b) => px(b * p / 100.0),
            None => format!("{}%", number(*p)),
        },
        LengthPercentageAuto::Calc(c) => match basis {
            Some(b) => px(v.resolve(b).unwrap_or(0.0)),
            None => c.to_css(),
        },
    }
}

fn size(v: &Size) -> String {
    match v {
        Size::Auto => "auto".into(),
        Size::Px(p) => px(*p),
        Size::Percent(p) => format!("{}%", number(*p)),
        Size::Calc(c) => c.to_css(),
        Size::MinContent => "min-content".into(),
        Size::MaxContent => "max-content".into(),
        Size::FitContent => "fit-content".into(),
    }
}

fn max_size(v: &MaxSize) -> String {
    match v {
        MaxSize::None => "none".into(),
        MaxSize::Px(p) => px(*p),
        MaxSize::Percent(p) => format!("{}%", number(*p)),
        MaxSize::Calc(c) => c.to_css(),
        MaxSize::MinContent => "min-content".into(),
        MaxSize::MaxContent => "max-content".into(),
        MaxSize::FitContent => "fit-content".into(),
    }
}

fn family(list: &[FontFamily]) -> String {
    list.iter()
        .map(|f| match f {
            FontFamily::Named(name) => {
                let plain = name.split(' ').all(|w| {
                    !w.is_empty()
                        && !w.starts_with(|c: char| c.is_ascii_digit())
                        && w.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_')
                });
                if plain { name.to_string() } else { format!("\"{}\"", name.replace('"', "\\\"")) }
            }
            FontFamily::Generic(g) => g.as_css().to_string(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn unzoom_lp(v: &LengthPercentage, z: f32) -> LengthPercentage {
    match v {
        LengthPercentage::Px(p) if z != 1.0 => LengthPercentage::Px(p / z),
        LengthPercentage::Calc(c) if z != 1.0 => LengthPercentage::Calc(std::sync::Arc::new(c.scaled_lengths(1.0 / z))),
        other => other.clone(),
    }
}

fn unzoom_lpa(v: &LengthPercentageAuto, z: f32) -> LengthPercentageAuto {
    match v {
        LengthPercentageAuto::Px(p) if z != 1.0 => LengthPercentageAuto::Px(p / z),
        LengthPercentageAuto::Calc(c) if z != 1.0 => {
            LengthPercentageAuto::Calc(std::sync::Arc::new(c.scaled_lengths(1.0 / z)))
        }
        other => other.clone(),
    }
}

fn unzoom_size(v: &Size, z: f32) -> Size {
    match v {
        Size::Px(p) if z != 1.0 => Size::Px(p / z),
        Size::Calc(c) if z != 1.0 => Size::Calc(std::sync::Arc::new(c.scaled_lengths(1.0 / z))),
        other => other.clone(),
    }
}

fn unzoom_max(v: &MaxSize, z: f32) -> MaxSize {
    match v {
        MaxSize::Px(p) if z != 1.0 => MaxSize::Px(p / z),
        MaxSize::Calc(c) if z != 1.0 => MaxSize::Calc(std::sync::Arc::new(c.scaled_lengths(1.0 / z))),
        other => other.clone(),
    }
}

/// The longhands `getComputedStyle` lists, in the order it lists them.
pub(crate) const PROPERTIES: &[&str] = &[
    "background-attachment",
    "background-color",
    "border-bottom-color",
    "border-bottom-style",
    "border-bottom-width",
    "border-collapse",
    "border-left-color",
    "border-left-style",
    "border-left-width",
    "border-right-color",
    "border-right-style",
    "border-right-width",
    "border-top-color",
    "border-top-style",
    "border-top-width",
    "bottom",
    "box-sizing",
    "caption-side",
    "clear",
    "color",
    "column-gap",
    "direction",
    "display",
    "empty-cells",
    "flex-basis",
    "flex-direction",
    "flex-grow",
    "flex-shrink",
    "flex-wrap",
    "float",
    "font-family",
    "font-size",
    "font-stretch",
    "font-style",
    "font-variant-caps",
    "font-weight",
    "height",
    "left",
    "letter-spacing",
    "line-height",
    "list-style-position",
    "margin-bottom",
    "margin-left",
    "margin-right",
    "margin-top",
    "max-height",
    "max-width",
    "min-height",
    "min-width",
    "opacity",
    "order",
    "outline-color",
    "outline-offset",
    "outline-style",
    "outline-width",
    "overflow-x",
    "overflow-y",
    "padding-bottom",
    "padding-left",
    "padding-right",
    "padding-top",
    "pointer-events",
    "position",
    "right",
    "row-gap",
    "tab-size",
    "table-layout",
    "text-align",
    "text-decoration-color",
    "text-indent",
    "text-overflow",
    "text-transform",
    "top",
    "unicode-bidi",
    "visibility",
    "white-space",
    "width",
    "word-break",
    "word-spacing",
    "writing-mode",
    "z-index",
    "zoom",
];

/// The resolved value of property `name` of `node` (CSSOM §9): the used
/// value for the box-dependent properties of a rendered element, the
/// computed value otherwise. Empty for what is not supported.
pub(crate) fn resolved_value(h: &mut HostState, node: NodeId, pseudo: Pseudo, name: &str) -> String {
    let Some(style) = style_of(h, node, pseudo) else {
        return String::new();
    };
    if let Some(custom) = name.strip_prefix("--") {
        let _ = custom;
        return h
            .styles
            .as_ref()
            .and_then(|c| c.styles.custom_property_of(&style, name))
            .unwrap_or_default();
    }
    let current = style.text.color;
    let own = pseudo == Pseudo::None;
    // The used values of a rendered element.
    let rendered = own && style.layout.display.as_css() != "none";
    let used = if rendered { bounds(h, node) } else { None };
    let cb = if used.is_some() { containing_block(h, node) } else { None };
    let cbw = cb.map(|c| c[2]);
    let s = &style;
    // Lengths are given unzoomed (CSS Viewport 1): computed values hold
    // them multiplied by the effective zoom, and so do the used ones.
    let z = if s.font.zoom > 0.0 && s.font.zoom.is_finite() { s.font.zoom } else { 1.0 };
    let pz = |v: f32| px(v / z);
    let lpz = |v: &LengthPercentage, basis: Option<f32>| lp(&unzoom_lp(v, z), basis.map(|b| b / z));
    let lpaz = |v: &LengthPercentageAuto, basis: Option<f32>| lpa(&unzoom_lpa(v, z), basis.map(|b| b / z));
    let sizez = |v: &Size| size(&unzoom_size(v, z));
    let max_sizez = |v: &MaxSize| max_size(&unzoom_max(v, z));
    let side = |name: &str| -> Option<usize> {
        match name {
            "top" => Some(0),
            "right" => Some(1),
            "bottom" => Some(2),
            "left" => Some(3),
            _ => None,
        }
    };
    match name {
        "display" => s.layout.display.as_css().to_string(),
        "position" => s.layout.position.as_css().to_string(),
        "float" | "css-float" => s.layout.float.as_css().to_string(),
        "clear" => s.layout.clear.as_css().to_string(),
        "top" | "right" | "bottom" | "left" => {
            let v = match side(name) {
                Some(0) => &s.layout.top,
                Some(1) => &s.layout.right,
                Some(2) => &s.layout.bottom,
                _ => &s.layout.left,
            };
            let basis = cb.map(|c| if name == "top" || name == "bottom" { c[3] } else { c[2] });
            lpaz(v, basis)
        }
        "z-index" => match s.layout.z_index {
            ZIndex::Auto => "auto".into(),
            ZIndex::Index(i) => i.to_string(),
        },
        "overflow-x" => s.layout.overflow_x.as_css().to_string(),
        "overflow-y" => s.layout.overflow_y.as_css().to_string(),
        "overflow" => {
            let (x, y) = (s.layout.overflow_x.as_css(), s.layout.overflow_y.as_css());
            if x == y { x.to_string() } else { format!("{x} {y}") }
        }
        "table-layout" => s.layout.table_layout.as_css().to_string(),
        "unicode-bidi" => s.layout.unicode_bidi.as_css().to_string(),
        "box-sizing" => s.size.box_sizing.as_css().to_string(),
        "width" | "height" => {
            let inline = s.layout.display.as_css() == "inline";
            match used {
                Some([_, _, w, hh]) if !inline => {
                    let b = border_widths(s);
                    let p = padding_widths(s, cbw.unwrap_or(0.0));
                    let border_box = s.size.box_sizing.as_css() == "border-box";
                    let v = if name == "width" {
                        if border_box { w } else { w - b.left - b.right - p.left - p.right }
                    } else if border_box {
                        hh
                    } else {
                        hh - b.top - b.bottom - p.top - p.bottom
                    };
                    pz(v.max(0.0))
                }
                _ => sizez(if name == "width" { &s.size.width } else { &s.size.height }),
            }
        }
        "min-width" => sizez(&s.size.min_width),
        "min-height" => sizez(&s.size.min_height),
        "max-width" => max_sizez(&s.size.max_width),
        "max-height" => max_sizez(&s.size.max_height),
        "margin-top" | "margin-right" | "margin-bottom" | "margin-left" => {
            let m = &s.margin;
            let v = match &name[7..] {
                "top" => &m.top,
                "right" => &m.right,
                "bottom" => &m.bottom,
                _ => &m.left,
            };
            match (v, used, cb) {
                (LengthPercentageAuto::Auto, Some([x, _, w, _]), Some(c)) => match &name[7..] {
                    "left" => pz(x - c[0]),
                    "right" => pz(c[0] + c[2] - x - w),
                    _ => "0px".into(),
                },
                (LengthPercentageAuto::Auto, _, _) => {
                    if rendered {
                        "0px".into()
                    } else {
                        "auto".into()
                    }
                }
                (v, _, _) => lpaz(v, cbw),
            }
        }
        "padding-top" | "padding-right" | "padding-bottom" | "padding-left" => {
            let p = &s.padding;
            let v = match &name[8..] {
                "top" => &p.top,
                "right" => &p.right,
                "bottom" => &p.bottom,
                _ => &p.left,
            };
            lpz(v, cbw)
        }
        "border-top-width" => pz(s.border.top.width),
        "border-right-width" => pz(s.border.right.width),
        "border-bottom-width" => pz(s.border.bottom.width),
        "border-left-width" => pz(s.border.left.width),
        "border-top-style" => s.border.top.style.as_css().to_string(),
        "border-right-style" => s.border.right.style.as_css().to_string(),
        "border-bottom-style" => s.border.bottom.style.as_css().to_string(),
        "border-left-style" => s.border.left.style.as_css().to_string(),
        "border-top-color" => color(s.border.top.color, current),
        "border-right-color" => color(s.border.right.color, current),
        "border-bottom-color" => color(s.border.bottom.color, current),
        "border-left-color" => color(s.border.left.color, current),
        "border-collapse" => s.text.border_collapse.as_css().to_string(),
        "border-spacing" => {
            let (a, b) = s.text.border_spacing;
            if a == b { pz(a) } else { format!("{} {}", pz(a), pz(b)) }
        }
        "caption-side" => s.text.caption_side.as_css().to_string(),
        "empty-cells" => s.text.empty_cells.as_css().to_string(),
        "color" => rgba(current),
        "background-color" => color(s.paint.background_color, current),
        "background-attachment" => s.paint.background_attachment.as_css().to_string(),
        "opacity" => number(s.paint.opacity),
        "zoom" => number(s.layout.zoom),
        "object-fit" => s.paint.object_fit.as_css().to_string(),
        "object-position" => {
            let p = &s.paint.extra.object_position;
            format!("{} {}", lpz(&p.x, None), lpz(&p.y, None))
        }
        "image-rendering" => s.text.extra.image_rendering.as_css().to_string(),
        "outline-style" => s.paint.outline_style.as_css().to_string(),
        "outline-width" => pz(s.paint.outline_width),
        "outline-color" => color(s.paint.outline_color, current),
        "outline-offset" => pz(s.paint.outline_offset),
        "text-decoration-color" => color(s.paint.text_decoration_color, current),
        "text-overflow" => s.paint.text_overflow.as_css().to_string(),
        "font-size" => pz(s.font.size),
        "font-weight" => s.font.weight.to_string(),
        "font-style" => s.font.style.as_css().to_string(),
        "font-variant-caps" => s.font.variant_caps.as_css().to_string(),
        "font-stretch" => format!("{}%", number(s.font.stretch)),
        "font-family" => family(&s.font.family),
        "line-height" => match s.font.line_height {
            LineHeight::Normal => "normal".into(),
            LineHeight::Number(n) => pz(n * s.font.size),
            LineHeight::Px(p) => pz(p),
        },
        "text-align" => s.text.text_align.as_css().to_string(),
        "text-indent" => lpz(&s.text.text_indent, cbw),
        "text-transform" => s.text.text_transform.as_css().to_string(),
        "white-space" => s.text.white_space.as_css().to_string(),
        "letter-spacing" => {
            if s.text.letter_spacing == 0.0 {
                "normal".into()
            } else {
                pz(s.text.letter_spacing)
            }
        }
        "word-spacing" => pz(s.text.word_spacing),
        "word-break" => s.text.word_break.as_css().to_string(),
        "tab-size" => number(s.text.tab_size),
        "direction" => s.text.direction.as_css().to_string(),
        "visibility" => s.text.visibility.as_css().to_string(),
        "pointer-events" => s.text.pointer_events.as_css().to_string(),
        "list-style-position" => s.text.list_style_position.as_css().to_string(),
        "writing-mode" => s.text.writing_mode.as_css().to_string(),
        "flex-direction" => s.flex.direction.as_css().to_string(),
        "flex-wrap" => s.flex.wrap.as_css().to_string(),
        "flex-grow" => number(s.flex.grow),
        "flex-shrink" => number(s.flex.shrink),
        "flex-basis" => match &s.flex.basis {
            feather_style::FlexBasis::Content => "content".into(),
            feather_style::FlexBasis::Size(v) => sizez(v),
        },
        "order" => s.flex.order.to_string(),
        "row-gap" | "column-gap" => {
            let g = if name == "row-gap" { &s.flex.row_gap } else { &s.flex.column_gap };
            match g {
                feather_style::Gap::Normal => "normal".into(),
                feather_style::Gap::Length(v) => lpz(v, None),
            }
        }
        _ => String::new(),
    }
}

// ----- getComputedStyle -----

/// `window.getComputedStyle(element, pseudoElement)`.
pub(crate) fn get_computed_style(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let value = args.get(cx, 0);
    let element = match crate::binding::node_of(cx, value) {
        Some(n) if host!(cx).doc.kind(n) == NodeKind::Element => n,
        _ => {
            return Err(cx.type_error(
                "Failed to execute 'getComputedStyle' on 'Window': parameter 1 is not of type 'Element'.",
            ));
        }
    };
    let pseudo = if args.len() > 1 && !args.get(cx, 1).is_nullish() {
        let text = crate::util::arg_string(cx, &args, 1)?;
        Pseudo::parse(&text)
    } else {
        Pseudo::None
    };
    crate::collections::computed_style(cx, element, pseudo)
}

/// The properties a computed style lists.
pub(crate) fn listed(pseudo: Pseudo) -> &'static [&'static str] {
    if pseudo == Pseudo::Invalid { &[] } else { PROPERTIES }
}

// ----- CSSOM View -----

fn make_rect(cx: &mut Cx<'_>, [x, y, w, hh]: [f32; 4]) -> JsResult<Value> {
    let f = host!(cx).realm.make_rect;
    if f.is_undefined() {
        return crate::window::empty_rect(cx);
    }
    let args = [
        Value::number(f64::from(x)),
        Value::number(f64::from(y)),
        Value::number(f64::from(w)),
        Value::number(f64::from(hh)),
    ];
    cx.call(f, Value::UNDEFINED, &args)
}

fn scroll_f32(h: &HostState) -> (f32, f32) {
    (h.scroll.0 as f32, h.scroll.1 as f32)
}

/// `getBoundingClientRect()`.
pub(crate) fn bounding_client_rect(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let rect = {
        let h = host!(cx);
        let (sx, sy) = scroll_f32(h);
        bounds(h, element).map_or([0.0; 4], |[x, y, w, hh]| [x - sx, y - sy, w, hh])
    };
    make_rect(cx, rect)
}

/// The border boxes of the elements among `nodes` (a range's), one list.
fn nodes_boxes(h: &mut HostState, nodes: &[NodeId]) -> Vec<[f32; 4]> {
    let mut out = Vec::new();
    for &n in nodes {
        if h.doc.kind(n) == NodeKind::Element {
            out.extend(boxes(h, n));
        }
    }
    out
}

/// A range's `getBoundingClientRect()`: around the boxes of the
/// elements it selects (text is not measured).
pub(crate) fn nodes_bounding_rect(cx: &mut Cx<'_>, nodes: &[NodeId]) -> JsResult<Value> {
    let rect = {
        let h = host!(cx);
        let list = nodes_boxes(h, nodes);
        let (sx, sy) = scroll_f32(h);
        let mut out: Option<[f32; 4]> = None;
        for [x, y, w, hh] in list.into_iter().filter(|r| r[2] > 0.0 || r[3] > 0.0) {
            out = Some(match out {
                None => [x, y, x + w, y + hh],
                Some([a, b, c, d]) => [a.min(x), b.min(y), c.max(x + w), d.max(y + hh)],
            });
        }
        out.map_or([0.0; 4], |[a, b, c, d]| [a - sx, b - sy, c - a, d - b])
    };
    make_rect(cx, rect)
}

/// A range's `getClientRects()`.
pub(crate) fn nodes_client_rects(cx: &mut Cx<'_>, nodes: &[NodeId]) -> JsResult<Value> {
    let list = nodes_boxes(host!(cx), nodes);
    rect_list(cx, list)
}

/// `getClientRects()`.
pub(crate) fn client_rects(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let list = boxes(host!(cx), element);
    rect_list(cx, list)
}

/// A `DOMRectList` of page boxes, in viewport coordinates.
fn rect_list(cx: &mut Cx<'_>, list: Vec<[f32; 4]>) -> JsResult<Value> {
    let (sx, sy) = scroll_f32(host!(cx));
    let array = cx.new_array(0);
    let mark = cx.roots_mark();
    cx.root(Value::object(array));
    for (i, [x, y, w, hh]) in list.into_iter().enumerate() {
        let r = make_rect(cx, [x - sx, y - sy, w, hh])?;
        cx.root(r);
        let key = cx.key(&i.to_string());
        let _ = cx.set(array, key, r, Value::object(array));
    }
    let f = host!(cx).realm.make_rect_list;
    let result = if f.is_undefined() {
        Ok(Value::object(array))
    } else {
        cx.call(f, Value::UNDEFINED, &[Value::object(array)])
    };
    cx.reset_roots(mark);
    result
}

fn is_root_element(h: &HostState, n: NodeId) -> bool {
    h.doc.parent(n) == Some(h.doc.root())
}

/// `document.scrollingElement`'s node.
fn scrolling_element(h: &HostState) -> Option<NodeId> {
    let root = h.doc.root();
    let html = h.doc.children(root).find(|c| h.doc.kind(*c) == NodeKind::Element)?;
    if h.document_quirks(root) == feather_dom::QuirksMode::Quirks {
        return h
            .doc
            .children(html)
            .find(|c| h.doc.is_html_element(*c, atom::BODY))
            .or(Some(html))
            .filter(|_| true);
    }
    Some(html)
}

pub(crate) fn d_scrolling_element(cx: &mut Cx<'_>, _this: Value, _: Args) -> JsResult<Value> {
    let n = scrolling_element(host!(cx));
    Ok(wrap_opt(cx, n))
}

fn offset_parent_of(h: &mut HostState, element: NodeId) -> Option<NodeId> {
    let doc = &h.doc;
    if doc.is_html_element(element, atom::BODY) || is_root_element(h, element) {
        return None;
    }
    let style = style_of(h, element, Pseudo::None)?;
    if style.layout.position.as_css() == "fixed" || bounds(h, element).is_none() {
        return None;
    }
    let mut at = h.doc.parent(element);
    while let Some(a) = at {
        if h.doc.kind(a) != NodeKind::Element {
            return None;
        }
        if h.doc.is_html_element(a, atom::BODY) {
            return Some(a);
        }
        let s = style_of(h, a, Pseudo::None)?;
        if s.layout.position.as_css() != "static" {
            return Some(a);
        }
        if h.doc.is_html_element(a, atom::TD) || h.doc.is_html_element(a, atom::TH) || h.doc.is_html_element(a, atom::TABLE) {
            return Some(a);
        }
        at = h.doc.parent(a);
    }
    None
}

fn this_html(cx: &mut Cx<'_>, this: Value) -> JsResult<NodeId> {
    this_element(cx, this)
}

pub(crate) fn offset_parent(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let element = this_html(cx, this)?;
    let p = offset_parent_of(host!(cx), element);
    Ok(wrap_opt(cx, p))
}

/// The effective zoom of `element` (1 without a style): what CSSOM View
/// divides an element's own geometry by (`offset*`, `client*`,
/// `scroll*`), and `currentCSSZoom`.
pub(crate) fn zoom_of(h: &mut HostState, element: NodeId) -> f32 {
    match style_of(h, element, Pseudo::None) {
        Some(s) if s.font.zoom > 0.0 && s.font.zoom.is_finite() => s.font.zoom,
        _ => 1.0,
    }
}

/// `Element.currentCSSZoom`: the effective zoom of a rendered element,
/// 1 for one that is not rendered (`display: none` on it or an ancestor,
/// or not in the document).
pub(crate) fn current_css_zoom(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let h = host!(cx);
    if !h.doc.is_connected(e) {
        return Ok(Value::int(1));
    }
    let mut at = Some(e);
    let mut steps = 0;
    while let Some(n) = at {
        steps += 1;
        if steps > 100_000 || h.doc.kind(n) != NodeKind::Element {
            break;
        }
        match style_of(h, n, Pseudo::None) {
            Some(s) if s.layout.display.as_css() == "none" => return Ok(Value::int(1)),
            Some(_) => {}
            None => return Ok(Value::int(1)),
        }
        at = h.doc.parent(n);
    }
    Ok(Value::number(f64::from(zoom_of(h, e))))
}

fn offset(h: &mut HostState, element: NodeId) -> [f32; 4] {
    let Some([x, y, w, hh]) = bounds(h, element) else {
        return [0.0; 4];
    };
    let z = zoom_of(h, element);
    let [x, y, w, hh] = match offset_parent_of(h, element) {
        Some(p) if !h.doc.is_html_element(p, atom::BODY) => {
            let pb = bounds(h, p).unwrap_or([0.0; 4]);
            let b = style_of(h, p, Pseudo::None).map_or(Edges4 { top: 0.0, right: 0.0, bottom: 0.0, left: 0.0 }, |s| border_widths(&s));
            [x - pb[0] - b.left, y - pb[1] - b.top, w, hh]
        }
        _ => [x, y, w, hh],
    };
    [x / z, y / z, w / z, hh / z]
}

fn round_int(v: f32) -> Value {
    Value::int(v.round() as i32)
}

pub(crate) fn offset_top(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_html(cx, this)?;
    Ok(round_int(offset(host!(cx), e)[1]))
}

pub(crate) fn offset_left(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_html(cx, this)?;
    Ok(round_int(offset(host!(cx), e)[0]))
}

pub(crate) fn offset_width(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_html(cx, this)?;
    Ok(round_int(offset(host!(cx), e)[2]))
}

pub(crate) fn offset_height(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_html(cx, this)?;
    Ok(round_int(offset(host!(cx), e)[3]))
}

/// The padding box of `element` (no scroll bars are drawn over it), or
/// `None` for an inline box or no box.
fn padding_box(h: &mut HostState, element: NodeId) -> Option<[f32; 4]> {
    let style = style_of(h, element, Pseudo::None)?;
    if style.layout.display.as_css() == "inline" {
        return None;
    }
    let [x, y, w, hh] = bounds(h, element)?;
    if matches!(style.layout.display.as_css(), "table" | "inline-table") {
        // A table's borders are outside its client area in no engine.
        return Some([x, y, w, hh]);
    }
    let b = border_widths(&style);
    Some([x + b.left, y + b.top, (w - b.left - b.right).max(0.0), (hh - b.top - b.bottom).max(0.0)])
}

fn client(cx: &mut Cx<'_>, this: Value, which: usize) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    let h = host!(cx);
    let viewport_box = scrolling_element(h) == Some(element) || is_root_element(h, element);
    if viewport_box && which >= 2 {
        if !h.doc.is_connected(element) {
            return Ok(Value::int(0));
        }
        let size = if which == 2 { h.viewport.0 } else { h.viewport.1 };
        return Ok(Value::from_u32(size));
    }
    let Some(pb) = padding_box(h, element) else {
        return Ok(Value::int(0));
    };
    let Some(b) = bounds(h, element) else {
        return Ok(Value::int(0));
    };
    let z = zoom_of(h, element);
    let v = match which {
        // Border widths are not rounded up.
        0 => ((pb[1] - b[1]) / z).floor(),
        1 => ((pb[0] - b[0]) / z).floor(),
        2 => (pb[2] / z).round(),
        _ => (pb[3] / z).round(),
    };
    Ok(round_int(v))
}

/// How a box's axes run: whether its x and y scroll positions go
/// negative (its start edge is on the right or at the bottom) and whether
/// its block axis is horizontal.
#[derive(Clone, Copy)]
struct Axes {
    x_reversed: bool,
    y_reversed: bool,
    vertical: bool,
}

fn axes(h: &mut HostState, element: Option<NodeId>) -> Axes {
    let style = element.and_then(|e| style_of(h, e, Pseudo::None));
    let Some(s) = style else {
        return Axes {
            x_reversed: false,
            y_reversed: false,
            vertical: false,
        };
    };
    let rtl = s.text.direction.as_css() == "rtl";
    let (x_reversed, y_reversed) = match s.text.writing_mode.as_css() {
        "vertical-rl" | "sideways-rl" => (true, rtl),
        "vertical-lr" => (false, rtl),
        "sideways-lr" => (false, !rtl),
        _ => (rtl, false),
    };
    Axes {
        x_reversed,
        y_reversed,
        vertical: s.text.writing_mode.as_css() != "horizontal-tb",
    }
}

pub(crate) fn client_top(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    client(cx, this, 0)
}

pub(crate) fn client_left(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    client(cx, this, 1)
}

pub(crate) fn client_width(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    client(cx, this, 2)
}

pub(crate) fn client_height(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    client(cx, this, 3)
}

/// The furthest `element` (`None`: the viewport) can scroll.
fn scroll_limit(h: &mut HostState, element: Option<NodeId>) -> (f64, f64) {
    match element {
        None => {
            if !ensure_layout(h) {
                return (0.0, 0.0);
            }
            let (w, hh) = h.layout.as_ref().map_or((0.0, 0.0), |l| l.page_size());
            (
                (f64::from(w) - f64::from(h.viewport.0)).max(0.0),
                (f64::from(hh) - f64::from(h.viewport.1)).max(0.0),
            )
        }
        Some(e) => {
            if !h.doc.is_connected(e) || !ensure_layout(h) {
                return (0.0, 0.0);
            }
            if h.layout.as_ref().and_then(|l| l.scroll_area(e)).is_none() {
                return (0.0, 0.0);
            }
            let a = axes(h, Some(e));
            let Some([pb, ext]) = extents(h, e) else {
                return (0.0, 0.0);
            };
            // A reversed axis overflows towards its start (left, up).
            let x = if a.x_reversed { pb[0] - ext[0] } else { ext[2] - pb[0] - pb[2] };
            let y = if a.y_reversed { pb[1] - ext[1] } else { ext[3] - pb[1] - pb[3] };
            (f64::from(x).max(0.0), f64::from(y).max(0.0))
        }
    }
}

/// Scrolls the viewport (`None`) or `element` to `to`, clamped.
fn scroll_to(h: &mut HostState, element: Option<NodeId>, to: (f64, f64)) {
    let element = element.filter(|e| scrolling_element(h) != Some(*e));
    let limit = scroll_limit(h, element);
    let a = axes(h, element);
    let clamp = |v: f64, max: f64, reversed: bool| {
        if !v.is_finite() {
            0.0
        } else if reversed {
            v.clamp(-max, 0.0).round()
        } else {
            v.clamp(0.0, max).round()
        }
    };
    let to = (clamp(to.0, limit.0, a.x_reversed), clamp(to.1, limit.1, a.y_reversed));
    let to = (if to.0 == 0.0 { 0.0 } else { to.0 }, if to.1 == 0.0 { 0.0 } else { to.1 });
    match element {
        None => {
            if h.scroll != to {
                h.scroll_request = Some(to);
                crate::input::scrolled(h, None, to);
            }
        }
        Some(e) => {
            let old = h.element_scroll.get(&e).copied().unwrap_or((0.0, 0.0));
            if old != to {
                if to == (0.0, 0.0) {
                    h.element_scroll.remove(&e);
                } else {
                    h.element_scroll.insert(e, to);
                }
                h.element_scroll_requests.insert(e, to);
                crate::input::scrolled(h, Some(e), to);
            }
        }
    }
}

fn current_scroll(h: &HostState, element: Option<NodeId>) -> (f64, f64) {
    match element.filter(|e| scrolling_element(h) != Some(*e)) {
        None => h.scroll,
        Some(e) => h.element_scroll.get(&e).copied().unwrap_or((0.0, 0.0)),
    }
}

/// The `(x, y)` of `scrollTo(x, y)` or `scrollTo({left, top})`, `None`
/// for a coordinate not given.
fn scroll_args(cx: &mut Cx<'_>, args: &Args) -> JsResult<(Option<f64>, Option<f64>)> {
    let first = args.get(cx, 0);
    if args.len() >= 2 && !first.is_object() {
        let x = cx.to_number(first)?;
        let second = args.get(cx, 1);
        let y = cx.to_number(second)?;
        return Ok((Some(x), Some(y)));
    }
    let Some(o) = first.as_object() else {
        if args.len() == 1 && !first.is_nullish() {
            return Err(cx.type_error("The provided value is not of type 'ScrollToOptions'."));
        }
        return Ok((None, None));
    };
    let left = cx.get_named(o, "left")?;
    let top = cx.get_named(o, "top")?;
    let behavior = cx.get_named(o, "behavior")?;
    if !behavior.is_undefined() {
        let b = cx.to_rust_string(behavior)?;
        if !matches!(b.as_str(), "auto" | "instant" | "smooth") {
            return Err(cx.type_error(&format!(
                "The provided value '{b}' is not a valid enum value of type ScrollBehavior."
            )));
        }
    }
    let x = if left.is_undefined() { None } else { Some(cx.to_number(left)?) };
    let y = if top.is_undefined() { None } else { Some(cx.to_number(top)?) };
    Ok((x, y))
}

fn finite(v: f64) -> f64 {
    if v.is_finite() { v } else { 0.0 }
}

/// The zoom an element's scroll positions are divided by for script.
fn scroll_zoom(h: &mut HostState, element: Option<NodeId>) -> f64 {
    match element.filter(|e| scrolling_element(h) != Some(*e)) {
        Some(e) => f64::from(zoom_of(h, e)),
        None => 1.0,
    }
}

fn do_scroll(cx: &mut Cx<'_>, element: Option<NodeId>, args: &Args, by: bool) -> JsResult<Value> {
    let (x, y) = scroll_args(cx, args)?;
    let h = host!(cx);
    let z = scroll_zoom(h, element);
    let now = current_scroll(h, element);
    let to = if by {
        (now.0 + x.map_or(0.0, finite) * z, now.1 + y.map_or(0.0, finite) * z)
    } else {
        (x.map_or(now.0, |v| finite(v) * z), y.map_or(now.1, |v| finite(v) * z))
    };
    scroll_to(h, element, to);
    Ok(Value::UNDEFINED)
}

pub(crate) fn w_scroll_to(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    do_scroll(cx, None, &args, false)
}

pub(crate) fn w_scroll_by(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    do_scroll(cx, None, &args, true)
}

pub(crate) fn e_scroll_to(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    do_scroll(cx, Some(e), &args, false)
}

pub(crate) fn e_scroll_by(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    do_scroll(cx, Some(e), &args, true)
}

fn scroll_pos(cx: &mut Cx<'_>, this: Value, y: bool) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let h = host!(cx);
    if !h.doc.is_connected(e) {
        return Ok(Value::int(0));
    }
    let p = current_scroll(h, Some(e));
    let z = scroll_zoom(h, Some(e));
    let v = if y { p.1 } else { p.0 } / z;
    Ok(Value::number(if v == 0.0 { 0.0 } else { v }))
}

pub(crate) fn scroll_top(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    scroll_pos(cx, this, true)
}

pub(crate) fn scroll_left(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    scroll_pos(cx, this, false)
}

fn set_scroll_pos(cx: &mut Cx<'_>, this: Value, args: Args, y: bool) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let v = args.get(cx, 0);
    let v = finite(cx.to_number(v)?);
    let h = host!(cx);
    let v = v * scroll_zoom(h, Some(e));
    let now = current_scroll(h, Some(e));
    let to = if y { (now.0, v) } else { (v, now.1) };
    scroll_to(h, Some(e), to);
    Ok(Value::UNDEFINED)
}

pub(crate) fn set_scroll_top(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    set_scroll_pos(cx, this, args, true)
}

pub(crate) fn set_scroll_left(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    set_scroll_pos(cx, this, args, false)
}

fn scroll_size(cx: &mut Cx<'_>, this: Value, height: bool) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let h = host!(cx);
    if scrolling_element(h) == Some(e) || is_root_element(h, e) {
        if !ensure_layout(h) {
            return Ok(Value::int(0));
        }
        let (w, hh) = h.layout.as_ref().map_or((0.0, 0.0), |l| l.page_size());
        let v = if height { hh.max(h.viewport.1 as f32) } else { w.max(h.viewport.0 as f32) };
        return Ok(round_int(v));
    }
    if !h.doc.is_connected(e) || !ensure_layout(h) {
        return Ok(Value::int(0));
    }
    let Some([pb, ext]) = extents(h, e) else {
        return Ok(Value::int(0));
    };
    // Overflow towards the start of a reversed axis is reachable; the
    // other way it is not.
    let a = axes(h, Some(e));
    let v = if height {
        if a.y_reversed { pb[1] + pb[3] - ext[1] } else { ext[3] - pb[1] }
    } else if a.x_reversed {
        pb[0] + pb[2] - ext[0]
    } else {
        ext[2] - pb[0]
    };
    Ok(round_int(v / zoom_of(h, e)))
}

/// The padding box of `e` and its scrollable overflow rectangle (left,
/// top, right, bottom): the padding box and the margin boxes of its
/// children with the padding after them, and the boxes of deeper
/// descendants. The boxes are where they are unscrolled.
fn extents(h: &mut HostState, e: NodeId) -> Option<[[f32; 4]; 2]> {
    let pb = padding_box(h, e)?;
    let (mut left, mut top, mut right, mut bottom) = (pb[0], pb[1], pb[0] + pb[2], pb[1] + pb[3]);
    let own = style_of(h, e, Pseudo::None);
    let pad = own.as_ref().map_or(Edges4 { top: 0.0, right: 0.0, bottom: 0.0, left: 0.0 }, |s| {
        padding_widths(s, pb[2])
    });
    // Children's block margins collapse through a block that is no
    // formatting context and has no padding or border there.
    let collapses = |end: bool| {
        own.as_ref().is_some_and(|s| {
            let b = if end { s.border.bottom.width } else { s.border.top.width };
            let p = if end { pad.bottom } else { pad.top };
            s.layout.display.as_css() == "block"
                && matches!(s.layout.overflow_y.as_css(), "visible" | "clip")
                && b == 0.0
                && p == 0.0
        })
    };
    let (collapse_top, collapse_bottom) = (collapses(false), collapses(true));
    let mut at = h.doc.first_child(e);
    let mut steps = 0;
    while let Some(n) = at {
        steps += 1;
        if steps > 20_000 {
            break;
        }
        if h.doc.kind(n) == NodeKind::Element {
            let child = h.doc.parent(n) == Some(e);
            let m = if child {
                style_of(h, n, Pseudo::None).map_or([0.0; 4], |s| {
                    let px_of = |v: &LengthPercentageAuto| match v {
                        LengthPercentageAuto::Px(p) => *p,
                        LengthPercentageAuto::Percent(p) => pb[2] * p / 100.0,
                        _ => 0.0,
                    };
                    [
                        px_of(&s.margin.left) + pad.left,
                        if collapse_top { 0.0 } else { px_of(&s.margin.top) + pad.top },
                        px_of(&s.margin.right) + pad.right,
                        if collapse_bottom { 0.0 } else { px_of(&s.margin.bottom) + pad.bottom },
                    ]
                })
            } else {
                [0.0; 4]
            };
            for [x, y, w, hh] in h.layout.as_ref().map_or_else(Vec::new, |l| l.boxes(n)) {
                if w > 0.0 || hh > 0.0 {
                    left = left.min(x - m[0]);
                    top = top.min(y - m[1]);
                    right = right.max(x + w + m[2]);
                    bottom = bottom.max(y + hh + m[3]);
                }
            }
        }
        at = crate::util::next_in_tree(&h.doc, e, n);
    }
    Some([pb, [left, top, right, bottom]])
}

pub(crate) fn scroll_width(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    scroll_size(cx, this, false)
}

pub(crate) fn scroll_height(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    scroll_size(cx, this, true)
}

/// `scrollIntoView(arg)`: the viewport scrolls to show the element.
pub(crate) fn scroll_into_view(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let arg = args.get(cx, 0);
    let (mut block, mut inline) = ("start".to_string(), "nearest".to_string());
    if let Some(o) = arg.as_object() {
        let b = cx.get_named(o, "block")?;
        if !b.is_undefined() {
            block = cx.to_rust_string(b)?;
        }
        let i = cx.get_named(o, "inline")?;
        if !i.is_undefined() {
            inline = cx.to_rust_string(i)?;
        }
    } else if !arg.is_undefined() && !cx.to_boolean(arg) {
        block = "end".into();
    }
    for v in [&block, &inline] {
        if !matches!(v.as_str(), "start" | "center" | "end" | "nearest") {
            return Err(cx.type_error(&format!(
                "The provided value '{v}' is not a valid enum value of type ScrollLogicalPosition."
            )));
        }
    }
    scroll_element_into_view(host!(cx), e, &block, &inline);
    Ok(Value::UNDEFINED)
}

/// Scrolls ancestor containers and the viewport so `e` is visible according to
/// `block` and `inline` alignment (`"start"`, `"center"`, `"end"`, `"nearest"`).
fn scroll_element_into_view(h: &mut HostState, e: NodeId, block: &str, inline: &str) {
    let Some([x, y, w, hh]) = bounds(h, e) else {
        return;
    };
    // Where along one axis the scrollport should start, in the same
    // coordinates as `start` and `now` (the scrollport's start now).
    let pick = |how: &str, reversed: bool, start: f64, size: f64, view: f64, now: f64| -> f64 {
        let how = match (how, reversed) {
            ("start", true) => "end",
            ("end", true) => "start",
            (other, _) => other,
        };
        let end = start + size;
        match how {
            "start" => start,
            "end" => end - view,
            "center" => start + size / 2.0 - view / 2.0,
            _ => {
                if (start >= now && end <= now + view) || (start <= now && end >= now + view) {
                    now
                } else if (start < now && size <= view) || (end > now + view && size > view) {
                    start
                } else {
                    end - view
                }
            }
        }
    };
    // The element's box, moved as the containers it is in scroll.
    let (mut ex, mut ey) = (f64::from(x), f64::from(y));
    let (ew, eh) = (f64::from(w), f64::from(hh));
    let mut at = h.doc.parent(e);
    let mut steps = 0;
    while let Some(c) = at {
        steps += 1;
        if steps > 10_000 || h.doc.kind(c) != NodeKind::Element || scrolling_element(h) == Some(c) || is_root_element(h, c) {
            break;
        }
        let area = h.layout.as_ref().and_then(|l| l.scroll_area(c));
        if let Some((port, _)) = area {
            let a = axes(h, Some(c));
            let (bx, by) = if a.vertical { (block, inline) } else { (inline, block) };
            let now = current_scroll(h, Some(c));
            let (px, py) = (f64::from(port[0]), f64::from(port[1]));
            // The element's offset in the container's content.
            let (cx_, cy_) = (f64::from(x) - px, f64::from(y) - py);
            let to = (
                pick(bx, a.x_reversed, cx_, ew, f64::from(port[2]), now.0),
                pick(by, a.y_reversed, cy_, eh, f64::from(port[3]), now.1),
            );
            scroll_to(h, Some(c), to);
            let after = current_scroll(h, Some(c));
            ex -= after.0;
            ey -= after.1;
        }
        at = h.doc.parent(c);
    }
    let (vw, vh) = (f64::from(h.viewport.0), f64::from(h.viewport.1));
    let (sx, sy) = h.scroll;
    let root = scrolling_element(h);
    let a = axes(h, root);
    let (bx, by) = if a.vertical { (block, inline) } else { (inline, block) };
    let to = (
        pick(bx, false, ex, ew, vw, sx),
        pick(by, false, ey, eh, vh, sy),
    );
    scroll_to(h, None, to);
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Scrolls the viewport to the target of a document fragment (`#id`, `<a name>`,
/// or `#top` / `#`), per HTML "scroll to the fragment".
pub(crate) fn scroll_to_fragment(h: &mut HostState, hash: &str) {
    let raw = hash.strip_prefix('#').unwrap_or(hash);
    if raw.is_empty() || raw.eq_ignore_ascii_case("top") {
        scroll_to(h, None, (0.0, 0.0));
        return;
    }
    let decoded = percent_decode(raw);
    let find_target = |needle: &str| -> Option<NodeId> {
        if needle.is_empty() {
            return None;
        }
        let root = h.doc.root();
        let mut by_name = None;
        let mut at = h.doc.first_child(root);
        let mut steps = 0usize;
        while let Some(n) = at {
            steps += 1;
            if steps > 1_000_000 {
                break;
            }
            if h.doc.kind(n) == NodeKind::Element {
                if h.doc.attribute(n, atom::ID) == Some(needle) {
                    return Some(n);
                }
                if by_name.is_none()
                    && h.doc.is_html_element(n, atom::A)
                    && h.doc.attribute(n, atom::NAME) == Some(needle)
                {
                    by_name = Some(n);
                }
            }
            at = crate::util::next_in_tree(&h.doc, root, n);
        }
        by_name
    };
    let target = find_target(raw).or_else(|| {
        if decoded != raw {
            find_target(&decoded)
        } else {
            None
        }
    });
    if let Some(node) = target {
        scroll_element_into_view(h, node, "start", "nearest");
    }
}

/// The rendered content-box size of an `<img>` element in CSS pixels,
/// if layout is available and produced a box for it.
pub(crate) fn image_rendered_size(h: &mut HostState, node: NodeId) -> Option<(u32, u32)> {
    let [_, _, w, hh] = content_box(h, node)?;
    let w = if w.is_finite() && w > 0.0 {
        w.round().min(i32::MAX as f32) as u32
    } else {
        0
    };
    let hh = if hh.is_finite() && hh > 0.0 {
        hh.round().min(i32::MAX as f32) as u32
    } else {
        0
    };
    Some((w, hh))
}

/// `HTMLImageElement.x` / `.y`: where its border box is on the page.
fn image_pos(cx: &mut Cx<'_>, this: Value, y: bool) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let b = bounds(host!(cx), e).unwrap_or([0.0; 4]);
    Ok(round_int(if y { b[1] } else { b[0] }))
}

pub(crate) fn image_x(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    image_pos(cx, this, false)
}

pub(crate) fn image_y(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    image_pos(cx, this, true)
}

fn hit(h: &mut HostState, x: f64, y: f64) -> Option<NodeId> {
    if !x.is_finite() || !y.is_finite() || x < 0.0 || y < 0.0 || x > f64::from(h.viewport.0) || y > f64::from(h.viewport.1) {
        return None;
    }
    if !ensure_layout(h) {
        return None;
    }
    let scroll = scroll_f32(h);
    let scrolls: Vec<(NodeId, (f32, f32))> = h
        .element_scroll
        .iter()
        .map(|(e, p)| (*e, (p.0 as f32, p.1 as f32)))
        .collect();
    let found = h.layout.as_ref().and_then(|l| l.element_at(x as f32, y as f32, scroll, &scrolls));
    let mut node = found;
    while let Some(n) = node {
        if h.doc.kind(n) == NodeKind::Element {
            break;
        }
        node = h.doc.parent(n);
    }
    node.or_else(|| {
        let root = h.doc.root();
        h.doc.children(root).find(|c| h.doc.kind(*c) == NodeKind::Element)
    })
}

fn point_args(cx: &mut Cx<'_>, args: &Args) -> JsResult<(f64, f64)> {
    let a = args.get(cx, 0);
    let b = args.get(cx, 1);
    let x = cx.to_number(a)?;
    let y = cx.to_number(b)?;
    if !x.is_finite() || !y.is_finite() {
        return Err(cx.type_error("The provided double value is non-finite."));
    }
    Ok((x, y))
}

pub(crate) fn element_from_point(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let d = crate::dom::this_document(cx, this)?;
    let (x, y) = point_args(cx, &args)?;
    let h = host!(cx);
    if d != h.doc.root() {
        return Ok(Value::NULL);
    }
    let n = hit(h, x, y);
    Ok(wrap_opt(cx, n))
}

pub(crate) fn elements_from_point(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let d = crate::dom::this_document(cx, this)?;
    let (x, y) = point_args(cx, &args)?;
    let chain: Vec<NodeId> = {
        let h = host!(cx);
        let mut out = Vec::new();
        if d == h.doc.root() {
            let mut at = hit(h, x, y);
            while let Some(n) = at {
                if h.doc.kind(n) != NodeKind::Element {
                    break;
                }
                out.push(n);
                at = h.doc.parent(n);
            }
        }
        out
    };
    let array = cx.new_array(0);
    let mark = cx.roots_mark();
    cx.root(Value::object(array));
    for (i, n) in chain.into_iter().enumerate() {
        let v = wrap(cx, n);
        let key = cx.key(&i.to_string());
        let _ = cx.set(array, key, v, Value::object(array));
    }
    cx.reset_roots(mark);
    Ok(Value::object(array))
}

/// Forgets the scroll positions of elements that are gone.
pub(crate) fn forget_node(h: &mut HostState, node: NodeId) {
    if !h.element_scroll.is_empty() {
        h.element_scroll.remove(&node);
    }
    if !h.element_scroll_requests.is_empty() {
        h.element_scroll_requests.remove(&node);
    }
}

// ----- innerText (HTML §8.1.7.4) -----

enum InnerTextPiece {
    Collapsible(String),
    Preserved(String),
    HardBreak,
    Tab,
    Break(usize),
}

fn apply_text_transform(text: &str, transform: &str) -> String {
    match transform {
        "uppercase" => text.to_uppercase(),
        "lowercase" => text.to_lowercase(),
        "capitalize" => {
            let mut out = String::with_capacity(text.len());
            let mut start_of_word = true;
            for ch in text.chars() {
                if ch.is_whitespace() {
                    start_of_word = true;
                    out.push(ch);
                } else if start_of_word {
                    start_of_word = false;
                    for up in ch.to_uppercase() {
                        out.push(up);
                    }
                } else {
                    out.push(ch);
                }
            }
            out
        }
        _ => text.to_string(),
    }
}

fn collapse_ascii_ws(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_ws = false;
    for ch in text.chars() {
        if matches!(ch, ' ' | '\t' | '\n' | '\r' | '\x0C') {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    out
}

fn collapse_horizontal_ws(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_ws = false;
    for ch in text.chars() {
        if matches!(ch, ' ' | '\t' | '\x0C') {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    out
}

fn is_block_display(display: &str) -> bool {
    matches!(
        display,
        "block"
            | "flow-root"
            | "flex"
            | "grid"
            | "list-item"
            | "table"
            | "table-caption"
            | "table-row"
            | "table-row-group"
            | "table-header-group"
            | "table-footer-group"
    )
}

fn skips_rendered_children(doc: &feather_dom::Document, node: NodeId) -> bool {
    if doc.known_namespace(node) != Some(feather_dom::Namespace::Html) {
        return false;
    }
    let Some(name) = doc.element_name(node) else {
        return false;
    };
    matches!(
        doc.atom_str(name.local),
        "style"
            | "script"
            | "noscript"
            | "template"
            | "textarea"
            | "input"
            | "iframe"
            | "canvas"
            | "video"
            | "audio"
            | "object"
            | "embed"
            | "img"
            | "noembed"
            | "noframes"
    )
}

/// Computes `HTMLElement.prototype.innerText` per HTML's rendered text
/// collection steps: skips non-rendered elements (`<style>`, `<script>`,
/// `<head>`, `display: none`, `visibility: hidden`, etc.), collapses
/// whitespace according to `white-space`, and separates blocks with line
/// breaks. Falls back to `textContent` when `element` itself is not being
/// rendered.
pub(crate) fn rendered_inner_text(h: &mut HostState, element: NodeId) -> String {
    if !h.doc.is_connected(element) {
        return crate::util::descendant_text(&h.doc, element);
    }
    ensure_styles(h);
    let Some(styles) = h.styles.as_ref().map(|c| &c.styles) else {
        return crate::util::descendant_text(&h.doc, element);
    };
    // If `element` or any ancestor has `display: none`, `element` is not being
    // rendered: per HTML spec, return `textContent`.
    let mut anc = Some(element);
    let mut anc_steps = 0usize;
    while let Some(a) = anc {
        anc_steps += 1;
        if anc_steps > 100_000 {
            break;
        }
        if h.doc.kind(a) == NodeKind::Element {
            let Some(st) = styles.try_get(a) else {
                return crate::util::descendant_text(&h.doc, element);
            };
            if st.layout.display.as_css() == "none" {
                return crate::util::descendant_text(&h.doc, element);
            }
        }
        anc = h.doc.parent(a);
    }

    enum Step {
        Visit(NodeId),
        EndBreak(usize),
        EndTab,
    }

    let doc = &h.doc;
    let mut pieces: Vec<InnerTextPiece> = Vec::new();
    let mut stack: Vec<Step> = Vec::new();
    let mut child = doc.last_child(element);
    while let Some(c) = child {
        stack.push(Step::Visit(c));
        child = doc.prev_sibling(c);
    }

    let mut visited = 0usize;
    while let Some(step) = stack.pop() {
        match step {
            Step::EndBreak(n) => pieces.push(InnerTextPiece::Break(n)),
            Step::EndTab => pieces.push(InnerTextPiece::Tab),
            Step::Visit(node) => {
                visited += 1;
                if visited > 1_000_000 {
                    break;
                }
                match doc.kind(node) {
                    NodeKind::Text => {
                        let parent_style = doc
                            .parent(node)
                            .and_then(|p| styles.try_get(p));
                        if let Some(st) = parent_style
                            && st.text.visibility.as_css() != "visible"
                        {
                            continue;
                        }
                        let raw = doc.text(node).unwrap_or("");
                        if raw.is_empty() {
                            continue;
                        }
                        let transform = parent_style
                            .map_or("none", |st| st.text.text_transform.as_css());
                        let ws = parent_style
                            .map_or("normal", |st| st.text.white_space.as_css());
                        let transformed = apply_text_transform(raw, transform);
                        match ws {
                            "pre" | "pre-wrap" | "break-spaces" => {
                                let norm = transformed.replace("\r\n", "\n").replace('\r', "\n");
                                if !norm.is_empty() {
                                    pieces.push(InnerTextPiece::Preserved(norm));
                                }
                            }
                            "pre-line" => {
                                let norm = transformed.replace("\r\n", "\n").replace('\r', "\n");
                                for (idx, line) in norm.split('\n').enumerate() {
                                    if idx > 0 {
                                        pieces.push(InnerTextPiece::HardBreak);
                                    }
                                    let collapsed = collapse_horizontal_ws(line);
                                    if !collapsed.is_empty() {
                                        pieces.push(InnerTextPiece::Collapsible(collapsed));
                                    }
                                }
                            }
                            _ => {
                                let collapsed = collapse_ascii_ws(&transformed);
                                if !collapsed.is_empty() {
                                    pieces.push(InnerTextPiece::Collapsible(collapsed));
                                }
                            }
                        }
                    }
                    NodeKind::Element => {
                        let Some(st) = styles.try_get(node) else {
                            continue;
                        };
                        let display = st.layout.display.as_css();
                        if display == "none" {
                            continue;
                        }
                        if doc.is_html_element(node, atom::BR) {
                            pieces.push(InnerTextPiece::HardBreak);
                            continue;
                        }
                        if skips_rendered_children(doc, node) {
                            continue;
                        }
                        let break_count = if doc.is_html_element(node, atom::P) && display != "inline" {
                            2
                        } else if doc.is_html_element(node, atom::OPTION) || is_block_display(display) {
                            1
                        } else {
                            0
                        };
                        if break_count > 0 {
                            pieces.push(InnerTextPiece::Break(break_count));
                            stack.push(Step::EndBreak(break_count));
                        } else if display == "table-cell" {
                            let mut next = doc.next_sibling(node);
                            let mut has_next_cell = false;
                            while let Some(sib) = next {
                                if doc.kind(sib) == NodeKind::Element
                                    && let Some(sib_st) = styles.try_get(sib)
                                    && sib_st.layout.display.as_css() == "table-cell"
                                {
                                    has_next_cell = true;
                                    break;
                                }
                                next = doc.next_sibling(sib);
                            }
                            if has_next_cell {
                                stack.push(Step::EndTab);
                            }
                        }
                        let mut c = doc.last_child(node);
                        while let Some(ch) = c {
                            stack.push(Step::Visit(ch));
                            c = doc.prev_sibling(ch);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    // Assemble pieces with HTML rendered-text line-break & whitespace normalization.
    let mut out = String::new();
    let mut pending_break: usize = 0;
    let mut pending_space = false;
    let mut at_line_start = true;
    let mut has_content = false;

    for piece in pieces {
        match piece {
            InnerTextPiece::Break(n) => {
                if has_content {
                    pending_break = pending_break.max(n);
                    pending_space = false;
                }
            }
            InnerTextPiece::HardBreak => {
                if pending_break > 0 {
                    for _ in 0..pending_break {
                        out.push('\n');
                    }
                    pending_break = 0;
                }
                pending_space = false;
                out.push('\n');
                at_line_start = true;
                has_content = true;
            }
            InnerTextPiece::Tab => {
                if pending_break > 0 {
                    for _ in 0..pending_break {
                        out.push('\n');
                    }
                    pending_break = 0;
                }
                pending_space = false;
                out.push('\t');
                at_line_start = true;
                has_content = true;
            }
            InnerTextPiece::Preserved(s) => {
                if pending_break > 0 {
                    for _ in 0..pending_break {
                        out.push('\n');
                    }
                    pending_break = 0;
                } else if pending_space {
                    out.push(' ');
                    pending_space = false;
                }
                out.push_str(&s);
                at_line_start = s.ends_with('\n');
                has_content = true;
            }
            InnerTextPiece::Collapsible(s) => {
                let starts_ws = s.starts_with(' ');
                let ends_ws = s.ends_with(' ');
                let core = s.trim_matches(' ');
                if core.is_empty() {
                    if !at_line_start && pending_break == 0 {
                        pending_space = true;
                    }
                    continue;
                }
                if pending_break > 0 {
                    for _ in 0..pending_break {
                        out.push('\n');
                    }
                    pending_break = 0;
                } else if (pending_space || starts_ws) && !at_line_start {
                    out.push(' ');
                }
                out.push_str(core);
                at_line_start = false;
                pending_space = ends_ws;
                has_content = true;
            }
        }
    }
    out
}

//! The cascade (CSS Cascade 4, section 6; layers from CSS Cascade 5):
//! which declarations apply to each element and in what order, and the
//! walk over the document that turns them into computed styles.

use std::collections::HashMap;
use std::hash::Hasher;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

use feather_css as css;
use feather_dom::{Atom, Document, NodeId, NodeKind, QuirksMode, atom};

mod animate;

use crate::animation::Animations;
use crate::apply::{self, Adjust, Context};
use crate::calc::{LengthContext, SpecLen};
use crate::computed::{ComputedStyle, DEFAULT_FONT_SIZE};
use crate::hints;
use crate::interaction::{Dynamic, InteractionState};
use crate::media::{self, Viewport};
use crate::options::{MetricsCache, Options};
use crate::parse::{self, ParseContext};
use crate::properties::{
    ContentSpec, PropertyId, PropertyName, Shorthand, Spec, Wide, copy_longhand,
};
use crate::selector::{
    ElementTable, Key, MatchContext, Names, Pseudo, ScopeTarget, Sym, html_name, matches_complex,
    matches_host, matches_part, matches_slotted, next_in_subtree, next_in_tree,
};
use crate::sheet::{
    Block, CustomValue, Decl, DeclarationCounts, Origin, SheetReader, Stats, StyleSet,
};
use crate::styles::{Fx, FxMap, Interner, NO_STYLE, Parts, Styles};
use crate::values::*;
use crate::var::{self, OwnProperty, Resolver, VarMaps};

/// One of the page's style sheets, as [`compute`](crate::compute) takes
/// them: the parsed sheet and the `media` attribute of the `<link>` or
/// `<style>` element it came from.
#[derive(Clone, Copy, Debug)]
pub struct SheetRef<'a> {
    pub sheet: &'a css::Stylesheet,
    /// A media query list; the sheet is ignored when it does not match.
    pub media: Option<&'a str>,
    /// For a sheet brought in by `@import url(...) layer(name)`: the
    /// layer name, empty for a bare `layer` ([`Import::layer`]). The
    /// sheet's rules are then in that cascade layer.
    ///
    /// [`Import::layer`]: crate::Import::layer
    pub layer: Option<&'a str>,
    /// The address of the sheet, an absolute URL: what the `url()` values
    /// in it are relative to. They are stored resolved against it. `None`
    /// for a sheet without an address of its own (a `<style>` element):
    /// its `url()` values are resolved against
    /// [`Options::document_base`](crate::Options::document_base) if
    /// [`compute_with`](crate::compute_with) is given one, and kept as
    /// written otherwise.
    pub base: Option<&'a str>,
}

impl<'a> SheetRef<'a> {
    /// A sheet that applies whatever the medium.
    pub fn new(sheet: &'a css::Stylesheet) -> SheetRef<'a> {
        SheetRef {
            sheet,
            media: None,
            layer: None,
            base: None,
        }
    }

    /// A sheet that applies when `media` matches the viewport.
    pub fn with_media(sheet: &'a css::Stylesheet, media: Option<&'a str>) -> SheetRef<'a> {
        SheetRef {
            sheet,
            media,
            layer: None,
            base: None,
        }
    }

    /// The same sheet, fetched from `address` (an absolute URL): the
    /// `url()` values in it are resolved against that address, so that
    /// `url(img/a.png)` in `https://example.org/css/site.css` is stored as
    /// `https://example.org/css/img/a.png`. An address that is not an
    /// absolute URL counts as none.
    pub fn with_base(self, address: &'a str) -> SheetRef<'a> {
        SheetRef {
            base: Some(address),
            ..self
        }
    }

    /// The same sheet, with its rules in cascade layer `name`.
    pub fn in_layer(self, name: &'a str) -> SheetRef<'a> {
        SheetRef {
            layer: Some(name),
            ..self
        }
    }
}

impl<'a> From<&'a css::Stylesheet> for SheetRef<'a> {
    fn from(sheet: &'a css::Stylesheet) -> Self {
        SheetRef::new(sheet)
    }
}

/// The user-agent style sheet, parsed on first use.
pub(crate) fn ua_sheet() -> &'static css::Stylesheet {
    static SHEET: OnceLock<css::Stylesheet> = OnceLock::new();
    SHEET.get_or_init(|| css::parse_stylesheet(include_str!("ua.css")))
}

/// The user-agent rules for documents in quirks mode.
pub(crate) fn ua_quirks_sheet() -> &'static css::Stylesheet {
    static SHEET: OnceLock<css::Stylesheet> = OnceLock::new();
    SHEET.get_or_init(|| css::parse_stylesheet(include_str!("ua-quirks.css")))
}

// ----- cascade order -----

const ORIGIN_SHIFT: u32 = 58;
const CONTEXT_SHIFT: u32 = 48;
const CONTEXT_MASK: u64 = 0x3FF;
const ATTACHED_SHIFT: u32 = 47;
const LAYER_SHIFT: u32 = 31;
const LAYER_MASK: u64 = 0xFFFF;
const SPECIFICITY_MASK: u64 = 0x7FFF_FFFF;

/// The position of a rule's normal declarations in the cascade, as one
/// number: origin, encapsulation context, whether the declarations are
/// attached to the element (a `style` attribute), then layer, then
/// specificity. A higher number wins; source order breaks ties.
fn cascade_key(origin: Origin, attached: bool, layer: u32, specificity: u32) -> u64 {
    cascade_key_in(origin, 0, attached, layer, specificity)
}

/// Same as [`cascade_key`], with tree-of-trees encapsulation `depth`
/// (`0` = document tree, `1` = direct shadow tree, `2` = nested shadow tree, ...).
/// Per CSS Cascade 4 §6.1: outer context wins for normal declarations, inner
/// context wins for `!important` declarations.
fn cascade_key_in(
    origin: Origin,
    depth: u32,
    attached: bool,
    layer: u32,
    specificity: u32,
) -> u64 {
    let context = CONTEXT_MASK - u64::from(depth).min(CONTEXT_MASK);
    (origin as u64) << ORIGIN_SHIFT
        | context << CONTEXT_SHIFT
        | u64::from(attached) << ATTACHED_SHIFT
        | (u64::from(layer).min(LAYER_MASK)) << LAYER_SHIFT
        | (u64::from(specificity) & SPECIFICITY_MASK)
}

/// The same for a rule's `!important` declarations, among themselves:
/// user-agent declarations beat the author's, inner encapsulation contexts
/// beat outer ones (CSS Cascade 4 §6.1), and earlier layers beat later ones
/// (CSS Cascade 5 §6.4.3).
fn importance_key(key: u64) -> u64 {
    let user_agent = key >> ORIGIN_SHIFT == Origin::UserAgent as u64;
    let context = key >> CONTEXT_SHIFT & CONTEXT_MASK;
    let attached = key >> ATTACHED_SHIFT & 1;
    let layer = key >> LAYER_SHIFT & LAYER_MASK;
    u64::from(user_agent) << ORIGIN_SHIFT
        | (CONTEXT_MASK - context) << CONTEXT_SHIFT
        | attached << ATTACHED_SHIFT
        | (LAYER_MASK - layer) << LAYER_SHIFT
        | (key & SPECIFICITY_MASK)
}

/// A rule that applies to the element being styled.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct Matched {
    key: u64,
    /// The rule's number, which is its place in source order.
    rule: u32,
}

// ----- the rule index -----

/// Selectors filed by what the element they match must have: an id, a
/// class or a tag name. An element is tested only against the selectors
/// filed under its own id, classes and tag, and the few filed under
/// nothing.
struct RuleIndex {
    /// By `Sym`; the values are indices into `StyleSet::selectors`.
    by_id: Vec<Vec<u32>>,
    by_class: Vec<Vec<u32>>,
    by_tag: HashMap<Atom, Vec<u32>>,
    universal: Vec<u32>,
    /// Selectors targeting `:host` / `:host(S)` / `:host-context(S)`.
    host_rules: Vec<u32>,
    /// Selectors targeting `::slotted(S)`.
    slotted_rules: Vec<u32>,
    /// Selectors targeting `::part(name...)`.
    part_rules: Vec<u32>,
}

impl RuleIndex {
    fn empty() -> RuleIndex {
        RuleIndex {
            by_id: Vec::new(),
            by_class: Vec::new(),
            by_tag: HashMap::new(),
            universal: Vec::new(),
            host_rules: Vec::new(),
            slotted_rules: Vec::new(),
            part_rules: Vec::new(),
        }
    }

    fn build(set: &StyleSet, names: &Names) -> RuleIndex {
        Self::build_range(set, names, 0..set.selectors.len())
    }

    fn build_range(set: &StyleSet, names: &Names, range: std::ops::Range<usize>) -> RuleIndex {
        let mut index = RuleIndex {
            by_id: vec![Vec::new(); names.len()],
            by_class: vec![Vec::new(); names.len()],
            by_tag: HashMap::new(),
            universal: Vec::new(),
            host_rules: Vec::new(),
            slotted_rules: Vec::new(),
            part_rules: Vec::new(),
        };
        let mut keys: Vec<Key> = Vec::new();
        let slice = set.selectors.get(range.clone()).unwrap_or(&[]);
        for (offset, entry) in slice.iter().enumerate() {
            let Ok(number) = u32::try_from(range.start + offset) else {
                break;
            };
            match &entry.selector.target {
                ScopeTarget::Slotted(_) => {
                    index.slotted_rules.push(number);
                    continue;
                }
                ScopeTarget::Part { .. } => {
                    index.part_rules.push(number);
                    continue;
                }
                ScopeTarget::Normal => {}
            }
            if entry.selector.matches_shadow_host() {
                index.host_rules.push(number);
                if entry.selector.host_only() {
                    continue;
                }
            }
            keys.clear();
            entry.selector.keys(&mut keys);
            for (position, key) in keys.iter().enumerate() {
                if keys[..position].contains(key) {
                    continue;
                }
                match *key {
                    Key::Id(sym) => {
                        if let Some(list) = index.by_id.get_mut(sym as usize) {
                            list.push(number);
                        }
                    }
                    Key::Class(sym) => {
                        if let Some(list) = index.by_class.get_mut(sym as usize) {
                            list.push(number);
                        }
                    }
                    Key::Tag(name) => index.by_tag.entry(name).or_default().push(number),
                    Key::Universal => index.universal.push(number),
                }
            }
        }
        index
    }

    fn collect_candidates(
        &self,
        doc: &Document,
        table: &ElementTable,
        node: NodeId,
        out: &mut Vec<u32>,
    ) {
        let id = table.id(node);
        if id != 0
            && let Some(list) = self.by_id.get(id as usize)
        {
            out.extend_from_slice(list);
        }
        for &class in table.classes(node) {
            if let Some(list) = self.by_class.get(class as usize) {
                out.extend_from_slice(list);
            }
        }
        if let Some(name) = doc.element_name(node)
            && let Some(list) = self.by_tag.get(&name.local)
        {
            out.extend_from_slice(list);
        }
        out.extend_from_slice(&self.universal);
    }
}

/// Author rule index and scoping metadata for one tree scope (either the
/// document's light tree or one `ShadowRoot`).
struct TreeScope {
    index: RuleIndex,
    depth: u32,
    shadow_root: Option<NodeId>,
    shadow_host: Option<NodeId>,
}

/// Per-scope rule indices used only when the document contains at least one
/// shadow root.
struct ShadowScopes {
    ua_index: RuleIndex,
    /// Scope 0 is the document light tree; scopes `1..` correspond to shadow roots.
    scopes: Vec<TreeScope>,
    /// Maps a `ShadowRoot` `NodeId` to its index in `scopes`.
    by_root: HashMap<NodeId, usize>,
    /// Interned `"exportparts"` atom if present in the document.
    exportparts: Option<Atom>,
}

const MAX_SHADOW_HOPS: usize = 64;
const MAX_EXPORTED_PARTS: usize = 256;

fn shadow_depth(doc: &Document, sr: NodeId) -> u32 {
    let mut depth = 1u32;
    let mut cur = sr;
    let max_steps = doc.node_count().min(CONTEXT_MASK as usize);
    for _ in 0..max_steps {
        let Some(host) = doc.shadow_host(cur) else {
            break;
        };
        let root = doc.root_node(host);
        if !doc.is_shadow_root(root) {
            break;
        }
        depth = depth.saturating_add(1);
        cur = root;
    }
    depth.min(CONTEXT_MASK as u32)
}

fn read_shadow_styles(
    doc: &Document,
    sr: NodeId,
    set: &mut StyleSet,
    names: &mut Names,
    viewport: Viewport,
    document_base: Option<&str>,
) {
    set.set_base(document_base);
    let mut css_buf = String::new();
    let mut at = next_in_subtree(doc, sr, sr);
    while let Some(node) = at {
        if doc.is_html_element(node, atom::STYLE) {
            let media_ok = doc
                .attribute(node, atom::MEDIA)
                .is_none_or(|m| media::media_attribute_matches(m, &viewport));
            let type_ok = doc
                .attribute(node, atom::TYPE)
                .is_none_or(|ty| ty.is_empty() || ty.eq_ignore_ascii_case("text/css"));
            if media_ok && type_ok {
                css_buf.clear();
                for child in doc.children(node) {
                    if doc.kind(child) == NodeKind::Text
                        && let Some(text) = doc.text(child)
                    {
                        css_buf.push_str(text);
                    }
                }
                if !css_buf.is_empty() {
                    let parsed = css::parse_stylesheet(&css_buf);
                    let mut reader =
                        SheetReader::new(set, Some(doc), names, viewport, Origin::Author);
                    reader.read(&parsed);
                }
            }
        }
        at = next_in_subtree(doc, sr, node);
    }
}

/// Maps `exposed` part names from an inner shadow tree through a host's
/// `exportparts` attribute (CSS Shadow Parts §3).
fn forward_exportparts(exposed: &[Box<str>], attr: &str) -> Vec<Box<str>> {
    let mut out: Vec<Box<str>> = Vec::new();
    for entry in attr.split(',') {
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        let (inner, outer) = match entry.split_once(':') {
            Some((a, b)) => {
                let a = a.trim();
                let b = b.trim();
                if a.is_empty()
                    || b.is_empty()
                    || a.bytes().any(|c| c.is_ascii_whitespace())
                    || b.bytes().any(|c| c.is_ascii_whitespace())
                {
                    continue;
                }
                (a, b)
            }
            None => {
                if entry.bytes().any(|c| c.is_ascii_whitespace()) {
                    continue;
                }
                (entry, entry)
            }
        };
        if exposed.iter().any(|p| &**p == inner)
            && !out.iter().any(|p| &**p == outer)
            && out.len() < MAX_EXPORTED_PARTS
        {
            out.push(Box::from(outer));
        }
    }
    out
}

// ----- declarations per property -----

const PROPERTIES: usize = PropertyId::COUNT;

/// For each property, the declaration that wins so far.
struct Slots {
    /// Index into `StyleSet::decls` plus one; 0 for none.
    decl: [u32; PROPERTIES],
    /// Where in the list of matched rules the declaration's rule is.
    from: [u32; PROPERTIES],
    /// When the declaration was taken: later beats earlier, which is how
    /// a logical property and its physical counterpart are told apart.
    seq: [u32; PROPERTIES],
    touched: Vec<u8>,
    counter: u32,
}

impl Slots {
    fn new() -> Slots {
        Slots {
            decl: [0; PROPERTIES],
            from: [0; PROPERTIES],
            seq: [0; PROPERTIES],
            touched: Vec::with_capacity(PROPERTIES),
            counter: 0,
        }
    }

    fn reset(&mut self) {
        for &id in &self.touched {
            self.decl[id as usize] = 0;
        }
        self.touched.clear();
        self.counter = 0;
    }

    /// Takes `count` declarations starting at `start`, each replacing what
    /// its property had.
    fn take(&mut self, decls: &[Decl], start: u32, count: u32, position: u32) {
        let end = start.saturating_add(count);
        let Some(range) = decls.get(start as usize..end as usize) else {
            return;
        };
        for (offset, decl) in range.iter().enumerate() {
            let id = decl.id as usize;
            if self.decl[id] == 0 {
                self.touched.push(id as u8);
            }
            self.decl[id] = start + offset as u32 + 1;
            self.from[id] = position;
            self.counter += 1;
            self.seq[id] = self.counter;
        }
    }
}

/// The logical property that stands for physical property `id` in the
/// given direction, if there is one.
fn logical_for(id: PropertyId, mode: WritingMode, rtl: bool) -> Option<PropertyId> {
    PropertyId::ALL
        .iter()
        .copied()
        .find(|logical| logical.physical_in(mode, rtl) == Some(id))
}

/// Whether property `id` applies to the pseudo-element: CSS 2.1 sections
/// 5.12.1 (`::first-line`) and 5.12.2 (`::first-letter`), CSS Lists 3
/// section 3.1.1 (`::marker`). Declarations of other properties in rules
/// for the pseudo-element are ignored.
fn applies_to(pseudo: Pseudo, id: PropertyId) -> bool {
    use PropertyId as P;
    // "font properties", with `line-height`, which `font` sets.
    let font = matches!(
        id,
        P::FontFamily
            | P::FontSize
            | P::FontWeight
            | P::FontStyle
            | P::FontVariantCaps
            | P::FontStretch
            | P::LineHeight
    );
    // "font properties, color property, background properties,
    // 'word-spacing', 'letter-spacing', 'text-decoration',
    // 'vertical-align', 'text-transform', 'line-height'".
    let first_line = font
        || matches!(
            id,
            P::Color
                | P::BackgroundColor
                | P::BackgroundImage
                | P::BackgroundRepeat
                | P::BackgroundAttachment
                | P::BackgroundPosition
                | P::BackgroundSize
                | P::BackgroundOrigin
                | P::BackgroundClip
                | P::WordSpacing
                | P::LetterSpacing
                | P::TextDecorationLine
                | P::TextDecorationStyle
                | P::TextDecorationColor
                | P::VerticalAlign
                | P::TextTransform
        );
    match pseudo {
        Pseudo::None | Pseudo::Before | Pseudo::After => true,
        Pseudo::FirstLine => first_line,
        // The same and "'float', ... margin properties, padding
        // properties, border properties".
        Pseudo::FirstLetter => {
            first_line
                || matches!(
                    id,
                    P::Float
                        | P::MarginTop
                        | P::MarginRight
                        | P::MarginBottom
                        | P::MarginLeft
                        | P::PaddingTop
                        | P::PaddingRight
                        | P::PaddingBottom
                        | P::PaddingLeft
                        | P::BorderTopWidth
                        | P::BorderRightWidth
                        | P::BorderBottomWidth
                        | P::BorderLeftWidth
                        | P::BorderTopStyle
                        | P::BorderRightStyle
                        | P::BorderBottomStyle
                        | P::BorderLeftStyle
                        | P::BorderTopColor
                        | P::BorderRightColor
                        | P::BorderBottomColor
                        | P::BorderLeftColor
                        | P::BorderTopLeftRadius
                        | P::BorderTopRightRadius
                        | P::BorderBottomRightRadius
                        | P::BorderBottomLeftRadius
                )
        }
        // The inherited properties that apply to text, and `content`,
        // `direction` and `unicode-bidi`.
        Pseudo::Marker => {
            font || matches!(
                id,
                P::Color
                    | P::TextTransform
                    | P::LetterSpacing
                    | P::WordSpacing
                    | P::WhiteSpace
                    | P::Direction
                    | P::UnicodeBidi
                    | P::Content
            )
        }
    }
}

/// The key of a pseudo-element's style in the table of [`Styles`].
pub(crate) fn pseudo_key(node: NodeId, pseudo: Pseudo) -> u64 {
    u64::from(node.get()) << 3 | pseudo as u64
}

/// True if a declared value has a length in `ex` or `ch` in it.
fn uses_font_metrics(spec: &Spec) -> bool {
    match spec {
        Spec::Len(length) => length.uses_font_metrics(),
        Spec::Pair(pair) => pair.0.uses_font_metrics() || pair.1.uses_font_metrics(),
        Spec::Rect(edges) => edges.iter().flatten().any(SpecLen::uses_font_metrics),
        Spec::BgSize(size) => size.uses_font_metrics(),
        Spec::Gradient(grad) => grad.uses_font_metrics(),
        Spec::BoxShadows(shadows) => shadows.iter().any(|s| s.uses_font_metrics()),
        Spec::Transforms(ops) => ops.iter().any(|op| op.uses_font_metrics()),
        Spec::Filters(ops) => ops.iter().any(|op| op.uses_font_metrics()),
        Spec::ClipPath(shape) => shape.uses_font_metrics(),
        Spec::GridTracks(template) => template.uses_font_metrics(),
        Spec::GridAutoTracks(tracks) => tracks.iter().any(|t| t.uses_font_metrics()),
        _ => false,
    }
}

/// The declared value with its `ex` and `ch` lengths in pixels.
fn with_font_metrics(spec: &Spec, ex: f32, ch: f32) -> Spec {
    match spec {
        Spec::Len(length) => Spec::Len(length.with_font_metrics(ex, ch)),
        Spec::Pair(pair) => Spec::Pair(Box::new((
            pair.0.with_font_metrics(ex, ch),
            pair.1.with_font_metrics(ex, ch),
        ))),
        Spec::Rect(edges) => {
            let [top, right, bottom, left] = &**edges;
            let edge = |length: &Option<SpecLen>| {
                length
                    .as_ref()
                    .map(|length| length.with_font_metrics(ex, ch))
            };
            Spec::Rect(Box::new([edge(top), edge(right), edge(bottom), edge(left)]))
        }
        Spec::BgSize(size) => Spec::BgSize(Box::new(size.with_font_metrics(ex, ch))),
        Spec::Gradient(grad) => Spec::Gradient(std::sync::Arc::new(grad.with_font_metrics(ex, ch))),
        Spec::BoxShadows(shadows) => Spec::BoxShadows(
            shadows
                .iter()
                .map(|s| s.with_font_metrics(ex, ch))
                .collect::<Vec<_>>()
                .into(),
        ),
        Spec::Transforms(ops) => Spec::Transforms(
            ops.iter()
                .map(|op| op.with_font_metrics(ex, ch))
                .collect::<Vec<_>>()
                .into(),
        ),
        Spec::Filters(ops) => Spec::Filters(
            ops.iter()
                .map(|op| op.with_font_metrics(ex, ch))
                .collect::<Vec<_>>()
                .into(),
        ),
        Spec::ClipPath(shape) => Spec::ClipPath(Box::new(shape.with_font_metrics(ex, ch))),
        Spec::GridTracks(template) => {
            Spec::GridTracks(std::sync::Arc::new(template.with_font_metrics(ex, ch)))
        }
        Spec::GridAutoTracks(tracks) => Spec::GridAutoTracks(
            tracks
                .iter()
                .map(|t| t.with_font_metrics(ex, ch))
                .collect::<Vec<_>>()
                .into(),
        ),
        other => other.clone(),
    }
}

/// A style already computed for the same parent style and the same rules.
struct Shared {
    parent: u32,
    flags: u8,
    matched: Box<[Matched]>,
    style: u32,
}

type Resolved = Option<Rc<[(PropertyId, Spec)]>>;

struct Engine<'a> {
    doc: &'a Document,
    viewport: Viewport,
    /// What `ex` and `ch` are in each font.
    metrics: MetricsCache<'a>,
    /// What `font-size: medium` is in a monospace font.
    monospace_font_size: f32,
    /// The document's base address, as a number of `StyleSet::base`.
    document_base: u32,
    names: Names,
    table: ElementTable,
    set: StyleSet,
    index: RuleIndex,
    /// Per-scope rule indices when the document has shadow roots; `None` on
    /// shadow-free documents so the fast path pays zero overhead.
    shadows: Option<ShadowScopes>,
    interner: Interner,
    initial: ComputedStyle,
    vars: VarMaps,
    root_font_size: f32,
    /// The rule `th { text-align: center }`, which applies only below a
    /// parent whose `text-align` is the initial value.
    th_center: u32,
    by_node: Vec<u32>,
    pseudos: Vec<(u64, u32)>,
    /// By style number: the style of a text node inside such an element.
    text_styles: Vec<u32>,
    /// `style` attribute text to its rule.
    inline_rules: HashMap<Box<str>, u32>,
    /// Presentational attributes to their rule.
    hint_rules: HashMap<Box<str>, u32>,
    shared: FxMap<u64, Vec<Shared>>,
    /// Declarations with `var()`, substituted and parsed, by the
    /// declaration's value and the custom property map.
    resolved: FxMap<(u32, u32), Resolved>,
    /// The style being computed read an attribute through `attr()`, so it
    /// is this element's alone.
    attr_used: bool,
    // Scratch space, kept to avoid allocating per element.
    slots: Slots,
    /// The writing mode of the element being styled, for `revert`.
    mode: WritingMode,
    candidates: Vec<u32>,
    matched: [Vec<Matched>; Pseudo::COUNT],
    important_order: Vec<(u64, u32)>,
    customs: Vec<(Sym, u32, u32)>,
    hint_key: String,
    hint_out: Vec<(PropertyId, Spec)>,
    /// The user's state, resolved against the document once.
    dynamic: Option<Dynamic<'a>>,
    /// The host's timeline, taken for the pass ([`crate::compute_animated`]).
    anim: Option<Animations>,
    /// The element being styled: its sampled CSS animations, the
    /// properties they set, whether it is in a `display: none` subtree,
    /// and whether animations had a say in its style (which then is not
    /// shared with other elements).
    effects: Vec<animate::Effect>,
    animated_props: Vec<PropertyId>,
    anim_hidden: bool,
    animated: bool,
}

/// The viewport with sizes that are finite and not negative.
fn usable(viewport: &Viewport) -> Viewport {
    Viewport {
        width: clean(viewport.width).max(0.0),
        height: clean(viewport.height).max(0.0),
        scripting: viewport.scripting,
        media_type: viewport.media_type,
        features: viewport.features,
    }
}

/// Whether a media query list holds for the viewport, as it is decided
/// for [`SheetRef::media`].
pub(crate) fn media_matches(query: &str, viewport: &Viewport) -> bool {
    media::media_attribute_matches(query, &usable(viewport))
}

/// Computes the style of every element and text node of `doc`, with the
/// user's hover, press, focus and form state when `state` is given.
pub(crate) fn run<'a>(
    doc: &'a Document,
    sheets: &[SheetRef<'_>],
    viewport: &Viewport,
    options: &Options<'a>,
    state: Option<&InteractionState<'a>>,
    animations: Option<&mut Animations>,
) -> Styles {
    let viewport = usable(viewport);
    let monospace_font_size =
        if options.monospace_font_size.is_finite() && options.monospace_font_size > 0.0 {
            clean(options.monospace_font_size)
        } else {
            DEFAULT_FONT_SIZE
        };
    let mut names = Names::new();
    let table = ElementTable::build(doc, &mut names);
    let mut set = StyleSet::new();
    // `:link { color: LinkText }` in the user-agent sheet is where the
    // `link` attribute of `body` takes effect.
    set.link_colors = hints::link_colors(doc);
    {
        let mut reader =
            SheetReader::new(&mut set, Some(doc), &mut names, viewport, Origin::UserAgent);
        reader.read(ua_sheet());
        if doc.quirks_mode() == QuirksMode::Quirks {
            reader.read(ua_quirks_sheet());
        }
    }
    let ua_end = set.selectors.len();
    let th_center = {
        let mut block = Block::default();
        block.normal.push(Decl {
            id: PropertyId::TextAlign,
            value: Spec::Kw(TextAlign::Center as u8),
        });
        set.push_rule(&mut block, Origin::UserAgent, 0, false)
    };
    // The statistics describe the page's own style sheets.
    set.stats = Stats::default();
    // The quirks are for the page's declarations, not the user agent's.
    set.quirks = doc.quirks_mode() == QuirksMode::Quirks;
    for sheet in sheets {
        if let Some(media) = sheet.media
            && !media::media_attribute_matches(media, &viewport)
        {
            set.stats.inactive_blocks += 1;
            continue;
        }
        let base_layer = sheet.layer.map_or(0, |name| set.import_layer(name));
        set.set_base(sheet.base.or(options.document_base));
        let mut reader =
            SheetReader::new(&mut set, Some(doc), &mut names, viewport, Origin::Author);
        reader.base_layer = base_layer;
        reader.read(sheet.sheet);
    }
    let doc_end = set.selectors.len();
    let shadow_ranges: Vec<(NodeId, std::ops::Range<usize>)> = if table.shadow_roots.is_empty() {
        Vec::new()
    } else {
        let mut ranges = Vec::with_capacity(table.shadow_roots.len());
        for &sr in &table.shadow_roots {
            let start = set.selectors.len();
            read_shadow_styles(doc, sr, &mut set, &mut names, viewport, options.document_base);
            let end = set.selectors.len();
            ranges.push((sr, start..end));
        }
        ranges
    };
    // From here on come the `style` attributes.
    let document_base = set.set_base(options.document_base);
    set.finish();
    let (index, shadows) = if shadow_ranges.is_empty() {
        (RuleIndex::build(&set, &names), None)
    } else {
        let ua_index = RuleIndex::build_range(&set, &names, 0..ua_end);
        let mut scopes = Vec::with_capacity(shadow_ranges.len() + 1);
        scopes.push(TreeScope {
            index: RuleIndex::build_range(&set, &names, ua_end..doc_end),
            depth: 0,
            shadow_root: None,
            shadow_host: None,
        });
        let mut by_root = HashMap::with_capacity(shadow_ranges.len());
        for (sr, range) in shadow_ranges {
            let idx = scopes.len();
            scopes.push(TreeScope {
                index: RuleIndex::build_range(&set, &names, range),
                depth: shadow_depth(doc, sr),
                shadow_root: Some(sr),
                shadow_host: doc.shadow_host(sr),
            });
            by_root.insert(sr, idx);
        }
        let exportparts = doc.lookup_atom("exportparts");
        (
            RuleIndex::empty(),
            Some(ShadowScopes {
                ua_index,
                scopes,
                by_root,
                exportparts,
            }),
        )
    };
    let interner = Interner::new();
    let initial = interner.styles[0].clone();
    let mut engine = Engine {
        doc,
        viewport,
        metrics: MetricsCache::new(options.font_metrics),
        monospace_font_size,
        document_base,
        names,
        table,
        set,
        index,
        shadows,
        interner,
        initial,
        vars: VarMaps::new(),
        root_font_size: DEFAULT_FONT_SIZE,
        th_center,
        by_node: vec![NO_STYLE; doc.node_count() + 1],
        pseudos: Vec::new(),
        text_styles: Vec::new(),
        inline_rules: HashMap::new(),
        hint_rules: HashMap::new(),
        shared: FxMap::default(),
        resolved: FxMap::default(),
        attr_used: false,
        slots: Slots::new(),
        mode: WritingMode::HorizontalTb,
        candidates: Vec::new(),
        matched: Default::default(),
        important_order: Vec::new(),
        customs: Vec::new(),
        hint_key: String::new(),
        hint_out: Vec::new(),
        dynamic: state.map(|state| Dynamic::new(doc, state)),
        anim: None,
        effects: Vec::new(),
        animated_props: Vec::new(),
        anim_hidden: false,
        animated: false,
    };
    let mut animations = animations;
    engine.anim = animations.as_deref_mut().map(animate::begin);
    engine.walk();
    if let (Some(taken), Some(target)) = (engine.anim.take(), animations) {
        animate::end(taken, target);
    }
    let state_used = engine.dynamic.as_ref().map_or(0, Dynamic::used);
    Styles::new(Parts {
        by_node: engine.by_node,
        interner: engine.interner,
        pseudos: engine.pseudos,
        vars: engine.vars,
        var_names: engine.set.custom_names,
        arena: engine.set.arena,
        stats: engine.set.stats,
        viewport,
        root_font_size: engine.root_font_size,
        state_used,
    })
}

/// Counts the declarations of every block of the sheets, whatever its
/// `@media` or `@supports` condition, and of the document's `style`
/// attributes.
pub(crate) fn census(doc: Option<&Document>, sheets: &[SheetRef<'_>]) -> DeclarationCounts {
    let mut set = StyleSet::new();
    // A quirks-mode document takes values a standards-mode one drops.
    set.quirks = doc.is_some_and(|doc| doc.quirks_mode() == QuirksMode::Quirks);
    let mut names = Names::new();
    for sheet in sheets {
        let mut reader = SheetReader::new(
            &mut set,
            None,
            &mut names,
            Viewport::default(),
            Origin::Author,
        );
        reader.all_blocks = true;
        reader.read(sheet.sheet);
    }
    if let Some(doc) = doc {
        let mut next = Some(doc.root());
        while let Some(node) = next {
            if doc.kind(node) == NodeKind::Element
                && let Some(text) = doc.attribute(node, atom::STYLE)
            {
                set.inline_style(text);
            }
            next = next_in_tree(doc, node);
        }
    }
    set.stats.declarations
}

impl Engine<'_> {
    fn style_id(&self, node: NodeId) -> Option<u32> {
        self.by_node
            .get(node.get() as usize)
            .copied()
            .filter(|id| *id != NO_STYLE)
    }

    fn set_style(&mut self, node: NodeId, id: u32) {
        if let Some(slot) = self.by_node.get_mut(node.get() as usize) {
            *slot = id;
        }
    }

    /// Document order (or flat-tree order when shadow roots are present), so
    /// that a node's parent always has its style.
    fn walk(&mut self) {
        if self.shadows.is_none() {
            let doc = self.doc;
            let mut next = Some(doc.root());
            while let Some(node) = next {
                match doc.kind(node) {
                    NodeKind::Element => self.element(node),
                    NodeKind::Text => self.text(node),
                    _ => {}
                }
                next = next_in_tree(doc, node);
            }
            return;
        }
        self.walk_flat_tree();
    }

    fn walk_flat_tree(&mut self) {
        let doc = self.doc;
        let slots = doc.node_count() + 1;
        let mut visited = vec![false; slots];
        let mut stack: Vec<NodeId> = Vec::with_capacity(64);
        stack.push(doc.root());
        let mut children_buf: Vec<NodeId> = Vec::new();
        while let Some(node) = stack.pop() {
            let slot = node.get() as usize;
            if slot >= slots || visited[slot] {
                continue;
            }
            visited[slot] = true;
            match doc.kind(node) {
                NodeKind::Element => self.element(node),
                NodeKind::Text => self.text(node),
                _ => {}
            }
            children_buf.clear();
            if let Some(sr) = doc.shadow_root(node) {
                children_buf.extend(doc.children(sr));
            } else if doc.is_slot(node) && doc.is_in_shadow_tree(node) {
                children_buf.extend(doc.flat_tree_children(node));
            } else {
                children_buf.extend(doc.children(node));
            }
            for &child in children_buf.iter().rev() {
                let cslot = child.get() as usize;
                if cslot < slots && !visited[cslot] {
                    stack.push(child);
                }
            }
        }
    }

    fn text(&mut self, node: NodeId) {
        let parent = if self.shadows.is_some() {
            self.doc.flat_tree_parent(node)
        } else {
            self.doc.parent(node)
        };
        let parent_id = parent
            .and_then(|parent| self.style_id(parent))
            .unwrap_or(0);
        let slot = parent_id as usize;
        let known = self.text_styles.get(slot).copied().unwrap_or(NO_STYLE);
        let id = if known != NO_STYLE {
            known
        } else {
            let Some(parent) = self.interner.styles.get(slot).cloned() else {
                return;
            };
            let id = self
                .interner
                .intern(ComputedStyle::inherit_from(&parent), &parent);
            if self.text_styles.len() <= slot {
                self.text_styles.resize(slot + 1, NO_STYLE);
            }
            self.text_styles[slot] = id;
            id
        };
        self.set_style(node, id);
        self.set.stats.text_nodes += 1;
    }

    fn element(&mut self, node: NodeId) {
        let doc = self.doc;
        let parent = if self.shadows.is_some() {
            doc.flat_tree_parent(node)
        } else {
            doc.parent(node)
        };
        // The root element is the one whose parent is not an element.
        let root = !parent.is_some_and(|parent| doc.kind(parent) == NodeKind::Element);
        let parent_id = parent.and_then(|parent| self.style_id(parent)).unwrap_or(0);
        self.collect(node, parent_id);
        let matched = std::mem::take(&mut self.matched[0]);
        let id = self.style_for(node, &matched, parent_id, root, Pseudo::None);
        self.matched[0] = matched;
        self.set_style(node, id);
        self.set.stats.elements += 1;
        for kind in [Pseudo::Before, Pseudo::After] {
            let which = kind as usize;
            if self.matched[which].is_empty() {
                continue;
            }
            let matched = std::mem::take(&mut self.matched[which]);
            let pseudo = self.style_for(node, &matched, id, false, kind);
            self.matched[which] = matched;
            let generates = self
                .interner
                .styles
                .get(pseudo as usize)
                .is_some_and(|style| {
                    matches!(style.paint.content, Content::Items(_))
                        && style.layout.display != Display::None
                });
            if generates {
                self.pseudos.push((pseudo_key(node, kind), pseudo));
                self.set.stats.pseudo_elements += 1;
            }
        }
        // The first line inherits from the element, the first letter from
        // the first line: it is inside it.
        let mut first_line = id;
        for kind in [Pseudo::FirstLine, Pseudo::FirstLetter, Pseudo::Marker] {
            let which = kind as usize;
            if self.matched[which].is_empty() {
                continue;
            }
            // Only list items have markers.
            if kind == Pseudo::Marker
                && self
                    .interner
                    .styles
                    .get(id as usize)
                    .is_none_or(|style| style.layout.display != Display::ListItem)
            {
                continue;
            }
            let parent = if kind == Pseudo::FirstLetter {
                first_line
            } else {
                id
            };
            let matched = std::mem::take(&mut self.matched[which]);
            let pseudo = self.style_for(node, &matched, parent, false, kind);
            self.matched[which] = matched;
            self.pseudos.push((pseudo_key(node, kind), pseudo));
            match kind {
                Pseudo::FirstLine => {
                    first_line = pseudo;
                    self.set.stats.first_line_styles += 1;
                }
                Pseudo::FirstLetter => self.set.stats.first_letter_styles += 1,
                _ => self.set.stats.marker_styles += 1,
            }
        }
    }

    /// Fills `self.matched` with the rules that apply to `node` (its own
    /// and those of each of its pseudo-elements), lowest priority first.
    fn collect(&mut self, node: NodeId, parent_id: u32) {
        let doc = self.doc;
        for list in &mut self.matched {
            list.clear();
        }
        let mut node_depth = 0u32;
        if let Some(shadows) = &self.shadows {
            let node_root = doc.root_node(node);
            let node_scope_idx = shadows.by_root.get(&node_root).copied().unwrap_or(0);
            let node_scope = &shadows.scopes[node_scope_idx];
            node_depth = node_scope.depth;

            let mut cx = MatchContext::new(doc, &self.names, Some(&self.table));
            cx.dynamic = self.dynamic.as_ref();
            let mut tested = 0u64;
            let mut hits = 0u64;

            // 1. User-agent rules (shared across all tree scopes).
            self.candidates.clear();
            shadows
                .ua_index
                .collect_candidates(doc, &self.table, node, &mut self.candidates);
            tested += self.candidates.len() as u64;
            for &candidate in &self.candidates {
                let Some(entry) = self.set.selectors.get(candidate as usize) else {
                    continue;
                };
                if !matches_complex(&entry.selector, node, &mut cx) {
                    continue;
                }
                let Some(rule) = self.set.rules.get(entry.rule as usize) else {
                    continue;
                };
                hits += 1;
                let which = entry.selector.pseudo as usize;
                self.matched[which].push(Matched {
                    key: cascade_key_in(
                        rule.origin,
                        0,
                        false,
                        rule.layer,
                        entry.selector.specificity,
                    ),
                    rule: entry.rule,
                });
            }

            // 2. Author rules from the element's own tree scope.
            self.candidates.clear();
            node_scope
                .index
                .collect_candidates(doc, &self.table, node, &mut self.candidates);
            tested += self.candidates.len() as u64;
            cx.shadow_root = node_scope.shadow_root;
            cx.shadow_host = node_scope.shadow_host;
            for &candidate in &self.candidates {
                let Some(entry) = self.set.selectors.get(candidate as usize) else {
                    continue;
                };
                if !matches_complex(&entry.selector, node, &mut cx) {
                    continue;
                }
                let Some(rule) = self.set.rules.get(entry.rule as usize) else {
                    continue;
                };
                hits += 1;
                let which = entry.selector.pseudo as usize;
                self.matched[which].push(Matched {
                    key: cascade_key_in(
                        rule.origin,
                        node_depth,
                        false,
                        rule.layer,
                        entry.selector.specificity,
                    ),
                    rule: entry.rule,
                });
            }
            cx.shadow_root = None;
            cx.shadow_host = None;

            // 3. `:host` / `:host(S)` / `:host-context(S)` rules from this element's shadow root.
            if let Some(sr) = doc.shadow_root(node)
                && let Some(&sr_idx) = shadows.by_root.get(&sr)
            {
                let sr_scope = &shadows.scopes[sr_idx];
                tested += sr_scope.index.host_rules.len() as u64;
                for &candidate in &sr_scope.index.host_rules {
                    let Some(entry) = self.set.selectors.get(candidate as usize) else {
                        continue;
                    };
                    if !matches_host(&entry.selector, node, sr, &mut cx) {
                        continue;
                    }
                    let Some(rule) = self.set.rules.get(entry.rule as usize) else {
                        continue;
                    };
                    hits += 1;
                    let which = entry.selector.pseudo as usize;
                    self.matched[which].push(Matched {
                        key: cascade_key_in(
                            rule.origin,
                            sr_scope.depth,
                            false,
                            rule.layer,
                            entry.selector.specificity,
                        ),
                        rule: entry.rule,
                    });
                }
            }

            // 4. `::slotted(S)` rules from shadow roots owning slots this element is assigned to.
            let mut slottable = node;
            for _ in 0..MAX_SHADOW_HOPS {
                let Some(slot) = doc.find_slot(slottable, false) else {
                    break;
                };
                let sr = doc.root_node(slot);
                if let Some(&sr_idx) = shadows.by_root.get(&sr) {
                    let sr_scope = &shadows.scopes[sr_idx];
                    tested += sr_scope.index.slotted_rules.len() as u64;
                    for &candidate in &sr_scope.index.slotted_rules {
                        let Some(entry) = self.set.selectors.get(candidate as usize) else {
                            continue;
                        };
                        if !matches_slotted(
                            &entry.selector,
                            node,
                            slot,
                            sr,
                            sr_scope.shadow_host,
                            &mut cx,
                        ) {
                            continue;
                        }
                        let Some(rule) = self.set.rules.get(entry.rule as usize) else {
                            continue;
                        };
                        hits += 1;
                        let which = entry.selector.pseudo as usize;
                        self.matched[which].push(Matched {
                            key: cascade_key_in(
                                rule.origin,
                                sr_scope.depth,
                                false,
                                rule.layer,
                                entry.selector.specificity,
                            ),
                            rule: entry.rule,
                        });
                    }
                }
                slottable = slot;
            }

            // 5. `::part(name...)` rules from enclosing tree scopes (with `exportparts`).
            if node_depth > 0
                && let Some(part_attr) = doc.attribute(node, atom::PART)
            {
                let mut exposed: Vec<Box<str>> = part_attr
                    .split_ascii_whitespace()
                    .take(MAX_EXPORTED_PARTS)
                    .map(Box::from)
                    .collect();
                let mut cur_sr = node_root;
                for _ in 0..MAX_SHADOW_HOPS {
                    if exposed.is_empty() {
                        break;
                    }
                    let Some(host) = doc.shadow_host(cur_sr) else {
                        break;
                    };
                    let outer_root = doc.root_node(host);
                    let outer_idx = shadows.by_root.get(&outer_root).copied().unwrap_or(0);
                    let outer_scope = &shadows.scopes[outer_idx];
                    if !outer_scope.index.part_rules.is_empty() {
                        tested += outer_scope.index.part_rules.len() as u64;
                        for &candidate in &outer_scope.index.part_rules {
                            let Some(entry) = self.set.selectors.get(candidate as usize) else {
                                continue;
                            };
                            if !matches_part(
                                &entry.selector,
                                node,
                                host,
                                &exposed,
                                outer_scope.shadow_root,
                                outer_scope.shadow_host,
                                &mut cx,
                            ) {
                                continue;
                            }
                            let Some(rule) = self.set.rules.get(entry.rule as usize) else {
                                continue;
                            };
                            hits += 1;
                            let which = entry.selector.pseudo as usize;
                            self.matched[which].push(Matched {
                                key: cascade_key_in(
                                    rule.origin,
                                    outer_scope.depth,
                                    false,
                                    rule.layer,
                                    entry.selector.specificity,
                                ),
                                rule: entry.rule,
                            });
                        }
                    }
                    if !doc.is_shadow_root(outer_root) {
                        break;
                    }
                    let Some(ep_atom) = shadows.exportparts else {
                        break;
                    };
                    let Some(ep_val) = doc.attribute(host, ep_atom) else {
                        break;
                    };
                    exposed = forward_exportparts(&exposed, ep_val);
                    cur_sr = outer_root;
                }
            }

            self.set.stats.selectors_tested += tested;
            self.set.stats.selectors_matched += hits;
        } else {
            self.candidates.clear();
            self.index
                .collect_candidates(doc, &self.table, node, &mut self.candidates);

            let mut cx = MatchContext::new(doc, &self.names, Some(&self.table));
            cx.dynamic = self.dynamic.as_ref();
            let mut hits = 0u64;
            for &candidate in &self.candidates {
                let Some(entry) = self.set.selectors.get(candidate as usize) else {
                    continue;
                };
                if !matches_complex(&entry.selector, node, &mut cx) {
                    continue;
                }
                let Some(rule) = self.set.rules.get(entry.rule as usize) else {
                    continue;
                };
                hits += 1;
                let which = entry.selector.pseudo as usize;
                self.matched[which].push(Matched {
                    key: cascade_key(rule.origin, false, rule.layer, entry.selector.specificity),
                    rule: entry.rule,
                });
            }
            self.set.stats.selectors_tested += self.candidates.len() as u64;
            self.set.stats.selectors_matched += hits;
        }

        if let Some(tag) = html_name(doc, node) {
            if tag == atom::TH
                && self
                    .interner
                    .styles
                    .get(parent_id as usize)
                    .is_some_and(|parent| parent.text.text_align == TextAlign::Start)
            {
                self.matched[0].push(Matched {
                    key: cascade_key(Origin::UserAgent, false, 0, 1),
                    rule: self.th_center,
                });
            }
            self.hint_key.clear();
            self.hint_out.clear();
            hints::collect(
                doc,
                node,
                tag,
                self.set.base(self.document_base),
                &mut self.hint_key,
                &mut self.hint_out,
            );
            if !self.hint_out.is_empty() {
                let rule = match self.hint_rules.get(self.hint_key.as_str()) {
                    Some(&rule) => rule,
                    None => {
                        let mut block = Block::default();
                        block.normal.extend(
                            self.hint_out
                                .drain(..)
                                .map(|(id, value)| Decl { id, value }),
                        );
                        let rule =
                            self.set
                                .push_rule(&mut block, Origin::PresentationalHint, 0, false);
                        self.hint_rules.insert(self.hint_key.as_str().into(), rule);
                        rule
                    }
                };
                self.matched[0].push(Matched {
                    key: cascade_key_in(Origin::PresentationalHint, node_depth, false, 0, 0),
                    rule,
                });
            }
        }

        if let Some(text) = doc.attribute(node, atom::STYLE)
            && !text.is_empty()
        {
            let rule = match self.inline_rules.get(text) {
                Some(&rule) => rule,
                None => {
                    let rule = self.set.inline_style(text);
                    self.inline_rules.insert(text.into(), rule);
                    rule
                }
            };
            let empty = self.set.rules.get(rule as usize).is_none_or(|rule| {
                rule.normal == 0 && rule.important == 0 && rule.custom_count == 0
            });
            if !empty {
                self.matched[0].push(Matched {
                    key: cascade_key_in(Origin::Author, node_depth, true, 0, 0),
                    rule,
                });
            }
        }

        for list in &mut self.matched {
            list.sort_unstable();
            // A rule reached through two of its selectors with the same
            // specificity, or filed under two keys.
            list.dedup();
        }
    }

    /// The number of the style that `matched` gives an element (or one of
    /// its pseudo-elements) whose parent has style `parent_id`.
    fn style_for(
        &mut self,
        node: NodeId,
        matched: &[Matched],
        parent_id: u32,
        root: bool,
        pseudo: Pseudo,
    ) -> u32 {
        let flags = u8::from(root) | (pseudo as u8) << 1;
        let mut hasher = Fx::default();
        hasher.write_u32(parent_id);
        hasher.write_u8(flags);
        for entry in matched {
            hasher.write_u64(entry.key);
            hasher.write_u32(entry.rule);
        }
        let hash = hasher.finish();
        if let Some(bucket) = self.shared.get(&hash) {
            let hit = bucket
                .iter()
                .find(|entry| {
                    entry.parent == parent_id && entry.flags == flags && *entry.matched == *matched
                })
                .map(|entry| entry.style);
            if let Some(style) = hit {
                // A style with animations is the element's own.
                let animated = self.anim.is_some()
                    && self
                        .interner
                        .styles
                        .get(style as usize)
                        .is_some_and(|shared| self.wants_animation(node, pseudo, shared));
                if !animated {
                    self.set.stats.shared_from_cache += 1;
                    return style;
                }
            }
        }
        let Some(parent) = self.interner.styles.get(parent_id as usize).cloned() else {
            return 0;
        };
        self.attr_used = false;
        self.animated = false;
        let style = self.cascade(node, matched, &parent, root, pseudo);
        let id = self.interner.intern(style, &parent);
        if !self.attr_used && !self.animated {
            self.shared.entry(hash).or_default().push(Shared {
                parent: parent_id,
                flags,
                matched: matched.into(),
                style: id,
            });
        }
        id
    }

    /// Runs the cascade over `matched` and computes the resulting style.
    fn cascade(
        &mut self,
        node: NodeId,
        matched: &[Matched],
        parent: &ComputedStyle,
        root: bool,
        pseudo: Pseudo,
    ) -> ComputedStyle {
        use PropertyId as P;
        // Normal declarations, lowest priority first: each overwrites.
        self.slots.reset();
        let mut has_important = false;
        let mut has_custom = false;
        for (position, entry) in matched.iter().enumerate() {
            let Some(rule) = self.set.rules.get(entry.rule as usize) else {
                continue;
            };
            self.slots
                .take(&self.set.decls, rule.decls, rule.normal, position as u32);
            has_important |= rule.important > 0 || rule.important_customs;
            has_custom |= rule.custom_count > 0;
        }
        // Then the important ones, in their own order.
        self.important_order.clear();
        if has_important {
            for (position, entry) in matched.iter().enumerate() {
                if self
                    .set
                    .rules
                    .get(entry.rule as usize)
                    .is_some_and(|rule| rule.important > 0 || rule.important_customs)
                {
                    self.important_order
                        .push((importance_key(entry.key), position as u32));
                }
            }
            self.important_order.sort_unstable();
            for &(_, position) in &self.important_order {
                let Some(rule) = matched
                    .get(position as usize)
                    .and_then(|entry| self.set.rules.get(entry.rule as usize))
                else {
                    continue;
                };
                self.slots.take(
                    &self.set.decls,
                    rule.decls.saturating_add(rule.normal),
                    rule.important,
                    position,
                );
            }
        }

        // The pseudo-elements that are parts of the element's own content
        // take a few properties only.
        if !matches!(pseudo, Pseudo::None | Pseudo::Before | Pseudo::After) {
            for index in 0..self.slots.touched.len() {
                let slot = self.slots.touched[index] as usize;
                let applies = PropertyId::from_index(slot).is_some_and(|id| {
                    applies_to(pseudo, id.syntax())
                });
                if !applies {
                    self.slots.decl[slot] = 0;
                }
            }
        }

        let mut style = if pseudo == Pseudo::Marker {
            ComputedStyle::marker_from(parent)
        } else {
            ComputedStyle::inherit_from(parent)
        };
        if has_custom {
            style.vars = self.custom_properties(matched, parent.vars);
        }
        let vars = style.vars;
        let mut how = Adjust {
            root,
            pseudo: pseudo.generates_content(),
            ..Adjust::default()
        };
        let parent_zoom = parent.font.zoom;
        let parent_line_height = parent
            .font
            .line_height
            .resolve(parent.font.size)
            .unwrap_or(parent.font.size * 1.2);
        let mut cx = Context {
            parent,
            lengths: LengthContext {
                // `em` in `font-size` is the parent's font size, and `rem`
                // on the root element the initial one; unzoomed.
                font_size: parent.font.size / parent_zoom,
                root_font_size: if root {
                    DEFAULT_FONT_SIZE
                } else {
                    self.root_font_size
                },
                line_height: parent_line_height / parent_zoom,
                viewport_width: self.viewport.width,
                viewport_height: self.viewport.height,
                zoom: parent_zoom,
            },
            doc: self.doc,
            node,
            monospace_font_size: self.monospace_font_size,
        };

        // `zoom` before any length: every length is multiplied by the
        // effective zoom, the inherited ones too.
        if self.slots.decl[P::Zoom as usize] != 0 {
            self.apply_property(P::Zoom, matched, &mut style, &cx, false, vars, &mut how);
            let zoom = clean(parent_zoom * style.layout.zoom);
            let zoom = if zoom.is_finite() && zoom > 0.0 { zoom } else { parent_zoom };
            if zoom != parent_zoom {
                apply::rescale_inherited(&mut style, zoom / parent_zoom);
                Arc::make_mut(&mut style.font).zoom = zoom;
                cx.lengths.zoom = zoom;
            }
        }

        // `direction` first: it decides which side a logical property
        // such as `margin-inline-start` means.
        if self.slots.decl[P::Direction as usize] != 0 {
            self.apply_property(
                P::Direction,
                matched,
                &mut style,
                &cx,
                false,
                vars,
                &mut how,
            );
        }
        if self.slots.decl[P::WritingMode as usize] != 0 {
            self.apply_property(
                P::WritingMode,
                matched,
                &mut style,
                &cx,
                false,
                vars,
                &mut how,
            );
        }
        // `text-orientation` too: `ch` in upright vertical text is the
        // upright "0"'s advance.
        if self.slots.decl[P::TextOrientation as usize] != 0 {
            self.apply_property(P::TextOrientation, matched, &mut style, &cx, false, vars, &mut how);
        }
        let mode = style.text.writing_mode;
        self.mode = mode;
        let rtl = style.text.direction == Direction::Rtl;
        for index in 0..self.slots.touched.len() {
            let logical = self.slots.touched[index] as usize;
            let Some(physical) =
                PropertyId::from_index(logical).and_then(|id| id.physical_in(mode, rtl))
            else {
                continue;
            };
            let physical = physical as usize;
            if self.slots.decl[physical] == 0 {
                self.slots.touched.push(physical as u8);
            } else if self.slots.seq[physical] > self.slots.seq[logical] {
                continue;
            }
            self.slots.decl[physical] = self.slots.decl[logical];
            self.slots.from[physical] = self.slots.from[logical];
            self.slots.seq[physical] = self.slots.seq[logical];
        }

        // With a timeline: the `animation-*` values (and `display`, which
        // stops animations) first, to know what animates.
        let mut animating = false;
        if self.anim.is_some() && animate::animated_pseudo(pseudo).is_some() {
            for id in ANIMATION_FIRST {
                if self.slots.decl[id as usize] != 0 {
                    self.apply_property(id, matched, &mut style, &cx, rtl, vars, &mut how);
                }
            }
            animating = self.prepare_animations(node, pseudo, &style);
        }

        // The font next: `em` lengths refer to its size, `ex` and `ch` to
        // its metrics, and what `font-size: medium` is depends on the
        // family. Then `line-height`, for `lh`.
        for id in FONT_FIRST {
            if self.slots.decl[id as usize] != 0 {
                self.apply_property(id, matched, &mut style, &cx, rtl, vars, &mut how);
            }
        }
        if self.slots.decl[P::FontSize as usize] != 0 {
            self.apply_property(P::FontSize, matched, &mut style, &cx, rtl, vars, &mut how);
        }
        cx.fit_font_size_to_family(&mut style);
        if animating {
            // An animated font size is what the element's `em` means.
            self.apply_animations(true, matched, &mut style, &cx, &mut how);
        }
        let zoom = style.font.zoom;
        cx.lengths.font_size = style.font.size / zoom;
        if root {
            cx.lengths.root_font_size = style.font.size / zoom;
            if pseudo == Pseudo::None {
                self.root_font_size = style.font.size / zoom;
            }
        }
        if self.slots.decl[P::LineHeight as usize] != 0 {
            self.apply_property(P::LineHeight, matched, &mut style, &cx, rtl, vars, &mut how);
        }
        cx.lengths.line_height = style
            .font
            .line_height
            .resolve(style.font.size)
            .unwrap_or(style.font.size * 1.2)
            / zoom;

        for index in 0..self.slots.touched.len() {
            let Some(id) = PropertyId::from_index(self.slots.touched[index] as usize) else {
                continue;
            };
            if id.is_logical()
                || matches!(
                    id,
                    P::Direction
                        | P::WritingMode
                        | P::TextOrientation
                        | P::FontSize
                        | P::LineHeight
                        | P::Zoom
                )
                || FONT_FIRST.contains(&id)
            {
                continue;
            }
            self.apply_property(id, matched, &mut style, &cx, rtl, vars, &mut how);
        }
        apply::adjust(&mut style, parent, &how);
        if animating {
            self.apply_animations(false, matched, &mut style, &cx, &mut how);
            apply::adjust(&mut style, parent, &how);
            self.run_transitions(node, pseudo, &mut style);
            apply::adjust(&mut style, parent, &how);
        }
        style
    }

    /// Applies the winning declaration of property `id` to `style`.
    #[allow(clippy::too_many_arguments)]
    fn apply_property(
        &mut self,
        id: PropertyId,
        matched: &[Matched],
        style: &mut ComputedStyle,
        cx: &Context,
        rtl: bool,
        vars: u32,
        how: &mut Adjust,
    ) {
        let slot = id as usize;
        let Some(mut index) = self.slots.decl[slot].checked_sub(1) else {
            return;
        };
        let mut from = self.slots.from[slot];
        // `revert` leads to another declaration, which may again be
        // `revert`; a few rounds are all the origins and layers there are.
        for _ in 0..8 {
            let (declared, pending) = match self.set.decls.get(index as usize) {
                Some(Decl {
                    id,
                    value: Spec::Pending { value, shorthand },
                }) => (*id, Some((*value, *shorthand))),
                Some(decl) => (decl.id, None),
                None => return,
            };
            let resolved: Resolved;
            let spec: &Spec = if let Some((value, shorthand)) = pending {
                resolved = self.resolve_pending(value, shorthand, declared, vars);
                // Invalid at computed-value time: as if `unset`, which is
                // what the style already holds.
                let Some(list) = &resolved else {
                    return;
                };
                match list.iter().find(|entry| entry.0 == declared) {
                    Some(entry) => &entry.1,
                    None => return,
                }
            } else {
                match self.set.decls.get(index as usize) {
                    Some(decl) => &decl.value,
                    None => return,
                }
            };
            match spec {
                // The initial font size is `medium`, which is not the same
                // size in every font.
                Spec::Wide(Wide::Initial) if id == PropertyId::FontSize => {
                    apply::apply(id, &Spec::Kw(parse::FONT_SIZE_MEDIUM), style, cx);
                }
                Spec::Wide(Wide::Initial) => copy_longhand(id, style, &self.initial),
                Spec::Wide(Wide::Inherit) => {
                    copy_longhand(id, style, cx.parent);
                    if style.font.zoom != cx.parent.font.zoom && id != PropertyId::Zoom {
                        apply::rescale_longhand(id, style, style.font.zoom / cx.parent.font.zoom);
                    }
                    mark_set(how, id);
                }
                // The style starts out inherited or initial, as `unset`
                // asks.
                Spec::Wide(Wide::Unset) | Spec::Pending { .. } => {}
                Spec::Wide(wide @ (Wide::Revert | Wide::RevertLayer)) => {
                    let layer_only = *wide == Wide::RevertLayer;
                    match self.revert_target(matched, from, id, rtl, layer_only) {
                        Some((next, position)) => {
                            index = next;
                            from = position;
                            continue;
                        }
                        // Nothing below: `unset`.
                        None => return,
                    }
                }
                value => {
                    if id == PropertyId::Content
                        && let Spec::Content(items) = value
                        && items
                            .iter()
                            .any(|item| matches!(item, ContentSpec::Attr(_)))
                    {
                        self.attr_used = true;
                    }
                    // `ex` and `ch` are measures of the element's font,
                    // and in `font-size` of its parent's.
                    let measured: Spec;
                    let value = if self.metrics.is_active() && uses_font_metrics(value) {
                        let font = if id == PropertyId::FontSize {
                            &cx.parent.font
                        } else {
                            &style.font
                        };
                        // `ch` of vertical upright text is the advance
                        // height of its "0" (CSS Values 4 §6.1.1).
                        let source = if id == PropertyId::FontSize { cx.parent } else { &*style };
                        let upright = source.text.writing_mode.is_vertical()
                            && source.text.text_orientation == crate::TextOrientation::Upright;
                        let (ex, ch) = self.metrics.units(font, upright);
                        // Unzoomed: the length is zoomed when computed.
                        let unzoom = font.zoom;
                        measured = with_font_metrics(value, ex / unzoom, ch / unzoom);
                        &measured
                    } else {
                        value
                    };
                    if apply::apply(id, value, style, cx) {
                        mark_set(how, id);
                    }
                }
            }
            return;
        }
    }

    /// For a `revert` (or `revert-layer`) that won property `id` from the
    /// rule at `from`: the declaration that would have won without the
    /// declarations of that origin (or layer) and above.
    fn revert_target(
        &self,
        matched: &[Matched],
        from: u32,
        id: PropertyId,
        rtl: bool,
        layer_only: bool,
    ) -> Option<(u32, u32)> {
        let limit = matched.get(from as usize)?.key;
        let logical = logical_for(id, self.mode, rtl);
        // Presentational hints are part of the author origin.
        let origin = |key: u64| u8::from(key >> ORIGIN_SHIFT != Origin::UserAgent as u64);
        let below = |key: u64| {
            if layer_only {
                key >> LAYER_SHIFT < limit >> LAYER_SHIFT
            } else {
                origin(key) < origin(limit)
            }
        };
        let mut normal = None;
        let mut important = None;
        for (position, entry) in matched.iter().enumerate() {
            if !below(entry.key) {
                continue;
            }
            let Some(rule) = self.set.rules.get(entry.rule as usize) else {
                continue;
            };
            let scan = |start: u32, count: u32, found: &mut Option<(u32, u32)>| {
                for index in start..start.saturating_add(count) {
                    if let Some(decl) = self.set.decls.get(index as usize)
                        && (decl.id == id || Some(decl.id) == logical)
                    {
                        *found = Some((index, position as u32));
                    }
                }
            };
            scan(rule.decls, rule.normal, &mut normal);
            if origin(entry.key) == 0 {
                scan(
                    rule.decls.saturating_add(rule.normal),
                    rule.important,
                    &mut important,
                );
            }
        }
        important.or(normal)
    }

    /// Substitutes the `var()` references of a declaration and parses the
    /// result. `None` if the declaration is invalid at computed-value
    /// time.
    fn resolve_pending(
        &mut self,
        value: u32,
        shorthand: u8,
        declared: PropertyId,
        vars: u32,
    ) -> Resolved {
        if let Some(known) = self.resolved.get(&(value, vars)) {
            return known.clone();
        }
        let result: Resolved = (|| {
            let pending = *self.set.pending.get(value as usize)?;
            let source = self.set.arena.values(pending.tokens).to_vec();
            let mut substituted = Vec::with_capacity(source.len());
            let ok = Resolver::new(
                &mut self.set.arena,
                &self.set.custom_names,
                &mut self.vars,
                vars,
                Vec::new(),
            )
            .substitute(&source, &mut substituted, 0);
            if !ok || var::nesting_depth(&substituted, &self.set.arena) > 2 * var::MAX_VALUE_NESTING
            {
                return None;
            }
            let name = match shorthand.checked_sub(1).and_then(Shorthand::from_index) {
                Some(shorthand) => PropertyName::Shorthand(shorthand),
                None => PropertyName::Longhand(declared),
            };
            let cx = ParseContext {
                base: self.set.base(pending.base),
                link_colors: self.set.link_colors,
                quirky_length: pending.quirks.0,
                quirky_color: pending.quirks.1,
            };
            let mut parsed = Vec::new();
            parse::parse_value_in(name, &substituted, &self.set.arena, &cx, &mut parsed)
                .then(|| Rc::from(parsed))
        })();
        self.resolved.insert((value, vars), result.clone());
        result
    }

    /// The custom property map of an element whose parent has map
    /// `inherited` and to which the rules in `matched` apply.
    fn custom_properties(&mut self, matched: &[Matched], inherited: u32) -> u32 {
        // (name, priority, declaration): the highest priority wins.
        self.customs.clear();
        let normal_count = matched.len() as u32;
        for (position, entry) in matched.iter().enumerate() {
            let Some(rule) = self.set.rules.get(entry.rule as usize) else {
                continue;
            };
            for index in rule.customs..rule.customs.saturating_add(rule.custom_count) {
                let Some(custom) = self.set.customs.get(index as usize) else {
                    continue;
                };
                let priority = if custom.important {
                    let rank = self
                        .important_order
                        .iter()
                        .position(|order| order.1 == position as u32)
                        .unwrap_or(0);
                    normal_count + rank as u32
                } else {
                    position as u32
                };
                self.customs.push((custom.name, priority, index));
            }
        }
        if self.customs.is_empty() {
            return inherited;
        }
        self.customs.sort_unstable();
        let mut winners: Vec<u32> = Vec::with_capacity(self.customs.len());
        for (position, entry) in self.customs.iter().enumerate() {
            let last_of_name = self
                .customs
                .get(position + 1)
                .is_none_or(|next| next.0 != entry.0);
            if last_of_name {
                winners.push(entry.2);
            }
        }
        if let Some(known) = self.vars.cached(inherited, &winners) {
            return known;
        }
        let mut own: Vec<OwnProperty> = Vec::with_capacity(winners.len());
        for &index in &winners {
            let Some(custom) = self.set.customs.get(index as usize) else {
                continue;
            };
            match custom.value {
                CustomValue::Tokens {
                    tokens,
                    has_references,
                } => own.push(OwnProperty::new(custom.name, tokens, has_references)),
                // The initial value of a custom property is no value.
                CustomValue::Wide(Wide::Initial) => own.push(OwnProperty::invalid(custom.name)),
                // Custom properties inherit: `inherit` and `unset` leave
                // the parent's value in place. So do `revert` and
                // `revert-layer`, which is right unless a lower origin or
                // layer sets the property too.
                CustomValue::Wide(_) => {}
            }
        }
        let entries = Resolver::new(
            &mut self.set.arena,
            &self.set.custom_names,
            &mut self.vars,
            inherited,
            own,
        )
        .resolve_own();
        self.vars.add(inherited, &winners, entries)
    }
}

/// What is applied first when animations may run.
const ANIMATION_FIRST: [PropertyId; 14] = [
    PropertyId::Display,
    PropertyId::TransitionProperty,
    PropertyId::TransitionDuration,
    PropertyId::TransitionTimingFunction,
    PropertyId::TransitionDelay,
    PropertyId::TransitionBehavior,
    PropertyId::AnimationName,
    PropertyId::AnimationDuration,
    PropertyId::AnimationTimingFunction,
    PropertyId::AnimationDelay,
    PropertyId::AnimationIterationCount,
    PropertyId::AnimationDirection,
    PropertyId::AnimationFillMode,
    PropertyId::AnimationPlayState,
];

/// The font properties that are applied before `font-size`.
const FONT_FIRST: [PropertyId; 3] = [
    PropertyId::FontFamily,
    PropertyId::FontWeight,
    PropertyId::FontStyle,
];

/// Notes that the cascade gave a border or outline width a value, which
/// keeps `medium` from being used for it.
fn mark_set(how: &mut Adjust, id: PropertyId) {
    match id {
        PropertyId::BorderTopWidth => how.border_width_set[0] = true,
        PropertyId::BorderRightWidth => how.border_width_set[1] = true,
        PropertyId::BorderBottomWidth => how.border_width_set[2] = true,
        PropertyId::BorderLeftWidth => how.border_width_set[3] = true,
        PropertyId::OutlineWidth => how.outline_width_set = true,
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_agent_sheet_is_understood() {
        // Every declaration of the built-in sheets parses and every
        // selector is valid.
        for sheet in [ua_sheet(), ua_quirks_sheet()] {
            let mut set = StyleSet::new();
            let mut names = Names::new();
            SheetReader::new(
                &mut set,
                None,
                &mut names,
                Viewport::default(),
                Origin::UserAgent,
            )
            .read(sheet);
            let counts = &set.stats.declarations;
            assert_eq!(counts.dropped(), 0, "dropped: {:?}", counts.dropped_names);
            assert_eq!(set.stats.invalid_selector_rules, 0);
            assert_eq!(set.stats.skipped_at_rules, 0);
            assert!(set.stats.style_rules > 5);
        }
    }

    #[test]
    fn key_order() {
        let ua = cascade_key(Origin::UserAgent, false, 0, 0x3FFF_FFFF);
        let hint = cascade_key(Origin::PresentationalHint, false, 0, 0);
        let low_layer = cascade_key(Origin::Author, false, 0, 0x3FFF_FFFF);
        let high_layer = cascade_key(Origin::Author, false, 1, 0);
        let inline = cascade_key(Origin::Author, true, 0, 0);
        assert!(ua < hint && hint < low_layer && low_layer < high_layer && high_layer < inline);
        // Important: the user agent wins, then inline, then the earlier
        // layer.
        let keys = [ua, low_layer, high_layer, inline].map(importance_key);
        assert!(keys[2] < keys[1] && keys[1] < keys[3] && keys[3] < keys[0]);
    }

    #[test]
    fn logical_properties_have_one_physical_side() {
        assert_eq!(
            logical_for(PropertyId::MarginLeft, WritingMode::HorizontalTb, false),
            Some(PropertyId::MarginInlineStart)
        );
        assert_eq!(
            logical_for(PropertyId::MarginLeft, WritingMode::HorizontalTb, true),
            Some(PropertyId::MarginInlineEnd)
        );
        assert_eq!(
            logical_for(PropertyId::MarginTop, WritingMode::HorizontalTb, false),
            Some(PropertyId::MarginBlockStart)
        );
        assert_eq!(
            logical_for(PropertyId::MarginTop, WritingMode::VerticalRl, false),
            Some(PropertyId::MarginInlineStart)
        );
        assert_eq!(
            PropertyId::BorderStartEndRadius.physical_in(WritingMode::VerticalRl, false),
            Some(PropertyId::BorderBottomRightRadius)
        );
        assert_eq!(
            PropertyId::InlineSize.physical_in(WritingMode::VerticalLr, false),
            Some(PropertyId::Height)
        );
        assert!(PropertyId::COUNT <= u8::MAX as usize);
    }
}

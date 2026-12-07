//! [`Styles`]: the result of the cascade for one document, and the
//! interning that makes equal styles one allocation.

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::Arc;

use feather_css::CssArena;
use feather_dom::NodeId;

use crate::cascade::pseudo_key;
use crate::computed::*;
use crate::media::Viewport;
use crate::selector::{Names, Pseudo};
use crate::sheet::Stats;
use crate::values::*;
use crate::var::{FinalVars, VarMaps};

// ----- hashing -----

/// The multiply-and-rotate hash of Firefox and rustc: fast, and good
/// enough for tables that only this crate fills.
#[derive(Default, Clone, Copy)]
pub(crate) struct Fx(u64);

impl Fx {
    #[inline]
    fn add(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

impl Hasher for Fx {
    fn write(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(8) {
            let mut word = [0u8; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            self.add(u64::from_le_bytes(word));
        }
    }

    fn write_u8(&mut self, value: u8) {
        self.add(u64::from(value));
    }

    fn write_u16(&mut self, value: u16) {
        self.add(u64::from(value));
    }

    fn write_u32(&mut self, value: u32) {
        self.add(u64::from(value));
    }

    fn write_u64(&mut self, value: u64) {
        self.add(value);
    }

    fn write_usize(&mut self, value: usize) {
        self.add(value as u64);
    }

    fn finish(&self) -> u64 {
        // The tables use the top bits; fold the well-mixed ones up there
        // and down to the bottom.
        self.0 ^ (self.0 >> 29)
    }
}

pub(crate) type FxMap<K, V> = HashMap<K, V, BuildHasherDefault<Fx>>;

fn fingerprint<T: HashBits>(value: &T) -> u64 {
    let mut hasher = Fx::default();
    value.hash_bits(&mut hasher);
    hasher.finish()
}

// ----- interning -----

/// The distinct values of one property group.
struct Group<T> {
    buckets: FxMap<u64, Vec<Arc<T>>>,
    count: usize,
}

impl<T: HashBits + PartialEq> Group<T> {
    fn new(initial: &Arc<T>) -> Group<T> {
        let mut group = Group {
            buckets: FxMap::default(),
            count: 0,
        };
        group.canonical(&mut initial.clone());
        group
    }

    /// Replaces `value` by the allocation already kept for an equal
    /// value, or keeps `value` as that allocation.
    fn canonical(&mut self, value: &mut Arc<T>) {
        let bucket = self.buckets.entry(fingerprint(&**value)).or_default();
        for existing in bucket.iter() {
            if Arc::ptr_eq(existing, value) {
                return;
            }
            if **existing == **value {
                *value = existing.clone();
                return;
            }
        }
        bucket.push(value.clone());
        self.count += 1;
    }

    fn each(&self) -> impl Iterator<Item = &T> {
        self.buckets.values().flatten().map(|value| &**value)
    }
}

/// Makes equal styles the same allocations. First each group: two styles
/// with equal fonts point at one [`Font`]. Then the whole style: it is
/// identified by its nine group pointers and its custom property map, and
/// each distinct combination is stored once, under a number.
pub(crate) struct Interner {
    font: Group<Font>,
    text: Group<Text>,
    layout: Group<Layout>,
    size: Group<Sizing>,
    margin: Group<Margin>,
    padding: Group<Padding>,
    border: Group<Border>,
    paint: Group<Paint>,
    flex: Group<Flex>,
    /// The distinct styles; number 0 is the initial style.
    pub styles: Vec<ComputedStyle>,
    ids: FxMap<[usize; 10], u32>,
}

fn pointers(style: &ComputedStyle) -> [usize; 10] {
    [
        Arc::as_ptr(&style.font) as usize,
        Arc::as_ptr(&style.text) as usize,
        Arc::as_ptr(&style.layout) as usize,
        Arc::as_ptr(&style.size) as usize,
        Arc::as_ptr(&style.margin) as usize,
        Arc::as_ptr(&style.padding) as usize,
        Arc::as_ptr(&style.border) as usize,
        Arc::as_ptr(&style.paint) as usize,
        Arc::as_ptr(&style.flex) as usize,
        style.vars as usize,
    ]
}

impl Interner {
    pub(crate) fn new() -> Interner {
        let initial = ComputedStyle::initial();
        let mut ids = FxMap::default();
        ids.insert(pointers(&initial), 0);
        Interner {
            font: Group::new(&initial.font),
            text: Group::new(&initial.text),
            layout: Group::new(&initial.layout),
            size: Group::new(&initial.size),
            margin: Group::new(&initial.margin),
            padding: Group::new(&initial.padding),
            border: Group::new(&initial.border),
            paint: Group::new(&initial.paint),
            flex: Group::new(&initial.flex),
            styles: vec![initial],
            ids,
        }
    }

    /// The number of the style equal to `style`, which was built from
    /// `parent`'s inherited groups and the initial style's other groups.
    /// Groups that still are those allocations are not looked up again.
    pub(crate) fn intern(&mut self, mut style: ComputedStyle, parent: &ComputedStyle) -> u32 {
        if !Arc::ptr_eq(&style.font, &parent.font) {
            self.font.canonical(&mut style.font);
        }
        if !Arc::ptr_eq(&style.text, &parent.text) {
            self.text.canonical(&mut style.text);
        }
        if !Arc::ptr_eq(&style.layout, &self.styles[0].layout) {
            self.layout.canonical(&mut style.layout);
        }
        if !Arc::ptr_eq(&style.size, &self.styles[0].size) {
            self.size.canonical(&mut style.size);
        }
        if !Arc::ptr_eq(&style.margin, &self.styles[0].margin) {
            self.margin.canonical(&mut style.margin);
        }
        if !Arc::ptr_eq(&style.padding, &self.styles[0].padding) {
            self.padding.canonical(&mut style.padding);
        }
        if !Arc::ptr_eq(&style.border, &self.styles[0].border) {
            self.border.canonical(&mut style.border);
        }
        if !Arc::ptr_eq(&style.paint, &self.styles[0].paint) {
            self.paint.canonical(&mut style.paint);
        }
        if !Arc::ptr_eq(&style.flex, &self.styles[0].flex) {
            self.flex.canonical(&mut style.flex);
        }
        let key = pointers(&style);
        if let Some(&id) = self.ids.get(&key) {
            return id;
        }
        let Ok(id) = u32::try_from(self.styles.len()) else {
            return 0;
        };
        self.styles.push(style);
        self.ids.insert(key, id);
        id
    }

    /// Bytes held by the distinct groups: the allocations themselves and
    /// what they own.
    fn group_bytes(&self) -> usize {
        // An `Arc` allocation starts with two counters.
        const HEADER: usize = 2 * size_of::<usize>();
        fn shallow<T>(group: &Group<T>) -> usize {
            group.count * (HEADER + size_of::<T>())
        }
        let text = |text: &str| HEADER + text.len();
        let mut bytes = shallow(&self.font)
            + shallow(&self.text)
            + shallow(&self.layout)
            + shallow(&self.size)
            + shallow(&self.margin)
            + shallow(&self.padding)
            + shallow(&self.border)
            + shallow(&self.paint)
            + shallow(&self.flex);
        // Family lists are shared between fonts that came from the same
        // declaration.
        let mut lists: HashSet<usize> = HashSet::new();
        for font in self.font.each() {
            if lists.insert(Arc::as_ptr(&font.family) as *const u8 as usize) {
                bytes += HEADER + font.family.len() * size_of::<FontFamily>();
                for family in font.family.iter() {
                    if let FontFamily::Named(name) = family {
                        bytes += text(name);
                    }
                }
            }
        }
        // Lists of quotes and of counters are shared between the groups
        // that came from the same declaration.
        let mut shared: HashSet<usize> = HashSet::new();
        for group in self.text.each() {
            bytes += group.text_indent.heap();
            if let ListStyleImage::Url(address) = &group.list_style_image {
                bytes += text(address);
            }
            // The values out of line, when an element set one of them.
            if let Some(extra) = group.extra.allocation()
                && shared.insert(Arc::as_ptr(extra) as usize)
            {
                bytes += HEADER + size_of::<TextExtra>();
                if let Quotes::Pairs(pairs) = &extra.quotes
                    && shared.insert(Arc::as_ptr(pairs) as *const u8 as usize)
                {
                    bytes += HEADER + std::mem::size_of_val(&**pairs);
                    for (open, close) in pairs.iter() {
                        bytes += text(open) + text(close);
                    }
                }
            }
        }
        for group in self.layout.each() {
            bytes +=
                group.top.heap() + group.right.heap() + group.bottom.heap() + group.left.heap();
            if let VerticalAlign::Offset(offset) = &group.vertical_align {
                bytes += offset.heap();
            }
        }
        for group in self.size.each() {
            bytes += group.width.heap()
                + group.height.heap()
                + group.min_width.heap()
                + group.min_height.heap()
                + group.max_width.heap()
                + group.max_height.heap();
        }
        for group in self.margin.each() {
            bytes +=
                group.top.heap() + group.right.heap() + group.bottom.heap() + group.left.heap();
        }
        for group in self.padding.each() {
            bytes +=
                group.top.heap() + group.right.heap() + group.bottom.heap() + group.left.heap();
        }
        for group in self.border.each() {
            for corner in [
                &group.top_left_radius,
                &group.top_right_radius,
                &group.bottom_right_radius,
                &group.bottom_left_radius,
            ] {
                bytes += corner.horizontal.heap() + corner.vertical.heap();
            }
        }
        for group in self.paint.each() {
            match &group.background_image {
                BackgroundImage::Url(address) => bytes += text(address),
                BackgroundImage::Gradient(grad)
                    if shared.insert(Arc::as_ptr(grad) as usize) =>
                {
                    bytes += HEADER + size_of::<Gradient>();
                    match &**grad {
                        Gradient::Linear(g) => {
                            bytes += std::mem::size_of_val(&*g.stops);
                            for stop in g.stops.iter() {
                                if let Some(pos) = &stop.position {
                                    bytes += pos.heap();
                                }
                            }
                        }
                        Gradient::Radial(g) => {
                            bytes += g.position.x.heap() + g.position.y.heap();
                            if let RadialSize::EllipseRadii(rx, ry) = &g.size {
                                bytes += rx.heap() + ry.heap();
                            }
                            bytes += std::mem::size_of_val(&*g.stops);
                            for stop in g.stops.iter() {
                                if let Some(pos) = &stop.position {
                                    bytes += pos.heap();
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
            if let Some(extra) = group.extra.allocation()
                && shared.insert(Arc::as_ptr(extra) as usize)
            {
                bytes += HEADER + size_of::<PaintExtra>();
                bytes += extra.background_position.x.heap() + extra.background_position.y.heap();
                if let BackgroundSize::Size(w, h) = &extra.background_size {
                    bytes += w.heap() + h.heap();
                }
                bytes += extra.transform_origin.x.heap() + extra.transform_origin.y.heap();
                bytes += extra.object_position.x.heap() + extra.object_position.y.heap();
                if let Some(shadows) = extra.box_shadow.allocation()
                    && shared.insert(Arc::as_ptr(shadows) as *const u8 as usize)
                {
                    bytes += HEADER + std::mem::size_of_val(&**shadows);
                }
                if let Some(ops) = extra.transform.allocation()
                    && shared.insert(Arc::as_ptr(ops) as *const u8 as usize)
                {
                    bytes += HEADER + std::mem::size_of_val(&**ops);
                    for op in ops.iter() {
                        if let TransformOp::Translate(x, y) = op {
                            bytes += x.heap() + y.heap();
                        }
                    }
                }
                if let Some(filters) = extra.filter.allocation()
                    && shared.insert(Arc::as_ptr(filters) as *const u8 as usize)
                {
                    bytes += HEADER + std::mem::size_of_val(&**filters);
                }
                if let ClipPath::Shape(shape) = &extra.clip_path {
                    let clip_radius_heap = |r: &ClipRadius| match r {
                        ClipRadius::Length(lp) => lp.heap(),
                        _ => 0,
                    };
                    let shape_heap = match &**shape {
                        BasicShape::Inset {
                            top,
                            right,
                            bottom,
                            left,
                            round,
                        } => {
                            let mut n = top.heap() + right.heap() + bottom.heap() + left.heap();
                            if let Some(corners) = round {
                                for corner in corners {
                                    n += corner.horizontal.heap() + corner.vertical.heap();
                                }
                            }
                            n
                        }
                        BasicShape::Circle { radius, cx, cy } => {
                            clip_radius_heap(radius) + cx.heap() + cy.heap()
                        }
                        BasicShape::Ellipse { rx, ry, cx, cy } => {
                            clip_radius_heap(rx) + clip_radius_heap(ry) + cx.heap() + cy.heap()
                        }
                        BasicShape::Polygon { points, .. } => {
                            let mut n = std::mem::size_of_val(&**points);
                            for (x, y) in points.iter() {
                                n += x.heap() + y.heap();
                            }
                            n
                        }
                    };
                    bytes += size_of::<BasicShape>() + shape_heap;
                }
                if let Clip::Rect(_) = &extra.clip {
                    bytes += size_of::<ClipRect>();
                }
                for list in [
                    &extra.counter_reset,
                    &extra.counter_increment,
                    &extra.counter_set,
                ] {
                    if let Some(address) = list.address()
                        && shared.insert(address)
                    {
                        // The `Arc`, the box it holds and the entries.
                        bytes += HEADER + 2 * size_of::<usize>() + std::mem::size_of_val(&**list);
                        for counter in list.iter() {
                            bytes += text(&counter.name);
                        }
                    }
                }
            }
            if let Content::Items(items) = &group.content {
                bytes += HEADER + items.len() * size_of::<ContentItem>();
                for item in items.iter() {
                    bytes += match item {
                        ContentItem::Text(value) | ContentItem::Image(value) => text(value),
                        ContentItem::Counter { name, .. } => text(name),
                        ContentItem::Counters {
                            name, separator, ..
                        } => text(name) + text(separator),
                        _ => 0,
                    };
                }
            }
        }
        for group in self.flex.each() {
            if let FlexBasis::Size(size) = &group.basis {
                bytes += size.heap();
            }
            for gap in [&group.row_gap, &group.column_gap] {
                if let Gap::Length(length) = gap {
                    bytes += length.heap();
                }
            }
            if let Some(grid) = group.grid.allocation()
                && shared.insert(Arc::as_ptr(grid) as usize)
            {
                bytes += HEADER + size_of::<Grid>();
                for list in [&grid.template_columns, &grid.template_rows] {
                    if let GridTrackList::Tracks(template) = list
                        && shared.insert(Arc::as_ptr(template) as usize)
                    {
                        bytes += HEADER + size_of::<GridTrackTemplate>();
                        bytes += std::mem::size_of_val(&*template.items);
                        bytes += std::mem::size_of_val(&*template.line_names);
                        for names in template.line_names.iter() {
                            bytes += std::mem::size_of_val(&**names);
                            for name in names.iter() {
                                bytes += text(name);
                            }
                        }
                        for item in template.items.iter() {
                            match item {
                                TrackListItem::Track(size) => bytes += track_size_heap(size),
                                TrackListItem::Repeat(rep) => {
                                    bytes += std::mem::size_of_val(&*rep.tracks);
                                    bytes += std::mem::size_of_val(&*rep.line_names);
                                    for t in rep.tracks.iter() {
                                        bytes += track_size_heap(t);
                                    }
                                    for names in rep.line_names.iter() {
                                        bytes += std::mem::size_of_val(&**names);
                                        for name in names.iter() {
                                            bytes += text(name);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if let GridTrackList::Subgrid(sub) = list
                        && shared.insert(Arc::as_ptr(sub) as usize)
                    {
                        bytes += HEADER + size_of::<crate::SubgridNames>();
                        let unit = sub.fill.as_ref().map(|(_, unit)| &**unit).unwrap_or(&[]);
                        for lists in [&*sub.names, unit] {
                            bytes += std::mem::size_of_val(lists);
                            for names in lists.iter() {
                                bytes += std::mem::size_of_val(&**names);
                                for name in names.iter() {
                                    bytes += text(name);
                                }
                            }
                        }
                    }
                }
                if let GridTemplateAreas::Areas(data) = &grid.template_areas
                    && shared.insert(Arc::as_ptr(data) as usize)
                {
                    bytes += HEADER + size_of::<GridAreasData>();
                    bytes += std::mem::size_of_val(&*data.areas);
                    for area in data.areas.iter() {
                        bytes += text(&area.name);
                    }
                }
                for auto in [&grid.auto_columns, &grid.auto_rows] {
                    if let Some(tracks) = auto.allocation()
                        && shared.insert(Arc::as_ptr(tracks) as *const u8 as usize)
                    {
                        bytes += HEADER + std::mem::size_of_val(&**tracks);
                        for t in tracks.iter() {
                            bytes += track_size_heap(t);
                        }
                    }
                }
                for line in [
                    &grid.column_start,
                    &grid.column_end,
                    &grid.row_start,
                    &grid.row_end,
                ] {
                    match line {
                        GridLine::Area(name)
                        | GridLine::Line {
                            name: Some(name), ..
                        }
                        | GridLine::Span {
                            name: Some(name), ..
                        } => bytes += text(name),
                        _ => {}
                    }
                }
            }
        }
        bytes
    }
}

fn track_breadth_heap(breadth: &TrackBreadth) -> usize {
    match breadth {
        TrackBreadth::Length(lp) => lp.heap(),
        _ => 0,
    }
}

fn track_size_heap(size: &TrackSize) -> usize {
    match size {
        TrackSize::Breadth(b) => track_breadth_heap(b),
        TrackSize::MinMax(a, b) => track_breadth_heap(a) + track_breadth_heap(b),
        TrackSize::FitContent(lp) => lp.heap(),
    }
}

/// Bytes a value owns on the heap: its `calc()` tree, if it has one.
trait Heap {
    fn heap(&self) -> usize;
}

fn calc_bytes(node: &CalcNode) -> usize {
    // Trees are at most `calc::MAX_DEPTH` deep.
    let children: &[CalcNode] = match node {
        CalcNode::Px(_) | CalcNode::Percent(_) => &[],
        CalcNode::Sum(items) | CalcNode::Min(items) | CalcNode::Max(items) => items,
        CalcNode::Scale(_, inner) => std::slice::from_ref(&**inner),
        CalcNode::Clamp(parts) => &parts[..],
    };
    std::mem::size_of_val(children) + children.iter().map(calc_bytes).sum::<usize>()
}

fn calc_root_bytes(node: &Arc<CalcNode>) -> usize {
    2 * size_of::<usize>() + size_of::<CalcNode>() + calc_bytes(node)
}

impl Heap for LengthPercentage {
    fn heap(&self) -> usize {
        match self {
            LengthPercentage::Calc(node) => calc_root_bytes(node),
            _ => 0,
        }
    }
}

impl Heap for LengthPercentageAuto {
    fn heap(&self) -> usize {
        match self {
            LengthPercentageAuto::Calc(node) => calc_root_bytes(node),
            _ => 0,
        }
    }
}

impl Heap for Size {
    fn heap(&self) -> usize {
        match self {
            Size::Calc(node) => calc_root_bytes(node),
            _ => 0,
        }
    }
}

impl Heap for MaxSize {
    fn heap(&self) -> usize {
        match self {
            MaxSize::Calc(node) => calc_root_bytes(node),
            _ => 0,
        }
    }
}

// ----- the result -----

/// Where the memory of a [`Styles`] goes, in bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Memory {
    /// The table from node to style: four bytes per node of the document
    /// (elements, text, comments).
    pub node_table: usize,
    /// The distinct styles: nine pointers and a handle each.
    pub styles: usize,
    /// The distinct property groups the styles point to, with what they
    /// own (family lists, generated content, addresses, `calc()` trees).
    pub groups: usize,
    /// The table of pseudo-element styles (`::before`, `::after`,
    /// `::first-line`, `::first-letter`, `::marker`).
    pub pseudo_table: usize,
    /// Custom properties: the per-element maps, the names in use, and the
    /// text of the values.
    pub custom_properties: usize,
}

impl Memory {
    /// Everything together.
    pub fn total(&self) -> usize {
        self.node_table + self.styles + self.groups + self.pseudo_table + self.custom_properties
    }
}

/// The computed styles of a document: what [`compute`](crate::compute)
/// returns.
///
/// # How styles are shared
///
/// A [`ComputedStyle`] is nine pointers to property groups. While the
/// cascade builds a style it starts from the parent's two inherited
/// groups and the initial style's seven others and only replaces a group
/// when a declaration changes a value in it. Each replaced group is then
/// looked up in a table of the groups seen so far, so equal groups are one
/// allocation; and the style as a whole (nine pointers) is looked up in a
/// table of styles, so equal styles are one entry. A node costs four
/// bytes, the number of its style. [`Styles::memory`] reports the totals.
pub struct Styles {
    /// Indexed by `NodeId::get()`; `u32::MAX` for a node without a style.
    by_node: Vec<u32>,
    styles: Vec<ComputedStyle>,
    /// `(node << 3 | pseudo-element, style)`, sorted.
    pseudos: Vec<(u64, u32)>,
    vars: FinalVars,
    stats: Stats,
    memory: Memory,
    viewport: Viewport,
    root_font_size: f32,
    /// The `USED_*` bits of the pseudo-classes of user action the cascade
    /// asked about.
    state_used: u8,
}

/// What the cascade hands over when it is done.
pub(crate) struct Parts {
    pub by_node: Vec<u32>,
    pub interner: Interner,
    pub pseudos: Vec<(u64, u32)>,
    pub vars: VarMaps,
    pub var_names: Names,
    /// The arena the custom property values are in, among much else.
    pub arena: CssArena,
    pub stats: Stats,
    pub viewport: Viewport,
    pub root_font_size: f32,
    pub state_used: u8,
}

pub(crate) const NO_STYLE: u32 = u32::MAX;

impl Styles {
    pub(crate) fn new(parts: Parts) -> Styles {
        let Parts {
            by_node,
            interner,
            mut pseudos,
            vars,
            var_names,
            arena,
            mut stats,
            viewport,
            root_font_size,
            state_used,
        } = parts;
        pseudos.sort_unstable();
        // Custom property values are kept as text; the tokens go.
        let vars = vars.finish(&arena, &var_names);
        let custom_properties = if vars.is_empty() {
            0
        } else {
            vars.heap_bytes()
        };
        let memory = Memory {
            node_table: by_node.len() * size_of::<u32>(),
            styles: interner.styles.len() * size_of::<ComputedStyle>(),
            groups: interner.group_bytes(),
            pseudo_table: pseudos.len() * size_of::<(u64, u32)>(),
            custom_properties,
        };
        stats.unique_styles = interner.styles.len();
        // Dropping the interner's tables leaves the styles as the only
        // owners of their groups.
        let styles = interner.styles;
        Styles {
            by_node,
            styles,
            pseudos,
            vars,
            stats,
            memory,
            viewport,
            root_font_size,
            state_used,
        }
    }

    /// Which pseudo-classes of user action these styles depend on (all
    /// false for styles computed without an
    /// [`InteractionState`](crate::InteractionState)): when the hovered,
    /// pressed or focused element changes and the matching flag is false,
    /// computing the styles again would give these same styles.
    pub fn state_dependencies(&self) -> crate::StateDependencies {
        crate::interaction::StateDependencies::from_bits(self.state_used)
    }

    /// Whether `other` gives every node, and every pseudo-element, the
    /// same computed style as these (custom properties are not compared:
    /// what they did is in the computed values): styles computed again
    /// after the user's state changed need no new layout when they are.
    pub fn same_as(&self, other: &Styles) -> bool {
        self.by_node == other.by_node
            && self.pseudos == other.pseudos
            && self.styles == other.styles
    }

    /// The computed style of a node.
    ///
    /// For an element: its own style. For a text node: what it inherits,
    /// that is its parent's inherited properties (font, colour, white
    /// space, ...) and the initial value of all others. For any other
    /// node, and for a node that was not in the tree when the styles were
    /// computed, the initial style.
    pub fn get(&self, node: NodeId) -> &ComputedStyle {
        self.id(node)
            .and_then(|id| self.styles.get(id as usize))
            .unwrap_or(&self.styles[0])
    }

    /// As [`get`](Self::get), but `None` for a node that has no style of
    /// its own: a comment, a doctype, the document, or a node that was not
    /// in the tree.
    pub fn try_get(&self, node: NodeId) -> Option<&ComputedStyle> {
        self.id(node).and_then(|id| self.styles.get(id as usize))
    }

    /// The number of the node's style in [`unique`](Self::unique). Two
    /// nodes have equal styles exactly when their numbers are equal, which
    /// makes the number a cheap key for caches (fonts, shaped text).
    pub fn id(&self, node: NodeId) -> Option<u32> {
        self.by_node
            .get(node.get() as usize)
            .copied()
            .filter(|id| *id != NO_STYLE)
    }

    fn pseudo(&self, element: NodeId, pseudo: Pseudo) -> Option<&ComputedStyle> {
        let key = pseudo_key(element, pseudo);
        let index = self
            .pseudos
            .binary_search_by_key(&key, |entry| entry.0)
            .ok()?;
        self.styles.get(self.pseudos[index].1 as usize)
    }

    /// The style of the element's `::before` pseudo-element, if it
    /// generates a box: its `content` is neither `none` nor `normal` and
    /// its `display` is not `none`. The content is in
    /// `style.paint.content`; the box goes before the element's children
    /// and inherits from the element.
    pub fn before(&self, element: NodeId) -> Option<&ComputedStyle> {
        self.pseudo(element, Pseudo::Before)
    }

    /// The style of the element's `::after` pseudo-element, if it
    /// generates a box. See [`before`](Self::before).
    pub fn after(&self, element: NodeId) -> Option<&ComputedStyle> {
        self.pseudo(element, Pseudo::After)
    }

    /// The style of the element's `::first-line` pseudo-element (also
    /// written `:first-line`): `Some` when a rule with that pseudo-element
    /// matches the element, whatever its `display`.
    ///
    /// It is the style of a box around the contents of the first formatted
    /// line of the element (CSS 2.1 section 5.12.1): the inherited
    /// properties come from the element, and of the declarations in the
    /// matching rules only those of the properties that apply to a first
    /// line count, which are the font properties, `line-height`, `color`,
    /// the background properties, `word-spacing`, `letter-spacing`, the
    /// text decoration properties, `vertical-align` and `text-transform`.
    /// Everything else in the style is the initial value.
    ///
    /// What is left to layout: only a block container has a first
    /// formatted line; the line may be inside a descendant block (the
    /// first line of a `div` is that of its first child `p`, and then both
    /// elements' first-line styles apply, the inner one inside the outer);
    /// and text on that line inherits from this style rather than from the
    /// element.
    pub fn first_line(&self, element: NodeId) -> Option<&ComputedStyle> {
        self.pseudo(element, Pseudo::FirstLine)
    }

    /// The style of the element's `::first-letter` pseudo-element (also
    /// written `:first-letter`): `Some` when a rule with that
    /// pseudo-element matches the element.
    ///
    /// It is the style of a box around the first letter of the element's
    /// first formatted line, with the punctuation before and after it (CSS
    /// 2.1 section 5.12.2). It inherits from the element's
    /// [`first_line`](Self::first_line) style if there is one and from the
    /// element otherwise. The properties that apply are those of a first
    /// line and `float`, the margin, padding and border properties; with
    /// `float` other than `none` the box is a float (`display` is then
    /// `block` in the style), otherwise it is inline.
    ///
    /// As for the first line, finding the letter is layout's part.
    pub fn first_letter(&self, element: NodeId) -> Option<&ComputedStyle> {
        self.pseudo(element, Pseudo::FirstLetter)
    }

    /// The style of the element's `::marker` pseudo-element: `Some` when
    /// the element is a list item (`display: list-item`) and a rule with
    /// that pseudo-element matches it. Without such a rule the marker's
    /// style follows from the list item's alone:
    /// [`marker_or_default`](Self::marker_or_default).
    ///
    /// The style inherits from the list item, starts from `unicode-bidi:
    /// isolate; white-space: pre; text-transform: none` (the rule user
    /// agents have for markers), and takes from the matching rules the
    /// properties that apply to markers (CSS Lists 3 section 3.1.1): the
    /// font properties, `line-height`, `color`, `text-transform`,
    /// `letter-spacing`, `word-spacing`, `white-space`, `direction`,
    /// `unicode-bidi` and `content`.
    ///
    /// `style.paint.content` says what the marker shows: `Normal` means
    /// what the list item's `list-style-image` and `list-style-type` say,
    /// `None` means no marker, and `Items` replaces the marker's content.
    /// Where the marker goes is the list item's `list-style-position`.
    pub fn marker(&self, element: NodeId) -> Option<&ComputedStyle> {
        self.pseudo(element, Pseudo::Marker)
    }

    /// The style of the element's marker whether or not a rule matches
    /// it: [`marker`](Self::marker), or else
    /// [`ComputedStyle::marker_from`] the element's style. The latter is
    /// built on each call (two small allocations).
    pub fn marker_or_default(&self, element: NodeId) -> ComputedStyle {
        match self.marker(element) {
            Some(style) => style.clone(),
            None => ComputedStyle::marker_from(self.get(element)),
        }
    }

    /// Every distinct style; number 0 is the initial style.
    pub fn unique(&self) -> &[ComputedStyle] {
        &self.styles
    }

    /// The value of a custom property (`--name`) on a node, as CSS text
    /// with `var()` references replaced. `None` if the property is not
    /// set, or is invalid there.
    pub fn custom_property(&self, node: NodeId, name: &str) -> Option<String> {
        self.custom_property_of(self.get(node), name)
    }

    /// As [`custom_property`](Self::custom_property), for a style obtained
    /// from this `Styles` (a pseudo-element's, for example).
    pub fn custom_property_of(&self, style: &ComputedStyle, name: &str) -> Option<String> {
        self.vars.get(style.vars, name).map(str::to_string)
    }

    /// Every custom property of a node, sorted by name.
    pub fn custom_properties(&self, node: NodeId) -> Vec<(String, String)> {
        self.vars
            .all(self.get(node).vars)
            .into_iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect()
    }

    /// Counts from reading the style sheets and running the cascade.
    pub fn stats(&self) -> &Stats {
        &self.stats
    }

    /// Where the memory goes.
    pub fn memory(&self) -> Memory {
        self.memory
    }

    /// [`memory`](Self::memory) in total, divided by the number of
    /// elements styled.
    pub fn bytes_per_element(&self) -> f64 {
        self.memory.total() as f64 / self.stats.elements.max(1) as f64
    }

    /// The viewport the styles were computed for.
    pub fn viewport(&self) -> Viewport {
        self.viewport
    }

    /// The root element's font size in pixels: what `rem` referred to.
    pub fn root_font_size(&self) -> f32 {
        self.root_font_size
    }
}

impl std::fmt::Debug for Styles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Styles")
            .field("elements", &self.stats.elements)
            .field("unique_styles", &self.styles.len())
            .field("memory", &self.memory)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_styles_get_one_number() {
        let mut interner = Interner::new();
        let initial = ComputedStyle::initial();
        assert_eq!(interner.intern(initial.clone(), &initial), 0);
        let mut red = initial.clone();
        Arc::make_mut(&mut red.text).color = Rgba::rgb(255, 0, 0);
        let first = interner.intern(red, &initial);
        assert_eq!(first, 1);
        // Built separately, equal in value: the same number and the same
        // allocation.
        let mut again = initial.clone();
        Arc::make_mut(&mut again.text).color = Rgba::rgb(255, 0, 0);
        assert!(!Arc::ptr_eq(&again.text, &interner.styles[1].text));
        let second = interner.intern(again, &initial);
        assert_eq!(second, 1);
        // A group changed back to the initial value is the initial group.
        let mut back = interner.styles[1].clone();
        Arc::make_mut(&mut back.text).color = Rgba::BLACK;
        let parent = interner.styles[1].clone();
        assert_eq!(interner.intern(back, &parent), 0);
        assert_eq!(interner.styles.len(), 2);
        assert_eq!(interner.text.count, 2);
    }

    #[test]
    fn a_style_is_ten_words() {
        assert_eq!(size_of::<ComputedStyle>(), 10 * size_of::<usize>());
    }
}

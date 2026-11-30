//! The box tree: one arena of boxes addressed by `u32` ids.
//!
//! A box here is what CSS 2.1 chapter 9 calls a box, before it is broken
//! over lines: a block container, an inline box, a run of text, a replaced
//! element, a table part. Line boxes and the pieces of inline boxes on
//! each line are made by layout and live in their own arenas
//! ([`crate::inline`]).

use feather_dom::NodeId;
use feather_style::ComputedStyle;

/// Index of a box in [`Tree::boxes`].
pub(crate) type BoxId = u32;

/// No box.
pub(crate) const NIL: BoxId = u32::MAX;

/// What a box is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(crate) enum Kind {
    /// The initial containing block: box 0, as large as the viewport.
    Viewport,
    /// A block container: block-level, or inline-level (`inline-block`)
    /// when [`flag::INLINE_LEVEL`] is set.
    Block,
    /// A flex container: block-level (`flex`), or inline-level (`inline-flex`)
    /// when [`flag::INLINE_LEVEL`] is set.
    Flex,
    /// A grid container: block-level (`grid`), or inline-level (`inline-grid`)
    /// when [`flag::INLINE_LEVEL`] is set.
    Grid,
    /// An inline box (a `span`).
    Inline,
    /// A run of text, or a forced line break.
    Text,
    /// A replaced element (`img`), or a box drawn as one.
    Replaced,
    /// The marker of a list item.
    Marker,
    /// The box a table element makes in its parent's formatting context;
    /// holds the table grid box and the captions.
    TableWrapper,
    /// The table grid box: rows and columns.
    Table,
    RowGroup,
    Row,
    Cell,
    ColGroup,
    Col,
    Caption,
}

impl Kind {
    /// A box whose contents are laid out as a block container's.
    pub(crate) fn is_block_container(self) -> bool {
        matches!(
            self,
            Kind::Block | Kind::Cell | Kind::Caption | Kind::Viewport
        )
    }

    /// The parts of a table other than the wrapper and the grid box.
    pub(crate) fn is_table_part(self) -> bool {
        matches!(
            self,
            Kind::RowGroup | Kind::Row | Kind::Cell | Kind::ColGroup | Kind::Col | Kind::Caption
        )
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Kind::Viewport => "viewport",
            Kind::Block => "block",
            Kind::Flex => "flex",
            Kind::Grid => "grid",
            Kind::Inline => "inline",
            Kind::Text => "text",
            Kind::Replaced => "replaced",
            Kind::Marker => "marker",
            Kind::TableWrapper => "table-wrapper",
            Kind::Table => "table",
            Kind::RowGroup => "row-group",
            Kind::Row => "row",
            Kind::Cell => "cell",
            Kind::ColGroup => "column-group",
            Kind::Col => "column",
            Kind::Caption => "caption",
        }
    }
}

/// Bits of [`LBox::flags`].
pub(crate) mod flag {
    /// Takes part in an inline formatting context as one unit
    /// (`inline-block`, `inline-table`, an inline replaced element).
    pub const INLINE_LEVEL: u32 = 1 << 0;
    pub const FLOAT_LEFT: u32 = 1 << 1;
    pub const FLOAT_RIGHT: u32 = 1 << 2;
    /// `position: absolute`.
    pub const ABS: u32 = 1 << 3;
    /// `position: fixed`.
    pub const FIXED: u32 = 1 << 4;
    /// `position: relative` (or `sticky`, laid out as relative).
    pub const REL: u32 = 1 << 5;
    /// Establishes a new block formatting context.
    pub const BFC: u32 = 1 << 6;
    /// A block container whose children are inline-level: it holds line
    /// boxes.
    pub const INLINE_KIDS: u32 = 1 << 7;
    /// Not made by an element: an anonymous box.
    pub const ANON: u32 = 1 << 8;
    pub const LIST_ITEM: u32 = 1 << 9;
    /// An inline box continued from an earlier box of the same element
    /// (the element was broken around a block): it has no start edge.
    pub const NO_START: u32 = 1 << 10;
    /// An inline box that is continued by a later box: it has no end edge.
    pub const NO_END: u32 = 1 << 11;
    /// A block container with inline-level children that make no line box
    /// (only collapsible white space and empty inline boxes).
    pub const IFC_EMPTY: u32 = 1 << 12;
    /// Text made only of collapsible white space.
    pub const WS_ONLY: u32 = 1 << 13;
    /// Taken out of the tree.
    pub const DEAD: u32 = 1 << 14;
    /// The box of a `::before` pseudo-element.
    pub const BEFORE: u32 = 1 << 15;
    /// The box of an `::after` pseudo-element.
    pub const AFTER: u32 = 1 << 16;
    /// A forced line break (`br`).
    pub const BREAK: u32 = 1 << 17;
    /// A list marker placed outside the principal box.
    pub const OUTSIDE: u32 = 1 << 18;
    /// A replaced box with no picture: draws its alternative text or
    /// nothing.
    pub const NO_IMAGE: u32 = 1 << 19;
    /// The root element's box.
    pub const ROOT: u32 = 1 << 20;
    /// The `body` element's box of an HTML document.
    pub const BODY: u32 = 1 << 21;
    /// A table header group / footer group.
    /// Text of nothing but white space, whatever `white-space` makes of
    /// it: it makes no box between table boxes (17.2.1).
    pub const SPACES: u32 = 1 << 22;
    pub const HEADER: u32 = 1 << 23;
    pub const FOOTER: u32 = 1 << 24;
    /// Layout gave this box a position (boxes that never got one are not
    /// reported or painted).
    pub const PLACED: u32 = 1 << 25;
    /// A text box generated from `content` or a marker, not from a text
    /// node.
    pub const GENERATED: u32 = 1 << 26;
    /// The first-letter part of a text.
    pub const FIRST_LETTER: u32 = 1 << 27;
    /// A block that was wrapped around the pieces of a broken inline box
    /// or around inline content next to blocks.
    pub const WRAPS_INLINE: u32 = 1 << 28;
    /// A table grid box or a cell in the collapsing borders model: its
    /// borders are drawn with the table's.
    pub const COLLAPSED: u32 = 1 << 29;
    /// A cell with nothing in it (`empty-cells`).
    pub const EMPTY_CELL: u32 = 1 << 30;
    /// An absolutely or fixed positioned element whose hypothetical static
    /// box (before blockification) would be block-level (10.3.7, 10.6.4).
    pub const WAS_BLOCK: u32 = 1 << 31;

    pub const FLOAT: u32 = FLOAT_LEFT | FLOAT_RIGHT;
    pub const OUT_OF_FLOW: u32 = FLOAT | ABS | FIXED;
    pub const POSITIONED_OUT: u32 = ABS | FIXED;
}

/// One box. Geometry is filled in by layout: first relative to the
/// border box of the nearest ancestor that is not an inline box, and
/// made absolute (page coordinates) at the end.
#[derive(Clone, Debug)]
pub(crate) struct LBox {
    pub parent: BoxId,
    pub first_child: BoxId,
    pub last_child: BoxId,
    pub prev: BoxId,
    pub next: BoxId,
    /// The DOM node this box came from, or `None` for an anonymous box.
    pub node: Option<NodeId>,
    /// Index into [`Tree::styles`].
    pub style: u32,
    pub kind: Kind,
    pub flags: u32,
    /// Kind-dependent: text boxes keep the range of their source text
    /// here while the tree is built; replaced boxes and markers their
    /// picture; cells their row span.
    pub a: u32,
    /// Kind-dependent: see `a`; cells their column span.
    pub b: u32,
    /// Block containers with inline children: their inline items.
    pub items: (u32, u32),
    /// Block containers with inline children: their line boxes.
    pub lines: (u32, u32),
    /// Border box.
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// Used margins: top, right, bottom, left.
    pub margin: [f32; 4],
    /// Used padding.
    pub pad: [f32; 4],
    /// Used border widths.
    pub bor: [f32; 4],
    /// Distance from the top of the border box to the first baseline
    /// inside, if there is one (`NAN` otherwise).
    pub first_baseline: f32,
    /// The same for the last baseline.
    pub last_baseline: f32,
}

pub(crate) const TOP: usize = 0;
pub(crate) const RIGHT: usize = 1;
pub(crate) const BOTTOM: usize = 2;
pub(crate) const LEFT: usize = 3;

impl LBox {
    pub(crate) fn new(kind: Kind, node: Option<NodeId>, style: u32, flags: u32) -> LBox {
        LBox {
            parent: NIL,
            first_child: NIL,
            last_child: NIL,
            prev: NIL,
            next: NIL,
            node,
            style,
            kind,
            flags,
            a: 0,
            b: 0,
            items: (0, 0),
            lines: (0, 0),
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
            margin: [0.0; 4],
            pad: [0.0; 4],
            bor: [0.0; 4],
            first_baseline: f32::NAN,
            last_baseline: f32::NAN,
        }
    }

    #[inline]
    pub(crate) fn has(&self, bits: u32) -> bool {
        self.flags & bits != 0
    }

    /// Floated or absolutely positioned.
    #[inline]
    pub(crate) fn out_of_flow(&self) -> bool {
        self.flags & flag::OUT_OF_FLOW != 0
    }

    /// Padding plus border on one side.
    #[inline]
    pub(crate) fn inset(&self, side: usize) -> f32 {
        self.pad[side] + self.bor[side]
    }

    /// The width of the content box.
    #[inline]
    pub(crate) fn content_w(&self) -> f32 {
        (self.w - self.inset(LEFT) - self.inset(RIGHT)).max(0.0)
    }

    /// The height of the content box.
    #[inline]
    pub(crate) fn content_h(&self) -> f32 {
        (self.h - self.inset(TOP) - self.inset(BOTTOM)).max(0.0)
    }
}

/// One piece of an inline formatting context, in document order.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Item {
    pub kind: ItemKind,
    /// The box the item belongs to.
    pub box_id: BoxId,
    /// Text: byte range in [`Tree::text`].
    pub start: u32,
    pub len: u32,
    /// Text: index of the first character's advance in
    /// [`Tree::advances`]; one entry per `char`.
    pub adv: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(crate) enum ItemKind {
    /// A run of text of one text box without forced breaks or tabs.
    Text,
    /// A forced line break.
    Break,
    /// A preserved tab.
    Tab,
    /// The start of an inline box.
    Open,
    /// The end of an inline box.
    Close,
    /// An inline-block, inline table or inline replaced element.
    Atomic,
    /// A float inside inline content.
    Float,
    /// An absolutely positioned box inside inline content.
    Abs,
    /// A list marker.
    Marker,
}

/// What layout needs to know about a font: no handle, plain numbers, so
/// that layout can run on another thread than the one the fonts live on.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct FontInfo {
    /// Rounded to whole pixels, as browsers do.
    pub ascent: f32,
    pub descent: f32,
    /// `ascent + descent + line gap`, each rounded: the `normal` line
    /// height.
    pub line_spacing: f32,
    pub x_height: f32,
    pub size: f32,
    pub space: f32,
    pub underline_offset: f32,
    pub underline_thickness: f32,
    pub strike_offset: f32,
}

/// The intrinsic size of a picture.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ImageInfo {
    pub width: f32,
    pub height: f32,
}

/// The background picture of a style.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BgInfo {
    /// The picture to draw when unscaled: the page's, or for a small picture
    /// that repeats one made of several copies of it (fewer to draw).
    pub image: u32,
    /// The original un-tiled source picture (used when `background-size` scales it).
    pub raw_image: u32,
    /// The size of the page's picture.
    pub w: f32,
    pub h: f32,
    /// The size of the picture to draw.
    pub tile_w: f32,
    pub tile_h: f32,
}

/// Everything layout works on. Holds no font or image handle.
pub(crate) struct Tree {
    pub boxes: Vec<LBox>,
    pub styles: Vec<ComputedStyle>,
    /// For each style, the font it selects (index into `fonts`).
    pub style_font: Vec<u32>,
    pub fonts: Vec<FontInfo>,
    /// For each style, its background picture if it has one.
    pub style_bg: Vec<Option<BgInfo>>,
    pub images: Vec<ImageInfo>,
    /// The text of every text item after white-space processing and
    /// `text-transform`.
    pub text: String,
    pub items: Vec<Item>,
    pub advances: Vec<f32>,
    pub viewport: (f32, f32),
    /// The deepest nesting of boxes.
    pub max_depth: u32,
    /// Element names, for the dump; entry 0 is empty.
    pub names: Vec<Box<str>>,
    /// For each box, the name of its element (index into `names`).
    pub box_name: Vec<u16>,
    /// Block-level boxes that were inside an inline box, which was broken
    /// around them (9.2.1.1), with the node of that inline box: they
    /// count among the boxes of its element.
    pub in_inline: Vec<(BoxId, u32)>,
    /// `(ifc_block, fl_inline_box)` pairs for blocks whose first formatted
    /// line is matched by one or more `::first-line` rules (outer-to-inner).
    pub first_line_boxes: Vec<(BoxId, BoxId)>,
    /// `(orig_text_box, styled_text_box)` sorted by `orig_text_box`, giving
    /// the `::first-line`-inherited replacement box for text on line 0.
    pub first_line_text: Vec<(BoxId, BoxId)>,
    /// Form controls drawn as replaced boxes (`LBox::b` minus
    /// [`CONTROL_BASE`](crate::controls::CONTROL_BASE)).
    pub controls: Vec<crate::controls::Control>,
    /// Where the pieces of joined text fragments start (see `words.rs`).
    pub joins: Vec<crate::words::Join>,
    /// The page has vertical text (`vertical.rs`): fonts of vertical
    /// styles are set on their central baseline.
    pub vertical: bool,
    /// Vertical pages: the horizontal advance of every upright character,
    /// by its index in `advances` (which then holds its vertical one).
    pub upright: std::collections::HashMap<u32, f32>,
    /// Vertical pages: the horizontal width of text set with
    /// `text-combine-upright`, by the index of its first advance.
    pub combined: std::collections::HashMap<u32, f32>,
}

impl Tree {
    /// The form control a replaced box draws, if it is one.
    pub(crate) fn control(&self, id: BoxId) -> Option<&crate::controls::Control> {
        let b = self.boxes.get(id as usize)?;
        if b.kind != Kind::Replaced || b.a != crate::fonts::NO_IMAGE {
            return None;
        }
        let index = b.b.checked_sub(crate::controls::CONTROL_BASE)?;
        self.controls.get(index as usize)
    }

    pub(crate) fn first_line_boxes_of(&self, block: BoxId) -> Vec<BoxId> {
        if self.first_line_boxes.is_empty() {
            return Vec::new();
        }
        self.first_line_boxes
            .iter()
            .filter(|&&(b, _)| b == block)
            .map(|&(_, fl)| fl)
            .collect()
    }

    #[inline]
    pub(crate) fn is_first_line_box(&self, id: BoxId) -> bool {
        !self.first_line_boxes.is_empty()
            && self.first_line_boxes.iter().any(|&(_, fl)| fl == id)
    }

    #[inline]
    pub(crate) fn first_line_text_of(&self, id: BoxId) -> Option<BoxId> {
        if self.first_line_text.is_empty() {
            return None;
        }
        self.first_line_text
            .binary_search_by_key(&id, |&(orig, _)| orig)
            .ok()
            .map(|idx| self.first_line_text[idx].1)
    }
    #[inline]
    pub(crate) fn style(&self, id: BoxId) -> &ComputedStyle {
        let index = self.boxes[id as usize].style as usize;
        &self.styles[index.min(self.styles.len() - 1)]
    }

    /// The metrics of a box's font as layout uses them: in vertical text
    /// set on the central baseline, ascent and descent are each half the
    /// em box (CSS Inline 3, `dominant-baseline: central`).
    #[inline]
    pub(crate) fn font(&self, id: BoxId) -> FontInfo {
        let mut info = self.font_raw(id);
        if self.vertical && crate::vertical::central(self.style(id)) {
            let half = (info.ascent + info.descent) / 2.0;
            info.ascent = half;
            info.descent = half;
        }
        info
    }

    /// The metrics of a box's font, as the font has them.
    #[inline]
    pub(crate) fn font_raw(&self, id: BoxId) -> FontInfo {
        let style = self.boxes[id as usize].style as usize;
        let font = self.style_font.get(style).copied().unwrap_or(0) as usize;
        self.fonts.get(font).copied().unwrap_or_default()
    }

    #[inline]
    pub(crate) fn font_id(&self, id: BoxId) -> u32 {
        let style = self.boxes[id as usize].style as usize;
        self.style_font.get(style).copied().unwrap_or(0)
    }

    #[inline]
    pub(crate) fn background(&self, id: BoxId) -> Option<BgInfo> {
        let style = self.boxes[id as usize].style as usize;
        self.style_bg.get(style).copied().flatten()
    }

    /// The line height of a box's style: `normal` is the font's spacing.
    pub(crate) fn line_height(&self, id: BoxId) -> f32 {
        match self.style(id).line_height_px() {
            Some(px) => px.max(0.0),
            None => self.font(id).line_spacing,
        }
    }

    /// Appends `child` to `parent`'s children.
    pub(crate) fn append(&mut self, parent: BoxId, child: BoxId) {
        let last = self.boxes[parent as usize].last_child;
        {
            let c = &mut self.boxes[child as usize];
            c.parent = parent;
            c.prev = last;
            c.next = NIL;
        }
        if last == NIL {
            self.boxes[parent as usize].first_child = child;
        } else {
            self.boxes[last as usize].next = child;
        }
        self.boxes[parent as usize].last_child = child;
    }

    /// Inserts `child` into `parent` before `before` (`NIL`: at the end).
    pub(crate) fn insert_before(&mut self, parent: BoxId, child: BoxId, before: BoxId) {
        if before == NIL {
            self.append(parent, child);
            return;
        }
        let prev = self.boxes[before as usize].prev;
        {
            let c = &mut self.boxes[child as usize];
            c.parent = parent;
            c.prev = prev;
            c.next = before;
        }
        self.boxes[before as usize].prev = child;
        if prev == NIL {
            self.boxes[parent as usize].first_child = child;
        } else {
            self.boxes[prev as usize].next = child;
        }
    }

    /// Takes `child` out of its parent's children. Its own children stay
    /// with it.
    pub(crate) fn unlink(&mut self, child: BoxId) {
        let (parent, prev, next) = {
            let c = &self.boxes[child as usize];
            (c.parent, c.prev, c.next)
        };
        if parent == NIL {
            return;
        }
        if prev == NIL {
            self.boxes[parent as usize].first_child = next;
        } else {
            self.boxes[prev as usize].next = next;
        }
        if next == NIL {
            self.boxes[parent as usize].last_child = prev;
        } else {
            self.boxes[next as usize].prev = prev;
        }
        let c = &mut self.boxes[child as usize];
        c.parent = NIL;
        c.prev = NIL;
        c.next = NIL;
    }

    /// The nearest ancestor that is not an inline box: the box whose
    /// border box positions are measured from.
    pub(crate) fn offset_parent(&self, id: BoxId) -> BoxId {
        let mut at = self.boxes[id as usize].parent;
        let mut guard = 0usize;
        while at != NIL && self.boxes[at as usize].kind == Kind::Inline {
            at = self.boxes[at as usize].parent;
            guard += 1;
            if guard > self.boxes.len() {
                return NIL;
            }
        }
        at
    }
}

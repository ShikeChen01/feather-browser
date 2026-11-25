//! Block-level layout: CSS 2.1 chapters 8 (margins and their collapsing),
//! 9.4.1 and 9.5 (block formatting contexts and floats), 9.3 and 9.6 to
//! 9.8 (positioning), 10.3 and 10.6 (widths and heights).
//!
//! # How margins collapse here
//!
//! A block formatting context is laid out top to bottom with two numbers
//! ([`Bfc`]): the position of the last edge that nothing collapses
//! across (`y`), and the margins met since (`margin`, a [`Strut`]: the
//! largest positive and the most negative). A box's top border edge is at
//! `y + margin.sum()`.
//!
//! The top margin of a box can collapse with margins that come later in
//! the document: those of its first child, of that child's first child,
//! and, through empty boxes, of what follows them. Floats inside the box
//! need its position before any of that is laid out, so the margins that
//! will join are gathered first, by looking ahead ([`Layout::chain`]).
//! Collapsing is "take the maximum", so adding the same margin again when
//! the child is really laid out changes nothing.

use feather_style::{
    BoxSizing, Clear, ComputedStyle, Direction, LengthPercentageAuto, MaxSize, Size,
};

use crate::floats::{FloatCtx, FloatSide};
use crate::tree::{BOTTOM, BoxId, Kind, LEFT, NIL, RIGHT, TOP, Tree, flag};

/// A line box.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Line {
    /// The block container the line belongs to.
    pub block: BoxId,
    pub first: u32,
    pub count: u32,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// The y coordinate of the baseline (same origin as `y`).
    pub baseline: f32,
    /// False for a line with nothing on it that makes a line box
    /// (9.4.2): it has no height and is not a line for any other purpose.
    pub real: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(crate) enum FragKind {
    /// Part of a text box on one line.
    Text,
    /// Part of an inline box on one line.
    Box,
    /// An inline-block, inline table or inline replaced element.
    Atomic,
    /// A list marker.
    Marker,
}

/// Bits of [`Frag::flags`].
pub(crate) mod frag_flag {
    /// The piece has the inline box's start edge (left border).
    pub const START: u8 = 1;
    /// The piece has the inline box's end edge.
    pub const END: u8 = 2;
}

/// A piece of inline content placed on a line.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Frag {
    pub kind: FragKind,
    pub flags: u8,
    pub box_id: BoxId,
    /// Text: the content area (font ascent to descent). Inline box: its
    /// border box.
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// The y coordinate of the text's baseline.
    pub baseline: f32,
    /// Text: byte range in the tree's text, and where its advances are.
    pub start: u32,
    pub len: u32,
    pub adv: u32,
    /// Extra width given to every space by `text-align: justify`.
    pub justify: f32,
}

/// Adjoining margins: the largest positive and the most negative.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Strut {
    pub pos: f32,
    pub neg: f32,
}

impl Strut {
    pub(crate) fn of(margin: f32) -> Strut {
        let mut strut = Strut::default();
        strut.add(margin);
        strut
    }

    pub(crate) fn add(&mut self, margin: f32) {
        if margin > self.pos {
            self.pos = margin;
        } else if margin < self.neg {
            self.neg = margin;
        }
    }

    pub(crate) fn merge(&mut self, other: Strut) {
        self.pos = self.pos.max(other.pos);
        self.neg = self.neg.min(other.neg);
    }

    pub(crate) fn sum(&self) -> f32 {
        self.pos + self.neg
    }
}

/// The state of a block formatting context while its contents are laid
/// out.
pub(crate) struct Bfc {
    pub floats: FloatCtx,
    pub y: f32,
    pub margin: Strut,
}

impl Bfc {
    pub(crate) fn new() -> Bfc {
        Bfc {
            floats: FloatCtx::new(),
            y: 0.0,
            margin: Strut::default(),
        }
    }
}

/// The containing block of the boxes being laid out: the content box of
/// a block container.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Cb {
    pub w: f32,
    /// The height if it does not depend on the contents.
    pub h: Option<f32>,
    /// Where the content box is in the block formatting context.
    pub bx: f32,
    pub by: f32,
    /// Where the content box is from the border box origin of the box
    /// positions are stored against.
    pub px: f32,
    pub py: f32,
    pub rtl: bool,
}

/// What laying out the contents of a block container found.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Flow {
    /// Nothing in flow has a height: margins collapse through.
    pub all_collapsed: bool,
    /// The bottom border edge of the last in-flow box that has one, in
    /// the formatting context.
    pub last_bottom: f32,
}

/// An absolutely positioned box waiting for its containing block.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PendingAbs {
    pub box_id: BoxId,
    /// The box that establishes the containing block (0: the viewport).
    pub cb: BoxId,
    /// The box that lays the pending box out: `cb`, or for an inline
    /// `cb` the block container its lines are in.
    pub drain: BoxId,
    /// The static position, from the border box origin of `from`.
    pub from: BoxId,
    pub sx: f32,
    pub sy: f32,
}

#[derive(Clone, Copy)]
struct ChainMemo {
    width: f32,
    strut: Strut,
    passes: bool,
    valid: bool,
}

/// Resolved margins (`None`: auto), padding and border widths.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Edges {
    pub margin: [Option<f32>; 4],
    pub pad: [f32; 4],
    pub bor: [f32; 4],
}

impl Edges {
    pub(crate) fn h_inset(&self) -> f32 {
        self.pad[LEFT] + self.pad[RIGHT] + self.bor[LEFT] + self.bor[RIGHT]
    }

    pub(crate) fn v_inset(&self) -> f32 {
        self.pad[TOP] + self.pad[BOTTOM] + self.bor[TOP] + self.bor[BOTTOM]
    }

    pub(crate) fn m(&self, side: usize) -> f32 {
        self.margin[side].unwrap_or(0.0)
    }
}

/// A used border width: whole device pixels, and at least one for any
/// border that is there (as browsers snap them).
pub(crate) fn snap_border(width: f32) -> f32 {
    if !(width > 0.0) {
        0.0
    } else if width < 1.0 {
        1.0
    } else {
        width.floor()
    }
}

pub(crate) fn fin(value: f32) -> f32 {
    if value.is_finite() { value } else { 0.0 }
}

pub(crate) struct Layout<'t> {
    pub t: &'t mut Tree,
    pub lines: Vec<Line>,
    pub frags: Vec<Frag>,
    /// Preferred minimum and preferred widths of the contents of each
    /// box (`NAN`: not computed yet).
    pub intrinsic: Vec<[f32; 2]>,
    chain: Vec<ChainMemo>,
    pub pending_abs: Vec<PendingAbs>,
    /// For boxes laid out as part of a line (inline-blocks, floats): the
    /// containing block size they were last laid out for.
    pub laid_out: Vec<[f32; 2]>,
    pub scratch: crate::inline::Scratch,
    pub tables: crate::table::TableScratch,
}

impl<'t> Layout<'t> {
    pub(crate) fn new(tree: &'t mut Tree) -> Layout<'t> {
        let count = tree.boxes.len();
        Layout {
            t: tree,
            lines: Vec::new(),
            frags: Vec::new(),
            intrinsic: vec![[f32::NAN; 2]; count],
            chain: vec![
                ChainMemo {
                    width: 0.0,
                    strut: Strut::default(),
                    passes: false,
                    valid: false,
                };
                count
            ],
            pending_abs: Vec::new(),
            laid_out: vec![[f32::NAN; 2]; count],
            scratch: crate::inline::Scratch::default(),
            tables: crate::table::TableScratch::default(),
        }
    }

    /// Lays out the whole tree.
    pub(crate) fn run(&mut self) {
        if self.t.boxes.is_empty() {
            return;
        }
        let (vw, vh) = self.t.viewport;
        {
            let viewport = &mut self.t.boxes[0];
            viewport.x = 0.0;
            viewport.y = 0.0;
            viewport.w = vw;
            viewport.h = vh;
            viewport.flags |= flag::PLACED;
        }
        let cb = Cb {
            w: vw,
            h: Some(vh),
            bx: 0.0,
            by: 0.0,
            px: 0.0,
            py: 0.0,
            rtl: false,
        };
        let mut bfc = Bfc::new();
        let mut child = self.t.boxes[0].first_child;
        while child != NIL {
            let next = self.t.boxes[child as usize].next;
            self.block_level(child, &cb, &mut bfc);
            child = next;
        }
        self.drain_abs(0, 0);
    }

    // ----- values -----

    #[inline]
    pub(crate) fn style(&self, id: BoxId) -> &ComputedStyle {
        self.t.style(id)
    }

    /// Margins, padding and borders of a box whose containing block is
    /// `cb_w` wide (percentages of all four sides refer to that width).
    pub(crate) fn edges(&self, id: BoxId, cb_w: f32) -> Edges {
        let b = &self.t.boxes[id as usize];
        let style = self.t.style(id);
        let kind = b.kind;
        let basis = fin(cb_w);
        let mut edges = Edges {
            margin: [Some(0.0); 4],
            pad: [0.0; 4],
            bor: [0.0; 4],
        };
        let has_margin = !matches!(
            kind,
            Kind::Table
                | Kind::RowGroup
                | Kind::Row
                | Kind::Cell
                | Kind::ColGroup
                | Kind::Col
                | Kind::Viewport
        );
        if has_margin {
            let m = &style.margin;
            edges.margin = [
                m.top.resolve(basis).map(fin),
                m.right.resolve(basis).map(fin),
                m.bottom.resolve(basis).map(fin),
                m.left.resolve(basis).map(fin),
            ];
        }
        let has_box = !matches!(
            kind,
            Kind::TableWrapper
                | Kind::RowGroup
                | Kind::Row
                | Kind::ColGroup
                | Kind::Col
                | Kind::Viewport
        );
        if has_box {
            let p = &style.padding;
            edges.pad = [
                fin(p.top.resolve(basis)).max(0.0),
                fin(p.right.resolve(basis)).max(0.0),
                fin(p.bottom.resolve(basis)).max(0.0),
                fin(p.left.resolve(basis)).max(0.0),
            ];
            let w = style.border_widths();
            edges.bor = [
                snap_border(w.top),
                snap_border(w.right),
                snap_border(w.bottom),
                snap_border(w.left),
            ];
        }
        edges
    }

    pub(crate) fn store_edges(&mut self, id: BoxId, edges: &Edges) {
        let b = &mut self.t.boxes[id as usize];
        b.pad = edges.pad;
        b.bor = edges.bor;
        b.margin = [
            edges.m(TOP),
            edges.m(RIGHT),
            edges.m(BOTTOM),
            edges.m(LEFT),
        ];
    }

    /// A `width`/`height` value as a content-box size; `None` for `auto`
    /// and for a percentage of something unknown.
    pub(crate) fn size_value(
        &self,
        size: &Size,
        basis: Option<f32>,
        border_box: bool,
        inset: f32,
    ) -> Option<f32> {
        let value = match size {
            Size::Px(px) => *px,
            Size::Percent(_) | Size::Calc(_) => size.resolve(basis?)?,
            _ => return None,
        };
        let value = fin(value);
        Some(if border_box {
            (value - inset).max(0.0)
        } else {
            value.max(0.0)
        })
    }

    pub(crate) fn max_value(
        &self,
        size: &MaxSize,
        basis: Option<f32>,
        border_box: bool,
        inset: f32,
    ) -> Option<f32> {
        let value = match size {
            MaxSize::Px(px) => *px,
            MaxSize::Percent(_) | MaxSize::Calc(_) => size.resolve(basis?)?,
            _ => return None,
        };
        let value = fin(value);
        Some(if border_box {
            (value - inset).max(0.0)
        } else {
            value.max(0.0)
        })
    }

    /// The used `width` of a style (content box), with its limits.
    pub(crate) fn widths(
        &self,
        id: BoxId,
        cb_w: f32,
        inset: f32,
    ) -> (Option<f32>, f32, Option<f32>) {
        let style = self.t.style(id);
        let border_box = style.size.box_sizing == BoxSizing::BorderBox;
        let basis = Some(fin(cb_w));
        let width = self.size_value(&style.size.width, basis, border_box, inset);
        let min = self
            .size_value(&style.size.min_width, basis, border_box, inset)
            .unwrap_or(0.0);
        let max = self.max_value(&style.size.max_width, basis, border_box, inset);
        (width, min, max)
    }

    pub(crate) fn heights(
        &self,
        id: BoxId,
        cb_h: Option<f32>,
        inset: f32,
    ) -> (Option<f32>, f32, Option<f32>) {
        let style = self.t.style(id);
        let border_box = style.size.box_sizing == BoxSizing::BorderBox;
        let height = self.size_value(&style.size.height, cb_h, border_box, inset);
        let min = self
            .size_value(&style.size.min_height, cb_h, border_box, inset)
            .unwrap_or(0.0);
        let max = self.max_value(&style.size.max_height, cb_h, border_box, inset);
        (height, min, max)
    }

    pub(crate) fn clamp(value: f32, min: f32, max: Option<f32>) -> f32 {
        let value = match max {
            Some(max) => value.min(max),
            None => value,
        };
        value.max(min)
    }

    fn is_rtl(&self, id: BoxId) -> bool {
        self.t.style(id).text.direction == Direction::Rtl
    }

    /// True for a box that lays its children out in its parent's block
    /// formatting context: a block that does not start a new one.
    fn is_plain_block(&self, id: BoxId) -> bool {
        let b = &self.t.boxes[id as usize];
        b.kind == Kind::Block && !b.has(flag::BFC)
    }

    // ----- 10.3.3: block-level, non-replaced, in normal flow -----

    /// Solves the width equation of 10.3.3 for a content width (`None`:
    /// `auto`). Returns margin-left, margin-right and the content width.
    fn solve_block_width(
        edges: &Edges,
        width: Option<f32>,
        cb_w: f32,
        rtl: bool,
    ) -> (f32, f32, f32) {
        let inset = edges.h_inset();
        match width {
            None => {
                let ml = edges.m(LEFT);
                let mr = edges.m(RIGHT);
                let w = cb_w - ml - mr - inset;
                if w < 0.0 {
                    // Over-constrained: the end margin gives way.
                    if rtl {
                        (cb_w - mr - inset, mr, 0.0)
                    } else {
                        (ml, cb_w - ml - inset, 0.0)
                    }
                } else {
                    (ml, mr, w)
                }
            }
            Some(w) => {
                let fixed = inset + w + edges.m(LEFT) + edges.m(RIGHT);
                let (mut ml, mut mr) = (edges.margin[LEFT], edges.margin[RIGHT]);
                if fixed > cb_w {
                    // Auto margins are zero when the box is too wide.
                    ml = Some(ml.unwrap_or(0.0));
                    mr = Some(mr.unwrap_or(0.0));
                }
                let free = cb_w - inset - w;
                match (ml, mr) {
                    (None, None) => (free / 2.0, free - free / 2.0, w),
                    (None, Some(mr)) => (free - mr, mr, w),
                    (Some(ml), None) => (ml, free - ml, w),
                    (Some(ml), Some(mr)) => {
                        if rtl {
                            (free - mr, mr, w)
                        } else {
                            (ml, free - ml, w)
                        }
                    }
                }
            }
        }
    }

    /// 10.3.3 with the `min-width` and `max-width` rules of 10.4.
    pub(crate) fn block_width(
        &self,
        id: BoxId,
        edges: &Edges,
        cb_w: f32,
        rtl: bool,
    ) -> (f32, f32, f32) {
        let (width, min, max) = self.widths(id, cb_w, edges.h_inset());
        let mut solved = Self::solve_block_width(edges, width, cb_w, rtl);
        if let Some(max) = max
            && solved.2 > max
        {
            solved = Self::solve_block_width(edges, Some(max), cb_w, rtl);
        }
        if solved.2 < min {
            solved = Self::solve_block_width(edges, Some(min), cb_w, rtl);
        }
        solved
    }

    /// 10.3.5 and 10.3.9: the width of a float or inline-block. Auto
    /// margins are zero; an `auto` width shrinks to fit.
    pub(crate) fn shrink_width(&mut self, id: BoxId, edges: &Edges, cb_w: f32) -> f32 {
        let inset = edges.h_inset();
        let (width, min, max) = self.widths(id, cb_w, inset);
        let width = match width {
            Some(width) => width,
            None => {
                let available = cb_w - edges.m(LEFT) - edges.m(RIGHT) - inset;
                self.shrink_to_fit(id, available)
            }
        };
        Self::clamp(width, min, max)
    }

    /// `min(max(preferred minimum width, available width), preferred
    /// width)`.
    pub(crate) fn shrink_to_fit(&mut self, id: BoxId, available: f32) -> f32 {
        let [min, max] = self.content_intrinsic(id);
        min.max(available).min(max).max(0.0)
    }

    // ----- block-level boxes in flow -----

    /// Lays out one in-flow block-level box. Returns true if margins
    /// collapse through it (it has no height and nothing in it has).
    pub(crate) fn block_level(&mut self, id: BoxId, cb: &Cb, bfc: &mut Bfc) -> bool {
        let kind = self.t.boxes[id as usize].kind;
        match kind {
            Kind::Block if !self.t.boxes[id as usize].has(flag::BFC) => self.plain_block(id, cb, bfc),
            Kind::Block | Kind::Replaced | Kind::TableWrapper | Kind::Cell | Kind::Caption => {
                self.independent_block(id, cb, bfc);
                false
            }
            // Table parts outside a table do not happen (the tree builder
            // wraps them); anything else has no box of its own.
            _ => true,
        }
    }

    /// The margins that will collapse with the top margin of a box
    /// through its children: see the module comment. Returns the margins
    /// and whether they reach all the way through the children (every
    /// child in flow is empty).
    fn chain(
        &mut self,
        id: BoxId,
        content_w: f32,
        bfc: &Bfc,
        base: &Strut,
    ) -> (Strut, bool, bool) {
        let memo = self.chain[id as usize];
        if memo.valid && memo.width == content_w {
            return (memo.strut, memo.passes, true);
        }
        let b = &self.t.boxes[id as usize];
        if b.has(flag::INLINE_KIDS) {
            return (Strut::default(), b.has(flag::IFC_EMPTY), true);
        }
        let rtl = self.is_rtl(id);
        let mut strut = Strut::default();
        let mut passes = true;
        let mut cacheable = true;
        let mut floats_before = (false, false);
        let mut child = b.first_child;
        while child != NIL {
            let c = &self.t.boxes[child as usize];
            let next = c.next;
            if c.has(flag::ABS | flag::FIXED) || matches!(c.kind, Kind::Col | Kind::ColGroup) {
                child = next;
                continue;
            }
            if c.has(flag::FLOAT) {
                if c.has(flag::FLOAT_LEFT) {
                    floats_before.0 = true;
                } else {
                    floats_before.1 = true;
                }
                child = next;
                continue;
            }
            let plain = c.kind == Kind::Block && !c.has(flag::BFC);
            let clear = self.t.style(child).layout.clear;
            let edges = self.edges(child, content_w);
            let mut own = Strut::of(edges.m(TOP));
            let mut through = false;
            let top_open = plain && edges.pad[TOP] + edges.bor[TOP] == 0.0;
            if top_open {
                let inner_w = self.block_width(child, &edges, content_w, rtl).2;
                let mut inner_base = *base;
                inner_base.merge(strut);
                inner_base.merge(own);
                let (inner, inner_passes, inner_cacheable) =
                    self.chain(child, inner_w, bfc, &inner_base);
                own.merge(inner);
                through = inner_passes;
                cacheable &= inner_cacheable;
            }
            if clear != Clear::None {
                // Whether clearance appears depends on the floats placed
                // so far: the answer cannot be kept.
                cacheable = false;
                let (left, right) = clear_sides(clear);
                let pending = (left && floats_before.0) || (right && floats_before.1);
                let mut total = *base;
                total.merge(bfc.margin);
                total.merge(strut);
                total.merge(own);
                let hypothetical = bfc.y + total.sum();
                let needs = pending
                    || bfc
                        .floats
                        .clear_position(left, right)
                        .is_some_and(|position| position > hypothetical);
                if needs {
                    passes = false;
                    break;
                }
            }
            strut.merge(own);
            if !top_open || !through {
                passes = false;
                break;
            }
            // Margins collapse through the child only if it is empty in
            // every way (8.3.1).
            let (height, min_height, _) = self.heights(child, None, edges.v_inset());
            if edges.pad[BOTTOM] + edges.bor[BOTTOM] != 0.0
                || height.is_some_and(|height| height != 0.0)
                || min_height > 0.0
            {
                passes = false;
                break;
            }
            strut.add(edges.m(BOTTOM));
            child = next;
        }
        if cacheable {
            self.chain[id as usize] = ChainMemo {
                width: content_w,
                strut,
                passes,
                valid: true,
            };
        }
        (strut, passes, cacheable)
    }

    /// The clearance of 9.5.2 for a box with `clear` whose top margins
    /// are `start`: `None` when the box is already below the floats.
    fn clearance(&self, clear: Clear, bfc: &Bfc, start: &Strut) -> Option<f32> {
        if clear == Clear::None {
            return None;
        }
        let (left, right) = clear_sides(clear);
        let position = bfc.floats.clear_position(left, right)?;
        let mut collapsed = bfc.margin;
        collapsed.merge(*start);
        let hypothetical = bfc.y + collapsed.sum();
        if hypothetical >= position {
            return None;
        }
        // With clearance the margins before it and the box's own no
        // longer collapse: the border edge would be here without any.
        let separate = bfc.y + bfc.margin.sum() + start.sum();
        // The greater of what puts the border edge below the floats and
        // what puts it at its hypothetical position.
        Some((position - separate).max(hypothetical - separate))
    }

    /// A block box that takes part in its parent's block formatting
    /// context (10.3.3, 10.6.3, 8.3.1).
    fn plain_block(&mut self, id: BoxId, cb: &Cb, bfc: &mut Bfc) -> bool {
        let edges = self.edges(id, cb.w);
        let (ml, mr, width) = self.block_width(id, &edges, cb.w, cb.rtl);
        let top_inset = edges.pad[TOP] + edges.bor[TOP];
        let bottom_inset = edges.pad[BOTTOM] + edges.bor[BOTTOM];
        let top_open = top_inset == 0.0;

        // The margins at the top: the box's own and, when nothing
        // separates them, those of what it starts with.
        let mut start = Strut::of(edges.m(TOP));
        if top_open {
            let (inner, _, _) = self.chain(id, width, bfc, &start);
            start.merge(inner);
        }
        let clear = self.style(id).layout.clear;
        if let Some(clearance) = self.clearance(clear, bfc, &start) {
            bfc.y += bfc.margin.sum() + clearance;
            bfc.margin = Strut::default();
        }
        bfc.margin.merge(start);
        let top = bfc.y + bfc.margin.sum();
        if !top_open {
            // Padding or a border ends the run of adjoining margins: the
            // contents start below it.
            bfc.y = top + top_inset;
            bfc.margin = Strut::default();
        }

        let content_x = cb.bx + ml + edges.bor[LEFT] + edges.pad[LEFT];
        {
            let b = &mut self.t.boxes[id as usize];
            b.x = cb.px + ml;
            b.y = cb.py + (top - cb.by);
            b.w = width + edges.h_inset();
            b.margin = [edges.m(TOP), mr, edges.m(BOTTOM), ml];
            b.pad = edges.pad;
            b.bor = edges.bor;
            b.flags |= flag::PLACED;
        }
        self.relative_offset(id, cb);

        let (height, min_height, max_height) = self.heights(id, cb.h, edges.v_inset());
        let content_top = top + top_inset;
        let inner = Cb {
            w: width,
            h: height.map(|h| Self::clamp(h, min_height, max_height)),
            bx: content_x,
            by: content_top,
            px: edges.bor[LEFT] + edges.pad[LEFT],
            py: top_inset,
            rtl: self.is_rtl(id),
        };
        let mark = self.pending_abs.len();
        let flow = self.block_contents(id, &inner, bfc);

        let bottom_open = height.is_none() && bottom_inset == 0.0;
        // Pending margins that belong to the top of this box (everything
        // in it collapsed through) are above it, not inside it.
        let pending_is_top = top_open && flow.all_collapsed;
        let auto_height = if flow.all_collapsed {
            if top_open || bottom_open {
                0.0
            } else {
                bfc.margin.sum().max(0.0)
            }
        } else if bottom_open {
            flow.last_bottom - content_top
        } else {
            bfc.y + bfc.margin.sum() - content_top
        };
        let auto_height = auto_height.max(0.0);
        let used = Self::clamp(height.unwrap_or(auto_height), min_height, max_height);
        let clamped = height.is_none() && used != auto_height;
        let collapsed_through = top_open
            && bottom_open
            && flow.all_collapsed
            && used == 0.0
            && min_height == 0.0;
        self.finish_block(id, used + edges.v_inset());
        self.drain_abs(id, mark);
        if collapsed_through {
            bfc.margin.add(edges.m(BOTTOM));
            return true;
        }
        let bottom = content_top + used + bottom_inset;
        bfc.y = bottom;
        if bottom_open && !clamped && !pending_is_top {
            bfc.margin.add(edges.m(BOTTOM));
        } else {
            bfc.margin = Strut::of(edges.m(BOTTOM));
        }
        false
    }

    /// Sets the height of a block container and finds its baselines.
    pub(crate) fn finish_block(&mut self, id: BoxId, border_box_height: f32) {
        self.t.boxes[id as usize].h = border_box_height.max(0.0);
        let (first, last) = self.baselines(id);
        let b = &mut self.t.boxes[id as usize];
        b.first_baseline = first;
        b.last_baseline = last;
    }

    /// The first and last baselines in a block container, from the top
    /// of its border box (`NAN`: none).
    fn baselines(&self, id: BoxId) -> (f32, f32) {
        let b = &self.t.boxes[id as usize];
        if b.has(flag::INLINE_KIDS) {
            let (start, count) = b.lines;
            let lines = &self.lines[start as usize..(start + count) as usize];
            let first = lines.iter().find(|line| line.real);
            let last = lines.iter().rev().find(|line| line.real);
            return (
                first.map_or(f32::NAN, |line| line.baseline),
                last.map_or(f32::NAN, |line| line.baseline),
            );
        }
        let mut first = f32::NAN;
        let mut last = f32::NAN;
        let mut child = b.first_child;
        while child != NIL {
            let c = &self.t.boxes[child as usize];
            if !c.out_of_flow() && c.has(flag::PLACED) {
                let (cf, cl) = match c.kind {
                    Kind::Block | Kind::Cell | Kind::Caption | Kind::TableWrapper | Kind::Table => {
                        (c.first_baseline, c.last_baseline)
                    }
                    _ => (f32::NAN, f32::NAN),
                };
                if first.is_nan() && !cf.is_nan() {
                    first = c.y + cf;
                }
                if !cl.is_nan() {
                    last = c.y + cl;
                }
            }
            child = c.next;
        }
        (first, last)
    }

    /// Lays out the children of a block container in the given
    /// formatting context.
    pub(crate) fn block_contents(&mut self, id: BoxId, cb: &Cb, bfc: &mut Bfc) -> Flow {
        if self.t.boxes[id as usize].has(flag::INLINE_KIDS) {
            return self.inline_contents(id, cb, bfc);
        }
        let mut flow = Flow {
            all_collapsed: true,
            last_bottom: cb.by,
        };
        let mut child = self.t.boxes[id as usize].first_child;
        while child != NIL {
            let (next, flags, kind) = {
                let c = &self.t.boxes[child as usize];
                (c.next, c.flags, c.kind)
            };
            if flags & (flag::ABS | flag::FIXED) != 0 {
                // The static position: where the box would be as a
                // block here.
                let y = bfc.y + bfc.margin.sum();
                self.note_abs(child, id, cb.px, cb.py + (y - cb.by));
            } else if flags & flag::FLOAT != 0 {
                let top = bfc.y + bfc.margin.sum();
                self.float_box(child, cb, bfc, top);
            } else if matches!(kind, Kind::Col | Kind::ColGroup) {
                // No box.
            } else if !self.block_level(child, cb, bfc) {
                flow.all_collapsed = false;
                flow.last_bottom = bfc.y;
            }
            child = next;
        }
        flow
    }

    /// Lays out the contents of a box that starts a new block formatting
    /// context. Returns the height of the contents (10.6.7: floats
    /// count).
    pub(crate) fn bfc_contents(&mut self, id: BoxId, content_w: f32, content_h: Option<f32>) -> f32 {
        let (px, py) = {
            let b = &self.t.boxes[id as usize];
            (b.inset(LEFT), b.inset(TOP))
        };
        let cb = Cb {
            w: content_w,
            h: content_h,
            bx: 0.0,
            by: 0.0,
            px,
            py,
            rtl: self.is_rtl(id),
        };
        let mut bfc = Bfc::new();
        self.block_contents(id, &cb, &mut bfc);
        let mut height = (bfc.y + bfc.margin.sum()).max(0.0);
        if let Some(lowest) = bfc.floats.lowest() {
            height = height.max(lowest);
        }
        fin(height)
    }

    /// A block-level box that is laid out on its own: a block that
    /// starts a formatting context, a table, a replaced element. Its
    /// border box does not overlap floats (9.5).
    fn independent_block(&mut self, id: BoxId, cb: &Cb, bfc: &mut Bfc) {
        let edges = self.edges(id, cb.w);
        let start = Strut::of(edges.m(TOP));
        let clear = self.style(id).layout.clear;
        if let Some(clearance) = self.clearance(clear, bfc, &start) {
            bfc.y += bfc.margin.sum() + clearance;
            bfc.margin = Strut::default();
        }
        bfc.margin.merge(start);
        let mut top = bfc.y + bfc.margin.sum();
        bfc.margin = Strut::default();
        let kind = self.t.boxes[id as usize].kind;
        self.t.boxes[id as usize].pad = edges.pad;
        self.t.boxes[id as usize].bor = edges.bor;
        let mark = self.pending_abs.len();

        // Find a place beside or below the floats, and the width there.
        // The border box must not overlap a float's margin box; the
        // box's own margins may.
        let mut band_height = 0.0f32;
        let mut tries = 0;
        let (x, border_w, border_h) = loop {
            tries += 1;
            let probe = band_height.max(1.0);
            let touches = bfc.floats.touches(top, probe);
            let (x, border_w) = if !touches {
                let (ml, _, w) = self.independent_width(id, kind, &edges, cb.w, cb.w, cb.rtl);
                (cb.bx + ml, w)
            } else {
                let band = bfc.floats.band(top, probe, cb.bx, cb.bx + cb.w);
                let low = band.0.max(cb.bx + edges.m(LEFT));
                let high = band.1.min(cb.bx + cb.w - edges.m(RIGHT));
                let room = (high - low).max(0.0);
                // Margins that are not `auto` are already in `low` and
                // `high`; `auto` ones share what is left of the room.
                let mut inside = edges;
                for side in [LEFT, RIGHT] {
                    if inside.margin[side].is_some() {
                        inside.margin[side] = Some(0.0);
                    }
                }
                let (ml, _, w) = self.independent_width(id, kind, &inside, room, cb.w, cb.rtl);
                if w > room + 0.005
                    && let Some(next) = bfc.floats.next_bottom(top, probe)
                    && next > top
                    && tries < 10_000
                {
                    top = next;
                    continue;
                }
                (low + ml.max(0.0), w)
            };
            let border_h = self.independent_layout(id, kind, &edges, border_w, cb);
            // Taller than the band it was fitted to: make sure no float
            // further down is in the way.
            if !bfc.floats.is_empty() && border_h > probe && tries < 3 {
                let band = bfc.floats.band(top, border_h, cb.bx, cb.bx + cb.w);
                if band.0 > x + 0.005 || band.1 < x + border_w - 0.005 {
                    band_height = border_h;
                    continue;
                }
            }
            break (x, border_w, border_h);
        };
        let ml = x - cb.bx;
        let mr = cb.bx + cb.w - x - border_w;
        {
            let b = &mut self.t.boxes[id as usize];
            b.x = cb.px + (x - cb.bx);
            b.y = cb.py + (top - cb.by);
            b.w = border_w;
            b.h = border_h;
            b.margin = [edges.m(TOP), mr, edges.m(BOTTOM), ml];
            b.flags |= flag::PLACED;
        }
        self.relative_offset(id, cb);
        self.drain_abs(id, mark);
        bfc.y = top + border_h;
        bfc.margin = Strut::of(edges.m(BOTTOM));
    }

    /// The margins and border-box width of an independent block-level box
    /// in a space `room` wide. Percentages still refer to `cb_w`.
    fn independent_width(
        &mut self,
        id: BoxId,
        kind: Kind,
        edges: &Edges,
        room: f32,
        cb_w: f32,
        rtl: bool,
    ) -> (f32, f32, f32) {
        let inset = edges.h_inset();
        match kind {
            Kind::Replaced => {
                // 10.3.4: the width of 10.3.2, then the margins of 10.3.3.
                let (w, _) = self.replaced_size(id, edges, Some(cb_w), None);
                let (ml, mr, w) = Self::solve_block_width(edges, Some(w), room, rtl);
                (ml, mr, w + inset)
            }
            Kind::TableWrapper => {
                let available = room - edges.m(LEFT) - edges.m(RIGHT);
                let w = self.table_width(id, available.max(0.0), cb_w);
                let mut no_inset = *edges;
                no_inset.pad = [0.0; 4];
                no_inset.bor = [0.0; 4];
                let (ml, mr, w) = Self::solve_block_width(&no_inset, Some(w), room, rtl);
                (ml, mr, w)
            }
            _ => {
                let (width, min, max) = self.widths(id, cb_w, inset);
                let mut solved = Self::solve_block_width(edges, width, room, rtl);
                if let Some(max) = max
                    && solved.2 > max
                {
                    solved = Self::solve_block_width(edges, Some(max), room, rtl);
                }
                if solved.2 < min {
                    solved = Self::solve_block_width(edges, Some(min), room, rtl);
                }
                (solved.0, solved.1, solved.2 + inset)
            }
        }
    }

    /// Lays out the inside of an independent box of a known border-box
    /// width. Returns its border-box height.
    fn independent_layout(
        &mut self,
        id: BoxId,
        kind: Kind,
        edges: &Edges,
        border_w: f32,
        cb: &Cb,
    ) -> f32 {
        match kind {
            Kind::Replaced => {
                let (_, h) = self.replaced_size(id, edges, Some(cb.w), cb.h);
                h + edges.v_inset()
            }
            Kind::TableWrapper => self.table_layout(id, border_w, cb.w, cb.h),
            _ => {
                let content_w = (border_w - edges.h_inset()).max(0.0);
                self.t.boxes[id as usize].w = border_w;
                self.block_in_box(id, edges, content_w, cb.h)
            }
        }
    }

    /// Lays out the contents of a block container that starts its own
    /// formatting context, given its content width, and resolves its
    /// height (10.6.7). Returns the border-box height.
    pub(crate) fn block_in_box(
        &mut self,
        id: BoxId,
        edges: &Edges,
        content_w: f32,
        cb_h: Option<f32>,
    ) -> f32 {
        let (height, min_height, max_height) = self.heights(id, cb_h, edges.v_inset());
        let definite = height.map(|h| Self::clamp(h, min_height, max_height));
        {
            let b = &mut self.t.boxes[id as usize];
            b.pad = edges.pad;
            b.bor = edges.bor;
            b.w = content_w + edges.h_inset();
        }
        let auto_height = self.bfc_contents(id, content_w, definite);
        let used = Self::clamp(height.unwrap_or(auto_height), min_height, max_height);
        let border_h = used + edges.v_inset();
        self.finish_block(id, border_h);
        border_h
    }

    // ----- floats (9.5.1, 10.3.5, 10.6.6) -----

    /// Lays out a float and places it not above `min_top`.
    pub(crate) fn float_box(&mut self, id: BoxId, cb: &Cb, bfc: &mut Bfc, min_top: f32) {
        let (w, h) = self.float_size(id, cb);
        self.place_float(id, cb, bfc, min_top, w, h);
    }

    /// Lays out the inside of a float. Returns the size of its margin
    /// box.
    pub(crate) fn float_size(&mut self, id: BoxId, cb: &Cb) -> (f32, f32) {
        let edges = self.edges(id, cb.w);
        let kind = self.t.boxes[id as usize].kind;
        self.store_edges(id, &edges);
        let mark = self.pending_abs.len();
        let (border_w, border_h) = self.outer_layout(id, kind, &edges, cb);
        {
            let b = &mut self.t.boxes[id as usize];
            b.w = border_w;
            b.h = border_h;
        }
        self.drain_abs(id, mark);
        (
            border_w + edges.m(LEFT) + edges.m(RIGHT),
            border_h + edges.m(TOP) + edges.m(BOTTOM),
        )
    }

    /// Sizes and lays out a box that shrinks to fit (a float, an
    /// inline-block, an inline table or replaced element). Returns the
    /// border-box size.
    pub(crate) fn outer_layout(&mut self, id: BoxId, kind: Kind, edges: &Edges, cb: &Cb) -> (f32, f32) {
        match kind {
            Kind::Replaced => {
                let (w, h) = self.replaced_size(id, edges, Some(cb.w), cb.h);
                (w + edges.h_inset(), h + edges.v_inset())
            }
            Kind::TableWrapper => {
                let available = (cb.w - edges.m(LEFT) - edges.m(RIGHT)).max(0.0);
                let w = self.table_width(id, available, cb.w);
                let h = self.table_layout(id, w, cb.w, cb.h);
                (w, h)
            }
            _ => {
                let content_w = self.shrink_width(id, edges, cb.w);
                let border_h = self.block_in_box(id, edges, content_w, cb.h);
                (content_w + edges.h_inset(), border_h)
            }
        }
    }

    pub(crate) fn place_float(
        &mut self,
        id: BoxId,
        cb: &Cb,
        bfc: &mut Bfc,
        min_top: f32,
        margin_w: f32,
        margin_h: f32,
    ) {
        let side = if self.t.boxes[id as usize].has(flag::FLOAT_LEFT) {
            FloatSide::Left
        } else {
            FloatSide::Right
        };
        // A float with `clear` goes below the earlier floats it clears.
        let clear = self.style(id).layout.clear;
        let mut min_top = min_top;
        if clear != Clear::None {
            let (left, right) = clear_sides(clear);
            if let Some(position) = bfc.floats.clear_position(left, right) {
                min_top = min_top.max(position);
            }
        }
        let (x, y) = bfc.floats.place(
            side,
            margin_w.max(0.0),
            margin_h.max(0.0),
            min_top,
            cb.bx,
            cb.bx + cb.w,
        );
        {
            let b = &mut self.t.boxes[id as usize];
            b.x = cb.px + (x - cb.bx) + b.margin[LEFT];
            b.y = cb.py + (y - cb.by) + b.margin[TOP];
            b.flags |= flag::PLACED;
        }
        self.relative_offset(id, cb);
    }

    // ----- relative positioning (9.4.3) -----

    /// The offset `position: relative` moves a box by.
    pub(crate) fn relative_delta(&self, id: BoxId, cb_w: f32, cb_h: Option<f32>, rtl: bool) -> (f32, f32) {
        if !self.t.boxes[id as usize].has(flag::REL) {
            return (0.0, 0.0);
        }
        let style = self.t.style(id);
        let left = style.layout.left.resolve(cb_w);
        let right = style.layout.right.resolve(cb_w);
        let resolve_v = |value: &LengthPercentageAuto| match value {
            LengthPercentageAuto::Auto => None,
            LengthPercentageAuto::Px(px) => Some(*px),
            other => cb_h.and_then(|h| other.resolve(h)),
        };
        let top = resolve_v(&style.layout.top);
        let bottom = resolve_v(&style.layout.bottom);
        let dx = match (left, right) {
            (Some(left), Some(right)) => {
                if rtl {
                    -right
                } else {
                    left
                }
            }
            (Some(left), None) => left,
            (None, Some(right)) => -right,
            (None, None) => 0.0,
        };
        let dy = match (top, bottom) {
            (Some(top), _) => top,
            (None, Some(bottom)) => -bottom,
            (None, None) => 0.0,
        };
        (fin(dx), fin(dy))
    }

    fn relative_offset(&mut self, id: BoxId, cb: &Cb) {
        if !self.t.boxes[id as usize].has(flag::REL) {
            return;
        }
        let (dx, dy) = self.relative_delta(id, cb.w, cb.h, cb.rtl);
        let b = &mut self.t.boxes[id as usize];
        b.x += dx;
        b.y += dy;
    }

    // ----- absolute positioning (9.6, 10.3.7, 10.6.4) -----

    /// Remembers an absolutely positioned box and its static position
    /// (measured from the border box origin of `from`) until its
    /// containing block is known.
    pub(crate) fn note_abs(&mut self, id: BoxId, from: BoxId, sx: f32, sy: f32) {
        let fixed = self.t.boxes[id as usize].has(flag::FIXED);
        let mut cb = 0;
        if !fixed {
            let mut at = self.t.boxes[id as usize].parent;
            let mut guard = self.t.boxes.len();
            while at != NIL && guard > 0 {
                let b = &self.t.boxes[at as usize];
                if b.has(flag::REL | flag::ABS | flag::FIXED) {
                    cb = at;
                    break;
                }
                at = b.parent;
                guard -= 1;
            }
        }
        let drain = if self.t.boxes[cb as usize].kind == Kind::Inline {
            let parent = self.t.offset_parent(cb);
            if parent == NIL { 0 } else { parent }
        } else {
            cb
        };
        self.pending_abs.push(PendingAbs {
            box_id: id,
            cb,
            drain,
            from,
            sx,
            sy,
        });
    }

    /// Where the border box of `from` is, measured from the border box
    /// origin of its ancestor `to`.
    fn offset_between(&self, from: BoxId, to: BoxId) -> (f32, f32) {
        let (mut x, mut y) = (0.0, 0.0);
        let mut at = from;
        let mut guard = self.t.boxes.len();
        while at != to && at != NIL && guard > 0 {
            let b = &self.t.boxes[at as usize];
            if b.kind != Kind::Inline {
                x += b.x;
                y += b.y;
            }
            at = b.parent;
            guard -= 1;
        }
        (x, y)
    }

    /// Lays out the absolutely positioned boxes noted since `mark` whose
    /// containing block `id` establishes (or holds, for inline boxes).
    /// `id`'s size must be final.
    pub(crate) fn drain_abs(&mut self, id: BoxId, mark: usize) {
        if self.pending_abs.len() <= mark {
            return;
        }
        let mut index = mark;
        let mut keep = mark;
        // Boxes laid out here can note more (their own descendants whose
        // containing block is further up); those stay in the list.
        while index < self.pending_abs.len() {
            let pending = self.pending_abs[index];
            index += 1;
            if pending.drain != id {
                self.pending_abs[keep] = pending;
                keep += 1;
                continue;
            }
            self.abs_box(&pending, id);
        }
        // What the boxes laid out here noted was appended and visited by
        // the loop as the list grew. Close the gap.
        self.pending_abs.truncate(keep);
    }

    /// The padding box of the containing block `cb` for absolutely
    /// positioned boxes, measured from the border box origin of `holder`
    /// (`cb` itself, or the block container of an inline `cb`).
    fn abs_containing_rect(&self, cb: BoxId, holder: BoxId) -> (f32, f32, f32, f32) {
        let b = &self.t.boxes[cb as usize];
        if b.kind != Kind::Inline {
            return (
                b.bor[LEFT],
                b.bor[TOP],
                (b.w - b.bor[LEFT] - b.bor[RIGHT]).max(0.0),
                (b.h - b.bor[TOP] - b.bor[BOTTOM]).max(0.0),
            );
        }
        // 10.1: the box around the padding boxes of the first and the
        // last pieces of the inline box.
        let (start, count) = self.t.boxes[holder as usize].lines;
        let mut first: Option<&Frag> = None;
        let mut last: Option<&Frag> = None;
        for line in &self.lines[start as usize..(start + count) as usize] {
            for frag in &self.frags[line.first as usize..(line.first + line.count) as usize] {
                if frag.kind == FragKind::Box && frag.box_id == cb {
                    if first.is_none() {
                        first = Some(frag);
                    }
                    last = Some(frag);
                }
            }
        }
        let (Some(first), Some(last)) = (first, last) else {
            return (0.0, 0.0, 0.0, 0.0);
        };
        let left_border = if first.flags & frag_flag::START != 0 {
            b.bor[LEFT]
        } else {
            0.0
        };
        let right_border = if last.flags & frag_flag::END != 0 {
            b.bor[RIGHT]
        } else {
            0.0
        };
        let x0 = first.x + left_border;
        let y0 = first.y + b.bor[TOP];
        let x1 = last.x + last.w - right_border;
        let y1 = last.y + last.h - b.bor[BOTTOM];
        (x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0))
    }

    fn abs_box(&mut self, pending: &PendingAbs, holder: BoxId) {
        let id = pending.box_id;
        let (cx, cy, cw, ch) = if pending.cb == 0 {
            let (vw, vh) = self.t.viewport;
            (0.0, 0.0, vw, vh)
        } else {
            self.abs_containing_rect(pending.cb, holder)
        };
        // The static position, from the containing block's padding box.
        let (fx, fy) = self.offset_between(pending.from, holder);
        let static_x = fx + pending.sx - cx;
        let static_y = fy + pending.sy - cy;

        let edges = self.edges(id, cw);
        let kind = self.t.boxes[id as usize].kind;
        let style = self.t.style(id);
        let rtl_cb = if pending.cb == 0 {
            false
        } else {
            self.is_rtl(pending.cb)
        };
        let left = style.layout.left.resolve(cw).map(fin);
        let right = style.layout.right.resolve(cw).map(fin);
        let top = style.layout.top.resolve(ch).map(fin);
        let bottom = style.layout.bottom.resolve(ch).map(fin);
        let inset = edges.h_inset();
        self.store_edges(id, &edges);
        let mark = self.pending_abs.len();

        // ----- horizontal: 10.3.7 (10.3.8 for replaced) -----
        let (width, min_w, max_w) = match kind {
            Kind::Replaced => {
                let (w, _) = self.replaced_size(id, &edges, Some(cw), Some(ch));
                (Some(w), 0.0, None)
            }
            Kind::TableWrapper => (None, 0.0, None),
            _ => self.widths(id, cw, inset),
        };
        let solve = |this: &mut Self, width: Option<f32>| -> (f32, f32, f32, f32) {
            // Returns left, margin-left, content width, margin-right.
            let (ml, mr) = (edges.margin[LEFT], edges.margin[RIGHT]);
            match (left, width, right) {
                (None, None, None) => {
                    let (ml, mr) = (ml.unwrap_or(0.0), mr.unwrap_or(0.0));
                    let available = cw - static_x - ml - mr - inset;
                    let w = this.abs_fit(id, kind, available, cw);
                    (static_x, ml, w, mr)
                }
                (Some(left), Some(w), Some(right)) => {
                    let free = cw - left - right - inset - w;
                    match (ml, mr) {
                        (None, None) => {
                            if free < 0.0 {
                                if rtl_cb {
                                    (left, free, w, 0.0)
                                } else {
                                    (left, 0.0, w, free)
                                }
                            } else {
                                (left, free / 2.0, w, free - free / 2.0)
                            }
                        }
                        (None, Some(mr)) => (left, free - mr, w, mr),
                        (Some(ml), None) => (left, ml, w, free - ml),
                        (Some(ml), Some(mr)) => {
                            if rtl_cb {
                                // The left offset gives way.
                                (cw - right - mr - inset - w - ml, ml, w, mr)
                            } else {
                                (left, ml, w, mr)
                            }
                        }
                    }
                }
                _ => {
                    let (ml, mr) = (ml.unwrap_or(0.0), mr.unwrap_or(0.0));
                    match (left, width, right) {
                        (None, None, Some(right)) => {
                            let available = cw - right - ml - mr - inset;
                            let w = this.abs_fit(id, kind, available, cw);
                            (cw - right - mr - inset - w - ml, ml, w, mr)
                        }
                        (None, Some(w), None) => (static_x, ml, w, mr),
                        (Some(left), None, None) => {
                            let available = cw - left - ml - mr - inset;
                            let w = this.abs_fit(id, kind, available, cw);
                            (left, ml, w, mr)
                        }
                        (None, Some(w), Some(right)) => {
                            (cw - right - mr - inset - w - ml, ml, w, mr)
                        }
                        (Some(left), None, Some(right)) => {
                            let w = (cw - left - right - ml - mr - inset).max(0.0);
                            let w = if kind == Kind::TableWrapper {
                                this.table_width(id, w, cw)
                            } else {
                                w
                            };
                            (left, ml, w, mr)
                        }
                        (Some(left), Some(w), None) => (left, ml, w, mr),
                        _ => (static_x, ml, 0.0, mr),
                    }
                }
            }
        };
        let mut solved = solve(self, width);
        if let Some(max) = max_w
            && solved.2 > max
        {
            solved = solve(self, Some(max));
        }
        if solved.2 < min_w {
            solved = solve(self, Some(min_w));
        }
        let (left, ml, content_w, mr) = solved;

        // ----- contents -----
        let v_inset = edges.v_inset();
        let (height, min_h, max_h) = match kind {
            Kind::Replaced => {
                let (_, h) = self.replaced_size(id, &edges, Some(cw), Some(ch));
                (Some(h), 0.0, None)
            }
            Kind::TableWrapper => (None, 0.0, None),
            _ => self.heights(id, Some(ch), v_inset),
        };
        // A height fixed by `top` and `bottom` is known before the
        // contents are laid out (percentages inside refer to it).
        let stretched = match (top, height, bottom) {
            (Some(top), None, Some(bottom)) if kind != Kind::TableWrapper => Some(
                (ch - top - bottom - edges.m(TOP) - edges.m(BOTTOM) - v_inset).max(0.0),
            ),
            _ => None,
        };
        let auto_h = match kind {
            Kind::Replaced => height.unwrap_or(0.0),
            Kind::TableWrapper => {
                self.t.boxes[id as usize].w = content_w;
                self.table_layout(id, content_w, cw, Some(ch))
            }
            _ => {
                {
                    let b = &mut self.t.boxes[id as usize];
                    b.w = content_w + inset;
                }
                let definite = height
                    .or(stretched)
                    .map(|h| Self::clamp(h, min_h, max_h));
                self.bfc_contents(id, content_w, definite)
            }
        };

        // ----- vertical: 10.6.4 (10.6.5 for replaced) -----
        let solve_v = |height: Option<f32>| -> (f32, f32, f32, f32) {
            // Returns top, margin-top, content height, margin-bottom.
            let (mt, mb) = (edges.margin[TOP], edges.margin[BOTTOM]);
            match (top, height, bottom) {
                (None, None, None) => (static_y, mt.unwrap_or(0.0), auto_h, mb.unwrap_or(0.0)),
                (Some(top), Some(h), Some(bottom)) => {
                    let free = ch - top - bottom - v_inset - h;
                    match (mt, mb) {
                        (None, None) => (top, free / 2.0, h, free - free / 2.0),
                        (None, Some(mb)) => (top, free - mb, h, mb),
                        (Some(mt), None) => (top, mt, h, free - mt),
                        (Some(mt), Some(mb)) => (top, mt, h, mb),
                    }
                }
                _ => {
                    let (mt, mb) = (mt.unwrap_or(0.0), mb.unwrap_or(0.0));
                    match (top, height, bottom) {
                        (None, None, Some(bottom)) => {
                            (ch - bottom - mb - v_inset - auto_h - mt, mt, auto_h, mb)
                        }
                        (None, Some(h), None) => (static_y, mt, h, mb),
                        (Some(top), None, None) => (top, mt, auto_h, mb),
                        (None, Some(h), Some(bottom)) => {
                            (ch - bottom - mb - v_inset - h - mt, mt, h, mb)
                        }
                        (Some(top), None, Some(bottom)) => {
                            let h = if kind == Kind::TableWrapper {
                                auto_h
                            } else {
                                (ch - top - bottom - mt - mb - v_inset).max(0.0)
                            };
                            (top, mt, h, mb)
                        }
                        (Some(top), Some(h), None) => (top, mt, h, mb),
                        _ => (static_y, mt, auto_h, mb),
                    }
                }
            }
        };
        let mut solved_v = solve_v(height);
        if let Some(max) = max_h
            && solved_v.2 > max
        {
            solved_v = solve_v(Some(max));
        }
        if solved_v.2 < min_h {
            solved_v = solve_v(Some(min_h));
        }
        let (top, mt, content_h, mb) = solved_v;

        // From the padding box of the containing block to the box that
        // positions are stored against.
        let parent = self.t.offset_parent(id);
        let (ox, oy) = if parent == NIL {
            (0.0, 0.0)
        } else {
            self.offset_between(parent, holder)
        };
        let (border_w, border_h) = match kind {
            Kind::TableWrapper => (content_w, auto_h),
            _ => (content_w + inset, content_h + v_inset),
        };
        {
            let b = &mut self.t.boxes[id as usize];
            b.x = cx + left + ml - ox;
            b.y = cy + top + mt - oy;
            b.w = border_w;
            b.margin = [mt, mr, mb, ml];
            b.flags |= flag::PLACED;
        }
        if kind == Kind::TableWrapper || kind == Kind::Replaced {
            self.t.boxes[id as usize].h = border_h;
        } else {
            self.finish_block(id, border_h);
        }
        self.drain_abs(id, mark);
    }

    /// The shrink-to-fit width of an absolutely positioned box.
    fn abs_fit(&mut self, id: BoxId, kind: Kind, available: f32, cb_w: f32) -> f32 {
        match kind {
            Kind::TableWrapper => self.table_width(id, available.max(0.0), cb_w),
            _ => self.shrink_to_fit(id, available),
        }
    }
}

/// Which floats a `clear` value clears: left, right.
pub(crate) fn clear_sides(clear: Clear) -> (bool, bool) {
    match clear {
        Clear::None => (false, false),
        Clear::Left => (true, false),
        Clear::Right => (false, true),
        Clear::Both => (true, true),
    }
}

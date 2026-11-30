//! Inline formatting contexts: line boxes (CSS 2.1 sections 9.4.2, 10.8,
//! 16.1 to 16.6; CSS Text 3 sections 4.1.2 and 5 for what happens to
//! white space at the ends of lines and where lines may break).
//!
//! A block container's inline items are consumed left to right. Content
//! collects in a *pending* run until a break opportunity is reached,
//! where it is *committed* to the line if it fits; otherwise the line
//! ends before it. A line whose first run does not fit beside floats
//! moves down; one that does not fit at all overflows.

use feather_style::{Direction, OverflowWrap, TextAlign, UnicodeBidi, VerticalAlign, WordBreak};

use crate::bidi::{self, BidiClass, BidiInput};
use crate::breaks;
use crate::layout::{Bfc, Cb, Flow, Frag, FragKind, Layout, Line, Strut, fin, frag_flag};
use crate::lists;
use crate::tree::{BOTTOM, BoxId, ItemKind, Kind, LEFT, NIL, RIGHT, TOP, flag};

const EPSILON: f32 = 0.01;

/// Buffers reused from line to line and from block to block.
#[derive(Default)]
pub(crate) struct Scratch {
    pieces: Vec<Piece>,
    open: Vec<BoxId>,
    vinfo: Vec<VInfo>,
    vstack: Vec<VCtx>,
    subs: Vec<Sub>,
    xstack: Vec<XCtx>,
    /// Floats (their items) waiting for the end of the line.
    deferred: Vec<u32>,
    line_buf: Vec<Line>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PieceKind {
    Text,
    Open,
    Close,
    Atomic,
    Abs,
    Marker,
    Tab,
    Break,
}

/// Something on the line being built.
#[derive(Clone, Copy, Debug)]
struct Piece {
    kind: PieceKind,
    item: u32,
    box_id: BoxId,
    /// Text: byte and character offsets inside the item.
    b0: u32,
    b1: u32,
    c0: u32,
    c1: u32,
    w: f32,
}

#[derive(Clone, Copy, Debug)]
struct Cursor {
    item: u32,
    byte: u32,
    ch: u32,
}

/// The last thing put on the line, for finding break opportunities.
#[derive(Clone, Copy, Debug)]
enum Last {
    Nothing,
    Char {
        ch: char,
        earlier: Option<char>,
        wraps: bool,
    },
    Object {
        wraps: bool,
    },
}

/// The vertical place of a piece: the shift of its baseline (inline
/// boxes, text) or of its top (inline-blocks) from the baseline of the
/// aligned subtree it belongs to.
#[derive(Clone, Copy, Debug, Default)]
struct VInfo {
    shift: f32,
    sub: u32,
}

#[derive(Clone, Copy, Debug)]
struct VCtx {
    box_id: BoxId,
    shift: f32,
    sub: u32,
}

/// An aligned subtree (10.8.1): the root inline box and everything
/// aligned relative to it, or a subtree aligned to the line's top or
/// bottom.
#[derive(Clone, Copy, Debug)]
struct Sub {
    top: f32,
    bottom: f32,
    /// `vertical-align: top` (false: `bottom`); unused for the first.
    to_top: bool,
    /// The y of the subtree's baseline from the top of the line.
    baseline: f32,
}

#[derive(Clone, Copy, Debug)]
struct XCtx {
    frag: u32,
    box_id: BoxId,
    dx: f32,
    dy: f32,
    has_right: bool,
}

/// The leaded ascent and descent of an inline box: its font's ascent and
/// descent with half the leading added to each (10.8.1). The half above
/// is rounded down, as browsers do.
fn leaded(ascent: f32, descent: f32, line_height: f32) -> (f32, f32) {
    let half = ((line_height - ascent - descent) / 2.0).floor();
    let above = ascent + half;
    (above, line_height - above)
}

struct LineResult {
    height: f32,
    real: bool,
}

impl Layout<'_> {
    /// The width an inline box adds at its start and at its end: margin,
    /// border and padding (percentages of the containing block's width).
    pub(crate) fn inline_edges(&self, id: BoxId, cb_w: f32) -> (f32, f32) {
        let b = &self.t.boxes[id as usize];
        let edges = self.edges(id, cb_w);
        let is_rtl = self.t.style(id).text.direction == feather_style::Direction::Rtl;
        let (start_side, end_side) = if is_rtl { (RIGHT, LEFT) } else { (LEFT, RIGHT) };
        let start = if b.has(flag::NO_START) {
            0.0
        } else {
            edges.m(start_side) + edges.bor[start_side] + edges.pad[start_side]
        };
        let end = if b.has(flag::NO_END) {
            0.0
        } else {
            edges.m(end_side) + edges.bor[end_side] + edges.pad[end_side]
        };
        (start, end)
    }

    /// Translates a float placed inside one or more `position: relative`
    /// inline boxes by their accumulated relative offsets (9.4.3).
    fn apply_inline_rel_offset(&mut self, float_id: BoxId, cb: &Cb) {
        let mut rx = 0.0f32;
        let mut ry = 0.0f32;
        let mut p = self.t.boxes[float_id as usize].parent;
        while p != NIL && self.t.boxes[p as usize].kind == Kind::Inline {
            let (dx, dy) = self.relative_delta(p, cb.w, cb.h, cb.rtl);
            rx += dx;
            ry += dy;
            p = self.t.boxes[p as usize].parent;
        }
        if rx != 0.0 || ry != 0.0 {
            let b = &mut self.t.boxes[float_id as usize];
            b.x += rx;
            b.y += ry;
        }
    }

    /// The size of a list marker: advance on the line, and the width and
    /// height of what is drawn.
    pub(crate) fn marker_metrics(&self, id: BoxId, text_width: f32) -> MarkerMetrics {
        let b = &self.t.boxes[id as usize];
        let font = self.t.font(id);
        let outside = b.has(flag::OUTSIDE);
        let image = b.a;
        if image != crate::fonts::NO_IMAGE {
            let info = self
                .t
                .images
                .get(image as usize)
                .copied()
                .unwrap_or_default();
            // Seven pixels between a picture and the text, as browsers
            // have it.
            return MarkerMetrics {
                advance: if outside { 0.0 } else { info.width + 7.0 },
                offset: if outside { -(info.width + 7.0) } else { 0.0 },
                width: info.width,
                height: info.height,
                rise: info.height,
            };
        }
        let style = self.t.style(id).text.list_style_type;
        if lists::is_bullet(style) {
            // The bullet is a third of the ascent wide, two thirds of the
            // ascent from the text.
            let ascent = font.ascent as i32;
            let size = ((ascent * 2 / 3 + 1) / 2) as f32;
            let rise = (ascent - 3 * (ascent - ascent * 2 / 3) / 2) as f32;
            let offset = (ascent * 2 / 3) as f32;
            return MarkerMetrics {
                // Inside, the bullet's box is two wider than the bullet,
                // one to the left of the line's start, one em from the text.
                advance: if outside { 0.0 } else { size + 1.0 + font.size },
                offset: if outside { -offset - 7.0 } else { 0.0 },
                width: size,
                height: size,
                rise,
            };
        }
        MarkerMetrics {
            advance: if outside { 0.0 } else { text_width },
            offset: if outside { -text_width } else { 0.0 },
            width: text_width,
            height: font.ascent + font.descent,
            rise: font.ascent,
        }
    }

    /// The x coordinate (in `g.block`'s border-box coordinates) from which an
    /// outside list marker is placed: outside the list item's principal border
    /// box, or beside any float shortening the line on the start side.
    fn outside_marker_origin(&self, g: &LineGeometry) -> f32 {
        let mut dx = 0.0f32;
        let mut cur = g.block;
        let mut li = NIL;
        let mut guard = 64u32;
        while cur != NIL && guard > 0 {
            guard -= 1;
            let b = &self.t.boxes[cur as usize];
            if b.has(flag::LIST_ITEM) {
                li = cur;
                break;
            }
            dx += b.x;
            cur = b.parent;
        }
        if g.rtl {
            if g.left + g.avail < g.cb.w - 0.01 {
                g.cb.px + g.left + g.avail
            } else if li != NIL {
                self.t.boxes[li as usize].w - dx
            } else {
                g.cb.px + g.left + g.avail
            }
        } else if g.left > 0.01 {
            g.cb.px + g.left
        } else if li != NIL {
            -dx
        } else {
            g.cb.px + g.left
        }
    }

    /// Lays out an inline-level box that is one unit on its line. Returns
    /// the width and height of its margin box and where its baseline is
    /// below the top of the margin box.
    fn atomic(&mut self, id: BoxId, cb: &Cb) -> (f32, f32, f32) {
        if !self.already_laid_out(id, cb) {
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
        }
        let b = &self.t.boxes[id as usize];
        let width = b.w + b.margin[LEFT] + b.margin[RIGHT];
        let height = b.h + b.margin[TOP] + b.margin[BOTTOM];
        (fin(width), fin(height), fin(self.atomic_baseline(id)))
    }

    /// True if the box was laid out before for this containing block: a
    /// line that is tried again does not lay its boxes out again (which
    /// would double the work at every level of nesting).
    fn already_laid_out(&mut self, id: BoxId, cb: &Cb) -> bool {
        if self.probe_depth > 0 {
            return false;
        }
        let key = [cb.w, cb.h.unwrap_or(-1.0)];
        let Some(slot) = self.laid_out.get_mut(id as usize) else {
            return false;
        };
        if *slot == key {
            return true;
        }
        *slot = key;
        false
    }

    /// The size of a float met in inline content (its margin box).
    /// The width of the text from item `from` up to the first place a
    /// line could break (a space where lines wrap, a box, a forced
    /// break). Looks no further than a few thousand characters.
    fn unbreakable_ahead(&self, from: u32, end: u32) -> f32 {
        let mut width = 0.0f32;
        let mut budget = 4000u32;
        for index in from..end {
            let item = self.t.items[index as usize];
            match item.kind {
                // Boxes count against the budget too: a float met before
                // each of 50,000 floats would otherwise look at all of them.
                ItemKind::Open | ItemKind::Close | ItemKind::Abs | ItemKind::Float => {
                    if budget == 0 {
                        return width;
                    }
                    budget -= 1;
                }
                ItemKind::Text => {
                    let wraps = self.t.style(item.box_id).text.white_space.wraps();
                    let text = &self.t.text[item.start as usize..(item.start + item.len) as usize];
                    for (ch_index, ch) in text.chars().enumerate() {
                        if (wraps && ch == ' ') || ch == '\u{200B}' || budget == 0 {
                            return width;
                        }
                        budget -= 1;
                        width += self
                            .t
                            .advances
                            .get(item.adv as usize + ch_index)
                            .copied()
                            .unwrap_or(0.0);
                    }
                }
                _ => return width,
            }
        }
        width
    }

    fn inline_float_size(&mut self, id: BoxId, cb: &Cb) -> (f32, f32) {
        if self.already_laid_out(id, cb) {
            let b = &self.t.boxes[id as usize];
            return (
                b.w + b.margin[LEFT] + b.margin[RIGHT],
                b.h + b.margin[TOP] + b.margin[BOTTOM],
            );
        }
        self.float_size(id, cb)
    }

    /// Lays out the inline-level children of a block container as line
    /// boxes.
    // The running totals of a line are reset together where a run is
    // settled; not every place that settles one reads all of them after.
    #[allow(unused_assignments)]
    pub(crate) fn inline_contents(&mut self, id: BoxId, cb: &Cb, bfc: &mut Bfc) -> Flow {
        let (item_start, item_count) = self.t.boxes[id as usize].items;
        let item_end = item_start + item_count;
        let empty = self.t.boxes[id as usize].has(flag::IFC_EMPTY);
        let top_bfc;
        if empty {
            // No line box: margins collapse through. Floats and
            // positioned boxes inside still get their place.
            top_bfc = bfc.y + bfc.margin.sum();
        } else {
            bfc.y += bfc.margin.sum();
            bfc.margin = Strut::default();
            bfc.adj_left = None;
            bfc.adj_right = None;
            bfc.open_top = false;
            top_bfc = bfc.y;
        }

        // The buffers are taken out so that boxes laid out inside this
        // one (inline-blocks) can use the same code.
        let mut pieces = std::mem::take(&mut self.scratch.pieces);
        let mut open = std::mem::take(&mut self.scratch.open);
        let mut deferred = std::mem::take(&mut self.scratch.deferred);
        let mut line_buf = std::mem::take(&mut self.scratch.line_buf);
        pieces.clear();
        open.clear();
        deferred.clear();
        line_buf.clear();

        let style = self.t.style(id);
        let text_align = style.text.text_align;
        let rtl = style.text.direction == Direction::Rtl;
        let block_bidi = style.layout.unicode_bidi;
        let block_wraps = style.text.white_space.wraps();
        // 16.1: the first line of a block is indented; an anonymous block
        // only if it is the first thing in its parent.
        let indent = {
            let b = &self.t.boxes[id as usize];
            if b.has(flag::ANON) && b.prev != NIL {
                0.0
            } else {
                fin(style.text.text_indent.resolve(cb.w))
            }
        };
        let bidi_data = self.prepare_bidi(item_start, item_end, rtl, block_bidi);
        let fl_boxes = self.t.first_line_boxes_of(id);
        let strut_height = self.t.line_height(id);
        let mut cursor = Cursor {
            item: item_start,
            byte: 0,
            ch: 0,
        };
        // Floats before this item index have been placed or queued.
        let mut floats_seen = item_start;
        let mut y = 0.0f32;
        let mut line_index = 0u32;
        let mut guard = 0u64;
        let guard_limit = 16 + 4 * (u64::from(item_count) + self.t.text.len() as u64);

        while cursor.item < item_end {
            guard += 1;
            if guard > guard_limit {
                break;
            }
            let line_start = cursor;
            let line_indent = if line_index == 0 { indent } else { 0.0 };
            let mut probe = strut_height;
            let mut attempts = 0;
            let mut break_clear = feather_style::Clear::None;
            // One line, possibly tried again lower down or for a taller
            // band.
            let result = loop {
                attempts += 1;
                cursor = line_start;
                pieces.clear();
                break_clear = feather_style::Clear::None;
                let line_top = top_bfc + y;
                let (mut left, mut right) = bfc.floats.band(line_top, probe, cb.bx, cb.bx + cb.w);
                let mut avail = right - left - line_indent;
                let narrowed = |left: f32, right: f32| left > cb.bx || right < cb.bx + cb.w;

                // State of the line.
                let mut committed = 0usize;
                let mut cw = 0.0f32;
                let mut pw = 0.0f32;
                let mut c_has = false;
                let mut p_has = false;
                let mut last = Last::Nothing;
                let mut forced = false;
                let mut overflow_ok = false;
                let mut move_down = false;
                let mut ended = false;

                // Moves the pending pieces before `upto` to the line.
                macro_rules! commit {
                    ($upto:expr) => {{
                        let upto: usize = $upto;
                        for piece in &pieces[committed..upto] {
                            cw += piece.w;
                        }
                        if p_has {
                            c_has = true;
                        }
                        committed = upto;
                        pw = 0.0;
                        p_has = false;
                        for piece in &pieces[committed..] {
                            pw += piece.w;
                            p_has |= piece.w != 0.0;
                        }
                        overflow_ok = false;
                    }};
                }

                'fill: while cursor.item < item_end {
                    let item = self.t.items[cursor.item as usize];
                    match item.kind {
                        ItemKind::Open => {
                            let (start, _) = self.inline_edges(item.box_id, cb.w);
                            pieces.push(Piece {
                                kind: PieceKind::Open,
                                item: cursor.item,
                                box_id: item.box_id,
                                b0: 0,
                                b1: 0,
                                c0: 0,
                                c1: 0,
                                w: start,
                            });
                            pw += start;
                            if start != 0.0 {
                                p_has = true;
                            }
                            cursor = Cursor {
                                item: cursor.item + 1,
                                byte: 0,
                                ch: 0,
                            };
                        }
                        ItemKind::Close => {
                            let (_, end) = self.inline_edges(item.box_id, cb.w);
                            pieces.push(Piece {
                                kind: PieceKind::Close,
                                item: cursor.item,
                                box_id: item.box_id,
                                b0: 0,
                                b1: 0,
                                c0: 0,
                                c1: 0,
                                w: end,
                            });
                            pw += end;
                            if end != 0.0 {
                                p_has = true;
                            }
                            cursor = Cursor {
                                item: cursor.item + 1,
                                byte: 0,
                                ch: 0,
                            };
                            if end > 0.0 && !overflow_ok && cw + pw > avail + EPSILON {
                                if c_has {
                                    ended = true;
                                    break 'fill;
                                }
                                if narrowed(left, right) && attempts < 64 {
                                    move_down = true;
                                    break 'fill;
                                }
                                overflow_ok = true;
                            }
                        }
                        ItemKind::Abs => {
                            pieces.push(Piece {
                                kind: PieceKind::Abs,
                                item: cursor.item,
                                box_id: item.box_id,
                                b0: 0,
                                b1: 0,
                                c0: 0,
                                c1: 0,
                                w: 0.0,
                            });
                            cursor = Cursor {
                                item: cursor.item + 1,
                                byte: 0,
                                ch: 0,
                            };
                        }
                        ItemKind::Float => {
                            let at = cursor.item;
                            cursor = Cursor {
                                item: cursor.item + 1,
                                byte: 0,
                                ch: 0,
                            };
                            if at < floats_seen {
                                continue 'fill;
                            }
                            floats_seen = at + 1;
                            let (fw, fh) = self.inline_float_size(item.box_id, cb);
                            // 9.5.1: on this line if it fits beside what
                            // the line holds so far, else below it.
                            let line_empty = !c_has && !p_has;
                            // Text that cannot be broken off what is
                            // before the float has to fit as well.
                            let at_opportunity = match last {
                                Last::Nothing => true,
                                Last::Char { ch, wraps, .. } => {
                                    wraps && breaks::class(ch) == breaks::Class::Sp
                                }
                                Last::Object { .. } => false,
                            };
                            let ahead = if at_opportunity {
                                0.0
                            } else {
                                self.unbreakable_ahead(cursor.item, item_end)
                            };
                            // A space the line would end with takes no
                            // room there.
                            let trailing = match last {
                                Last::Char {
                                    ch: ' ',
                                    wraps: true,
                                    ..
                                } => pieces
                                    .iter()
                                    .rev()
                                    .find(|piece| {
                                        !matches!(piece.kind, PieceKind::Open | PieceKind::Close)
                                    })
                                    .filter(|piece| {
                                        piece.kind == PieceKind::Text && piece.c1 > piece.c0
                                    })
                                    .and_then(|piece| {
                                        let item = self.t.items.get(piece.item as usize)?;
                                        self.t
                                            .advances
                                            .get((item.adv + piece.c1 - 1) as usize)
                                            .copied()
                                    })
                                    .unwrap_or(0.0),
                                _ => 0.0,
                            };
                            let used = cw + pw + ahead - trailing;
                            if deferred.is_empty() && (line_empty || fw <= avail - used + EPSILON) {
                                self.place_float(item.box_id, cb, bfc, line_top, fw, fh);
                                self.apply_inline_rel_offset(item.box_id, cb);
                                let band = bfc.floats.band(line_top, probe, cb.bx, cb.bx + cb.w);
                                left = band.0;
                                right = band.1;
                                avail = right - left - line_indent;
                            } else {
                                deferred.push(at);
                            }
                        }
                        ItemKind::Break => {
                            if self.t.boxes[item.box_id as usize].has(flag::BREAK) {
                                break_clear = self.t.style(item.box_id).layout.clear;
                            }
                            pieces.push(Piece {
                                kind: PieceKind::Break,
                                item: cursor.item,
                                box_id: item.box_id,
                                b0: 0,
                                b1: 0,
                                c0: 0,
                                c1: 0,
                                w: 0.0,
                            });
                            cursor = Cursor {
                                item: cursor.item + 1,
                                byte: 0,
                                ch: 0,
                            };
                            let upto = pieces.len();
                            p_has = true;
                            commit!(upto);
                            forced = true;
                            ended = true;
                            break 'fill;
                        }
                        ItemKind::Atomic | ItemKind::Marker | ItemKind::Tab => {
                            let wraps = self.t.style(item.box_id).text.white_space.wraps();
                            // Is there a break opportunity before it?
                            let opportunity = match (item.kind, last) {
                                (_, Last::Nothing) => false,
                                (
                                    ItemKind::Atomic,
                                    Last::Char {
                                        ch, wraps: before, ..
                                    },
                                ) => {
                                    let class = breaks::class(ch);
                                    if class == breaks::Class::Sp {
                                        before
                                    } else {
                                        before && wraps && class != breaks::Class::Gl
                                    }
                                }
                                (ItemKind::Atomic, Last::Object { wraps: before }) => {
                                    before && wraps
                                }
                                (
                                    _,
                                    Last::Char {
                                        ch, wraps: before, ..
                                    },
                                ) => before && breaks::class(ch) == breaks::Class::Sp,
                                _ => false,
                            };
                            if opportunity {
                                let mut upto = pieces.len();
                                while upto > committed && pieces[upto - 1].kind == PieceKind::Open {
                                    upto -= 1;
                                }
                                commit!(upto);
                            }
                            let (kind, width) = match item.kind {
                                ItemKind::Atomic => {
                                    let (w, _, _) = self.atomic(item.box_id, cb);
                                    (PieceKind::Atomic, w)
                                }
                                ItemKind::Marker => {
                                    let text_width: f32 = self.t.advances[item.adv as usize
                                        ..item.adv as usize
                                            + self.t.text[item.start as usize
                                                ..(item.start + item.len) as usize]
                                                .chars()
                                                .count()]
                                        .iter()
                                        .sum();
                                    let metrics = self.marker_metrics(item.box_id, text_width);
                                    (PieceKind::Marker, metrics.advance)
                                }
                                _ => {
                                    // A tab reaches to the next tab stop,
                                    // counted from the start of the line.
                                    let font = self.t.font(item.box_id);
                                    let tab_size =
                                        fin(self.t.style(item.box_id).text.tab_size).max(0.0);
                                    let stop = tab_size * font.space;
                                    let at = line_indent + cw + pw;
                                    let width = if stop > 0.0 {
                                        (at / stop + 1.0e-4).floor() * stop + stop - at
                                    } else {
                                        0.0
                                    };
                                    (PieceKind::Tab, width.max(0.0))
                                }
                            };
                            pieces.push(Piece {
                                kind,
                                item: cursor.item,
                                box_id: item.box_id,
                                b0: 0,
                                b1: 0,
                                c0: 0,
                                c1: 0,
                                w: width,
                            });
                            pw += width;
                            p_has = true;
                            last = match item.kind {
                                ItemKind::Atomic => Last::Object { wraps },
                                ItemKind::Tab => Last::Char {
                                    ch: ' ',
                                    earlier: None,
                                    wraps,
                                },
                                _ => Last::Nothing,
                            };
                            cursor = Cursor {
                                item: cursor.item + 1,
                                byte: 0,
                                ch: 0,
                            };
                            if !overflow_ok && cw + pw > avail + EPSILON {
                                if c_has {
                                    // The line ends before the pending run.
                                    ended = true;
                                    break 'fill;
                                }
                                if narrowed(left, right) && attempts < 64 {
                                    move_down = true;
                                    break 'fill;
                                }
                                overflow_ok = true;
                            }
                        }
                        ItemKind::Text => {
                            let (collapses, wraps, anywhere) = {
                                let style = self.t.style(item.box_id);
                                let ws = style.text.white_space;
                                let anywhere = style.text.overflow_wrap != OverflowWrap::Normal
                                    || matches!(
                                        style.text.word_break,
                                        WordBreak::BreakAll | WordBreak::BreakWord
                                    );
                                let break_all = style.text.word_break == WordBreak::BreakAll;
                                (ws.collapses_spaces(), ws.wraps(), (anywhere, break_all))
                            };
                            let (anywhere, break_all) = anywhere;
                            let text_start = item.start as usize;
                            let text_end = (item.start + item.len) as usize;
                            // Walk the characters from the cursor.
                            let mut byte = cursor.byte as usize;
                            let mut ch_index = cursor.ch as usize;
                            let item_text_len = text_end - text_start;
                            let mut stop = false;
                            while byte < item_text_len {
                                let ch =
                                    match self.t.text[text_start + byte..text_end].chars().next() {
                                        Some(ch) => ch,
                                        None => break,
                                    };
                                let ch_len = ch.len_utf8();
                                if bidi::is_control(ch) {
                                    // Invisible bidi formatting controls have
                                    // zero width and do not affect breaking or
                                    // leading-space stripping.
                                    let extend = pieces.len() > committed
                                        && pieces.last().is_some_and(|piece| {
                                            piece.kind == PieceKind::Text
                                                && piece.item == cursor.item
                                                && piece.b1 as usize == byte
                                        });
                                    if extend {
                                        if let Some(piece) = pieces.last_mut() {
                                            piece.b1 = (byte + ch_len) as u32;
                                            piece.c1 = (ch_index + 1) as u32;
                                        }
                                    } else {
                                        pieces.push(Piece {
                                            kind: PieceKind::Text,
                                            item: cursor.item,
                                            box_id: item.box_id,
                                            b0: byte as u32,
                                            b1: (byte + ch_len) as u32,
                                            c0: ch_index as u32,
                                            c1: (ch_index + 1) as u32,
                                            w: 0.0,
                                        });
                                    }
                                    byte += ch_len;
                                    ch_index += 1;
                                    continue;
                                }
                                let advance = self
                                    .t
                                    .advances
                                    .get(item.adv as usize + ch_index)
                                    .copied()
                                    .unwrap_or(0.0);
                                let is_space = ch == ' ';
                                // 4.1.2: a collapsible space at the start
                                // of a line is removed.
                                if is_space && collapses && matches!(last, Last::Nothing) {
                                    byte += ch_len;
                                    ch_index += 1;
                                    continue;
                                }
                                let opportunity = match last {
                                    Last::Nothing => false,
                                    Last::Char {
                                        ch: before,
                                        earlier,
                                        wraps: before_wraps,
                                    } => {
                                        if breaks::class(before) == breaks::Class::Sp {
                                            (before_wraps || (wraps && block_wraps)) && !is_space
                                        } else if !(before_wraps && wraps) {
                                            false
                                        } else if break_all
                                            && before.is_alphanumeric()
                                            && ch.is_alphanumeric()
                                        {
                                            true
                                        } else {
                                            breaks::may_break(earlier, before, ch)
                                        }
                                    }
                                    Last::Object {
                                        wraps: before_wraps,
                                    } => {
                                        before_wraps
                                            && wraps
                                            && !is_space
                                            && breaks::class(ch) != breaks::Class::Gl
                                    }
                                };
                                if opportunity {
                                    let mut upto = pieces.len();
                                    while upto > committed
                                        && pieces[upto - 1].kind == PieceKind::Open
                                    {
                                        upto -= 1;
                                    }
                                    commit!(upto);
                                }
                                // Would this character overflow the line?
                                let grows = !(is_space && (collapses || wraps));
                                if grows && !overflow_ok && cw + pw + advance > avail + EPSILON {
                                    // Where the next line starts if
                                    // nothing is pending.
                                    cursor = Cursor {
                                        item: cursor.item,
                                        byte: byte as u32,
                                        ch: ch_index as u32,
                                    };
                                    if c_has {
                                        ended = true;
                                        stop = true;
                                        break;
                                    }
                                    if narrowed(left, right) && attempts < 64 {
                                        move_down = true;
                                        stop = true;
                                        break;
                                    }
                                    if anywhere && wraps && p_has && pieces.len() > committed {
                                        // Break inside the word, before
                                        // this character.
                                        let upto = pieces.len();
                                        commit!(upto);
                                        ended = true;
                                        stop = true;
                                        break;
                                    }
                                    overflow_ok = true;
                                }
                                // Add the character to the pending run.
                                let extend = pieces.len() > committed
                                    && pieces.last().is_some_and(|piece| {
                                        piece.kind == PieceKind::Text
                                            && piece.item == cursor.item
                                            && piece.b1 as usize == byte
                                    });
                                if extend {
                                    if let Some(piece) = pieces.last_mut() {
                                        piece.b1 = (byte + ch_len) as u32;
                                        piece.c1 = (ch_index + 1) as u32;
                                        piece.w += advance;
                                    }
                                } else {
                                    pieces.push(Piece {
                                        kind: PieceKind::Text,
                                        item: cursor.item,
                                        box_id: item.box_id,
                                        b0: byte as u32,
                                        b1: (byte + ch_len) as u32,
                                        c0: ch_index as u32,
                                        c1: (ch_index + 1) as u32,
                                        w: advance,
                                    });
                                }
                                pw += advance;
                                if !is_space || !collapses {
                                    p_has = true;
                                }
                                let earlier = match last {
                                    Last::Char { ch, .. } => Some(ch),
                                    _ => None,
                                };
                                last = Last::Char { ch, earlier, wraps };
                                byte += ch_len;
                                ch_index += 1;
                            }
                            if stop {
                                break 'fill;
                            }
                            cursor = Cursor {
                                item: cursor.item + 1,
                                byte: 0,
                                ch: 0,
                            };
                        }
                    }
                }

                if move_down {
                    // Nothing fits beside the floats here: try below the
                    // next one (9.5: "shifted downward until either some
                    // content fits or there are no more floats").
                    let line_top = top_bfc + y;
                    match bfc.floats.next_bottom(line_top, probe) {
                        Some(next) if next > line_top => {
                            y = next - top_bfc;
                            continue;
                        }
                        _ => {
                            // No float to get below after all.
                            attempts = 64;
                            continue;
                        }
                    }
                }
                if !ended {
                    // The items ran out: everything pending is the end of
                    // the last line.
                    let upto = pieces.len();
                    commit!(upto);
                } else if !forced {
                    // The line ended before the pending run: it goes back.
                    if committed < pieces.len() {
                        let piece = pieces[committed];
                        cursor = match piece.kind {
                            PieceKind::Text => Cursor {
                                item: piece.item,
                                byte: piece.b0,
                                ch: piece.c0,
                            },
                            _ => Cursor {
                                item: piece.item,
                                byte: 0,
                                ch: 0,
                            },
                        };
                        pieces.truncate(committed);
                    }
                }
                if cursor.item == line_start.item
                    && cursor.byte == line_start.byte
                    && cursor.item < item_end
                    && pieces.is_empty()
                {
                    // Nothing was consumed (cannot happen: a line always
                    // takes its first run); skip the item rather than
                    // loop.
                    cursor = Cursor {
                        item: cursor.item + 1,
                        byte: 0,
                        ch: 0,
                    };
                }
                let is_last = cursor.item >= item_end;
                let geometry = LineGeometry {
                    block: id,
                    top: y,
                    left: left - cb.bx,
                    avail: (right - left).max(0.0),
                    indent: line_indent,
                    text_align,
                    rtl,
                    justify: !forced && !is_last,
                    cb: *cb,
                };
                let frag_mark = self.frags.len();
                let join_mark = self.t.joins.len();
                let abs_mark = self.pending_abs.len();
                let line_fl: &[BoxId] = if line_index == 0 { &fl_boxes } else { &[] };
                let (line, result) =
                    self.finish_line(&mut pieces, &open, line_fl, &geometry, bidi_data.as_ref());
                // A line taller than the band it was fitted to may reach
                // floats further down: fit it again to the taller band.
                if result.real && result.height > probe + EPSILON && attempts < 4 {
                    let band = bfc
                        .floats
                        .band(top_bfc + y, result.height, cb.bx, cb.bx + cb.w);
                    if band.0 > left + EPSILON || band.1 < right - EPSILON {
                        self.frags.truncate(frag_mark);
                        self.t.joins.truncate(join_mark);
                        self.pending_abs.truncate(abs_mark);
                        probe = result.height;
                        continue;
                    }
                }
                // The line stays: inline boxes left open carry over.
                for piece in pieces.iter() {
                    match piece.kind {
                        PieceKind::Open => open.push(piece.box_id),
                        PieceKind::Close => {
                            if let Some(position) = open.iter().rposition(|&b| b == piece.box_id) {
                                open.truncate(position);
                            }
                        }
                        _ => {}
                    }
                }
                line_buf.push(line);
                break result;
            };
            if result.real {
                y += result.height;
            }
            line_index += 1;
            // Floats that did not fit on the line go below it.
            if !deferred.is_empty() {
                let below = top_bfc + y;
                for &item in &deferred {
                    if item >= cursor.item {
                        // What came before it went to the next line: the
                        // float is met again there (9.5.1 rule 6).
                        floats_seen = floats_seen.min(item);
                        continue;
                    }
                    let float = self.t.items[item as usize].box_id;
                    let (fw, fh) = self.inline_float_size(float, cb);
                    self.place_float(float, cb, bfc, below, fw, fh);
                    self.apply_inline_rel_offset(float, cb);
                }
                deferred.clear();
            }
            if break_clear != feather_style::Clear::None {
                let (cl, cr) = crate::layout::clear_sides(break_clear);
                if let Some(pos) = bfc.floats.clear_position(cl, cr) {
                    y = y.max(pos - top_bfc);
                }
            }
        }

        // Lines of boxes laid out inside this one were recorded meanwhile;
        // this block's own lines go in together, after them.
        let first_line = self.lines.len() as u32;
        self.lines.extend_from_slice(&line_buf);
        self.t.boxes[id as usize].lines = (first_line, line_buf.len() as u32);
        self.scratch.line_buf = line_buf;
        self.scratch.pieces = pieces;
        self.scratch.open = open;
        self.scratch.deferred = deferred;
        if empty {
            Flow {
                all_collapsed: true,
                last_bottom: cb.by,
                cleared_margin: false,
            }
        } else {
            bfc.y = top_bfc + y;
            Flow {
                all_collapsed: false,
                last_bottom: bfc.y,
                cleared_margin: false,
            }
        }
    }

    /// Turns the pieces of a line into fragments: trims the space at its
    /// end (CSS Text 4.1.2), finds its height and baseline (10.8), aligns
    /// it (16.2). `open` are the inline boxes begun on earlier lines.
    fn finish_line(
        &mut self,
        pieces: &mut [Piece],
        open: &[BoxId],
        fl_boxes: &[BoxId],
        g: &LineGeometry,
        bidi_data: Option<&BidiData>,
    ) -> (Line, LineResult) {
        // ----- white space at the end of the line -----
        let mut hang = 0.0f32;
        for index in (0..pieces.len()).rev() {
            let piece = pieces[index];
            match piece.kind {
                PieceKind::Text => {
                    if piece.c1 == piece.c0 {
                        continue;
                    }
                    let item = self.t.items[piece.item as usize];
                    let white_space = self.t.style(piece.box_id).text.white_space;
                    // Skip trailing invisible bidi controls when checking the
                    // last visible character on the line.
                    let mut trim_b1 = piece.b1;
                    let mut trim_c1 = piece.c1;
                    while trim_b1 > piece.b0 {
                        let slice = &self.t.text
                            [(item.start + piece.b0) as usize..(item.start + trim_b1) as usize];
                        let Some(last_ch) = slice.chars().next_back() else {
                            break;
                        };
                        if bidi::is_control(last_ch) {
                            trim_b1 -= last_ch.len_utf8() as u32;
                            trim_c1 -= 1;
                        } else {
                            break;
                        }
                    }
                    if trim_b1 == piece.b0 {
                        continue;
                    }
                    let text = &self.t.text
                        [(item.start + piece.b0) as usize..(item.start + trim_b1) as usize];
                    if white_space.collapses_spaces() {
                        if text.ends_with(' ') {
                            let advance = self
                                .t
                                .advances
                                .get((item.adv + trim_c1 - 1) as usize)
                                .copied()
                                .unwrap_or(0.0);
                            let piece = &mut pieces[index];
                            piece.b1 = trim_b1 - 1;
                            piece.c1 = trim_c1 - 1;
                            piece.w -= advance;
                        }
                    } else if white_space.wraps() {
                        // Preserved spaces at the end of a line hang:
                        // they take no part in the alignment.
                        let spaces = text.chars().rev().take_while(|&ch| ch == ' ').count() as u32;
                        for back in 0..spaces {
                            hang += self
                                .t
                                .advances
                                .get((item.adv + trim_c1 - 1 - back) as usize)
                                .copied()
                                .unwrap_or(0.0);
                        }
                    }
                    break;
                }
                PieceKind::Atomic | PieceKind::Marker | PieceKind::Tab => break,
                _ => {}
            }
        }

        // ----- is there a line box at all? (9.4.2) -----
        let mut real = false;
        let mut used = 0.0f32;
        for piece in pieces.iter() {
            used += piece.w;
            match piece.kind {
                PieceKind::Text => {
                    if piece.c1 > piece.c0 {
                        let item = self.t.items[piece.item as usize];
                        let text = &self.t.text
                            [(item.start + piece.b0) as usize..(item.start + piece.b1) as usize];
                        real |= text.chars().any(|ch| !bidi::is_control(ch));
                    }
                }
                PieceKind::Atomic | PieceKind::Marker | PieceKind::Tab | PieceKind::Break => {
                    real = true
                }
                PieceKind::Open | PieceKind::Close => {
                    // An edge with a margin, border or padding makes a
                    // line box even when they add up to nothing.
                    let b = &self.t.boxes[piece.box_id as usize];
                    let is_rtl = self.t.style(piece.box_id).text.direction
                        == feather_style::Direction::Rtl;
                    let (side, missing) = if piece.kind == PieceKind::Open {
                        (if is_rtl { RIGHT } else { LEFT }, b.has(flag::NO_START))
                    } else {
                        (if is_rtl { LEFT } else { RIGHT }, b.has(flag::NO_END))
                    };
                    if !missing {
                        let edges = self.edges(piece.box_id, g.cb.w);
                        real |= edges.m(side) != 0.0
                            || edges.bor[side] != 0.0
                            || edges.pad[side] != 0.0;
                    }
                }
                PieceKind::Abs => {}
            }
        }
        used -= hang;

        // ----- vertical alignment (10.8) -----
        let mut vinfo = std::mem::take(&mut self.scratch.vinfo);
        let mut vstack = std::mem::take(&mut self.scratch.vstack);
        let mut subs = std::mem::take(&mut self.scratch.subs);
        vinfo.clear();
        vstack.clear();
        subs.clear();
        let root_font = self.t.font(g.block);
        let (root_above, root_below) = leaded(
            root_font.ascent,
            root_font.descent,
            self.t.line_height(g.block),
        );
        subs.push(Sub {
            top: -root_above,
            bottom: root_below,
            to_top: false,
            baseline: 0.0,
        });
        vstack.push(VCtx {
            box_id: g.block,
            shift: 0.0,
            sub: 0,
        });
        // Fictional `::first-line` inline wrappers enclosing line 0.
        let mut fl_vinfo: Vec<VInfo> = Vec::with_capacity(fl_boxes.len());
        for &fl_box in fl_boxes {
            let ctx = self.enter_inline(fl_box, &vstack, &mut subs);
            fl_vinfo.push(VInfo {
                shift: ctx.shift,
                sub: ctx.sub,
            });
            vstack.push(ctx);
        }
        // Inline boxes that began on an earlier line.
        let continued = open.len();
        for &box_id in open {
            let ctx = self.enter_inline(box_id, &vstack, &mut subs);
            vinfo.push(VInfo {
                shift: ctx.shift,
                sub: ctx.sub,
            });
            vstack.push(ctx);
        }
        for piece in pieces.iter() {
            let top = vstack.last().copied().unwrap_or(VCtx {
                box_id: g.block,
                shift: 0.0,
                sub: 0,
            });
            match piece.kind {
                PieceKind::Open => {
                    let ctx = self.enter_inline(piece.box_id, &vstack, &mut subs);
                    vinfo.push(VInfo {
                        shift: ctx.shift,
                        sub: ctx.sub,
                    });
                    vstack.push(ctx);
                }
                PieceKind::Close => {
                    vinfo.push(VInfo {
                        shift: top.shift,
                        sub: top.sub,
                    });
                    if vstack.len() > 1 {
                        vstack.pop();
                    }
                }
                PieceKind::Atomic => {
                    let b = &self.t.boxes[piece.box_id as usize];
                    let height = b.h + b.margin[TOP] + b.margin[BOTTOM];
                    let baseline = self.atomic_baseline(piece.box_id);
                    let info = self.place_atomic(piece.box_id, height, baseline, &top, &mut subs);
                    vinfo.push(info);
                }
                PieceKind::Marker => {
                    // An image marker stands on the baseline.
                    let b = &self.t.boxes[piece.box_id as usize];
                    if b.a != crate::fonts::NO_IMAGE {
                        let metrics = self.marker_metrics(piece.box_id, 0.0);
                        let sub = &mut subs[0];
                        sub.top = sub.top.min(-metrics.rise);
                    }
                    vinfo.push(VInfo { shift: 0.0, sub: 0 });
                }
                _ => vinfo.push(VInfo {
                    shift: top.shift,
                    sub: top.sub,
                }),
            }
        }
        // The line box: from the highest top to the lowest bottom, then
        // made tall enough for the subtrees aligned to its top and bottom.
        let mut height = subs[0].bottom - subs[0].top;
        let mut baseline = -subs[0].top;
        for sub in subs.iter().skip(1) {
            let sub_height = sub.bottom - sub.top;
            if sub_height > height {
                if !sub.to_top {
                    baseline += sub_height - height;
                }
                height = sub_height;
            }
        }
        subs[0].baseline = baseline;
        for sub in subs.iter_mut().skip(1) {
            sub.baseline = if sub.to_top {
                -sub.top
            } else {
                height - sub.bottom
            };
        }
        let height = fin(height).max(0.0);

        // ----- horizontal alignment (16.2) -----
        let room = g.avail - g.indent;
        let free = room - used;
        let align = match g.text_align {
            TextAlign::Start => {
                if g.rtl {
                    TextAlign::Right
                } else {
                    TextAlign::Left
                }
            }
            TextAlign::End => {
                if g.rtl {
                    TextAlign::Left
                } else {
                    TextAlign::Right
                }
            }
            other => other,
        };
        let mut justify = 0.0f32;
        let mut x = g.cb.px + g.left + if g.rtl { 0.0 } else { g.indent };
        if free > 0.0 {
            match align {
                TextAlign::Right => x += free,
                TextAlign::Center => x += free / 2.0,
                TextAlign::Justify => {
                    if g.justify {
                        let mut spaces = 0u32;
                        for piece in pieces.iter() {
                            if piece.kind == PieceKind::Text {
                                let item = self.t.items[piece.item as usize];
                                spaces += self.t.text[(item.start + piece.b0) as usize
                                    ..(item.start + piece.b1) as usize]
                                    .chars()
                                    .filter(|&ch| ch == ' ')
                                    .count() as u32;
                            }
                        }
                        if spaces > 0 {
                            justify = free / spaces as f32;
                        }
                    } else if g.rtl {
                        x += free;
                    }
                }
                _ => {}
            }
        } else if g.rtl && free < 0.0 {
            // Right-to-left text that is too long overflows on the left.
            x += free;
        }
        let line_x = x;

        // ----- fragments -----
        let line_top = g.cb.py + g.top;
        let first_frag = self.frags.len() as u32;
        if let Some(bidi_data) = bidi_data {
            self.emit_bidi_line(
                pieces, open, fl_boxes, &fl_vinfo, &vinfo, &subs, baseline, height, line_top, x,
                justify, real, g, bidi_data,
            );
            let count = self.frags.len() as u32 - first_frag;
            let line = Line {
                first: first_frag,
                count,
                x: line_x,
                y: line_top,
                baseline: line_top + baseline,
                real,
            };
            self.scratch.vinfo = vinfo;
            self.scratch.vstack = vstack;
            self.scratch.subs = subs;
            return (line, LineResult { height, real });
        }
        let mut xstack = std::mem::take(&mut self.scratch.xstack);
        xstack.clear();
        let (mut dx, mut dy) = (0.0f32, 0.0f32);
        let mut has_real_before = false;
        for (&fl_box, &info) in fl_boxes.iter().zip(&fl_vinfo) {
            let frag = self.open_box_frag(fl_box, x, line_top, info, &subs, false, dx, dy, g.cb.w);
            xstack.push(XCtx {
                frag,
                box_id: fl_box,
                dx: 0.0,
                dy: 0.0,
                has_right: false,
            });
        }
        for index in 0..continued {
            let box_id = open[index];
            let info = vinfo[index];
            let is_rtl = self.t.style(box_id).text.direction == feather_style::Direction::Rtl;
            let closes_here = is_rtl
                && pieces
                    .iter()
                    .any(|p| p.kind == PieceKind::Close && p.box_id == box_id);
            let has_left =
                is_rtl && closes_here && !self.t.boxes[box_id as usize].has(flag::NO_END);
            let left_edges = if has_left {
                Some(self.edges(box_id, g.cb.w))
            } else {
                None
            };
            let margin_left = left_edges.map_or(0.0, |e| e.m(LEFT));
            if let Some(e) = left_edges
                && (e.m(LEFT) != 0.0 || e.bor[LEFT] != 0.0 || e.pad[LEFT] != 0.0)
            {
                has_real_before = true;
            }
            let (rx, ry) = self.relative_delta(box_id, g.cb.w, g.cb.h, g.cb.rtl);
            dx += rx;
            dy += ry;
            let frag = self.open_box_frag(
                box_id,
                x + margin_left,
                line_top,
                info,
                &subs,
                has_left,
                dx,
                dy,
                g.cb.w,
            );
            if let Some(e) = left_edges {
                x += e.m(LEFT) + e.bor[LEFT] + e.pad[LEFT];
            }
            xstack.push(XCtx {
                frag,
                box_id,
                dx: rx,
                dy: ry,
                has_right: false,
            });
        }
        // The text fragment the next piece of text may extend: (fragment,
        // item, byte and character where it ends). The line breaker makes
        // a piece for every stretch between break opportunities; pieces
        // of one item that follow each other on a line are one fragment,
        // so a line of text is one fragment, not one per word.
        let mut extend: Option<(usize, u32, u32, u32)> = None;
        for (index, piece) in pieces.iter().enumerate() {
            let info = vinfo[continued + index];
            let sub_baseline = subs
                .get(info.sub as usize)
                .map_or(baseline, |sub| sub.baseline);
            if piece.kind != PieceKind::Text {
                extend = None;
            }
            match piece.kind {
                PieceKind::Open => {
                    let b_flags = self.t.boxes[piece.box_id as usize].flags;
                    let is_rtl = self.t.style(piece.box_id).text.direction
                        == feather_style::Direction::Rtl;
                    let closes_here = is_rtl
                        && pieces[index + 1..]
                            .iter()
                            .any(|p| p.kind == PieceKind::Close && p.box_id == piece.box_id);
                    let has_left = if is_rtl {
                        closes_here && (b_flags & flag::NO_END == 0)
                    } else {
                        b_flags & flag::NO_START == 0
                    };
                    let has_right = is_rtl && (b_flags & flag::NO_START == 0);
                    let edges = if has_left {
                        Some(self.edges(piece.box_id, g.cb.w))
                    } else {
                        None
                    };
                    let margin_left = edges.map_or(0.0, |e| e.m(LEFT));
                    if let Some(e) = edges
                        && (e.m(LEFT) != 0.0 || e.bor[LEFT] != 0.0 || e.pad[LEFT] != 0.0)
                    {
                        has_real_before = true;
                    }
                    let (rx, ry) = self.relative_delta(piece.box_id, g.cb.w, g.cb.h, g.cb.rtl);
                    dx += rx;
                    dy += ry;
                    let frag = self.open_box_frag(
                        piece.box_id,
                        x + margin_left,
                        line_top,
                        info,
                        &subs,
                        has_left,
                        dx,
                        dy,
                        g.cb.w,
                    );
                    if let Some(e) = edges {
                        x += e.m(LEFT) + e.bor[LEFT] + e.pad[LEFT];
                    }
                    xstack.push(XCtx {
                        frag,
                        box_id: piece.box_id,
                        dx: rx,
                        dy: ry,
                        has_right,
                    });
                }
                PieceKind::Close => {
                    if let Some(position) =
                        xstack.iter().rposition(|ctx| ctx.box_id == piece.box_id)
                    {
                        // Boxes opened inside and not closed (cannot
                        // happen in a well-formed item list) end here too.
                        while xstack.len() > position {
                            let Some(ctx) = xstack.pop() else {
                                break;
                            };
                            let is_rtl = self.t.style(ctx.box_id).text.direction
                                == feather_style::Direction::Rtl;
                            let has_right = if is_rtl {
                                ctx.has_right
                            } else {
                                ctx.box_id == piece.box_id
                                    && !self.t.boxes[ctx.box_id as usize].has(flag::NO_END)
                            };
                            if has_right {
                                let e = self.edges(ctx.box_id, g.cb.w);
                                if e.m(RIGHT) != 0.0 || e.bor[RIGHT] != 0.0 || e.pad[RIGHT] != 0.0 {
                                    has_real_before = true;
                                }
                                x += e.pad[RIGHT] + e.bor[RIGHT];
                                let frag = &mut self.frags[ctx.frag as usize];
                                frag.w = (x + dx - frag.x).max(0.0);
                                frag.flags |= frag_flag::END;
                                x += e.m(RIGHT);
                            } else {
                                let frag = &mut self.frags[ctx.frag as usize];
                                frag.w = (x + dx - frag.x).max(0.0);
                            }
                            dx -= ctx.dx;
                            dy -= ctx.dy;
                        }
                    }
                }
                PieceKind::Text => {
                    if piece.c1 > piece.c0 {
                        has_real_before = true;
                        let item = self.t.items[piece.item as usize];
                        let draw_box = if !fl_boxes.is_empty() {
                            self.t.first_line_text_of(piece.box_id).unwrap_or(piece.box_id)
                        } else {
                            piece.box_id
                        };
                        let font = self.t.font(draw_box);
                        let y_base = line_top + sub_baseline + info.shift;
                        let mut width = piece.w;
                        if justify != 0.0 {
                            let spaces = self.t.text[(item.start + piece.b0) as usize
                                ..(item.start + piece.b1) as usize]
                                .chars()
                                .filter(|&ch| ch == ' ')
                                .count();
                            width += justify * spaces as f32;
                        }
                        let last = self.frags.len().wrapping_sub(1);
                        let joined = match extend {
                            Some((frag, it, b1, c1)) => {
                                frag == last
                                    && it == piece.item
                                    && b1 == piece.b0
                                    && c1 == piece.c0
                                    && self.frags[last].box_id == draw_box
                                    && self.frags[last].len + (piece.b1 - piece.b0)
                                        <= crate::words::MAX_RUN
                                    // Letter-spaced text is drawn letter by
                                    // letter from each fragment's edge.
                                    && self.t.style(draw_box).text.letter_spacing == 0.0
                                    // Vertical text is drawn turned, from its
                                    // fragment's edge.
                                    && !self.t.vertical
                            }
                            None => false,
                        };
                        if joined {
                            let frag = &mut self.frags[last];
                            if frag.joins == 0 {
                                frag.joins = self.t.joins.len() as u32 + 1;
                            }
                            // Where this piece starts, computed as its own
                            // fragment's would have been.
                            self.t.joins.push(crate::words::Join {
                                owner: frag.start,
                                at: frag.len,
                                x: x + dx,
                            });
                            frag.len += piece.b1 - piece.b0;
                            frag.w = (x + dx + width - frag.x).max(0.0);
                        } else {
                            self.frags.push(Frag {
                                kind: FragKind::Text,
                                flags: 0,
                                box_id: draw_box,
                                x: x + dx,
                                y: y_base - font.ascent + dy,
                                w: width,
                                h: font.ascent + font.descent,
                                baseline: y_base + dy,
                                start: item.start + piece.b0,
                                len: piece.b1 - piece.b0,
                                adv: item.adv + piece.c0,
                                justify,
                                joins: 0,
                            });
                        }
                        extend = Some((self.frags.len() - 1, piece.item, piece.b1, piece.c1));
                        x += width;
                    } else {
                        extend = None;
                    }
                }
                PieceKind::Atomic => {
                    has_real_before = true;
                    let (margin_left, margin_top, w, h) = {
                        let b = &self.t.boxes[piece.box_id as usize];
                        (b.margin[LEFT], b.margin[TOP], b.w, b.h)
                    };
                    let top = line_top + sub_baseline + info.shift;
                    let (rx, ry) = self.relative_delta(piece.box_id, g.cb.w, g.cb.h, g.cb.rtl);
                    let bx = x + margin_left + dx + rx;
                    let by = top + margin_top + dy + ry;
                    {
                        let b = &mut self.t.boxes[piece.box_id as usize];
                        b.x = bx;
                        b.y = by;
                        b.flags |= flag::PLACED;
                    }
                    self.frags.push(Frag {
                        kind: FragKind::Atomic,
                        flags: 0,
                        box_id: piece.box_id,
                        x: bx,
                        y: by,
                        w,
                        h,
                        baseline: by + h,
                        start: 0,
                        len: 0,
                        adv: 0,
                        justify: 0.0,
                        joins: 0,
                    });
                    x += piece.w;
                }
                PieceKind::Marker => {
                    has_real_before = true;
                    let item = self.t.items[piece.item as usize];
                    let text = &self.t.text[item.start as usize..(item.start + item.len) as usize];
                    let text_width: f32 = self.t.advances
                        [item.adv as usize..item.adv as usize + text.chars().count()]
                        .iter()
                        .sum();
                    let metrics = self.marker_metrics(piece.box_id, text_width);
                    let y_base = line_top + baseline;
                    // An outside marker is placed outside the list item's
                    // principal border box (or beside any sibling float that
                    // shortens the line), whatever the line's alignment.
                    let origin = if self.t.boxes[piece.box_id as usize].has(flag::OUTSIDE) {
                        self.outside_marker_origin(g)
                    } else {
                        x
                    };
                    let mx = origin + metrics.offset;
                    {
                        let b = &mut self.t.boxes[piece.box_id as usize];
                        b.x = mx;
                        b.y = y_base - metrics.rise;
                        b.w = metrics.width;
                        b.h = metrics.height;
                        b.flags |= flag::PLACED;
                    }
                    self.frags.push(Frag {
                        kind: FragKind::Marker,
                        flags: 0,
                        box_id: piece.box_id,
                        x: mx,
                        y: y_base - metrics.rise,
                        w: metrics.width,
                        h: metrics.height,
                        baseline: y_base,
                        start: item.start,
                        len: item.len,
                        adv: item.adv,
                        justify: 0.0,
                        joins: 0,
                    });
                    x += piece.w;
                }
                PieceKind::Abs => {
                    // Static position (10.3.7 / 10.6.4): a box that would have
                    // been block-level starts a hypothetical block at the
                    // block's content start edge, below the current line if
                    // real inline content precedes it.
                    if self.t.boxes[piece.box_id as usize].has(flag::WAS_BLOCK) {
                        let sx = if g.rtl { g.cb.px + g.cb.w } else { g.cb.px };
                        let sy = if has_real_before {
                            line_top + height
                        } else {
                            line_top
                        };
                        self.note_abs(piece.box_id, g.block, sx + dx, sy + dy);
                    } else {
                        self.note_abs(piece.box_id, g.block, x + dx, line_top + dy);
                    }
                }
                PieceKind::Tab => {
                    has_real_before = true;
                    x += piece.w;
                }
                PieceKind::Break => {
                    has_real_before = true;
                    // A `br` element has a box: no width, as tall as its
                    // font, where the line ends.
                    if self.t.boxes[piece.box_id as usize].node.is_some() {
                        let font = self.t.font(piece.box_id);
                        let y_base = line_top + sub_baseline + info.shift;
                        self.frags.push(Frag {
                            kind: FragKind::Text,
                            flags: 0,
                            box_id: piece.box_id,
                            x: x + dx,
                            y: y_base - font.ascent + dy,
                            w: 0.0,
                            h: font.ascent + font.descent,
                            baseline: y_base + dy,
                            start: 0,
                            len: 0,
                            adv: 0,
                            justify: 0.0,
                            joins: 0,
                        });
                    }
                    x += piece.w;
                }
            }
        }
        // Inline boxes still open at the end of the line end with it.
        while let Some(ctx) = xstack.pop() {
            if ctx.has_right {
                let e = self.edges(ctx.box_id, g.cb.w);
                x += e.pad[RIGHT] + e.bor[RIGHT];
                let frag = &mut self.frags[ctx.frag as usize];
                frag.w = (x + dx - frag.x).max(0.0);
                frag.flags |= frag_flag::END;
                x += e.m(RIGHT);
            } else {
                let frag = &mut self.frags[ctx.frag as usize];
                frag.w = (x + dx - frag.x).max(0.0);
            }
            dx -= ctx.dx;
            dy -= ctx.dy;
        }
        let _ = dy;
        let count = self.frags.len() as u32 - first_frag;
        if !real {
            // No line box (9.4.2): the empty inline boxes here are points
            // at its place.
            let cont_start = fl_boxes.len();
            let cont_end = cont_start + continued;
            for (i, frag) in self.frags[first_frag as usize..].iter_mut().enumerate() {
                if frag.kind == FragKind::Box {
                    frag.y = line_top;
                    frag.h = 0.0;
                    if self.t.boxes[frag.box_id as usize].has(flag::NO_START | flag::NO_END)
                        || (i >= cont_start && i < cont_end && frag.w == 0.0)
                    {
                        frag.flags |= frag_flag::PHANTOM;
                    }
                }
            }
        }
        let line = Line {
            first: first_frag,
            count,
            x: line_x,
            y: line_top,
            baseline: line_top + baseline,
            real,
        };
        self.scratch.vinfo = vinfo;
        self.scratch.vstack = vstack;
        self.scratch.subs = subs;
        self.scratch.xstack = xstack;
        (line, LineResult { height, real })
    }

    /// Makes the fragment of an inline box on a line, with its vertical
    /// extent; the width is set when the box closes or the line ends.
    #[allow(clippy::too_many_arguments)]
    fn open_box_frag(
        &mut self,
        box_id: BoxId,
        x: f32,
        line_top: f32,
        info: VInfo,
        subs: &[Sub],
        has_start: bool,
        dx: f32,
        dy: f32,
        cb_w: f32,
    ) -> u32 {
        let font = self.t.font(box_id);
        let edges = self.edges(box_id, cb_w);
        {
            let b = &mut self.t.boxes[box_id as usize];
            b.pad[TOP] = edges.pad[TOP];
            b.pad[BOTTOM] = edges.pad[BOTTOM];
            b.bor = edges.bor;
            b.flags |= flag::PLACED;
        }
        let sub_baseline = subs.get(info.sub as usize).map_or(0.0, |sub| sub.baseline);
        let y_base = line_top + sub_baseline + info.shift;
        let top_inset = edges.bor[TOP] + edges.pad[TOP];
        let bottom_inset = edges.bor[BOTTOM] + edges.pad[BOTTOM];
        let index = self.frags.len() as u32;
        self.frags.push(Frag {
            kind: FragKind::Box,
            flags: if has_start { frag_flag::START } else { 0 },
            box_id,
            x: x + dx,
            y: y_base - font.ascent - top_inset + dy,
            w: 0.0,
            h: font.ascent + font.descent + top_inset + bottom_inset,
            baseline: y_base + dy,
            start: 0,
            len: 0,
            adv: 0,
            justify: 0.0,
            joins: 0,
        });
        index
    }

    fn atomic_baseline(&self, id: BoxId) -> f32 {
        let b = &self.t.boxes[id as usize];
        let height = b.h + b.margin[TOP] + b.margin[BOTTOM];
        // On a central baseline (vertical text) a box without a baseline
        // of its own is centred on it (CSS Inline 3, synthesized baselines).
        let height = if self.t.vertical
            && b.parent != crate::tree::NIL
            && crate::vertical::central(self.t.style(b.parent))
        {
            height / 2.0
        } else {
            height
        };
        match b.kind {
            Kind::Block => {
                let style = self.t.style(id);
                let clips = style.layout.overflow_x != feather_style::Overflow::Visible
                    || style.layout.overflow_y != feather_style::Overflow::Visible;
                if clips || b.last_baseline.is_nan() {
                    height
                } else {
                    b.margin[TOP] + b.last_baseline
                }
            }
            Kind::TableWrapper | Kind::Flex | Kind::Grid => {
                if b.first_baseline.is_nan() {
                    height
                } else {
                    b.margin[TOP] + b.first_baseline
                }
            }
            // A form control with text stands on the baseline of its text
            // (a text field, a button, a select); a checkbox, a radio
            // button or a slider on its bottom margin edge.
            Kind::Replaced => match self.t.control(id) {
                Some(control) => match control.baseline(b.content_h()) {
                    Some(baseline) if baseline.is_finite() => {
                        b.margin[TOP] + b.inset(TOP) + baseline
                    }
                    _ => height,
                },
                None => height,
            },
            _ => height,
        }
    }

    /// The vertical place of an inline box inside its parent (10.8.1
    /// `vertical-align`), and its contribution to the height of the line.
    fn enter_inline(&self, id: BoxId, stack: &[VCtx], subs: &mut Vec<Sub>) -> VCtx {
        let parent = stack.last().copied().unwrap_or(VCtx {
            box_id: id,
            shift: 0.0,
            sub: 0,
        });
        let font = self.t.font(id);
        let line_height = self.t.line_height(id);
        let (above, below) = leaded(font.ascent, font.descent, line_height);
        let parent_font = self.t.font(parent.box_id);
        let style = self.t.style(id);
        let mut sub = parent.sub;
        let shift = match &style.layout.vertical_align {
            VerticalAlign::Baseline => parent.shift,
            VerticalAlign::Sub => parent.shift + (parent_font.size / 5.0 + 1.0).floor(),
            VerticalAlign::Super => parent.shift - (parent_font.size / 3.0 + 1.0).floor(),
            VerticalAlign::Middle => {
                parent.shift - (parent_font.x_height / 2.0).round() - line_height / 2.0 + above
            }
            VerticalAlign::TextTop => parent.shift - parent_font.ascent + above,
            VerticalAlign::TextBottom => parent.shift + parent_font.descent - below,
            VerticalAlign::Offset(offset) => parent.shift - fin(offset.resolve(line_height)),
            VerticalAlign::Top | VerticalAlign::Bottom => {
                sub = subs.len() as u32;
                subs.push(Sub {
                    top: f32::INFINITY,
                    bottom: f32::NEG_INFINITY,
                    to_top: style.layout.vertical_align == VerticalAlign::Top,
                    baseline: 0.0,
                });
                0.0
            }
        };
        if let Some(entry) = subs.get_mut(sub as usize) {
            entry.top = entry.top.min(shift - above);
            entry.bottom = entry.bottom.max(shift + below);
        }
        VCtx {
            box_id: id,
            shift,
            sub,
        }
    }

    /// The vertical place of an inline-block or other atomic box: the
    /// shift of the top of its margin box from the baseline of its
    /// subtree.
    fn place_atomic(
        &self,
        id: BoxId,
        height: f32,
        baseline: f32,
        parent: &VCtx,
        subs: &mut Vec<Sub>,
    ) -> VInfo {
        let parent_font = self.t.font(parent.box_id);
        let style = self.t.style(id);
        let mut sub = parent.sub;
        let top = match &style.layout.vertical_align {
            VerticalAlign::Baseline => parent.shift - baseline,
            VerticalAlign::Sub => parent.shift + (parent_font.size / 5.0 + 1.0).floor() - baseline,
            VerticalAlign::Super => {
                parent.shift - (parent_font.size / 3.0 + 1.0).floor() - baseline
            }
            VerticalAlign::Middle => {
                parent.shift - (parent_font.x_height / 2.0).round() - height / 2.0
            }
            VerticalAlign::TextTop => parent.shift - parent_font.ascent,
            VerticalAlign::TextBottom => parent.shift + parent_font.descent - height,
            VerticalAlign::Offset(offset) => {
                let line_height = self.t.line_height(id);
                parent.shift - fin(offset.resolve(line_height)) - baseline
            }
            VerticalAlign::Top | VerticalAlign::Bottom => {
                sub = subs.len() as u32;
                let to_top = style.layout.vertical_align == VerticalAlign::Top;
                subs.push(Sub {
                    top: 0.0,
                    bottom: height,
                    to_top,
                    baseline: 0.0,
                });
                return VInfo { shift: 0.0, sub };
            }
        };
        if let Some(entry) = subs.get_mut(sub as usize) {
            entry.top = entry.top.min(top);
            entry.bottom = entry.bottom.max(top + height);
        }
        VInfo { shift: top, sub }
    }

    // ----- UAX #9 bidirectional resolution and visual reordering -----

    /// Returns paragraph-level UAX #9 resolution data for an inline
    /// formatting context when bidirectional text, RTL direction, or
    /// `unicode-bidi` overrides/embeddings/isolates are present, or `None`
    /// on the fast LTR path.
    fn prepare_bidi(
        &self,
        item_start: u32,
        item_end: u32,
        block_rtl: bool,
        block_bidi: UnicodeBidi,
    ) -> Option<BidiData> {
        let mut needs_bidi = block_rtl
            || matches!(
                block_bidi,
                UnicodeBidi::BidiOverride | UnicodeBidi::IsolateOverride | UnicodeBidi::Plaintext
            );
        if !needs_bidi {
            for idx in item_start..item_end {
                let item = self.t.items[idx as usize];
                match item.kind {
                    ItemKind::Open => {
                        let s = self.t.style(item.box_id);
                        if s.text.direction == Direction::Rtl
                            || s.layout.unicode_bidi != UnicodeBidi::Normal
                        {
                            needs_bidi = true;
                            break;
                        }
                    }
                    ItemKind::Text => {
                        let text =
                            &self.t.text[item.start as usize..(item.start + item.len) as usize];
                        if text.bytes().any(|b| b >= 0x80)
                            && text.chars().any(bidi::triggers_bidi)
                        {
                            needs_bidi = true;
                            break;
                        }
                    }
                    _ => {}
                }
            }
        }
        if !needs_bidi {
            return None;
        }

        let count = (item_end - item_start) as usize;
        let mut item_base = vec![0u32; count];
        let mut resolved: Vec<bidi::Resolved> = Vec::new();
        let mut para_input: Vec<BidiInput> = Vec::new();
        let mut para_out: Vec<bidi::Resolved> = Vec::new();
        let mut open_stack: Vec<BoxId> = Vec::new();

        let para_base_level = if block_bidi == UnicodeBidi::Plaintext {
            None
        } else {
            Some(u8::from(block_rtl))
        };
        let block_override = matches!(
            block_bidi,
            UnicodeBidi::BidiOverride | UnicodeBidi::IsolateOverride
        );

        let push_open = |box_id: BoxId, buf: &mut Vec<BidiInput>| {
            let s = self.t.style(box_id);
            let rtl = s.text.direction == Direction::Rtl;
            match s.layout.unicode_bidi {
                UnicodeBidi::Normal => {}
                UnicodeBidi::Embed => buf.push(BidiInput {
                    class: if rtl { BidiClass::RLE } else { BidiClass::LRE },
                    ch: '\0',
                }),
                UnicodeBidi::BidiOverride => buf.push(BidiInput {
                    class: if rtl { BidiClass::RLO } else { BidiClass::LRO },
                    ch: '\0',
                }),
                UnicodeBidi::Isolate => buf.push(BidiInput {
                    class: if rtl { BidiClass::RLI } else { BidiClass::LRI },
                    ch: '\0',
                }),
                UnicodeBidi::IsolateOverride => {
                    buf.push(BidiInput {
                        class: if rtl { BidiClass::RLI } else { BidiClass::LRI },
                        ch: '\0',
                    });
                    buf.push(BidiInput {
                        class: if rtl { BidiClass::RLO } else { BidiClass::LRO },
                        ch: '\0',
                    });
                }
                UnicodeBidi::Plaintext => buf.push(BidiInput {
                    class: BidiClass::FSI,
                    ch: '\0',
                }),
            }
        };
        let push_close = |box_id: BoxId, buf: &mut Vec<BidiInput>| {
            let s = self.t.style(box_id);
            match s.layout.unicode_bidi {
                UnicodeBidi::Normal => {}
                UnicodeBidi::Embed | UnicodeBidi::BidiOverride => buf.push(BidiInput {
                    class: BidiClass::PDF,
                    ch: '\0',
                }),
                UnicodeBidi::Isolate | UnicodeBidi::Plaintext => buf.push(BidiInput {
                    class: BidiClass::PDI,
                    ch: '\0',
                }),
                UnicodeBidi::IsolateOverride => {
                    buf.push(BidiInput {
                        class: BidiClass::PDF,
                        ch: '\0',
                    });
                    buf.push(BidiInput {
                        class: BidiClass::PDI,
                        ch: '\0',
                    });
                }
            }
        };

        let start_para = |open_stack: &[BoxId], buf: &mut Vec<BidiInput>| {
            buf.clear();
            if block_override {
                buf.push(BidiInput {
                    class: if block_rtl {
                        BidiClass::RLO
                    } else {
                        BidiClass::LRO
                    },
                    ch: '\0',
                });
            }
            for &open_id in open_stack {
                push_open(open_id, buf);
            }
        };

        start_para(&open_stack, &mut para_input);
        let mut para_base = 0usize;

        for idx in item_start..item_end {
            let rel = (idx - item_start) as usize;
            let item = self.t.items[idx as usize];
            match item.kind {
                ItemKind::Text => {
                    item_base[rel] = (para_base + para_input.len()) as u32;
                    let text = &self.t.text[item.start as usize..(item.start + item.len) as usize];
                    for ch in text.chars() {
                        para_input.push(BidiInput {
                            class: bidi::bidi_class(ch),
                            ch,
                        });
                    }
                }
                ItemKind::Atomic => {
                    item_base[rel] = (para_base + para_input.len()) as u32;
                    para_input.push(BidiInput {
                        class: BidiClass::ON,
                        ch: '\u{FFFC}',
                    });
                }
                ItemKind::Tab => {
                    item_base[rel] = (para_base + para_input.len()) as u32;
                    para_input.push(BidiInput {
                        class: BidiClass::S,
                        ch: '\t',
                    });
                }
                ItemKind::Marker => {
                    item_base[rel] = (para_base + para_input.len()) as u32;
                    para_input.push(BidiInput {
                        class: BidiClass::ON,
                        ch: '\u{FFFC}',
                    });
                }
                ItemKind::Abs => {
                    item_base[rel] = (para_base + para_input.len()) as u32;
                    para_input.push(BidiInput {
                        class: BidiClass::BN,
                        ch: '\0',
                    });
                }
                ItemKind::Open => {
                    open_stack.push(item.box_id);
                    let before_len = para_input.len();
                    push_open(item.box_id, &mut para_input);
                    let is_isolate = matches!(
                        self.t.style(item.box_id).layout.unicode_bidi,
                        UnicodeBidi::Isolate
                            | UnicodeBidi::IsolateOverride
                            | UnicodeBidi::Plaintext
                    );
                    item_base[rel] = (para_base
                        + if is_isolate {
                            before_len
                        } else {
                            para_input.len()
                        }) as u32;
                    para_input.push(BidiInput {
                        class: BidiClass::BN,
                        ch: '\0',
                    });
                }
                ItemKind::Close => {
                    let is_isolate = matches!(
                        self.t.style(item.box_id).layout.unicode_bidi,
                        UnicodeBidi::Isolate
                            | UnicodeBidi::IsolateOverride
                            | UnicodeBidi::Plaintext
                    );
                    let bn_pos = para_input.len();
                    para_input.push(BidiInput {
                        class: BidiClass::BN,
                        ch: '\0',
                    });
                    push_close(item.box_id, &mut para_input);
                    item_base[rel] = (para_base
                        + if is_isolate {
                            para_input.len() - 1
                        } else {
                            bn_pos
                        }) as u32;
                    if let Some(pos) = open_stack.iter().rposition(|&b| b == item.box_id) {
                        open_stack.truncate(pos);
                    }
                }
                ItemKind::Break => {
                    if item.start == 1 {
                        // U+2028 Line Separator: breaks the line without ending
                        // the bidi paragraph.
                        item_base[rel] = (para_base + para_input.len()) as u32;
                        para_input.push(BidiInput {
                            class: BidiClass::WS,
                            ch: '\u{2028}',
                        });
                    } else {
                        item_base[rel] = (para_base + para_input.len()) as u32;
                        para_input.push(BidiInput {
                            class: BidiClass::B,
                            ch: '\n',
                        });
                        for &open_id in open_stack.iter().rev() {
                            push_close(open_id, &mut para_input);
                        }
                        if block_override {
                            para_input.push(BidiInput {
                                class: BidiClass::PDF,
                                ch: '\0',
                            });
                        }
                        bidi::resolve_paragraph(&para_input, para_base_level, &mut para_out);
                        resolved.extend_from_slice(&para_out);
                        para_base = resolved.len();
                        start_para(&open_stack, &mut para_input);
                    }
                }
                ItemKind::Float => {}
            }
        }
        if !para_input.is_empty() {
            for &open_id in open_stack.iter().rev() {
                push_close(open_id, &mut para_input);
            }
            if block_override {
                para_input.push(BidiInput {
                    class: BidiClass::PDF,
                    ch: '\0',
                });
            }
            bidi::resolve_paragraph(&para_input, para_base_level, &mut para_out);
            resolved.extend_from_slice(&para_out);
        }

        Some(BidiData {
            item_start,
            item_base,
            resolved,
        })
    }

    /// Emits fragments for a line in visual order after UAX #9 L1/L2
    /// reordering and CSS Bidi Box Model edge assignment.
    #[allow(clippy::too_many_arguments)]
    fn emit_bidi_line(
        &mut self,
        pieces: &[Piece],
        open: &[BoxId],
        fl_boxes: &[BoxId],
        fl_vinfo: &[VInfo],
        vinfo: &[VInfo],
        subs: &[Sub],
        baseline: f32,
        height: f32,
        line_top: f32,
        mut x: f32,
        justify: f32,
        real: bool,
        g: &LineGeometry,
        bidi_data: &BidiData,
    ) {
        #[derive(Clone, Copy)]
        struct LineBox {
            box_id: BoxId,
            vinfo: VInfo,
            has_left: bool,
            has_right: bool,
            continued: bool,
            had_content: bool,
            first_vis: usize,
            last_vis: usize,
        }

        #[derive(Clone, Copy)]
        enum VisKind {
            Text {
                item: u32,
                box_id: BoxId,
                b0: u32,
                b1: u32,
                c0: u32,
                c1: u32,
                w: f32,
                vinfo: VInfo,
            },
            Atomic {
                box_id: BoxId,
                w: f32,
                vinfo: VInfo,
            },
            Marker {
                item: u32,
                box_id: BoxId,
                w: f32,
            },
            Tab {
                w: f32,
            },
            Break {
                box_id: BoxId,
                w: f32,
                vinfo: VInfo,
            },
            Abs {
                box_id: BoxId,
                after_real: bool,
            },
            EmptyBox,
            IsolateBarrier,
        }

        #[derive(Clone, Copy)]
        struct VisRun {
            kind: VisKind,
            level: u8,
            anc_start: u32,
            anc_end: u32,
        }

        let continued = open.len();
        let fl_count = fl_boxes.len();
        let mut line_boxes: Vec<LineBox> = Vec::with_capacity(fl_count + continued + 8);
        for (&fl_box, &info) in fl_boxes.iter().zip(fl_vinfo) {
            line_boxes.push(LineBox {
                box_id: fl_box,
                vinfo: info,
                has_left: false,
                has_right: false,
                continued: false,
                had_content: false,
                first_vis: usize::MAX,
                last_vis: usize::MAX,
            });
        }
        for index in 0..continued {
            let box_id = open[index];
            let is_rtl = self.t.style(box_id).text.direction == Direction::Rtl;
            let closes_here = pieces
                .iter()
                .any(|p| p.kind == PieceKind::Close && p.box_id == box_id);
            let no_end = self.t.boxes[box_id as usize].has(flag::NO_END);
            line_boxes.push(LineBox {
                box_id,
                vinfo: vinfo[index],
                has_left: is_rtl && closes_here && !no_end,
                has_right: !is_rtl && closes_here && !no_end,
                continued: true,
                had_content: false,
                first_vis: usize::MAX,
                last_vis: usize::MAX,
            });
        }
        let mut open_piece_lb: Vec<u16> = vec![u16::MAX; pieces.len()];
        for (index, piece) in pieces.iter().enumerate() {
            if piece.kind == PieceKind::Open {
                let box_id = piece.box_id;
                let b_flags = self.t.boxes[box_id as usize].flags;
                let is_rtl = self.t.style(box_id).text.direction == Direction::Rtl;
                let closes_here = pieces[index + 1..]
                    .iter()
                    .any(|p| p.kind == PieceKind::Close && p.box_id == box_id);
                let no_start = b_flags & flag::NO_START != 0;
                let no_end = b_flags & flag::NO_END != 0;
                let lb_idx = line_boxes.len() as u16;
                open_piece_lb[index] = lb_idx;
                line_boxes.push(LineBox {
                    box_id,
                    vinfo: vinfo[continued + index],
                    has_left: if is_rtl {
                        closes_here && !no_end
                    } else {
                        !no_start
                    },
                    has_right: if is_rtl {
                        !no_start
                    } else {
                        closes_here && !no_end
                    },
                    continued: false,
                    had_content: false,
                    first_vis: usize::MAX,
                    last_vis: usize::MAX,
                });
            }
        }

        // First collect per-unit levels and original classes in logical order
        // so UAX #9 rule L1 can reset trailing whitespace accurately.
        let mut line_levels: Vec<u8> = Vec::new();
        let mut line_classes: Vec<BidiClass> = Vec::new();
        let mut line_para_level = u8::from(g.rtl);
        let mut para_level_set = false;
        let mut piece_l1_start: Vec<usize> = vec![0; pieces.len()];

        for (index, piece) in pieces.iter().enumerate() {
            piece_l1_start[index] = line_levels.len();
            let base = bidi_data.base_of(piece.item);
            match piece.kind {
                PieceKind::Text => {
                    for c in piece.c0..piece.c1 {
                        let res = bidi_data.get(base + c);
                        if !para_level_set {
                            line_para_level = res.para_level;
                            para_level_set = true;
                        }
                        line_levels.push(res.level);
                        line_classes.push(class_from_u8(res.orig_class));
                    }
                }
                PieceKind::Atomic | PieceKind::Tab | PieceKind::Break => {
                    let res = bidi_data.get(base);
                    if !para_level_set {
                        line_para_level = res.para_level;
                        para_level_set = true;
                    }
                    line_levels.push(res.level);
                    line_classes.push(class_from_u8(res.orig_class));
                }
                PieceKind::Marker => {
                    if !self.t.boxes[piece.box_id as usize].has(flag::OUTSIDE) {
                        let res = bidi_data.get(base);
                        if !para_level_set {
                            line_para_level = res.para_level;
                            para_level_set = true;
                        }
                        line_levels.push(res.level);
                        line_classes.push(class_from_u8(res.orig_class));
                    }
                }
                _ => {}
            }
        }
        bidi::apply_l1(&mut line_levels, &line_classes, line_para_level);

        // Build logical visual runs, splitting text at post-L1 level changes.
        let mut active: Vec<u16> = (0..(fl_count + continued) as u16).collect();
        let mut anc_pool: Vec<u16> = Vec::new();
        let mut vis_runs: Vec<VisRun> = Vec::new();
        let mut outside_markers: Vec<(u32, BoxId)> = Vec::new();
        let mut has_real_before = false;

        let push_anc = |active: &[u16], pool: &mut Vec<u16>| -> (u32, u32) {
            let start = pool.len() as u32;
            pool.extend_from_slice(active);
            (start, pool.len() as u32)
        };

        for (index, piece) in pieces.iter().enumerate() {
            let info = vinfo[continued + index];
            match piece.kind {
                PieceKind::Open => {
                    let lb_idx = open_piece_lb[index];
                    if (lb_idx as usize) < line_boxes.len() {
                        let lb = &line_boxes[lb_idx as usize];
                        let s = self.t.style(lb.box_id);
                        let is_isolate = matches!(
                            s.layout.unicode_bidi,
                            UnicodeBidi::Isolate
                                | UnicodeBidi::IsolateOverride
                                | UnicodeBidi::Plaintext
                        );
                        if is_isolate {
                            let lvl = bidi_data.get(bidi_data.base_of(piece.item)).level;
                            let (anc_start, anc_end) = push_anc(&active, &mut anc_pool);
                            vis_runs.push(VisRun {
                                kind: VisKind::IsolateBarrier,
                                level: lvl,
                                anc_start,
                                anc_end,
                            });
                        }
                        let is_rtl = s.text.direction == Direction::Rtl;
                        let start_side = if is_rtl { RIGHT } else { LEFT };
                        if !self.t.boxes[lb.box_id as usize].has(flag::NO_START) {
                            let e = self.edges(lb.box_id, g.cb.w);
                            if e.m(start_side) != 0.0
                                || e.bor[start_side] != 0.0
                                || e.pad[start_side] != 0.0
                            {
                                has_real_before = true;
                            }
                        }
                        active.push(lb_idx);
                    }
                }
                PieceKind::Close => {
                    if let Some(pos) = active
                        .iter()
                        .rposition(|&lb| line_boxes[lb as usize].box_id == piece.box_id)
                    {
                        while active.len() > pos {
                            let Some(&lb_idx) = active.last() else {
                                break;
                            };
                            let lb = line_boxes[lb_idx as usize];
                            if !lb.had_content {
                                let (anc_start, anc_end) = push_anc(&active, &mut anc_pool);
                                let lvl = bidi_data.get(bidi_data.base_of(piece.item)).level;
                                vis_runs.push(VisRun {
                                    kind: VisKind::EmptyBox,
                                    level: lvl,
                                    anc_start,
                                    anc_end,
                                });
                                for &a in &active {
                                    line_boxes[a as usize].had_content = true;
                                }
                            }
                            let s = self.t.style(lb.box_id);
                            let is_rtl = s.text.direction == Direction::Rtl;
                            let is_isolate = matches!(
                                s.layout.unicode_bidi,
                                UnicodeBidi::Isolate
                                    | UnicodeBidi::IsolateOverride
                                    | UnicodeBidi::Plaintext
                            );
                            let end_side = if is_rtl { LEFT } else { RIGHT };
                            if !self.t.boxes[lb.box_id as usize].has(flag::NO_END) {
                                let e = self.edges(lb.box_id, g.cb.w);
                                if e.m(end_side) != 0.0
                                    || e.bor[end_side] != 0.0
                                    || e.pad[end_side] != 0.0
                                {
                                    has_real_before = true;
                                }
                            }
                            active.pop();
                            if is_isolate {
                                let lvl = bidi_data.get(bidi_data.base_of(piece.item)).level;
                                let (anc_start, anc_end) = push_anc(&active, &mut anc_pool);
                                vis_runs.push(VisRun {
                                    kind: VisKind::IsolateBarrier,
                                    level: lvl,
                                    anc_start,
                                    anc_end,
                                });
                            }
                        }
                    }
                }
                PieceKind::Text => {
                    if piece.c1 <= piece.c0 {
                        continue;
                    }
                    let item = self.t.items[piece.item as usize];
                    let text_base = (item.start + piece.b0) as usize;
                    let text_slice = &self.t.text[text_base..(item.start + piece.b1) as usize];
                    let l1_base = piece_l1_start[index];

                    let mut run_b0 = piece.b0;
                    let mut run_c0 = piece.c0;
                    let mut run_w = 0.0f32;
                    let mut run_level: Option<u8> = None;
                    let mut run_has_visible = false;

                    for (rel_c, (rel_b, ch)) in text_slice.char_indices().enumerate() {
                        let ch_len = ch.len_utf8() as u32;
                        let b = piece.b0 + rel_b as u32;
                        let c = piece.c0 + rel_c as u32;
                        let lvl = line_levels
                            .get(l1_base + rel_c)
                            .copied()
                            .unwrap_or(line_para_level);
                        let adv = self
                            .t
                            .advances
                            .get((item.adv + c) as usize)
                            .copied()
                            .unwrap_or(0.0);
                        let is_ctrl = bidi::is_control(ch);
                        if !is_ctrl {
                            has_real_before = true;
                        }
                        if is_ctrl {
                            // Explicit Unicode isolate controls act as L2
                            // level barriers; other bidi controls are skipped.
                            if matches!(ch, '\u{2066}'..='\u{2069}') {
                                if let Some(cur_lvl) = run_level.take()
                                    && run_has_visible
                                {
                                    let (anc_start, anc_end) = push_anc(&active, &mut anc_pool);
                                    vis_runs.push(VisRun {
                                        kind: VisKind::Text {
                                            item: piece.item,
                                            box_id: piece.box_id,
                                            b0: run_b0,
                                            b1: b,
                                            c0: run_c0,
                                            c1: c,
                                            w: run_w,
                                            vinfo: info,
                                        },
                                        level: cur_lvl,
                                        anc_start,
                                        anc_end,
                                    });
                                    for &a in &active {
                                        line_boxes[a as usize].had_content = true;
                                    }
                                    run_has_visible = false;
                                }
                                let (anc_start, anc_end) = push_anc(&active, &mut anc_pool);
                                vis_runs.push(VisRun {
                                    kind: VisKind::IsolateBarrier,
                                    level: lvl,
                                    anc_start,
                                    anc_end,
                                });
                            }
                            continue;
                        }
                        match run_level {
                            Some(cur_lvl) if cur_lvl == lvl => {
                                run_w += adv;
                                run_has_visible = true;
                            }
                            Some(cur_lvl) => {
                                if run_has_visible {
                                    let (anc_start, anc_end) = push_anc(&active, &mut anc_pool);
                                    vis_runs.push(VisRun {
                                        kind: VisKind::Text {
                                            item: piece.item,
                                            box_id: piece.box_id,
                                            b0: run_b0,
                                            b1: b,
                                            c0: run_c0,
                                            c1: c,
                                            w: run_w,
                                            vinfo: info,
                                        },
                                        level: cur_lvl,
                                        anc_start,
                                        anc_end,
                                    });
                                    for &a in &active {
                                        line_boxes[a as usize].had_content = true;
                                    }
                                }
                                run_b0 = b;
                                run_c0 = c;
                                run_w = adv;
                                run_level = Some(lvl);
                                run_has_visible = true;
                            }
                            None => {
                                run_b0 = b;
                                run_c0 = c;
                                run_w = adv;
                                run_level = Some(lvl);
                                run_has_visible = true;
                            }
                        }
                        let _ = ch_len;
                    }
                    if let Some(cur_lvl) = run_level
                        && run_has_visible
                    {
                        let (anc_start, anc_end) = push_anc(&active, &mut anc_pool);
                        vis_runs.push(VisRun {
                            kind: VisKind::Text {
                                item: piece.item,
                                box_id: piece.box_id,
                                b0: run_b0,
                                b1: piece.b1,
                                c0: run_c0,
                                c1: piece.c1,
                                w: run_w,
                                vinfo: info,
                            },
                            level: cur_lvl,
                            anc_start,
                            anc_end,
                        });
                        for &a in &active {
                            line_boxes[a as usize].had_content = true;
                        }
                    }
                }
                PieceKind::Atomic => {
                    has_real_before = true;
                    let lvl = line_levels
                        .get(piece_l1_start[index])
                        .copied()
                        .unwrap_or(line_para_level);
                    let (anc_start, anc_end) = push_anc(&active, &mut anc_pool);
                    vis_runs.push(VisRun {
                        kind: VisKind::Atomic {
                            box_id: piece.box_id,
                            w: piece.w,
                            vinfo: info,
                        },
                        level: lvl,
                        anc_start,
                        anc_end,
                    });
                    for &a in &active {
                        line_boxes[a as usize].had_content = true;
                    }
                }
                PieceKind::Marker => {
                    has_real_before = true;
                    if self.t.boxes[piece.box_id as usize].has(flag::OUTSIDE) {
                        outside_markers.push((piece.item, piece.box_id));
                    } else {
                        let lvl = line_levels
                            .get(piece_l1_start[index])
                            .copied()
                            .unwrap_or(line_para_level);
                        let (anc_start, anc_end) = push_anc(&active, &mut anc_pool);
                        vis_runs.push(VisRun {
                            kind: VisKind::Marker {
                                item: piece.item,
                                box_id: piece.box_id,
                                w: piece.w,
                            },
                            level: lvl,
                            anc_start,
                            anc_end,
                        });
                        for &a in &active {
                            line_boxes[a as usize].had_content = true;
                        }
                    }
                }
                PieceKind::Tab => {
                    has_real_before = true;
                    let lvl = line_levels
                        .get(piece_l1_start[index])
                        .copied()
                        .unwrap_or(line_para_level);
                    let (anc_start, anc_end) = push_anc(&active, &mut anc_pool);
                    vis_runs.push(VisRun {
                        kind: VisKind::Tab { w: piece.w },
                        level: lvl,
                        anc_start,
                        anc_end,
                    });
                    for &a in &active {
                        line_boxes[a as usize].had_content = true;
                    }
                }
                PieceKind::Break => {
                    has_real_before = true;
                    let lvl = line_levels
                        .get(piece_l1_start[index])
                        .copied()
                        .unwrap_or(line_para_level);
                    let (anc_start, anc_end) = push_anc(&active, &mut anc_pool);
                    vis_runs.push(VisRun {
                        kind: VisKind::Break {
                            box_id: piece.box_id,
                            w: piece.w,
                            vinfo: info,
                        },
                        level: lvl,
                        anc_start,
                        anc_end,
                    });
                    for &a in &active {
                        line_boxes[a as usize].had_content = true;
                    }
                }
                PieceKind::Abs => {
                    let lvl = bidi_data.get(bidi_data.base_of(piece.item)).level;
                    let (anc_start, anc_end) = push_anc(&active, &mut anc_pool);
                    vis_runs.push(VisRun {
                        kind: VisKind::Abs {
                            box_id: piece.box_id,
                            after_real: has_real_before,
                        },
                        level: lvl,
                        anc_start,
                        anc_end,
                    });
                }
            }
        }
        // Any inline boxes still open at end-of-line without content still
        // get a visual anchor so their borders/padding appear.
        if active.iter().any(|&lb| !line_boxes[lb as usize].had_content) {
            let (anc_start, anc_end) = push_anc(&active, &mut anc_pool);
            vis_runs.push(VisRun {
                kind: VisKind::EmptyBox,
                level: line_para_level,
                anc_start,
                anc_end,
            });
        }

        // An empty inline box between two runs of a higher bidi level must not
        // break their contiguous L2 reversal run.
        for i in 0..vis_runs.len() {
            if matches!(vis_runs[i].kind, VisKind::EmptyBox) {
                let prev_lvl = vis_runs[..i]
                    .iter()
                    .rev()
                    .find(|r| !matches!(r.kind, VisKind::EmptyBox | VisKind::Abs { .. }))
                    .map(|r| r.level);
                let next_lvl = vis_runs[i + 1..]
                    .iter()
                    .find(|r| !matches!(r.kind, VisKind::EmptyBox | VisKind::Abs { .. }))
                    .map(|r| r.level);
                if let (Some(pl), Some(nl)) = (prev_lvl, next_lvl) {
                    vis_runs[i].level = vis_runs[i].level.max(pl.min(nl));
                }
            }
        }

        // UAX #9 rule L2: reorder visual runs.
        bidi::reorder_l2(&mut vis_runs, |run| run.level);

        // Compute visual-first and visual-last run indices for each inline box
        // (ignoring isolate barriers, which have no box geometry).
        for (r_idx, run) in vis_runs.iter().enumerate() {
            if matches!(run.kind, VisKind::IsolateBarrier) {
                continue;
            }
            for &lb_idx in &anc_pool[run.anc_start as usize..run.anc_end as usize] {
                let lb = &mut line_boxes[lb_idx as usize];
                if lb.first_vis == usize::MAX {
                    lb.first_vis = r_idx;
                }
                lb.last_vis = r_idx;
            }
        }

        // Emit outside list markers at the block's start edge.
        for (item_idx, box_id) in outside_markers {
            let item = self.t.items[item_idx as usize];
            let text = &self.t.text[item.start as usize..(item.start + item.len) as usize];
            let text_width: f32 = self.t.advances
                [item.adv as usize..item.adv as usize + text.chars().count()]
                .iter()
                .sum();
            let metrics = self.marker_metrics(box_id, text_width);
            let y_base = line_top + baseline;
            let mx = if g.rtl {
                self.outside_marker_origin(g) - metrics.offset - metrics.width
            } else {
                self.outside_marker_origin(g) + metrics.offset
            };
            {
                let b = &mut self.t.boxes[box_id as usize];
                b.x = mx;
                b.y = y_base - metrics.rise;
                b.w = metrics.width;
                b.h = metrics.height;
                b.flags |= flag::PLACED;
            }
            self.frags.push(Frag {
                kind: FragKind::Marker,
                flags: 0,
                box_id,
                x: mx,
                y: y_base - metrics.rise,
                w: metrics.width,
                h: metrics.height,
                baseline: y_base,
                start: item.start,
                len: item.len,
                adv: item.adv,
                justify: 0.0,
                joins: 0,
            });
        }

        // Walk visual runs left-to-right, opening/closing box fragments.
        let first_frag = self.frags.len();
        struct VisCtx {
            frag: u32,
            lb_idx: u16,
            dx: f32,
            dy: f32,
        }
        let mut vstack_x: Vec<VisCtx> = Vec::new();
        let (mut dx, mut dy) = (0.0f32, 0.0f32);

        for (r_idx, run) in vis_runs.iter().enumerate() {
            if matches!(run.kind, VisKind::IsolateBarrier) {
                continue;
            }
            let anc = &anc_pool[run.anc_start as usize..run.anc_end as usize];
            let mut common = 0usize;
            while common < vstack_x.len()
                && common < anc.len()
                && vstack_x[common].lb_idx == anc[common]
            {
                common += 1;
            }
            while vstack_x.len() > common {
                let Some(ctx) = vstack_x.pop() else {
                    break;
                };
                let lb = &line_boxes[ctx.lb_idx as usize];
                if r_idx - 1 == lb.last_vis && lb.has_right {
                    let e = self.edges(lb.box_id, g.cb.w);
                    x += e.pad[RIGHT] + e.bor[RIGHT];
                    let frag = &mut self.frags[ctx.frag as usize];
                    frag.w = (x + dx - frag.x).max(0.0);
                    frag.flags |= frag_flag::END;
                    x += e.m(RIGHT);
                } else {
                    let frag = &mut self.frags[ctx.frag as usize];
                    frag.w = (x + dx - frag.x).max(0.0);
                }
                dx -= ctx.dx;
                dy -= ctx.dy;
            }
            for &lb_idx in &anc[common..] {
                let lb = &line_boxes[lb_idx as usize];
                let has_left = r_idx == lb.first_vis && lb.has_left;
                let left_edges = if has_left {
                    Some(self.edges(lb.box_id, g.cb.w))
                } else {
                    None
                };
                let margin_left = left_edges.map_or(0.0, |e| e.m(LEFT));
                let (rx, ry) = self.relative_delta(lb.box_id, g.cb.w, g.cb.h, g.cb.rtl);
                dx += rx;
                dy += ry;
                let frag = self.open_box_frag(
                    lb.box_id,
                    x + margin_left,
                    line_top,
                    lb.vinfo,
                    subs,
                    has_left,
                    dx,
                    dy,
                    g.cb.w,
                );
                if let Some(e) = left_edges {
                    x += e.m(LEFT) + e.bor[LEFT] + e.pad[LEFT];
                }
                vstack_x.push(VisCtx {
                    frag,
                    lb_idx,
                    dx: rx,
                    dy: ry,
                });
            }

            match run.kind {
                VisKind::Text {
                    item: item_idx,
                    box_id,
                    b0,
                    b1,
                    c0,
                    c1,
                    w,
                    vinfo: info,
                } => {
                    let sub_baseline = subs
                        .get(info.sub as usize)
                        .map_or(baseline, |sub| sub.baseline);
                    let y_base = line_top + sub_baseline + info.shift;
                    let draw_box = if !fl_boxes.is_empty() {
                        self.t.first_line_text_of(box_id).unwrap_or(box_id)
                    } else {
                        box_id
                    };
                    x = self.emit_bidi_text(
                        item_idx,
                        draw_box,
                        b0,
                        b1,
                        c0,
                        c1,
                        w,
                        run.level,
                        x,
                        dx,
                        dy,
                        y_base,
                        justify,
                    );
                }
                VisKind::Atomic {
                    box_id,
                    w,
                    vinfo: info,
                } => {
                    let sub_baseline = subs
                        .get(info.sub as usize)
                        .map_or(baseline, |sub| sub.baseline);
                    let (margin_left, margin_top, bw, bh) = {
                        let b = &self.t.boxes[box_id as usize];
                        (b.margin[LEFT], b.margin[TOP], b.w, b.h)
                    };
                    let top = line_top + sub_baseline + info.shift;
                    let (rx, ry) = self.relative_delta(box_id, g.cb.w, g.cb.h, g.cb.rtl);
                    let bx = x + margin_left + dx + rx;
                    let by = top + margin_top + dy + ry;
                    {
                        let b = &mut self.t.boxes[box_id as usize];
                        b.x = bx;
                        b.y = by;
                        b.flags |= flag::PLACED;
                    }
                    self.frags.push(Frag {
                        kind: FragKind::Atomic,
                        flags: 0,
                        box_id,
                        x: bx,
                        y: by,
                        w: bw,
                        h: bh,
                        baseline: by + bh,
                        start: 0,
                        len: 0,
                        adv: 0,
                        justify: 0.0,
                        joins: 0,
                    });
                    x += w;
                }
                VisKind::Marker {
                    item: item_idx,
                    box_id,
                    w,
                } => {
                    let item = self.t.items[item_idx as usize];
                    let text_str =
                        &self.t.text[item.start as usize..(item.start + item.len) as usize];
                    let text_width: f32 = self.t.advances
                        [item.adv as usize..item.adv as usize + text_str.chars().count()]
                        .iter()
                        .sum();
                    let metrics = self.marker_metrics(box_id, text_width);
                    let y_base = line_top + baseline;
                    let mx = x + metrics.offset;
                    let is_text_marker = self.t.boxes[box_id as usize].a == crate::fonts::NO_IMAGE
                        && !lists::is_bullet(self.t.style(box_id).text.list_style_type)
                        && item.len > 0;
                    let (m_start, m_len, m_adv) = if is_text_marker && (run.level & 1 == 1) {
                        let chars: Vec<(char, f32)> = text_str
                            .chars()
                            .enumerate()
                            .map(|(i, ch)| {
                                let adv = self
                                    .t
                                    .advances
                                    .get(item.adv as usize + i)
                                    .copied()
                                    .unwrap_or(0.0);
                                (ch, adv)
                            })
                            .collect();
                        let input: Vec<BidiInput> = chars
                            .iter()
                            .map(|&(ch, _)| BidiInput {
                                class: bidi::bidi_class(ch),
                                ch,
                            })
                            .collect();
                        let mut resolved = Vec::new();
                        bidi::resolve_paragraph(&input, Some(1), &mut resolved);
                        let mut ordered: Vec<(char, f32, u8)> = chars
                            .into_iter()
                            .zip(resolved.iter())
                            .map(|((ch, adv), r)| (ch, adv, r.level))
                            .collect();
                        bidi::reorder_l2(&mut ordered, |&(_, _, lvl)| lvl);
                        let start = self.t.text.len() as u32;
                        let adv_start = self.t.advances.len() as u32;
                        for (ch, adv, lvl) in ordered {
                            self.t.text.push(if lvl & 1 == 1 {
                                bidi::mirrored(ch)
                            } else {
                                ch
                            });
                            self.t.advances.push(adv);
                        }
                        let len = self.t.text.len() as u32 - start;
                        (start, len, adv_start)
                    } else {
                        (item.start, item.len, item.adv)
                    };
                    {
                        let b = &mut self.t.boxes[box_id as usize];
                        b.x = mx;
                        b.y = y_base - metrics.rise;
                        b.w = metrics.width;
                        b.h = metrics.height;
                        b.flags |= flag::PLACED;
                    }
                    self.frags.push(Frag {
                        kind: FragKind::Marker,
                        flags: 0,
                        box_id,
                        x: mx,
                        y: y_base - metrics.rise,
                        w: metrics.width,
                        h: metrics.height,
                        baseline: y_base,
                        start: m_start,
                        len: m_len,
                        adv: m_adv,
                        justify: 0.0,
                        joins: 0,
                    });
                    x += w;
                }
                VisKind::Tab { w } => {
                    x += w;
                }
                VisKind::Break {
                    box_id,
                    w,
                    vinfo: info,
                } => {
                    if self.t.boxes[box_id as usize].node.is_some() {
                        let font = self.t.font(box_id);
                        let sub_baseline = subs
                            .get(info.sub as usize)
                            .map_or(baseline, |sub| sub.baseline);
                        let y_base = line_top + sub_baseline + info.shift;
                        self.frags.push(Frag {
                            kind: FragKind::Text,
                            flags: 0,
                            box_id,
                            x: x + dx,
                            y: y_base - font.ascent + dy,
                            w: 0.0,
                            h: font.ascent + font.descent,
                            baseline: y_base + dy,
                            start: 0,
                            len: 0,
                            adv: 0,
                            justify: 0.0,
                            joins: 0,
                        });
                    }
                    x += w;
                }
                VisKind::Abs { box_id, after_real } => {
                    if self.t.boxes[box_id as usize].has(flag::WAS_BLOCK) {
                        let sx = if g.rtl { g.cb.px + g.cb.w } else { g.cb.px };
                        let sy = if after_real {
                            line_top + height
                        } else {
                            line_top
                        };
                        self.note_abs(box_id, g.block, sx + dx, sy + dy);
                    } else {
                        self.note_abs(box_id, g.block, x + dx, line_top + dy);
                    }
                }
                VisKind::EmptyBox | VisKind::IsolateBarrier => {}
            }
        }

        while let Some(ctx) = vstack_x.pop() {
            let lb = &line_boxes[ctx.lb_idx as usize];
            if lb.last_vis != usize::MAX && lb.has_right {
                let e = self.edges(lb.box_id, g.cb.w);
                x += e.pad[RIGHT] + e.bor[RIGHT];
                let frag = &mut self.frags[ctx.frag as usize];
                frag.w = (x + dx - frag.x).max(0.0);
                frag.flags |= frag_flag::END;
                x += e.m(RIGHT);
            } else {
                let frag = &mut self.frags[ctx.frag as usize];
                frag.w = (x + dx - frag.x).max(0.0);
            }
            dx -= ctx.dx;
            dy -= ctx.dy;
        }
        let _ = (dx, dy);

        if !real {
            for frag in &mut self.frags[first_frag..] {
                if frag.kind == FragKind::Box {
                    frag.y = line_top;
                    frag.h = 0.0;
                    let is_cont = line_boxes
                        .iter()
                        .any(|lb| lb.continued && lb.box_id == frag.box_id);
                    if self.t.boxes[frag.box_id as usize].has(flag::NO_START | flag::NO_END)
                        || (is_cont && frag.w == 0.0)
                    {
                        frag.flags |= frag_flag::PHANTOM;
                    }
                }
            }
        }
    }

    /// Combined text (`text-combine-upright`) copied in visual order for
    /// the bidi algorithm is still combined, at the copy's offset.
    fn note_combined(&mut self, original: u32, copy: u32) {
        if let Some(&width) = self.t.combined.get(&original) {
            self.t.combined.insert(copy, width);
        }
    }

    /// Emits one or more `FragKind::Text` fragments for a bidi visual text run,
    /// stripping invisible bidi control characters, reversing and mirroring
    /// odd-level non-RTL runs, and keeping contiguous RTL-script segments in
    /// logical order so DirectWrite shapes them natively.
    #[allow(clippy::too_many_arguments)]
    fn emit_bidi_text(
        &mut self,
        item_idx: u32,
        box_id: BoxId,
        b0: u32,
        b1: u32,
        c0: u32,
        c1: u32,
        w: f32,
        level: u8,
        mut x: f32,
        dx: f32,
        dy: f32,
        y_base: f32,
        justify: f32,
    ) -> f32 {
        let item = self.t.items[item_idx as usize];
        let font = self.t.font(box_id);
        let letter_spaced = self.t.style(box_id).text.letter_spacing != 0.0;
        let odd = level & 1 == 1;

        let slice = &self.t.text[(item.start + b0) as usize..(item.start + b1) as usize];
        let mut chars: Vec<(char, f32)> = Vec::with_capacity((c1 - c0) as usize);
        let mut has_ctrl = false;
        let mut has_rtl = false;
        for (rel_c, ch) in slice.chars().enumerate() {
            if bidi::is_control(ch) {
                has_ctrl = true;
                continue;
            }
            if bidi::is_rtl_script_char(ch) {
                has_rtl = true;
            }
            let adv = self
                .t
                .advances
                .get((item.adv + c0 + rel_c as u32) as usize)
                .copied()
                .unwrap_or(0.0);
            chars.push((ch, adv));
        }
        if chars.is_empty() {
            return x;
        }

        // Fast path: even level with no control chars and no RTL-script chars.
        if !odd && !has_ctrl && !has_rtl {
            let mut width = w;
            if justify != 0.0 {
                let spaces = chars.iter().filter(|&&(ch, _)| ch == ' ').count();
                width += justify * spaces as f32;
            }
            self.frags.push(Frag {
                kind: FragKind::Text,
                flags: 0,
                box_id,
                x: x + dx,
                y: y_base - font.ascent + dy,
                w: width,
                h: font.ascent + font.descent,
                baseline: y_base + dy,
                start: item.start + b0,
                len: b1 - b0,
                adv: item.adv + c0,
                justify,
                joins: 0,
            });
            return x + width;
        }

        // Even level with control chars or overridden RTL-script chars: emit in
        // logical order (with CHAR_BY_CHAR if RTL chars are present so
        // DirectWrite cannot reverse them).
        if !odd {
            let start = self.t.text.len() as u32;
            let adv_start = self.t.advances.len() as u32;
            let mut width = 0.0f32;
            let mut spaces = 0usize;
            for &(ch, adv) in &chars {
                self.t.text.push(ch);
                self.t.advances.push(adv);
                width += adv;
                if ch == ' ' {
                    spaces += 1;
                }
            }
            let len = self.t.text.len() as u32 - start;
            if justify != 0.0 {
                width += justify * spaces as f32;
            }
            self.frags.push(Frag {
                kind: FragKind::Text,
                flags: if has_rtl { frag_flag::CHAR_BY_CHAR } else { 0 },
                box_id,
                x: x + dx,
                y: y_base - font.ascent + dy,
                w: width,
                h: font.ascent + font.descent,
                baseline: y_base + dy,
                start,
                len,
                adv: adv_start,
                justify,
                joins: 0,
            });
            self.note_combined(item.start, start);
            return x + width;
        }

        // Odd (RTL) level: split into contiguous RTL-script segments (drawn
        // natively in logical order unless letter-spaced) vs non-RTL segments
        // (reversed and mirrored per UAX #9 L4), emitted in reverse segment
        // order so the whole run reads right-to-left.
        let mut segments: Vec<(usize, usize, bool)> = Vec::new();
        let mut i = 0;
        while i < chars.len() {
            let rtl_seg = !letter_spaced && bidi::is_rtl_script_char(chars[i].0);
            let seg_start = i;
            i += 1;
            while i < chars.len() {
                let ch = chars[i].0;
                let belongs = if rtl_seg {
                    bidi::is_rtl_script_char(ch) || bidi::bidi_class(ch) == BidiClass::NSM
                } else {
                    letter_spaced || !bidi::is_rtl_script_char(ch)
                };
                if !belongs {
                    break;
                }
                i += 1;
            }
            segments.push((seg_start, i, rtl_seg));
        }

        // Combined text (`text-combine-upright`) is one upright glyph box
        // drawn as a single horizontal run: its right-to-left letters are
        // put in visual order here, as nothing reorders them later.
        let combined = self.t.combined.contains_key(&item.start);
        for &(seg_start, seg_end, rtl_seg) in segments.iter().rev() {
            let start = self.t.text.len() as u32;
            let adv_start = self.t.advances.len() as u32;
            let mut seg_w = 0.0f32;
            let mut spaces = 0usize;
            if rtl_seg && combined {
                for &(ch, adv) in chars[seg_start..seg_end].iter().rev() {
                    self.t.text.push(ch);
                    self.t.advances.push(adv);
                    seg_w += adv;
                }
            } else if rtl_seg {
                for &(ch, adv) in &chars[seg_start..seg_end] {
                    self.t.text.push(ch);
                    self.t.advances.push(adv);
                    seg_w += adv;
                }
            } else {
                for &(ch, adv) in chars[seg_start..seg_end].iter().rev() {
                    self.t.text.push(bidi::mirrored(ch));
                    self.t.advances.push(adv);
                    seg_w += adv;
                    if ch == ' ' {
                        spaces += 1;
                    }
                }
            }
            let len = self.t.text.len() as u32 - start;
            if justify != 0.0 {
                seg_w += justify * spaces as f32;
            }
            self.frags.push(Frag {
                kind: FragKind::Text,
                flags: 0,
                box_id,
                x: x + dx,
                y: y_base - font.ascent + dy,
                w: seg_w,
                h: font.ascent + font.descent,
                baseline: y_base + dy,
                start,
                len,
                adv: adv_start,
                justify,
                joins: 0,
            });
            self.note_combined(item.start, start);
            x += seg_w;
        }
        x
    }
}

struct BidiData {
    item_start: u32,
    item_base: Vec<u32>,
    resolved: Vec<bidi::Resolved>,
}

impl BidiData {
    #[inline]
    fn base_of(&self, item: u32) -> u32 {
        self.item_base
            .get(item.saturating_sub(self.item_start) as usize)
            .copied()
            .unwrap_or(0)
    }

    #[inline]
    fn get(&self, index: u32) -> bidi::Resolved {
        self.resolved.get(index as usize).copied().unwrap_or_default()
    }
}

fn class_from_u8(v: u8) -> BidiClass {
    use BidiClass::*;
    match v {
        0 => L,
        1 => R,
        2 => AL,
        3 => EN,
        4 => ES,
        5 => ET,
        6 => AN,
        7 => CS,
        8 => NSM,
        9 => BN,
        10 => B,
        11 => S,
        12 => WS,
        13 => ON,
        14 => LRE,
        15 => RLE,
        16 => LRO,
        17 => RLO,
        18 => PDF,
        19 => LRI,
        20 => RLI,
        21 => FSI,
        22 => PDI,
        _ => ON,
    }
}

struct LineGeometry {
    block: BoxId,
    /// The top of the line from the top of the block's content box.
    top: f32,
    /// The left limit of the line from the content box's left edge.
    left: f32,
    /// The width between the floats.
    avail: f32,
    indent: f32,
    text_align: TextAlign,
    rtl: bool,
    justify: bool,
    cb: Cb,
}

pub(crate) struct MarkerMetrics {
    /// How far the marker moves the text that follows it.
    pub advance: f32,
    /// Where the marker is drawn from its place on the line.
    pub offset: f32,
    pub width: f32,
    pub height: f32,
    /// How far above the baseline its top is.
    pub rise: f32,
}

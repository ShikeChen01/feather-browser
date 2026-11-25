//! Inline formatting contexts: line boxes (CSS 2.1 sections 9.4.2, 10.8,
//! 16.1 to 16.6; CSS Text 3 sections 4.1.2 and 5 for what happens to
//! white space at the ends of lines and where lines may break).
//!
//! A block container's inline items are consumed left to right. Content
//! collects in a *pending* run until a break opportunity is reached,
//! where it is *committed* to the line if it fits; otherwise the line
//! ends before it. A line whose first run does not fit beside floats
//! moves down; one that does not fit at all overflows.

use feather_style::{OverflowWrap, TextAlign, VerticalAlign, WordBreak};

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
        let start = if b.has(flag::NO_START) {
            0.0
        } else {
            edges.m(LEFT) + edges.bor[LEFT] + edges.pad[LEFT]
        };
        let end = if b.has(flag::NO_END) {
            0.0
        } else {
            edges.m(RIGHT) + edges.bor[RIGHT] + edges.pad[RIGHT]
        };
        (start, end)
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
                advance: if outside { 0.0 } else { font.ascent },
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
                ItemKind::Open | ItemKind::Close | ItemKind::Abs | ItemKind::Float => {}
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
        let rtl = style.text.direction == feather_style::Direction::Rtl;
        let block_wraps = style.text.white_space.wraps();
        let _ = block_wraps;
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
            // One line, possibly tried again lower down or for a taller
            // band.
            let result = loop {
                attempts += 1;
                cursor = line_start;
                pieces.clear();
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
                            let used = cw + pw + ahead;
                            if line_empty || fw <= avail - used + EPSILON {
                                self.place_float(item.box_id, cb, bfc, line_top, fw, fh);
                                let band = bfc.floats.band(line_top, probe, cb.bx, cb.bx + cb.w);
                                left = band.0;
                                right = band.1;
                                avail = right - left - line_indent;
                            } else {
                                deferred.push(at);
                            }
                        }
                        ItemKind::Break => {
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
                                            before_wraps && !is_space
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
                let abs_mark = self.pending_abs.len();
                let (line, result) = self.finish_line(&mut pieces, &open, &geometry);
                // A line taller than the band it was fitted to may reach
                // floats further down: fit it again to the taller band.
                if result.real && result.height > probe + EPSILON && attempts < 4 {
                    let band = bfc
                        .floats
                        .band(top_bfc + y, result.height, cb.bx, cb.bx + cb.w);
                    if band.0 > left + EPSILON || band.1 < right - EPSILON {
                        self.frags.truncate(frag_mark);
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
                }
                deferred.clear();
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
            }
        } else {
            bfc.y = top_bfc + y;
            Flow {
                all_collapsed: false,
                last_bottom: bfc.y,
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
        g: &LineGeometry,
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
                    let text = &self.t.text
                        [(item.start + piece.b0) as usize..(item.start + piece.b1) as usize];
                    if white_space.collapses_spaces() {
                        if text.ends_with(' ') {
                            let advance = self
                                .t
                                .advances
                                .get((item.adv + piece.c1 - 1) as usize)
                                .copied()
                                .unwrap_or(0.0);
                            let piece = &mut pieces[index];
                            piece.b1 -= 1;
                            piece.c1 -= 1;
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
                                .get((item.adv + piece.c1 - 1 - back) as usize)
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
                PieceKind::Text => real |= piece.c1 > piece.c0,
                PieceKind::Atomic | PieceKind::Marker | PieceKind::Tab | PieceKind::Break => {
                    real = true
                }
                PieceKind::Open | PieceKind::Close => {
                    // An edge with a margin, border or padding makes a
                    // line box even when they add up to nothing.
                    let b = &self.t.boxes[piece.box_id as usize];
                    let (side, missing) = if piece.kind == PieceKind::Open {
                        (LEFT, b.has(flag::NO_START))
                    } else {
                        (RIGHT, b.has(flag::NO_END))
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
        let mut x = g.cb.px + g.left + g.indent;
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
        } else if g.rtl && free < 0.0 && matches!(align, TextAlign::Right | TextAlign::Justify) {
            // Right-to-left text that is too long overflows on the left.
            x += free;
        }
        let line_x = x;

        // ----- fragments -----
        let line_top = g.cb.py + g.top;
        let first_frag = self.frags.len() as u32;
        let mut xstack = std::mem::take(&mut self.scratch.xstack);
        xstack.clear();
        let (mut dx, mut dy) = (0.0f32, 0.0f32);
        for index in 0..continued {
            let box_id = open[index];
            let info = vinfo[index];
            let (rx, ry) = self.relative_delta(box_id, g.cb.w, g.cb.h, g.cb.rtl);
            dx += rx;
            dy += ry;
            let frag = self.open_box_frag(box_id, x, line_top, info, &subs, false, dx, dy, g.cb.w);
            xstack.push(XCtx {
                frag,
                box_id,
                dx: rx,
                dy: ry,
            });
        }
        for (index, piece) in pieces.iter().enumerate() {
            let info = vinfo[continued + index];
            let sub_baseline = subs
                .get(info.sub as usize)
                .map_or(baseline, |sub| sub.baseline);
            match piece.kind {
                PieceKind::Open => {
                    let has_start = !self.t.boxes[piece.box_id as usize].has(flag::NO_START);
                    let margin_left = if has_start {
                        self.edges(piece.box_id, g.cb.w).m(LEFT)
                    } else {
                        0.0
                    };
                    let (rx, ry) = self.relative_delta(piece.box_id, g.cb.w, g.cb.h, g.cb.rtl);
                    dx += rx;
                    dy += ry;
                    let frag = self.open_box_frag(
                        piece.box_id,
                        x + margin_left,
                        line_top,
                        info,
                        &subs,
                        has_start,
                        dx,
                        dy,
                        g.cb.w,
                    );
                    xstack.push(XCtx {
                        frag,
                        box_id: piece.box_id,
                        dx: rx,
                        dy: ry,
                    });
                    x += piece.w;
                }
                PieceKind::Close => {
                    let has_end = !self.t.boxes[piece.box_id as usize].has(flag::NO_END);
                    let margin_right = if has_end {
                        self.edges(piece.box_id, g.cb.w).m(RIGHT)
                    } else {
                        0.0
                    };
                    x += piece.w;
                    if let Some(position) =
                        xstack.iter().rposition(|ctx| ctx.box_id == piece.box_id)
                    {
                        // Boxes opened inside and not closed (cannot
                        // happen in a well-formed item list) end here too.
                        while xstack.len() > position {
                            let Some(ctx) = xstack.pop() else {
                                break;
                            };
                            let frag = &mut self.frags[ctx.frag as usize];
                            frag.w = (x - margin_right + dx - frag.x).max(0.0);
                            if has_end && ctx.box_id == piece.box_id {
                                frag.flags |= frag_flag::END;
                            }
                            dx -= ctx.dx;
                            dy -= ctx.dy;
                        }
                    }
                }
                PieceKind::Text => {
                    if piece.c1 > piece.c0 {
                        let item = self.t.items[piece.item as usize];
                        let font = self.t.font(piece.box_id);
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
                        self.frags.push(Frag {
                            kind: FragKind::Text,
                            flags: 0,
                            box_id: piece.box_id,
                            x: x + dx,
                            y: y_base - font.ascent + dy,
                            w: width,
                            h: font.ascent + font.descent,
                            baseline: y_base + dy,
                            start: item.start + piece.b0,
                            len: piece.b1 - piece.b0,
                            adv: item.adv + piece.c0,
                            justify,
                        });
                        x += width;
                    }
                }
                PieceKind::Atomic => {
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
                    });
                    x += piece.w;
                }
                PieceKind::Marker => {
                    let item = self.t.items[piece.item as usize];
                    let text = &self.t.text[item.start as usize..(item.start + item.len) as usize];
                    let text_width: f32 = self.t.advances
                        [item.adv as usize..item.adv as usize + text.chars().count()]
                        .iter()
                        .sum();
                    let metrics = self.marker_metrics(piece.box_id, text_width);
                    let y_base = line_top + baseline;
                    // An outside marker is placed from the start of the
                    // block's content, whatever the line's alignment.
                    let origin = if self.t.boxes[piece.box_id as usize].has(flag::OUTSIDE) {
                        g.cb.px + g.indent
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
                    });
                    x += piece.w;
                }
                PieceKind::Abs => {
                    // The static position: here on the line.
                    self.note_abs(piece.box_id, g.block, x + dx, line_top + dy);
                }
                PieceKind::Tab => {
                    x += piece.w;
                }
                PieceKind::Break => {
                    // A `br` element has a box: no width, as tall as its
                    // font, where the line ends.
                    if self.t.boxes[piece.box_id as usize].node != 0 {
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
                        });
                    }
                    x += piece.w;
                }
            }
        }
        // Inline boxes still open at the end of the line end with it.
        while let Some(ctx) = xstack.pop() {
            let frag = &mut self.frags[ctx.frag as usize];
            frag.w = (x + dx - frag.x).max(0.0);
            dx -= ctx.dx;
            dy -= ctx.dy;
        }
        let _ = dy;
        let count = self.frags.len() as u32 - first_frag;
        if !real {
            // No line box (9.4.2): the empty inline boxes here are points
            // at its place.
            for frag in &mut self.frags[first_frag as usize..] {
                if frag.kind == FragKind::Box {
                    frag.y = line_top;
                    frag.h = 0.0;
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
        });
        index
    }

    fn atomic_baseline(&self, id: BoxId) -> f32 {
        let b = &self.t.boxes[id as usize];
        let height = b.h + b.margin[TOP] + b.margin[BOTTOM];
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
            Kind::TableWrapper => {
                if b.first_baseline.is_nan() {
                    height
                } else {
                    b.margin[TOP] + b.first_baseline
                }
            }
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

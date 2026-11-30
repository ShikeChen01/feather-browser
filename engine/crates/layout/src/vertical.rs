//! Vertical writing modes (CSS Writing Modes 3): `writing-mode`
//! `vertical-rl`, `vertical-lr`, `sideways-rl` and `sideways-lr`, by a
//! logical-to-physical mapping at the box level.
//!
//! Layout itself only knows horizontal lines stacked from top to bottom.
//! A box whose lines run vertically is laid out in its own *frame*, where
//! x is the inline axis and y the block axis, with a style whose physical
//! sides and sizes are turned to match ([`transpose`]): in `vertical-rl`
//! the frame's top is the box's right side, its left the top, its width
//! the height. Every formatting context (block, inline, floats, tables,
//! flex, grid, positioning) then works unchanged inside the frame. When
//! layout is done, [`finish`] turns every position, size and edge back
//! into page coordinates, from the outside in, and gives every box its
//! own style again for painting; text in a vertical line is drawn turned
//! a quarter (`paint.rs`), upright characters standing.
//!
//! A box whose writing mode is not its parent's is an orthogonal flow
//! root (or, in a vertical parent of the other direction, a parallel
//! one): its parent places it in the parent's frame, its contents are in
//! its own. Such a *boundary* box keeps two styles; the parent's layout
//! asks it for its size through the usual entry points
//! (`content_intrinsic`, `bfc_contents`, `flex_contents`,
//! `grid_contents`), which lay its contents out in its own frame at an
//! inline size found as §7.3 says: its height when that is definite, else
//! what fits in its containing block's height or the initial containing
//! block's (shrink to fit).
//!
//! Pages without vertical text pay nothing: [`prepare`] finds no vertical
//! style and returns `None`, and every hook is one `Option` test.

use std::collections::HashMap;
use std::sync::Arc;

use feather_style::{ComputedStyle, TextCombineUpright, TextOrientation, WritingMode};

use crate::layout::{Frag, Layout, Line};
use crate::tree::{BoxId, ItemKind, Kind, NIL, Tree, flag};

/// The frame a box's contents are laid out in.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(u8)]
pub(crate) enum Frame {
    /// Horizontal lines: page coordinates.
    H = 0,
    /// Lines from top to bottom, stacked right to left (`vertical-rl`,
    /// `sideways-rl`).
    Rl = 1,
    /// Lines from top to bottom, stacked left to right (`vertical-lr`).
    Lr = 2,
    /// Lines from bottom to top, stacked left to right (`sideways-lr`).
    Slr = 3,
}

impl Frame {
    pub(crate) fn of(mode: WritingMode) -> Frame {
        match mode {
            WritingMode::HorizontalTb => Frame::H,
            WritingMode::VerticalRl | WritingMode::SidewaysRl => Frame::Rl,
            WritingMode::VerticalLr => Frame::Lr,
            WritingMode::SidewaysLr => Frame::Slr,
        }
    }

    fn from_bits(bits: u8) -> Frame {
        match bits & 3 {
            1 => Frame::Rl,
            2 => Frame::Lr,
            3 => Frame::Slr,
            _ => Frame::H,
        }
    }

    pub(crate) fn vertical(self) -> bool {
        self != Frame::H
    }

    /// For each side of the frame (top, right, bottom, left), the
    /// physical side it is.
    pub(crate) fn sides(self) -> [usize; 4] {
        match self {
            Frame::H => [0, 1, 2, 3],
            Frame::Rl => [1, 2, 3, 0],
            Frame::Lr => [3, 2, 1, 0],
            Frame::Slr => [3, 0, 1, 2],
        }
    }
}

/// Per-box bits of [`State::bits`].
const OWN: u8 = 3;
const OUTER_SHIFT: u8 = 2;
const BOUNDARY: u8 = 1 << 4;
const ENTERED: u8 = 1 << 5;

/// What layout keeps about writing modes while it runs (vertical pages
/// only).
pub(crate) struct State {
    /// Per box: the frame of its contents (bits 0-1), the frame it is
    /// placed in (bits 2-3), boundary and entered bits.
    bits: Vec<u8>,
    /// Per box: its own style, given back when layout is done.
    orig: Vec<u32>,
    /// Per boundary box: the style its contents see.
    inner: HashMap<BoxId, u32>,
    /// Per boundary box: the preferred widths of its contents in its own
    /// frame.
    inner_intrinsic: HashMap<BoxId, [f32; 2]>,
    /// The viewport in page coordinates.
    viewport: (f32, f32),
}

impl State {
    fn own(&self, id: BoxId) -> Frame {
        Frame::from_bits(self.bits.get(id as usize).copied().unwrap_or(0) & OWN)
    }

    fn outer(&self, id: BoxId) -> Frame {
        Frame::from_bits(self.bits.get(id as usize).copied().unwrap_or(0) >> OUTER_SHIFT)
    }
}

/// Whether text of this style is set on the central baseline (CSS Inline
/// 3: vertical typographic mode, not turned sideways).
pub(crate) fn central(style: &ComputedStyle) -> bool {
    matches!(
        style.text.writing_mode,
        WritingMode::VerticalRl | WritingMode::VerticalLr
    ) && style.text.text_orientation != TextOrientation::Sideways
}

/// Whether a character stands upright in vertical text of this style
/// (UAX #50 `U` and `Tu`; `Tr` characters are turned, as when a font has
/// no vertical form for them).
pub(crate) fn upright(style: &ComputedStyle, ch: char) -> bool {
    if !central(style) {
        return false;
    }
    if style.text.text_orientation == TextOrientation::Upright {
        // Scripts written vertically by nature (Mongolian, Phags-pa) keep
        // their own vertical orientation (§5.1).
        return !matches!(ch as u32, 0x1800..=0x18AF | 0x11660..=0x1167F | 0xA840..=0xA877);
    }
    upright_char(ch)
}

/// UAX #50 `Vertical_Orientation` `U` or `Tu`, in ranges.
pub(crate) fn upright_char(ch: char) -> bool {
    let c = ch as u32;
    if c < 0xA7 {
        return false;
    }
    // Brackets and the long vowel mark are `Tr`: turned.
    if matches!(
        c,
        0x3008..=0x3011 | 0x3014..=0x301F | 0x30A0 | 0x30FC | 0xFE59..=0xFE5E | 0xFF08 | 0xFF09
            | 0xFF0D | 0xFF1C..=0xFF1E | 0xFF3B | 0xFF3D | 0xFF3F | 0xFF5B..=0xFF60 | 0xFFE3
    ) {
        return false;
    }
    matches!(
        c,
        0xA7 | 0xA9 | 0xAE | 0xB1 | 0xBC..=0xBE | 0xD7 | 0xF7
            | 0x2EA..=0x2EB
            | 0x1100..=0x11FF
            | 0x1401..=0x167F
            | 0x18B0..=0x18FF
            | 0x2016 | 0x2020..=0x2021 | 0x2030..=0x2031 | 0x203B..=0x203C | 0x2042
            | 0x2047..=0x2049 | 0x2051 | 0x2065 | 0x20DD..=0x20E0 | 0x20E2..=0x20E4
            | 0x2100..=0x2101 | 0x2103..=0x2109 | 0x210F | 0x2113..=0x2114 | 0x2116..=0x2117
            | 0x211E..=0x2123 | 0x2125 | 0x2127 | 0x2129 | 0x212E | 0x2135..=0x213F
            | 0x2145..=0x214A | 0x214C..=0x214D | 0x214F..=0x2189 | 0x218C..=0x218F
            | 0x221E | 0x2234..=0x2235 | 0x2300..=0x2307 | 0x230C..=0x231F | 0x2322..=0x2328
            | 0x232B..=0x237D | 0x237F..=0x238A | 0x23BE..=0x23CD | 0x23CF | 0x23D1..=0x23DB
            | 0x23E2..=0x2422 | 0x2424..=0x24FF | 0x25A0..=0x2619 | 0x2620..=0x2767
            | 0x2776..=0x2793 | 0x2B12..=0x2B2F | 0x2B50..=0x2B59 | 0x2BB8..=0x2BFF
            | 0x2E80..=0xA4CF
            | 0xA960..=0xA97F
            | 0xAC00..=0xD7FF
            | 0xE000..=0xFAFF
            | 0xFE10..=0xFE1F
            | 0xFE30..=0xFE48
            | 0xFE50..=0xFE57
            | 0xFE5F..=0xFE62
            | 0xFE67..=0xFE6F
            | 0xFF01..=0xFF0C
            | 0xFF0E..=0xFF1B
            | 0xFF1F..=0xFF60
            | 0xFFE0..=0xFFE7
            | 0xFFF0..=0xFFF8
            | 0xFFFC..=0xFFFD
            | 0x1F000..=0x1FAFF
            | 0x20000..=0x2FFFD
            | 0x30000..=0x3FFFD
    )
}

/// The writing mode of a box's own style, as a frame, for the kinds of
/// box that can have one; others follow their parent.
fn own_frame(tree: &Tree, id: BoxId, parent_frame: Frame) -> Frame {
    let b = &tree.boxes[id as usize];
    match b.kind {
        Kind::Block | Kind::Flex | Kind::Grid | Kind::Cell | Kind::Caption | Kind::TableWrapper => {
            let own = Frame::of(tree.style(id).text.writing_mode);
            // An anonymous box is laid out in its parent's frame.
            if own != parent_frame && b.has(flag::ANON) {
                parent_frame
            } else {
                own
            }
        }
        _ => parent_frame,
    }
}

/// A style with its physical sides and sizes turned into the frame's.
fn transpose(style: &ComputedStyle, frame: Frame) -> ComputedStyle {
    let mut s = style.clone();
    if frame == Frame::H {
        return s;
    }
    let m = frame.sides();
    fn pick<T: Clone>(edges: [&T; 4], side: usize) -> T {
        edges[side].clone()
    }
    {
        let old = &style.margin;
        let e = [&old.top, &old.right, &old.bottom, &old.left];
        let margin = Arc::make_mut(&mut s.margin);
        margin.top = pick(e, m[0]);
        margin.right = pick(e, m[1]);
        margin.bottom = pick(e, m[2]);
        margin.left = pick(e, m[3]);
    }
    {
        let old = &style.padding;
        let e = [&old.top, &old.right, &old.bottom, &old.left];
        let padding = Arc::make_mut(&mut s.padding);
        padding.top = pick(e, m[0]);
        padding.right = pick(e, m[1]);
        padding.bottom = pick(e, m[2]);
        padding.left = pick(e, m[3]);
    }
    {
        let old = &style.border;
        let e = [&old.top, &old.right, &old.bottom, &old.left];
        let border = Arc::make_mut(&mut s.border);
        border.top = pick(e, m[0]);
        border.right = pick(e, m[1]);
        border.bottom = pick(e, m[2]);
        border.left = pick(e, m[3]);
    }
    {
        let old = &style.layout;
        let e = [&old.top, &old.right, &old.bottom, &old.left];
        let layout = Arc::make_mut(&mut s.layout);
        layout.top = pick(e, m[0]);
        layout.right = pick(e, m[1]);
        layout.bottom = pick(e, m[2]);
        layout.left = pick(e, m[3]);
        layout.overflow_x = old.overflow_y;
        layout.overflow_y = old.overflow_x;
    }
    {
        let old = &style.size;
        let size = Arc::make_mut(&mut s.size);
        size.width = old.height.clone();
        size.height = old.width.clone();
        size.min_width = old.min_height.clone();
        size.min_height = old.min_width.clone();
        size.max_width = old.max_height.clone();
        size.max_height = old.max_width.clone();
        if let Some(ratio) = old.aspect_ratio.ratio
            && ratio > 0.0
            && ratio.is_finite()
        {
            size.aspect_ratio.ratio = Some(1.0 / ratio);
        }
    }
    // `border-spacing` is logical already: its first value is the
    // spacing along the inline axis, which is the frame's x.
    s
}

/// Finds out whether the page has vertical text and, if it has, gets the
/// tree ready to be laid out frame by frame.
pub(crate) fn prepare(tree: &mut Tree) -> Option<Box<State>> {
    if tree.boxes.is_empty()
        || !tree
            .styles
            .iter()
            .any(|style| style.text.writing_mode.is_vertical())
    {
        return None;
    }
    tree.vertical = true;
    let count = tree.boxes.len();
    let mut state = Box::new(State {
        bits: vec![0; count],
        orig: tree.boxes.iter().map(|b| b.style).collect(),
        inner: HashMap::new(),
        inner_intrinsic: HashMap::new(),
        viewport: tree.viewport,
    });

    // The viewport takes the principal writing mode (§8): the body's when
    // the root element has a `body` child, else the root element's. The
    // root element uses it too (its children inherit its computed one).
    // Layout or paint containment on either stops the body's from
    // propagating (CSS Containment 2 §3.2, §3.3).
    let mut root_frame = Frame::H;
    let mut root = NIL;
    let mut child = tree.boxes[0].first_child;
    while child != NIL {
        if tree.boxes[child as usize].has(flag::ROOT) {
            root = child;
            root_frame = Frame::of(tree.style(child).text.writing_mode);
            break;
        }
        child = tree.boxes[child as usize].next;
    }
    let contained = |tree: &Tree, id: u32| tree.style(id).paint.extra.containment().is_independent();
    if root != NIL && !contained(tree, root) {
        let mut child = tree.boxes[root as usize].first_child;
        while child != NIL {
            if tree.boxes[child as usize].has(flag::BODY) {
                if !contained(tree, child) {
                    root_frame = Frame::of(tree.style(child).text.writing_mode);
                }
                break;
            }
            child = tree.boxes[child as usize].next;
        }
    }
    state.bits[0] = root_frame as u8 | (root_frame as u8) << OUTER_SHIFT;

    // Every box in document order: its frame and its parent's.
    let mut transposed: HashMap<(u32, Frame), u32> = HashMap::new();
    let mut restyle = |tree: &mut Tree, style: u32, frame: Frame| -> u32 {
        if frame == Frame::H {
            return style;
        }
        if let Some(&known) = transposed.get(&(style, frame)) {
            return known;
        }
        let index = (style as usize).min(tree.styles.len().saturating_sub(1));
        let new_style = transpose(&tree.styles[index], frame);
        let new_index = tree.styles.len() as u32;
        tree.styles.push(new_style);
        let font = tree.style_font.get(index).copied().unwrap_or(0);
        tree.style_font.resize(new_index as usize, 0);
        tree.style_font.push(font);
        if tree.style_bg.len() > index {
            let bg = tree.style_bg[index];
            tree.style_bg.resize(new_index as usize, None);
            tree.style_bg.push(bg);
        }
        transposed.insert((style, frame), new_index);
        new_index
    };
    {
        let style = tree.boxes[0].style;
        tree.boxes[0].style = restyle(tree, style, root_frame);
    }
    let mut at = tree.boxes[0].first_child;
    let mut guard = 0usize;
    while at != NIL && guard <= count * 2 {
        guard += 1;
        let parent = tree.boxes[at as usize].parent;
        let parent_frame = if parent == NIL {
            root_frame
        } else {
            state.own(parent)
        };
        let own = if at == root {
            root_frame
        } else {
            own_frame(tree, at, parent_frame)
        };
        let mut bits = own as u8 | (parent_frame as u8) << OUTER_SHIFT;
        let style = tree.boxes[at as usize].style;
        if own != parent_frame {
            bits |= BOUNDARY;
            let inner = restyle(tree, style, own);
            state.inner.insert(at, inner);
            tree.boxes[at as usize].style = restyle(tree, style, parent_frame);
            // An orthogonal flow root starts a formatting context.
            tree.boxes[at as usize].flags |= flag::BFC;
        } else {
            tree.boxes[at as usize].style = restyle(tree, style, own);
        }
        state.bits[at as usize] = bits;
        // Next in document order.
        let b = &tree.boxes[at as usize];
        if b.first_child != NIL {
            at = b.first_child;
            continue;
        }
        let mut up = at;
        loop {
            let b = &tree.boxes[up as usize];
            if b.next != NIL {
                at = b.next;
                break;
            }
            if b.parent == NIL || b.parent == 0 {
                at = NIL;
                break;
            }
            up = b.parent;
        }
    }

    // Upright characters advance by the height of their font's em box,
    // and text set with `text-combine-upright: all` takes one em.
    for index in 0..tree.items.len() {
        let item = tree.items[index];
        if item.kind != ItemKind::Text {
            continue;
        }
        let style = tree.style(item.box_id);
        if !style.text.writing_mode.is_vertical() {
            continue;
        }
        let start = item.start as usize;
        let end = start + item.len as usize;
        let Some(text) = tree.text.get(start..end) else {
            continue;
        };
        // `text-combine-upright` does nothing in sideways writing modes.
        // `digits <n>` combines a run of at most n ASCII digits with no
        // digit before or after it.
        let tcu = style.text.text_combine_upright;
        let combine = matches!(
            style.text.writing_mode,
            WritingMode::VerticalRl | WritingMode::VerticalLr
        ) && match tcu.digits() {
            None => tcu == TextCombineUpright::All,
            Some(most) => {
                let digit_at = |at: usize, last: bool| {
                    let Some(other) = tree.items.get(at) else {
                        return false;
                    };
                    if other.kind != ItemKind::Text {
                        return false;
                    }
                    let (s, e) = (other.start as usize, (other.start + other.len) as usize);
                    let Some(t) = tree.text.get(s..e) else {
                        return false;
                    };
                    let ch = if last { t.chars().next_back() } else { t.chars().next() };
                    ch.is_some_and(|c| c.is_ascii_digit())
                };
                !text.is_empty()
                    && text.len() <= most
                    && text.bytes().all(|b| b.is_ascii_digit())
                    && !(index > 0 && digit_at(index - 1, true))
                    && !digit_at(index + 1, false)
            }
        };
        let font = tree.font_raw(item.box_id);
        let em = font.ascent + font.descent;
        if combine {
            // Collapsible spaces at either end are not part of the
            // composition (Writing Modes 3 §9.1.1): its width leaves them out.
            let count = text.chars().count();
            let trims = style.text.white_space.collapses_spaces();
            let lead = if trims { text.chars().take_while(|&c| c == ' ').count() } else { 0 };
            let trail = if lead == count || !trims {
                0
            } else {
                text.chars().rev().take_while(|&c| c == ' ').count()
            };
            let from = item.adv as usize + lead;
            let to = (item.adv as usize + count - trail).max(from);
            let total: f32 = tree.advances.get(from..to).map_or(0.0, |a| a.iter().sum());
            // Letter and word spacing do not apply inside the composition
            // (Writing Modes 3 §9.1.2): take what measuring added back out.
            let spacing: f32 = text
                .chars()
                .skip(lead)
                .take(to - from)
                .filter(|&ch| !crate::bidi::is_control(ch))
                .map(|ch| {
                    style.text.letter_spacing
                        + if ch == ' ' || ch == '\u{A0}' {
                            style.text.word_spacing
                        } else {
                            0.0
                        }
                })
                .sum();
            let total = if spacing.is_finite() {
                (total - spacing).max(0.0)
            } else {
                total
            };
            for (i, _) in text.chars().enumerate() {
                let slot = item.adv as usize + i;
                if let Some(advance) = tree.advances.get_mut(slot) {
                    *advance = if i == 0 { em } else { 0.0 };
                }
            }
            tree.combined.insert(item.start, total);
            continue;
        }
        let uprights: Vec<usize> = text
            .chars()
            .enumerate()
            .filter(|&(_, ch)| upright(style, ch))
            .map(|(i, _)| i)
            .collect();
        for i in uprights {
            let slot = item.adv as usize + i;
            if let Some(advance) = tree.advances.get_mut(slot) {
                *advance = em;
            }
        }
    }

    if root_frame.vertical() {
        tree.viewport = (tree.viewport.1, tree.viewport.0);
    }
    Some(state)
}

/// Turns a rectangle of a frame into page coordinates; `(ow, oh)` is the
/// page size of the box the rectangle is measured from.
fn to_page(frame: Frame, r: [f32; 4], ow: f32, oh: f32) -> [f32; 4] {
    let [x, y, w, h] = r;
    match frame {
        Frame::H => r,
        Frame::Rl => [ow - y - h, x, h, w],
        Frame::Lr => [y, x, h, w],
        Frame::Slr => [y, oh - x - w, h, w],
    }
}

fn sides_to_page(frame: Frame, logical: [f32; 4]) -> [f32; 4] {
    let m = frame.sides();
    let mut out = [0.0; 4];
    for (i, &side) in m.iter().enumerate() {
        out[side] = logical[i];
    }
    out
}

/// A coordinate of the block axis of a frame (a baseline) as a page x.
fn block_to_page(frame: Frame, y: f32, ow: f32) -> f32 {
    match frame {
        Frame::Rl => ow - y,
        _ => y,
    }
}

/// After layout: every box, line and fragment in page coordinates (each
/// still from its offset parent, as layout leaves them), and every box
/// with its own style again.
pub(crate) fn finish(tree: &mut Tree, lines: &mut [Line], frags: &mut [Frag], state: &State) {
    for (b, &style) in tree.boxes.iter_mut().zip(state.orig.iter()) {
        b.style = style;
    }
    tree.viewport = state.viewport;
    if tree.boxes.is_empty() {
        return;
    }
    {
        let b = &mut tree.boxes[0];
        b.w = state.viewport.0;
        b.h = state.viewport.1;
    }
    let count = tree.boxes.len();
    let mut offset_parent: Vec<BoxId> = vec![NIL; count];
    let mut at: BoxId = 0;
    let mut guard = 0usize;
    while guard <= count * 2 {
        guard += 1;
        let (kind, placed, parent) = {
            let b = &tree.boxes[at as usize];
            (b.kind, b.has(flag::PLACED), b.parent)
        };
        if parent != NIL {
            offset_parent[at as usize] = if tree.boxes[parent as usize].kind == Kind::Inline {
                offset_parent[parent as usize]
            } else {
                parent
            };
        }
        let frame = state.outer(at);
        if at != 0 && frame.vertical() {
            if kind == Kind::Inline {
                let b = &mut tree.boxes[at as usize];
                b.margin = sides_to_page(frame, b.margin);
                b.pad = sides_to_page(frame, b.pad);
                b.bor = sides_to_page(frame, b.bor);
            } else if kind != Kind::Text && placed {
                let op = offset_parent[at as usize];
                let (ow, oh) = if op == NIL {
                    state.viewport
                } else {
                    let p = &tree.boxes[op as usize];
                    (p.w, p.h)
                };
                let b = &mut tree.boxes[at as usize];
                let [x, y, w, h] = to_page(frame, [b.x, b.y, b.w, b.h], ow, oh);
                b.x = x;
                b.y = y;
                b.w = w;
                b.h = h;
                b.margin = sides_to_page(frame, b.margin);
                b.pad = sides_to_page(frame, b.pad);
                b.bor = sides_to_page(frame, b.bor);
            }
        }
        let own = state.own(at);
        if own.vertical() && placed && tree.boxes[at as usize].has(flag::INLINE_KIDS) {
            let (ow, oh, (start, count)) = {
                let b = &tree.boxes[at as usize];
                (b.w, b.h, b.lines)
            };
            let end = (start as usize + count as usize).min(lines.len());
            for line in &mut lines[(start as usize).min(end)..end] {
                let [x, y, _, _] = to_page(own, [line.x, line.y, 0.0, 0.0], ow, oh);
                line.baseline = block_to_page(own, line.baseline, ow);
                line.x = x;
                line.y = y;
                let first = line.first as usize;
                let last = (first + line.count as usize).min(frags.len());
                for frag in &mut frags[first.min(last)..last] {
                    let [x, y, w, h] = to_page(own, [frag.x, frag.y, frag.w, frag.h], ow, oh);
                    frag.x = x;
                    frag.y = y;
                    frag.w = w;
                    frag.h = h;
                    frag.baseline = block_to_page(own, frag.baseline, ow);
                    frag.flags |= crate::layout::frag_flag::VERTICAL;
                    if own == Frame::Slr {
                        frag.flags |= crate::layout::frag_flag::UPWARD;
                    }
                }
            }
        }
        // Next in document order; boxes never placed keep their subtree
        // out, as in `absolutize`.
        let b = &tree.boxes[at as usize];
        if b.first_child != NIL && (placed || kind == Kind::Inline || at == 0) {
            at = b.first_child;
            continue;
        }
        let mut up = at;
        loop {
            if up == 0 {
                return;
            }
            let b = &tree.boxes[up as usize];
            if b.next != NIL {
                at = b.next;
                break;
            }
            if b.parent == NIL {
                return;
            }
            up = b.parent;
        }
    }
}

/// What a boundary box had while its contents were laid out in its own
/// frame.
struct Saved {
    style: u32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    margin: [f32; 4],
    pad: [f32; 4],
    bor: [f32; 4],
}

impl Layout<'_> {
    /// A box whose contents are in another frame than the one it is
    /// placed in, seen from outside.
    #[inline]
    pub(crate) fn is_boundary(&self, id: BoxId) -> bool {
        match &self.v {
            None => false,
            Some(v) => v
                .bits
                .get(id as usize)
                .is_some_and(|&bits| bits & (BOUNDARY | ENTERED) == BOUNDARY),
        }
    }

    /// Whether the boxes laid out in this box align on a central baseline
    /// (vertical text that is not sideways), so a missing baseline is
    /// synthesized halfway across a box rather than at its bottom.
    pub(crate) fn central_context(&self, id: BoxId) -> bool {
        self.t.vertical && id != NIL && central(self.t.style(id))
    }

    /// Whether a box is laid out in a vertical frame, where its width is
    /// a height on the page.
    #[inline]
    pub(crate) fn turned(&self, id: BoxId) -> bool {
        self.v.as_ref().is_some_and(|v| v.own(id).vertical())
    }

    /// An absolutely positioned box with both `left` and `right` set,
    /// whose auto width fills the room between them.
    pub(crate) fn abspos_stretched(&self, id: BoxId) -> bool {
        use feather_style::{LengthPercentageAuto, Position};
        let layout = &self.t.style(id).layout;
        matches!(layout.position, Position::Absolute | Position::Fixed)
            && !matches!(layout.left, LengthPercentageAuto::Auto)
            && !matches!(layout.right, LengthPercentageAuto::Auto)
    }

    /// A boundary box whose contents are being laid out now.
    #[inline]
    pub(crate) fn is_entered(&self, id: BoxId) -> bool {
        match &self.v {
            None => false,
            Some(v) => v
                .bits
                .get(id as usize)
                .is_some_and(|&bits| bits & ENTERED != 0),
        }
    }

    /// Switches a boundary box to its own frame: its inner style, and its
    /// padding and borders turned into the frame.
    fn enter(&mut self, id: BoxId) -> Option<Saved> {
        let v = self.v.as_mut()?;
        let inner = *v.inner.get(&id)?;
        let (outer, own) = (v.outer(id), v.own(id));
        v.bits[id as usize] |= ENTERED;
        let b = &mut self.t.boxes[id as usize];
        let saved = Saved {
            style: b.style,
            x: b.x,
            y: b.y,
            w: b.w,
            h: b.h,
            margin: b.margin,
            pad: b.pad,
            bor: b.bor,
        };
        b.style = inner;
        let turn = |sides: [f32; 4]| {
            // Outer frame to page, page to own frame.
            let page = sides_to_page(outer, sides);
            let m = own.sides();
            [page[m[0]], page[m[1]], page[m[2]], page[m[3]]]
        };
        b.pad = turn(saved.pad);
        b.bor = turn(saved.bor);
        b.margin = turn(saved.margin);
        if outer.vertical() != own.vertical() {
            b.w = saved.h;
            b.h = saved.w;
        }
        Some(saved)
    }

    fn leave(&mut self, id: BoxId, saved: Saved) {
        if let Some(v) = self.v.as_mut()
            && let Some(bits) = v.bits.get_mut(id as usize)
        {
            *bits &= !ENTERED;
        }
        let b = &mut self.t.boxes[id as usize];
        b.style = saved.style;
        b.x = saved.x;
        b.y = saved.y;
        b.w = saved.w;
        b.h = saved.h;
        b.margin = saved.margin;
        b.pad = saved.pad;
        b.bor = saved.bor;
        b.first_baseline = f32::NAN;
        b.last_baseline = f32::NAN;
    }

    /// How a box's own frame lies in the frame it is placed in: whether
    /// its axes are the other way round (an orthogonal flow), and for each
    /// of its own axes (x, y) whether it runs against the outer frame's
    /// axis it lies along. `(false, [false, false])` without vertical text.
    pub(crate) fn frame_in_outer(&self, id: BoxId) -> (bool, [bool; 2]) {
        let Some(v) = self.v.as_ref() else {
            return (false, [false, false]);
        };
        // The page directions of a frame's x and y axes.
        fn axes(frame: Frame) -> [(i8, i8); 2] {
            match frame {
                Frame::H => [(1, 0), (0, 1)],
                Frame::Rl => [(0, 1), (-1, 0)],
                Frame::Lr => [(0, 1), (1, 0)],
                Frame::Slr => [(0, -1), (1, 0)],
            }
        }
        let (outer, own) = (axes(v.outer(id)), axes(v.own(id)));
        let dot = |a: (i8, i8), b: (i8, i8)| a.0 * b.0 + a.1 * b.1;
        let swap = dot(own[0], outer[0]) == 0;
        let along = |j: usize| outer[if swap { 1 - j } else { j }];
        (
            swap,
            [dot(own[0], along(0)) < 0, dot(own[1], along(1)) < 0],
        )
    }

    /// Whether the box's own frame turns the outer one a quarter (an
    /// orthogonal flow, not a parallel one).
    fn orthogonal(&self, id: BoxId) -> bool {
        self.v
            .as_ref()
            .is_some_and(|v| v.outer(id).vertical() != v.own(id).vertical())
    }

    /// The memo of the preferred widths of a boundary box's contents in
    /// its own frame.
    pub(crate) fn inner_intrinsic_memo(&self, id: BoxId) -> Option<[f32; 2]> {
        self.v.as_ref()?.inner_intrinsic.get(&id).copied()
    }

    pub(crate) fn set_inner_intrinsic(&mut self, id: BoxId, value: [f32; 2]) {
        if let Some(v) = self.v.as_mut() {
            v.inner_intrinsic.insert(id, value);
        }
    }

    /// §7.3: the room for the inline size of an orthogonal flow root whose
    /// own size there is not definite: its containing block's size in
    /// that axis if definite, else the initial containing block's; less
    /// its own margins, borders and padding in that axis (outer frame).
    fn ortho_room(&mut self, id: BoxId) -> f32 {
        let (room, _) = self.ortho_basis(id);
        // Percentage margins and padding refer to the containing block's
        // inline size, in the parent's frame.
        let cb = self.ortho_cb(id);
        let cb_w = if cb != NIL && cb != 0 {
            let b = &self.t.boxes[cb as usize];
            (b.w - b.inset(crate::tree::LEFT) - b.inset(crate::tree::RIGHT)).max(0.0)
        } else {
            self.t.viewport.0
        };
        let edges = self.edges(id, cb_w);
        let used = edges.m(crate::tree::TOP) + edges.m(crate::tree::BOTTOM) + edges.v_inset();
        (room - used).max(0.0)
    }

    /// What §7.3 and percentages of an orthogonal flow root's inline size
    /// refer to: (the room, limited by an indefinite containing block's
    /// max-height; the size percentages resolve against). Both are the
    /// containing block's height when definite, else the initial
    /// containing block's size in that axis.
    /// The box whose size an orthogonal flow root's room comes from: its
    /// nearest ancestor that is not an inline or anonymous box.
    fn ortho_cb(&self, id: BoxId) -> BoxId {
        let mut at = self.t.boxes[id as usize].parent;
        let mut steps = 0;
        while at != NIL && steps < 64 {
            let b = &self.t.boxes[at as usize];
            if b.kind != Kind::Inline && !b.has(flag::ANON) {
                return at;
            }
            at = b.parent;
            steps += 1;
        }
        NIL
    }

    fn ortho_basis(&mut self, id: BoxId) -> (f32, f32) {
        let cb = self.ortho_cb(id);
        let definite = if cb != NIL && cb != 0 {
            self.definite_content_height(cb, 0)
        } else {
            None
        };
        let room = definite.unwrap_or_else(|| {
            // The initial containing block in the outer frame's block axis.
            let viewport_vertical = self.v.as_ref().is_some_and(|v| v.own(0).vertical());
            let outer_vertical = self.v.as_ref().is_some_and(|v| v.outer(id).vertical());
            let (vw, vh) = self.t.viewport;
            if viewport_vertical == outer_vertical {
                vh
            } else {
                vw
            }
        });
        // An indefinite containing block still limits it by its max-height.
        let limited = if definite.is_none() && cb != NIL && cb != 0 {
            let inset = self.edges(cb, 0.0).v_inset();
            match self.heights(cb, None, inset) {
                // A min-height above the max-height wins (10.7).
                (_, min, Some(max)) if max.is_finite() => room.min(max.max(min).max(0.0)),
                _ => room,
            }
        } else {
            room
        };
        (limited, room)
    }

    /// What percentages of an orthogonal flow root's inline size refer
    /// to: see [`ortho_basis`](Self::ortho_basis). A flex or grid item's
    /// are resolved by its container, against its line or area.
    fn percent_basis(&mut self, id: BoxId) -> Option<f32> {
        let parent = self.t.boxes[id as usize].parent;
        if parent != NIL && matches!(self.t.boxes[parent as usize].kind, Kind::Flex | Kind::Grid) {
            return None;
        }
        Some(self.ortho_basis(id).1)
    }

    /// The preferred widths of a boundary box, in its parent's frame:
    /// both are the block size of its contents laid out at the inline size
    /// §7.3 gives (an orthogonal flow), or its contents' own (a parallel
    /// one).
    pub(crate) fn boundary_intrinsic(&mut self, id: BoxId) -> [f32; 2] {
        if !self.orthogonal(id) {
            let Some(saved) = self.enter(id) else {
                return [0.0, 0.0];
            };
            let result = self.content_intrinsic(id);
            self.leave(id, saved);
            return result;
        }
        let room = self.ortho_room(id);
        let basis = self.percent_basis(id);
        let (definite, min_h, max_h) = {
            let edges = self.edges(id, 0.0);
            self.heights(id, basis, edges.v_inset())
        };
        let h = self.measure_block(id, definite, room, min_h, max_h);
        [h, h]
    }

    /// Lays a boundary box's contents out in its own frame at an inline
    /// size (`definite`, else shrunk to fit `room` and clamped) to learn
    /// their block size, without keeping anything.
    fn measure_block(
        &mut self,
        id: BoxId,
        definite: Option<f32>,
        room: f32,
        min_h: f32,
        max_h: Option<f32>,
    ) -> f32 {
        let lines_len = self.lines.len();
        let frags_len = self.frags.len();
        let abs_len = self.pending_abs.len();
        let edges_len = self.tables.edges.len();
        let joins_len = self.t.joins.len();
        let Some(saved) = self.enter(id) else {
            return 0.0;
        };
        let inline = match definite {
            Some(h) => Self::clamp(h, min_h, max_h),
            None => {
                let [min, max] = self.content_intrinsic(id);
                Self::clamp(min.max(room).min(max), min_h, max_h)
            }
        };
        self.probe_depth = self.probe_depth.saturating_add(1);
        let block = self.contents_in_frame(id, inline, None);
        self.probe_depth = self.probe_depth.saturating_sub(1);
        self.leave(id, saved);
        self.lines.truncate(lines_len);
        self.frags.truncate(frags_len);
        self.pending_abs.truncate(abs_len);
        self.tables.edges.truncate(edges_len);
        self.t.joins.truncate(joins_len);
        block
    }

    /// Lays out the contents of an entered box in its own frame; returns
    /// their block size.
    fn contents_in_frame(&mut self, id: BoxId, inline: f32, block: Option<f32>) -> f32 {
        {
            let b = &mut self.t.boxes[id as usize];
            b.w = inline + b.inset(crate::tree::LEFT) + b.inset(crate::tree::RIGHT);
            if let Some(block) = block {
                b.h = block + b.inset(crate::tree::TOP) + b.inset(crate::tree::BOTTOM);
            }
        }
        match self.t.boxes[id as usize].kind {
            Kind::Flex => {
                let (min, max) = match block {
                    Some(h) => (h, Some(h)),
                    None => (0.0, None),
                };
                self.flex_contents(id, inline, block, min, max)
            }
            Kind::Grid => {
                let (min, max) = match block {
                    Some(h) => (h, Some(h)),
                    None => (0.0, None),
                };
                self.grid_contents(id, inline, block, min, max)
            }
            Kind::TableWrapper => self.table_layout(id, inline, inline, block),
            _ => self.bfc_contents(id, inline, block),
        }
    }

    /// The hook of `bfc_contents`, `flex_contents` and `grid_contents` for
    /// a boundary box: its parent gives it a content box `content_w` wide
    /// (its block size, in an orthogonal flow) and maybe `definite_h`
    /// high; its contents are laid out in its own frame. Returns the
    /// content height in the parent's frame, or `None` for any other box.
    pub(crate) fn boundary_contents(
        &mut self,
        id: BoxId,
        content_w: f32,
        definite_h: Option<f32>,
        min_h: f32,
        max_h: Option<f32>,
    ) -> Option<f32> {
        if !self.is_boundary(id) {
            return None;
        }
        if !self.orthogonal(id) {
            // Parallel (vertical-lr in vertical-rl): the same axes, the
            // block direction reversed.
            let saved = self.enter(id)?;
            let mark = self.pending_abs.len();
            let h = self.contents_in_frame(id, content_w, definite_h);
            let used = definite_h.unwrap_or_else(|| Self::clamp(h, min_h, max_h));
            self.drain_inside(id, content_w, used, mark);
            self.leave(id, saved);
            return Some(h);
        }
        let mut definite_h = definite_h;
        let (room, min_h, max_h) = if definite_h.is_none() {
            // Percentages of an indefinite containing block's height
            // refer to the initial containing block here (§7.3).
            let basis = self.percent_basis(id);
            let (own, own_min, own_max) = {
                let edges = self.edges(id, 0.0);
                self.heights(id, basis, edges.v_inset())
            };
            definite_h = own;
            let max_h = match (max_h, own_max) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            (self.ortho_room(id), min_h.max(own_min), max_h)
        } else {
            (0.0, min_h, max_h)
        };
        let saved = self.enter(id)?;
        let inline = match definite_h {
            Some(h) => Self::clamp(h, min_h, max_h),
            None => {
                let [min, max] = self.content_intrinsic(id);
                Self::clamp(min.max(room).min(max), min_h, max_h)
            }
        };
        let mark = self.pending_abs.len();
        let h = self.contents_in_frame(id, inline, Some(content_w));
        if self.t.boxes[id as usize].kind == Kind::Cell {
            // A cell orthogonal to its table aligns its contents in its own
            // block axis, which is the table's inline one: the column's
            // width in the table is its block size (Writing Modes 3 §7.6).
            let free = content_w - h;
            let dy = match self.t.style(id).layout.vertical_align {
                feather_style::VerticalAlign::Middle => free / 2.0,
                feather_style::VerticalAlign::Bottom => free,
                _ => 0.0,
            };
            if dy > 0.0 && dy.is_finite() {
                self.shift_contents(id, 0.0, dy, mark);
            }
        }
        self.drain_inside(id, inline, content_w, mark);
        self.leave(id, saved);
        Some(inline)
    }

    /// The hook of `table_width` for a table in another writing mode than
    /// its parent's: its border-box width in its parent's frame. That of
    /// an orthogonal table is the block size of the table laid out at the
    /// inline size §7.3 gives (fit-content within the room), measured by a
    /// throw-away layout.
    pub(crate) fn boundary_table_width(
        &mut self,
        id: BoxId,
        available: f32,
        cb_w: f32,
    ) -> Option<f32> {
        if !self.is_boundary(id) {
            return None;
        }
        if !self.orthogonal(id) {
            let saved = self.enter(id)?;
            let w = self.table_width(id, available, cb_w);
            self.leave(id, saved);
            return Some(w);
        }
        Some(self.measure_turned_table(id, false))
    }

    /// The least width of an orthogonal table in its parent's frame: the
    /// block size of its rows and captions, without its own size there.
    pub(crate) fn turned_table_least(&mut self, id: BoxId) -> f32 {
        if !self.is_boundary(id) || !self.orthogonal(id) {
            return 0.0;
        }
        self.measure_turned_table(id, true)
    }

    /// Lays an orthogonal table out in its own frame, at the inline size
    /// §7.3 gives, to learn its block size; keeps nothing.
    fn measure_turned_table(&mut self, id: BoxId, rows_only: bool) -> f32 {
        let room = self.ortho_room(id);
        let (_, basis) = self.ortho_basis(id);
        let lines_len = self.lines.len();
        let frags_len = self.frags.len();
        let abs_len = self.pending_abs.len();
        let edges_len = self.tables.edges.len();
        let joins_len = self.t.joins.len();
        let Some(saved) = self.enter(id) else {
            return 0.0;
        };
        let inline = self.table_width(id, room, basis);
        self.probe_depth = self.probe_depth.saturating_add(1);
        if rows_only {
            self.tables.fill = Some((id, 0.0));
        }
        let block = self.table_layout(id, inline, basis, None);
        if rows_only {
            self.tables.fill = None;
        }
        self.probe_depth = self.probe_depth.saturating_sub(1);
        self.leave(id, saved);
        self.lines.truncate(lines_len);
        self.frags.truncate(frags_len);
        self.pending_abs.truncate(abs_len);
        self.tables.edges.truncate(edges_len);
        self.t.joins.truncate(joins_len);
        block
    }

    /// The hook of `table_layout` for a table in another writing mode than
    /// its parent's, `width` wide in its parent's frame: lays the table
    /// out in its own frame and returns its border-box height in the
    /// parent's.
    pub(crate) fn boundary_table_layout(
        &mut self,
        id: BoxId,
        width: f32,
        cb_w: f32,
        cb_h: Option<f32>,
    ) -> Option<f32> {
        if !self.is_boundary(id) {
            return None;
        }
        if !self.orthogonal(id) {
            let saved = self.enter(id)?;
            let h = self.table_layout(id, width, cb_w, cb_h);
            self.leave(id, saved);
            self.t.boxes[id as usize].w = width;
            return Some(h);
        }
        let room = self.ortho_room(id);
        let (_, basis) = self.ortho_basis(id);
        // A flex container asking the table to fill a height (stretch)
        // asks for its inline size here; 0 asks for its own.
        let fill = match self.tables.fill {
            Some((asked_for, fill)) if asked_for == id => {
                self.tables.fill = None;
                fill
            }
            _ => 0.0,
        };
        let saved = self.enter(id)?;
        let inline = self.table_width(id, room, basis).max(fill);
        // Its block size is the width it was given (a flex item's main
        // size wins over its own `width`), never less than its rows.
        self.tables.fill = Some((id, width));
        self.table_layout(id, inline, basis, Some(width));
        self.tables.fill = None;
        self.leave(id, saved);
        self.t.boxes[id as usize].w = width;
        Some(inline)
    }

    /// Lays out the absolutely positioned boxes noted inside an entered
    /// box whose content box in its own frame is now known.
    fn drain_inside(&mut self, id: BoxId, inline: f32, block: f32, mark: usize) {
        if self.probe_depth > 0 {
            return;
        }
        {
            let b = &mut self.t.boxes[id as usize];
            b.w = inline + b.inset(crate::tree::LEFT) + b.inset(crate::tree::RIGHT);
            b.h = block + b.inset(crate::tree::TOP) + b.inset(crate::tree::BOTTOM);
        }
        self.drain_abs(id, mark);
    }
}

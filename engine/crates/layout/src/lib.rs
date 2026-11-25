//! Layout and painting: from a document and its computed styles to boxes
//! with positions (CSS 2.1 chapters 8 to 10 and 17), and from those to
//! drawing (Appendix E).
//!
//! [`layout`] works in three steps:
//!
//! 1. [`build`] walks the document and makes the box tree, collapses
//!    white space and measures the text. Everything that needs a font or
//!    a picture happens here, on the caller's thread, without recursion.
//! 2. [`layout`](mod@layout) and [`inline`] give every box its place,
//!    and [`paint`] turns the boxes into a flat display list. These walk
//!    the box tree recursively; a tree deeper than a few dozen boxes is
//!    laid out on a helper thread whose stack is sized for it, so the
//!    depth of a document never overflows the stack.
//! 3. The [`Page`] keeps the display list, the text, the fonts and
//!    pictures, and one small record per box (for [`Page::dump`] and
//!    [`Page::border_box`]). The box tree itself is dropped.
//!
//! See the crate's README for what is implemented and how pixels are
//! snapped.

#![forbid(unsafe_code)]

mod bidi;
mod breaks;
mod build;
mod floats;
mod fonts;
mod inline;
mod intrinsic;
mod layout;
mod lists;
mod paint;
mod punct;
mod replaced;
mod table;
mod tree;

use std::cell::OnceCell;
use std::fmt::Write as _;

use feather_dom::{Document, NodeId};
use feather_gfx::{Color, Font, FontLibrary, Image, Rect, Sides, Surface};
use feather_style::{Overflow, Styles};

use crate::layout::{Frag, FragKind, Line};
use crate::paint::{Cmd, DisplayList};
use crate::tree::{Kind, NIL, Tree, flag};

/// Where layout gets pictures from.
pub trait Images {
    /// The decoded picture for an address exactly as the page wrote it (in
    /// a `src` attribute or a `url()` of a style), if it could be loaded.
    fn image(&self, address: &str) -> Option<&Image>;
}

/// A page without pictures.
pub struct NoImages;

impl Images for NoImages {
    fn image(&self, _address: &str) -> Option<&Image> {
        None
    }
}

/// Everything layout reads.
pub struct Input<'a> {
    pub document: &'a Document,
    pub styles: &'a Styles,
    /// The size of the window's content area in CSS pixels.
    pub viewport: (f32, f32),
    /// The fonts the page brought with it. Families not found there come
    /// from the fonts installed on the machine.
    pub fonts: &'a FontLibrary,
    pub images: &'a dyn Images,
}

/// What a laid-out page holds, and what laying it out took.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Memory {
    /// Bytes the page holds now: box records, display list, text.
    pub bytes: usize,
    /// Boxes in the page (the lines of [`Page::dump`]).
    pub boxes: usize,
    /// Bytes of the box tree, lines and fragments while the page was laid
    /// out. They were freed when layout finished.
    pub layout_bytes: usize,
    /// Boxes, line boxes and fragments made while laying out.
    pub layout_boxes: usize,
    pub lines: usize,
    pub fragments: usize,
}

/// How long the steps of [`layout`] took.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Timing {
    /// Making the box tree, collapsing white space, measuring text.
    pub build: std::time::Duration,
    /// Placing the boxes and making the display list.
    pub layout: std::time::Duration,
    /// Making the page's own records.
    pub finish: std::time::Duration,
    /// Runs of text the drawing layer was asked to measure (words not
    /// seen before, in each font).
    pub measured: u32,
}

/// One box of the page, in document order.
#[derive(Clone, Copy, Debug)]
struct Entry {
    /// Border box in page coordinates. For an inline box in several
    /// pieces, the rectangle around them.
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    /// The node's id, or 0.
    node: u32,
    /// Text: where its characters are in the page's text. Inline box in
    /// several pieces: where their rectangles are in `Page::pieces`.
    start: u32,
    len: u16,
    /// Index into `Page::names`.
    name: u16,
    depth: u16,
    kind: Kind,
    flags: u8,
}

/// Bits of [`Entry::flags`].
mod entry_flag {
    pub const ANON: u8 = 1;
    pub const FLOAT: u8 = 1 << 1;
    pub const ABS: u8 = 1 << 2;
    pub const FIXED: u8 = 1 << 3;
    pub const REL: u8 = 1 << 4;
    pub const INLINE_LEVEL: u8 = 1 << 5;
    /// Not what the element's rectangle is made of: a pseudo-element's
    /// box, the grid box inside a table's wrapper.
    pub const SECONDARY: u8 = 1 << 6;
    /// An inline box in more than one piece.
    pub const PIECES: u8 = 1 << 7;
}

/// A laid-out page, ready to be painted any number of times.
pub struct Page {
    size: (f32, f32),
    canvas: Color,
    entries: Vec<Entry>,
    names: Vec<Box<str>>,
    /// The rectangles of inline boxes that are in several pieces.
    pieces: Vec<[f32; 4]>,
    /// By node: the rectangles of the blocks an inline box of the node was
    /// broken around.
    in_inline: Vec<(u32, [f32; 4])>,
    list: DisplayList,
    text: String,
    fonts: Vec<Option<Font>>,
    /// The size of each font, to tell what text is out of view.
    font_sizes: Vec<f32>,
    images: Vec<Image>,
    /// Entries by node, made when first asked for.
    by_node: OnceCell<Vec<(u32, u32)>>,
    stats: Memory,
    timing: Timing,
}

/// What the recursive part of layout hands back.
struct Laid {
    lines: Vec<Line>,
    frags: Vec<Frag>,
    list: DisplayList,
    canvas: Color,
    /// The box whose `overflow` went to the viewport.
    viewport_overflow_box: u32,
}

/// Box trees up to this depth are laid out on the caller's stack.
const INLINE_DEPTH: u32 = if cfg!(debug_assertions) { 12 } else { 48 };

/// Stack for the helper thread: a base, and this much for every level of
/// boxes (the deepest chain of calls per level is an inline-block inside
/// a line, a float or a table cell).
const STACK_BASE: usize = 4 << 20;
const STACK_PER_LEVEL: usize = if cfg!(debug_assertions) {
    96 << 10
} else {
    24 << 10
};

fn lay_out(tree: &mut Tree) -> Laid {
    let (mut lines, mut frags, edges) = {
        let mut layout = layout::Layout::new(tree);
        layout.run();
        (
            std::mem::take(&mut layout.lines),
            std::mem::take(&mut layout.frags),
            std::mem::take(&mut layout.tables.edges),
        )
    };
    paint::absolutize(tree, &mut lines, &mut frags);
    let (list, canvas, viewport_overflow_box) = {
        let mut painter = paint::Painter::new(tree, &lines, &frags, &edges);
        let canvas = painter.find_canvas();
        painter.run();
        let overflow_box = painter.viewport_overflow_box;
        (std::mem::take(&mut painter.list), canvas, overflow_box)
    };
    Laid {
        lines,
        frags,
        list,
        canvas,
        viewport_overflow_box,
    }
}

/// Lays out the document for the given viewport. Never panics, whatever
/// the document and styles contain.
pub fn layout(input: &Input<'_>) -> Page {
    let started = std::time::Instant::now();
    let mut resources = fonts::Resources::new(input.fonts, input.images);
    let mut tree =
        build::Builder::new(input.document, input.styles, &mut resources, input.viewport).run();
    let viewport = tree.viewport;
    let mut timing = Timing {
        build: started.elapsed(),
        measured: resources.measure_calls,
        ..Timing::default()
    };
    let started = std::time::Instant::now();

    let laid = if tree.max_depth <= INLINE_DEPTH {
        Some(lay_out(&mut tree))
    } else {
        let stack = STACK_BASE + tree.max_depth as usize * STACK_PER_LEVEL;
        let tree = &mut tree;
        std::thread::scope(|scope| {
            std::thread::Builder::new()
                .name("feather-layout".to_string())
                .stack_size(stack)
                .spawn_scoped(scope, move || lay_out(tree))
                .ok()
                .and_then(|handle| handle.join().ok())
        })
    };
    let Some(laid) = laid else {
        // No thread to be had for a tree this deep: an empty page.
        return Page {
            size: viewport,
            canvas: Color::TRANSPARENT,
            entries: Vec::new(),
            names: Vec::new(),
            pieces: Vec::new(),
            in_inline: Vec::new(),
            list: DisplayList::default(),
            text: String::new(),
            fonts: Vec::new(),
            font_sizes: Vec::new(),
            images: Vec::new(),
            by_node: OnceCell::new(),
            stats: Memory::default(),
            timing,
        };
    };
    timing.layout = started.elapsed();
    let started = std::time::Instant::now();

    let layout_bytes = tree.boxes.capacity() * std::mem::size_of::<tree::LBox>()
        + tree.box_name.capacity() * 2
        + tree.items.capacity() * std::mem::size_of::<tree::Item>()
        + tree.advances.capacity() * 4
        + tree.text.capacity()
        + laid.lines.capacity() * std::mem::size_of::<Line>()
        + laid.frags.capacity() * std::mem::size_of::<Frag>();
    let layout_boxes = tree.boxes.len();
    let (entries, pieces, size) = entries(&tree, &laid);
    // A block inside an inline box takes the whole width of the block
    // the inline box is in, as a line of that inline box would. Zero-height
    // blocks collapse to a point (so they do not widen a span that already
    // has real inline pieces); relative positioning on the block itself does
    // not shift the enclosing static inline's geometry.
    let mut in_inline: Vec<(u32, [f32; 4])> = tree
        .in_inline
        .iter()
        .filter_map(|&(id, node)| {
            let b = tree.boxes.get(id as usize)?;
            if !b.has(flag::PLACED) || b.has(flag::DEAD) {
                return None;
            }
            let (mut bx, mut by) = (b.x, b.y);
            if b.has(flag::REL) && !b.has(flag::ANON) {
                // Subtract the child block's own relative offset (it shifts
                // the block itself, not the enclosing anonymous inline box).
                let (cb_w, cb_h, rtl) = match tree.boxes.get(b.parent as usize) {
                    Some(p) => {
                        let pstyle = tree.style(b.parent);
                        let ph = match &pstyle.size.height {
                            feather_style::Size::Px(px) => Some(*px),
                            _ => None,
                        };
                        (
                            p.content_w(),
                            ph,
                            pstyle.text.direction == feather_style::Direction::Rtl,
                        )
                    }
                    None => (tree.viewport.0, Some(tree.viewport.1), false),
                };
                let style = tree.style(id);
                let left = style.layout.left.resolve(cb_w);
                let right = style.layout.right.resolve(cb_w);
                let resolve_v = |value: &feather_style::LengthPercentageAuto| match value {
                    feather_style::LengthPercentageAuto::Auto => None,
                    feather_style::LengthPercentageAuto::Px(px) => Some(*px),
                    other => cb_h.and_then(|h| other.resolve(h)),
                };
                let top = resolve_v(&style.layout.top);
                let bottom = resolve_v(&style.layout.bottom);
                let dx = match (left, right) {
                    (Some(l), Some(r)) => {
                        if rtl {
                            -r
                        } else {
                            l
                        }
                    }
                    (Some(l), None) => l,
                    (None, Some(r)) => -r,
                    (None, None) => 0.0,
                };
                let dy = match (top, bottom) {
                    (Some(t), _) => t,
                    (None, Some(bt)) => -bt,
                    (None, None) => 0.0,
                };
                if dx.is_finite() {
                    bx -= dx;
                }
                if dy.is_finite() {
                    by -= dy;
                }
            }
            let rect = if b.h == 0.0 {
                [bx, by, 0.0, 0.0]
            } else {
                match tree.boxes.get(b.parent as usize) {
                    Some(parent) if parent.kind != Kind::Inline => [
                        parent.x + parent.inset(tree::LEFT),
                        by,
                        parent.content_w(),
                        b.h,
                    ],
                    _ => [bx, by, b.w, b.h],
                }
            };
            Some((node, rect))
        })
        .collect();
    in_inline.sort_by_key(|entry| entry.0);
    let font_sizes = tree.fonts.iter().map(|font| font.size).collect();
    let mut page = Page {
        size,
        canvas: laid.canvas,
        entries,
        names: std::mem::take(&mut tree.names),
        pieces,
        in_inline,
        list: laid.list,
        text: std::mem::take(&mut tree.text),
        fonts: std::mem::take(&mut resources.fonts),
        font_sizes,
        images: std::mem::take(&mut resources.images),
        by_node: OnceCell::new(),
        stats: Memory::default(),
        timing,
    };
    page.text.shrink_to_fit();
    page.timing.finish = started.elapsed();
    page.stats = Memory {
        bytes: 0,
        boxes: page.entries.len(),
        layout_bytes,
        layout_boxes,
        lines: laid.lines.len(),
        fragments: laid.frags.len(),
    };
    page
}

/// The page's record of every placed box, in document order, the pieces
/// of broken inline boxes, and the size of what can be scrolled to.
fn entries(tree: &Tree, laid: &Laid) -> (Vec<Entry>, Vec<[f32; 4]>, (f32, f32)) {
    let mut entries: Vec<Entry> = Vec::new();
    let mut pieces: Vec<[f32; 4]> = Vec::new();
    let mut size = tree.viewport;
    if tree.boxes.is_empty() {
        return (entries, pieces, size);
    }
    // The pieces of inline boxes that have more than one, by box.
    let mut broken: Vec<(u32, u32)> = Vec::new();
    for (index, frag) in laid.frags.iter().enumerate() {
        if frag.kind == FragKind::Box
            && frag.flags & layout::frag_flag::PHANTOM == 0
            && tree
                .boxes
                .get(frag.box_id as usize)
                .is_some_and(|b| b.lines.0 > 1)
        {
            broken.push((frag.box_id, index as u32));
        }
    }
    broken.sort_unstable();

    // Below this depth nothing adds to the scrollable size: the contents
    // of a box that clips, of a fixed box.
    let mut hidden_below: Option<u32> = None;
    let mut at: u32 = 0;
    let mut depth: u32 = 0;
    loop {
        let b = &tree.boxes[at as usize];
        let placed = b.has(flag::PLACED) && !b.has(flag::DEAD);
        if hidden_below.is_some_and(|limit| depth <= limit) {
            hidden_below = None;
        }
        if placed {
            let mut flags = 0u8;
            if b.has(flag::ANON) {
                flags |= entry_flag::ANON;
            }
            if b.has(flag::FLOAT) {
                flags |= entry_flag::FLOAT;
            }
            if b.has(flag::ABS) {
                flags |= entry_flag::ABS;
            }
            if b.has(flag::FIXED) {
                flags |= entry_flag::FIXED;
            }
            if b.has(flag::REL) {
                flags |= entry_flag::REL;
            }
            if b.has(flag::INLINE_LEVEL) {
                flags |= entry_flag::INLINE_LEVEL;
            }
            if b.has(flag::BEFORE | flag::AFTER)
                || (b.kind == Kind::Table && !b.has(flag::ANON))
                || b.kind == Kind::Marker
            {
                flags |= entry_flag::SECONDARY;
            }
            let (mut start, mut len) = (0u32, 0u16);
            match b.kind {
                Kind::Text => {
                    start = b.lines.0;
                    len = b.lines.1.saturating_sub(b.lines.0).min(u32::from(u16::MAX)) as u16;
                }
                Kind::Inline if b.lines.0 > 1 => {
                    let first = broken.partition_point(|entry| entry.0 < at);
                    start = pieces.len() as u32;
                    for entry in broken[first..].iter().take_while(|entry| entry.0 == at) {
                        let frag = &laid.frags[entry.1 as usize];
                        pieces.push([frag.x, frag.y, frag.w, frag.h]);
                    }
                    len = (pieces.len() as u32 - start).min(u32::from(u16::MAX)) as u16;
                    flags |= entry_flag::PIECES;
                }
                _ => {}
            }
            entries.push(Entry {
                x: b.x,
                y: b.y,
                w: b.w,
                h: b.h,
                node: b.node,
                start,
                len,
                name: tree.box_name.get(at as usize).copied().unwrap_or(0),
                depth: depth.min(u32::from(u16::MAX)) as u16,
                kind: b.kind,
                flags,
            });
            if hidden_below.is_none() && at != 0 {
                if b.has(flag::FIXED) {
                    hidden_below = Some(depth);
                } else {
                    size.0 = size.0.max(b.x + b.w);
                    size.1 = size.1.max(b.y + b.h);
                    let style = tree.style(at);
                    let clips = b.kind != Kind::Inline
                        && at != laid.viewport_overflow_box
                        && (style.layout.overflow_x != Overflow::Visible
                            || style.layout.overflow_y != Overflow::Visible);
                    if clips {
                        hidden_below = Some(depth);
                    }
                }
            }
        }
        // Next box in document order. A box that was never placed keeps
        // what is in it out, except an inline box (its children are
        // placed on their own).
        if b.first_child != NIL && (placed || b.kind == Kind::Inline) && !b.has(flag::DEAD) {
            at = b.first_child;
            depth += 1;
            continue;
        }
        let mut up = at;
        loop {
            let b = &tree.boxes[up as usize];
            if b.next != NIL {
                at = b.next;
                break;
            }
            if b.parent == NIL || up == 0 {
                entries.shrink_to_fit();
                pieces.shrink_to_fit();
                let size = (
                    if size.0.is_finite() {
                        size.0
                    } else {
                        tree.viewport.0
                    },
                    if size.1.is_finite() {
                        size.1
                    } else {
                        tree.viewport.1
                    },
                );
                return (entries, pieces, size);
            }
            up = b.parent;
            depth = depth.saturating_sub(1);
        }
    }
}

/// A number as the dump writes it: whole when it is whole, otherwise two
/// decimals.
fn number(out: &mut String, value: f32) {
    let rounded = value.round();
    if (value - rounded).abs() < 0.005 {
        let _ = write!(out, "{}", if rounded == 0.0 { 0.0 } else { rounded });
    } else {
        let _ = write!(out, "{value:.2}");
    }
}

impl Page {
    /// The size of everything that can be scrolled to, in CSS pixels: at
    /// least the viewport.
    pub fn size(&self) -> (f32, f32) {
        self.size
    }

    /// The boxes as indented text, one per line, for tests and debugging:
    /// kind, element, what takes it out of the flow, and the border box as
    /// `x,y widthxheight` in page coordinates.
    pub fn dump(&self) -> String {
        /// Deeper boxes are written at this indentation with their depth
        /// in front, so that a deep page does not make a huge dump.
        const MAX_INDENT: u16 = 40;
        let mut out = String::with_capacity(self.entries.len() * 48);
        for entry in &self.entries {
            for _ in 0..entry.depth.min(MAX_INDENT) {
                out.push_str("  ");
            }
            if entry.depth > MAX_INDENT {
                let _ = write!(out, "[{}] ", entry.depth);
            }
            out.push_str(entry.kind.name());
            if let Some(name) = self.names.get(usize::from(entry.name))
                && !name.is_empty()
            {
                let _ = write!(out, " <{name}>");
            }
            if entry.kind == Kind::Text {
                let start = entry.start as usize;
                if let Some(text) = self.text.get(start..start + usize::from(entry.len)) {
                    out.push_str(" \"");
                    for (count, ch) in text.chars().enumerate() {
                        if count == 40 {
                            out.push('…');
                            break;
                        }
                        match ch {
                            '"' => out.push_str("\\\""),
                            '\\' => out.push_str("\\\\"),
                            '\n' => out.push_str("\\n"),
                            ch if ch.is_control() => {
                                let _ = write!(out, "\\u{{{:x}}}", ch as u32);
                            }
                            ch => out.push(ch),
                        }
                    }
                    out.push('"');
                }
            }
            for (bit, word) in [
                (entry_flag::ANON, " anonymous"),
                (entry_flag::INLINE_LEVEL, " inline-level"),
                (entry_flag::FLOAT, " float"),
                (entry_flag::ABS, " absolute"),
                (entry_flag::FIXED, " fixed"),
                (entry_flag::REL, " relative"),
            ] {
                if entry.flags & bit != 0 && entry.kind != Kind::Viewport {
                    // Text and markers are never anything but anonymous.
                    if bit == entry_flag::ANON && matches!(entry.kind, Kind::Text | Kind::Marker) {
                        continue;
                    }
                    out.push_str(word);
                }
            }
            out.push(' ');
            number(&mut out, entry.x);
            out.push(',');
            number(&mut out, entry.y);
            out.push(' ');
            number(&mut out, entry.w);
            out.push('x');
            number(&mut out, entry.h);
            if entry.flags & entry_flag::PIECES != 0 {
                let _ = write!(out, " ({} pieces)", entry.len);
            }
            out.push('\n');
        }
        out
    }

    fn by_node(&self) -> &[(u32, u32)] {
        self.by_node.get_or_init(|| {
            let mut index: Vec<(u32, u32)> = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, entry)| {
                    entry.node != 0
                        && entry.flags & entry_flag::SECONDARY == 0
                        && (entry.kind != Kind::Text || entry.name != 0)
                })
                .map(|(index, entry)| (entry.node, index as u32))
                .collect();
            index.sort_unstable();
            index.shrink_to_fit();
            index
        })
    }

    fn entries_of(&self, node: NodeId) -> impl Iterator<Item = &Entry> {
        let index = self.by_node();
        let id = node.get();
        let first = index.partition_point(|entry| entry.0 < id);
        index[first..]
            .iter()
            .take_while(move |entry| entry.0 == id)
            .filter_map(|entry| self.entries.get(entry.1 as usize))
    }

    fn in_inline_of(&self, node: NodeId) -> &[(u32, [f32; 4])] {
        let id = node.get();
        let first = self.in_inline.partition_point(|entry| entry.0 < id);
        let count = self.in_inline[first..]
            .iter()
            .take_while(|entry| entry.0 == id)
            .count();
        &self.in_inline[first..first + count]
    }

    /// The smallest rectangle around all the border boxes of an element,
    /// in page coordinates: what `getBoundingClientRect()` gives when the
    /// page is not scrolled. `None` when the element makes no box.
    pub fn border_box(&self, node: NodeId) -> Option<Rect> {
        let mut bounds: Option<[f32; 4]> = None;
        let has_entries = self.entries_of(node).next().is_some();
        let rects = self
            .entries_of(node)
            .map(|entry| [entry.x, entry.y, entry.w, entry.h])
            .chain(
                self.in_inline_of(node)
                    .iter()
                    .filter(|entry| !has_entries || entry.1[2] > 0.0 || entry.1[3] > 0.0)
                    .map(|entry| entry.1),
            );
        for [x, y, w, h] in rects {
            let (x0, y0, x1, y1) = (x, y, x + w, y + h);
            bounds = Some(match bounds {
                None => [x0, y0, x1, y1],
                Some([a, b, c, d]) => [a.min(x0), b.min(y0), c.max(x1), d.max(y1)],
            });
        }
        bounds.map(|[x0, y0, x1, y1]| Rect::new(x0, y0, x1 - x0, y1 - y0))
    }

    /// The border boxes of an element one by one, in page coordinates, as
    /// `getClientRects()` gives them: one for a block, one per line for an
    /// inline box that is broken over lines. Empty when the element makes
    /// no box.
    pub fn border_boxes(&self, node: NodeId) -> Vec<Rect> {
        let mut rects = Vec::new();
        for entry in self.entries_of(node) {
            if entry.flags & entry_flag::PIECES != 0 {
                let start = entry.start as usize;
                if let Some(pieces) = self.pieces.get(start..start + usize::from(entry.len)) {
                    rects.extend(pieces.iter().map(|&[x, y, w, h]| Rect::new(x, y, w, h)));
                    continue;
                }
            }
            rects.push(Rect::new(entry.x, entry.y, entry.w, entry.h));
        }
        rects.extend(
            self.in_inline_of(node)
                .iter()
                .map(|&(_, [x, y, w, h])| Rect::new(x, y, w, h)),
        );
        // In the order they are on the page.
        rects.sort_by(|a, b| a.y.total_cmp(&b.y));
        rects
    }

    /// How long laying out the page took, step by step.
    pub fn timing(&self) -> Timing {
        self.timing
    }

    /// What the page holds in memory, and what laying it out took.
    pub fn memory(&self) -> Memory {
        let bytes = std::mem::size_of::<Page>()
            + self.entries.capacity() * std::mem::size_of::<Entry>()
            + self.names.iter().map(|name| name.len() + 16).sum::<usize>()
            + self.pieces.capacity() * 16
            + self.in_inline.capacity() * 20
            + self.list.cmds.capacity() * std::mem::size_of::<Cmd>()
            + self.list.borders.capacity() * std::mem::size_of::<paint::BorderCmd>()
            + self.list.tiles.capacity() * std::mem::size_of::<paint::TileCmd>()
            + self.text.capacity()
            + self.fonts.capacity() * std::mem::size_of::<Option<Font>>()
            + self.font_sizes.capacity() * 4
            + self.images.capacity() * std::mem::size_of::<Image>()
            + self.by_node.get().map_or(0, |index| index.capacity() * 8);
        Memory {
            bytes,
            ..self.stats
        }
    }

    /// Paints the part of the page that shows in a surface of the
    /// viewport's size when the page is scrolled by `scroll` CSS pixels.
    ///
    /// Every edge is snapped to a device pixel on its own (to the nearest,
    /// halves up), after scrolling: a rectangle from `x` to `x + width`
    /// covers the pixels from `round(x)` to `round(x + width)`. Text is
    /// drawn with its left edge and its baseline snapped the same way.
    pub fn paint(&self, surface: &mut Surface, scroll: (f32, f32)) -> feather_gfx::Result<()> {
        surface.clear(Color::WHITE)?;
        let scale = if surface.scale().is_finite() && surface.scale() > 0.0 {
            surface.scale()
        } else {
            1.0
        };
        let width = surface.width() as f32 / scale;
        let height = surface.height() as f32 / scale;
        if self.canvas.a > 0 {
            surface.fill_rect(Rect::new(0.0, 0.0, width, height), self.canvas)?;
        }
        let scroll = (
            if scroll.0.is_finite() { scroll.0 } else { 0.0 },
            if scroll.1.is_finite() { scroll.1 } else { 0.0 },
        );
        let mut clips = 0usize;
        let drawn = self.play(surface, scroll, scale, (width, height), &mut clips);
        // Whatever happened, the surface gets its clips back.
        let mut restored = Ok(());
        for _ in 0..clips {
            restored = surface.pop_clip();
            if restored.is_err() {
                break;
            }
        }
        drawn.and(restored)
    }

    fn play(
        &self,
        surface: &mut Surface,
        scroll: (f32, f32),
        scale: f32,
        view: (f32, f32),
        clips: &mut usize,
    ) -> feather_gfx::Result<()> {
        let snap = |value: f32| (value * scale + 0.5).floor() / scale;
        let mut fixed = 0u32;
        // Clips that are out of view: what is inside them is skipped.
        let mut skipping = 0u32;
        for cmd in &self.list.cmds {
            let (sx, sy) = if fixed > 0 { (0.0, 0.0) } else { scroll };
            // Snapped left, top, right, bottom of a rectangle.
            let edges = |x: f32, y: f32, w: f32, h: f32| {
                let x0 = snap(x - sx);
                let y0 = snap(y - sy);
                let x1 = snap(x - sx + w);
                let y1 = snap(y - sy + h);
                (x0, y0, x1, y1)
            };
            let visible = |x0: f32, y0: f32, x1: f32, y1: f32| {
                x1 > x0 && y1 > y0 && x1 > 0.0 && y1 > 0.0 && x0 < view.0 && y0 < view.1
            };
            match *cmd {
                Cmd::FixedBegin => fixed += 1,
                Cmd::FixedEnd => fixed = fixed.saturating_sub(1),
                Cmd::PushClip { x, y, w, h } => {
                    let (x0, y0, x1, y1) = edges(x, y, w, h);
                    if skipping > 0 || !visible(x0, y0, x1, y1) {
                        skipping += 1;
                    } else {
                        surface.push_clip(Rect::new(x0, y0, x1 - x0, y1 - y0))?;
                        *clips += 1;
                    }
                }
                Cmd::PopClip => {
                    if skipping > 0 {
                        skipping -= 1;
                    } else if *clips > 0 {
                        surface.pop_clip()?;
                        *clips -= 1;
                    }
                }
                _ if skipping > 0 => {}
                Cmd::Rect { x, y, w, h, color } => {
                    let (x0, y0, x1, y1) = edges(x, y, w, h);
                    if visible(x0, y0, x1, y1) {
                        surface.fill_rect(Rect::new(x0, y0, x1 - x0, y1 - y0), color)?;
                    }
                }
                Cmd::Border(index) => {
                    let Some(border) = self.list.borders.get(index as usize) else {
                        continue;
                    };
                    let [x, y, w, h] = border.rect;
                    let (x0, y0, x1, y1) = edges(x, y, w, h);
                    if visible(x0, y0, x1, y1) {
                        let [top, right, bottom, left] = border.widths;
                        let [ct, cr, cb, cl] = border.colors;
                        surface.draw_border(
                            Rect::new(x0, y0, x1 - x0, y1 - y0),
                            Sides::new(top, right, bottom, left),
                            Sides::new(ct, cr, cb, cl),
                        )?;
                    }
                }
                Cmd::Tile(index) => {
                    let Some(tile) = self.list.tiles.get(index as usize) else {
                        continue;
                    };
                    let Some(image) = self.images.get(tile.image as usize) else {
                        continue;
                    };
                    // The part of the area that shows.
                    let (x0, y0, x1, y1) = if tile.canvas {
                        (0.0, 0.0, view.0, view.1)
                    } else {
                        let [x, y, w, h] = tile.area;
                        let (x0, y0, x1, y1) = edges(x, y, w, h);
                        (x0.max(0.0), y0.max(0.0), x1.min(view.0), y1.min(view.1))
                    };
                    let [tw, th] = tile.size;
                    if x1 <= x0 || y1 <= y0 || tw < 1.0 || th < 1.0 {
                        continue;
                    }
                    let (ox, oy) = if tile.fixed {
                        (snap(tile.origin[0]), snap(tile.origin[1]))
                    } else {
                        (snap(tile.origin[0] - sx), snap(tile.origin[1] - sy))
                    };
                    // The first copy that reaches into the part that
                    // shows, and how many follow.
                    let (first_x, count_x) = if tile.repeat_x {
                        let first = ox + ((x0 - ox) / tw).floor() * tw;
                        (first, ((x1 - first) / tw).ceil().clamp(0.0, 4096.0) as u32)
                    } else {
                        (ox, 1)
                    };
                    let (first_y, count_y) = if tile.repeat_y {
                        let first = oy + ((y0 - oy) / th).floor() * th;
                        (first, ((y1 - first) / th).ceil().clamp(0.0, 4096.0) as u32)
                    } else {
                        (oy, 1)
                    };
                    surface.push_clip(Rect::new(x0, y0, x1 - x0, y1 - y0))?;
                    *clips += 1;
                    for row in 0..count_y {
                        let y = first_y + row as f32 * th;
                        if y >= y1 || y + th <= y0 {
                            continue;
                        }
                        for column in 0..count_x {
                            let x = first_x + column as f32 * tw;
                            if x >= x1 || x + tw <= x0 {
                                continue;
                            }
                            surface.draw_image(image, Rect::new(x, y, tw, th))?;
                        }
                    }
                    surface.pop_clip()?;
                    *clips -= 1;
                }
                Cmd::Image { image, x, y, w, h } => {
                    let (x0, y0, x1, y1) = edges(x, y, w, h);
                    if visible(x0, y0, x1, y1)
                        && let Some(image) = self.images.get(image as usize)
                    {
                        surface.draw_image(image, Rect::new(x0, y0, x1 - x0, y1 - y0))?;
                    }
                }
                Cmd::Ellipse { x, y, w, h, color } => {
                    let (x0, y0, x1, y1) = edges(x, y, w, h);
                    if visible(x0, y0, x1, y1) {
                        ellipse(surface, (x0, y0, x1, y1), scale, color)?;
                    }
                }
                Cmd::Text {
                    font,
                    start,
                    len,
                    x,
                    baseline,
                    color,
                } => {
                    let size = self
                        .font_sizes
                        .get(font as usize)
                        .copied()
                        .unwrap_or(0.0)
                        .max(1.0);
                    let baseline = snap(baseline - sy);
                    let left = x - sx;
                    if baseline + 2.0 * size < 0.0
                        || baseline - 3.0 * size > view.1
                        || left > view.0
                    {
                        continue;
                    }
                    let start = start as usize;
                    if let Some(Some(font)) = self.fonts.get(font as usize)
                        && let Some(text) = self.text.get(start..start + len as usize)
                    {
                        surface.draw_text(font, text, left, baseline, color)?;
                    }
                }
            }
        }
        Ok(())
    }
}

/// Fills the ellipse inside a rectangle whose edges are on device pixels,
/// one row of device pixels at a time.
fn ellipse(
    surface: &mut Surface,
    (x0, y0, x1, y1): (f32, f32, f32, f32),
    scale: f32,
    color: Color,
) -> feather_gfx::Result<()> {
    let rows = ((y1 - y0) * scale).round().clamp(0.0, 4096.0) as u32;
    let columns = ((x1 - x0) * scale).round().max(0.0);
    if rows == 0 || columns <= 0.0 {
        return Ok(());
    }
    let radius = rows as f32 / 2.0;
    for row in 0..rows {
        let dy = (row as f32 + 0.5 - radius) / radius;
        let half = (1.0 - dy * dy).max(0.0).sqrt() * columns / 2.0;
        let left = (columns / 2.0 - half).round();
        let right = (columns / 2.0 + half).round();
        if right > left {
            surface.fill_rect(
                Rect::new(
                    x0 + left / scale,
                    y0 + row as f32 / scale,
                    (right - left) / scale,
                    1.0 / scale,
                ),
                color,
            )?;
        }
    }
    Ok(())
}

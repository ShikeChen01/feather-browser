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
//! 3. The [`Page`] keeps the display list, the text (or where it is in
//!    the document, [`source`]), the fonts and
//!    pictures, and one small record per box (for [`Page::dump`] and
//!    [`Page::border_box`]). The box tree itself is dropped.
//!
//! See the crate's README for what is implemented and how pixels are
//! snapped.

#![forbid(unsafe_code)]

mod bidi;
mod breaks;
mod build;
mod controls;
mod flex;
mod floats;
mod fonts;
mod grid;
mod inline;
mod intrinsic;
mod layout;
mod lists;
mod paint;
mod punct;
mod replaced;
mod source;
mod table;
mod tree;
mod vertical;
mod words;

use std::cell::OnceCell;
use std::fmt::Write as _;

use feather_dom::{Document, NodeId};
pub use feather_forms::FormState;
use feather_gfx::{
    Color, FilterOp, Font, FontLibrary, Image, ImageInterpolation, PathCmd, Rect, Sides, Surface,
};
use feather_style::{Overflow, Styles};

use crate::layout::{Frag, FragKind, Line};
use crate::paint::{Cmd, DisplayList, HitCmd, HitList};
use crate::tree::{Kind, NIL, Tree, flag};

/// Where layout gets pictures from.
pub trait Images {
    /// The decoded picture for an address exactly as the page wrote it (in
    /// a `src` attribute or a `url()` of a style), if it could be loaded.
    fn image(&self, address: &str) -> Option<&Image>;

    /// The intrinsic size in pixels of the picture at `address`, without
    /// requiring its pixels to be decoded. Defaults to the size of
    /// [`Images::image`].
    fn image_size(&self, address: &str) -> Option<(u32, u32)> {
        self.image(address)
            .map(|image| (image.width(), image.height()))
    }

    /// A decoded picture for `address` sized for drawing at `width` by
    /// `height` device pixels (both greater than zero). Implementations may
    /// decode at a reduced size no smaller than `(width, height)`, clamped to
    /// the picture's intrinsic size. Defaults to cloning [`Images::image`].
    fn image_scaled(&self, address: &str, _width: u32, _height: u32) -> Option<Image> {
        self.image(address).cloned()
    }

    /// Whether the picture at `address` is resolution-independent (such as SVG)
    /// and can be rasterized cleanly above its intrinsic size. Defaults to
    /// `false`.
    fn is_vector(&self, _address: &str) -> bool {
        false
    }

    /// The intrinsic size in CSS pixels of an inline `<svg>` element, if
    /// rasterizable. Defaults to `None` (falls back to a 300x150 empty
    /// replaced box).
    fn inline_svg_size(&self, _node: NodeId) -> Option<(u32, u32)> {
        None
    }

    /// A rasterized picture for an inline `<svg>` element sized for drawing at
    /// `width` by `height` device pixels (both greater than zero). Defaults to
    /// `None`.
    fn inline_svg_scaled(&self, _node: NodeId, _width: u32, _height: u32) -> Option<Image> {
        None
    }

    /// The backing bitmap of a `<canvas>` element, `width` by `height`
    /// pixels (its `width` and `height` attributes, scaled down to keep
    /// within 4096 × 4096 pixels), drawn over the canvas's content box.
    /// Asked for only when the canvas is painted, never with a zero size.
    /// Defaults to `None`: a blank canvas, transparent and holding no
    /// pixels.
    fn canvas_bitmap(&self, _node: NodeId, _width: u32, _height: u32) -> Option<Image> {
        None
    }

    /// The natural size of the frame a `<video>` element shows, if it has
    /// one; its picture is then asked for with
    /// [`canvas_bitmap`](Self::canvas_bitmap). Defaults to `None` (a
    /// video is 300 by 150 pixels until it has a frame).
    fn video_size(&self, _node: NodeId) -> Option<(u32, u32)> {
        None
    }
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
    /// The live state of the page's form controls (what was typed, ticked,
    /// chosen), for a page somebody is using; `None`: every control shows
    /// what its attributes say.
    pub forms: Option<&'a FormState>,
    /// The element with focus: a focused text control shows its caret.
    pub focus: Option<NodeId>,
    /// The page keeps a copy of the text it draws (white space collapsed,
    /// `text-transform` applied), so that [`Page::paint`] and
    /// [`Page::dump`] need nothing else. `false`: it keeps where the text
    /// is in the document instead, and a small copy of only what is not
    /// the document's own; [`Page::paint_document`] and
    /// [`Page::dump_document`] are then given the document (`paint` draws
    /// no text).
    pub keep_text: bool,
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

/// Metadata for a scrollable container (`overflow: scroll` or `overflow: auto`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollContainer {
    pub node: NodeId,
    /// Scrollport (padding box) `[x, y, width, height]` in page coordinates.
    pub viewport: [f32; 4],
    /// Total scrollable content size `(width, height)` in CSS pixels (at least
    /// the viewport size).
    pub content_size: (f32, f32),
}

/// A laid-out page, ready to be painted any number of times.
pub struct Page {
    size: (f32, f32),
    viewport: (f32, f32),
    canvas: Color,
    entries: Vec<Entry>,
    names: Vec<Box<str>>,
    /// The rectangles of inline boxes that are in several pieces.
    pieces: Vec<[f32; 4]>,
    /// By node: the rectangles of the blocks an inline box of the node was
    /// broken around.
    in_inline: Vec<(u32, [f32; 4])>,
    scroll_containers: Vec<ScrollContainer>,
    list: DisplayList,
    hit: HitList,
    /// The text drawn, for a page that keeps it (`Input::keep_text`).
    text: String,
    /// Otherwise where it is in the document.
    store: Option<Box<source::Store>>,
    /// The document's mutation epoch when laid out.
    epoch: u64,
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
    hit: HitList,
    scroll_containers: Vec<ScrollContainer>,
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
        let vertical = vertical::prepare(tree);
        let mut layout = layout::Layout::new(tree);
        layout.v = vertical;
        layout.run();
        let vertical = layout.v.take();
        let mut lines = std::mem::take(&mut layout.lines);
        let mut frags = std::mem::take(&mut layout.frags);
        let edges = std::mem::take(&mut layout.tables.edges);
        drop(layout);
        if let Some(state) = vertical {
            vertical::finish(tree, &mut lines, &mut frags, &state);
        }
        (lines, frags, edges)
    };
    paint::absolutize(tree, &mut lines, &mut frags);
    let (list, hit, scroll_containers, canvas, viewport_overflow_box) = {
        let mut painter = paint::Painter::new(tree, &lines, &frags, &edges);
        let canvas = painter.find_canvas();
        painter.run();
        let overflow_box = painter.viewport_overflow_box;
        (
            {
                let mut list = std::mem::take(&mut painter.list);
                list.words.finish();
                list
            },
            std::mem::take(&mut painter.hit),
            std::mem::take(&mut painter.scroll_containers),
            canvas,
            overflow_box,
        )
    };
    Laid {
        lines,
        frags,
        list,
        hit,
        scroll_containers,
        canvas,
        viewport_overflow_box,
    }
}

/// Lays out the document for the given viewport at scale 1. Never panics,
/// whatever the document and styles contain.
pub fn layout(input: &Input<'_>) -> Page {
    layout_scaled(input, 1.0)
}

/// Like [`layout`], preparing pictures for a surface whose device pixel ratio
/// is `scale` (for example `2.0` on a high-density display).
pub fn layout_scaled(input: &Input<'_>, scale: f32) -> Page {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let started = std::time::Instant::now();
    let mut resources = fonts::Resources::new(input.fonts, input.images);
    let mut tree =
        build::Builder::new(input.document, input.styles, &mut resources, input.viewport)
            .with_forms(input.forms, input.focus)
            .run();
    resources.forget_words();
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
    let Some(mut laid) = laid else {
        // No thread to be had for a tree this deep: an empty page.
        return Page {
            size: viewport,
            viewport,
            canvas: Color::TRANSPARENT,
            entries: Vec::new(),
            names: Vec::new(),
            pieces: Vec::new(),
            in_inline: Vec::new(),
            scroll_containers: Vec::new(),
            list: DisplayList::default(),
            hit: HitList::default(),
            text: String::new(),
            store: None,
            epoch: input.document.mutation_epoch(),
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
            if b.has(flag::REL)
                && !b.has(flag::ANON)
                && tree.style(id).layout.position != feather_style::Position::Sticky
            {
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
    let images = resources.resolve_images(&mut laid.list, scale);
    let (text, store) = if input.keep_text {
        (std::mem::take(&mut tree.text), None)
    } else {
        // The bytes something reads: what is drawn, and the text of the
        // boxes for the dump.
        let mut needed: Vec<(u32, u32)> = Vec::new();
        for cmd in &laid.list.cmds {
            if let Cmd::Text { start, len, .. } = *cmd {
                needed.push((start, start.saturating_add(len)));
            }
        }
        for upright in &laid.list.uprights {
            needed.push((upright.start, upright.start.saturating_add(upright.len)));
        }
        for entry in &entries {
            if entry.kind == Kind::Text {
                needed.push((entry.start, entry.start.saturating_add(u32::from(entry.len))));
            }
        }
        // The text boxes of the document's text nodes, in the order of
        // their text (one whose text is another's is left to that one).
        let mut boxes: Vec<(u32, u32, u32)> = tree
            .boxes
            .iter()
            .filter(|b| b.kind == Kind::Text && !b.has(flag::DEAD) && b.lines.1 > b.lines.0)
            .filter_map(|b| Some((b.lines.0, b.lines.1, b.node?.get())))
            .collect();
        boxes.sort_unstable();
        let mut reached = 0u32;
        boxes.retain(|&(start, end, _)| {
            let apart = start >= reached;
            if apart {
                reached = end;
            }
            apart
        });
        let document = input.document;
        let text = &tree.text;
        let map = boxes
            .iter()
            .flat_map(|&(start, end, node)| source::align(text, start, end, node, document));
        let store = source::Store::new(text, map, needed, document);
        (String::new(), Some(Box::new(store)))
    };
    let mut page = Page {
        size,
        viewport,
        canvas: laid.canvas,
        entries,
        names: std::mem::take(&mut tree.names),
        pieces,
        in_inline,
        scroll_containers: laid.scroll_containers,
        list: laid.list,
        hit: laid.hit,
        text,
        store,
        epoch: input.document.mutation_epoch(),
        fonts: std::mem::take(&mut resources.fonts),
        font_sizes,
        images,
        by_node: OnceCell::new(),
        stats: Memory::default(),
        timing,
    };
    page.text.shrink_to_fit();
    shrink_lists(&mut page.list, &mut page.hit);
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

/// Gives back the room the display and hit-test lists grew into.
fn shrink_lists(list: &mut DisplayList, hit: &mut HitList) {
    list.cmds.shrink_to_fit();
    list.rounded_rects.shrink_to_fit();
    list.rounded_clips.shrink_to_fit();
    list.clip_paths.shrink_to_fit();
    list.clip_path_cmds.shrink_to_fit();
    list.filter_layers.shrink_to_fit();
    list.filter_ops.shrink_to_fit();
    list.borders.shrink_to_fit();
    list.tiles.shrink_to_fit();
    list.linear_gradients.shrink_to_fit();
    list.radial_gradients.shrink_to_fit();
    list.gradient_stops.shrink_to_fit();
    list.shadows.shrink_to_fit();
    list.transforms.shrink_to_fit();
    list.stickies.shrink_to_fit();
    list.uprights.shrink_to_fit();
    hit.cmds.shrink_to_fit();
    hit.rounded_boxes.shrink_to_fit();
    hit.rounded_clips.shrink_to_fit();
    hit.transforms.shrink_to_fit();
    hit.stickies.shrink_to_fit();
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
                node: b.node.map_or(0, NodeId::get),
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
    ///
    /// A page laid out without `Input::keep_text` has no text of its own:
    /// [`Page::dump_document`] writes it from the document.
    pub fn dump(&self) -> String {
        self.dump_from(&self.kept())
    }

    /// Like [`Page::dump`], with the text of a page laid out without
    /// `Input::keep_text` read from `document` (the one it was laid out
    /// from). If the text it reads changed since, it is left out.
    pub fn dump_document(&self, document: &Document) -> String {
        self.dump_from(&self.source(document))
    }

    /// Whether `document` changed since the page was laid out from it
    /// (its [`Document::mutation_epoch`]). A page laid out without
    /// `Input::keep_text` then draws no text from it if the bytes it reads
    /// changed: lay it out again before painting.
    pub fn document_changed(&self, document: &Document) -> bool {
        document.mutation_epoch() != self.epoch
    }

    /// Whether the page keeps its own copy of the text it draws
    /// (`Input::keep_text`).
    pub fn keeps_text(&self) -> bool {
        self.store.is_none()
    }

    fn kept(&self) -> TextSource<'_> {
        TextSource::Kept(&self.text)
    }

    fn source<'s>(&'s self, document: &'s Document) -> TextSource<'s> {
        match &self.store {
            Some(store) => TextSource::Document {
                store,
                document,
                readable: store.readable(document, !self.document_changed(document)),
            },
            None => self.kept(),
        }
    }

    fn dump_from(&self, source: &TextSource<'_>) -> String {
        /// Deeper boxes are written at this indentation with their depth
        /// in front, so that a deep page does not make a huge dump.
        const MAX_INDENT: u16 = 40;
        let mut out = String::with_capacity(self.entries.len() * 48);
        let mut scratch = String::new();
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
                let end = entry.start.saturating_add(u32::from(entry.len));
                if let Some(text) = source.get(entry.start, end, &mut scratch) {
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

    /// Scrollable containers (`overflow: scroll` or `overflow: auto`) laid out
    /// on this page, in document order.
    pub fn scroll_containers(&self) -> &[ScrollContainer] {
        &self.scroll_containers
    }

    /// Returns the top-most hit-testable DOM element at viewport CSS
    /// coordinates `(x, y)` when the page is scrolled by `scroll`.
    ///
    /// Respects stacking/z-index paint order, `pointer-events: none`,
    /// `visibility: hidden`, clip bounds, fixed positioning, sticky offsets,
    /// and 2D CSS transforms.
    pub fn hit_test(&self, x: f32, y: f32, scroll: (f32, f32)) -> Option<NodeId> {
        self.hit_test_with_scrolls(x, y, scroll, &[])
    }

    /// Like [`Page::hit_test`], additionally applying per-container scroll
    /// offsets `(scroll_x, scroll_y)` for any [`ScrollContainer`] nodes named
    /// in `container_scrolls`.
    pub fn hit_test_with_scrolls(
        &self,
        x: f32,
        y: f32,
        scroll: (f32, f32),
        container_scrolls: &[(NodeId, (f32, f32))],
    ) -> Option<NodeId> {
        self.hit_eval(x, y, scroll, container_scrolls).0
    }

    /// Finds the innermost [`ScrollContainer`] under viewport CSS coordinates
    /// `(x, y)` that actually has scrollable overflow (`content_size > viewport`
    /// along X or Y), respecting z-index/paint order, `pointer-events: none`,
    /// `visibility: hidden`, clips, transforms, and container scroll offsets.
    pub fn scroll_container_at(
        &self,
        x: f32,
        y: f32,
        scroll: (f32, f32),
        container_scrolls: &[(NodeId, (f32, f32))],
    ) -> Option<NodeId> {
        self.hit_eval(x, y, scroll, container_scrolls).1
    }

    fn is_scrollable_node(&self, node: NodeId) -> bool {
        self.scroll_containers.iter().any(|sc| {
            sc.node == node
                && (sc.content_size.0 > sc.viewport[2] + 0.01
                    || sc.content_size.1 > sc.viewport[3] + 0.01)
        })
    }

    /// Evaluates hit-testing at viewport CSS coordinates `(x, y)` in back-to-front
    /// paint order, returning `(top_element, innermost_scrollable_container)`.
    fn hit_eval(
        &self,
        x: f32,
        y: f32,
        scroll: (f32, f32),
        container_scrolls: &[(NodeId, (f32, f32))],
    ) -> (Option<NodeId>, Option<NodeId>) {
        if !x.is_finite() || !y.is_finite() {
            return (None, None);
        }
        let root_scroll = (
            if scroll.0.is_finite() { scroll.0 } else { 0.0 },
            if scroll.1.is_finite() { scroll.1 } else { 0.0 },
        );
        let identity = [1.0f32, 0.0, 0.0, 1.0, 0.0, 0.0];
        let mut scroll_stack: Vec<(f32, f32)> = vec![root_scroll];
        // Active scrollable containers wrapping the current command (`Some(node)`
        // when the container has overflow along X or Y, `None` when not scrollable).
        let mut scroll_node_stack: Vec<Option<NodeId>> = Vec::new();
        // Stack of `(forward_mat, inverse_mat)` where `None` means singular.
        let mut transform_stack: Vec<Option<([f32; 6], [f32; 6])>> =
            vec![Some((identity, identity))];
        let mut clip_stack: Vec<bool> = Vec::new();
        let mut clip_outside = 0u32;
        let mut fixed = 0u32;

        let mut hit_node: Option<NodeId> = None;
        let mut hit_scroller: Option<NodeId> = None;

        for cmd in &self.hit.cmds {
            let cur_scroll = scroll_stack.last().copied().unwrap_or(root_scroll);
            let (sx, sy) = if fixed > 0 { (0.0, 0.0) } else { cur_scroll };
            let cur_inv = transform_stack
                .last()
                .copied()
                .flatten()
                .map(|(_, inv)| inv);
            match *cmd {
                HitCmd::FixedBegin => fixed += 1,
                HitCmd::FixedEnd => fixed = fixed.saturating_sub(1),
                HitCmd::PushClip {
                    x: cx,
                    y: cy,
                    w,
                    h,
                } => {
                    if clip_outside > 0 {
                        clip_stack.push(true);
                        clip_outside += 1;
                    } else {
                        let inside = cur_inv.is_some_and(|inv| {
                            let (lx, ly) = apply_mat(inv, x, y);
                            point_in_rect(lx, ly, [cx - sx, cy - sy, w, h])
                        });
                        if inside {
                            clip_stack.push(false);
                        } else {
                            clip_stack.push(true);
                            clip_outside += 1;
                        }
                    }
                }
                HitCmd::PopClip => {
                    if clip_stack.pop() == Some(true) {
                        clip_outside = clip_outside.saturating_sub(1);
                    }
                }
                HitCmd::PushRoundedClip(index) => {
                    if clip_outside > 0 {
                        clip_stack.push(true);
                        clip_outside += 1;
                    } else if let Some(rc) = self.hit.rounded_clips.get(index as usize) {
                        let [cx, cy, w, h] = rc.rect;
                        let inside = cur_inv.is_some_and(|inv| {
                            let (lx, ly) = apply_mat(inv, x, y);
                            point_in_rounded_rect(lx, ly, [cx - sx, cy - sy, w, h], rc.radii)
                        });
                        if inside {
                            clip_stack.push(false);
                        } else {
                            clip_stack.push(true);
                            clip_outside += 1;
                        }
                    } else {
                        clip_stack.push(true);
                        clip_outside += 1;
                    }
                }
                HitCmd::PopRoundedClip => {
                    if clip_stack.pop() == Some(true) {
                        clip_outside = clip_outside.saturating_sub(1);
                    }
                }
                HitCmd::ScrollBegin { node, max_x, max_y } => {
                    let (csx, csy) =
                        lookup_container_scroll(container_scrolls, node.get(), max_x, max_y);
                    scroll_stack.push((cur_scroll.0 + csx, cur_scroll.1 + csy));
                    let can_scroll = max_x > 0.01 || max_y > 0.01;
                    scroll_node_stack.push(can_scroll.then_some(node));
                }
                HitCmd::ScrollEnd => {
                    if scroll_stack.len() > 1 {
                        scroll_stack.pop();
                    }
                    scroll_node_stack.pop();
                }
                HitCmd::StickyBegin(index) => {
                    let (dx, dy) = self
                        .hit
                        .stickies
                        .get(index as usize)
                        .map_or((0.0, 0.0), |st| {
                            compute_sticky_offset(st, root_scroll, self.viewport, container_scrolls)
                        });
                    scroll_stack.push((cur_scroll.0 - dx, cur_scroll.1 - dy));
                }
                HitCmd::StickyEnd => {
                    if scroll_stack.len() > 1 {
                        scroll_stack.pop();
                    }
                }
                HitCmd::PushTransform(index) => {
                    let next = transform_stack.last().copied().flatten().and_then(|(cur, _)| {
                        let local = if let Some(tx) = self.hit.transforms.get(index as usize) {
                            let ox = tx.origin[0] - sx;
                            let oy = tx.origin[1] - sy;
                            let to_origin = [1.0, 0.0, 0.0, 1.0, -ox, -oy];
                            let from_origin = [1.0, 0.0, 0.0, 1.0, ox, oy];
                            paint::mat_mul(from_origin, paint::mat_mul(tx.matrix, to_origin))
                        } else {
                            identity
                        };
                        let composed = paint::mat_mul(cur, local);
                        let inv = mat_inv(composed)?;
                        Some((composed, inv))
                    });
                    transform_stack.push(next);
                }
                HitCmd::PopTransform => {
                    if transform_stack.len() > 1 {
                        transform_stack.pop();
                    }
                }
                HitCmd::Box {
                    node,
                    x: bx,
                    y: by,
                    w,
                    h,
                } => {
                    if clip_outside == 0
                        && let Some(inv) = cur_inv
                    {
                        let (lx, ly) = apply_mat(inv, x, y);
                        if point_in_rect(lx, ly, [bx - sx, by - sy, w, h]) {
                            hit_node = Some(node);
                            hit_scroller = if self.is_scrollable_node(node) {
                                Some(node)
                            } else {
                                scroll_node_stack.iter().rev().flatten().copied().next()
                            };
                        }
                    }
                }
                HitCmd::RoundedBox(index) => {
                    if clip_outside == 0
                        && let Some(inv) = cur_inv
                        && let Some(rb) = self.hit.rounded_boxes.get(index as usize)
                    {
                        let [bx, by, w, h] = rb.rect;
                        let (lx, ly) = apply_mat(inv, x, y);
                        if point_in_rounded_rect(lx, ly, [bx - sx, by - sy, w, h], rb.radii) {
                            hit_node = Some(rb.node);
                            hit_scroller = if self.is_scrollable_node(rb.node) {
                                Some(rb.node)
                            } else {
                                scroll_node_stack.iter().rev().flatten().copied().next()
                            };
                        }
                    }
                }
            }
        }
        (hit_node, hit_scroller)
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
            + self.scroll_containers.capacity() * std::mem::size_of::<ScrollContainer>()
            + self.list.cmds.capacity() * std::mem::size_of::<Cmd>()
            + self.list.rounded_rects.capacity() * std::mem::size_of::<paint::RoundedRectCmd>()
            + self.list.rounded_clips.capacity() * std::mem::size_of::<paint::RoundedClipCmd>()
            + self.list.clip_paths.capacity() * std::mem::size_of::<paint::ClipPathCmd>()
            + self.list.clip_path_cmds.capacity() * std::mem::size_of::<PathCmd>()
            + self.list.filter_layers.capacity() * std::mem::size_of::<paint::FilterLayerCmd>()
            + self.list.filter_ops.capacity() * std::mem::size_of::<FilterOp>()
            + self.list.borders.capacity() * std::mem::size_of::<paint::BorderCmd>()
            + self.list.tiles.capacity() * std::mem::size_of::<paint::TileCmd>()
            + self.list.linear_gradients.capacity()
                * std::mem::size_of::<paint::LinearGradientCmd>()
            + self.list.radial_gradients.capacity()
                * std::mem::size_of::<paint::RadialGradientCmd>()
            + self.list.gradient_stops.capacity() * std::mem::size_of::<feather_gfx::GradientStop>()
            + self.list.shadows.capacity() * std::mem::size_of::<paint::BoxShadowCmd>()
            + self.list.transforms.capacity() * std::mem::size_of::<paint::TransformCmd>()
            + self.list.stickies.capacity() * std::mem::size_of::<paint::StickyCmd>()
            + self.list.uprights.capacity() * std::mem::size_of::<paint::UprightCmd>()
            + self.list.words.bytes()
            + self.hit.memory_bytes()
            + self.text.capacity()
            + self.store.as_ref().map_or(0, |store| {
                std::mem::size_of::<source::Store>() + store.bytes()
            })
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
    ///
    /// A page laid out without `Input::keep_text` draws no text here:
    /// [`Page::paint_document`] draws it from the document.
    pub fn paint(&self, surface: &mut Surface, scroll: (f32, f32)) -> feather_gfx::Result<()> {
        self.paint_with_scrolls(surface, scroll, &[])
    }

    /// Like [`Page::paint`], additionally applying per-container scroll
    /// offsets `(scroll_x, scroll_y)` for any [`ScrollContainer`] nodes named
    /// in `container_scrolls`.
    pub fn paint_with_scrolls(
        &self,
        surface: &mut Surface,
        scroll: (f32, f32),
        container_scrolls: &[(NodeId, (f32, f32))],
    ) -> feather_gfx::Result<()> {
        self.paint_from(&self.kept(), surface, scroll, container_scrolls)
    }

    /// Like [`Page::paint`], drawing the text of a page laid out without
    /// `Input::keep_text` from `document`, the document it was laid out
    /// from. If the document changed since ([`Page::document_changed`]),
    /// text is drawn only if what the page reads of it is still what it
    /// was (attributes or other nodes changed). A page that keeps its
    /// text draws its own copy.
    pub fn paint_document(
        &self,
        document: &Document,
        surface: &mut Surface,
        scroll: (f32, f32),
    ) -> feather_gfx::Result<()> {
        self.paint_document_with_scrolls(document, surface, scroll, &[])
    }

    /// [`Page::paint_document`] with per-container scroll offsets, as
    /// [`Page::paint_with_scrolls`].
    pub fn paint_document_with_scrolls(
        &self,
        document: &Document,
        surface: &mut Surface,
        scroll: (f32, f32),
        container_scrolls: &[(NodeId, (f32, f32))],
    ) -> feather_gfx::Result<()> {
        self.paint_from(&self.source(document), surface, scroll, container_scrolls)
    }

    fn paint_from(
        &self,
        text: &TextSource<'_>,
        surface: &mut Surface,
        scroll: (f32, f32),
        container_scrolls: &[(NodeId, (f32, f32))],
    ) -> feather_gfx::Result<()> {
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
        let mut layers: Vec<ActiveLayer> = Vec::new();
        let drawn = self.play(
            text,
            surface,
            scroll,
            container_scrolls,
            scale,
            (width, height),
            &mut layers,
        );
        // Whatever happened, the surface gets all its clips, layers and transforms back in LIFO order.
        let mut restored = Ok(());
        while let Some(layer) = layers.pop() {
            restored = match layer {
                ActiveLayer::Clip => surface.pop_clip(),
                ActiveLayer::RoundedClip => surface.pop_rounded_clip(),
                ActiveLayer::ClipPath => surface.pop_clip_path(),
                ActiveLayer::FilterLayer => surface.pop_filter_layer(),
                ActiveLayer::Opacity => surface.pop_opacity(),
                ActiveLayer::Transform => surface.pop_transform(),
            };
            if restored.is_err() {
                break;
            }
        }
        drawn.and(restored)
    }

    #[allow(clippy::too_many_arguments)]
    fn play(
        &self,
        text_source: &TextSource<'_>,
        surface: &mut Surface,
        root_scroll: (f32, f32),
        container_scrolls: &[(NodeId, (f32, f32))],
        scale: f32,
        view: (f32, f32),
        layers: &mut Vec<ActiveLayer>,
    ) -> feather_gfx::Result<()> {
        let snap = |value: f32| (value * scale + 0.5).floor() / scale;
        // Text put together from more than one piece of the document.
        let mut scratch = String::new();
        let mut path_scratch: Vec<PathCmd> = Vec::new();
        let mut scroll_stack: Vec<(f32, f32)> = vec![root_scroll];
        let mut fixed = 0u32;
        let mut transforms = 0usize;
        // Clips that are out of view: what is inside them is skipped.
        let mut skipping = 0u32;
        for cmd in &self.list.cmds {
            let cur_scroll = scroll_stack.last().copied().unwrap_or(root_scroll);
            let (sx, sy) = if fixed > 0 { (0.0, 0.0) } else { cur_scroll };
            let has_transform = transforms > 0;
            // Snapped left, top, right, bottom of a rectangle.
            let edges = |x: f32, y: f32, w: f32, h: f32| {
                let x0 = snap(x - sx);
                let y0 = snap(y - sy);
                let x1 = snap(x - sx + w);
                let y1 = snap(y - sy + h);
                (x0, y0, x1, y1)
            };
            let visible = |x0: f32, y0: f32, x1: f32, y1: f32| {
                x1 > x0
                    && y1 > y0
                    && (has_transform || (x1 > 0.0 && y1 > 0.0 && x0 < view.0 && y0 < view.1))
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
                        layers.push(ActiveLayer::Clip);
                    }
                }
                Cmd::PopClip => {
                    if skipping > 0 {
                        skipping -= 1;
                    } else if matches!(layers.last(), Some(ActiveLayer::Clip)) {
                        surface.pop_clip()?;
                        layers.pop();
                    }
                }
                Cmd::PushRoundedClip(index) => {
                    if skipping > 0 {
                        skipping += 1;
                    } else if let Some(rc) = self.list.rounded_clips.get(index as usize) {
                        let [x, y, w, h] = rc.rect;
                        let (x0, y0, x1, y1) = edges(x, y, w, h);
                        if !visible(x0, y0, x1, y1) {
                            skipping += 1;
                        } else {
                            surface.push_rounded_clip(
                                Rect::new(x0, y0, x1 - x0, y1 - y0),
                                rc.radii,
                            )?;
                            layers.push(ActiveLayer::RoundedClip);
                        }
                    } else {
                        skipping += 1;
                    }
                }
                Cmd::PopRoundedClip => {
                    if skipping > 0 {
                        skipping -= 1;
                    } else if matches!(layers.last(), Some(ActiveLayer::RoundedClip)) {
                        surface.pop_rounded_clip()?;
                        layers.pop();
                    }
                }
                Cmd::PushClipPath(index) => {
                    if skipping > 0 {
                        skipping += 1;
                    } else if let Some(cp) = self.list.clip_paths.get(index as usize) {
                        let [x, y, w, h] = cp.bounds;
                        let (x0, y0, x1, y1) = edges(x, y, w, h);
                        if !visible(x0, y0, x1, y1) {
                            skipping += 1;
                        } else {
                            let start = cp.cmds_start as usize;
                            let end = cp.cmds_start.saturating_add(cp.cmds_len) as usize;
                            let src = self.list.clip_path_cmds.get(start..end).unwrap_or(&[]);
                            path_scratch.clear();
                            if path_scratch.try_reserve(src.len()).is_ok() {
                                for &pc in src {
                                    path_scratch.push(match pc {
                                        PathCmd::MoveTo(px, py) => PathCmd::MoveTo(px - sx, py - sy),
                                        PathCmd::LineTo(px, py) => PathCmd::LineTo(px - sx, py - sy),
                                        PathCmd::QuadTo(x1, y1, x2, y2) => {
                                            PathCmd::QuadTo(x1 - sx, y1 - sy, x2 - sx, y2 - sy)
                                        }
                                        PathCmd::CubicTo(x1, y1, x2, y2, x3, y3) => PathCmd::CubicTo(
                                            x1 - sx,
                                            y1 - sy,
                                            x2 - sx,
                                            y2 - sy,
                                            x3 - sx,
                                            y3 - sy,
                                        ),
                                        PathCmd::Close => PathCmd::Close,
                                    });
                                }
                            }
                            surface.push_clip_path(
                                &path_scratch,
                                cp.fill_rule,
                                Rect::new(x0, y0, x1 - x0, y1 - y0),
                            )?;
                            layers.push(ActiveLayer::ClipPath);
                        }
                    } else {
                        skipping += 1;
                    }
                }
                Cmd::PopClipPath => {
                    if skipping > 0 {
                        skipping -= 1;
                    } else if matches!(layers.last(), Some(ActiveLayer::ClipPath)) {
                        surface.pop_clip_path()?;
                        layers.pop();
                    }
                }
                _ if skipping > 0 => {}
                Cmd::PushFilterLayer(index) => {
                    if let Some(fl) = self.list.filter_layers.get(index as usize) {
                        let start = fl.ops_start as usize;
                        let end = fl.ops_start.saturating_add(fl.ops_len) as usize;
                        let ops = self.list.filter_ops.get(start..end).unwrap_or(&[]);
                        let [bx, by, bw, bh] = fl.bounds;
                        let bounds = Rect::new(bx - sx, by - sy, bw.max(0.0), bh.max(0.0));
                        surface.push_filter_layer(bounds, ops)?;
                        layers.push(ActiveLayer::FilterLayer);
                    }
                }
                Cmd::PopFilterLayer => {
                    if matches!(layers.last(), Some(ActiveLayer::FilterLayer)) {
                        surface.pop_filter_layer()?;
                        layers.pop();
                    }
                }
                Cmd::ScrollBegin { node, max_x, max_y } => {
                    let (csx, csy) =
                        lookup_container_scroll(container_scrolls, node, max_x, max_y);
                    scroll_stack.push((cur_scroll.0 + csx, cur_scroll.1 + csy));
                }
                Cmd::ScrollEnd => {
                    if scroll_stack.len() > 1 {
                        scroll_stack.pop();
                    }
                }
                Cmd::StickyBegin(index) => {
                    let (dx, dy) = self
                        .list
                        .stickies
                        .get(index as usize)
                        .map_or((0.0, 0.0), |st| {
                            compute_sticky_offset(st, root_scroll, view, container_scrolls)
                        });
                    scroll_stack.push((cur_scroll.0 - dx, cur_scroll.1 - dy));
                }
                Cmd::StickyEnd => {
                    if scroll_stack.len() > 1 {
                        scroll_stack.pop();
                    }
                }
                Cmd::PushOpacity(opacity) => {
                    surface.push_opacity(opacity)?;
                    layers.push(ActiveLayer::Opacity);
                }
                Cmd::PopOpacity => {
                    if matches!(layers.last(), Some(ActiveLayer::Opacity)) {
                        surface.pop_opacity()?;
                        layers.pop();
                    }
                }
                Cmd::PushTransform(index) => {
                    let mat = if let Some(tx) = self.list.transforms.get(index as usize) {
                        let ox = tx.origin[0] - sx;
                        let oy = tx.origin[1] - sy;
                        let to_origin = [1.0, 0.0, 0.0, 1.0, -ox, -oy];
                        let from_origin = [1.0, 0.0, 0.0, 1.0, ox, oy];
                        paint::mat_mul(from_origin, paint::mat_mul(tx.matrix, to_origin))
                    } else {
                        [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]
                    };
                    surface.push_transform(mat)?;
                    layers.push(ActiveLayer::Transform);
                    transforms += 1;
                }
                Cmd::PopTransform => {
                    if matches!(layers.last(), Some(ActiveLayer::Transform)) {
                        surface.pop_transform()?;
                        layers.pop();
                        transforms = transforms.saturating_sub(1);
                    }
                }
                Cmd::Rect { x, y, w, h, color } => {
                    let (x0, y0, x1, y1) = edges(x, y, w, h);
                    if visible(x0, y0, x1, y1) {
                        surface.fill_rect(Rect::new(x0, y0, x1 - x0, y1 - y0), color)?;
                    }
                }
                Cmd::RoundedRect(index) => {
                    let Some(rr) = self.list.rounded_rects.get(index as usize) else {
                        continue;
                    };
                    let [x, y, w, h] = rr.rect;
                    let (x0, y0, x1, y1) = edges(x, y, w, h);
                    if visible(x0, y0, x1, y1) {
                        surface.fill_rounded_rect(
                            Rect::new(x0, y0, x1 - x0, y1 - y0),
                            rr.radii,
                            rr.color,
                        )?;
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
                        if paint::has_radii(border.radii) {
                            surface.draw_rounded_border(
                                Rect::new(x0, y0, x1 - x0, y1 - y0),
                                border.radii,
                                Sides::new(top, right, bottom, left),
                                Sides::new(ct, cr, cb, cl),
                            )?;
                        } else {
                            surface.draw_border(
                                Rect::new(x0, y0, x1 - x0, y1 - y0),
                                Sides::new(top, right, bottom, left),
                                Sides::new(ct, cr, cb, cl),
                            )?;
                        }
                    }
                }
                Cmd::LinearGradient(index) => {
                    let Some(lg) = self.list.linear_gradients.get(index as usize) else {
                        continue;
                    };
                    let stops_end = lg.stops_start.saturating_add(lg.stops_len) as usize;
                    let Some(stops) = self
                        .list
                        .gradient_stops
                        .get(lg.stops_start as usize..stops_end)
                    else {
                        continue;
                    };
                    let (x0, y0, x1, y1) = if lg.canvas {
                        (0.0, 0.0, view.0, view.1)
                    } else {
                        edges(lg.rect[0], lg.rect[1], lg.rect[2], lg.rect[3])
                    };
                    if visible(x0, y0, x1, y1) {
                        let (start, end) = if lg.fixed {
                            ((lg.start[0], lg.start[1]), (lg.end[0], lg.end[1]))
                        } else {
                            (
                                (lg.start[0] - sx, lg.start[1] - sy),
                                (lg.end[0] - sx, lg.end[1] - sy),
                            )
                        };
                        surface.fill_linear_gradient(
                            Rect::new(x0, y0, x1 - x0, y1 - y0),
                            lg.radii,
                            start,
                            end,
                            stops,
                            lg.repeating,
                        )?;
                    }
                }
                Cmd::RadialGradient(index) => {
                    let Some(rg) = self.list.radial_gradients.get(index as usize) else {
                        continue;
                    };
                    let stops_end = rg.stops_start.saturating_add(rg.stops_len) as usize;
                    let Some(stops) = self
                        .list
                        .gradient_stops
                        .get(rg.stops_start as usize..stops_end)
                    else {
                        continue;
                    };
                    let (x0, y0, x1, y1) = if rg.canvas {
                        (0.0, 0.0, view.0, view.1)
                    } else {
                        edges(rg.rect[0], rg.rect[1], rg.rect[2], rg.rect[3])
                    };
                    if visible(x0, y0, x1, y1) {
                        let center = if rg.fixed {
                            (rg.center[0], rg.center[1])
                        } else {
                            (rg.center[0] - sx, rg.center[1] - sy)
                        };
                        surface.fill_radial_gradient(
                            Rect::new(x0, y0, x1 - x0, y1 - y0),
                            rg.radii,
                            center,
                            (rg.radius[0], rg.radius[1]),
                            stops,
                            rg.repeating,
                        )?;
                    }
                }
                Cmd::BoxShadow(index) => {
                    let Some(sh) = self.list.shadows.get(index as usize) else {
                        continue;
                    };
                    let [x, y, w, h] = sh.rect;
                    let (x0, y0, x1, y1) = edges(x, y, w, h);
                    let in_view = if has_transform {
                        !sh.inset || (x1 > x0 && y1 > y0)
                    } else if sh.inset {
                        visible(x0, y0, x1, y1)
                    } else {
                        let margin = sh.spread.max(0.0) + sh.blur.min(256.0) * 1.5 + 4.0;
                        let ex0 = x0 + sh.offset[0] - margin;
                        let ey0 = y0 + sh.offset[1] - margin;
                        let ex1 = x1 + sh.offset[0] + margin;
                        let ey1 = y1 + sh.offset[1] + margin;
                        ex1 > 0.0 && ey1 > 0.0 && ex0 < view.0 && ey0 < view.1
                    };
                    if in_view {
                        surface.draw_box_shadow(
                            Rect::new(x0, y0, x1 - x0, y1 - y0),
                            sh.radii,
                            (sh.offset[0], sh.offset[1]),
                            sh.blur,
                            sh.spread,
                            sh.color,
                            sh.inset,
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
                    let rounded = !tile.canvas && paint::has_radii(tile.radii);
                    let (clip_rect, (x0, y0, x1, y1)) = if tile.canvas {
                        (Rect::new(0.0, 0.0, view.0, view.1), (0.0, 0.0, view.0, view.1))
                    } else {
                        let [x, y, w, h] = tile.area;
                        let (ax0, ay0, ax1, ay1) = edges(x, y, w, h);
                        if !visible(ax0, ay0, ax1, ay1) {
                            continue;
                        }
                        let vis = if has_transform {
                            (ax0, ay0, ax1, ay1)
                        } else {
                            (ax0.max(0.0), ay0.max(0.0), ax1.min(view.0), ay1.min(view.1))
                        };
                        let clip = if rounded {
                            Rect::new(ax0, ay0, ax1 - ax0, ay1 - ay0)
                        } else {
                            Rect::new(vis.0, vis.1, vis.2 - vis.0, vis.3 - vis.1)
                        };
                        (clip, vis)
                    };
                    let [tw, th] = tile.size;
                    if x1 <= x0 || y1 <= y0 || tw <= 0.01 || th <= 0.01 {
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
                    if rounded {
                        surface.push_rounded_clip(clip_rect, tile.radii)?;
                        layers.push(ActiveLayer::RoundedClip);
                    } else {
                        surface.push_clip(clip_rect)?;
                        layers.push(ActiveLayer::Clip);
                    }
                    let interp = if tile.nearest {
                        ImageInterpolation::Nearest
                    } else {
                        ImageInterpolation::Linear
                    };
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
                            surface.draw_image_with_interpolation(
                                image,
                                Rect::new(x, y, tw, th),
                                interp,
                            )?;
                        }
                    }
                    if rounded {
                        surface.pop_rounded_clip()?;
                    } else {
                        surface.pop_clip()?;
                    }
                    layers.pop();
                }
                Cmd::Image {
                    image,
                    x,
                    y,
                    w,
                    h,
                    nearest,
                } => {
                    let (x0, y0, x1, y1) = edges(x, y, w, h);
                    if visible(x0, y0, x1, y1)
                        && let Some(image) = self.images.get(image as usize)
                    {
                        let interp = if nearest {
                            ImageInterpolation::Nearest
                        } else {
                            ImageInterpolation::Linear
                        };
                        surface.draw_image_with_interpolation(
                            image,
                            Rect::new(x0, y0, x1 - x0, y1 - y0),
                            interp,
                        )?;
                    }
                }
                Cmd::Ellipse { x, y, w, h, color } => {
                    let (x0, y0, x1, y1) = edges(x, y, w, h);
                    if visible(x0, y0, x1, y1) {
                        ellipse(surface, (x0, y0, x1, y1), scale, color)?;
                    }
                }
                Cmd::Upright(index) => {
                    let Some(&u) = self.list.uprights.get(index as usize) else {
                        continue;
                    };
                    let size = self
                        .font_sizes
                        .get(u.font as usize)
                        .copied()
                        .unwrap_or(0.0)
                        .max(1.0);
                    // The baseline snaps as horizontal text's does.
                    let top = snap(u.top + u.ascent - sy) - u.ascent;
                    let center = u.center - sx;
                    if !has_transform
                        && (top + u.len as f32 * u.advance.max(size) + 2.0 * size < 0.0
                            || top - 2.0 * size > view.1
                            || center - 2.0 * size > view.0
                            || center + 2.0 * size < 0.0)
                    {
                        continue;
                    }
                    if let Some(Some(font)) = self.fonts.get(u.font as usize)
                        && let Some(text) =
                            text_source.get(u.start, u.start.saturating_add(u.len), &mut scratch)
                    {
                        surface.draw_text_upright(
                            font, text, center, top, u.advance, u.ascent, u.color,
                        )?;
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
                    if !has_transform
                        && (baseline + 2.0 * size < 0.0
                            || baseline - 3.0 * size > view.1
                            || left > view.0)
                    {
                        continue;
                    }
                    let words = self.list.words.get(start, len);
                    let Some(Some(font)) = self.fonts.get(font as usize) else {
                        continue;
                    };
                    match words {
                        // Piece by piece, each where layout put it.
                        Some(units) => {
                            for (from, to, x) in units {
                                let left = x - sx;
                                if !has_transform && left > view.0 {
                                    continue;
                                }
                                let (from, to) = (start + from as u32, start + to as u32);
                                if let Some(piece) = text_source.get(from, to, &mut scratch) {
                                    surface.draw_text(font, piece, left, baseline, color)?;
                                }
                            }
                        }
                        None => {
                            let end = start.saturating_add(len);
                            if let Some(text) = text_source.get(start, end, &mut scratch) {
                                surface.draw_text(font, text, left, baseline, color)?;
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

/// Where painting and the dump read the page's text from.
enum TextSource<'a> {
    /// The page's own copy (empty for a page that does not keep one).
    Kept(&'a str),
    /// The document, through the page's store; `readable`: whether its text
    /// may be read (unchanged since layout).
    Document {
        store: &'a source::Store,
        document: &'a Document,
        readable: bool,
    },
}

impl TextSource<'_> {
    /// Bytes `from..to` of the page's text.
    fn get<'s>(&'s self, from: u32, to: u32, scratch: &'s mut String) -> Option<&'s str> {
        match self {
            TextSource::Kept(text) => text.get(from as usize..to as usize),
            TextSource::Document {
                store,
                document,
                readable,
            } => store.get(document, *readable, from, to, scratch),
        }
    }
}

#[derive(Clone, Copy)]
enum ActiveLayer {
    Clip,
    RoundedClip,
    ClipPath,
    FilterLayer,
    Opacity,
    Transform,
}

fn lookup_container_scroll(
    container_scrolls: &[(NodeId, (f32, f32))],
    node: u32,
    max_x: f32,
    max_y: f32,
) -> (f32, f32) {
    if node == 0 || node == u32::MAX {
        return (0.0, 0.0);
    }
    for &(id, (cx, cy)) in container_scrolls {
        if id.get() == node {
            let sx = if cx.is_finite() {
                cx.clamp(0.0, max_x.max(0.0))
            } else {
                0.0
            };
            let sy = if cy.is_finite() {
                cy.clamp(0.0, max_y.max(0.0))
            } else {
                0.0
            };
            return (sx, sy);
        }
    }
    (0.0, 0.0)
}

fn compute_sticky_offset(
    st: &paint::StickyCmd,
    root_scroll: (f32, f32),
    view: (f32, f32),
    container_scrolls: &[(NodeId, (f32, f32))],
) -> (f32, f32) {
    let [sp_x, sp_y, sp_w, sp_h] = if st.scroll_node == 0 {
        [root_scroll.0, root_scroll.1, view.0, view.1]
    } else {
        let (csx, csy) = lookup_container_scroll(
            container_scrolls,
            st.scroll_node,
            st.max_scroll[0],
            st.max_scroll[1],
        );
        [
            st.scrollport[0] + csx,
            st.scrollport[1] + csy,
            st.scrollport[2],
            st.scrollport[3],
        ]
    };
    let [bx, by, bw, bh] = st.box_rect;
    let [cbx, cby, cbw, cbh] = st.cb_rect;
    let cb_right = cbx + cbw;
    let cb_bottom = cby + cbh;
    let mut target_x = bx;
    if let Some(right) = st.right {
        let max_x = sp_x + sp_w - right - bw;
        target_x = target_x.min(max_x).max(cbx.min(bx));
    }
    if let Some(left) = st.left {
        let min_x = sp_x + left;
        let max_x = (cb_right - bw).max(bx);
        target_x = target_x.max(min_x).min(max_x);
    }
    let mut target_y = by;
    if let Some(bottom) = st.bottom {
        let max_y = sp_y + sp_h - bottom - bh;
        target_y = target_y.min(max_y).max(cby.min(by));
    }
    if let Some(top) = st.top {
        let min_y = sp_y + top;
        let max_y = (cb_bottom - bh).max(by);
        target_y = target_y.max(min_y).min(max_y);
    }
    (target_x - bx, target_y - by)
}

fn mat_inv(m: [f32; 6]) -> Option<[f32; 6]> {
    let [a, b, c, d, e, f] = m;
    let det = a * d - b * c;
    if !det.is_finite() || det.abs() < 1e-8 {
        return None;
    }
    let inv = 1.0 / det;
    let ia = d * inv;
    let ib = -b * inv;
    let ic = -c * inv;
    let id = a * inv;
    let ie = -(ia * e + ic * f);
    let if_ = -(ib * e + id * f);
    let out = [ia, ib, ic, id, ie, if_];
    out.iter().all(|v| v.is_finite()).then_some(out)
}

#[inline]
fn apply_mat(m: [f32; 6], x: f32, y: f32) -> (f32, f32) {
    (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
}

#[inline]
fn point_in_rect(px: f32, py: f32, rect: [f32; 4]) -> bool {
    let [x, y, w, h] = rect;
    w > 0.0 && h > 0.0 && px >= x && py >= y && px < x + w && py < y + h
}

fn point_in_rounded_rect(px: f32, py: f32, rect: [f32; 4], radii: [f32; 4]) -> bool {
    if !point_in_rect(px, py, rect) {
        return false;
    }
    let [x, y, w, h] = rect;
    let [tl, tr, br, bl] = radii;
    if tl > 0.0 && px < x + tl && py < y + tl {
        let dx = x + tl - px;
        let dy = y + tl - py;
        if dx * dx + dy * dy > tl * tl {
            return false;
        }
    }
    if tr > 0.0 && px > x + w - tr && py < y + tr {
        let dx = px - (x + w - tr);
        let dy = y + tr - py;
        if dx * dx + dy * dy > tr * tr {
            return false;
        }
    }
    if br > 0.0 && px > x + w - br && py > y + h - br {
        let dx = px - (x + w - br);
        let dy = py - (y + h - br);
        if dx * dx + dy * dy > br * br {
            return false;
        }
    }
    if bl > 0.0 && px < x + bl && py > y + h - bl {
        let dx = x + bl - px;
        let dy = py - (y + h - bl);
        if dx * dx + dy * dy > bl * bl {
            return false;
        }
    }
    true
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

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    /// Custom [`Images`] that records every `image_size` and `image_scaled`
    /// request and fails if full-resolution `image()` is ever invoked.
    struct TrackingImages {
        sizes: Vec<(&'static str, (u32, u32))>,
        probed: RefCell<Vec<String>>,
        decoded: RefCell<Vec<(String, u32, u32)>>,
    }

    impl Images for TrackingImages {
        fn image(&self, address: &str) -> Option<&Image> {
            panic!("eager full-resolution image() should not be called for {address}");
        }

        fn image_size(&self, address: &str) -> Option<(u32, u32)> {
            self.probed.borrow_mut().push(address.to_string());
            self.sizes
                .iter()
                .find(|&&(name, _)| name == address)
                .map(|&(_, size)| size)
        }

        fn image_scaled(&self, address: &str, width: u32, height: u32) -> Option<Image> {
            self.decoded
                .borrow_mut()
                .push((address.to_string(), width, height));
            let rgba = vec![255u8; (width as usize) * (height as usize) * 4];
            Image::from_rgba(width, height, &rgba).ok()
        }
    }

    /// Minimal legacy [`Images`] implementing only `image()` via default methods.
    struct LegacyImages {
        img: Image,
    }

    impl Images for LegacyImages {
        fn image(&self, address: &str) -> Option<&Image> {
            (address == "legacy.png").then_some(&self.img)
        }
    }

    #[test]
    fn layout_decodes_only_painted_images_at_target_device_size() {
        let html = "data:text/html;charset=utf-8,\
            <!doctype html><style>\
            body { margin: 0; }\
            .tiled { width: 500px; height: 500px; background: url(tile.png) repeat; }\
            .hidden-bg { width: 200px; height: 200px; visibility: hidden; background: url(hidden-bg.png) repeat; }\
            </style>\
            <img src='photo.png' style='display: block; width: 120px; height: 90px'>\
            <img src='none.png' style='display: none'>\
            <img src='invis.png' style='visibility: hidden; width: 120px; height: 90px'>\
            <div class='tiled'></div>\
            <div class='hidden-bg'></div>";
        let client = feather_net::Client::new("FeatherLayoutTest/1.0").unwrap();
        let loaded = feather_viewer::load(&client, html).unwrap();
        let viewport = feather_style::Viewport::new(800.0, 600.0);
        let sheets: Vec<_> = loaded
            .sheets
            .iter()
            .filter_map(|s| s.style_ref(&viewport))
            .collect();
        let styles = feather_style::compute(&loaded.document, &sheets, &viewport);
        let fonts = FontLibrary::new().unwrap();

        let tracking = TrackingImages {
            sizes: vec![
                ("photo.png", (1200, 900)),
                ("none.png", (1200, 900)),
                ("invis.png", (1200, 900)),
                ("tile.png", (16, 16)),
                ("hidden-bg.png", (1200, 900)),
            ],
            probed: RefCell::new(Vec::new()),
            decoded: RefCell::new(Vec::new()),
        };

        let page = layout_scaled(
            &Input {
                document: &loaded.document,
                styles: &styles,
                viewport: (800.0, 600.0),
                fonts: &fonts,
                images: &tracking,
                forms: None,
                focus: None,
                keep_text: true,
            },
            1.0,
        );
        let decoded = tracking.decoded.borrow();
        assert_eq!(
            decoded.as_slice(),
            &[
                ("photo.png".to_string(), 120, 90),
                ("tile.png".to_string(), 16, 16),
            ],
            "only painted images should be decoded, at drawn/tile size (not container box)"
        );
        drop(decoded);
        let mut surface = Surface::new(800, 600, 1.0).unwrap();
        page.paint(&mut surface, (0.0, 0.0)).unwrap();

        // At scale 2.0, photo.png requests 240x180 device pixels.
        tracking.decoded.borrow_mut().clear();
        let _page2 = layout_scaled(
            &Input {
                document: &loaded.document,
                styles: &styles,
                viewport: (800.0, 600.0),
                fonts: &fonts,
                images: &tracking,
                forms: None,
                focus: None,
                keep_text: true,
            },
            2.0,
        );
        assert_eq!(
            tracking.decoded.borrow().as_slice(),
            &[
                ("photo.png".to_string(), 240, 180),
                ("tile.png".to_string(), 16, 16),
            ]
        );
    }

    #[test]
    fn legacy_images_trait_default_methods_work() {
        let html = br#"<!doctype html><img src="legacy.png" style="display: block">"#;
        let parsed = feather_viewer::parse_page(html, Some("utf-8"), feather_viewer::Syntax::Html);
        let viewport = feather_style::Viewport::new(200.0, 200.0);
        let styles = feather_style::compute(&parsed.document, &[], &viewport);
        let fonts = FontLibrary::new().unwrap();
        let img = Image::from_rgba(10, 8, &vec![255u8; 10 * 8 * 4]).unwrap();
        let legacy = LegacyImages { img };
        let page = layout(&Input {
            document: &parsed.document,
            styles: &styles,
            viewport: (200.0, 200.0),
            fonts: &fonts,
            images: &legacy,
            forms: None,
            focus: None,
            keep_text: true,
        });
        let img_node = feather_viewer::elements(&parsed.document)
            .find(|&n| parsed.document.is_html_element(n, feather_dom::atom::IMG))
            .unwrap();
        let rect = page.border_box(img_node).unwrap();
        assert_eq!((rect.width, rect.height), (10.0, 8.0));
    }
}

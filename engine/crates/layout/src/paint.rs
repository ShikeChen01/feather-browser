//! From laid-out boxes to a display list, in the painting order of CSS
//! 2.1 Appendix E, with borders drawn per CSS Backgrounds 3 section 4.
//!
//! The list is flat and holds no handle: fonts, pictures and text are
//! numbers into tables the page keeps. Coordinates are page coordinates
//! in CSS pixels and are snapped to device pixels when the list is
//! played ([`crate::Page::paint`]).

use feather_gfx::Color;
use feather_style::{
    BackgroundAttachment, BackgroundImage, BorderStyle, ComputedStyle, EmptyCells, ListStyleType,
    OutlineStyle, Overflow, Rgba, TextDecorationLine, Visibility, ZIndex,
};

use crate::fonts::NO_IMAGE;
use crate::layout::{Frag, FragKind, Line, frag_flag};
use crate::table::CollapsedEdge;
use crate::tree::{BOTTOM, BoxId, Kind, LEFT, NIL, RIGHT, TOP, Tree, flag};

/// One drawing command.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Cmd {
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        color: Color,
    },
    /// Index into the list's borders.
    Border(u32),
    /// Index into the list's tiled pictures.
    Tile(u32),
    Text {
        font: u32,
        start: u32,
        len: u32,
        x: f32,
        baseline: f32,
        color: Color,
    },
    Image {
        image: u32,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    },
    /// A filled ellipse inside the rectangle.
    Ellipse {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        color: Color,
    },
    PushClip {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    },
    PopClip,
    /// What follows stays where it is when the page scrolls (`position:
    /// fixed`), until the matching end. They nest.
    FixedBegin,
    FixedEnd,
}

/// A solid frame with mitred corners: per-side widths and colours.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BorderCmd {
    pub rect: [f32; 4],
    /// Top, right, bottom, left.
    pub widths: [f32; 4],
    pub colors: [Color; 4],
}

/// A background picture: copies of a picture laid side by side from an
/// origin, as far as they repeat, shown inside an area.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TileCmd {
    pub image: u32,
    /// What the picture is clipped to: x, y, width, height.
    pub area: [f32; 4],
    /// The top left corner of the copy the position names.
    pub origin: [f32; 2],
    /// The size of one copy.
    pub size: [f32; 2],
    pub repeat_x: bool,
    pub repeat_y: bool,
    /// The area is the whole canvas.
    pub canvas: bool,
    /// `background-attachment: fixed`: the origin stays where it is in
    /// the window when the page scrolls.
    pub fixed: bool,
}

#[derive(Default)]
pub(crate) struct DisplayList {
    pub cmds: Vec<Cmd>,
    pub borders: Vec<BorderCmd>,
    pub tiles: Vec<TileCmd>,
}

pub(crate) fn to_color(rgba: Rgba) -> Color {
    Color::rgba(rgba.r, rgba.g, rgba.b, rgba.a)
}

/// Makes box positions absolute (page coordinates), then those of lines
/// and fragments, and gives every inline box the rectangle around its
/// fragments. Walks without recursion.
pub(crate) fn absolutize(tree: &mut Tree, lines: &mut [Line], frags: &mut [Frag]) {
    if tree.boxes.is_empty() {
        return;
    }
    // For each box, the nearest ancestor that is not an inline box (kept
    // here so that deep nesting of inline boxes is not walked again and
    // again).
    let mut offset_parent: Vec<BoxId> = vec![NIL; tree.boxes.len()];
    let mut at: BoxId = 0;
    loop {
        // Visit `at`: its offset parent is already absolute.
        let (kind, placed) = {
            let b = &tree.boxes[at as usize];
            (b.kind, b.has(flag::PLACED))
        };
        {
            let parent = tree.boxes[at as usize].parent;
            if parent != NIL {
                offset_parent[at as usize] = if tree.boxes[parent as usize].kind == Kind::Inline {
                    offset_parent[parent as usize]
                } else {
                    parent
                };
            }
        }
        if at != 0 && kind != Kind::Inline && kind != Kind::Text && placed {
            let parent = offset_parent[at as usize];
            if parent != NIL {
                let (px, py) = {
                    let p = &tree.boxes[parent as usize];
                    (p.x, p.y)
                };
                let b = &mut tree.boxes[at as usize];
                b.x += px;
                b.y += py;
            }
        }
        if tree.boxes[at as usize].has(flag::INLINE_KIDS) && placed {
            let (bx, by, (start, count)) = {
                let b = &tree.boxes[at as usize];
                (b.x, b.y, b.lines)
            };
            for line in &mut lines[start as usize..(start + count) as usize] {
                line.x += bx;
                line.y += by;
                line.baseline += by;
                for frag in &mut frags[line.first as usize..(line.first + line.count) as usize] {
                    frag.x += bx;
                    frag.y += by;
                    frag.baseline += by;
                }
            }
        }
        // Next in document order. Boxes that were never placed keep
        // their subtree out.
        let b = &tree.boxes[at as usize];
        let descend = b.first_child != NIL && (placed || kind == Kind::Inline);
        if descend {
            at = b.first_child;
            continue;
        }
        let mut up = at;
        loop {
            if up == 0 {
                finish_inline_boxes(tree, frags);
                return;
            }
            let b = &tree.boxes[up as usize];
            if b.next != NIL {
                at = b.next;
                break;
            }
            if b.parent == NIL {
                finish_inline_boxes(tree, frags);
                return;
            }
            up = b.parent;
        }
    }
}

/// The rectangle of an inline box: the smallest around its fragments.
/// Atomic boxes and markers were positioned through their own records;
/// their fragments are brought in line with them.
fn finish_inline_boxes(tree: &mut Tree, frags: &mut [Frag]) {
    let mut seen = vec![false; tree.boxes.len()];
    for frag in frags.iter() {
        if frag.kind == FragKind::Box
            && frag.flags & frag_flag::PHANTOM != 0
            && let Some(b) = tree.boxes.get_mut(frag.box_id as usize)
        {
            // Placed again below if it has a piece on a real line.
            b.flags &= !flag::PLACED;
        }
    }
    for frag in frags.iter_mut() {
        let index = frag.box_id as usize;
        match frag.kind {
            FragKind::Box if frag.flags & frag_flag::PHANTOM != 0 => {}
            FragKind::Box | FragKind::Text => {
                let b = &mut tree.boxes[index];
                if !seen[index] {
                    seen[index] = true;
                    b.x = frag.x;
                    b.y = frag.y;
                    b.w = frag.w;
                    b.h = frag.h;
                    b.flags |= flag::PLACED;
                    // Text: the range of the page's text it shows.
                    // Inline box: the number of its pieces.
                    b.lines = if frag.kind == FragKind::Text {
                        (frag.start, frag.start + frag.len)
                    } else {
                        (1, 0)
                    };
                } else {
                    if frag.kind == FragKind::Text {
                        b.lines.0 = b.lines.0.min(frag.start);
                        b.lines.1 = b.lines.1.max(frag.start + frag.len);
                    } else {
                        b.lines.0 += 1;
                    }
                    let x0 = b.x.min(frag.x);
                    let y0 = b.y.min(frag.y);
                    let x1 = (b.x + b.w).max(frag.x + frag.w);
                    let y1 = (b.y + b.h).max(frag.y + frag.h);
                    b.x = x0;
                    b.y = y0;
                    b.w = x1 - x0;
                    b.h = y1 - y0;
                }
            }
            FragKind::Atomic | FragKind::Marker => {
                let b = &tree.boxes[index];
                frag.x = b.x;
                frag.y = b.y;
            }
        }
    }
}

struct Lists {
    negative: Vec<(i32, BoxId)>,
    zero: Vec<BoxId>,
    positive: Vec<(i32, BoxId)>,
}

/// A rectangle as left, top, right, bottom.
type Edge4 = [f32; 4];

fn intersect(a: Option<Edge4>, b: Edge4) -> Option<Edge4> {
    Some(match a {
        None => b,
        Some(a) => {
            let left = a[0].max(b[0]);
            let top = a[1].max(b[1]);
            let right = a[2].min(b[2]).max(left);
            let bottom = a[3].min(b[3]).max(top);
            [left, top, right, bottom]
        }
    })
}

pub(crate) struct Painter<'a> {
    t: &'a Tree,
    lines: &'a [Line],
    frags: &'a [Frag],
    edges: &'a [CollapsedEdge],
    pub list: DisplayList,
    /// The box whose background was given to the canvas (14.2).
    pub canvas_box: BoxId,
    /// The box whose `overflow` was given to the viewport (11.1.1).
    pub viewport_overflow_box: BoxId,
}

impl<'a> Painter<'a> {
    pub(crate) fn new(
        tree: &'a Tree,
        lines: &'a [Line],
        frags: &'a [Frag],
        edges: &'a [CollapsedEdge],
    ) -> Painter<'a> {
        Painter {
            t: tree,
            lines,
            frags,
            edges,
            list: DisplayList::default(),
            canvas_box: NIL,
            viewport_overflow_box: NIL,
        }
    }

    /// The root element's box, if it has one.
    pub(crate) fn root(&self) -> BoxId {
        let mut child = self.t.boxes.first().map_or(NIL, |b| b.first_child);
        while child != NIL {
            let b = &self.t.boxes[child as usize];
            if b.has(flag::ROOT) {
                return child;
            }
            child = b.next;
        }
        NIL
    }

    /// The `body` box of an HTML document.
    fn body(&self, root: BoxId) -> BoxId {
        let mut stack = vec![self.t.boxes[root as usize].first_child];
        while let Some(mut child) = stack.pop() {
            while child != NIL {
                let b = &self.t.boxes[child as usize];
                if b.has(flag::BODY) {
                    return child;
                }
                if b.first_child != NIL
                    && (b.kind == Kind::TableWrapper
                        || b.kind == Kind::Table
                        || (b.has(flag::ANON)
                            && matches!(b.kind, Kind::RowGroup | Kind::Row | Kind::Cell)))
                {
                    stack.push(b.first_child);
                }
                child = b.next;
            }
        }
        NIL
    }

    /// 14.2: the canvas takes the background of the root element, or of
    /// `body` when the root has none. Returns the box and its colour.
    pub(crate) fn find_canvas(&mut self) -> Color {
        let root = self.root();
        if root == NIL {
            return Color::TRANSPARENT;
        }
        let has_background = |style: &ComputedStyle| {
            style.background_color().a > 0
                || !matches!(style.paint.background_image, BackgroundImage::None)
        };
        let mut from = root;
        if !has_background(self.t.style(root)) {
            let body = self.body(root);
            if body != NIL && has_background(self.t.style(body)) {
                from = body;
            }
        }
        self.canvas_box = from;
        // 11.1.1: likewise the viewport takes `overflow` from the root,
        // or from `body` when the root's is `visible`.
        let clips = |style: &ComputedStyle| {
            style.layout.overflow_x != Overflow::Visible
                || style.layout.overflow_y != Overflow::Visible
        };
        self.viewport_overflow_box = if clips(self.t.style(root)) {
            root
        } else {
            let body = self.body(root);
            if body != NIL && clips(self.t.style(body)) {
                body
            } else {
                NIL
            }
        };
        to_color(self.t.style(from).background_color())
    }

    pub(crate) fn run(&mut self) {
        let root = self.root();
        if root == NIL || !self.t.boxes[root as usize].has(flag::PLACED) {
            return;
        }
        if self.canvas_box != NIL {
            // 14.2: the canvas shows the picture over its whole area,
            // positioned as for the root element.
            let r = &self.t.boxes[root as usize];
            self.background_image(self.canvas_box, [r.x, r.y, r.w, r.h], r.bor, true);
        }
        self.stacking_context(root);
    }

    // ----- stacking contexts (Appendix E) -----

    fn positioned(&self, id: BoxId) -> bool {
        self.t.boxes[id as usize].has(flag::REL | flag::ABS | flag::FIXED)
    }

    fn z_index(&self, id: BoxId) -> Option<i32> {
        if !self.positioned(id) {
            return None;
        }
        match self.t.style(id).layout.z_index {
            ZIndex::Auto => {
                if self.t.boxes[id as usize].has(flag::FIXED) {
                    Some(0)
                } else {
                    None
                }
            }
            ZIndex::Index(index) => Some(index),
        }
    }

    /// The positioned descendants of `root` that are painted by its
    /// stacking context: all of them down to, and including, the roots
    /// of nested stacking contexts.
    fn collect(&self, root: BoxId) -> Lists {
        let mut lists = Lists {
            negative: Vec::new(),
            zero: Vec::new(),
            positive: Vec::new(),
        };
        let mut at = self.t.boxes[root as usize].first_child;
        while at != NIL {
            let b = &self.t.boxes[at as usize];
            let mut descend = b.first_child != NIL && !b.has(flag::DEAD);
            if self.positioned(at) && !b.has(flag::DEAD) {
                match self.z_index(at) {
                    None => lists.zero.push(at),
                    Some(index) => {
                        descend = false;
                        match index {
                            0 => lists.zero.push(at),
                            index if index < 0 => lists.negative.push((index, at)),
                            index => lists.positive.push((index, at)),
                        }
                    }
                }
            }
            if descend {
                at = b.first_child;
                continue;
            }
            let mut up = at;
            loop {
                let b = &self.t.boxes[up as usize];
                if b.next != NIL {
                    at = b.next;
                    break;
                }
                if b.parent == root || b.parent == NIL {
                    at = NIL;
                    break;
                }
                up = b.parent;
            }
        }
        lists.negative.sort_by_key(|entry| entry.0);
        lists.positive.sort_by_key(|entry| entry.0);
        lists
    }

    fn stacking_context(&mut self, id: BoxId) {
        if !self.usable(id) {
            return;
        }
        let lists = self.collect(id);
        let (clip, fixed) = self.chain(id);
        if fixed {
            self.list.cmds.push(Cmd::FixedBegin);
        }
        let mark = self.push_clip(clip);
        self.own_decor(id);
        self.pop_clip(mark);
        for &(_, child) in &lists.negative {
            self.stacking_context(child);
        }
        let mark = self.push_clip(clip);
        self.contents(id);
        self.pop_clip(mark);
        for &child in &lists.zero {
            if self.z_index(child).is_some() {
                self.stacking_context(child);
            } else {
                self.positioned_box(child);
            }
        }
        for &(_, child) in &lists.positive {
            self.stacking_context(child);
        }
        if fixed {
            self.list.cmds.push(Cmd::FixedEnd);
        }
    }

    /// A positioned box without a stacking context of its own: painted
    /// as one, except that its positioned descendants are not its.
    fn positioned_box(&mut self, id: BoxId) {
        if !self.usable(id) {
            return;
        }
        let (clip, fixed) = self.chain(id);
        if fixed {
            self.list.cmds.push(Cmd::FixedBegin);
        }
        let mark = self.push_clip(clip);
        self.own_decor(id);
        self.contents(id);
        self.pop_clip(mark);
        if fixed {
            self.list.cmds.push(Cmd::FixedEnd);
        }
    }

    fn usable(&self, id: BoxId) -> bool {
        let b = &self.t.boxes[id as usize];
        b.has(flag::PLACED) && !b.has(flag::DEAD)
    }

    /// The clip that the ancestors of a box put on it, following its
    /// chain of containing blocks, and whether it is fixed to the
    /// viewport.
    fn chain(&self, id: BoxId) -> (Option<Edge4>, bool) {
        let mut clip = None;
        let mut current = id;
        let mut guard = self.t.boxes.len() + 1;
        loop {
            guard -= 1;
            let b = &self.t.boxes[current as usize];
            if b.has(flag::FIXED) {
                return (clip, true);
            }
            let container = if b.has(flag::ABS) {
                let mut at = b.parent;
                while at != NIL && !self.positioned(at) {
                    at = self.t.boxes[at as usize].parent;
                }
                at
            } else {
                b.parent
            };
            if container == NIL || container == 0 || guard == 0 {
                return (clip, false);
            }
            if let Some(rect) = self.overflow_clip(container) {
                clip = intersect(clip, rect);
            }
            if let Some(rect) = self.css_clip(container) {
                clip = intersect(clip, rect);
            }
            current = container;
        }
    }

    /// The padding box of a box that clips its contents (11.1.1).
    fn overflow_clip(&self, id: BoxId) -> Option<Edge4> {
        let b = &self.t.boxes[id as usize];
        if !matches!(
            b.kind,
            Kind::Block | Kind::Cell | Kind::Caption | Kind::Replaced | Kind::Table
        ) || id == self.viewport_overflow_box
        {
            return None;
        }
        if b.kind == Kind::Cell && b.b == NIL {
            // 17.5.5: a spanning cell that intersects a collapsed column
            // clips its contents to its visible area.
            return Some([
                b.x + b.bor[LEFT],
                b.y + b.bor[TOP],
                b.x + b.w - b.bor[RIGHT],
                b.y + b.h - b.bor[BOTTOM],
            ]);
        }
        let style = self.t.style(id);
        if b.kind == Kind::Table {
            // CSS 2.1 errata 11.1.1b: `overflow` applies to table boxes only
            // for `hidden`/`clip` (not `scroll`/`auto`, which behave as visible).
            if !matches!(style.layout.overflow_x, Overflow::Hidden | Overflow::Clip)
                && !matches!(style.layout.overflow_y, Overflow::Hidden | Overflow::Clip)
            {
                return None;
            }
        } else if style.layout.overflow_x == Overflow::Visible
            && style.layout.overflow_y == Overflow::Visible
        {
            return None;
        }
        Some([
            b.x + b.bor[LEFT],
            b.y + b.bor[TOP],
            b.x + b.w - b.bor[RIGHT],
            b.y + b.h - b.bor[BOTTOM],
        ])
    }

    /// The `clip` rectangle of an absolutely positioned box (11.1.2).
    fn css_clip(&self, id: BoxId) -> Option<Edge4> {
        let b = &self.t.boxes[id as usize];
        if !b.has(flag::ABS | flag::FIXED) {
            return None;
        }
        let rect = self.t.style(id).clip().rect()?;
        let left = b.x + rect.left.unwrap_or(0.0);
        let top = b.y + rect.top.unwrap_or(0.0);
        Some([
            left,
            top,
            (b.x + rect.right.unwrap_or(b.w)).max(left),
            (b.y + rect.bottom.unwrap_or(b.h)).max(top),
        ])
    }

    /// Pushes a clip; returns what [`pop_clip`](Self::pop_clip) needs.
    fn push_clip(&mut self, clip: Option<Edge4>) -> Option<usize> {
        let [left, top, right, bottom] = clip?;
        self.list.cmds.push(Cmd::PushClip {
            x: left,
            y: top,
            w: right - left,
            h: bottom - top,
        });
        Some(self.list.cmds.len())
    }

    fn pop_clip(&mut self, mark: Option<usize>) {
        let Some(mark) = mark else {
            return;
        };
        if self.list.cmds.len() == mark {
            // Nothing was drawn inside: the clip goes too.
            self.list.cmds.pop();
        } else {
            self.list.cmds.push(Cmd::PopClip);
        }
    }

    // ----- one box -----

    fn collapsed_cell(&self, id: BoxId) -> bool {
        let b = &self.t.boxes[id as usize];
        b.kind == Kind::Cell && b.a == NIL
    }

    fn visible(&self, id: BoxId) -> bool {
        !self.collapsed_cell(id) && self.t.style(id).text.visibility == Visibility::Visible
    }

    /// Background and borders of a box that is not an inline box.
    fn own_decor(&mut self, id: BoxId) {
        let b = &self.t.boxes[id as usize];
        if b.kind == Kind::Inline || b.kind == Kind::Text || b.kind == Kind::Marker {
            return;
        }
        if !self.visible(id) {
            return;
        }
        // A table wrapper has no background or border of its own: they
        // are the grid box's.
        if b.kind == Kind::TableWrapper {
            return;
        }
        // 17.6.1.1: an empty cell with `empty-cells: hide` shows nothing.
        if b.kind == Kind::Cell
            && b.has(flag::EMPTY_CELL)
            && !b.has(flag::COLLAPSED)
            && self.t.style(id).text.empty_cells == EmptyCells::Hide
        {
            return;
        }
        if matches!(
            b.kind,
            Kind::Row | Kind::RowGroup | Kind::Col | Kind::ColGroup
        ) {
            self.table_part_background(id);
            return;
        }
        let mark = self.push_clip(self.css_clip(id));
        let rect = [b.x, b.y, b.w, b.h];
        if id != self.canvas_box {
            self.background(id, rect);
            self.background_image(id, rect, b.bor, false);
        }
        if !b.has(flag::COLLAPSED) {
            self.box_border(id, rect, true, true);
        }
        self.pop_clip(mark);
    }

    /// 17.5.1: the background of a row, row group, column or column
    /// group shows where its cells are, not between them.
    fn table_part_background(&mut self, id: BoxId) {
        let color = self.t.style(id).background_color();
        let image = self.t.background(id).is_some();
        if color.a == 0 && !image {
            return;
        }
        let b = &self.t.boxes[id as usize];
        let rect = [b.x, b.y, b.w, b.h];
        let by_column = matches!(b.kind, Kind::Col | Kind::ColGroup);
        // The rows whose cells count: the row itself, the rows of the
        // group, or for a column every row of the table.
        let mut top = id;
        if by_column {
            let mut guard = 3;
            while top != NIL && self.t.boxes[top as usize].kind != Kind::Table && guard > 0 {
                top = self.t.boxes[top as usize].parent;
                guard -= 1;
            }
            if top == NIL || self.t.boxes[top as usize].kind != Kind::Table {
                return;
            }
        }
        let mut cells: Vec<BoxId> = Vec::new();
        let mut stack = vec![top];
        while let Some(at) = stack.pop() {
            let a = &self.t.boxes[at as usize];
            if a.kind == Kind::Row {
                let mut cell = a.first_child;
                while cell != NIL {
                    let c = &self.t.boxes[cell as usize];
                    if c.kind == Kind::Cell && c.has(flag::PLACED) && c.a != NIL {
                        cells.push(cell);
                    }
                    cell = c.next;
                }
            } else {
                let mut child = a.first_child;
                while child != NIL {
                    let c = &self.t.boxes[child as usize];
                    if matches!(c.kind, Kind::Row | Kind::RowGroup) {
                        stack.push(child);
                    }
                    child = c.next;
                }
            }
        }
        for cell in cells {
            let c = &self.t.boxes[cell as usize];
            if c.has(flag::EMPTY_CELL)
                && !c.has(flag::COLLAPSED)
                && self.t.style(cell).text.empty_cells == EmptyCells::Hide
            {
                continue;
            }
            let (mut x0, mut x1) = (c.x, c.x + c.w);
            if by_column {
                x0 = x0.max(rect[0]);
                x1 = x1.min(rect[0] + rect[2]);
            }
            if x1 <= x0 || c.h <= 0.0 {
                continue;
            }
            if color.a > 0 {
                self.list.cmds.push(Cmd::Rect {
                    x: x0,
                    y: c.y,
                    w: x1 - x0,
                    h: c.h,
                    color: to_color(color),
                });
            }
            if image {
                let mark = self.push_clip(Some([x0, c.y, x1, c.y + c.h]));
                self.background_image(id, rect, [0.0; 4], false);
                self.pop_clip(mark);
            }
        }
    }

    fn background(&mut self, id: BoxId, rect: [f32; 4]) {
        let style = self.t.style(id);
        let color = style.background_color();
        if color.a > 0 && rect[2] > 0.0 && rect[3] > 0.0 {
            self.list.cmds.push(Cmd::Rect {
                x: rect[0],
                y: rect[1],
                w: rect[2],
                h: rect[3],
                color: to_color(color),
            });
        }
    }

    /// The background picture of box `id` over the border box `rect`
    /// (14.2.1): positioned in the padding box, shown in the border box
    /// (or over the whole canvas).
    fn background_image(&mut self, id: BoxId, rect: [f32; 4], bor: [f32; 4], canvas: bool) {
        let Some(bg) = self.t.background(id) else {
            return;
        };
        if !canvas && (rect[2] <= 0.0 || rect[3] <= 0.0) {
            return;
        }
        let style = self.t.style(id);
        if style.text.visibility != Visibility::Visible {
            return;
        }
        let fixed = style.paint.background_attachment == BackgroundAttachment::Fixed;
        // The positioning area.
        let (ax, ay, aw, ah) = if fixed {
            (0.0, 0.0, self.t.viewport.0, self.t.viewport.1)
        } else {
            (
                rect[0] + bor[LEFT],
                rect[1] + bor[TOP],
                rect[2] - bor[LEFT] - bor[RIGHT],
                rect[3] - bor[TOP] - bor[BOTTOM],
            )
        };
        let position = style.background_position();
        let clean = |value: f32| if value.is_finite() { value } else { 0.0 };
        let x = ax + clean(position.x.resolve(aw - bg.w));
        let y = ay + clean(position.y.resolve(ah - bg.h));
        let repeat = style.paint.background_repeat;
        let index = self.list.tiles.len() as u32;
        self.list.tiles.push(TileCmd {
            image: bg.image,
            area: rect,
            origin: [x, y],
            size: [bg.tile_w, bg.tile_h],
            repeat_x: repeat.repeats_x(),
            repeat_y: repeat.repeats_y(),
            canvas,
            fixed,
        });
        self.list.cmds.push(Cmd::Tile(index));
    }

    /// The border of a box over `rect`; `start` and `end` say whether
    /// the left and right sides are there (pieces of inline boxes).
    fn box_border(&mut self, id: BoxId, rect: [f32; 4], start: bool, end: bool) {
        let b = &self.t.boxes[id as usize];
        let style = self.t.style(id);
        let mut widths = b.bor;
        if !start {
            widths[LEFT] = 0.0;
        }
        if !end {
            widths[RIGHT] = 0.0;
        }
        if widths.iter().all(|&width| width <= 0.0) {
            return;
        }
        let colors = style.border_colors();
        let colors = [colors.top, colors.right, colors.bottom, colors.left];
        let styles = [
            style.border.top.style,
            style.border.right.style,
            style.border.bottom.style,
            style.border.left.style,
        ];
        self.border(rect, widths, styles, colors);
    }

    /// Draws a border: CSS Backgrounds 3 section 4.2.
    pub(crate) fn border(
        &mut self,
        rect: [f32; 4],
        widths: [f32; 4],
        styles: [BorderStyle; 4],
        colors: [Rgba; 4],
    ) {
        let mut plain = [Color::TRANSPARENT; 4];
        let mut any_plain = false;
        let mut any_double = false;
        let mut any_ridged = false;
        for side in 0..4 {
            if widths[side] <= 0.0 || colors[side].a == 0 {
                continue;
            }
            let dark_side = side == TOP || side == LEFT;
            match styles[side] {
                BorderStyle::None | BorderStyle::Hidden => {}
                BorderStyle::Solid => {
                    plain[side] = to_color(colors[side]);
                    any_plain = true;
                }
                BorderStyle::Inset => {
                    plain[side] = to_color(if dark_side {
                        darken(colors[side])
                    } else {
                        colors[side]
                    });
                    any_plain = true;
                }
                BorderStyle::Outset => {
                    plain[side] = to_color(if dark_side {
                        colors[side]
                    } else {
                        darken(colors[side])
                    });
                    any_plain = true;
                }
                BorderStyle::Double => {
                    if widths[side] < 3.0 {
                        plain[side] = to_color(colors[side]);
                        any_plain = true;
                    } else {
                        any_double = true;
                    }
                }
                BorderStyle::Groove | BorderStyle::Ridge => {
                    if widths[side] < 2.0 {
                        plain[side] = to_color(if dark_side {
                            darken(colors[side])
                        } else {
                            colors[side]
                        });
                        any_plain = true;
                    } else {
                        any_ridged = true;
                    }
                }
                BorderStyle::Dotted | BorderStyle::Dashed => {
                    self.dashes(rect, widths, side, styles[side], to_color(colors[side]));
                }
            }
        }
        if any_plain {
            self.frame(rect, widths, plain);
        }
        if any_double {
            // Two lines of a third of the width each, the gap between.
            let mut outer = [0.0f32; 4];
            let mut inset = [0.0f32; 4];
            let mut colors_double = [Color::TRANSPARENT; 4];
            for side in 0..4 {
                let double = styles[side] == BorderStyle::Double
                    && widths[side] >= 3.0
                    && colors[side].a > 0;
                if double {
                    outer[side] = ((widths[side] + 1.0) / 3.0).floor();
                    colors_double[side] = to_color(colors[side]);
                } else {
                    outer[side] = widths[side] / 3.0;
                }
                inset[side] = widths[side] - outer[side];
            }
            self.frame(rect, outer, colors_double);
            let inner_rect = [
                rect[0] + inset[LEFT],
                rect[1] + inset[TOP],
                rect[2] - inset[LEFT] - inset[RIGHT],
                rect[3] - inset[TOP] - inset[BOTTOM],
            ];
            self.frame(inner_rect, outer, colors_double);
        }
        if any_ridged {
            // Two halves: a groove looks carved (dark then light from
            // the top left), a ridge the opposite.
            let mut outer = [0.0f32; 4];
            let mut inner = [0.0f32; 4];
            let mut outer_colors = [Color::TRANSPARENT; 4];
            let mut inner_colors = [Color::TRANSPARENT; 4];
            for side in 0..4 {
                outer[side] = (widths[side] / 2.0).ceil();
                inner[side] = widths[side] - outer[side];
                let ridged = matches!(styles[side], BorderStyle::Groove | BorderStyle::Ridge)
                    && widths[side] >= 2.0
                    && colors[side].a > 0;
                if !ridged {
                    continue;
                }
                let dark_side = side == TOP || side == LEFT;
                let groove = styles[side] == BorderStyle::Groove;
                let dark = to_color(darken(colors[side]));
                let light = to_color(colors[side]);
                // Outer half of a groove: dark on top and left.
                let outer_dark = dark_side == groove;
                outer_colors[side] = if outer_dark { dark } else { light };
                inner_colors[side] = if outer_dark { light } else { dark };
            }
            self.frame(rect, outer, outer_colors);
            let inner_rect = [
                rect[0] + outer[LEFT],
                rect[1] + outer[TOP],
                rect[2] - outer[LEFT] - outer[RIGHT],
                rect[3] - outer[TOP] - outer[BOTTOM],
            ];
            self.frame(inner_rect, inner, inner_colors);
        }
    }

    fn frame(&mut self, rect: [f32; 4], widths: [f32; 4], colors: [Color; 4]) {
        if rect[2] <= 0.0 || rect[3] <= 0.0 {
            return;
        }
        if colors.iter().all(|color| color.a == 0) {
            return;
        }
        let index = self.list.borders.len() as u32;
        self.list.borders.push(BorderCmd {
            rect,
            widths,
            colors,
        });
        self.list.cmds.push(Cmd::Border(index));
    }

    /// A dotted or dashed side: marks of the border's width (dots) or
    /// two or three times it (dashes), spread evenly from corner to
    /// corner.
    fn dashes(
        &mut self,
        rect: [f32; 4],
        widths: [f32; 4],
        side: usize,
        style: BorderStyle,
        color: Color,
    ) {
        let thickness = widths[side];
        let horizontal = side == TOP || side == BOTTOM;
        let length = if horizontal { rect[2] } else { rect[3] };
        if thickness <= 0.0 || length <= 0.0 {
            return;
        }
        let dotted = style == BorderStyle::Dotted;
        let mark = if dotted {
            thickness
        } else if thickness >= 3.0 {
            thickness * 2.0
        } else {
            thickness * 3.0
        };
        let mark = mark.min(length);
        // Marks at both ends, the gaps between them as close to a mark's
        // length as fits a whole number.
        let count = (((length + mark) / (2.0 * mark)).floor()).max(1.0);
        let gap = if count > 1.0 {
            (length - count * mark) / (count - 1.0)
        } else {
            0.0
        };
        let count = count.min(100_000.0) as u32;
        let round_dots = dotted && thickness >= 2.0;
        for index in 0..count {
            let offset = (index as f32 * (mark + gap)).round();
            let (x, y, w, h) = match side {
                TOP => (rect[0] + offset, rect[1], mark, thickness),
                BOTTOM => (
                    rect[0] + offset,
                    rect[1] + rect[3] - thickness,
                    mark,
                    thickness,
                ),
                LEFT => (rect[0], rect[1] + offset, thickness, mark),
                _ => (
                    rect[0] + rect[2] - thickness,
                    rect[1] + offset,
                    thickness,
                    mark,
                ),
            };
            self.list.cmds.push(if round_dots {
                Cmd::Ellipse { x, y, w, h, color }
            } else {
                Cmd::Rect { x, y, w, h, color }
            });
        }
    }

    /// The outline of a box around `rect` (18.4): outside the border
    /// edge, taking no room.
    fn outline(&mut self, id: BoxId, rect: [f32; 4]) {
        let style = self.t.style(id);
        let width = crate::layout::snap_border(style.paint.outline_width);
        if width <= 0.0 || style.paint.outline_style == OutlineStyle::None {
            return;
        }
        let color = style.outline_color();
        if color.a == 0 {
            return;
        }
        let border_style = match style.paint.outline_style {
            OutlineStyle::None => return,
            OutlineStyle::Auto | OutlineStyle::Solid => BorderStyle::Solid,
            OutlineStyle::Dotted => BorderStyle::Dotted,
            OutlineStyle::Dashed => BorderStyle::Dashed,
            OutlineStyle::Double => BorderStyle::Double,
            OutlineStyle::Groove => BorderStyle::Groove,
            OutlineStyle::Ridge => BorderStyle::Ridge,
            OutlineStyle::Inset => BorderStyle::Inset,
            OutlineStyle::Outset => BorderStyle::Outset,
        };
        let offset = if style.paint.outline_offset.is_finite() {
            style.paint.outline_offset
        } else {
            0.0
        };
        let grow = width + offset;
        let outer = [
            rect[0] - grow,
            rect[1] - grow,
            rect[2] + 2.0 * grow,
            rect[3] + 2.0 * grow,
        ];
        self.border(outer, [width; 4], [border_style; 4], [color; 4]);
    }

    /// Everything inside a box: layers 4 to 7 of Appendix E (block
    /// backgrounds, floats, inline content).
    fn contents(&mut self, id: BoxId) {
        let b = &self.t.boxes[id as usize];
        if b.kind == Kind::Inline {
            self.inline_entry(id);
            return;
        }
        let mark = self.push_clip(self.css_clip(id));
        let inner = self.push_clip(self.overflow_clip(id));
        self.block_backgrounds(id);
        self.floats(id);
        self.inline_layer(id);
        self.block_outlines(id);
        self.pop_clip(inner);
        if self.visible(id)
            && !matches!(b.kind, Kind::TableWrapper | Kind::Col | Kind::ColGroup)
        {
            self.outline(id, [b.x, b.y, b.w, b.h]);
        }
        self.pop_clip(mark);
    }

    /// A box painted as a whole within its parent's layer: a float, an
    /// inline-block.
    fn atomic(&mut self, id: BoxId) {
        if !self.usable(id) {
            return;
        }
        self.own_decor(id);
        self.contents(id);
    }

    /// Layer 4: backgrounds and borders of the in-flow, block-level
    /// descendants.
    fn block_backgrounds(&mut self, id: BoxId) {
        if self.t.boxes[id as usize].has(flag::INLINE_KIDS) {
            return;
        }
        let mut child = self.t.boxes[id as usize].first_child;
        while child != NIL {
            let c = &self.t.boxes[child as usize];
            let next = c.next;
            if c.has(flag::PLACED)
                && !c.has(flag::DEAD | flag::FLOAT)
                && !self.positioned(child)
                && !self.collapsed_cell(child)
                && c.kind != Kind::Inline
                && c.kind != Kind::Text
            {
                self.own_decor(child);
                let mark = self.push_clip(self.overflow_clip(child));
                self.block_backgrounds(child);
                self.pop_clip(mark);
                if c.kind == Kind::Table && c.has(flag::COLLAPSED) {
                    self.collapsed_borders(child);
                }
            }
            child = next;
        }
    }

    /// The collapsed borders of a table (17.6.2), over its cells.
    fn collapsed_borders(&mut self, grid: BoxId) {
        let b = &self.t.boxes[grid as usize];
        if !self.visible(grid) {
            return;
        }
        let (start, count) = b.items;
        let Some(edges) = self.edges.get(start as usize..(start + count) as usize) else {
            return;
        };
        for edge in edges {
            let rect = [
                b.x + edge.rect[0],
                b.y + edge.rect[1],
                edge.rect[2],
                edge.rect[3],
            ];
            let side = usize::from(edge.side);
            let mut widths = [0.0f32; 4];
            widths[side] = if side == TOP { rect[3] } else { rect[2] };
            self.border(rect, widths, [edge.style; 4], [edge.color; 4]);
        }
    }

    /// Layer 5: the floats, each painted as a whole.
    fn floats(&mut self, id: BoxId) {
        let mut child = self.t.boxes[id as usize].first_child;
        while child != NIL {
            let c = &self.t.boxes[child as usize];
            let next = c.next;
            if !c.has(flag::DEAD) && !self.positioned(child) {
                if c.has(flag::FLOAT) {
                    self.atomic(child);
                } else if c.kind == Kind::Inline {
                    self.floats(child);
                } else if c.has(flag::PLACED)
                    && !c.has(flag::INLINE_LEVEL)
                    && !self.collapsed_cell(child)
                    && c.kind != Kind::Text
                    && c.kind != Kind::Marker
                    && c.first_child != NIL
                {
                    let mark = self.push_clip(self.overflow_clip(child));
                    self.floats(child);
                    self.pop_clip(mark);
                }
            }
            child = next;
        }
    }

    /// Layer 7: inline content, and the pictures of replaced boxes.
    fn inline_layer(&mut self, id: BoxId) {
        let b = &self.t.boxes[id as usize];
        if b.kind == Kind::Replaced {
            self.replaced(id);
            return;
        }
        if b.has(flag::INLINE_KIDS) {
            self.lines_of(id, NIL);
            return;
        }
        let mut child = b.first_child;
        while child != NIL {
            let c = &self.t.boxes[child as usize];
            let next = c.next;
            if c.has(flag::PLACED)
                && !c.has(flag::DEAD | flag::FLOAT)
                && !self.positioned(child)
                && !self.collapsed_cell(child)
                && c.kind != Kind::Inline
                && c.kind != Kind::Text
            {
                let mark = self.push_clip(self.overflow_clip(child));
                self.inline_layer(child);
                self.pop_clip(mark);
            }
            child = next;
        }
    }

    /// Outlines of in-flow block-level descendants, painted after Layer 7
    /// inline content (Appendix E).
    fn block_outlines(&mut self, id: BoxId) {
        let b = &self.t.boxes[id as usize];
        if b.kind == Kind::Replaced || b.has(flag::INLINE_KIDS) {
            return;
        }
        let mut child = b.first_child;
        while child != NIL {
            let c = &self.t.boxes[child as usize];
            let next = c.next;
            if c.has(flag::PLACED)
                && !c.has(flag::DEAD | flag::FLOAT)
                && !self.positioned(child)
                && !self.collapsed_cell(child)
                && c.kind != Kind::Inline
                && c.kind != Kind::Text
            {
                let mark = self.push_clip(self.overflow_clip(child));
                self.block_outlines(child);
                self.pop_clip(mark);
                if self.visible(child)
                    && !matches!(c.kind, Kind::TableWrapper | Kind::Col | Kind::ColGroup)
                {
                    self.outline(child, [c.x, c.y, c.w, c.h]);
                }
            }
            child = next;
        }
    }

    /// The nearest positioned inline box around (or at) a box inside an
    /// inline formatting context: its fragments are painted with that
    /// box, in the layer of positioned boxes.
    fn positioned_inline(&self, id: BoxId) -> BoxId {
        let mut at = id;
        let mut guard = self.t.boxes.len();
        while at != NIL && guard > 0 {
            let b = &self.t.boxes[at as usize];
            if b.kind == Kind::Inline {
                if b.has(flag::REL) {
                    return at;
                }
            } else if at != id {
                return NIL;
            }
            at = b.parent;
            guard -= 1;
        }
        NIL
    }

    /// Paints the fragments of the lines of block `id` that belong to
    /// the positioned inline box `owner` (`NIL`: to none).
    fn lines_of(&mut self, id: BoxId, owner: BoxId) {
        let (start, count) = self.t.boxes[id as usize].lines;
        for line_index in start..start + count {
            let line = self.lines[line_index as usize];
            for frag_index in line.first..line.first + line.count {
                let frag = self.frags[frag_index as usize];
                let frag_owner = match frag.kind {
                    FragKind::Text | FragKind::Atomic | FragKind::Marker => {
                        self.positioned_inline(self.t.boxes[frag.box_id as usize].parent)
                    }
                    FragKind::Box => self.positioned_inline(frag.box_id),
                };
                if frag_owner != owner {
                    continue;
                }
                match frag.kind {
                    FragKind::Box => self.inline_box(&frag),
                    FragKind::Text => self.text(&frag),
                    FragKind::Atomic => {
                        if !self.positioned(frag.box_id) {
                            self.atomic(frag.box_id);
                        }
                    }
                    FragKind::Marker => self.marker(&frag),
                }
            }
        }
    }

    /// A positioned inline box: its fragments and what is in them.
    fn inline_entry(&mut self, id: BoxId) {
        self.floats(id);
        let block = self.t.offset_parent(id);
        if block == NIL || !self.t.boxes[block as usize].has(flag::INLINE_KIDS) {
            return;
        }
        self.lines_of(block, id);
    }

    fn inline_box(&mut self, frag: &Frag) {
        if !self.visible(frag.box_id) {
            return;
        }
        let rect = [frag.x, frag.y, frag.w, frag.h];
        self.background(frag.box_id, rect);
        let mut bor = self.t.boxes[frag.box_id as usize].bor;
        if frag.flags & frag_flag::START == 0 {
            bor[LEFT] = 0.0;
        }
        if frag.flags & frag_flag::END == 0 {
            bor[RIGHT] = 0.0;
        }
        self.background_image(frag.box_id, rect, bor, false);
        self.box_border(
            frag.box_id,
            rect,
            frag.flags & frag_flag::START != 0,
            frag.flags & frag_flag::END != 0,
        );
        self.outline(frag.box_id, rect);
    }

    /// The lines an ancestor's `text-decoration` draws through a text
    /// (16.3.1): they pass to in-flow descendants, not into floats,
    /// positioned boxes, inline-blocks or inline tables.
    fn decorations(&self, text_box: BoxId) -> [(bool, Rgba); 3] {
        let mut result = [(false, Rgba::TRANSPARENT); 3];
        let mut at = self.t.boxes[text_box as usize].parent;
        let mut guard = self.t.boxes.len();
        while at != NIL && guard > 0 {
            guard -= 1;
            let b = &self.t.boxes[at as usize];
            let style = self.t.style(at);
            let lines: TextDecorationLine = style.paint.text_decoration_line;
            if !lines.is_none() && (!b.has(flag::ANON) || self.t.is_first_line_box(at)) {
                let color = style.text_decoration_color();
                // The nearest decorating box wins for each kind of line.
                if lines.underline() && !result[0].0 {
                    result[0] = (true, color);
                }
                if lines.overline() && !result[1].0 {
                    result[1] = (true, color);
                }
                if lines.line_through() && !result[2].0 {
                    result[2] = (true, color);
                }
            }
            if b.has(flag::OUT_OF_FLOW | flag::INLINE_LEVEL | flag::ROOT)
                || matches!(b.kind, Kind::Cell | Kind::Caption | Kind::Viewport)
                    && b.kind == Kind::Viewport
            {
                break;
            }
            at = b.parent;
        }
        result
    }

    fn text(&mut self, frag: &Frag) {
        let style = self.t.style(frag.box_id);
        if style.text.visibility != Visibility::Visible || frag.len == 0 {
            return;
        }
        let color = to_color(style.color());
        let font = self.t.font_id(frag.box_id);
        let info = self.t.font(frag.box_id);
        let decorations = self.decorations(frag.box_id);
        let thickness = info.underline_thickness.round().max(1.0);
        // Underline and overline go under the text, line-through over.
        if decorations[0].0 {
            self.list.cmds.push(Cmd::Rect {
                x: frag.x,
                y: frag.baseline + info.underline_offset.round().max(1.0),
                w: frag.w,
                h: thickness,
                color: to_color(decorations[0].1),
            });
        }
        if decorations[1].0 {
            self.list.cmds.push(Cmd::Rect {
                x: frag.x,
                y: frag.baseline - info.ascent,
                w: frag.w,
                h: thickness,
                color: to_color(decorations[1].1),
            });
        }
        let spaced =
            style.text.letter_spacing != 0.0 || frag.flags & frag_flag::CHAR_BY_CHAR != 0;
        let stretched = frag.justify != 0.0 || style.text.word_spacing != 0.0;
        if color.a > 0 {
            if !spaced && !stretched {
                self.list.cmds.push(Cmd::Text {
                    font,
                    start: frag.start,
                    len: frag.len,
                    x: frag.x,
                    baseline: frag.baseline,
                    color,
                });
            } else {
                // Letter by letter, or word by word: the drawing layer
                // knows nothing of spacing.
                let text = &self.t.text[frag.start as usize..(frag.start + frag.len) as usize];
                let mut x = frag.x;
                let mut run_start = 0usize;
                let mut run_x = x;
                for (index, (offset, ch)) in text.char_indices().enumerate() {
                    let advance = self
                        .t
                        .advances
                        .get(frag.adv as usize + index)
                        .copied()
                        .unwrap_or(0.0);
                    let boundary = spaced || ch == ' ';
                    if boundary {
                        if offset > run_start {
                            self.list.cmds.push(Cmd::Text {
                                font,
                                start: frag.start + run_start as u32,
                                len: (offset - run_start) as u32,
                                x: run_x,
                                baseline: frag.baseline,
                                color,
                            });
                        }
                        if ch != ' ' {
                            self.list.cmds.push(Cmd::Text {
                                font,
                                start: frag.start + offset as u32,
                                len: ch.len_utf8() as u32,
                                x,
                                baseline: frag.baseline,
                                color,
                            });
                        }
                        run_start = offset + ch.len_utf8();
                        x += advance;
                        if ch == ' ' {
                            x += frag.justify;
                        }
                        run_x = x;
                    } else {
                        x += advance;
                    }
                }
                if text.len() > run_start {
                    self.list.cmds.push(Cmd::Text {
                        font,
                        start: frag.start + run_start as u32,
                        len: (text.len() - run_start) as u32,
                        x: run_x,
                        baseline: frag.baseline,
                        color,
                    });
                }
            }
        }
        if decorations[2].0 {
            self.list.cmds.push(Cmd::Rect {
                x: frag.x,
                y: frag.baseline + info.strike_offset.round(),
                w: frag.w,
                h: thickness,
                color: to_color(decorations[2].1),
            });
        }
    }

    fn marker(&mut self, frag: &Frag) {
        let b = &self.t.boxes[frag.box_id as usize];
        let style = self.t.style(frag.box_id);
        if style.text.visibility != Visibility::Visible {
            return;
        }
        if b.a != NO_IMAGE {
            self.list.cmds.push(Cmd::Image {
                image: b.a,
                x: frag.x,
                y: frag.y,
                w: frag.w,
                h: frag.h,
            });
            return;
        }
        let color = to_color(style.color());
        match style.text.list_style_type {
            ListStyleType::Disc => self.list.cmds.push(Cmd::Ellipse {
                x: frag.x,
                y: frag.y,
                w: frag.w,
                h: frag.h,
                color,
            }),
            ListStyleType::Circle => {
                // A ring one pixel thick.
                self.list.cmds.push(Cmd::Ellipse {
                    x: frag.x,
                    y: frag.y,
                    w: frag.w,
                    h: frag.h,
                    color,
                });
                let background = Color::WHITE;
                if frag.w > 2.0 && frag.h > 2.0 {
                    self.list.cmds.push(Cmd::Ellipse {
                        x: frag.x + 1.0,
                        y: frag.y + 1.0,
                        w: frag.w - 2.0,
                        h: frag.h - 2.0,
                        color: background,
                    });
                }
            }
            ListStyleType::Square
            | ListStyleType::DisclosureOpen
            | ListStyleType::DisclosureClosed => self.list.cmds.push(Cmd::Rect {
                x: frag.x,
                y: frag.y,
                w: frag.w,
                h: frag.h,
                color,
            }),
            _ => {
                if frag.len > 0 {
                    self.list.cmds.push(Cmd::Text {
                        font: self.t.font_id(frag.box_id),
                        start: frag.start,
                        len: frag.len,
                        x: frag.x,
                        baseline: frag.baseline,
                        color,
                    });
                }
            }
        }
    }

    fn replaced(&mut self, id: BoxId) {
        let b = &self.t.boxes[id as usize];
        if !self.visible(id) || b.a == NO_IMAGE {
            return;
        }
        let w = b.content_w();
        let h = b.content_h();
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        self.list.cmds.push(Cmd::Image {
            image: b.a,
            x: b.x + b.inset(LEFT),
            y: b.y + b.inset(TOP),
            w,
            h,
        });
    }
}

/// The darker shade used for the shadowed sides of `inset`, `outset`,
/// `groove` and `ridge` borders.
fn darken(color: Rgba) -> Rgba {
    let (r, g, b) = (
        f32::from(color.r) / 255.0,
        f32::from(color.g) / 255.0,
        f32::from(color.b) / 255.0,
    );
    let brightest = r.max(g).max(b);
    if brightest <= 0.0 {
        // Black has nothing darker: a dark grey sets it apart.
        return Rgba::new(0x54, 0x54, 0x54, color.a);
    }
    let factor = ((brightest - 0.33) / brightest).max(0.0);
    let scale = |channel: f32| (channel * factor * 255.0).round().clamp(0.0, 255.0) as u8;
    Rgba::new(scale(r), scale(g), scale(b), color.a)
}

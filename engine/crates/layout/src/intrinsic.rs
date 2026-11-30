//! Preferred widths (CSS 2.1 section 10.3.5): the preferred minimum
//! width of a box's contents (every line broken wherever it may be) and
//! the preferred width (no line broken except where it must be).
//! Percentages count as zero or `auto`, as nothing is known to resolve
//! them against. The result for each box is kept: it depends on nothing
//! but the box.

use feather_style::{AlignItems, BoxSizing, FlexDirection, FlexWrap, MaxSize, Size, WordBreak};

use crate::breaks;
use crate::layout::{Layout, fin, max_keyword, size_keyword};
use crate::tree::{BoxId, ItemKind, Kind, LEFT, NIL, RIGHT, flag};

#[derive(Clone, Copy)]
enum Last {
    Nothing,
    Char(char, Option<char>, bool),
    Object(bool),
}

impl Layout<'_> {
    /// Preferred minimum and preferred width of the contents of a box
    /// (of its content box).
    pub(crate) fn content_intrinsic(&mut self, id: BoxId) -> [f32; 2] {
        if self.v.is_some() {
            if self.is_entered(id) {
                // A boundary box's contents in its own frame.
                if let Some(memo) = self.inner_intrinsic_memo(id) {
                    return memo;
                }
                let result = self.content_intrinsic_of(id);
                self.set_inner_intrinsic(id, result);
                return result;
            }
            if self.is_boundary(id) {
                if let Some(memo) = self.intrinsic.get(id as usize)
                    && !memo[0].is_nan()
                {
                    return *memo;
                }
                let [min, max] = self.boundary_intrinsic(id);
                let result = [fin(min).max(0.0), fin(max).max(fin(min)).max(0.0)];
                if let Some(slot) = self.intrinsic.get_mut(id as usize) {
                    *slot = result;
                }
                return result;
            }
        }
        if let Some(memo) = self.intrinsic.get(id as usize)
            && !memo[0].is_nan()
        {
            return *memo;
        }
        let result = self.content_intrinsic_of(id);
        if let Some(slot) = self.intrinsic.get_mut(id as usize) {
            *slot = result;
        }
        result
    }

    /// [`content_intrinsic`](Self::content_intrinsic) without the memo.
    fn content_intrinsic_of(&mut self, id: BoxId) -> [f32; 2] {
        let (kind, flags) = {
            let b = &self.t.boxes[id as usize];
            (b.kind, b.flags)
        };
        let result = match kind {
            Kind::Replaced => {
                let edges = self.edges(id, 0.0);
                let cb_h = self.definite_ancestor_height(id);
                let (w, _) = self.replaced_size(id, &edges, None, cb_h);
                [w, w]
            }
            Kind::TableWrapper => self.table_intrinsic(id),
            Kind::Flex => self.flex_intrinsic(id),
            Kind::Grid => self.grid_intrinsic(id),
            _ if flags & flag::INLINE_KIDS != 0 => self.inline_intrinsic(id),
            _ => self.block_intrinsic(id),
        };
        let result = [fin(result[0]).max(0.0), fin(result[1]).max(0.0)];
        [result[0], result[1].max(result[0])]
    }

    /// What a box adds to the preferred widths of its container: its
    /// margin box.
    pub(crate) fn outer_intrinsic(&mut self, id: BoxId) -> [f32; 2] {
        let edges = self.edges(id, 0.0);
        let kind = self.t.boxes[id as usize].kind;
        let inset = edges.h_inset();
        let extra = edges.m(LEFT) + edges.m(RIGHT) + inset;
        let (width, min_width, max_width) = {
            let style = self.t.style(id);
            let border_box = style.size.box_sizing == BoxSizing::BorderBox;
            let adjust = |value: f32| {
                if border_box {
                    (value - inset).max(0.0)
                } else {
                    value.max(0.0)
                }
            };
            let width = match &style.size.width {
                Size::Px(px) => Some(adjust(*px)),
                _ => None,
            };
            let min_width = match &style.size.min_width {
                Size::Px(px) => adjust(*px),
                _ => 0.0,
            };
            let max_width = match &style.size.max_width {
                MaxSize::Px(px) => Some(adjust(*px)),
                _ => None,
            };
            (width, min_width, max_width)
        };
        let (w_kw, min_kw, max_kw) = {
            let size = &self.t.style(id).size;
            (
                size_keyword(&size.width),
                size_keyword(&size.min_width),
                max_keyword(&size.max_width),
            )
        };
        let ratio = if width.is_none() {
            self.ratio_width(id)
        } else {
            None
        };
        let [mut min, mut max] = match (kind, width) {
            (Kind::Replaced | Kind::TableWrapper, _) => self.content_intrinsic(id),
            (_, None) => match ratio {
                Some(w) => [w, w],
                None => self.content_intrinsic(id),
            },
            (_, Some(width)) => [width, width],
        };
        if kind == Kind::Replaced && self.compressible_replaced(id) {
            min = 0.0;
        }
        if kind != Kind::Replaced {
            // CSS Sizing 3 §5.1: `min-content` and `max-content` widths
            // contribute that size to both; `fit-content` is as `auto`.
            let mut max_width = max_width;
            let mut min_width = min_width;
            if w_kw.is_some() || min_kw.is_some() || max_kw.is_some() {
                let [cmin, cmax] = match ratio {
                    Some(w) => [w, w],
                    None => self.content_intrinsic(id),
                };
                let kw = |keyword: u8| if keyword == 0 { cmin } else { cmax };
                match w_kw {
                    Some(0) => [min, max] = [cmin, cmin],
                    Some(1) => [min, max] = [cmax, cmax],
                    _ => {}
                }
                if let Some(keyword) = min_kw {
                    min_width = min_width.max(kw(keyword));
                }
                if let Some(keyword) = max_kw {
                    max_width = Some(kw(keyword));
                }
            }
            if let Some(limit) = max_width {
                min = min.min(limit);
                max = max.min(limit);
            }
            min = min.max(min_width);
            max = max.max(min_width);
        }
        [fin(min + extra).max(0.0), fin(max + extra).max(0.0)]
    }

    fn block_intrinsic(&mut self, id: BoxId) -> [f32; 2] {
        let mut min = 0.0f32;
        let mut max = 0.0f32;
        // Floats in a row add up.
        let mut float_run = 0.0f32;
        let mut at = self.t.boxes[id as usize].first_child;
        while at != NIL {
            let child = at;
            let (next, flags, kind) = {
                let c = &self.t.boxes[child as usize];
                (c.next, c.flags, c.kind)
            };
            at = next;
            if flags & (flag::ABS | flag::FIXED | flag::DEAD) != 0
                || matches!(kind, Kind::Col | Kind::ColGroup)
            {
                continue;
            }
            let [child_min, child_max] = self.outer_intrinsic_any(child);
            min = min.max(child_min);
            if flags & flag::FLOAT != 0 {
                float_run += child_max;
                max = max.max(float_run);
            } else {
                // A box that keeps clear of floats stands beside them.
                let independent = kind != Kind::Block || flags & flag::BFC != 0;
                if independent {
                    max = max.max(float_run + child_max);
                } else {
                    max = max.max(child_max);
                }
                float_run = 0.0;
            }
        }
        [min, max]
    }

    /// As [`outer_intrinsic`](Self::outer_intrinsic), also for the table
    /// parts a block may hold when laid out without a table.
    fn outer_intrinsic_any(&mut self, id: BoxId) -> [f32; 2] {
        match self.t.boxes[id as usize].kind {
            Kind::Table | Kind::RowGroup | Kind::Row => self.block_intrinsic(id),
            _ => self.outer_intrinsic(id),
        }
    }

    fn inline_intrinsic(&mut self, id: BoxId) -> [f32; 2] {
        let (start, count) = self.t.boxes[id as usize].items;
        let mut min = 0.0f32;
        let mut max = 0.0f32;
        let mut run = 0.0f32;
        let mut line = 0.0f32;
        let mut trail = 0.0f32;
        let mut last = Last::Nothing;
        {
            let b = &self.t.boxes[id as usize];
            let indented = !(b.has(flag::ANON) && b.prev != NIL);
            if indented && let Some(indent) = self.t.style(id).text.text_indent.as_px() {
                run += fin(indent);
                line += fin(indent);
            }
        }
        for index in start..start + count {
            let item = self.t.items[index as usize];
            match item.kind {
                ItemKind::Open => {
                    let (edge, _) = self.inline_edges(item.box_id, 0.0);
                    run += edge;
                    line += edge;
                }
                ItemKind::Close => {
                    let (_, edge) = self.inline_edges(item.box_id, 0.0);
                    run += edge;
                    line += edge;
                }
                ItemKind::Abs => {}
                ItemKind::Float => {
                    let [float_min, float_max] = self.outer_intrinsic(item.box_id);
                    min = min.max(float_min);
                    line += float_max;
                    trail = 0.0;
                }
                ItemKind::Break => {
                    max = max.max(line - trail);
                    min = min.max(run);
                    line = 0.0;
                    trail = 0.0;
                    run = 0.0;
                    last = Last::Nothing;
                }
                ItemKind::Atomic => {
                    let wraps = self.t.style(item.box_id).text.white_space.wraps();
                    let opportunity = match last {
                        Last::Nothing => false,
                        Last::Char(ch, _, before) => {
                            let class = breaks::class(ch);
                            if class == breaks::Class::Sp {
                                before
                            } else {
                                before && wraps && class != breaks::Class::Gl
                            }
                        }
                        Last::Object(before) => before && wraps,
                    };
                    if opportunity {
                        min = min.max(run);
                        run = 0.0;
                    }
                    let [atomic_min, atomic_max] = self.outer_intrinsic(item.box_id);
                    run += atomic_min;
                    line += atomic_max;
                    trail = 0.0;
                    last = Last::Object(wraps);
                }
                ItemKind::Marker => {
                    let text = &self.t.text[item.start as usize..(item.start + item.len) as usize];
                    let text_width: f32 = self.t.advances
                        [item.adv as usize..item.adv as usize + text.chars().count()]
                        .iter()
                        .sum();
                    let advance = self.marker_metrics(item.box_id, text_width).advance;
                    run += advance;
                    line += advance;
                    trail = 0.0;
                }
                ItemKind::Tab => {
                    let font = self.t.font(item.box_id);
                    let stop = fin(self.t.style(item.box_id).text.tab_size).max(0.0) * font.space;
                    let width = if stop > 0.0 {
                        ((line / stop + 1.0e-4).floor() * stop + stop - line).max(0.0)
                    } else {
                        0.0
                    };
                    run += width;
                    line += width;
                    trail = 0.0;
                    last = Last::Char(' ', None, false);
                }
                ItemKind::Text => {
                    let (collapses, wraps, break_all) = {
                        let style = self.t.style(item.box_id);
                        let white_space = style.text.white_space;
                        (
                            white_space.collapses_spaces(),
                            white_space.wraps(),
                            style.text.word_break == WordBreak::BreakAll,
                        )
                    };
                    let text = &self.t.text[item.start as usize..(item.start + item.len) as usize];
                    for (ch_index, ch) in text.chars().enumerate() {
                        let advance = self
                            .t
                            .advances
                            .get(item.adv as usize + ch_index)
                            .copied()
                            .unwrap_or(0.0);
                        let is_space = ch == ' ';
                        if is_space && collapses && matches!(last, Last::Nothing) {
                            continue;
                        }
                        let opportunity = match last {
                            Last::Nothing => false,
                            Last::Char(before, earlier, before_wraps) => {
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
                            Last::Object(before_wraps) => {
                                before_wraps
                                    && wraps
                                    && !is_space
                                    && breaks::class(ch) != breaks::Class::Gl
                            }
                        };
                        if opportunity {
                            min = min.max(run);
                            run = 0.0;
                        }
                        line += advance;
                        if is_space && (collapses || wraps) {
                            // A space at the end of a line takes no room.
                            trail += advance;
                            if wraps {
                                min = min.max(run);
                            } else {
                                run += advance;
                            }
                        } else {
                            run += advance;
                            trail = 0.0;
                        }
                        let earlier = match last {
                            Last::Char(ch, _, _) => Some(ch),
                            _ => None,
                        };
                        last = Last::Char(ch, earlier, wraps);
                    }
                }
            }
        }
        max = max.max(line - trail);
        min = min.max(run);
        [min, max]
    }

    /// Definite pixel content height of the nearest non-anonymous block
    /// container ancestor, used when a replaced child has a percentage
    /// height and an aspect ratio.
    pub(crate) fn definite_ancestor_height(&self, id: BoxId) -> Option<f32> {
        if self.t.boxes[id as usize].has(flag::ABS | flag::FIXED) {
            return None;
        }
        let mut p = self.t.boxes[id as usize].parent;
        while p != NIL {
            let b = &self.t.boxes[p as usize];
            if b.kind == Kind::Inline || b.has(flag::ANON) {
                p = b.parent;
                continue;
            }
            if !matches!(
                b.kind,
                Kind::Block | Kind::Flex | Kind::Grid | Kind::Cell | Kind::Caption
            ) {
                return None;
            }
            return self.definite_content_height(p, 0);
        }
        None
    }

    /// CSS Sizing 4 §3.1 and §4.5: the content width a non-replaced box
    /// with an `auto` (or intrinsic keyword) width takes from its
    /// `aspect-ratio` and a definite height. With an automatic minimum
    /// width (`min-width: auto`, contents not scrolled) it is never less
    /// than its min-content width: that is both its min-content and its
    /// max-content size, and what it contributes. `None` for every other
    /// box, at the cost of one look at its style.
    pub(crate) fn ratio_width(&mut self, id: BoxId) -> Option<f32> {
        let kind = self.t.boxes[id as usize].kind;
        if matches!(kind, Kind::Replaced | Kind::TableWrapper | Kind::Inline) {
            return None;
        }
        let (r, border_box, min_auto) = {
            let style = self.t.style(id);
            let r = style
                .size
                .aspect_ratio
                .ratio
                .filter(|r| r.is_finite() && *r > 0.0)?;
            if !(style.size.width.is_auto() || size_keyword(&style.size.width).is_some()) {
                return None;
            }
            let border_box =
                style.size.box_sizing == BoxSizing::BorderBox && !style.size.aspect_ratio.auto;
            let min_auto = style.size.min_width.is_auto()
                && matches!(
                    style.layout.overflow_x,
                    feather_style::Overflow::Visible | feather_style::Overflow::Clip
                );
            (r, border_box, min_auto)
        };
        let h = self.definite_content_height(id, 0)?;
        let w = if border_box {
            let edges = self.edges(id, 0.0);
            ((h + edges.v_inset()) * r - edges.h_inset()).max(0.0)
        } else {
            h * r
        };
        let w = fin(w).max(0.0);
        Some(if min_auto {
            w.max(self.content_intrinsic(id)[0])
        } else {
            w
        })
    }

    /// The content height of a box when it is definite without laying it
    /// out: a pixel `height` (with its limits), or the stretched height of
    /// an item of a single-line row flex container whose own height is
    /// definite (CSS Flexbox §9.8). Looks through at most a few dozen
    /// stretched ancestors.
    pub(crate) fn definite_content_height(&self, id: BoxId, depth: u32) -> Option<f32> {
        let style = self.t.style(id);
        let edges = self.edges(id, 0.0);
        let inset = edges.v_inset();
        let border_box = style.size.box_sizing == BoxSizing::BorderBox;
        let adjust = |value: f32| {
            let v = fin(value);
            if border_box {
                (v - inset).max(0.0)
            } else {
                v.max(0.0)
            }
        };
        let (area, stretched) = match self.grid_area {
            Some((item, h, stretch)) if item == id => (Some(h), stretch),
            _ => (None, false),
        };
        let h = match style.size.height {
            Size::Px(px) => adjust(px),
            ref size @ (Size::Percent(_) | Size::Calc(_)) => adjust(size.resolve(area?)?),
            Size::Auto if stretched => {
                let area = area?;
                (area - edges.m(crate::tree::TOP) - edges.m(crate::tree::BOTTOM) - inset).max(0.0)
            }
            Size::Auto if depth < 32 => {
                let parent = self.t.boxes[id as usize].parent;
                if parent == NIL
                    || self.t.boxes[parent as usize].kind != Kind::Flex
                    || self.t.boxes[id as usize].has(flag::ABS | flag::FIXED)
                    || edges.margin[crate::tree::TOP].is_none()
                    || edges.margin[crate::tree::BOTTOM].is_none()
                {
                    return None;
                }
                let container = self.t.style(parent);
                let row = matches!(
                    container.flex.direction,
                    FlexDirection::Row | FlexDirection::RowReverse
                );
                let align = match style.flex.align_self {
                    AlignItems::Auto => container.flex.align_items,
                    other => other,
                };
                if !row
                    || container.flex.wrap != FlexWrap::Nowrap
                    || !matches!(align, AlignItems::Stretch | AlignItems::Normal)
                {
                    return None;
                }
                let outer = self.definite_content_height(parent, depth + 1)?;
                (outer - edges.m(crate::tree::TOP) - edges.m(crate::tree::BOTTOM) - inset).max(0.0)
            }
            _ => return None,
        };
        let mut h = h;
        if let MaxSize::Px(max) = style.size.max_height {
            h = h.min(adjust(max));
        }
        if let Size::Px(min) = style.size.min_height {
            h = h.max(adjust(min));
        }
        Some(h)
    }
}

//! CSS Flexible Box Layout Module Level 1 (sections 4, 5, 8 and 9).
//!
//! Plugs into `layout.rs` (`independent_layout`, `outer_layout`, `abs_box`),
//! `intrinsic.rs` (`content_intrinsic`), `build.rs` (`finish_flex_container`),
//! and `paint.rs` (`order`-modified atomic painting and z-index stacking
//! contexts).

use feather_style::{
    AlignContent, AlignItems, BoxSizing, ComputedStyle, Direction, FlexBasis, FlexDirection,
    FlexWrap, Gap, JustifyContent, LengthPercentage, Overflow, Size,
};

use crate::layout::{Cb, Edges, Layout, fin};
use crate::tree::{BOTTOM, BoxId, Kind, LEFT, NIL, RIGHT, TOP, flag};

/// Maximum entries in [`Layout::flex_cache`] so pathological inputs cannot
/// grow memory without bound.
const MAX_FLEX_CACHE: usize = 200_000;

/// Small tolerance for line-wrapping comparisons so fractional sums such as
/// three `33.333%` items do not spuriously wrap from `f32` rounding.
const WRAP_EPSILON: f32 = 1.0e-3;

/// Cached probe result for a flex item measured at a candidate `(width, height)`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FlexMeasure {
    pub content_h: f32,
    pub first_baseline: f32,
    pub last_baseline: f32,
}

/// Static-position alignment for an absolutely/fixed-positioned direct child
/// of a flex container (CSS Flexbox §4.1).
#[derive(Clone, Copy, Debug)]
pub(crate) struct FlexStaticAlign {
    /// Physical horizontal alignment in the container's content box:
    /// `0` = left, `1` = center, `2` = right.
    pub horiz: u8,
    /// Physical vertical alignment in the container's content box:
    /// `0` = top, `1` = center, `2` = bottom.
    pub vert: u8,
    /// The flex container's inner (content-box) width and height.
    pub cw: f32,
    pub ch: f32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PackAlign {
    Start,
    End,
    Center,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

struct FlexItem {
    id: BoxId,
    kind: Kind,
    order: i32,
    edges: Edges,
    grow: f32,
    shrink: f32,
    main_inset: f32,
    cross_inset: f32,
    main_extra: f32,
    cross_extra: f32,
    flex_base_size: f32,
    min_main: f32,
    max_main: Option<f32>,
    hypothetical_main_size: f32,
    target_main_size: f64,
    used_main_size: f32,
    frozen: bool,
    main_is_definite: bool,
    spec_cross: Option<f32>,
    min_cross: f32,
    max_cross: Option<f32>,
    hypothetical_cross_size: f32,
    used_cross_size: f32,
    align: AlignItems,
    wants_stretch: bool,
    first_baseline: f32,
    last_baseline: f32,
    already_laid_out: bool,
    used_margin: [f32; 4],
    phys_x: f32,
    phys_y: f32,
}

struct FlexLine {
    start: usize,
    end: usize,
    cross_size: f32,
    max_ascent: f32,
    max_descent: f32,
    has_baseline: bool,
    max_last_ascent: f32,
    max_last_descent: f32,
    has_last_baseline: bool,
    cross_pos: f32,
}

fn resolve_gap(gap: &Gap, basis: Option<f32>) -> f32 {
    match gap {
        Gap::Normal => 0.0,
        Gap::Length(lp) => match lp {
            LengthPercentage::Px(px) => fin(*px).max(0.0),
            other => match basis {
                Some(b) => fin(other.resolve(b)).max(0.0),
                None => 0.0,
            },
        },
    }
}

fn effective_align(item: &ComputedStyle, container: &ComputedStyle) -> AlignItems {
    match item.flex.align_self {
        AlignItems::Auto => container.flex.align_items,
        other => other,
    }
}

fn canonical_justify(
    justify: JustifyContent,
    is_row: bool,
    is_dir_rev: bool,
    main_reversed: bool,
) -> PackAlign {
    match justify {
        JustifyContent::FlexStart | JustifyContent::Normal | JustifyContent::Stretch => {
            PackAlign::Start
        }
        JustifyContent::FlexEnd => PackAlign::End,
        JustifyContent::Center => PackAlign::Center,
        JustifyContent::SpaceBetween => PackAlign::SpaceBetween,
        JustifyContent::SpaceAround => PackAlign::SpaceAround,
        JustifyContent::SpaceEvenly => PackAlign::SpaceEvenly,
        JustifyContent::Start => {
            if is_dir_rev {
                PackAlign::End
            } else {
                PackAlign::Start
            }
        }
        JustifyContent::End => {
            if is_dir_rev {
                PackAlign::Start
            } else {
                PackAlign::End
            }
        }
        JustifyContent::Left => {
            if is_row {
                if main_reversed {
                    PackAlign::End
                } else {
                    PackAlign::Start
                }
            } else if is_dir_rev {
                PackAlign::End
            } else {
                PackAlign::Start
            }
        }
        JustifyContent::Right => {
            if is_row {
                if main_reversed {
                    PackAlign::Start
                } else {
                    PackAlign::End
                }
            } else if is_dir_rev {
                PackAlign::End
            } else {
                PackAlign::Start
            }
        }
        // `justify-self`-only values never reach `justify-content`.
        _ => PackAlign::Start,
    }
}

fn canonical_align_content(align: AlignContent, wrap: FlexWrap) -> PackAlign {
    let wrap_rev = wrap == FlexWrap::WrapReverse;
    match align {
        AlignContent::FlexStart
        | AlignContent::Stretch
        | AlignContent::Normal
        | AlignContent::Baseline => PackAlign::Start,
        AlignContent::FlexEnd => PackAlign::End,
        AlignContent::Center => PackAlign::Center,
        AlignContent::SpaceBetween => PackAlign::SpaceBetween,
        AlignContent::SpaceAround => PackAlign::SpaceAround,
        AlignContent::SpaceEvenly => PackAlign::SpaceEvenly,
        AlignContent::Start => {
            if wrap_rev {
                PackAlign::End
            } else {
                PackAlign::Start
            }
        }
        AlignContent::End => {
            if wrap_rev {
                PackAlign::Start
            } else {
                PackAlign::End
            }
        }
    }
}

/// Computes `(leading_offset, extra_between)` along an axis in start→end order
/// for `count` items/lines and `free` leftover space.
fn pack_offsets(align: PackAlign, count: usize, free: f32) -> (f32, f32) {
    let free = fin(free);
    match align {
        PackAlign::Start => (0.0, 0.0),
        PackAlign::End => (free, 0.0),
        PackAlign::Center => (free / 2.0, 0.0),
        PackAlign::SpaceBetween => {
            if count <= 1 || free < 0.0 {
                (0.0, 0.0)
            } else {
                (0.0, free / (count - 1) as f32)
            }
        }
        PackAlign::SpaceAround => {
            if count <= 1 || free < 0.0 {
                (free / 2.0, 0.0)
            } else {
                let s = free / count as f32;
                (s / 2.0, s)
            }
        }
        PackAlign::SpaceEvenly => {
            if count == 0 || free < 0.0 {
                (free / 2.0, 0.0)
            } else {
                let s = free / (count + 1) as f32;
                (s, s)
            }
        }
    }
}

impl Layout<'_> {
    /// Lays out a flex container whose content width is `content_w` and
    /// containing block height is `cb_h`. Returns the border-box height.
    pub(crate) fn flex_in_box(
        &mut self,
        id: BoxId,
        edges: &Edges,
        content_w: f32,
        cb_h: Option<f32>,
    ) -> f32 {
        let (height, min_height, max_height) = self.heights(id, cb_h, edges.v_inset());
        let height = height.or_else(|| self.ratio_height(id, content_w, edges).map(|(h, _)| h));
        let definite_h = height.map(|h| Self::clamp(h, min_height, max_height));
        {
            let b = &mut self.t.boxes[id as usize];
            b.pad = edges.pad;
            b.bor = edges.bor;
            b.w = fin(content_w + edges.h_inset()).max(0.0);
        }
        let used_h = self.flex_contents(id, content_w, definite_h, min_height, max_height);
        let border_h = fin(used_h + edges.v_inset()).max(0.0);
        self.t.boxes[id as usize].h = border_h;
        border_h
    }

    /// Runs CSS Flexbox Level 1 §9 layout inside container `id` with known
    /// content width `content_w`, optional definite content height `definite_h`,
    /// and vertical min/max content-box limits `min_h` / `max_h`. Returns the
    /// container's used content-box height.
    pub(crate) fn flex_contents(
        &mut self,
        id: BoxId,
        content_w: f32,
        definite_h: Option<f32>,
        min_h: f32,
        max_h: Option<f32>,
    ) -> f32 {
        if self.v.is_some()
            && let Some(h) = self.boundary_contents(id, content_w, definite_h, min_h, max_h)
        {
            return h;
        }
        let content_w = fin(content_w).max(0.0);
        let definite_h = definite_h.map(|h| fin(h).max(0.0));
        let min_h = fin(min_h).max(0.0);
        let max_h = max_h.map(|h| fin(h).max(0.0));

        let (direction, wrap, justify_content, align_items, align_content, rtl, main_gap, cross_gap) = {
            let style = self.t.style(id);
            let dir = style.flex.direction;
            let is_row = matches!(dir, FlexDirection::Row | FlexDirection::RowReverse);
            let col_gap = resolve_gap(&style.flex.column_gap, Some(content_w));
            let row_gap = resolve_gap(&style.flex.row_gap, definite_h);
            let (mg, cg) = if is_row {
                (col_gap, row_gap)
            } else {
                (row_gap, col_gap)
            };
            (
                dir,
                style.flex.wrap,
                style.flex.justify_content,
                style.flex.align_items,
                style.flex.align_content,
                style.text.direction == Direction::Rtl,
                mg,
                cg,
            )
        };

        let is_row = matches!(direction, FlexDirection::Row | FlexDirection::RowReverse);
        let is_dir_rev = matches!(
            direction,
            FlexDirection::RowReverse | FlexDirection::ColumnReverse
        );
        let main_reversed = if is_row { is_dir_rev ^ rtl } else { is_dir_rev };
        let cross_reversed = if is_row {
            wrap == FlexWrap::WrapReverse
        } else {
            (wrap == FlexWrap::WrapReverse) ^ rtl
        };
        let is_single_line = wrap == FlexWrap::Nowrap;

        let (container_definite_main, container_min_main, container_max_main) = if is_row {
            (Some(content_w), content_w, Some(content_w))
        } else {
            (definite_h, min_h, max_h)
        };
        let (container_definite_cross, container_min_cross, container_max_cross) = if is_row {
            (definite_h, min_h, max_h)
        } else {
            (Some(content_w), content_w, Some(content_w))
        };

        // ----- Collect children into in-flow flex items and out-of-flow children -----
        let mut items: Vec<FlexItem> = Vec::new();
        let mut abs_children: Vec<BoxId> = Vec::new();
        let mut child = self.t.boxes[id as usize].first_child;
        while child != NIL {
            let (next, flags, kind) = {
                let c = &self.t.boxes[child as usize];
                (c.next, c.flags, c.kind)
            };
            if flags & flag::DEAD != 0 || matches!(kind, Kind::Col | Kind::ColGroup) {
                child = next;
                continue;
            }
            if flags & flag::POSITIONED_OUT != 0 {
                abs_children.push(child);
                child = next;
                continue;
            }
            let edges = self.edges(child, content_w);
            let (order, grow, shrink, align) = {
                let c_style = self.t.style(child);
                let p_style = self.t.style(id);
                (
                    c_style.flex.order,
                    fin(c_style.flex.grow).max(0.0),
                    fin(c_style.flex.shrink).max(0.0),
                    effective_align(c_style, p_style),
                )
            };
            let (main_inset, cross_inset, main_margins, cross_margins) = if is_row {
                (
                    edges.h_inset(),
                    edges.v_inset(),
                    edges.m(LEFT) + edges.m(RIGHT),
                    edges.m(TOP) + edges.m(BOTTOM),
                )
            } else {
                (
                    edges.v_inset(),
                    edges.h_inset(),
                    edges.m(TOP) + edges.m(BOTTOM),
                    edges.m(LEFT) + edges.m(RIGHT),
                )
            };
            items.push(FlexItem {
                id: child,
                kind,
                order,
                edges,
                grow,
                shrink,
                main_inset,
                cross_inset,
                main_extra: main_inset + main_margins,
                cross_extra: cross_inset + cross_margins,
                flex_base_size: 0.0,
                min_main: 0.0,
                max_main: None,
                hypothetical_main_size: 0.0,
                target_main_size: 0.0,
                used_main_size: 0.0,
                frozen: false,
                main_is_definite: false,
                spec_cross: None,
                min_cross: 0.0,
                max_cross: None,
                hypothetical_cross_size: 0.0,
                used_cross_size: 0.0,
                align,
                wants_stretch: false,
                first_baseline: f32::NAN,
                last_baseline: f32::NAN,
                already_laid_out: false,
                used_margin: [
                    edges.m(TOP),
                    edges.m(RIGHT),
                    edges.m(BOTTOM),
                    edges.m(LEFT),
                ],
                phys_x: 0.0,
                phys_y: 0.0,
            });
            child = next;
        }

        // CSS Flexbox §5.4: stable sort by `order` (DOM order preserved on ties).
        items.sort_by_key(|item| item.order);

        let (inset_l, inset_t) = {
            let b = &self.t.boxes[id as usize];
            (b.inset(LEFT), b.inset(TOP))
        };

        if items.is_empty() {
            let final_h = definite_h.unwrap_or_else(|| Self::clamp(0.0, min_h, max_h));
            let final_h = fin(final_h).max(0.0);
            {
                let b = &mut self.t.boxes[id as usize];
                b.first_baseline = f32::NAN;
                b.last_baseline = f32::NAN;
            }
            if self.probe_depth == 0 {
                self.note_flex_abs_children(
                    id,
                    &abs_children,
                    inset_l,
                    inset_t,
                    content_w,
                    final_h,
                    is_row,
                    is_dir_rev,
                    main_reversed,
                    cross_reversed,
                    rtl,
                    justify_content,
                    align_items,
                );
            }
            return final_h;
        }

        // ----- §9.2 Step 3: Flex base size, auto minimum size, hypothetical main size -----
        for item in &mut items {
            self.compute_flex_item_base_and_limits(
                item,
                is_row,
                is_single_line,
                content_w,
                definite_h,
                container_definite_main,
                container_definite_cross,
            );
        }

        // ----- §9.3 Step 5: Collect flex items into flex lines -----
        let wrap_limit = if is_single_line {
            None
        } else {
            container_definite_main.or(container_max_main)
        };
        let mut lines: Vec<FlexLine> = Vec::new();
        if let Some(limit) = wrap_limit {
            let mut line_start = 0usize;
            let mut line_main = 0.0f32;
            for (idx, item) in items.iter().enumerate() {
                let outer = item.hypothetical_main_size + item.main_extra;
                if idx == line_start {
                    line_main = outer;
                } else if line_main + main_gap + outer <= limit + WRAP_EPSILON {
                    line_main += main_gap + outer;
                } else {
                    lines.push(FlexLine {
                        start: line_start,
                        end: idx,
                        cross_size: 0.0,
                        max_ascent: 0.0,
                        max_descent: 0.0,
                        has_baseline: false,
                        max_last_ascent: 0.0,
                        max_last_descent: 0.0,
                        has_last_baseline: false,
                        cross_pos: 0.0,
                    });
                    line_start = idx;
                    line_main = outer;
                }
            }
            lines.push(FlexLine {
                start: line_start,
                end: items.len(),
                cross_size: 0.0,
                max_ascent: 0.0,
                max_descent: 0.0,
                has_baseline: false,
                max_last_ascent: 0.0,
                max_last_descent: 0.0,
                has_last_baseline: false,
                cross_pos: 0.0,
            });
        } else {
            lines.push(FlexLine {
                start: 0,
                end: items.len(),
                cross_size: 0.0,
                max_ascent: 0.0,
                max_descent: 0.0,
                has_baseline: false,
                max_last_ascent: 0.0,
                max_last_descent: 0.0,
                has_last_baseline: false,
                cross_pos: 0.0,
            });
        }

        // ----- §9.7 Step 6: Resolve flexible lengths -----
        let target_container_main = match container_definite_main {
            Some(m) => m,
            None => {
                let mut max_line = 0.0f32;
                for line in &lines {
                    let count = line.end - line.start;
                    let gaps = main_gap * (count.saturating_sub(1) as f32);
                    let sum: f32 = items[line.start..line.end]
                        .iter()
                        .map(|it| it.hypothetical_main_size + it.main_extra)
                        .sum();
                    max_line = max_line.max(sum + gaps);
                }
                Self::clamp(max_line.max(0.0), container_min_main, container_max_main)
            }
        };

        for line in &lines {
            resolve_flexible_lengths(
                &mut items[line.start..line.end],
                target_container_main,
                main_gap,
            );
        }

        // ----- §9.4 Step 7: Determine hypothetical cross size of each item -----
        for item in &mut items {
            let hyp = if is_row {
                let w = item.used_main_size;
                if let Some(sc) = item.spec_cross {
                    let h = Self::clamp(sc, item.min_cross, item.max_cross);
                    let m = self.layout_flex_item(
                        item.id,
                        item.kind,
                        &item.edges,
                        w,
                        Some(h),
                        Some(h),
                        item.min_cross,
                        item.max_cross,
                        content_w,
                    );
                    item.first_baseline = m.first_baseline;
                    item.last_baseline = m.last_baseline;
                    item.already_laid_out = true;
                    h
                } else if item.kind == Kind::Replaced {
                    self.replaced_cross_for_main(
                        item.id,
                        true,
                        w,
                        item.min_cross,
                        item.max_cross,
                    )
                } else if item.wants_stretch
                    && is_single_line
                    && let Some(cc) = container_definite_cross
                {
                    let h = Self::clamp(
                        (cc - item.cross_extra).max(0.0),
                        item.min_cross,
                        item.max_cross,
                    );
                    let m = self.layout_flex_item(
                        item.id,
                        item.kind,
                        &item.edges,
                        w,
                        Some(h),
                        Some(h),
                        item.min_cross,
                        item.max_cross,
                        content_w,
                    );
                    item.first_baseline = m.first_baseline;
                    item.last_baseline = m.last_baseline;
                    item.already_laid_out = true;
                    h
                } else if let Some((r, bb, min_auto)) = self.ratio_item(item.id, item.kind) {
                    // CSS Sizing 4 §3.1: the height the aspect ratio gives
                    // for the used width; with an automatic minimum height
                    // it is never shorter than its contents (§4.5).
                    let ratio_h = if bb {
                        ((w + item.main_inset) / r - item.cross_inset).max(0.0)
                    } else {
                        w / r
                    };
                    let h = if min_auto {
                        let m = self.probe_item_measure(
                            item.id,
                            item.kind,
                            &item.edges,
                            w,
                            None,
                            content_w,
                            definite_h,
                        );
                        item.first_baseline = m.first_baseline;
                        item.last_baseline = m.last_baseline;
                        ratio_h.max(m.content_h)
                    } else {
                        ratio_h
                    };
                    Self::clamp(h, item.min_cross, item.max_cross)
                } else if !item.wants_stretch {
                    let m = self.layout_flex_item(
                        item.id,
                        item.kind,
                        &item.edges,
                        w,
                        None,
                        None,
                        item.min_cross,
                        item.max_cross,
                        content_w,
                    );
                    item.first_baseline = m.first_baseline;
                    item.last_baseline = m.last_baseline;
                    item.already_laid_out = true;
                    m.content_h
                } else {
                    let m = self.probe_item_measure(
                        item.id,
                        item.kind,
                        &item.edges,
                        w,
                        None,
                        content_w,
                        definite_h,
                    );
                    item.first_baseline = m.first_baseline;
                    item.last_baseline = m.last_baseline;
                    Self::clamp(m.content_h, item.min_cross, item.max_cross)
                }
            } else {
                let h = item.used_main_size;
                if let Some(sc) = item.spec_cross {
                    Self::clamp(sc, item.min_cross, item.max_cross)
                } else if item.kind == Kind::Replaced {
                    self.replaced_cross_for_main(
                        item.id,
                        false,
                        h,
                        item.min_cross,
                        item.max_cross,
                    )
                } else {
                    let avail = (content_w - item.cross_extra).max(0.0);
                    let w = self.shrink_to_fit(item.id, avail);
                    Self::clamp(w, item.min_cross, item.max_cross)
                }
            };
            item.hypothetical_cross_size = fin(hyp).max(0.0);
        }

        // ----- §9.4 Step 8: Calculate cross size of each flex line -----
        for line in &mut lines {
            if is_single_line && let Some(cc) = container_definite_cross {
                // Still compute baseline metrics on row lines even when single-line
                // cross size is definite.
                if is_row {
                    self.compute_line_baselines(line, &items);
                }
                line.cross_size = cc;
                continue;
            }
            if is_row {
                self.compute_line_baselines(line, &items);
            }
            let mut max_outer = 0.0f32;
            for item in &items[line.start..line.end] {
                let is_bl = is_row
                    && matches!(item.align, AlignItems::Baseline | AlignItems::LastBaseline)
                    && item.edges.margin[TOP].is_some()
                    && item.edges.margin[BOTTOM].is_some();
                if !is_bl {
                    max_outer = max_outer.max(item.hypothetical_cross_size + item.cross_extra);
                }
            }
            if line.has_baseline {
                max_outer = max_outer.max(line.max_ascent + line.max_descent);
            }
            if line.has_last_baseline {
                max_outer = max_outer.max(line.max_last_ascent + line.max_last_descent);
            }
            line.cross_size = fin(max_outer).max(0.0);
        }
        if is_single_line && container_definite_cross.is_none() && let Some(line) = lines.first_mut()
        {
            line.cross_size =
                Self::clamp(line.cross_size, container_min_cross, container_max_cross);
        }

        // ----- §9.4 Step 9: Handle `align-content: stretch` -----
        let total_cross_gaps = cross_gap * (lines.len().saturating_sub(1) as f32);
        let lines_cross_sum: f32 = lines.iter().map(|l| l.cross_size).sum::<f32>() + total_cross_gaps;
        let container_cross_size = match container_definite_cross {
            Some(cc) => cc,
            None => Self::clamp(lines_cross_sum, container_min_cross, container_max_cross),
        };
        if matches!(align_content, AlignContent::Stretch | AlignContent::Normal)
            && !lines.is_empty()
            && container_cross_size > lines_cross_sum + 1.0e-4
        {
            let extra = (container_cross_size - lines_cross_sum) / lines.len() as f32;
            for line in &mut lines {
                line.cross_size += extra;
            }
        }

        // ----- §9.4 Step 11: Used cross size of each item + final layout -----
        for line in &lines {
            for item in &mut items[line.start..line.end] {
                item.used_cross_size = if item.wants_stretch {
                    Self::clamp(
                        (line.cross_size - item.cross_extra).max(0.0),
                        item.min_cross,
                        item.max_cross,
                    )
                } else {
                    item.hypothetical_cross_size
                };
                item.used_cross_size = fin(item.used_cross_size).max(0.0);
                if !item.already_laid_out {
                    let (final_w, final_h, def_h, min_h_c, max_h_c) = if is_row {
                        let def = if item.spec_cross.is_some() || item.wants_stretch {
                            Some(item.used_cross_size)
                        } else {
                            None
                        };
                        (
                            item.used_main_size,
                            item.used_cross_size,
                            def,
                            item.min_cross,
                            item.max_cross,
                        )
                    } else {
                        let def = if container_definite_main.is_some() || item.main_is_definite {
                            Some(item.used_main_size)
                        } else {
                            None
                        };
                        (
                            item.used_cross_size,
                            item.used_main_size,
                            def,
                            item.min_main,
                            item.max_main,
                        )
                    };
                    let m = self.layout_flex_item(
                        item.id,
                        item.kind,
                        &item.edges,
                        final_w,
                        Some(final_h),
                        def_h,
                        min_h_c,
                        max_h_c,
                        content_w,
                    );
                    item.first_baseline = m.first_baseline;
                    item.last_baseline = m.last_baseline;
                    item.already_laid_out = true;
                }
            }
        }

        // ----- Final container main size -----
        let container_main_size = match container_definite_main {
            Some(m) => m,
            None => {
                let mut max_line = 0.0f32;
                for line in &lines {
                    let count = line.end - line.start;
                    let gaps = main_gap * (count.saturating_sub(1) as f32);
                    let sum: f32 = items[line.start..line.end]
                        .iter()
                        .map(|it| it.used_main_size + it.main_extra)
                        .sum();
                    max_line = max_line.max(sum + gaps);
                }
                Self::clamp(max_line.max(0.0), container_min_main, container_max_main)
            }
        };

        // ----- §9.5 Step 12: Main-axis alignment (auto margins, then justify-content) -----
        let main_align = canonical_justify(justify_content, is_row, is_dir_rev, main_reversed);
        let (main_phys_a, main_phys_b) = if is_row { (LEFT, RIGHT) } else { (TOP, BOTTOM) };
        let (main_start_side, main_end_side) = if main_reversed {
            (main_phys_b, main_phys_a)
        } else {
            (main_phys_a, main_phys_b)
        };

        for line in &lines {
            let slice = &mut items[line.start..line.end];
            let count = slice.len();
            let gaps = main_gap * (count.saturating_sub(1) as f32);
            let used_sum: f32 = slice
                .iter()
                .map(|it| it.used_main_size + it.main_extra)
                .sum::<f32>()
                + gaps;
            let mut free_main = fin(container_main_size - used_sum);

            let mut auto_count = 0u32;
            for item in slice.iter() {
                if item.edges.margin[main_phys_a].is_none() {
                    auto_count += 1;
                }
                if item.edges.margin[main_phys_b].is_none() {
                    auto_count += 1;
                }
            }
            if free_main > 0.0 && auto_count > 0 {
                let share = free_main / auto_count as f32;
                for item in slice.iter_mut() {
                    if item.edges.margin[main_phys_a].is_none() {
                        item.used_margin[main_phys_a] = share;
                    }
                    if item.edges.margin[main_phys_b].is_none() {
                        item.used_margin[main_phys_b] = share;
                    }
                }
                free_main = 0.0;
            }

            let (lead, between) = pack_offsets(main_align, count, free_main);
            let mut cursor = lead;
            for item in slice.iter_mut() {
                let border_main = item.used_main_size + item.main_inset;
                let m_start = item.used_margin[main_start_side];
                let m_end = item.used_margin[main_end_side];
                let outer_main = m_start + border_main + m_end;
                let phys_pos = if !main_reversed {
                    cursor + m_start
                } else {
                    container_main_size - cursor - m_start - border_main
                };
                if is_row {
                    item.phys_x = phys_pos;
                } else {
                    item.phys_y = phys_pos;
                }
                cursor += outer_main + main_gap + between;
            }
        }

        // ----- §9.6 Step 16: Align flex lines (`align-content`) -----
        let lines_used_cross: f32 =
            lines.iter().map(|l| l.cross_size).sum::<f32>() + total_cross_gaps;
        let free_cross = fin(container_cross_size - lines_used_cross);
        let cross_pack = canonical_align_content(align_content, wrap);
        let (line_lead, line_between) = pack_offsets(cross_pack, lines.len(), free_cross);
        let mut line_cursor = line_lead;
        for line in &mut lines {
            line.cross_pos = if !cross_reversed {
                line_cursor
            } else {
                container_cross_size - line_cursor - line.cross_size
            };
            line_cursor += line.cross_size + cross_gap + line_between;
        }

        // ----- §9.6 Steps 13-14: Cross-axis alignment of items within each line -----
        let (cross_phys_start, cross_phys_end) = if is_row {
            (TOP, BOTTOM)
        } else {
            (LEFT, RIGHT)
        };
        for line in &lines {
            for item in &mut items[line.start..line.end] {
                let border_cross = item.used_cross_size + item.cross_inset;
                let m_a = item.edges.margin[cross_phys_start];
                let m_b = item.edges.margin[cross_phys_end];
                let free_item =
                    fin(line.cross_size - border_cross - m_a.unwrap_or(0.0) - m_b.unwrap_or(0.0));

                let phys_pos = if m_a.is_none() || m_b.is_none() {
                    // Step 13: cross-axis auto margins absorb free space.
                    if free_item > 0.0 {
                        match (m_a, m_b) {
                            (None, None) => {
                                let half = free_item / 2.0;
                                item.used_margin[cross_phys_start] = half;
                                item.used_margin[cross_phys_end] = free_item - half;
                                line.cross_pos + half
                            }
                            (None, Some(eb)) => {
                                item.used_margin[cross_phys_start] = free_item;
                                item.used_margin[cross_phys_end] = eb;
                                line.cross_pos + free_item
                            }
                            (Some(ea), None) => {
                                item.used_margin[cross_phys_start] = ea;
                                item.used_margin[cross_phys_end] = free_item;
                                line.cross_pos + ea
                            }
                            (Some(ea), Some(_)) => line.cross_pos + ea,
                        }
                    } else if !cross_reversed {
                        if m_a.is_none() {
                            item.used_margin[cross_phys_start] = 0.0;
                            item.used_margin[cross_phys_end] = m_b.unwrap_or(0.0) + free_item;
                            line.cross_pos
                        } else {
                            let ea = m_a.unwrap_or(0.0);
                            item.used_margin[cross_phys_start] = ea;
                            item.used_margin[cross_phys_end] = free_item;
                            line.cross_pos + ea
                        }
                    } else if m_b.is_none() {
                        item.used_margin[cross_phys_end] = 0.0;
                        item.used_margin[cross_phys_start] = m_a.unwrap_or(0.0) + free_item;
                        line.cross_pos + line.cross_size - border_cross
                    } else {
                        let eb = m_b.unwrap_or(0.0);
                        item.used_margin[cross_phys_end] = eb;
                        item.used_margin[cross_phys_start] = free_item;
                        line.cross_pos + free_item
                    }
                } else {
                    // Step 14: align-self / align-items.
                    let ma = item.used_margin[cross_phys_start];
                    let mb = item.used_margin[cross_phys_end];
                    let place_start = || line.cross_pos + ma;
                    let place_end = || line.cross_pos + line.cross_size - mb - border_cross;
                    let place_flex_start = || {
                        if !cross_reversed {
                            place_start()
                        } else {
                            place_end()
                        }
                    };
                    let place_flex_end = || {
                        if !cross_reversed {
                            place_end()
                        } else {
                            place_start()
                        }
                    };
                    match item.align {
                        AlignItems::FlexStart
                        | AlignItems::Stretch
                        | AlignItems::Normal
                        | AlignItems::Auto => place_flex_start(),
                        AlignItems::FlexEnd => place_flex_end(),
                        AlignItems::Center => line.cross_pos + ma + free_item / 2.0,
                        AlignItems::Start => {
                            if is_row || !rtl {
                                place_start()
                            } else {
                                place_end()
                            }
                        }
                        AlignItems::End => {
                            if is_row || !rtl {
                                place_end()
                            } else {
                                place_start()
                            }
                        }
                        AlignItems::SelfStart => {
                            let item_rtl = self.is_rtl(item.id);
                            if is_row || !item_rtl {
                                place_start()
                            } else {
                                place_end()
                            }
                        }
                        AlignItems::SelfEnd => {
                            let item_rtl = self.is_rtl(item.id);
                            if is_row || !item_rtl {
                                place_end()
                            } else {
                                place_start()
                            }
                        }
                        AlignItems::Baseline => {
                            if is_row {
                                let bl = self.item_baseline_from_border_top(item, false);
                                if !cross_reversed {
                                    line.cross_pos + line.max_ascent - bl
                                } else {
                                    let group_h = line.max_ascent + line.max_descent;
                                    let group_top = line.cross_pos + (line.cross_size - group_h);
                                    group_top + line.max_ascent - bl
                                }
                            } else {
                                place_flex_start()
                            }
                        }
                        AlignItems::LastBaseline => {
                            if is_row {
                                let bl = self.item_baseline_from_border_top(item, true);
                                let group_h = line.max_last_ascent + line.max_last_descent;
                                if !cross_reversed {
                                    let group_top = line.cross_pos + (line.cross_size - group_h);
                                    group_top + line.max_last_ascent - bl
                                } else {
                                    line.cross_pos + line.max_last_ascent - bl
                                }
                            } else {
                                place_flex_end()
                            }
                        }
                    }
                };
                if is_row {
                    item.phys_y = phys_pos;
                } else {
                    item.phys_x = phys_pos;
                }
            }
        }

        // ----- Commit item positions & apply relative positioning -----
        let final_content_h = if is_row {
            container_cross_size
        } else {
            container_main_size
        };
        let final_content_h = fin(final_content_h).max(0.0);
        let rel_cb = Cb {
            w: content_w,
            h: definite_h,
            bx: 0.0,
            by: 0.0,
            px: inset_l,
            py: inset_t,
            rtl,
        };
        for item in &items {
            {
                let b = &mut self.t.boxes[item.id as usize];
                b.x = fin(inset_l + item.phys_x);
                b.y = fin(inset_t + item.phys_y);
                b.margin = item.used_margin.map(fin);
                b.flags |= flag::PLACED;
            }
            self.relative_offset(item.id, &rel_cb);
        }

        // ----- Flex container baselines (CSS Flexbox §9) -----
        let (first_bl, last_bl) = self.compute_flex_container_baselines(
            &items,
            &lines,
            is_row,
            cross_reversed,
        );
        {
            let b = &mut self.t.boxes[id as usize];
            b.first_baseline = first_bl;
            b.last_baseline = last_bl;
        }

        // ----- Out-of-flow positioned children static position (Flexbox §4.1) -----
        if self.probe_depth == 0 {
            self.note_flex_abs_children(
                id,
                &abs_children,
                inset_l,
                inset_t,
                content_w,
                final_content_h,
                is_row,
                is_dir_rev,
                main_reversed,
                cross_reversed,
                rtl,
                justify_content,
                align_items,
            );
        }

        final_content_h
    }

    /// Computes flex base size, automatic/explicit min-main, max-main,
    /// hypothetical main size, and cross-size constraints for one item (§9.2, §4.5).
    #[allow(clippy::too_many_arguments)]
    fn compute_flex_item_base_and_limits(
        &mut self,
        item: &mut FlexItem,
        is_row: bool,
        is_single_line: bool,
        container_content_w: f32,
        container_definite_h: Option<f32>,
        container_definite_main: Option<f32>,
        container_definite_cross: Option<f32>,
    ) {
        let (
            border_box,
            basis,
            main_prop,
            min_main_prop,
            max_main_prop,
            cross_prop,
            min_cross_prop,
            max_cross_prop,
            is_scroll_main,
            style_ratio,
        ) = {
            let style = self.t.style(item.id);
            let bb = style.size.box_sizing == BoxSizing::BorderBox;
            if is_row {
                (
                    bb,
                    style.flex.basis.clone(),
                    style.size.width.clone(),
                    style.size.min_width.clone(),
                    style.size.max_width.clone(),
                    style.size.height.clone(),
                    style.size.min_height.clone(),
                    style.size.max_height.clone(),
                    !matches!(style.layout.overflow_x, Overflow::Visible | Overflow::Clip),
                    style.size.aspect_ratio,
                )
            } else {
                (
                    bb,
                    style.flex.basis.clone(),
                    style.size.height.clone(),
                    style.size.min_height.clone(),
                    style.size.max_height.clone(),
                    style.size.width.clone(),
                    style.size.min_width.clone(),
                    style.size.max_width.clone(),
                    !matches!(style.layout.overflow_y, Overflow::Visible | Overflow::Clip),
                    style.size.aspect_ratio,
                )
            }
        };

        // A table is laid out in its wrapper box, which has no padding or
        // border of its own: a content-box size of the table leaves out
        // the table box's padding and border, so they are added here.
        let is_table = item.kind == Kind::TableWrapper;
        // A table in another writing mode is measured as a whole: its
        // least size is its content's, with nothing to add.
        let turned_table = is_table && self.is_boundary(item.id);
        let [table_h_inset, table_v_inset] = if is_table && !border_box && !turned_table {
            self.table_box_insets(item.id)
        } else {
            [0.0, 0.0]
        };
        // Its captions are in the wrapper too: a `height` or a column's
        // flex basis is the table box's, the captions come on top.
        let (table_least_w, captions) = if turned_table {
            (self.turned_table_least(item.id), 0.0)
        } else if is_table {
            let least = self.table_min_width(item.id);
            let width = if is_row {
                self.content_intrinsic(item.id)[1]
            } else {
                (container_content_w - item.cross_extra).max(least)
            };
            (least, self.captions_height(item.id, width))
        } else {
            (0.0, 0.0)
        };
        let table_v_inset = table_v_inset + captions;
        let (table_main, table_cross) = if is_row {
            (table_h_inset, table_v_inset)
        } else {
            (table_v_inset, table_h_inset)
        };

        // Cross-size constraints.
        let spec_cross = self
            .size_value(&cross_prop, container_definite_cross, border_box, item.cross_inset)
            .map(|v| v + table_cross);
        let min_cross = self
            .size_value(
                &min_cross_prop,
                container_definite_cross,
                border_box,
                item.cross_inset,
            )
            .map_or(0.0, |v| v + table_cross);
        let mut max_cross = self
            .max_value(&max_cross_prop, container_definite_cross, border_box, item.cross_inset)
            .map(|v| v + table_cross);
        // A table in a column is never narrower than its columns allow.
        let min_cross = if is_table && !is_row {
            max_cross = max_cross.map(|m| m.max(table_least_w));
            min_cross.max(table_least_w)
        } else {
            min_cross
        };

        let (cross_auto_a, cross_auto_b) = if is_row {
            (
                item.edges.margin[TOP].is_none(),
                item.edges.margin[BOTTOM].is_none(),
            )
        } else {
            (
                item.edges.margin[LEFT].is_none(),
                item.edges.margin[RIGHT].is_none(),
            )
        };
        let wants_stretch = matches!(
            item.align,
            AlignItems::Stretch | AlignItems::Normal | AlignItems::Auto
        ) && spec_cross.is_none()
            && !cross_auto_a
            && !cross_auto_b;

        item.spec_cross = spec_cross;
        item.min_cross = min_cross;
        item.max_cross = max_cross;
        item.wants_stretch = wants_stretch;

        // Definite cross size (including §9.8 single-line stretched items).
        let definite_cross = if let Some(sc) = spec_cross {
            Some(Self::clamp(sc, min_cross, max_cross))
        } else if wants_stretch && is_single_line {
            container_definite_cross
                .map(|cc| Self::clamp((cc - item.cross_extra).max(0.0), min_cross, max_cross))
        } else {
            None
        };

        // Aspect ratio (width / height) if replaced or `aspect-ratio` is set.
        let ratio = if item.kind == Kind::Replaced {
            self.intrinsic_size(item.id)
                .ratio
                .filter(|r| r.is_finite() && *r > 0.0)
        } else {
            style_ratio.ratio.filter(|r| r.is_finite() && *r > 0.0)
        };

        // Main-axis specified & max sizes.
        let spec_main = self
            .size_value(&main_prop, container_definite_main, border_box, item.main_inset)
            .map(|v| v + table_main);
        let mut max_main = self
            .max_value(&max_main_prop, container_definite_main, border_box, item.main_inset)
            .map(|v| v + table_main);
        item.max_main = max_main;

        // Effective used flex-basis (§9.2 step 3).
        let used_basis_size: Option<&Size> = match &basis {
            FlexBasis::Content => None,
            FlexBasis::Size(Size::Auto) => match &main_prop {
                Size::Auto => None,
                other => Some(other),
            },
            FlexBasis::Size(other) => Some(other),
        };

        // Cross measurement width for column content probing (computed lazily).
        let mut probed_column_h: Option<f32> = None;
        let mut measure_column_h = |this: &mut Self| -> f32 {
            if let Some(h) = probed_column_h {
                return h;
            }
            let measure_w = definite_cross.unwrap_or_else(|| {
                let avail = (container_content_w - item.cross_extra).max(0.0);
                Self::clamp(this.shrink_to_fit(item.id, avail), min_cross, max_cross)
            });
            let h = this
                .probe_item_measure(
                    item.id,
                    item.kind,
                    &item.edges,
                    measure_w,
                    None,
                    container_content_w,
                    container_definite_h,
                )
                .content_h;
            probed_column_h = Some(h);
            h
        };

        // Compute `flex_base_size` (§9.2 step 3A-E).
        let mut basis_definite = false;
        let flex_base_size = if let Some(ub) = used_basis_size
            && let Some(definite_b) =
                self.size_value(ub, container_definite_main, border_box, item.main_inset)
        {
            // Case A: definite used flex basis.
            basis_definite = true;
            definite_b + table_main
        } else if let Some(r) = ratio
            && let Some(dc) = definite_cross
        {
            // Case B: intrinsic aspect ratio + definite cross size.
            if is_row { dc * r } else { dc / r }
        } else if let Some(ub) = used_basis_size
            && matches!(ub, Size::MinContent | Size::MaxContent | Size::FitContent)
        {
            // Case C: explicit intrinsic sizing keyword in flex-basis.
            if is_row {
                let [cmin, cmax] = self.content_intrinsic(item.id);
                match ub {
                    Size::MinContent => cmin,
                    Size::MaxContent => cmax,
                    _ => {
                        let avail = container_definite_main
                            .map_or(cmax, |m| (m - item.main_extra).max(0.0));
                        cmin.max(avail).min(cmax)
                    }
                }
            } else {
                measure_column_h(self)
            }
        } else {
            // Case E: `content` (or percentage against indefinite main size) → max-content.
            if item.kind == Kind::Replaced {
                // The max-content size of a replaced element honours the
                // cross-size limits through its ratio (CSS Sizing 4 §5.1).
                let natural = self.replaced_natural_main(item.id, is_row);
                match ratio {
                    Some(r) => {
                        let transfer = |v: f32| if is_row { v * r } else { v / r };
                        Self::clamp(natural, transfer(min_cross), max_cross.map(transfer))
                    }
                    None => natural,
                }
            } else if is_row {
                self.content_intrinsic(item.id)[1]
            } else {
                measure_column_h(self)
            }
        };

        item.flex_base_size = fin(flex_base_size).max(0.0);
        item.main_is_definite =
            spec_main.is_some() || (basis_definite && container_definite_main.is_some());

        // Compute `min_main` (explicit or automatic minimum size per CSS Flexbox §4.5).
        let min_main = match &min_main_prop {
            Size::Auto => {
                if is_scroll_main {
                    0.0
                } else {
                    let mut content_suggestion = if item.kind == Kind::Replaced {
                        self.replaced_natural_main(item.id, is_row)
                    } else if is_row {
                        self.content_intrinsic(item.id)[0]
                    } else {
                        measure_column_h(self)
                    };
                    if let Some(r) = ratio {
                        let t_min = if is_row {
                            min_cross * r
                        } else {
                            min_cross / r
                        };
                        let t_max = max_cross.map(|mc| if is_row { mc * r } else { mc / r });
                        content_suggestion = Self::clamp(content_suggestion, t_min, t_max);
                    }
                    if let Some(mm) = max_main {
                        content_suggestion = content_suggestion.min(mm);
                    }
                    // Only a replaced item has a transferred size
                    // suggestion (§4.5); others keep their min-content.
                    let transferred_suggestion = if spec_main.is_none()
                        && item.kind == Kind::Replaced
                    {
                        ratio.and_then(|r| {
                            definite_cross.map(|dc| if is_row { dc * r } else { dc / r })
                        })
                    } else {
                        None
                    };
                    let mut auto_min = match spec_main.or(transferred_suggestion) {
                        Some(s) => s.min(content_suggestion),
                        None => content_suggestion,
                    };
                    if let Some(mm) = max_main {
                        auto_min = auto_min.min(mm);
                    }
                    auto_min.max(0.0)
                }
            }
            Size::MinContent => {
                if is_row {
                    self.content_intrinsic(item.id)[0]
                } else {
                    measure_column_h(self)
                }
            }
            Size::MaxContent => {
                if is_row {
                    self.content_intrinsic(item.id)[1]
                } else {
                    measure_column_h(self)
                }
            }
            Size::FitContent => {
                if is_row {
                    let [cmin, cmax] = self.content_intrinsic(item.id);
                    let avail = container_definite_main
                        .map_or(cmax, |m| (m - item.main_extra).max(0.0));
                    cmin.max(avail).min(cmax)
                } else {
                    measure_column_h(self)
                }
            }
            other => self
                .size_value(other, container_definite_main, border_box, item.main_inset)
                .map_or(0.0, |v| v + table_main),
        };
        // A table is never narrower than its min-content width, nor shorter
        // than its rows: that is its least main size whatever `min-width`,
        // `max-width` or flexing say (CSS Tables 3, as browsers do it).
        let min_main = if is_table {
            // In a column, its `min-height` is the table's own business
            // (applied when it is laid out), not a flexing limit.
            // Its automatic minimum is that least size.
            let (least, min_main) = if is_row {
                (table_least_w, if min_main_prop.is_auto() { 0.0 } else { min_main })
            } else {
                (measure_column_h(self), 0.0)
            };
            max_main = max_main.map(|m| m.max(least));
            item.max_main = max_main;
            min_main.max(least)
        } else {
            min_main
        };
        item.min_main = fin(min_main).max(0.0);
        item.hypothetical_main_size =
            fin(Self::clamp(item.flex_base_size, item.min_main, item.max_main)).max(0.0);
    }

    /// A non-replaced item with a preferred aspect ratio: the ratio,
    /// whether it is of the border box, and whether its minimum height is
    /// automatic (contents can make it taller).
    fn ratio_item(&self, id: BoxId, kind: Kind) -> Option<(f32, bool, bool)> {
        if kind == Kind::Replaced {
            return None;
        }
        let style = self.t.style(id);
        let r = style.size.aspect_ratio.ratio.filter(|r| r.is_finite() && *r > 0.0)?;
        let bb = style.size.box_sizing == BoxSizing::BorderBox && !style.size.aspect_ratio.auto;
        let min_auto = style.size.min_height.is_auto()
            && matches!(style.layout.overflow_y, Overflow::Visible | Overflow::Clip);
        Some((r, bb, min_auto))
    }

    fn replaced_natural_main(&self, id: BoxId, is_row: bool) -> f32 {
        let intr = self.intrinsic_size(id);
        let ratio = intr.ratio.filter(|r| r.is_finite() && *r > 0.0);
        if is_row {
            match (intr.width, intr.height, ratio) {
                (Some(w), _, _) => fin(w).max(0.0),
                (None, Some(h), Some(r)) => fin(h * r).max(0.0),
                _ => 300.0,
            }
        } else {
            match (intr.width, intr.height, ratio) {
                (_, Some(h), _) => fin(h).max(0.0),
                (Some(w), None, Some(r)) => fin(w / r).max(0.0),
                (None, None, Some(r)) => fin(300.0 / r).max(0.0),
                _ => 150.0,
            }
        }
    }

    fn replaced_cross_for_main(
        &self,
        id: BoxId,
        is_row: bool,
        used_main: f32,
        min_cross: f32,
        max_cross: Option<f32>,
    ) -> f32 {
        let intr = self.intrinsic_size(id);
        let ratio = intr.ratio.filter(|r| r.is_finite() && *r > 0.0);
        let cross = if let Some(r) = ratio {
            if is_row { used_main / r } else { used_main * r }
        } else if is_row {
            intr.height.unwrap_or(150.0)
        } else {
            intr.width.unwrap_or(300.0)
        };
        Self::clamp(fin(cross).max(0.0), min_cross, max_cross)
    }

    fn item_baseline_from_border_top(&self, item: &FlexItem, last: bool) -> f32 {
        let raw = if last {
            item.last_baseline
        } else {
            item.first_baseline
        };
        if !raw.is_nan() {
            // For a block flex item that clips overflow, CSS Align 3 synthesizes
            // the baseline at the margin-box bottom edge.
            if item.kind == Kind::Block {
                let s = self.t.style(item.id);
                let clips = s.layout.overflow_x != Overflow::Visible
                    || s.layout.overflow_y != Overflow::Visible;
                if clips {
                    return item.used_cross_size + item.cross_inset + item.edges.m(BOTTOM);
                }
            }
            raw
        } else if self.central_context(self.t.boxes[item.id as usize].parent) {
            (item.used_cross_size + item.cross_inset) / 2.0
        } else {
            // Synthesized baseline: bottom of the margin box (measured from
            // border-box top, that is border_h + margin_bottom).
            item.used_cross_size + item.cross_inset + item.edges.m(BOTTOM)
        }
    }

    fn compute_line_baselines(&self, line: &mut FlexLine, items: &[FlexItem]) {
        for item in &items[line.start..line.end] {
            if item.edges.margin[TOP].is_none() || item.edges.margin[BOTTOM].is_none() {
                continue;
            }
            let outer_h = item.hypothetical_cross_size + item.cross_extra;
            match item.align {
                AlignItems::Baseline => {
                    let bl = if !item.first_baseline.is_nan() {
                        let clips = item.kind == Kind::Block && {
                            let s = self.t.style(item.id);
                            s.layout.overflow_x != Overflow::Visible
                                || s.layout.overflow_y != Overflow::Visible
                        };
                        if clips {
                            outer_h
                        } else {
                            item.edges.m(TOP) + item.first_baseline
                        }
                    } else {
                        outer_h
                    };
                    let desc = outer_h - bl;
                    if !line.has_baseline {
                        line.max_ascent = bl;
                        line.max_descent = desc;
                        line.has_baseline = true;
                    } else {
                        line.max_ascent = line.max_ascent.max(bl);
                        line.max_descent = line.max_descent.max(desc);
                    }
                }
                AlignItems::LastBaseline => {
                    let bl = if !item.last_baseline.is_nan() {
                        let clips = item.kind == Kind::Block && {
                            let s = self.t.style(item.id);
                            s.layout.overflow_x != Overflow::Visible
                                || s.layout.overflow_y != Overflow::Visible
                        };
                        if clips {
                            outer_h
                        } else {
                            item.edges.m(TOP) + item.last_baseline
                        }
                    } else {
                        outer_h
                    };
                    let desc = outer_h - bl;
                    if !line.has_last_baseline {
                        line.max_last_ascent = bl;
                        line.max_last_descent = desc;
                        line.has_last_baseline = true;
                    } else {
                        line.max_last_ascent = line.max_last_ascent.max(bl);
                        line.max_last_descent = line.max_last_descent.max(desc);
                    }
                }
                _ => {}
            }
        }
    }

    fn compute_flex_container_baselines(
        &self,
        items: &[FlexItem],
        lines: &[FlexLine],
        is_row: bool,
        cross_reversed: bool,
    ) -> (f32, f32) {
        if items.is_empty() || lines.is_empty() {
            return (f32::NAN, f32::NAN);
        }
        let central = items
            .first()
            .is_some_and(|item| self.central_context(self.t.boxes[item.id as usize].parent));
        let item_bl = |item: &FlexItem, last: bool| -> f32 {
            let b = &self.t.boxes[item.id as usize];
            let raw = if last {
                b.last_baseline
            } else {
                b.first_baseline
            };
            if !raw.is_nan() {
                if item.kind == Kind::Block {
                    let s = self.t.style(item.id);
                    let clips = s.layout.overflow_x != Overflow::Visible
                        || s.layout.overflow_y != Overflow::Visible;
                    if clips {
                        return b.y + b.h + b.margin[BOTTOM];
                    }
                }
                b.y + raw
            } else if central {
                // A central baseline is synthesized halfway across the box.
                b.y + b.h / 2.0
            } else {
                b.y + b.h + b.margin[BOTTOM]
            }
        };

        let first = if is_row {
            let start_line = if !cross_reversed {
                &lines[0]
            } else {
                &lines[lines.len() - 1]
            };
            let bl_item = items[start_line.start..start_line.end].iter().find(|it| {
                it.align == AlignItems::Baseline
                    && it.edges.margin[TOP].is_some()
                    && it.edges.margin[BOTTOM].is_some()
            });
            match bl_item.or_else(|| items.get(start_line.start)) {
                Some(it) => item_bl(it, false),
                None => f32::NAN,
            }
        } else {
            item_bl(&items[0], false)
        };

        let last = if is_row {
            let end_line = if !cross_reversed {
                &lines[lines.len() - 1]
            } else {
                &lines[0]
            };
            let bl_item = items[end_line.start..end_line.end].iter().rev().find(|it| {
                it.align == AlignItems::LastBaseline
                    && it.edges.margin[TOP].is_some()
                    && it.edges.margin[BOTTOM].is_some()
            });
            match bl_item.or_else(|| {
                end_line
                    .end
                    .checked_sub(1)
                    .and_then(|idx| items.get(idx))
            }) {
                Some(it) => item_bl(it, true),
                None => f32::NAN,
            }
        } else {
            item_bl(&items[items.len() - 1], true)
        };

        (first, last)
    }

    #[allow(clippy::too_many_arguments)]
    fn note_flex_abs_children(
        &mut self,
        container_id: BoxId,
        abs_children: &[BoxId],
        inset_l: f32,
        inset_t: f32,
        cw: f32,
        ch: f32,
        is_row: bool,
        is_dir_rev: bool,
        main_reversed: bool,
        cross_reversed: bool,
        rtl: bool,
        justify_content: JustifyContent,
        align_items: AlignItems,
    ) {
        if abs_children.is_empty() {
            return;
        }
        // Main-axis alignment for a hypothetical sole item (0 = phys start,
        // 1 = center, 2 = phys end).
        let main_pack = canonical_justify(justify_content, is_row, is_dir_rev, main_reversed);
        let main_phys: u8 = match main_pack {
            PackAlign::Center | PackAlign::SpaceAround | PackAlign::SpaceEvenly => 1,
            PackAlign::End => {
                if main_reversed {
                    0
                } else {
                    2
                }
            }
            PackAlign::Start | PackAlign::SpaceBetween => {
                if main_reversed {
                    2
                } else {
                    0
                }
            }
        };

        for &abs_id in abs_children {
            let (align_self, item_rtl) = {
                let s = self.t.style(abs_id);
                (s.flex.align_self, s.text.direction == Direction::Rtl)
            };
            let eff_align = match align_self {
                AlignItems::Auto => align_items,
                other => other,
            };
            let cross_phys: u8 = match eff_align {
                AlignItems::Center => 1,
                AlignItems::FlexEnd | AlignItems::LastBaseline => {
                    if cross_reversed {
                        0
                    } else {
                        2
                    }
                }
                AlignItems::FlexStart
                | AlignItems::Stretch
                | AlignItems::Normal
                | AlignItems::Auto
                | AlignItems::Baseline => {
                    if cross_reversed {
                        2
                    } else {
                        0
                    }
                }
                AlignItems::Start => {
                    if is_row || !rtl {
                        0
                    } else {
                        2
                    }
                }
                AlignItems::End => {
                    if is_row || !rtl {
                        2
                    } else {
                        0
                    }
                }
                AlignItems::SelfStart => {
                    if is_row || !item_rtl {
                        0
                    } else {
                        2
                    }
                }
                AlignItems::SelfEnd => {
                    if is_row || !item_rtl {
                        2
                    } else {
                        0
                    }
                }
            };
            let (horiz, vert) = if is_row {
                (main_phys, cross_phys)
            } else {
                (cross_phys, main_phys)
            };
            self.note_abs_flex(
                abs_id,
                container_id,
                inset_l,
                inset_t,
                FlexStaticAlign {
                    horiz,
                    vert,
                    cw,
                    ch,
                },
            );
        }
    }

    /// Memoized probe-only measurement of a flex item's content height and
    /// baselines at `(content_w, definite_h)`. Restores all layout arenas
    /// (`lines`, `frags`, `pending_abs`, `tables.edges`, `text`, `advances`)
    /// so no duplicate fragments or pending abspos entries are emitted.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn probe_item_measure(
        &mut self,
        id: BoxId,
        kind: Kind,
        edges: &Edges,
        content_w: f32,
        definite_h: Option<f32>,
        cb_w: f32,
        cb_h: Option<f32>,
    ) -> FlexMeasure {
        let content_w = fin(content_w).max(0.0);
        let key = (
            id,
            content_w.to_bits(),
            definite_h.map_or(u32::MAX, |h| fin(h).max(0.0).to_bits()),
        );
        if let Some(&cached) = self.flex_cache.get(&key) {
            return cached;
        }

        let lines_len = self.lines.len();
        let frags_len = self.frags.len();
        let abs_len = self.pending_abs.len();
        let edges_len = self.tables.edges.len();
        let text_len = self.t.text.len();
        let adv_len = self.t.advances.len();
        let joins_len = self.t.joins.len();

        self.probe_depth = self.probe_depth.saturating_add(1);
        let measure = match kind {
            Kind::Replaced => {
                let h = self.replaced_cross_for_main(id, true, content_w, 0.0, None);
                FlexMeasure {
                    content_h: h,
                    first_baseline: f32::NAN,
                    last_baseline: f32::NAN,
                }
            }
            Kind::TableWrapper => {
                // The height of its rows and captions, without its own
                // `height` and `min-height`, which flex layout applies.
                self.tables.fill = Some((id, 0.0));
                let h = self.table_layout(id, content_w, cb_w, definite_h.or(cb_h));
                self.tables.fill = None;
                let b = &self.t.boxes[id as usize];
                FlexMeasure {
                    content_h: h,
                    first_baseline: b.first_baseline,
                    last_baseline: b.last_baseline,
                }
            }
            Kind::Flex => {
                {
                    let b = &mut self.t.boxes[id as usize];
                    b.pad = edges.pad;
                    b.bor = edges.bor;
                    b.w = fin(content_w + edges.h_inset()).max(0.0);
                }
                let h = self.flex_contents(id, content_w, definite_h, 0.0, None);
                let b = &self.t.boxes[id as usize];
                FlexMeasure {
                    content_h: h,
                    first_baseline: b.first_baseline,
                    last_baseline: b.last_baseline,
                }
            }
            Kind::Grid => {
                {
                    let b = &mut self.t.boxes[id as usize];
                    b.pad = edges.pad;
                    b.bor = edges.bor;
                    b.w = fin(content_w + edges.h_inset()).max(0.0);
                }
                let h = self.grid_contents(id, content_w, definite_h, 0.0, None);
                let b = &self.t.boxes[id as usize];
                FlexMeasure {
                    content_h: h,
                    first_baseline: b.first_baseline,
                    last_baseline: b.last_baseline,
                }
            }
            _ => {
                {
                    let b = &mut self.t.boxes[id as usize];
                    b.pad = edges.pad;
                    b.bor = edges.bor;
                    b.w = fin(content_w + edges.h_inset()).max(0.0);
                }
                let auto_h = self.bfc_contents(id, content_w, definite_h);
                let used_h = definite_h.unwrap_or(auto_h);
                self.finish_block(id, used_h + edges.v_inset());
                let b = &self.t.boxes[id as usize];
                FlexMeasure {
                    content_h: auto_h,
                    first_baseline: b.first_baseline,
                    last_baseline: b.last_baseline,
                }
            }
        };
        self.probe_depth = self.probe_depth.saturating_sub(1);

        self.lines.truncate(lines_len);
        self.frags.truncate(frags_len);
        self.pending_abs.truncate(abs_len);
        self.tables.edges.truncate(edges_len);
        self.t.text.truncate(text_len);
        self.t.advances.truncate(adv_len);
        self.t.joins.truncate(joins_len);

        if self.flex_cache.len() < MAX_FLEX_CACHE {
            self.flex_cache.insert(key, measure);
        }
        measure
    }

    /// Performs the final layout of a flex item's contents at `(content_w,
    /// final_content_h)` and drains its own positioned children.
    #[allow(clippy::too_many_arguments)]
    fn layout_flex_item(
        &mut self,
        id: BoxId,
        kind: Kind,
        edges: &Edges,
        content_w: f32,
        final_content_h: Option<f32>,
        definite_h: Option<f32>,
        min_h_clamp: f32,
        max_h_clamp: Option<f32>,
        cb_w: f32,
    ) -> FlexMeasure {
        let content_w = fin(content_w).max(0.0);
        let mark = self.pending_abs.len();
        {
            let b = &mut self.t.boxes[id as usize];
            b.pad = edges.pad;
            b.bor = edges.bor;
            b.w = fin(content_w + edges.h_inset()).max(0.0);
        }

        let measure = match kind {
            Kind::Replaced => {
                let h = final_content_h.unwrap_or_else(|| {
                    self.replaced_cross_for_main(id, true, content_w, min_h_clamp, max_h_clamp)
                });
                let b = &mut self.t.boxes[id as usize];
                b.h = fin(h + edges.v_inset()).max(0.0);
                b.first_baseline = f32::NAN;
                b.last_baseline = f32::NAN;
                FlexMeasure {
                    content_h: h,
                    first_baseline: f32::NAN,
                    last_baseline: f32::NAN,
                }
            }
            Kind::TableWrapper => {
                if let Some(fh) = final_content_h {
                    self.tables.fill = Some((id, fh));
                }
                let th = self.table_layout(id, content_w, cb_w, definite_h);
                self.tables.fill = None;
                let h = final_content_h.map_or(th, |fh| fh.max(th));
                let b = &mut self.t.boxes[id as usize];
                b.w = content_w;
                b.h = fin(h).max(0.0);
                FlexMeasure {
                    content_h: h,
                    first_baseline: b.first_baseline,
                    last_baseline: b.last_baseline,
                }
            }
            Kind::Flex => {
                let (min_h, max_h) = if let Some(fh) = final_content_h
                    && definite_h.is_some()
                {
                    (fh, Some(fh))
                } else {
                    (min_h_clamp, max_h_clamp)
                };
                let computed_h = self.flex_contents(id, content_w, definite_h, min_h, max_h);
                let used_h = final_content_h.unwrap_or(computed_h);
                let b = &mut self.t.boxes[id as usize];
                b.h = fin(used_h + edges.v_inset()).max(0.0);
                FlexMeasure {
                    content_h: used_h,
                    first_baseline: b.first_baseline,
                    last_baseline: b.last_baseline,
                }
            }
            Kind::Grid => {
                let (min_h, max_h) = if let Some(fh) = final_content_h
                    && definite_h.is_some()
                {
                    (fh, Some(fh))
                } else {
                    (min_h_clamp, max_h_clamp)
                };
                let computed_h = self.grid_contents(id, content_w, definite_h, min_h, max_h);
                let used_h = final_content_h.unwrap_or(computed_h);
                let b = &mut self.t.boxes[id as usize];
                b.h = fin(used_h + edges.v_inset()).max(0.0);
                FlexMeasure {
                    content_h: used_h,
                    first_baseline: b.first_baseline,
                    last_baseline: b.last_baseline,
                }
            }
            _ => {
                let auto_h = self.bfc_contents(id, content_w, definite_h);
                let used_h = final_content_h
                    .unwrap_or_else(|| Self::clamp(auto_h, min_h_clamp, max_h_clamp));
                self.finish_block(id, fin(used_h + edges.v_inset()).max(0.0));
                let b = &self.t.boxes[id as usize];
                FlexMeasure {
                    content_h: used_h,
                    first_baseline: b.first_baseline,
                    last_baseline: b.last_baseline,
                }
            }
        };

        self.t.boxes[id as usize].flags |= flag::PLACED;
        if self.probe_depth == 0 {
            self.drain_abs(id, mark);
        }
        measure
    }

    /// Preferred minimum and preferred width of a flex container's content box
    /// (CSS Flexbox §9.9).
    pub(crate) fn flex_intrinsic(&mut self, id: BoxId) -> [f32; 2] {
        let (is_row, wraps, col_gap) = {
            let style = self.t.style(id);
            let dir = style.flex.direction;
            (
                matches!(dir, FlexDirection::Row | FlexDirection::RowReverse),
                style.flex.wrap != FlexWrap::Nowrap,
                resolve_gap(&style.flex.column_gap, None),
            )
        };

        let mut min_total = 0.0f32;
        let mut max_total = 0.0f32;
        let mut count = 0usize;
        // Column-wrap containers: the main size lines break at, and each
        // item's `order`, hypothetical outer main size and max-content
        // contribution.
        let column_limit = if !is_row && wraps {
            self.column_wrap_limit(id)
        } else {
            None
        };
        let row_gap = if column_limit.is_some() {
            resolve_gap(&self.t.style(id).flex.row_gap, column_limit)
        } else {
            0.0
        };
        let mut column_items: Vec<(i32, f32, f32)> = Vec::new();

        let mut child = self.t.boxes[id as usize].first_child;
        while child != NIL {
            let (next, flags, kind) = {
                let c = &self.t.boxes[child as usize];
                (c.next, c.flags, c.kind)
            };
            if flags & (flag::ABS | flag::FIXED | flag::DEAD) != 0
                || matches!(kind, Kind::Col | Kind::ColGroup)
            {
                child = next;
                continue;
            }
            count += 1;
            if is_row {
                let edges = self.edges(child, 0.0);
                let inset = edges.h_inset();
                let extra = inset + edges.m(LEFT) + edges.m(RIGHT);
                let (border_box, basis, width_prop, min_prop, max_prop, grow, shrink) = {
                    let s = self.t.style(child);
                    (
                        s.size.box_sizing == BoxSizing::BorderBox,
                        s.flex.basis.clone(),
                        s.size.width.clone(),
                        s.size.min_width.clone(),
                        s.size.max_width.clone(),
                        fin(s.flex.grow).max(0.0),
                        fin(s.flex.shrink).max(0.0),
                    )
                };
                let [content_min, content_max] = self.content_intrinsic(child);
                // An item with an aspect ratio and a definite height (its
                // own, or stretched in a container of definite height)
                // contributes the width the ratio gives (CSS Sizing 4 §5.1).
                let ratio = if kind == Kind::Replaced {
                    self.intrinsic_size(child).ratio
                } else {
                    self.t.style(child).size.aspect_ratio.ratio
                }
                .filter(|r| r.is_finite() && *r > 0.0);
                let (content_min, content_max) = match ratio {
                    Some(r) if width_prop.is_auto() => {
                        match self.definite_content_height(child, 0) {
                            Some(h) => {
                                let w = if border_box {
                                    ((h + edges.v_inset()) * r - inset).max(0.0)
                                } else {
                                    h * r
                                };
                                let mut w = fin(w).max(0.0);
                                if kind != Kind::Replaced {
                                    // Never below its min-content width
                                    // with an automatic minimum (§4.5).
                                    let style = self.t.style(child);
                                    if style.size.min_width.is_auto()
                                        && matches!(
                                            style.layout.overflow_x,
                                            Overflow::Visible | Overflow::Clip
                                        )
                                    {
                                        w = w.max(content_min);
                                    }
                                }
                                (w, w)
                            }
                            None => (content_min, content_max),
                        }
                    }
                    _ => (content_min, content_max),
                };
                let spec_w = self.size_value(&width_prop, None, border_box, inset);
                let min_w_explicit = self.size_value(&min_prop, None, border_box, inset);
                let max_w = self.max_value(&max_prop, None, border_box, inset);

                let basis_w = match &basis {
                    FlexBasis::Content => None,
                    FlexBasis::Size(Size::Auto) => spec_w,
                    FlexBasis::Size(other) => self.size_value(other, None, border_box, inset),
                };

                // §9.9.3: the larger of the content size and a definite
                // preferred size; at most the flex base size if the item
                // cannot grow, at least it if it cannot shrink; then the
                // item's min and max main sizes (an automatic minimum is
                // not applied here, as in browsers).
                let content_min = if kind == Kind::Replaced && self.compressible_replaced(child) {
                    0.0
                } else {
                    content_min
                };
                // Browsers clamp by the flex base size only when it is a
                // definite flex basis.
                let contribution = |content: f32| {
                    let mut size = match spec_w {
                        Some(sw) => content.max(sw),
                        None => content,
                    };
                    if let Some(flex_base) = basis_w {
                        if grow == 0.0 {
                            size = size.min(flex_base);
                        }
                        if shrink == 0.0 {
                            size = size.max(flex_base);
                        }
                    }
                    Self::clamp(size, min_w_explicit.unwrap_or(0.0), max_w)
                };
                let item_min_inner = contribution(content_min);
                let item_max_inner = contribution(content_max).max(item_min_inner);
                // Negative margins may take the outer size below zero (§9.9.1).
                let item_min = fin(item_min_inner + extra);
                let item_max = fin(item_max_inner + extra).max(item_min);
                if wraps {
                    min_total = min_total.max(item_min);
                } else {
                    min_total += item_min;
                }
                max_total += item_max;
            } else {
                let [item_min, item_max] = self.outer_intrinsic(child);
                min_total = min_total.max(item_min);
                max_total = max_total.max(item_max);
                if column_limit.is_some() {
                    let order = self.t.style(child).flex.order;
                    let main = self.column_wrap_hypothetical_main(child, item_max);
                    column_items.push((order, main, item_max));
                }
            }
            child = next;
        }

        // A column-wrap container whose height is known breaks its items
        // into columns as layout will (§9.3), so its max-content width is
        // the sum of the widest item of each column (§9.9.1, as browsers
        // do it).
        if let Some(limit) = column_limit
            && !column_items.is_empty()
        {
            column_items.sort_by_key(|entry| entry.0);
            let (mut line_main, mut line_cross, mut sum, mut lines) = (0.0f32, 0.0f32, 0.0f32, 0u32);
            for (index, &(_, main, cross)) in column_items.iter().enumerate() {
                if index > 0 && line_main + row_gap + main > limit + WRAP_EPSILON {
                    sum += line_cross;
                    lines += 1;
                    line_main = main;
                    line_cross = cross;
                } else {
                    line_main += if index > 0 { row_gap + main } else { main };
                    line_cross = line_cross.max(cross);
                }
            }
            sum += line_cross;
            let gaps = col_gap * lines as f32;
            max_total = fin(sum + gaps).max(min_total);
        }

        if is_row && count > 1 {
            let gaps = col_gap * (count - 1) as f32;
            if !wraps {
                min_total += gaps;
            }
            max_total += gaps;
        }
        [fin(min_total).max(0.0), fin(max_total).max(0.0)]
    }
}

impl Layout<'_> {
    /// The content-box height a column-wrap flex container breaks its
    /// lines at while its width is being found: its definite `height`, or
    /// else its `max-height` (§9.3 step 5).
    fn column_wrap_limit(&mut self, id: BoxId) -> Option<f32> {
        let edges = self.edges(id, 0.0);
        let cb_h = self.definite_ancestor_height(id);
        let (height, min, max) = self.heights(id, cb_h, edges.v_inset());
        match height {
            Some(h) => Some(Self::clamp(h, min, max)),
            None => max.map(|m| m.max(min)),
        }
    }

    /// An item's outer hypothetical main size in a column flex container
    /// whose width is being found: its flex base size with the item at its
    /// max-content width (`outer_max` is its outer max-content
    /// contribution), clamped by its main-size limits (§9.2 step 3).
    fn column_wrap_hypothetical_main(&mut self, child: BoxId, outer_max: f32) -> f32 {
        let edges = self.edges(child, 0.0);
        let kind = self.t.boxes[child as usize].kind;
        let v_inset = edges.v_inset();
        let v_extra = v_inset + edges.m(TOP) + edges.m(BOTTOM);
        let h_extra = edges.h_inset() + edges.m(LEFT) + edges.m(RIGHT);
        let (basis, height, ratio, scroll) = {
            let style = self.t.style(child);
            (
                style.flex.basis.clone(),
                style.size.height.clone(),
                style.size.aspect_ratio.ratio.filter(|r| r.is_finite() && *r > 0.0),
                !matches!(style.layout.overflow_y, Overflow::Visible | Overflow::Clip),
            )
        };
        let (spec_h, min_h, max_h) = self.heights(child, None, v_inset);
        let width = (outer_max - h_extra).max(0.0);
        let border_box = self.t.style(child).size.box_sizing == BoxSizing::BorderBox;
        let basis_size = match &basis {
            FlexBasis::Content => None,
            FlexBasis::Size(Size::Auto) => spec_h,
            FlexBasis::Size(other) => self.size_value(other, None, border_box, v_inset),
        };
        let mut content: Option<f32> = None;
        let mut measure = |this: &mut Self| -> f32 {
            if let Some(h) = content {
                return h;
            }
            let h = if kind == Kind::Replaced {
                this.replaced_cross_for_main(child, true, width, 0.0, None)
            } else if let Some(r) = ratio
                && height.is_auto()
            {
                width / r
            } else {
                this.probe_item_measure(child, kind, &edges, width, None, width, None)
                    .content_h
            };
            content = Some(h);
            h
        };
        let base = match basis_size {
            Some(size) => size,
            None => measure(self),
        };
        let min = if self.t.style(child).size.min_height.is_auto() && !scroll {
            let suggestion = measure(self);
            spec_h.map_or(suggestion, |s| s.min(suggestion))
        } else {
            min_h
        };
        let min = max_h.map_or(min, |m| min.min(m));
        fin(Self::clamp(base, min, max_h) + v_extra).max(0.0)
    }
}

/// CSS Flexbox Level 1 §9.7: resolves flexible lengths for one flex line in
/// `f64` precision to avoid overflow on extreme flex factors or many items.
fn resolve_flexible_lengths(items: &mut [FlexItem], container_main: f32, main_gap: f32) {
    let n = items.len();
    if n == 0 {
        return;
    }
    let container_main = f64::from(fin(container_main));
    let total_gaps = f64::from(fin(main_gap)) * (n.saturating_sub(1) as f64);

    // Step 1: determine used flex factor (grow vs shrink).
    let hyp_sum: f64 = total_gaps
        + items
            .iter()
            .map(|it| f64::from(it.hypothetical_main_size) + f64::from(it.main_extra))
            .sum::<f64>();
    let growing = hyp_sum < container_main;

    // Step 2: size inflexible items and freeze them.
    for item in items.iter_mut() {
        let factor = if growing { item.grow } else { item.shrink };
        let inflexible = factor == 0.0
            || (growing && item.flex_base_size > item.hypothetical_main_size)
            || (!growing && item.flex_base_size < item.hypothetical_main_size);
        item.frozen = inflexible;
        item.target_main_size = if inflexible {
            f64::from(item.hypothetical_main_size)
        } else {
            f64::from(item.flex_base_size)
        };
    }

    // Step 3: calculate initial free space.
    let initial_used: f64 = total_gaps
        + items
            .iter()
            .map(|it| {
                let inner = if it.frozen {
                    it.target_main_size
                } else {
                    f64::from(it.flex_base_size)
                };
                inner + f64::from(it.main_extra)
            })
            .sum::<f64>();
    let initial_free = container_main - initial_used;

    // Step 4: iterative freezing loop (at least one item freezes each pass).
    let max_iters = n.saturating_add(2);
    let mut violations: Vec<i8> = vec![0; n];
    for _ in 0..max_iters {
        // 4a. Check for unfrozen items.
        if items.iter().all(|it| it.frozen) {
            break;
        }

        // 4b. Calculate remaining free space.
        let mut used = total_gaps;
        let mut unfrozen_factors = 0.0f64;
        for item in items.iter() {
            if item.frozen {
                used += item.target_main_size + f64::from(item.main_extra);
            } else {
                used += f64::from(item.flex_base_size) + f64::from(item.main_extra);
                unfrozen_factors += f64::from(if growing { item.grow } else { item.shrink });
            }
        }
        let mut remaining = container_main - used;
        if unfrozen_factors < 1.0 {
            let scaled = initial_free * unfrozen_factors;
            if (growing && scaled < remaining) || (!growing && scaled > remaining) {
                remaining = scaled;
            }
        }

        // 4c. Distribute free space proportional to flex factors.
        if remaining.is_finite() && remaining != 0.0 {
            if growing && remaining > 0.0 {
                if unfrozen_factors > 0.0 {
                    for item in items.iter_mut() {
                        if !item.frozen {
                            let ratio = f64::from(item.grow) / unfrozen_factors;
                            item.target_main_size =
                                f64::from(item.flex_base_size) + remaining * ratio;
                        }
                    }
                }
            } else if !growing && remaining < 0.0 {
                let total_scaled: f64 = items
                    .iter()
                    .filter(|it| !it.frozen)
                    .map(|it| f64::from(it.shrink) * f64::from(it.flex_base_size))
                    .sum();
                if total_scaled > 0.0 {
                    for item in items.iter_mut() {
                        if !item.frozen {
                            let scaled = f64::from(item.shrink) * f64::from(item.flex_base_size);
                            let ratio = scaled / total_scaled;
                            item.target_main_size =
                                f64::from(item.flex_base_size) + remaining * ratio;
                        }
                    }
                } else {
                    for item in items.iter_mut() {
                        if !item.frozen {
                            item.target_main_size = f64::from(item.flex_base_size);
                        }
                    }
                }
            } else {
                for item in items.iter_mut() {
                    if !item.frozen {
                        item.target_main_size = f64::from(item.flex_base_size);
                    }
                }
            }
        } else {
            for item in items.iter_mut() {
                if !item.frozen {
                    item.target_main_size = f64::from(item.flex_base_size);
                }
            }
        }

        // 4d. Fix min/max violations.
        let mut total_violation = 0.0f64;
        for (idx, item) in items.iter_mut().enumerate() {
            violations[idx] = 0;
            if item.frozen {
                continue;
            }
            let raw = if item.target_main_size.is_finite() {
                item.target_main_size
            } else {
                f64::from(item.flex_base_size)
            };
            let min_v = f64::from(item.min_main).max(0.0);
            let mut clamped = raw;
            if let Some(max_v) = item.max_main {
                clamped = clamped.min(f64::from(max_v));
            }
            clamped = clamped.max(min_v);
            let delta = clamped - raw;
            item.target_main_size = clamped;
            total_violation += delta;
            if delta > 1.0e-6 {
                violations[idx] = 1;
            } else if delta < -1.0e-6 {
                violations[idx] = -1;
            }
        }

        // 4e. Freeze over-flexed items.
        if total_violation.abs() <= 1.0e-5 {
            for item in items.iter_mut() {
                item.frozen = true;
            }
            break;
        }
        let target_sign: i8 = if total_violation > 0.0 { 1 } else { -1 };
        let mut froze_any = false;
        for (idx, item) in items.iter_mut().enumerate() {
            if !item.frozen && violations[idx] == target_sign {
                item.frozen = true;
                froze_any = true;
            }
        }
        if !froze_any {
            for item in items.iter_mut() {
                item.frozen = true;
            }
            break;
        }
    }

    // Step 5: set each item's used main size.
    for item in items.iter_mut() {
        item.used_main_size = fin(item.target_main_size as f32).max(0.0);
    }
}

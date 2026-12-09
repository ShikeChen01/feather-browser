//! Subgrids (CSS Grid Layout Level 2 §9), a part of `grid.rs`.
//!
//! A grid item that is a grid with `grid-template-columns` or
//! `grid-template-rows: subgrid` takes the tracks it spans from its parent
//! in that axis. Its parent places it, then notes in `Layout::subgrids`
//! how many tracks it spans, the names of their lines and its own gap
//! (`flatten_subgrids`), and places the subgrid's items in them. Those
//! items then take part in the parent's track sizing as if they were its
//! own, each with the subgrid's margin, border and padding added at the
//! subgrid's edges and half the difference of the gaps between tracks
//! (`SubItem`); each edge of a subgrid also counts as an empty item there,
//! so its padding is room in its edge tracks even without items. When the
//! parent lays a subgrid out, it gives it the sizes of its tracks, the
//! parent's tracks less the subgrid's edges, with the subgrid's gaps
//! centred on the parent's (`give_subgrid_tracks`), and the subgrid
//! stretches over its area. A subgrid nested in a subgrid takes part in
//! the outer parent's sizing the same way, through its parent's list.
//! Pages without subgrids never reach any of this, and nothing is kept
//! for them.

use std::collections::HashMap;
use std::sync::Arc;

use feather_style::{Direction, Gap, GridLine, GridTemplateAreas, SubgridNames, TrackSize};

use super::{
    AxisGeometry, AxisPlacement, ExpandedAxis, ItemContrib, PackAlign, PlacedGrid, PlacedItem,
    SizingMode, pack_justify_content, resolve_gap, size_tracks,
};
use crate::layout::{Edges, Layout, fin};
use crate::tree::{BOTTOM, BoxId, Kind, LEFT, RIGHT, TOP};

/// Subgrids nested deeper than this are laid out as grids of their own.
const MAX_DEPTH: u16 = 16;

/// What a subgrid takes from its parent grid.
pub(crate) struct SubgridInfo {
    parent: BoxId,
    depth: u16,
    /// `[columns, rows]`, in the subgrid's own axes.
    axes: [Option<SubAxis>; 2],
    /// Its writing mode is orthogonal to its parent's: its columns are
    /// along the parent's rows and its rows along its columns.
    swap: bool,
}

struct SubAxis {
    /// The parent's definitions of the tracks it spans, in its order.
    tracks: Vec<TrackSize>,
    /// The parent's names of the `count + 1` lines, in the subgrid's order.
    parent_names: Vec<Vec<Arc<str>>>,
    /// The parent's gap, which `gap: normal` takes.
    parent_gap: f32,
    /// Its lines run the other way (a subgrid with the other `direction`,
    /// or a block flow the other way).
    reversed: bool,
    /// Its first track is at the far end of the parent's axis, in the
    /// parent's frame (the right for columns, the bottom for rows).
    from_end: bool,
    /// Track sizes the parent gave for laying it out.
    sizes: Option<Vec<f32>>,
}

/// An item of a subgrid that takes part in this grid's track sizing.
pub(super) struct SubItem {
    id: BoxId,
    kind: Kind,
    /// Columns of this grid it spans, and the margin the subgrids around
    /// it add; `None` when it is in a subgrid's own columns.
    cols: Option<(usize, usize, f32)>,
    rows: Option<(usize, usize, f32)>,
    /// The subgrid whose own columns it is in and the tracks there (used
    /// when `cols` is `None`).
    col_owner: (BoxId, usize, usize),
}

/// One subgrid's edges in one axis, to map its tracks into its parent's.
struct Layer {
    /// The parent's tracks it spans.
    start: usize,
    end: usize,
    reversed: bool,
    /// Margin, border and padding at its start and end.
    edge_start: f32,
    edge_end: f32,
    /// Half its gap less its parent's, at every inner line.
    gap_adjust: f32,
}

impl Layer {
    fn count(&self) -> usize {
        self.end - self.start
    }

    /// The parent's tracks of the subgrid's tracks `a..b`, and `extra`
    /// with this subgrid's edges or gaps added at both ends.
    fn map(&self, a: usize, b: usize, extra: f32) -> (usize, usize, f32) {
        let n = self.count();
        let a = a.min(n.saturating_sub(1));
        let b = b.clamp(a + 1, n.max(a + 1));
        let extra = extra
            + if a == 0 {
                self.edge_start
            } else {
                self.gap_adjust
            }
            + if b == n {
                self.edge_end
            } else {
                self.gap_adjust
            };
        if self.reversed {
            (self.end - b, self.end - a, extra)
        } else {
            (self.start + a, self.start + b, extra)
        }
    }
}

/// The explicit grid of a subgrid in a subgridded axis: `count` tracks
/// (their sizes come from the parent), its own line names and its
/// parent's on the same lines, and the lines of its own areas that fall
/// inside (CSS Grid 2 §9: no implicit tracks).
pub(super) fn expand_subgrid_axis(
    names: Option<&SubgridNames>,
    parent_names: &[Vec<Arc<str>>],
    areas: &GridTemplateAreas,
    is_cols: bool,
    parent_tracks: &[TrackSize],
) -> ExpandedAxis {
    let count = parent_tracks.len().max(1);
    let mut line_names = match names {
        Some(names) => names.expand(count + 1),
        None => vec![Vec::new(); count + 1],
    };
    for (line, names) in line_names.iter_mut().zip(parent_names) {
        line.extend(names.iter().cloned());
    }
    if let Some(data) = areas.data() {
        for area in data.areas.iter() {
            let (s, e) = if is_cols {
                (area.col_start as usize, area.col_end as usize)
            } else {
                (area.row_start as usize, area.row_end as usize)
            };
            if let Some(slot) = line_names.get_mut(s) {
                slot.push(Arc::from(format!("{}-start", area.name)));
            }
            if let Some(slot) = line_names.get_mut(e) {
                slot.push(Arc::from(format!("{}-end", area.name)));
            }
        }
    }
    ExpandedAxis {
        tracks: if parent_tracks.is_empty() {
            vec![TrackSize::AUTO]
        } else {
            parent_tracks.to_vec()
        },
        line_names,
        auto_fit_range: None,
    }
}

/// A subgrid's placement in a subgridded axis: without a span of its own,
/// it spans as many tracks as its line name lists name lines, less one
/// (CSS Grid 2 §9.1).
pub(super) fn span_lines(
    start: &GridLine,
    end: &GridLine,
    names: Option<&SubgridNames>,
) -> (GridLine, GridLine) {
    let lists = names.map_or(0, |names| names.names.len());
    if lists < 2 {
        return (start.clone(), end.clone());
    }
    let span = GridLine::Span {
        count: (lists - 1) as u32,
        name: None,
    };
    let is_span = |line: &GridLine| matches!(line, GridLine::Span { .. });
    if end.is_auto() && !is_span(start) {
        (start.clone(), span)
    } else if start.is_auto() && !is_span(end) {
        (span, end.clone())
    } else {
        (start.clone(), end.clone())
    }
}

/// Spans of auto-placed items in a subgridded axis of `n` tracks are at
/// most `n`, and definite areas are clamped into its explicit grid before
/// anything is auto-placed around them (CSS Grid 2 §9: no implicit
/// tracks), so two items clamped onto one track do not share a cell.
pub(super) fn clamp_auto_span(placement: AxisPlacement, n: Option<i32>) -> AxisPlacement {
    match (placement, n) {
        (AxisPlacement::Auto { span }, Some(n)) => AxisPlacement::Auto {
            span: span.clamp(1, n.max(1)),
        },
        (AxisPlacement::Definite(s, e), Some(n)) => {
            let s = s.clamp(0, (n - 1).max(0));
            AxisPlacement::Definite(s, e.clamp(s + 1, n.max(s + 1)))
        }
        _ => placement,
    }
}

/// The names of the parent's lines `start..=end` (track indices of the
/// placed grid), in the subgrid's order.
fn parent_line_names(
    names: &[Vec<Arc<str>>],
    origin: i32,
    start: usize,
    end: usize,
    reversed: bool,
) -> Vec<Vec<Arc<str>>> {
    let mut out: Vec<Vec<Arc<str>>> = (start..=end)
        .map(|line| {
            let signed = origin + line as i32;
            if signed < 0 {
                Vec::new()
            } else {
                names.get(signed as usize).cloned().unwrap_or_default()
            }
        })
        .collect();
    if reversed {
        out.reverse();
    }
    out
}

/// The sizes of a subgrid's tracks from its parent's: the parent's tracks
/// `start..end` (physical positions in `geom`), seen from the subgrid's
/// content box (`content_start` from the parent's, `content_size` long),
/// its first track starting at its content edge and its last ending at
/// the other, its gaps (`gap`) centred on the parent's.
#[allow(clippy::too_many_arguments)]
fn subgrid_track_sizes(
    geom: &AxisGeometry,
    start: usize,
    end: usize,
    reversed: bool,
    rtl: bool,
    content_start: f32,
    content_size: f32,
    gap: f32,
) -> Vec<f32> {
    let n = end.saturating_sub(start);
    let mut spans: Vec<(f32, f32)> = Vec::with_capacity(n);
    for k in 0..n {
        let track = if reversed { end - 1 - k } else { start + k };
        let pos = geom.track_pos.get(track).copied().unwrap_or(0.0);
        let size = geom.track_size.get(track).copied().unwrap_or(0.0);
        let s = if rtl {
            content_start + content_size - (pos + size)
        } else {
            pos - content_start
        };
        spans.push((s, s + size));
    }
    // The middle of each inner line, kept inside the content box: where
    // the subgrid's edges take more than its edge tracks have, the lines
    // there meet its content edge (its last line is never beyond it).
    let line = |k: usize| ((spans[k - 1].1 + spans[k].0) / 2.0).clamp(0.0, content_size.max(0.0));
    let mut sizes = Vec::with_capacity(n);
    for k in 0..n {
        let s = if k == 0 { 0.0 } else { line(k) + gap / 2.0 };
        let e = if k + 1 == n {
            content_size
        } else {
            line(k + 1) - gap / 2.0
        };
        sizes.push(fin(e - s).max(0.0));
    }
    sizes
}

fn edge_sum(edges: &Edges, side: usize) -> f32 {
    edges.m(side) + edges.bor[side] + edges.pad[side]
}

impl Layout<'_> {
    /// The axes `id` is a subgrid in, with their track counts and the
    /// names its parent gives their lines.
    #[allow(clippy::type_complexity)]
    pub(super) fn own_subgrid_axes(
        &self,
        id: BoxId,
    ) -> [Option<(Vec<TrackSize>, Vec<Vec<Arc<str>>>)>; 2] {
        let Some(info) = self.subgrids.get(&id) else {
            return [None, None];
        };
        if info.parent != self.t.boxes[id as usize].parent {
            return [None, None];
        }
        let axis = |a: &Option<SubAxis>| {
            a.as_ref()
                .map(|a| (a.tracks.clone(), a.parent_names.clone()))
        };
        [axis(&info.axes[0]), axis(&info.axes[1])]
    }

    /// The axes a child of grid `parent` would be a subgrid in: bit 0
    /// columns, bit 1 rows.
    pub(super) fn subgrid_candidate(&self, child: BoxId, parent: BoxId) -> u8 {
        if self.t.boxes[child as usize].kind != Kind::Grid {
            return 0;
        }
        if self
            .subgrids
            .get(&parent)
            .is_some_and(|info| info.depth >= MAX_DEPTH)
        {
            return 0;
        }
        let swap = self.frame_in_outer(child).0;
        let style = self.t.style(child);
        // Layout and paint containment (and `container-type`) make an
        // independent formatting context, which is no subgrid (Grid 2 §9).
        if style.paint.extra.containment().is_independent() {
            return 0;
        }
        let g = style.grid();
        let own = u8::from(g.template_columns.subgrid().is_some())
            | (u8::from(g.template_rows.subgrid().is_some()) << 1);
        // In the parent's axes: an orthogonal subgrid's rows are along
        // the parent's columns (CSS Grid 2 §9).
        if swap {
            ((own & 1) << 1) | (own >> 1)
        } else {
            own
        }
    }

    /// Whether the subgrid `child` has its own axes the other way round
    /// from its parent's (an orthogonal writing mode).
    pub(super) fn subgrid_swapped(&self, child: BoxId) -> bool {
        self.frame_in_outer(child).0
    }

    /// Whether `item` is a subgrid of `container` in `axis` (0 columns, 1 rows).
    pub(super) fn is_subgrid_of(&self, item: BoxId, container: BoxId, axis: usize) -> bool {
        self.subgrids.get(&item).is_some_and(|info| {
            info.parent == container && info.axes[if info.swap { 1 - axis } else { axis }].is_some()
        })
    }

    /// The column and row gaps of a grid; `normal` in a subgridded axis is
    /// its parent's gap.
    pub(super) fn grid_gaps(
        &self,
        id: BoxId,
        width: Option<f32>,
        height: Option<f32>,
    ) -> (f32, f32) {
        let s = self.t.style(id);
        let info = self.subgrids.get(&id);
        let gap = |gap: &Gap, axis: usize, basis: Option<f32>| match (
            gap,
            info.and_then(|i| i.axes[axis].as_ref()),
        ) {
            (Gap::Normal, Some(sub)) => sub.parent_gap,
            (gap, _) => resolve_gap(gap, basis),
        };
        (
            gap(&s.flex.column_gap, 0, width),
            gap(&s.flex.row_gap, 1, height),
        )
    }

    /// The track sizes the parent gave subgrid `id` in `axis`, if it has
    /// `n` tracks there.
    pub(super) fn given_subgrid_sizes(&self, id: BoxId, axis: usize, n: usize) -> Option<Vec<f32>> {
        let info = self.subgrids.get(&id)?;
        if info.parent != self.t.boxes[id as usize].parent {
            return None;
        }
        let sizes = info.axes[axis].as_ref()?.sizes.as_ref()?;
        (sizes.len() == n).then(|| sizes.clone())
    }

    /// Before subgrid `item` of `container` is measured or laid out:
    /// gives it its tracks' sizes from the container's sized tracks.
    pub(super) fn give_subgrid_tracks(
        &mut self,
        container: BoxId,
        item: &PlacedItem,
        edges: &Edges,
        col_geom: Option<&AxisGeometry>,
        row_geom: Option<&AxisGeometry>,
    ) {
        if self
            .subgrids
            .get(&item.id)
            .is_none_or(|info| info.parent != container)
        {
            return;
        }
        let mut cols = None;
        let mut rows = None;
        let mut content = [None, None];
        if let Some(geom) = col_geom {
            let (x, w) = geom.span_rect(item.col_start, item.col_end);
            let start = x + edge_sum(edges, LEFT);
            let size = fin(w - edge_sum(edges, LEFT) - edge_sum(edges, RIGHT)).max(0.0);
            content[0] = Some(size);
            cols = Some((start, size));
        }
        if let Some(geom) = row_geom {
            let (y, h) = geom.span_rect(item.row_start, item.row_end);
            let start = y + edge_sum(edges, TOP);
            let size = fin(h - edge_sum(edges, TOP) - edge_sum(edges, BOTTOM)).max(0.0);
            content[1] = Some(size);
            rows = Some((start, size));
        }
        let swap = self.subgrids.get(&item.id).is_some_and(|info| info.swap);
        // Own axes along the parent's columns and rows.
        let (jc, jr) = if swap { (1, 0) } else { (0, 1) };
        let (own_w, own_h) = if swap {
            (content[1], content[0])
        } else {
            (content[0], content[1])
        };
        let own_gaps = self.grid_gaps(item.id, own_w, own_h);
        let own_gaps = [own_gaps.0, own_gaps.1];
        let Some(info) = self.subgrids.get_mut(&item.id) else {
            return;
        };
        if let (Some(axis), Some(geom), Some((start, size))) =
            (info.axes[jc].as_mut(), col_geom, cols)
        {
            axis.sizes = Some(subgrid_track_sizes(
                geom,
                item.col_start,
                item.col_end,
                axis.reversed,
                axis.from_end,
                start,
                size,
                own_gaps[jc],
            ));
        }
        if let (Some(axis), Some(geom), Some((start, size))) =
            (info.axes[jr].as_mut(), row_geom, rows)
        {
            axis.sizes = Some(subgrid_track_sizes(
                geom,
                item.row_start,
                item.row_end,
                axis.reversed,
                axis.from_end,
                start,
                size,
                own_gaps[jr],
            ));
        }
    }

    /// After grid `id` is placed: notes what each of its subgrids takes
    /// from it, places their items and adds those (and theirs) to
    /// `placed.sub_items`.
    pub(super) fn flatten_subgrids(
        &mut self,
        id: BoxId,
        placed: &mut PlacedGrid,
        avail_w: Option<f32>,
        col_gap: f32,
        row_gap: f32,
    ) {
        let depth = self.subgrids.get(&id).map_or(0, |info| info.depth) + 1;
        let parent_rtl = self.t.style(id).text.direction == Direction::Rtl;
        let basis = avail_w.unwrap_or(0.0);
        for index in 0..placed.items.len() {
            let (cid, sub, cs, ce, rs, re) = {
                let item = &placed.items[index];
                if item.sub == 0 {
                    continue;
                }
                (
                    item.id,
                    item.sub,
                    item.col_start,
                    item.col_end,
                    item.row_start,
                    item.row_end,
                )
            };
            let rtl = self.t.style(cid).text.direction == Direction::Rtl;
            // How its own axes lie along the parent's: `jc` is its axis
            // along the parent's columns, `jr` along its rows; `hi_*`
            // whether its first track there is at the far end of the
            // parent's frame (its `direction`, or a writing mode whose
            // lines or blocks go the other way).
            let (swap, against) = self.frame_in_outer(cid);
            let (jc, jr) = if swap { (1usize, 0usize) } else { (0, 1) };
            let hi_c = against[jc] != (jc == 0 && rtl);
            let hi_r = against[jr] != (jr == 0 && rtl);
            let col_reversed = hi_c != parent_rtl;
            let row_reversed = hi_r;
            let col_axis = (sub & 1 != 0).then(|| SubAxis {
                tracks: {
                    let mut tracks = placed.col_tracks[cs..ce].to_vec();
                    if col_reversed {
                        tracks.reverse();
                    }
                    tracks
                },
                parent_names: parent_line_names(
                    &placed.col_line_names,
                    placed.col_origin,
                    cs,
                    ce,
                    col_reversed,
                ),
                parent_gap: col_gap,
                reversed: col_reversed,
                from_end: hi_c,
                sizes: None,
            });
            let row_axis = (sub & 2 != 0).then(|| SubAxis {
                tracks: {
                    let mut tracks = placed.row_tracks[rs..re].to_vec();
                    if row_reversed {
                        tracks.reverse();
                    }
                    tracks
                },
                parent_names: parent_line_names(
                    &placed.row_line_names,
                    placed.row_origin,
                    rs,
                    re,
                    row_reversed,
                ),
                parent_gap: row_gap,
                reversed: row_reversed,
                from_end: hi_r,
                sizes: None,
            });
            self.subgrids.insert(
                cid,
                SubgridInfo {
                    parent: id,
                    depth,
                    axes: if swap {
                        [row_axis, col_axis]
                    } else {
                        [col_axis, row_axis]
                    },
                    swap,
                },
            );
            let own_gaps = self.grid_gaps(cid, None, None);
            let own_gaps = [own_gaps.0, own_gaps.1];
            let inner = self.place_grid(
                cid,
                None,
                0.0,
                None,
                None,
                0.0,
                None,
                own_gaps[0],
                own_gaps[1],
            );
            let edges = self.edges(cid, basis);
            let col_layer = (sub & 1 != 0).then(|| Layer {
                start: cs,
                end: ce,
                reversed: col_reversed,
                edge_start: edge_sum(&edges, if hi_c { RIGHT } else { LEFT }),
                edge_end: edge_sum(&edges, if hi_c { LEFT } else { RIGHT }),
                gap_adjust: (own_gaps[jc] - col_gap) / 2.0,
            });
            let row_layer = (sub & 2 != 0).then(|| Layer {
                start: rs,
                end: re,
                reversed: row_reversed,
                edge_start: edge_sum(&edges, if hi_r { BOTTOM } else { TOP }),
                edge_end: edge_sum(&edges, if hi_r { TOP } else { BOTTOM }),
                gap_adjust: (own_gaps[jr] - row_gap) / 2.0,
            });

            // The items of an orthogonal subgrid are measured in another
            // frame than this grid's: they do not size its tracks (its
            // edges still do, below).
            for item in inner.items.iter().filter(|_| !swap) {
                let cols = col_layer
                    .as_ref()
                    .filter(|_| item.sub & 1 == 0)
                    .map(|layer| layer.map(item.col_start, item.col_end, 0.0));
                let rows = row_layer
                    .as_ref()
                    .filter(|_| item.sub & 2 == 0)
                    .map(|layer| layer.map(item.row_start, item.row_end, 0.0));
                // A subgrid taking part in neither axis here is kept as a
                // record of where its own columns are.
                if cols.is_none() && rows.is_none() && item.sub == 0 {
                    continue;
                }
                placed.sub_items.push(SubItem {
                    id: item.id,
                    kind: item.kind,
                    cols,
                    rows,
                    col_owner: (cid, item.col_start, item.col_end),
                });
            }
            for item in inner.sub_items.iter().filter(|_| !swap) {
                let cols = match (&col_layer, item.cols) {
                    (Some(layer), Some((a, b, extra))) => Some(layer.map(a, b, extra)),
                    _ => None,
                };
                let rows = match (&row_layer, item.rows) {
                    (Some(layer), Some((a, b, extra))) => Some(layer.map(a, b, extra)),
                    _ => None,
                };
                if cols.is_none() && rows.is_none() && item.kind != Kind::Grid {
                    continue;
                }
                let col_owner = match item.cols {
                    Some((a, b, _)) if col_layer.is_none() => (cid, a, b),
                    _ => item.col_owner,
                };
                placed.sub_items.push(SubItem {
                    id: item.id,
                    kind: item.kind,
                    cols,
                    rows,
                    col_owner,
                });
            }
            // Each edge counts as an empty item in its edge track, so the
            // subgrid's padding is room there with or without items.
            for (axis, layer) in [(0usize, &col_layer), (1usize, &row_layer)] {
                let Some(layer) = layer else {
                    continue;
                };
                let n = layer.count();
                let mut add = |a: usize, b: usize, value: f64| {
                    let (start, end, extra) = layer.map(a, b, 0.0);
                    let value = (value + f64::from(extra)).max(0.0);
                    placed.sub_fixed[axis].push(ItemContrib {
                        start,
                        end,
                        min_contrib: value,
                        min_content_contrib: value,
                        max_content_contrib: value,
                    });
                };
                add(0, 1, 0.0);
                if n > 1 {
                    add(n - 1, n, 0.0);
                }
                let own = if swap { 1 - axis } else { axis };
                for fixed in &inner.sub_fixed[own] {
                    add(fixed.start, fixed.end, fixed.min_contrib);
                }
            }
        }
    }

    /// Column contributions of the items of this grid's subgrids.
    pub(super) fn sub_column_contribs(
        &mut self,
        placed: &PlacedGrid,
        container_w: Option<f32>,
        container_h: Option<f32>,
        row_gap: f32,
        out: &mut Vec<ItemContrib>,
    ) {
        let mut items = Vec::new();
        let mut extras = Vec::new();
        for sub in &placed.sub_items {
            let Some((start, end, extra)) = sub.cols else {
                continue;
            };
            let (row_start, row_end) = sub.rows.map_or((0, 0), |(a, b, _)| (a, b));
            items.push(PlacedItem {
                id: sub.id,
                kind: sub.kind,
                sub: 0,
                col_start: start,
                col_end: end,
                row_start,
                row_end,
            });
            extras.push(f64::from(extra));
        }
        let contribs = self.column_contribs_of(&items, placed, container_w, container_h, row_gap);
        for (mut contrib, extra) in contribs.into_iter().zip(extras) {
            add_extra(&mut contrib, extra);
            out.push(contrib);
        }
        out.extend(placed.sub_fixed[0].iter().map(copy_contrib));
    }

    /// Row contributions of the items of this grid's subgrids, each
    /// measured at the width of its area: the columns it spans here, or
    /// in the subgrid whose own columns it is in.
    pub(super) fn sub_row_contribs(
        &mut self,
        container_id: BoxId,
        placed: &PlacedGrid,
        col_geom: &AxisGeometry,
        container_w: f32,
        container_h: Option<f32>,
        out: &mut Vec<ItemContrib>,
    ) {
        let mut items = Vec::new();
        let mut widths = Vec::new();
        let mut extras = Vec::new();
        let mut owners: Option<Owners> = None;
        for sub in &placed.sub_items {
            let Some((row_start, row_end, extra)) = sub.rows else {
                continue;
            };
            let width = match sub.cols {
                Some((a, b, col_extra)) => {
                    Some(fin(col_geom.total_span(a, b) - col_extra).max(0.0))
                }
                None => {
                    let (owner, a, b) = sub.col_owner;
                    let owners = owners.get_or_insert_with(|| Owners::new(placed, col_geom));
                    self.owner_span(owners, owner, a, b, 0)
                }
            };
            let width = match width {
                Some(w) => w,
                None => {
                    let edges = self.edges(sub.id, 0.0);
                    self.content_intrinsic(sub.id)[1]
                        + edges.h_inset()
                        + edges.m(LEFT)
                        + edges.m(RIGHT)
                }
            };
            items.push(PlacedItem {
                id: sub.id,
                kind: sub.kind,
                sub: 0,
                col_start: 0,
                col_end: 0,
                row_start,
                row_end,
            });
            widths.push(width);
            extras.push(f64::from(extra));
        }
        let contribs = self.row_contribs_of(
            container_id,
            &items,
            Some(&widths),
            placed.row_tracks.len(),
            col_geom,
            container_w,
            container_h,
        );
        for (mut contrib, extra) in contribs.into_iter().zip(extras) {
            add_extra(&mut contrib, extra);
            out.push(contrib);
        }
        out.extend(placed.sub_fixed[1].iter().map(copy_contrib));
    }

    /// The width of tracks `a..b` of subgrid `owner`'s own columns.
    fn owner_span(
        &mut self,
        owners: &mut Owners,
        owner: BoxId,
        a: usize,
        b: usize,
        depth: u16,
    ) -> Option<f32> {
        if depth > 2 * MAX_DEPTH {
            return None;
        }
        if !owners.geoms.contains_key(&owner) {
            let width = match owners.areas.get(&owner) {
                Some(&w) => Some(w),
                None => match owners.records.get(&owner).copied() {
                    Some((up, ua, ub)) => self.owner_span(owners, up, ua, ub, depth + 1),
                    None => None,
                },
            };
            let geom = width.map(|w| self.own_column_geometry(owner, w));
            owners.geoms.insert(owner, geom);
        }
        owners
            .geoms
            .get(&owner)?
            .as_ref()
            .map(|geom| geom.total_span(a, b))
    }

    /// The columns of a subgrid that has its own (a subgrid in its rows
    /// only) in an area `area_w` wide, which it fills.
    fn own_column_geometry(&mut self, id: BoxId, area_w: f32) -> AxisGeometry {
        let edges = self.edges(id, area_w);
        let content_w = fin(area_w - edges.h_inset() - edges.m(LEFT) - edges.m(RIGHT)).max(0.0);
        let (col_gap, row_gap) = self.grid_gaps(id, Some(content_w), None);
        let placed = self.place_grid(
            id,
            Some(content_w),
            content_w,
            Some(content_w),
            None,
            0.0,
            None,
            col_gap,
            row_gap,
        );
        let (justify, rtl) = {
            let s = self.t.style(id);
            (s.flex.justify_content, s.text.direction == Direction::Rtl)
        };
        let contribs = self.grid_column_contribs(&placed, Some(content_w), None, row_gap);
        let sizes = size_tracks(
            &placed.col_tracks,
            &placed.col_collapsed,
            &contribs,
            SizingMode::definite(content_w),
            col_gap,
            matches!(
                justify,
                feather_style::JustifyContent::Stretch | feather_style::JustifyContent::Normal
            ),
        );
        AxisGeometry::build(
            sizes,
            placed.col_collapsed.clone(),
            content_w,
            col_gap,
            if placed.col_tracks.is_empty() {
                PackAlign::Start
            } else {
                pack_justify_content(justify, rtl)
            },
            rtl,
        )
    }
}

/// Where the columns of subgrids that have their own are, while a grid's
/// row contributions are measured.
struct Owners {
    /// Widths of the areas of the grid's items and of its subgrids' items
    /// in its columns.
    areas: HashMap<BoxId, f32>,
    /// For the others: the subgrid whose columns they are in, and where.
    records: HashMap<BoxId, (BoxId, usize, usize)>,
    /// The columns of each subgrid with its own, once measured.
    geoms: HashMap<BoxId, Option<AxisGeometry>>,
}

impl Owners {
    fn new(placed: &PlacedGrid, col_geom: &AxisGeometry) -> Owners {
        let mut areas = HashMap::new();
        let mut records = HashMap::new();
        for item in &placed.items {
            areas.insert(item.id, col_geom.total_span(item.col_start, item.col_end));
        }
        for sub in &placed.sub_items {
            match sub.cols {
                Some((a, b, extra)) => {
                    areas.insert(sub.id, fin(col_geom.total_span(a, b) - extra).max(0.0));
                }
                None => {
                    records.insert(sub.id, sub.col_owner);
                }
            }
        }
        Owners {
            areas,
            records,
            geoms: HashMap::new(),
        }
    }
}

fn add_extra(contrib: &mut ItemContrib, extra: f64) {
    contrib.min_contrib = (contrib.min_contrib + extra).max(0.0);
    contrib.min_content_contrib = (contrib.min_content_contrib + extra).max(0.0);
    contrib.max_content_contrib = (contrib.max_content_contrib + extra).max(0.0);
}

fn copy_contrib(contrib: &ItemContrib) -> ItemContrib {
    ItemContrib {
        start: contrib.start,
        end: contrib.end,
        min_contrib: contrib.min_contrib,
        min_content_contrib: contrib.min_content_contrib,
        max_content_contrib: contrib.max_content_contrib,
    }
}

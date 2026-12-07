//! CSS Grid Layout Module Level 1 (sections 4, 6, 7, 8, 9, 10 and 11).
//!
//! Plugs into `layout.rs` (`independent_layout`, `outer_layout`, `abs_box`),
//! `intrinsic.rs` (`content_intrinsic`), `build.rs` (`finish_flex_or_grid_container`),
//! `flex.rs` (nested grid inside flex), `inline.rs` (`atomic_baseline`), and
//! `paint.rs` (`order`-modified atomic painting and z-index stacking contexts).

use std::collections::HashMap;
use std::sync::Arc;

use feather_style::{
    AlignContent, AlignItems, AspectRatio, BoxSizing, ComputedStyle, Direction, Gap, GridLine,
    GridTemplateAreas, GridTrackList, JustifyContent, LengthPercentage, Overflow, RepeatCount,
    Size, TrackBreadth, TrackListItem, TrackSize,
};

use crate::flex::{FlexMeasure, FlexStaticAlign};
use crate::layout::{Cb, Edges, Layout, fin};
use crate::tree::{BOTTOM, BoxId, Kind, LEFT, NIL, RIGHT, TOP, flag};

/// Hard cap on total grid tracks (explicit + implicit) per axis so hostile
/// stylesheets (`grid-column: 999999999`, `repeat(100000, 1fr)`) clamp cleanly
/// without panicking or exhausting memory.
const MAX_GRID_TRACKS: usize = 10_000;

/// Minimum signed line index before explicit line 1.
const MIN_LINE: i32 = -(MAX_GRID_TRACKS as i32 / 2);

/// Maximum signed line index.
const MAX_LINE: i32 = MAX_GRID_TRACKS as i32;

const EPS: f64 = 1.0e-4;
const FIT_EPS: f64 = 1.0e-3;

#[path = "subgrid.rs"]
mod subgrid;
pub(crate) use subgrid::SubgridInfo;

// ----- Explicit track expansion (§7.2, §7.3) -----

struct ExpandedAxis {
    tracks: Vec<TrackSize>,
    /// Named lines: length `tracks.len() + 1`.
    line_names: Vec<Vec<Arc<str>>>,
    /// Track index range produced by `repeat(auto-fit, ...)`.
    auto_fit_range: Option<(usize, usize)>,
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

fn fixed_track_px(size: &TrackSize, basis: f32) -> f64 {
    let lp = match size {
        TrackSize::Breadth(TrackBreadth::Length(lp))
        | TrackSize::MinMax(TrackBreadth::Length(lp), _)
        | TrackSize::MinMax(_, TrackBreadth::Length(lp)) => lp,
        _ => return 0.0,
    };
    f64::from(fin(lp.resolve(basis)).max(0.0))
}

fn expand_axis(
    template: &GridTrackList,
    areas: &GridTemplateAreas,
    is_cols: bool,
    avail: Option<f32>,
    min_limit: f32,
    max_limit: Option<f32>,
    gap: f32,
) -> ExpandedAxis {
    let mut tracks: Vec<TrackSize> = Vec::new();
    let mut line_names: Vec<Vec<Arc<str>>> = vec![Vec::new()];
    let mut auto_fit_range: Option<(usize, usize)> = None;

    if let Some(tpl) = template.template() {
        // Compute repetition count for any `auto-fill` / `auto-fit` repeat.
        let mut auto_reps = 1usize;
        let has_auto_repeat = tpl.items.iter().any(|item| {
            matches!(
                item,
                TrackListItem::Repeat(r)
                    if matches!(r.count, RepeatCount::AutoFill | RepeatCount::AutoFit)
            )
        });
        if has_auto_repeat {
            let (target, use_ceil) = if let Some(s) = avail {
                (Some(s), false)
            } else if let Some(m) = max_limit {
                (Some(m), false)
            } else if min_limit > 0.0 {
                (Some(min_limit), true)
            } else {
                (None, false)
            };
            if let Some(limit) = target {
                let basis = avail.unwrap_or(limit);
                let mut non_auto_sum = 0.0f64;
                let mut non_auto_count = 0usize;
                let mut unit_sum = 0.0f64;
                let mut unit_count = 0usize;
                for item in tpl.items.iter() {
                    match item {
                        TrackListItem::Track(size) => {
                            non_auto_sum += fixed_track_px(size, basis);
                            non_auto_count += 1;
                        }
                        TrackListItem::Repeat(rep) => match rep.count {
                            RepeatCount::Count(n) => {
                                let n = (n as usize).min(MAX_GRID_TRACKS);
                                let one: f64 =
                                    rep.tracks.iter().map(|t| fixed_track_px(t, basis)).sum();
                                non_auto_sum += one * (n as f64);
                                non_auto_count =
                                    non_auto_count.saturating_add(rep.tracks.len().saturating_mul(n));
                            }
                            RepeatCount::AutoFill | RepeatCount::AutoFit => {
                                unit_sum =
                                    rep.tracks.iter().map(|t| fixed_track_px(t, basis)).sum();
                                unit_count = rep.tracks.len();
                            }
                        },
                    }
                }
                if unit_count > 0 {
                    let gap_f64 = f64::from(fin(gap).max(0.0));
                    let denom = (unit_sum + (unit_count as f64) * gap_f64).max(1.0);
                    let numer =
                        f64::from(limit) - non_auto_sum - ((non_auto_count as f64) - 1.0) * gap_f64;
                    let raw = if use_ceil {
                        ((numer - FIT_EPS) / denom).ceil()
                    } else {
                        ((numer + FIT_EPS) / denom).floor()
                    };
                    let max_reps = MAX_GRID_TRACKS / unit_count.max(1);
                    auto_reps = (raw as i64).clamp(1, max_reps.max(1) as i64) as usize;
                }
            }
        }

        if let Some(first_names) = tpl.line_names.first() {
            line_names[0].extend(first_names.iter().cloned());
        }
        for (idx, item) in tpl.items.iter().enumerate() {
            if tracks.len() >= MAX_GRID_TRACKS {
                break;
            }
            match item {
                TrackListItem::Track(size) => {
                    tracks.push(size.clone());
                    let after = tpl
                        .line_names
                        .get(idx + 1)
                        .map(|s| s.to_vec())
                        .unwrap_or_default();
                    line_names.push(after);
                }
                TrackListItem::Repeat(rep) => {
                    let reps = match rep.count {
                        RepeatCount::Count(n) => (n as usize).min(MAX_GRID_TRACKS),
                        RepeatCount::AutoFill | RepeatCount::AutoFit => auto_reps,
                    };
                    let is_auto_fit = rep.count == RepeatCount::AutoFit;
                    let start_idx = tracks.len();
                    for _ in 0..reps {
                        if tracks.len() >= MAX_GRID_TRACKS {
                            break;
                        }
                        if let Some(lead) = rep.line_names.first()
                            && let Some(last) = line_names.last_mut()
                        {
                            last.extend(lead.iter().cloned());
                        }
                        for (ti, t) in rep.tracks.iter().enumerate() {
                            if tracks.len() >= MAX_GRID_TRACKS {
                                break;
                            }
                            tracks.push(t.clone());
                            let after = rep
                                .line_names
                                .get(ti + 1)
                                .map(|s| s.to_vec())
                                .unwrap_or_default();
                            line_names.push(after);
                        }
                    }
                    if is_auto_fit {
                        auto_fit_range = Some((start_idx, tracks.len()));
                    }
                    if let Some(after) = tpl.line_names.get(idx + 1)
                        && let Some(last) = line_names.last_mut()
                    {
                        last.extend(after.iter().cloned());
                    }
                }
            }
        }
    }

    // Apply `grid-template-areas`: extend explicit grid and register implicit
    // `<area>-start` / `<area>-end` line names (§7.3).
    if let Some(data) = areas.data() {
        let area_tracks = (if is_cols { data.cols } else { data.rows } as usize)
            .min(MAX_GRID_TRACKS);
        while tracks.len() < area_tracks {
            tracks.push(TrackSize::AUTO);
            line_names.push(Vec::new());
        }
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
        tracks,
        line_names,
        auto_fit_range,
    }
}

// ----- Grid line resolution & placement (§8) -----

#[derive(Clone, Copy, Debug)]
enum AxisPlacement {
    /// Definite half-open signed track range `[start, end)` (`start < end`).
    Definite(i32, i32),
    /// Auto-placed with `span >= 1`.
    Auto { span: i32 },
}

fn resolve_named_line(
    index: i32,
    name: &str,
    explicit_n: usize,
    line_names: &[Vec<Arc<str>>],
) -> i32 {
    let mut matches: Vec<i32> = Vec::new();
    for (i, names) in line_names.iter().enumerate() {
        if names.iter().any(|n| &**n == name) {
            matches.push(i as i32);
        }
    }
    if index > 0 {
        let k = (index - 1) as usize;
        if let Some(&line) = matches.get(k) {
            line
        } else {
            let extra = (index as usize).saturating_sub(matches.len());
            (explicit_n as i32)
                .saturating_add(extra.min(MAX_GRID_TRACKS) as i32)
                .clamp(MIN_LINE, MAX_LINE)
        }
    } else {
        let k = index.unsigned_abs() as usize;
        if k <= matches.len() {
            matches[matches.len() - k]
        } else {
            let extra = k.saturating_sub(matches.len());
            (-(extra.min(MAX_GRID_TRACKS) as i32)).clamp(MIN_LINE, MAX_LINE)
        }
    }
}

fn resolve_definite_line(
    line: &GridLine,
    is_end: bool,
    explicit_n: usize,
    line_names: &[Vec<Arc<str>>],
) -> Option<i32> {
    match line {
        GridLine::Auto | GridLine::Span { .. } => None,
        GridLine::Area(name) => {
            let suffix = if is_end { "-end" } else { "-start" };
            let area_line = format!("{name}{suffix}");
            for (i, names) in line_names.iter().enumerate() {
                if names.iter().any(|n| &**n == area_line.as_str()) {
                    return Some(i as i32);
                }
            }
            Some(resolve_named_line(1, name, explicit_n, line_names))
        }
        GridLine::Line { index, name: None } => {
            if *index > 0 {
                Some(index.saturating_sub(1).clamp(MIN_LINE, MAX_LINE))
            } else {
                Some(
                    (explicit_n as i32)
                        .saturating_add(1)
                        .saturating_add(*index)
                        .clamp(MIN_LINE, MAX_LINE),
                )
            }
        }
        GridLine::Line {
            index,
            name: Some(name),
        } => Some(resolve_named_line(*index, name, explicit_n, line_names)),
    }
}

fn resolve_span_from(
    anchor: i32,
    count: u32,
    name: Option<&str>,
    forward: bool,
    explicit_n: usize,
    line_names: &[Vec<Arc<str>>],
) -> i32 {
    let count = count.clamp(1, MAX_GRID_TRACKS as u32) as i32;
    let Some(ident) = name else {
        return if forward {
            anchor.saturating_add(count).clamp(MIN_LINE, MAX_LINE)
        } else {
            anchor.saturating_sub(count).clamp(MIN_LINE, MAX_LINE)
        };
    };
    let explicit_end = explicit_n as i32;
    let mut rem = count;
    let mut line = anchor;
    if forward {
        while rem > 0 {
            line = line.saturating_add(1);
            if line > explicit_end {
                // Every implicit line past explicit grid matches any name.
                line = line.saturating_add(rem - 1);
                break;
            }
            if line < 0 {
                // Implicit line before explicit grid matches any name.
                let avail_neg = (-line).min(rem);
                rem -= avail_neg;
                line += avail_neg - 1;
                continue;
            }
            if line_names
                .get(line as usize)
                .is_some_and(|names| names.iter().any(|n| &**n == ident))
            {
                rem -= 1;
            }
        }
    } else {
        while rem > 0 {
            line = line.saturating_sub(1);
            if line < 0 {
                line = line.saturating_sub(rem - 1);
                break;
            }
            if line > explicit_end {
                let avail_pos = (line - explicit_end).min(rem);
                rem -= avail_pos;
                line -= avail_pos - 1;
                continue;
            }
            if line_names
                .get(line as usize)
                .is_some_and(|names| names.iter().any(|n| &**n == ident))
            {
                rem -= 1;
            }
        }
    }
    line.clamp(MIN_LINE, MAX_LINE)
}

fn resolve_axis_placement(
    start: &GridLine,
    end: &GridLine,
    explicit_n: usize,
    line_names: &[Vec<Arc<str>>],
) -> AxisPlacement {
    let s_def = resolve_definite_line(start, false, explicit_n, line_names);
    let e_def = resolve_definite_line(end, true, explicit_n, line_names);

    match (s_def, e_def) {
        (Some(mut s), Some(mut e)) => {
            if s > e {
                std::mem::swap(&mut s, &mut e);
            }
            if s == e {
                e = s.saturating_add(1).min(MAX_LINE);
                if s == e {
                    s = e.saturating_sub(1);
                }
            }
            AxisPlacement::Definite(s, e)
        }
        (Some(s), None) => {
            let e = match end {
                GridLine::Span { count, name } => {
                    resolve_span_from(s, *count, name.as_deref(), true, explicit_n, line_names)
                }
                _ => s.saturating_add(1).min(MAX_LINE),
            };
            let (s, e) = if e <= s {
                let ne = s.saturating_add(1).min(MAX_LINE);
                if ne == s { (s.saturating_sub(1), s) } else { (s, ne) }
            } else {
                (s, e)
            };
            AxisPlacement::Definite(s, e)
        }
        (None, Some(e)) => {
            let s = match start {
                GridLine::Span { count, name } => {
                    resolve_span_from(e, *count, name.as_deref(), false, explicit_n, line_names)
                }
                _ => e.saturating_sub(1).max(MIN_LINE),
            };
            let (s, e) = if s >= e {
                let ns = e.saturating_sub(1).max(MIN_LINE);
                if ns == e { (e, e.saturating_add(1)) } else { (ns, e) }
            } else {
                (s, e)
            };
            AxisPlacement::Definite(s, e)
        }
        (None, None) => {
            // CSS Grid §8.3: if both are spans, drop `end`; if only a span with
            // a named line, replace with span 1.
            let span = match (start, end) {
                (GridLine::Span { count, name }, _) => {
                    if name.is_some() {
                        1
                    } else {
                        (*count).clamp(1, MAX_GRID_TRACKS as u32) as i32
                    }
                }
                (_, GridLine::Span { count, name }) => {
                    if name.is_some() {
                        1
                    } else {
                        (*count).clamp(1, MAX_GRID_TRACKS as u32) as i32
                    }
                }
                _ => 1,
            };
            AxisPlacement::Auto { span }
        }
    }
}

/// Sparse interval-merged occupancy map indexed by major-axis track coordinate.
#[derive(Default)]
struct Occupancy {
    rows: HashMap<i32, Vec<(i32, i32)>>,
}

impl Occupancy {
    fn mark(&mut self, major_start: i32, major_end: i32, minor_start: i32, minor_end: i32) {
        if major_end <= major_start || minor_end <= minor_start {
            return;
        }
        let m_end = major_start.saturating_add((major_end - major_start).min(MAX_GRID_TRACKS as i32));
        for m in major_start..m_end {
            let intervals = self.rows.entry(m).or_default();
            // Insert (minor_start, minor_end) and merge overlapping/adjacent intervals.
            let pos = intervals.partition_point(|&(s, _)| s < minor_start);
            intervals.insert(pos, (minor_start, minor_end));
            let mut merged_idx = pos.saturating_sub(1);
            while merged_idx + 1 < intervals.len() {
                let (s0, e0) = intervals[merged_idx];
                let (s1, e1) = intervals[merged_idx + 1];
                if s1 <= e0 {
                    intervals[merged_idx] = (s0, e0.max(e1));
                    intervals.remove(merged_idx + 1);
                } else {
                    merged_idx += 1;
                }
            }
        }
    }

    /// Finds the smallest blocking interval end > `minor_start` overlapping
    /// `[minor_start, minor_start + minor_span)` across `major_start..major_end`,
    /// or `None` if the rectangle is completely free.
    fn blocking_minor_end(
        &self,
        major_start: i32,
        major_end: i32,
        minor_start: i32,
        minor_end: i32,
    ) -> Option<i32> {
        let mut jump: Option<i32> = None;
        for m in major_start..major_end {
            let Some(intervals) = self.rows.get(&m) else {
                continue;
            };
            // Find first interval whose end > minor_start.
            let idx = intervals.partition_point(|&(_, e)| e <= minor_start);
            if let Some(&(s, e)) = intervals.get(idx)
                && s < minor_end
            {
                jump = Some(jump.map_or(e, |cur| cur.max(e)));
            }
        }
        jump
    }

    fn find_free_minor(
        &self,
        major_start: i32,
        major_end: i32,
        start_minor: i32,
        minor_span: i32,
        limit_minor_end: Option<i32>,
    ) -> Option<i32> {
        let mut c = start_minor;
        loop {
            let c_end = c.saturating_add(minor_span);
            if let Some(limit) = limit_minor_end
                && c_end > limit
            {
                return None;
            }
            if c_end > MAX_LINE {
                return None;
            }
            match self.blocking_minor_end(major_start, major_end, c, c_end) {
                None => return Some(c),
                Some(next_c) => {
                    if next_c <= c {
                        c = c.saturating_add(1);
                    } else {
                        c = next_c;
                    }
                }
            }
        }
    }

    fn find_free_major(
        &self,
        start_major: i32,
        major_span: i32,
        minor_start: i32,
        minor_end: i32,
    ) -> i32 {
        let mut r = start_major;
        let max_r = start_major.saturating_add(MAX_GRID_TRACKS as i32);
        while r < max_r {
            let mut blocked_at: Option<i32> = None;
            for m in (r..r.saturating_add(major_span)).rev() {
                if let Some(intervals) = self.rows.get(&m) {
                    let idx = intervals.partition_point(|&(_, e)| e <= minor_start);
                    if let Some(&(s, _)) = intervals.get(idx)
                        && s < minor_end
                    {
                        blocked_at = Some(m);
                        break;
                    }
                }
            }
            match blocked_at {
                None => return r,
                Some(m) => r = m.saturating_add(1),
            }
        }
        r.clamp(MIN_LINE, MAX_LINE - major_span.max(1))
    }
}

struct PlacedGrid {
    /// Items of subgrids (CSS Grid 2 §9) that take part in this grid's
    /// track sizing, with the subgrids' margins added (empty without).
    sub_items: Vec<subgrid::SubItem>,
    /// Fixed contributions of subgrids' edges: `[columns, rows]`.
    sub_fixed: [Vec<ItemContrib>; 2],
    col_tracks: Vec<TrackSize>,
    row_tracks: Vec<TrackSize>,
    col_collapsed: Vec<bool>,
    row_collapsed: Vec<bool>,
    /// Explicit grid origin in 0-based final track coordinates (`-origin`).
    col_origin: i32,
    row_origin: i32,
    explicit_cols: usize,
    explicit_rows: usize,
    col_line_names: Vec<Vec<Arc<str>>>,
    row_line_names: Vec<Vec<Arc<str>>>,
    items: Vec<PlacedItem>,
    abs_children: Vec<BoxId>,
}

struct PlacedItem {
    id: BoxId,
    kind: Kind,
    /// Axes it is a subgrid in: bit 0 columns, bit 1 rows.
    sub: u8,
    col_start: usize,
    col_end: usize,
    row_start: usize,
    row_end: usize,
}

fn auto_track_for(signed_idx: i32, explicit_n: usize, auto_list: &[TrackSize]) -> TrackSize {
    if auto_list.is_empty() {
        return TrackSize::AUTO;
    }
    let len = auto_list.len() as i32;
    let idx = if signed_idx >= explicit_n as i32 {
        (signed_idx - explicit_n as i32).rem_euclid(len) as usize
    } else {
        signed_idx.rem_euclid(len) as usize
    };
    auto_list[idx].clone()
}

// ----- Track sizing (§11) -----

#[derive(Clone, Copy, PartialEq, Eq)]
enum SizingMode {
    /// Definite container inner size (px).
    Definite(u32), // f32 bits so it's Copy + Eq
    /// Indefinite container size, max-content / `height: auto`.
    IndefiniteMax,
    /// Indefinite container size, min-content.
    IndefiniteMin,
}

impl SizingMode {
    fn definite(px: f32) -> SizingMode {
        SizingMode::Definite(fin(px).max(0.0).to_bits())
    }

    fn container_size(self) -> Option<f32> {
        match self {
            SizingMode::Definite(bits) => Some(f32::from_bits(bits)),
            SizingMode::IndefiniteMax | SizingMode::IndefiniteMin => None,
        }
    }
}

#[derive(Clone)]
struct TrackState {
    min_fn: TrackBreadth,
    max_fn: TrackBreadth,
    fit_limit: Option<f64>,
    base_size: f64,
    growth_limit: f64,
    planned_increase: f64,
    item_incurred_increase: f64,
    infinitely_growable: bool,
    collapsed: bool,
}

impl TrackState {
    fn is_flex(&self) -> bool {
        matches!(self.max_fn, TrackBreadth::Fr(_))
    }

    fn flex_factor(&self) -> f64 {
        match self.max_fn {
            TrackBreadth::Fr(f) => f64::from(fin(f).max(0.0)),
            _ => 0.0,
        }
    }

    fn effective_limit(&self) -> f64 {
        if self.growth_limit.is_finite() {
            self.growth_limit
        } else {
            self.base_size
        }
    }
}

struct ItemContrib {
    start: usize,
    end: usize,
    min_contrib: f64,
    min_content_contrib: f64,
    max_content_contrib: f64,
}

fn resolve_breadth_px(breadth: &TrackBreadth, container: Option<f32>) -> Option<f64> {
    let TrackBreadth::Length(lp) = breadth else {
        return None;
    };
    match lp {
        LengthPercentage::Px(px) => Some(f64::from(fin(*px).max(0.0))),
        other => container.map(|c| f64::from(fin(other.resolve(c)).max(0.0))),
    }
}

fn is_intrinsic_min(b: &TrackBreadth, container: Option<f32>) -> bool {
    match b {
        TrackBreadth::Auto | TrackBreadth::MinContent | TrackBreadth::MaxContent => true,
        TrackBreadth::Length(lp) => container.is_none() && lp.has_percentage(),
        TrackBreadth::Fr(_) => true,
    }
}

fn effective_min_fn(b: &TrackBreadth, container: Option<f32>) -> TrackBreadth {
    match b {
        TrackBreadth::Length(lp) if container.is_none() && lp.has_percentage() => {
            TrackBreadth::Auto
        }
        TrackBreadth::Fr(_) => TrackBreadth::Auto,
        other => other.clone(),
    }
}

fn effective_max_fn(b: &TrackBreadth, container: Option<f32>) -> TrackBreadth {
    match b {
        TrackBreadth::Length(lp) if container.is_none() && lp.has_percentage() => {
            TrackBreadth::Auto
        }
        other => other.clone(),
    }
}

/// Counts gaps between non-collapsed tracks inside `start..end`.
fn active_gaps_in(tracks: &[TrackState], start: usize, end: usize, gap: f64) -> f64 {
    if gap <= 0.0 || end <= start {
        return 0.0;
    }
    let active = tracks[start..end].iter().filter(|t| !t.collapsed).count();
    if active > 1 {
        gap * ((active - 1) as f64)
    } else {
        0.0
    }
}

/// CSS Grid §11.3–§11.8 track sizing algorithm for one axis.
fn size_tracks(
    track_defs: &[TrackSize],
    collapsed: &[bool],
    contribs: &[ItemContrib],
    mode: SizingMode,
    gap: f32,
    stretch_auto: bool,
) -> Vec<f32> {
    let n = track_defs.len();
    if n == 0 {
        return Vec::new();
    }
    let container = mode.container_size();
    let gap = f64::from(fin(gap).max(0.0));
    let is_indefinite = container.is_none();

    // ----- Step 1: Initialize Track Sizes (§11.4) -----
    let mut tracks: Vec<TrackState> = Vec::with_capacity(n);
    for (i, def) in track_defs.iter().enumerate() {
        let is_col = collapsed.get(i).copied().unwrap_or(false);
        let (raw_min, raw_max, fit_limit) = match def {
            TrackSize::Breadth(b) => {
                let min_b = if matches!(b, TrackBreadth::Fr(_)) {
                    TrackBreadth::Auto
                } else {
                    b.clone()
                };
                (min_b, b.clone(), None)
            }
            TrackSize::MinMax(min_b, max_b) => (min_b.clone(), max_b.clone(), None),
            TrackSize::FitContent(lp) => {
                let limit = match lp {
                    LengthPercentage::Px(px) => Some(f64::from(fin(*px).max(0.0))),
                    other => container.map(|c| f64::from(fin(other.resolve(c)).max(0.0))),
                };
                (TrackBreadth::Auto, TrackBreadth::MaxContent, limit)
            }
        };
        let min_fn = effective_min_fn(&raw_min, container);
        let max_fn = effective_max_fn(&raw_max, container);
        let (base_size, mut growth_limit) = if is_col {
            (0.0, 0.0)
        } else {
            let base = resolve_breadth_px(&min_fn, container).unwrap_or(0.0);
            let limit = resolve_breadth_px(&max_fn, container).unwrap_or(f64::INFINITY);
            (base, limit)
        };
        if growth_limit < base_size {
            growth_limit = base_size;
        }
        tracks.push(TrackState {
            min_fn,
            max_fn,
            fit_limit,
            base_size,
            growth_limit,
            planned_increase: 0.0,
            item_incurred_increase: 0.0,
            infinitely_growable: false,
            collapsed: is_col,
        });
    }

    // ----- Step 2: Resolve Intrinsic Track Sizes (§11.5) -----
    // 2.1 Non-spanning items (span == 1).
    for item in contribs {
        if item.end <= item.start || item.end - item.start != 1 {
            continue;
        }
        let Some(t) = tracks.get_mut(item.start) else {
            continue;
        };
        if t.collapsed {
            continue;
        }
        let eff_min = if is_indefinite {
            let raw = item.min_content_contrib;
            if let Some(fl) = t.fit_limit {
                raw.min(fl).max(item.min_contrib)
            } else if t.growth_limit.is_finite() {
                raw.min(t.growth_limit).max(item.min_contrib)
            } else {
                raw
            }
        } else {
            item.min_contrib
        };
        match t.min_fn {
            TrackBreadth::Auto => t.base_size = t.base_size.max(eff_min),
            TrackBreadth::MinContent => t.base_size = t.base_size.max(item.min_content_contrib),
            TrackBreadth::MaxContent => t.base_size = t.base_size.max(item.max_content_contrib),
            _ => {}
        }
        let cur_limit = if t.growth_limit.is_finite() {
            t.growth_limit
        } else {
            0.0
        };
        match t.max_fn {
            TrackBreadth::MinContent => {
                t.growth_limit = cur_limit.max(item.min_content_contrib);
            }
            TrackBreadth::MaxContent | TrackBreadth::Auto => {
                let target = if let Some(fl) = t.fit_limit {
                    item.max_content_contrib.min(fl)
                } else {
                    item.max_content_contrib
                };
                t.growth_limit = cur_limit.max(target);
            }
            _ => {}
        }
        if t.growth_limit < t.base_size {
            t.growth_limit = t.base_size;
        }
    }

    // 2.2 Spanning items NOT spanning a flexible track, by ascending span.
    let mut non_flex_spans: Vec<usize> = Vec::new();
    let mut flex_spans: Vec<usize> = Vec::new();
    for (idx, item) in contribs.iter().enumerate() {
        if item.end > item.start + 1 && item.end <= n {
            let spans_flex = tracks[item.start..item.end]
                .iter()
                .any(|t| !t.collapsed && t.is_flex());
            if spans_flex {
                flex_spans.push(idx);
            } else {
                non_flex_spans.push(idx);
            }
        }
    }
    non_flex_spans.sort_by_key(|&idx| contribs[idx].end - contribs[idx].start);

    let mut pos = 0usize;
    while pos < non_flex_spans.len() {
        let span = contribs[non_flex_spans[pos]].end - contribs[non_flex_spans[pos]].start;
        let batch_start = pos;
        while pos < non_flex_spans.len()
            && contribs[non_flex_spans[pos]].end - contribs[non_flex_spans[pos]].start == span
        {
            pos += 1;
        }
        let batch = &non_flex_spans[batch_start..pos];

        // (a) Increase base sizes for intrinsic minimums (`auto`, `min-content`, `max-content`).
        distribute_batch_base(
            &mut tracks,
            contribs,
            batch,
            gap,
            |item, ts| {
                if is_indefinite {
                    let fixed_max = ts
                        .iter()
                        .all(|t| !t.collapsed && t.growth_limit.is_finite());
                    if fixed_max {
                        let sum_max: f64 = ts.iter().map(|t| t.growth_limit).sum();
                        item.min_content_contrib.min(sum_max).max(item.min_contrib)
                    } else {
                        item.min_content_contrib
                    }
                } else {
                    item.min_contrib
                }
            },
            |t| matches!(t.min_fn, TrackBreadth::Auto | TrackBreadth::MinContent),
        );
        distribute_batch_base(
            &mut tracks,
            contribs,
            batch,
            gap,
            |item, _| item.min_content_contrib,
            |t| matches!(t.min_fn, TrackBreadth::MinContent),
        );
        distribute_batch_base(
            &mut tracks,
            contribs,
            batch,
            gap,
            |item, _| item.max_content_contrib,
            |t| matches!(t.min_fn, TrackBreadth::MaxContent),
        );

        for t in &mut tracks {
            if t.growth_limit < t.base_size {
                t.growth_limit = t.base_size;
            }
        }

        // (b) Increase growth limits for `min-content`, then `max-content`/`auto`/`fit-content`.
        distribute_batch_limit(
            &mut tracks,
            contribs,
            batch,
            gap,
            |item| item.min_content_contrib,
            |t| matches!(t.max_fn, TrackBreadth::MinContent),
        );
        distribute_batch_limit(
            &mut tracks,
            contribs,
            batch,
            gap,
            |item| item.max_content_contrib,
            |t| matches!(t.max_fn, TrackBreadth::MaxContent | TrackBreadth::Auto),
        );
    }

    // 2.3 Spanning items that DO span a flexible track (§11.5.3).
    if !flex_spans.is_empty() {
        distribute_batch_base(
            &mut tracks,
            contribs,
            &flex_spans,
            gap,
            |item, _| {
                if is_indefinite {
                    item.min_content_contrib
                } else {
                    item.min_contrib
                }
            },
            |t| t.is_flex(),
        );
    }

    // 2.4 Finalize any remaining infinite growth limits (§11.5 step 4).
    for t in &mut tracks {
        if !t.growth_limit.is_finite() {
            t.growth_limit = t.base_size;
        }
        if t.growth_limit < t.base_size {
            t.growth_limit = t.base_size;
        }
    }

    // ----- Step 3: Maximize Tracks (§11.6) -----
    let total_gaps = active_gaps_in(&tracks, 0, n, gap);
    match mode {
        SizingMode::Definite(_) => {
            if let Some(cs) = container {
                let used: f64 = tracks.iter().map(|t| t.base_size).sum::<f64>() + total_gaps;
                let mut free = f64::from(cs) - used;
                if free > EPS {
                    let mut growable: Vec<usize> = tracks
                        .iter()
                        .enumerate()
                        .filter(|(_, t)| !t.collapsed && t.growth_limit > t.base_size + EPS)
                        .map(|(i, _)| i)
                        .collect();
                    while free > EPS && !growable.is_empty() {
                        let share = free / growable.len() as f64;
                        let mut next_growable = Vec::with_capacity(growable.len());
                        let mut spent = 0.0;
                        for &i in &growable {
                            let room = tracks[i].growth_limit - tracks[i].base_size;
                            if room <= share + EPS {
                                tracks[i].base_size = tracks[i].growth_limit;
                                spent += room;
                            } else {
                                tracks[i].base_size += share;
                                spent += share;
                                next_growable.push(i);
                            }
                        }
                        if spent <= EPS {
                            break;
                        }
                        free -= spent;
                        growable = next_growable;
                    }
                }
            }
        }
        SizingMode::IndefiniteMax => {
            for t in &mut tracks {
                if !t.collapsed {
                    t.base_size = t.base_size.max(t.growth_limit);
                }
            }
        }
        SizingMode::IndefiniteMin => {}
    }

    // ----- Step 4: Expand Flexible Tracks (§11.7) -----
    let flex_indices: Vec<usize> = tracks
        .iter()
        .enumerate()
        .filter(|(_, t)| !t.collapsed && t.is_flex())
        .map(|(i, _)| i)
        .collect();
    if !flex_indices.is_empty() {
        match mode {
            SizingMode::Definite(_) => {
                if let Some(cs) = container {
                    let fr_size = find_size_of_fr(&tracks, &flex_indices, f64::from(cs), total_gaps);
                    for &i in &flex_indices {
                        let target = tracks[i].flex_factor() * fr_size;
                        if target > tracks[i].base_size {
                            tracks[i].base_size = target;
                        }
                    }
                }
            }
            SizingMode::IndefiniteMax => {
                let mut fr_size = 0.0f64;
                for &i in &flex_indices {
                    let f = tracks[i].flex_factor();
                    if f > 0.0 {
                        fr_size = fr_size.max(tracks[i].base_size / f);
                    }
                }
                // §11.7.1: every item that crosses a flexible track, of any
                // span.
                for item in contribs.iter() {
                    if item.end <= item.start
                        || item.end > n
                        || !tracks[item.start..item.end]
                            .iter()
                            .any(|t| !t.collapsed && t.is_flex())
                    {
                        continue;
                    }
                    let span_gaps = active_gaps_in(&tracks, item.start, item.end, gap);
                    let item_flex: Vec<usize> = (item.start..item.end)
                        .filter(|&i| !tracks[i].collapsed && tracks[i].is_flex())
                        .collect();
                    let non_flex_sum: f64 = (item.start..item.end)
                        .filter(|&i| !tracks[i].collapsed && !tracks[i].is_flex())
                        .map(|i| tracks[i].base_size)
                        .sum();
                    let span_space = (item.max_content_contrib - non_flex_sum - span_gaps).max(0.0);
                    let span_fr = find_size_of_fr_subset(&tracks, &item_flex, span_space);
                    fr_size = fr_size.max(span_fr);
                }
                for &i in &flex_indices {
                    let target = tracks[i].flex_factor() * fr_size;
                    if target > tracks[i].base_size {
                        tracks[i].base_size = target;
                    }
                }
            }
            SizingMode::IndefiniteMin => {}
        }
    }

    // ----- Step 5: Stretch `auto` Tracks (§11.8) -----
    if stretch_auto && let Some(cs) = container {
        let used: f64 = tracks.iter().map(|t| t.base_size).sum::<f64>() + total_gaps;
        let free = f64::from(cs) - used;
        if free > EPS {
            let auto_indices: Vec<usize> = tracks
                .iter()
                .enumerate()
                .filter(|(_, t)| !t.collapsed && t.max_fn == TrackBreadth::Auto)
                .map(|(i, _)| i)
                .collect();
            if !auto_indices.is_empty() {
                let extra = free / auto_indices.len() as f64;
                for i in auto_indices {
                    tracks[i].base_size += extra;
                }
            }
        }
    }

    tracks
        .into_iter()
        .map(|t| {
            if t.collapsed {
                0.0
            } else {
                fin(t.base_size as f32).max(0.0)
            }
        })
        .collect()
}

/// CSS Grid §11.5.4 extra-space distribution into track base sizes.
fn distribute_batch_base(
    tracks: &mut [TrackState],
    contribs: &[ItemContrib],
    batch: &[usize],
    gap: f64,
    size_fn: impl Fn(&ItemContrib, &[TrackState]) -> f64,
    matches_track: impl Fn(&TrackState) -> bool,
) {
    for t in tracks.iter_mut() {
        t.planned_increase = 0.0;
    }
    for &idx in batch {
        let item = &contribs[idx];
        let span_gaps = active_gaps_in(tracks, item.start, item.end, gap);
        let spanned = &tracks[item.start..item.end];
        let needed = size_fn(item, spanned) - span_gaps;
        let current: f64 = spanned
            .iter()
            .filter(|t| !t.collapsed)
            .map(|t| t.base_size)
            .sum();
        let mut extra = needed - current;
        if extra <= EPS {
            continue;
        }
        let affected: Vec<usize> = (item.start..item.end)
            .filter(|&i| !tracks[i].collapsed && matches_track(&tracks[i]))
            .collect();
        if affected.is_empty() {
            continue;
        }
        for &i in &affected {
            tracks[i].item_incurred_increase = 0.0;
        }
        // First distribute up to each affected track's finite growth limit.
        let mut unfrozen: Vec<usize> = affected.clone();
        while extra > EPS && !unfrozen.is_empty() {
            let share = extra / unfrozen.len() as f64;
            let mut next = Vec::with_capacity(unfrozen.len());
            let mut spent = 0.0;
            for &i in &unfrozen {
                let limit = tracks[i].growth_limit;
                let cur = tracks[i].base_size + tracks[i].item_incurred_increase;
                if limit.is_finite() {
                    let room = (limit - cur).max(0.0);
                    if room <= share + EPS {
                        tracks[i].item_incurred_increase += room;
                        spent += room;
                    } else {
                        tracks[i].item_incurred_increase += share;
                        spent += share;
                        next.push(i);
                    }
                } else {
                    tracks[i].item_incurred_increase += share;
                    spent += share;
                    next.push(i);
                }
            }
            extra -= spent;
            if spent <= EPS {
                break;
            }
            unfrozen = next;
        }
        // Distribute any leftover beyond growth limits (preferring intrinsic max).
        if extra > EPS {
            let beyond: Vec<usize> = affected
                .iter()
                .copied()
                .filter(|&i| is_intrinsic_min(&tracks[i].max_fn, None))
                .collect();
            let targets = if beyond.is_empty() { &affected } else { &beyond };
            let share = extra / targets.len() as f64;
            for &i in targets {
                tracks[i].item_incurred_increase += share;
            }
        }
        for &i in &affected {
            tracks[i].planned_increase = tracks[i]
                .planned_increase
                .max(tracks[i].item_incurred_increase);
        }
    }
    for t in tracks.iter_mut() {
        t.base_size += t.planned_increase;
    }
}

/// CSS Grid §11.5.4 extra-space distribution into track growth limits.
fn distribute_batch_limit(
    tracks: &mut [TrackState],
    contribs: &[ItemContrib],
    batch: &[usize],
    gap: f64,
    size_fn: impl Fn(&ItemContrib) -> f64,
    matches_track: impl Fn(&TrackState) -> bool,
) {
    for t in tracks.iter_mut() {
        t.planned_increase = 0.0;
    }
    for &idx in batch {
        let item = &contribs[idx];
        let span_gaps = active_gaps_in(tracks, item.start, item.end, gap);
        let needed = size_fn(item) - span_gaps;
        let current: f64 = tracks[item.start..item.end]
            .iter()
            .filter(|t| !t.collapsed)
            .map(TrackState::effective_limit)
            .sum();
        let mut extra = needed - current;
        if extra <= EPS {
            continue;
        }
        let affected: Vec<usize> = (item.start..item.end)
            .filter(|&i| !tracks[i].collapsed && matches_track(&tracks[i]))
            .collect();
        if affected.is_empty() {
            continue;
        }
        for &i in &affected {
            tracks[i].item_incurred_increase = 0.0;
            if !tracks[i].growth_limit.is_finite() {
                tracks[i].growth_limit = tracks[i].base_size;
                tracks[i].infinitely_growable = true;
            }
        }
        // Distribute respecting `fit-content()` caps first.
        let mut unfrozen: Vec<usize> = affected.clone();
        while extra > EPS && !unfrozen.is_empty() {
            let share = extra / unfrozen.len() as f64;
            let mut next = Vec::with_capacity(unfrozen.len());
            let mut spent = 0.0;
            for &i in &unfrozen {
                let cur = tracks[i].growth_limit + tracks[i].item_incurred_increase;
                if let Some(fl) = tracks[i].fit_limit {
                    let room = (fl - cur).max(0.0);
                    if room <= share + EPS {
                        tracks[i].item_incurred_increase += room;
                        spent += room;
                    } else {
                        tracks[i].item_incurred_increase += share;
                        spent += share;
                        next.push(i);
                    }
                } else {
                    tracks[i].item_incurred_increase += share;
                    spent += share;
                    next.push(i);
                }
            }
            extra -= spent;
            if spent <= EPS {
                break;
            }
            unfrozen = next;
        }
        for &i in &affected {
            tracks[i].planned_increase = tracks[i]
                .planned_increase
                .max(tracks[i].item_incurred_increase);
        }
    }
    for t in tracks.iter_mut() {
        if t.planned_increase > 0.0 {
            if !t.growth_limit.is_finite() {
                t.growth_limit = t.base_size;
            }
            t.growth_limit += t.planned_increase;
        }
    }
}

/// CSS Grid §11.7.1: find the size of `1fr` across all flexible tracks given
/// `container_size` and `total_gaps`.
fn find_size_of_fr(
    tracks: &[TrackState],
    flex_indices: &[usize],
    container_size: f64,
    total_gaps: f64,
) -> f64 {
    let non_flex_sum: f64 = tracks
        .iter()
        .filter(|t| !t.collapsed && !t.is_flex())
        .map(|t| t.base_size)
        .sum();
    let space = (container_size - non_flex_sum - total_gaps).max(0.0);
    find_size_of_fr_subset(tracks, flex_indices, space)
}

fn find_size_of_fr_subset(tracks: &[TrackState], flex_indices: &[usize], space_to_fill: f64) -> f64 {
    if flex_indices.is_empty() || space_to_fill <= 0.0 {
        return 0.0;
    }
    let mut leftover = space_to_fill;
    let mut frozen = vec![false; flex_indices.len()];
    let max_iters = flex_indices.len().saturating_add(2);
    let mut hypothetical_fr = 0.0f64;

    for _ in 0..max_iters {
        let mut factor_sum = 0.0f64;
        for (k, &idx) in flex_indices.iter().enumerate() {
            if !frozen[k] {
                factor_sum += tracks[idx].flex_factor();
            }
        }
        if factor_sum <= 0.0 {
            return 0.0;
        }
        let denom = factor_sum.max(1.0);
        hypothetical_fr = (leftover / denom).max(0.0);

        let mut froze_any = false;
        for (k, &idx) in flex_indices.iter().enumerate() {
            if !frozen[k] && tracks[idx].flex_factor() * hypothetical_fr + EPS < tracks[idx].base_size
            {
                frozen[k] = true;
                leftover = (leftover - tracks[idx].base_size).max(0.0);
                froze_any = true;
            }
        }
        if !froze_any {
            break;
        }
    }
    if hypothetical_fr.is_finite() {
        hypothetical_fr.max(0.0)
    } else {
        0.0
    }
}

// ----- Content alignment (`justify-content`, `align-content`, §10.5) -----

#[derive(Clone, Copy, PartialEq, Eq)]
enum PackAlign {
    Start,
    End,
    Center,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

fn pack_justify_content(jc: JustifyContent, rtl: bool) -> PackAlign {
    match jc {
        JustifyContent::End | JustifyContent::FlexEnd => PackAlign::End,
        JustifyContent::Center => PackAlign::Center,
        JustifyContent::SpaceBetween => PackAlign::SpaceBetween,
        JustifyContent::SpaceAround => PackAlign::SpaceAround,
        JustifyContent::SpaceEvenly => PackAlign::SpaceEvenly,
        JustifyContent::Left => {
            if rtl {
                PackAlign::End
            } else {
                PackAlign::Start
            }
        }
        JustifyContent::Right => {
            if rtl {
                PackAlign::Start
            } else {
                PackAlign::End
            }
        }
        _ => PackAlign::Start,
    }
}

fn pack_align_content(ac: AlignContent) -> PackAlign {
    match ac {
        AlignContent::Normal
        | AlignContent::Stretch
        | AlignContent::Start
        | AlignContent::FlexStart
        | AlignContent::Baseline => PackAlign::Start,
        AlignContent::End | AlignContent::FlexEnd => PackAlign::End,
        AlignContent::Center => PackAlign::Center,
        AlignContent::SpaceBetween => PackAlign::SpaceBetween,
        AlignContent::SpaceAround => PackAlign::SpaceAround,
        AlignContent::SpaceEvenly => PackAlign::SpaceEvenly,
    }
}

fn pack_offsets(align: PackAlign, active_count: usize, free: f32) -> (f32, f32) {
    let free = fin(free);
    match align {
        PackAlign::Start => (0.0, 0.0),
        PackAlign::End => (free, 0.0),
        PackAlign::Center => (free / 2.0, 0.0),
        PackAlign::SpaceBetween => {
            if active_count <= 1 || free < 0.0 {
                (0.0, 0.0)
            } else {
                (0.0, free / (active_count - 1) as f32)
            }
        }
        // Their fallback is `safe center` (CSS Box Alignment 3 §5.3).
        PackAlign::SpaceAround => {
            if free < 0.0 {
                (0.0, 0.0)
            } else if active_count == 0 {
                (free / 2.0, 0.0)
            } else {
                let s = free / active_count as f32;
                (s / 2.0, s)
            }
        }
        PackAlign::SpaceEvenly => {
            if free < 0.0 {
                (0.0, 0.0)
            } else if active_count == 0 {
                (free / 2.0, 0.0)
            } else {
                let s = free / (active_count + 1) as f32;
                (s, s)
            }
        }
    }
}

/// Computes physical start position for each track in logical start→end order
/// (and mirrors right-to-left when `rtl` is true).
struct AxisGeometry {
    /// Physical start edge of track `i` relative to container content box.
    track_pos: Vec<f32>,
    track_size: Vec<f32>,
    collapsed: Vec<bool>,
    /// Logical start edge of line `l` (in `0..=n`) relative to container content
    /// box (for abspos grid-area edges).
    line_pos: Vec<f32>,
    rtl: bool,
    container_size: f32,
}

impl AxisGeometry {
    fn build(
        sizes: Vec<f32>,
        collapsed: Vec<bool>,
        container_size: f32,
        gap: f32,
        pack: PackAlign,
        rtl: bool,
    ) -> AxisGeometry {
        let n = sizes.len();
        let active_count = collapsed.iter().filter(|&&c| !c).count();
        let total_gaps = if active_count > 1 {
            gap * (active_count - 1) as f32
        } else {
            0.0
        };
        let used_sum: f32 = sizes.iter().sum::<f32>() + total_gaps;
        let free = fin(container_size - used_sum);
        let (lead, between) = pack_offsets(pack, active_count, free);
        let step_gap = fin(gap + between).max(0.0);

        let mut logical_pos = vec![0.0f32; n];
        let mut line_pos = vec![0.0f32; n + 1];
        let mut cursor = lead;
        let mut seen_active = 0usize;
        for i in 0..n {
            if collapsed[i] {
                logical_pos[i] = cursor;
                line_pos[i] = cursor;
            } else {
                if seen_active > 0 {
                    cursor += step_gap;
                }
                logical_pos[i] = cursor;
                line_pos[i] = cursor;
                cursor += sizes[i];
                seen_active += 1;
            }
        }
        line_pos[n] = cursor;

        let track_pos = if rtl {
            (0..n)
                .map(|i| fin(container_size - logical_pos[i] - sizes[i]))
                .collect()
        } else {
            logical_pos
        };
        AxisGeometry {
            track_pos,
            track_size: sizes,
            collapsed,
            line_pos,
            rtl,
            container_size,
        }
    }

    /// Physical `(start, size)` of grid area spanning tracks `[start..end)`.
    fn span_rect(&self, start: usize, end: usize) -> (f32, f32) {
        let n = self.track_size.len();
        if n == 0 || end <= start || start >= n {
            return (0.0, 0.0);
        }
        let end = end.min(n);
        let mut first_active = None;
        let mut last_active = None;
        for i in start..end {
            if !self.collapsed[i] {
                if first_active.is_none() {
                    first_active = Some(i);
                }
                last_active = Some(i);
            }
        }
        let (Some(fa), Some(la)) = (first_active, last_active) else {
            let p = self.track_pos[start];
            return (p, 0.0);
        };
        if !self.rtl {
            let s = self.track_pos[fa];
            let e = self.track_pos[la] + self.track_size[la];
            (s, (e - s).max(0.0))
        } else {
            let s = self.track_pos[la];
            let e = self.track_pos[fa] + self.track_size[fa];
            (s, (e - s).max(0.0))
        }
    }

    /// Physical position of grid line `line` (`0..=n`) when used as start or end
    /// edge of an abspos containing block.
    fn abs_line_edge(&self, line: usize, is_end: bool) -> f32 {
        let n = self.track_size.len();
        let line = line.min(n);
        let logical = if !is_end {
            // Start edge of track `line` (or end of grid if `line == n`).
            self.line_pos[line]
        } else if line > 0 {
            // End edge of track `line - 1`: subtract step_gap if track `line` follows.
            let mut prev = line - 1;
            while prev > 0 && self.collapsed[prev] {
                prev -= 1;
            }
            if !self.collapsed[prev] {
                self.line_pos[prev] + self.track_size[prev]
            } else {
                self.line_pos[line]
            }
        } else {
            self.line_pos[0]
        };
        if self.rtl {
            fin(self.container_size - logical)
        } else {
            fin(logical)
        }
    }

    fn total_span(&self, start: usize, end: usize) -> f32 {
        self.span_rect(start, end).1
    }
}

/// The size of tracks `start..end` when all of them have fixed sizes
/// (lengths, or percentages of a definite `basis`), with the gaps between.
fn fixed_span(
    tracks: &[TrackSize],
    collapsed: &[bool],
    start: usize,
    end: usize,
    gap: f32,
    basis: Option<f32>,
) -> Option<f32> {
    if start >= end || end > tracks.len() {
        return None;
    }
    let mut total = 0.0f32;
    for (index, track) in tracks.iter().enumerate().take(end).skip(start) {
        if collapsed.get(index).copied().unwrap_or(false) {
            continue;
        }
        let TrackSize::Breadth(TrackBreadth::Length(lp)) = track else {
            return None;
        };
        let size = match lp {
            LengthPercentage::Px(px) => *px,
            other => other.resolve(basis?),
        };
        total += fin(size).max(0.0);
    }
    Some(fin(total + gap * (end - start - 1) as f32).max(0.0))
}

// ----- Effective item alignment helpers -----

/// The used `justify-self` of a grid item: `auto` is the container's
/// `justify-items`; `self-start` and `self-end` become `start` or `end`
/// by the item's own direction; the baseline values (which need a
/// baseline in the row axis, that is a vertical writing mode) fall back
/// to `start` and `end` (CSS Box Alignment 3 §6.1, §9.3).
fn effective_justify(item: &ComputedStyle, container: &ComputedStyle) -> JustifyContent {
    let value = match item.flex.justify_self {
        JustifyContent::Auto => container.flex.justify_items,
        other => other,
    };
    used_justify(value, item, container)
}

/// [`effective_justify`] for an absolutely positioned child, whose `auto`
/// is `normal` (CSS Box Alignment 3 §6.1).
fn effective_justify_abs(item: &ComputedStyle, container: &ComputedStyle) -> JustifyContent {
    let value = match item.flex.justify_self {
        JustifyContent::Auto => JustifyContent::Normal,
        other => other,
    };
    used_justify(value, item, container)
}

fn used_justify(value: JustifyContent, item: &ComputedStyle, container: &ComputedStyle) -> JustifyContent {
    let same_direction = item.text.direction == container.text.direction;
    match value {
        JustifyContent::Auto => JustifyContent::Normal,
        JustifyContent::Baseline => JustifyContent::Start,
        JustifyContent::LastBaseline => JustifyContent::End,
        JustifyContent::SelfStart if same_direction => JustifyContent::Start,
        JustifyContent::SelfStart => JustifyContent::End,
        JustifyContent::SelfEnd if same_direction => JustifyContent::End,
        JustifyContent::SelfEnd => JustifyContent::Start,
        other => other,
    }
}

fn effective_align(item: &ComputedStyle, container: &ComputedStyle) -> AlignItems {
    match item.flex.align_self {
        AlignItems::Auto => container.flex.align_items,
        other => other,
    }
}

fn wants_grid_stretch_h(
    eff: JustifyContent,
    is_replaced_or_ratio: bool,
    width_is_auto: bool,
    ml_auto: bool,
    mr_auto: bool,
) -> bool {
    if !width_is_auto || ml_auto || mr_auto {
        return false;
    }
    if is_replaced_or_ratio {
        eff == JustifyContent::Stretch
    } else {
        matches!(eff, JustifyContent::Stretch | JustifyContent::Normal)
    }
}

fn wants_grid_stretch_v(
    eff: AlignItems,
    is_replaced_or_ratio: bool,
    height_is_auto: bool,
    mt_auto: bool,
    mb_auto: bool,
) -> bool {
    if !height_is_auto || mt_auto || mb_auto {
        return false;
    }
    if is_replaced_or_ratio {
        eff == AlignItems::Stretch
    } else {
        matches!(eff, AlignItems::Stretch | AlignItems::Normal | AlignItems::Auto)
    }
}

// ----- Layout integration -----

impl Layout<'_> {
    /// Lays out a grid container whose content width is `content_w` and
    /// containing block height is `cb_h`. Returns the border-box height.
    pub(crate) fn grid_in_box(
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
        let used_h = self.grid_contents(id, content_w, definite_h, min_height, max_height);
        let border_h = fin(used_h + edges.v_inset()).max(0.0);
        self.t.boxes[id as usize].h = border_h;
        border_h
    }

    /// Runs CSS Grid Level 1 layout inside container `id`. Returns the
    /// container's used content-box height.
    pub(crate) fn grid_contents(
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
        // Absolutely positioned descendants noted while the items are laid
        // out start here (§9.1: those whose containing block is this grid
        // container are placed in its grid too).
        let abs_mark = self.pending_abs.len();

        let (col_gap, row_gap) = self.grid_gaps(id, Some(content_w), definite_h);
        let (justify_content, align_content, rtl) = {
            let s = self.t.style(id);
            (
                s.flex.justify_content,
                s.flex.align_content,
                s.text.direction == Direction::Rtl,
            )
        };

        // ----- Stage 1 & 2: Explicit track expansion + item placement (§7, §8) -----
        let placed = self.place_grid(
            id,
            Some(content_w),
            content_w,
            Some(content_w),
            definite_h,
            min_h,
            max_h,
            col_gap,
            row_gap,
        );

        // ----- Stage 3a: Column track sizing (§11) -----
        // A subgrid's columns are its parent's (CSS Grid 2 §9).
        let given_cols = self.given_subgrid_sizes(id, 0, placed.col_tracks.len());
        let col_pack = if given_cols.is_some() {
            PackAlign::Start
        } else {
            pack_justify_content(justify_content, rtl)
        };
        let col_sizes = match given_cols {
            Some(sizes) => sizes,
            None => {
                let col_contribs =
                    self.grid_column_contribs(&placed, Some(content_w), definite_h, row_gap);
                let stretch_cols = matches!(
                    justify_content,
                    JustifyContent::Stretch | JustifyContent::Normal
                );
                size_tracks(
                    &placed.col_tracks,
                    &placed.col_collapsed,
                    &col_contribs,
                    SizingMode::definite(content_w),
                    col_gap,
                    stretch_cols,
                )
            }
        };
        let col_geom = AxisGeometry::build(
            col_sizes,
            placed.col_collapsed.clone(),
            content_w,
            col_gap,
            col_pack,
            rtl,
        );

        // ----- Stage 3b: Row track sizing (§11) -----
        let given_rows = self.given_subgrid_sizes(id, 1, placed.row_tracks.len());
        let row_contribs = if given_rows.is_some() {
            Vec::new()
        } else {
            self.grid_row_contribs(id, &placed, &col_geom, content_w, definite_h)
        };
        let stretch_rows = matches!(align_content, AlignContent::Stretch | AlignContent::Normal);
        let row_mode = match definite_h {
            Some(h) => SizingMode::definite(h),
            None => SizingMode::IndefiniteMax,
        };
        let rows_given = given_rows.is_some();
        let row_sizes = match given_rows {
            Some(sizes) => sizes,
            None => size_tracks(
                &placed.row_tracks,
                &placed.row_collapsed,
                &row_contribs,
                row_mode,
                row_gap,
                stretch_rows,
            ),
        };

        let active_rows = placed.row_collapsed.iter().filter(|&&c| !c).count();
        let total_row_gaps = if active_rows > 1 {
            row_gap * (active_rows - 1) as f32
        } else {
            0.0
        };
        let natural_h: f32 = row_sizes.iter().sum::<f32>() + total_row_gaps;
        let final_content_h = match definite_h {
            Some(h) => h,
            None => Self::clamp(natural_h, min_h, max_h),
        };
        let final_content_h = fin(final_content_h).max(0.0);
        // Flexible rows sized without a definite height make the grid its
        // height; they are then sized again with that height as the
        // definite free space (CSS Grid 2 §11.7, as browsers do).
        let has_flex_rows = !rows_given
            && definite_h.is_none()
            && placed.row_tracks.iter().any(|track| {
                matches!(
                    track,
                    TrackSize::Breadth(TrackBreadth::Fr(_)) | TrackSize::MinMax(_, TrackBreadth::Fr(_))
                )
            });
        // A `min-height` taller than the rows is free space the rows are
        // sized with too (§11.8: `auto` rows stretch into it).
        let row_sizes = if has_flex_rows
            || (!rows_given
                && definite_h.is_none()
                && stretch_rows
                && final_content_h > natural_h + 0.01)
        {
            size_tracks(
                &placed.row_tracks,
                &placed.row_collapsed,
                &row_contribs,
                SizingMode::definite(final_content_h),
                row_gap,
                stretch_rows,
            )
        } else {
            row_sizes
        };

        let row_geom = AxisGeometry::build(
            row_sizes,
            placed.row_collapsed.clone(),
            final_content_h,
            row_gap,
            if rows_given {
                PackAlign::Start
            } else {
                pack_align_content(align_content)
            },
            false,
        );

        // ----- Stage 4 & 5: Final item layout, baselines & alignment (§10) -----
        let (inset_l, inset_t, bor_l, bor_t, bor_r, bor_b) = {
            let b = &self.t.boxes[id as usize];
            (
                b.inset(LEFT),
                b.inset(TOP),
                b.bor[LEFT],
                b.bor[TOP],
                b.bor[RIGHT],
                b.bor[BOTTOM],
            )
        };

        struct LaidItem {
            id: BoxId,
            kind: Kind,
            row_start: usize,
            row_end: usize,
            col_start: usize,
            area_x: f32,
            area_y: f32,
            area_w: f32,
            area_h: f32,
            edges: Edges,
            used_w: f32,
            used_h: f32,
            eff_justify: JustifyContent,
            eff_align: AlignItems,
            first_baseline: f32,
            last_baseline: f32,
        }

        let mut laid_items: Vec<LaidItem> = Vec::with_capacity(placed.items.len());
        for item in &placed.items {
            let (area_x, area_w) = col_geom.span_rect(item.col_start, item.col_end);
            let (area_y, area_h) = row_geom.span_rect(item.row_start, item.row_end);
            let edges = self.edges(item.id, area_w);
            if item.sub != 0 {
                self.give_subgrid_tracks(id, item, &edges, Some(&col_geom), Some(&row_geom));
            }
            let (eff_justify, eff_align, used_w, target_h, definite_item_h, min_ih, max_ih) =
                self.resolve_grid_item_size(id, item.id, item.kind, &edges, area_w, area_h);

            let measure = self.layout_grid_item(
                item.id,
                item.kind,
                &edges,
                used_w,
                target_h,
                definite_item_h,
                min_ih,
                max_ih,
                area_w,
            );
            laid_items.push(LaidItem {
                id: item.id,
                kind: item.kind,
                row_start: item.row_start,
                row_end: item.row_end,
                col_start: item.col_start,
                area_x,
                area_y,
                area_w,
                area_h,
                edges,
                used_w,
                used_h: measure.content_h,
                eff_justify,
                eff_align,
                first_baseline: measure.first_baseline,
                last_baseline: measure.last_baseline,
            });
        }

        // Compute per-row baseline ascents for `align-self: baseline` / `last baseline`.
        let num_rows = placed.row_tracks.len();
        let mut row_first_ascent = vec![0.0f32; num_rows];
        let mut row_has_first_bl = vec![false; num_rows];
        let mut row_last_descent = vec![0.0f32; num_rows];
        let mut row_has_last_bl = vec![false; num_rows];

        let item_bl = |this: &Self, li: &LaidItem, last: bool| -> f32 {
            let raw = if last {
                li.last_baseline
            } else {
                li.first_baseline
            };
            let border_h = li.used_h + li.edges.v_inset();
            if !raw.is_nan() {
                if li.kind == Kind::Block {
                    let s = this.t.style(li.id);
                    let clips = s.layout.overflow_x != Overflow::Visible
                        || s.layout.overflow_y != Overflow::Visible;
                    if clips {
                        return border_h + li.edges.m(BOTTOM);
                    }
                }
                raw
            } else {
                border_h + li.edges.m(BOTTOM)
            }
        };

        for li in &laid_items {
            if li.edges.margin[TOP].is_none() || li.edges.margin[BOTTOM].is_none() {
                continue;
            }
            if li.eff_align == AlignItems::Baseline && li.row_start < num_rows {
                let asc = li.edges.m(TOP) + item_bl(self, li, false);
                if !row_has_first_bl[li.row_start] || asc > row_first_ascent[li.row_start] {
                    row_first_ascent[li.row_start] = asc;
                    row_has_first_bl[li.row_start] = true;
                }
            } else if li.eff_align == AlignItems::LastBaseline
                && li.row_end > 0
                && li.row_end <= num_rows
            {
                let r = li.row_end - 1;
                let border_h = li.used_h + li.edges.v_inset();
                let desc = (border_h + li.edges.m(BOTTOM)) - item_bl(self, li, true);
                if !row_has_last_bl[r] || desc > row_last_descent[r] {
                    row_last_descent[r] = desc;
                    row_has_last_bl[r] = true;
                }
            }
        }

        // Position each item inside its grid area + apply relative offset.
        for li in &laid_items {
            let border_w = li.used_w + li.edges.h_inset();
            let border_h = li.used_h + li.edges.v_inset();

            // Horizontal alignment (auto margins win over justify-self).
            let (ml_opt, mr_opt) = (li.edges.margin[LEFT], li.edges.margin[RIGHT]);
            let free_x = fin(li.area_w - border_w - ml_opt.unwrap_or(0.0) - mr_opt.unwrap_or(0.0));
            let (phys_x, ml_used, mr_used) = if ml_opt.is_none() || mr_opt.is_none() {
                if free_x > 0.0 {
                    match (ml_opt, mr_opt) {
                        (None, None) => {
                            let half = free_x / 2.0;
                            (li.area_x + half, half, free_x - half)
                        }
                        (None, Some(mr)) => (li.area_x + free_x, free_x, mr),
                        (Some(ml), None) => (li.area_x + ml, ml, free_x),
                        (Some(ml), Some(mr)) => (li.area_x + ml, ml, mr),
                    }
                } else {
                    let ml = ml_opt.unwrap_or(0.0);
                    let mr = mr_opt.unwrap_or(0.0);
                    if rtl {
                        (li.area_x + li.area_w - mr - border_w, ml, mr)
                    } else {
                        (li.area_x + ml, ml, mr)
                    }
                }
            } else {
                let ml = ml_opt.unwrap_or(0.0);
                let mr = mr_opt.unwrap_or(0.0);
                let place_left = || li.area_x + ml;
                let place_right = || li.area_x + li.area_w - mr - border_w;
                let x = match li.eff_justify {
                    JustifyContent::Left => place_left(),
                    JustifyContent::Right => place_right(),
                    JustifyContent::Center => li.area_x + ml + free_x / 2.0,
                    JustifyContent::End | JustifyContent::FlexEnd => {
                        if rtl { place_left() } else { place_right() }
                    }
                    _ => {
                        if rtl { place_right() } else { place_left() }
                    }
                };
                (x, ml, mr)
            };

            // Vertical alignment (auto margins win over align-self).
            let (mt_opt, mb_opt) = (li.edges.margin[TOP], li.edges.margin[BOTTOM]);
            let free_y = fin(li.area_h - border_h - mt_opt.unwrap_or(0.0) - mb_opt.unwrap_or(0.0));
            let (phys_y, mt_used, mb_used) = if mt_opt.is_none() || mb_opt.is_none() {
                if free_y > 0.0 {
                    match (mt_opt, mb_opt) {
                        (None, None) => {
                            let half = free_y / 2.0;
                            (li.area_y + half, half, free_y - half)
                        }
                        (None, Some(mb)) => (li.area_y + free_y, free_y, mb),
                        (Some(mt), None) => (li.area_y + mt, mt, free_y),
                        (Some(mt), Some(mb)) => (li.area_y + mt, mt, mb),
                    }
                } else {
                    let mt = mt_opt.unwrap_or(0.0);
                    let mb = mb_opt.unwrap_or(0.0);
                    (li.area_y + mt, mt, mb)
                }
            } else {
                let mt = mt_opt.unwrap_or(0.0);
                let mb = mb_opt.unwrap_or(0.0);
                let y = match li.eff_align {
                    AlignItems::Center => li.area_y + mt + free_y / 2.0,
                    AlignItems::End | AlignItems::FlexEnd | AlignItems::SelfEnd => {
                        li.area_y + li.area_h - mb - border_h
                    }
                    AlignItems::Baseline if li.row_start < num_rows && row_has_first_bl[li.row_start] => {
                        let bl = item_bl(self, li, false);
                        li.area_y + row_first_ascent[li.row_start] - bl
                    }
                    AlignItems::LastBaseline
                        if li.row_end > 0
                            && li.row_end <= num_rows
                            && row_has_last_bl[li.row_end - 1] =>
                    {
                        let r = li.row_end - 1;
                        let bl = item_bl(self, li, true);
                        li.area_y + li.area_h - row_last_descent[r] - bl
                    }
                    _ => li.area_y + mt,
                };
                (y, mt, mb)
            };

            {
                let b = &mut self.t.boxes[li.id as usize];
                b.x = fin(inset_l + phys_x);
                b.y = fin(inset_t + phys_y);
                b.margin = [fin(mt_used), fin(mr_used), fin(mb_used), fin(ml_used)];
                b.flags |= flag::PLACED;
            }
            let rel_cb = Cb {
                w: li.area_w,
                h: Some(li.area_h),
                bx: 0.0,
                by: 0.0,
                px: inset_l + li.area_x,
                py: inset_t + li.area_y,
                rtl,
            };
            self.relative_offset(li.id, &rel_cb);
        }

        // ----- Container baselines (§10.6) -----
        let (first_bl, last_bl) = if laid_items.is_empty() {
            (f32::NAN, f32::NAN)
        } else {
            let min_row = laid_items.iter().map(|i| i.row_start).min().unwrap_or(0);
            let max_row = laid_items.iter().map(|i| i.row_end).max().unwrap_or(0);
            let first_item = laid_items
                .iter()
                .filter(|i| i.row_start == min_row)
                .min_by_key(|i| {
                    let prio = if i.eff_align == AlignItems::Baseline { 0u8 } else { 1u8 };
                    (prio, i.col_start)
                });
            let last_item = laid_items
                .iter()
                .filter(|i| i.row_end == max_row)
                .max_by_key(|i| {
                    let prio = if i.eff_align == AlignItems::LastBaseline { 1u8 } else { 0u8 };
                    (prio, i.col_start)
                });
            let first = first_item.map_or(f32::NAN, |li| {
                let b = &self.t.boxes[li.id as usize];
                b.y + item_bl(self, li, false)
            });
            let last = last_item.map_or(f32::NAN, |li| {
                let b = &self.t.boxes[li.id as usize];
                b.y + item_bl(self, li, true)
            });
            (first, last)
        };
        {
            let b = &mut self.t.boxes[id as usize];
            b.first_baseline = first_bl;
            b.last_baseline = last_bl;
        }

        // ----- Out-of-flow abspos children (§9) -----
        let mut abs_targets: Vec<(BoxId, Option<usize>)> = Vec::new();
        if self.probe_depth == 0 {
            abs_targets.extend(placed.abs_children.iter().map(|&abs_id| (abs_id, None)));
            for index in abs_mark..self.pending_abs.len() {
                let pending = &self.pending_abs[index];
                // A child of a nested grid (a subgrid's lines are not
                // done) keeps the padding box.
                let parent = self.t.boxes[pending.box_id as usize].parent;
                if pending.cb == id
                    && pending.grid_cb.is_none()
                    && parent != id
                    && parent != NIL
                    && self.t.boxes[parent as usize].kind != Kind::Grid
                {
                    abs_targets.push((pending.box_id, Some(index)));
                }
            }
        }
        if !abs_targets.is_empty() {
            let border_w = fin(content_w + self.t.boxes[id as usize].inset(LEFT) + self.t.boxes[id as usize].inset(RIGHT));
            let border_h = fin(final_content_h + self.t.boxes[id as usize].inset(TOP) + self.t.boxes[id as usize].inset(BOTTOM));
            let pad_left = bor_l;
            let pad_top = bor_t;
            let pad_right = (border_w - bor_r).max(pad_left);
            let pad_bottom = (border_h - bor_b).max(pad_top);

            for &(abs_id, descendant) in &abs_targets {
                let (cs, ce, rs, re, eff_j, eff_a) = {
                    let s = self.t.style(abs_id);
                    let p = self.t.style(id);
                    let g = s.grid();
                    (
                        g.column_start.clone(),
                        g.column_end.clone(),
                        g.row_start.clone(),
                        g.row_end.clone(),
                        effective_justify_abs(s, p),
                        effective_align(s, p),
                    )
                };

                let grid_is_cb = descendant.is_some() || {
                    let st = self.t.style(id);
                    let has_transform_or_filter = !st.transform().is_none()
                        || (!self.t.boxes[id as usize].has(flag::ROOT) && !st.filter().is_none());
                    if self.t.boxes[abs_id as usize].has(flag::FIXED) {
                        has_transform_or_filter
                    } else {
                        has_transform_or_filter
                            || self.t.boxes[id as usize].has(flag::REL | flag::ABS | flag::FIXED)
                    }
                };
                let resolve_abs_axis = |start_line: &GridLine,
                                        end_line: &GridLine,
                                        explicit_n: usize,
                                        line_names: &[Vec<Arc<str>>],
                                        origin: i32,
                                        geom: &AxisGeometry,
                                        inset_start: f32,
                                        pad_start: f32,
                                        pad_end: f32,
                                        content_size: f32|
                 -> (f32, f32, bool) {
                    if start_line.is_auto() && end_line.is_auto() {
                        // §9.4: the static position is found as if the box
                        // were the only item of a grid area: the grid
                        // container's padding box when it is the containing
                        // block, else (as browsers do) its content box.
                        return if grid_is_cb {
                            (pad_start, (pad_end - pad_start).max(0.0), false)
                        } else {
                            (inset_start, content_size, false)
                        };
                    }
                    let n = geom.track_size.len();
                    let s_raw = resolve_definite_line(start_line, false, explicit_n, line_names);
                    let e_raw = resolve_definite_line(end_line, true, explicit_n, line_names);
                    let (s_idx, e_idx) = match (s_raw, e_raw) {
                        (Some(mut s), Some(mut e)) => {
                            if s > e {
                                std::mem::swap(&mut s, &mut e);
                            }
                            (Some(s), Some(e))
                        }
                        (Some(s), None) => match end_line {
                            GridLine::Span { count, name } => {
                                let e = resolve_span_from(
                                    s,
                                    *count,
                                    name.as_deref(),
                                    true,
                                    explicit_n,
                                    line_names,
                                );
                                (Some(s), Some(e))
                            }
                            _ => (Some(s), None),
                        },
                        (None, Some(e)) => match start_line {
                            GridLine::Span { count, name } => {
                                let s = resolve_span_from(
                                    e,
                                    *count,
                                    name.as_deref(),
                                    false,
                                    explicit_n,
                                    line_names,
                                );
                                (Some(s), Some(e))
                            }
                            _ => (None, Some(e)),
                        },
                        // §9.4: the padding box, as if it were the only item of a
                        // grid area that is the padding box.
                        (None, None) => return (pad_start, (pad_end - pad_start).max(0.0), false),
                    };
                    let to_idx = |signed: i32| -> usize {
                        (signed - origin).clamp(0, n as i32) as usize
                    };
                    let edge_a = match s_idx {
                        Some(s) => inset_start + geom.abs_line_edge(to_idx(s), false),
                        None => {
                            if geom.rtl { pad_end } else { pad_start }
                        }
                    };
                    let edge_b = match e_idx {
                        Some(e) => inset_start + geom.abs_line_edge(to_idx(e), true),
                        None => {
                            if geom.rtl { pad_start } else { pad_end }
                        }
                    };
                    let (lo, hi) = if edge_a <= edge_b {
                        (edge_a, edge_b)
                    } else {
                        (edge_b, edge_a)
                    };
                    (lo, (hi - lo).max(0.0), true)
                };

                let (ax, aw, has_col) = resolve_abs_axis(
                    &cs,
                    &ce,
                    placed.explicit_cols,
                    &placed.col_line_names,
                    placed.col_origin,
                    &col_geom,
                    inset_l,
                    pad_left,
                    pad_right,
                    content_w,
                );
                let (ay, ah, has_row) = resolve_abs_axis(
                    &rs,
                    &re,
                    placed.explicit_rows,
                    &placed.row_line_names,
                    placed.row_origin,
                    &row_geom,
                    inset_t,
                    pad_top,
                    pad_bottom,
                    final_content_h,
                );

                let horiz: u8 = match eff_j {
                    JustifyContent::Center => 1,
                    JustifyContent::Right => 2,
                    JustifyContent::Left => 0,
                    JustifyContent::End | JustifyContent::FlexEnd => if rtl { 0 } else { 2 },
                    _ => if rtl { 2 } else { 0 },
                };
                let vert: u8 = match eff_a {
                    AlignItems::Center => 1,
                    AlignItems::End | AlignItems::FlexEnd | AlignItems::SelfEnd | AlignItems::LastBaseline => 2,
                    _ => 0,
                };

                let grid_cb = if has_col || has_row {
                    let cb_x = if has_col { ax } else { pad_left };
                    let cb_w = if has_col { aw } else { (pad_right - pad_left).max(0.0) };
                    let cb_y = if has_row { ay } else { pad_top };
                    let cb_h = if has_row { ah } else { (pad_bottom - pad_top).max(0.0) };
                    Some([cb_x, cb_y, cb_w, cb_h])
                } else {
                    None
                };
                if let Some(index) = descendant {
                    // A line outside the grid makes the whole placement
                    // `auto` here (§9.1), as browsers do for descendants.
                    let inside = |line: &GridLine, is_end: bool, explicit_n: usize, names: &[Vec<Arc<str>>], origin: i32, n: usize| {
                        match resolve_definite_line(line, is_end, explicit_n, names) {
                            Some(signed) => (origin..=origin + n as i32).contains(&signed),
                            None => true,
                        }
                    };
                    let (cols_n, rows_n) = (col_geom.track_size.len(), row_geom.track_size.len());
                    let valid = inside(&cs, false, placed.explicit_cols, &placed.col_line_names, placed.col_origin, cols_n)
                        && inside(&ce, true, placed.explicit_cols, &placed.col_line_names, placed.col_origin, cols_n)
                        && inside(&rs, false, placed.explicit_rows, &placed.row_line_names, placed.row_origin, rows_n)
                        && inside(&re, true, placed.explicit_rows, &placed.row_line_names, placed.row_origin, rows_n);
                    let grid_cb = if valid { grid_cb } else { None };
                    // Its static position stays where it was noted.
                    if let Some(pending) = self.pending_abs.get_mut(index) {
                        pending.grid_cb = grid_cb;
                    }
                    continue;
                }

                self.note_abs_grid(
                    abs_id,
                    id,
                    ax,
                    ay,
                    FlexStaticAlign {
                        horiz,
                        vert,
                        cw: aw,
                        ch: ah,
                    },
                    grid_cb,
                );
            }
        }

        final_content_h
    }

    /// Preferred minimum and preferred width of a grid container's content box.
    pub(crate) fn grid_intrinsic(&mut self, id: BoxId) -> [f32; 2] {
        let (col_gap, row_gap) = self.grid_gaps(id, None, None);
        let placed = self.place_grid(id, None, 0.0, None, None, 0.0, None, col_gap, row_gap);
        let col_contribs = self.grid_column_contribs(&placed, None, None, row_gap);

        let active_cols = placed.col_collapsed.iter().filter(|&&c| !c).count();
        let total_gaps = if active_cols > 1 {
            col_gap * (active_cols - 1) as f32
        } else {
            0.0
        };

        let min_sizes = size_tracks(
            &placed.col_tracks,
            &placed.col_collapsed,
            &col_contribs,
            SizingMode::IndefiniteMin,
            col_gap,
            false,
        );
        let max_sizes = size_tracks(
            &placed.col_tracks,
            &placed.col_collapsed,
            &col_contribs,
            SizingMode::IndefiniteMax,
            col_gap,
            false,
        );
        let min_w: f32 = min_sizes.iter().sum::<f32>() + total_gaps;
        let max_w: f32 = max_sizes.iter().sum::<f32>() + total_gaps;
        let min_w = fin(min_w).max(0.0);
        let max_w = fin(max_w).max(min_w);
        [min_w, max_w]
    }

    /// Expands explicit tracks and runs CSS Grid §8.5 placement.
    #[allow(clippy::too_many_arguments)]
    fn place_grid(
        &mut self,
        id: BoxId,
        avail_w: Option<f32>,
        min_w: f32,
        max_w: Option<f32>,
        avail_h: Option<f32>,
        min_h: f32,
        max_h: Option<f32>,
        col_gap: f32,
        row_gap: f32,
    ) -> PlacedGrid {
        let (tpl_cols, tpl_rows, areas, auto_cols, auto_rows, auto_flow) = {
            let g = self.t.style(id).grid();
            (
                g.template_columns.clone(),
                g.template_rows.clone(),
                g.template_areas.clone(),
                g.auto_columns.clone(),
                g.auto_rows.clone(),
                g.auto_flow,
            )
        };

        // In an axis it is a subgrid in, its tracks are its parent's
        // (CSS Grid 2 §9): as many as it spans, named by both.
        let own_sub = self.own_subgrid_axes(id);
        let exp_cols = match &own_sub[0] {
            Some((tracks, names)) => {
                subgrid::expand_subgrid_axis(tpl_cols.subgrid(), names, &areas, true, tracks)
            }
            None => expand_axis(&tpl_cols, &areas, true, avail_w, min_w, max_w, col_gap),
        };
        let exp_rows = match &own_sub[1] {
            Some((tracks, names)) => {
                subgrid::expand_subgrid_axis(tpl_rows.subgrid(), names, &areas, false, tracks)
            }
            None => expand_axis(&tpl_rows, &areas, false, avail_h, min_h, max_h, row_gap),
        };
        let sub_cols = own_sub[0].as_ref().map(|(tracks, _)| tracks.len().max(1) as i32);
        let sub_rows = own_sub[1].as_ref().map(|(tracks, _)| tracks.len().max(1) as i32);
        let explicit_cols = exp_cols.tracks.len();
        let explicit_rows = exp_rows.tracks.len();

        // Collect children, stable-sorted by `order`.
        struct RawItem {
            id: BoxId,
            kind: Kind,
            order: i32,
            sub: u8,
            col_p: AxisPlacement,
            row_p: AxisPlacement,
            placed: Option<(i32, i32, i32, i32)>, // (r0, r1, c0, c1)
        }

        let mut raw_items: Vec<RawItem> = Vec::new();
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
            let sub = self.subgrid_candidate(child, id);
            let swap = sub != 0 && self.subgrid_swapped(child);
            let s = self.t.style(child);
            let g = s.grid();
            // The subgrid's own axis along these columns and rows.
            let (along_cols, along_rows) = if swap {
                (&g.template_rows, &g.template_columns)
            } else {
                (&g.template_columns, &g.template_rows)
            };
            let (cs_line, ce_line) = subgrid::span_lines(
                &g.column_start,
                &g.column_end,
                (sub & 1 != 0).then(|| along_cols.subgrid()).flatten(),
            );
            let (rs_line, re_line) = subgrid::span_lines(
                &g.row_start,
                &g.row_end,
                (sub & 2 != 0).then(|| along_rows.subgrid()).flatten(),
            );
            let col_p = subgrid::clamp_auto_span(
                resolve_axis_placement(&cs_line, &ce_line, explicit_cols, &exp_cols.line_names),
                sub_cols,
            );
            let row_p = subgrid::clamp_auto_span(
                resolve_axis_placement(&rs_line, &re_line, explicit_rows, &exp_rows.line_names),
                sub_rows,
            );
            raw_items.push(RawItem {
                id: child,
                kind,
                order: s.flex.order,
                sub,
                col_p,
                row_p,
                placed: None,
            });
            child = next;
        }
        raw_items.sort_by_key(|it| it.order);

        let is_col_flow = auto_flow.is_column();
        let is_dense = auto_flow.is_dense();
        let mut occ = Occupancy::default();

        // Track bounds in (major, minor) coordinates.
        let explicit_major = if is_col_flow { explicit_cols } else { explicit_rows } as i32;
        let explicit_minor = if is_col_flow { explicit_rows } else { explicit_cols } as i32;
        let mut min_major = 0i32;
        let mut max_major = explicit_major;
        let mut min_minor = 0i32;
        let mut max_minor = explicit_minor;

        let major_minor_of = |it: &RawItem| -> (AxisPlacement, AxisPlacement) {
            if is_col_flow {
                (it.col_p, it.row_p)
            } else {
                (it.row_p, it.col_p)
            }
        };
        let store_placed = |it: &mut RawItem, m0: i32, m1: i32, n0: i32, n1: i32| {
            it.placed = Some(if is_col_flow {
                (n0, n1, m0, m1)
            } else {
                (m0, m1, n0, n1)
            });
        };

        // Step 1: Position items with definite position on BOTH axes.
        for it in &mut raw_items {
            if let (AxisPlacement::Definite(m0, m1), AxisPlacement::Definite(n0, n1)) =
                major_minor_of(it)
            {
                occ.mark(m0, m1, n0, n1);
                min_major = min_major.min(m0);
                max_major = max_major.max(m1);
                min_minor = min_minor.min(n0);
                max_minor = max_minor.max(n1);
                store_placed(it, m0, m1, n0, n1);
            }
        }

        // Step 2: Position items with definite MAJOR axis and auto MINOR axis.
        let mut sparse_minor_cursor: HashMap<i32, i32> = HashMap::new();
        for it in &mut raw_items {
            if it.placed.is_some() {
                continue;
            }
            if let (AxisPlacement::Definite(m0, m1), AxisPlacement::Auto { span: minor_span }) =
                major_minor_of(it)
            {
                let start_n = if is_dense {
                    min_minor
                } else {
                    *sparse_minor_cursor.get(&m0).unwrap_or(&min_minor)
                };
                let n0 = occ
                    .find_free_minor(m0, m1, start_n, minor_span, None)
                    .unwrap_or(start_n);
                let n1 = n0.saturating_add(minor_span);
                occ.mark(m0, m1, n0, n1);
                min_major = min_major.min(m0);
                max_major = max_major.max(m1);
                min_minor = min_minor.min(n0);
                max_minor = max_minor.max(n1);
                if !is_dense {
                    sparse_minor_cursor.insert(m0, n1);
                }
                store_placed(it, m0, m1, n0, n1);
            }
        }

        // Step 3: Determine minor-axis size of implicit grid.
        let mut max_span_minor = 1i32;
        for it in &raw_items {
            if it.placed.is_none() {
                match major_minor_of(it).1 {
                    AxisPlacement::Auto { span } => max_span_minor = max_span_minor.max(span),
                    AxisPlacement::Definite(n0, n1) => {
                        min_minor = min_minor.min(n0);
                        max_minor = max_minor.max(n1);
                    }
                }
            }
        }
        let implicit_minor_start = min_minor;
        let implicit_minor_end = max_minor.max(implicit_minor_start.saturating_add(max_span_minor));
        max_minor = implicit_minor_end;

        // Step 4: Position remaining items using the auto-placement cursor.
        let mut cursor_major = min_major;
        let mut cursor_minor = implicit_minor_start;

        for it in &mut raw_items {
            if it.placed.is_some() {
                continue;
            }
            match major_minor_of(it) {
                (AxisPlacement::Auto { span: major_span }, AxisPlacement::Definite(n0, n1)) => {
                    let start_m = if is_dense {
                        min_major
                    } else {
                        if n0 < cursor_minor {
                            cursor_major = cursor_major.saturating_add(1);
                        }
                        cursor_minor = n0;
                        cursor_major
                    };
                    let m0 = occ.find_free_major(start_m, major_span, n0, n1);
                    let m1 = m0.saturating_add(major_span);
                    occ.mark(m0, m1, n0, n1);
                    min_major = min_major.min(m0);
                    max_major = max_major.max(m1);
                    if !is_dense {
                        cursor_major = m0;
                        cursor_minor = n0;
                    }
                    store_placed(it, m0, m1, n0, n1);
                }
                (
                    AxisPlacement::Auto { span: major_span },
                    AxisPlacement::Auto { span: minor_span },
                ) => {
                    let (mut m, mut n) = if is_dense {
                        (min_major, implicit_minor_start)
                    } else {
                        (cursor_major, cursor_minor)
                    };
                    let max_search_m = m.saturating_add(MAX_GRID_TRACKS as i32);
                    let placed_pos = loop {
                        if let Some(found_n) = occ.find_free_minor(
                            m,
                            m.saturating_add(major_span),
                            n,
                            minor_span,
                            Some(implicit_minor_end),
                        ) {
                            break (m, found_n);
                        }
                        m = m.saturating_add(1);
                        n = implicit_minor_start;
                        if m >= max_search_m {
                            break (m, implicit_minor_start);
                        }
                    };
                    let (m0, n0) = placed_pos;
                    let m1 = m0.saturating_add(major_span);
                    let n1 = n0.saturating_add(minor_span);
                    occ.mark(m0, m1, n0, n1);
                    min_major = min_major.min(m0);
                    max_major = max_major.max(m1);
                    if !is_dense {
                        cursor_major = m0;
                        cursor_minor = n0;
                    }
                    store_placed(it, m0, m1, n0, n1);
                }
                _ => {}
            }
        }

        let (mut row_origin, mut row_end_signed, mut col_origin, mut col_end_signed) =
            if is_col_flow {
                (min_minor, max_minor, min_major, max_major)
            } else {
                (min_major, max_major, min_minor, max_minor)
            };
        // A subgrid has no implicit tracks in its subgridded axes: areas
        // are clamped to its explicit grid (CSS Grid 2 §9).
        if sub_cols.is_some() || sub_rows.is_some() {
            let clamp = |s: i32, e: i32, n: i32| {
                let s = s.clamp(0, (n - 1).max(0));
                (s, e.clamp(s + 1, n.max(s + 1)))
            };
            for it in &mut raw_items {
                if let Some((r0, r1, c0, c1)) = it.placed.as_mut() {
                    if let Some(n) = sub_cols {
                        (*c0, *c1) = clamp(*c0, *c1, n);
                    }
                    if let Some(n) = sub_rows {
                        (*r0, *r1) = clamp(*r0, *r1, n);
                    }
                }
            }
            if let Some(n) = sub_cols {
                (col_origin, col_end_signed) = (0, n);
            }
            if let Some(n) = sub_rows {
                (row_origin, row_end_signed) = (0, n);
            }
        }

        let total_cols = (col_end_signed - col_origin).clamp(0, MAX_GRID_TRACKS as i32) as usize;
        let total_rows = (row_end_signed - row_origin).clamp(0, MAX_GRID_TRACKS as i32) as usize;

        let auto_col_slice = auto_cols.as_slice();
        let auto_row_slice = auto_rows.as_slice();

        let mut col_tracks = Vec::with_capacity(total_cols);
        for i in 0..total_cols {
            let signed = col_origin + i as i32;
            let size = if signed >= 0 && (signed as usize) < explicit_cols {
                exp_cols.tracks[signed as usize].clone()
            } else {
                auto_track_for(signed, explicit_cols, auto_col_slice)
            };
            col_tracks.push(size);
        }
        let mut row_tracks = Vec::with_capacity(total_rows);
        for i in 0..total_rows {
            let signed = row_origin + i as i32;
            let size = if signed >= 0 && (signed as usize) < explicit_rows {
                exp_rows.tracks[signed as usize].clone()
            } else {
                auto_track_for(signed, explicit_rows, auto_row_slice)
            };
            row_tracks.push(size);
        }

        let mut col_occupied = vec![false; total_cols];
        let mut row_occupied = vec![false; total_rows];
        let mut items: Vec<PlacedItem> = Vec::with_capacity(raw_items.len());
        for it in raw_items {
            let Some((r0, r1, c0, c1)) = it.placed else {
                continue;
            };
            if total_cols == 0 || total_rows == 0 {
                continue;
            }
            let cs = (c0 - col_origin).clamp(0, (total_cols - 1) as i32) as usize;
            let ce = (c1 - col_origin).clamp((cs + 1) as i32, total_cols as i32) as usize;
            let rs = (r0 - row_origin).clamp(0, (total_rows - 1) as i32) as usize;
            let re = (r1 - row_origin).clamp((rs + 1) as i32, total_rows as i32) as usize;
            for occ_c in &mut col_occupied[cs..ce] {
                *occ_c = true;
            }
            for occ_r in &mut row_occupied[rs..re] {
                *occ_r = true;
            }
            items.push(PlacedItem {
                id: it.id,
                kind: it.kind,
                sub: it.sub,
                col_start: cs,
                col_end: ce,
                row_start: rs,
                row_end: re,
            });
        }

        // Collapse empty `repeat(auto-fit, ...)` tracks (§7.2.3.2).
        let mut col_collapsed = vec![false; total_cols];
        if let Some((af_s, af_e)) = exp_cols.auto_fit_range {
            let shift = (-col_origin).max(0) as usize;
            let s = (af_s + shift).min(total_cols);
            let e = (af_e + shift).min(total_cols);
            for i in s..e {
                if !col_occupied[i] {
                    col_collapsed[i] = true;
                }
            }
        }
        let mut row_collapsed = vec![false; total_rows];
        if let Some((af_s, af_e)) = exp_rows.auto_fit_range {
            let shift = (-row_origin).max(0) as usize;
            let s = (af_s + shift).min(total_rows);
            let e = (af_e + shift).min(total_rows);
            for i in s..e {
                if !row_occupied[i] {
                    row_collapsed[i] = true;
                }
            }
        }

        let mut placed = PlacedGrid {
            sub_items: Vec::new(),
            sub_fixed: [Vec::new(), Vec::new()],
            col_tracks,
            row_tracks,
            col_collapsed,
            row_collapsed,
            col_origin,
            row_origin,
            explicit_cols,
            explicit_rows,
            col_line_names: exp_cols.line_names,
            row_line_names: exp_rows.line_names,
            items,
            abs_children,
        };
        if placed.items.iter().any(|item| item.sub != 0) {
            self.flatten_subgrids(id, &mut placed, avail_w, col_gap, row_gap);
        }
        placed
    }

    /// Computes horizontal (column) sizing contributions of all grid items.
    fn grid_column_contribs(
        &mut self,
        placed: &PlacedGrid,
        container_w: Option<f32>,
        container_h: Option<f32>,
        row_gap: f32,
    ) -> Vec<ItemContrib> {
        let mut out = self.column_contribs_of(&placed.items, placed, container_w, container_h, row_gap);
        if !placed.sub_items.is_empty() || !placed.sub_fixed[0].is_empty() {
            self.sub_column_contribs(placed, container_w, container_h, row_gap, &mut out);
        }
        out
    }

    /// [`Self::grid_column_contribs`] of some items (subgrids in their
    /// columns left out: their items count instead).
    fn column_contribs_of(
        &mut self,
        items: &[PlacedItem],
        placed: &PlacedGrid,
        container_w: Option<f32>,
        container_h: Option<f32>,
        row_gap: f32,
    ) -> Vec<ItemContrib> {
        let mut out = Vec::with_capacity(items.len());
        let edge_basis = container_w.unwrap_or(0.0);
        for item in items {
            // A subgrid in its columns is sized by its items there; one in
            // an orthogonal writing mode, whose items are not measured in
            // this grid's frame, by itself as a whole.
            if item.sub & 1 != 0 && !self.subgrid_swapped(item.id) {
                continue;
            }
            let edges = self.edges(item.id, edge_basis);
            let h_inset = edges.h_inset();
            let h_extra = h_inset + edges.m(LEFT) + edges.m(RIGHT);
            let (border_box, width_prop, min_prop, max_prop, height_prop, scroll_x, style_ratio, eff_a) = {
                let s = self.t.style(item.id);
                let parent = self.t.boxes[item.id as usize].parent;
                let align = if parent == NIL {
                    s.flex.align_self
                } else {
                    effective_align(s, self.t.style(parent))
                };
                (
                    s.size.box_sizing == BoxSizing::BorderBox,
                    s.size.width.clone(),
                    s.size.min_width.clone(),
                    s.size.max_width.clone(),
                    s.size.height.clone(),
                    !matches!(s.layout.overflow_x, Overflow::Visible | Overflow::Clip),
                    s.size.aspect_ratio,
                    align,
                )
            };
            // §11.5: the item's grid area is as tall as its rows when they
            // all have fixed sizes; its percentage heights resolve against
            // that, and it may be stretched to it (§6.6, §10.3).
            let area_h = fixed_span(
                &placed.row_tracks,
                &placed.row_collapsed,
                item.row_start,
                item.row_end,
                row_gap,
                container_h,
            );
            let has_ratio = item.kind == Kind::Replaced
                || style_ratio.ratio.is_some_and(|r| r.is_finite() && r > 0.0);
            let stretched = area_h.is_some()
                && height_prop.is_auto()
                && wants_grid_stretch_v(
                    eff_a,
                    has_ratio,
                    true,
                    edges.margin[TOP].is_none(),
                    edges.margin[BOTTOM].is_none(),
                );
            let container_h = area_h.or(container_h);
            let saved_area = self.grid_area;
            if let Some(h) = area_h {
                self.grid_area = Some((item.id, h, stretched));
            }
            // Its own definite height, if any, for the aspect ratio.
            let definite_h = if area_h.is_some() {
                self.definite_content_height(item.id, 0)
            } else {
                None
            };

            let spec_w = self.size_value(&width_prop, None, border_box, h_inset);
            let min_w_exp = self.size_value(&min_prop, None, border_box, h_inset);
            let max_w = self.max_value(&max_prop, None, border_box, h_inset);

            let (cmin, cmax, ratio) = if item.kind == Kind::Replaced {
                let intr = self.intrinsic_size(item.id);
                let r = intr.ratio.filter(|r| r.is_finite() && *r > 0.0);
                let spec_h = definite_h.or_else(|| {
                    self.size_value(&height_prop, container_h, border_box, edges.v_inset())
                });
                let nat_w = match (spec_h, r, intr.width, intr.height) {
                    (Some(h), Some(r), _, _) => fin(h * r).max(0.0),
                    (_, _, Some(w), _) => fin(w).max(0.0),
                    (_, Some(r), None, Some(h)) => fin(h * r).max(0.0),
                    _ => 300.0,
                };
                (nat_w, nat_w, r)
            } else {
                let r = style_ratio.ratio.filter(|r| r.is_finite() && *r > 0.0);
                match (r, definite_h) {
                    // CSS Sizing 4 §5.1: the width the ratio gives.
                    (Some(r), Some(h)) if width_prop.is_auto() => {
                        let w = if border_box && !style_ratio.auto {
                            ((h + edges.v_inset()) * r - h_inset).max(0.0)
                        } else {
                            h * r
                        };
                        let w = fin(w).max(0.0);
                        (w, w, Some(r))
                    }
                    _ => {
                        let [mn, mx] = self.content_intrinsic(item.id);
                        (mn, mx, r)
                    }
                }
            };
            self.grid_area = saved_area;

            let min_content_inner = match (&width_prop, spec_w) {
                (_, Some(w)) => Self::clamp(w, min_w_exp.unwrap_or(0.0), max_w),
                (Size::MaxContent, None) => Self::clamp(cmax, min_w_exp.unwrap_or(0.0), max_w),
                _ => Self::clamp(cmin, min_w_exp.unwrap_or(0.0), max_w),
            };
            let max_content_inner = match (&width_prop, spec_w) {
                (_, Some(w)) => Self::clamp(w, min_w_exp.unwrap_or(0.0), max_w),
                (Size::MinContent, None) => Self::clamp(cmin, min_w_exp.unwrap_or(0.0), max_w),
                _ => Self::clamp(cmax, min_w_exp.unwrap_or(0.0), max_w),
            };

            // Minimum contribution (CSS Grid §6.6 / §11.5).
            let min_inner = match &min_prop {
                Size::Auto => {
                    if scroll_x {
                        0.0
                    } else {
                        let mut auto_min = cmin;
                        if let Some(sw) = spec_w {
                            auto_min = auto_min.min(sw);
                        } else if let Some(r) = ratio
                            && let Some(sh) =
                                self.size_value(&height_prop, container_h, border_box, edges.v_inset())
                        {
                            auto_min = auto_min.min(fin(sh * r).max(0.0));
                        }
                        if let Some(mw) = max_w {
                            auto_min = auto_min.min(mw);
                        }
                        // §6.6: in a track with a fixed maximum, the
                        // automatic minimum is clamped to fit it.
                        if item.col_end == item.col_start + 1
                            && let Some(TrackSize::MinMax(_, TrackBreadth::Length(lp))) =
                                placed.col_tracks.get(item.col_start)
                        {
                            let limit = match lp {
                                LengthPercentage::Px(px) => Some(*px),
                                other => container_w.map(|w| other.resolve(w)),
                            };
                            if let Some(limit) = limit {
                                auto_min = auto_min.min(fin(limit - h_extra).max(0.0));
                            }
                        }
                        auto_min.max(0.0)
                    }
                }
                Size::MinContent => Self::clamp(cmin, 0.0, max_w),
                Size::MaxContent => Self::clamp(cmax, 0.0, max_w),
                Size::FitContent => Self::clamp(cmin, 0.0, max_w),
                _ => {
                    let mw = min_w_exp.unwrap_or(0.0);
                    Self::clamp(mw, 0.0, max_w)
                }
            };

            out.push(ItemContrib {
                start: item.col_start,
                end: item.col_end,
                min_contrib: f64::from(fin(min_inner + h_extra).max(0.0)),
                min_content_contrib: f64::from(fin(min_content_inner + h_extra).max(0.0)),
                max_content_contrib: f64::from(fin(max_content_inner + h_extra).max(0.0)),
            });
        }
        out
    }

    /// Computes vertical (row) sizing contributions of all grid items using
    /// their resolved spanned column widths.
    fn grid_row_contribs(
        &mut self,
        container_id: BoxId,
        placed: &PlacedGrid,
        col_geom: &AxisGeometry,
        container_w: f32,
        container_h: Option<f32>,
    ) -> Vec<ItemContrib> {
        let mut out = self.row_contribs_of(
            container_id,
            &placed.items,
            None,
            placed.row_tracks.len(),
            col_geom,
            container_w,
            container_h,
        );
        if !placed.sub_items.is_empty() || !placed.sub_fixed[1].is_empty() {
            self.sub_row_contribs(container_id, placed, col_geom, container_w, container_h, &mut out);
        }
        out
    }

    /// [`Self::grid_row_contribs`] of some items: those of the grid
    /// (`widths` `None`; subgrids in their rows left out), or items of its
    /// subgrids in areas `widths` wide (no baseline sharing).
    #[allow(clippy::too_many_arguments)]
    fn row_contribs_of(
        &mut self,
        container_id: BoxId,
        items: &[PlacedItem],
        widths: Option<&[f32]>,
        num_rows: usize,
        col_geom: &AxisGeometry,
        container_w: f32,
        container_h: Option<f32>,
    ) -> Vec<ItemContrib> {
        let mut out = Vec::with_capacity(items.len());
        let mut first_bl_asc = vec![0.0f32; num_rows];
        let mut first_bl_desc = vec![0.0f32; num_rows];
        let mut first_bl_cnt = vec![0u32; num_rows];
        let mut last_bl_asc = vec![0.0f32; num_rows];
        let mut last_bl_desc = vec![0.0f32; num_rows];
        let mut last_bl_cnt = vec![0u32; num_rows];

        for (index, item) in items.iter().enumerate() {
            if widths.is_none() && item.sub & 2 != 0 && !self.subgrid_swapped(item.id) {
                continue;
            }
            let area_w = match widths {
                Some(widths) => widths.get(index).copied().unwrap_or(0.0),
                None => col_geom.total_span(item.col_start, item.col_end),
            };
            let parent_id = match widths {
                Some(_) => self.t.boxes[item.id as usize].parent,
                None => container_id,
            };
            let edges = self.edges(item.id, area_w);
            if item.sub & 1 != 0 {
                // A subgrid in its columns is measured on its parent's.
                self.give_subgrid_tracks(container_id, item, &edges, Some(col_geom), None);
            }
            let v_inset = edges.v_inset();
            let v_extra = v_inset + edges.m(TOP) + edges.m(BOTTOM);
            let (border_box, height_prop, min_h_prop, max_h_prop, scroll_y, clips_bl, eff_align) = {
                let s = self.t.style(item.id);
                let p = self.t.style(parent_id);
                (
                    s.size.box_sizing == BoxSizing::BorderBox,
                    s.size.height.clone(),
                    s.size.min_height.clone(),
                    s.size.max_height.clone(),
                    !matches!(s.layout.overflow_y, Overflow::Visible | Overflow::Clip),
                    item.kind == Kind::Block
                        && (s.layout.overflow_x != Overflow::Visible
                            || s.layout.overflow_y != Overflow::Visible),
                    effective_align(s, p),
                )
            };

            // Determine item's width inside its column span so vertical content wraps accurately.
            let used_w = self.grid_item_width_for_area(
                parent_id,
                item.id,
                item.kind,
                &edges,
                area_w,
                None,
            );

            let spec_h = self.size_value(&height_prop, None, border_box, v_inset);
            let min_h_exp = self.size_value(&min_h_prop, None, border_box, v_inset);
            let max_h = self.max_value(&max_h_prop, None, border_box, v_inset);

            let is_single_row_bl = widths.is_none()
                && item.row_end - item.row_start == 1
                && item.row_start < num_rows
                && matches!(eff_align, AlignItems::Baseline | AlignItems::LastBaseline)
                && edges.margin[TOP].is_some()
                && edges.margin[BOTTOM].is_some();

            let (content_h, probed_first_bl, probed_last_bl) = if item.kind == Kind::Replaced {
                (
                    self.replaced_height_for_width(
                        item.id,
                        used_w,
                        min_h_exp.unwrap_or(0.0),
                        max_h,
                    ),
                    f32::NAN,
                    f32::NAN,
                )
            } else if let Some(sh) = spec_h
                && min_h_prop != Size::Auto
                && !is_single_row_bl
            {
                (
                    Self::clamp(sh, min_h_exp.unwrap_or(0.0), max_h),
                    f32::NAN,
                    f32::NAN,
                )
            } else {
                let m = self.probe_item_measure(
                    item.id,
                    item.kind,
                    &edges,
                    used_w,
                    spec_h.map(|sh| Self::clamp(sh, min_h_exp.unwrap_or(0.0), max_h)),
                    container_w,
                    container_h,
                );
                (m.content_h, m.first_baseline, m.last_baseline)
            };

            let content_contrib_inner = match spec_h {
                Some(sh) => Self::clamp(sh, min_h_exp.unwrap_or(0.0), max_h),
                None => Self::clamp(content_h, min_h_exp.unwrap_or(0.0), max_h),
            };

            if is_single_row_bl {
                let r = item.row_start;
                let border_h = content_contrib_inner + v_inset;
                let outer_h = content_contrib_inner + v_extra;
                if eff_align == AlignItems::Baseline {
                    let bl = if !probed_first_bl.is_nan() && !clips_bl {
                        probed_first_bl
                    } else {
                        border_h + edges.m(BOTTOM)
                    };
                    let asc = edges.m(TOP) + bl;
                    let desc = outer_h - asc;
                    if first_bl_cnt[r] == 0 {
                        first_bl_asc[r] = asc;
                        first_bl_desc[r] = desc;
                    } else {
                        first_bl_asc[r] = first_bl_asc[r].max(asc);
                        first_bl_desc[r] = first_bl_desc[r].max(desc);
                    }
                    first_bl_cnt[r] += 1;
                } else {
                    let bl = if !probed_last_bl.is_nan() && !clips_bl {
                        probed_last_bl
                    } else {
                        border_h + edges.m(BOTTOM)
                    };
                    let asc = edges.m(TOP) + bl;
                    let desc = outer_h - asc;
                    if last_bl_cnt[r] == 0 {
                        last_bl_asc[r] = asc;
                        last_bl_desc[r] = desc;
                    } else {
                        last_bl_asc[r] = last_bl_asc[r].max(asc);
                        last_bl_desc[r] = last_bl_desc[r].max(desc);
                    }
                    last_bl_cnt[r] += 1;
                }
            }

            let min_inner = match &min_h_prop {
                Size::Auto => {
                    if scroll_y {
                        0.0
                    } else {
                        let mut auto_min = content_h;
                        if let Some(sh) = spec_h {
                            auto_min = auto_min.min(sh);
                        }
                        if let Some(mh) = max_h {
                            auto_min = auto_min.min(mh);
                        }
                        auto_min.max(0.0)
                    }
                }
                Size::MinContent | Size::MaxContent | Size::FitContent => {
                    Self::clamp(content_h, 0.0, max_h)
                }
                _ => Self::clamp(min_h_exp.unwrap_or(0.0), 0.0, max_h),
            };

            out.push(ItemContrib {
                start: item.row_start,
                end: item.row_end,
                min_contrib: f64::from(fin(min_inner + v_extra).max(0.0)),
                min_content_contrib: f64::from(fin(content_contrib_inner + v_extra).max(0.0)),
                max_content_contrib: f64::from(fin(content_contrib_inner + v_extra).max(0.0)),
            });
        }

        // Baseline-aligned groups expand their row to fit max_ascent + max_descent.
        for r in 0..num_rows {
            if first_bl_cnt[r] >= 2 {
                let h = f64::from(fin(first_bl_asc[r] + first_bl_desc[r]).max(0.0));
                out.push(ItemContrib {
                    start: r,
                    end: r + 1,
                    min_contrib: h,
                    min_content_contrib: h,
                    max_content_contrib: h,
                });
            }
            if last_bl_cnt[r] >= 2 {
                let h = f64::from(fin(last_bl_asc[r] + last_bl_desc[r]).max(0.0));
                out.push(ItemContrib {
                    start: r,
                    end: r + 1,
                    min_contrib: h,
                    min_content_contrib: h,
                    max_content_contrib: h,
                });
            }
        }
        out
    }

    fn replaced_height_for_width(
        &self,
        id: BoxId,
        used_w: f32,
        min_h: f32,
        max_h: Option<f32>,
    ) -> f32 {
        let intr = self.intrinsic_size(id);
        let ratio = intr.ratio.filter(|r| r.is_finite() && *r > 0.0);
        let h = if let Some(r) = ratio {
            used_w / r
        } else {
            intr.height.unwrap_or(150.0)
        };
        Self::clamp(fin(h).max(0.0), min_h, max_h)
    }

    fn grid_item_width_for_area(
        &mut self,
        container_id: BoxId,
        item_id: BoxId,
        kind: Kind,
        edges: &Edges,
        area_w: f32,
        definite_area_h: Option<f32>,
    ) -> f32 {
        let h_inset = edges.h_inset();
        let h_extra = h_inset + edges.m(LEFT) + edges.m(RIGHT);
        if self.is_subgrid_of(item_id, container_id, 0) {
            // A subgrid fills its area in its subgridded axes (CSS Grid 2 §9).
            return fin(area_w - h_extra).max(0.0);
        }
        let (border_box, width_prop, min_w_prop, max_w_prop, height_prop, eff_j, eff_a, style_ratio) = {
            let s = self.t.style(item_id);
            let p = self.t.style(container_id);
            (
                s.size.box_sizing == BoxSizing::BorderBox,
                s.size.width.clone(),
                s.size.min_width.clone(),
                s.size.max_width.clone(),
                s.size.height.clone(),
                effective_justify(s, p),
                effective_align(s, p),
                s.size.aspect_ratio,
            )
        };
        let is_replaced_or_ratio = kind == Kind::Replaced
            || style_ratio.ratio.is_some_and(|r| r.is_finite() && r > 0.0);
        let spec_w = self.size_value(&width_prop, Some(area_w), border_box, h_inset);
        let min_w = self
            .size_value(&min_w_prop, Some(area_w), border_box, h_inset)
            .unwrap_or(0.0);
        let max_w = self.max_value(&max_w_prop, Some(area_w), border_box, h_inset);
        let wants_h_stretch = wants_grid_stretch_h(
            eff_j,
            is_replaced_or_ratio,
            width_prop.is_auto(),
            edges.margin[LEFT].is_none(),
            edges.margin[RIGHT].is_none(),
        );

        let w = if let Some(sw) = spec_w {
            Self::clamp(sw, min_w, max_w)
        } else if wants_h_stretch {
            Self::clamp((area_w - h_extra).max(0.0), min_w, max_w)
        } else if kind == Kind::Replaced {
            let intr = self.intrinsic_size(item_id);
            let ratio = intr.ratio.filter(|r| r.is_finite() && *r > 0.0);
            let spec_h = self.size_value(&height_prop, definite_area_h, border_box, edges.v_inset());
            let raw = match (spec_h, ratio, intr.width, intr.height) {
                (Some(h), Some(r), _, _) => h * r,
                (_, _, Some(iw), _) => iw,
                (_, Some(r), None, Some(ih)) => ih * r,
                _ => 300.0,
            };
            Self::clamp(fin(raw).max(0.0), min_w, max_w)
        } else if let Some(w) = self.grid_ratio_width(
            item_id,
            edges,
            &height_prop,
            eff_a,
            style_ratio,
            border_box,
            definite_area_h,
        ) {
            Self::clamp(w, min_w, max_w)
        } else {
            let [cmin, cmax] = self.content_intrinsic(item_id);
            let avail = (area_w - h_extra).max(0.0);
            let raw = match width_prop {
                Size::MinContent => cmin,
                Size::MaxContent => cmax,
                _ => cmin.max(avail).min(cmax),
            };
            Self::clamp(raw, min_w, max_w)
        };
        fin(w).max(0.0)
    }

    /// CSS Sizing 4 §5.1: the width a non-replaced grid item with an
    /// `aspect-ratio` gets from a definite height, specified (percentages of
    /// its area) or stretched to its area.
    #[allow(clippy::too_many_arguments)]
    fn grid_ratio_width(
        &self,
        item_id: BoxId,
        edges: &Edges,
        height_prop: &Size,
        eff_a: AlignItems,
        style_ratio: AspectRatio,
        border_box: bool,
        area_h: Option<f32>,
    ) -> Option<f32> {
        let r = style_ratio.ratio.filter(|r| r.is_finite() && *r > 0.0)?;
        let v_inset = edges.v_inset();
        let h = match self.size_value(height_prop, area_h, border_box, v_inset) {
            Some(h) => h,
            None if height_prop.is_auto()
                && wants_grid_stretch_v(
                    eff_a,
                    true,
                    true,
                    edges.margin[TOP].is_none(),
                    edges.margin[BOTTOM].is_none(),
                ) =>
            {
                (area_h? - v_inset - edges.m(TOP) - edges.m(BOTTOM)).max(0.0)
            }
            None => return None,
        };
        let (min_h, max_h) = {
            let s = &self.t.style(item_id).size;
            (
                self.size_value(&s.min_height, area_h, border_box, v_inset).unwrap_or(0.0),
                self.max_value(&s.max_height, area_h, border_box, v_inset),
            )
        };
        let h = Self::clamp(h, min_h, max_h);
        let w = if border_box && !style_ratio.auto {
            (h + v_inset) * r - edges.h_inset()
        } else {
            h * r
        };
        Some(fin(w).max(0.0))
    }

    /// Resolves a grid item's final `(eff_justify, eff_align, used_w, target_h,
    /// definite_item_h, min_h, max_h)` inside its resolved `(area_w, area_h)`.
    #[allow(clippy::type_complexity)]
    fn resolve_grid_item_size(
        &mut self,
        container_id: BoxId,
        item_id: BoxId,
        kind: Kind,
        edges: &Edges,
        area_w: f32,
        area_h: f32,
    ) -> (
        JustifyContent,
        AlignItems,
        f32,
        Option<f32>,
        Option<f32>,
        f32,
        Option<f32>,
    ) {
        let v_inset = edges.v_inset();
        let v_extra = v_inset + edges.m(TOP) + edges.m(BOTTOM);
        let (border_box, height_prop, min_h_prop, max_h_prop, eff_j, eff_a, style_ratio) = {
            let s = self.t.style(item_id);
            let p = self.t.style(container_id);
            (
                s.size.box_sizing == BoxSizing::BorderBox,
                s.size.height.clone(),
                s.size.min_height.clone(),
                s.size.max_height.clone(),
                effective_justify(s, p),
                effective_align(s, p),
                s.size.aspect_ratio,
            )
        };
        let is_replaced_or_ratio = kind == Kind::Replaced
            || style_ratio.ratio.is_some_and(|r| r.is_finite() && r > 0.0);

        let spec_h = self.size_value(&height_prop, Some(area_h), border_box, v_inset);
        let min_h = self
            .size_value(&min_h_prop, Some(area_h), border_box, v_inset)
            .unwrap_or(0.0);
        let max_h = self.max_value(&max_h_prop, Some(area_h), border_box, v_inset);

        let wants_v_stretch = wants_grid_stretch_v(
            eff_a,
            is_replaced_or_ratio,
            height_prop.is_auto(),
            edges.margin[TOP].is_none(),
            edges.margin[BOTTOM].is_none(),
        );

        let used_w = self.grid_item_width_for_area(
            container_id,
            item_id,
            kind,
            edges,
            area_w,
            Some(area_h),
        );

        let (target_h, definite_h) = if let Some(sh) = spec_h {
            let h = Self::clamp(sh, min_h, max_h);
            (Some(h), Some(h))
        } else if wants_v_stretch {
            let h = Self::clamp((area_h - v_extra).max(0.0), min_h, max_h);
            (Some(h), Some(h))
        } else if kind == Kind::Replaced {
            let h = self.replaced_height_for_width(item_id, used_w, min_h, max_h);
            (Some(h), Some(h))
        } else {
            (None, None)
        };

        let (eff_j, target_h, definite_h) = if self.is_subgrid_of(item_id, container_id, 0) {
            (JustifyContent::Stretch, target_h, definite_h)
        } else {
            (eff_j, target_h, definite_h)
        };
        let (eff_a, target_h, definite_h) = if self.is_subgrid_of(item_id, container_id, 1) {
            let h = fin(area_h - v_extra).max(0.0);
            (AlignItems::Stretch, Some(h), Some(h))
        } else {
            (eff_a, target_h, definite_h)
        };
        (eff_j, eff_a, used_w, target_h, definite_h, min_h, max_h)
    }

    /// Performs the final layout of one grid item at `(content_w, final_content_h)`
    /// and drains its positioned descendants.
    #[allow(clippy::too_many_arguments)]
    fn layout_grid_item(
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
                    self.replaced_height_for_width(id, content_w, min_h_clamp, max_h_clamp)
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
                let th = self.table_layout(id, content_w, cb_w, definite_h);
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
                let (min_h, max_h) = if let Some(fh) = final_content_h && definite_h.is_some() {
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
                let (min_h, max_h) = if let Some(fh) = final_content_h && definite_h.is_some() {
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
}

//! Tables: CSS 2.1 chapter 17.
//!
//! The tree builder has made the boxes of 17.2 (a wrapper box holding the
//! captions and the table grid box; row groups, rows and cells with the
//! anonymous boxes of 17.2.1). Here:
//!
//! * the grid of 17.5: which cell is in which row and column, with spans;
//! * column widths, by the automatic algorithm of 17.5.2.2 (with the
//!   distribution browsers use, which the section leaves open) or the
//!   fixed one of 17.5.2.1;
//! * row heights and the vertical alignment of cells (17.5.3);
//! * the separated borders model (17.6.1) and the collapsing one
//!   (17.6.2) with its conflict resolution;
//! * captions above or below the grid (17.4).
//!
//! Every cell is laid out once: its contents at the column's width, then
//! moved down as a whole when the row turns out taller.

use feather_style::{
    BorderCollapse, BorderStyle, BoxSizing, Direction, MaxSize, Rgba, Size, TableLayout,
    VerticalAlign, Visibility,
};

use crate::layout::{Edges, Layout, fin, snap_border};
use crate::tree::{BOTTOM, BoxId, Kind, LEFT, NIL, RIGHT, TOP, flag};

/// A piece of a collapsed border to draw, relative to the border box of
/// its table grid box.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CollapsedEdge {
    pub rect: [f32; 4],
    pub color: Rgba,
    pub style: BorderStyle,
    /// The side of a box this is drawn as (`TOP` for horizontal pieces,
    /// `LEFT` for vertical ones).
    pub side: u8,
}

#[derive(Default)]
pub(crate) struct TableScratch {
    /// The collapsed borders of every table laid out, each table's in one
    /// run (the grid box's `items` say where).
    pub edges: Vec<CollapsedEdge>,
    /// For a table with collapsed columns: `(wrapper, uncollapsed_width)`
    /// recorded by `table_width` for the immediately following `table_layout`.
    pub last_uncollapsed: Option<(BoxId, f32)>,
    /// A height the next `table_layout` of this wrapper must fill, border
    /// box with captions (a stretched or flexed flex or grid item); turned
    /// into the least height of its grid box for `grid_layout`.
    pub fill: Option<(BoxId, f32)>,
}

struct TCell {
    id: BoxId,
    row: u32,
    col: u32,
    rowspan: u32,
    colspan: u32,
    /// Border widths: the cell's own, or its halves of collapsed ones.
    bor: [f32; 4],
    /// Border-box height of the cell laid out on its own.
    natural: f32,
    /// Distance from the top of the cell to its baseline.
    baseline: f32,
}

struct TRow {
    id: BoxId,
    group: u32,
    height: f32,
    /// The largest distance from the top to the baseline of the cells
    /// aligned on it.
    ascent: f32,
    y: f32,
    collapsed: bool,
}

struct TGroup {
    id: BoxId,
    first: u32,
    count: u32,
}

/// A `col` or `colgroup` box and the columns it stands for.
struct TColBox {
    id: BoxId,
    first: u32,
    span: u32,
    /// The column group box it is in (`NIL` for a group or a lone column).
    group: BoxId,
}

#[derive(Clone, Copy, Default)]
struct TCol {
    min: f32,
    max: f32,
    /// The largest percentage width asked for (0: none).
    percent: f32,
    /// A width in pixels was asked for.
    fixed: bool,
    width: f32,
    /// Pre-collapse width (for laying out cells in collapsed columns so
    /// row heights stay unaffected per 17.5.5).
    orig_width: f32,
    x: f32,
    collapsed: bool,
}

/// A candidate for a collapsed border.
#[derive(Clone, Copy)]
struct Bd {
    width: f32,
    style: BorderStyle,
    color: Rgba,
    /// What it is the border of: 6 a cell, 5 a row, 4 a row group, 3 a
    /// column, 2 a column group, 1 the table. 0: nothing.
    origin: u8,
}

const NO_BORDER: Bd = Bd {
    width: 0.0,
    style: BorderStyle::None,
    color: Rgba::TRANSPARENT,
    origin: 0,
};

fn style_rank(style: BorderStyle) -> u8 {
    match style {
        BorderStyle::Hidden => 10,
        BorderStyle::Double => 8,
        BorderStyle::Solid => 7,
        BorderStyle::Dashed => 6,
        BorderStyle::Dotted => 5,
        BorderStyle::Ridge => 4,
        BorderStyle::Outset => 3,
        BorderStyle::Groove => 2,
        BorderStyle::Inset => 1,
        BorderStyle::None => 0,
    }
}

/// 17.6.2.1: the border that wins where two meet. `a` is the one further
/// left or up.
fn better(a: Bd, b: Bd) -> Bd {
    if a.origin == 0 {
        return b;
    }
    if b.origin == 0 {
        return a;
    }
    if a.style == BorderStyle::Hidden {
        return a;
    }
    if b.style == BorderStyle::Hidden {
        return b;
    }
    if b.style == BorderStyle::None {
        return a;
    }
    if a.style == BorderStyle::None {
        return b;
    }
    if a.width != b.width {
        return if b.width > a.width { b } else { a };
    }
    let (rank_a, rank_b) = (style_rank(a.style), style_rank(b.style));
    if rank_a != rank_b {
        return if rank_b > rank_a { b } else { a };
    }
    if b.origin > a.origin { b } else { a }
}

struct Grid {
    grid: BoxId,
    cells: Vec<TCell>,
    rows: Vec<TRow>,
    groups: Vec<TGroup>,
    col_boxes: Vec<TColBox>,
    cols: Vec<TCol>,
    collapse: bool,
    rtl: bool,
    /// Horizontal and vertical `border-spacing` (zero when collapsing).
    spacing: (f32, f32),
    /// Padding and border of the grid box.
    pad: [f32; 4],
    bor: [f32; 4],
    /// Collapsing: the winning border of each piece of each grid line.
    /// `vedge[row * (ncols + 1) + boundary]`, `hedge[boundary * ncols +
    /// col]`.
    vedge: Vec<Bd>,
    hedge: Vec<Bd>,
}

impl Grid {
    fn ncols(&self) -> usize {
        self.cols.len()
    }

    fn h_inset(&self) -> f32 {
        self.pad[LEFT] + self.pad[RIGHT] + self.bor[LEFT] + self.bor[RIGHT]
    }

    fn v_inset(&self) -> f32 {
        self.pad[TOP] + self.pad[BOTTOM] + self.bor[TOP] + self.bor[BOTTOM]
    }

    /// The room between and around the columns.
    fn h_gaps(&self) -> f32 {
        if self.ncols() == 0 {
            0.0
        } else {
            self.spacing.0 * (self.ncols() as f32 + 1.0)
        }
    }
}

/// Where extra width goes, or where it is taken from.
#[derive(Clone, Copy, PartialEq)]
enum Share {
    Auto,
    Fixed,
    Percent,
}

impl Layout<'_> {
    fn grid_of(&self, wrapper: BoxId) -> BoxId {
        let mut child = self.t.boxes[wrapper as usize].first_child;
        while child != NIL {
            let c = &self.t.boxes[child as usize];
            if c.kind == Kind::Table {
                return child;
            }
            child = c.next;
        }
        NIL
    }

    /// The horizontal and vertical padding plus border of a table's grid
    /// box (no padding when its borders collapse): what a content-box
    /// `width` or `height` of the table leaves out.
    pub(crate) fn table_box_insets(&self, wrapper: BoxId) -> [f32; 2] {
        let grid = self.grid_of(wrapper);
        if grid == NIL {
            return [0.0, 0.0];
        }
        let edges = self.edges(grid, 0.0);
        let collapse = self.t.style(grid).text.border_collapse == BorderCollapse::Collapse;
        let pad = if collapse { [0.0; 4] } else { edges.pad };
        [
            pad[LEFT] + pad[RIGHT] + edges.bor[LEFT] + edges.bor[RIGHT],
            pad[TOP] + pad[BOTTOM] + edges.bor[TOP] + edges.bor[BOTTOM],
        ]
    }

    // ----- the grid (17.5) -----

    fn build_grid(&mut self, grid: BoxId, cb_w: f32) -> Grid {
        let style = self.t.style(grid);
        let collapse = style.text.border_collapse == BorderCollapse::Collapse;
        let rtl = style.text.direction == Direction::Rtl;
        let spacing = if collapse {
            (0.0, 0.0)
        } else {
            (
                fin(style.text.border_spacing.0).max(0.0),
                fin(style.text.border_spacing.1).max(0.0),
            )
        };
        let edges = self.edges(grid, cb_w);
        let mut g = Grid {
            grid,
            cells: Vec::new(),
            rows: Vec::new(),
            groups: Vec::new(),
            col_boxes: Vec::new(),
            cols: Vec::new(),
            collapse,
            rtl,
            spacing,
            pad: if collapse { [0.0; 4] } else { edges.pad },
            bor: edges.bor,
            vedge: Vec::new(),
            hedge: Vec::new(),
        };

        // Row groups in the order they are shown: the first header group,
        // the bodies and other groups, the first footer group.
        let mut header = NIL;
        let mut footer = NIL;
        let mut child = self.t.boxes[grid as usize].first_child;
        while child != NIL {
            let c = &self.t.boxes[child as usize];
            if c.kind == Kind::RowGroup {
                if c.has(flag::HEADER) && header == NIL {
                    header = child;
                } else if c.has(flag::FOOTER) && footer == NIL {
                    footer = child;
                }
            }
            child = c.next;
        }
        let mut order: Vec<BoxId> = Vec::new();
        if header != NIL {
            order.push(header);
        }
        let mut child = self.t.boxes[grid as usize].first_child;
        let mut columns_from_boxes = 0u32;
        while child != NIL {
            let c = &self.t.boxes[child as usize];
            match c.kind {
                Kind::RowGroup if child != header && child != footer => order.push(child),
                Kind::ColGroup => {
                    let first = columns_from_boxes;
                    let mut col = c.first_child;
                    let mut any = false;
                    while col != NIL {
                        let cc = &self.t.boxes[col as usize];
                        if cc.kind == Kind::Col {
                            any = true;
                            let span = cc.b.clamp(1, 1000);
                            g.col_boxes.push(TColBox {
                                id: col,
                                first: columns_from_boxes,
                                span,
                                group: child,
                            });
                            columns_from_boxes = columns_from_boxes.saturating_add(span);
                        }
                        col = cc.next;
                    }
                    if !any {
                        columns_from_boxes = columns_from_boxes.saturating_add(c.b.clamp(1, 1000));
                    }
                    g.col_boxes.push(TColBox {
                        id: child,
                        first,
                        span: columns_from_boxes - first,
                        group: NIL,
                    });
                }
                Kind::Col => {
                    let span = c.b.clamp(1, 1000);
                    g.col_boxes.push(TColBox {
                        id: child,
                        first: columns_from_boxes,
                        span,
                        group: NIL,
                    });
                    columns_from_boxes = columns_from_boxes.saturating_add(span);
                }
                _ => {}
            }
            child = c.next;
        }
        if footer != NIL {
            order.push(footer);
        }

        // Cells take the first free column of their row; a cell spanning
        // rows keeps its columns taken in the rows below (17.5).
        let mut ncols = 0u32;
        let mut taken: Vec<u32> = Vec::new();
        for &group in &order {
            let first = g.rows.len() as u32;
            let group_index = g.groups.len() as u32;
            taken.clear();
            let mut row = self.t.boxes[group as usize].first_child;
            while row != NIL {
                let r = &self.t.boxes[row as usize];
                let next_row = r.next;
                if r.kind != Kind::Row {
                    row = next_row;
                    continue;
                }
                let row_index = g.rows.len() as u32;
                let row_collapsed = self.t.style(row).text.visibility == Visibility::Collapse
                    || self.t.style(group).text.visibility == Visibility::Collapse;
                g.rows.push(TRow {
                    id: row,
                    group: group_index,
                    height: 0.0,
                    ascent: 0.0,
                    y: 0.0,
                    collapsed: row_collapsed,
                });
                let mut col = 0u32;
                let mut cell = r.first_child;
                while cell != NIL {
                    let c = &self.t.boxes[cell as usize];
                    let next_cell = c.next;
                    if c.kind != Kind::Cell {
                        cell = next_cell;
                        continue;
                    }
                    while (col as usize) < taken.len() && taken[col as usize] > 0 {
                        col += 1;
                    }
                    let colspan = c.b.clamp(1, 1000);
                    let rowspan = c.a.clamp(1, 65534);
                    let end = col.saturating_add(colspan).min(100_000);
                    if taken.len() < end as usize {
                        taken.resize(end as usize, 0);
                    }
                    for slot in &mut taken[col.min(end) as usize..end as usize] {
                        *slot = rowspan;
                    }
                    g.cells.push(TCell {
                        id: cell,
                        row: row_index,
                        col: col.min(end.saturating_sub(1)),
                        rowspan,
                        colspan: (end - col.min(end)).max(1),
                        bor: [0.0; 4],
                        natural: 0.0,
                        baseline: 0.0,
                    });
                    col = end;
                    ncols = ncols.max(end);
                    cell = next_cell;
                }
                for slot in &mut taken {
                    *slot = slot.saturating_sub(1);
                }
                row = next_row;
            }
            let count = g.rows.len() as u32 - first;
            g.groups.push(TGroup {
                id: group,
                first,
                count,
            });
            // A cell does not span beyond its row group.
            let end = first + count;
            for cell in g.cells.iter_mut().rev() {
                if cell.row < first {
                    break;
                }
                cell.rowspan = cell.rowspan.min(end - cell.row).max(1);
            }
        }
        ncols = ncols.max(columns_from_boxes.min(100_000));
        g.cols = vec![TCol::default(); ncols as usize];
        // Mark columns whose `col` or `colgroup` has `visibility: collapse`.
        // Groups first, then `col` boxes override their group.
        for inside_group in [false, true] {
            for entry in &g.col_boxes {
                let is_col = self.t.boxes[entry.id as usize].kind == Kind::Col;
                if is_col != inside_group {
                    continue;
                }
                let collapsed = self.t.style(entry.id).text.visibility == Visibility::Collapse;
                for col in entry.first..(entry.first + entry.span).min(ncols) {
                    if is_col {
                        g.cols[col as usize].collapsed = collapsed;
                    } else if collapsed {
                        g.cols[col as usize].collapsed = true;
                    }
                }
            }
        }

        if g.collapse {
            // Keep the work bounded for absurd grids.
            let slots = g.rows.len().saturating_mul(g.ncols());
            if slots > 4_000_000 {
                g.collapse = false;
                g.pad = edges.pad;
            }
        }
        if g.collapse {
            self.collapse_borders(&mut g);
        } else {
            for index in 0..g.cells.len() {
                let id = g.cells[index].id;
                g.cells[index].bor = self.edges(id, 0.0).bor;
            }
        }
        g
    }

    // ----- collapsing borders (17.6.2) -----

    fn side_border(&self, id: BoxId, side: usize, origin: u8) -> Bd {
        if id == NIL {
            return NO_BORDER;
        }
        let style = self.t.style(id);
        let border = match side {
            TOP => &style.border.top,
            RIGHT => &style.border.right,
            BOTTOM => &style.border.bottom,
            _ => &style.border.left,
        };
        let colors = style.border_colors();
        let color = match side {
            TOP => colors.top,
            RIGHT => colors.right,
            BOTTOM => colors.bottom,
            _ => colors.left,
        };
        Bd {
            width: match border.style {
                BorderStyle::None | BorderStyle::Hidden => 0.0,
                _ => snap_border(border.width),
            },
            style: border.style,
            color,
            origin,
        }
    }

    fn collapse_borders(&mut self, g: &mut Grid) {
        let nrows = g.rows.len();
        let ncols = g.ncols();
        g.bor = [0.0; 4];
        if nrows == 0 || ncols == 0 {
            // Nothing to collapse with: the table keeps its own border.
            g.bor = self.edges(g.grid, 0.0).bor;
            return;
        }
        // Which cell is in each slot (index + 1; 0: none).
        let mut slots = vec![0u32; nrows * ncols];
        for (index, cell) in g.cells.iter().enumerate() {
            for row in cell.row..cell.row + cell.rowspan {
                for col in cell.col..cell.col + cell.colspan {
                    let slot = row as usize * ncols + col as usize;
                    if slot < slots.len() && slots[slot] == 0 {
                        slots[slot] = index as u32 + 1;
                    }
                }
            }
        }
        // Columns and column groups by column.
        let mut col_box = vec![NIL; ncols];
        let mut col_group = vec![NIL; ncols];
        for entry in &g.col_boxes {
            let is_group = self.t.boxes[entry.id as usize].kind == Kind::ColGroup;
            for col in entry.first..(entry.first + entry.span).min(ncols as u32) {
                if is_group {
                    col_group[col as usize] = entry.id;
                } else {
                    col_box[col as usize] = entry.id;
                    if entry.group != NIL {
                        col_group[col as usize] = entry.group;
                    }
                }
            }
        }
        let group_of = |g: &Grid, row: usize| g.groups[g.rows[row].group as usize].id;

        let mut vedge = vec![NO_BORDER; nrows * (ncols + 1)];
        let mut hedge = vec![NO_BORDER; (nrows + 1) * ncols];
        for row in 0..nrows {
            for boundary in 0..=ncols {
                let left = if boundary > 0 {
                    slots[row * ncols + boundary - 1]
                } else {
                    0
                };
                let right = if boundary < ncols {
                    slots[row * ncols + boundary]
                } else {
                    0
                };
                if left != 0 && left == right {
                    // Inside a cell that spans columns.
                    continue;
                }
                let mut bd = NO_BORDER;
                if left != 0 {
                    bd = better(
                        bd,
                        self.side_border(g.cells[left as usize - 1].id, RIGHT, 6),
                    );
                }
                if right != 0 {
                    bd = better(
                        bd,
                        self.side_border(g.cells[right as usize - 1].id, LEFT, 6),
                    );
                }
                if boundary > 0 {
                    bd = better(bd, self.side_border(col_box[boundary - 1], RIGHT, 3));
                    let group = col_group[boundary - 1];
                    if group != NIL && (boundary == ncols || col_group[boundary] != group) {
                        bd = better(bd, self.side_border(group, RIGHT, 2));
                    }
                }
                if boundary < ncols {
                    bd = better(bd, self.side_border(col_box[boundary], LEFT, 3));
                    let group = col_group[boundary];
                    if group != NIL && (boundary == 0 || col_group[boundary - 1] != group) {
                        bd = better(bd, self.side_border(group, LEFT, 2));
                    }
                }
                if boundary == 0 || boundary == ncols {
                    let side = if boundary == 0 { LEFT } else { RIGHT };
                    bd = better(bd, self.side_border(g.rows[row].id, side, 5));
                    bd = better(bd, self.side_border(group_of(g, row), side, 4));
                    bd = better(bd, self.side_border(g.grid, side, 1));
                }
                vedge[row * (ncols + 1) + boundary] = bd;
            }
        }
        for boundary in 0..=nrows {
            for col in 0..ncols {
                let above = if boundary > 0 {
                    slots[(boundary - 1) * ncols + col]
                } else {
                    0
                };
                let below = if boundary < nrows {
                    slots[boundary * ncols + col]
                } else {
                    0
                };
                if above != 0 && above == below {
                    continue;
                }
                let mut bd = NO_BORDER;
                if above != 0 {
                    bd = better(
                        bd,
                        self.side_border(g.cells[above as usize - 1].id, BOTTOM, 6),
                    );
                }
                if below != 0 {
                    bd = better(bd, self.side_border(g.cells[below as usize - 1].id, TOP, 6));
                }
                if boundary > 0 {
                    bd = better(bd, self.side_border(g.rows[boundary - 1].id, BOTTOM, 5));
                    let group = g.rows[boundary - 1].group;
                    if boundary == nrows || g.rows[boundary].group != group {
                        bd = better(bd, self.side_border(g.groups[group as usize].id, BOTTOM, 4));
                    }
                }
                if boundary < nrows {
                    bd = better(bd, self.side_border(g.rows[boundary].id, TOP, 5));
                    let group = g.rows[boundary].group;
                    if boundary == 0 || g.rows[boundary - 1].group != group {
                        bd = better(bd, self.side_border(g.groups[group as usize].id, TOP, 4));
                    }
                }
                if boundary == 0 || boundary == nrows {
                    let side = if boundary == 0 { TOP } else { BOTTOM };
                    bd = better(bd, self.side_border(col_box[col], side, 3));
                    bd = better(bd, self.side_border(col_group[col], side, 2));
                    bd = better(bd, self.side_border(g.grid, side, 1));
                }
                hedge[boundary * ncols + col] = bd;
            }
        }

        // Each cell has half of the borders around it: the half towards
        // the top left is the larger when the width is odd.
        let near = |width: f32| (width / 2.0).ceil();
        let far = |width: f32| (width / 2.0).floor();
        for cell in &mut g.cells {
            let (mut top, mut right, mut bottom, mut left) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
            let (row0, row1) = (cell.row as usize, (cell.row + cell.rowspan) as usize);
            let (col0, col1) = (cell.col as usize, (cell.col + cell.colspan) as usize);
            for row in row0..row1.min(nrows) {
                left = left.max(vedge[row * (ncols + 1) + col0].width);
                right = right.max(vedge[row * (ncols + 1) + col1.min(ncols)].width);
            }
            for col in col0..col1.min(ncols) {
                top = top.max(hedge[row0 * ncols + col].width);
                bottom = bottom.max(hedge[row1.min(nrows) * ncols + col].width);
            }
            cell.bor = [near(top), far(right), far(bottom), near(left)];
        }
        // The table has the outer halves of its visible edges.
        let (mut top, mut right, mut bottom, mut left) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
        let first_vis_row = g.rows.iter().position(|r| !r.collapsed).unwrap_or(0);
        let last_vis_row = g
            .rows
            .iter()
            .rposition(|r| !r.collapsed)
            .unwrap_or(nrows - 1);
        let first_vis_col = g.cols.iter().position(|c| !c.collapsed).unwrap_or(0);
        let last_vis_col = g
            .cols
            .iter()
            .rposition(|c| !c.collapsed)
            .unwrap_or(ncols - 1);
        for row in 0..nrows {
            if g.rows[row].collapsed && g.rows.iter().any(|r| !r.collapsed) {
                continue;
            }
            left = left.max(vedge[row * (ncols + 1) + first_vis_col].width);
            right = right.max(vedge[row * (ncols + 1) + last_vis_col + 1].width);
        }
        for col in 0..ncols {
            if g.cols[col].collapsed && g.cols.iter().any(|c| !c.collapsed) {
                continue;
            }
            top = top.max(hedge[first_vis_row * ncols + col].width);
            bottom = bottom.max(hedge[(last_vis_row + 1) * ncols + col].width);
        }
        g.bor = [far(top), near(right), near(bottom), far(left)];
        g.vedge = vedge;
        g.hedge = hedge;
    }

    // ----- column widths (17.5.2) -----

    fn cell_edges(&self, g: &Grid, index: usize, basis: f32) -> Edges {
        let cell = &g.cells[index];
        let mut edges = self.edges(cell.id, basis);
        edges.bor = cell.bor;
        edges
    }

    /// The minimum and maximum width of every column (17.5.2.2).
    fn measure_columns(&mut self, g: &mut Grid) {
        // Widths given on `col` and `colgroup` boxes.
        for index in 0..g.col_boxes.len() {
            let (id, first, span) = {
                let entry = &g.col_boxes[index];
                (entry.id, entry.first, entry.span)
            };
            let (px, percent) = match &self.t.style(id).size.width {
                Size::Px(px) => (Some(fin(*px).max(0.0)), 0.0),
                Size::Percent(percent) => (None, fin(*percent).max(0.0)),
                _ => (None, 0.0),
            };
            // A minimum width on a column is a width it has at least.
            let px = match (&self.t.style(id).size.min_width, px) {
                (Size::Px(least), Some(px)) => Some(px.max(fin(*least))),
                (Size::Px(least), None) if *least > 0.0 => Some(fin(*least)),
                (_, px) => px,
            };
            let is_group = self.t.boxes[id as usize].kind == Kind::ColGroup;
            for col in first..(first + span).min(g.cols.len() as u32) {
                let column = &mut g.cols[col as usize];
                if let Some(px) = px {
                    // A column's own width wins over its group's.
                    if !(is_group && column.fixed) {
                        column.max = if is_group { column.max.max(px) } else { px };
                        column.fixed = true;
                    }
                }
                if percent > 0.0 && !(is_group && column.percent > 0.0) {
                    column.percent = percent;
                }
            }
        }
        let mut spanning: Vec<(u32, u32, f32, f32)> = Vec::new();
        for index in 0..g.cells.len() {
            let (id, col, colspan) = {
                let cell = &g.cells[index];
                (cell.id, cell.col, cell.colspan)
            };
            let edges = self.cell_edges(g, index, 0.0);
            let inset = edges.h_inset();
            let [content_min, content_max] = self.content_intrinsic(id);
            let style = self.t.style(id);
            let border_box = style.size.box_sizing == BoxSizing::BorderBox;
            let adjust = |value: f32| {
                if border_box {
                    (fin(value) - inset).max(0.0)
                } else {
                    fin(value).max(0.0)
                }
            };
            let (specified, percent) = match &style.size.width {
                Size::Px(px) => (Some(adjust(*px)), 0.0),
                Size::Percent(percent) => (None, fin(*percent).max(0.0)),
                _ => (None, 0.0),
            };
            let min_width = match &style.size.min_width {
                Size::Px(px) => adjust(*px),
                _ => 0.0,
            };
            let max_width = match &style.size.max_width {
                MaxSize::Px(px) => Some(adjust(*px)),
                _ => None,
            };
            let specified = specified.map(|w| match max_width {
                Some(limit) => w.min(limit),
                None => w,
            });
            let min = content_min.max(min_width) + inset;
            let max = match specified {
                Some(width) => width.max(content_min).max(min_width) + inset,
                None => {
                    let capped = match max_width {
                        Some(limit) => content_max.min(limit),
                        None => content_max,
                    };
                    capped.max(content_min).max(min_width) + inset
                }
            };
            if colspan == 1 {
                let column = &mut g.cols[col as usize];
                column.min = column.min.max(min);
                if specified.is_some() {
                    if column.fixed {
                        column.max = column.max.max(max);
                    } else {
                        // A width on a cell caps what auto cells of the
                        // column asked for.
                        column.max = max;
                        column.fixed = true;
                    }
                } else if !column.fixed {
                    column.max = column.max.max(max);
                }
                column.percent = column.percent.max(percent);
            } else {
                spanning.push((col, colspan, min, max));
            }
        }
        for column in &mut g.cols {
            column.max = column.max.max(column.min);
        }
        // Cells that span columns widen them where they do not fit,
        // narrower spans first.
        spanning.sort_by_key(|entry| entry.1);
        for (col, colspan, min, max) in spanning {
            let range = col as usize..((col + colspan) as usize).min(g.cols.len());
            let gaps = g.spacing.0 * (range.len() as f32 - 1.0).max(0.0);
            let columns = &mut g.cols[range];
            let have_min: f32 = columns.iter().map(|column| column.min).sum();
            // What is lacking goes to the columns without a width of their
            // own when there are any, in proportion to what they have.
            let any_auto = columns.iter().any(|column| !column.fixed);
            let weight = |column: &TCol, all_zero: bool| {
                if any_auto && column.fixed {
                    0.0
                } else if all_zero {
                    1.0
                } else {
                    column.max
                }
            };
            let mut short_min = min - gaps - have_min;
            if short_min > 0.0 {
                // First fill existing `max - min` headroom before widening any
                // column past its preferred width.
                let slack: f32 = columns.iter().map(|c| (c.max - c.min).max(0.0)).sum();
                if slack > 0.0 {
                    let take = short_min.min(slack);
                    for column in columns.iter_mut() {
                        let room = (column.max - column.min).max(0.0);
                        column.min += take * room / slack;
                    }
                    short_min -= take;
                }
                if short_min > 0.0 {
                    let all_zero = columns.iter().map(|c| weight(c, false)).sum::<f32>() <= 0.0;
                    let total: f32 = columns.iter().map(|c| weight(c, all_zero)).sum();
                    for column in columns.iter_mut() {
                        column.min += short_min * weight(column, all_zero) / total;
                        column.max = column.max.max(column.min);
                    }
                }
            }
            let have_max: f32 = columns.iter().map(|column| column.max).sum();
            let short_max = max - gaps - have_max;
            if short_max > 0.0 {
                let all_zero = columns.iter().map(|c| weight(c, false)).sum::<f32>() <= 0.0;
                let total: f32 = columns.iter().map(|c| weight(c, all_zero)).sum();
                for column in columns.iter_mut() {
                    column.max += short_max * weight(column, all_zero) / total;
                }
            }
        }
    }

    /// The smallest and the preferred width of the grid box (border box).
    /// `inflate`: columns with percentages make the preferred width as
    /// wide as they need it to be for their share (up to "infinite" when
    /// they take all of it beside other columns). That is for the table's
    /// own width only: what it contributes to its container's intrinsic
    /// sizes leaves it out, as browsers do (a flex item of such a table
    /// would otherwise be millions of pixels wide).
    fn grid_min_max(&self, g: &Grid, inflate: bool) -> (f32, f32) {
        let fixed = g.h_gaps() + g.h_inset();
        let min: f32 = g.cols.iter().map(|column| column.min).sum();
        let mut max: f32 = g.cols.iter().map(|column| column.max).sum();
        // A column that wants a share of the table says how wide the
        // table must be for its contents to fit that share.
        if !inflate {
            return (min + fixed, fin(max).min(1.0e7) + fixed);
        }
        let mut percent_total = 0.0f32;
        let mut others = 0.0f32;
        for column in &g.cols {
            if column.percent > 0.0 {
                let percent = column.percent.min(100.0 - percent_total).max(0.0);
                percent_total += percent;
                if percent > 0.0 {
                    max = max.max(column.max * 100.0 / percent);
                }
            } else {
                others += column.max;
            }
        }
        if percent_total > 0.0 && percent_total < 100.0 {
            max = max.max(others * 100.0 / (100.0 - percent_total));
        } else if percent_total >= 100.0 && others > 0.0 {
            max = 1.0e7;
        }
        (min + fixed, fin(max).min(1.0e7) + fixed)
    }

    /// The smallest width the captions need (margin boxes).
    fn caption_min(&mut self, wrapper: BoxId) -> f32 {
        let mut min = 0.0f32;
        let mut child = self.t.boxes[wrapper as usize].first_child;
        while child != NIL {
            let (next, kind) = {
                let c = &self.t.boxes[child as usize];
                (c.next, c.kind)
            };
            if kind == Kind::Caption {
                min = min.max(self.outer_intrinsic(child)[0]);
            }
            child = next;
        }
        min
    }

    /// The `width` of the table as a border-box width of the grid box.
    fn specified_table_width(&self, g: &Grid, cb_w: Option<f32>) -> Option<f32> {
        let style = self.t.style(g.grid);
        let border_box = style.size.box_sizing == BoxSizing::BorderBox;
        let inset = g.h_inset();
        let value = match &style.size.width {
            Size::Px(px) => fin(*px),
            size @ (Size::Percent(_) | Size::Calc(_)) => fin(size.resolve(cb_w?)?),
            _ => return None,
        };
        Some(if border_box {
            value.max(inset)
        } else {
            value.max(0.0) + inset
        })
    }

    /// The least width a table can be laid out at, whatever its `width`:
    /// its columns' minimums and its captions' (border box).
    pub(crate) fn table_min_width(&mut self, wrapper: BoxId) -> f32 {
        let grid = self.grid_of(wrapper);
        if grid == NIL {
            return 0.0;
        }
        let mut g = self.build_grid(grid, 0.0);
        self.measure_columns(&mut g);
        let (min, _) = self.grid_min_max(&g, false);
        fin(min.max(self.caption_min(wrapper))).max(0.0)
    }

    pub(crate) fn table_intrinsic(&mut self, wrapper: BoxId) -> [f32; 2] {
        let grid = self.grid_of(wrapper);
        if grid == NIL {
            return [0.0, 0.0];
        }
        let mut g = self.build_grid(grid, 0.0);
        self.measure_columns(&mut g);
        let (mut min, mut max) = self.grid_min_max(&g, false);
        if let Some(width) = self.specified_table_width(&g, None) {
            min = min.max(width);
            max = min;
        } else if self.t.style(g.grid).layout.table_layout == TableLayout::Fixed
            && matches!(self.t.style(g.grid).size.width, Size::Percent(_))
        {
            // A fixed-layout table with a percentage width wants all the
            // room there is (browsers give it a preferred width of a
            // million pixels).
            max = max.max(1.0e6);
        }
        let captions = self.caption_min(wrapper);
        [min.max(captions), max.max(captions)]
    }

    /// The width of a table's wrapper box when `available` is there for
    /// it: the border-box width of its grid box (17.5.2).
    pub(crate) fn table_width(&mut self, wrapper: BoxId, available: f32, cb_w: f32) -> f32 {
        if let Some(w) = self.boundary_table_width(wrapper, available, cb_w) {
            return w;
        }
        let grid = self.grid_of(wrapper);
        if grid == NIL {
            return 0.0;
        }
        let mut g = self.build_grid(grid, cb_w);
        self.measure_columns(&mut g);
        let uncollapsed = self.used_table_width(&g, wrapper, available, cb_w);
        if g.cols.iter().any(|c| c.collapsed) {
            self.tables.last_uncollapsed = Some((wrapper, uncollapsed));
            self.distribute_columns(&mut g, uncollapsed);
            let vis_cols = g.cols.iter().filter(|c| !c.collapsed).count();
            let vis_w: f32 = g.cols.iter().map(|c| c.width).sum();
            let vis_gaps = if vis_cols == 0 {
                0.0
            } else {
                g.spacing.0 * (vis_cols as f32 + 1.0)
            };
            return fin(vis_w + vis_gaps + g.h_inset()).max(0.0);
        }
        uncollapsed
    }

    /// Minimum width implied by explicit column/first-row cell widths in
    /// fixed table layout (17.5.2.1): the sum of specified pixel column
    /// widths plus border spacing and table horizontal border/padding.
    fn fixed_layout_min_width(&self, g: &Grid) -> f32 {
        let ncols = g.ncols();
        if ncols == 0 {
            return g.h_inset();
        }
        let mut given: Vec<Option<f32>> = vec![None; ncols];
        for entry in &g.col_boxes {
            let is_group = self.t.boxes[entry.id as usize].kind == Kind::ColGroup;
            let width = match &self.t.style(entry.id).size.width {
                Size::Px(px) => Some(fin(*px).max(0.0)),
                _ => None,
            };
            let width = match (&self.t.style(entry.id).size.min_width, width) {
                (Size::Px(least), Some(width)) => Some(width.max(fin(*least))),
                (Size::Px(least), None) if *least > 0.0 => Some(fin(*least)),
                (_, width) => width,
            };
            if let Some(width) = width {
                for col in entry.first..(entry.first + entry.span).min(ncols as u32) {
                    if !is_group || given[col as usize].is_none() {
                        given[col as usize] = Some(width);
                    }
                }
            }
        }
        for index in 0..g.cells.len() {
            let cell = &g.cells[index];
            if cell.row != 0 {
                break;
            }
            let inset = self.cell_edges(g, index, 0.0).h_inset();
            let style = self.t.style(cell.id);
            let border_box = style.size.box_sizing == BoxSizing::BorderBox;
            let width = match &style.size.width {
                Size::Px(px) if border_box => Some(fin(*px).max(inset)),
                Size::Px(px) => Some(fin(*px).max(0.0) + inset),
                _ => None,
            };
            let max_width = match &style.size.max_width {
                MaxSize::Px(px) if border_box => Some(fin(*px).max(inset)),
                MaxSize::Px(px) => Some(fin(*px).max(0.0) + inset),
                _ => None,
            };
            let width = width.map(|w| match max_width {
                Some(limit) => w.min(limit),
                None => w,
            });
            if let Some(width) = width {
                let span = cell.colspan.max(1) as f32;
                let each = (width - g.spacing.0 * (span - 1.0)).max(0.0) / span;
                for col in cell.col..(cell.col + cell.colspan).min(ncols as u32) {
                    if given[col as usize].is_none() {
                        given[col as usize] = Some(each);
                    }
                }
            }
        }
        let sum: f32 = given.iter().flatten().sum();
        sum + g.h_gaps() + g.h_inset()
    }

    fn used_table_width(&mut self, g: &Grid, wrapper: BoxId, available: f32, cb_w: f32) -> f32 {
        let (min, max) = self.grid_min_max(g, true);
        let captions = self.caption_min(wrapper);
        let fixed_layout = self.t.style(g.grid).layout.table_layout == TableLayout::Fixed;
        let width = match self.specified_table_width(g, Some(cb_w)) {
            Some(width) if fixed_layout => width.max(self.fixed_layout_min_width(g)),
            Some(width) => width.max(min),
            None => max.min(available.max(0.0)).max(min),
        };
        let style = self.t.style(g.grid);
        let border_box = style.size.box_sizing == BoxSizing::BorderBox;
        let inset = g.h_inset();
        let mut width = width;
        if let Some(limit) = self.max_value(&style.size.max_width, Some(cb_w), border_box, inset) {
            width = width.min(limit + inset).max(min);
        }
        if let Some(least) = self.size_value(&style.size.min_width, Some(cb_w), border_box, inset) {
            width = width.max(least + inset);
        }
        fin(width.max(captions)).max(0.0)
    }

    /// Gives the columns their widths for a grid box `width` wide.
    fn distribute_columns(&mut self, g: &mut Grid, width: f32) {
        let ncols = g.ncols();
        if ncols == 0 {
            return;
        }
        let total = (width - g.h_inset() - g.h_gaps()).max(0.0);
        let fixed_layout = self.t.style(g.grid).layout.table_layout == TableLayout::Fixed
            && !self.t.style(g.grid).size.width.is_auto();
        if fixed_layout {
            self.fixed_columns(g, total);
        } else {
            auto_columns(&mut g.cols, total);
        }
        let any_collapsed = g.cols.iter().any(|c| c.collapsed);
        let mut x = g.bor[LEFT] + g.pad[LEFT];
        let mut vis_cols = 0usize;
        for column in &mut g.cols {
            let w = fin(column.width).max(0.0);
            column.orig_width = w;
            if column.collapsed {
                column.width = 0.0;
                column.x = x;
            } else {
                x += g.spacing.0;
                column.width = w;
                column.x = x;
                x += w;
                vis_cols += 1;
            }
        }
        let final_width = if any_collapsed {
            if vis_cols == 0 {
                g.h_inset()
            } else {
                x + g.spacing.0 + g.bor[RIGHT] + g.pad[RIGHT]
            }
        } else {
            width
        };
        if g.rtl {
            // Columns run from the right.
            let inner_left = g.bor[LEFT] + g.pad[LEFT];
            let inner_right = final_width - g.bor[RIGHT] - g.pad[RIGHT];
            for column in &mut g.cols {
                column.x = inner_right - (column.x - inner_left) - column.width;
            }
        }
    }

    /// 17.5.2.1: widths from the columns and the cells of the first row
    /// only; the rest of the table's width is shared by the others.
    fn fixed_columns(&mut self, g: &mut Grid, total: f32) {
        let ncols = g.ncols();
        let mut given: Vec<Option<f32>> = vec![None; ncols];
        for entry in &g.col_boxes {
            let is_group = self.t.boxes[entry.id as usize].kind == Kind::ColGroup;
            let width = match &self.t.style(entry.id).size.width {
                Size::Px(px) => Some(fin(*px).max(0.0)),
                Size::Percent(percent) => Some(fin(*percent).max(0.0) / 100.0 * total),
                _ => None,
            };
            let width = match (&self.t.style(entry.id).size.min_width, width) {
                (Size::Px(least), Some(width)) => Some(width.max(fin(*least))),
                (Size::Px(least), None) if *least > 0.0 => Some(fin(*least)),
                (_, width) => width,
            };
            if let Some(width) = width {
                for col in entry.first..(entry.first + entry.span).min(ncols as u32) {
                    if !is_group || given[col as usize].is_none() {
                        given[col as usize] = Some(width);
                    }
                }
            }
        }
        for index in 0..g.cells.len() {
            let (id, row, col, colspan) = {
                let cell = &g.cells[index];
                (cell.id, cell.row, cell.col, cell.colspan)
            };
            if row != 0 {
                break;
            }
            let inset = self.cell_edges(g, index, 0.0).h_inset();
            let style = self.t.style(id);
            let border_box = style.size.box_sizing == BoxSizing::BorderBox;
            let width = match &style.size.width {
                Size::Px(px) if border_box => Some(fin(*px).max(inset)),
                Size::Px(px) => Some(fin(*px).max(0.0) + inset),
                Size::Percent(percent) if border_box => {
                    Some((fin(*percent).max(0.0) / 100.0 * total).max(inset))
                }
                Size::Percent(percent) => Some(fin(*percent).max(0.0) / 100.0 * total + inset),
                _ => None,
            };
            let max_width = match &style.size.max_width {
                MaxSize::Px(px) if border_box => Some(fin(*px).max(inset)),
                MaxSize::Px(px) => Some(fin(*px).max(0.0) + inset),
                _ => None,
            };
            let width = width.map(|w| match max_width {
                Some(limit) => w.min(limit),
                None => w,
            });
            if let Some(width) = width {
                let span = colspan.max(1) as f32;
                let each = (width - g.spacing.0 * (span - 1.0)).max(0.0) / span;
                for col in col..(col + colspan).min(ncols as u32) {
                    if given[col as usize].is_none() {
                        given[col as usize] = Some(each);
                    }
                }
            }
        }
        let used: f32 = given.iter().flatten().sum();
        let unset = given.iter().filter(|width| width.is_none()).count() as f32;
        let rest = (total - used).max(0.0);
        for (column, width) in g.cols.iter_mut().zip(&given) {
            column.width = match width {
                Some(width) => *width,
                None => rest / unset,
            };
        }
        if unset == 0.0 && used < total && used > 0.0 {
            // Wider than its columns: they grow in proportion.
            for column in &mut g.cols {
                column.width *= total / used;
            }
        } else if unset == 0.0 && used <= 0.0 {
            for column in &mut g.cols {
                column.width = total / ncols as f32;
            }
        }
    }

    // ----- rows, cells, captions -----

    /// Lays out a table whose grid box is `width` wide. Returns the
    /// height of the wrapper box.
    pub(crate) fn table_layout(
        &mut self,
        wrapper: BoxId,
        width: f32,
        cb_w: f32,
        cb_h: Option<f32>,
    ) -> f32 {
        if let Some(h) = self.boundary_table_layout(wrapper, width, cb_w, cb_h) {
            return h;
        }
        let grid = self.grid_of(wrapper);
        self.t.boxes[wrapper as usize].w = width;
        if let Some((asked_for, fill)) = self.tables.fill.take()
            && asked_for == wrapper
            && grid != NIL
        {
            let captions = self.captions_height(wrapper, width);
            self.tables.fill = Some((grid, (fill - captions).max(0.0)));
        }
        let mark = self.pending_abs.len();
        let mut y = 0.0f32;
        let mut baseline = f32::NAN;
        let mut child = self.t.boxes[wrapper as usize].first_child;
        while child != NIL {
            let (next, kind) = {
                let c = &self.t.boxes[child as usize];
                (c.next, c.kind)
            };
            match kind {
                Kind::Caption => {
                    let edges = self.edges(child, width);
                    let (ml, _, content_w) = self.block_width(child, &edges, width, false);
                    self.store_edges(child, &edges);
                    let caption_mark = self.pending_abs.len();
                    let h = self.block_in_box(child, &edges, content_w, None);
                    {
                        let c = &mut self.t.boxes[child as usize];
                        c.x = ml;
                        c.y = y + edges.m(TOP);
                        c.flags |= flag::PLACED;
                    }
                    self.drain_abs(child, caption_mark);
                    y += edges.m(TOP) + h + edges.m(BOTTOM);
                }
                Kind::Table if child == grid => {
                    let h = self.grid_layout(grid, wrapper, width, cb_w, cb_h);
                    let b = &mut self.t.boxes[grid as usize];
                    b.x = 0.0;
                    b.y = y;
                    b.flags |= flag::PLACED;
                    if !b.first_baseline.is_nan() {
                        baseline = y + b.first_baseline;
                    }
                    y += h;
                }
                _ => {}
            }
            child = next;
        }
        let b = &mut self.t.boxes[wrapper as usize];
        b.first_baseline = baseline;
        b.last_baseline = baseline;
        // Boxes positioned against the table's own box.
        let _ = mark;
        fin(y).max(0.0)
    }

    /// The outer heights of a table's captions at `width`, measured
    /// without leaving anything behind.
    pub(crate) fn captions_height(&mut self, wrapper: BoxId, width: f32) -> f32 {
        let marks = (
            self.lines.len(),
            self.frags.len(),
            self.pending_abs.len(),
            self.tables.edges.len(),
            self.t.text.len(),
            self.t.advances.len(),
            self.t.joins.len(),
        );
        self.probe_depth = self.probe_depth.saturating_add(1);
        let mut total = 0.0f32;
        let mut child = self.t.boxes[wrapper as usize].first_child;
        while child != NIL {
            let (next, kind) = {
                let c = &self.t.boxes[child as usize];
                (c.next, c.kind)
            };
            if kind == Kind::Caption {
                let edges = self.edges(child, width);
                let (_, _, content_w) = self.block_width(child, &edges, width, false);
                let h = self.block_in_box(child, &edges, content_w, None);
                total += edges.m(TOP) + h + edges.m(BOTTOM);
            }
            child = next;
        }
        self.probe_depth = self.probe_depth.saturating_sub(1);
        self.lines.truncate(marks.0);
        self.frags.truncate(marks.1);
        self.pending_abs.truncate(marks.2);
        self.tables.edges.truncate(marks.3);
        self.t.text.truncate(marks.4);
        self.t.advances.truncate(marks.5);
        self.t.joins.truncate(marks.6);
        fin(total).max(0.0)
    }

    fn grid_layout(
        &mut self,
        grid: BoxId,
        wrapper: BoxId,
        width: f32,
        cb_w: f32,
        cb_h: Option<f32>,
    ) -> f32 {
        let mut g = self.build_grid(grid, cb_w);
        self.measure_columns(&mut g);
        let any_collapsed_col = g.cols.iter().any(|c| c.collapsed);
        let dist_width = if any_collapsed_col {
            match self.tables.last_uncollapsed {
                Some((w, u)) if w == wrapper => u,
                _ => self.used_table_width(&g, wrapper, cb_w, cb_w),
            }
        } else {
            width
        };
        self.distribute_columns(&mut g, dist_width);
        {
            let b = &mut self.t.boxes[grid as usize];
            b.w = width;
            b.pad = g.pad;
            b.bor = g.bor;
            if g.collapse {
                b.flags |= flag::COLLAPSED;
            }
        }
        let table_mark = self.pending_abs.len();
        let nrows = g.rows.len();
        let content_w = (width - g.h_inset()).max(0.0);
        let table_height = {
            let style = self.t.style(grid);
            let border_box = style.size.box_sizing == BoxSizing::BorderBox;
            let inset = g.v_inset();
            let mut h = self
                .size_value(&style.size.height, cb_h, border_box, inset)
                .map(|height| height + inset);
            if let Some(limit) = self.max_value(&style.size.max_height, cb_h, border_box, inset) {
                h = h.map(|height| height.min(limit + inset));
            }
            if let Some(least) = self.size_value(&style.size.min_height, cb_h, border_box, inset) {
                let least = least + inset;
                h = Some(h.map_or(least, |height| height.max(least)));
            }
            if let Some((asked_for, fill)) = self.tables.fill
                && asked_for == grid
            {
                self.tables.fill = None;
                h = Some(fill);
            }
            h
        };

        // The contents of every cell at its width.
        for index in 0..g.cells.len() {
            let (id, col, colspan) = {
                let cell = &g.cells[index];
                (cell.id, cell.col as usize, cell.colspan as usize)
            };
            let last = (col + colspan - 1).min(g.ncols() - 1);
            let first_vis = (col..=last).find(|&c| !g.cols[c].collapsed);
            let last_vis = (col..=last).rfind(|&c| !g.cols[c].collapsed);
            let some_cols_collapsed = (col..=last).any(|c| g.cols[c].collapsed);
            let uncollapsed_w = || {
                g.cols[col..=last]
                    .iter()
                    .map(|column| column.orig_width)
                    .sum::<f32>()
                    + g.spacing.0 * (last - col) as f32
            };
            let (all_cols_collapsed, cell_w, layout_w) = match (first_vis, last_vis) {
                (Some(fv), Some(lv)) => {
                    let vis_w = if g.rtl {
                        (g.cols[fv].x + g.cols[fv].width - g.cols[lv].x).max(0.0)
                    } else {
                        (g.cols[lv].x + g.cols[lv].width - g.cols[fv].x).max(0.0)
                    };
                    let layout_w = if some_cols_collapsed {
                        uncollapsed_w()
                    } else {
                        vis_w
                    };
                    (false, vis_w, layout_w)
                }
                _ => (true, 0.0, uncollapsed_w()),
            };
            let edges = self.cell_edges(&g, index, content_w);
            let inner_w = (layout_w - edges.h_inset()).max(0.0);
            {
                let b = &mut self.t.boxes[id as usize];
                b.pad = edges.pad;
                b.bor = edges.bor;
                b.margin = [0.0; 4];
                b.w = cell_w;
                b.flags |= flag::PLACED;
                if all_cols_collapsed {
                    b.a = NIL;
                } else if some_cols_collapsed {
                    b.b = NIL;
                }
                if g.collapse {
                    b.flags |= flag::COLLAPSED;
                }
                let empty =
                    b.first_child == NIL || (b.has(flag::INLINE_KIDS) && b.has(flag::IFC_EMPTY));
                if empty {
                    b.flags |= flag::EMPTY_CELL;
                }
            }
            let cell_h = {
                let style = self.t.style(id);
                let border_box = style.size.box_sizing == BoxSizing::BorderBox;
                let inset = edges.v_inset();
                let basis = table_height.map(|h| (h - g.v_inset()).max(0.0));
                self.size_value(&style.size.height, basis, border_box, inset)
            };
            let content_h = self.bfc_contents(id, inner_w, cell_h);
            let natural = content_h + edges.v_inset();
            self.finish_block(id, natural);
            let first = self.t.boxes[id as usize].first_baseline;
            let cell = &mut g.cells[index];
            cell.natural = natural;
            cell.baseline = if first.is_nan() {
                // No line inside: the bottom of the content box.
                natural - edges.pad[BOTTOM] - edges.bor[BOTTOM]
            } else {
                first
            };
        }

        // Row heights (17.5.3): what the cells in one row need, then what
        // the row and the cells ask for.
        let mut descents = vec![0.0f32; nrows];
        for index in 0..g.cells.len() {
            let (id, row, rowspan, natural, baseline) = {
                let cell = &g.cells[index];
                (
                    cell.id,
                    cell.row as usize,
                    cell.rowspan,
                    cell.natural,
                    cell.baseline,
                )
            };
            let style = self.t.style(id);
            let aligned = !matches!(
                style.layout.vertical_align,
                VerticalAlign::Top | VerticalAlign::Middle | VerticalAlign::Bottom
            );
            let inset =
                self.t.boxes[id as usize].inset(TOP) + self.t.boxes[id as usize].inset(BOTTOM);
            let border_box = style.size.box_sizing == BoxSizing::BorderBox;
            let asked = match &style.size.height {
                Size::Px(px) if border_box => fin(*px).max(0.0),
                Size::Px(px) => fin(*px).max(0.0) + inset,
                _ => 0.0,
            };
            if rowspan == 1 {
                let r = &mut g.rows[row];
                if aligned {
                    r.ascent = r.ascent.max(baseline);
                    descents[row] = descents[row].max(natural - baseline);
                }
                r.height = r.height.max(natural).max(asked);
            }
        }
        for (row, descent) in descents.iter().enumerate() {
            let r = &mut g.rows[row];
            r.height = r.height.max(r.ascent + descent);
        }
        for row in 0..nrows {
            let id = g.rows[row].id;
            let asked = match &self.t.style(id).size.height {
                Size::Px(px) => fin(*px).max(0.0),
                size @ Size::Percent(_) => table_height
                    .and_then(|height| size.resolve((height - g.v_inset()).max(0.0)))
                    .map_or(0.0, fin),
                _ => 0.0,
            };
            g.rows[row].height = g.rows[row].height.max(asked);
        }
        // Cells over several rows: what they lack is shared by the rows.
        for index in 0..g.cells.len() {
            let (id, row, rowspan, natural) = {
                let cell = &g.cells[index];
                (
                    cell.id,
                    cell.row as usize,
                    cell.rowspan as usize,
                    cell.natural,
                )
            };
            if rowspan <= 1 {
                continue;
            }
            let style = self.t.style(id);
            let inset =
                self.t.boxes[id as usize].inset(TOP) + self.t.boxes[id as usize].inset(BOTTOM);
            let asked = match &style.size.height {
                Size::Px(px) => fin(*px).max(0.0) + inset,
                _ => 0.0,
            };
            let last = (row + rowspan).min(nrows);
            let have: f32 = g.rows[row..last].iter().map(|r| r.height).sum::<f32>()
                + g.spacing.1 * (last - row - 1) as f32;
            let short = natural.max(asked) - have;
            if short > 0.0 {
                let each = short / (last - row) as f32;
                for r in &mut g.rows[row..last] {
                    r.height += each;
                }
            }
        }
        // A table taller than its rows makes them taller.
        let v_gaps = if nrows == 0 {
            0.0
        } else {
            g.spacing.1 * (nrows as f32 + 1.0)
        };
        let rows_total: f32 = g.rows.iter().map(|r| r.height).sum();
        let mut height = rows_total + v_gaps + g.v_inset();
        if let Some(asked) = table_height
            && asked > height
        {
            let extra = asked - height;
            if nrows > 0 {
                for r in &mut g.rows {
                    r.height += if rows_total > 0.0 {
                        extra * r.height / rows_total
                    } else {
                        extra / nrows as f32
                    };
                }
            }
            height = asked;
        }
        let any_collapsed_row = g.rows.iter().any(|r| r.collapsed);
        let mut y = g.bor[TOP] + g.pad[TOP];
        let mut vis_rows = 0usize;
        if any_collapsed_row {
            for r in &mut g.rows {
                if r.collapsed {
                    r.height = 0.0;
                    r.y = y;
                } else {
                    y += g.spacing.1;
                    r.height = fin(r.height).max(0.0);
                    r.y = y;
                    y += r.height;
                    vis_rows += 1;
                }
            }
            height = if vis_rows == 0 {
                g.v_inset()
            } else {
                y + g.spacing.1 + g.bor[BOTTOM] + g.pad[BOTTOM]
            };
        } else {
            y += g.spacing.1;
            for r in &mut g.rows {
                r.height = fin(r.height).max(0.0);
                r.y = y;
                y += r.height + g.spacing.1;
            }
        }

        // Place the row groups, rows and cells. Positions are kept
        // against the parent box, all of them measured from the grid box
        // here.
        let first_vis_col = g.cols.iter().find(|c| !c.collapsed);
        let last_vis_col = g.cols.iter().rfind(|c| !c.collapsed);
        let (left, right) = match (first_vis_col, last_vis_col) {
            (Some(first), Some(last)) if g.rtl => (last.x, first.x + first.width),
            (Some(first), Some(last)) => (first.x, last.x + last.width),
            _ => (g.bor[LEFT] + g.pad[LEFT], g.bor[LEFT] + g.pad[LEFT]),
        };
        let mut group_rects: Vec<(f32, f32)> = Vec::with_capacity(g.groups.len());
        for group in &g.groups {
            let (top, bottom) = if group.count == 0 {
                let at = g
                    .rows
                    .get(group.first as usize)
                    .map_or(y - g.spacing.1, |r| r.y);
                (at, at)
            } else {
                let start = group.first as usize;
                let end = (group.first + group.count) as usize;
                let first_vis = g.rows[start..end].iter().find(|r| !r.collapsed);
                let last_vis = g.rows[start..end].iter().rfind(|r| !r.collapsed);
                match (first_vis, last_vis) {
                    (Some(first), Some(last)) => (first.y, last.y + last.height),
                    _ => {
                        let at = g.rows[start].y;
                        (at, at)
                    }
                }
            };
            group_rects.push((top, bottom));
            let b = &mut self.t.boxes[group.id as usize];
            b.x = left;
            b.y = top;
            b.w = right - left;
            b.h = bottom - top;
            b.flags |= flag::PLACED;
        }
        for r in &g.rows {
            let group_top = group_rects[r.group as usize].0;
            let b = &mut self.t.boxes[r.id as usize];
            b.x = 0.0;
            b.y = r.y - group_top;
            b.w = right - left;
            b.h = r.height;
            b.first_baseline = r.ascent;
            b.flags |= flag::PLACED;
        }
        for index in 0..g.cells.len() {
            let (id, row, rowspan, col, colspan, natural, baseline) = {
                let cell = &g.cells[index];
                (
                    cell.id,
                    cell.row as usize,
                    cell.rowspan as usize,
                    cell.col as usize,
                    cell.colspan as usize,
                    cell.natural,
                    cell.baseline,
                )
            };
            let last_row = (row + rowspan - 1).min(nrows - 1);
            let last_col = (col + colspan - 1).min(g.ncols() - 1);
            let first_vis_r = (row..=last_row).find(|&r| !g.rows[r].collapsed);
            let last_vis_r = (row..=last_row).rfind(|&r| !g.rows[r].collapsed);
            let (all_rows_collapsed, cell_h) = match (first_vis_r, last_vis_r) {
                (Some(fr), Some(lr)) => (
                    false,
                    (g.rows[lr].y + g.rows[lr].height - g.rows[fr].y).max(0.0),
                ),
                _ => (true, 0.0),
            };
            let first_vis_c = (col..=last_col).find(|&c| !g.cols[c].collapsed);
            let last_vis_c = (col..=last_col).rfind(|&c| !g.cols[c].collapsed);
            let x = match (first_vis_c, last_vis_c) {
                (Some(fc), Some(lc)) => g.cols[fc].x.min(g.cols[lc].x),
                _ => g.cols[col].x,
            };
            let dy = match &self.t.style(id).layout.vertical_align {
                VerticalAlign::Top => 0.0,
                VerticalAlign::Bottom => cell_h - natural,
                VerticalAlign::Middle => (cell_h - natural) / 2.0,
                _ => g.rows[row].ascent - baseline,
            }
            .max(0.0);
            {
                let b = &mut self.t.boxes[id as usize];
                b.x = x - left;
                b.y = match first_vis_r {
                    Some(fr) if fr != row => g.rows[fr].y - g.rows[row].y,
                    _ => 0.0,
                };
                b.h = cell_h;
                if all_rows_collapsed {
                    b.a = NIL;
                }
                if !b.first_baseline.is_nan() {
                    b.first_baseline += dy;
                    b.last_baseline += dy;
                }
            }
            let dx = match (first_vis_c, last_vis_c) {
                (Some(fc), Some(lc)) => {
                    if g.rtl {
                        -g.cols[lc + 1..=last_col]
                            .iter()
                            .filter(|c| c.collapsed)
                            .map(|c| c.orig_width)
                            .sum::<f32>()
                    } else {
                        -g.cols[col..fc]
                            .iter()
                            .filter(|c| c.collapsed)
                            .map(|c| c.orig_width)
                            .sum::<f32>()
                    }
                }
                _ => 0.0,
            };
            if dx != 0.0 || dy != 0.0 {
                self.shift_contents(id, dx, dy, table_mark);
            }
            // Boxes positioned against the cell, now that it has its
            // height.
            self.drain_abs(id, table_mark);
        }

        // Columns and column groups: boxes for what is asked about them
        // and for their backgrounds.
        let first_vis_row = g.rows.iter().find(|r| !r.collapsed);
        let last_vis_row = g.rows.iter().rfind(|r| !r.collapsed);
        let (rows_top, rows_bottom) = match (first_vis_row, last_vis_row) {
            (Some(first), Some(last)) => (first.y, last.y + last.height),
            _ => (g.bor[TOP] + g.pad[TOP], g.bor[TOP] + g.pad[TOP]),
        };
        // Groups and lone columns first: the columns of a group are
        // placed against it.
        for inside_group in [false, true] {
            for entry in &g.col_boxes {
                if (entry.group != NIL) != inside_group {
                    continue;
                }
                let first = entry.first as usize;
                let last = ((entry.first + entry.span) as usize).min(g.ncols());
                let (parent_x, parent_y) = if inside_group {
                    let p = &self.t.boxes[entry.group as usize];
                    (p.x, p.y)
                } else {
                    (0.0, 0.0)
                };
                let first_vis = (first..last).find(|&c| !g.cols[c].collapsed);
                let last_vis = (first..last).rfind(|&c| !g.cols[c].collapsed);
                let b = &mut self.t.boxes[entry.id as usize];
                match (first_vis, last_vis) {
                    (Some(fc), Some(lc)) => {
                        let a = &g.cols[fc];
                        let c = &g.cols[lc];
                        let x0 = a.x.min(c.x);
                        let x1 = (a.x + a.width).max(c.x + c.width);
                        b.x = x0 - parent_x;
                        b.y = rows_top - parent_y;
                        b.w = x1 - x0;
                        b.h = if x1 > x0 { rows_bottom - rows_top } else { 0.0 };
                    }
                    _ => {
                        let x0 = if first < last { g.cols[first].x } else { left };
                        b.x = x0 - parent_x;
                        b.y = 0.0;
                        b.w = 0.0;
                        b.h = 0.0;
                    }
                }
                b.flags |= flag::PLACED;
            }
        }

        if g.collapse {
            self.record_collapsed(&g, left, right);
        }
        let b = &mut self.t.boxes[grid as usize];
        b.h = fin(height).max(0.0);
        // 17.5.3: the baseline of a table is that of its first row.
        // Without a line in any of its cells that is the bottom of their
        // content boxes, at the height the row gave them.
        let mut any_cell = false;
        let mut any_aligned_line = false;
        let mut fallback_baseline = f32::NAN;
        let mut content_bottom = 0.0f32;
        for cell in g.cells.iter().filter(|cell| cell.row == 0) {
            any_cell = true;
            let c = &self.t.boxes[cell.id as usize];
            let aligned = !matches!(
                self.t.style(cell.id).layout.vertical_align,
                VerticalAlign::Top | VerticalAlign::Middle | VerticalAlign::Bottom
            );
            if c.first_baseline.is_nan() {
                content_bottom = content_bottom.max(c.h - c.pad[BOTTOM] - c.bor[BOTTOM]);
            } else {
                if aligned {
                    any_aligned_line = true;
                }
                if fallback_baseline.is_nan() {
                    fallback_baseline = c.first_baseline;
                }
            }
        }
        let baseline = match g.rows.first() {
            Some(r) if any_aligned_line => r.y + r.ascent,
            Some(r) if !fallback_baseline.is_nan() => r.y + fallback_baseline,
            Some(r) if any_cell => r.y + content_bottom,
            _ => f32::NAN,
        };
        let b = &mut self.t.boxes[grid as usize];
        b.first_baseline = baseline;
        b.last_baseline = baseline;
        b.h
    }

    /// Moves everything inside a cell by `(dx, dy)`.
    pub(crate) fn shift_contents(&mut self, cell: BoxId, dx: f32, dy: f32, mark: usize) {
        // Lines and what is on them.
        if self.t.boxes[cell as usize].has(flag::INLINE_KIDS) {
            let (start, count) = self.t.boxes[cell as usize].lines;
            for line in &mut self.lines[start as usize..(start + count) as usize] {
                line.x += dx;
                line.y += dy;
                line.baseline += dy;
                for frag in &mut self.frags[line.first as usize..(line.first + line.count) as usize]
                {
                    frag.x += dx;
                    frag.y += dy;
                    frag.baseline += dy;
                    crate::words::shift(&mut self.t.joins, frag, dx);
                }
            }
        }
        // Boxes whose position is measured from the cell: its children,
        // and theirs through inline boxes.
        let mut stack = vec![self.t.boxes[cell as usize].first_child];
        while let Some(mut at) = stack.pop() {
            while at != NIL {
                let b = &mut self.t.boxes[at as usize];
                let next = b.next;
                if b.kind == Kind::Inline {
                    if b.first_child != NIL {
                        stack.push(b.first_child);
                    }
                } else if b.has(flag::PLACED) {
                    b.x += dx;
                    b.y += dy;
                }
                at = next;
            }
        }
        for pending in self.pending_abs.iter_mut().skip(mark) {
            if pending.from == cell {
                pending.sx += dx;
                pending.sy += dy;
            }
        }
    }

    /// The pieces of the collapsed borders, to be drawn over the cells.
    fn record_collapsed(&mut self, g: &Grid, left: f32, right: f32) {
        let nrows = g.rows.len();
        let ncols = g.ncols();
        let start = self.tables.edges.len() as u32;
        if nrows > 0 && ncols > 0 && !g.vedge.is_empty() {
            let _ = (left, right);
            // The x of each column boundary and the y of each row
            // boundary.
            let boundary_x = |boundary: usize| -> f32 {
                if g.rtl {
                    if boundary == 0 {
                        g.cols[0].x + g.cols[0].width
                    } else {
                        g.cols[boundary - 1].x
                    }
                } else if boundary == ncols {
                    g.cols[ncols - 1].x + g.cols[ncols - 1].width
                } else {
                    g.cols[boundary].x
                }
            };
            let boundary_y = |boundary: usize| -> f32 {
                if boundary == nrows {
                    g.rows[nrows - 1].y + g.rows[nrows - 1].height
                } else {
                    g.rows[boundary].y
                }
            };
            let visible = |bd: &Bd| {
                bd.width > 0.0
                    && !matches!(bd.style, BorderStyle::None | BorderStyle::Hidden)
                    && bd.color.a > 0
            };
            // The widest vertical border meeting a corner, to make the
            // horizontal ones reach across it.
            let corner = |row_boundary: usize, col_boundary: usize| -> f32 {
                let mut width = 0.0f32;
                if row_boundary > 0 {
                    width =
                        width.max(g.vedge[(row_boundary - 1) * (ncols + 1) + col_boundary].width);
                }
                if row_boundary < nrows {
                    width = width.max(g.vedge[row_boundary * (ncols + 1) + col_boundary].width);
                }
                width
            };
            // Whether `a` beats (or ties with) `b` per 17.6.2.1.
            let beats = |a: Bd, b: Bd| -> bool {
                let w = better(a, b);
                w.width == a.width
                    && w.style == a.style
                    && w.origin == a.origin
                    && w.color == a.color
            };
            for boundary in 0..=nrows {
                let adj_vis = (boundary > 0 && !g.rows[boundary - 1].collapsed)
                    || (boundary < nrows && !g.rows[boundary].collapsed);
                if !adj_vis {
                    continue;
                }
                let y = boundary_y(boundary);
                let mut col = 0;
                while col < ncols {
                    if g.cols[col].collapsed {
                        col += 1;
                        continue;
                    }
                    let bd = g.hedge[boundary * ncols + col];
                    // Pieces alike side by side are drawn as one.
                    let mut end = col + 1;
                    while end < ncols && !g.cols[end].collapsed {
                        let next = g.hedge[boundary * ncols + end];
                        if next.width != bd.width
                            || next.style != bd.style
                            || next.color != bd.color
                        {
                            break;
                        }
                        end += 1;
                    }
                    if visible(&bd) {
                        let (mut x0, mut x1) = (boundary_x(col), boundary_x(end));
                        let (c0, c1) = (corner(boundary, col), corner(boundary, end));
                        let prev_col = (0..col).rfind(|&c| !g.cols[c].collapsed);
                        let next_col = (end..ncols).find(|&c| !g.cols[c].collapsed);
                        let prev_wins = prev_col.is_some_and(|p| {
                            let pbd = g.hedge[boundary * ncols + p];
                            visible(&pbd) && beats(pbd, bd)
                        });
                        let next_wins = next_col.is_some_and(|n| {
                            let nbd = g.hedge[boundary * ncols + n];
                            visible(&nbd) && !beats(bd, nbd)
                        });
                        if g.rtl {
                            std::mem::swap(&mut x0, &mut x1);
                            if next_wins {
                                x0 += (c1 / 2.0).ceil();
                            } else {
                                x0 -= (c1 / 2.0).floor();
                            }
                            if prev_wins {
                                x1 -= (c0 / 2.0).floor();
                            } else {
                                x1 += (c0 / 2.0).ceil();
                            }
                        } else {
                            if prev_wins {
                                x0 += (c0 / 2.0).ceil();
                            } else {
                                x0 -= (c0 / 2.0).floor();
                            }
                            if next_wins {
                                x1 -= (c1 / 2.0).floor();
                            } else {
                                x1 += (c1 / 2.0).ceil();
                            }
                        }
                        if x1 > x0 {
                            self.tables.edges.push(CollapsedEdge {
                                rect: [x0, (y - bd.width / 2.0).ceil(), x1 - x0, bd.width],
                                color: bd.color,
                                style: bd.style,
                                side: TOP as u8,
                            });
                        }
                    }
                    col = end;
                }
            }
            for boundary in 0..=ncols {
                let adj_vis = (boundary > 0 && !g.cols[boundary - 1].collapsed)
                    || (boundary < ncols && !g.cols[boundary].collapsed);
                if !adj_vis {
                    continue;
                }
                let x = boundary_x(boundary);
                let mut row = 0;
                while row < nrows {
                    if g.rows[row].collapsed {
                        row += 1;
                        continue;
                    }
                    let bd = g.vedge[row * (ncols + 1) + boundary];
                    let mut end = row + 1;
                    while end < nrows && !g.rows[end].collapsed {
                        let next = g.vedge[end * (ncols + 1) + boundary];
                        if next.width != bd.width
                            || next.style != bd.style
                            || next.color != bd.color
                        {
                            break;
                        }
                        end += 1;
                    }
                    if visible(&bd) {
                        let h_corner = |row_boundary: usize, col_boundary: usize| -> Bd {
                            let mut best = NO_BORDER;
                            if col_boundary > 0 && !g.cols[col_boundary - 1].collapsed {
                                best =
                                    better(best, g.hedge[row_boundary * ncols + col_boundary - 1]);
                            }
                            if col_boundary < ncols && !g.cols[col_boundary].collapsed {
                                best = better(best, g.hedge[row_boundary * ncols + col_boundary]);
                            }
                            best
                        };
                        let (mut y0, mut y1) = (boundary_y(row), boundary_y(end));
                        let h_top = h_corner(row, boundary);
                        if visible(&h_top) && beats(h_top, bd) {
                            y0 = (y0 - h_top.width / 2.0).ceil() + h_top.width;
                        }
                        let h_bot = h_corner(end, boundary);
                        if visible(&h_bot) && beats(h_bot, bd) {
                            y1 = (y1 - h_bot.width / 2.0).ceil();
                        }
                        if y1 > y0 {
                            self.tables.edges.push(CollapsedEdge {
                                rect: [(x - bd.width / 2.0).ceil(), y0, bd.width, y1 - y0],
                                color: bd.color,
                                style: bd.style,
                                side: LEFT as u8,
                            });
                        }
                    }
                    row = end;
                }
            }
        }
        let count = self.tables.edges.len() as u32 - start;
        self.t.boxes[g.grid as usize].items = (start, count);
    }
}

/// The automatic distribution of a table's width over its columns: every
/// column starts at its minimum; columns with a percentage take their
/// share, columns with a width take it, the others share what is left in
/// proportion to their preferred widths. What is still left over goes to
/// the columns by kind, what is lacking is taken back the same way.
fn auto_columns(cols: &mut [TCol], total: f32) {
    let mut available = total;
    for column in cols.iter_mut() {
        column.width = column.min;
        available -= column.min;
    }
    // Percentages, capped at 100% in all.
    let mut percent_left = 100.0f32;
    for column in cols.iter_mut() {
        if column.percent > 0.0 {
            let percent = column.percent.min(percent_left).max(0.0);
            percent_left -= percent;
            let wanted = (total * percent / 100.0).max(column.min);
            available += column.width - wanted;
            column.width = wanted;
        }
    }
    // Widths.
    for column in cols.iter_mut() {
        if column.percent <= 0.0 && column.fixed && column.max > column.width {
            available += column.width - column.max;
            column.width = column.max;
        }
    }
    // The others, in proportion to what they would like.
    let is_auto = |column: &TCol| column.percent <= 0.0 && !column.fixed;
    if available > 0.0 {
        let mut total_auto: f32 = cols.iter().filter(|c| is_auto(c)).map(|c| c.max).sum();
        let auto_min: f32 = cols.iter().filter(|c| is_auto(c)).map(|c| c.width).sum();
        if total_auto > 0.0 {
            available += auto_min;
            for column in cols.iter_mut().filter(|c| is_auto(c)) {
                let width = if total_auto > 0.0 {
                    (available * column.max / total_auto).max(column.width)
                } else {
                    column.width
                };
                // Never more than it would like while others wait.
                let width = width.min(column.max.max(column.width));
                available -= width;
                total_auto -= column.max;
                column.width = width;
            }
        }
    }
    // Still room: to the auto columns, else those with widths, else
    // those with percentages, in proportion; to all evenly as a last
    // resort.
    for share in [Share::Auto, Share::Fixed, Share::Percent] {
        if available <= 0.005 {
            break;
        }
        let matches = |column: &TCol| match share {
            Share::Auto => is_auto(column) && column.max > 0.0,
            Share::Fixed => column.percent <= 0.0 && column.fixed,
            Share::Percent => column.percent > 0.0,
        };
        let weight = |column: &TCol| match share {
            Share::Percent => column.percent,
            _ => column.max,
        };
        let total_weight: f32 = cols.iter().filter(|c| matches(c)).map(weight).sum();
        let count = cols.iter().filter(|c| matches(c)).count() as f32;
        if count == 0.0 {
            continue;
        }
        let extra = available;
        for column in cols.iter_mut().filter(|c| matches(c)) {
            let part = if total_weight > 0.0 {
                extra * weight(column) / total_weight
            } else {
                extra / count
            };
            column.width += part;
            available -= part;
        }
    }
    if available > 0.005 && !cols.is_empty() {
        let each = available / cols.len() as f32;
        for column in cols.iter_mut() {
            column.width += each;
        }
        available = 0.0;
    }
    // Too much was promised: take it back from the auto columns, then
    // the ones with widths, then the ones with percentages, down to their
    // minimum.
    for share in [Share::Auto, Share::Fixed, Share::Percent] {
        if available >= -0.005 {
            break;
        }
        let matches = |column: &TCol| match share {
            Share::Auto => is_auto(column),
            Share::Fixed => column.percent <= 0.0 && column.fixed,
            Share::Percent => column.percent > 0.0,
        };
        let slack: f32 = cols
            .iter()
            .filter(|c| matches(c))
            .map(|c| c.width - c.min)
            .sum();
        if slack <= 0.0 {
            continue;
        }
        let take = (-available).min(slack);
        for column in cols.iter_mut().filter(|c| matches(c)) {
            let part = take * (column.width - column.min) / slack;
            column.width -= part;
        }
        available += take;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(min: f32, max: f32) -> TCol {
        TCol {
            min,
            max,
            ..TCol::default()
        }
    }

    fn widths(cols: &[TCol]) -> Vec<f32> {
        cols.iter().map(|column| column.width.round()).collect()
    }

    #[test]
    fn columns_share_in_proportion_to_what_they_would_like() {
        // Room for everything: each gets its preferred width, and the
        // rest in proportion.
        let mut cols = [column(10.0, 100.0), column(10.0, 300.0)];
        auto_columns(&mut cols, 800.0);
        assert_eq!(widths(&cols), [200.0, 600.0]);
        // Between minimum and preferred.
        let mut cols = [column(10.0, 100.0), column(10.0, 300.0)];
        auto_columns(&mut cols, 200.0);
        assert_eq!(widths(&cols), [50.0, 150.0]);
        // Less than the minimum: the minimum.
        let mut cols = [column(40.0, 100.0), column(60.0, 300.0)];
        auto_columns(&mut cols, 50.0);
        assert_eq!(widths(&cols), [40.0, 60.0]);
    }

    #[test]
    fn percentages_and_widths_come_first() {
        let mut cols = [column(10.0, 50.0), column(10.0, 50.0), column(10.0, 50.0)];
        cols[0].percent = 50.0;
        cols[1].fixed = true;
        cols[1].max = 100.0;
        auto_columns(&mut cols, 400.0);
        assert_eq!(widths(&cols), [200.0, 100.0, 100.0]);
    }

    #[test]
    fn the_stronger_border_wins() {
        let bd = |width: f32, style: BorderStyle, origin: u8| Bd {
            width,
            style,
            color: Rgba::TRANSPARENT,
            origin,
        };
        // Wider beats narrower.
        assert_eq!(
            better(
                bd(1.0, BorderStyle::Solid, 6),
                bd(3.0, BorderStyle::Dotted, 1)
            )
            .width,
            3.0
        );
        // Hidden beats everything.
        assert_eq!(
            better(
                bd(5.0, BorderStyle::Solid, 6),
                bd(0.0, BorderStyle::Hidden, 1)
            )
            .style,
            BorderStyle::Hidden
        );
        // Same width: double over solid.
        assert_eq!(
            better(
                bd(3.0, BorderStyle::Solid, 6),
                bd(3.0, BorderStyle::Double, 1)
            )
            .style,
            BorderStyle::Double
        );
        // Same width and style: the cell over the row; the first of two
        // cells.
        assert_eq!(
            better(
                bd(3.0, BorderStyle::Solid, 5),
                bd(3.0, BorderStyle::Solid, 6)
            )
            .origin,
            6
        );
        let first = Bd {
            color: Rgba::new(1, 2, 3, 255),
            ..bd(3.0, BorderStyle::Solid, 6)
        };
        assert_eq!(
            better(first, bd(3.0, BorderStyle::Solid, 6)).color,
            first.color
        );
    }
}

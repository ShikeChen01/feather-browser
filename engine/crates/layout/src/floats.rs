//! Floats of one block formatting context (CSS 2.1 section 9.5.1).
//!
//! Coordinates are those of the formatting context. Floats are kept in
//! the order they were placed, which is also the order of their tops
//! (rule 5: a float is never higher than an earlier one). The floats that
//! can touch a band `top..bottom` are then a prefix of that list (those
//! whose top is above the band's bottom), less those whose bottom is not
//! below `top`. A segment tree over blocks of the list keeps for each
//! node the range of its floats' bottoms and what they give a query (the
//! farthest edges, the nearest bottom), so a query takes a node that lies
//! wholly in the band at once, skips one wholly above it, and looks at
//! single floats only where the band's top cuts through a node: some
//! `log n` steps when the floats go down the page, where scanning the
//! list cost one step per float still reaching below the band's top (all
//! of them, for the lines beside a column of floats). A query first looks
//! at a few floats back from the end of the prefix, which is all most
//! bands need. The answers are maxima and minima of the same numbers, so
//! they are exactly those of the scan.

use std::cell::Cell;

/// The margin box of a placed float.
#[derive(Clone, Copy, Debug)]
struct Placed {
    left: f32,
    right: f32,
    top: f32,
    bottom: f32,
}

impl Placed {
    /// Whether the float touches the band `top..bottom` (a band of no
    /// height still touches floats it lies in). A zero-height float only
    /// intrudes into bands that strictly straddle its y coordinate.
    fn hits(&self, top: f32, bottom: f32) -> bool {
        if self.bottom > self.top {
            self.bottom > top && (self.top < bottom || self.top <= top)
        } else {
            self.top > top && self.top < bottom
        }
    }

    /// A float of no width takes no room for lines and floats.
    fn wide(&self) -> bool {
        self.right > self.left
    }

    /// What [`FloatCtx::float_edges`] counts: a zero-width float with
    /// positive height still bounds an adjoining formatting context with
    /// negative margins.
    fn edge(&self) -> bool {
        if self.bottom > self.top {
            self.right >= self.left
        } else {
            self.right > self.left
        }
    }
}

/// Floats per leaf of the tree.
const BLOCK: usize = 16;

/// Floats a query looks at one by one before it asks the tree.
const SCAN: u32 = 32;

/// What the floats under a node of the tree give a query.
#[derive(Clone, Copy, Debug)]
struct Agg {
    /// Of every float.
    min_bottom: f32,
    max_bottom: f32,
    /// Of the floats that are [`Placed::wide`].
    wide: bool,
    wide_max_right: f32,
    wide_min_left: f32,
    wide_min_bottom: f32,
    /// Of the floats that count as an [`Placed::edge`].
    edge: bool,
    edge_max_right: f32,
    edge_min_left: f32,
}

const EMPTY: Agg = Agg {
    min_bottom: f32::INFINITY,
    max_bottom: f32::NEG_INFINITY,
    wide: false,
    wide_max_right: f32::NEG_INFINITY,
    wide_min_left: f32::INFINITY,
    wide_min_bottom: f32::INFINITY,
    edge: false,
    edge_max_right: f32::NEG_INFINITY,
    edge_min_left: f32::INFINITY,
};

impl Agg {
    fn add_float(&mut self, float: &Placed) {
        self.min_bottom = self.min_bottom.min(float.bottom);
        self.max_bottom = self.max_bottom.max(float.bottom);
        if float.wide() {
            self.wide = true;
            self.wide_max_right = self.wide_max_right.max(float.right);
            self.wide_min_left = self.wide_min_left.min(float.left);
            self.wide_min_bottom = self.wide_min_bottom.min(float.bottom);
        }
        if float.edge() {
            self.edge = true;
            self.edge_max_right = self.edge_max_right.max(float.right);
            self.edge_min_left = self.edge_min_left.min(float.left);
        }
    }

    fn add(&mut self, other: &Agg) {
        self.min_bottom = self.min_bottom.min(other.min_bottom);
        self.max_bottom = self.max_bottom.max(other.max_bottom);
        if other.wide {
            self.wide = true;
            self.wide_max_right = self.wide_max_right.max(other.wide_max_right);
            self.wide_min_left = self.wide_min_left.min(other.wide_min_left);
            self.wide_min_bottom = self.wide_min_bottom.min(other.wide_min_bottom);
        }
        if other.edge {
            self.edge = true;
            self.edge_max_right = self.edge_max_right.max(other.edge_max_right);
            self.edge_min_left = self.edge_min_left.min(other.edge_min_left);
        }
    }
}

/// Keeps the larger (or smaller) of what it is shown.
fn keep(found: &Cell<Option<f32>>, value: f32, larger: bool) {
    found.set(Some(match found.get() {
        None => value,
        Some(old) if larger => old.max(value),
        Some(old) => old.min(value),
    }));
}

/// The floats of one side.
#[derive(Default)]
struct Side {
    floats: Vec<Placed>,
    /// `max_bottom[i]` is the lowest bottom among `floats[..=i]`: a scan
    /// back from a band's last float can stop where it is above the band.
    max_bottom: Vec<f32>,
    /// Segment tree over blocks of `BLOCK` floats: node 1 is the root,
    /// node `i` has children `2i` and `2i + 1`, the leaves are
    /// `cap..2 * cap`. Empty while there are no floats, and for good when
    /// a top comes out of order (then every query looks at every float).
    tree: Vec<Agg>,
    cap: usize,
    unsorted: bool,
}

impl Side {
    fn push(&mut self, placed: Placed) {
        let before = self.max_bottom.last().copied().unwrap_or(f32::NEG_INFINITY);
        self.max_bottom.push(before.max(placed.bottom));
        // Tops go down the page; one that was not finite was moved to 0
        // by `place`, which can put it above an earlier float.
        if let Some(last) = self.floats.last()
            && (placed.top < last.top || placed.top.is_nan() || last.top.is_nan())
        {
            self.unsorted = true;
            self.tree = Vec::new();
            self.cap = 0;
        }
        self.floats.push(placed);
        if self.unsorted {
            return;
        }
        let block = (self.floats.len() - 1) / BLOCK;
        if block >= self.cap {
            self.rebuild();
            return;
        }
        let mut node = self.cap + block;
        while node >= 1 {
            if let Some(agg) = self.tree.get_mut(node) {
                agg.add_float(&placed);
            }
            node /= 2;
        }
    }

    /// Makes the tree again, with room for twice as many blocks.
    fn rebuild(&mut self) {
        let blocks = self.floats.len().div_ceil(BLOCK);
        let mut cap = self.cap.max(1);
        while cap < blocks {
            cap *= 2;
        }
        self.cap = cap;
        self.tree.clear();
        self.tree.resize(2 * cap, EMPTY);
        for (block, floats) in self.floats.chunks(BLOCK).enumerate() {
            let leaf = &mut self.tree[cap + block];
            for float in floats {
                leaf.add_float(float);
            }
        }
        for node in (1..cap).rev() {
            let mut agg = self.tree[2 * node];
            agg.add(&self.tree[2 * node + 1]);
            self.tree[node] = agg;
        }
    }

    fn lowest(&self) -> Option<f32> {
        self.max_bottom.last().copied()
    }

    /// Visits what touches the band `top..bottom`: `node` is offered the
    /// summary of a node whose floats all touch it and says whether it
    /// took it (if not, its floats are visited one by one); `each` gets
    /// every other float that touches it.
    fn visit(
        &self,
        top: f32,
        bottom: f32,
        mut node: impl FnMut(&Agg) -> bool,
        mut each: impl FnMut(&Placed),
    ) {
        if self.floats.is_empty() || top.is_nan() {
            return;
        }
        if self.tree.is_empty() {
            for (float, &below) in self.floats.iter().zip(&self.max_bottom).rev() {
                if below <= top {
                    break;
                }
                if float.hits(top, bottom) {
                    each(float);
                }
            }
            return;
        }
        // The tops are in order: every float touching the band is before
        // `limit`, and every one there whose bottom is below `top` (or, of
        // no height, whose top is) touches it.
        let limit = self
            .floats
            .partition_point(|float| float.top < bottom || float.top <= top);
        // Most bands touch a few floats placed last before them: look at
        // up to `SCAN` floats back from `limit` the way the list was
        // scanned before there was a tree, and leave the rest to it.
        let mut limit = limit;
        let mut budget = SCAN;
        while limit > 0 {
            let (Some(float), Some(&below)) =
                (self.floats.get(limit - 1), self.max_bottom.get(limit - 1))
            else {
                return;
            };
            if below <= top {
                return;
            }
            if budget == 0 {
                break;
            }
            budget -= 1;
            if float.hits(top, bottom) {
                each(float);
            }
            limit -= 1;
        }
        if limit == 0 {
            return;
        }
        // Depth first; taking a node puts back its two children, so the
        // stack never holds more than one entry more than the tree is deep.
        let mut stack = [(0usize, 0usize, 0usize); 2 * usize::BITS as usize];
        stack[0] = (1, 0, self.cap);
        let mut len = 1;
        while len > 0 {
            len -= 1;
            let (index, first_block, blocks) = stack[len];
            let first = first_block * BLOCK;
            if first >= limit {
                continue;
            }
            let Some(agg) = self.tree.get(index) else {
                continue;
            };
            // (`max` never keeps a NaN, and `top` is not one.)
            if agg.max_bottom <= top {
                continue;
            }
            let end = ((first_block + blocks) * BLOCK).min(self.floats.len());
            if end <= limit && agg.min_bottom > top && node(agg) {
                continue;
            }
            if blocks <= 1 || len + 2 > stack.len() {
                for float in &self.floats[first..end.min(limit)] {
                    if float.hits(top, bottom) {
                        each(float);
                    }
                }
                continue;
            }
            let half = blocks / 2;
            stack[len] = (2 * index + 1, first_block + half, half);
            stack[len + 1] = (2 * index, first_block, half);
            len += 2;
        }
    }

    /// The rightmost right edge of the wide floats touching the band.
    fn max_right(&self, top: f32, bottom: f32) -> Option<f32> {
        let found = Cell::new(None);
        self.visit(
            top,
            bottom,
            |agg| {
                if agg.wide {
                    keep(&found, agg.wide_max_right, true);
                }
                true
            },
            |float| {
                if float.wide() {
                    keep(&found, float.right, true);
                }
            },
        );
        found.get()
    }

    /// The leftmost left edge of the wide floats touching the band.
    fn min_left(&self, top: f32, bottom: f32) -> Option<f32> {
        let found = Cell::new(None);
        self.visit(
            top,
            bottom,
            |agg| {
                if agg.wide {
                    keep(&found, agg.wide_min_left, false);
                }
                true
            },
            |float| {
                if float.wide() {
                    keep(&found, float.left, false);
                }
            },
        );
        found.get()
    }

    /// Calls `each` for every wide float touching the band.
    fn each_wide(&self, top: f32, bottom: f32, mut each: impl FnMut(&Placed)) {
        self.visit(
            top,
            bottom,
            |agg| !agg.wide,
            |float| {
                if float.wide() {
                    each(float);
                }
            },
        );
    }
}

#[derive(Default)]
pub(crate) struct FloatCtx {
    left: Side,
    right: Side,
    /// The top of the float placed last: no later float goes higher.
    last_top: f32,
    any: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum FloatSide {
    Left,
    Right,
}

impl FloatCtx {
    pub(crate) fn new() -> FloatCtx {
        FloatCtx {
            left: Side::default(),
            right: Side::default(),
            last_top: f32::NEG_INFINITY,
            any: false,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        !self.any
    }

    /// The left and right limits floats leave in the band `top..top +
    /// height` between `left` and `right` (the containing block's edges).
    /// The left limit can end up right of the right one.
    pub(crate) fn band(&self, top: f32, height: f32, left: f32, right: f32) -> (f32, f32) {
        if !self.any {
            return (left, right);
        }
        let bottom = top + height.max(0.0);
        let mut l = left;
        let mut r = right;
        if let Some(edge) = self.left.max_right(top, bottom) {
            l = l.max(edge);
        }
        if let Some(edge) = self.right.min_left(top, bottom) {
            r = r.min(edge);
        }
        (l, r)
    }

    /// The rightmost right-edge of left floats and leftmost left-edge of right
    /// floats overlapping `top..top + height`. `None` on a side with no float.
    pub(crate) fn float_edges(&self, top: f32, height: f32) -> (Option<f32>, Option<f32>) {
        if !self.any {
            return (None, None);
        }
        let bottom = top + height.max(0.0);
        let l = Cell::new(None);
        let r = Cell::new(None);
        let any_nonzero = Cell::new(false);
        for (side, found, larger) in [(&self.left, &l, true), (&self.right, &r, false)] {
            side.visit(
                top,
                bottom,
                |agg| {
                    any_nonzero.set(any_nonzero.get() | agg.wide);
                    if agg.edge {
                        let edge = if larger {
                            agg.edge_max_right
                        } else {
                            agg.edge_min_left
                        };
                        keep(found, edge, larger);
                    }
                    true
                },
                |float| {
                    any_nonzero.set(any_nonzero.get() | float.wide());
                    if float.edge() {
                        keep(found, if larger { float.right } else { float.left }, larger);
                    }
                },
            );
        }
        if !any_nonzero.get() {
            return (None, None);
        }
        (l.get(), r.get())
    }

    /// The nearest float bottom below `y`, among floats that overlap the
    /// band `y..y + height`: where a box that does not fit at `y` can try
    /// next.
    pub(crate) fn next_bottom(&self, y: f32, height: f32) -> Option<f32> {
        if !self.any {
            return None;
        }
        let bottom = y + height.max(0.0);
        let next = Cell::new(None);
        for side in [&self.left, &self.right] {
            side.visit(
                y,
                bottom,
                |agg| {
                    // Every float touching the band ends below `y`.
                    if agg.wide {
                        keep(&next, agg.wide_min_bottom, false);
                    }
                    true
                },
                |float| {
                    if float.wide() && float.bottom > y {
                        keep(&next, float.bottom, false);
                    }
                },
            );
        }
        next.get()
    }

    /// The position below which there is no float on the given sides
    /// (`clear`). `None` if there is no such float.
    pub(crate) fn clear_position(&self, left: bool, right: bool) -> Option<f32> {
        let l = if left { self.left.lowest() } else { None };
        let r = if right { self.right.lowest() } else { None };
        match (l, r) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        }
    }

    /// The bottom of the lowest float.
    pub(crate) fn lowest(&self) -> Option<f32> {
        self.clear_position(true, true)
    }

    /// Places a float whose margin box is `width` by `height`, not above
    /// `min_top`, between the containing block edges `left` and `right`.
    /// Returns the top-left corner of the margin box.
    pub(crate) fn place(
        &mut self,
        side: FloatSide,
        width: f32,
        height: f32,
        min_top: f32,
        left: f32,
        right: f32,
    ) -> (f32, f32) {
        let mut y = min_top.max(self.last_top);
        if !y.is_finite() {
            y = 0.0;
        }
        let x;
        // Each step moves below at least one float, so the loop ends.
        let mut steps = self.left.floats.len() + self.right.floats.len() + 1;
        loop {
            let bottom = y + height.max(0.0);
            let (mut l, mut r) = (left, right);
            let mut has_left = false;
            let mut has_right = false;
            if self.any {
                if let Some(edge) = self.left.max_right(y, bottom) {
                    has_left = true;
                    l = l.max(edge);
                }
                if let Some(edge) = self.right.min_left(y, bottom) {
                    has_right = true;
                    r = r.min(edge);
                }
            }
            let at = match side {
                FloatSide::Left => l,
                // A right float that does not fit sticks out on the left.
                FloatSide::Right => r - width,
            };
            // CSS 2.1 9.5.1 rules 3 & 7:
            // - A float of non-positive width takes no room and fits anywhere.
            // - If it fits between l and r (both CB edges and opposite floats), it fits.
            // - Otherwise, if there are no same-side floats in the band AND it does
            //   not overlap/cross an opposite-side float (rule 3), it stays here even
            //   if it overflows the containing block edge (rule 7 exception).
            let mut fits = width <= 0.0 || width <= r - l + 0.005;
            if !fits && self.any {
                match side {
                    FloatSide::Left if !has_left => {
                        let mut right_edge = f32::INFINITY;
                        self.right.each_wide(y, bottom, |float| {
                            if float.right > at + 0.005 {
                                right_edge = right_edge.min(float.left);
                            }
                        });
                        fits = at + width <= right_edge + 0.005;
                    }
                    FloatSide::Right if !has_right => {
                        let mut left_edge = f32::NEG_INFINITY;
                        self.left.each_wide(y, bottom, |float| {
                            if float.left < r - 0.005 {
                                left_edge = left_edge.max(float.right);
                            }
                        });
                        fits = at >= left_edge - 0.005;
                    }
                    _ => {}
                }
            }
            if fits {
                x = at;
                break;
            }
            match self.next_bottom(y, height) {
                Some(next) if next > y && steps > 0 => {
                    y = next;
                    steps -= 1;
                }
                // No float beside it: it overflows where it is.
                _ => {
                    x = at;
                    break;
                }
            }
        }
        let placed = Placed {
            left: x,
            right: x + width,
            top: y,
            bottom: y + height,
        };
        match side {
            FloatSide::Left => self.left.push(placed),
            FloatSide::Right => self.right.push(placed),
        }
        self.last_top = y;
        self.any = true;
        (x, y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floats_stack_and_wrap() {
        let mut ctx = FloatCtx::new();
        // Three left floats of 40 in a block 100 wide: two side by side,
        // the third below both (beside the second there are only 20).
        assert_eq!(
            ctx.place(FloatSide::Left, 40.0, 10.0, 0.0, 0.0, 100.0),
            (0.0, 0.0)
        );
        assert_eq!(
            ctx.place(FloatSide::Left, 40.0, 20.0, 0.0, 0.0, 100.0),
            (40.0, 0.0)
        );
        assert_eq!(
            ctx.place(FloatSide::Left, 40.0, 10.0, 0.0, 0.0, 100.0),
            (0.0, 20.0)
        );
        // A right float goes beside the third one, not above it.
        assert_eq!(
            ctx.place(FloatSide::Right, 20.0, 10.0, 0.0, 0.0, 100.0),
            (80.0, 20.0)
        );
        assert_eq!(ctx.band(0.0, 5.0, 0.0, 100.0), (80.0, 100.0));
        assert_eq!(ctx.band(12.0, 1.0, 0.0, 100.0), (80.0, 100.0));
        assert_eq!(ctx.band(25.0, 1.0, 0.0, 100.0), (40.0, 80.0));
        assert_eq!(ctx.clear_position(true, false), Some(30.0));
        assert_eq!(ctx.clear_position(false, true), Some(30.0));
        assert_eq!(ctx.next_bottom(0.0, 1.0), Some(10.0));
    }

    #[test]
    fn a_float_wider_than_its_block_overflows() {
        let mut ctx = FloatCtx::new();
        assert_eq!(
            ctx.place(FloatSide::Left, 150.0, 10.0, 5.0, 0.0, 100.0),
            (0.0, 5.0)
        );
        assert_eq!(
            ctx.place(FloatSide::Right, 150.0, 10.0, 0.0, 0.0, 100.0),
            (-50.0, 15.0)
        );
    }

    #[test]
    fn many_floats_are_placed_quickly() {
        let mut ctx = FloatCtx::new();
        for _ in 0..50_000 {
            ctx.place(FloatSide::Left, 10.0, 10.0, 0.0, 0.0, 800.0);
        }
        // 80 to a row.
        assert_eq!(ctx.lowest(), Some(6250.0));
        // A band at the top looks at a few nodes, not 50,000 floats.
        assert_eq!(ctx.band(0.0, 20.0, 0.0, 800.0), (800.0, 800.0));
        assert_eq!(ctx.band(6245.0, 20.0, 0.0, 800.0), (800.0, 800.0));
        assert_eq!(ctx.band(6250.0, 20.0, 0.0, 800.0), (0.0, 800.0));
    }

    /// The scan the tree replaced, for comparison.
    fn scan(floats: &[Placed], top: f32, bottom: f32, zero_width: bool) -> Vec<Placed> {
        floats
            .iter()
            .filter(|float| float.hits(top, bottom))
            .filter(|float| if zero_width { float.edge() } else { float.wide() })
            .copied()
            .collect()
    }

    #[test]
    fn queries_match_a_scan_of_every_float() {
        // Floats of every kind (zero width and height among them) from a
        // fixed pseudo-random sequence; every query is checked against a
        // scan of all floats.
        let mut seed = 0x2545_f491_u32;
        let mut next = move |range: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed % range
        };
        for round in 0..6 {
            let mut ctx = FloatCtx::new();
            let mut lefts = Vec::new();
            let mut rights = Vec::new();
            let count = 40 + round * 120;
            for index in 0..count {
                let width = [0.0, 7.0, 13.0, 40.0, 300.0][next(5) as usize];
                let height = [0.0, 3.0, 5.0, 20.0, 400.0][next(5) as usize];
                let min_top = (next(8) * 10) as f32 * (index as f32 / 10.0);
                let side = if next(3) == 0 {
                    FloatSide::Right
                } else {
                    FloatSide::Left
                };
                let (x, y) = ctx.place(side, width, height, min_top, 0.0, 200.0);
                let placed = Placed {
                    left: x,
                    right: x + width,
                    top: y,
                    bottom: y + height,
                };
                match side {
                    FloatSide::Left => lefts.push(placed),
                    FloatSide::Right => rights.push(placed),
                }
                for _ in 0..8 {
                    let top = next(4000) as f32 / 2.0;
                    let height = [0.0, 1.0, 18.0, 250.0][next(4) as usize];
                    let bottom = top + height;
                    let l = scan(&lefts, top, bottom, false);
                    let r = scan(&rights, top, bottom, false);
                    let mut want_l = 0.0f32;
                    l.iter().for_each(|f| want_l = want_l.max(f.right));
                    let mut want_r = 200.0f32;
                    r.iter().for_each(|f| want_r = want_r.min(f.left));
                    assert_eq!(ctx.band(top, height, 0.0, 200.0), (want_l, want_r));
                    let want_next = l
                        .iter()
                        .chain(&r)
                        .map(|f| f.bottom)
                        .filter(|&b| b > top)
                        .reduce(f32::min);
                    assert_eq!(ctx.next_bottom(top, height), want_next);
                    let el = scan(&lefts, top, bottom, true);
                    let er = scan(&rights, top, bottom, true);
                    let want_edges = if l.is_empty() && r.is_empty() {
                        (None, None)
                    } else {
                        (
                            el.iter().map(|f| f.right).reduce(f32::max),
                            er.iter().map(|f| f.left).reduce(f32::min),
                        )
                    };
                    assert_eq!(ctx.float_edges(top, height), want_edges);
                }
            }
        }
    }
}

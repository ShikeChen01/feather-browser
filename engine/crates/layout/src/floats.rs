//! Floats of one block formatting context (CSS 2.1 section 9.5.1).
//!
//! Coordinates are those of the formatting context. Floats are kept in
//! the order they were placed, which is also the order of their tops
//! (rule 5: a float is never higher than an earlier one), so the floats
//! that can touch a band are found from the end of the list, and the
//! running maximum of the bottoms tells when to stop looking.

/// The margin box of a placed float.
#[derive(Clone, Copy, Debug)]
struct Placed {
    left: f32,
    right: f32,
    top: f32,
    bottom: f32,
}

#[derive(Default)]
struct Side {
    floats: Vec<Placed>,
    /// `max_bottom[i]` is the lowest bottom among `floats[..=i]`.
    max_bottom: Vec<f32>,
}

impl Side {
    fn push(&mut self, placed: Placed) {
        let before = self.max_bottom.last().copied().unwrap_or(f32::NEG_INFINITY);
        self.max_bottom.push(before.max(placed.bottom));
        self.floats.push(placed);
    }

    fn lowest(&self) -> Option<f32> {
        self.max_bottom.last().copied()
    }

    /// Calls `each` for every float that overlaps the band `top..bottom`
    /// vertically (a band of no height still touches floats it lies in).
    fn each_in_band(
        &self,
        top: f32,
        bottom: f32,
        include_zero_width: bool,
        mut each: impl FnMut(&Placed),
    ) {
        for index in (0..self.floats.len()).rev() {
            if self.max_bottom[index] <= top {
                break;
            }
            let float = &self.floats[index];
            // A float of no width takes no room for lines/floats, but a
            // zero-width float with positive height still bounds an adjoining
            // BFC with negative margins. A zero-height float only intrudes into
            // bands that strictly straddle its y coordinate.
            let hits = if float.bottom > float.top {
                float.bottom > top && (float.top < bottom || float.top <= top)
            } else {
                float.top > top && float.top < bottom
            };
            let has_width = if include_zero_width && float.bottom > float.top {
                float.right >= float.left
            } else {
                float.right > float.left
            };
            if has_width && hits {
                each(float);
            }
        }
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
        let (mut l, mut r) = (left, right);
        self.left
            .each_in_band(top, bottom, false, |float| l = l.max(float.right));
        self.right
            .each_in_band(top, bottom, false, |float| r = r.min(float.left));
        (l, r)
    }

    /// The rightmost right-edge of left floats and leftmost left-edge of right
    /// floats overlapping `top..top + height`. `None` on a side with no float.
    pub(crate) fn float_edges(&self, top: f32, height: f32) -> (Option<f32>, Option<f32>) {
        if !self.any {
            return (None, None);
        }
        let bottom = top + height.max(0.0);
        let mut l: Option<f32> = None;
        let mut r: Option<f32> = None;
        let mut any_nonzero = false;
        self.left.each_in_band(top, bottom, true, |float| {
            if float.right > float.left {
                any_nonzero = true;
            }
            l = Some(l.map_or(float.right, |cur| cur.max(float.right)));
        });
        self.right.each_in_band(top, bottom, true, |float| {
            if float.right > float.left {
                any_nonzero = true;
            }
            r = Some(r.map_or(float.left, |cur| cur.min(float.left)));
        });
        if !any_nonzero {
            return (None, None);
        }
        (l, r)
    }

    /// The nearest float bottom below `y`, among floats that overlap the
    /// band `y..y + height`: where a box that does not fit at `y` can try
    /// next.
    pub(crate) fn next_bottom(&self, y: f32, height: f32) -> Option<f32> {
        if !self.any {
            return None;
        }
        let bottom = y + height.max(0.0);
        let mut next: Option<f32> = None;
        let mut see = |float: &Placed| {
            if float.bottom > y {
                next = Some(next.map_or(float.bottom, |value| value.min(float.bottom)));
            }
        };
        self.left.each_in_band(y, bottom, false, &mut see);
        self.right.each_in_band(y, bottom, false, &mut see);
        next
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
                self.left.each_in_band(y, bottom, false, |float| {
                    has_left = true;
                    l = l.max(float.right);
                });
                self.right.each_in_band(y, bottom, false, |float| {
                    has_right = true;
                    r = r.min(float.left);
                });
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
                        self.right.each_in_band(y, bottom, false, |float| {
                            if float.right > at + 0.005 {
                                right_edge = right_edge.min(float.left);
                            }
                        });
                        fits = at + width <= right_edge + 0.005;
                    }
                    FloatSide::Right if !has_right => {
                        let mut left_edge = f32::NEG_INFINITY;
                        self.left.each_in_band(y, bottom, false, |float| {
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
    }
}

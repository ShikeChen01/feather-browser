//! Tables (CSS 2.1 chapter 17). Placeholder: until the table layout
//! proper is in, the parts of a table are stacked as blocks so that
//! their content still shows.

use crate::layout::Layout;
use crate::tree::{BoxId, Kind, NIL, flag};

#[derive(Default)]
pub(crate) struct TableScratch {}

impl Layout<'_> {
    pub(crate) fn table_intrinsic(&mut self, id: BoxId) -> [f32; 2] {
        let mut min = 0.0f32;
        let mut max = 0.0f32;
        let mut stack = vec![id];
        while let Some(at) = stack.pop() {
            let mut child = self.t.boxes[at as usize].first_child;
            while child != NIL {
                let (next, kind) = {
                    let c = &self.t.boxes[child as usize];
                    (c.next, c.kind)
                };
                match kind {
                    Kind::Cell | Kind::Caption => {
                        let [a, b] = self.outer_intrinsic(child);
                        min = min.max(a);
                        max = max.max(b);
                    }
                    Kind::Table | Kind::RowGroup | Kind::Row => stack.push(child),
                    _ => {}
                }
                child = next;
            }
        }
        [min, max]
    }

    /// The width of a table's wrapper box when `available` is there for
    /// it.
    pub(crate) fn table_width(&mut self, id: BoxId, available: f32, _cb_w: f32) -> f32 {
        let [min, max] = self.content_intrinsic(id);
        min.max(available).min(max).max(0.0)
    }

    /// Lays out a table of the given width. Returns its height.
    pub(crate) fn table_layout(
        &mut self,
        id: BoxId,
        width: f32,
        _cb_w: f32,
        _cb_h: Option<f32>,
    ) -> f32 {
        self.t.boxes[id as usize].w = width;
        self.stack_parts(id, width)
    }

    fn stack_parts(&mut self, id: BoxId, width: f32) -> f32 {
        let mut y = 0.0f32;
        let mut child = self.t.boxes[id as usize].first_child;
        while child != NIL {
            let (next, kind) = {
                let c = &self.t.boxes[child as usize];
                (c.next, c.kind)
            };
            match kind {
                Kind::Cell | Kind::Caption => {
                    let edges = self.edges(child, width);
                    let content_w = (width - edges.h_inset()).max(0.0);
                    let mark = self.pending_abs.len();
                    let h = self.block_in_box(child, &edges, content_w, None);
                    let c = &mut self.t.boxes[child as usize];
                    c.x = 0.0;
                    c.y = y;
                    c.flags |= flag::PLACED;
                    self.drain_abs(child, mark);
                    y += h;
                }
                Kind::Table | Kind::RowGroup | Kind::Row => {
                    {
                        let c = &mut self.t.boxes[child as usize];
                        c.x = 0.0;
                        c.y = y;
                        c.w = width;
                        c.flags |= flag::PLACED;
                    }
                    let h = self.stack_parts(child, width);
                    self.t.boxes[child as usize].h = h;
                    y += h;
                }
                _ => {}
            }
            child = next;
        }
        y
    }
}

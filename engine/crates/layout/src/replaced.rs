//! The size of replaced elements: CSS 2.1 sections 10.3.2, 10.6.2 and
//! the constraint table of 10.4.

use feather_style::{BoxSizing, MaxSize};

use crate::fonts::NO_IMAGE;
use crate::layout::{Edges, Layout, fin};
use crate::tree::BoxId;

/// What a replaced box brings with it.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Intrinsic {
    pub width: Option<f32>,
    pub height: Option<f32>,
    /// Width divided by height.
    pub ratio: Option<f32>,
}

impl Layout<'_> {
    /// A replaced element whose `width` or `max-width` is a percentage
    /// (or a `calc()` with one): its min-content contribution is zero
    /// (CSS Sizing 3 §5.2.2, compressible replaced elements).
    pub(crate) fn compressible_replaced(&self, id: BoxId) -> bool {
        let size = &self.t.style(id).size;
        size.width.has_percentage()
            || matches!(size.max_width, MaxSize::Percent(_) | MaxSize::Calc(_))
    }

    pub(crate) fn intrinsic_size(&self, id: BoxId) -> Intrinsic {
        let b = &self.t.boxes[id as usize];
        let style_ratio = self.t.style(id).size.aspect_ratio;
        if b.a != NO_IMAGE
            && let Some(info) = self.t.images.get(b.a as usize)
        {
            // A picture's natural size is in CSS pixels at zoom 1.
            let zoom = self.t.style(id).font.zoom;
            // In a vertical frame the picture's width is its height.
            let (width, height) = if self.turned(id) {
                (info.height * zoom, info.width * zoom)
            } else {
                (info.width * zoom, info.height * zoom)
            };
            let ratio = if height > 0.0 && width > 0.0 {
                Some(width / height)
            } else {
                None
            };
            // `aspect-ratio: auto <ratio>` keeps the picture's own ratio.
            let ratio = match (style_ratio.auto, style_ratio.ratio) {
                (false, Some(given)) => Some(given),
                _ => ratio.or(style_ratio.ratio),
            };
            return Intrinsic {
                width: Some(width),
                height: Some(height),
                ratio,
            };
        }
        let ratio = style_ratio
            .ratio
            .filter(|ratio| ratio.is_finite() && *ratio > 0.0);
        if let Some(control) = self.t.control(id) {
            // A form control: the size of its text (HTML 15.5), with no
            // ratio of its own.
            let (width, height) = if self.turned(id) {
                (control.height, control.width)
            } else {
                (control.width, control.height)
            };
            return Intrinsic {
                width: Some(width),
                height: Some(height),
                ratio,
            };
        }
        if b.b == 1 {
            // An embedded document, video or canvas without a size of
            // its own: 300 by 150 unless the style gives a ratio.
            return Intrinsic {
                width: None,
                height: None,
                ratio,
            };
        }
        // A picture that is not there, with no text to show instead.
        Intrinsic {
            width: Some(0.0),
            height: Some(0.0),
            ratio,
        }
    }

    /// The used content-box width and height of a replaced box.
    /// `cb_w`/`cb_h` are what percentages refer to (`None`: unknown, the
    /// percentage counts as `auto`).
    pub(crate) fn replaced_size(
        &self,
        id: BoxId,
        edges: &Edges,
        cb_w: Option<f32>,
        cb_h: Option<f32>,
    ) -> (f32, f32) {
        let style = self.t.style(id);
        let border_box = style.size.box_sizing == BoxSizing::BorderBox;
        let (h_inset, v_inset) = (edges.h_inset(), edges.v_inset());
        let width = self.size_value(&style.size.width, cb_w, border_box, h_inset);
        let height = self.size_value(&style.size.height, cb_h, border_box, v_inset);
        let min_w = self
            .size_value(&style.size.min_width, cb_w, border_box, h_inset)
            .unwrap_or(0.0);
        let max_w = self
            .max_value(&style.size.max_width, cb_w, border_box, h_inset)
            .unwrap_or(f32::INFINITY)
            .max(min_w);
        let min_h = self
            .size_value(&style.size.min_height, cb_h, border_box, v_inset)
            .unwrap_or(0.0);
        let max_h = self
            .max_value(&style.size.max_height, cb_h, border_box, v_inset)
            .unwrap_or(f32::INFINITY)
            .max(min_h);
        let intrinsic = self.intrinsic_size(id);
        let ratio = intrinsic
            .ratio
            .filter(|ratio| ratio.is_finite() && *ratio > 0.0);
        // The default object size, 300 by 150, zoomed.
        let zoom = style.font.zoom;
        let (dw, dh) = (300.0 * zoom, 150.0 * zoom);

        let (w, h) = match (width, height) {
            (Some(w), Some(h)) => (w.clamp(min_w, max_w), h.clamp(min_h, max_h)),
            (Some(w), None) => {
                let w = w.clamp(min_w, max_w);
                let h = match ratio {
                    Some(ratio) => w / ratio,
                    None => intrinsic.height.unwrap_or(dh),
                };
                (w, h.clamp(min_h, max_h))
            }
            (None, Some(h)) => {
                let h = h.clamp(min_h, max_h);
                let w = match ratio {
                    Some(ratio) => h * ratio,
                    None => intrinsic.width.unwrap_or(dw),
                };
                (w.clamp(min_w, max_w), h)
            }
            (None, None) => {
                let (w, h) = match (intrinsic.width, intrinsic.height, ratio) {
                    (Some(w), Some(h), _) => (w, h),
                    (Some(w), None, Some(ratio)) => (w, w / ratio),
                    (None, Some(h), Some(ratio)) => (h * ratio, h),
                    (Some(w), None, None) => (w, dh),
                    (None, Some(h), None) => (dw, h),
                    (None, None, Some(ratio)) => (dw, dw / ratio),
                    (None, None, None) => (dw, dh),
                };
                match ratio {
                    Some(_) if w > 0.0 && h > 0.0 => constrain(w, h, min_w, max_w, min_h, max_h),
                    _ => (w.clamp(min_w, max_w), h.clamp(min_h, max_h)),
                }
            }
        };
        (fin(w).max(0.0), fin(h).max(0.0))
    }
}

/// The table of 10.4: a width and height that keep their ratio where the
/// minimum and maximum sizes allow.
fn constrain(w: f32, h: f32, min_w: f32, max_w: f32, min_h: f32, max_h: f32) -> (f32, f32) {
    let over_w = w > max_w;
    let under_w = w < min_w;
    let over_h = h > max_h;
    let under_h = h < min_h;
    match (over_w, under_w, over_h, under_h) {
        (false, false, false, false) => (w, h),
        (true, _, true, _) => {
            if max_w / w <= max_h / h {
                (max_w, min_h.max(max_w * h / w))
            } else {
                (min_w.max(max_h * w / h), max_h)
            }
        }
        (_, true, _, true) => {
            if min_w / w <= min_h / h {
                (max_w.min(min_h * w / h), min_h)
            } else {
                (min_w, max_h.min(min_w * h / w))
            }
        }
        (_, true, true, _) => (min_w, max_h),
        (true, _, _, true) => (max_w, min_h),
        (true, _, false, false) => (max_w, (max_w * h / w).max(min_h)),
        (_, true, false, false) => (min_w, (min_w * h / w).min(max_h)),
        (false, false, true, _) => ((max_h * w / h).max(min_w), max_h),
        (false, false, _, true) => ((min_h * w / h).min(max_w), min_h),
    }
}

#[cfg(test)]
mod tests {
    use super::constrain;

    #[test]
    fn the_constraint_table_of_10_4() {
        let inf = f32::INFINITY;
        // No constraint violated.
        assert_eq!(constrain(100.0, 50.0, 0.0, inf, 0.0, inf), (100.0, 50.0));
        // w > max-width.
        assert_eq!(constrain(100.0, 50.0, 0.0, 40.0, 0.0, inf), (40.0, 20.0));
        // w < min-width.
        assert_eq!(constrain(100.0, 50.0, 200.0, inf, 0.0, inf), (200.0, 100.0));
        // h > max-height.
        assert_eq!(constrain(100.0, 50.0, 0.0, inf, 0.0, 25.0), (50.0, 25.0));
        // h < min-height.
        assert_eq!(constrain(100.0, 50.0, 0.0, inf, 80.0, inf), (160.0, 80.0));
        // Both too large, width the tighter.
        assert_eq!(constrain(100.0, 50.0, 0.0, 20.0, 0.0, 40.0), (20.0, 10.0));
        // Both too large, height the tighter.
        assert_eq!(constrain(100.0, 50.0, 0.0, 80.0, 0.0, 10.0), (20.0, 10.0));
        // Both too small.
        assert_eq!(constrain(10.0, 5.0, 20.0, inf, 40.0, inf), (80.0, 40.0));
        // Too narrow and too tall.
        assert_eq!(constrain(10.0, 50.0, 20.0, inf, 0.0, 30.0), (20.0, 30.0));
        // Too wide and too short.
        assert_eq!(constrain(100.0, 5.0, 0.0, 50.0, 10.0, inf), (50.0, 10.0));
    }
}

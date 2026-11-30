//! HTML5 Canvas 2D `Path2D` geometry, bounded iterative Bezier flattening, and hit testing.

use std::f64::consts::{FRAC_PI_4, TAU};

use crate::CanvasError;
use crate::state::{FillRule, Transform2D};

/// Maximum number of path commands stored in a single [`Path2D`].
pub const MAX_PATH_COMMANDS: usize = 262_144;

/// Maximum iterative subdivision depth when flattening Bezier curves.
const MAX_FLATTEN_DEPTH: u8 = 16;

/// Maximum total flattened polyline points produced by a single [`Path2D::flatten`] call.
const MAX_FLATTENED_POINTS: usize = 524_288;

/// Cubic Bezier control-point factor for a 90-degree circular arc: `(4/3) * tan(pi/8)`.
const KAPPA_90: f64 = 0.552_284_749_830_793_6;

/// A 2D floating-point coordinate pair.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    /// Horizontal coordinate.
    pub x: f64,
    /// Vertical coordinate.
    pub y: f64,
}

impl Point {
    /// Creates a new point `(x, y)`.
    #[inline]
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    /// Returns `true` if both coordinates are finite.
    #[inline]
    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }

    #[inline]
    pub(crate) fn transformed(self, m: Transform2D) -> Self {
        let (x, y) = m.apply(self.x, self.y);
        Self { x, y }
    }
}

/// Flattened polyline subpath produced by Bezier flattening, as the
/// rasteriser in [`crate::scan`] takes it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Subpath {
    /// The vertices, in order.
    pub points: Vec<Point>,
    /// Whether the subpath was closed (its stroke joins the last vertex to
    /// the first; a fill closes every subpath anyway).
    pub closed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum PathCmd {
    MoveTo(Point),
    LineTo(Point),
    QuadTo(Point, Point),
    CubicTo(Point, Point, Point),
    Close,
}

/// Reusable HTML5 Canvas 2D vector path (`Path2D`).
///
/// Stores subpaths as affine-invariant line and Bezier segments with bounded
/// command count and iterative (stack-safe) curve flattening.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Path2D {
    commands: Vec<PathCmd>,
    current_point: Option<Point>,
    subpath_start: Option<Point>,
}

impl Path2D {
    /// Creates an empty [`Path2D`].
    #[inline]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `true` if the path contains no drawing commands.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }

    /// Removes all subpaths and commands from this path.
    #[inline]
    pub fn clear(&mut self) {
        self.commands.clear();
        self.current_point = None;
        self.subpath_start = None;
    }

    /// Returns the current subpath point, if any.
    #[inline]
    pub fn current_point(&self) -> Option<Point> {
        self.current_point
    }

    #[inline]
    fn push_cmd(&mut self, cmd: PathCmd) -> bool {
        if self.commands.len() >= MAX_PATH_COMMANDS {
            return false;
        }
        self.commands.push(cmd);
        true
    }

    /// Starts a new subpath at `(x, y)`. Non-finite coordinates are ignored.
    pub fn move_to(&mut self, x: f64, y: f64) {
        if !x.is_finite() || !y.is_finite() {
            return;
        }
        let p = Point::new(x, y);
        if self.push_cmd(PathCmd::MoveTo(p)) {
            self.current_point = Some(p);
            self.subpath_start = Some(p);
        }
    }

    /// Connects the current point to `(x, y)` with a straight line, or starts a new
    /// subpath if the path is empty. Non-finite coordinates are ignored.
    pub fn line_to(&mut self, x: f64, y: f64) {
        if !x.is_finite() || !y.is_finite() {
            return;
        }
        if self.current_point.is_none() {
            self.move_to(x, y);
            return;
        }
        let p = Point::new(x, y);
        if self.push_cmd(PathCmd::LineTo(p)) {
            self.current_point = Some(p);
        }
    }

    /// Closes the current subpath and starts a new subpath at its origin point.
    pub fn close_path(&mut self) {
        if let Some(start) = self.subpath_start
            && self.push_cmd(PathCmd::Close)
        {
            self.current_point = Some(start);
            self.subpath_start = Some(start);
        }
    }

    /// Appends a quadratic Bezier curve from the current point to `(x, y)` with control
    /// point `(cpx, cpy)`. Non-finite arguments are ignored.
    pub fn quadratic_curve_to(&mut self, cpx: f64, cpy: f64, x: f64, y: f64) {
        if !cpx.is_finite() || !cpy.is_finite() || !x.is_finite() || !y.is_finite() {
            return;
        }
        if self.current_point.is_none() {
            self.move_to(cpx, cpy);
        }
        let cp = Point::new(cpx, cpy);
        let p = Point::new(x, y);
        if self.push_cmd(PathCmd::QuadTo(cp, p)) {
            self.current_point = Some(p);
        }
    }

    /// Appends a cubic Bezier curve from the current point to `(x, y)` with control
    /// points `(cp1x, cp1y)` and `(cp2x, cp2y)`. Non-finite arguments are ignored.
    pub fn bezier_curve_to(&mut self, cp1x: f64, cp1y: f64, cp2x: f64, cp2y: f64, x: f64, y: f64) {
        if !cp1x.is_finite()
            || !cp1y.is_finite()
            || !cp2x.is_finite()
            || !cp2y.is_finite()
            || !x.is_finite()
            || !y.is_finite()
        {
            return;
        }
        if self.current_point.is_none() {
            self.move_to(cp1x, cp1y);
        }
        let cp1 = Point::new(cp1x, cp1y);
        let cp2 = Point::new(cp2x, cp2y);
        let p = Point::new(x, y);
        if self.push_cmd(PathCmd::CubicTo(cp1, cp2, p)) {
            self.current_point = Some(p);
        }
    }

    /// Appends a circular arc centered at `(x, y)` with `radius` from `start_angle` to
    /// `end_angle` (radians).
    ///
    /// Per HTML Canvas 2D specification:
    /// - Non-finite arguments are silently ignored (`Ok(())`).
    /// - A negative `radius` returns [`CanvasError::IndexSize`].
    pub fn arc(
        &mut self,
        x: f64,
        y: f64,
        radius: f64,
        start_angle: f64,
        end_angle: f64,
        counterclockwise: bool,
    ) -> Result<(), CanvasError> {
        self.ellipse_transformed(
            Transform2D::IDENTITY,
            x,
            y,
            radius,
            radius,
            0.0,
            start_angle,
            end_angle,
            counterclockwise,
        )
    }

    /// Appends a circular arc of `radius` tangent to the lines `(current -> (x1, y1))`
    /// and `((x1, y1) -> (x2, y2))`.
    ///
    /// Per HTML Canvas 2D specification:
    /// - Non-finite arguments are silently ignored (`Ok(())`).
    /// - A negative `radius` returns [`CanvasError::IndexSize`].
    pub fn arc_to(
        &mut self,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        radius: f64,
    ) -> Result<(), CanvasError> {
        self.arc_to_transformed(Transform2D::IDENTITY, x1, y1, x2, y2, radius)
    }

    /// Appends an elliptical arc centered at `(x, y)` with radii `(rx, ry)` rotated by
    /// `rotation` radians, from `start_angle` to `end_angle`.
    ///
    /// Per HTML Canvas 2D specification:
    /// - Non-finite arguments are silently ignored (`Ok(())`).
    /// - Negative `rx` or `ry` returns [`CanvasError::IndexSize`].
    #[allow(clippy::too_many_arguments)]
    pub fn ellipse(
        &mut self,
        x: f64,
        y: f64,
        rx: f64,
        ry: f64,
        rotation: f64,
        start_angle: f64,
        end_angle: f64,
        counterclockwise: bool,
    ) -> Result<(), CanvasError> {
        self.ellipse_transformed(
            Transform2D::IDENTITY,
            x,
            y,
            rx,
            ry,
            rotation,
            start_angle,
            end_angle,
            counterclockwise,
        )
    }

    /// Appends a closed rectangle subpath `(x, y, w, h)` and positions the current point
    /// at `(x, y)`. Non-finite arguments are ignored.
    pub fn rect(&mut self, x: f64, y: f64, w: f64, h: f64) {
        self.rect_transformed(Transform2D::IDENTITY, x, y, w, h);
    }

    /// Appends a closed rounded rectangle subpath `(x, y, w, h)` with CSS-ordered corner
    /// radii `[top_left, top_right, bottom_right, bottom_left]` and proportional CSS clamping.
    ///
    /// Per HTML Canvas 2D specification:
    /// - Non-finite arguments are silently ignored (`Ok(())`).
    /// - Any negative corner radius returns [`CanvasError::IndexSize`].
    pub fn round_rect(
        &mut self,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        radii: [f64; 4],
    ) -> Result<(), CanvasError> {
        self.round_rect_transformed(Transform2D::IDENTITY, x, y, w, h, radii)
    }

    /// Copies all subpaths from `other` into `self`, optionally transformed by `[a,b,c,d,e,f]`.
    pub fn add_path(&mut self, other: &Path2D, transform: Option<[f64; 6]>) {
        let tf = match transform {
            Some(arr) => {
                let m = Transform2D::from_array(arr);
                if !m.is_finite() {
                    return;
                }
                m
            }
            None => Transform2D::IDENTITY,
        };
        for &cmd in &other.commands {
            if self.commands.len() >= MAX_PATH_COMMANDS {
                break;
            }
            let mapped = match cmd {
                PathCmd::MoveTo(p) => {
                    let tp = p.transformed(tf);
                    if !tp.is_finite() {
                        continue;
                    }
                    self.current_point = Some(tp);
                    self.subpath_start = Some(tp);
                    PathCmd::MoveTo(tp)
                }
                PathCmd::LineTo(p) => {
                    let tp = p.transformed(tf);
                    if !tp.is_finite() {
                        continue;
                    }
                    self.current_point = Some(tp);
                    PathCmd::LineTo(tp)
                }
                PathCmd::QuadTo(cp, p) => {
                    let tcp = cp.transformed(tf);
                    let tp = p.transformed(tf);
                    if !tcp.is_finite() || !tp.is_finite() {
                        continue;
                    }
                    self.current_point = Some(tp);
                    PathCmd::QuadTo(tcp, tp)
                }
                PathCmd::CubicTo(cp1, cp2, p) => {
                    let tcp1 = cp1.transformed(tf);
                    let tcp2 = cp2.transformed(tf);
                    let tp = p.transformed(tf);
                    if !tcp1.is_finite() || !tcp2.is_finite() || !tp.is_finite() {
                        continue;
                    }
                    self.current_point = Some(tp);
                    PathCmd::CubicTo(tcp1, tcp2, tp)
                }
                PathCmd::Close => {
                    if let Some(start) = self.subpath_start {
                        self.current_point = Some(start);
                    }
                    PathCmd::Close
                }
            };
            self.commands.push(mapped);
        }
    }

    /// Tests whether `(x, y)` lies inside (or on the boundary of) this path using `rule`.
    pub fn is_point_in_path(&self, x: f64, y: f64, rule: FillRule) -> bool {
        self.is_point_in_path_transformed(Transform2D::IDENTITY, x, y, rule)
    }

    // ------------------------------------------------------------------------
    // Internal CTM-aware helpers shared by `Path2D` and `Canvas2D`
    // ------------------------------------------------------------------------

    pub(crate) fn move_to_transformed(&mut self, ctm: Transform2D, x: f64, y: f64) {
        if !x.is_finite() || !y.is_finite() || !ctm.is_finite() {
            return;
        }
        let (tx, ty) = ctm.apply(x, y);
        self.move_to(tx, ty);
    }

    pub(crate) fn line_to_transformed(&mut self, ctm: Transform2D, x: f64, y: f64) {
        if !x.is_finite() || !y.is_finite() || !ctm.is_finite() {
            return;
        }
        let (tx, ty) = ctm.apply(x, y);
        self.line_to(tx, ty);
    }

    pub(crate) fn quadratic_curve_to_transformed(
        &mut self,
        ctm: Transform2D,
        cpx: f64,
        cpy: f64,
        x: f64,
        y: f64,
    ) {
        if !cpx.is_finite()
            || !cpy.is_finite()
            || !x.is_finite()
            || !y.is_finite()
            || !ctm.is_finite()
        {
            return;
        }
        let (tcpx, tcpy) = ctm.apply(cpx, cpy);
        let (tx, ty) = ctm.apply(x, y);
        self.quadratic_curve_to(tcpx, tcpy, tx, ty);
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn bezier_curve_to_transformed(
        &mut self,
        ctm: Transform2D,
        cp1x: f64,
        cp1y: f64,
        cp2x: f64,
        cp2y: f64,
        x: f64,
        y: f64,
    ) {
        if !cp1x.is_finite()
            || !cp1y.is_finite()
            || !cp2x.is_finite()
            || !cp2y.is_finite()
            || !x.is_finite()
            || !y.is_finite()
            || !ctm.is_finite()
        {
            return;
        }
        let (tcp1x, tcp1y) = ctm.apply(cp1x, cp1y);
        let (tcp2x, tcp2y) = ctm.apply(cp2x, cp2y);
        let (tx, ty) = ctm.apply(x, y);
        self.bezier_curve_to(tcp1x, tcp1y, tcp2x, tcp2y, tx, ty);
    }

    pub(crate) fn rect_transformed(&mut self, ctm: Transform2D, x: f64, y: f64, w: f64, h: f64) {
        if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() || !ctm.is_finite()
        {
            return;
        }
        let p0 = Point::new(x, y).transformed(ctm);
        let p1 = Point::new(x + w, y).transformed(ctm);
        let p2 = Point::new(x + w, y + h).transformed(ctm);
        let p3 = Point::new(x, y + h).transformed(ctm);
        if !p0.is_finite() || !p1.is_finite() || !p2.is_finite() || !p3.is_finite() {
            return;
        }
        self.move_to(p0.x, p0.y);
        self.line_to(p1.x, p1.y);
        self.line_to(p2.x, p2.y);
        self.line_to(p3.x, p3.y);
        self.close_path();
    }

    pub(crate) fn round_rect_transformed(
        &mut self,
        ctm: Transform2D,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        radii: [f64; 4],
    ) -> Result<(), CanvasError> {
        if !x.is_finite()
            || !y.is_finite()
            || !w.is_finite()
            || !h.is_finite()
            || !radii[0].is_finite()
            || !radii[1].is_finite()
            || !radii[2].is_finite()
            || !radii[3].is_finite()
            || !ctm.is_finite()
        {
            return Ok(());
        }
        if radii[0] < 0.0 || radii[1] < 0.0 || radii[2] < 0.0 || radii[3] < 0.0 {
            return Err(CanvasError::IndexSize);
        }

        let aw = w.abs();
        let ah = h.abs();
        let [mut r_tl, mut r_tr, mut r_br, mut r_bl] = radii;

        // CSS Backgrounds & Borders Level 3 proportional corner radius clamping.
        let mut scale = 1.0_f64;
        let top = r_tl + r_tr;
        if top > aw && top > 0.0 {
            scale = scale.min(aw / top);
        }
        let bottom = r_bl + r_br;
        if bottom > aw && bottom > 0.0 {
            scale = scale.min(aw / bottom);
        }
        let left = r_tl + r_bl;
        if left > ah && left > 0.0 {
            scale = scale.min(ah / left);
        }
        let right = r_tr + r_br;
        if right > ah && right > 0.0 {
            scale = scale.min(ah / right);
        }
        r_tl *= scale;
        r_tr *= scale;
        r_br *= scale;
        r_bl *= scale;

        let sx = if w < 0.0 { -1.0 } else { 1.0 };
        let sy = if h < 0.0 { -1.0 } else { 1.0 };

        let x_end = x + w;
        let y_end = y + h;

        // Start along the top edge after top-left corner.
        self.move_to_transformed(ctm, x + sx * r_tl, y);

        // Top edge -> top-right corner.
        self.line_to_transformed(ctm, x_end - sx * r_tr, y);
        if r_tr > 0.0 {
            let k = r_tr * KAPPA_90;
            self.bezier_curve_to_transformed(
                ctm,
                x_end - sx * r_tr + sx * k,
                y,
                x_end,
                y + sy * r_tr - sy * k,
                x_end,
                y + sy * r_tr,
            );
        }

        // Right edge -> bottom-right corner.
        self.line_to_transformed(ctm, x_end, y_end - sy * r_br);
        if r_br > 0.0 {
            let k = r_br * KAPPA_90;
            self.bezier_curve_to_transformed(
                ctm,
                x_end,
                y_end - sy * r_br + sy * k,
                x_end - sx * r_br + sx * k,
                y_end,
                x_end - sx * r_br,
                y_end,
            );
        }

        // Bottom edge -> bottom-left corner.
        self.line_to_transformed(ctm, x + sx * r_bl, y_end);
        if r_bl > 0.0 {
            let k = r_bl * KAPPA_90;
            self.bezier_curve_to_transformed(
                ctm,
                x + sx * r_bl - sx * k,
                y_end,
                x,
                y_end - sy * r_bl + sy * k,
                x,
                y_end - sy * r_bl,
            );
        }

        // Left edge -> top-left corner.
        self.line_to_transformed(ctm, x, y + sy * r_tl);
        if r_tl > 0.0 {
            let k = r_tl * KAPPA_90;
            self.bezier_curve_to_transformed(
                ctm,
                x,
                y + sy * r_tl - sy * k,
                x + sx * r_tl - sx * k,
                y,
                x + sx * r_tl,
                y,
            );
        }

        self.close_path();

        // Per HTML Canvas spec: create a new subpath at (x, y).
        let origin = Point::new(x, y).transformed(ctm);
        if origin.is_finite() {
            self.current_point = Some(origin);
            self.subpath_start = Some(origin);
        }

        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn ellipse_transformed(
        &mut self,
        ctm: Transform2D,
        x: f64,
        y: f64,
        rx: f64,
        ry: f64,
        rotation: f64,
        start_angle: f64,
        end_angle: f64,
        counterclockwise: bool,
    ) -> Result<(), CanvasError> {
        if !x.is_finite()
            || !y.is_finite()
            || !rx.is_finite()
            || !ry.is_finite()
            || !rotation.is_finite()
            || !start_angle.is_finite()
            || !end_angle.is_finite()
            || !ctm.is_finite()
        {
            return Ok(());
        }
        if rx < 0.0 || ry < 0.0 {
            return Err(CanvasError::IndexSize);
        }

        let sweep = normalize_arc_sweep(start_angle, end_angle, counterclockwise);
        let start = start_angle.rem_euclid(TAU);

        // Affine map from unit circle -> rotated ellipse in user space -> device space.
        let (sin_r, cos_r) = rotation.sin_cos();
        let ellipse_tf = Transform2D::new(rx * cos_r, rx * sin_r, -ry * sin_r, ry * cos_r, x, y);
        let total_tf = ctm.multiply(ellipse_tf);
        if !total_tf.is_finite() {
            return Ok(());
        }

        let (s_sin, s_cos) = start.sin_cos();
        let p_start = Point::new(s_cos, s_sin).transformed(total_tf);
        if !p_start.is_finite() {
            return Ok(());
        }

        if self.current_point.is_some() {
            self.line_to(p_start.x, p_start.y);
        } else {
            self.move_to(p_start.x, p_start.y);
        }

        if sweep.abs() <= 1e-12 || (rx == 0.0 && ry == 0.0) {
            return Ok(());
        }

        // Split sweep into segments of at most 45 degrees (at most 8 cubic Beziers).
        let segments = ((sweep.abs() / FRAC_PI_4).ceil() as usize).clamp(1, 8);
        let dtheta = sweep / (segments as f64);
        let alpha = (4.0 / 3.0) * (dtheta * 0.25).tan();

        let mut theta = start;
        for i in 0..segments {
            let next_theta = if i + 1 == segments {
                start + sweep
            } else {
                theta + dtheta
            };
            let (s0, c0) = theta.sin_cos();
            let (s1, c1) = next_theta.sin_cos();

            // Unit-circle cubic Bezier control points, then affine-mapped to device space.
            let cp1 = Point::new(c0 - alpha * s0, s0 + alpha * c0).transformed(total_tf);
            let cp2 = Point::new(c1 + alpha * s1, s1 - alpha * c1).transformed(total_tf);
            let p1 = Point::new(c1, s1).transformed(total_tf);

            self.bezier_curve_to(cp1.x, cp1.y, cp2.x, cp2.y, p1.x, p1.y);
            theta = next_theta;
        }

        Ok(())
    }

    pub(crate) fn arc_to_transformed(
        &mut self,
        ctm: Transform2D,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        radius: f64,
    ) -> Result<(), CanvasError> {
        if !x1.is_finite()
            || !y1.is_finite()
            || !x2.is_finite()
            || !y2.is_finite()
            || !radius.is_finite()
            || !ctm.is_finite()
        {
            return Ok(());
        }
        if radius < 0.0 {
            return Err(CanvasError::IndexSize);
        }

        let Some(p0_dev) = self.current_point else {
            self.move_to_transformed(ctm, x1, y1);
            return Ok(());
        };
        let Some(inv_ctm) = ctm.invert() else {
            return Ok(());
        };
        let p0 = p0_dev.transformed(inv_ctm);
        if !p0.is_finite() {
            return Ok(());
        }

        let dx1 = p0.x - x1;
        let dy1 = p0.y - y1;
        let dx2 = x2 - x1;
        let dy2 = y2 - y1;
        let d1 = dx1.hypot(dy1);
        let d2 = dx2.hypot(dy2);

        if d1 <= 1e-12 || d2 <= 1e-12 || radius == 0.0 {
            self.line_to_transformed(ctm, x1, y1);
            return Ok(());
        }

        let ux1 = dx1 / d1;
        let uy1 = dy1 / d1;
        let ux2 = dx2 / d2;
        let uy2 = dy2 / d2;

        let cross = ux1 * uy2 - uy1 * ux2;
        if cross.abs() <= 1e-12 {
            // Collinear segments: draw straight line to (x1, y1).
            self.line_to_transformed(ctm, x1, y1);
            return Ok(());
        }

        let dot = (ux1 * ux2 + uy1 * uy2).clamp(-1.0, 1.0);
        let half_angle = dot.acos() * 0.5;
        let tan_half = half_angle.tan();
        if !tan_half.is_finite() || tan_half.abs() <= 1e-12 {
            self.line_to_transformed(ctm, x1, y1);
            return Ok(());
        }

        let tangent_dist = radius / tan_half;
        let t1x = x1 + ux1 * tangent_dist;
        let t1y = y1 + uy1 * tangent_dist;
        let t2x = x1 + ux2 * tangent_dist;
        let t2y = y1 + uy2 * tangent_dist;

        let (nx, ny) = if cross > 0.0 {
            (-uy1, ux1)
        } else {
            (uy1, -ux1)
        };
        let cx = t1x + nx * radius;
        let cy = t1y + ny * radius;

        let start_angle = (t1y - cy).atan2(t1x - cx);
        let end_angle = (t2y - cy).atan2(t2x - cx);
        let counterclockwise = cross > 0.0;

        self.ellipse_transformed(
            ctm,
            cx,
            cy,
            radius,
            radius,
            0.0,
            start_angle,
            end_angle,
            counterclockwise,
        )
    }

    /// Flattens this path iteratively (non-recursively) after applying `ctm`, keeping
    /// chord error within `tolerance` in the transformed coordinate space.
    pub(crate) fn flatten(&self, ctm: Transform2D, tolerance: f64) -> Vec<Subpath> {
        let tol = if tolerance.is_finite() && tolerance > 1e-4 {
            tolerance
        } else {
            0.15
        };
        let mut out: Vec<Subpath> = Vec::new();
        let mut active: Option<Subpath> = None;
        let mut cur: Option<Point> = None;
        let mut start: Option<Point> = None;
        let mut total_points = 0usize;

        let mut quad_stack: Vec<(Point, Point, Point, u8)> = Vec::new();
        let mut cubic_stack: Vec<(Point, Point, Point, Point, u8)> = Vec::new();

        for &cmd in &self.commands {
            if total_points >= MAX_FLATTENED_POINTS {
                break;
            }
            match cmd {
                PathCmd::MoveTo(p) => {
                    if let Some(sp) = active.take()
                        && !sp.points.is_empty()
                    {
                        out.push(sp);
                    }
                    let tp = p.transformed(ctm);
                    if tp.is_finite() {
                        active = Some(Subpath {
                            points: vec![tp],
                            closed: false,
                        });
                        cur = Some(tp);
                        start = Some(tp);
                        total_points += 1;
                    }
                }
                PathCmd::LineTo(p) => {
                    let tp = p.transformed(ctm);
                    if !tp.is_finite() {
                        continue;
                    }
                    if active.is_none() {
                        let seed = cur.unwrap_or(tp);
                        active = Some(Subpath {
                            points: vec![seed],
                            closed: false,
                        });
                        start = Some(seed);
                        total_points += 1;
                    }
                    if let Some(sp) = active.as_mut() {
                        sp.points.push(tp);
                        total_points += 1;
                    }
                    cur = Some(tp);
                }
                PathCmd::QuadTo(cp, p) => {
                    let tcp = cp.transformed(ctm);
                    let tp = p.transformed(ctm);
                    if !tcp.is_finite() || !tp.is_finite() {
                        continue;
                    }
                    let p0 = match cur {
                        Some(c) => c,
                        None => {
                            active = Some(Subpath {
                                points: vec![tcp],
                                closed: false,
                            });
                            start = Some(tcp);
                            total_points += 1;
                            tcp
                        }
                    };
                    if active.is_none() {
                        active = Some(Subpath {
                            points: vec![p0],
                            closed: false,
                        });
                        start = Some(p0);
                        total_points += 1;
                    }
                    if let Some(sp) = active.as_mut() {
                        flatten_quad_iterative(
                            p0,
                            tcp,
                            tp,
                            tol,
                            &mut quad_stack,
                            &mut sp.points,
                            &mut total_points,
                        );
                    }
                    cur = Some(tp);
                }
                PathCmd::CubicTo(cp1, cp2, p) => {
                    let tcp1 = cp1.transformed(ctm);
                    let tcp2 = cp2.transformed(ctm);
                    let tp = p.transformed(ctm);
                    if !tcp1.is_finite() || !tcp2.is_finite() || !tp.is_finite() {
                        continue;
                    }
                    let p0 = match cur {
                        Some(c) => c,
                        None => {
                            active = Some(Subpath {
                                points: vec![tcp1],
                                closed: false,
                            });
                            start = Some(tcp1);
                            total_points += 1;
                            tcp1
                        }
                    };
                    if active.is_none() {
                        active = Some(Subpath {
                            points: vec![p0],
                            closed: false,
                        });
                        start = Some(p0);
                        total_points += 1;
                    }
                    if let Some(sp) = active.as_mut() {
                        flatten_cubic_iterative(
                            p0,
                            tcp1,
                            tcp2,
                            tp,
                            tol,
                            &mut cubic_stack,
                            &mut sp.points,
                            &mut total_points,
                        );
                    }
                    cur = Some(tp);
                }
                PathCmd::Close => {
                    if let Some(mut sp) = active.take() {
                        sp.closed = true;
                        if !sp.points.is_empty() {
                            out.push(sp);
                        }
                    }
                    if let Some(s) = start {
                        cur = Some(s);
                    }
                }
            }
        }

        if let Some(sp) = active
            && !sp.points.is_empty()
        {
            out.push(sp);
        }

        out
    }

    pub(crate) fn is_point_in_path_transformed(
        &self,
        ctm: Transform2D,
        x: f64,
        y: f64,
        rule: FillRule,
    ) -> bool {
        if !x.is_finite() || !y.is_finite() || self.is_empty() || !ctm.is_finite() {
            return false;
        }
        let subpaths = self.flatten(ctm, 0.15);
        point_in_subpaths(&subpaths, x, y, rule)
    }
}

/// Computes HTML Canvas 2D arc sweep angle in `[-TAU, TAU]`.
fn normalize_arc_sweep(start_angle: f64, end_angle: f64, counterclockwise: bool) -> f64 {
    if !counterclockwise {
        if end_angle - start_angle >= TAU {
            TAU
        } else if end_angle >= start_angle {
            end_angle - start_angle
        } else {
            (end_angle - start_angle).rem_euclid(TAU)
        }
    } else if start_angle - end_angle >= TAU {
        -TAU
    } else if end_angle <= start_angle {
        end_angle - start_angle
    } else {
        -((start_angle - end_angle).rem_euclid(TAU))
    }
}

/// Iterative de Casteljau quadratic Bezier flattener (zero recursion).
fn flatten_quad_iterative(
    p0: Point,
    p1: Point,
    p2: Point,
    tol: f64,
    stack: &mut Vec<(Point, Point, Point, u8)>,
    out: &mut Vec<Point>,
    total_points: &mut usize,
) {
    stack.clear();
    stack.push((p0, p1, p2, 0));
    let threshold = 4.0 * tol * tol;

    while let Some((a, b, c, depth)) = stack.pop() {
        if *total_points >= MAX_FLATTENED_POINTS {
            break;
        }
        // Deviation of midpoint from control point: max chord err = 0.5 * |0.5*(a+c) - b|.
        let dx = 0.5 * (a.x + c.x) - b.x;
        let dy = 0.5 * (a.y + c.y) - b.y;
        let err_sq = dx * dx + dy * dy;

        if depth >= MAX_FLATTEN_DEPTH || !err_sq.is_finite() || err_sq <= threshold {
            out.push(c);
            *total_points += 1;
            continue;
        }

        let ab = Point::new(0.5 * (a.x + b.x), 0.5 * (a.y + b.y));
        let bc = Point::new(0.5 * (b.x + c.x), 0.5 * (b.y + c.y));
        let mid = Point::new(0.5 * (ab.x + bc.x), 0.5 * (ab.y + bc.y));

        // Push right half first so left half is popped first (preserves point order).
        stack.push((mid, bc, c, depth + 1));
        stack.push((a, ab, mid, depth + 1));
    }
}

/// Iterative de Casteljau cubic Bezier flattener (zero recursion).
#[allow(clippy::too_many_arguments)]
fn flatten_cubic_iterative(
    p0: Point,
    p1: Point,
    p2: Point,
    p3: Point,
    tol: f64,
    stack: &mut Vec<(Point, Point, Point, Point, u8)>,
    out: &mut Vec<Point>,
    total_points: &mut usize,
) {
    stack.clear();
    stack.push((p0, p1, p2, p3, 0));
    let threshold = 16.0 * tol * tol;

    while let Some((a, b, c, d, depth)) = stack.pop() {
        if *total_points >= MAX_FLATTENED_POINTS {
            break;
        }
        let ux = 3.0 * b.x - 2.0 * a.x - d.x;
        let uy = 3.0 * b.y - 2.0 * a.y - d.y;
        let vx = 3.0 * c.x - 2.0 * d.x - a.x;
        let vy = 3.0 * c.y - 2.0 * d.y - a.y;
        let err_sq = (ux * ux).max(vx * vx) + (uy * uy).max(vy * vy);

        if depth >= MAX_FLATTEN_DEPTH || !err_sq.is_finite() || err_sq <= threshold {
            out.push(d);
            *total_points += 1;
            continue;
        }

        let ab = Point::new(0.5 * (a.x + b.x), 0.5 * (a.y + b.y));
        let bc = Point::new(0.5 * (b.x + c.x), 0.5 * (b.y + c.y));
        let cd = Point::new(0.5 * (c.x + d.x), 0.5 * (c.y + d.y));
        let abc = Point::new(0.5 * (ab.x + bc.x), 0.5 * (ab.y + bc.y));
        let bcd = Point::new(0.5 * (bc.x + cd.x), 0.5 * (bc.y + cd.y));
        let mid = Point::new(0.5 * (abc.x + bcd.x), 0.5 * (abc.y + bcd.y));

        stack.push((mid, bcd, cd, d, depth + 1));
        stack.push((a, ab, abc, mid, depth + 1));
    }
}

/// Evaluates whether `(x, y)` is inside (or on the boundary of) flattened `subpaths`.
pub(crate) fn point_in_subpaths(subpaths: &[Subpath], x: f64, y: f64, rule: FillRule) -> bool {
    let mut winding: i32 = 0;

    for sp in subpaths {
        let n = sp.points.len();
        if n < 2 {
            continue;
        }
        // Per HTML Canvas spec, every subpath is implicitly closed for fill / hit-testing.
        for i in 0..n {
            let p0 = sp.points[i];
            let p1 = sp.points[(i + 1) % n];

            // Boundary points are considered inside per HTML Canvas 2D spec.
            if point_on_segment(x, y, p0, p1) {
                return true;
            }

            if p0.y <= y && p1.y > y {
                let cx = p0.x + (y - p0.y) * (p1.x - p0.x) / (p1.y - p0.y);
                if cx > x {
                    winding = winding.saturating_add(1);
                }
            } else if p1.y <= y && p0.y > y {
                let cx = p0.x + (y - p0.y) * (p1.x - p0.x) / (p1.y - p0.y);
                if cx > x {
                    winding = winding.saturating_sub(1);
                }
            }
        }
    }

    match rule {
        FillRule::NonZero => winding != 0,
        FillRule::EvenOdd => (winding & 1) != 0,
    }
}

#[inline]
fn point_on_segment(px: f64, py: f64, a: Point, b: Point) -> bool {
    const EPS: f64 = 1e-9;
    let min_x = a.x.min(b.x) - EPS;
    let max_x = a.x.max(b.x) + EPS;
    let min_y = a.y.min(b.y) - EPS;
    let max_y = a.y.max(b.y) + EPS;
    if px < min_x || px > max_x || py < min_y || py > max_y {
        return false;
    }
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let len_sq = dx * dx + dy * dy;
    if len_sq <= 1e-18 {
        return (px - a.x).hypot(py - a.y) <= EPS;
    }
    let cross = ((px - a.x) * dy - (py - a.y) * dx).abs();
    cross * cross <= EPS * EPS * len_sq
}

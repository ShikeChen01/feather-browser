//! Complete SVG path `d` parser, basic shape conversion, W3C F.6.5–F.6.6 elliptical
//! arc conversion, and bounded adaptive De Casteljau flattening.

use std::f64::consts::{FRAC_PI_2, SQRT_2, TAU};

/// Maximum segments accepted from a single SVG path string.
pub const MAX_PATH_SEGMENTS: usize = 131_072;

/// Maximum flattened vertices emitted for a single path.
pub const MAX_FLATTENED_POINTS: usize = 262_144;

/// Maximum adaptive De Casteljau subdivision depth per curve segment.
const MAX_SUBDIV_DEPTH: u8 = 12;

/// Cubic Bezier control-handle factor for a 90° circular arc: `4/3 * (sqrt(2) - 1)`.
const KAPPA: f64 = 4.0 / 3.0 * (SQRT_2 - 1.0);

/// A 2D point in floating-point SVG coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    /// X coordinate.
    pub x: f64,
    /// Y coordinate.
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
}

/// Axis-aligned bounding box in user-space coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BBox {
    /// Minimum X.
    pub min_x: f64,
    /// Minimum Y.
    pub min_y: f64,
    /// Maximum X.
    pub max_x: f64,
    /// Maximum Y.
    pub max_y: f64,
}

impl BBox {
    /// Width of the bounding box.
    #[inline]
    pub fn width(self) -> f64 {
        (self.max_x - self.min_x).max(0.0)
    }

    /// Height of the bounding box.
    #[inline]
    pub fn height(self) -> f64 {
        (self.max_y - self.min_y).max(0.0)
    }

    /// Extends this bounding box to include `other`.
    #[inline]
    pub fn union(self, other: Self) -> Self {
        Self {
            min_x: self.min_x.min(other.min_x),
            min_y: self.min_y.min(other.min_y),
            max_x: self.max_x.max(other.max_x),
            max_y: self.max_y.max(other.max_y),
        }
    }
}

/// Normalized path segment (all relative commands and arcs already resolved).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PathSegment {
    /// Start a new subpath at `Point`.
    MoveTo(Point),
    /// Straight line segment to `Point`.
    LineTo(Point),
    /// Quadratic Bezier curve `(control, end)`.
    QuadTo(Point, Point),
    /// Cubic Bezier curve `(control1, control2, end)`.
    CubicTo(Point, Point, Point),
    /// Close the current subpath back to its initial point.
    Close,
}

/// A flattened polyline subpath.
#[derive(Clone, Debug, PartialEq)]
pub struct Subpath {
    /// Ordered vertices in user space.
    pub points: Vec<Point>,
    /// Whether this subpath was closed with `Z`/`z`.
    pub closed: bool,
}

impl Subpath {
    /// Computes the tight axis-aligned bounding box of a slice of subpaths.
    pub fn bounds(subpaths: &[Subpath]) -> Option<BBox> {
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        let mut any = false;
        for sp in subpaths {
            for p in &sp.points {
                if !p.is_finite() {
                    continue;
                }
                any = true;
                if p.x < min_x {
                    min_x = p.x;
                }
                if p.y < min_y {
                    min_y = p.y;
                }
                if p.x > max_x {
                    max_x = p.x;
                }
                if p.y > max_y {
                    max_y = p.y;
                }
            }
        }
        any.then_some(BBox {
            min_x,
            min_y,
            max_x,
            max_y,
        })
    }
}

/// Parsed SVG vector path consisting of normalized segments.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Path {
    /// Ordered normalized path segments.
    pub segments: Vec<PathSegment>,
}

impl Path {
    /// Creates an empty path.
    pub const fn new() -> Self {
        Self {
            segments: Vec::new(),
        }
    }

    /// Returns `true` if the path contains no segments.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.segments.is_empty()
    }

    /// Parses an SVG `d="..."` path data string supporting all 20 SVG commands:
    /// `M/m`, `L/l`, `H/h`, `V/v`, `C/c`, `S/s`, `Q/q`, `T/t`, `A/a`, and `Z/z`.
    ///
    /// Follows SVG error-handling semantics: valid segments up to the first
    /// syntax error are preserved, and non-finite inputs or excessive segment
    /// counts terminate safely without panicking.
    pub fn parse(d: &str) -> Self {
        Self::parse_marked(d, None)
    }

    /// As [`Path::parse`], also listing in `inner` the indices of segments
    /// that end inside one command (all but the last cubic of an arc),
    /// which are not marker vertices.
    pub(crate) fn parse_marked(d: &str, mut inner: Option<&mut Vec<u32>>) -> Self {
        let mut path = Self::new();
        let mut cursor = PathCursor::new(d);

        let mut cur = Point::new(0.0, 0.0);
        let mut subpath_start = Point::new(0.0, 0.0);
        let mut last_cubic_ctrl: Option<Point> = None;
        let mut last_quad_ctrl: Option<Point> = None;
        let mut cmd: Option<u8> = None;
        let mut has_moveto = false;

        loop {
            cursor.skip_ws();
            if cursor.is_eof() || path.segments.len() >= MAX_PATH_SEGMENTS {
                break;
            }

            if let Some(next_cmd) = cursor.peek_command() {
                cursor.pos += 1;
                cmd = Some(next_cmd);
            } else {
                // Implicit repeated command; commas may separate repeated tuples.
                cursor.skip_comma_wsp();
                if cursor.is_eof() {
                    break;
                }
                if cmd.is_none() {
                    break;
                }
            }

            let active_cmd = match cmd {
                Some(c) => c,
                None => break,
            };

            // Per SVG spec, a path must start with M or m.
            if !has_moveto && !matches!(active_cmd, b'M' | b'm') {
                break;
            }

            match active_cmd {
                b'M' | b'm' => {
                    let Some(x) = cursor.read_number() else {
                        break;
                    };
                    let Some(y) = cursor.read_number() else {
                        break;
                    };
                    let pt = if active_cmd == b'm' {
                        Point::new(cur.x + x, cur.y + y)
                    } else {
                        Point::new(x, y)
                    };
                    if !pt.is_finite() {
                        break;
                    }
                    path.segments.push(PathSegment::MoveTo(pt));
                    cur = pt;
                    subpath_start = pt;
                    has_moveto = true;
                    last_cubic_ctrl = None;
                    last_quad_ctrl = None;
                    // Subsequent implicit coordinate pairs after M/m become L/l.
                    cmd = Some(if active_cmd == b'M' { b'L' } else { b'l' });
                }
                b'L' | b'l' => {
                    let Some(x) = cursor.read_number() else {
                        break;
                    };
                    let Some(y) = cursor.read_number() else {
                        break;
                    };
                    let pt = if active_cmd == b'l' {
                        Point::new(cur.x + x, cur.y + y)
                    } else {
                        Point::new(x, y)
                    };
                    if !pt.is_finite() {
                        break;
                    }
                    path.segments.push(PathSegment::LineTo(pt));
                    cur = pt;
                    last_cubic_ctrl = None;
                    last_quad_ctrl = None;
                }
                b'H' | b'h' => {
                    let Some(x) = cursor.read_number() else {
                        break;
                    };
                    let nx = if active_cmd == b'h' { cur.x + x } else { x };
                    let pt = Point::new(nx, cur.y);
                    if !pt.is_finite() {
                        break;
                    }
                    path.segments.push(PathSegment::LineTo(pt));
                    cur = pt;
                    last_cubic_ctrl = None;
                    last_quad_ctrl = None;
                }
                b'V' | b'v' => {
                    let Some(y) = cursor.read_number() else {
                        break;
                    };
                    let ny = if active_cmd == b'v' { cur.y + y } else { y };
                    let pt = Point::new(cur.x, ny);
                    if !pt.is_finite() {
                        break;
                    }
                    path.segments.push(PathSegment::LineTo(pt));
                    cur = pt;
                    last_cubic_ctrl = None;
                    last_quad_ctrl = None;
                }
                b'C' | b'c' => {
                    let (Some(x1), Some(y1), Some(x2), Some(y2), Some(x), Some(y)) = (
                        cursor.read_number(),
                        cursor.read_number(),
                        cursor.read_number(),
                        cursor.read_number(),
                        cursor.read_number(),
                        cursor.read_number(),
                    ) else {
                        break;
                    };
                    let (c1, c2, end) = if active_cmd == b'c' {
                        (
                            Point::new(cur.x + x1, cur.y + y1),
                            Point::new(cur.x + x2, cur.y + y2),
                            Point::new(cur.x + x, cur.y + y),
                        )
                    } else {
                        (Point::new(x1, y1), Point::new(x2, y2), Point::new(x, y))
                    };
                    if !c1.is_finite() || !c2.is_finite() || !end.is_finite() {
                        break;
                    }
                    path.segments.push(PathSegment::CubicTo(c1, c2, end));
                    cur = end;
                    last_cubic_ctrl = Some(c2);
                    last_quad_ctrl = None;
                }
                b'S' | b's' => {
                    let (Some(x2), Some(y2), Some(x), Some(y)) = (
                        cursor.read_number(),
                        cursor.read_number(),
                        cursor.read_number(),
                        cursor.read_number(),
                    ) else {
                        break;
                    };
                    let c1 = match last_cubic_ctrl {
                        Some(prev) => Point::new(2.0 * cur.x - prev.x, 2.0 * cur.y - prev.y),
                        None => cur,
                    };
                    let (c2, end) = if active_cmd == b's' {
                        (
                            Point::new(cur.x + x2, cur.y + y2),
                            Point::new(cur.x + x, cur.y + y),
                        )
                    } else {
                        (Point::new(x2, y2), Point::new(x, y))
                    };
                    if !c1.is_finite() || !c2.is_finite() || !end.is_finite() {
                        break;
                    }
                    path.segments.push(PathSegment::CubicTo(c1, c2, end));
                    cur = end;
                    last_cubic_ctrl = Some(c2);
                    last_quad_ctrl = None;
                }
                b'Q' | b'q' => {
                    let (Some(x1), Some(y1), Some(x), Some(y)) = (
                        cursor.read_number(),
                        cursor.read_number(),
                        cursor.read_number(),
                        cursor.read_number(),
                    ) else {
                        break;
                    };
                    let (q1, end) = if active_cmd == b'q' {
                        (
                            Point::new(cur.x + x1, cur.y + y1),
                            Point::new(cur.x + x, cur.y + y),
                        )
                    } else {
                        (Point::new(x1, y1), Point::new(x, y))
                    };
                    if !q1.is_finite() || !end.is_finite() {
                        break;
                    }
                    path.segments.push(PathSegment::QuadTo(q1, end));
                    cur = end;
                    last_quad_ctrl = Some(q1);
                    last_cubic_ctrl = None;
                }
                b'T' | b't' => {
                    let (Some(x), Some(y)) = (cursor.read_number(), cursor.read_number()) else {
                        break;
                    };
                    let q1 = match last_quad_ctrl {
                        Some(prev) => Point::new(2.0 * cur.x - prev.x, 2.0 * cur.y - prev.y),
                        None => cur,
                    };
                    let end = if active_cmd == b't' {
                        Point::new(cur.x + x, cur.y + y)
                    } else {
                        Point::new(x, y)
                    };
                    if !q1.is_finite() || !end.is_finite() {
                        break;
                    }
                    path.segments.push(PathSegment::QuadTo(q1, end));
                    cur = end;
                    last_quad_ctrl = Some(q1);
                    last_cubic_ctrl = None;
                }
                b'A' | b'a' => {
                    let (
                        Some(rx),
                        Some(ry),
                        Some(x_rot),
                        Some(large_arc),
                        Some(sweep),
                        Some(x),
                        Some(y),
                    ) = (
                        cursor.read_number(),
                        cursor.read_number(),
                        cursor.read_number(),
                        cursor.read_flag(),
                        cursor.read_flag(),
                        cursor.read_number(),
                        cursor.read_number(),
                    )
                    else {
                        break;
                    };
                    let end = if active_cmd == b'a' {
                        Point::new(cur.x + x, cur.y + y)
                    } else {
                        Point::new(x, y)
                    };
                    if !rx.is_finite() || !ry.is_finite() || !x_rot.is_finite() || !end.is_finite()
                    {
                        break;
                    }
                    let before = path.segments.len();
                    arc_to_cubics(
                        cur,
                        end,
                        rx,
                        ry,
                        x_rot,
                        large_arc,
                        sweep,
                        &mut path.segments,
                    );
                    if let Some(inner) = inner.as_deref_mut() {
                        let last = path.segments.len().saturating_sub(1);
                        inner.extend((before..last).map(|i| i as u32));
                    }
                    cur = end;
                    last_cubic_ctrl = None;
                    last_quad_ctrl = None;
                }
                b'Z' | b'z' => {
                    path.segments.push(PathSegment::Close);
                    cur = subpath_start;
                    last_cubic_ctrl = None;
                    last_quad_ctrl = None;
                    cmd = None;
                }
                _ => break,
            }
        }

        path
    }

    /// Builds a path for an SVG `<rect>` element (with optional rounded corners `rx`, `ry`).
    pub fn from_rect(
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        rx: Option<f64>,
        ry: Option<f64>,
    ) -> Self {
        let mut path = Self::new();
        if !x.is_finite()
            || !y.is_finite()
            || !width.is_finite()
            || !height.is_finite()
            || width <= 0.0
            || height <= 0.0
        {
            return path;
        }

        let (mut rx, mut ry) = match (rx, ry) {
            (Some(rx), Some(ry)) => (rx, ry),
            (Some(rx), None) => (rx, rx),
            (None, Some(ry)) => (ry, ry),
            (None, None) => (0.0, 0.0),
        };
        if !rx.is_finite() || rx < 0.0 {
            rx = 0.0;
        }
        if !ry.is_finite() || ry < 0.0 {
            ry = 0.0;
        }
        rx = rx.min(width * 0.5);
        ry = ry.min(height * 0.5);

        if rx <= 1e-12 || ry <= 1e-12 {
            path.segments.reserve(5);
            path.segments.push(PathSegment::MoveTo(Point::new(x, y)));
            path.segments
                .push(PathSegment::LineTo(Point::new(x + width, y)));
            path.segments
                .push(PathSegment::LineTo(Point::new(x + width, y + height)));
            path.segments
                .push(PathSegment::LineTo(Point::new(x, y + height)));
            path.segments.push(PathSegment::Close);
        } else {
            let kx = rx * KAPPA;
            let ky = ry * KAPPA;
            let x0 = x;
            let y0 = y;
            let x1 = x + width;
            let y1 = y + height;

            path.segments.reserve(10);
            path.segments
                .push(PathSegment::MoveTo(Point::new(x0 + rx, y0)));
            path.segments
                .push(PathSegment::LineTo(Point::new(x1 - rx, y0)));
            path.segments.push(PathSegment::CubicTo(
                Point::new(x1 - rx + kx, y0),
                Point::new(x1, y0 + ry - ky),
                Point::new(x1, y0 + ry),
            ));
            path.segments
                .push(PathSegment::LineTo(Point::new(x1, y1 - ry)));
            path.segments.push(PathSegment::CubicTo(
                Point::new(x1, y1 - ry + ky),
                Point::new(x1 - rx + kx, y1),
                Point::new(x1 - rx, y1),
            ));
            path.segments
                .push(PathSegment::LineTo(Point::new(x0 + rx, y1)));
            path.segments.push(PathSegment::CubicTo(
                Point::new(x0 + rx - kx, y1),
                Point::new(x0, y1 - ry + ky),
                Point::new(x0, y1 - ry),
            ));
            path.segments
                .push(PathSegment::LineTo(Point::new(x0, y0 + ry)));
            path.segments.push(PathSegment::CubicTo(
                Point::new(x0, y0 + ry - ky),
                Point::new(x0 + rx - kx, y0),
                Point::new(x0 + rx, y0),
            ));
            path.segments.push(PathSegment::Close);
        }

        path
    }

    /// Builds a path for an SVG `<circle>` element.
    pub fn from_circle(cx: f64, cy: f64, r: f64) -> Self {
        Self::from_ellipse(cx, cy, r, r)
    }

    /// Builds a path for an SVG `<ellipse>` element.
    pub fn from_ellipse(cx: f64, cy: f64, rx: f64, ry: f64) -> Self {
        let mut path = Self::new();
        if !cx.is_finite()
            || !cy.is_finite()
            || !rx.is_finite()
            || !ry.is_finite()
            || rx <= 0.0
            || ry <= 0.0
        {
            return path;
        }
        let kx = rx * KAPPA;
        let ky = ry * KAPPA;

        path.segments.reserve(6);
        path.segments
            .push(PathSegment::MoveTo(Point::new(cx + rx, cy)));
        path.segments.push(PathSegment::CubicTo(
            Point::new(cx + rx, cy + ky),
            Point::new(cx + kx, cy + ry),
            Point::new(cx, cy + ry),
        ));
        path.segments.push(PathSegment::CubicTo(
            Point::new(cx - kx, cy + ry),
            Point::new(cx - rx, cy + ky),
            Point::new(cx - rx, cy),
        ));
        path.segments.push(PathSegment::CubicTo(
            Point::new(cx - rx, cy - ky),
            Point::new(cx - kx, cy - ry),
            Point::new(cx, cy - ry),
        ));
        path.segments.push(PathSegment::CubicTo(
            Point::new(cx + kx, cy - ry),
            Point::new(cx + rx, cy - ky),
            Point::new(cx + rx, cy),
        ));
        path.segments.push(PathSegment::Close);
        path
    }

    /// Builds a path for an SVG `<line>` element.
    pub fn from_line(x1: f64, y1: f64, x2: f64, y2: f64) -> Self {
        let mut path = Self::new();
        if !x1.is_finite() || !y1.is_finite() || !x2.is_finite() || !y2.is_finite() {
            return path;
        }
        path.segments.push(PathSegment::MoveTo(Point::new(x1, y1)));
        path.segments.push(PathSegment::LineTo(Point::new(x2, y2)));
        path
    }

    /// Builds a path for an SVG `<polyline>` (`closed = false`) or `<polygon>` (`closed = true`).
    pub fn from_points(points_str: &str, closed: bool) -> Self {
        let mut path = Self::new();
        let mut cursor = PathCursor::new(points_str);
        let mut first = true;
        while path.segments.len() < MAX_PATH_SEGMENTS {
            let Some(x) = cursor.read_number() else {
                break;
            };
            let Some(y) = cursor.read_number() else {
                break;
            };
            let pt = Point::new(x, y);
            if !pt.is_finite() {
                break;
            }
            if first {
                path.segments.push(PathSegment::MoveTo(pt));
                first = false;
            } else {
                path.segments.push(PathSegment::LineTo(pt));
            }
        }
        if closed && !path.segments.is_empty() {
            path.segments.push(PathSegment::Close);
        }
        path
    }

    /// Flattens all curves into polylines within `tolerance` (in path user-space units)
    /// using iterative, bounded De Casteljau subdivision.
    pub fn flatten(&self, tolerance: f64) -> Vec<Subpath> {
        let tol = if tolerance.is_finite() && tolerance > 1e-6 {
            tolerance
        } else {
            0.25
        };
        let tol_sq_16 = 16.0 * tol * tol;

        let mut subpaths: Vec<Subpath> = Vec::new();
        let mut current: Option<Subpath> = None;
        let mut cur_pt = Point::new(0.0, 0.0);
        let mut start_pt = Point::new(0.0, 0.0);
        let mut total_points = 0usize;
        let mut stack: Vec<(Point, Point, Point, Point, u8)> = Vec::new();

        for &seg in &self.segments {
            if total_points >= MAX_FLATTENED_POINTS {
                break;
            }
            match seg {
                PathSegment::MoveTo(p) => {
                    if let Some(sp) = current.take()
                        && !sp.points.is_empty()
                    {
                        subpaths.push(sp);
                    }
                    cur_pt = p;
                    start_pt = p;
                    total_points += 1;
                    current = Some(Subpath {
                        points: vec![p],
                        closed: false,
                    });
                }
                PathSegment::LineTo(p) => {
                    let sp = current.get_or_insert_with(|| {
                        total_points += 1;
                        Subpath {
                            points: vec![cur_pt],
                            closed: false,
                        }
                    });
                    sp.points.push(p);
                    total_points += 1;
                    cur_pt = p;
                }
                PathSegment::QuadTo(q1, end) => {
                    let sp = current.get_or_insert_with(|| {
                        total_points += 1;
                        Subpath {
                            points: vec![cur_pt],
                            closed: false,
                        }
                    });
                    // Exact degree elevation from quadratic to cubic.
                    let c1 = Point::new(
                        cur_pt.x + (2.0 / 3.0) * (q1.x - cur_pt.x),
                        cur_pt.y + (2.0 / 3.0) * (q1.y - cur_pt.y),
                    );
                    let c2 = Point::new(
                        end.x + (2.0 / 3.0) * (q1.x - end.x),
                        end.y + (2.0 / 3.0) * (q1.y - end.y),
                    );
                    flatten_cubic_iter(
                        cur_pt,
                        c1,
                        c2,
                        end,
                        tol_sq_16,
                        &mut sp.points,
                        &mut total_points,
                        &mut stack,
                    );
                    cur_pt = end;
                }
                PathSegment::CubicTo(c1, c2, end) => {
                    let sp = current.get_or_insert_with(|| {
                        total_points += 1;
                        Subpath {
                            points: vec![cur_pt],
                            closed: false,
                        }
                    });
                    flatten_cubic_iter(
                        cur_pt,
                        c1,
                        c2,
                        end,
                        tol_sq_16,
                        &mut sp.points,
                        &mut total_points,
                        &mut stack,
                    );
                    cur_pt = end;
                }
                PathSegment::Close => {
                    if let Some(mut sp) = current.take() {
                        sp.closed = true;
                        if !sp.points.is_empty() {
                            subpaths.push(sp);
                        }
                    }
                    cur_pt = start_pt;
                }
            }
        }

        if let Some(sp) = current
            && !sp.points.is_empty()
        {
            subpaths.push(sp);
        }

        subpaths
    }
}

/// Converts an SVG elliptical arc into 1..=4 cubic Bezier segments following
/// W3C SVG 1.1 Appendix F.6.5–F.6.6.
#[allow(clippy::too_many_arguments)]
fn arc_to_cubics(
    start: Point,
    end: Point,
    rx_in: f64,
    ry_in: f64,
    x_axis_rotation_deg: f64,
    large_arc: bool,
    sweep: bool,
    out: &mut Vec<PathSegment>,
) {
    if (start.x - end.x).abs() < 1e-12 && (start.y - end.y).abs() < 1e-12 {
        return;
    }

    let mut rx = rx_in.abs();
    let mut ry = ry_in.abs();
    if rx < 1e-12 || ry < 1e-12 {
        out.push(PathSegment::LineTo(end));
        return;
    }

    let phi = x_axis_rotation_deg.to_radians();
    let (sin_phi, cos_phi) = phi.sin_cos();

    // Step 1 (F.6.5.1): transform midpoint to prime coordinates.
    let dx2 = (start.x - end.x) * 0.5;
    let dy2 = (start.y - end.y) * 0.5;
    let x1p = cos_phi * dx2 + sin_phi * dy2;
    let y1p = -sin_phi * dx2 + cos_phi * dy2;

    // Step 2 (F.6.6.2–F.6.6.3): ensure radii are large enough.
    let x1p_sq = x1p * x1p;
    let y1p_sq = y1p * y1p;
    let mut rx_sq = rx * rx;
    let mut ry_sq = ry * ry;
    let lambda = x1p_sq / rx_sq + y1p_sq / ry_sq;
    if lambda > 1.0 {
        let scale = lambda.sqrt();
        rx *= scale;
        ry *= scale;
        rx_sq = rx * rx;
        ry_sq = ry * ry;
    }

    // Step 3 (F.6.5.2): compute center in prime coordinates.
    let num = (rx_sq * ry_sq - rx_sq * y1p_sq - ry_sq * x1p_sq).max(0.0);
    let den = rx_sq * y1p_sq + ry_sq * x1p_sq;
    let coeff_mag = if den > 1e-24 { (num / den).sqrt() } else { 0.0 };
    let sign = if large_arc == sweep { -1.0 } else { 1.0 };
    let coeff = sign * coeff_mag;
    let cxp = coeff * (rx * y1p / ry);
    let cyp = -coeff * (ry * x1p / rx);

    // Step 4 (F.6.5.3): transform center back to original coordinates.
    let cx = cos_phi * cxp - sin_phi * cyp + (start.x + end.x) * 0.5;
    let cy = sin_phi * cxp + cos_phi * cyp + (start.y + end.y) * 0.5;

    // Step 5 (F.6.5.4–F.6.5.6): compute start angle and sweep angle.
    let ux = (x1p - cxp) / rx;
    let uy = (y1p - cyp) / ry;
    let vx = (-x1p - cxp) / rx;
    let vy = (-y1p - cyp) / ry;

    let theta1 = vec_angle(1.0, 0.0, ux, uy);
    let mut dtheta = vec_angle(ux, uy, vx, vy);
    if !sweep && dtheta > 0.0 {
        dtheta -= TAU;
    } else if sweep && dtheta < 0.0 {
        dtheta += TAU;
    }

    // Split into <= 90-degree segments and approximate each with a cubic Bezier.
    let seg_count = (dtheta.abs() / FRAC_PI_2).ceil().clamp(1.0, 4.0) as usize;
    let delta = dtheta / (seg_count as f64);
    let alpha = (4.0 / 3.0) * (delta * 0.25).tan();

    let map_unit = |px: f64, py: f64| -> Point {
        Point::new(
            cx + cos_phi * (rx * px) - sin_phi * (ry * py),
            cy + sin_phi * (rx * px) + cos_phi * (ry * py),
        )
    };

    for i in 0..seg_count {
        let a1 = theta1 + (i as f64) * delta;
        let a2 = a1 + delta;
        let (s1, c1_ang) = a1.sin_cos();
        let (s2, c2_ang) = a2.sin_cos();

        let p1 = map_unit(c1_ang - alpha * s1, s1 + alpha * c1_ang);
        let p2 = map_unit(c2_ang + alpha * s2, s2 - alpha * c2_ang);
        let p3 = if i + 1 == seg_count {
            end
        } else {
            map_unit(c2_ang, s2)
        };
        if p1.is_finite() && p2.is_finite() && p3.is_finite() {
            out.push(PathSegment::CubicTo(p1, p2, p3));
        }
    }
}

#[inline]
fn vec_angle(ux: f64, uy: f64, vx: f64, vy: f64) -> f64 {
    let dot = ux * vx + uy * vy;
    let cross = ux * vy - uy * vx;
    cross.atan2(dot)
}

/// Iterative De Casteljau cubic flattener with bounded depth and global point cap.
#[allow(clippy::too_many_arguments)]
fn flatten_cubic_iter(
    p0: Point,
    p1: Point,
    p2: Point,
    p3: Point,
    tol_sq_16: f64,
    out: &mut Vec<Point>,
    total_points: &mut usize,
    stack: &mut Vec<(Point, Point, Point, Point, u8)>,
) {
    stack.clear();
    stack.push((p0, p1, p2, p3, 0));

    while let Some((a, b, c, d, depth)) = stack.pop() {
        if *total_points >= MAX_FLATTENED_POINTS {
            break;
        }
        let ux = 3.0 * b.x - 2.0 * a.x - d.x;
        let uy = 3.0 * b.y - 2.0 * a.y - d.y;
        let vx = 3.0 * c.x - 2.0 * d.x - a.x;
        let vy = 3.0 * c.y - 2.0 * d.y - a.y;
        let d2 = (ux * ux + uy * uy).max(vx * vx + vy * vy);

        if d2 <= tol_sq_16 || depth >= MAX_SUBDIV_DEPTH || !d2.is_finite() {
            out.push(d);
            *total_points += 1;
            continue;
        }

        let ab = mid(a, b);
        let bc = mid(b, c);
        let cd = mid(c, d);
        let abc = mid(ab, bc);
        let bcd = mid(bc, cd);
        let abcd = mid(abc, bcd);

        // Push right half first so left half is processed first (preserving order).
        stack.push((abcd, bcd, cd, d, depth + 1));
        stack.push((a, ab, abc, abcd, depth + 1));
    }
}

#[inline]
fn mid(a: Point, b: Point) -> Point {
    Point::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5)
}

/// Low-level cursor handling SVG path & point-list grammar quirks:
/// sign-separated numbers (`-10-20`), decimal-separated numbers (`.5.5`),
/// and compact arc flag syntax (`a10,10 0 0110,10`).
struct PathCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> PathCursor<'a> {
    fn new(s: &'a str) -> Self {
        Self {
            bytes: s.as_bytes(),
            pos: 0,
        }
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn skip_ws(&mut self) {
        while let Some(&b) = self.bytes.get(self.pos) {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n' | 0x0C) {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn skip_comma_wsp(&mut self) {
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&b',') {
            self.pos += 1;
            self.skip_ws();
        }
    }

    fn peek_command(&self) -> Option<u8> {
        let &b = self.bytes.get(self.pos)?;
        match b {
            b'M' | b'm' | b'L' | b'l' | b'H' | b'h' | b'V' | b'v' | b'C' | b'c' | b'S' | b's'
            | b'Q' | b'q' | b'T' | b't' | b'A' | b'a' | b'Z' | b'z' => Some(b),
            _ => None,
        }
    }

    fn read_flag(&mut self) -> Option<bool> {
        self.skip_comma_wsp();
        let &b = self.bytes.get(self.pos)?;
        match b {
            b'0' => {
                self.pos += 1;
                Some(false)
            }
            b'1' => {
                self.pos += 1;
                Some(true)
            }
            _ => None,
        }
    }

    fn read_number(&mut self) -> Option<f64> {
        self.skip_comma_wsp();
        let start = self.pos;

        if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
            self.pos += 1;
        }

        let mut has_int_digits = false;
        while self
            .bytes
            .get(self.pos)
            .is_some_and(u8::is_ascii_digit)
        {
            has_int_digits = true;
            self.pos += 1;
        }

        let mut has_frac_digits = false;
        if self.bytes.get(self.pos) == Some(&b'.') {
            self.pos += 1;
            while self
                .bytes
                .get(self.pos)
                .is_some_and(u8::is_ascii_digit)
            {
                has_frac_digits = true;
                self.pos += 1;
            }
        }

        if !has_int_digits && !has_frac_digits {
            self.pos = start;
            return None;
        }

        // Optional exponent, only consumed if followed by at least one digit.
        if matches!(self.bytes.get(self.pos), Some(b'e' | b'E')) {
            let exp_start = self.pos;
            self.pos += 1;
            if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let mut has_exp_digits = false;
            while self
                .bytes
                .get(self.pos)
                .is_some_and(u8::is_ascii_digit)
            {
                has_exp_digits = true;
                self.pos += 1;
            }
            if !has_exp_digits {
                self.pos = exp_start;
            }
        }

        let s = std::str::from_utf8(&self.bytes[start..self.pos]).ok()?;
        let val: f64 = s.parse().ok()?;
        val.is_finite().then_some(val)
    }
}

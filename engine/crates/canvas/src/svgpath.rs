//! `new Path2D(d)`: SVG path data (SVG 2, 9.3.9 "The grammar for path
//! data") into a [`Path2D`]. Parsing stops at the first error, keeping the
//! segments before it, as SVG's error handling says.

use crate::path::Path2D;

struct Reader<'a> {
    s: &'a [u8],
    i: usize,
}

impl Reader<'_> {
    fn skip_ws(&mut self) {
        while self.i < self.s.len() && matches!(self.s[self.i], b' ' | b'\t' | b'\n' | b'\r' | b'\x0c') {
            self.i += 1;
        }
    }

    fn skip_comma_ws(&mut self) {
        self.skip_ws();
        if self.s.get(self.i) == Some(&b',') {
            self.i += 1;
            self.skip_ws();
        }
    }

    fn number(&mut self) -> Option<f64> {
        self.skip_ws();
        let start = self.i;
        if matches!(self.s.get(self.i), Some(b'+' | b'-')) {
            self.i += 1;
        }
        let mut digits = 0;
        while self.s.get(self.i).is_some_and(u8::is_ascii_digit) {
            self.i += 1;
            digits += 1;
        }
        if self.s.get(self.i) == Some(&b'.') {
            self.i += 1;
            while self.s.get(self.i).is_some_and(u8::is_ascii_digit) {
                self.i += 1;
                digits += 1;
            }
        }
        if digits == 0 {
            self.i = start;
            return None;
        }
        if matches!(self.s.get(self.i), Some(b'e' | b'E')) {
            let save = self.i;
            self.i += 1;
            if matches!(self.s.get(self.i), Some(b'+' | b'-')) {
                self.i += 1;
            }
            let mut exp = 0;
            while self.s.get(self.i).is_some_and(u8::is_ascii_digit) {
                self.i += 1;
                exp += 1;
            }
            if exp == 0 {
                self.i = save;
            }
        }
        let text = std::str::from_utf8(&self.s[start..self.i]).ok()?;
        let value: f64 = text.parse().ok()?;
        self.skip_comma_ws();
        value.is_finite().then_some(value)
    }

    fn flag(&mut self) -> Option<bool> {
        self.skip_ws();
        let f = match self.s.get(self.i) {
            Some(b'0') => false,
            Some(b'1') => true,
            _ => return None,
        };
        self.i += 1;
        self.skip_comma_ws();
        Some(f)
    }

    fn at_number(&mut self) -> bool {
        self.skip_ws();
        matches!(self.s.get(self.i), Some(b'0'..=b'9' | b'.' | b'+' | b'-'))
    }
}

/// Parses SVG path data into a path.
pub fn parse_svg_path(d: &str) -> Path2D {
    let mut path = Path2D::new();
    let mut r = Reader { s: d.as_bytes(), i: 0 };
    let (mut cx, mut cy) = (0.0f64, 0.0f64);
    let (mut sx, mut sy) = (0.0f64, 0.0f64);
    // The last control point, for S and T.
    let mut last_cubic: Option<(f64, f64)> = None;
    let mut last_quad: Option<(f64, f64)> = None;
    let mut first = true;
    r.skip_ws();
    let mut command = 0u8;
    loop {
        r.skip_ws();
        if r.i >= r.s.len() {
            break;
        }
        let c = r.s[r.i];
        if c.is_ascii_alphabetic() {
            command = c;
            r.i += 1;
        } else if command == 0 || !r.at_number() {
            break;
        } else if command == b'M' {
            command = b'L';
        } else if command == b'm' {
            command = b'l';
        }
        if first && !matches!(command, b'M' | b'm') {
            break;
        }
        first = false;
        let rel = command.is_ascii_lowercase();
        let (ox, oy) = if rel { (cx, cy) } else { (0.0, 0.0) };
        let ok = match command.to_ascii_uppercase() {
            b'Z' => {
                path.close_path();
                cx = sx;
                cy = sy;
                last_cubic = None;
                last_quad = None;
                // `Z` takes no numbers; a number after it is an error.
                r.skip_ws();
                if r.at_number() {
                    break;
                }
                command = 0;
                true
            }
            b'M' => match (r.number(), r.number()) {
                (Some(x), Some(y)) => {
                    cx = ox + x;
                    cy = oy + y;
                    sx = cx;
                    sy = cy;
                    path.move_to(cx, cy);
                    last_cubic = None;
                    last_quad = None;
                    true
                }
                _ => false,
            },
            b'L' => match (r.number(), r.number()) {
                (Some(x), Some(y)) => {
                    cx = ox + x;
                    cy = oy + y;
                    path.line_to(cx, cy);
                    last_cubic = None;
                    last_quad = None;
                    true
                }
                _ => false,
            },
            b'H' => match r.number() {
                Some(x) => {
                    cx = ox + x;
                    path.line_to(cx, cy);
                    last_cubic = None;
                    last_quad = None;
                    true
                }
                None => false,
            },
            b'V' => match r.number() {
                Some(y) => {
                    cy = oy + y;
                    path.line_to(cx, cy);
                    last_cubic = None;
                    last_quad = None;
                    true
                }
                None => false,
            },
            b'C' => {
                let n: Vec<Option<f64>> = (0..6).map(|_| r.number()).collect();
                if let [Some(x1), Some(y1), Some(x2), Some(y2), Some(x), Some(y)] = n[..] {
                    let (x1, y1, x2, y2) = (ox + x1, oy + y1, ox + x2, oy + y2);
                    cx = ox + x;
                    cy = oy + y;
                    path.bezier_curve_to(x1, y1, x2, y2, cx, cy);
                    last_cubic = Some((x2, y2));
                    last_quad = None;
                    true
                } else {
                    false
                }
            }
            b'S' => {
                let n: Vec<Option<f64>> = (0..4).map(|_| r.number()).collect();
                if let [Some(x2), Some(y2), Some(x), Some(y)] = n[..] {
                    let (x1, y1) = match last_cubic {
                        Some((px, py)) => (2.0 * cx - px, 2.0 * cy - py),
                        None => (cx, cy),
                    };
                    let (x2, y2) = (ox + x2, oy + y2);
                    cx = ox + x;
                    cy = oy + y;
                    path.bezier_curve_to(x1, y1, x2, y2, cx, cy);
                    last_cubic = Some((x2, y2));
                    last_quad = None;
                    true
                } else {
                    false
                }
            }
            b'Q' => {
                let n: Vec<Option<f64>> = (0..4).map(|_| r.number()).collect();
                if let [Some(x1), Some(y1), Some(x), Some(y)] = n[..] {
                    let (x1, y1) = (ox + x1, oy + y1);
                    cx = ox + x;
                    cy = oy + y;
                    path.quadratic_curve_to(x1, y1, cx, cy);
                    last_quad = Some((x1, y1));
                    last_cubic = None;
                    true
                } else {
                    false
                }
            }
            b'T' => match (r.number(), r.number()) {
                (Some(x), Some(y)) => {
                    let (x1, y1) = match last_quad {
                        Some((px, py)) => (2.0 * cx - px, 2.0 * cy - py),
                        None => (cx, cy),
                    };
                    cx = ox + x;
                    cy = oy + y;
                    path.quadratic_curve_to(x1, y1, cx, cy);
                    last_quad = Some((x1, y1));
                    last_cubic = None;
                    true
                }
                _ => false,
            },
            b'A' => {
                let rx = r.number();
                let ry = r.number();
                let rot = r.number();
                let large = r.flag();
                let sweep = r.flag();
                let x = r.number();
                let y = r.number();
                match (rx, ry, rot, large, sweep, x, y) {
                    (Some(rx), Some(ry), Some(rot), Some(large), Some(sweep), Some(x), Some(y)) => {
                        let (x2, y2) = (ox + x, oy + y);
                        arc_to_path(&mut path, (cx, cy), (x2, y2), rx, ry, rot, large, sweep);
                        cx = x2;
                        cy = y2;
                        last_cubic = None;
                        last_quad = None;
                        true
                    }
                    _ => false,
                }
            }
            _ => false,
        };
        if !ok {
            break;
        }
    }
    path
}

/// An SVG elliptical arc (endpoint parameterization, SVG 2 Appendix B.2.4)
/// as a canvas ellipse.
#[allow(clippy::too_many_arguments)]
fn arc_to_path(
    path: &mut Path2D,
    (x1, y1): (f64, f64),
    (x2, y2): (f64, f64),
    rx: f64,
    ry: f64,
    rotation_deg: f64,
    large: bool,
    sweep: bool,
) {
    if x1 == x2 && y1 == y2 {
        return;
    }
    let (mut rx, mut ry) = (rx.abs(), ry.abs());
    if rx == 0.0 || ry == 0.0 {
        path.line_to(x2, y2);
        return;
    }
    let phi = rotation_deg.to_radians();
    let (sin, cos) = phi.sin_cos();
    let dx = (x1 - x2) / 2.0;
    let dy = (y1 - y2) / 2.0;
    let x1p = cos * dx + sin * dy;
    let y1p = -sin * dx + cos * dy;
    let lambda = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
    if lambda > 1.0 {
        let k = lambda.sqrt();
        rx *= k;
        ry *= k;
    }
    let num = rx * rx * ry * ry - rx * rx * y1p * y1p - ry * ry * x1p * x1p;
    let den = rx * rx * y1p * y1p + ry * ry * x1p * x1p;
    let mut coef = if den > 0.0 { (num / den).max(0.0).sqrt() } else { 0.0 };
    if large == sweep {
        coef = -coef;
    }
    let cxp = coef * rx * y1p / ry;
    let cyp = -coef * ry * x1p / rx;
    let ccx = cos * cxp - sin * cyp + (x1 + x2) / 2.0;
    let ccy = sin * cxp + cos * cyp + (y1 + y2) / 2.0;
    let angle = |ux: f64, uy: f64, vx: f64, vy: f64| {
        let a = (ux * vy - uy * vx).atan2(ux * vx + uy * vy);
        if a.is_finite() { a } else { 0.0 }
    };
    let theta1 = angle(1.0, 0.0, (x1p - cxp) / rx, (y1p - cyp) / ry);
    let mut delta = angle(
        (x1p - cxp) / rx,
        (y1p - cyp) / ry,
        (-x1p - cxp) / rx,
        (-y1p - cyp) / ry,
    );
    if !sweep && delta > 0.0 {
        delta -= std::f64::consts::TAU;
    } else if sweep && delta < 0.0 {
        delta += std::f64::consts::TAU;
    }
    let _ = path.ellipse(ccx, ccy, rx, ry, phi, theta1, theta1 + delta, !sweep);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FillRule;

    #[test]
    fn rectangles_curves_and_errors() {
        let p = parse_svg_path("M10,10 h80 v30 H10 z");
        assert!(p.is_point_in_path(50.0, 20.0, FillRule::NonZero));
        assert!(!p.is_point_in_path(50.0, 45.0, FillRule::NonZero));
        let p = parse_svg_path("m 10 10 l 80 0 0 30 -80 0 Z");
        assert!(p.is_point_in_path(85.0, 35.0, FillRule::NonZero));
        // A circle of two arcs.
        let p = parse_svg_path("M 0 50 A 50 50 0 1 1 100 50 A 50 50 0 1 1 0 50 Z");
        assert!(p.is_point_in_path(50.0, 50.0, FillRule::NonZero));
        assert!(p.is_point_in_path(50.0, 5.0, FillRule::NonZero));
        assert!(!p.is_point_in_path(5.0, 5.0, FillRule::NonZero));
        // Parsing stops at an error and keeps what came before.
        let p = parse_svg_path("M0 0 L 100 0 L 100 100 L 0 100 Z L oops");
        assert!(p.is_point_in_path(50.0, 50.0, FillRule::NonZero));
        assert!(parse_svg_path("L 10 10").is_empty());
        assert!(parse_svg_path("").is_empty());
        let p = parse_svg_path("M0,0C0,100 100,100 100,0S200,-100 200,0Q250,50 300,0T400,0");
        assert!(!p.is_empty());
        for hostile in ["M 1e400 0", "M", "MMMM", "A", "M0 0A1 1 0 2 0 5 5", "\u{0}"] {
            let _ = parse_svg_path(hostile);
        }
    }
}

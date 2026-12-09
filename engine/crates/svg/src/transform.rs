//! 2D affine transformations and SVG `transform` attribute parsing.

/// A 2D affine transformation matrix `[a, b, c, d, e, f]`.
///
/// Maps point `(x, y)` to:
/// - `x' = a * x + c * y + e`
/// - `y' = b * x + d * y + f`
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform(pub [f64; 6]);

impl Default for Transform {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Transform {
    /// The identity transformation.
    pub const IDENTITY: Self = Self([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    /// Constructs a translation matrix.
    #[inline]
    pub const fn translate(tx: f64, ty: f64) -> Self {
        Self([1.0, 0.0, 0.0, 1.0, tx, ty])
    }

    /// Constructs a scaling matrix.
    #[inline]
    pub const fn scale(sx: f64, sy: f64) -> Self {
        Self([sx, 0.0, 0.0, sy, 0.0, 0.0])
    }

    /// Constructs a rotation matrix by `degrees` clockwise (in SVG Y-down space).
    #[inline]
    pub fn rotate(degrees: f64) -> Self {
        let (sin, cos) = degrees.to_radians().sin_cos();
        Self([cos, sin, -sin, cos, 0.0, 0.0])
    }

    /// Constructs a rotation matrix by `degrees` around pivot `(cx, cy)`.
    #[inline]
    pub fn rotate_around(degrees: f64, cx: f64, cy: f64) -> Self {
        Self::translate(cx, cy)
            .multiply(Self::rotate(degrees))
            .multiply(Self::translate(-cx, -cy))
    }

    /// Constructs a horizontal skew matrix (`skewX(degrees)`).
    #[inline]
    pub fn skew_x(degrees: f64) -> Self {
        Self([1.0, 0.0, degrees.to_radians().tan(), 1.0, 0.0, 0.0])
    }

    /// Constructs a vertical skew matrix (`skewY(degrees)`).
    #[inline]
    pub fn skew_y(degrees: f64) -> Self {
        Self([1.0, degrees.to_radians().tan(), 0.0, 1.0, 0.0, 0.0])
    }

    /// Returns `true` if every matrix entry is finite.
    #[inline]
    pub fn is_finite(self) -> bool {
        self.0.iter().all(|v| v.is_finite())
    }

    /// Composes `self * rhs` (applies `rhs` first, then `self`).
    #[inline]
    pub fn multiply(self, rhs: Self) -> Self {
        let [a1, b1, c1, d1, e1, f1] = self.0;
        let [a2, b2, c2, d2, e2, f2] = rhs.0;
        Self([
            a1 * a2 + c1 * b2,
            b1 * a2 + d1 * b2,
            a1 * c2 + c1 * d2,
            b1 * c2 + d1 * d2,
            a1 * e2 + c1 * f2 + e1,
            b1 * e2 + d1 * f2 + f1,
        ])
    }

    /// Maps point `(x, y)` through this affine transform.
    #[inline]
    pub fn apply(self, x: f64, y: f64) -> (f64, f64) {
        let [a, b, c, d, e, f] = self.0;
        (a * x + c * y + e, b * x + d * y + f)
    }

    /// Computes the inverse transform, or `None` if singular or non-finite.
    pub fn invert(self) -> Option<Self> {
        if !self.is_finite() {
            return None;
        }
        let [a, b, c, d, e, f] = self.0;
        let det = a * d - b * c;
        if !det.is_finite() || det.abs() < 1e-18 {
            return None;
        }
        let inv = 1.0 / det;
        let out = Self([
            d * inv,
            -b * inv,
            -c * inv,
            a * inv,
            (c * f - d * e) * inv,
            (b * e - a * f) * inv,
        ]);
        out.is_finite().then_some(out)
    }

    /// Upper bound on linear scale factor (maximum column vector length).
    #[inline]
    pub fn max_scale(self) -> f64 {
        let [a, b, c, d, _, _] = self.0;
        let sx = a.hypot(b);
        let sy = c.hypot(d);
        sx.max(sy)
    }

    /// Parses an SVG `transform="..."` attribute string.
    ///
    /// Supports `matrix`, `translate`, `scale`, `rotate`, `skewX`, `skewY`
    /// (plus CSS `none` and optional `px`/`deg`/`rad`/`grad`/`turn` units).
    /// Returns `None` on malformed syntax or non-finite values.
    pub fn parse(input: &str) -> Option<Self> {
        let mut cursor = TransformCursor::new(input);
        cursor.skip_ws();
        if cursor.is_eof() {
            return Some(Self::IDENTITY);
        }
        if cursor.rest().trim().eq_ignore_ascii_case("none") {
            return Some(Self::IDENTITY);
        }

        let mut acc = Self::IDENTITY;
        let mut count = 0usize;
        const MAX_TRANSFORMS: usize = 1024;

        while !cursor.is_eof() {
            if count >= MAX_TRANSFORMS {
                return None;
            }
            count += 1;

            let name = cursor.read_ident()?;
            cursor.skip_ws();
            if !cursor.consume_byte(b'(') {
                return None;
            }

            let t = match name {
                "matrix" => {
                    let args = cursor.read_number_args(6, 6, UnitKind::None)?;
                    Self([args[0], args[1], args[2], args[3], args[4], args[5]])
                }
                "translate" => {
                    let args = cursor.read_number_args(1, 2, UnitKind::Length)?;
                    let ty = args.get(1).copied().unwrap_or(0.0);
                    Self::translate(args[0], ty)
                }
                "translateX" => {
                    let args = cursor.read_number_args(1, 1, UnitKind::Length)?;
                    Self::translate(args[0], 0.0)
                }
                "translateY" => {
                    let args = cursor.read_number_args(1, 1, UnitKind::Length)?;
                    Self::translate(0.0, args[0])
                }
                "scale" => {
                    let args = cursor.read_number_args(1, 2, UnitKind::None)?;
                    let sy = args.get(1).copied().unwrap_or(args[0]);
                    Self::scale(args[0], sy)
                }
                "scaleX" => {
                    let args = cursor.read_number_args(1, 1, UnitKind::None)?;
                    Self::scale(args[0], 1.0)
                }
                "scaleY" => {
                    let args = cursor.read_number_args(1, 1, UnitKind::None)?;
                    Self::scale(1.0, args[0])
                }
                "rotate" => {
                    let args = cursor.read_rotate_args()?;
                    match args.len() {
                        1 => Self::rotate(args[0]),
                        3 => Self::rotate_around(args[0], args[1], args[2]),
                        _ => return None,
                    }
                }
                "skewX" => {
                    let args = cursor.read_number_args(1, 1, UnitKind::Angle)?;
                    Self::skew_x(args[0])
                }
                "skewY" => {
                    let args = cursor.read_number_args(1, 1, UnitKind::Angle)?;
                    Self::skew_y(args[0])
                }
                _ => return None,
            };

            if !t.is_finite() {
                return None;
            }
            acc = acc.multiply(t);
            if !acc.is_finite() {
                return None;
            }

            cursor.skip_ws();
            if cursor.consume_byte(b',') {
                cursor.skip_ws();
                if cursor.is_eof() {
                    return None;
                }
            }
        }

        Some(acc)
    }
}

#[derive(Clone, Copy)]
enum UnitKind {
    None,
    Length,
    Angle,
}

struct TransformCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> TransformCursor<'a> {
    fn new(s: &'a str) -> Self {
        Self {
            bytes: s.as_bytes(),
            pos: 0,
        }
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn rest(&self) -> &'a str {
        std::str::from_utf8(&self.bytes[self.pos..]).unwrap_or("")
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

    fn consume_byte(&mut self, expected: u8) -> bool {
        if self.bytes.get(self.pos) == Some(&expected) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn read_ident(&mut self) -> Option<&'a str> {
        let start = self.pos;
        while let Some(&b) = self.bytes.get(self.pos) {
            if b.is_ascii_alphabetic() {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            return None;
        }
        std::str::from_utf8(&self.bytes[start..self.pos]).ok()
    }

    fn read_number_raw(&mut self) -> Option<f64> {
        let start = self.pos;
        if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
            self.pos += 1;
        }
        let mut has_digits = false;
        while self
            .bytes
            .get(self.pos)
            .is_some_and(u8::is_ascii_digit)
        {
            has_digits = true;
            self.pos += 1;
        }
        if self.bytes.get(self.pos) == Some(&b'.') {
            self.pos += 1;
            while self
                .bytes
                .get(self.pos)
                .is_some_and(u8::is_ascii_digit)
            {
                has_digits = true;
                self.pos += 1;
            }
        }
        if !has_digits {
            self.pos = start;
            return None;
        }
        if matches!(self.bytes.get(self.pos), Some(b'e' | b'E')) {
            let exp_start = self.pos;
            self.pos += 1;
            if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let mut exp_digits = false;
            while self
                .bytes
                .get(self.pos)
                .is_some_and(u8::is_ascii_digit)
            {
                exp_digits = true;
                self.pos += 1;
            }
            if !exp_digits {
                self.pos = exp_start;
            }
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos]).ok()?;
        let v: f64 = s.parse().ok()?;
        v.is_finite().then_some(v)
    }

    fn read_number_with_unit(&mut self, unit_kind: UnitKind) -> Option<f64> {
        let v = self.read_number_raw()?;
        let unit_start = self.pos;
        while self
            .bytes
            .get(self.pos)
            .is_some_and(u8::is_ascii_alphabetic)
        {
            self.pos += 1;
        }
        if self.pos == unit_start {
            return Some(v);
        }
        let unit = std::str::from_utf8(&self.bytes[unit_start..self.pos]).ok()?;
        let converted = match unit_kind {
            UnitKind::None => return None,
            UnitKind::Length => match unit.to_ascii_lowercase().as_str() {
                "px" => v,
                "pt" => v * (96.0 / 72.0),
                "pc" => v * 16.0,
                "in" => v * 96.0,
                "cm" => v * (96.0 / 2.54),
                "mm" => v * (96.0 / 25.4),
                "em" | "rem" => v * 16.0,
                _ => return None,
            },
            UnitKind::Angle => match unit.to_ascii_lowercase().as_str() {
                "deg" => v,
                "rad" => v.to_degrees(),
                "grad" => v * 0.9,
                "turn" => v * 360.0,
                _ => return None,
            },
        };
        converted.is_finite().then_some(converted)
    }

    fn read_number_args(
        &mut self,
        min: usize,
        max: usize,
        unit_kind: UnitKind,
    ) -> Option<Vec<f64>> {
        let mut out = Vec::with_capacity(max);
        self.skip_ws();
        let mut prev_ws = false;
        while !self.is_eof() && self.bytes.get(self.pos) != Some(&b')') {
            if out.len() >= max {
                return None;
            }
            if !out.is_empty() {
                let had_ws = prev_ws || self.skip_ws_flag();
                let had_comma = self.consume_byte(b',');
                if had_comma {
                    self.skip_ws();
                } else if !had_ws && !matches!(self.bytes.get(self.pos), Some(b'+' | b'-' | b'.'))
                {
                    return None;
                }
            }
            let val = self.read_number_with_unit(unit_kind)?;
            out.push(val);
            prev_ws = self.skip_ws_flag();
        }
        if !self.consume_byte(b')') || out.len() < min {
            return None;
        }
        Some(out)
    }

    fn read_rotate_args(&mut self) -> Option<Vec<f64>> {
        let mut out = Vec::with_capacity(3);
        self.skip_ws();
        let mut prev_ws = false;
        while !self.is_eof() && self.bytes.get(self.pos) != Some(&b')') {
            if out.len() >= 3 {
                return None;
            }
            if !out.is_empty() {
                let had_ws = prev_ws || self.skip_ws_flag();
                let had_comma = self.consume_byte(b',');
                if had_comma {
                    self.skip_ws();
                } else if !had_ws && !matches!(self.bytes.get(self.pos), Some(b'+' | b'-' | b'.'))
                {
                    return None;
                }
            }
            let kind = if out.is_empty() {
                UnitKind::Angle
            } else {
                UnitKind::Length
            };
            let val = self.read_number_with_unit(kind)?;
            out.push(val);
            prev_ws = self.skip_ws_flag();
        }
        if !self.consume_byte(b')') || (out.len() != 1 && out.len() != 3) {
            return None;
        }
        Some(out)
    }

    fn skip_ws_flag(&mut self) -> bool {
        let start = self.pos;
        self.skip_ws();
        self.pos > start
    }
}

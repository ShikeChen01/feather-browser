//! Easing functions (CSS Easing 1 and 2): `linear`, the cubic Bézier
//! keywords and `cubic-bezier()`, `steps()` and `linear()` with stops.
//! Parsing, evaluation and serialization.

use std::sync::Arc;

use feather_css::{ComponentValue, Token};

use crate::parse::{Cur, number};
use crate::values::HashBits;

/// Where the jumps of `steps()` are.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum StepPosition {
    JumpStart,
    JumpEnd,
    JumpNone,
    JumpBoth,
    /// `start`: the same as `jump-start`, kept for serialization.
    Start,
    /// `end`: the same as `jump-end`.
    End,
}

impl StepPosition {
    fn as_css(self) -> &'static str {
        match self {
            StepPosition::JumpStart => "jump-start",
            StepPosition::JumpEnd => "jump-end",
            StepPosition::JumpNone => "jump-none",
            StepPosition::JumpBoth => "jump-both",
            StepPosition::Start => "start",
            StepPosition::End => "end",
        }
    }
}

/// A computed `<easing-function>`.
#[derive(Clone, PartialEq, Debug)]
pub enum Easing {
    Linear,
    Ease,
    EaseIn,
    EaseOut,
    EaseInOut,
    /// `cubic-bezier(x1, y1, x2, y2)`; `x1` and `x2` are in [0, 1].
    CubicBezier(f32, f32, f32, f32),
    /// `steps(n, position)`; `step-start` is `steps(1, start)` and
    /// `step-end` `steps(1, end)`.
    Steps(u32, StepPosition),
    /// `linear()` with its stops: (output, input), inputs filled in and
    /// never decreasing.
    Points(Arc<[(f32, f32)]>),
}

impl HashBits for Easing {
    fn hash_bits<H: std::hash::Hasher>(&self, state: &mut H) {
        match self {
            Easing::Linear => state.write_u8(0),
            Easing::Ease => state.write_u8(1),
            Easing::EaseIn => state.write_u8(2),
            Easing::EaseOut => state.write_u8(3),
            Easing::EaseInOut => state.write_u8(4),
            Easing::CubicBezier(a, b, c, d) => {
                state.write_u8(5);
                for value in [a, b, c, d] {
                    value.hash_bits(state);
                }
            }
            Easing::Steps(count, position) => {
                state.write_u8(6);
                state.write_u32(*count);
                std::hash::Hash::hash(position, state);
            }
            Easing::Points(points) => {
                state.write_u8(7);
                state.write_usize(points.len());
                for (output, input) in points.iter() {
                    output.hash_bits(state);
                    input.hash_bits(state);
                }
            }
        }
    }
}

/// At most this many stops in `linear()`.
const MAX_POINTS: usize = 1024;

impl Easing {
    /// The output progress for an input progress `x`. `before` is the
    /// "before flag" of CSS Easing 1 section 2.3, which only steps use.
    pub fn apply(&self, x: f64, before: bool) -> f64 {
        if !x.is_finite() {
            return if x > 0.0 { 1.0 } else { 0.0 };
        }
        match self {
            Easing::Linear => x,
            Easing::Ease => bezier(0.25, 0.1, 0.25, 1.0, x),
            Easing::EaseIn => bezier(0.42, 0.0, 1.0, 1.0, x),
            Easing::EaseOut => bezier(0.0, 0.0, 0.58, 1.0, x),
            Easing::EaseInOut => bezier(0.42, 0.0, 0.58, 1.0, x),
            Easing::CubicBezier(x1, y1, x2, y2) => bezier(
                f64::from(*x1),
                f64::from(*y1),
                f64::from(*x2),
                f64::from(*y2),
                x,
            ),
            Easing::Steps(count, position) => steps(*count, *position, x, before),
            Easing::Points(points) => linear_points(points, x),
        }
    }

    /// True for `linear` (and `linear()` through (0, 0) and (1, 1) only).
    pub fn is_linear(&self) -> bool {
        matches!(self, Easing::Linear)
    }

    /// The computed value as CSS text.
    pub fn to_css(&self, out: &mut String) {
        match self {
            Easing::Linear => out.push_str("linear"),
            Easing::Ease => out.push_str("ease"),
            Easing::EaseIn => out.push_str("ease-in"),
            Easing::EaseOut => out.push_str("ease-out"),
            Easing::EaseInOut => out.push_str("ease-in-out"),
            Easing::CubicBezier(a, b, c, d) => {
                out.push_str("cubic-bezier(");
                for (index, value) in [a, b, c, d].into_iter().enumerate() {
                    if index > 0 {
                        out.push_str(", ");
                    }
                    push_number(out, f64::from(*value));
                }
                out.push(')');
            }
            Easing::Steps(count, position) => {
                out.push_str("steps(");
                out.push_str(&count.to_string());
                // `end` and `jump-end` are the default and are left out.
                if !matches!(position, StepPosition::End | StepPosition::JumpEnd) {
                    out.push_str(", ");
                    out.push_str(position.as_css());
                }
                out.push(')');
            }
            Easing::Points(points) => {
                out.push_str("linear(");
                for (index, (output, input)) in points.iter().enumerate() {
                    if index > 0 {
                        out.push_str(", ");
                    }
                    push_number(out, f64::from(*output));
                    out.push(' ');
                    push_number(out, f64::from(*input) * 100.0);
                    out.push('%');
                }
                out.push(')');
            }
        }
    }
}

/// A number as CSS serializes it: at most six decimals, no trailing
/// zeros, no exponent.
pub(crate) fn push_number(out: &mut String, value: f64) {
    if !value.is_finite() {
        out.push_str(if value.is_nan() {
            "NaN"
        } else if value > 0.0 {
            "infinity"
        } else {
            "-infinity"
        });
        return;
    }
    let rounded = (value * 1e6).round() / 1e6;
    let rounded = if rounded == 0.0 { 0.0 } else { rounded };
    if rounded.fract() == 0.0 && rounded.abs() < 1e15 {
        out.push_str(&format!("{}", rounded as i64));
        return;
    }
    let text = format!("{rounded:.6}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    out.push_str(text);
}

/// The y of the cubic Bézier curve from (0, 0) through control points
/// (x1, y1) and (x2, y2) to (1, 1) at the point whose x is `x`. Outside
/// [0, 1] the curve goes on along its tangent at the end (CSS Easing 1,
/// section 3.1).
fn bezier(x1: f64, y1: f64, x2: f64, y2: f64, x: f64) -> f64 {
    if x <= 0.0 {
        let slope = if x1 > 0.0 {
            y1 / x1
        } else if y1 == 0.0 && x2 > 0.0 {
            y2 / x2
        } else {
            0.0
        };
        return slope * x;
    }
    if x >= 1.0 {
        let slope = if x2 < 1.0 {
            (y2 - 1.0) / (x2 - 1.0)
        } else if y2 == 1.0 && x1 < 1.0 {
            (y1 - 1.0) / (x1 - 1.0)
        } else {
            0.0
        };
        return 1.0 + slope * (x - 1.0);
    }
    let curve = |t: f64, p1: f64, p2: f64| {
        let u = 1.0 - t;
        3.0 * u * u * t * p1 + 3.0 * u * t * t * p2 + t * t * t
    };
    let slope = |t: f64, p1: f64, p2: f64| {
        let u = 1.0 - t;
        3.0 * u * u * p1 + 6.0 * u * t * (p2 - p1) + 3.0 * t * t * (1.0 - p2)
    };
    // Newton's method from x itself, then bisection if it does not settle.
    let mut t = x;
    for _ in 0..8 {
        let error = curve(t, x1, x2) - x;
        if error.abs() < 1e-9 {
            return curve(t, y1, y2);
        }
        let d = slope(t, x1, x2);
        if d.abs() < 1e-9 {
            break;
        }
        t -= error / d;
        if !(0.0..=1.0).contains(&t) {
            break;
        }
    }
    let (mut low, mut high) = (0.0f64, 1.0f64);
    t = x;
    for _ in 0..60 {
        let value = curve(t, x1, x2);
        if (value - x).abs() < 1e-10 {
            break;
        }
        if value < x {
            low = t;
        } else {
            high = t;
        }
        t = (low + high) / 2.0;
    }
    curve(t, y1, y2)
}

/// CSS Easing 1, section 3.2.1.
fn steps(count: u32, position: StepPosition, x: f64, before: bool) -> f64 {
    let steps = f64::from(count.max(1));
    let mut step = (x * steps).floor();
    if matches!(
        position,
        StepPosition::JumpStart | StepPosition::Start | StepPosition::JumpBoth
    ) {
        step += 1.0;
    }
    if before && (x * steps).fract() == 0.0 {
        step -= 1.0;
    }
    if x >= 0.0 && step < 0.0 {
        step = 0.0;
    }
    let jumps = match position {
        StepPosition::JumpBoth => steps + 1.0,
        StepPosition::JumpNone => (steps - 1.0).max(1.0),
        _ => steps,
    };
    if x <= 1.0 && step > jumps {
        step = jumps;
    }
    step / jumps
}

/// CSS Easing 2, section 2.1.2: the piecewise linear function through the
/// points, extended along its first and last segments.
fn linear_points(points: &[(f32, f32)], x: f64) -> f64 {
    let point = |index: usize| {
        let (output, input) = points[index];
        (f64::from(input), f64::from(output))
    };
    match points.len() {
        0 => return x,
        1 => return point(0).1,
        _ => {}
    }
    let last = points.len() - 1;
    // The segment: the last point whose input is at most x, and the next;
    // before the first point, the first segment.
    let mut start = 0;
    for index in 0..last {
        if point(index).0 <= x {
            start = index;
        }
    }
    if x >= point(last).0 {
        start = last - 1;
        // Several points at the end input: the last one counts.
        if x == point(last).0 {
            return point(last).1;
        }
    }
    let (x0, y0) = point(start);
    let (x1, y1) = point(start + 1);
    if x1 == x0 {
        return y1;
    }
    y0 + (y1 - y0) * (x - x0) / (x1 - x0)
}

/// Parses an `<easing-function>`.
pub(crate) fn parse(c: &mut Cur) -> Option<Easing> {
    let saved = *c;
    if let Some(name) = c.ident() {
        let easing = match name.to_ascii_lowercase().as_str() {
            "linear" => Easing::Linear,
            "ease" => Easing::Ease,
            "ease-in" => Easing::EaseIn,
            "ease-out" => Easing::EaseOut,
            "ease-in-out" => Easing::EaseInOut,
            "step-start" => Easing::Steps(1, StepPosition::Start),
            "step-end" => Easing::Steps(1, StepPosition::End),
            _ => {
                *c = saved;
                return None;
            }
        };
        return Some(easing);
    }
    let (name, mut args) = c.function()?;
    let parsed = match name.to_ascii_lowercase().as_str() {
        "cubic-bezier" => cubic_bezier(&mut args),
        "steps" => steps_function(&mut args),
        "linear" => linear_function(&mut args),
        _ => None,
    };
    match parsed {
        Some(easing) if args.at_end() => Some(easing),
        _ => {
            *c = saved;
            None
        }
    }
}

fn cubic_bezier(args: &mut Cur) -> Option<Easing> {
    let mut values = [0.0f32; 4];
    for (index, slot) in values.iter_mut().enumerate() {
        if index > 0 && !args.comma() {
            return None;
        }
        *slot = number(args)?;
    }
    let [x1, y1, x2, y2] = values;
    if !(0.0..=1.0).contains(&x1) || !(0.0..=1.0).contains(&x2) {
        return None;
    }
    Some(Easing::CubicBezier(x1, y1, x2, y2))
}

fn steps_function(args: &mut Cur) -> Option<Easing> {
    let count = number(args)?;
    if count.fract() != 0.0 {
        return None;
    }
    let position = if args.comma() {
        match args.ident()?.to_ascii_lowercase().as_str() {
            "jump-start" => StepPosition::JumpStart,
            "jump-end" => StepPosition::JumpEnd,
            "jump-none" => StepPosition::JumpNone,
            "jump-both" => StepPosition::JumpBoth,
            "start" => StepPosition::Start,
            "end" => StepPosition::End,
            _ => return None,
        }
    } else {
        StepPosition::End
    };
    let minimum = if position == StepPosition::JumpNone {
        2.0
    } else {
        1.0
    };
    if count < minimum {
        return None;
    }
    Some(Easing::Steps(count.min(u32::MAX as f32) as u32, position))
}

/// `linear( [ <number> && <percentage>{0,2} ]# )`.
fn linear_function(args: &mut Cur) -> Option<Easing> {
    // (output, input if given).
    let mut stops: Vec<(f32, Option<f32>)> = Vec::new();
    loop {
        let mut output = None;
        let mut inputs: Vec<f32> = Vec::new();
        for _ in 0..3 {
            if output.is_none()
                && let Some(value) = number(args)
            {
                output = Some(value);
                continue;
            }
            if inputs.len() < 2
                && let Some(ComponentValue::Token(Token::Percentage(num))) = args.peek()
            {
                let value = args.arena.number(*num).value as f32;
                args.next();
                if !value.is_finite() {
                    return None;
                }
                inputs.push(value / 100.0);
                continue;
            }
            break;
        }
        let output = output?;
        match inputs.as_slice() {
            [] => stops.push((output, None)),
            [one] => stops.push((output, Some(*one))),
            [first, second, ..] => {
                stops.push((output, Some(*first)));
                stops.push((output, Some(*second)));
            }
        }
        if stops.len() > MAX_POINTS {
            return None;
        }
        if !args.comma() {
            break;
        }
    }
    if stops.len() < 2 {
        return None;
    }
    // CSS Easing 2, section 2.1.1: the first input defaults to 0, the
    // last to 1; an input below an earlier one is raised to it; the
    // missing ones are spread evenly between their neighbours.
    let last = stops.len() - 1;
    if stops[0].1.is_none() {
        stops[0].1 = Some(0.0);
    }
    if stops[last].1.is_none() {
        stops[last].1 = Some(1.0);
    }
    let mut largest = f32::NEG_INFINITY;
    for stop in stops.iter_mut() {
        if let Some(input) = stop.1.as_mut() {
            if *input < largest {
                *input = largest;
            }
            largest = *input;
        }
    }
    let mut index = 0;
    while index < stops.len() {
        if stops[index].1.is_some() {
            index += 1;
            continue;
        }
        let start = index - 1;
        let mut end = index;
        while stops[end].1.is_none() {
            end += 1;
        }
        let (from, to) = (stops[start].1.unwrap_or(0.0), stops[end].1.unwrap_or(1.0));
        let gaps = (end - start) as f32;
        for (offset, stop) in stops[start + 1..end].iter_mut().enumerate() {
            stop.1 = Some(from + (to - from) * (offset as f32 + 1.0) / gaps);
        }
        index = end;
    }
    let points: Vec<(f32, f32)> = stops
        .into_iter()
        .map(|(output, input)| (output, input.unwrap_or(0.0)))
        .collect();
    Some(Easing::Points(Arc::from(points)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn cubic_bezier_keywords() {
        assert!(near(Easing::Linear.apply(0.3, false), 0.3));
        assert!(near(Easing::Ease.apply(0.0, false), 0.0));
        assert!(near(Easing::Ease.apply(1.0, false), 1.0));
        // Known value of `ease` at one half (Chrome: 0.8024033877399112).
        assert!(near(Easing::Ease.apply(0.5, false), 0.8024));
        assert!(near(Easing::EaseIn.apply(0.5, false), 0.3153));
        assert!(near(Easing::EaseInOut.apply(0.5, false), 0.5));
        // Outside [0, 1] along the tangent.
        let back = Easing::CubicBezier(0.3, -0.5, 0.7, 1.5);
        assert!(back.apply(-1.0, false) > 0.0);
        // It ends going down, and goes on down.
        assert!(back.apply(2.0, false) < 1.0);
    }

    #[test]
    fn step_positions() {
        let end = Easing::Steps(4, StepPosition::End);
        assert_eq!(end.apply(0.0, false), 0.0);
        assert_eq!(end.apply(0.3, false), 0.25);
        assert_eq!(end.apply(1.0, false), 1.0);
        let start = Easing::Steps(4, StepPosition::Start);
        assert_eq!(start.apply(0.0, false), 0.25);
        assert_eq!(start.apply(0.0, true), 0.0);
        let both = Easing::Steps(3, StepPosition::JumpBoth);
        assert_eq!(both.apply(0.0, false), 0.25);
        assert_eq!(both.apply(0.99, false), 0.75);
        let none = Easing::Steps(3, StepPosition::JumpNone);
        assert_eq!(none.apply(0.0, false), 0.0);
        assert_eq!(none.apply(0.5, false), 0.5);
        assert_eq!(none.apply(1.0, false), 1.0);
    }

    #[test]
    fn linear_stops() {
        let points = Easing::Points(Arc::from(vec![(0.0, 0.0), (1.0, 0.5), (0.0, 1.0)]));
        assert!(near(points.apply(0.25, false), 0.5));
        assert!(near(points.apply(0.5, false), 1.0));
        assert!(near(points.apply(0.75, false), 0.5));
        // Extended along the first and last segments.
        assert!(near(points.apply(-0.25, false), -0.5));
        assert!(near(points.apply(1.25, false), -0.5));
    }

    #[test]
    fn numbers_serialize_short() {
        let mut out = String::new();
        push_number(&mut out, 0.1 + 0.2);
        out.push(' ');
        push_number(&mut out, 3.0);
        out.push(' ');
        push_number(&mut out, -0.5);
        assert_eq!(out, "0.3 3 -0.5");
    }
}

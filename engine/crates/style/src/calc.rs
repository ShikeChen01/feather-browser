//! Lengths as specified (with their units) and the math functions
//! `calc()`, `min()`, `max()` and `clamp()` (CSS Values 4, sections 6 and
//! 10), and their conversion to computed values.

use std::sync::Arc;

use feather_css::{BlockKind, ComponentValue, CssArena, Token};

use crate::values::{CalcNode, LengthPercentage, clean};

/// Nesting deeper than this makes a math function invalid.
pub(crate) const MAX_DEPTH: usize = 32;

/// More factors than this in one product make a math function invalid.
const MAX_FACTORS: usize = 16;

/// The units that cannot be converted to pixels when parsing. Absolute
/// units are converted on the spot and appear as `Px`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Unit {
    Px,
    Em,
    Rem,
    Ex,
    Ch,
    Lh,
    Vw,
    Vh,
    Vmin,
    Vmax,
}

/// A unit name to a unit and the factor to multiply the number by.
pub(crate) fn parse_unit(name: &str) -> Option<(Unit, f32)> {
    let mut buffer = [0u8; 8];
    let lower = lowercase(name, &mut buffer)?;
    Some(match lower {
        "px" => (Unit::Px, 1.0),
        "em" => (Unit::Em, 1.0),
        "rem" => (Unit::Rem, 1.0),
        "ex" => (Unit::Ex, 1.0),
        "ch" => (Unit::Ch, 1.0),
        "lh" => (Unit::Lh, 1.0),
        // 1in = 96px = 2.54cm = 25.4mm = 101.6Q = 72pt = 6pc.
        "pt" => (Unit::Px, 96.0 / 72.0),
        "pc" => (Unit::Px, 16.0),
        "in" => (Unit::Px, 96.0),
        "cm" => (Unit::Px, 96.0 / 2.54),
        "mm" => (Unit::Px, 96.0 / 25.4),
        "q" => (Unit::Px, 96.0 / 101.6),
        // The small, large and dynamic viewports are all the one viewport
        // here; the inline axis is horizontal.
        "vw" | "svw" | "lvw" | "dvw" | "vi" | "svi" | "lvi" | "dvi" => (Unit::Vw, 1.0),
        "vh" | "svh" | "lvh" | "dvh" | "vb" | "svb" | "lvb" | "dvb" => (Unit::Vh, 1.0),
        "vmin" | "svmin" | "lvmin" | "dvmin" => (Unit::Vmin, 1.0),
        "vmax" | "svmax" | "lvmax" | "dvmax" => (Unit::Vmax, 1.0),
        _ => return None,
    })
}

/// ASCII-lowercases a short name into `buffer`. `None` if it does not fit
/// or is not ASCII.
pub(crate) fn lowercase<'a>(name: &str, buffer: &'a mut [u8]) -> Option<&'a str> {
    let bytes = name.as_bytes();
    let target = buffer.get_mut(..bytes.len())?;
    for (out, byte) in target.iter_mut().zip(bytes) {
        if !byte.is_ascii() {
            return None;
        }
        *out = byte.to_ascii_lowercase();
    }
    std::str::from_utf8(target).ok()
}

/// What a length is measured against when it is computed.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LengthContext {
    /// The font size `em` refers to: the element's own, or for the
    /// `font-size` property the parent's.
    pub font_size: f32,
    pub root_font_size: f32,
    /// The used line height `lh` refers to.
    pub line_height: f32,
    pub viewport_width: f32,
    pub viewport_height: f32,
    /// The effective zoom (CSS Viewport 1): every length comes out
    /// multiplied by it. The font sizes and line height above are the
    /// unzoomed ones, so that `em` is not zoomed twice.
    pub zoom: f32,
}

impl LengthContext {
    /// A context in which only percentages and numbers mean anything.
    pub(crate) const NONE: LengthContext = LengthContext {
        font_size: 0.0,
        root_font_size: 0.0,
        line_height: 0.0,
        viewport_width: 0.0,
        viewport_height: 0.0,
        zoom: 1.0,
    };

    pub(crate) fn to_px(self, value: f32, unit: Unit) -> f32 {
        let factor = match unit {
            Unit::Px => 1.0,
            Unit::Em => self.font_size,
            Unit::Rem => self.root_font_size,
            // Without font metrics: half an em, the fallback CSS Values
            // gives for both.
            Unit::Ex | Unit::Ch => self.font_size * 0.5,
            Unit::Lh => self.line_height,
            Unit::Vw => self.viewport_width / 100.0,
            Unit::Vh => self.viewport_height / 100.0,
            Unit::Vmin => self.viewport_width.min(self.viewport_height) / 100.0,
            Unit::Vmax => self.viewport_width.max(self.viewport_height) / 100.0,
        };
        clean(value * factor * self.zoom)
    }
}

/// A `<length-percentage>` as specified.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum SpecLen {
    /// An absolute length, already in pixels.
    Px(f32),
    /// A font- or viewport-relative length.
    Relative(f32, Unit),
    Percent(f32),
    Calc(Arc<SpecCalc>),
}

impl SpecLen {
    pub(crate) const ZERO: SpecLen = SpecLen::Px(0.0);

    /// The computed value. A percentage stays a percentage.
    pub(crate) fn compute(&self, context: &LengthContext) -> LengthPercentage {
        match self {
            SpecLen::Px(px) => LengthPercentage::Px(clean(*px * context.zoom)),
            SpecLen::Relative(value, unit) => LengthPercentage::Px(context.to_px(*value, *unit)),
            SpecLen::Percent(percent) => LengthPercentage::Percent(clean(*percent)),
            SpecLen::Calc(calc) => match calc.compute(context) {
                Value::Number(_) => LengthPercentage::ZERO,
                Value::Node(CalcNode::Px(px)) => LengthPercentage::Px(clean(px)),
                Value::Node(CalcNode::Percent(percent)) => {
                    LengthPercentage::Percent(clean(percent))
                }
                Value::Node(node) => LengthPercentage::Calc(Arc::new(node)),
            },
        }
    }

    /// The computed value in pixels, with a percentage taken of `basis`.
    pub(crate) fn compute_px(&self, context: &LengthContext, basis: f32) -> f32 {
        clean(self.compute(context).resolve(basis))
    }

    /// True if the length is in `ex` or `ch`, or is a math function with
    /// such a length in it: its size depends on the font, not only on the
    /// font size.
    pub(crate) fn uses_font_metrics(&self) -> bool {
        match self {
            SpecLen::Relative(_, unit) => matches!(unit, Unit::Ex | Unit::Ch),
            SpecLen::Calc(calc) => calc.uses_font_metrics(),
            _ => false,
        }
    }

    /// The same length with every `ex` and `ch` in it turned into pixels:
    /// `ex` and `ch` are the size of one of each.
    pub(crate) fn with_font_metrics(&self, ex: f32, ch: f32) -> SpecLen {
        match self {
            SpecLen::Relative(value, Unit::Ex) => SpecLen::Px(clean(value * ex)),
            SpecLen::Relative(value, Unit::Ch) => SpecLen::Px(clean(value * ch)),
            SpecLen::Calc(calc) if calc.uses_font_metrics() => {
                SpecLen::Calc(Arc::new(calc.with_font_metrics(ex, ch)))
            }
            other => other.clone(),
        }
    }

    /// True for a plain value below zero (a math function is never
    /// "negative" when parsed; its result is clamped when used).
    pub(crate) fn is_negative(&self) -> bool {
        match self {
            SpecLen::Px(value) | SpecLen::Relative(value, _) | SpecLen::Percent(value) => {
                *value < 0.0
            }
            SpecLen::Calc(_) => false,
        }
    }
}

/// Clamps a computed length at zero, for properties that do not allow
/// negative values. A percentage or mixed expression is left for layout.
pub(crate) fn non_negative(value: LengthPercentage) -> LengthPercentage {
    match value {
        LengthPercentage::Px(px) => LengthPercentage::Px(px.max(0.0)),
        LengthPercentage::Percent(percent) => LengthPercentage::Percent(percent.max(0.0)),
        other => other,
    }
}

/// A math function's expression tree, as specified.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum SpecCalc {
    Number(f32),
    Length(f32, Unit),
    Percent(f32),
    Sum(Vec<SpecCalc>),
    Negate(Box<SpecCalc>),
    Product(Box<SpecCalc>, Box<SpecCalc>),
    Quotient(Box<SpecCalc>, Box<SpecCalc>),
    Min(Vec<SpecCalc>),
    Max(Vec<SpecCalc>),
    Clamp(Box<[SpecCalc; 3]>),
}

/// The type of a math expression (CSS Values 4, section 10.2), restricted
/// to what is supported: numbers, lengths and percentages.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CalcType {
    Number,
    Length,
    Percent,
    /// A length and a percentage added together.
    LengthPercent,
}

impl CalcType {
    fn add(self, other: CalcType) -> Option<CalcType> {
        use CalcType::*;
        Some(match (self, other) {
            (Number, Number) => Number,
            (Number, _) | (_, Number) => return None,
            (Length, Length) => Length,
            (Percent, Percent) => Percent,
            _ => LengthPercent,
        })
    }
}

enum Value {
    Number(f32),
    Node(CalcNode),
}

impl SpecCalc {
    fn compute(&self, context: &LengthContext) -> Value {
        match self {
            SpecCalc::Number(number) => Value::Number(*number),
            SpecCalc::Length(value, unit) => {
                Value::Node(CalcNode::Px(context.to_px(*value, *unit)))
            }
            SpecCalc::Percent(percent) => Value::Node(CalcNode::Percent(*percent)),
            SpecCalc::Sum(terms) => {
                let mut number = 0.0;
                let mut all_numbers = true;
                let (mut px, mut percent) = (0.0f32, 0.0f32);
                let mut others = Vec::new();
                for term in terms {
                    match term.compute(context) {
                        Value::Number(n) => number += n,
                        Value::Node(node) => {
                            all_numbers = false;
                            match node {
                                CalcNode::Px(v) => px += v,
                                CalcNode::Percent(v) => percent += v,
                                other => others.push(other),
                            }
                        }
                    }
                }
                if all_numbers {
                    return Value::Number(number);
                }
                if others.is_empty() {
                    if percent == 0.0 {
                        return Value::Node(CalcNode::Px(px));
                    }
                    if px == 0.0 {
                        return Value::Node(CalcNode::Percent(percent));
                    }
                }
                if px != 0.0 {
                    others.push(CalcNode::Px(px));
                }
                if percent != 0.0 {
                    others.push(CalcNode::Percent(percent));
                }
                Value::Node(CalcNode::Sum(others.into_boxed_slice()))
            }
            SpecCalc::Negate(inner) => scale(inner.compute(context), -1.0),
            SpecCalc::Product(left, right) => {
                match (left.compute(context), right.compute(context)) {
                    (Value::Number(a), Value::Number(b)) => Value::Number(a * b),
                    (Value::Number(factor), node) | (node, Value::Number(factor)) => {
                        scale(node, factor)
                    }
                    // The parser's type check rules this out.
                    (node, _) => node,
                }
            }
            SpecCalc::Quotient(left, right) => {
                let divisor = match right.compute(context) {
                    Value::Number(number) => number,
                    Value::Node(_) => 1.0,
                };
                // Division by zero gives infinity, which `clean` turns
                // into the largest length.
                scale(left.compute(context), 1.0 / divisor)
            }
            SpecCalc::Min(items) => extreme(items, context, true),
            SpecCalc::Max(items) => extreme(items, context, false),
            SpecCalc::Clamp(parts) => {
                let [min, value, max] = &**parts;
                match (
                    min.compute(context),
                    value.compute(context),
                    max.compute(context),
                ) {
                    (Value::Number(a), Value::Number(b), Value::Number(c)) => {
                        Value::Number(a.max(b.min(c)))
                    }
                    (
                        Value::Node(CalcNode::Px(a)),
                        Value::Node(CalcNode::Px(b)),
                        Value::Node(CalcNode::Px(c)),
                    ) => Value::Node(CalcNode::Px(a.max(b.min(c)))),
                    (a, b, c) => Value::Node(CalcNode::Clamp(Box::new([
                        into_node(a),
                        into_node(b),
                        into_node(c),
                    ]))),
                }
            }
        }
    }

    // The trees are at most `MAX_DEPTH` levels of functions deep with at
    // most `MAX_FACTORS` factors a level, so the recursion of the two
    // functions below is bounded like that of `compute`.

    fn uses_font_metrics(&self) -> bool {
        match self {
            SpecCalc::Length(_, unit) => matches!(unit, Unit::Ex | Unit::Ch),
            SpecCalc::Number(_) | SpecCalc::Percent(_) => false,
            SpecCalc::Sum(items) | SpecCalc::Min(items) | SpecCalc::Max(items) => {
                items.iter().any(SpecCalc::uses_font_metrics)
            }
            SpecCalc::Negate(inner) => inner.uses_font_metrics(),
            SpecCalc::Product(left, right) | SpecCalc::Quotient(left, right) => {
                left.uses_font_metrics() || right.uses_font_metrics()
            }
            SpecCalc::Clamp(parts) => parts.iter().any(SpecCalc::uses_font_metrics),
        }
    }

    fn with_font_metrics(&self, ex: f32, ch: f32) -> SpecCalc {
        let list = |items: &[SpecCalc]| -> Vec<SpecCalc> {
            items
                .iter()
                .map(|item| item.with_font_metrics(ex, ch))
                .collect()
        };
        let boxed = |item: &SpecCalc| Box::new(item.with_font_metrics(ex, ch));
        match self {
            SpecCalc::Length(value, Unit::Ex) => SpecCalc::Length(clean(value * ex), Unit::Px),
            SpecCalc::Length(value, Unit::Ch) => SpecCalc::Length(clean(value * ch), Unit::Px),
            SpecCalc::Number(_) | SpecCalc::Percent(_) | SpecCalc::Length(..) => self.clone(),
            SpecCalc::Sum(items) => SpecCalc::Sum(list(items)),
            SpecCalc::Min(items) => SpecCalc::Min(list(items)),
            SpecCalc::Max(items) => SpecCalc::Max(list(items)),
            SpecCalc::Negate(inner) => SpecCalc::Negate(boxed(inner)),
            SpecCalc::Product(left, right) => SpecCalc::Product(boxed(left), boxed(right)),
            SpecCalc::Quotient(left, right) => SpecCalc::Quotient(boxed(left), boxed(right)),
            SpecCalc::Clamp(parts) => {
                let [min, value, max] = &**parts;
                SpecCalc::Clamp(Box::new([
                    min.with_font_metrics(ex, ch),
                    value.with_font_metrics(ex, ch),
                    max.with_font_metrics(ex, ch),
                ]))
            }
        }
    }

    /// The value of an expression of type number.
    pub(crate) fn number(&self) -> f32 {
        match self.compute(&LengthContext::NONE) {
            Value::Number(number) if number.is_finite() => number,
            Value::Number(number) if number == f32::INFINITY => f32::MAX,
            Value::Number(number) if number == f32::NEG_INFINITY => f32::MIN,
            _ => 0.0,
        }
    }
}

fn into_node(value: Value) -> CalcNode {
    match value {
        Value::Node(node) => node,
        Value::Number(number) => CalcNode::Px(number),
    }
}

fn scale(value: Value, factor: f32) -> Value {
    match value {
        Value::Number(number) => Value::Number(number * factor),
        Value::Node(CalcNode::Px(px)) => Value::Node(CalcNode::Px(px * factor)),
        Value::Node(CalcNode::Percent(percent)) => Value::Node(CalcNode::Percent(percent * factor)),
        Value::Node(node) => Value::Node(CalcNode::Scale(factor, Box::new(node))),
    }
}

fn extreme(items: &[SpecCalc], context: &LengthContext, minimum: bool) -> Value {
    let pick = |a: f32, b: f32| if minimum { a.min(b) } else { a.max(b) };
    let mut numbers: Option<f32> = None;
    let mut pixels: Option<f32> = None;
    let mut nodes = Vec::new();
    for item in items {
        match item.compute(context) {
            Value::Number(n) => numbers = Some(numbers.map_or(n, |m| pick(m, n))),
            Value::Node(CalcNode::Px(px)) => pixels = Some(pixels.map_or(px, |m| pick(m, px))),
            Value::Node(node) => nodes.push(node),
        }
    }
    if let Some(number) = numbers {
        return Value::Number(number);
    }
    if nodes.is_empty() {
        return Value::Node(CalcNode::Px(pixels.unwrap_or(0.0)));
    }
    if let Some(px) = pixels {
        nodes.push(CalcNode::Px(px));
    }
    if nodes.len() == 1 {
        return Value::Node(nodes.remove(0));
    }
    let nodes = nodes.into_boxed_slice();
    Value::Node(if minimum {
        CalcNode::Min(nodes)
    } else {
        CalcNode::Max(nodes)
    })
}

/// Parses a math function given its name and arguments. Returns the
/// expression and its type.
pub(crate) fn parse_math_function(
    name: &str,
    args: &[ComponentValue],
    arena: &CssArena,
) -> Option<(SpecCalc, CalcType)> {
    parse_function(name, args, arena, 0)
}

fn parse_function(
    name: &str,
    args: &[ComponentValue],
    arena: &CssArena,
    depth: usize,
) -> Option<(SpecCalc, CalcType)> {
    if depth > MAX_DEPTH {
        return None;
    }
    let mut buffer = [0u8; 16];
    match lowercase(name, &mut buffer)? {
        "calc" | "-webkit-calc" => parse_sum(args, arena, depth + 1),
        "min" | "max" => {
            let minimum = name.eq_ignore_ascii_case("min");
            let mut items = Vec::new();
            let mut ty: Option<CalcType> = None;
            for part in split_commas(args) {
                let (item, item_type) = parse_sum(part, arena, depth + 1)?;
                ty = Some(match ty {
                    None => item_type,
                    Some(previous) => previous.add(item_type)?,
                });
                items.push(item);
            }
            let ty = ty?;
            Some((
                if minimum {
                    SpecCalc::Min(items)
                } else {
                    SpecCalc::Max(items)
                },
                ty,
            ))
        }
        "clamp" => {
            let parts = split_commas(args);
            let [min, value, max] = parts.as_slice() else {
                return None;
            };
            let (min, t1) = parse_sum(min, arena, depth + 1)?;
            let (value, t2) = parse_sum(value, arena, depth + 1)?;
            let (max, t3) = parse_sum(max, arena, depth + 1)?;
            let ty = t1.add(t2)?.add(t3)?;
            Some((SpecCalc::Clamp(Box::new([min, value, max])), ty))
        }
        _ => None,
    }
}

fn split_commas(values: &[ComponentValue]) -> Vec<&[ComponentValue]> {
    values
        .split(|value| *value == ComponentValue::Token(Token::Comma))
        .collect()
}

fn is_whitespace(value: Option<&ComponentValue>) -> bool {
    matches!(value, Some(ComponentValue::Token(Token::Whitespace)))
}

/// `<calc-sum> = <calc-product> [ [ '+' | '-' ] <calc-product> ]*`, with
/// white space required on both sides of `+` and `-`.
fn parse_sum(
    values: &[ComponentValue],
    arena: &CssArena,
    depth: usize,
) -> Option<(SpecCalc, CalcType)> {
    if depth > MAX_DEPTH {
        return None;
    }
    let mut position = 0;
    let (first, mut ty) = parse_product(values, &mut position, arena, depth)?;
    let mut terms = vec![first];
    loop {
        let had_space = is_whitespace(values.get(position));
        while is_whitespace(values.get(position)) {
            position += 1;
        }
        let negative = match values.get(position) {
            None => break,
            Some(ComponentValue::Token(Token::Delim('+'))) => false,
            Some(ComponentValue::Token(Token::Delim('-'))) => true,
            Some(_) => return None,
        };
        position += 1;
        if !had_space || !is_whitespace(values.get(position)) {
            return None;
        }
        let (term, term_type) = parse_product(values, &mut position, arena, depth)?;
        ty = ty.add(term_type)?;
        terms.push(if negative {
            SpecCalc::Negate(Box::new(term))
        } else {
            term
        });
    }
    if terms.len() == 1 {
        return terms.pop().map(|term| (term, ty));
    }
    Some((SpecCalc::Sum(terms), ty))
}

/// `<calc-product> = <calc-value> [ [ '*' | '/' ] <calc-value> ]*`.
fn parse_product(
    values: &[ComponentValue],
    position: &mut usize,
    arena: &CssArena,
    depth: usize,
) -> Option<(SpecCalc, CalcType)> {
    let (mut left, mut ty) = parse_value(values, position, arena, depth)?;
    // Each factor nests the tree one level deeper; a bound keeps computing
    // and dropping it off the edge of the stack.
    let mut factors = 1;
    loop {
        factors += 1;
        if factors > MAX_FACTORS {
            return None;
        }
        let mut look = *position;
        while is_whitespace(values.get(look)) {
            look += 1;
        }
        let divide = match values.get(look) {
            Some(ComponentValue::Token(Token::Delim('*'))) => false,
            Some(ComponentValue::Token(Token::Delim('/'))) => true,
            _ => break,
        };
        *position = look + 1;
        let (right, right_type) = parse_value(values, position, arena, depth)?;
        if divide {
            if right_type != CalcType::Number {
                return None;
            }
            left = SpecCalc::Quotient(Box::new(left), Box::new(right));
        } else {
            ty = match (ty, right_type) {
                (CalcType::Number, other) | (other, CalcType::Number) => other,
                _ => return None,
            };
            left = SpecCalc::Product(Box::new(left), Box::new(right));
        }
    }
    Some((left, ty))
}

/// `<calc-value> = <number> | <dimension> | <percentage> | <calc-keyword> | ( <calc-sum> )`,
/// or a nested math function.
fn parse_value(
    values: &[ComponentValue],
    position: &mut usize,
    arena: &CssArena,
    depth: usize,
) -> Option<(SpecCalc, CalcType)> {
    while is_whitespace(values.get(*position)) {
        *position += 1;
    }
    let value = *values.get(*position)?;
    *position += 1;
    match value {
        ComponentValue::Token(Token::Number(number)) => Some((
            SpecCalc::Number(arena.number(number).value as f32),
            CalcType::Number,
        )),
        ComponentValue::Token(Token::Percentage(number)) => Some((
            SpecCalc::Percent(arena.number(number).value as f32),
            CalcType::Percent,
        )),
        ComponentValue::Token(Token::Dimension { num, unit }) => {
            let (unit, factor) = parse_unit(arena.str(unit))?;
            Some((
                SpecCalc::Length(arena.number(num).value as f32 * factor, unit),
                CalcType::Length,
            ))
        }
        ComponentValue::Token(Token::Ident(name)) => {
            let name = arena.str(name);
            let number = if name.eq_ignore_ascii_case("pi") {
                std::f32::consts::PI
            } else if name.eq_ignore_ascii_case("e") {
                std::f32::consts::E
            } else if name.eq_ignore_ascii_case("infinity") {
                f32::INFINITY
            } else if name.eq_ignore_ascii_case("-infinity") {
                f32::NEG_INFINITY
            } else {
                return None;
            };
            Some((SpecCalc::Number(number), CalcType::Number))
        }
        ComponentValue::SimpleBlock {
            kind: BlockKind::Paren,
            body,
        } => parse_sum(arena.values(body), arena, depth + 1),
        ComponentValue::Function { name, args } => {
            parse_function(arena.str(name), arena.values(args), arena, depth + 1)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTEXT: LengthContext = LengthContext {
        font_size: 20.0,
        root_font_size: 16.0,
        line_height: 24.0,
        viewport_width: 1000.0,
        viewport_height: 500.0,
        zoom: 1.0,
    };

    fn parse(text: &str) -> Option<(SpecCalc, CalcType)> {
        let list = feather_css::parse_component_value_list(text);
        let values: Vec<ComponentValue> = list
            .slice()
            .iter()
            .copied()
            .filter(|value| *value != ComponentValue::Token(Token::Whitespace))
            .collect();
        let [ComponentValue::Function { name, args }] = values.as_slice() else {
            return None;
        };
        parse_math_function(list.arena.str(*name), list.arena.values(*args), &list.arena)
    }

    fn length(text: &str) -> LengthPercentage {
        let (calc, ty) = parse(text).unwrap_or_else(|| panic!("{text} did not parse"));
        assert_ne!(ty, CalcType::Number, "{text}");
        SpecLen::Calc(Arc::new(calc)).compute(&CONTEXT)
    }

    #[test]
    fn units() {
        assert_eq!(length("calc(1in)"), LengthPercentage::Px(96.0));
        assert_eq!(length("calc(72pt)"), LengthPercentage::Px(96.0));
        assert_eq!(length("calc(6pc)"), LengthPercentage::Px(96.0));
        assert_eq!(length("calc(2em)"), LengthPercentage::Px(40.0));
        assert_eq!(length("calc(2rem)"), LengthPercentage::Px(32.0));
        assert_eq!(length("calc(10vw)"), LengthPercentage::Px(100.0));
        assert_eq!(length("calc(10vh)"), LengthPercentage::Px(50.0));
        assert_eq!(length("calc(10vmin)"), LengthPercentage::Px(50.0));
        assert_eq!(length("calc(10vmax)"), LengthPercentage::Px(100.0));
        assert_eq!(length("calc(1ex)"), LengthPercentage::Px(10.0));
        let LengthPercentage::Px(cm) = length("calc(2.54cm)") else {
            panic!()
        };
        assert!((cm - 96.0).abs() < 1e-3);
        let LengthPercentage::Px(mm) = length("calc(25.4mm)") else {
            panic!()
        };
        assert!((mm - 96.0).abs() < 1e-3);
        let LengthPercentage::Px(q) = length("calc(101.6Q)") else {
            panic!()
        };
        assert!((q - 96.0).abs() < 1e-3);
    }

    #[test]
    fn arithmetic() {
        assert_eq!(length("calc(10px + 5px)"), LengthPercentage::Px(15.0));
        assert_eq!(length("calc(10px - 5px * 3)"), LengthPercentage::Px(-5.0));
        assert_eq!(length("calc((10px - 5px) * 3)"), LengthPercentage::Px(15.0));
        assert_eq!(length("calc(100px / 4)"), LengthPercentage::Px(25.0));
        assert_eq!(length("calc(2 * 3 * 1em)"), LengthPercentage::Px(120.0));
        assert_eq!(length("calc(50% + 25%)"), LengthPercentage::Percent(75.0));
        assert_eq!(
            length("calc(1px + 2px + 3px + 4px)"),
            LengthPercentage::Px(10.0)
        );
        assert_eq!(
            length("calc(calc(1px + 2px) * 2)"),
            LengthPercentage::Px(6.0)
        );
    }

    #[test]
    fn mixed_percentages_stay_symbolic() {
        let value = length("calc(100% - 20px)");
        assert!(matches!(value, LengthPercentage::Calc(_)));
        assert_eq!(value.resolve(200.0), 180.0);
        let value = length("calc((100% - 2em) / 2)");
        assert_eq!(value.resolve(200.0), 80.0);
        let value = length("min(100%, 600px)");
        assert_eq!(value.resolve(1000.0), 600.0);
        assert_eq!(value.resolve(300.0), 300.0);
        let value = length("max(50%, 10em)");
        assert_eq!(value.resolve(1000.0), 500.0);
        assert_eq!(value.resolve(100.0), 200.0);
        let value = length("clamp(100px, 50%, 300px)");
        assert_eq!(value.resolve(100.0), 100.0);
        assert_eq!(value.resolve(400.0), 200.0);
        assert_eq!(value.resolve(1000.0), 300.0);
    }

    #[test]
    fn functions_without_percentages_fold() {
        assert_eq!(length("min(10px, 1em, 5vw)"), LengthPercentage::Px(10.0));
        assert_eq!(length("max(10px, 1em, 5vw)"), LengthPercentage::Px(50.0));
        assert_eq!(
            length("clamp(1rem, 2.5vw, 2rem)"),
            LengthPercentage::Px(25.0)
        );
        assert_eq!(
            length("clamp(1rem, 10vw, 2rem)"),
            LengthPercentage::Px(32.0)
        );
        // clamp(min, val, max) with min > max: min wins.
        assert_eq!(
            length("clamp(30px, 10px, 20px)"),
            LengthPercentage::Px(30.0)
        );
        assert_eq!(
            length("calc(min(10px, 20px) + max(1px, 2px))"),
            LengthPercentage::Px(12.0)
        );
    }

    #[test]
    fn numbers() {
        let (calc, ty) = parse("calc(1 + 2 * 3)").unwrap();
        assert_eq!(ty, CalcType::Number);
        assert_eq!(calc.number(), 7.0);
        let (calc, ty) = parse("max(1, 2, 3)").unwrap();
        assert_eq!(ty, CalcType::Number);
        assert_eq!(calc.number(), 3.0);
    }

    #[test]
    fn invalid() {
        for text in [
            "calc()",
            "calc(1px +2px)",
            "calc(1px+ 2px)",
            "calc(1px + )",
            "calc(1px * 2px)",
            "calc(1 / 2px)",
            "calc(1px + 2)",
            "calc(2 + 1px)",
            "calc(1px 2px)",
            "calc(1furlong)",
            "min()",
            "clamp(1px, 2px)",
            "clamp(1px, 2, 3px)",
            "calc(1px,)",
        ] {
            assert!(parse(text).is_none(), "{text} should be invalid");
        }
    }

    #[test]
    fn division_by_zero_is_clamped() {
        let value = length("calc(1px / 0)");
        assert_eq!(value, LengthPercentage::Px(crate::values::MAX_LENGTH));
    }

    #[test]
    fn deep_nesting_is_refused() {
        let mut text = String::new();
        for _ in 0..100 {
            text.push_str("calc(");
        }
        text.push_str("1px");
        for _ in 0..100 {
            text.push(')');
        }
        assert!(parse(&text).is_none());
    }
}

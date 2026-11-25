//! CSS Syntax Module Level 3 §6: The `An+B` microsyntax.

use crate::arena::{CssArena, NumId};
use crate::parser::{ComponentValue, parse_component_value_list_with_options};
use crate::tokenizer::Token;

/// Parsed `An+B` expression (e.g., `2n+1`, `odd`, `-n+3`, `4`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AnPlusB {
    /// Step coefficient `A`.
    pub a: i32,
    /// Offset `B`.
    pub b: i32,
}

impl AnPlusB {
    /// Creates a new `An+B` value.
    #[inline]
    pub const fn new(a: i32, b: i32) -> Self {
        Self { a, b }
    }
}

/// Parses a standalone `An+B` string according to CSS Syntax Module Level 3 §6.1.
pub fn parse_an_plus_b(input: &str) -> Option<AnPlusB> {
    let list = parse_component_value_list_with_options(input, false);
    let (anb, rest) = parse_an_plus_b_prefix(list.slice(), &list.arena)?;
    if rest
        .iter()
        .all(|cv| *cv == ComponentValue::Token(Token::Whitespace))
    {
        Some(anb)
    } else {
        None
    }
}

/// Parses an `An+B` expression from the start of a slice of [`ComponentValue`]s,
/// returning `(AnPlusB, remaining_slice)` on success.
///
/// Leading whitespace is skipped; trailing tokens (such as `of <selector-list>`
/// inside `:nth-child()`) are returned unconsumed in `remaining_slice`.
pub fn parse_an_plus_b_prefix<'a>(
    mut input: &'a [ComponentValue],
    arena: &CssArena,
) -> Option<(AnPlusB, &'a [ComponentValue])> {
    input = skip_ws(input);
    let first = *input.first()?;
    let rest = &input[1..];

    match first {
        ComponentValue::Token(Token::Ident(id)) => {
            let s = arena.str(id);
            if s.eq_ignore_ascii_case("odd") {
                return Some((AnPlusB::new(2, 1), rest));
            }
            if s.eq_ignore_ascii_case("even") {
                return Some((AnPlusB::new(2, 0), rest));
            }
            if s.eq_ignore_ascii_case("n") {
                return parse_after_n(1, rest, arena);
            }
            if s.eq_ignore_ascii_case("-n") {
                return parse_after_n(-1, rest, arena);
            }
            if s.eq_ignore_ascii_case("n-") {
                let (b, tail) = parse_signless_int_after_ws(rest, arena)?;
                return Some((AnPlusB::new(1, b.saturating_neg()), tail));
            }
            if s.eq_ignore_ascii_case("-n-") {
                let (b, tail) = parse_signless_int_after_ws(rest, arena)?;
                return Some((AnPlusB::new(-1, b.saturating_neg()), tail));
            }
            if let Some(b) = parse_n_dash_digits(s) {
                return Some((AnPlusB::new(1, b), rest));
            }
            if let Some(b) = parse_minus_n_dash_digits(s) {
                return Some((AnPlusB::new(-1, b), rest));
            }
            None
        }
        ComponentValue::Token(Token::Number(num)) => {
            let b = integer_value(num, arena)?;
            Some((AnPlusB::new(0, b), rest))
        }
        ComponentValue::Token(Token::Dimension { num, unit }) => {
            let a = integer_value(num, arena)?;
            let u = arena.str(unit);
            if u.eq_ignore_ascii_case("n") {
                return parse_after_n(a, rest, arena);
            }
            if u.eq_ignore_ascii_case("n-") {
                let (b, tail) = parse_signless_int_after_ws(rest, arena)?;
                return Some((AnPlusB::new(a, b.saturating_neg()), tail));
            }
            if let Some(b) = parse_n_dash_digits(u) {
                return Some((AnPlusB::new(a, b), rest));
            }
            None
        }
        ComponentValue::Token(Token::Delim('+')) => {
            // Must be immediately followed (NO whitespace) by `n`, `n-`, or `n-<digits>`.
            let ComponentValue::Token(Token::Ident(id)) = *rest.first()? else {
                return None;
            };
            let tail = &rest[1..];
            let s = arena.str(id);
            if s.eq_ignore_ascii_case("n") {
                return parse_after_n(1, tail, arena);
            }
            if s.eq_ignore_ascii_case("n-") {
                let (b, after) = parse_signless_int_after_ws(tail, arena)?;
                return Some((AnPlusB::new(1, b.saturating_neg()), after));
            }
            if let Some(b) = parse_n_dash_digits(s) {
                return Some((AnPlusB::new(1, b), tail));
            }
            None
        }
        _ => None,
    }
}

/// Handles the optional `+ B` / `- B` / `<signed-integer>` tail following `An`, `n`, `+n`, or `-n`.
fn parse_after_n<'a>(
    a: i32,
    input: &'a [ComponentValue],
    arena: &CssArena,
) -> Option<(AnPlusB, &'a [ComponentValue])> {
    let after_ws = skip_ws(input);
    match after_ws.first() {
        Some(ComponentValue::Token(Token::Delim('+'))) => {
            let (b, tail) = parse_signless_int_after_ws(&after_ws[1..], arena)?;
            Some((AnPlusB::new(a, b), tail))
        }
        Some(ComponentValue::Token(Token::Delim('-'))) => {
            let (b, tail) = parse_signless_int_after_ws(&after_ws[1..], arena)?;
            Some((AnPlusB::new(a, b.saturating_neg()), tail))
        }
        Some(ComponentValue::Token(Token::Number(num))) => {
            let nv = arena.number(*num);
            if !nv.is_integer {
                return None;
            }
            let repr = arena.str(nv.repr);
            if repr.starts_with('+') || repr.starts_with('-') {
                let b = parse_i32_clamped(repr);
                Some((AnPlusB::new(a, b), &after_ws[1..]))
            } else {
                // Unsigned integer without a sign is not part of this An+B!
                // Wait: in standalone An+B, returning `after_ws` leaves the unsigned integer
                // unconsumed, which fails the trailing-token check. In `:nth-child(2n 3)`,
                // `3` is also not `of`, so it fails there too!
                Some((AnPlusB::new(a, 0), input))
            }
        }
        _ => Some((AnPlusB::new(a, 0), input)),
    }
}

fn parse_signless_int_after_ws<'a>(
    input: &'a [ComponentValue],
    arena: &CssArena,
) -> Option<(i32, &'a [ComponentValue])> {
    let after_ws = skip_ws(input);
    let ComponentValue::Token(Token::Number(num)) = *after_ws.first()? else {
        return None;
    };
    let nv = arena.number(num);
    if !nv.is_integer {
        return None;
    }
    let repr = arena.str(nv.repr);
    if repr.starts_with('+') || repr.starts_with('-') {
        return None;
    }
    Some((parse_i32_clamped(repr), &after_ws[1..]))
}

#[inline]
fn skip_ws(mut slice: &[ComponentValue]) -> &[ComponentValue] {
    while matches!(
        slice.first(),
        Some(ComponentValue::Token(Token::Whitespace))
    ) {
        slice = &slice[1..];
    }
    slice
}

fn integer_value(num: NumId, arena: &CssArena) -> Option<i32> {
    let nv = arena.number(num);
    if !nv.is_integer {
        return None;
    }
    Some(parse_i32_clamped(arena.str(nv.repr)))
}

fn parse_n_dash_digits(s: &str) -> Option<i32> {
    let bytes = s.as_bytes();
    if bytes.len() < 3 || !bytes[0].eq_ignore_ascii_case(&b'n') || bytes[1] != b'-' {
        return None;
    }
    let digits = &s[2..];
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(parse_i32_clamped(digits).saturating_neg())
}

fn parse_minus_n_dash_digits(s: &str) -> Option<i32> {
    let rest = s.strip_prefix('-')?;
    parse_n_dash_digits(rest)
}

fn parse_i32_clamped(repr: &str) -> i32 {
    if let Ok(v) = repr.parse::<i32>() {
        v
    } else if repr.starts_with('-') {
        i32::MIN
    } else {
        i32::MAX
    }
}

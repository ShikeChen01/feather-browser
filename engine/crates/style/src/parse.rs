//! Property value parsing: from the component values of a declaration to
//! [`Spec`] values per longhand, with shorthands expanded.
//!
//! A value that does not match the property's grammar yields `None` /
//! `false`, and the cascade drops the declaration, as CSS 2.1 section 4.2
//! requires.

use std::sync::Arc;

use feather_css::{ComponentValue, CssArena, Token};

use crate::calc::{self, CalcType, SpecCalc, SpecLen, Unit};
use crate::color::{parse_color_value_in, parse_quirky_color};
use crate::properties::{
    ContentSpec, PropertyId, PropertyName, Shorthand, Spec, SpecColor, Wide, parse_keyword_property,
};
use crate::values::*;

/// What parsing a value depends on besides the value: where the
/// declaration is and which document it is for.
#[derive(Clone, Copy, Default)]
pub(crate) struct ParseContext<'a> {
    /// What `url()` values are relative to: the address of the style
    /// sheet, or of the document for a `style` attribute. Without one,
    /// addresses are kept as written.
    pub base: Option<&'a feather_url::Url>,
    /// The document's own values for the system colours `LinkText`,
    /// `VisitedText` and `ActiveText` (the `link`, `vlink` and `alink`
    /// attributes of `body`).
    pub link_colors: [Option<Rgba>; 3],
    /// The declaration is of a property that takes a number for a length
    /// in a quirks-mode document (CSS Values 4, appendix C).
    pub quirky_length: bool,
    /// The declaration is of a property that takes a hex colour without
    /// its `#` in a quirks-mode document (CSS Color 4, appendix B).
    pub quirky_color: bool,
}

impl ParseContext<'_> {
    /// No base address, no document, no quirks.
    pub(crate) const NONE: ParseContext<'static> = ParseContext {
        base: None,
        link_colors: [None; 3],
        quirky_length: false,
        quirky_color: false,
    };
}

/// A cursor over component values that skips white space.
#[derive(Clone, Copy)]
pub(crate) struct Cur<'a> {
    values: &'a [ComponentValue],
    pub(crate) arena: &'a CssArena,
    position: usize,
    cx: &'a ParseContext<'a>,
    /// The quirks apply to the values under this cursor: the top level of
    /// a declaration, never the arguments of a function (except `rect()`).
    quirky_length: bool,
    quirky_color: bool,
}

impl<'a> Cur<'a> {
    pub(crate) fn new(values: &'a [ComponentValue], arena: &'a CssArena) -> Cur<'a> {
        Cur {
            values,
            arena,
            position: 0,
            cx: &ParseContext::NONE,
            quirky_length: false,
            quirky_color: false,
        }
    }

    /// A cursor over the whole value of a declaration.
    fn top_level(
        values: &'a [ComponentValue],
        arena: &'a CssArena,
        cx: &'a ParseContext<'a>,
    ) -> Cur<'a> {
        Cur {
            values,
            arena,
            position: 0,
            cx,
            quirky_length: cx.quirky_length,
            quirky_color: cx.quirky_color,
        }
    }

    /// A cursor over something inside this one's values: the arguments of
    /// a function. The quirks stop here.
    fn inner(&self, values: &'a [ComponentValue]) -> Cur<'a> {
        Cur {
            values,
            arena: self.arena,
            position: 0,
            cx: self.cx,
            quirky_length: false,
            quirky_color: false,
        }
    }

    fn skip_whitespace(&mut self) {
        while self.values.get(self.position) == Some(&ComponentValue::Token(Token::Whitespace)) {
            self.position += 1;
        }
    }

    /// The next value that is not white space, without consuming it.
    pub(crate) fn peek(&mut self) -> Option<&'a ComponentValue> {
        self.skip_whitespace();
        self.values.get(self.position)
    }

    fn bump(&mut self) {
        self.position += 1;
    }

    pub(crate) fn next(&mut self) -> Option<&'a ComponentValue> {
        let value = self.peek()?;
        self.bump();
        Some(value)
    }

    /// True if only white space is left.
    pub(crate) fn at_end(&mut self) -> bool {
        self.peek().is_none()
    }

    /// The next value if it is an identifier.
    fn peek_ident(&mut self) -> Option<&'a str> {
        match self.peek() {
            Some(ComponentValue::Token(Token::Ident(name))) => Some(self.arena.str(*name)),
            _ => None,
        }
    }

    /// Consumes an identifier.
    pub(crate) fn ident(&mut self) -> Option<&'a str> {
        let name = self.peek_ident()?;
        self.bump();
        Some(name)
    }

    /// Consumes the identifier `keyword` if it is next.
    pub(crate) fn keyword(&mut self, keyword: &str) -> bool {
        match self.peek_ident() {
            Some(name) if name.eq_ignore_ascii_case(keyword) => {
                self.bump();
                true
            }
            _ => false,
        }
    }

    /// Consumes an identifier if `map` accepts it.
    fn ident_map<T>(&mut self, map: impl FnOnce(&str) -> Option<T>) -> Option<T> {
        let value = map(self.peek_ident()?)?;
        self.bump();
        Some(value)
    }

    fn delim(&mut self, delim: char) -> bool {
        if self.peek() == Some(&ComponentValue::Token(Token::Delim(delim))) {
            self.bump();
            true
        } else {
            false
        }
    }

    pub(crate) fn comma(&mut self) -> bool {
        if self.peek() == Some(&ComponentValue::Token(Token::Comma)) {
            self.bump();
            true
        } else {
            false
        }
    }

    /// Consumes a function, giving its name and a cursor over its arguments.
    pub(crate) fn function(&mut self) -> Option<(&'a str, Cur<'a>)> {
        match self.peek() {
            Some(ComponentValue::Function { name, args }) => {
                self.bump();
                Some((self.arena.str(*name), self.inner(self.arena.values(*args))))
            }
            _ => None,
        }
    }

    /// Consumes a string token.
    pub(crate) fn string(&mut self) -> Option<&'a str> {
        match self.peek() {
            Some(ComponentValue::Token(Token::String(text) | Token::UnterminatedString(text))) => {
                self.bump();
                Some(self.arena.str(*text))
            }
            _ => None,
        }
    }

    /// Consumes `url(...)` in either spelling, giving the address.
    fn url(&mut self) -> Option<&'a str> {
        match self.peek() {
            Some(ComponentValue::Token(Token::Url(address) | Token::UnterminatedUrl(address))) => {
                self.bump();
                Some(self.arena.str(*address))
            }
            Some(ComponentValue::Function { name, args })
                if self.arena.str(*name).eq_ignore_ascii_case("url") =>
            {
                let mut inner = self.inner(self.arena.values(*args));
                let address = inner.string()?;
                self.bump();
                Some(address)
            }
            _ => None,
        }
    }

    /// Consumes `url(...)`, giving the address resolved against the base
    /// address if there is one, and as written otherwise.
    fn resolved_url(&mut self) -> Option<Arc<str>> {
        let address = self.url()?;
        Some(resolve_url(self.cx.base, address))
    }
}

/// `address` made absolute against `base`. Without a base, for an empty
/// address (which names no resource) and for one that does not parse, the
/// address as written.
pub(crate) fn resolve_url(base: Option<&feather_url::Url>, address: &str) -> Arc<str> {
    if let Some(base) = base
        && !address.is_empty()
        && let Ok(url) = base.join(address)
    {
        return Arc::from(url.href());
    }
    Arc::from(address)
}

// ----- primitive values -----

#[derive(Clone, Copy, PartialEq, Eq)]
enum Range {
    Any,
    NonNegative,
}

/// `<length>` or, if `percent` is set, `<length-percentage>`.
fn length(c: &mut Cur, percent: bool, range: Range) -> Option<SpecLen> {
    let value = c.peek()?;
    let parsed = match value {
        ComponentValue::Token(Token::Dimension { num, unit }) => {
            let (unit, factor) = calc::parse_unit(c.arena.str(*unit))?;
            let number = c.arena.number(*num).value as f32 * factor;
            if !number.is_finite() {
                return None;
            }
            if unit == Unit::Px {
                SpecLen::Px(number)
            } else {
                SpecLen::Relative(number, unit)
            }
        }
        ComponentValue::Token(Token::Percentage(num)) if percent => {
            let number = c.arena.number(*num).value as f32;
            if !number.is_finite() {
                return None;
            }
            SpecLen::Percent(number)
        }
        // A unitless zero is a length.
        ComponentValue::Token(Token::Number(num)) if c.arena.number(*num).value == 0.0 => {
            SpecLen::ZERO
        }
        // "A <quirky-length> is syntactically identical to a
        // <number-token>, and is interpreted as a px length with the same
        // value."
        ComponentValue::Token(Token::Number(num)) if c.quirky_length => {
            let number = c.arena.number(*num).value as f32;
            if !number.is_finite() {
                return None;
            }
            SpecLen::Px(number)
        }
        ComponentValue::Function { name, args } => {
            let (expression, ty) =
                calc::parse_math_function(c.arena.str(*name), c.arena.values(*args), c.arena)?;
            match ty {
                CalcType::Length => {}
                CalcType::Percent | CalcType::LengthPercent if percent => {}
                _ => return None,
            }
            SpecLen::Calc(Arc::new(expression))
        }
        _ => return None,
    };
    if range == Range::NonNegative && parsed.is_negative() {
        return None;
    }
    c.bump();
    Some(parsed)
}

/// `<number>`, including a math function of type number.
fn number(c: &mut Cur) -> Option<f32> {
    let parsed = match c.peek()? {
        ComponentValue::Token(Token::Number(num)) => c.arena.number(*num).value as f32,
        ComponentValue::Function { name, args } => {
            let (expression, ty) =
                calc::parse_math_function(c.arena.str(*name), c.arena.values(*args), c.arena)?;
            if ty != CalcType::Number {
                return None;
            }
            expression.number()
        }
        _ => return None,
    };
    if !parsed.is_finite() {
        return None;
    }
    c.bump();
    Some(parsed)
}

/// `<integer>`; a math function is rounded to the nearest integer.
fn integer(c: &mut Cur) -> Option<i32> {
    let parsed = match c.peek()? {
        ComponentValue::Token(Token::Number(num)) => {
            let number = c.arena.number(*num);
            if !number.is_integer {
                return None;
            }
            number.value
        }
        ComponentValue::Function { name, args } => {
            let (expression, ty) =
                calc::parse_math_function(c.arena.str(*name), c.arena.values(*args), c.arena)?;
            if ty != CalcType::Number {
                return None;
            }
            f64::from(expression.number()).round()
        }
        _ => return None,
    };
    c.bump();
    Some(parsed.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32)
}

fn percentage(c: &mut Cur) -> Option<f32> {
    match c.peek()? {
        ComponentValue::Token(Token::Percentage(num)) => {
            let value = c.arena.number(*num).value as f32;
            c.bump();
            value.is_finite().then_some(value)
        }
        _ => None,
    }
}

fn color(c: &mut Cur) -> Option<SpecColor> {
    let value = c.peek()?;
    let parsed = match parse_color_value_in(value, c.arena, &c.cx.link_colors) {
        Some(parsed) => parsed,
        None if c.quirky_color => SpecColor::Rgba(parse_quirky_color(value, c.arena)?),
        None => return None,
    };
    c.bump();
    Some(parsed)
}

fn keyword_of(c: &mut Cur, id: PropertyId) -> Option<Spec> {
    c.ident_map(|name| parse_keyword_property(id, name))
        .map(Spec::Kw)
}

// ----- longhands -----

/// The size keywords: the index is what `Spec::Kw` carries for `width`
/// and friends.
pub(crate) const SIZE_KEYWORDS: [&str; 3] = ["min-content", "max-content", "fit-content"];

fn size_keyword(c: &mut Cur) -> Option<Spec> {
    c.ident_map(|name| {
        let name = name
            .strip_prefix("-webkit-")
            .or_else(|| name.strip_prefix("-moz-"))
            .unwrap_or(name);
        SIZE_KEYWORDS
            .iter()
            .position(|keyword| keyword.eq_ignore_ascii_case(name))
            .map(|index| Spec::Kw(index as u8))
    })
}

fn length_or_auto(c: &mut Cur, range: Range) -> Option<Spec> {
    if c.keyword("auto") {
        return Some(Spec::Auto);
    }
    length(c, true, range).map(Spec::Len)
}

fn border_width(c: &mut Cur) -> Option<Spec> {
    if let Some(px) = c.ident_map(|name| {
        Some(if name.eq_ignore_ascii_case("thin") {
            1.0
        } else if name.eq_ignore_ascii_case("medium") {
            crate::computed::BORDER_MEDIUM
        } else if name.eq_ignore_ascii_case("thick") {
            5.0
        } else {
            return None;
        })
    }) {
        return Some(Spec::Len(SpecLen::Px(px)));
    }
    length(c, false, Range::NonNegative).map(Spec::Len)
}

fn color_spec(c: &mut Cur) -> Option<Spec> {
    color(c).map(Spec::Color)
}

/// The absolute and relative font size keywords; the index is what
/// `Spec::Kw` carries for `font-size`.
pub(crate) const FONT_SIZE_KEYWORDS: [&str; 10] = [
    "xx-small",
    "x-small",
    "small",
    "medium",
    "large",
    "x-large",
    "xx-large",
    "xxx-large",
    "smaller",
    "larger",
];

/// The index of `medium` in [`FONT_SIZE_KEYWORDS`].
pub(crate) const FONT_SIZE_MEDIUM: u8 = 3;

fn font_size(c: &mut Cur) -> Option<Spec> {
    if let Some(index) = c.ident_map(|name| {
        FONT_SIZE_KEYWORDS
            .iter()
            .position(|keyword| keyword.eq_ignore_ascii_case(name))
    }) {
        return Some(Spec::Kw(index as u8));
    }
    length(c, true, Range::NonNegative).map(Spec::Len)
}

/// `font-weight`: a number, or `Kw(0)` for `bolder` and `Kw(1)` for
/// `lighter`.
fn font_weight(c: &mut Cur) -> Option<Spec> {
    if let Some(spec) = c.ident_map(|name| {
        Some(if name.eq_ignore_ascii_case("normal") {
            Spec::Num(400.0)
        } else if name.eq_ignore_ascii_case("bold") {
            Spec::Num(700.0)
        } else if name.eq_ignore_ascii_case("bolder") {
            Spec::Kw(0)
        } else if name.eq_ignore_ascii_case("lighter") {
            Spec::Kw(1)
        } else {
            return None;
        })
    }) {
        return Some(spec);
    }
    let saved = *c;
    match number(c) {
        Some(weight) if (1.0..=1000.0).contains(&weight) => Some(Spec::Num(weight)),
        _ => {
            *c = saved;
            None
        }
    }
}

fn font_stretch_keyword(name: &str) -> Option<f32> {
    const KEYWORDS: [(&str, f32); 9] = [
        ("ultra-condensed", 50.0),
        ("extra-condensed", 62.5),
        ("condensed", 75.0),
        ("semi-condensed", 87.5),
        ("normal", 100.0),
        ("semi-expanded", 112.5),
        ("expanded", 125.0),
        ("extra-expanded", 150.0),
        ("ultra-expanded", 200.0),
    ];
    KEYWORDS
        .iter()
        .find(|entry| entry.0.eq_ignore_ascii_case(name))
        .map(|entry| entry.1)
}

fn font_stretch(c: &mut Cur) -> Option<Spec> {
    if let Some(percent) = c.ident_map(font_stretch_keyword) {
        return Some(Spec::Num(percent));
    }
    let saved = *c;
    match percentage(c) {
        Some(percent) if percent >= 0.0 => Some(Spec::Num(percent)),
        _ => {
            *c = saved;
            None
        }
    }
}

fn line_height(c: &mut Cur) -> Option<Spec> {
    if c.keyword("normal") {
        return Some(Spec::Normal);
    }
    let saved = *c;
    if let Some(multiple) = number(c) {
        if multiple >= 0.0 {
            return Some(Spec::Num(multiple));
        }
        *c = saved;
        return None;
    }
    length(c, true, Range::NonNegative).map(Spec::Len)
}

fn font_family(c: &mut Cur) -> Option<Spec> {
    let mut families: Vec<FontFamily> = Vec::new();
    loop {
        if let Some(name) = c.string() {
            families.push(FontFamily::Named(Arc::from(name)));
        } else {
            let first = c.ident()?;
            let mut name = String::from(first);
            let mut words = 1;
            while let Some(word) = c.ident() {
                name.push(' ');
                name.push_str(word);
                words += 1;
            }
            if words == 1 {
                if let Some(generic) = GenericFamily::from_css(first) {
                    families.push(FontFamily::Generic(generic));
                } else if Wide::from_css(first).is_some() || first.eq_ignore_ascii_case("default") {
                    return None;
                } else {
                    families.push(FontFamily::Named(Arc::from(name)));
                }
            } else {
                families.push(FontFamily::Named(Arc::from(name)));
            }
        }
        if !c.comma() {
            break;
        }
    }
    Some(Spec::Families(Arc::from(families)))
}

/// The keywords of `vertical-align`; the index is what `Spec::Kw` carries.
pub(crate) const VERTICAL_ALIGN_KEYWORDS: [&str; 8] = [
    "baseline",
    "sub",
    "super",
    "text-top",
    "text-bottom",
    "middle",
    "top",
    "bottom",
];

fn vertical_align(c: &mut Cur) -> Option<Spec> {
    if let Some(index) = c.ident_map(|name| {
        let name = if name.eq_ignore_ascii_case("-webkit-baseline-middle") {
            "middle"
        } else {
            name
        };
        VERTICAL_ALIGN_KEYWORDS
            .iter()
            .position(|keyword| keyword.eq_ignore_ascii_case(name))
    }) {
        return Some(Spec::Kw(index as u8));
    }
    length(c, true, Range::Any).map(Spec::Len)
}

/// `text-align`: the index in [`TextAlign`], or 100 for `match-parent`.
pub(crate) const TEXT_ALIGN_MATCH_PARENT: u8 = 100;

fn text_align(c: &mut Cur) -> Option<Spec> {
    c.ident_map(|name| {
        if let Some(value) = TextAlign::from_css(name) {
            return Some(Spec::Kw(value as u8));
        }
        let mut buffer = [0u8; 24];
        Some(Spec::Kw(match calc::lowercase(name, &mut buffer)? {
            "match-parent" | "-webkit-match-parent" => TEXT_ALIGN_MATCH_PARENT,
            "-webkit-center" | "-moz-center" => TextAlign::Center as u8,
            "-webkit-left" | "-moz-left" => TextAlign::Left as u8,
            "-webkit-right" | "-moz-right" => TextAlign::Right as u8,
            "justify-all" => TextAlign::Justify as u8,
            _ => return None,
        }))
    })
}

fn display(c: &mut Cur) -> Option<Spec> {
    let first = c.ident()?;
    let mut buffer = [0u8; 24];
    let first = calc::lowercase(first, &mut buffer)?;
    // The two-keyword syntax of CSS Display 3: <display-outside> <display-inside>.
    if matches!(first, "block" | "inline")
        && let Some(second) = c.ident()
    {
        let mut buffer = [0u8; 24];
        let second = calc::lowercase(second, &mut buffer)?;
        let block = first == "block";
        let value = match second {
            "flow" if block => Display::Block,
            "flow" => Display::Inline,
            "flow-root" if block => Display::FlowRoot,
            "flow-root" => Display::InlineBlock,
            "flex" if block => Display::Flex,
            "flex" => Display::InlineFlex,
            "grid" if block => Display::Grid,
            "grid" => Display::InlineGrid,
            "table" if block => Display::Table,
            "table" => Display::InlineTable,
            _ => return None,
        };
        return Some(Spec::Kw(value as u8));
    }
    let value = match first {
        "-webkit-box" | "-webkit-flex" | "-ms-flexbox" => Display::Flex,
        "-webkit-inline-box" | "-webkit-inline-flex" | "-ms-inline-flexbox" => Display::InlineFlex,
        "flow" => Display::Block,
        other => Display::from_css(other)?,
    };
    Some(Spec::Kw(value as u8))
}

fn float(c: &mut Cur) -> Option<Spec> {
    c.ident_map(|name| {
        // Text runs left to right unless `direction` says otherwise; the
        // logical values are mapped as for left-to-right text.
        if name.eq_ignore_ascii_case("inline-start") {
            Some(Float::Left)
        } else if name.eq_ignore_ascii_case("inline-end") {
            Some(Float::Right)
        } else {
            Float::from_css(name)
        }
    })
    .map(|value| Spec::Kw(value as u8))
}

fn clear(c: &mut Cur) -> Option<Spec> {
    c.ident_map(|name| {
        if name.eq_ignore_ascii_case("inline-start") {
            Some(Clear::Left)
        } else if name.eq_ignore_ascii_case("inline-end") {
            Some(Clear::Right)
        } else {
            Clear::from_css(name)
        }
    })
    .map(|value| Spec::Kw(value as u8))
}

fn overflow_keyword(c: &mut Cur) -> Option<Spec> {
    c.ident_map(|name| {
        if name.eq_ignore_ascii_case("overlay") {
            Some(Overflow::Auto)
        } else {
            Overflow::from_css(name)
        }
    })
    .map(|value| Spec::Kw(value as u8))
}

fn cursor(c: &mut Cur) -> Option<Spec> {
    // [ <url> [ <x> <y> ]? , ]* <keyword>
    while c.url().is_some() {
        let saved = *c;
        if number(c).is_none() || number(c).is_none() {
            *c = saved;
        }
        if !c.comma() {
            return None;
        }
    }
    c.ident_map(|name| {
        let name = name.strip_prefix("-webkit-").unwrap_or(name);
        Cursor::from_css(name)
    })
    .map(|value| Spec::Kw(value as u8))
}

fn text_decoration_line(c: &mut Cur) -> Option<Spec> {
    if c.keyword("none") {
        return Some(Spec::Kw(0));
    }
    let mut bits = 0u8;
    let mut any = false;
    while let Some(bit) = c.ident_map(|name| {
        let mut buffer = [0u8; 16];
        Some(match calc::lowercase(name, &mut buffer)? {
            "underline" => TextDecorationLine::UNDERLINE.bits(),
            "overline" => TextDecorationLine::OVERLINE.bits(),
            "line-through" => TextDecorationLine::LINE_THROUGH.bits(),
            // `blink` is valid and draws nothing.
            "blink" => 0,
            _ => return None,
        })
    }) {
        if bit != 0 && bits & bit != 0 {
            return None;
        }
        bits |= bit;
        any = true;
    }
    any.then_some(Spec::Kw(bits))
}

fn opacity(c: &mut Cur) -> Option<Spec> {
    if let Some(value) = number(c) {
        return Some(Spec::Num(value.clamp(0.0, 1.0)));
    }
    percentage(c).map(|percent| Spec::Num((percent / 100.0).clamp(0.0, 1.0)))
}

fn z_index(c: &mut Cur) -> Option<Spec> {
    if c.keyword("auto") {
        return Some(Spec::Auto);
    }
    integer(c).map(Spec::Int)
}

fn spacing(c: &mut Cur) -> Option<Spec> {
    if c.keyword("normal") {
        return Some(Spec::Normal);
    }
    length(c, false, Range::Any).map(Spec::Len)
}

fn gap(c: &mut Cur) -> Option<Spec> {
    if c.keyword("normal") {
        return Some(Spec::Normal);
    }
    length(c, true, Range::NonNegative).map(Spec::Len)
}

fn corner_radius(c: &mut Cur) -> Option<Spec> {
    let horizontal = length(c, true, Range::NonNegative)?;
    let vertical = length(c, true, Range::NonNegative).unwrap_or_else(|| horizontal.clone());
    Some(Spec::Pair(Box::new((horizontal, vertical))))
}

fn border_spacing(c: &mut Cur) -> Option<Spec> {
    let horizontal = length(c, false, Range::NonNegative)?;
    let vertical = length(c, false, Range::NonNegative).unwrap_or_else(|| horizontal.clone());
    Some(Spec::Pair(Box::new((horizontal, vertical))))
}

fn aspect_ratio(c: &mut Cur) -> Option<Spec> {
    let mut auto = c.keyword("auto");
    let mut ratio = None;
    let saved = *c;
    if let Some(width) = number(c) {
        if width < 0.0 {
            *c = saved;
            return None;
        }
        let mut height = 1.0;
        if c.delim('/') {
            height = number(c).filter(|height| *height >= 0.0)?;
        }
        // A degenerate ratio (zero or infinite) behaves as `auto`.
        let value = width / height;
        ratio = (value.is_finite() && value > 0.0).then_some(value);
        if ratio.is_none() {
            auto = true;
        }
        if !auto {
            auto = c.keyword("auto");
        }
    } else if !auto {
        return None;
    }
    Some(Spec::Ratio(auto || ratio.is_none(), ratio))
}

fn image_function(name: &str) -> bool {
    let mut buffer = [0u8; 40];
    let Some(lower) = calc::lowercase(name, &mut buffer) else {
        return false;
    };
    lower.ends_with("gradient")
        || matches!(
            lower,
            "image-set" | "-webkit-image-set" | "image" | "cross-fade" | "element" | "paint"
        )
}

/// One `<image>` or `none`: `Spec::None`, `Spec::Url`, or `Spec::Kw(0)` for
/// an image that is not a plain address.
fn image(c: &mut Cur) -> Option<Spec> {
    if c.keyword("none") {
        return Some(Spec::None);
    }
    if let Some(address) = c.resolved_url() {
        return Some(Spec::Url(address));
    }
    match c.peek() {
        Some(ComponentValue::Function { name, .. }) if image_function(c.arena.str(*name)) => {
            c.bump();
            Some(Spec::Kw(0))
        }
        _ => None,
    }
}

/// A comma-separated list with one entry per background layer, of which
/// the first is kept. Every entry has to be valid.
fn first_layer<T>(c: &mut Cur, mut parse: impl FnMut(&mut Cur) -> Option<T>) -> Option<T> {
    let first = parse(c)?;
    while c.comma() {
        parse(c)?;
    }
    Some(first)
}

fn background_image(c: &mut Cur) -> Option<Spec> {
    first_layer(c, image)
}

/// `<repeat-style>`: one of the four CSS 2.1 keywords, or the pair of
/// CSS Backgrounds 3 (horizontal, then vertical), in which `space` and
/// `round` count as `repeat`.
fn repeat_style(c: &mut Cur) -> Option<BackgroundRepeat> {
    #[derive(Clone, Copy)]
    enum Word {
        X,
        Y,
        Tile(bool),
    }
    let word = |name: &str| {
        let mut buffer = [0u8; 12];
        Some(match calc::lowercase(name, &mut buffer)? {
            "repeat-x" => Word::X,
            "repeat-y" => Word::Y,
            "repeat" | "space" | "round" => Word::Tile(true),
            "no-repeat" => Word::Tile(false),
            _ => return None,
        })
    };
    let horizontal = match c.ident_map(word)? {
        Word::X => return Some(BackgroundRepeat::RepeatX),
        Word::Y => return Some(BackgroundRepeat::RepeatY),
        Word::Tile(tile) => tile,
    };
    let vertical = c
        .ident_map(|name| match word(name)? {
            Word::Tile(tile) => Some(tile),
            _ => None,
        })
        .unwrap_or(horizontal);
    Some(match (horizontal, vertical) {
        (true, true) => BackgroundRepeat::Repeat,
        (true, false) => BackgroundRepeat::RepeatX,
        (false, true) => BackgroundRepeat::RepeatY,
        (false, false) => BackgroundRepeat::NoRepeat,
    })
}

fn attachment(c: &mut Cur) -> Option<BackgroundAttachment> {
    c.ident_map(BackgroundAttachment::from_css)
}

/// One word of a `<position>`.
#[derive(Clone, PartialEq)]
enum PositionPart {
    Left,
    Right,
    Top,
    Bottom,
    Center,
    Offset(SpecLen),
}

impl PositionPart {
    fn is_horizontal(&self) -> bool {
        matches!(self, PositionPart::Left | PositionPart::Right)
    }

    fn is_vertical(&self) -> bool {
        matches!(self, PositionPart::Top | PositionPart::Bottom)
    }

    /// The keyword as a percentage: `left` and `top` are 0%, `center`
    /// 50%, `right` and `bottom` 100% (CSS 2.1 section 14.2.1).
    fn percent(&self) -> SpecLen {
        SpecLen::Percent(match self {
            PositionPart::Left | PositionPart::Top => 0.0,
            PositionPart::Center => 50.0,
            _ => 100.0,
        })
    }
}

fn position_part(c: &mut Cur) -> Option<PositionPart> {
    if let Some(part) = c.ident_map(|name| {
        let mut buffer = [0u8; 8];
        Some(match calc::lowercase(name, &mut buffer)? {
            "left" => PositionPart::Left,
            "right" => PositionPart::Right,
            "top" => PositionPart::Top,
            "bottom" => PositionPart::Bottom,
            "center" => PositionPart::Center,
            _ => return None,
        })
    }) {
        return Some(part);
    }
    length(c, true, Range::Any).map(PositionPart::Offset)
}

/// 100% minus `offset`: a distance from the right or bottom edge as a
/// position measured from the left or top one.
fn from_far_edge(offset: &SpecLen) -> SpecLen {
    let length = match offset {
        SpecLen::Percent(percent) => return SpecLen::Percent(100.0 - percent),
        SpecLen::Px(px) if *px == 0.0 => return SpecLen::Percent(100.0),
        SpecLen::Px(px) => SpecCalc::Length(*px, Unit::Px),
        SpecLen::Relative(value, unit) => SpecCalc::Length(*value, *unit),
        SpecLen::Calc(calc) => (**calc).clone(),
    };
    SpecLen::Calc(Arc::new(SpecCalc::Sum(vec![
        SpecCalc::Percent(100.0),
        SpecCalc::Negate(Box::new(length)),
    ])))
}

/// One axis of the three- and four-value `<position>`: an edge keyword
/// and maybe an offset from that edge.
fn edge_offset(edge: &PositionPart, offset: Option<&SpecLen>) -> Option<SpecLen> {
    Some(match (edge, offset) {
        (_, None) => edge.percent(),
        (PositionPart::Left | PositionPart::Top, Some(offset)) => offset.clone(),
        (PositionPart::Right | PositionPart::Bottom, Some(offset)) => from_far_edge(offset),
        // `center` takes no offset.
        _ => return None,
    })
}

/// `<position>`: the horizontal and the vertical position, keywords as
/// percentages. The one- and two-value forms are those of CSS 2.1
/// section 14.2.1; the three- and four-value forms (an offset from a
/// named edge) are from CSS Backgrounds 3.
fn position(c: &mut Cur) -> Option<(SpecLen, SpecLen)> {
    use PositionPart::Offset;
    let saved = *c;
    let mut parts: Vec<PositionPart> = Vec::with_capacity(4);
    while parts.len() < 4 {
        match position_part(c) {
            Some(part) => parts.push(part),
            None => break,
        }
    }
    let center = SpecLen::Percent(50.0);
    let found = match parts.as_slice() {
        [Offset(x)] => Some((x.clone(), center)),
        [edge] if edge.is_vertical() => Some((center, edge.percent())),
        [edge] => Some((edge.percent(), center)),
        // "If two values are given and at least one value is not a
        // keyword, then the first value represents the horizontal
        // position and the second represents the vertical position."
        [Offset(x), Offset(y)] => Some((x.clone(), y.clone())),
        [Offset(x), edge] => (!edge.is_horizontal()).then(|| (x.clone(), edge.percent())),
        [edge, Offset(y)] => (!edge.is_vertical()).then(|| (edge.percent(), y.clone())),
        // Two keywords come in either order.
        [first, second] => {
            if !first.is_vertical() && !second.is_horizontal() {
                Some((first.percent(), second.percent()))
            } else if !first.is_horizontal() && !second.is_vertical() {
                Some((second.percent(), first.percent()))
            } else {
                None
            }
        }
        [first, rest @ ..] if !rest.is_empty() && !matches!(first, Offset(_)) => {
            // edge [offset]? edge [offset]?
            let (first_offset, rest) = match rest {
                [Offset(offset), rest @ ..] => (Some(offset), rest),
                rest => (None, rest),
            };
            let (second, second_offset) = match rest {
                [edge] if !matches!(edge, Offset(_)) => (Some(edge), None),
                [edge, Offset(offset)] if !matches!(edge, Offset(_)) => (Some(edge), Some(offset)),
                _ => (None, None),
            };
            second.and_then(|second| {
                if !first.is_vertical() && !second.is_horizontal() {
                    Some((
                        edge_offset(first, first_offset)?,
                        edge_offset(second, second_offset)?,
                    ))
                } else if !first.is_horizontal() && !second.is_vertical() {
                    Some((
                        edge_offset(second, second_offset)?,
                        edge_offset(first, first_offset)?,
                    ))
                } else {
                    None
                }
            })
        }
        _ => None,
    };
    if found.is_none() {
        *c = saved;
    }
    found
}

fn background_position(c: &mut Cur) -> Option<Spec> {
    first_layer(c, position).map(|pair| Spec::Pair(Box::new(pair)))
}

/// `clip`: `auto`, or `rect()` with four edges that are lengths or
/// `auto`, separated by commas or (as CSS 2.1 section 11.1.2 allows user
/// agents to accept) by spaces, not a mixture.
fn clip(c: &mut Cur) -> Option<Spec> {
    if c.keyword("auto") {
        return Some(Spec::Auto);
    }
    let quirky_length = c.quirky_length;
    let (name, mut args) = c.function()?;
    if !name.eq_ignore_ascii_case("rect") {
        return None;
    }
    // "they must be allowed in rect() in the clip property".
    args.quirky_length = quirky_length;
    let mut edges: [Option<SpecLen>; 4] = [None, None, None, None];
    let mut with_commas = false;
    for (index, edge) in edges.iter_mut().enumerate() {
        if index > 0 {
            let comma = args.comma();
            if index == 1 {
                with_commas = comma;
            } else if comma != with_commas {
                return None;
            }
        }
        if !args.keyword("auto") {
            *edge = Some(length(&mut args, false, Range::Any)?);
        }
    }
    args.at_end().then(|| Spec::Rect(Box::new(edges)))
}

/// `counter-reset`, `counter-increment`, `counter-set`:
/// `[ <identifier> <integer>? ]+ | none`. `missing` is the integer of a
/// counter written without one.
fn counters(c: &mut Cur, missing: i32) -> Option<Spec> {
    if c.keyword("none") {
        return Some(Spec::Counters(CounterList::NONE));
    }
    let mut entries: Vec<CounterValue> = Vec::new();
    while let Some(name) = c.ident() {
        // "The keywords 'none', 'inherit' and 'initial' must not be used
        // as counter names" (CSS 2.1 section 12.4), nor the other
        // keywords no custom identifier may be.
        if name.eq_ignore_ascii_case("none")
            || name.eq_ignore_ascii_case("default")
            || Wide::from_css(name).is_some()
        {
            return None;
        }
        let value = integer(c).unwrap_or(missing);
        entries.push(CounterValue {
            name: Arc::from(name),
            value,
        });
    }
    (!entries.is_empty()).then(|| Spec::Counters(CounterList::new(entries)))
}

/// `quotes`: `[ <string> <string> ]+ | none`, and `auto` (CSS Content 3),
/// which is the marks for English here.
fn quotes(c: &mut Cur) -> Option<Spec> {
    if c.keyword("none") {
        return Some(Spec::Quotes(Quotes::None));
    }
    if c.keyword("auto") {
        return Some(Spec::Quotes(Quotes::english()));
    }
    let mut pairs: Vec<(Arc<str>, Arc<str>)> = Vec::new();
    while let Some(open) = c.string() {
        let close = c.string()?;
        pairs.push((Arc::from(open), Arc::from(close)));
    }
    (!pairs.is_empty()).then(|| Spec::Quotes(Quotes::Pairs(Arc::from(pairs))))
}

/// `orphans` and `widows`: an integer of at least 1.
fn positive_integer(c: &mut Cur) -> Option<Spec> {
    let saved = *c;
    match integer(c) {
        Some(value) if value >= 1 => Some(Spec::Int(value)),
        _ => {
            *c = saved;
            None
        }
    }
}

fn list_style_image(c: &mut Cur) -> Option<Spec> {
    match image(c)? {
        Spec::Kw(_) => None,
        other => Some(other),
    }
}

fn counter_style(c: &mut Cur) -> Option<ListStyleType> {
    c.ident_map(list_style_type_keyword)
}

fn list_style_type_keyword(name: &str) -> Option<ListStyleType> {
    if name.eq_ignore_ascii_case("lower-latin") {
        Some(ListStyleType::LowerAlpha)
    } else if name.eq_ignore_ascii_case("upper-latin") {
        Some(ListStyleType::UpperAlpha)
    } else {
        ListStyleType::from_css(name)
    }
}

fn content(c: &mut Cur) -> Option<Spec> {
    if c.keyword("normal") {
        return Some(Spec::Normal);
    }
    if c.keyword("none") {
        return Some(Spec::None);
    }
    let mut items: Vec<ContentSpec> = Vec::new();
    loop {
        if let Some(text) = c.string() {
            items.push(ContentSpec::Item(ContentItem::Text(Arc::from(text))));
        } else if let Some(address) = c.resolved_url() {
            items.push(ContentSpec::Item(ContentItem::Image(address)));
        } else if let Some(item) = c.ident_map(|name| {
            let mut buffer = [0u8; 16];
            Some(match calc::lowercase(name, &mut buffer)? {
                "open-quote" => ContentItem::OpenQuote,
                "close-quote" => ContentItem::CloseQuote,
                "no-open-quote" => ContentItem::NoOpenQuote,
                "no-close-quote" => ContentItem::NoCloseQuote,
                _ => return None,
            })
        }) {
            items.push(ContentSpec::Item(item));
        } else {
            let saved = *c;
            let Some((name, mut args)) = c.function() else {
                break;
            };
            let mut buffer = [0u8; 16];
            let item = match calc::lowercase(name, &mut buffer) {
                Some("attr") => {
                    let attribute = args.ident()?;
                    // attr(name, fallback) and typed attr() are not supported.
                    if !args.at_end() {
                        return None;
                    }
                    ContentSpec::Attr(Arc::from(attribute))
                }
                Some("counter") => {
                    let name = args.ident()?;
                    let style = if args.comma() {
                        counter_style(&mut args)?
                    } else {
                        ListStyleType::Decimal
                    };
                    if !args.at_end() {
                        return None;
                    }
                    ContentSpec::Item(ContentItem::Counter {
                        name: Arc::from(name),
                        style,
                    })
                }
                Some("counters") => {
                    let name = args.ident()?;
                    if !args.comma() {
                        return None;
                    }
                    let separator = args.string()?;
                    let style = if args.comma() {
                        counter_style(&mut args)?
                    } else {
                        ListStyleType::Decimal
                    };
                    if !args.at_end() {
                        return None;
                    }
                    ContentSpec::Item(ContentItem::Counters {
                        name: Arc::from(name),
                        separator: Arc::from(separator),
                        style,
                    })
                }
                _ => {
                    *c = saved;
                    break;
                }
            };
            items.push(item);
        }
    }
    if items.is_empty() {
        return None;
    }
    // Alternative text after a slash: accepted, not used.
    if c.delim('/') {
        let mut any = false;
        while c.string().is_some() || c.function().is_some() {
            any = true;
        }
        if !any {
            return None;
        }
    }
    Some(Spec::Content(Arc::from(items)))
}

/// `justify-content`, `align-content`: an optional `safe`/`unsafe`, then a
/// keyword from `parse`.
fn alignment<T: Copy>(
    c: &mut Cur,
    parse: impl Fn(&str) -> Option<T>,
    baseline: Option<(T, T)>,
) -> Option<T> {
    let saved = *c;
    if c.keyword("safe") || c.keyword("unsafe") {
        // Overflow alignment is accepted and not kept.
    }
    if let Some((first, last)) = baseline {
        if c.keyword("first") {
            if c.keyword("baseline") {
                return Some(first);
            }
            *c = saved;
            return None;
        }
        if c.keyword("last") {
            if c.keyword("baseline") {
                return Some(last);
            }
            *c = saved;
            return None;
        }
    }
    match c.ident_map(&parse) {
        Some(value) => Some(value),
        None => {
            *c = saved;
            None
        }
    }
}

fn justify_content(c: &mut Cur) -> Option<Spec> {
    alignment(c, JustifyContent::from_css, None).map(|value| Spec::Kw(value as u8))
}

fn align_content(c: &mut Cur) -> Option<Spec> {
    alignment(
        c,
        AlignContent::from_css,
        Some((AlignContent::Baseline, AlignContent::Baseline)),
    )
    .map(|value| Spec::Kw(value as u8))
}

fn align_items(c: &mut Cur, allow_auto: bool) -> Option<Spec> {
    alignment(
        c,
        |name| {
            let value = AlignItems::from_css(name)?;
            (allow_auto || value != AlignItems::Auto).then_some(value)
        },
        Some((AlignItems::Baseline, AlignItems::LastBaseline)),
    )
    .map(|value| Spec::Kw(value as u8))
}

/// `justify-items` and `justify-self`, stored with the `JustifyContent`
/// keywords; `auto`, `legacy` and the baseline values map to `normal`.
fn justify_self(c: &mut Cur) -> Option<Spec> {
    alignment(
        c,
        |name| {
            let mut buffer = [0u8; 16];
            match calc::lowercase(name, &mut buffer)? {
                "auto" | "legacy" | "baseline" | "self-start" | "self-end" => {
                    Some(JustifyContent::Normal)
                }
                "space-between" | "space-around" | "space-evenly" => None,
                other => JustifyContent::from_css(other),
            }
        },
        Some((JustifyContent::Normal, JustifyContent::Normal)),
    )
    .map(|value| Spec::Kw(value as u8))
}

/// `flex-basis`: `Kw(3)` is `content`; 0 to 2 are [`SIZE_KEYWORDS`].
pub(crate) const FLEX_BASIS_CONTENT: u8 = 3;

fn flex_basis(c: &mut Cur) -> Option<Spec> {
    if c.keyword("content") {
        return Some(Spec::Kw(FLEX_BASIS_CONTENT));
    }
    if let Some(spec) = size_keyword(c) {
        return Some(spec);
    }
    length_or_auto(c, Range::NonNegative)
}

fn non_negative_number(c: &mut Cur) -> Option<Spec> {
    let saved = *c;
    match number(c) {
        Some(value) if value >= 0.0 => Some(Spec::Num(value)),
        _ => {
            *c = saved;
            None
        }
    }
}

/// Parses the value of one longhand. The caller checks that nothing is
/// left over.
fn longhand(id: PropertyId, c: &mut Cur) -> Option<Spec> {
    use PropertyId as P;
    match id.syntax() {
        P::FontFamily => font_family(c),
        P::FontSize => font_size(c),
        P::FontWeight => font_weight(c),
        P::FontStretch => font_stretch(c),
        P::LineHeight => line_height(c),
        P::Color
        | P::BackgroundColor
        | P::BorderTopColor
        | P::BorderRightColor
        | P::BorderBottomColor
        | P::BorderLeftColor
        | P::TextDecorationColor => color_spec(c),
        P::OutlineColor => {
            if c.keyword("invert") || c.keyword("auto") {
                Some(Spec::Color(SpecColor::CurrentColor))
            } else {
                color_spec(c)
            }
        }
        P::TextAlign => text_align(c),
        P::TextIndent => length(c, true, Range::Any).map(Spec::Len),
        P::LetterSpacing | P::WordSpacing => spacing(c),
        P::TabSize => non_negative_number(c),
        P::Cursor => cursor(c),
        P::ListStyleType => c
            .ident_map(list_style_type_keyword)
            .map(|value| Spec::Kw(value as u8)),
        P::ListStyleImage => list_style_image(c),
        P::BorderSpacing => border_spacing(c),
        P::Display => display(c),
        P::Float => float(c),
        P::Clear => clear(c),
        P::OverflowX | P::OverflowY => overflow_keyword(c),
        P::Top | P::Right | P::Bottom | P::Left => length_or_auto(c, Range::Any),
        P::MarginTop | P::MarginRight | P::MarginBottom | P::MarginLeft => {
            length_or_auto(c, Range::Any)
        }
        P::PaddingTop | P::PaddingRight | P::PaddingBottom | P::PaddingLeft => {
            length(c, true, Range::NonNegative).map(Spec::Len)
        }
        P::ZIndex => z_index(c),
        P::VerticalAlign => vertical_align(c),
        P::Width | P::Height | P::MinWidth | P::MinHeight => {
            size_keyword(c).or_else(|| length_or_auto(c, Range::NonNegative))
        }
        P::MaxWidth | P::MaxHeight => {
            if c.keyword("none") {
                Some(Spec::None)
            } else {
                size_keyword(c).or_else(|| length(c, true, Range::NonNegative).map(Spec::Len))
            }
        }
        P::AspectRatio => aspect_ratio(c),
        P::BorderTopWidth
        | P::BorderRightWidth
        | P::BorderBottomWidth
        | P::BorderLeftWidth
        | P::OutlineWidth => border_width(c),
        P::BorderTopLeftRadius
        | P::BorderTopRightRadius
        | P::BorderBottomRightRadius
        | P::BorderBottomLeftRadius => corner_radius(c),
        P::BackgroundImage => background_image(c),
        P::BackgroundRepeat => first_layer(c, repeat_style).map(|value| Spec::Kw(value as u8)),
        P::BackgroundAttachment => first_layer(c, attachment).map(|value| Spec::Kw(value as u8)),
        P::BackgroundPosition => background_position(c),
        P::Clip => clip(c),
        P::CounterReset | P::CounterSet => counters(c, 0),
        P::CounterIncrement => counters(c, 1),
        P::Quotes => quotes(c),
        P::Orphans | P::Widows => positive_integer(c),
        P::Opacity => opacity(c),
        P::TextDecorationLine => text_decoration_line(c),
        P::OutlineOffset => length(c, false, Range::Any).map(Spec::Len),
        P::Content => content(c),
        P::FlexGrow | P::FlexShrink => non_negative_number(c),
        P::FlexBasis => flex_basis(c),
        P::JustifyContent => justify_content(c),
        P::AlignItems => align_items(c, false),
        P::AlignSelf => align_items(c, true),
        P::AlignContent => align_content(c),
        P::JustifyItems | P::JustifySelf => justify_self(c),
        P::RowGap | P::ColumnGap => gap(c),
        P::Order => integer(c).map(Spec::Int),
        other => keyword_of(c, other),
    }
}

// ----- shorthands -----

type Out = Vec<(PropertyId, Spec)>;

/// One to four values for the four sides, in the order top, right, bottom,
/// left; `ids` is in that order too.
fn four_sides(
    c: &mut Cur,
    ids: &[PropertyId],
    out: &mut Out,
    mut parse: impl FnMut(&mut Cur) -> Option<Spec>,
) -> bool {
    let mut values: Vec<Spec> = Vec::with_capacity(4);
    while values.len() < 4 {
        match parse(c) {
            Some(value) => values.push(value),
            None => break,
        }
    }
    let [top, right, bottom, left] = match values.as_slice() {
        [a] => [a, a, a, a],
        [a, b] => [a, b, a, b],
        [a, b, d] => [a, b, d, b],
        [a, b, d, e] => [a, b, d, e],
        _ => return false,
    };
    let sides = [top, right, bottom, left];
    for (id, value) in ids.iter().zip(sides) {
        out.push((*id, value.clone()));
    }
    ids.len() == 4
}

/// One or two values for a pair of sides (start, end).
fn two_sides(
    c: &mut Cur,
    ids: &[PropertyId],
    out: &mut Out,
    mut parse: impl FnMut(&mut Cur) -> Option<Spec>,
) -> bool {
    let Some(start) = parse(c) else {
        return false;
    };
    let end = parse(c).unwrap_or_else(|| start.clone());
    let [start_id, end_id] = ids else {
        return false;
    };
    out.push((*start_id, start));
    out.push((*end_id, end));
    true
}

/// `<line-width> || <line-style> || <color>`, in any order. Missing parts
/// get their initial values.
fn border_parts(c: &mut Cur) -> Option<(Spec, Spec, Spec)> {
    let (mut width, mut style, mut color_value) = (None, None, None);
    let mut any = false;
    loop {
        if width.is_none()
            && let Some(value) = border_width(c)
        {
            width = Some(value);
        } else if style.is_none()
            && let Some(value) = keyword_of(c, PropertyId::BorderTopStyle)
        {
            style = Some(value);
        } else if color_value.is_none()
            && let Some(value) = color_spec(c)
        {
            color_value = Some(value);
        } else {
            break;
        }
        any = true;
    }
    if !any {
        return None;
    }
    Some((
        width.unwrap_or(Spec::Len(SpecLen::Px(crate::computed::BORDER_MEDIUM))),
        style.unwrap_or(Spec::Kw(BorderStyle::None as u8)),
        color_value.unwrap_or(Spec::Color(SpecColor::CurrentColor)),
    ))
}

fn outline(c: &mut Cur, out: &mut Out) -> bool {
    let (mut width, mut style, mut color_value) = (None, None, None);
    let mut any = false;
    loop {
        if width.is_none()
            && let Some(value) = border_width(c)
        {
            width = Some(value);
        } else if style.is_none()
            && let Some(value) = keyword_of(c, PropertyId::OutlineStyle)
        {
            style = Some(value);
        } else if color_value.is_none()
            && let Some(value) = longhand(PropertyId::OutlineColor, c)
        {
            color_value = Some(value);
        } else {
            break;
        }
        any = true;
    }
    if !any {
        return false;
    }
    out.push((
        PropertyId::OutlineWidth,
        width.unwrap_or(Spec::Len(SpecLen::Px(crate::computed::BORDER_MEDIUM))),
    ));
    out.push((
        PropertyId::OutlineStyle,
        style.unwrap_or(Spec::Kw(OutlineStyle::None as u8)),
    ));
    out.push((
        PropertyId::OutlineColor,
        color_value.unwrap_or(Spec::Color(SpecColor::CurrentColor)),
    ));
    true
}

fn border_radius(c: &mut Cur, out: &mut Out) -> bool {
    let radii = |c: &mut Cur| -> Option<[SpecLen; 4]> {
        let mut values: Vec<SpecLen> = Vec::with_capacity(4);
        while values.len() < 4 {
            match length(c, true, Range::NonNegative) {
                Some(value) => values.push(value),
                None => break,
            }
        }
        // top-left, top-right, bottom-right, bottom-left.
        Some(match values.as_slice() {
            [a] => [a.clone(), a.clone(), a.clone(), a.clone()],
            [a, b] => [a.clone(), b.clone(), a.clone(), b.clone()],
            [a, b, d] => [a.clone(), b.clone(), d.clone(), b.clone()],
            [a, b, d, e] => [a.clone(), b.clone(), d.clone(), e.clone()],
            _ => return None,
        })
    };
    let Some(horizontal) = radii(c) else {
        return false;
    };
    let vertical = if c.delim('/') {
        match radii(c) {
            Some(values) => values,
            None => return false,
        }
    } else {
        horizontal.clone()
    };
    let ids = Shorthand::BorderRadius.longhands();
    for ((id, h), v) in ids.iter().zip(horizontal).zip(vertical) {
        out.push((*id, Spec::Pair(Box::new((h, v)))));
    }
    true
}

fn font(c: &mut Cur, out: &mut Out) -> bool {
    use PropertyId as P;
    // The system fonts: one keyword stands for a whole font.
    if let Some(()) = c.ident_map(|name| {
        let mut buffer = [0u8; 16];
        matches!(
            calc::lowercase(name, &mut buffer)?,
            "caption" | "icon" | "menu" | "message-box" | "small-caption" | "status-bar"
        )
        .then_some(())
    }) {
        out.push((P::FontStyle, Spec::Kw(FontStyle::Normal as u8)));
        out.push((P::FontVariantCaps, Spec::Kw(FontVariantCaps::Normal as u8)));
        out.push((P::FontWeight, Spec::Num(400.0)));
        out.push((P::FontStretch, Spec::Num(100.0)));
        out.push((P::FontSize, Spec::Len(SpecLen::Px(13.0))));
        out.push((P::LineHeight, Spec::Normal));
        out.push((
            P::FontFamily,
            Spec::Families(Arc::from([FontFamily::Generic(GenericFamily::SystemUi)])),
        ));
        return true;
    }
    let (mut style, mut variant, mut weight, mut stretch) = (None, None, None, None);
    for _ in 0..4 {
        // `normal` can stand for any of the four.
        if c.keyword("normal") {
            continue;
        }
        if style.is_none()
            && let Some(value) = keyword_of(c, P::FontStyle)
        {
            style = Some(value);
        } else if variant.is_none()
            && let Some(value) = keyword_of(c, P::FontVariantCaps)
        {
            variant = Some(value);
        } else if weight.is_none()
            && let Some(value) = font_weight(c)
        {
            weight = Some(value);
        } else if stretch.is_none()
            && let Some(percent) = c.ident_map(font_stretch_keyword)
        {
            // Only the keywords, not a percentage, in the shorthand.
            stretch = Some(Spec::Num(percent));
        } else {
            break;
        }
    }
    let Some(size) = font_size(c) else {
        return false;
    };
    let height = if c.delim('/') {
        match line_height(c) {
            Some(value) => value,
            None => return false,
        }
    } else {
        Spec::Normal
    };
    let Some(family) = font_family(c) else {
        return false;
    };
    out.push((
        P::FontStyle,
        style.unwrap_or(Spec::Kw(FontStyle::Normal as u8)),
    ));
    out.push((
        P::FontVariantCaps,
        variant.unwrap_or(Spec::Kw(FontVariantCaps::Normal as u8)),
    ));
    out.push((P::FontWeight, weight.unwrap_or(Spec::Num(400.0))));
    out.push((P::FontStretch, stretch.unwrap_or(Spec::Num(100.0))));
    out.push((P::FontSize, size));
    out.push((P::LineHeight, height));
    out.push((P::FontFamily, family));
    true
}

fn list_style(c: &mut Cur, out: &mut Out) -> bool {
    let (mut kind, mut position, mut image_value) = (None, None, None);
    let mut nones = 0;
    let mut any = false;
    loop {
        if c.keyword("none") {
            nones += 1;
        } else if position.is_none()
            && let Some(value) = keyword_of(c, PropertyId::ListStylePosition)
        {
            position = Some(value);
        } else if kind.is_none()
            && let Some(value) = longhand(PropertyId::ListStyleType, c)
        {
            kind = Some(value);
        } else if image_value.is_none()
            && let Some(value) = list_style_image(c)
        {
            image_value = Some(value);
        } else {
            break;
        }
        any = true;
    }
    let none_type = Spec::Kw(ListStyleType::None as u8);
    match nones {
        0 => {}
        1 => {
            if kind.is_none() {
                kind = Some(none_type);
            } else if image_value.is_none() {
                image_value = Some(Spec::None);
            } else {
                return false;
            }
        }
        2 => {
            if kind.is_some() || image_value.is_some() {
                return false;
            }
            kind = Some(none_type);
            image_value = Some(Spec::None);
        }
        _ => return false,
    }
    if !any {
        return false;
    }
    out.push((
        PropertyId::ListStyleType,
        kind.unwrap_or(Spec::Kw(ListStyleType::Disc as u8)),
    ));
    out.push((
        PropertyId::ListStylePosition,
        position.unwrap_or(Spec::Kw(ListStylePosition::Outside as u8)),
    ));
    out.push((
        PropertyId::ListStyleImage,
        image_value.unwrap_or(Spec::None),
    ));
    true
}

/// What one layer of `background` holds besides the colour.
#[derive(Default)]
struct BackgroundLayer {
    image: Option<Spec>,
    repeat: Option<BackgroundRepeat>,
    attachment: Option<BackgroundAttachment>,
    position: Option<(SpecLen, SpecLen)>,
}

/// `<bg-size>` after the slash in `background`: accepted, not kept.
fn background_size(c: &mut Cur) -> bool {
    if c.keyword("cover") || c.keyword("contain") {
        return true;
    }
    let one = |c: &mut Cur| c.keyword("auto") || length(c, true, Range::NonNegative).is_some();
    if !one(c) {
        return false;
    }
    one(c);
    true
}

/// `background`: per layer, in any order, an image, a position (with an
/// optional size after a slash), a repeat style, an attachment and up to
/// two boxes; the last layer may also name the colour (CSS 2.1 section
/// 14.2.1, CSS Backgrounds 3 section 3.10). The colour and the first
/// layer's image, repeat style, attachment and position are kept, and
/// what is left out gets its initial value.
fn background(c: &mut Cur, out: &mut Out) -> bool {
    let mut color_value: Option<Spec> = None;
    let mut first: Option<BackgroundLayer> = None;
    loop {
        // A colour is only allowed in the final layer.
        if color_value.is_some() {
            return false;
        }
        let mut layer = BackgroundLayer::default();
        let mut boxes = 0;
        let mut items = 0;
        while !matches!(c.peek(), None | Some(ComponentValue::Token(Token::Comma))) {
            if layer.image.is_none()
                && let Some(value) = image(c)
            {
                layer.image = Some(value);
            } else if color_value.is_none()
                && let Some(value) = color_spec(c)
            {
                color_value = Some(value);
            } else if layer.repeat.is_none()
                && let Some(value) = repeat_style(c)
            {
                layer.repeat = Some(value);
            } else if layer.attachment.is_none()
                && let Some(value) = attachment(c)
            {
                layer.attachment = Some(value);
            } else if layer.position.is_none()
                && let Some(value) = position(c)
            {
                layer.position = Some(value);
                if c.delim('/') && !background_size(c) {
                    return false;
                }
            } else if boxes < 2
                && c.ident_map(|name| {
                    let mut buffer = [0u8; 12];
                    matches!(
                        calc::lowercase(name, &mut buffer)?,
                        "border-box" | "padding-box" | "content-box" | "text"
                    )
                    .then_some(())
                })
                .is_some()
            {
                // background-origin and background-clip: accepted, not kept.
                boxes += 1;
            } else {
                return false;
            }
            items += 1;
        }
        if items == 0 {
            return false;
        }
        if first.is_none() {
            first = Some(layer);
        }
        if !c.comma() {
            break;
        }
    }
    let layer = first.unwrap_or_default();
    out.push((
        PropertyId::BackgroundColor,
        color_value.unwrap_or(Spec::Color(SpecColor::Rgba(Rgba::TRANSPARENT))),
    ));
    out.push((
        PropertyId::BackgroundImage,
        layer.image.unwrap_or(Spec::None),
    ));
    out.push((
        PropertyId::BackgroundRepeat,
        Spec::Kw(layer.repeat.unwrap_or(BackgroundRepeat::Repeat) as u8),
    ));
    out.push((
        PropertyId::BackgroundAttachment,
        Spec::Kw(layer.attachment.unwrap_or(BackgroundAttachment::Scroll) as u8),
    ));
    out.push((
        PropertyId::BackgroundPosition,
        Spec::Pair(Box::new(
            layer
                .position
                .unwrap_or((SpecLen::Percent(0.0), SpecLen::Percent(0.0))),
        )),
    ));
    true
}

fn text_decoration(c: &mut Cur, out: &mut Out) -> bool {
    let (mut line, mut style, mut color_value) = (None, None, None);
    let mut thickness = false;
    let mut any = false;
    loop {
        if line.is_none()
            && let Some(value) = text_decoration_line(c)
        {
            line = Some(value);
        } else if style.is_none()
            && let Some(value) = keyword_of(c, PropertyId::TextDecorationStyle)
        {
            style = Some(value);
        } else if color_value.is_none()
            && let Some(value) = color_spec(c)
        {
            color_value = Some(value);
        } else if !thickness
            && (c.keyword("auto")
                || c.keyword("from-font")
                || length(c, true, Range::Any).is_some())
        {
            // text-decoration-thickness: accepted, not kept.
            thickness = true;
        } else {
            break;
        }
        any = true;
    }
    if !any {
        return false;
    }
    out.push((PropertyId::TextDecorationLine, line.unwrap_or(Spec::Kw(0))));
    out.push((
        PropertyId::TextDecorationStyle,
        style.unwrap_or(Spec::Kw(TextDecorationStyle::Solid as u8)),
    ));
    out.push((
        PropertyId::TextDecorationColor,
        color_value.unwrap_or(Spec::Color(SpecColor::CurrentColor)),
    ));
    true
}

fn flex(c: &mut Cur, out: &mut Out) -> bool {
    use PropertyId as P;
    if c.keyword("none") {
        out.push((P::FlexGrow, Spec::Num(0.0)));
        out.push((P::FlexShrink, Spec::Num(0.0)));
        out.push((P::FlexBasis, Spec::Auto));
        return true;
    }
    let (mut grow, mut shrink, mut basis) = (None, None, None);
    for _ in 0..3 {
        if grow.is_none() || shrink.is_none() {
            let saved = *c;
            if let Some(value) = number(c) {
                if value < 0.0 {
                    return false;
                }
                if grow.is_none() {
                    grow = Some(value);
                    // A second number directly after is the shrink factor.
                    let saved = *c;
                    match number(c) {
                        Some(value) if value >= 0.0 => shrink = Some(value),
                        Some(_) => return false,
                        None => *c = saved,
                    }
                    continue;
                }
                // A number after the basis, or a third number: only a
                // unitless zero basis fits.
                *c = saved;
            }
        }
        if basis.is_none()
            && let Some(value) = flex_basis(c)
        {
            basis = Some(value);
            continue;
        }
        break;
    }
    if grow.is_none() && basis.is_none() {
        return false;
    }
    out.push((P::FlexGrow, Spec::Num(grow.unwrap_or(1.0))));
    out.push((P::FlexShrink, Spec::Num(shrink.unwrap_or(1.0))));
    // Omitted in the shorthand, the basis is 0, not auto.
    out.push((
        P::FlexBasis,
        basis.unwrap_or(Spec::Len(SpecLen::Percent(0.0))),
    ));
    true
}

fn flex_flow(c: &mut Cur, out: &mut Out) -> bool {
    let (mut direction, mut wrap) = (None, None);
    for _ in 0..2 {
        if direction.is_none()
            && let Some(value) = keyword_of(c, PropertyId::FlexDirection)
        {
            direction = Some(value);
        } else if wrap.is_none()
            && let Some(value) = keyword_of(c, PropertyId::FlexWrap)
        {
            wrap = Some(value);
        }
    }
    if direction.is_none() && wrap.is_none() {
        return false;
    }
    out.push((
        PropertyId::FlexDirection,
        direction.unwrap_or(Spec::Kw(FlexDirection::Row as u8)),
    ));
    out.push((
        PropertyId::FlexWrap,
        wrap.unwrap_or(Spec::Kw(FlexWrap::Nowrap as u8)),
    ));
    true
}

fn shorthand(which: Shorthand, c: &mut Cur, out: &mut Out) -> bool {
    use PropertyId as P;
    let ids = which.longhands();
    match which {
        // `all` only takes the CSS-wide keywords, handled by the caller.
        Shorthand::All => false,
        Shorthand::Margin | Shorthand::Inset => {
            four_sides(c, ids, out, |c| length_or_auto(c, Range::Any))
        }
        Shorthand::Padding => four_sides(c, ids, out, |c| {
            length(c, true, Range::NonNegative).map(Spec::Len)
        }),
        Shorthand::BorderWidth => four_sides(c, ids, out, border_width),
        Shorthand::BorderStyle => four_sides(c, ids, out, |c| keyword_of(c, P::BorderTopStyle)),
        Shorthand::BorderColor => four_sides(c, ids, out, color_spec),
        Shorthand::Border
        | Shorthand::BorderTop
        | Shorthand::BorderRight
        | Shorthand::BorderBottom
        | Shorthand::BorderLeft
        | Shorthand::BorderBlock
        | Shorthand::BorderInline
        | Shorthand::BorderInlineStart
        | Shorthand::BorderInlineEnd => {
            let Some((width, style, color_value)) = border_parts(c) else {
                return false;
            };
            // The longhand lists are grouped as widths, styles, colours.
            let sides = ids.len() / 3;
            for (index, id) in ids.iter().enumerate() {
                let value = match index / sides.max(1) {
                    0 => &width,
                    1 => &style,
                    _ => &color_value,
                };
                out.push((*id, value.clone()));
            }
            true
        }
        Shorthand::BorderRadius => border_radius(c, out),
        Shorthand::Outline => outline(c, out),
        Shorthand::Font => font(c, out),
        Shorthand::ListStyle => list_style(c, out),
        Shorthand::Background => background(c, out),
        Shorthand::TextDecoration => text_decoration(c, out),
        Shorthand::Overflow => two_sides(c, ids, out, overflow_keyword),
        Shorthand::Flex => flex(c, out),
        Shorthand::FlexFlow => flex_flow(c, out),
        Shorthand::Gap => two_sides(c, ids, out, gap),
        Shorthand::PlaceContent => {
            let Some(align) = align_content(c) else {
                return false;
            };
            let justify = match justify_content(c) {
                Some(value) => value,
                // One value: it must also be a valid justify-content.
                None => match &align {
                    Spec::Kw(index) => {
                        let keyword = AlignContent::from_index(*index).as_css();
                        match JustifyContent::from_css(keyword) {
                            Some(value) => Spec::Kw(value as u8),
                            None => Spec::Kw(JustifyContent::Start as u8),
                        }
                    }
                    _ => return false,
                },
            };
            out.push((P::AlignContent, align));
            out.push((P::JustifyContent, justify));
            true
        }
        Shorthand::PlaceItems | Shorthand::PlaceSelf => {
            let is_self = which == Shorthand::PlaceSelf;
            let Some(align) = align_items(c, is_self) else {
                return false;
            };
            let justify = match justify_self(c) {
                Some(value) => value,
                None => match &align {
                    Spec::Kw(index) => {
                        let keyword = AlignItems::from_index(*index).as_css();
                        Spec::Kw(
                            JustifyContent::from_css(keyword).unwrap_or(JustifyContent::Normal)
                                as u8,
                        )
                    }
                    _ => return false,
                },
            };
            let [align_id, justify_id] = ids else {
                return false;
            };
            out.push((*align_id, align));
            out.push((*justify_id, justify));
            true
        }
        Shorthand::MarginBlock
        | Shorthand::MarginInline
        | Shorthand::InsetBlock
        | Shorthand::InsetInline => two_sides(c, ids, out, |c| length_or_auto(c, Range::Any)),
        Shorthand::PaddingBlock | Shorthand::PaddingInline => two_sides(c, ids, out, |c| {
            length(c, true, Range::NonNegative).map(Spec::Len)
        }),
        Shorthand::BorderBlockWidth | Shorthand::BorderInlineWidth => {
            two_sides(c, ids, out, border_width)
        }
        Shorthand::BorderBlockStyle | Shorthand::BorderInlineStyle => {
            two_sides(c, ids, out, |c| keyword_of(c, P::BorderTopStyle))
        }
        Shorthand::BorderBlockColor | Shorthand::BorderInlineColor => {
            two_sides(c, ids, out, color_spec)
        }
    }
}

// ----- entry points -----

/// Parses the value of a declaration, appending one entry per longhand it
/// sets. Returns false (and appends nothing) if the value is not valid for
/// the property.
pub(crate) fn parse_value(
    name: PropertyName,
    values: &[ComponentValue],
    arena: &CssArena,
    out: &mut Out,
) -> bool {
    parse_value_in(name, values, arena, &ParseContext::NONE, out)
}

/// The names of the properties whose declarations take a number for a
/// length in quirks mode (CSS Values 4, appendix C). It is the name as
/// written that counts: `margin` is in, `margin-block` and the `border`
/// shorthand are not.
const QUIRKY_LENGTH_PROPERTIES: [&str; 33] = [
    "background-position",
    "border-bottom-width",
    "border-left-width",
    "border-right-width",
    "border-spacing",
    "border-top-width",
    "border-width",
    "bottom",
    "clip",
    "font-size",
    "height",
    "left",
    "letter-spacing",
    "margin",
    "margin-bottom",
    "margin-left",
    "margin-right",
    "margin-top",
    "max-height",
    "max-width",
    "min-height",
    "min-width",
    "padding",
    "padding-bottom",
    "padding-left",
    "padding-right",
    "padding-top",
    "right",
    "text-indent",
    "top",
    "vertical-align",
    "width",
    "word-spacing",
];

/// The same for hex colours written without `#` (CSS Color 4, appendix B).
const QUIRKY_COLOR_PROPERTIES: [&str; 7] = [
    "background-color",
    "border-bottom-color",
    "border-color",
    "border-left-color",
    "border-right-color",
    "border-top-color",
    "color",
];

/// Which quirks a declaration of the property called `name` (lowercase)
/// gets in a quirks-mode document: quirky lengths, quirky colours.
pub(crate) fn quirks_of(name: &str) -> (bool, bool) {
    (
        QUIRKY_LENGTH_PROPERTIES.binary_search(&name).is_ok(),
        QUIRKY_COLOR_PROPERTIES.binary_search(&name).is_ok(),
    )
}

/// As [`parse_value`], for a declaration in a known place: `cx` has the
/// base address of its `url()` values and the quirks that apply to it.
pub(crate) fn parse_value_in(
    name: PropertyName,
    values: &[ComponentValue],
    arena: &CssArena,
    cx: &ParseContext,
    out: &mut Out,
) -> bool {
    let mut c = Cur::top_level(values, arena, cx);
    // A CSS-wide keyword on its own is valid for every property.
    let saved = c;
    if let Some(wide) = c.ident_map(Wide::from_css)
        && c.at_end()
    {
        match name {
            PropertyName::Longhand(id) => out.push((id, Spec::Wide(wide))),
            PropertyName::Shorthand(which) => {
                out.extend(which.longhands().iter().map(|id| (*id, Spec::Wide(wide))));
            }
        }
        return true;
    }
    c = saved;
    let start = out.len();
    let ok = match name {
        PropertyName::Longhand(id) => match longhand(id, &mut c) {
            Some(spec) => {
                out.push((id, spec));
                true
            }
            None => false,
        },
        PropertyName::Shorthand(which) => shorthand(which, &mut c, out),
    };
    if ok && c.at_end() {
        true
    } else {
        out.truncate(start);
        false
    }
}

/// True if `values` contain `var()` or `env()` anywhere.
pub(crate) fn has_substitution(values: &[ComponentValue], arena: &CssArena) -> bool {
    let mut stack: Vec<&[ComponentValue]> = vec![values];
    while let Some(slice) = stack.pop() {
        for value in slice {
            match value {
                ComponentValue::Function { name, args } => {
                    let name = arena.str(*name);
                    if name.eq_ignore_ascii_case("var") || name.eq_ignore_ascii_case("env") {
                        return true;
                    }
                    stack.push(arena.values(*args));
                }
                ComponentValue::SimpleBlock { body, .. } => stack.push(arena.values(*body)),
                ComponentValue::Token(_) => {}
            }
        }
    }
    false
}

/// Whether a declaration would be accepted: the test behind `@supports`.
/// `quirks` is true for a rule in a quirks-mode document, where the
/// quirky lengths and colours count ("must be valid ... when parsing the
/// affected properties in the @supports rule").
pub(crate) fn supports_declaration(
    name: &str,
    values: &[ComponentValue],
    arena: &CssArena,
    quirks: bool,
) -> bool {
    if name.starts_with("--") {
        return name.len() > 2;
    }
    let lower = name.to_ascii_lowercase();
    let Some(property) = crate::properties::lookup(&lower) else {
        return false;
    };
    if has_substitution(values, arena) {
        return true;
    }
    let (quirky_length, quirky_color) = if quirks {
        quirks_of(&lower)
    } else {
        (false, false)
    };
    let cx = ParseContext {
        quirky_length,
        quirky_color,
        ..ParseContext::NONE
    };
    let mut out = Vec::new();
    parse_value_in(property, values, arena, &cx, &mut out)
}

/// A number, for media queries.
pub(crate) fn media_number(c: &mut Cur) -> Option<f32> {
    number(c)
}

/// Parses a length for a media query: no percentages.
pub(crate) fn media_length(c: &mut Cur) -> Option<SpecLen> {
    length(c, false, Range::Any)
}

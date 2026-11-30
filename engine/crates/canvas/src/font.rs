//! The CSS `font` shorthand (CSS Fonts 4 §2.8) as the canvas `font`
//! attribute takes it, and the CSS `<length>`s of `letterSpacing`,
//! `wordSpacing` and `filter`, parsed with `feather-css`.

use feather_css::{ComponentValue, CssArena, Token, parse_component_value_list};

use crate::state::FontStretch;

/// The font size relative sizes (`em`, `%`, `larger`) resolve against when
/// the canvas has no element style: the default `10px sans-serif`.
pub const DEFAULT_FONT_SIZE: f64 = 10.0;

/// Largest font size kept, in px; larger sizes are clamped.
pub const MAX_FONT_SIZE: f64 = 10_000.0;

/// A CSS length unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LengthUnit {
    /// `px`
    Px,
    /// `em`: the font size.
    Em,
    /// `rem`: the root font size (the default 10px here).
    Rem,
    /// `ex`: half the font size.
    Ex,
    /// `ch`: half the font size.
    Ch,
    /// `pt`
    Pt,
    /// `pc`
    Pc,
    /// `in`
    In,
    /// `cm`
    Cm,
    /// `mm`
    Mm,
    /// `q`
    Q,
}

impl LengthUnit {
    fn parse(unit: &str) -> Option<Self> {
        Some(match unit.to_ascii_lowercase().as_str() {
            "px" => Self::Px,
            "em" => Self::Em,
            "rem" => Self::Rem,
            "ex" => Self::Ex,
            "ch" => Self::Ch,
            "pt" => Self::Pt,
            "pc" => Self::Pc,
            "in" => Self::In,
            "cm" => Self::Cm,
            "mm" => Self::Mm,
            "q" => Self::Q,
            _ => return None,
        })
    }

    /// The unit as CSS writes it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Px => "px",
            Self::Em => "em",
            Self::Rem => "rem",
            Self::Ex => "ex",
            Self::Ch => "ch",
            Self::Pt => "pt",
            Self::Pc => "pc",
            Self::In => "in",
            Self::Cm => "cm",
            Self::Mm => "mm",
            Self::Q => "q",
        }
    }

    /// `value` in this unit as px, with `font_size` for the relative units.
    pub fn to_px(self, value: f64, font_size: f64) -> f64 {
        // Multiplied before dividing, so that 12pt is exactly 16px.
        let (mul, div) = match self {
            Self::Px => (1.0, 1.0),
            Self::Em => (font_size, 1.0),
            Self::Rem => (DEFAULT_FONT_SIZE, 1.0),
            Self::Ex | Self::Ch => (font_size, 2.0),
            Self::Pt => (96.0, 72.0),
            Self::Pc => (16.0, 1.0),
            Self::In => (96.0, 1.0),
            Self::Cm => (96.0, 2.54),
            Self::Mm => (96.0, 25.4),
            Self::Q => (96.0, 101.6),
        };
        value * mul / div
    }
}

/// Formats a CSS number the shortest way that reads back the same: `10`,
/// `12.5`, never `-0`.
pub(crate) fn format_number(v: f64) -> String {
    if v == 0.0 || !v.is_finite() {
        return "0".to_owned();
    }
    format!("{v}")
}

/// A CSS `<length>` from one token: a dimension with a length unit, or a
/// unitless zero. Returns the number and its unit.
pub(crate) fn token_length(token: &Token, arena: &CssArena) -> Option<(f64, LengthUnit)> {
    match *token {
        Token::Dimension { num, unit } => {
            let value = arena.number(num).value;
            let unit = LengthUnit::parse(arena.str(unit))?;
            value.is_finite().then_some((value, unit))
        }
        Token::Number(num) if arena.number(num).value == 0.0 => Some((0.0, LengthUnit::Px)),
        _ => None,
    }
}

/// Parses a whole string as one CSS `<length>` (`letterSpacing`,
/// `wordSpacing`).
pub(crate) fn parse_length(input: &str) -> Option<(f64, LengthUnit)> {
    let list = parse_component_value_list(input);
    let values = non_whitespace(list.slice());
    match values.as_slice() {
        [ComponentValue::Token(t)] => token_length(t, &list.arena),
        _ => None,
    }
}

pub(crate) fn non_whitespace(values: &[ComponentValue]) -> Vec<ComponentValue> {
    values
        .iter()
        .copied()
        .filter(|v| !matches!(v, ComponentValue::Token(Token::Whitespace)))
        .collect()
}

/// `font-style`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FontStyle {
    /// `normal`
    #[default]
    Normal,
    /// `italic`
    Italic,
    /// `oblique`
    Oblique,
}

/// A parsed canvas font: the computed values of the `font` shorthand.
#[derive(Clone, Debug, PartialEq)]
pub struct CanvasFont {
    /// `font-style`.
    pub style: FontStyle,
    /// `font-variant: small-caps`.
    pub small_caps: bool,
    /// `font-weight` from 1 to 1000 (400 is `normal`, 700 `bold`).
    pub weight: f64,
    /// `font-stretch` (`font-width`) keyword.
    pub stretch: FontStretch,
    /// `font-size` in px.
    pub size: f64,
    /// `font-family`, in order, names without quotes.
    pub families: Vec<String>,
    /// The serialisation the `font` getter returns.
    css: String,
}

impl Default for CanvasFont {
    fn default() -> Self {
        Self {
            style: FontStyle::Normal,
            small_caps: false,
            weight: 400.0,
            stretch: FontStretch::Normal,
            size: DEFAULT_FONT_SIZE,
            families: vec!["sans-serif".to_owned()],
            css: "10px sans-serif".to_owned(),
        }
    }
}

const SYSTEM_FONTS: [&str; 6] = [
    "caption",
    "icon",
    "menu",
    "message-box",
    "small-caption",
    "status-bar",
];

const CSS_WIDE: [&str; 6] = [
    "inherit",
    "initial",
    "unset",
    "revert",
    "revert-layer",
    "default",
];

impl CanvasFont {
    /// The `font` attribute's value: style, variant, weight and stretch when
    /// they are not `normal`, the size in px, and the families.
    pub fn css(&self) -> &str {
        &self.css
    }

    /// Parses a CSS `font` shorthand value, resolving relative sizes against
    /// `base_size`. `None` if it is not a valid value (the canvas then keeps
    /// its font). CSS-wide keywords are not valid here, and `line-height` is
    /// checked but has no effect on canvas text.
    pub fn parse(input: &str, base_size: f64) -> Option<Self> {
        let list = parse_component_value_list(input);
        let arena = &list.arena;
        let values = list.slice();
        let ident = |v: &ComponentValue| match v {
            ComponentValue::Token(Token::Ident(id)) => Some(arena.str(*id).to_ascii_lowercase()),
            _ => None,
        };
        let mut i = 0usize;
        let skip_ws = |i: &mut usize| {
            while matches!(
                values.get(*i),
                Some(ComponentValue::Token(Token::Whitespace))
            ) {
                *i += 1;
            }
        };
        skip_ws(&mut i);

        // A system font keyword alone.
        let rest = non_whitespace(&values[i.min(values.len())..]);
        if let [only] = rest.as_slice()
            && let Some(name) = ident(only)
        {
            if SYSTEM_FONTS.contains(&name.as_str()) {
                return Some(Self::finish(
                    FontStyle::Normal,
                    false,
                    400.0,
                    None,
                    FontStretch::Normal,
                    13.0,
                    vec![("system-ui".to_owned(), false)],
                ));
            }
            if CSS_WIDE.contains(&name.as_str()) {
                return None;
            }
        }

        let mut style: Option<FontStyle> = None;
        let mut small_caps: Option<bool> = None;
        let mut weight: Option<(f64, Option<String>)> = None;
        let mut stretch: Option<FontStretch> = None;
        let mut prefix_count = 0usize;

        // Up to four of style, variant, weight and stretch, in any order.
        loop {
            skip_ws(&mut i);
            let value = values.get(i)?;
            if prefix_count >= 4 {
                break;
            }
            if let Some(name) = ident(value) {
                match name.as_str() {
                    "normal" => {}
                    "italic" | "oblique" => {
                        if style.is_some() {
                            return None;
                        }
                        style = Some(if name == "italic" {
                            FontStyle::Italic
                        } else {
                            FontStyle::Oblique
                        });
                        if name == "oblique" {
                            // An optional angle within -90deg..=90deg.
                            let mut j = i + 1;
                            skip_ws(&mut j);
                            if let Some(ComponentValue::Token(Token::Dimension { num, unit })) =
                                values.get(j)
                            {
                                let deg = angle_degrees(arena.number(*num).value, arena.str(*unit));
                                if let Some(deg) = deg {
                                    if !(-90.0..=90.0).contains(&deg) {
                                        return None;
                                    }
                                    i = j;
                                }
                            }
                        }
                    }
                    "small-caps" => {
                        if small_caps.is_some() {
                            return None;
                        }
                        small_caps = Some(true);
                    }
                    "bold" | "bolder" | "lighter" => {
                        if weight.is_some() {
                            return None;
                        }
                        let w = match name.as_str() {
                            "bold" | "bolder" => 700.0,
                            _ => 100.0,
                        };
                        weight = Some((w, Some(name.clone())));
                    }
                    other => {
                        if let Some(s) = FontStretch::from_css_str(other) {
                            if stretch.is_some() {
                                return None;
                            }
                            stretch = Some(s);
                        } else {
                            break;
                        }
                    }
                }
                prefix_count += 1;
                i += 1;
                continue;
            }
            if let ComponentValue::Token(Token::Number(num)) = value {
                let n = arena.number(*num);
                if n.value == 0.0 {
                    // A unitless zero is a size, not a weight.
                    break;
                }
                if weight.is_some() || !(1.0..=1000.0).contains(&n.value) {
                    return None;
                }
                weight = Some((n.value, Some(format_number(n.value))));
                prefix_count += 1;
                i += 1;
                continue;
            }
            break;
        }

        // font-size.
        skip_ws(&mut i);
        let size = match values.get(i)? {
            ComponentValue::Token(Token::Percentage(num)) => {
                let v = arena.number(*num).value;
                (v >= 0.0).then_some(base_size * v / 100.0)?
            }
            ComponentValue::Token(t @ (Token::Dimension { .. } | Token::Number(_))) => {
                let (v, unit) = token_length(t, arena)?;
                if v < 0.0 {
                    return None;
                }
                unit.to_px(v, base_size)
            }
            other => match ident(other)?.as_str() {
                "xx-small" => 9.0,
                "x-small" => 10.0,
                "small" => 13.0,
                "medium" => 16.0,
                "large" => 18.0,
                "x-large" => 24.0,
                "xx-large" => 32.0,
                "xxx-large" => 48.0,
                "larger" => base_size * 1.2,
                "smaller" => base_size / 1.2,
                _ => return None,
            },
        };
        if !size.is_finite() {
            return None;
        }
        i += 1;

        // [ / line-height ]?
        skip_ws(&mut i);
        if matches!(
            values.get(i),
            Some(ComponentValue::Token(Token::Delim('/')))
        ) {
            i += 1;
            skip_ws(&mut i);
            let ok = match values.get(i)? {
                ComponentValue::Token(Token::Number(num) | Token::Percentage(num)) => {
                    arena.number(*num).value >= 0.0
                }
                ComponentValue::Token(t @ Token::Dimension { .. }) => {
                    token_length(t, arena).is_some_and(|(v, _)| v >= 0.0)
                }
                other => ident(other).as_deref() == Some("normal"),
            };
            if !ok {
                return None;
            }
            i += 1;
        }

        // font-family: a comma-separated list of strings or ident sequences.
        let mut families: Vec<(String, bool)> = Vec::new();
        let mut current: Vec<String> = Vec::new();
        let mut current_string: Option<String> = None;
        let close = |current: &mut Vec<String>,
                     current_string: &mut Option<String>,
                     families: &mut Vec<(String, bool)>|
         -> Option<()> {
            if let Some(s) = current_string.take() {
                if !current.is_empty() {
                    return None;
                }
                families.push((s, true));
                return Some(());
            }
            if current.is_empty() {
                return None;
            }
            let first = current[0].to_ascii_lowercase();
            if CSS_WIDE.contains(&first.as_str()) && current.len() == 1 {
                return None;
            }
            families.push((current.join(" "), false));
            current.clear();
            Some(())
        };
        for value in &values[i.min(values.len())..] {
            match value {
                ComponentValue::Token(Token::Whitespace) => {}
                ComponentValue::Token(Token::Comma) => {
                    close(&mut current, &mut current_string, &mut families)?;
                }
                ComponentValue::Token(Token::String(id)) => {
                    if current_string.is_some() || !current.is_empty() {
                        return None;
                    }
                    current_string = Some(arena.str(*id).to_owned());
                }
                ComponentValue::Token(Token::Ident(id)) => {
                    if current_string.is_some() {
                        return None;
                    }
                    current.push(arena.str(*id).to_owned());
                }
                _ => return None,
            }
            if families.len() > 64 {
                return None;
            }
        }
        close(&mut current, &mut current_string, &mut families)?;

        let (weight, weight_text) = weight.unwrap_or((400.0, None));
        Some(Self::finish(
            style.unwrap_or_default(),
            small_caps.unwrap_or(false),
            weight,
            weight_text,
            stretch.unwrap_or_default(),
            size.min(MAX_FONT_SIZE),
            families,
        ))
    }

    fn finish(
        style: FontStyle,
        small_caps: bool,
        weight: f64,
        weight_text: Option<String>,
        stretch: FontStretch,
        size: f64,
        families: Vec<(String, bool)>,
    ) -> Self {
        let mut css = String::new();
        let mut push = |s: &str| {
            if !css.is_empty() {
                css.push(' ');
            }
            css.push_str(s);
        };
        match style {
            FontStyle::Normal => {}
            FontStyle::Italic => push("italic"),
            FontStyle::Oblique => push("oblique"),
        }
        if small_caps {
            push("small-caps");
        }
        if weight != 400.0
            && let Some(text) = &weight_text
        {
            push(text);
        }
        if stretch != FontStretch::Normal {
            push(stretch.as_str());
        }
        push(&format!("{}px", format_number(size)));
        let family_css: Vec<String> = families
            .iter()
            .map(|(name, quoted)| {
                if *quoted {
                    serialize_string(name)
                } else {
                    name.clone()
                }
            })
            .collect();
        push(&family_css.join(", "));
        Self {
            style,
            small_caps,
            weight,
            stretch,
            size,
            families: families.into_iter().map(|(name, _)| name).collect(),
            css,
        }
    }
}

/// CSSOM "serialize a string": double quotes, with `"` and `\` escaped and
/// control characters as code points.
fn serialize_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\0' => out.push('\u{FFFD}'),
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '\u{1}'..='\u{1f}' | '\u{7f}' => out.push_str(&format!("\\{:x} ", u32::from(c))),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

/// An angle in degrees, or `None` if `unit` is not an angle unit.
pub(crate) fn angle_degrees(value: f64, unit: &str) -> Option<f64> {
    let factor = match unit.to_ascii_lowercase().as_str() {
        "deg" => 1.0,
        "rad" => 180.0 / std::f64::consts::PI,
        "grad" => 0.9,
        "turn" => 360.0,
        _ => return None,
    };
    let deg = value * factor;
    deg.is_finite().then_some(deg)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn css(input: &str) -> Option<String> {
        CanvasFont::parse(input, DEFAULT_FONT_SIZE).map(|f| f.css().to_owned())
    }

    #[test]
    fn shorthand_serialises_like_the_wpt_expectations() {
        assert_eq!(css("20px serif").as_deref(), Some("20px serif"));
        assert_eq!(
            css("small-caps italic 400 12px/2 Unknown Font, sans-serif").as_deref(),
            Some("italic small-caps 12px Unknown Font, sans-serif")
        );
        assert_eq!(
            css("small-caps italic 700 12px/2 \"Unknown Font #2\", sans-serif").as_deref(),
            Some("italic small-caps 700 12px \"Unknown Font #2\", sans-serif")
        );
        assert_eq!(css("bold 10px serif").as_deref(), Some("bold 10px serif"));
        assert_eq!(css("50% serif").as_deref(), Some("5px serif"));
        assert_eq!(css("2em serif").as_deref(), Some("20px serif"));
        assert_eq!(css("12pt serif").as_deref(), Some("16px serif"));
        assert_eq!(css("1in serif").as_deref(), Some("96px serif"));
        assert_eq!(css("medium serif").as_deref(), Some("16px serif"));
        assert_eq!(
            css("condensed 10px Arial").as_deref(),
            Some("condensed 10px Arial")
        );
        assert_eq!(
            css("oblique 10deg 10px Arial").as_deref(),
            Some("oblique 10px Arial")
        );
        assert_eq!(
            css("normal normal normal normal 10px a").as_deref(),
            Some("10px a")
        );
        assert_eq!(css("0 serif").as_deref(), Some("0px serif"));
        assert_eq!(css("10.5px  'A\"b'").as_deref(), Some("10.5px \"A\\\"b\""));
    }

    #[test]
    fn invalid_shorthands_are_rejected() {
        for bad in [
            "",
            "serif",
            "10px",
            "inherit",
            "initial",
            "10px inherit",
            "-1px serif",
            "bold bold 10px serif",
            "italic oblique 10px serif",
            "normal normal normal normal normal 10px serif",
            "10px/ serif",
            "10px/-1 serif",
            "10px serif,",
            "10px ,serif",
            "10px \"a\" b",
            "10px 5",
            "1001 10px serif",
            "10vw serif",
            "oblique 100deg 10px serif",
        ] {
            assert_eq!(css(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn computed_values() {
        let f =
            CanvasFont::parse("italic bold ultra-expanded 20px Ahem, sans-serif", 10.0).unwrap();
        assert_eq!(f.style, FontStyle::Italic);
        assert_eq!(f.weight, 700.0);
        assert_eq!(f.stretch, FontStretch::UltraExpanded);
        assert_eq!(f.size, 20.0);
        assert_eq!(f.families, ["Ahem", "sans-serif"]);
        let f = CanvasFont::parse("lighter larger x", 10.0).unwrap();
        assert_eq!((f.weight, f.size), (100.0, 12.0));
        let sys = CanvasFont::parse("caption", 10.0).unwrap();
        assert_eq!(sys.families, ["system-ui"]);
    }

    #[test]
    fn lengths() {
        assert_eq!(parse_length(" 10px "), Some((10.0, LengthUnit::Px)));
        assert_eq!(parse_length("1.5em"), Some((1.5, LengthUnit::Em)));
        assert_eq!(parse_length("0"), Some((0.0, LengthUnit::Px)));
        assert_eq!(parse_length("-2PX"), Some((-2.0, LengthUnit::Px)));
        assert_eq!(parse_length("5"), None);
        assert_eq!(parse_length("5%"), None);
        assert_eq!(parse_length("5px 6px"), None);
        assert_eq!(parse_length("calc(5px)"), None);
        assert_eq!(LengthUnit::Em.to_px(2.0, 20.0), 40.0);
        assert_eq!(format_number(-0.0), "0");
        assert_eq!(format_number(12.5), "12.5");
    }
}

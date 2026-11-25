//! CSS Color Module Level 3, 4, and Level 5 (`device-cmyk`, `light-dark`) parser and serializer.

use std::fmt;

use crate::arena::CssArena;
use crate::parser::{ComponentValue, parse_component_value_list_with_options};
use crate::tokenizer::Token;

/// Maximum nesting depth for recursive color functions such as `light-dark()`.
const MAX_COLOR_DEPTH: usize = 16;

/// Predefined CSS Color Level 4 color spaces accepted by `color(...)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PredefinedColorSpace {
    /// `srgb`
    Srgb,
    /// `srgb-linear`
    SrgbLinear,
    /// `display-p3`
    DisplayP3,
    /// `a98-rgb`
    A98Rgb,
    /// `prophoto-rgb`
    ProphotoRgb,
    /// `rec2020`
    Rec2020,
    /// `xyz-d50`
    XyzD50,
    /// `xyz-d65` (also canonical form of `xyz`)
    XyzD65,
}

impl PredefinedColorSpace {
    /// Canonical CSS Color 4 identifier for this color space.
    #[inline]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Srgb => "srgb",
            Self::SrgbLinear => "srgb-linear",
            Self::DisplayP3 => "display-p3",
            Self::A98Rgb => "a98-rgb",
            Self::ProphotoRgb => "prophoto-rgb",
            Self::Rec2020 => "rec2020",
            Self::XyzD50 => "xyz-d50",
            Self::XyzD65 => "xyz-d65",
        }
    }

    fn from_ident(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "srgb" => Some(Self::Srgb),
            "srgb-linear" => Some(Self::SrgbLinear),
            "display-p3" => Some(Self::DisplayP3),
            "a98-rgb" => Some(Self::A98Rgb),
            "prophoto-rgb" => Some(Self::ProphotoRgb),
            "rec2020" => Some(Self::Rec2020),
            "xyz-d50" => Some(Self::XyzD50),
            "xyz" | "xyz-d65" => Some(Self::XyzD65),
            _ => None,
        }
    }
}

/// Parsed CSS `<color>` value.
#[derive(Debug, Clone, PartialEq)]
pub enum Color {
    /// `currentcolor` keyword.
    CurrentColor,
    /// Legacy / sRGB color (`r`, `g`, `b` in `0.0..=255.0`, `alpha` in `0.0..=1.0`, `None` = `none`).
    Srgb {
        /// Red channel (`0.0..=255.0`), or `None` if specified as `none`.
        r: Option<f64>,
        /// Green channel (`0.0..=255.0`), or `None` if specified as `none`.
        g: Option<f64>,
        /// Blue channel (`0.0..=255.0`), or `None` if specified as `none`.
        b: Option<f64>,
        /// Alpha channel (`0.0..=1.0`), or `None` if specified as `none`.
        alpha: Option<f64>,
    },
    /// CIE Lab color (`lab(L a b / alpha)`).
    Lab {
        /// Lightness (`0..=100` nominal).
        l: Option<f64>,
        /// `a` axis (`100% = 125`).
        a: Option<f64>,
        /// `b` axis (`100% = 125`).
        b: Option<f64>,
        /// Alpha (`0.0..=1.0`).
        alpha: Option<f64>,
    },
    /// CIE LCH color (`lch(L C H / alpha)`).
    Lch {
        /// Lightness (`0..=100` nominal).
        l: Option<f64>,
        /// Chroma (`100% = 150`).
        c: Option<f64>,
        /// Hue angle in degrees `[0, 360)`.
        h: Option<f64>,
        /// Alpha (`0.0..=1.0`).
        alpha: Option<f64>,
    },
    /// Oklab color (`oklab(L a b / alpha)`).
    Oklab {
        /// Lightness (`100% = 1.0`).
        l: Option<f64>,
        /// `a` axis (`100% = 0.4`).
        a: Option<f64>,
        /// `b` axis (`100% = 0.4`).
        b: Option<f64>,
        /// Alpha (`0.0..=1.0`).
        alpha: Option<f64>,
    },
    /// Oklch color (`oklch(L C H / alpha)`).
    Oklch {
        /// Lightness (`100% = 1.0`).
        l: Option<f64>,
        /// Chroma (`100% = 0.4`).
        c: Option<f64>,
        /// Hue angle in degrees `[0, 360)`.
        h: Option<f64>,
        /// Alpha (`0.0..=1.0`).
        alpha: Option<f64>,
    },
    /// Predefined color space function `color(<space> c1 c2 c3 / alpha)`.
    ColorFunction {
        /// Predefined color space.
        space: PredefinedColorSpace,
        /// Three channel coordinates (`100% = 1.0`).
        channels: [Option<f64>; 3],
        /// Alpha (`0.0..=1.0`).
        alpha: Option<f64>,
    },
    /// Custom dashed-ident color profile `color(--profile c1 ... / alpha)`.
    CustomProfile {
        /// Profile dashed-ident (e.g. `"--valid"`).
        profile: String,
        /// Channel values (`100% = 1.0`).
        channels: Vec<Option<f64>>,
        /// Alpha (`0.0..=1.0`).
        alpha: Option<f64>,
    },
    /// CSS Color Level 5 `device-cmyk(c m y k / alpha)` (clamped to `0.0..=1.0`).
    DeviceCmyk {
        /// Cyan, magenta, yellow, black channels in `0.0..=1.0`.
        channels: [Option<f64>; 4],
        /// Alpha (`0.0..=1.0`).
        alpha: Option<f64>,
    },
    /// CSS Color Level 5 `light-dark(<light-color>, <dark-color>)`.
    LightDark {
        /// Color selected in light color scheme.
        light: Box<Color>,
        /// Color selected in dark color scheme.
        dark: Box<Color>,
    },
}

impl Color {
    /// Serializes this color to a CSS Color Level 4 string representation.
    pub fn to_css_string(&self) -> String {
        self.to_string()
    }

    /// Serializes this color using CSS Color Level 5 `color(srgb ...)` form when appropriate
    /// (used for `light-dark()` sub-colors in `color_functions_5.json`).
    pub fn to_css_color5_component_string(&self) -> String {
        match self {
            Self::Srgb { r, g, b, alpha } => {
                let norm = |c: Option<f64>| c.map(|v| v / 255.0);
                format_color_fn("srgb", &[norm(*r), norm(*g), norm(*b)], *alpha)
            }
            other => other.to_css_string(),
        }
    }
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CurrentColor => f.write_str("currentcolor"),
            Self::Srgb { r, g, b, alpha } => {
                let rs = fmt_channel_or_zero(*r);
                let gs = fmt_channel_or_zero(*g);
                let bs = fmt_channel_or_zero(*b);
                match *alpha {
                    Some(a) if (a - 1.0).abs() <= 1e-9 => write!(f, "rgb({rs}, {gs}, {bs})"),
                    Some(a) => write!(f, "rgba({rs}, {gs}, {bs}, {})", fmt_num(a)),
                    None => write!(f, "rgba({rs}, {gs}, {bs}, none)"),
                }
            }
            Self::Lab { l, a, b, alpha } => {
                write!(f, "{}", format_space_fn("lab", &[*l, *a, *b], *alpha))
            }
            Self::Lch { l, c, h, alpha } => {
                write!(f, "{}", format_space_fn("lch", &[*l, *c, *h], *alpha))
            }
            Self::Oklab { l, a, b, alpha } => {
                write!(f, "{}", format_space_fn("oklab", &[*l, *a, *b], *alpha))
            }
            Self::Oklch { l, c, h, alpha } => {
                write!(f, "{}", format_space_fn("oklch", &[*l, *c, *h], *alpha))
            }
            Self::ColorFunction {
                space,
                channels,
                alpha,
            } => write!(f, "{}", format_color_fn(space.name(), channels, *alpha)),
            Self::CustomProfile {
                profile,
                channels,
                alpha,
            } => write!(f, "{}", format_color_fn(profile, channels, *alpha)),
            Self::DeviceCmyk { channels, alpha } => {
                write!(f, "{}", format_color_fn("device-cmyk", channels, *alpha))
            }
            Self::LightDark { light, dark } => {
                write!(f, "light-dark({light}, {dark})")
            }
        }
    }
}

/// Parses a CSS `<color>` value (named, hex, `rgb`/`rgba`, `hsl`/`hsla`, `hwb`, `lab`, `lch`,
/// `oklab`, `oklch`, `color(...)`, `device-cmyk(...)`, and `light-dark(...)`).
pub fn parse_color(input: &str) -> Option<Color> {
    let list = parse_component_value_list_with_options(input, false);
    parse_color_from_values(list.slice(), &list.arena)
}

/// Parses a CSS `<color>` from a slice of [`ComponentValue`]s in an arena.
pub fn parse_color_from_values(values: &[ComponentValue], arena: &CssArena) -> Option<Color> {
    parse_color_inner(values, arena, 0)
}

fn parse_color_inner(values: &[ComponentValue], arena: &CssArena, depth: usize) -> Option<Color> {
    if depth > MAX_COLOR_DEPTH {
        return None;
    }
    let trimmed = trim_ws(values);
    if trimmed.len() != 1 {
        return None;
    }
    match trimmed[0] {
        ComponentValue::Token(Token::Ident(id)) => parse_named_color(arena.str(id)),
        ComponentValue::Token(Token::Hash(id) | Token::IdHash(id)) => {
            parse_hex_color(arena.str(id))
        }
        ComponentValue::Function { name, args } => {
            let fn_name = arena.str(name).to_ascii_lowercase();
            let arg_vals = arena.values(args);
            match fn_name.as_str() {
                "rgb" | "rgba" => parse_rgb_fn(arg_vals, arena),
                "hsl" | "hsla" => parse_hsl_fn(arg_vals, arena),
                "hwb" => parse_hwb_fn(arg_vals, arena),
                "lab" => parse_lab_fn(arg_vals, arena, 100.0, 125.0, false),
                "oklab" => parse_lab_fn(arg_vals, arena, 1.0, 0.4, true),
                "lch" => parse_lch_fn(arg_vals, arena, 100.0, 150.0, false),
                "oklch" => parse_lch_fn(arg_vals, arena, 1.0, 0.4, true),
                "color" => parse_color_fn(arg_vals, arena),
                "device-cmyk" => parse_device_cmyk_fn(arg_vals, arena),
                "light-dark" => parse_light_dark_fn(arg_vals, arena, depth + 1),
                _ => None,
            }
        }
        _ => None,
    }
}

fn parse_hex_color(hex: &str) -> Option<Color> {
    let bytes = hex.as_bytes();
    if !bytes.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    let hex_val = |b: u8| -> u8 {
        match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ => 0,
        }
    };
    let pair = |hi: u8, lo: u8| -> f64 { f64::from((hex_val(hi) << 4) | hex_val(lo)) };
    let dup = |d: u8| -> f64 { f64::from(hex_val(d) * 17) };

    let (r, g, b, a) = match bytes.len() {
        3 => (dup(bytes[0]), dup(bytes[1]), dup(bytes[2]), 1.0),
        4 => (
            dup(bytes[0]),
            dup(bytes[1]),
            dup(bytes[2]),
            dup(bytes[3]) / 255.0,
        ),
        6 => (
            pair(bytes[0], bytes[1]),
            pair(bytes[2], bytes[3]),
            pair(bytes[4], bytes[5]),
            1.0,
        ),
        8 => (
            pair(bytes[0], bytes[1]),
            pair(bytes[2], bytes[3]),
            pair(bytes[4], bytes[5]),
            pair(bytes[6], bytes[7]) / 255.0,
        ),
        _ => return None,
    };

    Some(Color::Srgb {
        r: Some(r),
        g: Some(g),
        b: Some(b),
        alpha: Some(a),
    })
}

fn parse_rgb_fn(args: &[ComponentValue], arena: &CssArena) -> Option<Color> {
    let tokens = non_ws_tokens(args);
    if tokens.contains(&ComponentValue::Token(Token::Comma)) {
        // Legacy comma syntax: 3 or 4 args, channels must be all numbers or all percentages, no `none`.
        let parts = split_commas(args);
        if parts.len() != 3 && parts.len() != 4 {
            return None;
        }
        let mut is_pct = None;
        let mut rgb = [0.0f64; 3];
        for (i, part) in parts[..3].iter().enumerate() {
            let p = trim_ws(part);
            if p.len() != 1 {
                return None;
            }
            match p[0] {
                ComponentValue::Token(Token::Number(n)) => {
                    if is_pct == Some(true) {
                        return None;
                    }
                    is_pct = Some(false);
                    rgb[i] = arena.number(n).value.clamp(0.0, 255.0);
                }
                ComponentValue::Token(Token::Percentage(n)) => {
                    if is_pct == Some(false) {
                        return None;
                    }
                    is_pct = Some(true);
                    rgb[i] = (arena.number(n).value * 2.55).clamp(0.0, 255.0);
                }
                _ => return None,
            }
        }
        let alpha = if parts.len() == 4 {
            let p = trim_ws(parts[3]);
            if p.len() != 1 {
                return None;
            }
            Some(parse_alpha_token(p[0], arena, false)??)
        } else {
            Some(1.0)
        };
        Some(Color::Srgb {
            r: Some(rgb[0]),
            g: Some(rgb[1]),
            b: Some(rgb[2]),
            alpha,
        })
    } else {
        // Modern space syntax: `c1 c2 c3 [/ alpha]`
        let (channels, alpha) = split_slash_channels(&tokens, 3, arena)?;
        let r = parse_num_or_pct_or_none(channels[0], 255.0, arena)?.map(|v| v.clamp(0.0, 255.0));
        let g = parse_num_or_pct_or_none(channels[1], 255.0, arena)?.map(|v| v.clamp(0.0, 255.0));
        let b = parse_num_or_pct_or_none(channels[2], 255.0, arena)?.map(|v| v.clamp(0.0, 255.0));
        Some(Color::Srgb { r, g, b, alpha })
    }
}

fn parse_hsl_fn(args: &[ComponentValue], arena: &CssArena) -> Option<Color> {
    let tokens = non_ws_tokens(args);
    let (h_opt, s_opt, l_opt, alpha) = if tokens.contains(&ComponentValue::Token(Token::Comma)) {
        let parts = split_commas(args);
        if parts.len() != 3 && parts.len() != 4 {
            return None;
        }
        let p0 = single_non_ws(parts[0])?;
        let p1 = single_non_ws(parts[1])?;
        let p2 = single_non_ws(parts[2])?;
        let h = parse_hue_token(p0, arena, false)??;
        let ComponentValue::Token(Token::Percentage(sn)) = p1 else {
            return None;
        };
        let ComponentValue::Token(Token::Percentage(ln)) = p2 else {
            return None;
        };
        let s = arena.number(sn).value;
        let l = arena.number(ln).value;
        let alpha = if parts.len() == 4 {
            let p3 = single_non_ws(parts[3])?;
            parse_alpha_token(p3, arena, false)?
        } else {
            Some(1.0)
        };
        (Some(h), Some(s), Some(l), alpha)
    } else {
        let (channels, alpha) = split_slash_channels(&tokens, 3, arena)?;
        let h = parse_hue_token(channels[0], arena, true)?;
        let s = parse_num_or_pct_or_none(channels[1], 100.0, arena)?;
        let l = parse_num_or_pct_or_none(channels[2], 100.0, arena)?;
        (h, s, l, alpha)
    };

    let h = h_opt.unwrap_or(0.0);
    let s = s_opt.unwrap_or(0.0).clamp(0.0, 100.0) / 100.0;
    let l = l_opt.unwrap_or(0.0).clamp(0.0, 100.0) / 100.0;
    let (r, g, b) = hsl_to_srgb(h, s, l);
    Some(Color::Srgb {
        r: Some(r * 255.0),
        g: Some(g * 255.0),
        b: Some(b * 255.0),
        alpha,
    })
}

fn parse_hwb_fn(args: &[ComponentValue], arena: &CssArena) -> Option<Color> {
    let tokens = non_ws_tokens(args);
    if tokens.contains(&ComponentValue::Token(Token::Comma)) {
        return None;
    }
    let (channels, alpha) = split_slash_channels(&tokens, 3, arena)?;
    let h = parse_hue_token(channels[0], arena, true)?.unwrap_or(0.0);
    let w = parse_num_or_pct_or_none(channels[1], 100.0, arena)?.unwrap_or(0.0);
    let b_val = parse_num_or_pct_or_none(channels[2], 100.0, arena)?.unwrap_or(0.0);

    let (r, g, b) = if w + b_val >= 100.0 {
        let gray = w / (w + b_val) * 255.0;
        (gray, gray, gray)
    } else {
        let (hr, hg, hb) = hsl_to_srgb(h, 1.0, 0.5);
        let scale = 100.0 - w - b_val;
        (
            ((hr * scale) + w) / 100.0 * 255.0,
            ((hg * scale) + w) / 100.0 * 255.0,
            ((hb * scale) + w) / 100.0 * 255.0,
        )
    };

    Some(Color::Srgb {
        r: Some(r),
        g: Some(g),
        b: Some(b),
        alpha,
    })
}

fn parse_lab_fn(
    args: &[ComponentValue],
    arena: &CssArena,
    l_pct_scale: f64,
    ab_pct_scale: f64,
    is_ok: bool,
) -> Option<Color> {
    let tokens = non_ws_tokens(args);
    if tokens.contains(&ComponentValue::Token(Token::Comma)) {
        return None;
    }
    let (channels, alpha) = split_slash_channels(&tokens, 3, arena)?;
    let l = parse_num_or_pct_or_none(channels[0], l_pct_scale, arena)?;
    let a = parse_num_or_pct_or_none(channels[1], ab_pct_scale, arena)?;
    let b = parse_num_or_pct_or_none(channels[2], ab_pct_scale, arena)?;
    if is_ok {
        Some(Color::Oklab { l, a, b, alpha })
    } else {
        Some(Color::Lab { l, a, b, alpha })
    }
}

fn parse_lch_fn(
    args: &[ComponentValue],
    arena: &CssArena,
    l_pct_scale: f64,
    c_pct_scale: f64,
    is_ok: bool,
) -> Option<Color> {
    let tokens = non_ws_tokens(args);
    if tokens.contains(&ComponentValue::Token(Token::Comma)) {
        return None;
    }
    let (channels, alpha) = split_slash_channels(&tokens, 3, arena)?;
    let l = parse_num_or_pct_or_none(channels[0], l_pct_scale, arena)?;
    let c = parse_num_or_pct_or_none(channels[1], c_pct_scale, arena)?;
    let h = parse_hue_token(channels[2], arena, true)?.map(normalize_hue);
    if is_ok {
        Some(Color::Oklch { l, c, h, alpha })
    } else {
        Some(Color::Lch { l, c, h, alpha })
    }
}

fn parse_color_fn(args: &[ComponentValue], arena: &CssArena) -> Option<Color> {
    let tokens = non_ws_tokens(args);
    if tokens.is_empty() || tokens.contains(&ComponentValue::Token(Token::Comma)) {
        return None;
    }
    let ComponentValue::Token(Token::Ident(space_id)) = tokens[0] else {
        return None;
    };
    let space_str = arena.str(space_id);
    let rest = &tokens[1..];

    if let Some(space) = PredefinedColorSpace::from_ident(space_str) {
        let (ch_tokens, alpha) = split_slash_channels(rest, 3, arena)?;
        let c0 = parse_num_or_pct_or_none(ch_tokens[0], 1.0, arena)?;
        let c1 = parse_num_or_pct_or_none(ch_tokens[1], 1.0, arena)?;
        let c2 = parse_num_or_pct_or_none(ch_tokens[2], 1.0, arena)?;
        Some(Color::ColorFunction {
            space,
            channels: [c0, c1, c2],
            alpha,
        })
    } else if space_str.starts_with("--") {
        let (ch_tokens, alpha) = split_slash_variable_channels(rest, arena)?;
        if ch_tokens.is_empty() {
            return None;
        }
        let mut channels = Vec::with_capacity(ch_tokens.len());
        for &tok in ch_tokens {
            channels.push(parse_num_or_pct_or_none(tok, 1.0, arena)?);
        }
        Some(Color::CustomProfile {
            profile: space_str.to_owned(),
            channels,
            alpha,
        })
    } else {
        None
    }
}

fn parse_device_cmyk_fn(args: &[ComponentValue], arena: &CssArena) -> Option<Color> {
    let tokens = non_ws_tokens(args);
    if tokens.contains(&ComponentValue::Token(Token::Comma)) {
        // Legacy comma syntax: 4 numbers only (no percentages, no `none`).
        let parts = split_commas(args);
        if parts.len() != 4 {
            return None;
        }
        let mut ch = [None; 4];
        for (i, part) in parts.iter().enumerate() {
            let p = single_non_ws(part)?;
            let ComponentValue::Token(Token::Number(n)) = p else {
                return None;
            };
            ch[i] = Some(arena.number(n).value.clamp(0.0, 1.0));
        }
        Some(Color::DeviceCmyk {
            channels: ch,
            alpha: Some(1.0),
        })
    } else {
        let (ch_tokens, alpha) = split_slash_channels(&tokens, 4, arena)?;
        let mut ch = [None; 4];
        for (i, &tok) in ch_tokens.iter().enumerate() {
            ch[i] = parse_num_or_pct_or_none(tok, 1.0, arena)?.map(|v| v.clamp(0.0, 1.0));
        }
        Some(Color::DeviceCmyk {
            channels: ch,
            alpha,
        })
    }
}

fn parse_light_dark_fn(args: &[ComponentValue], arena: &CssArena, depth: usize) -> Option<Color> {
    let parts = split_commas(args);
    if parts.len() != 2 {
        return None;
    }
    let light = parse_color_inner(parts[0], arena, depth)?;
    let dark = parse_color_inner(parts[1], arena, depth)?;
    Some(Color::LightDark {
        light: Box::new(light),
        dark: Box::new(dark),
    })
}

// ============================================================================
// Color Math & Token Helpers
// ============================================================================

/// CSS Color Level 4 §7.1 `hslToRgb(hue, sat, light)`.
fn hsl_to_srgb(hue_deg: f64, sat: f64, light: f64) -> (f64, f64, f64) {
    let hue = normalize_hue(hue_deg);
    if sat == 0.0 {
        return (light, light, light);
    }
    let a = sat * light.min(1.0 - light);
    let f = |n: f64| -> f64 {
        let k = (n + hue / 30.0).rem_euclid(12.0);
        light - a * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
    };
    (f(0.0), f(8.0), f(4.0))
}

#[inline]
fn normalize_hue(deg: f64) -> f64 {
    let r = deg.rem_euclid(360.0);
    if r == 360.0 || r == 0.0 { 0.0 } else { r }
}

fn trim_ws(mut slice: &[ComponentValue]) -> &[ComponentValue] {
    while matches!(
        slice.first(),
        Some(ComponentValue::Token(Token::Whitespace))
    ) {
        slice = &slice[1..];
    }
    while matches!(slice.last(), Some(ComponentValue::Token(Token::Whitespace))) {
        slice = &slice[..slice.len() - 1];
    }
    slice
}

fn single_non_ws(slice: &[ComponentValue]) -> Option<ComponentValue> {
    let t = trim_ws(slice);
    if t.len() == 1 { Some(t[0]) } else { None }
}

fn non_ws_tokens(slice: &[ComponentValue]) -> Vec<ComponentValue> {
    let mut out = Vec::with_capacity(slice.len());
    for &cv in slice {
        if cv != ComponentValue::Token(Token::Whitespace) {
            out.push(cv);
        }
    }
    out
}

fn split_commas(slice: &[ComponentValue]) -> Vec<&[ComponentValue]> {
    let mut parts = Vec::new();
    let mut start = 0;
    for (idx, &cv) in slice.iter().enumerate() {
        if cv == ComponentValue::Token(Token::Comma) {
            parts.push(&slice[start..idx]);
            start = idx + 1;
        }
    }
    parts.push(&slice[start..]);
    parts
}

fn split_slash_channels<'a>(
    tokens: &'a [ComponentValue],
    expected: usize,
    arena: &CssArena,
) -> Option<(&'a [ComponentValue], Option<f64>)> {
    let (channels, alpha) = split_slash_variable_channels(tokens, arena)?;
    if channels.len() == expected {
        Some((channels, alpha))
    } else {
        None
    }
}

fn split_slash_variable_channels<'a>(
    tokens: &'a [ComponentValue],
    arena: &CssArena,
) -> Option<(&'a [ComponentValue], Option<f64>)> {
    if let Some(slash_pos) = tokens
        .iter()
        .position(|&cv| cv == ComponentValue::Token(Token::Delim('/')))
    {
        if slash_pos + 2 != tokens.len() {
            return None;
        }
        let alpha = parse_alpha_token(tokens[slash_pos + 1], arena, true)?;
        Some((&tokens[..slash_pos], alpha))
    } else {
        Some((tokens, Some(1.0)))
    }
}

fn parse_alpha_token(
    cv: ComponentValue,
    arena: &CssArena,
    allow_none: bool,
) -> Option<Option<f64>> {
    match cv {
        ComponentValue::Token(Token::Number(n)) => {
            Some(Some(arena.number(n).value.clamp(0.0, 1.0)))
        }
        ComponentValue::Token(Token::Percentage(n)) => {
            Some(Some((arena.number(n).value / 100.0).clamp(0.0, 1.0)))
        }
        ComponentValue::Token(Token::Ident(id))
            if allow_none && arena.str(id).eq_ignore_ascii_case("none") =>
        {
            Some(None)
        }
        _ => None,
    }
}

fn parse_hue_token(cv: ComponentValue, arena: &CssArena, allow_none: bool) -> Option<Option<f64>> {
    match cv {
        ComponentValue::Token(Token::Number(n)) => Some(Some(arena.number(n).value)),
        ComponentValue::Token(Token::Dimension { num, unit }) => {
            let v = arena.number(num).value;
            let u = arena.str(unit);
            if u.eq_ignore_ascii_case("deg") {
                Some(Some(v))
            } else if u.eq_ignore_ascii_case("grad") {
                Some(Some(v * 0.9))
            } else if u.eq_ignore_ascii_case("rad") {
                Some(Some(v.to_degrees()))
            } else if u.eq_ignore_ascii_case("turn") {
                Some(Some(v * 360.0))
            } else {
                None
            }
        }
        ComponentValue::Token(Token::Ident(id))
            if allow_none && arena.str(id).eq_ignore_ascii_case("none") =>
        {
            Some(None)
        }
        _ => None,
    }
}

fn parse_num_or_pct_or_none(
    cv: ComponentValue,
    pct_100: f64,
    arena: &CssArena,
) -> Option<Option<f64>> {
    match cv {
        ComponentValue::Token(Token::Number(n)) => Some(Some(arena.number(n).value)),
        ComponentValue::Token(Token::Percentage(n)) => {
            Some(Some(arena.number(n).value / 100.0 * pct_100))
        }
        ComponentValue::Token(Token::Ident(id)) if arena.str(id).eq_ignore_ascii_case("none") => {
            Some(None)
        }
        _ => None,
    }
}

// ============================================================================
// Formatting Helpers
// ============================================================================

fn fmt_num(v: f64) -> String {
    let rounded = (v * 1_000_000.0).round() / 1_000_000.0;
    let rounded = if rounded == 0.0 { 0.0 } else { rounded };
    if rounded.fract() == 0.0 && rounded >= (i64::MIN as f64) && rounded <= (i64::MAX as f64) {
        format!("{}", rounded as i64)
    } else {
        let s = format!("{rounded:.6}");
        let s = s.trim_end_matches('0').trim_end_matches('.');
        s.to_owned()
    }
}

fn fmt_channel_or_zero(c: Option<f64>) -> String {
    match c {
        Some(v) => fmt_num(v),
        None => "0".to_owned(),
    }
}

fn fmt_channel_opt(c: Option<f64>) -> String {
    match c {
        Some(v) => fmt_num(v),
        None => "none".to_owned(),
    }
}

fn format_space_fn(name: &str, channels: &[Option<f64>], alpha: Option<f64>) -> String {
    let body: Vec<String> = channels.iter().map(|&c| fmt_channel_opt(c)).collect();
    match alpha {
        Some(a) if (a - 1.0).abs() <= 1e-9 => format!("{name}({})", body.join(" ")),
        Some(a) => format!("{name}({} / {})", body.join(" "), fmt_num(a)),
        None => format!("{name}({} / none)", body.join(" ")),
    }
}

fn format_color_fn(space: &str, channels: &[Option<f64>], alpha: Option<f64>) -> String {
    let body: Vec<String> = channels.iter().map(|&c| fmt_channel_opt(c)).collect();
    match alpha {
        Some(a) if (a - 1.0).abs() <= 1e-9 => format!("color({space} {})", body.join(" ")),
        Some(a) => format!("color({space} {} / {})", body.join(" "), fmt_num(a)),
        None => format!("color({space} {} / none)", body.join(" ")),
    }
}

// ============================================================================
// CSS Color Level 4 Named Color Table (sorted for O(log N) binary search)
// ============================================================================

fn parse_named_color(name: &str) -> Option<Color> {
    let lower = name.to_ascii_lowercase();
    if lower == "transparent" {
        return Some(Color::Srgb {
            r: Some(0.0),
            g: Some(0.0),
            b: Some(0.0),
            alpha: Some(0.0),
        });
    }
    if lower == "currentcolor" {
        return Some(Color::CurrentColor);
    }
    let idx = NAMED_COLORS
        .binary_search_by_key(&lower.as_str(), |&(k, _)| k)
        .ok()?;
    let [r, g, b] = NAMED_COLORS[idx].1;
    Some(Color::Srgb {
        r: Some(f64::from(r)),
        g: Some(f64::from(g)),
        b: Some(f64::from(b)),
        alpha: Some(1.0),
    })
}

const NAMED_COLORS: &[(&str, [u8; 3])] = &[
    ("aliceblue", [240, 248, 255]),
    ("antiquewhite", [250, 235, 215]),
    ("aqua", [0, 255, 255]),
    ("aquamarine", [127, 255, 212]),
    ("azure", [240, 255, 255]),
    ("beige", [245, 245, 220]),
    ("bisque", [255, 228, 196]),
    ("black", [0, 0, 0]),
    ("blanchedalmond", [255, 235, 205]),
    ("blue", [0, 0, 255]),
    ("blueviolet", [138, 43, 226]),
    ("brown", [165, 42, 42]),
    ("burlywood", [222, 184, 135]),
    ("cadetblue", [95, 158, 160]),
    ("chartreuse", [127, 255, 0]),
    ("chocolate", [210, 105, 30]),
    ("coral", [255, 127, 80]),
    ("cornflowerblue", [100, 149, 237]),
    ("cornsilk", [255, 248, 220]),
    ("crimson", [220, 20, 60]),
    ("cyan", [0, 255, 255]),
    ("darkblue", [0, 0, 139]),
    ("darkcyan", [0, 139, 139]),
    ("darkgoldenrod", [184, 134, 11]),
    ("darkgray", [169, 169, 169]),
    ("darkgreen", [0, 100, 0]),
    ("darkgrey", [169, 169, 169]),
    ("darkkhaki", [189, 183, 107]),
    ("darkmagenta", [139, 0, 139]),
    ("darkolivegreen", [85, 107, 47]),
    ("darkorange", [255, 140, 0]),
    ("darkorchid", [153, 50, 204]),
    ("darkred", [139, 0, 0]),
    ("darksalmon", [233, 150, 122]),
    ("darkseagreen", [143, 188, 143]),
    ("darkslateblue", [72, 61, 139]),
    ("darkslategray", [47, 79, 79]),
    ("darkslategrey", [47, 79, 79]),
    ("darkturquoise", [0, 206, 209]),
    ("darkviolet", [148, 0, 211]),
    ("deeppink", [255, 20, 147]),
    ("deepskyblue", [0, 191, 255]),
    ("dimgray", [105, 105, 105]),
    ("dimgrey", [105, 105, 105]),
    ("dodgerblue", [30, 144, 255]),
    ("firebrick", [178, 34, 34]),
    ("floralwhite", [255, 250, 240]),
    ("forestgreen", [34, 139, 34]),
    ("fuchsia", [255, 0, 255]),
    ("gainsboro", [220, 220, 220]),
    ("ghostwhite", [248, 248, 255]),
    ("gold", [255, 215, 0]),
    ("goldenrod", [218, 165, 32]),
    ("gray", [128, 128, 128]),
    ("green", [0, 128, 0]),
    ("greenyellow", [173, 255, 47]),
    ("grey", [128, 128, 128]),
    ("honeydew", [240, 255, 240]),
    ("hotpink", [255, 105, 180]),
    ("indianred", [205, 92, 92]),
    ("indigo", [75, 0, 130]),
    ("ivory", [255, 255, 240]),
    ("khaki", [240, 230, 140]),
    ("lavender", [230, 230, 250]),
    ("lavenderblush", [255, 240, 245]),
    ("lawngreen", [124, 252, 0]),
    ("lemonchiffon", [255, 250, 205]),
    ("lightblue", [173, 216, 230]),
    ("lightcoral", [240, 128, 128]),
    ("lightcyan", [224, 255, 255]),
    ("lightgoldenrodyellow", [250, 250, 210]),
    ("lightgray", [211, 211, 211]),
    ("lightgreen", [144, 238, 144]),
    ("lightgrey", [211, 211, 211]),
    ("lightpink", [255, 182, 193]),
    ("lightsalmon", [255, 160, 122]),
    ("lightseagreen", [32, 178, 170]),
    ("lightskyblue", [135, 206, 250]),
    ("lightslategray", [119, 136, 153]),
    ("lightslategrey", [119, 136, 153]),
    ("lightsteelblue", [176, 196, 222]),
    ("lightyellow", [255, 255, 224]),
    ("lime", [0, 255, 0]),
    ("limegreen", [50, 205, 50]),
    ("linen", [250, 240, 230]),
    ("magenta", [255, 0, 255]),
    ("maroon", [128, 0, 0]),
    ("mediumaquamarine", [102, 205, 170]),
    ("mediumblue", [0, 0, 205]),
    ("mediumorchid", [186, 85, 211]),
    ("mediumpurple", [147, 112, 219]),
    ("mediumseagreen", [60, 179, 113]),
    ("mediumslateblue", [123, 104, 238]),
    ("mediumspringgreen", [0, 250, 154]),
    ("mediumturquoise", [72, 209, 204]),
    ("mediumvioletred", [199, 21, 133]),
    ("midnightblue", [25, 25, 112]),
    ("mintcream", [245, 255, 250]),
    ("mistyrose", [255, 228, 225]),
    ("moccasin", [255, 228, 181]),
    ("navajowhite", [255, 222, 173]),
    ("navy", [0, 0, 128]),
    ("oldlace", [253, 245, 230]),
    ("olive", [128, 128, 0]),
    ("olivedrab", [107, 142, 35]),
    ("orange", [255, 165, 0]),
    ("orangered", [255, 69, 0]),
    ("orchid", [218, 112, 214]),
    ("palegoldenrod", [238, 232, 170]),
    ("palegreen", [152, 251, 152]),
    ("paleturquoise", [175, 238, 238]),
    ("palevioletred", [219, 112, 147]),
    ("papayawhip", [255, 239, 213]),
    ("peachpuff", [255, 218, 185]),
    ("peru", [205, 133, 63]),
    ("pink", [255, 192, 203]),
    ("plum", [221, 160, 221]),
    ("powderblue", [176, 224, 230]),
    ("purple", [128, 0, 128]),
    ("rebeccapurple", [102, 51, 153]),
    ("red", [255, 0, 0]),
    ("rosybrown", [188, 143, 143]),
    ("royalblue", [65, 105, 225]),
    ("saddlebrown", [139, 69, 19]),
    ("salmon", [250, 128, 114]),
    ("sandybrown", [244, 164, 96]),
    ("seagreen", [46, 139, 87]),
    ("seashell", [255, 245, 238]),
    ("sienna", [160, 82, 45]),
    ("silver", [192, 192, 192]),
    ("skyblue", [135, 206, 235]),
    ("slateblue", [106, 90, 205]),
    ("slategray", [112, 128, 144]),
    ("slategrey", [112, 128, 144]),
    ("snow", [255, 250, 250]),
    ("springgreen", [0, 255, 127]),
    ("steelblue", [70, 130, 180]),
    ("tan", [210, 180, 140]),
    ("teal", [0, 128, 128]),
    ("thistle", [216, 191, 216]),
    ("tomato", [255, 99, 71]),
    ("turquoise", [64, 224, 208]),
    ("violet", [238, 130, 238]),
    ("wheat", [245, 222, 179]),
    ("white", [255, 255, 255]),
    ("whitesmoke", [245, 245, 245]),
    ("yellow", [255, 255, 0]),
    ("yellowgreen", [154, 205, 50]),
];

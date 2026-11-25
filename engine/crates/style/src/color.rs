//! Colours: from what `feather-css` parses to 8-bit sRGB, the system
//! colours, and HTML's legacy colour attribute syntax.

use feather_css::{Color as ParsedColor, ComponentValue, CssArena, PredefinedColorSpace, Token};

use crate::properties::SpecColor;
use crate::values::Rgba;

/// Parses one component value as a `<color>`.
#[cfg(test)]
pub(crate) fn parse_color_value(value: &ComponentValue, arena: &CssArena) -> Option<SpecColor> {
    parse_color_value_in(value, arena, &[None; 3])
}

/// Parses one component value as a `<color>` in a document whose `body`
/// gives `link_colors` for the system colours `LinkText`, `VisitedText`
/// and `ActiveText` (HTML, "Rendering", section 15.3.2).
pub(crate) fn parse_color_value_in(
    value: &ComponentValue,
    arena: &CssArena,
    link_colors: &[Option<Rgba>; 3],
) -> Option<SpecColor> {
    match value {
        ComponentValue::Token(Token::Ident(name)) => {
            let name = arena.str(*name);
            for (index, keyword) in ["linktext", "visitedtext", "activetext"]
                .into_iter()
                .enumerate()
            {
                if let Some(color) = link_colors[index]
                    && name.eq_ignore_ascii_case(keyword)
                {
                    return Some(SpecColor::Rgba(color));
                }
            }
            if let Some(color) = system_color(name) {
                return Some(SpecColor::Rgba(color));
            }
        }
        ComponentValue::Token(Token::Hash(_) | Token::IdHash(_))
        | ComponentValue::Function { .. } => {}
        _ => return None,
    }
    let parsed = feather_css::parse_color_from_values(std::slice::from_ref(value), arena)?;
    convert(&parsed, 0)
}

/// Converts a parsed colour to sRGB. `None` for the colour spaces that are
/// not supported (the declaration is then dropped).
fn convert(color: &ParsedColor, depth: u32) -> Option<SpecColor> {
    let rgba = match color {
        ParsedColor::CurrentColor => return Some(SpecColor::CurrentColor),
        ParsedColor::Srgb { r, g, b, alpha } => from_unit(
            [
                r.unwrap_or(0.0) / 255.0,
                g.unwrap_or(0.0) / 255.0,
                b.unwrap_or(0.0) / 255.0,
            ],
            *alpha,
        ),
        ParsedColor::Oklab { l, a, b, alpha } => from_linear(
            oklab_to_linear([l.unwrap_or(0.0), a.unwrap_or(0.0), b.unwrap_or(0.0)]),
            *alpha,
        ),
        ParsedColor::Oklch { l, c, h, alpha } => {
            let (c, h) = (c.unwrap_or(0.0), h.unwrap_or(0.0).to_radians());
            from_linear(
                oklab_to_linear([l.unwrap_or(0.0), c * h.cos(), c * h.sin()]),
                *alpha,
            )
        }
        ParsedColor::Lab { l, a, b, alpha } => from_linear(
            xyz_d65_to_linear(d50_to_d65(lab_to_xyz_d50([
                l.unwrap_or(0.0),
                a.unwrap_or(0.0),
                b.unwrap_or(0.0),
            ]))),
            *alpha,
        ),
        ParsedColor::Lch { l, c, h, alpha } => {
            let (c, h) = (c.unwrap_or(0.0), h.unwrap_or(0.0).to_radians());
            from_linear(
                xyz_d65_to_linear(d50_to_d65(lab_to_xyz_d50([
                    l.unwrap_or(0.0),
                    c * h.cos(),
                    c * h.sin(),
                ]))),
                *alpha,
            )
        }
        ParsedColor::ColorFunction {
            space,
            channels,
            alpha,
        } => {
            let c = [
                channels[0].unwrap_or(0.0),
                channels[1].unwrap_or(0.0),
                channels[2].unwrap_or(0.0),
            ];
            match space {
                PredefinedColorSpace::Srgb => from_unit(c, *alpha),
                PredefinedColorSpace::SrgbLinear => from_linear(c, *alpha),
                PredefinedColorSpace::DisplayP3 => from_linear(
                    xyz_d65_to_linear(multiply(&P3_TO_XYZ, c.map(to_linear))),
                    *alpha,
                ),
                PredefinedColorSpace::XyzD65 => from_linear(xyz_d65_to_linear(c), *alpha),
                PredefinedColorSpace::XyzD50 => {
                    from_linear(xyz_d65_to_linear(d50_to_d65(c)), *alpha)
                }
                _ => return None,
            }
        }
        ParsedColor::DeviceCmyk { channels, alpha } => {
            // The naive conversion CSS Color 5 gives for when no colour
            // profile is known.
            let [c, m, y, k] = channels.map(|channel| channel.unwrap_or(0.0));
            let mix = |ink: f64| 1.0 - (ink * (1.0 - k) + k).min(1.0);
            from_unit([mix(c), mix(m), mix(y)], *alpha)
        }
        ParsedColor::LightDark { light, .. } => {
            // The page is always shown in the light colour scheme.
            if depth > 32 {
                return None;
            }
            return convert(light, depth + 1);
        }
        ParsedColor::CustomProfile { .. } => return None,
    };
    Some(SpecColor::Rgba(rgba))
}

fn channel(value: f64) -> u8 {
    if value.is_nan() {
        return 0;
    }
    // A half rounds up, as in browsers: `rgb(50%, ...)` is 128. The
    // value comes here through a multiplication and a division that leave
    // 127.49999999999999 of 127.5, hence the nudge.
    (value.clamp(0.0, 1.0) * 255.0 + 1e-9).round() as u8
}

/// Gamma-encoded sRGB in 0..=1 to 8 bits.
fn from_unit(rgb: [f64; 3], alpha: Option<f64>) -> Rgba {
    Rgba {
        r: channel(rgb[0]),
        g: channel(rgb[1]),
        b: channel(rgb[2]),
        a: channel(alpha.unwrap_or(0.0)),
    }
}

/// Linear-light sRGB to 8 bits, clipping to the gamut.
fn from_linear(rgb: [f64; 3], alpha: Option<f64>) -> Rgba {
    from_unit(rgb.map(to_gamma), alpha)
}

fn to_gamma(value: f64) -> f64 {
    let magnitude = value.abs();
    if magnitude <= 0.003_130_8 {
        12.92 * value
    } else {
        value.signum() * (1.055 * magnitude.powf(1.0 / 2.4) - 0.055)
    }
}

fn to_linear(value: f64) -> f64 {
    let magnitude = value.abs();
    if magnitude <= 0.040_45 {
        value / 12.92
    } else {
        value.signum() * ((magnitude + 0.055) / 1.055).powf(2.4)
    }
}

fn multiply(matrix: &[[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    [
        matrix[0][0] * v[0] + matrix[0][1] * v[1] + matrix[0][2] * v[2],
        matrix[1][0] * v[0] + matrix[1][1] * v[1] + matrix[1][2] * v[2],
        matrix[2][0] * v[0] + matrix[2][1] * v[1] + matrix[2][2] * v[2],
    ]
}

// The matrices of the sample code in CSS Color 4, section 18.

const XYZ_TO_LINEAR_SRGB: [[f64; 3]; 3] = [
    [
        3.240_969_941_904_522_6,
        -1.537_383_177_570_094,
        -0.498_610_760_293_003_4,
    ],
    [
        -0.969_243_636_280_879_6,
        1.875_967_501_507_720_2,
        0.041_555_057_407_175_59,
    ],
    [
        0.055_630_079_696_993_66,
        -0.203_976_958_888_976_52,
        1.056_971_514_242_878_6,
    ],
];

const D50_TO_D65: [[f64; 3]; 3] = [
    [
        0.955_473_452_704_218_2,
        -0.023_098_536_874_261_423,
        0.063_259_308_661_021_7,
    ],
    [
        -0.028_369_706_963_208_136,
        1.009_995_458_005_822_6,
        0.021_041_398_966_943_008,
    ],
    [
        0.012_314_001_688_319_899,
        -0.020_507_696_433_477_912,
        1.330_365_936_608_075_3,
    ],
];

const P3_TO_XYZ: [[f64; 3]; 3] = [
    [
        0.486_570_948_648_216_2,
        0.265_667_693_169_093_06,
        0.198_217_285_234_362_5,
    ],
    [
        0.228_974_564_069_748_8,
        0.691_738_521_836_506_4,
        0.079_286_914_093_745,
    ],
    [0.0, 0.045_113_381_858_902_64, 1.043_944_368_900_976],
];

fn xyz_d65_to_linear(xyz: [f64; 3]) -> [f64; 3] {
    multiply(&XYZ_TO_LINEAR_SRGB, xyz)
}

fn d50_to_d65(xyz: [f64; 3]) -> [f64; 3] {
    multiply(&D50_TO_D65, xyz)
}

fn lab_to_xyz_d50(lab: [f64; 3]) -> [f64; 3] {
    const KAPPA: f64 = 24389.0 / 27.0;
    const EPSILON: f64 = 216.0 / 24389.0;
    // The D50 white point.
    const WHITE: [f64; 3] = [0.3457 / 0.3585, 1.0, (1.0 - 0.3457 - 0.3585) / 0.3585];
    let f1 = (lab[0] + 16.0) / 116.0;
    let f0 = lab[1] / 500.0 + f1;
    let f2 = f1 - lab[2] / 200.0;
    let x = if f0.powi(3) > EPSILON {
        f0.powi(3)
    } else {
        (116.0 * f0 - 16.0) / KAPPA
    };
    let y = if lab[0] > KAPPA * EPSILON {
        ((lab[0] + 16.0) / 116.0).powi(3)
    } else {
        lab[0] / KAPPA
    };
    let z = if f2.powi(3) > EPSILON {
        f2.powi(3)
    } else {
        (116.0 * f2 - 16.0) / KAPPA
    };
    [x * WHITE[0], y * WHITE[1], z * WHITE[2]]
}

/// Oklab to linear-light sRGB (Björn Ottosson's matrices, as in CSS Color 4).
fn oklab_to_linear(lab: [f64; 3]) -> [f64; 3] {
    let l = (lab[0] + 0.396_337_777_4 * lab[1] + 0.215_803_757_3 * lab[2]).powi(3);
    let m = (lab[0] - 0.105_561_345_8 * lab[1] - 0.063_854_172_8 * lab[2]).powi(3);
    let s = (lab[0] - 0.089_484_177_5 * lab[1] - 1.291_485_548 * lab[2]).powi(3);
    [
        4.076_741_662_1 * l - 3.307_711_591_3 * m + 0.230_969_929_2 * s,
        -1.268_438_004_6 * l + 2.609_757_401_1 * m - 0.341_319_396_5 * s,
        -0.004_196_086_3 * l - 0.703_418_614_7 * m + 1.707_614_701 * s,
    ]
}

/// The system colours of CSS Color 4 (section 6.2 and appendix A), with the
/// values of a light colour scheme.
fn system_color(name: &str) -> Option<Rgba> {
    let mut buffer = [0u8; 24];
    let lower = crate::calc::lowercase(name, &mut buffer)?;
    const CANVAS: Rgba = Rgba::WHITE;
    const TEXT: Rgba = Rgba::BLACK;
    const FACE: Rgba = Rgba::rgb(240, 240, 240);
    const BORDER: Rgba = Rgba::rgb(118, 118, 118);
    const ACCENT: Rgba = Rgba::rgb(0, 120, 215);
    Some(match lower {
        "canvas" | "field" | "window" | "menu" | "infobackground" | "background"
        | "appworkspace" => CANVAS,
        "canvastext" | "fieldtext" | "buttontext" | "windowtext" | "menutext" | "infotext"
        | "captiontext" | "marktext" => TEXT,
        "linktext" => Rgba::rgb(0, 0, 238),
        "visitedtext" => Rgba::rgb(85, 26, 139),
        "activetext" => Rgba::rgb(255, 0, 0),
        "buttonface" | "threedface" | "buttonhighlight" | "threedhighlight"
        | "threedlightshadow" | "scrollbar" | "inactivecaption" => FACE,
        "buttonborder" | "activeborder" | "inactiveborder" | "windowframe" | "buttonshadow"
        | "threedshadow" | "threeddarkshadow" => BORDER,
        "highlight" | "selecteditem" | "accentcolor" | "activecaption" => ACCENT,
        "highlighttext" | "selecteditemtext" | "accentcolortext" => Rgba::WHITE,
        "mark" => Rgba::rgb(255, 255, 0),
        "graytext" | "inactivecaptiontext" => Rgba::rgb(109, 109, 109),
        _ => return None,
    })
}

/// A hex colour written without its `#`, as quirks mode allows for a few
/// properties (CSS Color 4, appendix B): an identifier of 3 or 6 hex
/// digits, or an integer, alone or with a unit, whose digits (and unit)
/// padded with zeros on the left to six characters are hex digits.
pub(crate) fn parse_quirky_color(value: &ComponentValue, arena: &CssArena) -> Option<Rgba> {
    let mut digits = [b'0'; 6];
    let length = match value {
        ComponentValue::Token(Token::Ident(name)) => {
            // "the token's representation must contain exactly 3 or 6
            // characters, all hexadecimal digits".
            let name = arena.str(*name).as_bytes();
            if name.len() != 3 && name.len() != 6 {
                return None;
            }
            digits[..name.len()].copy_from_slice(name);
            name.len()
        }
        ComponentValue::Token(Token::Number(num)) => {
            quirky_digits(arena.number(*num), "", &mut digits)?
        }
        ComponentValue::Token(Token::Dimension { num, unit }) => {
            quirky_digits(arena.number(*num), arena.str(*unit), &mut digits)?
        }
        _ => return None,
    };
    let digits = &digits[..length];
    if !digits.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    let hex = |byte: u8| (byte as char).to_digit(16).unwrap_or(0) as u8;
    Some(if length == 3 {
        Rgba::rgb(
            hex(digits[0]) * 17,
            hex(digits[1]) * 17,
            hex(digits[2]) * 17,
        )
    } else {
        Rgba::rgb(
            hex(digits[0]) * 16 + hex(digits[1]),
            hex(digits[2]) * 16 + hex(digits[3]),
            hex(digits[4]) * 16 + hex(digits[5]),
        )
    })
}

/// "Serialize the integer's value, and append the representation of the
/// token's unit. If the result has less than 6 characters, prepend "0"
/// characters to it until it is 6 characters long." Writes the six
/// characters to `out`; `None` if the number is not a non-negative
/// integer or the result is longer.
fn quirky_digits(
    number: feather_css::NumericValue,
    unit: &str,
    out: &mut [u8; 6],
) -> Option<usize> {
    if !number.is_integer || !(0.0..1_000_000.0).contains(&number.value) {
        return None;
    }
    let text = format!("{}{unit}", number.value as u32);
    let pad = 6usize.checked_sub(text.len())?;
    out[pad..].copy_from_slice(text.as_bytes());
    Some(6)
}

/// HTML's "rules for parsing a legacy colour value" (`bgcolor`, `<font
/// color>`, `text`).
pub(crate) fn parse_legacy_color(input: &str) -> Option<Rgba> {
    if input.is_empty() {
        return None;
    }
    let input = input.trim_matches(|c: char| matches!(c, ' ' | '\t' | '\n' | '\x0C' | '\r'));
    if input.eq_ignore_ascii_case("transparent") {
        return None;
    }
    // A named colour (system colours are not recognised).
    if input.bytes().all(|byte| byte.is_ascii_alphabetic())
        && !input.eq_ignore_ascii_case("currentcolor")
        && let Some(ParsedColor::Srgb { r, g, b, .. }) = feather_css::parse_color(input)
    {
        return Some(Rgba::rgb(
            channel(r.unwrap_or(0.0) / 255.0),
            channel(g.unwrap_or(0.0) / 255.0),
            channel(b.unwrap_or(0.0) / 255.0),
        ));
    }
    let hex = |byte: u8| (byte as char).to_digit(16).unwrap_or(0) as u8;
    let bytes = input.as_bytes();
    if input.chars().count() == 4
        && bytes[0] == b'#'
        && bytes[1..].iter().all(u8::is_ascii_hexdigit)
    {
        return Some(Rgba::rgb(
            hex(bytes[1]) * 17,
            hex(bytes[2]) * 17,
            hex(bytes[3]) * 17,
        ));
    }
    // Characters outside the BMP become "00"; then at most 128 characters.
    let mut digits: Vec<u8> = Vec::with_capacity(input.len().min(140));
    for c in input.chars() {
        if digits.len() >= 128 {
            break;
        }
        if c as u32 > 0xFFFF {
            digits.extend_from_slice(b"00");
        } else if c.is_ascii() {
            digits.push(c as u8);
        } else {
            // Any non-hex character becomes "0" below.
            digits.push(b'z');
        }
    }
    digits.truncate(128);
    if digits.first() == Some(&b'#') {
        digits.remove(0);
    }
    for digit in &mut digits {
        if !digit.is_ascii_hexdigit() {
            *digit = b'0';
        }
    }
    while digits.is_empty() || !digits.len().is_multiple_of(3) {
        digits.push(b'0');
    }
    let mut length = digits.len() / 3;
    let mut components: [&[u8]; 3] = [
        &digits[..length],
        &digits[length..2 * length],
        &digits[2 * length..],
    ];
    if length > 8 {
        for component in &mut components {
            *component = &component[length - 8..];
        }
        length = 8;
    }
    while length > 2 && components.iter().all(|component| component[0] == b'0') {
        for component in &mut components {
            *component = &component[1..];
        }
        length -= 1;
    }
    let value = |component: &[u8]| {
        let first = component.first().copied().map_or(0, hex);
        match component.get(1) {
            Some(&second) if length >= 2 => first * 16 + hex(second),
            _ => first,
        }
    };
    Some(Rgba::rgb(
        value(components[0]),
        value(components[1]),
        value(components[2]),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn css(text: &str) -> Option<SpecColor> {
        let list = feather_css::parse_component_value_list(text);
        let values: Vec<_> = list
            .slice()
            .iter()
            .filter(|value| **value != ComponentValue::Token(Token::Whitespace))
            .collect();
        match values.as_slice() {
            [value] => parse_color_value(value, &list.arena),
            _ => None,
        }
    }

    fn rgba(text: &str) -> Rgba {
        match css(text) {
            Some(SpecColor::Rgba(rgba)) => rgba,
            other => panic!("{text}: {other:?}"),
        }
    }

    fn near(a: Rgba, b: Rgba) -> bool {
        let d = |x: u8, y: u8| x.abs_diff(y) <= 1;
        d(a.r, b.r) && d(a.g, b.g) && d(a.b, b.b) && d(a.a, b.a)
    }

    #[test]
    fn srgb_forms() {
        assert_eq!(rgba("red"), Rgba::rgb(255, 0, 0));
        assert_eq!(rgba("#0f0"), Rgba::rgb(0, 255, 0));
        assert_eq!(rgba("#0000ff80"), Rgba::new(0, 0, 255, 128));
        assert_eq!(rgba("rgb(10, 20, 30)"), Rgba::rgb(10, 20, 30));
        assert_eq!(rgba("rgba(10, 20, 30, 0.5)"), Rgba::new(10, 20, 30, 128));
        assert_eq!(rgba("rgb(10 20 30 / 50%)"), Rgba::new(10, 20, 30, 128));
        assert_eq!(rgba("hsl(120, 100%, 50%)"), Rgba::rgb(0, 255, 0));
        assert_eq!(rgba("hsl(0 0% 50%)"), Rgba::rgb(128, 128, 128));
        assert_eq!(rgba("hwb(0 0% 0%)"), Rgba::rgb(255, 0, 0));
        assert_eq!(rgba("transparent"), Rgba::TRANSPARENT);
        assert_eq!(rgba("RebeccaPurple"), Rgba::rgb(102, 51, 153));
        assert_eq!(css("currentColor"), Some(SpecColor::CurrentColor));
        assert_eq!(css("nonsense"), None);
        assert_eq!(css("12px"), None);
    }

    #[test]
    fn other_spaces() {
        assert!(near(rgba("oklab(1 0 0)"), Rgba::WHITE));
        assert!(near(rgba("oklab(0 0 0)"), Rgba::BLACK));
        assert!(near(
            rgba("oklch(62.8% 0.2577 29.23)"),
            Rgba::rgb(255, 0, 0)
        ));
        assert!(near(
            rgba("oklch(51.98% 0.1768 142.5)"),
            Rgba::rgb(0, 128, 0)
        ));
        assert!(near(rgba("lab(100 0 0)"), Rgba::WHITE));
        assert!(near(rgba("lab(54.29 80.8 69.89)"), Rgba::rgb(255, 0, 0)));
        assert!(near(rgba("lch(46.28% 68 134.4)"), Rgba::rgb(0, 128, 0)));
        assert!(near(rgba("color(srgb 1 0.5 0)"), Rgba::rgb(255, 128, 0)));
        assert!(near(rgba("color(srgb-linear 1 1 1)"), Rgba::WHITE));
        assert!(near(rgba("color(display-p3 1 1 1)"), Rgba::WHITE));
        assert!(near(rgba("color(xyz-d65 0.9505 1 1.089)"), Rgba::WHITE));
        assert!(near(rgba("color(xyz-d50 0.9643 1 0.8251)"), Rgba::WHITE));
        assert_eq!(rgba("light-dark(red, blue)"), Rgba::rgb(255, 0, 0));
    }

    #[test]
    fn system_colors() {
        assert_eq!(rgba("Canvas"), Rgba::WHITE);
        assert_eq!(rgba("CanvasText"), Rgba::BLACK);
        assert_eq!(rgba("LinkText"), Rgba::rgb(0, 0, 238));
    }

    #[test]
    fn legacy_colors() {
        assert_eq!(parse_legacy_color(""), None);
        assert_eq!(parse_legacy_color("transparent"), None);
        assert_eq!(parse_legacy_color("red"), Some(Rgba::rgb(255, 0, 0)));
        assert_eq!(parse_legacy_color(" Blue "), Some(Rgba::rgb(0, 0, 255)));
        assert_eq!(parse_legacy_color("#f60"), Some(Rgba::rgb(255, 102, 0)));
        assert_eq!(parse_legacy_color("#ff6600"), Some(Rgba::rgb(255, 102, 0)));
        assert_eq!(parse_legacy_color("ff6600"), Some(Rgba::rgb(255, 102, 0)));
        assert_eq!(
            parse_legacy_color("#f6f6ef"),
            Some(Rgba::rgb(246, 246, 239))
        );
        // Not hex: every bad character is a zero.
        assert_eq!(
            parse_legacy_color("chucknorris"),
            Some(Rgba::rgb(192, 0, 0))
        );
        assert_eq!(parse_legacy_color("#12"), Some(Rgba::rgb(1, 2, 0)));
        assert_eq!(parse_legacy_color("#1234567"), Some(Rgba::rgb(18, 69, 112)));
        assert_eq!(
            parse_legacy_color("123456789012345678"),
            Some(Rgba::rgb(0x12, 0x78, 0x34))
        );
    }
}

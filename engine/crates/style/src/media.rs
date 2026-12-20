//! `@media` (Media Queries 4) and `@supports` (CSS Conditional 3)
//! conditions, evaluated as they are parsed.

use feather_css::{BlockKind, ComponentValue, CssArena, Token};

use crate::calc::{self, LengthContext};
use crate::computed::DEFAULT_FONT_SIZE;
use crate::parse::{self, Cur};

/// Emulated or actual CSS media type (`@media screen`, `@media print`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum MediaType {
    #[default]
    Screen,
    Print,
}

impl MediaType {
    pub const fn as_str(self) -> &'static str {
        match self {
            MediaType::Screen => "screen",
            MediaType::Print => "print",
        }
    }

    pub fn from_cdp(value: &str) -> Self {
        if value.eq_ignore_ascii_case("print") {
            MediaType::Print
        } else {
            MediaType::Screen
        }
    }
}

/// `@media (prefers-color-scheme)` value.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ColorScheme {
    #[default]
    Light,
    Dark,
}

impl ColorScheme {
    pub const fn as_str(self) -> &'static str {
        match self {
            ColorScheme::Light => "light",
            ColorScheme::Dark => "dark",
        }
    }
}

/// `@media (prefers-reduced-motion)` value.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ReducedMotion {
    #[default]
    NoPreference,
    Reduce,
}

impl ReducedMotion {
    pub const fn as_str(self) -> &'static str {
        match self {
            ReducedMotion::NoPreference => "no-preference",
            ReducedMotion::Reduce => "reduce",
        }
    }
}

/// `@media (forced-colors)` value.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ForcedColors {
    #[default]
    None,
    Active,
}

impl ForcedColors {
    pub const fn as_str(self) -> &'static str {
        match self {
            ForcedColors::None => "none",
            ForcedColors::Active => "active",
        }
    }
}

/// `@media (prefers-contrast)` value.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Contrast {
    #[default]
    NoPreference,
    More,
    Less,
    Custom,
}

impl Contrast {
    pub const fn as_str(self) -> &'static str {
        match self {
            Contrast::NoPreference => "no-preference",
            Contrast::More => "more",
            Contrast::Less => "less",
            Contrast::Custom => "custom",
        }
    }
}

/// `@media (prefers-reduced-transparency)` value.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ReducedTransparency {
    #[default]
    NoPreference,
    Reduce,
}

impl ReducedTransparency {
    pub const fn as_str(self) -> &'static str {
        match self {
            ReducedTransparency::NoPreference => "no-preference",
            ReducedTransparency::Reduce => "reduce",
        }
    }
}

/// `@media (prefers-reduced-data)` value.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ReducedData {
    #[default]
    NoPreference,
    Reduce,
}

impl ReducedData {
    pub const fn as_str(self) -> &'static str {
        match self {
            ReducedData::NoPreference => "no-preference",
            ReducedData::Reduce => "reduce",
        }
    }
}

/// `@media (inverted-colors)` value.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum InvertedColors {
    #[default]
    None,
    Inverted,
}

impl InvertedColors {
    pub const fn as_str(self) -> &'static str {
        match self {
            InvertedColors::None => "none",
            InvertedColors::Inverted => "inverted",
        }
    }
}

/// User-preference media features evaluated by `@media` and `matchMedia()`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct MediaFeatures {
    pub color_scheme: ColorScheme,
    pub reduced_motion: ReducedMotion,
    pub forced_colors: ForcedColors,
    pub contrast: Contrast,
    pub reduced_transparency: ReducedTransparency,
    pub reduced_data: ReducedData,
    pub inverted_colors: InvertedColors,
}

impl MediaFeatures {
    pub const DEFAULT: Self = Self {
        color_scheme: ColorScheme::Light,
        reduced_motion: ReducedMotion::NoPreference,
        forced_colors: ForcedColors::None,
        contrast: Contrast::NoPreference,
        reduced_transparency: ReducedTransparency::NoPreference,
        reduced_data: ReducedData::NoPreference,
        inverted_colors: InvertedColors::None,
    };

    /// Applies a single CDP media feature `(name, value)` pair.
    pub fn apply_feature(&mut self, name: &str, value: &str) {
        if name.eq_ignore_ascii_case("prefers-color-scheme") {
            self.color_scheme = if value.eq_ignore_ascii_case("dark") {
                ColorScheme::Dark
            } else {
                ColorScheme::Light
            };
        } else if name.eq_ignore_ascii_case("prefers-reduced-motion") {
            self.reduced_motion = if value.eq_ignore_ascii_case("reduce") {
                ReducedMotion::Reduce
            } else {
                ReducedMotion::NoPreference
            };
        } else if name.eq_ignore_ascii_case("forced-colors") {
            self.forced_colors = if value.eq_ignore_ascii_case("active") {
                ForcedColors::Active
            } else {
                ForcedColors::None
            };
        } else if name.eq_ignore_ascii_case("prefers-contrast") {
            self.contrast = if value.eq_ignore_ascii_case("more") {
                Contrast::More
            } else if value.eq_ignore_ascii_case("less") {
                Contrast::Less
            } else if value.eq_ignore_ascii_case("custom") {
                Contrast::Custom
            } else {
                Contrast::NoPreference
            };
        } else if name.eq_ignore_ascii_case("prefers-reduced-transparency") {
            self.reduced_transparency = if value.eq_ignore_ascii_case("reduce") {
                ReducedTransparency::Reduce
            } else {
                ReducedTransparency::NoPreference
            };
        } else if name.eq_ignore_ascii_case("prefers-reduced-data") {
            self.reduced_data = if value.eq_ignore_ascii_case("reduce") {
                ReducedData::Reduce
            } else {
                ReducedData::NoPreference
            };
        } else if name.eq_ignore_ascii_case("inverted-colors") {
            self.inverted_colors = if value.eq_ignore_ascii_case("inverted") {
                InvertedColors::Inverted
            } else {
                InvertedColors::None
            };
        }
    }
}

/// Combined media type and user-preference media features (for CDP
/// `Emulation.setEmulatedMedia` and print-to-PDF).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct EmulatedMedia {
    pub media_type: MediaType,
    pub features: MediaFeatures,
}

impl EmulatedMedia {
    pub const DEFAULT: Self = Self {
        media_type: MediaType::Screen,
        features: MediaFeatures::DEFAULT,
    };

    pub const fn print() -> Self {
        Self {
            media_type: MediaType::Print,
            features: MediaFeatures::DEFAULT,
        }
    }

    /// Updates this media configuration using CDP `Emulation.setEmulatedMedia`
    /// semantics: omitted fields preserve existing values, empty strings/arrays
    /// reset to defaults, and omitting both resets everything to default.
    pub fn apply_cdp(&mut self, media: Option<&str>, features: Option<&[(String, String)]>) {
        if media.is_none() && features.is_none() {
            *self = Self::DEFAULT;
            return;
        }
        if let Some(m) = media {
            self.media_type = MediaType::from_cdp(m);
        }
        if let Some(list) = features {
            let mut next = MediaFeatures::DEFAULT;
            for (name, value) in list {
                next.apply_feature(name, value);
            }
            self.features = next;
        }
    }
}

/// The viewport styles are computed for: its size in CSS pixels, whether
/// scripting is enabled, and the active media type and user-preference media
/// features. Defaults to `screen`, light colour scheme, and mouse input.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Viewport {
    pub width: f32,
    pub height: f32,
    /// Whether scripting is enabled in the document (`@media (scripting)`).
    pub scripting: bool,
    /// Active CSS media type (`screen` or `print`).
    pub media_type: MediaType,
    /// Active user-preference media features.
    pub features: MediaFeatures,
}

impl Viewport {
    pub fn new(width: f32, height: f32) -> Viewport {
        Viewport {
            width,
            height,
            scripting: false,
            media_type: MediaType::Screen,
            features: MediaFeatures::DEFAULT,
        }
    }

    /// Returns this viewport with `@media (scripting)` enabled or disabled.
    pub fn with_scripting(mut self, scripting: bool) -> Viewport {
        self.scripting = scripting;
        self
    }

    /// Returns this viewport with the given CSS media type (`screen` or `print`).
    pub fn with_media_type(mut self, media_type: MediaType) -> Viewport {
        self.media_type = media_type;
        self
    }

    /// Returns this viewport with the given user-preference media features.
    pub fn with_features(mut self, features: MediaFeatures) -> Viewport {
        self.features = features;
        self
    }

    /// Returns this viewport with both media type and features from `emulated`.
    pub fn with_emulated_media(mut self, emulated: EmulatedMedia) -> Viewport {
        self.media_type = emulated.media_type;
        self.features = emulated.features;
        self
    }
}

impl Default for Viewport {
    /// 1280 by 720.
    fn default() -> Self {
        Viewport::new(1280.0, 720.0)
    }
}

/// Kleene's three values: Media Queries 4, section 3.1, evaluates an
/// unknown feature to "unknown", which neither `not` nor `or` can turn
/// into true.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Tri {
    True,
    False,
    Unknown,
}

impl Tri {
    fn from(value: bool) -> Tri {
        if value { Tri::True } else { Tri::False }
    }

    fn not(self) -> Tri {
        match self {
            Tri::True => Tri::False,
            Tri::False => Tri::True,
            Tri::Unknown => Tri::Unknown,
        }
    }

    fn and(self, other: Tri) -> Tri {
        match (self, other) {
            (Tri::False, _) | (_, Tri::False) => Tri::False,
            (Tri::True, Tri::True) => Tri::True,
            _ => Tri::Unknown,
        }
    }

    fn or(self, other: Tri) -> Tri {
        match (self, other) {
            (Tri::True, _) | (_, Tri::True) => Tri::True,
            (Tri::False, Tri::False) => Tri::False,
            _ => Tri::Unknown,
        }
    }
}

const MAX_DEPTH: usize = 32;

/// `not X`, `X and Y and ...`, `X or Y or ...` over parenthesised terms.
/// `leaf` evaluates a term that is not itself such a condition; it returns
/// `None` for a syntax error.
fn condition(
    c: &mut Cur,
    allow_or: bool,
    depth: usize,
    leaf: &mut dyn FnMut(&ComponentValue, &CssArena) -> Option<Tri>,
) -> Option<Tri> {
    if depth > MAX_DEPTH {
        return None;
    }
    if c.keyword("not") {
        return Some(in_parens(c, depth, leaf)?.not());
    }
    let mut value = in_parens(c, depth, leaf)?;
    if c.keyword("and") {
        loop {
            value = value.and(in_parens(c, depth, leaf)?);
            if !c.keyword("and") {
                break;
            }
        }
    } else if allow_or && c.keyword("or") {
        loop {
            value = value.or(in_parens(c, depth, leaf)?);
            if !c.keyword("or") {
                break;
            }
        }
    }
    Some(value)
}

fn in_parens(
    c: &mut Cur,
    depth: usize,
    leaf: &mut dyn FnMut(&ComponentValue, &CssArena) -> Option<Tri>,
) -> Option<Tri> {
    let value = c.next()?;
    match value {
        ComponentValue::SimpleBlock {
            kind: BlockKind::Paren,
            body,
        } => {
            let mut inner = Cur::new(c.arena.values(*body), c.arena);
            if let Some(nested) = condition(&mut inner, true, depth + 1, leaf)
                && inner.at_end()
            {
                return Some(nested);
            }
            leaf(value, c.arena)
        }
        ComponentValue::Function { .. } => leaf(value, c.arena),
        _ => None,
    }
}

// ----- media queries -----

/// Whether a media query list (the prelude of `@media`, or a `media`
/// attribute) matches. An empty list matches.
pub(crate) fn media_matches(
    values: &[ComponentValue],
    arena: &CssArena,
    viewport: &Viewport,
) -> bool {
    if Cur::new(values, arena).at_end() {
        return true;
    }
    values
        .split(|value| *value == ComponentValue::Token(Token::Comma))
        .any(|query| media_query(query, arena, viewport) == Some(Tri::True))
}

/// A `media` attribute.
pub(crate) fn media_attribute_matches(text: &str, viewport: &Viewport) -> bool {
    let list = feather_css::parse_component_value_list(text);
    media_matches(list.slice(), &list.arena, viewport)
}

/// Whether one media query parses (CSSOM serializes one that does not
/// as "not all").
pub(crate) fn media_query_valid(values: &[ComponentValue], arena: &CssArena, viewport: &Viewport) -> bool {
    media_query(values, arena, viewport).is_some()
}

/// One media query; `None` for a syntax error (the query is then "not all").
fn media_query(values: &[ComponentValue], arena: &CssArena, viewport: &Viewport) -> Option<Tri> {
    let mut c = Cur::new(values, arena);
    let mut leaf = |value: &ComponentValue, arena: &CssArena| match value {
        ComponentValue::SimpleBlock { body, .. } => {
            // Not a known feature syntax: <general-enclosed>, unknown.
            Some(media_feature(arena.values(*body), arena, viewport).unwrap_or(Tri::Unknown))
        }
        _ => Some(Tri::Unknown),
    };
    let saved = c;
    let negated = c.keyword("not");
    if !negated {
        c.keyword("only");
    }
    if let Some(media_type) = c.ident() {
        let mut buffer = [0u8; 16];
        let known = match calc::lowercase(media_type, &mut buffer) {
            Some("all") => true,
            Some("screen") => viewport.media_type == MediaType::Screen,
            Some("print") => viewport.media_type == MediaType::Print,
            // These cannot be media types.
            Some("and" | "or" | "not" | "only" | "layer") => return None,
            _ => false,
        };
        let mut value = Tri::from(known);
        if c.keyword("and") {
            value = value.and(condition(&mut c, false, 0, &mut leaf)?);
        }
        if !c.at_end() {
            return None;
        }
        return Some(if negated { value.not() } else { value });
    }
    c = saved;
    let value = condition(&mut c, true, 0, &mut leaf)?;
    c.at_end().then_some(value)
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum FeatureValue<'a> {
    Number(f32),
    /// CSS pixels.
    Length(f32),
    /// Dots per CSS pixel.
    Resolution(f32),
    Ratio(f32),
    Ident(&'a str),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Comparison {
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
    Equal,
}

impl Comparison {
    fn holds(self, actual: f32, wanted: f32) -> bool {
        match self {
            Comparison::Less => actual < wanted,
            Comparison::LessOrEqual => actual <= wanted,
            Comparison::Greater => actual > wanted,
            Comparison::GreaterOrEqual => actual >= wanted,
            Comparison::Equal => (actual - wanted).abs() < 1e-4,
        }
    }

    /// The comparison with its sides swapped: `a < b` is `b > a`.
    fn flipped(self) -> Comparison {
        match self {
            Comparison::Less => Comparison::Greater,
            Comparison::LessOrEqual => Comparison::GreaterOrEqual,
            Comparison::Greater => Comparison::Less,
            Comparison::GreaterOrEqual => Comparison::LessOrEqual,
            Comparison::Equal => Comparison::Equal,
        }
    }
}

fn comparison(c: &mut Cur) -> Option<Comparison> {
    let delim = |c: &mut Cur, wanted: char| {
        if c.peek() == Some(&ComponentValue::Token(Token::Delim(wanted))) {
            c.next();
            true
        } else {
            false
        }
    };
    if delim(c, '<') {
        Some(if delim(c, '=') {
            Comparison::LessOrEqual
        } else {
            Comparison::Less
        })
    } else if delim(c, '>') {
        Some(if delim(c, '=') {
            Comparison::GreaterOrEqual
        } else {
            Comparison::Greater
        })
    } else if delim(c, '=') {
        Some(Comparison::Equal)
    } else {
        None
    }
}

fn feature_value<'a>(c: &mut Cur<'a>, viewport: &Viewport) -> Option<FeatureValue<'a>> {
    if let Some(ComponentValue::Token(Token::Dimension { num, unit })) = c.peek() {
        let unit = c.arena.str(*unit);
        let number = c.arena.number(*num).value as f32;
        let mut buffer = [0u8; 8];
        let resolution = match calc::lowercase(unit, &mut buffer) {
            Some("dppx" | "x") => Some(number),
            Some("dpi") => Some(number / 96.0),
            Some("dpcm") => Some(number * 2.54 / 96.0),
            _ => None,
        };
        if let Some(resolution) = resolution {
            c.next();
            return Some(FeatureValue::Resolution(resolution));
        }
    }
    let saved = *c;
    if let Some(number) = parse::media_number(c) {
        let after = *c;
        if c.peek() == Some(&ComponentValue::Token(Token::Delim('/'))) {
            c.next();
            if let Some(divisor) = parse::media_number(c) {
                return Some(FeatureValue::Ratio(number / divisor));
            }
            *c = after;
        }
        // A unitless zero is also a length.
        return Some(FeatureValue::Number(number));
    }
    *c = saved;
    if let Some(length) = parse::media_length(c) {
        // Relative units refer to the initial font size and the viewport.
        let context = LengthContext {
            font_size: DEFAULT_FONT_SIZE,
            root_font_size: DEFAULT_FONT_SIZE,
            line_height: DEFAULT_FONT_SIZE * 1.2,
            viewport_width: viewport.width,
            viewport_height: viewport.height,
            zoom: 1.0,
        };
        return Some(FeatureValue::Length(length.compute_px(&context, 0.0)));
    }
    c.ident().map(FeatureValue::Ident)
}

/// The contents of `( ... )`: a feature in boolean, plain or range form.
/// `None` if it is not one.
fn media_feature(values: &[ComponentValue], arena: &CssArena, viewport: &Viewport) -> Option<Tri> {
    let mut c = Cur::new(values, arena);
    let saved = c;
    if let Some(name) = c.ident() {
        if c.at_end() {
            return Some(evaluate_feature(name, None, viewport));
        }
        if c.peek() == Some(&ComponentValue::Token(Token::Colon)) {
            c.next();
            let value = feature_value(&mut c, viewport)?;
            if !c.at_end() {
                return None;
            }
            // `min-`/`max-` prefixes are the old way to write a range.
            let lower = name.to_ascii_lowercase();
            let (base, op) = if let Some(base) = lower.strip_prefix("min-") {
                (base, Comparison::GreaterOrEqual)
            } else if let Some(base) = lower.strip_prefix("max-") {
                (base, Comparison::LessOrEqual)
            } else if let Some(base) = lower.strip_prefix("-webkit-min-") {
                (base, Comparison::GreaterOrEqual)
            } else if let Some(base) = lower.strip_prefix("-webkit-max-") {
                (base, Comparison::LessOrEqual)
            } else {
                (lower.as_str(), Comparison::Equal)
            };
            return Some(evaluate_feature(base, Some((op, value)), viewport));
        }
        if let Some(op) = comparison(&mut c) {
            let value = feature_value(&mut c, viewport)?;
            if !c.at_end() {
                return None;
            }
            return Some(evaluate_feature(name, Some((op, value)), viewport));
        }
        // An identifier that is a value: `(landscape = orientation)` is
        // not something anyone writes; treat the rest as unknown.
        c = saved;
    }
    let first = feature_value(&mut c, viewport)?;
    let first_op = comparison(&mut c)?;
    let name = c.ident()?;
    let mut result = evaluate_feature(name, Some((first_op.flipped(), first)), viewport);
    if !c.at_end() {
        let second_op = comparison(&mut c)?;
        let second = feature_value(&mut c, viewport)?;
        if !c.at_end() {
            return None;
        }
        // Both comparisons must point the same way: a < x < b.
        let direction = |op: Comparison| match op {
            Comparison::Less | Comparison::LessOrEqual => 1,
            Comparison::Greater | Comparison::GreaterOrEqual => 2,
            Comparison::Equal => 0,
        };
        if direction(first_op) == 0 || direction(first_op) != direction(second_op) {
            return None;
        }
        result = result.and(evaluate_feature(name, Some((second_op, second)), viewport));
    }
    Some(result)
}

/// Evaluates one feature. `test` is `None` in a boolean context.
fn evaluate_feature(
    name: &str,
    test: Option<(Comparison, FeatureValue)>,
    viewport: &Viewport,
) -> Tri {
    let lower = name.to_ascii_lowercase();
    let numeric = |actual: f32, accepts: fn(&FeatureValue) -> Option<f32>| match test {
        None => Tri::from(actual != 0.0),
        Some((op, value)) => match accepts(&value) {
            Some(wanted) => Tri::from(op.holds(actual, wanted)),
            None => Tri::Unknown,
        },
    };
    let length = |value: &FeatureValue| match value {
        FeatureValue::Length(px) => Some(*px),
        FeatureValue::Number(number) if *number == 0.0 => Some(0.0),
        _ => None,
    };
    let number = |value: &FeatureValue| match value {
        FeatureValue::Number(number) => Some(*number),
        _ => None,
    };
    let ratio = |value: &FeatureValue| match value {
        FeatureValue::Ratio(ratio) | FeatureValue::Number(ratio) => Some(*ratio),
        _ => None,
    };
    let resolution = |value: &FeatureValue| match value {
        FeatureValue::Resolution(dppx) => Some(*dppx),
        _ => None,
    };
    // A keyword feature: `actual` is its value here, `none` the value that
    // is false in a boolean context.
    let keyword = |actual: &str, none: &str, known: &[&str]| match test {
        None => Tri::from(actual != none),
        Some((Comparison::Equal, FeatureValue::Ident(wanted))) => {
            if known.iter().any(|value| value.eq_ignore_ascii_case(wanted)) {
                Tri::from(wanted.eq_ignore_ascii_case(actual))
            } else {
                Tri::Unknown
            }
        }
        Some(_) => Tri::Unknown,
    };
    match lower.as_str() {
        "width" | "device-width" => numeric(viewport.width, length),
        "height" | "device-height" => numeric(viewport.height, length),
        "aspect-ratio" | "device-aspect-ratio" => {
            let actual = if viewport.height > 0.0 {
                viewport.width / viewport.height
            } else {
                0.0
            };
            numeric(actual, ratio)
        }
        "orientation" => keyword(
            if viewport.height >= viewport.width {
                "portrait"
            } else {
                "landscape"
            },
            "",
            &["portrait", "landscape"],
        ),
        "resolution" => numeric(1.0, resolution),
        "device-pixel-ratio" => numeric(1.0, number),
        "color" => numeric(8.0, number),
        "color-index" | "monochrome" | "grid" => numeric(0.0, number),
        "prefers-color-scheme" => {
            keyword(viewport.features.color_scheme.as_str(), "", &["light", "dark"])
        }
        "prefers-reduced-motion" => keyword(
            viewport.features.reduced_motion.as_str(),
            "no-preference",
            &["no-preference", "reduce"],
        ),
        "prefers-reduced-transparency" => keyword(
            viewport.features.reduced_transparency.as_str(),
            "no-preference",
            &["no-preference", "reduce"],
        ),
        "prefers-reduced-data" => keyword(
            viewport.features.reduced_data.as_str(),
            "no-preference",
            &["no-preference", "reduce"],
        ),
        "prefers-contrast" => keyword(
            viewport.features.contrast.as_str(),
            "no-preference",
            &["no-preference", "more", "less", "custom"],
        ),
        "forced-colors" => keyword(
            viewport.features.forced_colors.as_str(),
            "none",
            &["none", "active"],
        ),
        "inverted-colors" => keyword(
            viewport.features.inverted_colors.as_str(),
            "none",
            &["none", "inverted"],
        ),
        "hover" | "any-hover" => keyword("hover", "none", &["none", "hover"]),
        "pointer" | "any-pointer" => keyword("fine", "none", &["none", "coarse", "fine"]),
        "update" => keyword("fast", "none", &["none", "slow", "fast"]),
        "overflow-block" => keyword("scroll", "none", &["none", "scroll", "paged"]),
        "overflow-inline" => keyword("scroll", "none", &["none", "scroll"]),
        "color-gamut" => keyword("srgb", "", &["srgb", "p3", "rec2020"]),
        "display-mode" => keyword(
            "browser",
            "",
            &[
                "browser",
                "fullscreen",
                "standalone",
                "minimal-ui",
                "picture-in-picture",
            ],
        ),
        "scripting" => keyword(
            if viewport.scripting { "enabled" } else { "none" },
            "none",
            &["none", "initial-only", "enabled"],
        ),
        _ => Tri::Unknown,
    }
}

// ----- @supports -----

/// Whether the prelude of an `@supports` rule holds. `arena` is needed
/// mutably because parsing a selector interns names.
pub(crate) fn supports_matches(values: &[ComponentValue], arena: &mut CssArena) -> bool {
    supports_matches_in(values, arena, false)
}

/// As [`supports_matches`], for a rule in a document that is in quirks
/// mode when `quirks` is set: declarations are then tested with the
/// quirky lengths and colours.
pub(crate) fn supports_matches_in(
    values: &[ComponentValue],
    arena: &mut CssArena,
    quirks: bool,
) -> bool {
    // Selectors inside `selector()` are parsed after the walk, which only
    // borrows the arena.
    let mut selectors: Vec<Vec<ComponentValue>> = Vec::new();
    let first = supports_pass(values, arena, &mut selectors, &[], quirks);
    if selectors.is_empty() {
        return first == Some(Tri::True);
    }
    let answers: Vec<bool> = selectors
        .iter()
        .map(|selector| feather_css::parse_selector_list_from_values(selector, arena).is_ok())
        .collect();
    supports_pass(values, arena, &mut Vec::new(), &answers, quirks) == Some(Tri::True)
}

/// Whether the condition of `@import ... supports(condition)` holds:
/// either a declaration (`display: grid`) or an `@supports` condition.
pub(crate) fn supports_text(condition: &str) -> bool {
    // In parentheses, both forms are an `@supports` condition.
    let mut list = feather_css::parse_component_value_list(&format!("({condition})"));
    let values = list.slice().to_vec();
    supports_matches(&values, &mut list.arena)
}

/// One evaluation of an `@supports` condition. `selector()` terms are
/// collected into `selectors`; their answers, once known, come back in
/// `answers` in the same order.
fn supports_pass(
    values: &[ComponentValue],
    arena: &CssArena,
    selectors: &mut Vec<Vec<ComponentValue>>,
    answers: &[bool],
    quirks: bool,
) -> Option<Tri> {
    let mut seen = 0;
    let mut leaf = |value: &ComponentValue, arena: &CssArena| match value {
        ComponentValue::SimpleBlock { body, .. } => {
            // ( <declaration> )
            let body = arena.values(*body);
            let mut inner = Cur::new(body, arena);
            let Some(name) = inner.ident() else {
                return Some(Tri::Unknown);
            };
            if inner.peek() != Some(&ComponentValue::Token(Token::Colon)) {
                return Some(Tri::Unknown);
            }
            let colon = body
                .iter()
                .position(|value| *value == ComponentValue::Token(Token::Colon))
                .unwrap_or(0);
            let mut value = body.get(colon + 1..).unwrap_or(&[]);
            // A trailing `!important` is allowed and ignored.
            let (end, important) = crate::sheet::strip_important(value, arena);
            if important {
                value = &value[..end];
            }
            Some(Tri::from(parse::supports_declaration(
                name, value, arena, quirks,
            )))
        }
        ComponentValue::Function { name, args } => {
            if arena.str(*name).eq_ignore_ascii_case("selector") {
                let answer = answers.get(seen).copied();
                seen += 1;
                selectors.push(arena.values(*args).to_vec());
                Some(match answer {
                    Some(supported) => Tri::from(supported),
                    None => Tri::Unknown,
                })
            } else {
                Some(Tri::Unknown)
            }
        }
        ComponentValue::Token(_) => None,
    };
    let mut c = Cur::new(values, arena);
    let value = condition(&mut c, true, 0, &mut leaf)?;
    c.at_end().then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn media(text: &str, width: f32, height: f32) -> bool {
        media_attribute_matches(text, &Viewport::new(width, height))
    }

    #[test]
    fn types() {
        assert!(media("", 800.0, 600.0));
        assert!(media("all", 800.0, 600.0));
        assert!(media("screen", 800.0, 600.0));
        assert!(media("SCREEN", 800.0, 600.0));
        assert!(media("only screen", 800.0, 600.0));
        assert!(!media("print", 800.0, 600.0));
        assert!(media("not print", 800.0, 600.0));
        assert!(!media("not screen", 800.0, 600.0));
        assert!(media("print, screen", 800.0, 600.0));
        assert!(!media("speech, print", 800.0, 600.0));
        assert!(!media("unknowntype", 800.0, 600.0));
    }

    #[test]
    fn width_and_height() {
        assert!(media("(min-width: 600px)", 800.0, 600.0));
        assert!(!media("(min-width: 801px)", 800.0, 600.0));
        assert!(media("(max-width: 800px)", 800.0, 600.0));
        assert!(!media("(max-width: 799px)", 800.0, 600.0));
        assert!(media("(width: 800px)", 800.0, 600.0));
        assert!(!media("(width: 801px)", 800.0, 600.0));
        assert!(media(
            "(min-height: 600px) and (max-height: 600px)",
            800.0,
            600.0
        ));
        assert!(media("screen and (min-width: 50em)", 800.0, 600.0));
        assert!(!media("screen and (min-width: 50.1em)", 800.0, 600.0));
        assert!(media("(width)", 800.0, 600.0));
        assert!(!media("(width)", 0.0, 600.0));
        assert!(!media("print and (min-width: 1px)", 800.0, 600.0));
    }

    #[test]
    fn range_syntax() {
        assert!(media("(width >= 600px)", 800.0, 600.0));
        assert!(media("(width > 799px)", 800.0, 600.0));
        assert!(!media("(width > 800px)", 800.0, 600.0));
        assert!(media("(width <= 800px)", 800.0, 600.0));
        assert!(!media("(width < 800px)", 800.0, 600.0));
        assert!(media("(width = 800px)", 800.0, 600.0));
        assert!(media("(600px <= width)", 800.0, 600.0));
        assert!(media("(400px <= width <= 800px)", 800.0, 600.0));
        assert!(!media("(400px <= width < 800px)", 800.0, 600.0));
        assert!(media("(900px > width > 700px)", 800.0, 600.0));
        assert!(!media("(400px <= width >= 800px)", 800.0, 600.0));
        assert!(media("(height < 601px) and (width >= 800px)", 800.0, 600.0));
    }

    #[test]
    fn conditions() {
        assert!(media(
            "(min-width: 1px) or (min-width: 9999px)",
            800.0,
            600.0
        ));
        assert!(media("not (min-width: 9999px)", 800.0, 600.0));
        assert!(media(
            "((min-width: 1px) and (not (max-width: 1px)))",
            800.0,
            600.0
        ));
        // `and` and `or` cannot be mixed at one level.
        assert!(!media("(width) and (height) or (color)", 800.0, 600.0));
        // `or` is not allowed after a media type.
        assert!(!media("screen and (width) or (height)", 800.0, 600.0));
        assert!(!media("screen and", 800.0, 600.0));
        assert!(!media("and (width)", 800.0, 600.0));
        assert!(!media("(width: )", 800.0, 600.0));
    }

    #[test]
    fn other_features() {
        assert!(media("(orientation: landscape)", 800.0, 600.0));
        assert!(!media("(orientation: portrait)", 800.0, 600.0));
        assert!(media("(orientation: portrait)", 600.0, 800.0));
        assert!(media("(prefers-color-scheme: light)", 800.0, 600.0));
        assert!(!media("(prefers-color-scheme: dark)", 800.0, 600.0));
        assert!(media(
            "(prefers-reduced-motion: no-preference)",
            800.0,
            600.0
        ));
        assert!(!media("(prefers-reduced-motion: reduce)", 800.0, 600.0));
        assert!(!media("(prefers-reduced-motion)", 800.0, 600.0));
        assert!(media("(hover: hover)", 800.0, 600.0));
        assert!(media("(min-resolution: 1dppx)", 800.0, 600.0));
        assert!(!media("(min-resolution: 2dppx)", 800.0, 600.0));
        assert!(!media("(-webkit-min-device-pixel-ratio: 2)", 800.0, 600.0));
        assert!(media("(min-aspect-ratio: 4/3)", 800.0, 600.0));
        assert!(!media("(min-aspect-ratio: 16/9)", 800.0, 600.0));
        assert!(media("(color)", 800.0, 600.0));
        assert!(!media("(monochrome)", 800.0, 600.0));
    }

    #[test]
    fn scripting_feature() {
        let off = Viewport::new(800.0, 600.0);
        assert!(!off.scripting);
        assert!(!media_attribute_matches("(scripting)", &off));
        assert!(media_attribute_matches("(scripting: none)", &off));
        assert!(!media_attribute_matches("(scripting: enabled)", &off));
        assert!(!media_attribute_matches("(scripting: initial-only)", &off));
        assert!(!media_attribute_matches("(scripting: bogus)", &off));

        let on = Viewport::new(800.0, 600.0).with_scripting(true);
        assert!(on.scripting);
        assert!(media_attribute_matches("(scripting)", &on));
        assert!(media_attribute_matches("(scripting: enabled)", &on));
        assert!(media_attribute_matches("(SCRIPTING: ENABLED)", &on));
        assert!(!media_attribute_matches("(scripting: none)", &on));
        assert!(!media_attribute_matches("(scripting: initial-only)", &on));
        assert!(!media_attribute_matches("(scripting: bogus)", &on));
    }

    #[test]
    fn unknown_is_never_true() {
        assert!(!media("(frobnicate)", 800.0, 600.0));
        assert!(!media("not (frobnicate)", 800.0, 600.0));
        assert!(!media("(frobnicate: 3)", 800.0, 600.0));
        assert!(!media("not (frobnicate: 3)", 800.0, 600.0));
        assert!(media("(frobnicate) or (width)", 800.0, 600.0));
        assert!(!media("(frobnicate) and (width)", 800.0, 600.0));
        assert!(!media("not ((frobnicate) or (width: 1px))", 800.0, 600.0));
        assert!(!media("screen and (orientation: sideways)", 800.0, 600.0));
        assert!(!media(
            "not screen and (orientation: sideways)",
            800.0,
            600.0
        ));
        // The bad query is false; the list still matches through the other.
        assert!(media("(frobnicate), screen", 800.0, 600.0));
    }

    fn supports(text: &str) -> bool {
        let mut list = feather_css::parse_component_value_list(text);
        let values = list.slice().to_vec();
        supports_matches(&values, &mut list.arena)
    }

    #[test]
    fn supports_conditions() {
        assert!(supports("(display: flex)"));
        assert!(supports("(display: grid)"));
        assert!(!supports("(display: frobnicate)"));
        assert!(!supports("(frobnicate: 1)"));
        assert!(supports("not (frobnicate: 1)"));
        assert!(supports("(display: flex) and (color: red)"));
        assert!(!supports("(display: flex) and (color: 12px)"));
        assert!(supports("(display: frob) or (color: red)"));
        assert!(supports("((display: flex))"));
        assert!(supports("(--custom: anything at all)"));
        assert!(supports("(color: var(--x))"));
        assert!(supports("(color: red !important)"));
        assert!(supports("selector(a > b)"));
        assert!(supports("selector(:is(a, b))"));
        assert!(!supports("selector(a >)"));
        assert!(!supports("selector(:frobnicate)"));
        assert!(supports("not selector(:frobnicate)"));
        assert!(!supports("frob(1)"));
        assert!(!supports("not frob(1)"));
        assert!(!supports("(display: flex) and"));
        assert!(!supports(""));
    }

    #[test]
    fn emulated_media_type_and_features() {
        let matches_vp = |query: &str, vp: &Viewport| {
            let list = feather_css::parse_component_value_list(query);
            media_matches(list.slice(), &list.arena, vp)
        };

        let default_vp = Viewport::new(1024.0, 768.0);
        assert!(matches_vp("screen", &default_vp));
        assert!(!matches_vp("print", &default_vp));
        assert!(matches_vp("(prefers-color-scheme: light)", &default_vp));
        assert!(!matches_vp("(prefers-color-scheme: dark)", &default_vp));

        let mut em = EmulatedMedia::DEFAULT;
        em.apply_cdp(
            Some("print"),
            Some(&[
                ("prefers-color-scheme".into(), "dark".into()),
                ("prefers-reduced-motion".into(), "reduce".into()),
                ("forced-colors".into(), "active".into()),
                ("prefers-contrast".into(), "more".into()),
                ("prefers-reduced-transparency".into(), "reduce".into()),
                ("prefers-reduced-data".into(), "reduce".into()),
                ("inverted-colors".into(), "inverted".into()),
            ]),
        );
        let vp = Viewport::new(800.0, 600.0).with_emulated_media(em);
        assert!(matches_vp("print", &vp));
        assert!(!matches_vp("screen", &vp));
        assert!(matches_vp("all", &vp));
        assert!(matches_vp("(prefers-color-scheme: dark)", &vp));
        assert!(!matches_vp("(prefers-color-scheme: light)", &vp));
        assert!(matches_vp("(prefers-reduced-motion: reduce)", &vp));
        assert!(matches_vp("(forced-colors: active)", &vp));
        assert!(matches_vp("(prefers-contrast: more)", &vp));
        assert!(matches_vp("(prefers-reduced-transparency: reduce)", &vp));
        assert!(matches_vp("(prefers-reduced-data: reduce)", &vp));
        assert!(matches_vp("(inverted-colors: inverted)", &vp));

        // Reset via empty CDP call.
        em.apply_cdp(None, None);
        let reset_vp = Viewport::new(800.0, 600.0).with_emulated_media(em);
        assert!(matches_vp("screen", &reset_vp));
        assert!(!matches_vp("print", &reset_vp));
        assert!(matches_vp("(prefers-color-scheme: light)", &reset_vp));
    }
}

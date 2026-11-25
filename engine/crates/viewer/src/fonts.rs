//! `@font-face`: reading the rules out of a stylesheet and choosing which
//! font files a page needs. The loader fetches them; the drawing layer
//! registers the bytes under the family name the stylesheet chose.

use feather_css::{ComponentValue, CssArena, Rule, RuleItem, Stylesheet, Token};

/// One `@font-face` rule that names a family and at least one source.
#[derive(Debug, Clone, PartialEq)]
pub struct FontFace {
    /// The name the page's styles use for this font.
    pub family: String,
    /// Where the font may come from, in the order to try.
    pub sources: Vec<FontSource>,
    /// 1 to 1000. For a range (`font-weight: 100 900`, a variable font)
    /// this is 400 if the range holds it, else the nearer end.
    pub weight: u16,
    pub slant: Slant,
    /// `unicode-range`: the characters this face is for, as inclusive
    /// ranges. Empty means every character.
    pub unicode_range: Vec<(u32, u32)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slant {
    Normal,
    Italic,
    Oblique,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FontSource {
    /// A file to fetch: the address as written, and the `format(...)` hint
    /// in lower case if there is one.
    Url { url: String, format: Option<String> },
    /// A font installed on the machine, by name.
    Local(String),
}

impl FontSource {
    /// Whether the drawing layer can read a file of this declared format.
    /// A source without a hint is worth trying.
    pub fn is_usable(&self) -> bool {
        match self {
            FontSource::Url { format: None, .. } => true,
            FontSource::Url {
                format: Some(format),
                ..
            } => matches!(
                format.as_str(),
                "truetype"
                    | "opentype"
                    | "woff"
                    | "woff2"
                    | "collection"
                    | "truetype-variations"
                    | "opentype-variations"
                    | "woff-variations"
                    | "woff2-variations"
            ),
            FontSource::Local(_) => false,
        }
    }
}

/// The `@font-face` rules at the top level of a stylesheet, in order.
/// Rules inside `@media`, `@supports` and `@layer` blocks are not looked
/// for yet.
pub fn font_faces(sheet: &Stylesheet) -> Vec<FontFace> {
    let arena = &sheet.arena;
    let mut faces = Vec::new();
    for item in &sheet.rules {
        let RuleItem::Rule(Rule::At(rule)) = item else {
            continue;
        };
        let (true, Some(block)) = (
            arena.str(rule.name).eq_ignore_ascii_case("font-face"),
            rule.block,
        ) else {
            continue;
        };
        let mut face = FontFace {
            family: String::new(),
            sources: Vec::new(),
            weight: 400,
            slant: Slant::Normal,
            unicode_range: Vec::new(),
        };
        // A later descriptor of the same name replaces an earlier one, but
        // only if it is valid.
        for declaration in arena
            .values(block)
            .split(|value| matches!(value, ComponentValue::Token(Token::Semicolon)))
        {
            let declaration = trim(declaration);
            let [ComponentValue::Token(Token::Ident(name)), rest @ ..] = declaration else {
                continue;
            };
            let [ComponentValue::Token(Token::Colon), value @ ..] = trim(rest) else {
                continue;
            };
            let value = trim(value);
            match arena.str(*name).to_ascii_lowercase().as_str() {
                "font-family" => {
                    if let Some(family) = family_name(arena, value) {
                        face.family = family;
                    }
                }
                "src" => {
                    let sources = sources(arena, value);
                    if !sources.is_empty() {
                        face.sources = sources;
                    }
                }
                "font-weight" => {
                    if let Some(weight) = weight(arena, value) {
                        face.weight = weight;
                    }
                }
                "font-style" => {
                    if let Some(slant) = slant(arena, value) {
                        face.slant = slant;
                    }
                }
                "unicode-range" => {
                    if let Some(ranges) = unicode_range(value) {
                        face.unicode_range = ranges;
                    }
                }
                _ => {}
            }
        }
        if !face.family.is_empty() && !face.sources.is_empty() {
            faces.push(face);
        }
    }
    faces
}

fn is_space(value: &ComponentValue) -> bool {
    matches!(value, ComponentValue::Token(Token::Whitespace))
}

fn trim(mut values: &[ComponentValue]) -> &[ComponentValue] {
    while let [first, rest @ ..] = values {
        if !is_space(first) {
            break;
        }
        values = rest;
    }
    while let [rest @ .., last] = values {
        if !is_space(last) {
            break;
        }
        values = rest;
    }
    values
}

/// A family name: one string, or identifiers joined by single spaces.
fn family_name(arena: &CssArena, value: &[ComponentValue]) -> Option<String> {
    if let [ComponentValue::Token(Token::String(text))] = value {
        let name = arena.str(*text);
        return (!name.is_empty()).then(|| name.to_string());
    }
    let mut words = Vec::new();
    for part in value {
        match part {
            ComponentValue::Token(Token::Ident(word)) => words.push(arena.str(*word)),
            part if is_space(part) => {}
            _ => return None,
        }
    }
    (!words.is_empty()).then(|| words.join(" "))
}

fn sources(arena: &CssArena, value: &[ComponentValue]) -> Vec<FontSource> {
    let mut found = Vec::new();
    for entry in value.split(|value| matches!(value, ComponentValue::Token(Token::Comma))) {
        let entry = trim(entry);
        let Some((first, hints)) = entry.split_first() else {
            continue;
        };
        let function = |value: &ComponentValue, wanted: &str| match value {
            ComponentValue::Function { name, args }
                if arena.str(*name).eq_ignore_ascii_case(wanted) =>
            {
                Some(trim(arena.values(*args)))
            }
            _ => None,
        };
        if let Some(arguments) = function(first, "local") {
            if let Some(name) = family_name(arena, arguments) {
                found.push(FontSource::Local(name));
            }
            continue;
        }
        let url = match first {
            ComponentValue::Token(Token::Url(text)) => arena.str(*text),
            _ => match function(first, "url") {
                Some([ComponentValue::Token(Token::String(text))]) => arena.str(*text),
                _ => continue,
            },
        };
        if url.is_empty() {
            continue;
        }
        let format = hints
            .iter()
            .find_map(|hint| match function(hint, "format")? {
                [ComponentValue::Token(Token::String(text) | Token::Ident(text))] => {
                    Some(arena.str(*text).to_ascii_lowercase())
                }
                _ => None,
            });
        found.push(FontSource::Url {
            url: url.to_string(),
            format,
        });
    }
    found
}

fn weight(arena: &CssArena, value: &[ComponentValue]) -> Option<u16> {
    let one = |value: &ComponentValue| match value {
        ComponentValue::Token(Token::Ident(word)) => {
            match arena.str(*word).to_ascii_lowercase().as_str() {
                "normal" => Some(400.0),
                "bold" => Some(700.0),
                _ => None,
            }
        }
        ComponentValue::Token(Token::Number(number)) => {
            let number = arena.number(*number).value;
            (1.0..=1000.0).contains(&number).then_some(number)
        }
        _ => None,
    };
    let parts: Vec<&ComponentValue> = value.iter().filter(|part| !is_space(part)).collect();
    let chosen = match parts.as_slice() {
        [only] => one(only)?,
        [low, high] => {
            let (low, high) = (one(low)?, one(high)?);
            let (low, high) = (low.min(high), low.max(high));
            400f64.clamp(low, high)
        }
        _ => return None,
    };
    Some(chosen.round() as u16)
}

fn slant(arena: &CssArena, value: &[ComponentValue]) -> Option<Slant> {
    let ComponentValue::Token(Token::Ident(word)) = value.first()? else {
        return None;
    };
    match arena.str(*word).to_ascii_lowercase().as_str() {
        "normal" if value.len() == 1 => Some(Slant::Normal),
        "italic" if value.len() == 1 => Some(Slant::Italic),
        // `oblique` may be followed by one or two angles.
        "oblique" => Some(Slant::Oblique),
        _ => None,
    }
}

fn unicode_range(value: &[ComponentValue]) -> Option<Vec<(u32, u32)>> {
    let mut ranges = Vec::new();
    for entry in value.split(|value| matches!(value, ComponentValue::Token(Token::Comma))) {
        match trim(entry) {
            [ComponentValue::Token(Token::UnicodeRange { start, end })]
                if start <= end && *end <= 0x10FFFF =>
            {
                ranges.push((*start, *end));
            }
            _ => return None,
        }
    }
    Some(ranges)
}

/// The characters a page's text is made of, coarsely: which blocks of 256
/// code points occur. Used to leave alone the font files a page cannot
/// need (sites often split one font into dozens of files by script).
#[derive(Debug, Clone, Default)]
pub struct CharacterBlocks {
    /// One bit per block of 256 code points, U+0000 to U+10FFFF.
    bits: Vec<u64>,
}

impl CharacterBlocks {
    pub fn new() -> CharacterBlocks {
        CharacterBlocks {
            bits: vec![0; (0x110000 >> 8) / 64 + 1],
        }
    }

    pub fn add(&mut self, text: &str) {
        if self.bits.is_empty() {
            *self = CharacterBlocks::new();
        }
        // Most text is ASCII: one bit, set once.
        if text.is_ascii() {
            if !text.is_empty() {
                self.bits[0] |= 1;
            }
            return;
        }
        for character in text.chars() {
            let block = (character as usize) >> 8;
            self.bits[block / 64] |= 1 << (block % 64);
        }
    }

    fn has_block(&self, block: usize) -> bool {
        self.bits
            .get(block / 64)
            .is_some_and(|word| word & (1 << (block % 64)) != 0)
    }

    /// Whether the page may contain a character this face is for. Errs on
    /// the side of yes: a block counts if any part of it is in a range.
    pub fn may_need(&self, face: &FontFace) -> bool {
        face.unicode_range.is_empty()
            || face.unicode_range.iter().any(|&(start, end)| {
                ((start as usize >> 8)..=(end as usize >> 8)).any(|block| self.has_block(block))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn faces(css: &str) -> Vec<FontFace> {
        font_faces(&feather_css::parse_stylesheet(css))
    }

    fn url(url: &str, format: Option<&str>) -> FontSource {
        FontSource::Url {
            url: url.into(),
            format: format.map(str::to_string),
        }
    }

    #[test]
    fn the_test_font_rule() {
        // /fonts/ahem.css of web-platform-tests.
        let found =
            faces("@font-face {\n  font-family: 'Ahem';\n  src: url('/fonts/Ahem.ttf');\n}\n");
        assert_eq!(
            found,
            [FontFace {
                family: "Ahem".into(),
                sources: vec![url("/fonts/Ahem.ttf", None)],
                weight: 400,
                slant: Slant::Normal,
                unicode_range: vec![],
            }]
        );
    }

    #[test]
    fn descriptors() {
        let found = faces(
            "@charset \"utf-8\";
             p { color: red }
             @FONT-FACE {
               Font-Family: Open   Sans ;
               src: local(Open Sans), local(\"OpenSans-Bold\"),
                    url(a.woff2) format(\"woff2\"), url( \"b.woff\" ) format(woff) tech(variations),
                    url(c.eot?#iefix) format('embedded-opentype'), url(), nonsense(1);
               font-weight: BOLD;
               font-style: italic;
               unicode-range: U+0000-00FF, U+0131, U+4??;
               font-display: swap
             }
             @font-face { font-family: Range; src: url(r.ttf); font-weight: 100 900; font-style: oblique 10deg }
             @font-face { font-family: Heavy; src: url(h.ttf); font-weight: 600 900 }
             @font-face { font-family: Light; src: url(l.ttf); font-weight: 300 100 }
             @font-face { font-family: Twice; src: url(1.ttf); src: bogus; font-weight: 250; font-weight: 0;
                          font-style: slanted; unicode-range: nonsense }",
        );
        assert_eq!(found.len(), 5, "{found:#?}");
        assert_eq!(
            found[0],
            FontFace {
                family: "Open Sans".into(),
                sources: vec![
                    FontSource::Local("Open Sans".into()),
                    FontSource::Local("OpenSans-Bold".into()),
                    url("a.woff2", Some("woff2")),
                    url("b.woff", Some("woff")),
                    url("c.eot?#iefix", Some("embedded-opentype")),
                ],
                weight: 700,
                slant: Slant::Italic,
                unicode_range: vec![(0, 0xFF), (0x131, 0x131), (0x400, 0x4FF)],
            }
        );
        let usable: Vec<bool> = found[0].sources.iter().map(FontSource::is_usable).collect();
        assert_eq!(usable, [false, false, true, true, false]);
        assert_eq!((found[1].weight, found[1].slant), (400, Slant::Oblique));
        assert_eq!(found[2].weight, 600);
        assert_eq!(found[3].weight, 300);
        // Invalid later descriptors do not undo valid earlier ones.
        assert_eq!(found[4].sources, [url("1.ttf", None)]);
        assert_eq!((found[4].weight, found[4].slant), (250, Slant::Normal));
        assert!(found[4].unicode_range.is_empty());
    }

    #[test]
    fn rules_that_are_not_faces() {
        for css in [
            "",
            "@font-face;",
            "@font-face {}",
            "@font-face { font-family: NoSource }",
            "@font-face { src: url(no-family.ttf) }",
            "@font-face { font-family: \"\"; src: url(a.ttf) }",
            "@font-face { font-family: a, b; src: url(a.ttf) }",
            "@font-face { font-family: X; src: local(Only) , }",
            "@font-feature-values X { }",
            "@media screen { @font-face { font-family: Nested; src: url(n.ttf) } }",
            "p { font-family: X; src: url(a.ttf) }",
        ] {
            let found = faces(css);
            let wanted = usize::from(css.contains("local(Only)"));
            assert_eq!(found.len(), wanted, "{css}: {found:?}");
        }
    }

    #[test]
    fn faces_a_page_cannot_need() {
        let found = faces(
            "@font-face { font-family: A; src: url(latin.woff2); unicode-range: U+0000-00FF, U+2000-206F }
             @font-face { font-family: A; src: url(cyrillic.woff2); unicode-range: U+0400-045F }
             @font-face { font-family: A; src: url(cjk.woff2); unicode-range: U+4E00-9FFF }
             @font-face { font-family: B; src: url(all.woff2) }",
        );
        let needed = |text: &[&str]| {
            let mut blocks = CharacterBlocks::new();
            for part in text {
                blocks.add(part);
            }
            let urls: Vec<String> = found
                .iter()
                .filter(|face| blocks.may_need(face))
                .map(|face| match &face.sources[0] {
                    FontSource::Url { url, .. } => url.clone(),
                    FontSource::Local(name) => name.clone(),
                })
                .collect();
            urls.join(" ")
        };
        assert_eq!(needed(&["plain text"]), "latin.woff2 all.woff2");
        assert_eq!(needed(&["a dash \u{2014} here"]), "latin.woff2 all.woff2");
        assert_eq!(
            needed(&["\u{43f}\u{440}\u{438}"]),
            "cyrillic.woff2 all.woff2"
        );
        assert_eq!(
            needed(&["mixed", "\u{4e2d}\u{6587}", "\u{416}"]),
            "latin.woff2 cyrillic.woff2 cjk.woff2 all.woff2"
        );
        // A page without text needs only what has no range.
        assert_eq!(needed(&[]), "all.woff2");
        assert_eq!(needed(&[""]), "all.woff2");
        let mut unset = CharacterBlocks::default();
        assert!(!unset.may_need(&found[0]));
        unset.add("\u{10FFFF}x");
        assert!(unset.may_need(&found[0]));
    }
}

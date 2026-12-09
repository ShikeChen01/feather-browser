//! What CSSOM shows of a style sheet: its rules as `CSSRule` objects
//! would hold them, with selectors, media queries, keyframe selectors and
//! declarations already validated and serialized (CSSOM §6.4, §6.6,
//! §6.7). The host builds its `CSSStyleSheet` objects from these, and
//! writes a changed sheet back as text, which the cascade parses again.
//!
//! Nothing here is used by plain styling: a page that never touches
//! CSSOM never builds these.

use feather_css::{
    self as css, AnPlusB, AttributeOp, CaseSensitivity, Combinator, ComplexSelector, ComponentValue,
    CompoundSelector, CssArena, NamespacePrefix, PseudoClass, PseudoElement, RelativeSelector,
    SelectorList, SubclassSelector, Token, TypeSelector,
};

use crate::sheet::{BlockItem, Item, next_block_item, next_rule};
use crate::var::{serialize, serialize_identifier, serialize_string, trim};

/// A declaration of a rule: `name: value !important`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CssomDeclaration {
    /// ASCII lowercase, but for custom properties (`--x`), kept as written.
    pub name: String,
    /// The value as CSS text, white space collapsed.
    pub value: String,
    pub important: bool,
}

/// A rule as CSSOM shows it.
#[derive(Clone, Debug, PartialEq)]
pub enum CssomRule {
    /// `CSSStyleRule`; `rules` are nested rules (CSS Nesting).
    Style { selector: String, declarations: Vec<CssomDeclaration>, rules: Vec<CssomRule> },
    /// `CSSImportRule`: the address as written, `layer(name)` (`Some("")`
    /// for `layer` alone), `supports(...)`, the media list.
    Import { href: String, layer: Option<String>, supports: Option<String>, media: Vec<String> },
    Media { media: Vec<String>, rules: Vec<CssomRule> },
    Supports { condition: String, rules: Vec<CssomRule> },
    Container { condition: String, rules: Vec<CssomRule> },
    /// `@layer name { ... }` (`name` empty for an anonymous layer).
    LayerBlock { name: String, rules: Vec<CssomRule> },
    /// `@layer a, b;`
    LayerStatement { names: Vec<String> },
    FontFace { declarations: Vec<CssomDeclaration> },
    Page { selector: String, declarations: Vec<CssomDeclaration> },
    Keyframes { name: String, keyframes: Vec<(String, Vec<CssomDeclaration>)> },
    Namespace { prefix: String, uri: String },
    CounterStyle { name: String, declarations: Vec<CssomDeclaration> },
    Property { name: String, declarations: Vec<CssomDeclaration> },
    FontPaletteValues { name: String, declarations: Vec<CssomDeclaration> },
    StartingStyle { rules: Vec<CssomRule> },
    Scope { prelude: String, rules: Vec<CssomRule> },
    /// Declarations after a nested rule (`CSSNestedDeclarations`).
    NestedDeclarations { declarations: Vec<CssomDeclaration> },
}

/// Where a rule is: decides what it may be.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RuleContext {
    /// The top level of a sheet.
    Sheet,
    /// Inside a group rule (`@media`, `@supports`, ...) not in a style rule.
    Group,
    /// Inside a style rule, or inside a group rule inside one.
    Nested,
}

/// The `@namespace` rules in force: the default namespace and the
/// declared prefixes. Selectors with an undeclared prefix are invalid.
#[derive(Clone, Debug, Default)]
pub struct Namespaces {
    pub default: Option<String>,
    pub prefixes: Vec<(String, String)>,
}

impl Namespaces {
    fn knows(&self, prefix: &str) -> bool {
        self.prefixes.iter().any(|(p, _)| p == prefix)
    }
}

const MAX_DEPTH: usize = 32;

/// The rules of a sheet, as CSSOM's `cssRules` would list them: invalid
/// rules, `@charset`, and `@import` / `@namespace` rules out of place are
/// left out.
pub fn cssom_rules(sheet: &css::Stylesheet) -> Vec<CssomRule> {
    let mut namespaces = Namespaces::default();
    let mut out = Vec::new();
    // 0: imports allowed; 1: namespaces allowed; 2: neither.
    let mut state = 0u8;
    for item in &sheet.rules {
        let css::RuleItem::Rule(rule) = item else {
            continue;
        };
        let item = match *rule {
            css::Rule::Qualified(q) => Item::Rule {
                prelude: sheet.arena.values(q.prelude),
                block: q.block,
            },
            css::Rule::At(a) => Item::At {
                name: a.name,
                prelude: sheet.arena.values(a.prelude),
                block: a.block,
            },
        };
        let name = match &item {
            Item::At { name, .. } => sheet.arena.str(*name).to_ascii_lowercase(),
            _ => String::new(),
        };
        match name.as_str() {
            "charset" => continue,
            "import" if state > 0 => continue,
            "namespace" if state > 1 => continue,
            _ => {}
        }
        let Some(rule) = convert(item, &sheet.arena, &mut namespaces, RuleContext::Sheet, 0) else {
            if !matches!(name.as_str(), "import" | "namespace" | "layer") {
                state = 2;
            }
            continue;
        };
        match &rule {
            CssomRule::Import { .. } => {}
            CssomRule::Namespace { .. } => state = 1,
            CssomRule::LayerStatement { .. } => {}
            _ => state = 2,
        }
        out.push(rule);
    }
    out
}

/// Why a rule given to `insertRule` was refused.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RuleError {
    /// Not one rule, or not a valid one.
    Syntax,
}

/// Parses one rule for `insertRule` / `appendRule` in `context`.
pub fn cssom_parse_rule(text: &str, context: RuleContext, namespaces: &Namespaces) -> Result<CssomRule, RuleError> {
    let mut ns = namespaces.clone();
    if context == RuleContext::Nested {
        // A nested rule may be a style rule with a relative selector or
        // declarations alone; try it as the contents of a block.
        let list = css::parse_component_value_list(text);
        let items = trim(list.slice());
        let mut position = 0;
        let mut found = None;
        while let Some(item) = next_block_item(items, &mut position, &list.arena) {
            if found.is_some() {
                return Err(RuleError::Syntax);
            }
            found = Some(match item {
                BlockItem::Rule { prelude, block } => convert(Item::Rule { prelude, block }, &list.arena, &mut ns, context, 0),
                BlockItem::At { name, prelude, block } => {
                    convert(Item::At { name, prelude, block }, &list.arena, &mut ns, context, 0)
                }
                _ => None,
            });
        }
        return found.flatten().ok_or(RuleError::Syntax);
    }
    let parsed = css::parse_rule(text);
    let Ok(rule) = parsed.result else {
        return Err(RuleError::Syntax);
    };
    let arena = &parsed.arena;
    let item = match rule {
        css::Rule::Qualified(q) => Item::Rule {
            prelude: arena.values(q.prelude),
            block: q.block,
        },
        css::Rule::At(a) => Item::At {
            name: a.name,
            prelude: arena.values(a.prelude),
            block: a.block,
        },
    };
    if let Item::At { name, .. } = &item
        && arena.str(*name).eq_ignore_ascii_case("charset")
    {
        return Err(RuleError::Syntax);
    }
    convert(item, arena, &mut ns, context, 0).ok_or(RuleError::Syntax)
}

/// The declarations of a declaration block's text (`cssText`, `addRule`),
/// invalid ones left out; `descriptors` keeps every declaration (as in
/// `@font-face`).
pub fn cssom_declarations(text: &str, descriptors: bool) -> Vec<CssomDeclaration> {
    let list = css::parse_component_value_list(text);
    let (declarations, _) = block(list.slice(), &list.arena, &mut Namespaces::default(), Body::Declarations { descriptors }, 0);
    declarations
}

/// `value` checked for property `name` (lowercase, or a custom property)
/// and serialized; `None` when it is not valid for it. A shorthand is
/// kept as one declaration.
pub fn cssom_value(name: &str, value: &str) -> Option<String> {
    let list = css::parse_component_value_list(value);
    let values = trim(list.slice());
    let (end, important) = crate::sheet::strip_important(values, &list.arena);
    if important {
        return None;
    }
    let values = trim(&values[..end]);
    if values.is_empty() && !name.starts_with("--") {
        return None;
    }
    if !crate::parse::supports_declaration(name, values, &list.arena, false) {
        return None;
    }
    Some(values_text(values, &list.arena))
}

/// A selector list checked and serialized (`selectorText`); `None` when
/// it is not valid.
pub fn cssom_selector(text: &str, namespaces: &Namespaces) -> Option<String> {
    let list = css::parse_selector_list(text).ok()?;
    selector_list(&list, namespaces)
}

/// A media query list's queries, each serialized ("not all" for one that
/// does not parse); empty for an empty list.
pub fn cssom_media(text: &str) -> Vec<String> {
    let list = css::parse_component_value_list(text);
    media_list(list.slice(), &list.arena)
}

/// A keyframe selector (`from`, `50%`, `to, 0%`) serialized as
/// percentages; `None` when it is not valid.
pub fn cssom_keyframe_selector(text: &str) -> Option<String> {
    let list = css::parse_component_value_list(text);
    keyframe_key(trim(list.slice()), &list.arena)
}

/// Serializes component values as CSS text with no white space at
/// either end.
fn values_text(values: &[ComponentValue], arena: &CssArena) -> String {
    let mut out = String::new();
    serialize(trim(values), arena, &mut out);
    out
}

/// Turns one parsed rule into what CSSOM shows, or `None` if it is
/// invalid where it is.
fn convert(item: Item<'_>, arena: &CssArena, ns: &mut Namespaces, context: RuleContext, depth: usize) -> Option<CssomRule> {
    if depth > MAX_DEPTH {
        return None;
    }
    let inner = |context: RuleContext| match context {
        RuleContext::Sheet | RuleContext::Group => RuleContext::Group,
        RuleContext::Nested => RuleContext::Nested,
    };
    match item {
        Item::Rule { prelude, block: body } => {
            let selector = if context == RuleContext::Nested {
                nested_selector(prelude, arena, ns)?
            } else {
                let text = values_text(prelude, arena);
                let list = css::parse_selector_list(&text).ok()?;
                selector_list(&list, ns)?
            };
            let (declarations, rules) = block(arena.values(body), arena, ns, Body::Style, depth + 1);
            Some(CssomRule::Style { selector, declarations, rules })
        }
        Item::At { name, prelude, block: body } => {
            let name = arena.str(name).to_ascii_lowercase();
            let prelude = trim(prelude);
            let rules_of = |ns: &mut Namespaces, context: RuleContext| -> Vec<CssomRule> {
                body.map(|b| {
                    let body = if context == RuleContext::Nested { Body::NestedGroup } else { Body::Rules };
                    block(arena.values(b), arena, ns, body, depth + 1).1
                })
                .unwrap_or_default()
            };
            let declarations_of = |ns: &mut Namespaces, descriptors: bool| -> Vec<CssomDeclaration> {
                body.map(|b| block(arena.values(b), arena, ns, Body::Declarations { descriptors }, depth + 1).0)
                    .unwrap_or_default()
            };
            match name.as_str() {
                "media" => {
                    body?;
                    let media = media_list(prelude, arena);
                    let rules = rules_of(ns, inner(context));
                    Some(CssomRule::Media { media, rules })
                }
                "supports" => {
                    body?;
                    if prelude.is_empty() {
                        return None;
                    }
                    let condition = normalize_condition(prelude, arena);
                    let rules = rules_of(ns, inner(context));
                    Some(CssomRule::Supports { condition, rules })
                }
                "container" => {
                    body?;
                    let condition = normalize_condition(prelude, arena);
                    let rules = rules_of(ns, inner(context));
                    Some(CssomRule::Container { condition, rules })
                }
                "starting-style" => {
                    body?;
                    if !prelude.is_empty() {
                        return None;
                    }
                    Some(CssomRule::StartingStyle { rules: rules_of(ns, inner(context)) })
                }
                "scope" => {
                    body?;
                    let prelude = values_text(prelude, arena);
                    Some(CssomRule::Scope { prelude, rules: rules_of(ns, inner(context)) })
                }
                "layer" => {
                    let names = layer_names(prelude, arena)?;
                    match body {
                        Some(_) => {
                            if names.len() > 1 {
                                return None;
                            }
                            let name = names.into_iter().next().unwrap_or_default();
                            Some(CssomRule::LayerBlock { name, rules: rules_of(ns, inner(context)) })
                        }
                        None => {
                            if names.is_empty() {
                                return None;
                            }
                            Some(CssomRule::LayerStatement { names })
                        }
                    }
                }
                "import" if context == RuleContext::Sheet && body.is_none() => import(prelude, arena),
                "namespace" if context == RuleContext::Sheet && body.is_none() => {
                    let rule = namespace(prelude, arena)?;
                    if let CssomRule::Namespace { prefix, uri } = &rule {
                        if prefix.is_empty() {
                            ns.default = Some(uri.clone());
                        } else {
                            ns.prefixes.retain(|(p, _)| p != prefix);
                            ns.prefixes.push((prefix.clone(), uri.clone()));
                        }
                    }
                    Some(rule)
                }
                "font-face" if context != RuleContext::Nested => {
                    body?;
                    if !prelude.is_empty() {
                        return None;
                    }
                    Some(CssomRule::FontFace { declarations: declarations_of(ns, true) })
                }
                "page" if context != RuleContext::Nested => {
                    body?;
                    let selector = page_selector(prelude, arena).unwrap_or_default();
                    Some(CssomRule::Page { selector, declarations: declarations_of(ns, false) })
                }
                "keyframes" | "-webkit-keyframes" if context != RuleContext::Nested => {
                    let b = body?;
                    let name = match prelude {
                        [ComponentValue::Token(Token::Ident(n))] => {
                            let n = arena.str(*n);
                            if matches!(n.to_ascii_lowercase().as_str(), "none" | "initial" | "inherit" | "unset" | "default" | "revert" | "revert-layer") {
                                return None;
                            }
                            n.to_string()
                        }
                        [ComponentValue::Token(Token::String(s))] => arena.str(*s).to_string(),
                        _ => return None,
                    };
                    let keyframes = keyframes(arena.values(b), arena, depth + 1);
                    Some(CssomRule::Keyframes { name, keyframes })
                }
                "counter-style" if context != RuleContext::Nested => {
                    body?;
                    let [ComponentValue::Token(Token::Ident(n))] = prelude else {
                        return None;
                    };
                    let name = arena.str(*n).to_string();
                    if matches!(name.to_ascii_lowercase().as_str(), "none" | "decimal" | "disc" | "inherit" | "initial" | "unset") {
                        return None;
                    }
                    Some(CssomRule::CounterStyle { name, declarations: declarations_of(ns, true) })
                }
                "property" if context != RuleContext::Nested => {
                    body?;
                    let [ComponentValue::Token(Token::Ident(n))] = prelude else {
                        return None;
                    };
                    let name = arena.str(*n).to_string();
                    if !name.starts_with("--") {
                        return None;
                    }
                    Some(CssomRule::Property { name, declarations: declarations_of(ns, true) })
                }
                "font-palette-values" if context != RuleContext::Nested => {
                    body?;
                    let [ComponentValue::Token(Token::Ident(n))] = prelude else {
                        return None;
                    };
                    let name = arena.str(*n).to_string();
                    if !name.starts_with("--") {
                        return None;
                    }
                    Some(CssomRule::FontPaletteValues { name, declarations: declarations_of(ns, true) })
                }
                _ => None,
            }
        }
        Item::Declaration | Item::Invalid => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Body {
    /// A style rule's block: declarations and nested rules.
    Style,
    /// A group rule's block outside style rules: rules only.
    Rules,
    /// A group rule's block inside a style rule: nested rules, and
    /// declarations as nested-declarations rules.
    NestedGroup,
    /// Declarations only.
    Declarations { descriptors: bool },
}

/// The contents of a block: its declarations (before any nested rule) and
/// its rules.
fn block(
    items: &[ComponentValue],
    arena: &CssArena,
    ns: &mut Namespaces,
    body: Body,
    depth: usize,
) -> (Vec<CssomDeclaration>, Vec<CssomRule>) {
    let mut declarations = Vec::new();
    let mut rules = Vec::new();
    if depth > MAX_DEPTH {
        return (declarations, rules);
    }
    if body == Body::Rules {
        let mut position = 0;
        while let Some(item) = next_rule(items, &mut position) {
            if let Some(rule) = convert(item, arena, ns, RuleContext::Group, depth) {
                rules.push(rule);
            }
        }
        return (declarations, rules);
    }
    let mut position = 0;
    // Declarations after a nested rule.
    let mut trailing: Vec<CssomDeclaration> = Vec::new();
    while let Some(item) = next_block_item(items, &mut position, arena) {
        match item {
            BlockItem::Declaration { name, value, important } => {
                let descriptors = matches!(body, Body::Declarations { descriptors: true });
                let Some(d) = declaration(arena.str(name), value, important, arena, descriptors) else {
                    continue;
                };
                let list = if rules.is_empty() && body != Body::NestedGroup { &mut declarations } else { &mut trailing };
                add_declaration(list, d);
            }
            BlockItem::Rule { prelude, block } if matches!(body, Body::Style | Body::NestedGroup) => {
                if !trailing.is_empty() {
                    rules.push(CssomRule::NestedDeclarations { declarations: std::mem::take(&mut trailing) });
                }
                if let Some(rule) = convert(Item::Rule { prelude, block }, arena, ns, RuleContext::Nested, depth) {
                    rules.push(rule);
                }
            }
            BlockItem::At { name, prelude, block } if matches!(body, Body::Style | Body::NestedGroup) => {
                if !trailing.is_empty() {
                    rules.push(CssomRule::NestedDeclarations { declarations: std::mem::take(&mut trailing) });
                }
                if let Some(rule) = convert(Item::At { name, prelude, block }, arena, ns, RuleContext::Nested, depth) {
                    rules.push(rule);
                }
            }
            _ => {}
        }
    }
    if !trailing.is_empty() {
        rules.push(CssomRule::NestedDeclarations { declarations: trailing });
    }
    (declarations, rules)
}

/// Adds a declaration to a block: a later one of the same name replaces
/// an earlier one, unless only the earlier is `!important`.
fn add_declaration(list: &mut Vec<CssomDeclaration>, d: CssomDeclaration) {
    if let Some(i) = list.iter().position(|e| e.name == d.name) {
        if list[i].important && !d.important {
            return;
        }
        list.remove(i);
    }
    list.push(d);
}

fn declaration(name: &str, value: &[ComponentValue], important: bool, arena: &CssArena, descriptors: bool) -> Option<CssomDeclaration> {
    let name = if name.starts_with("--") { name.to_string() } else { name.to_ascii_lowercase() };
    let value = trim(value);
    if !descriptors {
        if value.is_empty() && !name.starts_with("--") {
            return None;
        }
        if !crate::parse::supports_declaration(&name, value, arena, false) {
            return None;
        }
    }
    Some(CssomDeclaration {
        value: values_text(value, arena),
        name,
        important,
    })
}

fn keyframes(items: &[ComponentValue], arena: &CssArena, depth: usize) -> Vec<(String, Vec<CssomDeclaration>)> {
    let mut out = Vec::new();
    let mut position = 0;
    while let Some(item) = next_rule(items, &mut position) {
        let Item::Rule { prelude, block: b } = item else {
            continue;
        };
        let Some(key) = keyframe_key(trim(prelude), arena) else {
            continue;
        };
        let mut ns = Namespaces::default();
        let (mut declarations, _) = block(arena.values(b), arena, &mut ns, Body::Declarations { descriptors: false }, depth + 1);
        declarations.retain(|d| !d.important);
        out.push((key, declarations));
    }
    out
}

fn keyframe_key(prelude: &[ComponentValue], arena: &CssArena) -> Option<String> {
    let mut keys = Vec::new();
    for part in prelude.split(|value| *value == ComponentValue::Token(Token::Comma)) {
        let key = match trim(part) {
            [ComponentValue::Token(Token::Ident(name))] => {
                let name = arena.str(*name);
                if name.eq_ignore_ascii_case("from") {
                    "0%".to_string()
                } else if name.eq_ignore_ascii_case("to") {
                    "100%".to_string()
                } else {
                    return None;
                }
            }
            [ComponentValue::Token(Token::Percentage(num))] => {
                let percent = arena.number(*num).value;
                if !(0.0..=100.0).contains(&percent) {
                    return None;
                }
                format!("{}%", number(percent))
            }
            _ => return None,
        };
        keys.push(key);
    }
    (!keys.is_empty()).then(|| keys.join(", "))
}

/// A number as CSSOM serializes it: the shortest form, no exponent for
/// ordinary values.
fn number(v: f64) -> String {
    if v == v.trunc() && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        let s = format!("{}", (v * 1e6).round() / 1e6);
        if s == "-0" { "0".to_string() } else { s }
    }
}

fn layer_names(prelude: &[ComponentValue], arena: &CssArena) -> Option<Vec<String>> {
    let mut names = Vec::new();
    if prelude.is_empty() {
        return Some(names);
    }
    for part in prelude.split(|value| *value == ComponentValue::Token(Token::Comma)) {
        let part = trim(part);
        let mut name = String::new();
        let mut expect_ident = true;
        for value in part {
            match value {
                ComponentValue::Token(Token::Ident(n)) if expect_ident => {
                    let n = arena.str(*n);
                    if matches!(n.to_ascii_lowercase().as_str(), "initial" | "inherit" | "unset" | "revert" | "revert-layer" | "default") {
                        return None;
                    }
                    serialize_identifier(n, &mut name);
                    expect_ident = false;
                }
                ComponentValue::Token(Token::Delim('.')) if !expect_ident => {
                    name.push('.');
                    expect_ident = true;
                }
                _ => return None,
            }
        }
        if expect_ident {
            return None;
        }
        names.push(name);
    }
    Some(names)
}

fn import(prelude: &[ComponentValue], arena: &CssArena) -> Option<CssomRule> {
    let mut rest = prelude;
    let href = match rest.first()? {
        ComponentValue::Token(Token::String(s) | Token::Url(s)) => arena.str(*s).to_string(),
        ComponentValue::Function { name, args } if arena.str(*name).eq_ignore_ascii_case("url") => {
            match trim(arena.values(*args)) {
                [ComponentValue::Token(Token::String(s))] => arena.str(*s).to_string(),
                _ => return None,
            }
        }
        _ => return None,
    };
    rest = trim(&rest[1..]);
    let mut layer = None;
    match rest.first() {
        Some(ComponentValue::Token(Token::Ident(n))) if arena.str(*n).eq_ignore_ascii_case("layer") => {
            layer = Some(String::new());
            rest = trim(&rest[1..]);
        }
        Some(ComponentValue::Function { name, args }) if arena.str(*name).eq_ignore_ascii_case("layer") => {
            let names = layer_names(trim(arena.values(*args)), arena)?;
            if names.len() != 1 {
                return None;
            }
            layer = names.into_iter().next();
            rest = trim(&rest[1..]);
        }
        _ => {}
    }
    let mut supports = None;
    if let Some(ComponentValue::Function { name, args }) = rest.first()
        && arena.str(*name).eq_ignore_ascii_case("supports")
    {
        supports = Some(normalize_condition(trim(arena.values(*args)), arena));
        rest = trim(&rest[1..]);
    }
    let media = media_list(rest, arena);
    Some(CssomRule::Import { href, layer, supports, media })
}

fn namespace(prelude: &[ComponentValue], arena: &CssArena) -> Option<CssomRule> {
    let mut rest = prelude;
    let mut prefix = String::new();
    if let Some(ComponentValue::Token(Token::Ident(p))) = rest.first() {
        prefix = arena.str(*p).to_string();
        rest = trim(&rest[1..]);
    }
    let uri = match rest {
        [ComponentValue::Token(Token::String(s) | Token::Url(s))] => arena.str(*s).to_string(),
        [ComponentValue::Function { name, args }] if arena.str(*name).eq_ignore_ascii_case("url") => {
            match trim(arena.values(*args)) {
                [ComponentValue::Token(Token::String(s))] => arena.str(*s).to_string(),
                _ => return None,
            }
        }
        _ => return None,
    };
    Some(CssomRule::Namespace { prefix, uri })
}

/// An `@page` selector: an optional name and `:first`, `:left`,
/// `:right`, `:blank` with no space between (lower case); `None` if it is
/// not one.
fn page_selector(prelude: &[ComponentValue], arena: &CssArena) -> Option<String> {
    let mut out = String::new();
    let mut i = 0;
    if let Some(ComponentValue::Token(Token::Ident(n))) = prelude.first() {
        serialize_identifier(arena.str(*n), &mut out);
        i = 1;
    }
    while i < prelude.len() {
        let (ComponentValue::Token(Token::Colon), Some(ComponentValue::Token(Token::Ident(p)))) = (prelude[i], prelude.get(i + 1)) else {
            return None;
        };
        let p = arena.str(*p).to_ascii_lowercase();
        if !matches!(p.as_str(), "first" | "left" | "right" | "blank") {
            return None;
        }
        out.push(':');
        out.push_str(&p);
        i += 2;
    }
    Some(out)
}

/// A condition (`@supports`, `@container`) as text, white space
/// collapsed.
fn normalize_condition(values: &[ComponentValue], arena: &CssArena) -> String {
    values_text(values, arena)
}

// ----- media queries -----

fn media_list(values: &[ComponentValue], arena: &CssArena) -> Vec<String> {
    let values = trim(values);
    if values.is_empty() {
        return Vec::new();
    }
    let viewport = crate::media::Viewport::default();
    values
        .split(|value| *value == ComponentValue::Token(Token::Comma))
        .map(|query| {
            let query = trim(query);
            if crate::media::media_query_valid(query, arena, &viewport) {
                let mut out = String::new();
                media_text(query, arena, &mut out, 0);
                out
            } else {
                "not all".to_string()
            }
        })
        .collect()
}

/// A media query written back: keywords lower case, one space between
/// words, `(feature: value)`.
fn media_text(values: &[ComponentValue], arena: &CssArena, out: &mut String, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    let values = trim(values);
    let mut i = 0;
    while i < values.len() {
        match values[i] {
            ComponentValue::Token(Token::Whitespace) => {
                if !out.ends_with(' ') && !out.ends_with('(') {
                    out.push(' ');
                }
            }
            ComponentValue::Token(Token::Ident(n)) => {
                let lower = arena.str(n).to_ascii_lowercase();
                serialize_identifier(&lower, out);
            }
            ComponentValue::Token(Token::Colon) => {
                while out.ends_with(' ') {
                    out.pop();
                }
                out.push_str(": ");
                while values.get(i + 1) == Some(&ComponentValue::Token(Token::Whitespace)) {
                    i += 1;
                }
            }
            ComponentValue::SimpleBlock { kind: css::BlockKind::Paren, body } => {
                out.push('(');
                media_text(arena.values(body), arena, out, depth + 1);
                out.push(')');
            }
            other => serialize(&[other], arena, out),
        }
        i += 1;
    }
}

// ----- selectors (CSSOM §6.7.1) -----

/// Serializes a selector list; `None` if it uses an undeclared
/// namespace prefix.
fn selector_list(list: &SelectorList, ns: &Namespaces) -> Option<String> {
    let mut out = String::new();
    for (i, selector) in list.selectors.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        complex(selector, &list.arena, ns, &mut out, 0)?;
    }
    Some(out)
}

fn complex(selector: &ComplexSelector, arena: &CssArena, ns: &Namespaces, out: &mut String, depth: usize) -> Option<()> {
    if depth > MAX_DEPTH {
        return None;
    }
    compound(&selector.first, arena, ns, out, depth)?;
    for (combinator, part) in &selector.rest {
        out.push_str(combinator_text(*combinator));
        compound(part, arena, ns, out, depth)?;
    }
    Some(())
}

fn combinator_text(c: Combinator) -> &'static str {
    match c {
        Combinator::Descendant => " ",
        Combinator::Child => " > ",
        Combinator::NextSibling => " + ",
        Combinator::SubsequentSibling => " ~ ",
        Combinator::Column => " || ",
    }
}

fn prefix(p: &NamespacePrefix, arena: &CssArena, ns: &Namespaces, out: &mut String) -> Option<()> {
    match p {
        NamespacePrefix::None => {}
        NamespacePrefix::Empty => out.push('|'),
        NamespacePrefix::Any => {
            if ns.default.is_some() {
                out.push_str("*|");
            }
        }
        NamespacePrefix::Named(name) => {
            let name = arena.str(*name);
            if !ns.knows(name) {
                return None;
            }
            serialize_identifier(name, out);
            out.push('|');
        }
    }
    Some(())
}

fn compound(c: &CompoundSelector, arena: &CssArena, ns: &Namespaces, out: &mut String, depth: usize) -> Option<()> {
    let start = out.len();
    match &c.type_selector {
        Some(TypeSelector::Type { namespace, name }) => {
            prefix(namespace, arena, ns, out)?;
            serialize_identifier(arena.str(*name), out);
        }
        Some(TypeSelector::Universal { namespace }) => {
            let alone = c.subclasses.is_empty() && c.pseudo_elements.is_empty();
            let mut p = String::new();
            prefix(namespace, arena, ns, &mut p)?;
            if alone || !p.is_empty() {
                out.push_str(&p);
                out.push('*');
            }
        }
        None => {}
    }
    for sub in &c.subclasses {
        match sub {
            SubclassSelector::Id(id) => {
                out.push('#');
                serialize_identifier(arena.str(*id), out);
            }
            SubclassSelector::Class(class) => {
                out.push('.');
                serialize_identifier(arena.str(*class), out);
            }
            SubclassSelector::Attribute(a) => {
                out.push('[');
                match a.namespace {
                    NamespacePrefix::Any => out.push_str("*|"),
                    other => prefix(&other, arena, ns, out)?,
                }
                serialize_identifier(arena.str(a.name), out);
                if let Some(m) = &a.matcher {
                    out.push_str(match m.op {
                        AttributeOp::Exact => "=",
                        AttributeOp::Includes => "~=",
                        AttributeOp::DashMatch => "|=",
                        AttributeOp::Prefix => "^=",
                        AttributeOp::Suffix => "$=",
                        AttributeOp::Substring => "*=",
                    });
                    serialize_string(arena.str(m.value), out);
                    match m.case_sensitivity {
                        Some(CaseSensitivity::Insensitive) => out.push_str(" i"),
                        Some(CaseSensitivity::Sensitive) => out.push_str(" s"),
                        None => {}
                    }
                }
                out.push(']');
            }
            SubclassSelector::PseudoClass(pc) => pseudo_class(pc, arena, ns, out, depth)?,
        }
    }
    for segment in &c.pseudo_elements {
        pseudo_element(&segment.pseudo_element, arena, ns, out, depth)?;
        for pc in &segment.pseudo_classes {
            pseudo_class(pc, arena, ns, out, depth)?;
        }
    }
    if out.len() == start {
        out.push('*');
    }
    Some(())
}

fn list_of(list: &[ComplexSelector], arena: &CssArena, ns: &Namespaces, out: &mut String, depth: usize) -> Option<()> {
    for (i, s) in list.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        complex(s, arena, ns, out, depth + 1)?;
    }
    Some(())
}

fn relative_list(list: &[RelativeSelector], arena: &CssArena, ns: &Namespaces, out: &mut String, depth: usize) -> Option<()> {
    for (i, r) in list.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        let c = combinator_text(r.combinator).trim_start();
        out.push_str(c);
        complex(&r.selector, arena, ns, out, depth + 1)?;
    }
    Some(())
}

fn an_plus_b(v: &AnPlusB, out: &mut String) {
    if v.a == 0 {
        out.push_str(&v.b.to_string());
        return;
    }
    match v.a {
        1 => out.push('n'),
        -1 => out.push_str("-n"),
        a => out.push_str(&format!("{a}n")),
    }
    if v.b > 0 {
        out.push_str(&format!("+{}", v.b));
    } else if v.b < 0 {
        out.push_str(&v.b.to_string());
    }
}

fn pseudo_class(pc: &PseudoClass, arena: &CssArena, ns: &Namespaces, out: &mut String, depth: usize) -> Option<()> {
    out.push(':');
    match pc {
        PseudoClass::Simple(name) => serialize_identifier(arena.str(*name), out),
        PseudoClass::Is(list) | PseudoClass::Where(list) | PseudoClass::Not(list) => {
            out.push_str(match pc {
                PseudoClass::Is(_) => "is(",
                PseudoClass::Where(_) => "where(",
                _ => "not(",
            });
            list_of(list, arena, ns, out, depth)?;
            out.push(')');
        }
        PseudoClass::Has(list) => {
            out.push_str("has(");
            relative_list(list, arena, ns, out, depth)?;
            out.push(')');
        }
        PseudoClass::NthChild { an_plus_b: v, of } | PseudoClass::NthLastChild { an_plus_b: v, of } => {
            out.push_str(if matches!(pc, PseudoClass::NthChild { .. }) { "nth-child(" } else { "nth-last-child(" });
            an_plus_b(v, out);
            if let Some(list) = of {
                out.push_str(" of ");
                list_of(list, arena, ns, out, depth)?;
            }
            out.push(')');
        }
        PseudoClass::NthOfType(v) | PseudoClass::NthLastOfType(v) | PseudoClass::NthCol(v) | PseudoClass::NthLastCol(v) => {
            out.push_str(match pc {
                PseudoClass::NthOfType(_) => "nth-of-type(",
                PseudoClass::NthLastOfType(_) => "nth-last-of-type(",
                PseudoClass::NthCol(_) => "nth-col(",
                _ => "nth-last-col(",
            });
            an_plus_b(v, out);
            out.push(')');
        }
        PseudoClass::Lang(list) => {
            out.push_str("lang(");
            for (i, l) in list.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                serialize_identifier(arena.str(*l), out);
            }
            out.push(')');
        }
        PseudoClass::Dir(d) | PseudoClass::State(d) => {
            out.push_str(if matches!(pc, PseudoClass::Dir(_)) { "dir(" } else { "state(" });
            serialize_identifier(arena.str(*d), out);
            out.push(')');
        }
        PseudoClass::Heading(levels) => {
            out.push_str("heading");
            if !levels.is_empty() {
                out.push('(');
                out.push_str(&levels.iter().map(i32::to_string).collect::<Vec<_>>().join(", "));
                out.push(')');
            }
        }
        PseudoClass::Host(c) | PseudoClass::HostContext(c) => {
            out.push_str(if matches!(pc, PseudoClass::Host(_)) { "host(" } else { "host-context(" });
            compound(c, arena, ns, out, depth + 1)?;
            out.push(')');
        }
    }
    Some(())
}

fn pseudo_element(pe: &PseudoElement, arena: &CssArena, ns: &Namespaces, out: &mut String, depth: usize) -> Option<()> {
    out.push_str("::");
    match pe {
        PseudoElement::Simple(name) => serialize_identifier(arena.str(*name), out),
        PseudoElement::Part(names) => {
            out.push_str("part(");
            let parts: Vec<String> = names
                .iter()
                .map(|n| {
                    let mut s = String::new();
                    serialize_identifier(arena.str(*n), &mut s);
                    s
                })
                .collect();
            out.push_str(&parts.join(" "));
            out.push(')');
        }
        PseudoElement::Slotted(c) => {
            out.push_str("slotted(");
            compound(c, arena, ns, out, depth + 1)?;
            out.push(')');
        }
        PseudoElement::Highlight(name) => {
            out.push_str("highlight(");
            serialize_identifier(arena.str(*name), out);
            out.push(')');
        }
        PseudoElement::Cue { is_region, selector } => {
            out.push_str(if *is_region { "cue-region" } else { "cue" });
            if let Some(s) = selector {
                out.push('(');
                complex(s, arena, ns, out, depth + 1)?;
                out.push(')');
            }
        }
        PseudoElement::ViewTransition { name, target } => {
            serialize_identifier(arena.str(*name), out);
            out.push('(');
            let t = arena.str(*target);
            if t == "*" {
                out.push('*');
            } else {
                serialize_identifier(t, out);
            }
            out.push(')');
        }
    }
    Some(())
}

/// A nested rule's selector: relative selectors and `&` are allowed. It
/// is checked by replacing `&` with `:is(*)` and serialized as written,
/// white space collapsed.
fn nested_selector(prelude: &[ComponentValue], arena: &CssArena, ns: &Namespaces) -> Option<String> {
    let text = values_text(prelude, arena);
    if text.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    for part in text.split(',') {
        let part = part.trim();
        let starts_with_combinator = part.starts_with(['>', '+', '~']);
        let probe = part.replace('&', ":is(*)");
        let probe = if starts_with_combinator { format!(":is(*) {probe}") } else { probe };
        let list = css::parse_selector_list(&probe).ok()?;
        selector_list(&list, ns)?;
        parts.push(part.to_string());
    }
    Some(parts.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(text: &str) -> Vec<CssomRule> {
        cssom_rules(&css::parse_stylesheet(text))
    }

    #[test]
    fn style_rules_and_declarations() {
        let r = rules("body { width: 50%; }  #foo{height:100px;color:bogus} p:hover>a.b , *.c {}");
        assert_eq!(r.len(), 3);
        let CssomRule::Style { selector, declarations, .. } = &r[1] else { panic!() };
        assert_eq!(selector, "#foo");
        assert_eq!(declarations.len(), 1);
        assert_eq!(declarations[0].value, "100px");
        let r = rules("p:hover>a.b , *.c , * {}");
        let CssomRule::Style { selector, .. } = &r[0] else { panic!() };
        assert_eq!(selector, "p:hover > a.b, .c, *");
    }

    #[test]
    fn selector_serialization() {
        let ns = Namespaces::default();
        assert_eq!(cssom_selector(":nth-child( -1n +     5 )", &ns).as_deref(), Some(":nth-child(-n+5)"));
        assert_eq!(cssom_selector(":nth-child(odd)", &ns).as_deref(), Some(":nth-child(2n+1)"));
        assert_eq!(cssom_selector("[a=b i]", &ns).as_deref(), Some("[a=\"b\" i]"));
        assert_eq!(cssom_selector(" :not(  .head ) ", &ns).as_deref(), Some(":not(.head)"));
        assert_eq!(cssom_selector("p:before", &ns).as_deref(), Some("p::before"));
        assert_eq!(cssom_selector("ns|a", &ns), None);
        assert_eq!(cssom_selector("*|a", &ns).as_deref(), Some("a"));
    }

    #[test]
    fn at_rules() {
        let r = rules("@import url(a.css) screen; @namespace svg url(http://www.w3.org/2000/svg); p {} @import 'b.css';\
            @media screen and (min-width:100px), bogus bogus { a { color: red } } @keyframes k { from { left: 0 } 50%, to { left: 1px } }\
            @layer a, b; @font-face { font-family: x; src: url(x.woff) } @supports (display: grid) { b {} }");
        let kinds: Vec<&str> = r
            .iter()
            .map(|r| match r {
                CssomRule::Import { .. } => "import",
                CssomRule::Namespace { .. } => "namespace",
                CssomRule::Style { .. } => "style",
                CssomRule::Media { .. } => "media",
                CssomRule::Keyframes { .. } => "keyframes",
                CssomRule::LayerStatement { .. } => "layer",
                CssomRule::FontFace { .. } => "font-face",
                CssomRule::Supports { .. } => "supports",
                _ => "other",
            })
            .collect();
        assert_eq!(kinds, ["import", "namespace", "style", "media", "keyframes", "layer", "font-face", "supports"]);
        let CssomRule::Media { media, .. } = &r[3] else { panic!() };
        assert_eq!(media, &["screen and (min-width: 100px)", "not all"]);
        let CssomRule::Keyframes { keyframes, .. } = &r[4] else { panic!() };
        assert_eq!(keyframes[0].0, "0%");
        assert_eq!(keyframes[1].0, "50%, 100%");
    }

    #[test]
    fn insert_rule_parsing() {
        let ns = Namespaces::default();
        assert!(cssom_parse_rule("#bar { margin: 10px; }", RuleContext::Sheet, &ns).is_ok());
        assert!(cssom_parse_rule("#bar { margin: 10px; } p {}", RuleContext::Sheet, &ns).is_err());
        assert!(cssom_parse_rule("", RuleContext::Sheet, &ns).is_err());
        assert!(cssom_parse_rule("@charset 'utf-8';", RuleContext::Sheet, &ns).is_err());
        assert!(cssom_parse_rule("& .b { color: red }", RuleContext::Nested, &ns).is_ok());
        assert_eq!(cssom_value("color", "red"), Some("red".to_string()));
        assert_eq!(cssom_value("color", "bogus"), None);
        assert_eq!(cssom_declarations("color: red; width: bogus; --x: { a }", false).len(), 2);
    }
}

//! From parsed stylesheets to the rules the cascade works with: style
//! rules with their declarations parsed, conditional group rules
//! evaluated, cascade layers ordered, nested rules flattened.

use std::collections::HashMap;
use std::sync::Arc;

use feather_css as css;
use feather_css::{BlockKind, ComponentValue, CssArena, CvRange, StrId, Token};
use feather_dom::Document;

use crate::calc;
use crate::easing::Easing;
use crate::motion::MotionSpec;
use crate::media::{self, Viewport};
use crate::parse;
use crate::properties::{self, PropertyId, PropertyName, Spec, Wide};
use crate::selector::{Compiler, Complex, Names, Sym};
use crate::values::Rgba;
use crate::var;

/// Rules nested deeper than this (style rules inside style rules, group
/// rules inside group rules) are ignored.
const MAX_RULE_DEPTH: usize = 24;

/// Where a declaration comes from. The order is the cascade's, lowest
/// first (CSS Cascade 4, section 6.1; there is no user style sheet).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum Origin {
    UserAgent = 0,
    /// HTML presentational attributes: author level, below every author
    /// rule.
    PresentationalHint = 1,
    Author = 2,
}

pub(crate) struct Rule {
    /// Start of the rule's declarations in [`StyleSet::decls`]: first the
    /// normal ones, then the important ones.
    pub decls: u32,
    pub normal: u32,
    pub important: u32,
    /// The rule's custom property declarations in [`StyleSet::customs`].
    pub customs: u32,
    pub custom_count: u32,
    /// One of the custom property declarations is `!important`.
    pub important_customs: bool,
    /// The cascade layer: a layer id until [`StyleSet::finish`], then the
    /// layer's rank (higher wins among normal declarations).
    pub layer: u32,
    pub origin: Origin,
    /// A `style` attribute rather than a rule with a selector.
    pub attached: bool,
}

pub(crate) struct Decl {
    pub id: PropertyId,
    pub value: Spec,
}

#[derive(Clone, Copy)]
pub(crate) enum CustomValue {
    Tokens {
        /// In [`StyleSet::arena`], white space trimmed.
        tokens: CvRange,
        has_references: bool,
    },
    Wide(Wide),
}

pub(crate) struct CustomDecl {
    pub name: Sym,
    pub value: CustomValue,
    pub important: bool,
}

pub(crate) struct SelectorEntry {
    pub selector: Complex,
    pub rule: u32,
}

struct Layer {
    parent: u32,
    name: Box<str>,
    children: Vec<u32>,
}

/// What became of the declarations of the style rules that were read.
#[derive(Clone, Debug, Default)]
pub struct DeclarationCounts {
    /// Declarations seen, a shorthand counting once.
    pub total: usize,
    /// Parsed into values of supported properties.
    pub parsed: usize,
    /// On a supported property, with `var()` or `env()` in the value: kept
    /// and parsed per element once the variables are known.
    pub with_var: usize,
    /// Custom property declarations (`--name: ...`), always kept.
    pub custom: usize,
    /// Dropped: the property is not supported.
    pub unknown_property: usize,
    /// Dropped: the property is supported, the value did not parse.
    pub invalid_value: usize,
    /// How often each property name was dropped (either reason).
    pub dropped_names: HashMap<Box<str>, u32>,
    /// The first distinct declarations dropped for their value, as
    /// `property: value` text; at most [`Self::MAX_SAMPLES`].
    pub invalid_samples: Vec<String>,
}

impl DeclarationCounts {
    /// How many dropped declarations [`Self::invalid_samples`] keeps.
    pub const MAX_SAMPLES: usize = 40;

    fn sample(&mut self, name: &str, value: &[ComponentValue], arena: &CssArena) {
        if self.invalid_samples.len() >= Self::MAX_SAMPLES {
            return;
        }
        let mut text = format!("{name}: ");
        var::serialize(var::trim(value), arena, &mut text);
        if text.len() > 120 {
            let mut end = 120;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
            text.push_str("...");
        }
        if !self.invalid_samples.contains(&text) {
            self.invalid_samples.push(text);
        }
    }

    /// Declarations kept: parsed, deferred for `var()`, or custom.
    pub fn understood(&self) -> usize {
        self.parsed + self.with_var + self.custom
    }

    /// Declarations dropped.
    pub fn dropped(&self) -> usize {
        self.unknown_property + self.invalid_value
    }

    /// `understood` as a percentage of all declarations.
    pub fn understood_percent(&self) -> f64 {
        if self.total == 0 {
            return 100.0;
        }
        self.understood() as f64 * 100.0 / self.total as f64
    }

    /// The most often dropped property names, most frequent first.
    pub fn top_dropped(&self, count: usize) -> Vec<(&str, u32)> {
        let mut names: Vec<(&str, u32)> = self
            .dropped_names
            .iter()
            .map(|(name, count)| (&**name, *count))
            .collect();
        names.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        names.truncate(count);
        names
    }

    fn drop_name(&mut self, name: &str) {
        match self.dropped_names.get_mut(name) {
            Some(count) => *count += 1,
            None => {
                self.dropped_names.insert(name.into(), 1);
            }
        }
    }
}

/// Counts from reading the stylesheets.
#[derive(Clone, Debug, Default)]
pub struct Stats {
    /// Style rules read, nested ones included. Rules inside `@media` or
    /// `@supports` blocks whose condition is false are not read.
    pub style_rules: usize,
    /// Style rules dropped because their selector list is invalid.
    pub invalid_selector_rules: usize,
    /// Complex selectors filed in the rule index.
    pub selectors_indexed: usize,
    /// Complex selectors left out because nothing in this document can
    /// match them: an id, class, tag or attribute name the document does
    /// not contain, a pseudo-class that is never true on a static page,
    /// or a pseudo-element other than `::before`, `::after`,
    /// `::first-line`, `::first-letter` and `::marker`.
    pub selectors_unmatchable: usize,
    /// `@media` and `@supports` blocks skipped because their condition is
    /// false.
    pub inactive_blocks: usize,
    /// Other at-rules skipped (`@font-face`, `@keyframes`, `@page`, ...).
    pub skipped_at_rules: usize,
    /// `@keyframes` rules read.
    pub keyframes_rules: usize,
    /// The declarations of the author style sheets that were read and of
    /// the `style` attributes. The user-agent sheet is not counted.
    pub declarations: DeclarationCounts,
    /// Elements styled.
    pub elements: usize,
    /// Text nodes given a style.
    pub text_nodes: usize,
    /// `::before` and `::after` pseudo-elements that generate a box.
    pub pseudo_elements: usize,
    /// Distinct computed styles among all of those.
    pub unique_styles: usize,
    /// Styles (of elements and of their pseudo-elements) taken from an
    /// earlier one with the same parent style and the same matching
    /// rules, without running the cascade again.
    pub shared_from_cache: usize,
    /// Selectors tried against an element after the rule index.
    pub selectors_tested: u64,
    /// Of those, the ones that matched.
    pub selectors_matched: u64,
    /// Elements with a `::first-line` style: a rule with that
    /// pseudo-element matches them.
    pub first_line_styles: usize,
    /// Elements with a `::first-letter` style.
    pub first_letter_styles: usize,
    /// Elements with a `::marker` style.
    pub marker_styles: usize,
}

/// One keyframe of an `@keyframes` rule.
pub(crate) struct Keyframe {
    /// Where in the iteration, 0 to 1.
    pub offset: f32,
    /// The keyframe's own `animation-timing-function`.
    pub easing: Option<Easing>,
    /// What it sets; `!important` declarations and the animation
    /// properties are left out (CSS Animations 1, section 3).
    pub decls: Vec<Decl>,
}

/// An `@keyframes` rule.
pub(crate) struct KeyframesRule {
    pub name: Arc<str>,
    /// The cascade layer: an id while reading, its rank after `finish`.
    pub layer: u32,
    /// By offset; keyframes at the same offset keep their order.
    pub frames: Vec<Keyframe>,
}

/// At most this many keyframes in one rule, and declarations in one.
const MAX_KEYFRAMES: usize = 1024;

/// A declaration with `var()` in it, kept to be parsed for each element
/// once its custom properties are known.
#[derive(Clone, Copy)]
pub(crate) struct Pending {
    /// The value, in [`StyleSet::arena`].
    pub tokens: CvRange,
    /// The base address of the place the declaration is in, as
    /// [`StyleSet::current_base`].
    pub base: u32,
    /// The quirks the declaration gets from its property's name: quirky
    /// lengths, quirky colours.
    pub quirks: (bool, bool),
}

/// Everything the cascade needs from the stylesheets.
pub(crate) struct StyleSet {
    pub rules: Vec<Rule>,
    pub decls: Vec<Decl>,
    pub customs: Vec<CustomDecl>,
    /// The declarations with `var()`, by `Spec::Pending::value`.
    pub pending: Vec<Pending>,
    /// The document is in quirks mode: some properties take numbers for
    /// lengths and hex colours without `#`.
    pub quirks: bool,
    /// The document's own `LinkText`, `VisitedText` and `ActiveText`.
    pub link_colors: [Option<Rgba>; 3],
    /// The base addresses seen so far.
    bases: Vec<feather_url::Url>,
    /// The base address of the declarations being read: an index into
    /// `bases` plus one, 0 for none.
    pub current_base: u32,
    /// Holds the tokens of custom properties and of `pending`.
    pub arena: CssArena,
    /// Custom property names.
    pub custom_names: Names,
    pub selectors: Vec<SelectorEntry>,
    /// `@keyframes` rules in the order read.
    pub keyframes: Vec<KeyframesRule>,
    /// After `finish`: the rule each name means (the last in the highest
    /// layer).
    pub keyframes_by_name: HashMap<Arc<str>, u32>,
    layers: Vec<Layer>,
    pub stats: Stats,
    scratch: Vec<(PropertyId, Spec)>,
}

impl StyleSet {
    pub(crate) fn new() -> StyleSet {
        StyleSet {
            rules: Vec::new(),
            decls: Vec::new(),
            customs: Vec::new(),
            pending: Vec::new(),
            quirks: false,
            link_colors: [None; 3],
            bases: Vec::new(),
            current_base: 0,
            arena: CssArena::new(),
            custom_names: Names::new(),
            selectors: Vec::new(),
            keyframes: Vec::new(),
            keyframes_by_name: HashMap::new(),
            layers: vec![Layer {
                parent: 0,
                name: "".into(),
                children: Vec::new(),
            }],
            stats: Stats::default(),
            scratch: Vec::new(),
        }
    }

    /// Makes `address` the base address of the declarations read from now
    /// on; `None`, or an address that is not an absolute URL, for none.
    /// Returns what [`Self::current_base`] now is.
    pub(crate) fn set_base(&mut self, address: Option<&str>) -> u32 {
        self.current_base = 0;
        if let Some(address) = address {
            let known = self
                .bases
                .iter()
                .position(|base| base.href() == address)
                .or_else(|| {
                    let url = feather_url::Url::parse(address, None).ok()?;
                    self.bases.push(url);
                    Some(self.bases.len() - 1)
                });
            if let Some(index) = known {
                self.current_base = u32::try_from(index + 1).unwrap_or(0);
            }
        }
        self.current_base
    }

    /// The base address numbered `base` (see [`Self::current_base`]).
    pub(crate) fn base(&self, base: u32) -> Option<&feather_url::Url> {
        self.bases.get((base as usize).checked_sub(1)?)
    }

    /// Handles one declaration: parses the value and appends what it sets
    /// to `block`, or counts it as dropped.
    pub(crate) fn declaration(
        &mut self,
        source: &CssArena,
        name: &str,
        value: &[ComponentValue],
        important: bool,
        block: &mut Block,
    ) {
        let counts = &mut self.stats.declarations;
        counts.total += 1;
        if name.starts_with("--") {
            if name.len() == 2 {
                counts.invalid_value += 1;
                counts.drop_name(name);
                return;
            }
            let value = var::trim(value);
            let mut c = parse::Cur::new(value, source);
            let wide = c.ident().and_then(Wide::from_css).filter(|_| c.at_end());
            let custom_value = match wide {
                Some(wide) => CustomValue::Wide(wide),
                None => {
                    if !var::references_are_valid(value, source) {
                        counts.invalid_value += 1;
                        counts.drop_name(name);
                        return;
                    }
                    let has_references = parse::has_substitution(value, source);
                    let copied = var::copy_values(value, source, &mut self.arena);
                    CustomValue::Tokens {
                        tokens: self.arena.push_values(&copied),
                        has_references,
                    }
                }
            };
            counts.custom += 1;
            block.customs.push(CustomDecl {
                name: self.custom_names.intern(name),
                value: custom_value,
                important,
            });
            return;
        }
        let lowered;
        let mut buffer = [0u8; 48];
        let lower = match calc::lowercase(name, &mut buffer) {
            Some(lower) => lower,
            None => {
                lowered = name.to_ascii_lowercase();
                &lowered
            }
        };
        let Some(property) = properties::lookup(lower) else {
            counts.unknown_property += 1;
            counts.drop_name(lower);
            return;
        };
        let target = if important {
            &mut block.important
        } else {
            &mut block.normal
        };
        let quirks = if self.quirks {
            parse::quirks_of(lower)
        } else {
            (false, false)
        };
        if parse::has_substitution(value, source) {
            if !var::references_are_valid(value, source) {
                counts.invalid_value += 1;
                counts.drop_name(lower);
                return;
            }
            let copied = var::copy_values(var::trim(value), source, &mut self.arena);
            let tokens = self.arena.push_values(&copied);
            let Ok(index) = u32::try_from(self.pending.len()) else {
                return;
            };
            self.pending.push(Pending {
                tokens,
                base: self.current_base,
                quirks,
            });
            match property {
                PropertyName::Longhand(id) => target.push(Decl {
                    id,
                    value: Spec::Pending {
                        value: index,
                        shorthand: 0,
                    },
                }),
                PropertyName::Shorthand(shorthand) => {
                    for &id in shorthand.longhands() {
                        target.push(Decl {
                            id,
                            value: Spec::Pending {
                                value: index,
                                shorthand: shorthand as u8 + 1,
                            },
                        });
                    }
                }
            }
            counts.with_var += 1;
            return;
        }
        self.scratch.clear();
        let cx = parse::ParseContext {
            base: self.bases.get((self.current_base as usize).wrapping_sub(1)),
            link_colors: self.link_colors,
            quirky_length: quirks.0,
            quirky_color: quirks.1,
        };
        if parse::parse_value_in(property, value, source, &cx, &mut self.scratch) {
            counts.parsed += 1;
            target.extend(self.scratch.drain(..).map(|(id, value)| Decl { id, value }));
        } else {
            counts.invalid_value += 1;
            counts.drop_name(lower);
            counts.sample(lower, value, source);
        }
    }

    /// Adds a rule made of `block`'s declarations. Returns its index.
    pub(crate) fn push_rule(
        &mut self,
        block: &mut Block,
        origin: Origin,
        layer: u32,
        attached: bool,
    ) -> u32 {
        let index = u32::try_from(self.rules.len()).unwrap_or(u32::MAX);
        let decls = u32::try_from(self.decls.len()).unwrap_or(u32::MAX);
        let customs = u32::try_from(self.customs.len()).unwrap_or(u32::MAX);
        let rule = Rule {
            decls,
            normal: block.normal.len() as u32,
            important: block.important.len() as u32,
            customs,
            custom_count: block.customs.len() as u32,
            important_customs: block.customs.iter().any(|custom| custom.important),
            layer,
            origin,
            attached,
        };
        self.decls.append(&mut block.normal);
        self.decls.append(&mut block.important);
        self.customs.append(&mut block.customs);
        self.rules.push(rule);
        index
    }

    /// Parses the declarations of a `style` attribute into a rule.
    pub(crate) fn inline_style(&mut self, text: &str) -> u32 {
        let list = css::parse_declaration_list(text);
        let mut block = Block::default();
        for item in &list.items {
            if let css::DeclarationItem::Declaration(declaration) = item {
                self.declaration(
                    &list.arena,
                    list.arena.str(declaration.name),
                    list.arena.values(declaration.value),
                    declaration.important,
                    &mut block,
                );
            }
        }
        self.push_rule(&mut block, Origin::Author, 0, true)
    }

    fn layer_child(&mut self, parent: u32, name: &str) -> u32 {
        if let Some(layer) = self.layers.get(parent as usize) {
            for &child in &layer.children {
                if self
                    .layers
                    .get(child as usize)
                    .is_some_and(|layer| &*layer.name == name && !name.is_empty())
                {
                    return child;
                }
            }
        }
        let Ok(id) = u32::try_from(self.layers.len()) else {
            return parent;
        };
        self.layers.push(Layer {
            parent,
            name: name.into(),
            children: Vec::new(),
        });
        if let Some(layer) = self.layers.get_mut(parent as usize) {
            layer.children.push(id);
        }
        id
    }

    /// The layer `a.b.c` below `parent`, created if new. `None` if the
    /// name is not a valid layer name.
    fn layer_path(
        &mut self,
        parent: u32,
        name: &[ComponentValue],
        arena: &CssArena,
    ) -> Option<u32> {
        let name = var::trim(name);
        let mut layer = parent;
        let mut expect_name = true;
        let mut parts = 0;
        for value in name {
            match value {
                ComponentValue::Token(Token::Ident(part)) if expect_name => {
                    let part = arena.str(*part);
                    if Wide::from_css(part).is_some() {
                        return None;
                    }
                    parts += 1;
                    if parts > 16 {
                        return None;
                    }
                    layer = self.layer_child(layer, part);
                    expect_name = false;
                }
                ComponentValue::Token(Token::Delim('.')) if !expect_name => expect_name = true,
                _ => return None,
            }
        }
        (parts > 0 && !expect_name).then_some(layer)
    }

    /// The layer an imported sheet goes into: `name` is what `layer(...)`
    /// held in the `@import` rule, empty for a bare `layer`.
    pub(crate) fn import_layer(&mut self, name: &str) -> u32 {
        if name.trim().is_empty() {
            return self.layer_child(0, "");
        }
        let list = css::parse_component_value_list(name);
        self.layer_path(0, list.slice(), &list.arena).unwrap_or(0)
    }

    /// Call when every sheet has been added: turns each rule's layer id
    /// into the layer's rank. Within a layer, its sub-layers rank below its
    /// own rules; layers rank in the order they were first named; rules
    /// outside any layer rank highest (CSS Cascade 5, section 6.4).
    pub(crate) fn finish(&mut self) {
        self.finish_layers();
        self.keyframes_by_name.clear();
        for (index, rule) in self.keyframes.iter().enumerate() {
            let Ok(index) = u32::try_from(index) else {
                break;
            };
            let wins = match self.keyframes_by_name.get(&rule.name) {
                Some(&known) => self
                    .keyframes
                    .get(known as usize)
                    .is_none_or(|known| rule.layer >= known.layer),
                None => true,
            };
            if wins {
                self.keyframes_by_name.insert(rule.name.clone(), index);
            }
        }
    }

    /// The `@keyframes` rule called `name`.
    pub(crate) fn keyframes_named(&self, name: &str) -> Option<u32> {
        if self.keyframes_by_name.is_empty() {
            return None;
        }
        self.keyframes_by_name.get(name).copied()
    }

    fn finish_layers(&mut self) {
        if self.layers.len() == 1 {
            return;
        }
        let mut rank = vec![0u32; self.layers.len()];
        let mut next = 0u32;
        // Post-order walk without recursion: (layer, next child to visit).
        let mut stack: Vec<(u32, usize)> = vec![(0, 0)];
        while let Some((layer, child)) = stack.pop() {
            let children = self
                .layers
                .get(layer as usize)
                .map_or(&[][..], |layer| &layer.children);
            if let Some(&next_child) = children.get(child) {
                stack.push((layer, child + 1));
                stack.push((next_child, 0));
            } else {
                if let Some(slot) = rank.get_mut(layer as usize) {
                    *slot = next;
                }
                next += 1;
            }
        }
        for rule in &mut self.rules {
            if !rule.attached && rule.origin == Origin::Author {
                rule.layer = rank.get(rule.layer as usize).copied().unwrap_or(0);
            }
        }
        for rule in &mut self.keyframes {
            rule.layer = rank.get(rule.layer as usize).copied().unwrap_or(0);
        }
        // Rules added later (style attributes) are outside every layer.
        self.layers.truncate(1);
        self.layers[0].children.clear();
    }

    #[allow(dead_code)]
    fn layer_parent(&self, layer: u32) -> u32 {
        self.layers
            .get(layer as usize)
            .map_or(0, |layer| layer.parent)
    }
}

/// The declarations of one rule while it is being read.
#[derive(Default)]
pub(crate) struct Block {
    pub normal: Vec<Decl>,
    pub important: Vec<Decl>,
    pub customs: Vec<CustomDecl>,
}

impl Block {
    fn is_empty(&self) -> bool {
        self.normal.is_empty() && self.important.is_empty() && self.customs.is_empty()
    }
}

/// The selector of the style rule that nested rules and declarations
/// belong to.
struct Parent {
    /// The selector list's tokens with `&` already replaced: what `&`
    /// stands for in rules nested inside.
    tokens: Vec<ComponentValue>,
    selectors: Vec<css::ComplexSelector>,
}

/// Reads one stylesheet into a [`StyleSet`].
pub(crate) struct SheetReader<'a> {
    pub set: &'a mut StyleSet,
    /// The document selectors are compiled for. Without one, declarations
    /// are counted but no selector is filed.
    pub doc: Option<&'a Document>,
    pub names: &'a mut Names,
    pub viewport: Viewport,
    pub origin: Origin,
    /// Read the contents of every `@media` and `@supports` block, whether
    /// or not its condition holds (for the declaration census).
    pub all_blocks: bool,
    /// The layer the sheet's rules are in when they name none: the root
    /// layer, or the layer of the `@import` that brought the sheet in.
    pub base_layer: u32,
    /// A copy of the sheet's arena: parsing selectors interns names.
    arena: CssArena,
}

impl<'a> SheetReader<'a> {
    pub(crate) fn new(
        set: &'a mut StyleSet,
        doc: Option<&'a Document>,
        names: &'a mut Names,
        viewport: Viewport,
        origin: Origin,
    ) -> SheetReader<'a> {
        SheetReader {
            set,
            doc,
            names,
            viewport,
            origin,
            all_blocks: false,
            base_layer: 0,
            arena: CssArena::new(),
        }
    }

    pub(crate) fn read(&mut self, sheet: &css::Stylesheet) {
        self.arena = sheet.arena.clone();
        for item in &sheet.rules {
            match item {
                css::RuleItem::Rule(css::Rule::Qualified(rule)) => {
                    let prelude = self.arena.values(rule.prelude).to_vec();
                    self.style_rule(&prelude, rule.block, None, self.base_layer, 0);
                }
                css::RuleItem::Rule(css::Rule::At(rule)) => {
                    let prelude = self.arena.values(rule.prelude).to_vec();
                    self.at_rule(rule.name, &prelude, rule.block, None, self.base_layer, 0);
                }
                css::RuleItem::Invalid => {}
            }
        }
    }

    fn at_rule(
        &mut self,
        name: StrId,
        prelude: &[ComponentValue],
        block: Option<CvRange>,
        parent: Option<&Parent>,
        layer: u32,
        depth: usize,
    ) {
        if depth > MAX_RULE_DEPTH {
            return;
        }
        let mut buffer = [0u8; 24];
        let name = calc::lowercase(self.arena.str(name), &mut buffer).unwrap_or("");
        match name {
            "media" => {
                let Some(block) = block else {
                    return;
                };
                if self.all_blocks || media::media_matches(prelude, &self.arena, &self.viewport) {
                    self.group(block, parent, layer, depth + 1);
                } else {
                    self.set.stats.inactive_blocks += 1;
                }
            }
            "supports" => {
                let Some(block) = block else {
                    return;
                };
                if self.all_blocks
                    || media::supports_matches_in(prelude, &mut self.arena, self.set.quirks)
                {
                    self.group(block, parent, layer, depth + 1);
                } else {
                    self.set.stats.inactive_blocks += 1;
                }
            }
            "layer" => match block {
                None => {
                    // `@layer a, b.c;` fixes the order of the named layers.
                    for name in prelude.split(|value| *value == ComponentValue::Token(Token::Comma))
                    {
                        self.set.layer_path(layer, name, &self.arena);
                    }
                }
                Some(block) => {
                    let inner = if var::trim(prelude).is_empty() {
                        Some(self.set.layer_child(layer, ""))
                    } else {
                        self.set.layer_path(layer, prelude, &self.arena)
                    };
                    if let Some(inner) = inner {
                        self.group(block, parent, inner, depth + 1);
                    }
                }
            },
            "keyframes" | "-webkit-keyframes" if parent.is_none() => {
                if let Some(block) = block {
                    self.keyframes(prelude, block, layer);
                }
            }
            // @import is reported by `imports()`; the loader fetches it.
            // Everything else has no effect on the cascade of a static
            // page, or is not supported (@container, @scope).
            _ => self.set.stats.skipped_at_rules += 1,
        }
    }

    /// An `@keyframes` rule (CSS Animations 1, section 3).
    fn keyframes(&mut self, prelude: &[ComponentValue], block: CvRange, layer: u32) {
        let name: Arc<str> = {
            let mut c = parse::Cur::new(prelude, &self.arena);
            let name = match c.string() {
                Some("") => return,
                Some(text) => text,
                None => match c.ident() {
                    Some(name)
                        if !name.eq_ignore_ascii_case("none")
                            && Wide::from_css(name).is_none()
                            && !name.eq_ignore_ascii_case("default") =>
                    {
                        name
                    }
                    _ => return,
                },
            };
            if !c.at_end() {
                return;
            }
            name.into()
        };
        self.set.stats.keyframes_rules += 1;
        let items = self.arena.values(block).to_vec();
        let mut frames: Vec<Keyframe> = Vec::new();
        let mut position = 0;
        while let Some(item) = next_rule(&items, &mut position) {
            let Item::Rule { prelude, block } = item else {
                continue;
            };
            let Some(offsets) = keyframe_selectors(prelude, &self.arena) else {
                continue;
            };
            let body = self.arena.values(block).to_vec();
            let mut decls: Vec<Decl> = Vec::new();
            let mut easing = None;
            let mut at = 0;
            let mut pending = Block::default();
            while let Some(item) = next_block_item(&body, &mut at, &self.arena) {
                let BlockItem::Declaration {
                    name,
                    value,
                    important,
                } = item
                else {
                    continue;
                };
                // `!important` in a keyframe makes the declaration invalid.
                if important {
                    continue;
                }
                let name = self.arena.str(name);
                pending.normal.clear();
                self.set
                    .declaration(&self.arena, name, value, false, &mut pending);
                for decl in pending.normal.drain(..) {
                    if decl.id == PropertyId::AnimationTimingFunction {
                        if let Spec::Motion(MotionSpec::Easings(list)) = &decl.value {
                            easing = list.first().cloned();
                        }
                        continue;
                    }
                    if crate::motion::is_motion(decl.id) || decls.len() >= MAX_KEYFRAMES {
                        continue;
                    }
                    decls.push(decl);
                }
            }
            for offset in offsets {
                if frames.len() >= MAX_KEYFRAMES {
                    break;
                }
                frames.push(Keyframe {
                    offset,
                    easing: easing.clone(),
                    decls: decls
                        .iter()
                        .map(|decl| Decl {
                            id: decl.id,
                            value: decl.value.clone(),
                        })
                        .collect(),
                });
            }
        }
        frames.sort_by(|a, b| a.offset.total_cmp(&b.offset));
        self.set.keyframes.push(KeyframesRule {
            name,
            layer,
            frames,
        });
    }

    /// The contents of a conditional group rule or layer block: a list of
    /// rules at the top level, declarations and rules when nested in a
    /// style rule.
    fn group(&mut self, block: CvRange, parent: Option<&Parent>, layer: u32, depth: usize) {
        if depth > MAX_RULE_DEPTH {
            return;
        }
        match parent {
            Some(parent) => self.style_block(block, parent, layer, depth),
            None => {
                let items = self.arena.values(block).to_vec();
                let mut position = 0;
                while let Some(item) = next_rule(&items, &mut position) {
                    match item {
                        Item::Rule { prelude, block } => {
                            self.style_rule(prelude, block, None, layer, depth);
                        }
                        Item::At {
                            name,
                            prelude,
                            block,
                        } => self.at_rule(name, prelude, block, None, layer, depth),
                        Item::Declaration | Item::Invalid => {}
                    }
                }
            }
        }
    }

    fn style_rule(
        &mut self,
        prelude: &[ComponentValue],
        block: CvRange,
        parent: Option<&Parent>,
        layer: u32,
        depth: usize,
    ) {
        if depth > MAX_RULE_DEPTH {
            return;
        }
        self.set.stats.style_rules += 1;
        let tokens = resolve_nesting(
            prelude,
            parent.map(|parent| &*parent.tokens),
            &mut self.arena,
        );
        let selectors = match css::parse_selector_list_from_values(&tokens, &mut self.arena) {
            Ok(selectors) => selectors,
            Err(_) => {
                self.set.stats.invalid_selector_rules += 1;
                return;
            }
        };
        let own = Parent { tokens, selectors };
        self.style_block(block, &own, layer, depth);
    }

    /// The contents of a style rule's block (or of a group rule nested in
    /// one): declarations for `own`'s selector, and nested rules.
    fn style_block(&mut self, block: CvRange, own: &Parent, layer: u32, depth: usize) {
        let items = self.arena.values(block).to_vec();
        let mut pending = Block::default();
        let mut position = 0;
        while let Some(item) = next_block_item(&items, &mut position, &self.arena) {
            match item {
                BlockItem::Declaration {
                    name,
                    value,
                    important,
                } => {
                    let name = self.arena.str(name);
                    self.set
                        .declaration(&self.arena, name, value, important, &mut pending);
                }
                BlockItem::Rule { prelude, block } => {
                    // Declarations after a nested rule form a rule of their
                    // own, placed after it (CSS Nesting 1, section 4.3).
                    self.flush(&mut pending, own, layer);
                    self.style_rule(prelude, block, Some(own), layer, depth + 1);
                }
                BlockItem::At {
                    name,
                    prelude,
                    block,
                } => {
                    self.flush(&mut pending, own, layer);
                    self.at_rule(name, prelude, block, Some(own), layer, depth + 1);
                }
                BlockItem::Invalid => {}
            }
        }
        self.flush(&mut pending, own, layer);
    }

    fn flush(&mut self, block: &mut Block, own: &Parent, layer: u32) {
        if block.is_empty() {
            return;
        }
        let Some(doc) = self.doc else {
            *block = Block::default();
            return;
        };
        let compiled = Compiler {
            doc,
            names: self.names,
            intern_missing: false,
        }
        .list(&own.selectors, &self.arena);
        let Some(compiled) = compiled else {
            self.set.stats.invalid_selector_rules += 1;
            *block = Block::default();
            return;
        };
        if compiled.iter().all(|selector| selector.never) {
            // Nothing can match: do not keep the declarations either.
            self.set.stats.selectors_unmatchable += compiled.len();
            *block = Block::default();
            return;
        }
        let rule = self.set.push_rule(block, self.origin, layer, false);
        for selector in compiled {
            if selector.never {
                self.set.stats.selectors_unmatchable += 1;
            } else {
                self.set.stats.selectors_indexed += 1;
                self.set.selectors.push(SelectorEntry { selector, rule });
            }
        }
    }
}

// ----- rules and declarations out of component values -----

/// A keyframe selector list: `from`, `to` and percentages from 0% to
/// 100%, separated by commas. `None` if any part is invalid.
fn keyframe_selectors(prelude: &[ComponentValue], arena: &CssArena) -> Option<Vec<f32>> {
    let mut offsets = Vec::new();
    for part in prelude.split(|value| *value == ComponentValue::Token(Token::Comma)) {
        let part = var::trim(part);
        let [value] = part else {
            return None;
        };
        let offset = match value {
            ComponentValue::Token(Token::Ident(name)) => {
                let name = arena.str(*name);
                if name.eq_ignore_ascii_case("from") {
                    0.0
                } else if name.eq_ignore_ascii_case("to") {
                    1.0
                } else {
                    return None;
                }
            }
            ComponentValue::Token(Token::Percentage(num)) => {
                let percent = arena.number(*num).value;
                if !(0.0..=100.0).contains(&percent) {
                    return None;
                }
                (percent / 100.0) as f32
            }
            _ => return None,
        };
        offsets.push(offset);
    }
    (!offsets.is_empty()).then_some(offsets)
}

pub(crate) enum Item<'a> {
    Rule {
        prelude: &'a [ComponentValue],
        block: CvRange,
    },
    At {
        name: StrId,
        prelude: &'a [ComponentValue],
        block: Option<CvRange>,
    },
    #[allow(dead_code)]
    Declaration,
    Invalid,
}

fn is_curly(value: &ComponentValue) -> Option<CvRange> {
    match value {
        ComponentValue::SimpleBlock {
            kind: BlockKind::Curly,
            body,
        } => Some(*body),
        _ => None,
    }
}

/// An at-rule starting at `items[*position]` (an at-keyword token).
fn at_rule_item<'a>(items: &'a [ComponentValue], position: &mut usize, name: StrId) -> Item<'a> {
    *position += 1;
    let start = *position;
    while let Some(value) = items.get(*position) {
        if *value == ComponentValue::Token(Token::Semicolon) {
            let prelude = &items[start..*position];
            *position += 1;
            return Item::At {
                name,
                prelude,
                block: None,
            };
        }
        if let Some(block) = is_curly(value) {
            let prelude = &items[start..*position];
            *position += 1;
            return Item::At {
                name,
                prelude,
                block: Some(block),
            };
        }
        *position += 1;
    }
    Item::At {
        name,
        prelude: &items[start..],
        block: None,
    }
}

/// CSS Syntax 3, "consume a list of rules", over the component values of a
/// block.
pub(crate) fn next_rule<'a>(items: &'a [ComponentValue], position: &mut usize) -> Option<Item<'a>> {
    loop {
        match items.get(*position)? {
            ComponentValue::Token(Token::Whitespace | Token::Semicolon) => *position += 1,
            ComponentValue::Token(Token::AtKeyword(name)) => {
                return Some(at_rule_item(items, position, *name));
            }
            _ => {
                let start = *position;
                while let Some(value) = items.get(*position) {
                    if let Some(block) = is_curly(value) {
                        let prelude = &items[start..*position];
                        *position += 1;
                        return Some(Item::Rule { prelude, block });
                    }
                    *position += 1;
                }
                return Some(Item::Invalid);
            }
        }
    }
}

pub(crate) enum BlockItem<'a> {
    Declaration {
        name: StrId,
        value: &'a [ComponentValue],
        important: bool,
    },
    Rule {
        prelude: &'a [ComponentValue],
        block: CvRange,
    },
    At {
        name: StrId,
        prelude: &'a [ComponentValue],
        block: Option<CvRange>,
    },
    Invalid,
}

/// CSS Syntax 3, "consume a block's contents": declarations, at-rules and
/// nested qualified rules, the way `feather_css::parse_block_contents`
/// tells them apart.
pub(crate) fn next_block_item<'a>(
    items: &'a [ComponentValue],
    position: &mut usize,
    arena: &CssArena,
) -> Option<BlockItem<'a>> {
    loop {
        match items.get(*position)? {
            ComponentValue::Token(Token::Whitespace | Token::Semicolon) => *position += 1,
            ComponentValue::Token(Token::AtKeyword(name)) => {
                return Some(match at_rule_item(items, position, *name) {
                    Item::At {
                        name,
                        prelude,
                        block,
                    } => BlockItem::At {
                        name,
                        prelude,
                        block,
                    },
                    _ => BlockItem::Invalid,
                });
            }
            _ => break,
        }
    }
    let start = *position;
    // A custom property's value may contain {} blocks.
    let custom = match (items.get(start), declaration_colon(items, start)) {
        (Some(ComponentValue::Token(Token::Ident(name))), Some(_)) => {
            arena.str(*name).starts_with("--")
        }
        _ => false,
    };
    while let Some(value) = items.get(*position) {
        if *value == ComponentValue::Token(Token::Semicolon) {
            break;
        }
        if !custom && let Some(block) = is_curly(value) {
            let prelude = &items[start..*position];
            *position += 1;
            return Some(BlockItem::Rule { prelude, block });
        }
        *position += 1;
    }
    let slice = &items[start..*position];
    let (Some(ComponentValue::Token(Token::Ident(name))), Some(colon)) =
        (slice.first(), declaration_colon(slice, 0))
    else {
        return Some(BlockItem::Invalid);
    };
    let value = &slice[colon + 1..];
    let (end, important) = strip_important(value, arena);
    Some(BlockItem::Declaration {
        name: *name,
        value: &value[..end],
        important,
    })
}

/// If `items[start..]` begins `ident ws* :`, the index of the colon.
fn declaration_colon(items: &[ComponentValue], start: usize) -> Option<usize> {
    let mut index = start + 1;
    while items.get(index) == Some(&ComponentValue::Token(Token::Whitespace)) {
        index += 1;
    }
    (items.get(index) == Some(&ComponentValue::Token(Token::Colon))).then_some(index)
}

/// Finds a trailing `!important`: the length of the value without it, and
/// whether it was there.
pub(crate) fn strip_important(values: &[ComponentValue], arena: &CssArena) -> (usize, bool) {
    let whitespace = ComponentValue::Token(Token::Whitespace);
    let mut end = values.len();
    while end > 0 && values[end - 1] == whitespace {
        end -= 1;
    }
    let Some(ComponentValue::Token(Token::Ident(word))) = end.checked_sub(1).map(|i| &values[i])
    else {
        return (values.len(), false);
    };
    if !arena.str(*word).eq_ignore_ascii_case("important") {
        return (values.len(), false);
    }
    end -= 1;
    while end > 0 && values[end - 1] == whitespace {
        end -= 1;
    }
    if end > 0 && values[end - 1] == ComponentValue::Token(Token::Delim('!')) {
        (end - 1, true)
    } else {
        (values.len(), false)
    }
}

// ----- CSS Nesting -----

fn is_ampersand(value: &ComponentValue) -> bool {
    *value == ComponentValue::Token(Token::Delim('&'))
}

fn contains_ampersand(values: &[ComponentValue], arena: &CssArena) -> bool {
    let mut stack: Vec<&[ComponentValue]> = vec![values];
    while let Some(slice) = stack.pop() {
        for value in slice {
            match value {
                ComponentValue::Function { args, .. } => stack.push(arena.values(*args)),
                ComponentValue::SimpleBlock { body, .. } => stack.push(arena.values(*body)),
                token => {
                    if is_ampersand(token) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn replace_ampersand(
    values: &[ComponentValue],
    replacement: &[ComponentValue],
    arena: &mut CssArena,
    out: &mut Vec<ComponentValue>,
) {
    // Bounded by the parser's nesting limit.
    for value in values {
        match *value {
            ComponentValue::Function { name, args } => {
                let inner = arena.values(args);
                if contains_ampersand(inner, arena) {
                    let inner = inner.to_vec();
                    let mut replaced = Vec::with_capacity(inner.len() + 2);
                    replace_ampersand(&inner, replacement, arena, &mut replaced);
                    out.push(ComponentValue::Function {
                        name,
                        args: arena.push_values(&replaced),
                    });
                } else {
                    out.push(*value);
                }
            }
            ComponentValue::SimpleBlock { kind, body } => {
                let inner = arena.values(body);
                if contains_ampersand(inner, arena) {
                    let inner = inner.to_vec();
                    let mut replaced = Vec::with_capacity(inner.len() + 2);
                    replace_ampersand(&inner, replacement, arena, &mut replaced);
                    out.push(ComponentValue::SimpleBlock {
                        kind,
                        body: arena.push_values(&replaced),
                    });
                } else {
                    out.push(*value);
                }
            }
            token if is_ampersand(&token) => out.extend_from_slice(replacement),
            token => out.push(token),
        }
    }
}

/// Rewrites a selector list so that it no longer needs its parent rule
/// (CSS Nesting 1, section 3): `&` becomes `:is(parent)`, and a selector
/// without `&` is taken as a descendant of the parent. At the top level
/// `&` is `:scope`.
fn resolve_nesting(
    prelude: &[ComponentValue],
    parent: Option<&[ComponentValue]>,
    arena: &mut CssArena,
) -> Vec<ComponentValue> {
    let colon = ComponentValue::Token(Token::Colon);
    let whitespace = ComponentValue::Token(Token::Whitespace);
    let Some(parent) = parent else {
        if !contains_ampersand(prelude, arena) {
            return prelude.to_vec();
        }
        let scope = [
            colon,
            ComponentValue::Token(Token::Ident(arena.intern("scope"))),
        ];
        let mut out = Vec::with_capacity(prelude.len() + 2);
        replace_ampersand(prelude, &scope, arena, &mut out);
        return out;
    };
    let name = arena.intern("is");
    let args = arena.push_values(var::trim(parent));
    let replacement = [colon, ComponentValue::Function { name, args }];
    let mut out = Vec::with_capacity(prelude.len() + 4);
    let comma = ComponentValue::Token(Token::Comma);
    for (index, part) in prelude.split(|value| *value == comma).enumerate() {
        if index > 0 {
            out.push(comma);
        }
        let part = var::trim(part);
        if contains_ampersand(part, arena) {
            // A relative selector (`+ .bar + &`) still starts at the
            // parent.
            if matches!(
                part.first(),
                Some(ComponentValue::Token(Token::Delim('>' | '+' | '~')))
            ) {
                out.extend_from_slice(&replacement);
                out.push(whitespace);
            }
            replace_ampersand(part, &replacement, arena, &mut out);
        } else {
            // A relative selector: `> a` or plain `a`, below the parent.
            out.extend_from_slice(&replacement);
            out.push(whitespace);
            out.extend_from_slice(part);
        }
    }
    out
}

// ----- @import -----

/// One `@import` rule of a stylesheet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Import {
    /// The address as written (resolve it against the sheet's own address).
    pub url: String,
    /// The media query list after the address, if any; pass it as the
    /// imported sheet's `media`.
    pub media: Option<String>,
    /// `layer` or `layer(name)`: the layer name, empty for an anonymous
    /// layer.
    pub layer: Option<String>,
    /// The condition of `supports(...)`, if any.
    pub supports: Option<String>,
}

/// The `@import` rules of a stylesheet, in order, for the loader to fetch.
/// Only those at the start of the sheet count (after `@charset` and
/// `@layer` statements), as CSS Cascade 4, section 2, requires.
pub fn imports(sheet: &css::Stylesheet) -> Vec<Import> {
    let arena = &sheet.arena;
    let mut found = Vec::new();
    for item in &sheet.rules {
        let css::RuleItem::Rule(css::Rule::At(rule)) = item else {
            if matches!(item, css::RuleItem::Invalid) {
                continue;
            }
            break;
        };
        let name = arena.str(rule.name);
        if name.eq_ignore_ascii_case("charset")
            || (name.eq_ignore_ascii_case("layer") && rule.block.is_none())
        {
            continue;
        }
        if !name.eq_ignore_ascii_case("import") || rule.block.is_some() {
            break;
        }
        let prelude = var::trim(arena.values(rule.prelude));
        let mut rest = prelude;
        let url = match rest.first() {
            Some(ComponentValue::Token(
                Token::String(text) | Token::Url(text) | Token::UnterminatedUrl(text),
            )) => arena.str(*text).to_string(),
            Some(ComponentValue::Function { name, args })
                if arena.str(*name).eq_ignore_ascii_case("url") =>
            {
                match var::trim(arena.values(*args)).first() {
                    Some(ComponentValue::Token(Token::String(text))) => {
                        arena.str(*text).to_string()
                    }
                    _ => continue,
                }
            }
            _ => continue,
        };
        rest = var::trim(&rest[1..]);
        let mut import = Import {
            url,
            media: None,
            layer: None,
            supports: None,
        };
        match rest.first() {
            Some(ComponentValue::Token(Token::Ident(word)))
                if arena.str(*word).eq_ignore_ascii_case("layer") =>
            {
                import.layer = Some(String::new());
                rest = var::trim(&rest[1..]);
            }
            Some(ComponentValue::Function { name, args })
                if arena.str(*name).eq_ignore_ascii_case("layer") =>
            {
                let mut text = String::new();
                var::serialize(var::trim(arena.values(*args)), arena, &mut text);
                import.layer = Some(text);
                rest = var::trim(&rest[1..]);
            }
            _ => {}
        }
        if let Some(ComponentValue::Function { name, args }) = rest.first()
            && arena.str(*name).eq_ignore_ascii_case("supports")
        {
            let mut text = String::new();
            var::serialize(var::trim(arena.values(*args)), arena, &mut text);
            import.supports = Some(text);
            rest = var::trim(&rest[1..]);
        }
        if !rest.is_empty() {
            let mut text = String::new();
            var::serialize(rest, arena, &mut text);
            import.media = Some(text);
        }
        found.push(import);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_rules() {
        let sheet = css::parse_stylesheet(
            "@charset \"utf-8\"; @layer base, theme;\n\
             @import \"a.css\";\n\
             @import url(b.css) screen and (min-width: 400px);\n\
             @import url(\"c.css\") layer(theme) supports(display: grid) print;\n\
             @import 'd.css' layer;\n\
             p { color: red }\n\
             @import \"late.css\";",
        );
        let found = imports(&sheet);
        assert_eq!(found.len(), 4);
        assert_eq!(found[0].url, "a.css");
        assert_eq!(found[0].media, None);
        assert_eq!(found[1].url, "b.css");
        assert_eq!(
            found[1].media.as_deref(),
            Some("screen and (min-width: 400px)")
        );
        assert_eq!(found[2].url, "c.css");
        assert_eq!(found[2].layer.as_deref(), Some("theme"));
        assert_eq!(found[2].supports.as_deref(), Some("display: grid"));
        assert_eq!(found[2].media.as_deref(), Some("print"));
        assert_eq!(found[3].url, "d.css");
        assert_eq!(found[3].layer.as_deref(), Some(""));
    }

    #[test]
    fn important_is_stripped() {
        let list = css::parse_component_value_list("red ! IMPORTANT ");
        let (end, important) = strip_important(list.slice(), &list.arena);
        assert!(important);
        assert_eq!(end, 2);
        let list = css::parse_component_value_list("red important");
        assert_eq!(strip_important(list.slice(), &list.arena), (3, false));
        let list = css::parse_component_value_list("");
        assert_eq!(strip_important(list.slice(), &list.arena), (0, false));
    }
}

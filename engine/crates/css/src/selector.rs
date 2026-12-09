//! Selectors Level 4 parser, forgiving selector lists, relative selectors, and specificity.
//!
//! Implements parsing per <https://www.w3.org/TR/selectors-4/> over the CSS Syntax
//! Level 3 component-value model without matching against a DOM.

use std::fmt;

use crate::an_plus_b::{AnPlusB, parse_an_plus_b_prefix};
use crate::arena::{CssArena, StrId};
use crate::parser::{BlockKind, ComponentValue, parse_component_value_list_with_options};
use crate::tokenizer::Token;

/// Maximum nesting depth for functional pseudo-classes (`:is`, `:where`, `:not`, `:has`, etc.).
pub const MAX_SELECTOR_DEPTH: usize = 64;

/// Selector specificity `(A, B, C)` as defined by Selectors Level 4 §17.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Specificity {
    /// Column A: number of ID selectors.
    pub ids: u32,
    /// Column B: number of class selectors, attribute selectors, and pseudo-classes.
    pub classes: u32,
    /// Column C: number of type selectors and pseudo-elements.
    pub types: u32,
}

impl Specificity {
    /// Zero specificity `(0, 0, 0)`.
    pub const ZERO: Self = Self {
        ids: 0,
        classes: 0,
        types: 0,
    };

    /// Creates a specificity triple `(ids, classes, types)`.
    #[inline]
    pub const fn new(ids: u32, classes: u32, types: u32) -> Self {
        Self {
            ids,
            classes,
            types,
        }
    }

    /// Saturating component-wise addition.
    #[inline]
    pub const fn saturating_add(self, rhs: Self) -> Self {
        Self {
            ids: self.ids.saturating_add(rhs.ids),
            classes: self.classes.saturating_add(rhs.classes),
            types: self.types.saturating_add(rhs.types),
        }
    }
}

impl fmt::Display for Specificity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "({}, {}, {})", self.ids, self.classes, self.types)
    }
}

/// Errors produced when parsing a selector list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectorParseError {
    /// Input was empty or contained an empty list entry.
    Empty,
    /// Selector grammar violation.
    InvalidSyntax,
    /// Unknown or disallowed pseudo-class or pseudo-element.
    UnknownPseudo,
    /// Functional selector nesting exceeded [`MAX_SELECTOR_DEPTH`].
    TooDeep,
}

/// Owned list of parsed complex selectors paired with its interning [`CssArena`].
#[derive(Debug, Clone)]
pub struct SelectorList {
    /// Parsed complex selectors in source order.
    pub selectors: Vec<ComplexSelector>,
    /// Arena owning all interned identifiers and strings referenced by the selectors.
    pub arena: CssArena,
}

impl SelectorList {
    /// Returns the maximum specificity across all selectors in the list, or [`Specificity::ZERO`] if empty.
    pub fn max_specificity(&self) -> Specificity {
        self.selectors
            .iter()
            .map(ComplexSelector::specificity)
            .max()
            .unwrap_or(Specificity::ZERO)
    }

    /// Resolves an interned string from this selector list's arena.
    #[inline]
    pub fn str(&self, id: StrId) -> &str {
        self.arena.str(id)
    }
}

/// Owned list of parsed relative selectors (e.g. for `:has(...)`) paired with its [`CssArena`].
#[derive(Debug, Clone)]
pub struct RelativeSelectorList {
    /// Parsed relative selectors in source order.
    pub selectors: Vec<RelativeSelector>,
    /// Backing interning arena.
    pub arena: CssArena,
}

impl RelativeSelectorList {
    /// Returns the maximum specificity across all relative selectors in the list.
    pub fn max_specificity(&self) -> Specificity {
        self.selectors
            .iter()
            .map(|r| r.selector.specificity())
            .max()
            .unwrap_or(Specificity::ZERO)
    }

    /// Resolves an interned string from this selector list's arena.
    #[inline]
    pub fn str(&self, id: StrId) -> &str {
        self.arena.str(id)
    }
}

/// A relative selector: optional leading combinator (defaults to [`Combinator::Descendant`])
/// followed by a [`ComplexSelector`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelativeSelector {
    /// Leading combinator relative to the anchor element.
    pub combinator: Combinator,
    /// Complex selector following the combinator.
    pub selector: ComplexSelector,
}

/// A complex selector: one or more compound selectors joined by combinators.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComplexSelector {
    /// Leading compound selector.
    pub first: CompoundSelector,
    /// Subsequent `(combinator, compound)` pairs from left to right.
    pub rest: Vec<(Combinator, CompoundSelector)>,
}

impl ComplexSelector {
    /// Computes the Selectors Level 4 §17 specificity of this complex selector.
    pub fn specificity(&self) -> Specificity {
        let mut spec = self.first.specificity();
        for (_, compound) in &self.rest {
            spec = spec.saturating_add(compound.specificity());
        }
        spec
    }
}

/// Combinator joining two compound selectors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Combinator {
    /// Descendant combinator (` `).
    Descendant,
    /// Child combinator (`>`).
    Child,
    /// Next-sibling combinator (`+`).
    NextSibling,
    /// Subsequent-sibling combinator (`~`).
    SubsequentSibling,
    /// Grid-structural column combinator (`||`).
    Column,
}

/// Namespace prefix on a type or attribute selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NamespacePrefix {
    /// No namespace prefix was written (`div`, `[attr]`).
    None,
    /// Explicit empty namespace prefix (`|div`, `[|attr]`).
    Empty,
    /// Wildcard namespace prefix (`*|div`, `[*|attr]`).
    Any,
    /// Named namespace prefix (`svg|rect`, `[xlink|href]`).
    Named(StrId),
}

/// Type or universal selector at the start of a compound selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TypeSelector {
    /// Named element type (`div`, `svg|rect`, `*|p`, `|a`).
    Type {
        /// Namespace prefix.
        namespace: NamespacePrefix,
        /// Element local name.
        name: StrId,
    },
    /// Universal selector (`*`, `*|*`, `|*`, `ns|*`).
    Universal {
        /// Namespace prefix.
        namespace: NamespacePrefix,
    },
}

/// A compound selector: an optional type selector, subclass selectors, and optional
/// pseudo-element segments (each optionally followed by permitted pseudo-classes).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CompoundSelector {
    /// Optional type or universal selector.
    pub type_selector: Option<TypeSelector>,
    /// Subclass selectors (IDs, classes, attributes, pseudo-classes) before any pseudo-element.
    pub subclasses: Vec<SubclassSelector>,
    /// Zero or more pseudo-elements (e.g. `::before`, or `::part(a)::before`) with any
    /// trailing pseudo-classes permitted on that pseudo-element.
    pub pseudo_elements: Vec<PseudoElementSegment>,
}

impl CompoundSelector {
    /// Computes the Selectors Level 4 §17 specificity of this compound selector.
    pub fn specificity(&self) -> Specificity {
        let mut spec = match self.type_selector {
            Some(TypeSelector::Type { .. }) => Specificity::new(0, 0, 1),
            Some(TypeSelector::Universal { .. }) | None => Specificity::ZERO,
        };
        for sub in &self.subclasses {
            spec = spec.saturating_add(sub.specificity());
        }
        for seg in &self.pseudo_elements {
            spec = spec.saturating_add(seg.specificity());
        }
        spec
    }
}

/// A pseudo-element paired with any pseudo-classes attached after it (e.g. `::part(foo):hover`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PseudoElementSegment {
    /// The pseudo-element itself.
    pub pseudo_element: PseudoElement,
    /// Pseudo-classes permitted after this pseudo-element.
    pub pseudo_classes: Vec<PseudoClass>,
}

impl PseudoElementSegment {
    /// Specificity contribution of this pseudo-element and its attached pseudo-classes.
    pub fn specificity(&self) -> Specificity {
        let mut spec = self.pseudo_element.specificity();
        for pc in &self.pseudo_classes {
            spec = spec.saturating_add(pc.specificity());
        }
        spec
    }
}

/// Subclass selector (ID, class, attribute, or pseudo-class).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubclassSelector {
    /// `#id`
    Id(StrId),
    /// `.class`
    Class(StrId),
    /// `[attr...]`
    Attribute(AttributeSelector),
    /// `:pseudo` or `:pseudo(...)`
    PseudoClass(PseudoClass),
}

impl SubclassSelector {
    /// Specificity contribution of this subclass selector.
    pub fn specificity(&self) -> Specificity {
        match self {
            Self::Id(_) => Specificity::new(1, 0, 0),
            Self::Class(_) | Self::Attribute(_) => Specificity::new(0, 1, 0),
            Self::PseudoClass(pc) => pc.specificity(),
        }
    }
}

/// Attribute selector `[ns|name op value flag]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AttributeSelector {
    /// Namespace prefix.
    pub namespace: NamespacePrefix,
    /// Attribute local name.
    pub name: StrId,
    /// Optional value matcher (`None` for presence-only `[attr]`).
    pub matcher: Option<AttributeMatcher>,
}

/// Attribute value matcher with operator, target value, and optional case flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AttributeMatcher {
    /// Matching operator (`=`, `~=`, `|=`, `^=`, `$=`, `*=`).
    pub op: AttributeOp,
    /// Matched attribute value (from ident or string).
    pub value: StrId,
    /// Optional ASCII case-sensitivity modifier (`i` or `s`).
    pub case_sensitivity: Option<CaseSensitivity>,
}

/// Attribute matching operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AttributeOp {
    /// `=` (exact match)
    Exact,
    /// `~=` (whitespace-separated word list match)
    Includes,
    /// `|=` (exact or hyphen-prefixed match)
    DashMatch,
    /// `^=` (prefix match)
    Prefix,
    /// `$=` (suffix match)
    Suffix,
    /// `*=` (substring match)
    Substring,
}

/// Attribute selector case-sensitivity modifier flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CaseSensitivity {
    /// `i` / `I` (ASCII case-insensitive)
    Insensitive,
    /// `s` / `S` (case-sensitive)
    Sensitive,
}

/// Parsed CSS pseudo-class.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PseudoClass {
    /// Simple non-functional pseudo-class (normalized lowercase name in arena, e.g. `"hover"`).
    Simple(StrId),
    /// `:is(...)` (forgiving selector list; specificity = max argument).
    Is(Vec<ComplexSelector>),
    /// `:where(...)` (forgiving selector list; specificity = `(0, 0, 0)`).
    Where(Vec<ComplexSelector>),
    /// `:not(...)` (unforgiving selector list; specificity = max argument).
    Not(Vec<ComplexSelector>),
    /// `:has(...)` (unforgiving relative selector list; specificity = max argument).
    Has(Vec<RelativeSelector>),
    /// `:nth-child(An+B [of S]?)`
    NthChild {
        /// `An+B` pattern.
        an_plus_b: AnPlusB,
        /// Optional `of <complex-selector-list>` filter.
        of: Option<Vec<ComplexSelector>>,
    },
    /// `:nth-last-child(An+B [of S]?)`
    NthLastChild {
        /// `An+B` pattern.
        an_plus_b: AnPlusB,
        /// Optional `of <complex-selector-list>` filter.
        of: Option<Vec<ComplexSelector>>,
    },
    /// `:nth-of-type(An+B)`
    NthOfType(AnPlusB),
    /// `:nth-last-of-type(An+B)`
    NthLastOfType(AnPlusB),
    /// `:nth-col(An+B)`
    NthCol(AnPlusB),
    /// `:nth-last-col(An+B)`
    NthLastCol(AnPlusB),
    /// `:lang(range1, range2, ...)`
    Lang(Vec<StrId>),
    /// `:dir(ltr | rtl | ...)`
    Dir(StrId),
    /// `:state(ident)` (Custom State pseudo-class).
    State(StrId),
    /// `:heading(int, ...)` (Selectors Level 5 / WPT heading levels).
    Heading(Vec<i32>),
    /// `:host(compound-selector)`
    Host(Box<CompoundSelector>),
    /// `:host-context(compound-selector)`
    HostContext(Box<CompoundSelector>),
}

impl PseudoClass {
    /// Specificity contribution per Selectors Level 4 §17.
    pub fn specificity(&self) -> Specificity {
        match self {
            Self::Where(_) => Specificity::ZERO,
            Self::Is(list) | Self::Not(list) => list
                .iter()
                .map(ComplexSelector::specificity)
                .max()
                .unwrap_or(Specificity::ZERO),
            Self::Has(list) => list
                .iter()
                .map(|r| r.selector.specificity())
                .max()
                .unwrap_or(Specificity::ZERO),
            Self::NthChild { of: Some(list), .. } | Self::NthLastChild { of: Some(list), .. } => {
                let inner = list
                    .iter()
                    .map(ComplexSelector::specificity)
                    .max()
                    .unwrap_or(Specificity::ZERO);
                Specificity::new(0, 1, 0).saturating_add(inner)
            }
            Self::Host(compound) | Self::HostContext(compound) => {
                Specificity::new(0, 1, 0).saturating_add(compound.specificity())
            }
            Self::Simple(_)
            | Self::NthChild { of: None, .. }
            | Self::NthLastChild { of: None, .. }
            | Self::NthOfType(_)
            | Self::NthLastOfType(_)
            | Self::NthCol(_)
            | Self::NthLastCol(_)
            | Self::Lang(_)
            | Self::Dir(_)
            | Self::State(_)
            | Self::Heading(_) => Specificity::new(0, 1, 0),
        }
    }
}

/// Parsed CSS pseudo-element.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PseudoElement {
    /// Named non-functional pseudo-element (normalized lowercase name, e.g. `"before"`, `"after"`).
    Simple(StrId),
    /// `::part(ident+)`
    Part(Vec<StrId>),
    /// `::slotted(compound-selector)`
    Slotted(Box<CompoundSelector>),
    /// `::highlight(ident)`
    Highlight(StrId),
    /// `::cue` or `::cue(selector)` / `::cue-region(...)`
    Cue {
        /// `true` for `::cue-region`, `false` for `::cue`.
        is_region: bool,
        /// Optional inner selector argument.
        selector: Option<Box<ComplexSelector>>,
    },
    /// `::view-transition-group(...)` / `::view-transition-image-pair(...)` / etc.
    ViewTransition {
        /// Pseudo-element name (normalized lowercase).
        name: StrId,
        /// Target ident or `*`.
        target: StrId,
    },
}

impl PseudoElement {
    /// Specificity contribution per Selectors Level 4 §17 and CSS Scoping.
    pub fn specificity(&self) -> Specificity {
        match self {
            Self::Slotted(compound) => {
                Specificity::new(0, 0, 1).saturating_add(compound.specificity())
            }
            Self::Cue {
                selector: Some(sel),
                ..
            } => Specificity::new(0, 0, 1).saturating_add(sel.specificity()),
            Self::Simple(_)
            | Self::Part(_)
            | Self::Highlight(_)
            | Self::Cue { selector: None, .. }
            | Self::ViewTransition { .. } => Specificity::new(0, 0, 1),
        }
    }
}

// ============================================================================
// Public Entry Points
// ============================================================================

/// Parses a strict `<selector-list>` according to Selectors Level 4.
///
/// Any invalid selector in a comma-separated list invalidates the entire list.
pub fn parse_selector_list(input: &str) -> Result<SelectorList, SelectorParseError> {
    let mut cv_list = parse_component_value_list_with_options(input, false);
    let top = cv_list.values;
    let slice = cv_list.arena.values(top).to_vec();
    let selectors =
        parse_complex_selector_list(&slice, &mut cv_list.arena, ParseContext::default())?;
    Ok(SelectorList {
        selectors,
        arena: cv_list.arena,
    })
}

/// Parses a `<forgiving-selector-list>` according to Selectors Level 4 §5.4.
///
/// Invalid individual selectors are dropped instead of failing the list; an empty
/// result is valid and yields `selectors.is_empty()`. Returns `Err` only if the
/// input contains forbidden syntax error tokens (`<bad-string-token>`, `<bad-url-token>`,
/// or unmatched closing brackets) per CSS Syntax `<any-value>`.
pub fn parse_forgiving_selector_list(input: &str) -> Result<SelectorList, SelectorParseError> {
    let mut cv_list = parse_component_value_list_with_options(input, false);
    let top = cv_list.values;
    let slice = cv_list.arena.values(top).to_vec();
    if contains_bad_any_value_token(&slice, &cv_list.arena) {
        return Err(SelectorParseError::InvalidSyntax);
    }
    let selectors =
        parse_forgiving_complex_list(&slice, &mut cv_list.arena, ParseContext::default());
    Ok(SelectorList {
        selectors,
        arena: cv_list.arena,
    })
}

/// Parses a strict `<relative-selector-list>` (as used by `:has(...)`).
pub fn parse_relative_selector_list(
    input: &str,
) -> Result<RelativeSelectorList, SelectorParseError> {
    let mut cv_list = parse_component_value_list_with_options(input, false);
    let top = cv_list.values;
    let slice = cv_list.arena.values(top).to_vec();
    let selectors = parse_relative_list(&slice, &mut cv_list.arena, ParseContext::default())?;
    Ok(RelativeSelectorList {
        selectors,
        arena: cv_list.arena,
    })
}

/// Parses a `<forgiving-relative-selector-list>`.
pub fn parse_forgiving_relative_selector_list(
    input: &str,
) -> Result<RelativeSelectorList, SelectorParseError> {
    let mut cv_list = parse_component_value_list_with_options(input, false);
    let top = cv_list.values;
    let slice = cv_list.arena.values(top).to_vec();
    if contains_bad_any_value_token(&slice, &cv_list.arena) {
        return Err(SelectorParseError::InvalidSyntax);
    }
    let selectors =
        parse_forgiving_relative_list(&slice, &mut cv_list.arena, ParseContext::default());
    Ok(RelativeSelectorList {
        selectors,
        arena: cv_list.arena,
    })
}

/// Parses a strict `<selector-list>` from already-parsed [`ComponentValue`]s in an arena.
pub fn parse_selector_list_from_values(
    values: &[ComponentValue],
    arena: &mut CssArena,
) -> Result<Vec<ComplexSelector>, SelectorParseError> {
    parse_complex_selector_list(values, arena, ParseContext::default())
}

// ============================================================================
// Internal Recursive-Descent Selector Parser
// ============================================================================

#[derive(Debug, Clone, Copy, Default)]
struct ParseContext {
    depth: usize,
    in_has: bool,
    forbid_pseudo_elements: bool,
    compound_only: bool,
    after_part_only: bool,
}

impl ParseContext {
    fn nested(self) -> Result<Self, SelectorParseError> {
        if self.depth >= MAX_SELECTOR_DEPTH {
            return Err(SelectorParseError::TooDeep);
        }
        Ok(Self {
            depth: self.depth + 1,
            ..self
        })
    }
}

/// Checks `<any-value>` validity (no bad-string, bad-url, or unmatched closing delimiters).
fn contains_bad_any_value_token(values: &[ComponentValue], arena: &CssArena) -> bool {
    let mut stack: Vec<&[ComponentValue]> = vec![values];
    while let Some(slice) = stack.pop() {
        for &cv in slice {
            match cv {
                ComponentValue::Token(
                    Token::BadString
                    | Token::BadUrl
                    | Token::CloseParen
                    | Token::CloseSquare
                    | Token::CloseCurly,
                ) => return true,
                ComponentValue::SimpleBlock { body, .. } => {
                    stack.push(arena.values(body));
                }
                ComponentValue::Function { args, .. } => {
                    stack.push(arena.values(args));
                }
                ComponentValue::Token(_) => {}
            }
        }
    }
    false
}

fn split_top_level_commas(values: &[ComponentValue]) -> Vec<&[ComponentValue]> {
    let mut parts = Vec::new();
    let mut start = 0;
    for (idx, cv) in values.iter().enumerate() {
        if *cv == ComponentValue::Token(Token::Comma) {
            parts.push(&values[start..idx]);
            start = idx + 1;
        }
    }
    parts.push(&values[start..]);
    parts
}

fn trim_ws(mut values: &[ComponentValue]) -> &[ComponentValue] {
    while matches!(
        values.first(),
        Some(ComponentValue::Token(Token::Whitespace))
    ) {
        values = &values[1..];
    }
    while matches!(
        values.last(),
        Some(ComponentValue::Token(Token::Whitespace))
    ) {
        values = &values[..values.len() - 1];
    }
    values
}

fn parse_complex_selector_list(
    values: &[ComponentValue],
    arena: &mut CssArena,
    ctx: ParseContext,
) -> Result<Vec<ComplexSelector>, SelectorParseError> {
    if trim_ws(values).is_empty() {
        return Err(SelectorParseError::Empty);
    }
    let parts = split_top_level_commas(values);
    let mut result = Vec::with_capacity(parts.len());
    for part in parts {
        let sel = parse_complex_selector(part, arena, ctx)?;
        result.push(sel);
    }
    Ok(result)
}

fn parse_forgiving_complex_list(
    values: &[ComponentValue],
    arena: &mut CssArena,
    ctx: ParseContext,
) -> Vec<ComplexSelector> {
    if trim_ws(values).is_empty() {
        return Vec::new();
    }
    let mut result = Vec::new();
    for part in split_top_level_commas(values) {
        if let Ok(sel) = parse_complex_selector(part, arena, ctx) {
            result.push(sel);
        }
    }
    result
}

fn parse_relative_list(
    values: &[ComponentValue],
    arena: &mut CssArena,
    ctx: ParseContext,
) -> Result<Vec<RelativeSelector>, SelectorParseError> {
    if trim_ws(values).is_empty() {
        return Err(SelectorParseError::Empty);
    }
    let parts = split_top_level_commas(values);
    let mut result = Vec::with_capacity(parts.len());
    for part in parts {
        result.push(parse_relative_selector(part, arena, ctx)?);
    }
    Ok(result)
}

fn parse_forgiving_relative_list(
    values: &[ComponentValue],
    arena: &mut CssArena,
    ctx: ParseContext,
) -> Vec<RelativeSelector> {
    if trim_ws(values).is_empty() {
        return Vec::new();
    }
    let mut result = Vec::new();
    for part in split_top_level_commas(values) {
        if let Ok(sel) = parse_relative_selector(part, arena, ctx) {
            result.push(sel);
        }
    }
    result
}

fn parse_relative_selector(
    values: &[ComponentValue],
    arena: &mut CssArena,
    ctx: ParseContext,
) -> Result<RelativeSelector, SelectorParseError> {
    let trimmed = trim_ws(values);
    if trimmed.is_empty() {
        return Err(SelectorParseError::Empty);
    }
    let (combinator, rest) = match trimmed[0] {
        ComponentValue::Token(Token::Delim('>')) => (Combinator::Child, &trimmed[1..]),
        ComponentValue::Token(Token::Delim('+')) => (Combinator::NextSibling, &trimmed[1..]),
        ComponentValue::Token(Token::Delim('~')) => (Combinator::SubsequentSibling, &trimmed[1..]),
        ComponentValue::Token(Token::Column) => (Combinator::Column, &trimmed[1..]),
        _ => (Combinator::Descendant, trimmed),
    };
    let selector = parse_complex_selector(rest, arena, ctx)?;
    Ok(RelativeSelector {
        combinator,
        selector,
    })
}

fn parse_complex_selector(
    values: &[ComponentValue],
    arena: &mut CssArena,
    ctx: ParseContext,
) -> Result<ComplexSelector, SelectorParseError> {
    let trimmed = trim_ws(values);
    if trimmed.is_empty() {
        return Err(SelectorParseError::Empty);
    }

    let mut pos = 0;
    let first = parse_compound_selector(trimmed, &mut pos, arena, ctx)?;
    let mut rest: Vec<(Combinator, CompoundSelector)> = Vec::new();

    while pos < trimmed.len() {
        if ctx.compound_only {
            return Err(SelectorParseError::InvalidSyntax);
        }
        // Pseudo-elements may only appear on the last compound selector.
        let prev_has_pseudo_element = if let Some((_, last)) = rest.last() {
            !last.pseudo_elements.is_empty()
        } else {
            !first.pseudo_elements.is_empty()
        };
        if prev_has_pseudo_element {
            return Err(SelectorParseError::InvalidSyntax);
        }

        let combinator = parse_combinator(trimmed, &mut pos)?;
        let next_compound = parse_compound_selector(trimmed, &mut pos, arena, ctx)?;
        rest.push((combinator, next_compound));
    }

    Ok(ComplexSelector { first, rest })
}

fn parse_combinator(
    values: &[ComponentValue],
    pos: &mut usize,
) -> Result<Combinator, SelectorParseError> {
    let mut saw_ws = false;
    while matches!(
        values.get(*pos),
        Some(ComponentValue::Token(Token::Whitespace))
    ) {
        saw_ws = true;
        *pos += 1;
    }

    let explicit = match values.get(*pos) {
        Some(ComponentValue::Token(Token::Delim('>'))) => Some(Combinator::Child),
        Some(ComponentValue::Token(Token::Delim('+'))) => Some(Combinator::NextSibling),
        Some(ComponentValue::Token(Token::Delim('~'))) => Some(Combinator::SubsequentSibling),
        Some(ComponentValue::Token(Token::Column)) => Some(Combinator::Column),
        _ => None,
    };

    if let Some(comb) = explicit {
        *pos += 1;
        while matches!(
            values.get(*pos),
            Some(ComponentValue::Token(Token::Whitespace))
        ) {
            *pos += 1;
        }
        if *pos >= values.len() {
            return Err(SelectorParseError::InvalidSyntax);
        }
        Ok(comb)
    } else if saw_ws {
        if *pos >= values.len() {
            return Err(SelectorParseError::InvalidSyntax);
        }
        Ok(Combinator::Descendant)
    } else {
        Err(SelectorParseError::InvalidSyntax)
    }
}

fn parse_compound_selector(
    values: &[ComponentValue],
    pos: &mut usize,
    arena: &mut CssArena,
    ctx: ParseContext,
) -> Result<CompoundSelector, SelectorParseError> {
    let start_pos = *pos;
    let mut compound = CompoundSelector::default();

    // 1. Optional type or universal selector (forbidden inside `::part(...)` context).
    if let Some(ty) = try_parse_type_selector(values, pos)? {
        if ctx.after_part_only {
            return Err(SelectorParseError::InvalidSyntax);
        }
        compound.type_selector = Some(ty);
    }

    // 2. Subclass selectors (before any pseudo-element).
    while *pos < values.len() {
        match values[*pos] {
            ComponentValue::Token(Token::Whitespace)
            | ComponentValue::Token(Token::Delim('>' | '+' | '~'))
            | ComponentValue::Token(Token::Column) => break,
            ComponentValue::Token(Token::IdHash(id)) => {
                if ctx.after_part_only {
                    return Err(SelectorParseError::InvalidSyntax);
                }
                *pos += 1;
                compound.subclasses.push(SubclassSelector::Id(id));
            }
            ComponentValue::Token(Token::Delim('.')) => {
                if ctx.after_part_only {
                    return Err(SelectorParseError::InvalidSyntax);
                }
                *pos += 1;
                match values.get(*pos) {
                    Some(ComponentValue::Token(Token::Ident(class_name))) => {
                        *pos += 1;
                        compound
                            .subclasses
                            .push(SubclassSelector::Class(*class_name));
                    }
                    _ => return Err(SelectorParseError::InvalidSyntax),
                }
            }
            ComponentValue::SimpleBlock {
                kind: BlockKind::Square,
                body,
            } => {
                if ctx.after_part_only {
                    return Err(SelectorParseError::InvalidSyntax);
                }
                *pos += 1;
                let attr = parse_attribute_selector(arena.values(body), arena)?;
                compound.subclasses.push(SubclassSelector::Attribute(attr));
            }
            ComponentValue::Token(Token::Colon) => {
                if is_pseudo_element_start(values, *pos, arena) {
                    break;
                }
                *pos += 1;
                let pc = parse_pseudo_class(values, pos, arena, ctx)?;
                if ctx.after_part_only && !is_allowed_after_part(&pc, arena) {
                    return Err(SelectorParseError::InvalidSyntax);
                }
                compound.subclasses.push(SubclassSelector::PseudoClass(pc));
            }
            _ => return Err(SelectorParseError::InvalidSyntax),
        }
    }

    // 3. Optional pseudo-element(s) and permitted trailing pseudo-classes.
    while *pos < values.len() && is_pseudo_element_start(values, *pos, arena) {
        if ctx.forbid_pseudo_elements || ctx.after_part_only {
            return Err(SelectorParseError::InvalidSyntax);
        }
        // Only `::part(...)` (and `::slotted(...)` for generated sub-pseudos) can chain another pseudo-element.
        if let Some(prev) = compound.pseudo_elements.last()
            && !matches!(
                prev.pseudo_element,
                PseudoElement::Part(_) | PseudoElement::Slotted(_)
            )
        {
            return Err(SelectorParseError::InvalidSyntax);
        }

        let pe = parse_pseudo_element(values, pos, arena, ctx)?;
        // Neither `::part(...)` nor `::slotted(...)` may follow another pseudo-element
        // (CSS Shadow Parts §2.1 & CSS Scoping Level 1 §3.2.3).
        if !compound.pseudo_elements.is_empty()
            && matches!(pe, PseudoElement::Part(_) | PseudoElement::Slotted(_))
        {
            return Err(SelectorParseError::InvalidSyntax);
        }
        let pe_kind = classify_pseudo_element(&pe);
        let mut trailing_pcs = Vec::new();

        while *pos < values.len() {
            match values[*pos] {
                ComponentValue::Token(Token::Whitespace)
                | ComponentValue::Token(Token::Delim('>' | '+' | '~'))
                | ComponentValue::Token(Token::Column) => break,
                ComponentValue::Token(Token::Colon) => {
                    if is_pseudo_element_start(values, *pos, arena) {
                        break;
                    }
                    *pos += 1;
                    let sub_ctx = match pe_kind {
                        PseudoElementKind::Part => ParseContext {
                            after_part_only: true,
                            compound_only: true,
                            ..ctx
                        },
                        _ => ctx,
                    };
                    let pc = parse_pseudo_class(values, pos, arena, sub_ctx)?;
                    match pe_kind {
                        PseudoElementKind::Part => {
                            if !is_allowed_after_part(&pc, arena) {
                                return Err(SelectorParseError::InvalidSyntax);
                            }
                        }
                        PseudoElementKind::Slotted => {
                            // No pseudo-classes are permitted after `::slotted(...)`.
                            return Err(SelectorParseError::InvalidSyntax);
                        }
                        PseudoElementKind::Regular => {
                            if !is_allowed_after_regular_pseudo_element(&pc, arena) {
                                return Err(SelectorParseError::InvalidSyntax);
                            }
                        }
                    }
                    trailing_pcs.push(pc);
                }
                _ => return Err(SelectorParseError::InvalidSyntax),
            }
        }

        compound.pseudo_elements.push(PseudoElementSegment {
            pseudo_element: pe,
            pseudo_classes: trailing_pcs,
        });
    }

    if *pos == start_pos {
        return Err(SelectorParseError::InvalidSyntax);
    }

    Ok(compound)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PseudoElementKind {
    Part,
    Slotted,
    Regular,
}

fn classify_pseudo_element(pe: &PseudoElement) -> PseudoElementKind {
    match pe {
        PseudoElement::Part(_) => PseudoElementKind::Part,
        PseudoElement::Slotted(_) => PseudoElementKind::Slotted,
        _ => PseudoElementKind::Regular,
    }
}

fn try_parse_type_selector(
    values: &[ComponentValue],
    pos: &mut usize,
) -> Result<Option<TypeSelector>, SelectorParseError> {
    let p = *pos;
    match (values.get(p), values.get(p + 1), values.get(p + 2)) {
        // `ident|ident` or `ident|*`
        (
            Some(ComponentValue::Token(Token::Ident(ns))),
            Some(ComponentValue::Token(Token::Delim('|'))),
            Some(ComponentValue::Token(Token::Ident(name))),
        ) => {
            *pos += 3;
            Ok(Some(TypeSelector::Type {
                namespace: NamespacePrefix::Named(*ns),
                name: *name,
            }))
        }
        (
            Some(ComponentValue::Token(Token::Ident(ns))),
            Some(ComponentValue::Token(Token::Delim('|'))),
            Some(ComponentValue::Token(Token::Delim('*'))),
        ) => {
            *pos += 3;
            Ok(Some(TypeSelector::Universal {
                namespace: NamespacePrefix::Named(*ns),
            }))
        }
        (
            Some(ComponentValue::Token(Token::Ident(_))),
            Some(ComponentValue::Token(Token::Delim('|'))),
            _,
        ) => Err(SelectorParseError::InvalidSyntax),
        // `*|ident` or `*|**`
        (
            Some(ComponentValue::Token(Token::Delim('*'))),
            Some(ComponentValue::Token(Token::Delim('|'))),
            Some(ComponentValue::Token(Token::Ident(name))),
        ) => {
            *pos += 3;
            Ok(Some(TypeSelector::Type {
                namespace: NamespacePrefix::Any,
                name: *name,
            }))
        }
        (
            Some(ComponentValue::Token(Token::Delim('*'))),
            Some(ComponentValue::Token(Token::Delim('|'))),
            Some(ComponentValue::Token(Token::Delim('*'))),
        ) => {
            *pos += 3;
            Ok(Some(TypeSelector::Universal {
                namespace: NamespacePrefix::Any,
            }))
        }
        (
            Some(ComponentValue::Token(Token::Delim('*'))),
            Some(ComponentValue::Token(Token::Delim('|'))),
            _,
        ) => Err(SelectorParseError::InvalidSyntax),
        // `|ident` or `|*`
        (
            Some(ComponentValue::Token(Token::Delim('|'))),
            Some(ComponentValue::Token(Token::Ident(name))),
            _,
        ) => {
            *pos += 2;
            Ok(Some(TypeSelector::Type {
                namespace: NamespacePrefix::Empty,
                name: *name,
            }))
        }
        (
            Some(ComponentValue::Token(Token::Delim('|'))),
            Some(ComponentValue::Token(Token::Delim('*'))),
            _,
        ) => {
            *pos += 2;
            Ok(Some(TypeSelector::Universal {
                namespace: NamespacePrefix::Empty,
            }))
        }
        (Some(ComponentValue::Token(Token::Delim('|'))), _, _) => {
            Err(SelectorParseError::InvalidSyntax)
        }
        // Simple `ident` or `*`
        (Some(ComponentValue::Token(Token::Ident(name))), _, _) => {
            *pos += 1;
            Ok(Some(TypeSelector::Type {
                namespace: NamespacePrefix::None,
                name: *name,
            }))
        }
        (Some(ComponentValue::Token(Token::Delim('*'))), _, _) => {
            *pos += 1;
            Ok(Some(TypeSelector::Universal {
                namespace: NamespacePrefix::None,
            }))
        }
        _ => Ok(None),
    }
}

fn parse_attribute_selector(
    values: &[ComponentValue],
    arena: &CssArena,
) -> Result<AttributeSelector, SelectorParseError> {
    let trimmed = trim_ws(values);
    if trimmed.is_empty() {
        return Err(SelectorParseError::InvalidSyntax);
    }

    let (mut pos, namespace, name) = match (trimmed.first(), trimmed.get(1), trimmed.get(2)) {
        (
            Some(ComponentValue::Token(Token::Ident(ns))),
            Some(ComponentValue::Token(Token::Delim('|'))),
            Some(ComponentValue::Token(Token::Ident(attr))),
        ) => (3, NamespacePrefix::Named(*ns), *attr),
        (
            Some(ComponentValue::Token(Token::Delim('*'))),
            Some(ComponentValue::Token(Token::Delim('|'))),
            Some(ComponentValue::Token(Token::Ident(attr))),
        ) => (3, NamespacePrefix::Any, *attr),
        (
            Some(ComponentValue::Token(Token::Delim('|'))),
            Some(ComponentValue::Token(Token::Ident(attr))),
            _,
        ) => (2, NamespacePrefix::Empty, *attr),
        (Some(ComponentValue::Token(Token::Ident(attr))), _, _) => {
            (1, NamespacePrefix::None, *attr)
        }
        _ => return Err(SelectorParseError::InvalidSyntax),
    };

    while matches!(
        trimmed.get(pos),
        Some(ComponentValue::Token(Token::Whitespace))
    ) {
        pos += 1;
    }

    if pos >= trimmed.len() {
        return Ok(AttributeSelector {
            namespace,
            name,
            matcher: None,
        });
    }

    let op = match trimmed[pos] {
        ComponentValue::Token(Token::Delim('=')) => AttributeOp::Exact,
        ComponentValue::Token(Token::IncludeMatch) => AttributeOp::Includes,
        ComponentValue::Token(Token::DashMatch) => AttributeOp::DashMatch,
        ComponentValue::Token(Token::PrefixMatch) => AttributeOp::Prefix,
        ComponentValue::Token(Token::SuffixMatch) => AttributeOp::Suffix,
        ComponentValue::Token(Token::SubstringMatch) => AttributeOp::Substring,
        _ => return Err(SelectorParseError::InvalidSyntax),
    };
    pos += 1;

    while matches!(
        trimmed.get(pos),
        Some(ComponentValue::Token(Token::Whitespace))
    ) {
        pos += 1;
    }

    let value = match trimmed.get(pos) {
        Some(ComponentValue::Token(
            Token::Ident(v) | Token::String(v) | Token::UnterminatedString(v),
        )) => {
            pos += 1;
            *v
        }
        _ => return Err(SelectorParseError::InvalidSyntax),
    };

    while matches!(
        trimmed.get(pos),
        Some(ComponentValue::Token(Token::Whitespace))
    ) {
        pos += 1;
    }

    let case_sensitivity = if let Some(ComponentValue::Token(Token::Ident(flag))) = trimmed.get(pos)
    {
        let s = arena.str(*flag);
        if s.eq_ignore_ascii_case("i") {
            pos += 1;
            Some(CaseSensitivity::Insensitive)
        } else if s.eq_ignore_ascii_case("s") {
            pos += 1;
            Some(CaseSensitivity::Sensitive)
        } else {
            return Err(SelectorParseError::InvalidSyntax);
        }
    } else {
        None
    };

    if pos != trimmed.len() {
        return Err(SelectorParseError::InvalidSyntax);
    }

    Ok(AttributeSelector {
        namespace,
        name,
        matcher: Some(AttributeMatcher {
            op,
            value,
            case_sensitivity,
        }),
    })
}

fn is_pseudo_element_start(values: &[ComponentValue], pos: usize, arena: &CssArena) -> bool {
    if values.get(pos) != Some(&ComponentValue::Token(Token::Colon)) {
        return false;
    }
    match values.get(pos + 1) {
        Some(ComponentValue::Token(Token::Colon)) => true,
        Some(ComponentValue::Token(Token::Ident(name))) => {
            is_legacy_single_colon_pseudo_element(arena.str(*name))
        }
        _ => false,
    }
}

fn is_legacy_single_colon_pseudo_element(name: &str) -> bool {
    name.eq_ignore_ascii_case("before")
        || name.eq_ignore_ascii_case("after")
        || name.eq_ignore_ascii_case("first-line")
        || name.eq_ignore_ascii_case("first-letter")
}

fn parse_pseudo_class(
    values: &[ComponentValue],
    pos: &mut usize,
    arena: &mut CssArena,
    ctx: ParseContext,
) -> Result<PseudoClass, SelectorParseError> {
    let Some(&item) = values.get(*pos) else {
        return Err(SelectorParseError::InvalidSyntax);
    };
    *pos += 1;

    match item {
        ComponentValue::Token(Token::Ident(name_id)) => {
            let lower = arena.str(name_id).to_ascii_lowercase();
            if is_known_simple_pseudo_class(&lower) {
                let norm = arena.intern(&lower);
                Ok(PseudoClass::Simple(norm))
            } else {
                Err(SelectorParseError::UnknownPseudo)
            }
        }
        ComponentValue::Function { name, args } => {
            let lower = arena.str(name).to_ascii_lowercase();
            let arg_slice = arena.values(args).to_vec();
            parse_functional_pseudo_class(&lower, &arg_slice, arena, ctx)
        }
        _ => Err(SelectorParseError::InvalidSyntax),
    }
}

fn parse_functional_pseudo_class(
    name: &str,
    args: &[ComponentValue],
    arena: &mut CssArena,
    ctx: ParseContext,
) -> Result<PseudoClass, SelectorParseError> {
    let nested = ctx.nested()?;
    match name {
        "is" | "where" => {
            if contains_bad_any_value_token(args, arena) {
                return Err(SelectorParseError::InvalidSyntax);
            }
            let inner_ctx = ParseContext {
                forbid_pseudo_elements: true,
                ..nested
            };
            let list = parse_forgiving_complex_list(args, arena, inner_ctx);
            if name == "is" {
                Ok(PseudoClass::Is(list))
            } else {
                Ok(PseudoClass::Where(list))
            }
        }
        "not" => {
            let inner_ctx = ParseContext {
                forbid_pseudo_elements: true,
                ..nested
            };
            let list = parse_complex_selector_list(args, arena, inner_ctx)?;
            Ok(PseudoClass::Not(list))
        }
        "has" => {
            if ctx.in_has {
                return Err(SelectorParseError::InvalidSyntax);
            }
            let inner_ctx = ParseContext {
                in_has: true,
                forbid_pseudo_elements: true,
                compound_only: false,
                after_part_only: false,
                ..nested
            };
            let list = parse_relative_list(args, arena, inner_ctx)?;
            Ok(PseudoClass::Has(list))
        }
        "nth-child" | "nth-last-child" => {
            let (an_plus_b, rest) =
                parse_an_plus_b_prefix(args, arena).ok_or(SelectorParseError::InvalidSyntax)?;
            let rest = trim_ws(rest);
            let of = if rest.is_empty() {
                None
            } else {
                match rest.first() {
                    Some(ComponentValue::Token(Token::Ident(of_id)))
                        if arena.str(*of_id).eq_ignore_ascii_case("of") =>
                    {
                        let inner_ctx = ParseContext {
                            forbid_pseudo_elements: true,
                            compound_only: false,
                            after_part_only: false,
                            ..nested
                        };
                        let sel_list = parse_complex_selector_list(&rest[1..], arena, inner_ctx)?;
                        Some(sel_list)
                    }
                    _ => return Err(SelectorParseError::InvalidSyntax),
                }
            };
            if name == "nth-child" {
                Ok(PseudoClass::NthChild { an_plus_b, of })
            } else {
                Ok(PseudoClass::NthLastChild { an_plus_b, of })
            }
        }
        "nth-of-type" | "nth-last-of-type" | "nth-col" | "nth-last-col" => {
            let (an_plus_b, rest) =
                parse_an_plus_b_prefix(args, arena).ok_or(SelectorParseError::InvalidSyntax)?;
            if !trim_ws(rest).is_empty() {
                return Err(SelectorParseError::InvalidSyntax);
            }
            match name {
                "nth-of-type" => Ok(PseudoClass::NthOfType(an_plus_b)),
                "nth-last-of-type" => Ok(PseudoClass::NthLastOfType(an_plus_b)),
                "nth-col" => Ok(PseudoClass::NthCol(an_plus_b)),
                _ => Ok(PseudoClass::NthLastCol(an_plus_b)),
            }
        }
        "lang" => {
            let trimmed = trim_ws(args);
            if trimmed.is_empty() {
                return Err(SelectorParseError::InvalidSyntax);
            }
            let mut ranges = Vec::new();
            for part in split_top_level_commas(trimmed) {
                let p = trim_ws(part);
                if p.len() != 1 {
                    return Err(SelectorParseError::InvalidSyntax);
                }
                match p[0] {
                    ComponentValue::Token(Token::Ident(id) | Token::String(id)) => {
                        ranges.push(id);
                    }
                    _ => return Err(SelectorParseError::InvalidSyntax),
                }
            }
            Ok(PseudoClass::Lang(ranges))
        }
        "dir" => {
            let trimmed = trim_ws(args);
            if trimmed.len() != 1 {
                return Err(SelectorParseError::InvalidSyntax);
            }
            match trimmed[0] {
                ComponentValue::Token(Token::Ident(id)) => Ok(PseudoClass::Dir(id)),
                _ => Err(SelectorParseError::InvalidSyntax),
            }
        }
        "state" => {
            let trimmed = trim_ws(args);
            if trimmed.len() != 1 {
                return Err(SelectorParseError::InvalidSyntax);
            }
            match trimmed[0] {
                ComponentValue::Token(Token::Ident(id)) => Ok(PseudoClass::State(id)),
                _ => Err(SelectorParseError::InvalidSyntax),
            }
        }
        "heading" => {
            let trimmed = trim_ws(args);
            if trimmed.is_empty() {
                return Err(SelectorParseError::InvalidSyntax);
            }
            let mut levels = Vec::new();
            for part in split_top_level_commas(trimmed) {
                let p = trim_ws(part);
                if p.len() != 1 {
                    return Err(SelectorParseError::InvalidSyntax);
                }
                let ComponentValue::Token(Token::Number(num)) = p[0] else {
                    return Err(SelectorParseError::InvalidSyntax);
                };
                let nv = arena.number(num);
                if !nv.is_integer {
                    return Err(SelectorParseError::InvalidSyntax);
                }
                let repr = arena.str(nv.repr);
                let val = repr.parse::<i32>().unwrap_or(if repr.starts_with('-') {
                    i32::MIN
                } else {
                    i32::MAX
                });
                levels.push(val);
            }
            Ok(PseudoClass::Heading(levels))
        }
        "host" | "host-context" => {
            let trimmed = trim_ws(args);
            if trimmed.is_empty() {
                return Err(SelectorParseError::InvalidSyntax);
            }
            let inner_ctx = ParseContext {
                compound_only: true,
                forbid_pseudo_elements: true,
                after_part_only: false,
                ..nested
            };
            let mut p = 0;
            let compound = parse_compound_selector(trimmed, &mut p, arena, inner_ctx)?;
            if p != trimmed.len() {
                return Err(SelectorParseError::InvalidSyntax);
            }
            if name == "host" {
                Ok(PseudoClass::Host(Box::new(compound)))
            } else {
                Ok(PseudoClass::HostContext(Box::new(compound)))
            }
        }
        _ => Err(SelectorParseError::UnknownPseudo),
    }
}

fn parse_pseudo_element(
    values: &[ComponentValue],
    pos: &mut usize,
    arena: &mut CssArena,
    ctx: ParseContext,
) -> Result<PseudoElement, SelectorParseError> {
    if values.get(*pos) != Some(&ComponentValue::Token(Token::Colon)) {
        return Err(SelectorParseError::InvalidSyntax);
    }
    *pos += 1;

    let double_colon = values.get(*pos) == Some(&ComponentValue::Token(Token::Colon));
    if double_colon {
        *pos += 1;
    }

    let Some(&item) = values.get(*pos) else {
        return Err(SelectorParseError::InvalidSyntax);
    };
    *pos += 1;

    match item {
        ComponentValue::Token(Token::Ident(name_id)) => {
            let lower = arena.str(name_id).to_ascii_lowercase();
            if !double_colon && !is_legacy_single_colon_pseudo_element(&lower) {
                return Err(SelectorParseError::UnknownPseudo);
            }
            if lower == "cue" || lower == "cue-region" {
                return Ok(PseudoElement::Cue {
                    is_region: lower == "cue-region",
                    selector: None,
                });
            }
            if is_known_simple_pseudo_element(&lower) {
                let norm = arena.intern(&lower);
                Ok(PseudoElement::Simple(norm))
            } else {
                Err(SelectorParseError::UnknownPseudo)
            }
        }
        ComponentValue::Function { name, args } if double_colon => {
            let lower = arena.str(name).to_ascii_lowercase();
            let arg_slice = arena.values(args).to_vec();
            parse_functional_pseudo_element(&lower, &arg_slice, arena, ctx)
        }
        _ => Err(SelectorParseError::InvalidSyntax),
    }
}

fn parse_functional_pseudo_element(
    name: &str,
    args: &[ComponentValue],
    arena: &mut CssArena,
    ctx: ParseContext,
) -> Result<PseudoElement, SelectorParseError> {
    let nested = ctx.nested()?;
    match name {
        "part" => {
            let trimmed = trim_ws(args);
            if trimmed.is_empty() {
                return Err(SelectorParseError::InvalidSyntax);
            }
            let mut names = Vec::new();
            for &cv in trimmed {
                match cv {
                    ComponentValue::Token(Token::Ident(id)) => {
                        if names.try_reserve(1).is_err() {
                            return Err(SelectorParseError::InvalidSyntax);
                        }
                        names.push(id);
                    }
                    ComponentValue::Token(Token::Whitespace) => {}
                    _ => return Err(SelectorParseError::InvalidSyntax),
                }
            }
            if names.is_empty() {
                return Err(SelectorParseError::InvalidSyntax);
            }
            Ok(PseudoElement::Part(names))
        }
        "slotted" => {
            let trimmed = trim_ws(args);
            if trimmed.is_empty() {
                return Err(SelectorParseError::InvalidSyntax);
            }
            let inner_ctx = ParseContext {
                compound_only: true,
                forbid_pseudo_elements: true,
                after_part_only: false,
                ..nested
            };
            let mut p = 0;
            let compound = parse_compound_selector(trimmed, &mut p, arena, inner_ctx)?;
            if p != trimmed.len() {
                return Err(SelectorParseError::InvalidSyntax);
            }
            Ok(PseudoElement::Slotted(Box::new(compound)))
        }
        "highlight" => {
            let trimmed = trim_ws(args);
            if trimmed.len() != 1 {
                return Err(SelectorParseError::InvalidSyntax);
            }
            match trimmed[0] {
                ComponentValue::Token(Token::Ident(id)) => Ok(PseudoElement::Highlight(id)),
                _ => Err(SelectorParseError::InvalidSyntax),
            }
        }
        "cue" | "cue-region" => {
            let inner_ctx = ParseContext {
                forbid_pseudo_elements: true,
                compound_only: false,
                after_part_only: false,
                ..nested
            };
            let sel = parse_complex_selector(args, arena, inner_ctx)?;
            Ok(PseudoElement::Cue {
                is_region: name == "cue-region",
                selector: Some(Box::new(sel)),
            })
        }
        "view-transition-group"
        | "view-transition-image-pair"
        | "view-transition-old"
        | "view-transition-new" => {
            let trimmed = trim_ws(args);
            if trimmed.len() != 1 {
                return Err(SelectorParseError::InvalidSyntax);
            }
            let target = match trimmed[0] {
                ComponentValue::Token(Token::Ident(id)) => id,
                ComponentValue::Token(Token::Delim('*')) => arena.intern("*"),
                _ => return Err(SelectorParseError::InvalidSyntax),
            };
            let norm = arena.intern(name);
            Ok(PseudoElement::ViewTransition { name: norm, target })
        }
        _ => Err(SelectorParseError::UnknownPseudo),
    }
}

fn is_known_simple_pseudo_class(name: &str) -> bool {
    matches!(
        name,
        "any-link"
            | "link"
            | "visited"
            | "local-link"
            | "target"
            | "target-within"
            | "scope"
            | "hover"
            | "active"
            | "focus"
            | "focus-visible"
            | "focus-within"
            | "enabled"
            | "disabled"
            | "read-only"
            | "read-write"
            | "placeholder-shown"
            | "default"
            | "checked"
            | "indeterminate"
            | "blank"
            | "valid"
            | "invalid"
            | "in-range"
            | "out-of-range"
            | "required"
            | "optional"
            | "user-valid"
            | "user-invalid"
            | "autofill"
            | "open"
            | "popover-open"
            | "root"
            | "empty"
            | "first-child"
            | "last-child"
            | "only-child"
            | "first-of-type"
            | "last-of-type"
            | "only-of-type"
            | "playing"
            | "paused"
            | "seeking"
            | "buffering"
            | "stalled"
            | "muted"
            | "volume-locked"
            | "fullscreen"
            | "picture-in-picture"
            | "modal"
            | "defined"
            | "host"
            | "heading"
            | "current"
            | "past"
            | "future"
            | "active-view-transition"
    )
}

fn is_known_simple_pseudo_element(name: &str) -> bool {
    matches!(
        name,
        "before"
            | "after"
            | "first-line"
            | "first-letter"
            | "selection"
            | "target-text"
            | "spelling-error"
            | "grammar-error"
            | "marker"
            | "placeholder"
            | "backdrop"
            | "file-selector-button"
            | "view-transition"
            | "details-content"
    )
}

/// CSS Shadow Parts §2.1: tree-structural pseudo-classes and `:has()` are disallowed after `::part()`.
fn is_allowed_after_part(pc: &PseudoClass, arena: &CssArena) -> bool {
    match pc {
        PseudoClass::Simple(id) => !matches!(
            arena.str(*id),
            "root"
                | "empty"
                | "first-child"
                | "last-child"
                | "only-child"
                | "first-of-type"
                | "last-of-type"
                | "only-of-type"
                | "host"
                | "scope"
        ),
        PseudoClass::Is(_)
        | PseudoClass::Where(_)
        | PseudoClass::Lang(_)
        | PseudoClass::Dir(_)
        | PseudoClass::State(_) => true,
        PseudoClass::Not(list) => list.iter().all(|c| {
            c.rest.is_empty()
                && c.first.type_selector.is_none()
                && c.first.pseudo_elements.is_empty()
                && c.first.subclasses.iter().all(|s| match s {
                    SubclassSelector::PseudoClass(inner) => is_allowed_after_part(inner, arena),
                    _ => false,
                })
        }),
        PseudoClass::Has(_)
        | PseudoClass::NthChild { .. }
        | PseudoClass::NthLastChild { .. }
        | PseudoClass::NthOfType(_)
        | PseudoClass::NthLastOfType(_)
        | PseudoClass::NthCol(_)
        | PseudoClass::NthLastCol(_)
        | PseudoClass::Heading(_)
        | PseudoClass::Host(_)
        | PseudoClass::HostContext(_) => false,
    }
}

/// Only user-action pseudo-classes are permitted after regular pseudo-elements like `::before`.
fn is_allowed_after_regular_pseudo_element(pc: &PseudoClass, arena: &CssArena) -> bool {
    match pc {
        PseudoClass::Simple(id) => matches!(
            arena.str(*id),
            "hover" | "active" | "focus" | "focus-visible" | "focus-within"
        ),
        _ => false,
    }
}

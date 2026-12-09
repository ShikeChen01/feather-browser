//! CSS Syntax Module Level 3 parser entry points.
//!
//! All trees are stored in a flat [`CssArena`] with compact `Copy` nodes and
//! guarded recursion depth so arbitrarily nested inputs cannot overflow the stack.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use crate::arena::{CssArena, CvRange, StrId};
use crate::encoding::{Encoding, decode_stylesheet_bytes};
use crate::tokenizer::{Token, Tokenizer, preprocess};

/// Maximum nesting depth for simple blocks and functions.
///
/// Beyond this depth, nested constructs are skipped iteratively on a small heap
/// stack so deeply nested malicious inputs never overflow the call stack.
pub const MAX_NESTING_DEPTH: usize = 256;

/// Delimiter kind of a CSS simple block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BlockKind {
    /// `{ ... }`
    Curly,
    /// `[ ... ]`
    Square,
    /// `( ... )`
    Paren,
}

impl BlockKind {
    #[inline]
    const fn closing_token(self) -> Token {
        match self {
            Self::Curly => Token::CloseCurly,
            Self::Square => Token::CloseSquare,
            Self::Paren => Token::CloseParen,
        }
    }
}

/// Compact CSS component value (16 bytes on 64-bit targets, `Copy`, zero per-node heap allocations).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ComponentValue {
    /// Preserved token.
    Token(Token),
    /// Simple `{}` / `[]` / `()` block whose contents live contiguously in the arena.
    SimpleBlock {
        /// Which delimiter opened the block.
        kind: BlockKind,
        /// Arena slice of child component values.
        body: CvRange,
    },
    /// Function `name(...)` whose argument list lives contiguously in the arena.
    Function {
        /// Interned function name.
        name: StrId,
        /// Arena slice of argument component values.
        args: CvRange,
    },
}

/// A CSS at-rule (`@name prelude;` or `@name prelude { block }`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AtRule {
    /// Interned at-keyword name (without `@`).
    pub name: StrId,
    /// Arena slice of prelude component values.
    pub prelude: CvRange,
    /// Optional `{}` block body (`None` for `;`-terminated or EOF-terminated at-rules).
    pub block: Option<CvRange>,
}

/// A CSS qualified rule (`prelude { block }`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QualifiedRule {
    /// Arena slice of prelude component values.
    pub prelude: CvRange,
    /// Arena slice of the `{}` block body.
    pub block: CvRange,
}

/// Either an at-rule or a qualified rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    /// An at-rule.
    At(AtRule),
    /// A qualified rule.
    Qualified(QualifiedRule),
}

/// An item in a parsed rule list or stylesheet (valid rule or recorded invalid-rule error).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleItem {
    /// Successfully parsed rule.
    Rule(Rule),
    /// Syntax error (e.g. EOF encountered before `{` in a qualified rule).
    Invalid,
}

/// A CSS declaration (`name: value [!important]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Declaration {
    /// Interned property/descriptor name.
    pub name: StrId,
    /// Arena slice of value component values (with `!important` stripped if present).
    pub value: CvRange,
    /// `true` if the declaration ended with `!important`.
    pub important: bool,
}

/// An item in a parsed declaration list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeclarationItem {
    /// A valid declaration.
    Declaration(Declaration),
    /// An at-rule appearing inside a declaration list.
    AtRule(AtRule),
    /// A syntax error while parsing a declaration.
    Invalid,
}

/// An item in a parsed block's contents (declarations, at-rules, and nested qualified rules).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockItem {
    /// A valid declaration.
    Declaration(Declaration),
    /// An at-rule.
    AtRule(AtRule),
    /// A nested qualified rule.
    QualifiedRule(QualifiedRule),
    /// A syntax error.
    Invalid,
}

/// Error returned by single-item CSS Syntax Level 3 entry points.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseError {
    /// Input contained only whitespace and/or comments.
    Empty,
    /// Input did not match the requested production.
    Invalid,
    /// Unexpected non-whitespace tokens remained after a valid item.
    ExtraInput,
}

/// Result of a single-item parse paired with its backing [`CssArena`].
#[derive(Debug, Clone)]
pub struct Parsed<T> {
    /// Parsed value or syntax error.
    pub result: Result<T, ParseError>,
    /// Backing arena for interned strings, numbers, and child component values.
    pub arena: CssArena,
}

/// Parsed CSS stylesheet.
#[derive(Debug, Clone)]
pub struct Stylesheet {
    /// Top-level rules and invalid-rule markers.
    pub rules: Vec<RuleItem>,
    /// Backing arena.
    pub arena: CssArena,
}

impl Stylesheet {
    /// Heap bytes held by the stylesheet: its rule list and its arena.
    pub fn heap_bytes(&self) -> usize {
        self.rules.capacity() * std::mem::size_of::<RuleItem>() + self.arena.heap_bytes()
    }
}

/// Parsed CSS stylesheet decoded from raw bytes, including the detected encoding.
#[derive(Debug, Clone)]
pub struct DecodedStylesheet {
    /// Parsed stylesheet.
    pub stylesheet: Stylesheet,
    /// Encoding selected per CSS Syntax Level 3 §3.2.
    pub encoding: Encoding,
}

/// Parsed list of CSS rules.
#[derive(Debug, Clone)]
pub struct RuleList {
    /// Rules and invalid-rule markers.
    pub rules: Vec<RuleItem>,
    /// Backing arena.
    pub arena: CssArena,
}

/// Parsed list of declarations and at-rules.
#[derive(Debug, Clone)]
pub struct DeclarationList {
    /// Declarations, at-rules, and invalid-declaration markers.
    pub items: Vec<DeclarationItem>,
    /// Backing arena.
    pub arena: CssArena,
}

/// Parsed contents of a `{}` block (declarations, at-rules, and qualified rules).
#[derive(Debug, Clone)]
pub struct BlockContents {
    /// Block items and invalid markers.
    pub items: Vec<BlockItem>,
    /// Backing arena.
    pub arena: CssArena,
}

/// Parsed list of component values.
#[derive(Debug, Clone)]
pub struct ComponentValueList {
    /// Arena range of the top-level component values.
    pub values: CvRange,
    /// Backing arena.
    pub arena: CssArena,
}

impl ComponentValueList {
    /// Returns the top-level component values as a slice.
    #[inline]
    pub fn slice(&self) -> &[ComponentValue] {
        self.arena.values(self.values)
    }
}

/// Parsed comma-separated list of component-value lists.
#[derive(Debug, Clone)]
pub struct CommaSeparatedComponentValues {
    /// Arena ranges, one per comma-separated item.
    pub items: Vec<CvRange>,
    /// Backing arena.
    pub arena: CssArena,
}

// ============================================================================
// Public Entry Points (CSS Syntax Module Level 3 §5.3)
// ============================================================================

/// CSS Syntax Level 3 §5.3.3: **Parse a stylesheet** from a string.
pub fn parse_stylesheet(input: &str) -> Stylesheet {
    let mut parser = Parser::new(input);
    let mut rules = parser.consume_list_of_rules(true);
    rules.shrink_to_fit();
    Stylesheet {
        rules,
        arena: parser.finish(),
    }
}

/// CSS Syntax Level 3 §3.2 + §5.3.3: **Parse a stylesheet** from raw bytes with encoding detection.
pub fn parse_stylesheet_bytes(
    bytes: &[u8],
    protocol_encoding: Option<&str>,
    environment_encoding: Option<&str>,
) -> DecodedStylesheet {
    let (decoded, encoding) =
        decode_stylesheet_bytes(bytes, protocol_encoding, environment_encoding);
    let stylesheet = parse_stylesheet(&decoded);
    DecodedStylesheet {
        stylesheet,
        encoding,
    }
}

/// CSS Syntax Level 3 §5.3.4: **Parse a list of rules** (non-top-level; CDO/CDC are not ignored).
pub fn parse_rule_list(input: &str) -> RuleList {
    let mut parser = Parser::new(input);
    let mut rules = parser.consume_list_of_rules(false);
    rules.shrink_to_fit();
    RuleList {
        rules,
        arena: parser.finish(),
    }
}

/// CSS Syntax Level 3 §5.3.5: **Parse a rule**.
pub fn parse_rule(input: &str) -> Parsed<Rule> {
    let mut parser = Parser::new(input);
    parser.skip_whitespace();
    let result = match parser.peek() {
        None => Err(ParseError::Empty),
        Some(Token::AtKeyword(_)) => {
            let rule = Rule::At(parser.consume_at_rule());
            parser.skip_whitespace();
            if parser.peek().is_none() {
                Ok(rule)
            } else {
                Err(ParseError::ExtraInput)
            }
        }
        Some(_) => match parser.consume_qualified_rule() {
            Some(q) => {
                parser.skip_whitespace();
                if parser.peek().is_none() {
                    Ok(Rule::Qualified(q))
                } else {
                    Err(ParseError::ExtraInput)
                }
            }
            None => Err(ParseError::Invalid),
        },
    };
    Parsed {
        result,
        arena: parser.finish(),
    }
}

/// CSS Syntax Level 3 §5.3.6: **Parse a declaration**.
pub fn parse_declaration(input: &str) -> Parsed<Declaration> {
    let mut parser = Parser::new(input);
    parser.skip_whitespace();
    let result = match parser.peek() {
        None => Err(ParseError::Empty),
        Some(Token::Ident(_)) => {
            let mark = parser.scratch.len();
            while parser.peek().is_some() {
                let cv = parser.consume_component_value(0);
                parser.scratch.push(cv);
            }
            let decl = parser.consume_declaration_from_scratch(mark);
            parser.scratch.truncate(mark);
            decl.ok_or(ParseError::Invalid)
        }
        Some(_) => Err(ParseError::Invalid),
    };
    Parsed {
        result,
        arena: parser.finish(),
    }
}

/// CSS Syntax Level 3 §5.3.7: **Parse a list of declarations**.
pub fn parse_declaration_list(input: &str) -> DeclarationList {
    let mut parser = Parser::new(input);
    let mut items = parser.consume_list_of_declarations();
    items.shrink_to_fit();
    DeclarationList {
        items,
        arena: parser.finish(),
    }
}

/// CSS Syntax Level 3: **Parse a block's contents** (declarations, at-rules, and nested qualified rules).
pub fn parse_block_contents(input: &str) -> BlockContents {
    let mut parser = Parser::new(input);
    let mut items = parser.consume_block_contents();
    items.shrink_to_fit();
    BlockContents {
        items,
        arena: parser.finish(),
    }
}

/// CSS Syntax Level 3 §5.3.8: **Parse a component value**.
pub fn parse_component_value(input: &str) -> Parsed<ComponentValue> {
    let mut parser = Parser::new(input);
    parser.skip_whitespace();
    let result = if parser.peek().is_none() {
        Err(ParseError::Empty)
    } else {
        let cv = parser.consume_component_value(0);
        parser.skip_whitespace();
        if parser.peek().is_none() {
            Ok(cv)
        } else {
            Err(ParseError::ExtraInput)
        }
    };
    Parsed {
        result,
        arena: parser.finish(),
    }
}

/// CSS Syntax Level 3 §5.3.9: **Parse a list of component values**.
pub fn parse_component_value_list(input: &str) -> ComponentValueList {
    parse_component_value_list_with_options(input, true)
}

/// Parses a list of component values with configurable `<unicode-range-token>` emission.
pub(crate) fn parse_component_value_list_with_options(
    input: &str,
    unicode_ranges: bool,
) -> ComponentValueList {
    let mut parser = Parser::with_unicode_ranges(input, unicode_ranges);
    let mark = parser.scratch.len();
    while parser.peek().is_some() {
        let cv = parser.consume_component_value(0);
        parser.scratch.push(cv);
    }
    let values = parser.commit_scratch(mark);
    ComponentValueList {
        values,
        arena: parser.finish(),
    }
}

/// CSS Syntax Level 3 §5.3.10: **Parse a comma-separated list of component values**.
pub fn parse_comma_separated_component_values(input: &str) -> CommaSeparatedComponentValues {
    let mut parser = Parser::new(input);
    let mut items = Vec::new();
    loop {
        let mark = parser.scratch.len();
        let mut saw_comma = false;
        while let Some(tok) = parser.peek() {
            if tok == Token::Comma {
                parser.next();
                saw_comma = true;
                break;
            }
            let cv = parser.consume_component_value(0);
            parser.scratch.push(cv);
        }
        let range = parser.commit_scratch(mark);
        items.push(range);
        if !saw_comma {
            break;
        }
    }
    items.shrink_to_fit();
    CommaSeparatedComponentValues {
        items,
        arena: parser.finish(),
    }
}

// ============================================================================
// Internal Parser Implementation
// ============================================================================

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    arena: CssArena,
    scratch: Vec<ComponentValue>,
    /// The ranges committed so far, by the hash of their contents: a list
    /// of component values equal to one already in the arena (the same
    /// `var(--x)` arguments, the same declaration block) shares its range.
    /// Children are committed before their parents, so equal subtrees
    /// share all the way up.
    shared: HashMap<u64, CvRange>,
}

impl Parser {
    fn new(input: &str) -> Self {
        Self::with_unicode_ranges(input, true)
    }

    fn with_unicode_ranges(input: &str, unicode_ranges: bool) -> Self {
        let preprocessed = preprocess(input);
        let mut arena = CssArena::with_capacity_hint(preprocessed.len());
        let mut tokenizer = Tokenizer::with_unicode_ranges(&preprocessed, unicode_ranges);
        let mut tokens = Vec::with_capacity((preprocessed.len() / 4).min(4096));
        while let Some(tok) = tokenizer.next_token(&mut arena) {
            tokens.push(tok);
        }
        Self {
            tokens,
            pos: 0,
            arena,
            scratch: Vec::with_capacity(64),
            shared: HashMap::new(),
        }
    }

    /// The arena, trimmed to what it holds.
    fn finish(self) -> CssArena {
        let mut arena = self.arena;
        arena.shrink_to_fit();
        arena
    }

    #[inline]
    fn peek(&self) -> Option<Token> {
        self.tokens.get(self.pos).copied()
    }

    #[inline]
    fn next(&mut self) -> Option<Token> {
        let tok = self.tokens.get(self.pos).copied()?;
        self.pos += 1;
        Some(tok)
    }

    #[inline]
    fn skip_whitespace(&mut self) {
        while self.peek() == Some(Token::Whitespace) {
            self.pos += 1;
        }
    }

    fn commit_scratch(&mut self, mark: usize) -> CvRange {
        let range = share_values(
            &mut self.arena,
            &mut self.shared,
            self.scratch.get(mark..).unwrap_or(&[]),
        );
        self.scratch.truncate(mark);
        range
    }

    fn consume_list_of_rules(&mut self, top_level: bool) -> Vec<RuleItem> {
        let mut rules = Vec::new();
        while let Some(tok) = self.peek() {
            match tok {
                Token::Whitespace => {
                    self.pos += 1;
                }
                Token::Cdo | Token::Cdc if top_level => {
                    self.pos += 1;
                }
                Token::AtKeyword(_) => {
                    rules.push(RuleItem::Rule(Rule::At(self.consume_at_rule())));
                }
                _ => match self.consume_qualified_rule() {
                    Some(q) => rules.push(RuleItem::Rule(Rule::Qualified(q))),
                    None => rules.push(RuleItem::Invalid),
                },
            }
        }
        rules
    }

    fn consume_at_rule(&mut self) -> AtRule {
        let name = match self.next() {
            Some(Token::AtKeyword(n)) => n,
            _ => StrId::EMPTY,
        };
        let mark = self.scratch.len();
        let mut block = None;

        while let Some(tok) = self.peek() {
            match tok {
                Token::Semicolon => {
                    self.pos += 1;
                    break;
                }
                Token::OpenCurly => {
                    self.pos += 1;
                    block = Some(self.consume_simple_block_body(BlockKind::Curly, 1));
                    break;
                }
                _ => {
                    let cv = self.consume_component_value(0);
                    self.scratch.push(cv);
                }
            }
        }

        let prelude = self.commit_scratch(mark);
        AtRule {
            name,
            prelude,
            block,
        }
    }

    fn consume_qualified_rule(&mut self) -> Option<QualifiedRule> {
        let mark = self.scratch.len();
        while let Some(tok) = self.peek() {
            if tok == Token::OpenCurly {
                self.pos += 1;
                let block = self.consume_simple_block_body(BlockKind::Curly, 1);
                let prelude = self.commit_scratch(mark);
                return Some(QualifiedRule { prelude, block });
            }
            let cv = self.consume_component_value(0);
            self.scratch.push(cv);
        }
        self.scratch.truncate(mark);
        None
    }

    fn consume_list_of_declarations(&mut self) -> Vec<DeclarationItem> {
        let mut items = Vec::new();
        while let Some(tok) = self.peek() {
            match tok {
                Token::Whitespace | Token::Semicolon => {
                    self.pos += 1;
                }
                Token::AtKeyword(_) => {
                    items.push(DeclarationItem::AtRule(self.consume_at_rule()));
                }
                Token::Ident(_) => {
                    let mark = self.scratch.len();
                    let Some(first) = self.next() else {
                        break;
                    };
                    self.scratch.push(ComponentValue::Token(first));
                    while let Some(t) = self.peek() {
                        if t == Token::Semicolon {
                            break;
                        }
                        let cv = self.consume_component_value(0);
                        self.scratch.push(cv);
                    }
                    match self.consume_declaration_from_scratch(mark) {
                        Some(decl) => items.push(DeclarationItem::Declaration(decl)),
                        None => items.push(DeclarationItem::Invalid),
                    }
                    self.scratch.truncate(mark);
                }
                _ => {
                    items.push(DeclarationItem::Invalid);
                    while let Some(t) = self.peek() {
                        if t == Token::Semicolon {
                            break;
                        }
                        let _ = self.consume_component_value(0);
                    }
                }
            }
        }
        items
    }

    fn consume_block_contents(&mut self) -> Vec<BlockItem> {
        let mut items = Vec::new();
        while let Some(tok) = self.peek() {
            match tok {
                Token::Whitespace | Token::Semicolon => {
                    self.pos += 1;
                }
                Token::AtKeyword(_) => {
                    items.push(BlockItem::AtRule(self.consume_at_rule()));
                }
                _ => {
                    // Custom property declarations (`--name: ...`) may contain `{}` blocks
                    // inside their values without becoming nested qualified rules.
                    let is_custom_prop = self.starts_custom_property_declaration();
                    let mark = self.scratch.len();
                    let mut saw_curly = false;

                    while let Some(t) = self.peek() {
                        if t == Token::Semicolon {
                            break;
                        }
                        if t == Token::OpenCurly && !is_custom_prop {
                            saw_curly = true;
                            break;
                        }
                        let cv = self.consume_component_value(0);
                        self.scratch.push(cv);
                    }

                    if saw_curly {
                        self.pos += 1; // consume '{'
                        let block = self.consume_simple_block_body(BlockKind::Curly, 1);
                        let prelude = self.commit_scratch(mark);
                        items.push(BlockItem::QualifiedRule(QualifiedRule { prelude, block }));
                    } else {
                        match self.consume_declaration_from_scratch(mark) {
                            Some(decl) => items.push(BlockItem::Declaration(decl)),
                            None => items.push(BlockItem::Invalid),
                        }
                        self.scratch.truncate(mark);
                    }
                }
            }
        }
        items
    }

    fn starts_custom_property_declaration(&self) -> bool {
        let Some(Token::Ident(name)) = self.peek() else {
            return false;
        };
        if !self.arena.str(name).starts_with("--") {
            return false;
        }
        let mut idx = self.pos + 1;
        while self.tokens.get(idx) == Some(&Token::Whitespace) {
            idx += 1;
        }
        self.tokens.get(idx) == Some(&Token::Colon)
    }

    /// Consumes a declaration from `self.scratch[mark..]`.
    fn consume_declaration_from_scratch(&mut self, mark: usize) -> Option<Declaration> {
        let slice = &self.scratch[mark..];
        let Some(&ComponentValue::Token(Token::Ident(name))) = slice.first() else {
            return None;
        };
        let mut idx = 1;
        while matches!(
            slice.get(idx),
            Some(ComponentValue::Token(Token::Whitespace))
        ) {
            idx += 1;
        }
        if slice.get(idx) != Some(&ComponentValue::Token(Token::Colon)) {
            return None;
        }
        idx += 1;

        let val_slice = &slice[idx..];
        let (val_end, important) = strip_important(val_slice, &self.arena);
        let value = share_values(&mut self.arena, &mut self.shared, &val_slice[..val_end]);
        Some(Declaration {
            name,
            value,
            important,
        })
    }

    fn consume_component_value(&mut self, depth: usize) -> ComponentValue {
        let Some(tok) = self.next() else {
            return ComponentValue::Token(Token::Whitespace);
        };
        match tok {
            Token::OpenCurly => {
                let body = self.consume_simple_block_body(BlockKind::Curly, depth + 1);
                ComponentValue::SimpleBlock {
                    kind: BlockKind::Curly,
                    body,
                }
            }
            Token::OpenSquare => {
                let body = self.consume_simple_block_body(BlockKind::Square, depth + 1);
                ComponentValue::SimpleBlock {
                    kind: BlockKind::Square,
                    body,
                }
            }
            Token::OpenParen => {
                let body = self.consume_simple_block_body(BlockKind::Paren, depth + 1);
                ComponentValue::SimpleBlock {
                    kind: BlockKind::Paren,
                    body,
                }
            }
            Token::Function(name) => {
                let args = self.consume_function_body(depth + 1);
                ComponentValue::Function { name, args }
            }
            other => ComponentValue::Token(other),
        }
    }

    fn consume_simple_block_body(&mut self, kind: BlockKind, depth: usize) -> CvRange {
        if depth > MAX_NESTING_DEPTH {
            self.skip_balanced_iteratively(kind.closing_token());
            return CvRange::EMPTY;
        }
        let closing = kind.closing_token();
        let mark = self.scratch.len();
        while let Some(tok) = self.peek() {
            if tok == closing {
                self.pos += 1;
                break;
            }
            let cv = self.consume_component_value(depth);
            self.scratch.push(cv);
        }
        self.commit_scratch(mark)
    }

    fn consume_function_body(&mut self, depth: usize) -> CvRange {
        if depth > MAX_NESTING_DEPTH {
            self.skip_balanced_iteratively(Token::CloseParen);
            return CvRange::EMPTY;
        }
        let mark = self.scratch.len();
        while let Some(tok) = self.peek() {
            if tok == Token::CloseParen {
                self.pos += 1;
                break;
            }
            let cv = self.consume_component_value(depth);
            self.scratch.push(cv);
        }
        self.commit_scratch(mark)
    }

    /// Iterative fallback once `MAX_NESTING_DEPTH` is exceeded: consumes balanced
    /// tokens on a heap stack so deeply nested inputs never overflow the call stack.
    fn skip_balanced_iteratively(&mut self, initial_closing: Token) {
        let mut stack = vec![initial_closing];
        while let Some(tok) = self.next() {
            if stack.last() == Some(&tok) {
                stack.pop();
                if stack.is_empty() {
                    return;
                }
            } else {
                match tok {
                    Token::OpenCurly => stack.push(Token::CloseCurly),
                    Token::OpenSquare => stack.push(Token::CloseSquare),
                    Token::OpenParen | Token::Function(_) => stack.push(Token::CloseParen),
                    _ => {}
                }
            }
        }
    }
}

/// Stores `values` in the arena, or returns the range of an equal list
/// already stored (see [`Parser::shared`]).
fn share_values(
    arena: &mut CssArena,
    shared: &mut HashMap<u64, CvRange>,
    values: &[ComponentValue],
) -> CvRange {
    if values.is_empty() {
        return CvRange::EMPTY;
    }
    let mut hasher = FxHasher(0);
    values.hash(&mut hasher);
    let hash = hasher.finish();
    if let Some(&range) = shared.get(&hash)
        && arena.values(range) == values
    {
        return range;
    }
    let range = arena.push_values(values);
    if !range.is_empty() {
        shared.insert(hash, range);
    }
    range
}

/// The multiply-rotate hash of rustc's `FxHasher`: fast on the small
/// integers component values are made of.
struct FxHasher(u64);

impl Hasher for FxHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_u64(u64::from(byte));
        }
    }

    #[inline]
    fn write_u8(&mut self, value: u8) {
        self.write_u64(u64::from(value));
    }

    #[inline]
    fn write_u32(&mut self, value: u32) {
        self.write_u64(u64::from(value));
    }

    #[inline]
    fn write_u64(&mut self, value: u64) {
        self.0 = (self.0.rotate_left(5) ^ value).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }

    #[inline]
    fn write_usize(&mut self, value: usize) {
        self.write_u64(value as u64);
    }

    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
}

/// Checks if the last two non-whitespace component values are `!` and `important`
/// (ASCII case-insensitive). Returns `(new_len, is_important)`.
fn strip_important(values: &[ComponentValue], arena: &CssArena) -> (usize, bool) {
    let mut i = values.len();
    while i > 0 && values[i - 1] == ComponentValue::Token(Token::Whitespace) {
        i -= 1;
    }
    if i == 0 {
        return (values.len(), false);
    }
    let last_idx = i - 1;
    let is_important_ident = matches!(
        values[last_idx],
        ComponentValue::Token(Token::Ident(id))
            if arena.str(id).eq_ignore_ascii_case("important")
    );
    if !is_important_ident {
        return (values.len(), false);
    }

    let mut j = last_idx;
    while j > 0 && values[j - 1] == ComponentValue::Token(Token::Whitespace) {
        j -= 1;
    }
    if j == 0 {
        return (values.len(), false);
    }
    let bang_idx = j - 1;
    if values[bang_idx] == ComponentValue::Token(Token::Delim('!')) {
        (bang_idx, true)
    } else {
        (values.len(), false)
    }
}

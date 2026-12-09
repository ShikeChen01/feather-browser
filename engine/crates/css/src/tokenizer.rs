//! CSS Syntax Module Level 3 input preprocessing and tokenizer.

use std::borrow::Cow;
use std::collections::HashMap;

use crate::arena::{CssArena, NumId, NumericValue, StrId};

/// Compact CSS token (12 bytes on 64-bit targets, `Copy`, zero per-token heap allocations).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Token {
    /// `<ident-token>`
    Ident(StrId),
    /// `<function-token>` (name without trailing `(`)
    Function(StrId),
    /// `<at-keyword-token>` (name without leading `@`)
    AtKeyword(StrId),
    /// `<hash-token>` with `unrestricted` type flag
    Hash(StrId),
    /// `<hash-token>` with `id` type flag
    IdHash(StrId),
    /// `<string-token>` terminated by its closing quote
    String(StrId),
    /// `<string-token>` terminated by EOF (CSS Syntax 3 parse error `eof-in-string`)
    UnterminatedString(StrId),
    /// `<bad-string-token>`
    BadString,
    /// `<url-token>` terminated by `)`
    Url(StrId),
    /// `<url-token>` terminated by EOF (CSS Syntax 3 parse error `eof-in-url`)
    UnterminatedUrl(StrId),
    /// `<bad-url-token>`
    BadUrl,
    /// `<delim-token>`
    Delim(char),
    /// `<number-token>`
    Number(NumId),
    /// `<percentage-token>`
    Percentage(NumId),
    /// `<dimension-token>`
    Dimension {
        /// Numeric value, representation, and integer/number flag.
        num: NumId,
        /// Unescaped dimension unit identifier.
        unit: StrId,
    },
    /// `<unicode-range-token>` (CSS Syntax Level 3 2021 CRD)
    UnicodeRange {
        /// Range start code point (inclusive).
        start: u32,
        /// Range end code point (inclusive).
        end: u32,
    },
    /// `<include-match-token>` (`~=`)
    IncludeMatch,
    /// `<dash-match-token>` (`|=`)
    DashMatch,
    /// `<prefix-match-token>` (`^=`)
    PrefixMatch,
    /// `<suffix-match-token>` (`$=`)
    SuffixMatch,
    /// `<substring-match-token>` (`*=`)
    SubstringMatch,
    /// `<column-token>` (`||`)
    Column,
    /// `<whitespace-token>`
    Whitespace,
    /// `<CDO-token>` (`<!--`)
    Cdo,
    /// `<CDC-token>` (`-->`)
    Cdc,
    /// `<colon-token>` (`:`)
    Colon,
    /// `<semicolon-token>` (`;`)
    Semicolon,
    /// `<comma-token>` (`,`)
    Comma,
    /// `<[-token>`
    OpenSquare,
    /// `<]-token>`
    CloseSquare,
    /// `<(-token>`
    OpenParen,
    /// `<)-token>`
    CloseParen,
    /// `<{-token>`
    OpenCurly,
    /// `<}-token>`
    CloseCurly,
}

/// Owned stream of tokens paired with the [`CssArena`] storing their interned strings and numbers.
#[derive(Debug, Clone)]
pub struct TokenStream {
    /// Tokens produced from the input.
    pub tokens: Vec<Token>,
    /// Arena storing interned strings and numeric payloads referenced by `tokens`.
    pub arena: CssArena,
}

/// CSS Syntax Level 3 §3.3 input stream preprocessing.
///
/// Replaces `\r\n`, `\r`, and `\u{000C}` (form feed) with `\n`, and replaces
/// `\u{0000}` (NUL) with `\u{FFFD}` (REPLACEMENT CHARACTER). Borrows without
/// allocating when no replacement is needed.
pub fn preprocess(input: &str) -> Cow<'_, str> {
    if !input.bytes().any(|b| matches!(b, b'\r' | 0x0C | 0x00)) {
        return Cow::Borrowed(input);
    }

    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push('\n');
            }
            '\u{000C}' => out.push('\n'),
            '\u{0000}' => out.push('\u{FFFD}'),
            other => out.push(other),
        }
    }
    Cow::Owned(out)
}

/// Tokenizes CSS input according to CSS Syntax Module Level 3 (with `<unicode-range-token>` enabled).
pub fn tokenize(input: &str) -> TokenStream {
    tokenize_with_options(input, true)
}

/// Tokenizes CSS input with explicit control over `<unicode-range-token>` emission.
pub fn tokenize_with_options(input: &str, unicode_ranges: bool) -> TokenStream {
    let preprocessed = preprocess(input);
    let mut arena = CssArena::with_capacity_hint(preprocessed.len());
    let mut tokenizer = Tokenizer::with_unicode_ranges(&preprocessed, unicode_ranges);
    let mut tokens = Vec::with_capacity((preprocessed.len() / 4).min(4096));
    while let Some(tok) = tokenizer.next_token(&mut arena) {
        tokens.push(tok);
    }
    tokens.shrink_to_fit();
    arena.shrink_to_fit();
    TokenStream { tokens, arena }
}

/// Streaming CSS Syntax Module Level 3 tokenizer over already-preprocessed text.
pub struct Tokenizer<'a> {
    input: &'a str,
    pos: usize,
    unicode_ranges: bool,
    scratch: String,
    /// The number already made for each numeric representation (keyed by
    /// the interned representation): the value and the integer flag are a
    /// function of the representation, so equal numbers share one payload.
    numbers: HashMap<u32, NumId>,
}

impl<'a> Tokenizer<'a> {
    /// Creates a tokenizer over preprocessed CSS text with `<unicode-range-token>` enabled.
    pub fn new(preprocessed: &'a str) -> Self {
        Self::with_unicode_ranges(preprocessed, true)
    }

    /// Creates a tokenizer over preprocessed CSS text with configurable `<unicode-range-token>`.
    pub fn with_unicode_ranges(preprocessed: &'a str, unicode_ranges: bool) -> Self {
        Self {
            input: preprocessed,
            pos: 0,
            unicode_ranges,
            scratch: String::new(),
            numbers: HashMap::new(),
        }
    }

    /// Consumes and returns the next CSS [`Token`], or `None` at EOF.
    pub fn next_token(&mut self, arena: &mut CssArena) -> Option<Token> {
        self.consume_comments();
        let ch = self.next_char()?;

        match ch {
            ' ' | '\t' | '\n' => {
                while matches!(self.peek_char(), Some(' ' | '\t' | '\n')) {
                    self.next_char();
                }
                Some(Token::Whitespace)
            }
            '"' | '\'' => Some(self.consume_string(ch, arena)),
            '#' => {
                if self.peek_char().is_some_and(is_ident_code_point)
                    || self.next_two_are_valid_escape()
                {
                    let is_id = self.next_three_start_ident();
                    let name = self.consume_ident_sequence(arena);
                    if is_id {
                        Some(Token::IdHash(name))
                    } else {
                        Some(Token::Hash(name))
                    }
                } else {
                    Some(Token::Delim('#'))
                }
            }
            '$' => {
                if self.peek_char() == Some('=') {
                    self.next_char();
                    Some(Token::SuffixMatch)
                } else {
                    Some(Token::Delim('$'))
                }
            }
            '(' => Some(Token::OpenParen),
            ')' => Some(Token::CloseParen),
            '*' => {
                if self.peek_char() == Some('=') {
                    self.next_char();
                    Some(Token::SubstringMatch)
                } else {
                    Some(Token::Delim('*'))
                }
            }
            '+' => {
                if self.starts_number_after('+') {
                    self.pos -= 1;
                    Some(self.consume_numeric(arena))
                } else {
                    Some(Token::Delim('+'))
                }
            }
            ',' => Some(Token::Comma),
            '-' => {
                if self.starts_number_after('-') {
                    self.pos -= 1;
                    Some(self.consume_numeric(arena))
                } else if self.rest().starts_with("->") {
                    self.pos += 2;
                    Some(Token::Cdc)
                } else if self.starts_ident_after('-') {
                    self.pos -= 1;
                    Some(self.consume_ident_like(arena))
                } else {
                    Some(Token::Delim('-'))
                }
            }
            '.' => {
                if self.starts_number_after('.') {
                    self.pos -= 1;
                    Some(self.consume_numeric(arena))
                } else {
                    Some(Token::Delim('.'))
                }
            }
            ':' => Some(Token::Colon),
            ';' => Some(Token::Semicolon),
            '<' => {
                if self.rest().starts_with("!--") {
                    self.pos += 3;
                    Some(Token::Cdo)
                } else {
                    Some(Token::Delim('<'))
                }
            }
            '@' => {
                if self.next_three_start_ident() {
                    let name = self.consume_ident_sequence(arena);
                    Some(Token::AtKeyword(name))
                } else {
                    Some(Token::Delim('@'))
                }
            }
            '[' => Some(Token::OpenSquare),
            '\\' => {
                if self.peek_char() != Some('\n') {
                    self.pos -= 1;
                    Some(self.consume_ident_like(arena))
                } else {
                    Some(Token::Delim('\\'))
                }
            }
            ']' => Some(Token::CloseSquare),
            '^' => {
                if self.peek_char() == Some('=') {
                    self.next_char();
                    Some(Token::PrefixMatch)
                } else {
                    Some(Token::Delim('^'))
                }
            }
            '{' => Some(Token::OpenCurly),
            '}' => Some(Token::CloseCurly),
            '|' => {
                if self.peek_char() == Some('=') {
                    self.next_char();
                    Some(Token::DashMatch)
                } else if self.peek_char() == Some('|') {
                    self.next_char();
                    Some(Token::Column)
                } else {
                    Some(Token::Delim('|'))
                }
            }
            '~' => {
                if self.peek_char() == Some('=') {
                    self.next_char();
                    Some(Token::IncludeMatch)
                } else {
                    Some(Token::Delim('~'))
                }
            }
            '0'..='9' => {
                self.pos -= 1;
                Some(self.consume_numeric(arena))
            }
            'u' | 'U' if self.unicode_ranges && self.starts_unicode_range_after_u() => {
                // Consume '+'
                self.pos += 1;
                Some(self.consume_unicode_range())
            }
            c if is_ident_start_code_point(c) => {
                self.pos -= c.len_utf8();
                Some(self.consume_ident_like(arena))
            }
            other => Some(Token::Delim(other)),
        }
    }

    #[inline]
    fn rest(&self) -> &'a str {
        &self.input[self.pos..]
    }

    #[inline]
    fn peek_char(&self) -> Option<char> {
        self.rest().chars().next()
    }

    #[inline]
    fn peek_nth_char(&self, n: usize) -> Option<char> {
        self.rest().chars().nth(n)
    }

    #[inline]
    fn next_char(&mut self) -> Option<char> {
        let ch = self.rest().chars().next()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    fn consume_comments(&mut self) {
        while self.rest().starts_with("/*") {
            self.pos += 2;
            if let Some(end) = self.rest().find("*/") {
                self.pos += end + 2;
            } else {
                // Unclosed comment reaches EOF (parse error, consumed cleanly).
                self.pos = self.input.len();
                break;
            }
        }
    }

    #[inline]
    fn next_two_are_valid_escape(&self) -> bool {
        let mut chars = self.rest().chars();
        chars.next() == Some('\\') && chars.next() != Some('\n')
    }

    fn starts_ident_after(&self, first: char) -> bool {
        let mut chars = self.rest().chars();
        let second = chars.next();
        let third = chars.next();
        would_start_ident(Some(first), second, third)
    }

    fn next_three_start_ident(&self) -> bool {
        let mut chars = self.rest().chars();
        would_start_ident(chars.next(), chars.next(), chars.next())
    }

    fn starts_number_after(&self, first: char) -> bool {
        let mut chars = self.rest().chars();
        match first {
            '+' | '-' => match chars.next() {
                Some('0'..='9') => true,
                Some('.') => matches!(chars.next(), Some('0'..='9')),
                _ => false,
            },
            '.' => matches!(chars.next(), Some('0'..='9')),
            '0'..='9' => true,
            _ => false,
        }
    }

    fn starts_unicode_range_after_u(&self) -> bool {
        let bytes = self.rest().as_bytes();
        bytes.first() == Some(&b'+')
            && bytes
                .get(1)
                .is_some_and(|&b| b.is_ascii_hexdigit() || b == b'?')
    }

    fn consume_escaped_code_point(&mut self) -> char {
        let Some(ch) = self.next_char() else {
            return '\u{FFFD}';
        };
        if let Some(first_digit) = ch.to_digit(16) {
            let mut value = first_digit;
            for _ in 0..5 {
                if let Some(next) = self.peek_char()
                    && let Some(d) = next.to_digit(16)
                {
                    self.next_char();
                    value = (value << 4) | d;
                } else {
                    break;
                }
            }
            if matches!(self.peek_char(), Some(' ' | '\t' | '\n')) {
                self.next_char();
            }
            if value == 0 || (0xD800..=0xDFFF).contains(&value) || value > 0x10_FFFF {
                '\u{FFFD}'
            } else {
                char::from_u32(value).unwrap_or('\u{FFFD}')
            }
        } else {
            ch
        }
    }

    fn consume_string(&mut self, ending: char, arena: &mut CssArena) -> Token {
        self.scratch.clear();
        let fast_start = self.pos;
        let mut used_scratch = false;

        while let Some(ch) = self.next_char() {
            if ch == ending {
                let id = if used_scratch {
                    arena.intern(&self.scratch)
                } else {
                    let end = self.pos - ch.len_utf8();
                    arena.intern(&self.input[fast_start..end])
                };
                return Token::String(id);
            }
            match ch {
                '\n' => {
                    // Reconsume the newline.
                    self.pos -= 1;
                    return Token::BadString;
                }
                '\\' => {
                    if !used_scratch {
                        let end = self.pos - 1;
                        self.scratch.push_str(&self.input[fast_start..end]);
                        used_scratch = true;
                    }
                    match self.peek_char() {
                        None => {
                            // EOF after backslash in string: do nothing (do not emit U+FFFD).
                        }
                        Some('\n') => {
                            // Escaped newline is ignored (line continuation).
                            self.next_char();
                        }
                        Some(_) => {
                            let esc = self.consume_escaped_code_point();
                            self.scratch.push(esc);
                        }
                    }
                }
                other => {
                    if used_scratch {
                        self.scratch.push(other);
                    }
                }
            }
        }

        // EOF inside string.
        let id = if used_scratch {
            arena.intern(&self.scratch)
        } else {
            arena.intern(&self.input[fast_start..self.pos])
        };
        Token::UnterminatedString(id)
    }

    fn consume_ident_sequence(&mut self, arena: &mut CssArena) -> StrId {
        self.scratch.clear();
        let fast_start = self.pos;
        let mut used_scratch = false;

        while let Some(ch) = self.peek_char() {
            if is_ident_code_point(ch) {
                self.next_char();
                if used_scratch {
                    self.scratch.push(ch);
                }
            } else if ch == '\\' && self.peek_nth_char(1) != Some('\n') {
                if !used_scratch {
                    self.scratch.push_str(&self.input[fast_start..self.pos]);
                    used_scratch = true;
                }
                self.next_char(); // consume '\\'
                let esc = self.consume_escaped_code_point();
                self.scratch.push(esc);
            } else {
                break;
            }
        }

        if used_scratch {
            arena.intern(&self.scratch)
        } else {
            arena.intern(&self.input[fast_start..self.pos])
        }
    }

    fn consume_ident_like(&mut self, arena: &mut CssArena) -> Token {
        let name = self.consume_ident_sequence(arena);
        if self.peek_char() == Some('(') {
            self.next_char();
            if arena.str(name).eq_ignore_ascii_case("url") {
                // Peek past whitespace to see whether a string follows.
                let mut probe = self.rest().chars();
                let first_non_ws = probe.find(|c| !matches!(c, ' ' | '\t' | '\n'));
                if matches!(first_non_ws, Some('"' | '\'')) {
                    return Token::Function(name);
                }
                return self.consume_url(arena);
            }
            return Token::Function(name);
        }
        Token::Ident(name)
    }

    fn consume_url(&mut self, arena: &mut CssArena) -> Token {
        self.scratch.clear();
        while matches!(self.peek_char(), Some(' ' | '\t' | '\n')) {
            self.next_char();
        }

        while let Some(ch) = self.next_char() {
            match ch {
                ')' => {
                    let id = arena.intern(&self.scratch);
                    return Token::Url(id);
                }
                ' ' | '\t' | '\n' => {
                    while matches!(self.peek_char(), Some(' ' | '\t' | '\n')) {
                        self.next_char();
                    }
                    match self.peek_char() {
                        Some(')') => {
                            self.next_char();
                            let id = arena.intern(&self.scratch);
                            return Token::Url(id);
                        }
                        None => {
                            let id = arena.intern(&self.scratch);
                            return Token::UnterminatedUrl(id);
                        }
                        Some(_) => {
                            self.consume_bad_url_remnants();
                            return Token::BadUrl;
                        }
                    }
                }
                '"' | '\'' | '(' => {
                    self.consume_bad_url_remnants();
                    return Token::BadUrl;
                }
                c if is_non_printable(c) => {
                    self.consume_bad_url_remnants();
                    return Token::BadUrl;
                }
                '\\' => {
                    if self.peek_char() != Some('\n') {
                        let esc = self.consume_escaped_code_point();
                        self.scratch.push(esc);
                    } else {
                        self.consume_bad_url_remnants();
                        return Token::BadUrl;
                    }
                }
                other => self.scratch.push(other),
            }
        }

        let id = arena.intern(&self.scratch);
        Token::UnterminatedUrl(id)
    }

    fn consume_bad_url_remnants(&mut self) {
        while let Some(ch) = self.next_char() {
            if ch == ')' {
                return;
            }
            if ch == '\\' && self.peek_char() != Some('\n') {
                let _ = self.consume_escaped_code_point();
            }
        }
    }

    fn consume_numeric(&mut self, arena: &mut CssArena) -> Token {
        let num = self.consume_number(arena);
        if self.next_three_start_ident() {
            let unit = self.consume_ident_sequence(arena);
            Token::Dimension { num, unit }
        } else if self.peek_char() == Some('%') {
            self.next_char();
            Token::Percentage(num)
        } else {
            Token::Number(num)
        }
    }

    fn consume_number(&mut self, arena: &mut CssArena) -> NumId {
        let start = self.pos;
        let mut is_integer = true;

        if matches!(self.peek_char(), Some('+' | '-')) {
            self.next_char();
        }
        while matches!(self.peek_char(), Some('0'..='9')) {
            self.next_char();
        }
        if self.peek_char() == Some('.') && matches!(self.peek_nth_char(1), Some('0'..='9')) {
            is_integer = false;
            self.next_char();
            while matches!(self.peek_char(), Some('0'..='9')) {
                self.next_char();
            }
        }
        if matches!(self.peek_char(), Some('e' | 'E')) {
            let exp_valid = match self.peek_nth_char(1) {
                Some('0'..='9') => true,
                Some('+' | '-') => matches!(self.peek_nth_char(2), Some('0'..='9')),
                _ => false,
            };
            if exp_valid {
                is_integer = false;
                self.next_char(); // 'e' | 'E'
                if matches!(self.peek_char(), Some('+' | '-')) {
                    self.next_char();
                }
                while matches!(self.peek_char(), Some('0'..='9')) {
                    self.next_char();
                }
            }
        }

        let repr_str = &self.input[start..self.pos];
        let repr = arena.intern(repr_str);
        if repr != StrId::EMPTY
            && let Some(&id) = self.numbers.get(&repr.index())
            && (id.index() as usize) < arena.number_count()
            && arena.number(id).repr == repr
        {
            return id;
        }
        let value = repr_str.parse::<f64>().unwrap_or(0.0);
        let value = if value == 0.0 { 0.0 } else { value };
        let id = arena.push_number(NumericValue {
            value,
            repr,
            is_integer,
        });
        self.numbers.insert(repr.index(), id);
        id
    }

    fn consume_unicode_range(&mut self) -> Token {
        let mut start_val: u32 = 0;
        let mut count = 0u32;
        while count < 6 {
            if let Some(ch) = self.peek_char()
                && let Some(d) = ch.to_digit(16)
            {
                self.next_char();
                start_val = (start_val << 4) | d;
                count += 1;
            } else {
                break;
            }
        }

        let mut wildcards = 0u32;
        while count < 6 && self.peek_char() == Some('?') {
            self.next_char();
            wildcards += 1;
            count += 1;
        }

        if wildcards > 0 {
            let shift = wildcards * 4;
            let start = start_val << shift;
            let end = start | ((1u32 << shift) - 1);
            return Token::UnicodeRange { start, end };
        }

        let start = start_val;
        if self.peek_char() == Some('-')
            && self.peek_nth_char(1).is_some_and(|c| c.is_ascii_hexdigit())
        {
            self.next_char(); // consume '-'
            let mut end: u32 = 0;
            for _ in 0..6 {
                if let Some(ch) = self.peek_char()
                    && let Some(d) = ch.to_digit(16)
                {
                    self.next_char();
                    end = (end << 4) | d;
                } else {
                    break;
                }
            }
            Token::UnicodeRange { start, end }
        } else {
            Token::UnicodeRange { start, end: start }
        }
    }
}

#[inline]
pub(crate) fn is_ident_start_code_point(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_' || (c as u32) >= 0x80
}

#[inline]
pub(crate) fn is_ident_code_point(c: char) -> bool {
    is_ident_start_code_point(c) || c.is_ascii_digit() || c == '-'
}

#[inline]
fn is_non_printable(c: char) -> bool {
    let cp = c as u32;
    cp <= 0x08 || cp == 0x0B || (0x0E..=0x1F).contains(&cp) || cp == 0x7F
}

#[inline]
fn would_start_ident(c1: Option<char>, c2: Option<char>, c3: Option<char>) -> bool {
    match c1 {
        Some('-') => {
            c2.is_some_and(is_ident_start_code_point)
                || c2 == Some('-')
                || (c2 == Some('\\') && c3 != Some('\n'))
        }
        Some(c) if is_ident_start_code_point(c) => true,
        Some('\\') => c2 != Some('\n'),
        _ => false,
    }
}

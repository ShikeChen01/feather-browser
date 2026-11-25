//! Lexical grammar (ECMA-262 clause 12, plus Annex B.1 comments and literals).
//!
//! The lexer is pulled by the parser one token at a time. Two decisions depend
//! on syntactic context and are therefore made by the parser, which asks for a
//! rescan of the current token:
//!
//! * `/` and `/=` are scanned as punctuators; where an expression may start
//!   the parser calls [`Lexer::rescan_regex`].
//! * `}` is scanned as a punctuator; when it closes a template substitution
//!   the parser calls [`Lexer::rescan_template_continue`].
//!
//! Strictness is also the parser's business: legacy octal forms are accepted
//! here and flagged on the token.

use crate::atom::{Atom, Interner, KEYWORD_COUNT, push_code_point};
use crate::regexp;
use crate::token::{
    KEYWORD_KINDS, TF_ESCAPED, TF_LEGACY_OCTAL, TF_NEWLINE_BEFORE, Token, TokenKind,
};
use unicode_id_start::{is_id_continue_unicode, is_id_start_unicode};

/// A lexical error: byte span and message.
#[derive(Clone, Debug)]
pub(crate) struct LexError {
    pub start: u32,
    pub end: u32,
    pub message: &'static str,
}

pub(crate) struct Lexer<'a> {
    src: &'a [u8],
    text: &'a str,
    /// Byte offset of the next unread character. Always on a char boundary.
    pub pos: usize,
    /// Module code has no HTML-like comments.
    is_module: bool,
    pub atoms: Interner,
    /// Scratch for cooked string and template values (WTF-8).
    buf: Vec<u8>,
    /// Scratch for raw template text.
    buf2: Vec<u8>,
    /// Set when the last token produced was `TokenKind::Error`.
    pub error: Option<LexError>,
}

#[inline]
fn is_ascii_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'$' || b == b'_'
}

#[inline]
fn is_ascii_ident_part(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'$' || b == b'_'
}

pub(crate) fn is_ident_start_char(c: char) -> bool {
    if c.is_ascii() {
        is_ascii_ident_start(c as u8)
    } else {
        is_id_start_unicode(c)
    }
}

pub(crate) fn is_ident_part_char(c: char) -> bool {
    if c.is_ascii() {
        is_ascii_ident_part(c as u8)
    } else {
        // ZWNJ and ZWJ are IdentifierPart by ECMA-262. The two middle dots
        // have been ID_Continue since Unicode 15.1; the table crate leaves
        // them out on purpose, for engines with older Unicode data.
        is_id_continue_unicode(c) || matches!(c, '\u{200C}' | '\u{200D}' | '\u{30FB}' | '\u{FF65}')
    }
}

/// WhiteSpace code points outside ASCII: NBSP, ZWNBSP and category Zs.
fn is_unicode_space(c: char) -> bool {
    matches!(
        c,
        '\u{00A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}'
    )
}

#[inline]
fn hex_value(b: Option<&u8>) -> Option<u32> {
    match b {
        Some(&c @ b'0'..=b'9') => Some(u32::from(c - b'0')),
        Some(&c @ b'a'..=b'f') => Some(u32::from(c - b'a') + 10),
        Some(&c @ b'A'..=b'F') => Some(u32::from(c - b'A') + 10),
        _ => None,
    }
}

/// Exact value of a string of digits in a power-of-two radix, rounded to
/// nearest-even like every other numeric literal.
fn parse_radix_digits(digits: &[u8], radix: u32) -> f64 {
    let bits_per_digit = radix.trailing_zeros();
    let mut mantissa: u64 = 0;
    let mut exponent: u32 = 0;
    let mut sticky = false;
    for &d in digits {
        let Some(v) = (d as char).to_digit(radix) else {
            continue;
        };
        for i in (0..bits_per_digit).rev() {
            let bit = u64::from((v >> i) & 1);
            if mantissa >> 63 == 0 {
                mantissa = (mantissa << 1) | bit;
            } else {
                exponent = exponent.saturating_add(1);
                sticky |= bit == 1;
            }
        }
    }
    if sticky {
        mantissa |= 1;
    }
    let mut value = mantissa as f64;
    if exponent > 0 {
        value *= 2f64.powi(exponent.min(4000) as i32);
    }
    value
}

struct EscapeError {
    message: &'static str,
    /// The input ended inside the escape.
    at_eof: bool,
}

impl<'a> Lexer<'a> {
    pub(crate) fn new(text: &'a str, is_module: bool) -> Lexer<'a> {
        Lexer {
            src: text.as_bytes(),
            text,
            pos: 0,
            is_module,
            atoms: Interner::new(),
            buf: Vec::new(),
            buf2: Vec::new(),
            error: None,
        }
    }

    #[inline]
    fn char_at(&self, pos: usize) -> Option<char> {
        self.text.get(pos..).and_then(|s| s.chars().next())
    }

    fn error_token(&mut self, start: usize, end: usize, message: &'static str) -> Token {
        let end = end.min(self.src.len()).max(start);
        self.error = Some(LexError {
            start: start as u32,
            end: end as u32,
            message,
        });
        // Park at the end so that nothing after an error is ever scanned.
        self.pos = self.src.len();
        Token::new(TokenKind::Error, start as u32, end as u32)
    }

    fn is_line_terminator_at(&self, p: usize) -> bool {
        match self.src.get(p) {
            Some(b'\n' | b'\r') => true,
            Some(0xE2) => {
                self.src.get(p + 1) == Some(&0x80)
                    && matches!(self.src.get(p + 2), Some(0xA8 | 0xA9))
            }
            _ => false,
        }
    }

    fn skip_line_comment(&mut self, from: usize) {
        let mut p = from;
        while p < self.src.len() && !self.is_line_terminator_at(p) {
            p += 1;
        }
        self.pos = p;
    }

    /// Skips `/* ... */` starting at `self.pos`. Returns whether the comment
    /// contained a line terminator, or `None` if it is unterminated.
    fn skip_block_comment(&mut self) -> Option<bool> {
        let mut p = self.pos + 2;
        let mut newline = false;
        loop {
            match self.src.get(p) {
                None => return None,
                Some(b'*') if self.src.get(p + 1) == Some(&b'/') => {
                    self.pos = p + 2;
                    return Some(newline);
                }
                Some(_) => {
                    if self.is_line_terminator_at(p) {
                        newline = true;
                    }
                    p += 1;
                }
            }
        }
    }

    /// Scans the next token in the default (division) goal.
    pub(crate) fn next_token(&mut self) -> Token {
        let at_input_start = self.pos == 0;
        let mut newline = false;
        loop {
            let Some(&b) = self.src.get(self.pos) else {
                break;
            };
            match b {
                b' ' | b'\t' | 0x0B | 0x0C => self.pos += 1,
                b'\n' | b'\r' => {
                    newline = true;
                    self.pos += 1;
                }
                b'/' => match self.src.get(self.pos + 1) {
                    Some(b'/') => self.skip_line_comment(self.pos + 2),
                    Some(b'*') => {
                        let start = self.pos;
                        match self.skip_block_comment() {
                            Some(nl) => newline |= nl,
                            None => {
                                return self.error_token(start, start + 2, "Unterminated comment");
                            }
                        }
                    }
                    _ => break,
                },
                b'<' if !self.is_module && self.src[self.pos..].starts_with(b"<!--") => {
                    self.skip_line_comment(self.pos + 4);
                }
                b'-' if !self.is_module
                    && (newline || at_input_start)
                    && self.src[self.pos..].starts_with(b"-->") =>
                {
                    self.skip_line_comment(self.pos + 3);
                }
                b'#' if self.pos == 0 && self.src.get(1) == Some(&b'!') => {
                    self.skip_line_comment(2)
                }
                0x80..=0xFF => {
                    let Some(c) = self.char_at(self.pos) else {
                        break;
                    };
                    if is_unicode_space(c) {
                        self.pos += c.len_utf8();
                    } else if c == '\u{2028}' || c == '\u{2029}' {
                        newline = true;
                        self.pos += 3;
                    } else {
                        break;
                    }
                }
                _ => break,
            }
        }
        let mut tok = self.scan_token();
        if newline {
            tok.flags |= TF_NEWLINE_BEFORE;
        }
        tok
    }

    fn punct(&mut self, kind: TokenKind, len: usize) -> Token {
        let start = self.pos;
        self.pos += len;
        Token::new(kind, start as u32, self.pos as u32)
    }

    fn scan_token(&mut self) -> Token {
        use TokenKind::*;
        let start = self.pos;
        let Some(&b) = self.src.get(start) else {
            return Token::new(Eof, start as u32, start as u32);
        };
        let b1 = self.src.get(start + 1).copied().unwrap_or(0);
        let b2 = self.src.get(start + 2).copied().unwrap_or(0);
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'$' | b'_' | b'\\' => self.scan_identifier(start),
            b'0'..=b'9' => self.scan_number(start),
            b'"' | b'\'' => self.scan_string(start, b),
            b'`' => self.scan_template(start),
            b'{' => self.punct(LBrace, 1),
            b'}' => self.punct(RBrace, 1),
            b'(' => self.punct(LParen, 1),
            b')' => self.punct(RParen, 1),
            b'[' => self.punct(LBracket, 1),
            b']' => self.punct(RBracket, 1),
            b';' => self.punct(Semi, 1),
            b',' => self.punct(Comma, 1),
            b'~' => self.punct(Tilde, 1),
            b':' => self.punct(Colon, 1),
            b'.' => {
                if b1.is_ascii_digit() {
                    self.scan_number(start)
                } else if b1 == b'.' && b2 == b'.' {
                    self.punct(Ellipsis, 3)
                } else {
                    self.punct(Dot, 1)
                }
            }
            b'<' => match (b1, b2) {
                (b'<', b'=') => self.punct(ShlEq, 3),
                (b'<', _) => self.punct(Shl, 2),
                (b'=', _) => self.punct(LtEq, 2),
                _ => self.punct(Lt, 1),
            },
            b'>' => match (b1, b2) {
                (b'>', b'>') => {
                    if self.src.get(start + 3) == Some(&b'=') {
                        self.punct(UShrEq, 4)
                    } else {
                        self.punct(UShr, 3)
                    }
                }
                (b'>', b'=') => self.punct(ShrEq, 3),
                (b'>', _) => self.punct(Shr, 2),
                (b'=', _) => self.punct(GtEq, 2),
                _ => self.punct(Gt, 1),
            },
            b'=' => match (b1, b2) {
                (b'=', b'=') => self.punct(EqEqEq, 3),
                (b'=', _) => self.punct(EqEq, 2),
                (b'>', _) => self.punct(Arrow, 2),
                _ => self.punct(Eq, 1),
            },
            b'!' => match (b1, b2) {
                (b'=', b'=') => self.punct(NotEqEq, 3),
                (b'=', _) => self.punct(NotEq, 2),
                _ => self.punct(Bang, 1),
            },
            b'+' => match b1 {
                b'+' => self.punct(PlusPlus, 2),
                b'=' => self.punct(PlusEq, 2),
                _ => self.punct(Plus, 1),
            },
            b'-' => match b1 {
                b'-' => self.punct(MinusMinus, 2),
                b'=' => self.punct(MinusEq, 2),
                _ => self.punct(Minus, 1),
            },
            b'*' => match (b1, b2) {
                (b'*', b'=') => self.punct(StarStarEq, 3),
                (b'*', _) => self.punct(StarStar, 2),
                (b'=', _) => self.punct(StarEq, 2),
                _ => self.punct(Star, 1),
            },
            b'%' => match b1 {
                b'=' => self.punct(PercentEq, 2),
                _ => self.punct(Percent, 1),
            },
            b'&' => match (b1, b2) {
                (b'&', b'=') => self.punct(AmpAmpEq, 3),
                (b'&', _) => self.punct(AmpAmp, 2),
                (b'=', _) => self.punct(AmpEq, 2),
                _ => self.punct(Amp, 1),
            },
            b'|' => match (b1, b2) {
                (b'|', b'=') => self.punct(PipePipeEq, 3),
                (b'|', _) => self.punct(PipePipe, 2),
                (b'=', _) => self.punct(PipeEq, 2),
                _ => self.punct(Pipe, 1),
            },
            b'^' => match b1 {
                b'=' => self.punct(CaretEq, 2),
                _ => self.punct(Caret, 1),
            },
            b'?' => match (b1, b2) {
                (b'?', b'=') => self.punct(QuestionQuestionEq, 3),
                (b'?', _) => self.punct(QuestionQuestion, 2),
                (b'.', d) if !d.is_ascii_digit() => self.punct(QuestionDot, 2),
                _ => self.punct(Question, 1),
            },
            b'/' => match b1 {
                b'=' => self.punct(SlashEq, 2),
                _ => self.punct(Slash, 1),
            },
            b'#' => match self.scan_identifier_name(start + 1) {
                Ok((atom, escaped)) => {
                    let mut tok = Token::new(PrivateName, start as u32, self.pos as u32);
                    tok.atom = atom;
                    if escaped {
                        tok.flags |= TF_ESCAPED;
                    }
                    tok
                }
                Err(tok) => tok,
            },
            0x80..=0xFF => match self.char_at(start) {
                Some(c) if is_id_start_unicode(c) => self.scan_identifier(start),
                Some(c) => self.error_token(start, start + c.len_utf8(), "Unexpected character"),
                None => self.error_token(start, start + 1, "Unexpected character"),
            },
            _ => self.error_token(start, start + 1, "Unexpected character"),
        }
    }

    // ----- identifiers -----

    fn scan_identifier(&mut self, start: usize) -> Token {
        match self.scan_identifier_name(start) {
            Ok((atom, escaped)) => {
                let mut tok = Token::new(TokenKind::Ident, start as u32, self.pos as u32);
                tok.atom = atom;
                if atom.index() < KEYWORD_COUNT {
                    tok.kind = if escaped {
                        TokenKind::EscapedKeyword
                    } else {
                        KEYWORD_KINDS[atom.index() as usize]
                    };
                }
                if escaped {
                    tok.flags |= TF_ESCAPED;
                }
                tok
            }
            Err(tok) => tok,
        }
    }

    /// Scans an IdentifierName starting at `start`, leaving `self.pos` after it.
    fn scan_identifier_name(&mut self, start: usize) -> Result<(Atom, bool), Token> {
        let src = self.src;
        let mut p = start;
        if src.get(p).is_some_and(|&b| is_ascii_ident_start(b)) {
            p += 1;
            while src.get(p).is_some_and(|&b| is_ascii_ident_part(b)) {
                p += 1;
            }
            if !src.get(p).is_some_and(|&b| b == b'\\' || b >= 0x80) {
                self.pos = p;
                return Ok((self.atoms.intern_bytes(&src[start..p]), false));
            }
        }
        // Slow path: escapes or non-ASCII characters.
        self.buf.clear();
        self.buf.extend_from_slice(&src[start..p]);
        let mut escaped = false;
        loop {
            let first = self.buf.is_empty();
            let Some(&b) = src.get(p) else { break };
            if b == b'\\' {
                if src.get(p + 1) != Some(&b'u') {
                    return Err(self.error_token(p, p + 1, "Invalid Unicode escape sequence"));
                }
                let Some((cp, next)) = self.scan_unicode_escape_body(p + 2) else {
                    return Err(self.error_token(p, p + 2, "Invalid Unicode escape sequence"));
                };
                let valid = char::from_u32(cp).is_some_and(|c| {
                    if first {
                        is_ident_start_char(c)
                    } else {
                        is_ident_part_char(c)
                    }
                });
                if !valid {
                    return Err(self.error_token(
                        p,
                        next,
                        "Invalid escaped character in identifier",
                    ));
                }
                push_code_point(&mut self.buf, cp);
                escaped = true;
                p = next;
            } else if b < 0x80 {
                let ok = if first {
                    is_ascii_ident_start(b)
                } else {
                    is_ascii_ident_part(b)
                };
                if !ok {
                    break;
                }
                self.buf.push(b);
                p += 1;
            } else {
                let Some(c) = self.char_at(p) else { break };
                let ok = if first {
                    is_ident_start_char(c)
                } else {
                    is_ident_part_char(c)
                };
                if !ok {
                    break;
                }
                self.buf.extend_from_slice(&src[p..p + c.len_utf8()]);
                p += c.len_utf8();
            }
        }
        if self.buf.is_empty() {
            return Err(self.error_token(
                start.saturating_sub(1),
                p.max(start),
                "Expected an identifier",
            ));
        }
        self.pos = p;
        Ok((self.atoms.intern_bytes(&self.buf), escaped))
    }

    /// `p` is just past the `u` of `\u`. Returns the code point and the
    /// position after the escape.
    fn scan_unicode_escape_body(&self, p: usize) -> Option<(u32, usize)> {
        let src = self.src;
        if src.get(p) == Some(&b'{') {
            let mut q = p + 1;
            let mut value: u32 = 0;
            let mut digits = 0;
            while let Some(h) = hex_value(src.get(q)) {
                value = value * 16 + h;
                if value > 0x10FFFF {
                    return None;
                }
                q += 1;
                digits += 1;
            }
            if digits == 0 || src.get(q) != Some(&b'}') {
                return None;
            }
            Some((value, q + 1))
        } else {
            let mut value = 0;
            for i in 0..4 {
                value = value * 16 + hex_value(src.get(p + i))?;
            }
            Some((value, p + 4))
        }
    }

    // ----- numbers -----

    /// Decimal digits with separators. `src[p]` must be a digit.
    fn scan_decimal_digits(&mut self, mut p: usize) -> Result<usize, Token> {
        loop {
            match self.src.get(p) {
                Some(b'0'..=b'9') => p += 1,
                Some(b'_') => {
                    if !matches!(self.src.get(p + 1), Some(b'0'..=b'9')) {
                        return Err(self.error_token(
                            p,
                            p + 1,
                            "Numeric separator must be between two digits",
                        ));
                    }
                    p += 1;
                }
                _ => return Ok(p),
            }
        }
    }

    /// The character after a numeric literal must not start an identifier or
    /// be a digit.
    fn check_after_number(&mut self, start: usize) -> Option<Token> {
        let p = self.pos;
        let bad = match self.src.get(p) {
            Some(&b) if b < 0x80 => is_ascii_ident_part(b) || b == b'\\',
            Some(_) => self.char_at(p).is_some_and(is_id_start_unicode),
            None => false,
        };
        if bad {
            Some(self.error_token(start, p + 1, "Identifier directly after number"))
        } else {
            None
        }
    }

    fn text_without_separators(&mut self, start: usize, end: usize) -> Atom {
        let slice = &self.src[start..end];
        if slice.contains(&b'_') {
            self.buf.clear();
            self.buf
                .extend(slice.iter().copied().filter(|&b| b != b'_'));
            self.atoms.intern_bytes(&self.buf)
        } else {
            self.atoms.intern_bytes(slice)
        }
    }

    fn scan_radix_number(&mut self, start: usize, radix: u32) -> Token {
        let src = self.src;
        let is_digit = |b: Option<&u8>| b.is_some_and(|&c| (c as char).is_digit(radix));
        let mut p = start + 2;
        if !is_digit(src.get(p)) {
            return self.error_token(start, p, "Expected digits after the radix prefix");
        }
        loop {
            if is_digit(src.get(p)) {
                p += 1;
            } else if src.get(p) == Some(&b'_') {
                if !is_digit(src.get(p + 1)) {
                    return self.error_token(
                        p,
                        p + 1,
                        "Numeric separator must be between two digits",
                    );
                }
                p += 1;
            } else {
                break;
            }
        }
        let mut tok;
        if src.get(p) == Some(&b'n') {
            tok = Token::new(TokenKind::BigInt, start as u32, (p + 1) as u32);
            tok.atom = self.text_without_separators(start, p);
            self.pos = p + 1;
        } else {
            tok = Token::new(TokenKind::Number, start as u32, p as u32);
            tok.num = parse_radix_digits(&src[start + 2..p], radix);
            self.pos = p;
        }
        if let Some(err) = self.check_after_number(start) {
            return err;
        }
        tok
    }

    fn scan_number(&mut self, start: usize) -> Token {
        let src = self.src;
        let mut p = start;
        let first = src[p];
        let mut flags = 0u8;
        let mut allow_bigint = first != b'.';
        if first == b'0' {
            match src.get(p + 1).copied() {
                Some(b'x' | b'X') => return self.scan_radix_number(start, 16),
                Some(b'o' | b'O') => return self.scan_radix_number(start, 8),
                Some(b'b' | b'B') => return self.scan_radix_number(start, 2),
                Some(b'0'..=b'9') => {
                    // Annex B: LegacyOctalIntegerLiteral or NonOctalDecimalIntegerLiteral.
                    let mut q = p + 1;
                    let mut octal = true;
                    while let Some(&d) = src.get(q) {
                        if !d.is_ascii_digit() {
                            break;
                        }
                        octal &= d < b'8';
                        q += 1;
                    }
                    if src.get(q) == Some(&b'_') {
                        return self.error_token(q, q + 1, "Numeric separator is not allowed here");
                    }
                    flags |= TF_LEGACY_OCTAL;
                    if octal {
                        self.pos = q;
                        if let Some(err) = self.check_after_number(start) {
                            return err;
                        }
                        let mut tok = Token::new(TokenKind::Number, start as u32, q as u32);
                        tok.num = parse_radix_digits(&src[start + 1..q], 8);
                        tok.flags = flags;
                        return tok;
                    }
                    allow_bigint = false;
                    p = q;
                }
                Some(b'_') => {
                    return self.error_token(
                        p + 1,
                        p + 2,
                        "Numeric separator is not allowed after a leading 0",
                    );
                }
                _ => p += 1,
            }
        } else if first != b'.' {
            p = match self.scan_decimal_digits(p) {
                Ok(p) => p,
                Err(tok) => return tok,
            };
        }

        if allow_bigint && src.get(p) == Some(&b'n') {
            let mut tok = Token::new(TokenKind::BigInt, start as u32, (p + 1) as u32);
            tok.atom = self.text_without_separators(start, p);
            self.pos = p + 1;
            if let Some(err) = self.check_after_number(start) {
                return err;
            }
            return tok;
        }

        if src.get(p) == Some(&b'.') {
            p += 1;
            match src.get(p) {
                Some(b'0'..=b'9') => {
                    p = match self.scan_decimal_digits(p) {
                        Ok(p) => p,
                        Err(tok) => return tok,
                    };
                }
                Some(b'_') => {
                    return self.error_token(
                        p,
                        p + 1,
                        "Numeric separator must be between two digits",
                    );
                }
                _ => {}
            }
        }
        if matches!(src.get(p), Some(b'e' | b'E')) {
            let mut q = p + 1;
            if matches!(src.get(q), Some(b'+' | b'-')) {
                q += 1;
            }
            if !matches!(src.get(q), Some(b'0'..=b'9')) {
                return self.error_token(start, q, "Missing exponent digits");
            }
            p = match self.scan_decimal_digits(q) {
                Ok(p) => p,
                Err(tok) => return tok,
            };
        }
        self.pos = p;
        if let Some(err) = self.check_after_number(start) {
            return err;
        }
        let slice = &self.text[start..p];
        let value = if slice.contains('_') {
            let cleaned: String = slice.chars().filter(|&c| c != '_').collect();
            cleaned.parse::<f64>()
        } else {
            slice.parse::<f64>()
        };
        let mut tok = Token::new(TokenKind::Number, start as u32, p as u32);
        tok.num = value.unwrap_or(f64::NAN);
        tok.flags = flags;
        tok
    }

    // ----- strings -----

    /// Decodes one escape sequence into `self.buf`. `p` is just past the
    /// backslash. Returns the position after the escape and whether it was a
    /// legacy octal (or `\8`, `\9`) escape.
    fn scan_escape(&mut self, p: usize, in_template: bool) -> Result<(usize, bool), EscapeError> {
        let src = self.src;
        let Some(&b) = src.get(p) else {
            return Err(EscapeError {
                message: "Unterminated string literal",
                at_eof: true,
            });
        };
        let invalid = |message| {
            Err(EscapeError {
                message,
                at_eof: false,
            })
        };
        let mut octal = false;
        let next = match b {
            b'n' => {
                self.buf.push(b'\n');
                p + 1
            }
            b't' => {
                self.buf.push(b'\t');
                p + 1
            }
            b'b' => {
                self.buf.push(0x08);
                p + 1
            }
            b'v' => {
                self.buf.push(0x0B);
                p + 1
            }
            b'f' => {
                self.buf.push(0x0C);
                p + 1
            }
            b'r' => {
                self.buf.push(b'\r');
                p + 1
            }
            // Line continuations contribute nothing.
            b'\r' => {
                if src.get(p + 1) == Some(&b'\n') {
                    p + 2
                } else {
                    p + 1
                }
            }
            b'\n' => p + 1,
            b'x' => {
                let (Some(hi), Some(lo)) = (hex_value(src.get(p + 1)), hex_value(src.get(p + 2)))
                else {
                    return invalid("Invalid hexadecimal escape sequence");
                };
                push_code_point(&mut self.buf, hi * 16 + lo);
                p + 3
            }
            b'u' => {
                let Some((cp, next)) = self.scan_unicode_escape_body(p + 1) else {
                    return invalid("Invalid Unicode escape sequence");
                };
                push_code_point(&mut self.buf, cp);
                next
            }
            b'0'..=b'7' => {
                if b == b'0' && !matches!(src.get(p + 1), Some(b'0'..=b'9')) {
                    self.buf.push(0);
                    p + 1
                } else if in_template {
                    return invalid("Octal escape sequences are not allowed in template literals");
                } else {
                    octal = true;
                    let max_digits = if b <= b'3' { 3 } else { 2 };
                    let mut value = u32::from(b - b'0');
                    let mut q = p + 1;
                    let mut count = 1;
                    while count < max_digits {
                        match src.get(q) {
                            Some(&d @ b'0'..=b'7') => {
                                value = value * 8 + u32::from(d - b'0');
                                q += 1;
                                count += 1;
                            }
                            _ => break,
                        }
                    }
                    push_code_point(&mut self.buf, value);
                    q
                }
            }
            b'8' | b'9' => {
                if in_template {
                    return invalid("\\8 and \\9 are not allowed in template literals");
                }
                octal = true;
                self.buf.push(b);
                p + 1
            }
            _ if b < 0x80 => {
                self.buf.push(b);
                p + 1
            }
            _ => match self.char_at(p) {
                // LS and PS after a backslash are line continuations too.
                Some('\u{2028}' | '\u{2029}') => p + 3,
                Some(c) => {
                    self.buf.extend_from_slice(&src[p..p + c.len_utf8()]);
                    p + c.len_utf8()
                }
                None => p + 1,
            },
        };
        Ok((next, octal))
    }

    fn scan_string(&mut self, start: usize, quote: u8) -> Token {
        let src = self.src;
        let mut p = start + 1;
        // Fast path: no escapes.
        loop {
            match src.get(p) {
                None | Some(b'\n' | b'\r') => {
                    return self.error_token(start, p, "Unterminated string literal");
                }
                Some(&b) if b == quote => {
                    let mut tok = Token::new(TokenKind::String, start as u32, (p + 1) as u32);
                    tok.atom = self.atoms.intern_bytes(&src[start + 1..p]);
                    self.pos = p + 1;
                    return tok;
                }
                Some(b'\\') => break,
                Some(_) => p += 1,
            }
        }
        self.buf.clear();
        self.buf.extend_from_slice(&src[start + 1..p]);
        let mut flags = 0u8;
        loop {
            match src.get(p).copied() {
                None | Some(b'\n' | b'\r') => {
                    return self.error_token(start, p, "Unterminated string literal");
                }
                Some(b) if b == quote => {
                    p += 1;
                    break;
                }
                Some(b'\\') => match self.scan_escape(p + 1, false) {
                    Ok((next, octal)) => {
                        if octal {
                            flags |= TF_LEGACY_OCTAL;
                        }
                        p = next;
                    }
                    Err(e) => return self.error_token(p, p + 2, e.message),
                },
                Some(b) => {
                    self.buf.push(b);
                    p += 1;
                }
            }
        }
        let mut tok = Token::new(TokenKind::String, start as u32, p as u32);
        tok.atom = self.atoms.intern_bytes(&self.buf);
        tok.flags = flags;
        self.pos = p;
        tok
    }

    // ----- templates -----

    /// Scans template characters. `start` is the position of the opening
    /// backtick, or of the `}` that ends a substitution.
    fn scan_template(&mut self, start: usize) -> Token {
        let src = self.src;
        let is_head = src[start] == b'`';
        let content_start = start + 1;
        let mut p = content_start;
        // While `simple`, cooked and raw text both equal the source slice.
        let mut simple = true;
        let mut cooked_ok = true;
        let content_end;
        let is_tail;
        loop {
            match src.get(p).copied() {
                None => return self.error_token(start, p, "Unterminated template literal"),
                Some(b'`') => {
                    content_end = p;
                    self.pos = p + 1;
                    is_tail = true;
                    break;
                }
                Some(b'$') if src.get(p + 1) == Some(&b'{') => {
                    content_end = p;
                    self.pos = p + 2;
                    is_tail = false;
                    break;
                }
                Some(b @ (b'\\' | b'\r')) => {
                    if simple {
                        simple = false;
                        self.buf.clear();
                        self.buf.extend_from_slice(&src[content_start..p]);
                        self.buf2.clear();
                        self.buf2.extend_from_slice(&src[content_start..p]);
                    }
                    if b == b'\r' {
                        // CR and CRLF are normalised to LF in both values.
                        if src.get(p + 1) == Some(&b'\n') {
                            p += 1;
                        }
                        self.buf.push(b'\n');
                        self.buf2.push(b'\n');
                        p += 1;
                        continue;
                    }
                    match self.scan_escape(p + 1, true) {
                        Ok((next, _)) => {
                            let mut i = p;
                            while i < next {
                                if src[i] == b'\r' {
                                    if src.get(i + 1) == Some(&b'\n') {
                                        i += 1;
                                    }
                                    self.buf2.push(b'\n');
                                } else {
                                    self.buf2.push(src[i]);
                                }
                                i += 1;
                            }
                            p = next;
                        }
                        Err(e) if e.at_eof => {
                            return self.error_token(start, p, "Unterminated template literal");
                        }
                        Err(_) => {
                            // Allowed in tagged templates: the cooked value is
                            // undefined. Resume after the backslash.
                            cooked_ok = false;
                            self.buf2.push(b'\\');
                            p += 1;
                        }
                    }
                }
                Some(b) => {
                    if !simple {
                        self.buf.push(b);
                        self.buf2.push(b);
                    }
                    p += 1;
                }
            }
        }
        let kind = match (is_head, is_tail) {
            (true, true) => TokenKind::NoSubstTemplate,
            (true, false) => TokenKind::TemplateHead,
            (false, false) => TokenKind::TemplateMiddle,
            (false, true) => TokenKind::TemplateTail,
        };
        let mut tok = Token::new(kind, start as u32, self.pos as u32);
        if simple {
            tok.atom = self.atoms.intern_bytes(&src[content_start..content_end]);
            tok.atom2 = Some(tok.atom);
        } else {
            tok.atom = self.atoms.intern_bytes(&self.buf2);
            tok.atom2 = if cooked_ok {
                Some(self.atoms.intern_bytes(&self.buf))
            } else {
                None
            };
        }
        tok
    }

    /// Re-reads the `}` token at `current` as the continuation of a template.
    pub(crate) fn rescan_template_continue(&mut self, current: &Token) -> Token {
        let mut tok = self.scan_template(current.start as usize);
        tok.flags |= current.flags & TF_NEWLINE_BEFORE;
        tok
    }

    // ----- regular expressions -----

    /// Re-reads the `/` or `/=` token at `current` as a regular expression
    /// literal, validating its flags and pattern.
    pub(crate) fn rescan_regex(&mut self, current: &Token) -> Token {
        let src = self.src;
        let start = current.start as usize;
        let mut p = start + 1;
        let mut in_class = false;
        loop {
            match src.get(p).copied() {
                None => return self.error_token(start, p, "Unterminated regular expression"),
                Some(b'\\') => {
                    p += 1;
                    if p >= src.len() || self.is_line_terminator_at(p) {
                        return self.error_token(start, p, "Unterminated regular expression");
                    }
                    p += self.char_at(p).map_or(1, char::len_utf8);
                }
                Some(b'[') => {
                    in_class = true;
                    p += 1;
                }
                Some(b']') => {
                    in_class = false;
                    p += 1;
                }
                Some(b'/') if !in_class => break,
                Some(_) => {
                    if self.is_line_terminator_at(p) {
                        return self.error_token(start, p, "Unterminated regular expression");
                    }
                    p += 1;
                }
            }
        }
        let body_end = p;
        p += 1;
        let flags_start = p;
        loop {
            match src.get(p) {
                Some(&b) if is_ascii_ident_part(b) => p += 1,
                Some(b'\\') => {
                    return self.error_token(p, p + 1, "Invalid regular expression flags");
                }
                Some(&b) if b >= 0x80 => match self.char_at(p) {
                    Some(c) if is_ident_part_char(c) => p += c.len_utf8(),
                    _ => break,
                },
                _ => break,
            }
        }
        let mut seen = 0u8;
        for &f in &src[flags_start..p] {
            let bit = match f {
                b'd' => 1,
                b'g' => 2,
                b'i' => 4,
                b'm' => 8,
                b's' => 16,
                b'u' => 32,
                b'v' => 64,
                b'y' => 128,
                _ => return self.error_token(flags_start, p, "Invalid regular expression flags"),
            };
            if seen & bit != 0 {
                return self.error_token(flags_start, p, "Duplicate regular expression flag");
            }
            seen |= bit;
        }
        if seen & 32 != 0 && seen & 64 != 0 {
            return self.error_token(
                flags_start,
                p,
                "Regular expression flags 'u' and 'v' cannot be combined",
            );
        }
        let pattern = &self.text[start + 1..body_end];
        if let Err(message) = regexp::validate(pattern, seen & 32 != 0, seen & 64 != 0) {
            return self.error_token(start, p, message);
        }
        let mut tok = Token::new(TokenKind::Regex, start as u32, p as u32);
        tok.atom = self.atoms.intern_bytes(&src[start + 1..body_end]);
        tok.atom2 = Some(self.atoms.intern_bytes(&src[flags_start..p]));
        tok.flags = current.flags & TF_NEWLINE_BEFORE;
        self.pos = p;
        tok
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::atom::atoms;

    fn kinds(src: &str) -> Vec<TokenKind> {
        let mut lx = Lexer::new(src, false);
        let mut out = Vec::new();
        loop {
            let t = lx.next_token();
            out.push(t.kind);
            if matches!(t.kind, TokenKind::Eof | TokenKind::Error) {
                return out;
            }
        }
    }

    fn number(src: &str) -> f64 {
        let mut lx = Lexer::new(src, false);
        let t = lx.next_token();
        assert_eq!(t.kind, TokenKind::Number, "{src}");
        assert_eq!(lx.next_token().kind, TokenKind::Eof, "{src}");
        t.num
    }

    #[test]
    fn numbers() {
        assert_eq!(number("0"), 0.0);
        assert_eq!(number("1."), 1.0);
        assert_eq!(number(".5"), 0.5);
        assert_eq!(number("1.e3"), 1000.0);
        assert_eq!(number("1_000.5_0e1_0"), 1000.5e10);
        assert_eq!(number("0x1F"), 31.0);
        assert_eq!(number("0b101"), 5.0);
        assert_eq!(number("0o17"), 15.0);
        assert_eq!(number("017"), 15.0);
        assert_eq!(number("019"), 19.0);
        assert_eq!(number("08.5"), 8.5);
        assert_eq!(number("0x20000000000001"), 9007199254740992.0);
        assert_eq!(number("0x20000000000003"), 9007199254740996.0);
        assert_eq!(
            number("0xFFFFFFFFFFFFFFFFFFFF"),
            1208925819614629174706175.0
        );
        assert_eq!(number("1e400"), f64::INFINITY);
        for bad in [
            "0_1", "1__0", "1_", "1_.5", "1._5", "1e", "1e+", "0x", "0b2", "3in", "01a", "1n2",
            "08n", "1.5n",
        ] {
            assert_eq!(*kinds(bad).last().unwrap(), TokenKind::Error, "{bad}");
        }
    }

    #[test]
    fn punctuators_and_comments() {
        use TokenKind::*;
        assert_eq!(
            kinds("a ?.b ?.5 ?? c"),
            [
                Ident,
                QuestionDot,
                Ident,
                Question,
                Number,
                QuestionQuestion,
                Ident,
                Eof
            ]
        );
        assert_eq!(
            kinds("a >>>= b >>= c"),
            [Ident, UShrEq, Ident, ShrEq, Ident, Eof]
        );
        assert_eq!(kinds("x <!-- y\n--> z\n1"), [Ident, Number, Eof]);
        assert_eq!(kinds("#!shebang\n1"), [Number, Eof]);
        assert_eq!(kinds("/* a \n */ --> c\n1"), [Number, Eof]);
        assert_eq!(kinds("/* unterminated"), [Error]);
    }

    #[test]
    fn identifiers() {
        let mut lx = Lexer::new("\\u0061b $c _d if \\u0069f l\\u0065t #p", false);
        let t = lx.next_token();
        assert_eq!(
            (t.kind, lx.atoms.as_str(t.atom)),
            (TokenKind::Ident, Some("ab"))
        );
        assert!(t.escaped());
        assert_eq!(lx.next_token().kind, TokenKind::Ident);
        assert_eq!(lx.next_token().kind, TokenKind::Ident);
        assert_eq!(lx.next_token().kind, TokenKind::If);
        assert_eq!(lx.next_token().kind, TokenKind::EscapedKeyword);
        let t = lx.next_token();
        assert_eq!((t.kind, t.atom), (TokenKind::Ident, atoms::LET));
        assert!(t.escaped());
        assert_eq!(lx.next_token().kind, TokenKind::PrivateName);
    }

    #[test]
    fn strings_and_templates() {
        let mut lx = Lexer::new(
            r#"'a\x41\u{1F600}\
b' "\08" `x\r${"#,
            false,
        );
        let t = lx.next_token();
        assert_eq!(lx.atoms.as_str(t.atom), Some("aA\u{1F600}b"));
        assert!(!t.legacy_octal());
        let t = lx.next_token();
        assert!(t.legacy_octal());
        assert_eq!(lx.atoms.as_str(t.atom), Some("\08"));
        let t = lx.next_token();
        assert_eq!(t.kind, TokenKind::TemplateHead);
        assert_eq!(lx.atoms.as_str(t.atom), Some("x\\r"));
        assert_eq!(lx.atoms.as_str(t.atom2.unwrap()), Some("x\r"));

        let mut lx = Lexer::new("`\\u{`", false);
        let t = lx.next_token();
        assert_eq!(t.kind, TokenKind::NoSubstTemplate);
        assert_eq!(t.atom2, None);
        assert_eq!(lx.atoms.as_str(t.atom), Some("\\u{"));
    }
}

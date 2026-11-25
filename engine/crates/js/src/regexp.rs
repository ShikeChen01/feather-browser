//! Early-error validation of regular expression patterns (ECMA-262 22.2.1,
//! with the Annex B.1.2 extensions for patterns without the `u` or `v` flag).
//!
//! This is a recogniser only: it accepts or rejects, it builds nothing. The
//! scan is iterative over an explicit stack of open groups, so nesting depth
//! costs heap, not call stack.
//!
//! The names and values inside `\p{...}` are checked against the tables of
//! `property_names.rs` (names only; the code points they stand for are the
//! business of the regular expression engine).

use crate::lexer::{is_ident_part_char, is_ident_start_char};
use crate::property_names;

type Check<T> = Result<T, &'static str>;

/// Validates `pattern` for a literal with (`unicode`) or without the `u` flag
/// or with the `v` flag (`unicode_sets`).
pub(crate) fn validate(pattern: &str, unicode: bool, unicode_sets: bool) -> Check<()> {
    let unicode_mode = unicode || unicode_sets;
    let mut validator = Validator::new(pattern, unicode_mode, unicode_sets, unicode_mode);
    validator.run()?;
    if !unicode_mode && validator.saw_group_name {
        // Annex B: a pattern containing a group name is parsed with named
        // groups enabled, which makes `\k` a backreference.
        Validator::new(pattern, false, false, true).run()?;
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GroupKind {
    /// The whole pattern.
    Top,
    Capturing,
    NonCapturing,
    Lookahead,
    Lookbehind,
}

struct Frame {
    kind: GroupKind,
    /// Identity of this group's disjunction, and the index of the
    /// alternative currently being scanned.
    id: u32,
    alternative: u32,
}

/// What a class atom or escape denotes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ClassAtom {
    Char(u32),
    /// A set of characters (`\d`, `\p{..}`, a nested class).
    Set,
    /// A set that may contain strings of more than one character or the
    /// empty string (MayContainStrings, 22.2.1.8): `\q{ab}`, `\p{RGI_Emoji}`
    /// or a class built from them. Only with the `v` flag.
    StringSet,
}

struct NamedGroup {
    name: String,
    /// `(disjunction id, alternative)` of every enclosing group.
    path: Vec<(u32, u32)>,
}

struct Validator<'a> {
    src: &'a str,
    pos: usize,
    unicode: bool,
    sets: bool,
    named_groups: bool,
    saw_group_name: bool,
    group_count: u32,
    max_backreference: u32,
    stack: Vec<Frame>,
    next_id: u32,
    groups: Vec<NamedGroup>,
    references: Vec<String>,
}

fn is_syntax_character(c: char) -> bool {
    matches!(
        c,
        '^' | '$' | '\\' | '.' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|'
    )
}

impl<'a> Validator<'a> {
    fn new(src: &'a str, unicode: bool, sets: bool, named_groups: bool) -> Self {
        Validator {
            src,
            pos: 0,
            unicode,
            sets,
            named_groups,
            saw_group_name: false,
            group_count: 0,
            max_backreference: 0,
            stack: Vec::new(),
            next_id: 1,
            groups: Vec::new(),
            references: Vec::new(),
        }
    }

    #[inline]
    fn peek(&self) -> Option<char> {
        self.src.get(self.pos..).and_then(|s| s.chars().next())
    }

    #[inline]
    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.src.as_bytes().get(self.pos + offset).copied()
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.pos += c.len_utf8();
            true
        } else {
            false
        }
    }

    fn starts_with(&self, text: &str) -> bool {
        self.src.as_bytes()[self.pos.min(self.src.len())..].starts_with(text.as_bytes())
    }

    fn run(&mut self) -> Check<()> {
        self.stack.push(Frame {
            kind: GroupKind::Top,
            id: 0,
            alternative: 0,
        });
        // Whether the term just scanned may take a quantifier.
        let mut quantifiable = false;
        while let Some(c) = self.peek() {
            match c {
                '|' => {
                    self.pos += 1;
                    if let Some(frame) = self.stack.last_mut() {
                        frame.alternative += 1;
                    }
                    quantifiable = false;
                }
                '^' | '$' => {
                    self.pos += 1;
                    quantifiable = false;
                }
                '(' => {
                    self.open_group()?;
                    quantifiable = false;
                }
                ')' => {
                    if self.stack.len() <= 1 {
                        return Err("Invalid regular expression: unmatched ')'");
                    }
                    self.pos += 1;
                    quantifiable = match self.stack.pop().map(|f| f.kind) {
                        // Annex B allows quantified lookaheads without `u`.
                        Some(GroupKind::Lookahead) => !self.unicode,
                        Some(GroupKind::Lookbehind) => false,
                        _ => true,
                    };
                }
                '*' | '+' | '?' => {
                    if !quantifiable {
                        return Err("Invalid regular expression: nothing to repeat");
                    }
                    self.pos += 1;
                    self.eat('?');
                    quantifiable = false;
                }
                '{' => match self.braced_quantifier()? {
                    Some(end) => {
                        if !quantifiable {
                            return Err("Invalid regular expression: nothing to repeat");
                        }
                        self.pos = end;
                        self.eat('?');
                        quantifiable = false;
                    }
                    None => {
                        if self.unicode {
                            return Err("Invalid regular expression: incomplete quantifier");
                        }
                        self.pos += 1;
                        quantifiable = true;
                    }
                },
                '}' | ']' => {
                    if self.unicode {
                        return Err("Invalid regular expression: lone quantifier bracket");
                    }
                    self.pos += 1;
                    quantifiable = true;
                }
                '[' => {
                    if self.sets {
                        self.class_set()?;
                    } else {
                        self.class_ranges()?;
                    }
                    quantifiable = true;
                }
                '\\' => quantifiable = self.atom_escape()?,
                _ => {
                    self.pos += c.len_utf8();
                    quantifiable = true;
                }
            }
        }
        if self.stack.len() != 1 {
            return Err("Invalid regular expression: unterminated group");
        }
        if self.unicode && self.max_backreference > self.group_count {
            return Err("Invalid regular expression: backreference to a group that does not exist");
        }
        for reference in &self.references {
            if !self.groups.iter().any(|g| &g.name == reference) {
                return Err("Invalid regular expression: reference to an undefined named group");
            }
        }
        Ok(())
    }

    /// `{n}`, `{n,}` or `{n,m}` at the current position: its end offset.
    fn braced_quantifier(&self) -> Check<Option<usize>> {
        let bytes = self.src.as_bytes();
        let mut p = self.pos + 1;
        let min_start = p;
        while bytes.get(p).is_some_and(u8::is_ascii_digit) {
            p += 1;
        }
        if p == min_start {
            return Ok(None);
        }
        let min = &self.src[min_start..p];
        if bytes.get(p) == Some(&b',') {
            p += 1;
            let max_start = p;
            while bytes.get(p).is_some_and(u8::is_ascii_digit) {
                p += 1;
            }
            if bytes.get(p) != Some(&b'}') {
                return Ok(None);
            }
            let max = &self.src[max_start..p];
            if !max.is_empty() && decimal_greater(min, max) {
                return Err("Invalid regular expression: numbers out of order in quantifier");
            }
            return Ok(Some(p + 1));
        }
        if bytes.get(p) != Some(&b'}') {
            return Ok(None);
        }
        Ok(Some(p + 1))
    }

    fn open_group(&mut self) -> Check<()> {
        self.pos += 1;
        let mut kind = GroupKind::Capturing;
        if self.peek() == Some('?') {
            if self.starts_with("?:") {
                self.pos += 2;
                kind = GroupKind::NonCapturing;
            } else if self.starts_with("?=") || self.starts_with("?!") {
                self.pos += 2;
                kind = GroupKind::Lookahead;
            } else if self.starts_with("?<=") || self.starts_with("?<!") {
                self.pos += 3;
                kind = GroupKind::Lookbehind;
            } else if self.starts_with("?<") {
                self.pos += 2;
                let name = self.group_name()?;
                self.saw_group_name = true;
                self.declare_group(name)?;
                self.group_count += 1;
            } else {
                self.pos += 1;
                self.modifiers()?;
                kind = GroupKind::NonCapturing;
            }
        } else {
            self.group_count += 1;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.stack.push(Frame {
            kind,
            id,
            alternative: 0,
        });
        Ok(())
    }

    /// `ims-ims:` after `(?`.
    fn modifiers(&mut self) -> Check<()> {
        let mut seen = 0u8;
        let mut count = [0usize; 2];
        let mut part = 0;
        loop {
            let bit = match self.peek_at(0) {
                Some(b'i') => 1,
                Some(b'm') => 2,
                Some(b's') => 4,
                Some(b'-') if part == 0 => {
                    self.pos += 1;
                    part = 1;
                    continue;
                }
                Some(b':') => {
                    self.pos += 1;
                    break;
                }
                _ => return Err("Invalid regular expression: invalid group"),
            };
            if seen & bit != 0 {
                return Err("Invalid regular expression: repeated modifier flag");
            }
            seen |= bit;
            count[part] += 1;
            self.pos += 1;
        }
        if part == 1 && count[0] == 0 && count[1] == 0 {
            return Err("Invalid regular expression: empty modifiers");
        }
        Ok(())
    }

    /// A group name up to and including the closing `>`.
    fn group_name(&mut self) -> Check<String> {
        const BAD: &str = "Invalid regular expression: invalid capture group name";
        let mut name = String::new();
        loop {
            let c = self.peek().ok_or(BAD)?;
            let decoded = if c == '\\' {
                self.pos += 1;
                if !self.eat('u') {
                    return Err(BAD);
                }
                let cp = self.unicode_escape_body(true).ok_or(BAD)?;
                char::from_u32(cp).ok_or(BAD)?
            } else if c == '>' {
                self.pos += 1;
                break;
            } else {
                self.pos += c.len_utf8();
                c
            };
            let valid = if name.is_empty() {
                is_ident_start_char(decoded)
            } else {
                is_ident_part_char(decoded)
            };
            if !valid {
                return Err(BAD);
            }
            name.push(decoded);
        }
        if name.is_empty() {
            return Err(BAD);
        }
        Ok(name)
    }

    /// Records a named group. The same name may be used again only in a
    /// different alternative of some enclosing disjunction.
    fn declare_group(&mut self, name: String) -> Check<()> {
        let path: Vec<(u32, u32)> = self.stack.iter().map(|f| (f.id, f.alternative)).collect();
        for other in self.groups.iter().filter(|g| g.name == name) {
            let mut separate = false;
            for (mine, theirs) in path.iter().zip(&other.path) {
                if mine.0 != theirs.0 {
                    break;
                }
                if mine.1 != theirs.1 {
                    separate = true;
                    break;
                }
            }
            if !separate {
                return Err("Invalid regular expression: duplicate capture group name");
            }
        }
        self.groups.push(NamedGroup { name, path });
        Ok(())
    }

    /// The body of `\u`: `XXXX`, `{X...}` (when `braces`), with a surrogate
    /// pair of two `\uXXXX` escapes combined. `self.pos` is just past the `u`.
    fn unicode_escape_body(&mut self, braces: bool) -> Option<u32> {
        let bytes = self.src.as_bytes();
        if braces && bytes.get(self.pos) == Some(&b'{') {
            let mut p = self.pos + 1;
            let mut value: u32 = 0;
            let mut digits = 0;
            while let Some(d) = bytes.get(p).and_then(|&b| (b as char).to_digit(16)) {
                value = value.checked_mul(16)?.checked_add(d)?;
                if value > 0x10FFFF {
                    return None;
                }
                p += 1;
                digits += 1;
            }
            if digits == 0 || bytes.get(p) != Some(&b'}') {
                return None;
            }
            self.pos = p + 1;
            return Some(value);
        }
        let high = self.hex4(self.pos)?;
        self.pos += 4;
        if braces
            && (0xD800..0xDC00).contains(&high)
            && self.starts_with("\\u")
            && let Some(low) = self.hex4(self.pos + 2)
            && (0xDC00..0xE000).contains(&low)
        {
            self.pos += 6;
            return Some(0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00));
        }
        Some(high)
    }

    fn hex4(&self, at: usize) -> Option<u32> {
        let bytes = self.src.as_bytes();
        let mut value = 0;
        for i in 0..4 {
            value = value * 16 + (*bytes.get(at + i)? as char).to_digit(16)?;
        }
        Some(value)
    }

    /// An escape outside a character class; `self.pos` is at the backslash.
    /// Returns whether the result may be quantified.
    fn atom_escape(&mut self) -> Check<bool> {
        self.pos += 1;
        let Some(c) = self.peek() else {
            return Err("Invalid regular expression: \\ at end of pattern");
        };
        match c {
            'b' | 'B' => {
                self.pos += 1;
                Ok(false)
            }
            '1'..='9' => {
                let start = self.pos;
                while self.peek_at(0).is_some_and(|b| b.is_ascii_digit()) {
                    self.pos += 1;
                }
                if self.unicode {
                    let value = self.src[start..self.pos].parse::<u32>().unwrap_or(u32::MAX);
                    self.max_backreference = self.max_backreference.max(value);
                }
                // Without `u`, a number larger than the group count is a
                // legacy octal or identity escape (Annex B).
                Ok(true)
            }
            'k' => {
                self.pos += 1;
                if self.named_groups {
                    if !self.eat('<') {
                        return Err("Invalid regular expression: invalid named reference");
                    }
                    let name = self.group_name()?;
                    self.references.push(name);
                }
                Ok(true)
            }
            _ => {
                self.character_escape(false)?;
                Ok(true)
            }
        }
    }

    /// CharacterClassEscape or CharacterEscape; `self.pos` is just past the
    /// backslash and the escape is neither `\b`/`\B`, a backreference nor
    /// `\k`. `in_class` selects the class-only forms.
    fn character_escape(&mut self, in_class: bool) -> Check<ClassAtom> {
        const BAD: &str = "Invalid regular expression: invalid escape";
        let Some(c) = self.peek() else {
            return Err("Invalid regular expression: \\ at end of pattern");
        };
        self.pos += c.len_utf8();
        match c {
            'd' | 'D' | 's' | 'S' | 'w' | 'W' => Ok(ClassAtom::Set),
            'p' | 'P' if self.unicode => {
                if !self.property_expression()? {
                    return Ok(ClassAtom::Set);
                }
                // A property of strings: only with the `v` flag, and never
                // negated.
                if !self.sets || c == 'P' {
                    return Err("Invalid regular expression: invalid property name");
                }
                Ok(ClassAtom::StringSet)
            }
            'f' => Ok(ClassAtom::Char(0x0C)),
            'n' => Ok(ClassAtom::Char(0x0A)),
            'r' => Ok(ClassAtom::Char(0x0D)),
            't' => Ok(ClassAtom::Char(0x09)),
            'v' => Ok(ClassAtom::Char(0x0B)),
            'c' => {
                match self.peek_at(0) {
                    Some(b) if b.is_ascii_alphabetic() => {
                        self.pos += 1;
                        return Ok(ClassAtom::Char(u32::from(b) % 32));
                    }
                    // Annex B: in a class, `\c` may be followed by a digit or `_`.
                    Some(b) if !self.unicode && in_class && (b.is_ascii_digit() || b == b'_') => {
                        self.pos += 1;
                        return Ok(ClassAtom::Char(u32::from(b) % 32));
                    }
                    _ => {}
                }
                if self.unicode {
                    return Err(BAD);
                }
                // Annex B: the backslash stands for itself and `c` is rescanned.
                self.pos -= 1;
                Ok(ClassAtom::Char(u32::from(b'\\')))
            }
            '0' => {
                if !self.peek_at(0).is_some_and(|b| b.is_ascii_digit()) {
                    return Ok(ClassAtom::Char(0));
                }
                if self.unicode {
                    return Err("Invalid regular expression: invalid decimal escape");
                }
                self.pos -= 1;
                Ok(ClassAtom::Char(self.legacy_octal()))
            }
            '1'..='9' => {
                // Only reachable inside a class.
                if self.unicode {
                    return Err("Invalid regular expression: invalid class escape");
                }
                self.pos -= 1;
                if c >= '8' {
                    self.pos += 1;
                    return Ok(ClassAtom::Char(c as u32));
                }
                Ok(ClassAtom::Char(self.legacy_octal()))
            }
            'x' => {
                let bytes = self.src.as_bytes();
                let hi = bytes.get(self.pos).and_then(|&b| (b as char).to_digit(16));
                let lo = bytes
                    .get(self.pos + 1)
                    .and_then(|&b| (b as char).to_digit(16));
                match (hi, lo) {
                    (Some(hi), Some(lo)) => {
                        self.pos += 2;
                        Ok(ClassAtom::Char(hi * 16 + lo))
                    }
                    _ if self.unicode => Err(BAD),
                    _ => Ok(ClassAtom::Char(u32::from(b'x'))),
                }
            }
            'u' => {
                let saved = self.pos;
                match self.unicode_escape_body(self.unicode) {
                    Some(cp) => Ok(ClassAtom::Char(cp)),
                    None if self.unicode => {
                        Err("Invalid regular expression: invalid Unicode escape")
                    }
                    None => {
                        self.pos = saved;
                        Ok(ClassAtom::Char(u32::from(b'u')))
                    }
                }
            }
            '-' if self.unicode && in_class => Ok(ClassAtom::Char(u32::from(b'-'))),
            _ => {
                if self.unicode {
                    // IdentityEscape[+UnicodeMode]: a syntax character or `/`.
                    if is_syntax_character(c) || c == '/' {
                        return Ok(ClassAtom::Char(c as u32));
                    }
                    return Err(BAD);
                }
                if c == 'k' && self.named_groups {
                    return Err(BAD);
                }
                Ok(ClassAtom::Char(c as u32))
            }
        }
    }

    /// Up to three octal digits (value at most 0o377), Annex B.
    fn legacy_octal(&mut self) -> u32 {
        let mut value = 0;
        let mut count = 0;
        while let Some(b @ b'0'..=b'7') = self.peek_at(0) {
            let next = value * 8 + u32::from(b - b'0');
            if count == 3 || next > 0o377 {
                break;
            }
            value = next;
            count += 1;
            self.pos += 1;
        }
        value
    }

    /// `{Name}` or `{Name=Value}` after `\p` or `\P` (22.2.1.1, the rules
    /// for UnicodePropertyValueExpression). Returns whether the expression
    /// names a property of strings.
    fn property_expression(&mut self) -> Check<bool> {
        const BAD: &str = "Invalid regular expression: invalid property name";
        if !self.eat('{') {
            return Err(BAD);
        }
        let start = self.pos;
        let mut equals = None;
        loop {
            match self.peek_at(0) {
                Some(b) if b.is_ascii_alphanumeric() || b == b'_' => {}
                Some(b'=') if equals.is_none() && self.pos > start => equals = Some(self.pos),
                Some(b'}') => break,
                _ => return Err(BAD),
            }
            self.pos += 1;
        }
        let end = self.pos;
        self.pos += 1;
        let known = |table: &[&str], name: &str| table.binary_search(&name).is_ok();
        match equals {
            Some(at) => {
                let value = &self.src[at + 1..end];
                let values: &[&str] = match &self.src[start..at] {
                    "General_Category" | "gc" => &property_names::GENERAL_CATEGORY,
                    "Script" | "sc" | "Script_Extensions" | "scx" => &property_names::SCRIPT,
                    _ => return Err(BAD),
                };
                if known(values, value) {
                    Ok(false)
                } else {
                    Err("Invalid regular expression: invalid property value")
                }
            }
            None => {
                let name = &self.src[start..end];
                if known(&property_names::GENERAL_CATEGORY, name)
                    || known(&property_names::BINARY, name)
                {
                    Ok(false)
                } else if known(&property_names::STRINGS, name) {
                    Ok(true)
                } else {
                    Err(BAD)
                }
            }
        }
    }

    // ----- character classes without the `v` flag -----

    fn class_ranges(&mut self) -> Check<()> {
        const UNTERMINATED: &str = "Invalid regular expression: unterminated character class";
        self.pos += 1;
        self.eat('^');
        loop {
            match self.peek() {
                None => return Err(UNTERMINATED),
                Some(']') => {
                    self.pos += 1;
                    return Ok(());
                }
                Some(_) => {}
            }
            let low = self.class_atom()?;
            if self.peek() != Some('-') || self.peek_at(1) == Some(b']') {
                continue;
            }
            self.pos += 1;
            if self.peek().is_none() {
                return Err(UNTERMINATED);
            }
            let high = self.class_atom()?;
            match (low, high) {
                (ClassAtom::Char(a), ClassAtom::Char(b)) => {
                    if a > b {
                        return Err(
                            "Invalid regular expression: range out of order in character class",
                        );
                    }
                }
                // Annex B tolerates a class escape as a range end without `u`.
                _ if self.unicode => {
                    return Err("Invalid regular expression: invalid character class range");
                }
                _ => {}
            }
        }
    }

    fn class_atom(&mut self) -> Check<ClassAtom> {
        let Some(c) = self.peek() else {
            return Err("Invalid regular expression: unterminated character class");
        };
        if c != '\\' {
            self.pos += c.len_utf8();
            return Ok(ClassAtom::Char(c as u32));
        }
        self.pos += 1;
        match self.peek() {
            Some('b') => {
                self.pos += 1;
                Ok(ClassAtom::Char(0x08))
            }
            _ => self.character_escape(true),
        }
    }

    // ----- character classes with the `v` flag -----

    /// ClassSetExpression, including nested classes. `self.pos` is at `[`.
    fn class_set(&mut self) -> Check<()> {
        const BAD: &str = "Invalid regular expression: invalid set operation in character class";
        #[derive(Clone, Copy, PartialEq)]
        enum Op {
            Union,
            Intersection,
            Subtraction,
        }
        struct Level {
            op: Op,
            operands: u32,
            /// An operator has been read and its right operand is due.
            pending: bool,
            /// The last operand, if it can start a range.
            last: Option<u32>,
            /// A range has been read: the class is a union for good, since
            /// a range is not an operand of `&&` or `--`.
            ranged: bool,
            /// `[^`
            negated: bool,
            /// MayContainStrings of the contents read so far.
            strings: bool,
        }
        let mut levels: Vec<Level> = Vec::new();
        loop {
            // Entering a class.
            self.pos += 1;
            let negated = self.eat('^');
            levels.push(Level {
                op: Op::Union,
                operands: 0,
                pending: false,
                last: None,
                ranged: false,
                negated,
                strings: false,
            });
            // Scan operands until a nested class opens or all classes close.
            loop {
                let Some(c) = self.peek() else {
                    return Err("Invalid regular expression: unterminated character class");
                };
                let mut operand: Option<ClassAtom> = None;
                match c {
                    ']' => {
                        self.pos += 1;
                        let level = levels.pop().ok_or(BAD)?;
                        if level.pending {
                            return Err(BAD);
                        }
                        if level.negated && level.strings {
                            return Err(
                                "Invalid regular expression: a negated character class may not contain strings",
                            );
                        }
                        if levels.is_empty() {
                            return Ok(());
                        }
                        operand = Some(if level.strings {
                            ClassAtom::StringSet
                        } else {
                            ClassAtom::Set
                        });
                    }
                    '[' => break,
                    '&' if self.starts_with("&&") => {
                        let level = levels.last_mut().ok_or(BAD)?;
                        let fits =
                            level.op == Op::Intersection || (level.operands == 1 && !level.ranged);
                        if level.pending
                            || level.operands == 0
                            || !fits
                            || self.peek_at(2) == Some(b'&')
                        {
                            return Err(BAD);
                        }
                        level.op = Op::Intersection;
                        level.pending = true;
                        self.pos += 2;
                    }
                    '-' if self.starts_with("--") => {
                        let level = levels.last_mut().ok_or(BAD)?;
                        let fits =
                            level.op == Op::Subtraction || (level.operands == 1 && !level.ranged);
                        if level.pending || level.operands == 0 || !fits {
                            return Err(BAD);
                        }
                        level.op = Op::Subtraction;
                        level.pending = true;
                        self.pos += 2;
                    }
                    '-' => {
                        // ClassSetRange: only between two single characters
                        // of a union.
                        let level = levels.last_mut().ok_or(BAD)?;
                        let Some(low) = level.last else {
                            return Err(BAD);
                        };
                        if level.op != Op::Union {
                            return Err(BAD);
                        }
                        self.pos += 1;
                        let ClassAtom::Char(high) = self.class_set_operand(false)? else {
                            return Err(BAD);
                        };
                        if low > high {
                            return Err(
                                "Invalid regular expression: range out of order in character class",
                            );
                        }
                        if let Some(level) = levels.last_mut() {
                            level.last = None;
                            level.ranged = true;
                        }
                    }
                    _ => operand = Some(self.class_set_operand(false)?),
                }
                if let Some(operand) = operand {
                    let level = levels.last_mut().ok_or(BAD)?;
                    if level.op != Op::Union && !level.pending {
                        return Err(BAD);
                    }
                    level.pending = false;
                    // MayContainStrings: any operand of a union, every
                    // operand of an intersection, the first of a subtraction.
                    let strings = operand == ClassAtom::StringSet;
                    if level.operands == 0 {
                        level.strings = strings;
                    } else {
                        match level.op {
                            Op::Union => level.strings |= strings,
                            Op::Intersection => level.strings &= strings,
                            Op::Subtraction => {}
                        }
                    }
                    level.operands += 1;
                    level.last = match operand {
                        ClassAtom::Char(c) if level.op == Op::Union => Some(c),
                        _ => None,
                    };
                }
            }
            // A nested class is an operand of the level it opens in.
            let level = levels.last_mut().ok_or(BAD)?;
            if level.op != Op::Union && !level.pending {
                return Err(BAD);
            }
        }
    }

    /// ClassSetCharacter, `\q{...}`, or a character class escape. Inside a
    /// `\q{...}` string (`in_string`) only single characters are allowed.
    fn class_set_operand(&mut self, in_string: bool) -> Check<ClassAtom> {
        const BAD: &str = "Invalid regular expression: invalid character in character class";
        let Some(c) = self.peek() else {
            return Err("Invalid regular expression: unterminated character class");
        };
        if c == '\\' {
            self.pos += 1;
            return match self.peek() {
                Some('b') => {
                    self.pos += 1;
                    Ok(ClassAtom::Char(0x08))
                }
                Some('q') => {
                    self.pos += 1;
                    if in_string || !self.eat('{') {
                        return Err(BAD);
                    }
                    // ClassStringDisjunction: alternatives of class characters.
                    // An alternative that is not exactly one character makes
                    // the set one that may contain strings.
                    let mut strings = false;
                    let mut length = 0u32;
                    loop {
                        match self.peek() {
                            None => {
                                return Err(
                                    "Invalid regular expression: unterminated character class",
                                );
                            }
                            Some('}') => {
                                self.pos += 1;
                                strings |= length != 1;
                                return Ok(if strings {
                                    ClassAtom::StringSet
                                } else {
                                    ClassAtom::Set
                                });
                            }
                            Some('|') => {
                                self.pos += 1;
                                strings |= length != 1;
                                length = 0;
                            }
                            Some(_) => {
                                if !matches!(self.class_set_operand(true)?, ClassAtom::Char(_)) {
                                    return Err(BAD);
                                }
                                length = length.saturating_add(1);
                            }
                        }
                    }
                }
                // ClassSetReservedPunctuator
                Some(
                    p @ ('&' | '-' | '!' | '#' | '%' | ',' | ':' | ';' | '<' | '=' | '>' | '@'
                    | '`' | '~'),
                ) => {
                    self.pos += 1;
                    Ok(ClassAtom::Char(p as u32))
                }
                _ => self.character_escape(false),
            };
        }
        // ClassSetSyntaxCharacter
        if matches!(c, '(' | ')' | '[' | ']' | '{' | '}' | '/' | '-' | '|') {
            return Err(BAD);
        }
        // ClassSetReservedDoublePunctuator
        let doubled = self.src[self.pos + c.len_utf8()..].starts_with(c);
        if doubled
            && matches!(
                c,
                '&' | '!'
                    | '#'
                    | '$'
                    | '%'
                    | '*'
                    | '+'
                    | ','
                    | '.'
                    | ':'
                    | ';'
                    | '<'
                    | '='
                    | '>'
                    | '?'
                    | '@'
                    | '^'
                    | '`'
                    | '~'
            )
        {
            return Err(BAD);
        }
        self.pos += c.len_utf8();
        Ok(ClassAtom::Char(c as u32))
    }
}

/// Compares two strings of decimal digits as numbers: is `a` greater?
fn decimal_greater(a: &str, b: &str) -> bool {
    let a = a.trim_start_matches('0');
    let b = b.trim_start_matches('0');
    a.len() > b.len() || (a.len() == b.len() && a > b)
}

#[cfg(test)]
mod tests {
    use super::validate;

    fn ok(pattern: &str, flags: &str) -> bool {
        validate(pattern, flags.contains('u'), flags.contains('v')).is_ok()
    }

    #[test]
    fn accepts() {
        for (pattern, flags) in [
            ("", ""),
            ("a|b|", ""),
            ("(a)(?:b)(?=c)(?!d)(?<=e)(?<!f)", ""),
            ("a*b+?c??d{1}e{1,}f{1,2}?", "u"),
            ("[a-z\\d\\-\\]]", "u"),
            ("[\\d-x]", ""),
            ("\\1(a)", "u"),
            ("\\1", ""),
            ("\\8\\9\\07\\c\\k", ""),
            ("{", ""),
            ("a{", ""),
            ("a{1", ""),
            ("}]", ""),
            ("(?=a)*", ""),
            ("(?<name>a)\\k<name>", ""),
            ("(?<name>a)\\k<name>", "u"),
            ("\\k<name>(?<name>a)", "u"),
            ("(?<a>x)|(?<a>y)", "u"),
            ("(?:(?<a>x)|(?<a>y))\\k<a>", ""),
            ("\\u{1F600}\\u0041\\x41\\cA\\0", "u"),
            ("\\u{110000}", ""),
            ("\\p{Lu}\\P{Script=Greek}", "u"),
            ("\\p{Lu}", ""),
            ("[\\u{1F600}-\\u{1F64F}]", "u"),
            ("[\\uD83D\\uDE00-\\uD83D\\uDE4F]", "u"),
            ("(?i:a)(?-i:b)(?im-s:c)", ""),
            ("[[a-z]&&[aeiou]]", "v"),
            ("[\\p{L}--[a-z]--[A-Z]]", "v"),
            ("[[a-z][0-9]_\\q{abc|d}]", "v"),
            ("[a&b]", "v"),
            ("\\/\\.\\$", "u"),
            ("[\\b]", "u"),
        ] {
            assert!(ok(pattern, flags), "/{pattern}/{flags} should be valid");
        }
    }

    #[test]
    fn rejects() {
        for (pattern, flags) in [
            ("(", ""),
            (")", ""),
            ("a**", ""),
            ("*", ""),
            ("+a", ""),
            ("a{2,1}", ""),
            ("{1}", ""),
            ("^*", ""),
            ("[b-a]", ""),
            ("[a-b--c]", "v"),
            ("[a-b&&c]", "v"),
            ("[a-z&&[aeiou]]", "v"),
            ("[a--b-c]", "v"),
            ("[", ""),
            ("\\", ""),
            ("\\1", "u"),
            ("{", "u"),
            ("{*", "u"),
            ("}?", "u"),
            ("]", "u"),
            ("a{1", "u"),
            ("(?!.){0,}?", "u"),
            ("(?=a)*", "u"),
            ("(?<=a)*", ""),
            ("\\u{110000}", "u"),
            ("\\u{}", "u"),
            ("\\ux", "u"),
            ("\\x1", "u"),
            ("\\c", "u"),
            ("\\-", "u"),
            ("\\a", "u"),
            ("\\00", "u"),
            ("[\\d-x]", "u"),
            ("[\\1]", "u"),
            ("\\p{}", "u"),
            ("\\p{L", "u"),
            ("(?<a>x)(?<a>y)", ""),
            ("(?<a>x)(?<a>y)", "u"),
            ("(?<a>x)|(?:(?<a>y)(?<a>z))", "u"),
            ("(?<1a>x)", ""),
            ("(?<a>x)\\k<b>", ""),
            ("\\k<b>", "u"),
            ("(?<a>x)\\k", ""),
            ("(?i", ""),
            ("(?ii:a)", ""),
            ("(?-:a)", ""),
            ("(?x:a)", ""),
            ("[a&&b&&&c]", "v"),
            ("[a&&b--c]", "v"),
            ("[a b&&c]", "v"),
            ("[a--]", "v"),
            ("[&&a]", "v"),
            ("[a-]", "v"),
            ("[(]", "v"),
            ("[a||b]", "v"),
            ("[z-a]", "v"),
            ("[[a]", "v"),
        ] {
            assert!(!ok(pattern, flags), "/{pattern}/{flags} should be invalid");
        }
    }

    #[test]
    fn deep_nesting_uses_no_call_stack() {
        let depth = 200_000;
        let pattern = format!("{}a{}", "(".repeat(depth), ")".repeat(depth));
        assert!(ok(&pattern, "u"));
        let class = format!("{}a{}", "[".repeat(depth), "]".repeat(depth));
        assert!(ok(&class, "v"));
        assert!(!ok(&"(".repeat(depth), ""));
    }
}

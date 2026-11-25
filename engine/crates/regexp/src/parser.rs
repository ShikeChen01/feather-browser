//! Iterative UTF-16 regular expression parser (ECMA-262 22.2.1 & Annex B.1.2).
//!
//! Recognises all three modes (Annex B, `u`, `v`), validates every early error,
//! evaluates character classes and `v`-mode class set expressions with active
//! modifier flags, and produces a flat arena [`Ast`] using explicit stacks only.

use std::collections::HashMap;

use crate::ast::{AssertionKind, Ast, LocalFlags, LookaroundKind, Node, NodeId};
use crate::charset::{CharSet, MAX_UNICODE, MAX_UTF16};
use crate::types::{Flags, SyntaxError};
use crate::unicode::{self, PropertySpec};

type ParseResult<T> = Result<T, SyntaxError>;

pub(crate) fn parse(pattern: &[u16], flags: Flags) -> ParseResult<Ast> {
    if flags.unicode && flags.unicode_sets {
        return Err(SyntaxError {
            message: "Invalid regular expression flags: 'u' and 'v' cannot both be set",
            offset: 0,
        });
    }
    let unicode_mode = flags.is_unicode_mode();
    let (total_captures, named_groups) = if unicode_mode {
        (0, true)
    } else {
        prescan_annex_b(pattern)
    };
    let mut parser = Parser::new(pattern, flags, total_captures, named_groups);
    parser.run()?;
    Ok(parser.ast)
}

/// Lightweight Annex B (`!u && !v`) pre-scan over `pattern` to count total
/// capturing groups (needed to disambiguate `\123` backreferences vs legacy
/// octal escapes before quantifiers) and detect whether any `(?<name>...)`
/// exists (enabling `[+N]` so `\k` parses as a named backreference).
fn prescan_annex_b(src: &[u16]) -> (u32, bool) {
    let mut i = 0;
    let mut captures = 0u32;
    let mut has_named = false;
    let mut in_class = false;
    while i < src.len() {
        let cu = src[i];
        if cu == b'\\' as u16 {
            i += 2;
            continue;
        }
        if in_class {
            if cu == b']' as u16 {
                in_class = false;
            }
            i += 1;
            continue;
        }
        match cu {
            x if x == b'[' as u16 => {
                in_class = true;
                i += 1;
            }
            x if x == b'(' as u16 => {
                if src.get(i + 1).copied() == Some(b'?' as u16) {
                    if src.get(i + 2).copied() == Some(b'<' as u16) {
                        let next = src.get(i + 3).copied();
                        if next != Some(b'=' as u16) && next != Some(b'!' as u16) {
                            captures = captures.saturating_add(1);
                            has_named = true;
                        }
                    }
                } else {
                    captures = captures.saturating_add(1);
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    (captures, has_named)
}

#[inline]
fn is_lead_surrogate(u: u16) -> bool {
    (0xD800..=0xDBFF).contains(&u)
}

#[inline]
fn is_trail_surrogate(u: u16) -> bool {
    (0xDC00..=0xDFFF).contains(&u)
}

#[inline]
fn combine_surrogates(hi: u16, lo: u16) -> u32 {
    0x10000 + ((u32::from(hi) - 0xD800) << 10) + (u32::from(lo) - 0xDC00)
}

#[inline]
fn is_syntax_character(cp: u32) -> bool {
    matches!(
        cp,
        0x5E // ^
        | 0x24 // $
        | 0x5C // \
        | 0x2E // .
        | 0x2A // *
        | 0x2B // +
        | 0x3F // ?
        | 0x28 // (
        | 0x29 // )
        | 0x5B // [
        | 0x5D // ]
        | 0x7B // {
        | 0x7D // }
        | 0x7C // |
    )
}

#[inline]
fn ascii_digit(u: u16) -> Option<u32> {
    if (b'0' as u16..=b'9' as u16).contains(&u) {
        Some(u32::from(u - b'0' as u16))
    } else {
        None
    }
}

#[inline]
fn hex_digit(u: u16) -> Option<u32> {
    match u {
        0x30..=0x39 => Some(u32::from(u - 0x30)),
        0x41..=0x46 => Some(u32::from(u - 0x41) + 10),
        0x61..=0x66 => Some(u32::from(u - 0x61) + 10),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GroupKind {
    Top,
    Capturing(u32),
    NonCapturing,
    Lookahead,
    NegLookahead,
    Lookbehind,
    NegLookbehind,
}

struct Frame {
    kind: GroupKind,
    id: u32,
    alternative: u32,
    prev_flags: LocalFlags,
    cap_before: u32,
    alternatives: Vec<NodeId>,
    /// Terms in the current alternative: `(node_id, cap_start, cap_end)`.
    terms: Vec<(NodeId, u32, u32)>,
}

/// Parsed atom inside a character class.
enum ClassAtom {
    Char(u32),
    Set(CharSet),
    /// A set with `MayContainStrings == true` (`v` mode only).
    StringSet(CharSet),
}

struct Parser<'a> {
    src: &'a [u16],
    pos: usize,
    unicode: bool,
    sets: bool,
    named_groups: bool,
    /// Pre-scanned total captures (only used in Annex B mode).
    annex_b_total_captures: u32,
    local_flags: LocalFlags,
    group_count: u32,
    max_backreference: u32,
    max_backref_offset: usize,
    stack: Vec<Frame>,
    next_id: u32,
    /// For every disjunction `id` (`0..next_id`), `(parent_id, parent_alt)`.
    /// Entry `0` (Top) stores `(0, 0)`.
    disjunction_parent: Vec<(u32, u32)>,
    /// Map from group name -> index in `ast.group_names`.
    name_to_idx: HashMap<String, usize>,
    /// For duplicate-name validation: per `name_idx`, list of `(disjunction_id, alt_idx)`
    /// where each group with that name was declared.
    name_locations: Vec<Vec<(u32, u32)>>,
    /// Forward/backward named backreferences `(node_id, name, offset)` resolved at EOF.
    pending_named_refs: Vec<(NodeId, String, usize)>,
    ast: Ast,
}

impl<'a> Parser<'a> {
    fn new(src: &'a [u16], flags: Flags, total_captures: u32, named_groups: bool) -> Self {
        Self {
            src,
            pos: 0,
            unicode: flags.is_unicode_mode(),
            sets: flags.unicode_sets,
            named_groups,
            annex_b_total_captures: total_captures,
            local_flags: LocalFlags {
                ignore_case: flags.ignore_case,
                multiline: flags.multiline,
                dot_all: flags.dot_all,
            },
            group_count: 0,
            max_backreference: 0,
            max_backref_offset: 0,
            stack: Vec::new(),
            next_id: 1,
            disjunction_parent: vec![(0, 0)],
            name_to_idx: HashMap::new(),
            name_locations: Vec::new(),
            pending_named_refs: Vec::new(),
            ast: Ast::new(),
        }
    }

    fn err(&self, message: &'static str) -> SyntaxError {
        SyntaxError {
            message,
            offset: self.pos,
        }
    }

    fn err_at(&self, offset: usize, message: &'static str) -> SyntaxError {
        SyntaxError { message, offset }
    }

    #[inline]
    fn peek_u16(&self) -> Option<u16> {
        self.src.get(self.pos).copied()
    }

    #[inline]
    fn peek_u16_at(&self, offset: usize) -> Option<u16> {
        self.src.get(self.pos + offset).copied()
    }

    /// Reads the next character according to `self.unicode` (surrogate pair ->
    /// code point in `u`/`v` mode; single `u16` otherwise), returning `(cp, units_len)`.
    #[inline]
    fn peek_char(&self) -> Option<(u32, usize)> {
        let u = *self.src.get(self.pos)?;
        if self.unicode
            && is_lead_surrogate(u)
            && let Some(&lo) = self.src.get(self.pos + 1)
            && is_trail_surrogate(lo)
        {
            return Some((combine_surrogates(u, lo), 2));
        }
        Some((u32::from(u), 1))
    }

    /// Always decodes surrogate pairs (used for `RegExpIdentifierName` in group names).
    #[inline]
    fn peek_unicode_cp(&self) -> Option<(u32, usize)> {
        let u = *self.src.get(self.pos)?;
        if is_lead_surrogate(u)
            && let Some(&lo) = self.src.get(self.pos + 1)
            && is_trail_surrogate(lo)
        {
            return Some((combine_surrogates(u, lo), 2));
        }
        Some((u32::from(u), 1))
    }

    #[inline]
    fn eat_ascii(&mut self, b: u8) -> bool {
        if self.peek_u16() == Some(u16::from(b)) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    #[inline]
    fn starts_with_ascii(&self, s: &[u8]) -> bool {
        if self.pos + s.len() > self.src.len() {
            return false;
        }
        for (i, &b) in s.iter().enumerate() {
            if self.src[self.pos + i] != u16::from(b) {
                return false;
            }
        }
        true
    }

    fn push_term(&mut self, node: NodeId, cap_start: u32, cap_end: u32) {
        if let Some(frame) = self.stack.last_mut() {
            frame.terms.push((node, cap_start, cap_end));
        }
    }

    fn push_atom(&mut self, node: Node) {
        let id = self.ast.push_node(node);
        self.push_term(id, 0, 0);
    }

    fn finish_alternative(&mut self) {
        let terms = match self.stack.last_mut() {
            Some(f) => std::mem::take(&mut f.terms),
            None => return,
        };
        let alt_node = match terms.len() {
            0 => self.ast.push_node(Node::Empty),
            1 => terms[0].0,
            _ => {
                let ids: Vec<NodeId> = terms.iter().map(|t| t.0).collect();
                let (start, len) = self.ast.push_children(&ids);
                self.ast.push_node(Node::Seq { start, len })
            }
        };
        if let Some(frame) = self.stack.last_mut() {
            frame.alternatives.push(alt_node);
        }
    }

    fn finish_disjunction(&mut self) -> NodeId {
        self.finish_alternative();
        let alts = match self.stack.last_mut() {
            Some(f) => std::mem::take(&mut f.alternatives),
            None => return self.ast.push_node(Node::Empty),
        };
        if alts.len() == 1 {
            alts[0]
        } else {
            let (start, len) = self.ast.push_children(&alts);
            self.ast.push_node(Node::Alt { start, len })
        }
    }

    fn apply_quantifier(&mut self, min: u64, max: Option<u64>, greedy: bool) {
        if let Some(frame) = self.stack.last_mut()
            && let Some((body, cap_start, cap_end)) = frame.terms.pop()
        {
            let q = self.ast.push_node(Node::Quantifier {
                body,
                min,
                max,
                greedy,
                cap_start,
                cap_end,
            });
            frame.terms.push((q, cap_start, cap_end));
        }
    }

    fn run(&mut self) -> ParseResult<()> {
        self.stack.push(Frame {
            kind: GroupKind::Top,
            id: 0,
            alternative: 0,
            prev_flags: self.local_flags,
            cap_before: 0,
            alternatives: Vec::new(),
            terms: Vec::new(),
        });

        let mut quantifiable = false;
        while let Some((cp, len)) = self.peek_char() {
            match cp {
                0x7C => {
                    // '|'
                    self.pos += 1;
                    self.finish_alternative();
                    if let Some(frame) = self.stack.last_mut() {
                        frame.alternative += 1;
                    }
                    quantifiable = false;
                }
                0x5E => {
                    // '^'
                    self.pos += 1;
                    let flags = self.local_flags;
                    self.push_atom(Node::Assertion {
                        kind: AssertionKind::StartOfLine,
                        flags,
                    });
                    quantifiable = false;
                }
                0x24 => {
                    // '$'
                    self.pos += 1;
                    let flags = self.local_flags;
                    self.push_atom(Node::Assertion {
                        kind: AssertionKind::EndOfLine,
                        flags,
                    });
                    quantifiable = false;
                }
                0x2E => {
                    // '.'
                    self.pos += 1;
                    let dot_all = self.local_flags.dot_all;
                    self.push_atom(Node::Dot { dot_all });
                    quantifiable = true;
                }
                0x28 => {
                    // '('
                    self.open_group()?;
                    quantifiable = false;
                }
                0x29 => {
                    // ')'
                    if self.stack.len() <= 1 {
                        return Err(self.err("Invalid regular expression: unmatched ')'"));
                    }
                    self.pos += 1;
                    let body = self.finish_disjunction();
                    let frame = self.stack.pop().unwrap();
                    self.local_flags = frame.prev_flags;
                    let wrapped = match frame.kind {
                        GroupKind::Capturing(g) => {
                            self.ast.push_node(Node::Capture { group: g, body })
                        }
                        GroupKind::NonCapturing => body,
                        GroupKind::Lookahead => self.ast.push_node(Node::Lookaround {
                            kind: LookaroundKind::Lookahead,
                            body,
                        }),
                        GroupKind::NegLookahead => self.ast.push_node(Node::Lookaround {
                            kind: LookaroundKind::NegLookahead,
                            body,
                        }),
                        GroupKind::Lookbehind => self.ast.push_node(Node::Lookaround {
                            kind: LookaroundKind::Lookbehind,
                            body,
                        }),
                        GroupKind::NegLookbehind => self.ast.push_node(Node::Lookaround {
                            kind: LookaroundKind::NegLookbehind,
                            body,
                        }),
                        GroupKind::Top => body,
                    };
                    let cap_start = frame.cap_before + 1;
                    let cap_end = self.group_count + 1;
                    self.push_term(wrapped, cap_start, cap_end);
                    quantifiable = match frame.kind {
                        // Annex B allows quantified lookaheads without `u`.
                        GroupKind::Lookahead | GroupKind::NegLookahead => !self.unicode,
                        GroupKind::Lookbehind | GroupKind::NegLookbehind => false,
                        _ => true,
                    };
                }
                0x2A => {
                    // '*'
                    if !quantifiable {
                        return Err(self.err("Invalid regular expression: nothing to repeat"));
                    }
                    self.pos += 1;
                    let greedy = !self.eat_ascii(b'?');
                    self.apply_quantifier(0, None, greedy);
                    quantifiable = false;
                }
                0x2B => {
                    // '+'
                    if !quantifiable {
                        return Err(self.err("Invalid regular expression: nothing to repeat"));
                    }
                    self.pos += 1;
                    let greedy = !self.eat_ascii(b'?');
                    self.apply_quantifier(1, None, greedy);
                    quantifiable = false;
                }
                0x3F => {
                    // '?'
                    if !quantifiable {
                        return Err(self.err("Invalid regular expression: nothing to repeat"));
                    }
                    self.pos += 1;
                    let greedy = !self.eat_ascii(b'?');
                    self.apply_quantifier(0, Some(1), greedy);
                    quantifiable = false;
                }
                0x7B => {
                    // '{'
                    match self.braced_quantifier()? {
                        Some((end, min, max)) => {
                            if !quantifiable {
                                return Err(
                                    self.err("Invalid regular expression: nothing to repeat")
                                );
                            }
                            self.pos = end;
                            let greedy = !self.eat_ascii(b'?');
                            self.apply_quantifier(min, max, greedy);
                            quantifiable = false;
                        }
                        None => {
                            if self.unicode {
                                return Err(
                                    self.err("Invalid regular expression: incomplete quantifier")
                                );
                            }
                            self.pos += 1;
                            let ic = self.local_flags.ignore_case;
                            self.push_atom(Node::Char {
                                cp: 0x7B,
                                ignore_case: ic,
                            });
                            quantifiable = true;
                        }
                    }
                }
                0x7D | 0x5D => {
                    // '}' | ']'
                    if self.unicode {
                        return Err(
                            self.err("Invalid regular expression: lone quantifier bracket")
                        );
                    }
                    self.pos += 1;
                    let ic = self.local_flags.ignore_case;
                    self.push_atom(Node::Char {
                        cp,
                        ignore_case: ic,
                    });
                    quantifiable = true;
                }
                0x5B => {
                    // '['
                    let cs = if self.sets {
                        self.class_set()?
                    } else {
                        self.class_ranges()?
                    };
                    let idx = self.ast.push_charset(cs);
                    let ic = self.local_flags.ignore_case;
                    self.push_atom(Node::CharSet {
                        idx,
                        ignore_case: ic,
                    });
                    quantifiable = true;
                }
                0x5C => {
                    // '\\'
                    quantifiable = self.atom_escape()?;
                }
                _ => {
                    self.pos += len;
                    let ic = self.local_flags.ignore_case;
                    self.push_atom(Node::Char {
                        cp,
                        ignore_case: ic,
                    });
                    quantifiable = true;
                }
            }
        }

        if self.stack.len() != 1 {
            return Err(self.err("Invalid regular expression: unterminated group"));
        }
        if self.unicode && self.max_backreference > self.group_count {
            return Err(self.err_at(
                self.max_backref_offset,
                "Invalid regular expression: backreference to a group that does not exist",
            ));
        }

        // Resolve named backreferences.
        let pending = std::mem::take(&mut self.pending_named_refs);
        for (node_id, name, offset) in pending {
            let Some(&name_idx) = self.name_to_idx.get(&name) else {
                return Err(self.err_at(
                    offset,
                    "Invalid regular expression: reference to an undefined named group",
                ));
            };
            if let Node::NamedBackref {
                name_idx: ref mut slot,
                ..
            } = self.ast.nodes[node_id as usize]
            {
                *slot = name_idx as u32;
            }
        }

        self.ast.root = self.finish_disjunction();
        self.ast.group_count = self.group_count as usize;
        Ok(())
    }

    /// Parses `{n}`, `{n,}` or `{n,m}` at `self.pos`.
    /// Returns `Ok(Some((end_pos, min, max)))` or `Ok(None)` if not syntactically a braced quantifier.
    fn braced_quantifier(&self) -> ParseResult<Option<(usize, u64, Option<u64>)>> {
        let mut p = self.pos + 1;
        let min_start = p;
        while p < self.src.len() && ascii_digit(self.src[p]).is_some() {
            p += 1;
        }
        if p == min_start {
            return Ok(None);
        }
        let min_slice = &self.src[min_start..p];
        if self.src.get(p).copied() == Some(b',' as u16) {
            p += 1;
            let max_start = p;
            while p < self.src.len() && ascii_digit(self.src[p]).is_some() {
                p += 1;
            }
            if self.src.get(p).copied() != Some(b'}' as u16) {
                return Ok(None);
            }
            let max_slice = &self.src[max_start..p];
            if !max_slice.is_empty() && decimal_greater_u16(min_slice, max_slice) {
                return Err(
                    self.err("Invalid regular expression: numbers out of order in quantifier")
                );
            }
            let min = parse_u64_saturating(min_slice);
            let max = if max_slice.is_empty() {
                None
            } else {
                Some(parse_u64_saturating(max_slice))
            };
            return Ok(Some((p + 1, min, max)));
        }
        if self.src.get(p).copied() != Some(b'}' as u16) {
            return Ok(None);
        }
        let min = parse_u64_saturating(min_slice);
        Ok(Some((p + 1, min, Some(min))))
    }

    fn open_group(&mut self) -> ParseResult<()> {
        let prev_flags = self.local_flags;
        let cap_before = self.group_count;
        self.pos += 1;
        let kind = if self.peek_u16() == Some(b'?' as u16) {
            if self.starts_with_ascii(b"?:") {
                self.pos += 2;
                GroupKind::NonCapturing
            } else if self.starts_with_ascii(b"?=") {
                self.pos += 2;
                GroupKind::Lookahead
            } else if self.starts_with_ascii(b"?!") {
                self.pos += 2;
                GroupKind::NegLookahead
            } else if self.starts_with_ascii(b"?<=") {
                self.pos += 3;
                GroupKind::Lookbehind
            } else if self.starts_with_ascii(b"?<!") {
                self.pos += 3;
                GroupKind::NegLookbehind
            } else if self.starts_with_ascii(b"?<") {
                self.pos += 2;
                let name = self.group_name()?;
                self.group_count = self
                    .group_count
                    .checked_add(1)
                    .ok_or_else(|| self.err("Invalid regular expression: too many groups"))?;
                let g = self.group_count;
                self.declare_group(name, g as usize)?;
                GroupKind::Capturing(g)
            } else {
                self.pos += 1;
                let new_flags = self.modifiers(prev_flags)?;
                self.local_flags = new_flags;
                GroupKind::NonCapturing
            }
        } else {
            self.group_count = self
                .group_count
                .checked_add(1)
                .ok_or_else(|| self.err("Invalid regular expression: too many groups"))?;
            GroupKind::Capturing(self.group_count)
        };

        let parent = self
            .stack
            .last()
            .map(|f| (f.id, f.alternative))
            .unwrap_or((0, 0));
        let id = self.next_id;
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or_else(|| self.err("Invalid regular expression: too many groups"))?;
        self.disjunction_parent.push(parent);
        self.stack.push(Frame {
            kind,
            id,
            alternative: 0,
            prev_flags,
            cap_before,
            alternatives: Vec::new(),
            terms: Vec::new(),
        });
        Ok(())
    }

    /// Parses `ims-ims:` after `(?` and returns the updated `LocalFlags`.
    fn modifiers(&mut self, mut flags: LocalFlags) -> ParseResult<LocalFlags> {
        let mut seen = 0u8;
        let mut count = [0usize; 2];
        let mut part = 0usize;
        loop {
            let bit = match self.peek_u16() {
                Some(0x69) => 1u8, // 'i'
                Some(0x6D) => 2u8, // 'm'
                Some(0x73) => 4u8, // 's'
                Some(0x2D) if part == 0 => {
                    // '-'
                    self.pos += 1;
                    part = 1;
                    continue;
                }
                Some(0x3A) => {
                    // ':'
                    self.pos += 1;
                    break;
                }
                _ => return Err(self.err("Invalid regular expression: invalid group")),
            };
            if seen & bit != 0 {
                return Err(self.err("Invalid regular expression: repeated modifier flag"));
            }
            seen |= bit;
            count[part] += 1;
            let val = part == 0;
            match bit {
                1 => flags.ignore_case = val,
                2 => flags.multiline = val,
                4 => flags.dot_all = val,
                _ => {}
            }
            self.pos += 1;
        }
        if part == 1 && count[0] == 0 && count[1] == 0 {
            return Err(self.err("Invalid regular expression: empty modifiers"));
        }
        Ok(flags)
    }

    /// Parses a capture group name up to and including `>`.
    fn group_name(&mut self) -> ParseResult<String> {
        const BAD: &str = "Invalid regular expression: invalid capture group name";
        let mut name = String::new();
        loop {
            let (cp, len) = self.peek_unicode_cp().ok_or_else(|| self.err(BAD))?;
            let decoded = if cp == b'\\' as u32 {
                self.pos += 1;
                if !self.eat_ascii(b'u') {
                    return Err(self.err(BAD));
                }
                self.unicode_escape_body(true).ok_or_else(|| self.err(BAD))?
            } else if cp == b'>' as u32 {
                self.pos += 1;
                break;
            } else {
                self.pos += len;
                cp
            };
            let valid = if name.is_empty() {
                unicode::is_ident_start(decoded)
            } else {
                unicode::is_ident_part(decoded)
            };
            if !valid {
                return Err(self.err(BAD));
            }
            let ch = char::from_u32(decoded).ok_or_else(|| self.err(BAD))?;
            name.push(ch);
        }
        if name.is_empty() {
            return Err(self.err(BAD));
        }
        Ok(name)
    }

    /// Validates and records a named capturing group in O(1) memory per group.
    fn declare_group(&mut self, name: String, group_index: usize) -> ParseResult<()> {
        let loc = self
            .stack
            .last()
            .map(|f| (f.id, f.alternative))
            .unwrap_or((0, 0));
        if let Some(&idx) = self.name_to_idx.get(&name) {
            for &other_loc in &self.name_locations[idx] {
                if !self.locations_in_separate_alternatives(loc, other_loc) {
                    return Err(
                        self.err("Invalid regular expression: duplicate capture group name")
                    );
                }
            }
            self.name_locations[idx].push(loc);
            self.ast.group_names[idx].1.push(group_index);
        } else {
            let idx = self.ast.group_names.len();
            self.name_to_idx.insert(name.clone(), idx);
            self.ast.group_names.push((name, vec![group_index]));
            self.name_locations.push(vec![loc]);
        }
        Ok(())
    }

    /// Returns true iff `a` and `b` lie in different alternatives of their lowest
    /// common enclosing disjunction. Iterative O(depth) walk using `disjunction_parent`.
    fn locations_in_separate_alternatives(&self, mut a: (u32, u32), mut b: (u32, u32)) -> bool {
        while a.0 != b.0 {
            if a.0 > b.0 {
                a = self.disjunction_parent[a.0 as usize];
            } else {
                b = self.disjunction_parent[b.0 as usize];
            }
        }
        a.1 != b.1
    }

    /// Parses the body of `\u`: `XXXX` or `{X...}` (when `braces`), combining
    /// a surrogate pair of two `\uXXXX` escapes when `braces` is true.
    fn unicode_escape_body(&mut self, braces: bool) -> Option<u32> {
        if braces && self.peek_u16() == Some(b'{' as u16) {
            let mut p = self.pos + 1;
            let mut value = 0u32;
            let mut digits = 0usize;
            while let Some(d) = self.src.get(p).and_then(|&u| hex_digit(u)) {
                value = value.checked_mul(16)?.checked_add(d)?;
                if value > MAX_UNICODE {
                    return None;
                }
                p += 1;
                digits += 1;
            }
            if digits == 0 || self.src.get(p).copied() != Some(b'}' as u16) {
                return None;
            }
            self.pos = p + 1;
            return Some(value);
        }
        let high = self.hex4(self.pos)?;
        self.pos += 4;
        if braces
            && (0xD800..0xDC00).contains(&high)
            && self.starts_with_ascii(b"\\u")
            && let Some(low) = self.hex4(self.pos + 2)
            && (0xDC00..0xE000).contains(&low)
        {
            self.pos += 6;
            return Some(combine_surrogates(high as u16, low as u16));
        }
        Some(high)
    }

    fn hex4(&self, at: usize) -> Option<u32> {
        let mut value = 0u32;
        for i in 0..4 {
            value = value * 16 + hex_digit(*self.src.get(at + i)?)?;
        }
        Some(value)
    }

    /// Parses an escape outside a character class (`self.pos` is at `\`).
    /// Pushes the resulting AST term and returns whether it may be quantified.
    fn atom_escape(&mut self) -> ParseResult<bool> {
        let esc_offset = self.pos;
        self.pos += 1;
        let Some((cp, _)) = self.peek_char() else {
            return Err(self.err("Invalid regular expression: \\ at end of pattern"));
        };
        let ic = self.local_flags.ignore_case;
        match cp {
            0x62 => {
                // \b
                self.pos += 1;
                let flags = self.local_flags;
                self.push_atom(Node::Assertion {
                    kind: AssertionKind::WordBoundary,
                    flags,
                });
                Ok(false)
            }
            0x42 => {
                // \B
                self.pos += 1;
                let flags = self.local_flags;
                self.push_atom(Node::Assertion {
                    kind: AssertionKind::NotWordBoundary,
                    flags,
                });
                Ok(false)
            }
            0x31..=0x39 => {
                // '1'..='9': decimal backreference, or Annex B legacy octal / identity escape
                let start = self.pos;
                let mut end = start;
                while end < self.src.len() && ascii_digit(self.src[end]).is_some() {
                    end += 1;
                }
                let value = parse_u32_saturating(&self.src[start..end]);
                if self.unicode {
                    self.pos = end;
                    if value > self.max_backreference {
                        self.max_backreference = value;
                        self.max_backref_offset = esc_offset;
                    }
                    self.push_atom(Node::Backref {
                        group: value,
                        ignore_case: ic,
                    });
                    Ok(true)
                } else if value <= self.annex_b_total_captures {
                    self.pos = end;
                    self.push_atom(Node::Backref {
                        group: value,
                        ignore_case: ic,
                    });
                    Ok(true)
                } else {
                    // Annex B: not a valid backreference -> legacy octal (1..7) or non-octal (8, 9).
                    let ch = if cp >= b'8' as u32 {
                        self.pos += 1;
                        cp
                    } else {
                        self.legacy_octal()
                    };
                    self.push_atom(Node::Char {
                        cp: ch,
                        ignore_case: ic,
                    });
                    Ok(true)
                }
            }
            0x6B => {
                // \k
                self.pos += 1;
                if self.named_groups {
                    if !self.eat_ascii(b'<') {
                        return Err(
                            self.err("Invalid regular expression: invalid named reference")
                        );
                    }
                    let name = self.group_name()?;
                    let node_id = self.ast.push_node(Node::NamedBackref {
                        name_idx: 0,
                        ignore_case: ic,
                    });
                    self.pending_named_refs.push((node_id, name, esc_offset));
                    self.push_term(node_id, 0, 0);
                } else {
                    self.push_atom(Node::Char {
                        cp: b'k' as u32,
                        ignore_case: ic,
                    });
                }
                Ok(true)
            }
            _ => {
                match self.character_escape(false)? {
                    ClassAtom::Char(c) => {
                        self.push_atom(Node::Char {
                            cp: c,
                            ignore_case: ic,
                        });
                    }
                    ClassAtom::Set(mut cs) | ClassAtom::StringSet(mut cs) => {
                        // Standalone escapes outside `[...]`:
                        // In `v` mode, `character_escape` already applied `close_case_fold`
                        // to leaves and complements. In `u` / non-`u` mode, close here
                        // (for `\P` in `u` mode, raw_complement was taken first and closing
                        // here matches ECMA-262 `\P{Lowercase}` under `iu`).
                        if ic && !self.sets {
                            cs.close_case_fold(self.unicode);
                        }
                        let idx = self.ast.push_charset(cs);
                        self.push_atom(Node::CharSet {
                            idx,
                            ignore_case: ic,
                        });
                    }
                }
                Ok(true)
            }
        }
    }

    /// Parses `CharacterClassEscape` or `CharacterEscape` when `self.pos` is just
    /// past `\` and the escape is neither `\b`/`\B` (outside class), a backreference,
    /// nor `\k` (outside class).
    fn character_escape(&mut self, in_class: bool) -> ParseResult<ClassAtom> {
        const BAD: &str = "Invalid regular expression: invalid escape";
        let Some((cp, len)) = self.peek_char() else {
            return Err(self.err("Invalid regular expression: \\ at end of pattern"));
        };
        let ic = self.local_flags.ignore_case;
        self.pos += len;
        match cp {
            0x64 => {
                // \d
                let mut cs = CharSet::digits();
                if self.sets && ic {
                    cs.close_case_fold(true);
                }
                Ok(ClassAtom::Set(cs))
            }
            0x44 => {
                // \D
                let mut cs = CharSet::digits();
                cs.character_complement(self.unicode, ic);
                Ok(ClassAtom::Set(cs))
            }
            0x73 => {
                // \s
                let mut cs = CharSet::whitespace();
                if self.sets && ic {
                    cs.close_case_fold(true);
                }
                Ok(ClassAtom::Set(cs))
            }
            0x53 => {
                // \S
                let mut cs = CharSet::whitespace();
                cs.character_complement(self.unicode, ic);
                Ok(ClassAtom::Set(cs))
            }
            0x77 => {
                // \w
                let mut cs = CharSet::word();
                if self.sets && ic {
                    cs.close_case_fold(true);
                }
                Ok(ClassAtom::Set(cs))
            }
            0x57 => {
                // \W
                let mut cs = CharSet::word();
                cs.character_complement(self.unicode, ic);
                Ok(ClassAtom::Set(cs))
            }
            0x70 | 0x50 if self.unicode => {
                // \p{...} | \P{...}
                let negated = cp == 0x50;
                let spec = self.property_expression()?;
                if spec.is_string_property() {
                    if !self.sets || negated {
                        return Err(
                            self.err("Invalid regular expression: invalid property name")
                        );
                    }
                    let mut cs = CharSet::from_property(spec);
                    if ic {
                        cs.close_case_fold(true);
                    }
                    return Ok(ClassAtom::StringSet(cs));
                }
                let mut cs = CharSet::from_property(spec);
                if negated {
                    if self.sets {
                        // In `v` mode, `\P` applies MaybeSimpleCaseFolding before CharacterComplement.
                        cs.character_complement(true, ic);
                    } else {
                        // In `u` mode, `\P` is raw set complement BEFORE case folding.
                        cs.raw_complement(MAX_UNICODE);
                    }
                } else if self.sets && ic {
                    cs.close_case_fold(true);
                }
                Ok(ClassAtom::Set(cs))
            }
            0x66 => Ok(ClassAtom::Char(0x0C)), // \f
            0x6E => Ok(ClassAtom::Char(0x0A)), // \n
            0x72 => Ok(ClassAtom::Char(0x0D)), // \r
            0x74 => Ok(ClassAtom::Char(0x09)), // \t
            0x76 => Ok(ClassAtom::Char(0x0B)), // \v
            0x63 => {
                // \c
                match self.peek_u16() {
                    Some(u) if u < 128 && (u as u8).is_ascii_alphabetic() => {
                        self.pos += 1;
                        return Ok(ClassAtom::Char(u32::from(u) % 32));
                    }
                    Some(u)
                        if !self.unicode
                            && in_class
                            && u < 128
                            && ((u as u8).is_ascii_digit() || u == b'_' as u16) =>
                    {
                        self.pos += 1;
                        return Ok(ClassAtom::Char(u32::from(u) % 32));
                    }
                    _ => {}
                }
                if self.unicode {
                    return Err(self.err(BAD));
                }
                // Annex B: backslash stands for itself and `c` is rescanned.
                self.pos -= 1;
                Ok(ClassAtom::Char(b'\\' as u32))
            }
            0x30 => {
                // \0
                if self.peek_u16().is_none_or(|u| ascii_digit(u).is_none()) {
                    return Ok(ClassAtom::Char(0));
                }
                if self.unicode {
                    return Err(
                        self.err("Invalid regular expression: invalid decimal escape")
                    );
                }
                self.pos -= 1;
                Ok(ClassAtom::Char(self.legacy_octal()))
            }
            0x31..=0x39 => {
                // Only reachable inside a character class.
                if self.unicode {
                    return Err(self.err("Invalid regular expression: invalid class escape"));
                }
                self.pos -= 1;
                if cp >= b'8' as u32 {
                    self.pos += 1;
                    return Ok(ClassAtom::Char(cp));
                }
                Ok(ClassAtom::Char(self.legacy_octal()))
            }
            0x78 => {
                // \xHH
                let hi = self.peek_u16_at(0).and_then(hex_digit);
                let lo = self.peek_u16_at(1).and_then(hex_digit);
                match (hi, lo) {
                    (Some(hi), Some(lo)) => {
                        self.pos += 2;
                        Ok(ClassAtom::Char(hi * 16 + lo))
                    }
                    _ if self.unicode => Err(self.err(BAD)),
                    _ => Ok(ClassAtom::Char(b'x' as u32)),
                }
            }
            0x75 => {
                // \uXXXX or \u{X...}
                let saved = self.pos;
                match self.unicode_escape_body(self.unicode) {
                    Some(c) => Ok(ClassAtom::Char(c)),
                    None if self.unicode => {
                        Err(self.err("Invalid regular expression: invalid Unicode escape"))
                    }
                    None => {
                        self.pos = saved;
                        Ok(ClassAtom::Char(b'u' as u32))
                    }
                }
            }
            0x2D if self.unicode && in_class => Ok(ClassAtom::Char(b'-' as u32)),
            _ => {
                if self.unicode {
                    if is_syntax_character(cp) || cp == b'/' as u32 {
                        return Ok(ClassAtom::Char(cp));
                    }
                    return Err(self.err(BAD));
                }
                if cp == b'k' as u32 && self.named_groups {
                    return Err(self.err(BAD));
                }
                Ok(ClassAtom::Char(cp))
            }
        }
    }

    /// Up to three octal digits with value <= 0o377 (Annex B).
    fn legacy_octal(&mut self) -> u32 {
        let mut value = 0u32;
        let mut count = 0u32;
        while let Some(u) = self.peek_u16() {
            if !(b'0' as u16..=b'7' as u16).contains(&u) {
                break;
            }
            let next = value * 8 + u32::from(u - b'0' as u16);
            if count == 3 || next > 0o377 {
                break;
            }
            value = next;
            count += 1;
            self.pos += 1;
        }
        value
    }

    /// Parses `{Name}` or `{Name=Value}` after `\p` or `\P`.
    fn property_expression(&mut self) -> ParseResult<PropertySpec> {
        const BAD: &str = "Invalid regular expression: invalid property name";
        if !self.eat_ascii(b'{') {
            return Err(self.err(BAD));
        }
        let mut lhs = String::new();
        let mut rhs: Option<String> = None;
        loop {
            match self.peek_u16() {
                Some(u) if u < 128 && ((u as u8).is_ascii_alphanumeric() || u == b'_' as u16) => {
                    let ch = (u as u8) as char;
                    if let Some(ref mut r) = rhs {
                        r.push(ch);
                    } else {
                        lhs.push(ch);
                    }
                }
                Some(0x3D) if rhs.is_none() && !lhs.is_empty() => {
                    // '='
                    rhs = Some(String::new());
                }
                Some(0x7D) => {
                    // '}'
                    self.pos += 1;
                    break;
                }
                _ => return Err(self.err(BAD)),
            }
            self.pos += 1;
        }
        let spec = match rhs {
            Some(val) => unicode::lookup_property(Some(&lhs), &val),
            None => unicode::lookup_property(None, &lhs),
        };
        spec.ok_or_else(|| self.err(BAD))
    }

    // ----- character classes without the `v` flag -----

    fn class_ranges(&mut self) -> ParseResult<CharSet> {
        const UNTERMINATED: &str = "Invalid regular expression: unterminated character class";
        self.pos += 1; // skip '['
        let negated = self.eat_ascii(b'^');
        let mut acc = CharSet::empty();

        loop {
            match self.peek_u16() {
                None => return Err(self.err(UNTERMINATED)),
                Some(0x5D) => {
                    // ']'
                    self.pos += 1;
                    break;
                }
                Some(_) => {}
            }
            let low = self.class_atom()?;
            if self.peek_u16() != Some(b'-' as u16) || self.peek_u16_at(1) == Some(b']' as u16) {
                match low {
                    ClassAtom::Char(c) => acc.ranges.push((c, c)),
                    ClassAtom::Set(s) | ClassAtom::StringSet(s) => {
                        acc.ranges.extend_from_slice(&s.ranges);
                    }
                }
                continue;
            }
            self.pos += 1; // skip '-'
            if self.peek_u16().is_none() {
                return Err(self.err(UNTERMINATED));
            }
            let high = self.class_atom()?;
            match (low, high) {
                (ClassAtom::Char(a), ClassAtom::Char(b)) => {
                    if a > b {
                        return Err(self.err(
                            "Invalid regular expression: range out of order in character class",
                        ));
                    }
                    acc.ranges.push((a, b));
                }
                _ if self.unicode => {
                    return Err(
                        self.err("Invalid regular expression: invalid character class range")
                    );
                }
                (low_atom, high_atom) => {
                    // Annex B: class escape as range endpoint -> union of low, '-', high.
                    match low_atom {
                        ClassAtom::Char(c) => acc.ranges.push((c, c)),
                        ClassAtom::Set(s) | ClassAtom::StringSet(s) => {
                            acc.ranges.extend_from_slice(&s.ranges);
                        }
                    }
                    acc.ranges.push((b'-' as u32, b'-' as u32));
                    match high_atom {
                        ClassAtom::Char(c) => acc.ranges.push((c, c)),
                        ClassAtom::Set(s) | ClassAtom::StringSet(s) => {
                            acc.ranges.extend_from_slice(&s.ranges);
                        }
                    }
                }
            }
        }

        acc.normalize();
        if self.local_flags.ignore_case {
            acc.close_case_fold(self.unicode);
        }
        if negated {
            acc.raw_complement(if self.unicode { MAX_UNICODE } else { MAX_UTF16 });
        }
        Ok(acc)
    }

    fn class_atom(&mut self) -> ParseResult<ClassAtom> {
        let Some((cp, len)) = self.peek_char() else {
            return Err(self.err("Invalid regular expression: unterminated character class"));
        };
        if cp != b'\\' as u32 {
            self.pos += len;
            return Ok(ClassAtom::Char(cp));
        }
        self.pos += 1;
        match self.peek_u16() {
            Some(0x62) => {
                // \b inside class is backspace U+0008
                self.pos += 1;
                Ok(ClassAtom::Char(0x08))
            }
            _ => self.character_escape(true),
        }
    }

    // ----- character classes with the `v` flag -----

    /// Iterative parser and evaluator for `ClassSetExpression` (`v` flag).
    fn class_set(&mut self) -> ParseResult<CharSet> {
        const BAD: &str = "Invalid regular expression: invalid set operation in character class";
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Op {
            Union,
            Intersection,
            Subtraction,
        }
        struct Level {
            op: Op,
            operands: u32,
            pending: bool,
            last: Option<u32>,
            ranged: bool,
            negated: bool,
            strings: bool,
            acc: CharSet,
        }

        let ic = self.local_flags.ignore_case;
        let mut levels: Vec<Level> = Vec::new();
        loop {
            // Entering a class '['.
            self.pos += 1;
            let negated = self.eat_ascii(b'^');
            levels.push(Level {
                op: Op::Union,
                operands: 0,
                pending: false,
                last: None,
                ranged: false,
                negated,
                strings: false,
                acc: CharSet::empty(),
            });

            loop {
                let Some(u) = self.peek_u16() else {
                    return Err(
                        self.err("Invalid regular expression: unterminated character class")
                    );
                };
                let mut operand: Option<ClassAtom> = None;
                match u {
                    0x5D => {
                        // ']'
                        self.pos += 1;
                        let mut level = levels.pop().ok_or_else(|| self.err(BAD))?;
                        if level.pending {
                            return Err(self.err(BAD));
                        }
                        if level.negated && level.strings {
                            return Err(self.err(
                                "Invalid regular expression: a negated character class may not contain strings",
                            ));
                        }
                        level.acc.normalize();
                        if level.negated {
                            // In `v` mode every leaf was already case-fold closed if `ic`,
                            // so `acc` is already closed; raw complement preserves closure.
                            level.acc.raw_complement(MAX_UNICODE);
                        }
                        if levels.is_empty() {
                            return Ok(level.acc);
                        }
                        operand = Some(if level.strings {
                            ClassAtom::StringSet(level.acc)
                        } else {
                            ClassAtom::Set(level.acc)
                        });
                    }
                    0x5B => break, // nested '['
                    0x26 if self.starts_with_ascii(b"&&") => {
                        let level = levels.last_mut().ok_or_else(|| self.err(BAD))?;
                        let fits =
                            level.op == Op::Intersection || (level.operands == 1 && !level.ranged);
                        if level.pending
                            || level.operands == 0
                            || !fits
                            || self.peek_u16_at(2) == Some(b'&' as u16)
                        {
                            return Err(self.err(BAD));
                        }
                        level.op = Op::Intersection;
                        level.pending = true;
                        level.acc.normalize();
                        self.pos += 2;
                    }
                    0x2D if self.starts_with_ascii(b"--") => {
                        let level = levels.last_mut().ok_or_else(|| self.err(BAD))?;
                        let fits =
                            level.op == Op::Subtraction || (level.operands == 1 && !level.ranged);
                        if level.pending || level.operands == 0 || !fits {
                            return Err(self.err(BAD));
                        }
                        level.op = Op::Subtraction;
                        level.pending = true;
                        level.acc.normalize();
                        self.pos += 2;
                    }
                    0x2D => {
                        // '-' range inside Union
                        let level = levels.last_mut().ok_or_else(|| self.err(BAD))?;
                        let Some(low) = level.last else {
                            return Err(self.err(BAD));
                        };
                        if level.op != Op::Union {
                            return Err(self.err(BAD));
                        }
                        self.pos += 1;
                        let ClassAtom::Char(high) = self.class_set_operand(false)? else {
                            return Err(self.err(BAD));
                        };
                        if low > high {
                            return Err(self.err(
                                "Invalid regular expression: range out of order in character class",
                            ));
                        }
                        let mut range_cs = CharSet::range(low, high);
                        if ic {
                            range_cs.close_case_fold(true);
                        }
                        if let Some(level) = levels.last_mut() {
                            level.acc.ranges.extend_from_slice(&range_cs.ranges);
                            level.last = None;
                            level.ranged = true;
                        }
                    }
                    _ => {
                        operand = Some(self.class_set_operand(false)?);
                    }
                }

                if let Some(operand) = operand {
                    let level = levels.last_mut().ok_or_else(|| self.err(BAD))?;
                    if level.op != Op::Union && !level.pending {
                        return Err(self.err(BAD));
                    }
                    level.pending = false;

                    let (is_string_set, last_char, rhs_cs) = match operand {
                        ClassAtom::Char(c) => {
                            let mut cs = CharSet::single(c);
                            if ic {
                                cs.close_case_fold(true);
                            }
                            (false, Some(c), cs)
                        }
                        ClassAtom::Set(cs) => (false, None, cs),
                        ClassAtom::StringSet(cs) => (true, None, cs),
                    };

                    if level.operands == 0 {
                        level.strings = is_string_set;
                        level.acc = rhs_cs;
                    } else {
                        match level.op {
                            Op::Union => {
                                level.strings |= is_string_set;
                                level.acc.ranges.extend_from_slice(&rhs_cs.ranges);
                                if !rhs_cs.strings.is_empty() {
                                    level.acc.strings.extend(rhs_cs.strings);
                                }
                            }
                            Op::Intersection => {
                                level.strings &= is_string_set;
                                level.acc.normalize();
                                level.acc.intersect_with(&rhs_cs);
                            }
                            Op::Subtraction => {
                                // MayContainStrings(A -- B) = MayContainStrings(A)
                                level.acc.normalize();
                                level.acc.subtract_with(&rhs_cs);
                            }
                        }
                    }
                    level.operands += 1;
                    level.last = if level.op == Op::Union {
                        last_char
                    } else {
                        None
                    };
                }
            }

            // Nested `[` is an operand of the level it opens in.
            let level = levels.last_mut().ok_or_else(|| self.err(BAD))?;
            if level.op != Op::Union && !level.pending {
                return Err(self.err(BAD));
            }
        }
    }

    fn class_set_operand(&mut self, in_string: bool) -> ParseResult<ClassAtom> {
        const BAD: &str = "Invalid regular expression: invalid character in character class";
        let Some((cp, len)) = self.peek_char() else {
            return Err(self.err("Invalid regular expression: unterminated character class"));
        };
        if cp == b'\\' as u32 {
            self.pos += 1;
            return match self.peek_u16() {
                Some(0x62) => {
                    // \b -> backspace
                    self.pos += 1;
                    Ok(ClassAtom::Char(0x08))
                }
                Some(0x71) => {
                    // \q{...}
                    self.pos += 1;
                    if in_string || !self.eat_ascii(b'{') {
                        return Err(self.err(BAD));
                    }
                    let mut may_contain_strings = false;
                    let mut current: Vec<u32> = Vec::new();
                    let mut cs = CharSet::empty();
                    loop {
                        match self.peek_u16() {
                            None => {
                                return Err(self.err(
                                    "Invalid regular expression: unterminated character class",
                                ));
                            }
                            Some(0x7D) => {
                                // '}'
                                self.pos += 1;
                                may_contain_strings |= current.len() != 1;
                                cs.push_string(current);
                                cs.normalize();
                                if self.local_flags.ignore_case {
                                    cs.close_case_fold(true);
                                }
                                return Ok(if may_contain_strings {
                                    ClassAtom::StringSet(cs)
                                } else {
                                    ClassAtom::Set(cs)
                                });
                            }
                            Some(0x7C) => {
                                // '|'
                                self.pos += 1;
                                may_contain_strings |= current.len() != 1;
                                cs.push_string(std::mem::take(&mut current));
                            }
                            Some(_) => match self.class_set_operand(true)? {
                                ClassAtom::Char(c) => current.push(c),
                                _ => return Err(self.err(BAD)),
                            },
                        }
                    }
                }
                // ClassSetReservedPunctuator
                Some(u)
                    if matches!(
                        u,
                        0x26 // &
                        | 0x2D // -
                        | 0x21 // !
                        | 0x23 // #
                        | 0x25 // %
                        | 0x2C // ,
                        | 0x3A // :
                        | 0x3B // ;
                        | 0x3C // <
                        | 0x3D // =
                        | 0x3E // >
                        | 0x40 // @
                        | 0x60 // `
                        | 0x7E // ~
                    ) =>
                {
                    self.pos += 1;
                    Ok(ClassAtom::Char(u32::from(u)))
                }
                _ => self.character_escape(false),
            };
        }

        // ClassSetSyntaxCharacter
        if matches!(
            cp,
            0x28 | 0x29 | 0x5B | 0x5D | 0x7B | 0x7D | 0x2F | 0x2D | 0x7C
        ) {
            return Err(self.err(BAD));
        }

        // ClassSetReservedDoublePunctuator
        if len == 1
            && self.peek_u16_at(1) == Some(cp as u16)
            && matches!(
                cp,
                0x26 | 0x21
                    | 0x23
                    | 0x24
                    | 0x25
                    | 0x2A
                    | 0x2B
                    | 0x2C
                    | 0x2E
                    | 0x3A
                    | 0x3B
                    | 0x3C
                    | 0x3D
                    | 0x3E
                    | 0x3F
                    | 0x40
                    | 0x5E
                    | 0x60
                    | 0x7E
            )
        {
            return Err(self.err(BAD));
        }

        self.pos += len;
        Ok(ClassAtom::Char(cp))
    }
}

/// Compares two ASCII-digit UTF-16 slices as unsigned decimal integers: is `a > b`?
fn decimal_greater_u16(a: &[u16], b: &[u16]) -> bool {
    fn trim_leading_zeros(s: &[u16]) -> &[u16] {
        let i = s.iter().position(|&c| c != b'0' as u16).unwrap_or(s.len());
        &s[i..]
    }
    let a = trim_leading_zeros(a);
    let b = trim_leading_zeros(b);
    a.len() > b.len() || (a.len() == b.len() && a > b)
}

fn parse_u64_saturating(digits: &[u16]) -> u64 {
    let mut val = 0u64;
    for &u in digits {
        let d = u64::from(u - b'0' as u16);
        val = val.saturating_mul(10).saturating_add(d);
    }
    val
}

fn parse_u32_saturating(digits: &[u16]) -> u32 {
    let mut val = 0u32;
    for &u in digits {
        let d = u32::from(u - b'0' as u16);
        val = val.saturating_mul(10).saturating_add(d);
    }
    val
}

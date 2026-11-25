//! The document entity: prolog, elements, character data, references,
//! namespaces, and the tree they build.
//!
//! Element nesting is kept on an explicit stack ([`Open`]); the only
//! recursion is through entity references, and that is bounded by
//! [`ParseOptions::max_entity_depth`].

use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;

use feather_dom::{Atom, AttrNamespace, AttrPrefix, Document, Namespace, NodeId, atom};

use crate::chars::{
    find_bad_char, is_bad_char_at, is_char, is_qname, scan_name, skip_space, text_run, value_run,
};
use crate::dtd::{Dtd, EntityKind};
use crate::{ParseOptions, Parsed, XmlError};

/// Entity references are followed by recursion, so however large
/// [`ParseOptions::max_entity_depth`] is, this is as deep as it goes.
const MAX_ENTITY_DEPTH: usize = 64;

pub(crate) const XML_NAMESPACE: &str = "http://www.w3.org/XML/1998/namespace";
pub(crate) const XMLNS_NAMESPACE: &str = "http://www.w3.org/2000/xmlns/";
const XLINK_NAMESPACE: &str = "http://www.w3.org/1999/xlink";

/// Why parsing stopped: a byte offset into the (line-end normalised)
/// document entity, and what was wrong there.
pub(crate) struct Fail {
    pub offset: usize,
    pub message: String,
}

pub(crate) type PResult<T> = Result<T, Box<Fail>>;

/// An element whose end tag has not been read yet.
struct Open {
    /// Where its children go: the element, or the contents fragment of an
    /// HTML `template`.
    target: NodeId,
    /// The qualified name in its start tag, as a span of the entity text
    /// the tag was read from. The end tag must be in the same text.
    name: Range<usize>,
    /// Length of the namespace binding stack before this element's own
    /// declarations.
    bindings: usize,
}

/// An attribute of the start tag being read. Both spans are of
/// `Parser::scratch`.
pub(crate) struct RawAttr {
    name: Range<usize>,
    /// The value, normalised.
    value: Range<usize>,
    /// Where the attribute is in the entity text, for error messages.
    pos: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NsKind {
    /// `xmlns=""`: no namespace.
    None,
    Html,
    MathMl,
    Svg,
    XLink,
    Other,
}

impl NsKind {
    fn of(uri: &str) -> NsKind {
        match uri {
            "" => NsKind::None,
            XLINK_NAMESPACE => NsKind::XLink,
            _ => match Namespace::from_uri(uri) {
                Some(Namespace::Html) => NsKind::Html,
                Some(Namespace::MathMl) => NsKind::MathMl,
                Some(Namespace::Svg) => NsKind::Svg,
                None => NsKind::Other,
            },
        }
    }
}

/// One namespace declaration in scope.
struct Binding {
    /// The empty atom for the default namespace.
    prefix: Atom,
    /// The namespace URI interned, so that two prefixes for one namespace
    /// compare equal.
    uri: Atom,
    text: Box<str>,
    kind: NsKind,
    /// The declaration of the same prefix that this one hides, as an index
    /// into the stack; `usize::MAX` for none.
    hidden: usize,
}

/// The namespace declarations in scope: a stack in document order, and for
/// each prefix the index of its innermost declaration, so that a lookup
/// does not depend on how many declarations are in scope.
#[derive(Default)]
struct Namespaces {
    stack: Vec<Binding>,
    innermost: HashMap<Atom, usize>,
    /// Index of the innermost default namespace declaration.
    default: Option<usize>,
}

impl Namespaces {
    fn declare(&mut self, prefix: Atom, uri: Atom, text: &str) {
        let index = self.stack.len();
        let hidden = self.innermost.insert(prefix, index).unwrap_or(usize::MAX);
        if prefix == atom::EMPTY {
            self.default = Some(index);
        }
        self.stack.push(Binding {
            prefix,
            uri,
            text: text.into(),
            kind: NsKind::of(text),
            hidden,
        });
    }

    fn pop_to(&mut self, len: usize) {
        while self.stack.len() > len {
            let Some(binding) = self.stack.pop() else {
                break;
            };
            let hidden = (binding.hidden != usize::MAX).then_some(binding.hidden);
            match hidden {
                Some(index) => self.innermost.insert(binding.prefix, index),
                None => self.innermost.remove(&binding.prefix),
            };
            if binding.prefix == atom::EMPTY {
                self.default = hidden;
            }
        }
    }

    fn lookup(&self, prefix: Atom) -> Option<&Binding> {
        self.stack.get(*self.innermost.get(&prefix)?)
    }

    fn default_namespace(&self) -> Option<&Binding> {
        self.stack.get(self.default?)
    }
}

/// The expanded name of an attribute, for the uniqueness check: a number
/// for the namespace (0 none, 1 XML, 2 XMLNS, otherwise 3 + the interned
/// URI) and the local name.
type AttrKey = (u64, u32);

pub(crate) struct Parser<'o> {
    pub(crate) doc: Document,
    pub(crate) opts: &'o ParseOptions,
    pub(crate) dtd: Dtd,
    open: Vec<Open>,
    ns: Namespaces,
    /// Names and normalised values of the attributes of the start tag
    /// being read; also the buffer for default values while the DTD is
    /// read.
    pub(crate) scratch: String,
    attrs: Vec<RawAttr>,
    keys: Vec<(AttrKey, usize)>,
    /// Bytes of replacement text included so far, over all references.
    expanded: usize,
    entity_depth: usize,
    /// While replacement text is being read: where in the document entity
    /// the outermost reference is. Errors are reported there.
    outer: Option<usize>,
}

/// Parses a document. See [`crate::parse_document_with`].
pub(crate) fn parse(input: &str, opts: &ParseOptions) -> Parsed {
    let text = normalize_line_ends(input);
    let mut parser = Parser {
        doc: Document::new(),
        opts,
        dtd: Dtd::default(),
        open: Vec::new(),
        ns: Namespaces::default(),
        scratch: String::new(),
        attrs: Vec::new(),
        keys: Vec::new(),
        expanded: 0,
        entity_depth: 0,
        outer: None,
    };
    let error = parser.document(&text).err().map(|fail| {
        let (line, column) = position(&text, fail.offset);
        XmlError {
            line,
            column,
            message: fail.message,
        }
    });
    Parsed {
        document: parser.doc,
        error,
    }
}

/// "End-of-Line Handling" (2.11): CR LF and a lone CR become LF before
/// anything else looks at the text.
fn normalize_line_ends(input: &str) -> Cow<'_, str> {
    if !input.contains('\r') {
        return Cow::Borrowed(input);
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(i) = rest.find('\r') {
        out.push_str(&rest[..i]);
        out.push('\n');
        rest = &rest[i + 1..];
        rest = rest.strip_prefix('\n').unwrap_or(rest);
    }
    out.push_str(rest);
    Cow::Owned(out)
}

/// Line and column, both from 1, of a byte offset. The column counts
/// characters.
fn position(text: &str, offset: usize) -> (u32, u32) {
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    let before = &text[..offset];
    let line = before.bytes().filter(|&b| b == b'\n').count() + 1;
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    let column = before[line_start..].chars().count() + 1;
    (
        u32::try_from(line).unwrap_or(u32::MAX),
        u32::try_from(column).unwrap_or(u32::MAX),
    )
}

/// The character a predefined entity (4.6) stands for.
fn predefined(name: &str) -> Option<char> {
    match name {
        "lt" => Some('<'),
        "gt" => Some('>'),
        "amp" => Some('&'),
        "apos" => Some('\''),
        "quot" => Some('"'),
        _ => None,
    }
}

/// How to name the character at `pos` in an error message.
fn describe_char(src: &str, pos: usize) -> String {
    match src.get(pos..).and_then(|rest| rest.chars().next()) {
        Some(c) => format!("U+{:04X}", c as u32),
        None => "end of input".to_string(),
    }
}

impl Parser<'_> {
    /// An error at `pos` of the text being read. While that text is the
    /// replacement text of an entity, the position reported is that of the
    /// reference in the document.
    pub(crate) fn fail<T>(&self, pos: usize, message: impl Into<String>) -> PResult<T> {
        Err(Box::new(Fail {
            offset: self.outer.unwrap_or(pos),
            message: message.into(),
        }))
    }

    /// Fails if `src[start..end]` holds a character XML does not allow.
    pub(crate) fn check_chars(&self, src: &str, start: usize, end: usize) -> PResult<()> {
        match find_bad_char(src.as_bytes(), start, end) {
            Some(bad) => self.fail(
                bad,
                format!("{} is not allowed in XML", describe_char(src, bad)),
            ),
            None => Ok(()),
        }
    }

    // ----- the document -----

    fn document(&mut self, src: &str) -> PResult<()> {
        let bytes = src.as_bytes();
        // A byte-order mark the decoder left in is not part of the document.
        let mut pos = if src.starts_with('\u{FEFF}') { 3 } else { 0 };
        if bytes[pos..].starts_with(b"<?xml")
            && scan_name(src, pos + 2).is_some_and(|end| end == pos + 5)
        {
            pos = self.xml_declaration(src, pos)?;
        }
        // The rest of the prolog: Misc* (doctypedecl Misc*)?
        let mut seen_doctype = false;
        loop {
            pos = skip_space(bytes, pos);
            match bytes.get(pos) {
                None => return self.fail(pos, "the document has no root element"),
                Some(b'<') => {}
                Some(_) => {
                    self.check_chars(src, pos, pos + 1)?;
                    return self.fail(pos, "text is not allowed before the root element");
                }
            }
            match bytes.get(pos + 1) {
                Some(b'?') => pos = self.processing_instruction(src, pos, Some(self.doc.root()))?,
                Some(b'!') if bytes[pos..].starts_with(b"<!--") => {
                    pos = self.comment(src, pos, Some(self.doc.root()))?;
                }
                Some(b'!') if bytes[pos..].starts_with(b"<!DOCTYPE") => {
                    if seen_doctype {
                        return self.fail(pos, "a document has only one DOCTYPE declaration");
                    }
                    seen_doctype = true;
                    pos = self.doctype(src, pos)?;
                }
                Some(b'!') => {
                    return self.fail(
                        pos,
                        "only comments, processing instructions and a DOCTYPE may come before the root element",
                    );
                }
                _ => break,
            }
        }
        // The root element.
        pos = self.start_tag(src, pos)?;
        if !self.open.is_empty() {
            pos = self.content(src, pos, 0, false)?;
        }
        // Misc*
        loop {
            pos = skip_space(bytes, pos);
            match bytes.get(pos) {
                None => return Ok(()),
                Some(b'<') => {}
                Some(_) => {
                    self.check_chars(src, pos, pos + 1)?;
                    return self.fail(pos, "text is not allowed after the root element");
                }
            }
            match bytes.get(pos + 1) {
                Some(b'?') => pos = self.processing_instruction(src, pos, Some(self.doc.root()))?,
                Some(b'!') if bytes[pos..].starts_with(b"<!--") => {
                    pos = self.comment(src, pos, Some(self.doc.root()))?;
                }
                _ => {
                    return self.fail(
                        pos,
                        "only comments and processing instructions may follow the root element",
                    );
                }
            }
        }
    }

    /// `XMLDecl` (production 23). `pos` is at `<?xml`.
    fn xml_declaration(&mut self, src: &str, pos: usize) -> PResult<usize> {
        const ORDER: &str = "the XML declaration has 'version', then 'encoding', then 'standalone'";
        let bytes = src.as_bytes();
        let mut p = pos + 5;
        // 0 before `version`, then 1, 2, 3 after each pseudo-attribute.
        let mut stage = 0;
        loop {
            let q = skip_space(bytes, p);
            if bytes[q..].starts_with(b"?>") {
                if stage == 0 {
                    return self.fail(q, "the XML declaration must give a version");
                }
                return Ok(q + 2);
            }
            let Some(name_end) = scan_name(src, q).filter(|_| q > p) else {
                return self.fail(q, "'?>' expected at the end of the XML declaration");
            };
            let name = &src[q..name_end];
            let next = match name {
                "version" => 1,
                "encoding" => 2,
                "standalone" => 3,
                _ => {
                    return self.fail(q, format!("'{name}' is not part of an XML declaration"));
                }
            };
            if next <= stage || (stage == 0 && next != 1) {
                return self.fail(q, ORDER);
            }
            stage = next;
            let mut r = skip_space(bytes, name_end);
            if bytes.get(r) != Some(&b'=') {
                return self.fail(r, format!("'=' expected after '{name}'"));
            }
            r = skip_space(bytes, r + 1);
            let (value, end) = self.quoted(src, r, "a quoted value")?;
            let valid = match next {
                1 => value.strip_prefix("1.").is_some_and(|minor| {
                    !minor.is_empty() && minor.bytes().all(|b| b.is_ascii_digit())
                }),
                2 => {
                    value
                        .as_bytes()
                        .first()
                        .is_some_and(u8::is_ascii_alphabetic)
                        && value
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
                }
                _ => {
                    self.dtd.standalone = value == "yes";
                    matches!(value, "yes" | "no")
                }
            };
            if !valid {
                return self.fail(r, format!("'{value}' is not a valid value for '{name}'"));
            }
            p = end;
        }
    }

    /// A literal in single or double quotes at `pos`: its contents and the
    /// position after the closing quote.
    pub(crate) fn quoted<'s>(
        &self,
        src: &'s str,
        pos: usize,
        what: &str,
    ) -> PResult<(&'s str, usize)> {
        let bytes = src.as_bytes();
        let quote = match bytes.get(pos) {
            Some(&q @ (b'"' | b'\'')) => q,
            _ => return self.fail(pos, format!("{what} expected")),
        };
        match bytes[pos + 1..].iter().position(|&b| b == quote) {
            Some(len) => Ok((&src[pos + 1..pos + 1 + len], pos + len + 2)),
            None => self.fail(pos, format!("{what} is not closed")),
        }
    }

    // ----- comments, processing instructions, CDATA -----

    /// `Comment` (production 15). `pos` is at `<!--`. With a parent the
    /// comment becomes a node; inside the DTD it is only checked.
    pub(crate) fn comment(
        &mut self,
        src: &str,
        pos: usize,
        parent: Option<NodeId>,
    ) -> PResult<usize> {
        let start = pos + 4;
        let Some(len) = src[start..].find("--") else {
            return self.fail(pos, "comment is not closed");
        };
        let end = start + len;
        if src.as_bytes().get(end + 2) != Some(&b'>') {
            return self.fail(end, "'--' is not allowed inside a comment");
        }
        self.check_chars(src, start, end)?;
        if let Some(parent) = parent {
            let node = self.doc.create_comment(&src[start..end]);
            self.doc.append_child(parent, node);
        }
        Ok(end + 3)
    }

    /// `PI` (production 16). `pos` is at `<?`.
    pub(crate) fn processing_instruction(
        &mut self,
        src: &str,
        pos: usize,
        parent: Option<NodeId>,
    ) -> PResult<usize> {
        let bytes = src.as_bytes();
        let Some(target_end) = scan_name(src, pos + 2) else {
            return self.fail(
                pos,
                "'<?' must be followed by the name of a processing instruction",
            );
        };
        let target = &src[pos + 2..target_end];
        if target.eq_ignore_ascii_case("xml") {
            return self.fail(
                pos,
                if target == "xml" {
                    "an XML declaration is only allowed at the very start of the document"
                } else {
                    "a processing instruction cannot be called 'xml' in any letter case"
                },
            );
        }
        if self.opts.namespaces && target.contains(':') {
            return self.fail(
                pos,
                format!("the name of a processing instruction cannot contain a colon: '{target}'"),
            );
        }
        let data_start = if bytes[target_end..].starts_with(b"?>") {
            target_end
        } else {
            let after = skip_space(bytes, target_end);
            if after == target_end {
                return self.fail(
                    target_end,
                    "white space or '?>' expected after the name of a processing instruction",
                );
            }
            after
        };
        let Some(len) = src[data_start..].find("?>") else {
            return self.fail(pos, "processing instruction is not closed");
        };
        let data_end = data_start + len;
        self.check_chars(src, data_start, data_end)?;
        if let Some(parent) = parent {
            let node = self
                .doc
                .create_processing_instruction(target, &src[data_start..data_end]);
            self.doc.append_child(parent, node);
        }
        Ok(data_end + 2)
    }

    /// `CDSect` (production 18). `pos` is at `<![CDATA[`.
    fn cdata_section(&mut self, src: &str, pos: usize) -> PResult<usize> {
        let start = pos + 9;
        let Some(len) = src[start..].find("]]>") else {
            return self.fail(pos, "CDATA section is not closed");
        };
        let end = start + len;
        self.check_chars(src, start, end)?;
        self.append_text(&src[start..end]);
        Ok(end + 3)
    }

    // ----- content -----

    /// Where the children of the innermost open element go.
    fn target(&self) -> NodeId {
        self.open.last().map_or(self.doc.root(), |open| open.target)
    }

    fn append_text(&mut self, data: &str) {
        if let Some(open) = self.open.last() {
            self.doc.insert_text(open.target, None, data);
        }
    }

    /// `content` (production 43), from `pos` of `src`.
    ///
    /// For the document entity this reads up to and including the end tag
    /// of the root element. For the replacement text of an entity
    /// (`in_entity`) it reads the whole text, which must close exactly the
    /// elements it opens: `base` is the number of elements that were open
    /// when the reference was met.
    pub(crate) fn content(
        &mut self,
        src: &str,
        mut pos: usize,
        base: usize,
        in_entity: bool,
    ) -> PResult<usize> {
        let bytes = src.as_bytes();
        loop {
            // Character data.
            let start = pos;
            loop {
                pos = text_run(bytes, pos);
                match bytes.get(pos) {
                    None | Some(b'<' | b'&') => break,
                    Some(b']') => {
                        if bytes[pos..].starts_with(b"]]>") {
                            return self.fail(pos, "']]>' is not allowed in text (write ']]&gt;')");
                        }
                    }
                    Some(_) => {
                        if is_bad_char_at(bytes, pos) {
                            return self.fail(
                                pos,
                                format!("{} is not allowed in XML", describe_char(src, pos)),
                            );
                        }
                    }
                }
                pos += 1;
            }
            if pos > start {
                self.append_text(&src[start..pos]);
            }
            let Some(&byte) = bytes.get(pos) else {
                // The end of this text.
                if self.open.len() > base || !in_entity {
                    let name = self
                        .open
                        .last()
                        .and_then(|open| src.get(open.name.clone()))
                        .unwrap_or("");
                    return self.fail(
                        pos,
                        if in_entity {
                            format!("element <{name}> is not closed in the entity that opens it")
                        } else {
                            format!("the document ends inside element <{name}>")
                        },
                    );
                }
                return Ok(pos);
            };
            if byte == b'&' {
                pos = self.reference(src, pos)?;
                continue;
            }
            match bytes.get(pos + 1) {
                Some(b'/') => {
                    pos = self.end_tag(src, pos, base)?;
                    if !in_entity && self.open.is_empty() {
                        return Ok(pos);
                    }
                }
                Some(b'!') if bytes[pos..].starts_with(b"<!--") => {
                    pos = self.comment(src, pos, Some(self.target()))?;
                }
                Some(b'!') if bytes[pos..].starts_with(b"<![CDATA[") => {
                    pos = self.cdata_section(src, pos)?;
                }
                Some(b'!') => {
                    return self.fail(
                        pos,
                        "'<!' inside an element must begin a comment or a CDATA section",
                    );
                }
                Some(b'?') => {
                    pos = self.processing_instruction(src, pos, Some(self.target()))?;
                }
                _ => pos = self.start_tag(src, pos)?,
            }
        }
    }

    /// `ETag` (production 42). `pos` is at `</`.
    fn end_tag(&mut self, src: &str, pos: usize, base: usize) -> PResult<usize> {
        let bytes = src.as_bytes();
        let Some(name_end) = scan_name(src, pos + 2) else {
            return self.fail(pos, "'</' must be followed by an element name");
        };
        let name = &src[pos + 2..name_end];
        let after = skip_space(bytes, name_end);
        if bytes.get(after) != Some(&b'>') {
            return self.fail(after, format!("'>' expected at the end of </{name}"));
        }
        let open = match self.open.last() {
            Some(open) if self.open.len() > base => open,
            _ => {
                return self.fail(
                    pos,
                    format!("end tag </{name}> has no start tag in the same entity"),
                );
            }
        };
        let expected = src.get(open.name.clone()).unwrap_or("");
        if expected != name {
            return self.fail(
                pos,
                format!("end tag </{name}> does not match start tag <{expected}>"),
            );
        }
        let bindings = open.bindings;
        self.open.pop();
        self.ns.pop_to(bindings);
        Ok(after + 1)
    }

    // ----- references -----

    /// `CharRef` (production 66) at `pos`: the character and the position
    /// after the `;`.
    pub(crate) fn char_ref(&self, src: &str, pos: usize) -> PResult<(char, usize)> {
        let bytes = src.as_bytes();
        let hex = bytes.get(pos + 2) == Some(&b'x');
        let radix = if hex { 16 } else { 10 };
        let digits = pos + 2 + usize::from(hex);
        let mut p = digits;
        let mut value: u32 = 0;
        while let Some(digit) = bytes.get(p).and_then(|&b| (b as char).to_digit(radix)) {
            // Past the last code point the exact number no longer matters.
            value = value
                .saturating_mul(radix)
                .saturating_add(digit)
                .min(0x11_0000);
            p += 1;
        }
        if p == digits {
            return self.fail(
                pos,
                if hex {
                    "'&#x' must be followed by hexadecimal digits"
                } else {
                    "'&#' must be followed by decimal digits"
                },
            );
        }
        if bytes.get(p) != Some(&b';') {
            return self.fail(p, "';' expected at the end of a character reference");
        }
        match char::from_u32(value).filter(|&c| is_char(c)) {
            Some(c) => Ok((c, p + 1)),
            None => self.fail(
                pos,
                if value >= 0x11_0000 {
                    "character reference is beyond U+10FFFF".to_string()
                } else {
                    format!("character reference to U+{value:04X}, which is not allowed in XML")
                },
            ),
        }
    }

    /// The name of the `EntityRef` (production 68) at `pos`, which is at
    /// `&`: the position of the `;` that ends it.
    pub(crate) fn entity_ref_name(&self, src: &str, pos: usize) -> PResult<usize> {
        let Some(end) = scan_name(src, pos + 1) else {
            return self.fail(
                pos,
                "'&' must begin an entity or character reference (write '&amp;')",
            );
        };
        if src.as_bytes().get(end) != Some(&b';') {
            return self.fail(
                end,
                format!(
                    "';' expected after the entity name '{}'",
                    &src[pos + 1..end]
                ),
            );
        }
        if self.opts.namespaces && src[pos + 1..end].contains(':') {
            return self.fail(
                pos,
                format!(
                    "an entity name cannot contain a colon: '{}'",
                    &src[pos + 1..end]
                ),
            );
        }
        Ok(end)
    }

    /// A reference to an entity nobody declared. Whether that is an error
    /// depends on what the document could have declared out of our sight
    /// (the well-formedness constraint "Entity Declared").
    fn undeclared(&self, name: &str, pos: usize) -> PResult<()> {
        let must_be_declared = self.opts.strict_entities
            || self.dtd.standalone
            || !(self.dtd.has_external_subset || self.dtd.has_pe_refs);
        if must_be_declared {
            return self.fail(pos, format!("entity '{name}' is not declared"));
        }
        Ok(())
    }

    /// Accounts for including `len` bytes of replacement text for the
    /// reference at `pos`. Returns what [`leave_entity`](Self::leave_entity)
    /// needs.
    pub(crate) fn enter_entity(&mut self, pos: usize, len: usize) -> PResult<Option<usize>> {
        if self.entity_depth >= self.opts.max_entity_depth.min(MAX_ENTITY_DEPTH) {
            return self.fail(pos, "entity references are nested too deeply");
        }
        self.charge(pos, len)?;
        let saved = self.outer;
        if saved.is_none() {
            self.outer = Some(pos);
        }
        self.entity_depth += 1;
        Ok(saved)
    }

    pub(crate) fn leave_entity(&mut self, saved: Option<usize>) {
        self.entity_depth -= 1;
        self.outer = saved;
    }

    /// Counts `len` bytes against the limit on text the document makes out
    /// of nothing: entity replacement text and default attributes.
    fn charge(&mut self, pos: usize, len: usize) -> PResult<()> {
        self.expanded = self.expanded.saturating_add(len);
        if self.expanded > self.opts.max_entity_expansion {
            return self.fail(pos, "the document expands entities beyond the allowed size");
        }
        Ok(())
    }

    /// What a declared general entity allows: `Ok(None)` if the reference
    /// is to be skipped (an external entity, which is never fetched),
    /// otherwise the length of its replacement text.
    fn general_entity(&self, name: &str, pos: usize, in_attribute: bool) -> PResult<Option<usize>> {
        let Some(entity) = self.dtd.general.get(name) else {
            return Ok(None);
        };
        match entity.kind {
            EntityKind::Unparsed => {
                return self.fail(
                    pos,
                    format!("'{name}' is an unparsed entity and cannot be referenced"),
                );
            }
            EntityKind::External if in_attribute => {
                return self.fail(
                    pos,
                    format!("an attribute value cannot refer to the external entity '{name}'"),
                );
            }
            EntityKind::External => return Ok(None),
            EntityKind::Internal => {}
        }
        if entity.in_pe && self.dtd.standalone {
            return self.fail(
                pos,
                format!(
                    "entity '{name}' is declared in a parameter entity, which a standalone document cannot rely on"
                ),
            );
        }
        if entity.expanding {
            return self.fail(pos, format!("entity '{name}' refers to itself"));
        }
        Ok(Some(entity.value.len()))
    }

    /// Takes the replacement text of an internal entity out of the table
    /// for the time it is being read, which also marks it as being
    /// expanded.
    fn take_entity(&mut self, name: &str) -> String {
        match self.dtd.general.get_mut(name) {
            Some(entity) => {
                entity.expanding = true;
                std::mem::take(&mut entity.value)
            }
            None => String::new(),
        }
    }

    fn restore_entity(&mut self, name: &str, text: String) {
        if let Some(entity) = self.dtd.general.get_mut(name) {
            entity.expanding = false;
            entity.value = text;
        }
    }

    /// A reference in content. `pos` is at `&`.
    fn reference(&mut self, src: &str, pos: usize) -> PResult<usize> {
        if src.as_bytes().get(pos + 1) == Some(&b'#') {
            let (c, end) = self.char_ref(src, pos)?;
            self.append_text(c.encode_utf8(&mut [0; 4]));
            return Ok(end);
        }
        let name_end = self.entity_ref_name(src, pos)?;
        let name = &src[pos + 1..name_end];
        let after = name_end + 1;
        if let Some(c) = predefined(name) {
            self.append_text(c.encode_utf8(&mut [0; 4]));
            return Ok(after);
        }
        if !self.dtd.general.contains_key(name) {
            match self.html_entity(name) {
                Some((first, second)) => {
                    self.append_text(first.encode_utf8(&mut [0; 4]));
                    if let Some(second) = second {
                        self.append_text(second.encode_utf8(&mut [0; 4]));
                    }
                }
                None => self.undeclared(name, pos)?,
            }
            return Ok(after);
        }
        let Some(len) = self.general_entity(name, pos, false)? else {
            return Ok(after);
        };
        let saved = self.enter_entity(pos, len)?;
        let text = self.take_entity(name);
        let base = self.open.len();
        let result = self.content(&text, 0, base, true);
        self.leave_entity(saved);
        self.restore_entity(name, text);
        result?;
        Ok(after)
    }

    /// The HTML named character references, available as entities when
    /// the DOCTYPE has one of the XHTML public identifiers.
    fn html_entity(&self, name: &str) -> Option<(char, Option<char>)> {
        if self.dtd.xhtml {
            feather_html::named_character_reference(name)
        } else {
            None
        }
    }

    // ----- attribute values -----

    /// Reads attribute value text from `pos` of `src`, appending the
    /// normalised value (3.3.3) to `scratch`.
    ///
    /// With a `quote` this is a literal in a tag or declaration: it ends at
    /// that quote, and the position after it is returned. Without, `src` is
    /// the replacement text of an entity referred to in a value and is read
    /// to its end.
    pub(crate) fn attr_text(
        &mut self,
        src: &str,
        mut pos: usize,
        quote: Option<u8>,
    ) -> PResult<usize> {
        let bytes = src.as_bytes();
        loop {
            let run = value_run(bytes, pos);
            self.scratch.push_str(&src[pos..run]);
            pos = run;
            let Some(&byte) = bytes.get(pos) else {
                return match quote {
                    Some(_) => self.fail(pos, "attribute value is not closed"),
                    None => Ok(pos),
                };
            };
            match byte {
                b'"' | b'\'' => {
                    if quote == Some(byte) {
                        return Ok(pos + 1);
                    }
                    self.scratch.push(byte as char);
                    pos += 1;
                }
                b'\t' | b'\n' | b'\r' => {
                    self.scratch.push(' ');
                    pos += 1;
                }
                b'<' => {
                    return self.fail(
                        pos,
                        if quote.is_some() {
                            "'<' is not allowed in an attribute value (write '&lt;')"
                        } else {
                            "an entity used in an attribute value cannot contain '<'"
                        },
                    );
                }
                b'&' => pos = self.attr_reference(src, pos)?,
                _ => {
                    if is_bad_char_at(bytes, pos) {
                        return self.fail(
                            pos,
                            format!("{} is not allowed in XML", describe_char(src, pos)),
                        );
                    }
                    // The first byte of a character from U+F000 up that is
                    // allowed: copy the character.
                    let c = src[pos..].chars().next().unwrap_or('\u{FFFD}');
                    self.scratch.push(c);
                    pos += c.len_utf8();
                }
            }
        }
    }

    /// A reference in an attribute value. `pos` is at `&`.
    fn attr_reference(&mut self, src: &str, pos: usize) -> PResult<usize> {
        if src.as_bytes().get(pos + 1) == Some(&b'#') {
            let (c, end) = self.char_ref(src, pos)?;
            self.scratch.push(c);
            return Ok(end);
        }
        let name_end = self.entity_ref_name(src, pos)?;
        let name = &src[pos + 1..name_end];
        let after = name_end + 1;
        if let Some(c) = predefined(name) {
            self.scratch.push(c);
            return Ok(after);
        }
        if !self.dtd.general.contains_key(name) {
            match self.html_entity(name) {
                Some((first, second)) => {
                    // As if declared with these characters as replacement
                    // text: white space among them (`&Tab;`, `&NewLine;`)
                    // is normalised like any other in a value.
                    for c in std::iter::once(first).chain(second) {
                        let space = matches!(c, '\t' | '\n' | '\r');
                        self.scratch.push(if space { ' ' } else { c });
                    }
                }
                None => self.undeclared(name, pos)?,
            }
            return Ok(after);
        }
        let Some(len) = self.general_entity(name, pos, true)? else {
            return Ok(after);
        };
        let saved = self.enter_entity(pos, len)?;
        let text = self.take_entity(name);
        let result = self.attr_text(&text, 0, None);
        self.leave_entity(saved);
        self.restore_entity(name, text);
        result?;
        Ok(after)
    }

    // ----- start tags -----

    /// `STag` or `EmptyElemTag` (productions 40 and 44). `pos` is at `<`.
    fn start_tag(&mut self, src: &str, pos: usize) -> PResult<usize> {
        let bytes = src.as_bytes();
        let name_start = pos + 1;
        let Some(name_end) = scan_name(src, name_start) else {
            return self.fail(
                pos,
                "'<' must be followed by an element name (write '&lt;' for the character)",
            );
        };
        self.scratch.clear();
        self.attrs.clear();
        let mut p = name_end;
        let empty = loop {
            let q = skip_space(bytes, p);
            match bytes.get(q) {
                Some(b'>') => {
                    p = q + 1;
                    break false;
                }
                Some(b'/') => {
                    if bytes.get(q + 1) != Some(&b'>') {
                        return self.fail(q, "'/' in a start tag must be followed by '>'");
                    }
                    p = q + 2;
                    break true;
                }
                None => return self.fail(q, "start tag is not closed"),
                Some(_) => {}
            }
            let Some(attr_end) = scan_name(src, q) else {
                return self.fail(
                    q,
                    format!("{} is not allowed in a start tag", describe_char(src, q)),
                );
            };
            if q == p {
                return self.fail(q, "white space is required before an attribute");
            }
            let attr = &src[q..attr_end];
            let mut r = skip_space(bytes, attr_end);
            if bytes.get(r) != Some(&b'=') {
                return self.fail(r, format!("'=' expected after the attribute name '{attr}'"));
            }
            r = skip_space(bytes, r + 1);
            let quote = match bytes.get(r) {
                Some(&quote @ (b'"' | b'\'')) => quote,
                _ => return self.fail(r, format!("the value of '{attr}' must be in quotes")),
            };
            let name = self.scratch.len()..self.scratch.len() + attr.len();
            self.scratch.push_str(attr);
            let value_start = self.scratch.len();
            p = self.attr_text(src, r + 1, Some(quote))?;
            self.attrs.push(RawAttr {
                name,
                value: value_start..self.scratch.len(),
                pos: q,
            });
        };
        self.open_element(src, pos, name_start..name_end, empty)?;
        Ok(p)
    }

    /// Creates the element of the start tag just read and makes it the
    /// innermost open element (unless the tag was an empty-element tag).
    fn open_element(
        &mut self,
        src: &str,
        pos: usize,
        name: Range<usize>,
        empty: bool,
    ) -> PResult<()> {
        if self.open.len() >= self.opts.max_element_depth {
            return self.fail(pos, "elements are nested too deeply");
        }
        let qname = &src[name.clone()];
        if !self.dtd.attlists.is_empty() {
            self.apply_declared_attributes(qname, pos)?;
        }
        let bindings = self.ns.stack.len();
        let element = if self.opts.namespaces {
            self.declare_namespaces()?;
            let element = self.create_element(qname, pos)?;
            self.add_attributes(element)?;
            element
        } else {
            let local = self.doc.intern(qname);
            let element = self.doc.create_element_ns("", "", local);
            self.add_plain_attributes(element);
            element
        };
        self.check_unique_attributes()?;
        self.doc.append_child(self.target(), element);
        if empty {
            self.ns.pop_to(bindings);
            return Ok(());
        }
        // "When an XML parser would append a node to a template element,
        // it must instead append it to the template element's template
        // contents" (HTML, 14.2).
        let mut target = element;
        if self.doc.is_html_element(element, atom::TEMPLATE) {
            target = self.doc.create_fragment();
            self.doc.set_template_contents(element, target);
        }
        self.open.push(Open {
            target,
            name,
            bindings,
        });
        Ok(())
    }

    /// Applies the attribute-list declarations for this element type to
    /// the attributes just read: values of attributes not declared CDATA
    /// are normalised further, and declared defaults are added.
    fn apply_declared_attributes(&mut self, qname: &str, pos: usize) -> PResult<()> {
        let Some(defs) = self.dtd.attlists.get(qname).map(|list| &list.defs) else {
            return Ok(());
        };
        let specified = self.attrs.len();
        // For each declaration, the specified attribute it describes.
        let mut found: Vec<Option<usize>> = Vec::with_capacity(defs.len());
        if specified.saturating_mul(defs.len()) <= 256 {
            for def in defs {
                found.push(
                    self.attrs
                        .iter()
                        .position(|attr| self.scratch[attr.name.clone()] == *def.name),
                );
            }
        } else {
            let by_name: HashMap<&str, usize> = self
                .attrs
                .iter()
                .enumerate()
                .rev()
                .map(|(i, attr)| (&self.scratch[attr.name.clone()], i))
                .collect();
            found.extend(defs.iter().map(|def| by_name.get(&*def.name).copied()));
        }
        let mut added = 0usize;
        for (def, found) in defs.iter().zip(found) {
            match found {
                Some(i) => {
                    if !def.cdata {
                        let normalized =
                            normalize_tokens(&self.scratch[self.attrs[i].value.clone()]);
                        if let Cow::Owned(value) = normalized {
                            let start = self.scratch.len();
                            self.scratch.push_str(&value);
                            self.attrs[i].value = start..self.scratch.len();
                        }
                    }
                }
                None => {
                    if let Some(default) = &def.default {
                        let name = self.scratch.len()..self.scratch.len() + def.name.len();
                        self.scratch.push_str(&def.name);
                        let value = self.scratch.len()..self.scratch.len() + default.len();
                        self.scratch.push_str(default);
                        self.attrs.push(RawAttr { name, value, pos });
                        // What an attribute costs the tree, more or less.
                        added += def.name.len() + default.len() + 16;
                    }
                }
            }
        }
        self.charge(pos, added)
    }

    /// Puts the namespace declarations among the attributes in scope.
    fn declare_namespaces(&mut self) -> PResult<()> {
        for i in 0..self.attrs.len() {
            let attr = &self.attrs[i];
            let name = &self.scratch[attr.name.clone()];
            let uri = &self.scratch[attr.value.clone()];
            let prefix = match name.strip_prefix("xmlns") {
                Some("") => "",
                Some(rest) => match rest.strip_prefix(':') {
                    Some(prefix) => prefix,
                    None => continue,
                },
                None => continue,
            };
            if name != "xmlns" {
                if prefix.is_empty() || prefix.contains(':') {
                    // Not a qualified name: reported with the attributes.
                    continue;
                }
                if prefix == "xmlns" {
                    return self.fail(attr.pos, "the prefix 'xmlns' cannot be declared");
                }
                if (prefix == "xml") != (uri == XML_NAMESPACE) {
                    return self.fail(
                        attr.pos,
                        if prefix == "xml" {
                            "the prefix 'xml' cannot be bound to another namespace"
                        } else {
                            "only the prefix 'xml' can be bound to the XML namespace"
                        },
                    );
                }
                if uri.is_empty() {
                    return self.fail(
                        attr.pos,
                        format!("the declaration of the prefix '{prefix}' needs a namespace name"),
                    );
                }
                if prefix == "xml" {
                    // Already bound, to this very namespace.
                    continue;
                }
            } else if uri == XML_NAMESPACE {
                return self.fail(
                    attr.pos,
                    "the XML namespace cannot be the default namespace",
                );
            }
            if uri == XMLNS_NAMESPACE {
                return self.fail(
                    attr.pos,
                    "nothing can be bound to the namespace of 'xmlns' declarations",
                );
            }
            let prefix = self.doc.intern(prefix);
            let interned = self.doc.intern(uri);
            self.ns.declare(prefix, interned, uri);
        }
        Ok(())
    }

    /// Creates the element for a start tag whose qualified name is
    /// `qname`, in the namespace its prefix (or the default) is bound to.
    fn create_element(&mut self, qname: &str, pos: usize) -> PResult<NodeId> {
        if !is_qname(qname) {
            return self.fail(pos, format!("'{qname}' is not a valid qualified name"));
        }
        let Some((prefix, local)) = qname.split_once(':') else {
            let local = self.doc.intern(qname);
            let binding = self.ns.default_namespace();
            return Ok(match binding.map(|b| b.kind) {
                Some(NsKind::Html) => self.doc.create_element(Namespace::Html, local),
                Some(NsKind::Svg) => self.doc.create_element(Namespace::Svg, local),
                Some(NsKind::MathMl) => self.doc.create_element(Namespace::MathMl, local),
                None | Some(NsKind::None) => self.doc.create_element_ns("", "", local),
                Some(NsKind::XLink | NsKind::Other) => {
                    let uri = binding.map_or("", |b| &b.text);
                    self.doc.create_element_ns(uri, "", local)
                }
            });
        };
        let local = self.doc.intern(local);
        match prefix {
            "xmlns" => self.fail(pos, "an element name cannot have the prefix 'xmlns'"),
            "xml" => Ok(self.doc.create_element_ns(XML_NAMESPACE, prefix, local)),
            _ => {
                let binding = self
                    .doc
                    .lookup_atom(prefix)
                    .and_then(|prefix| self.ns.lookup(prefix));
                match binding {
                    Some(binding) => Ok(self.doc.create_element_ns(&binding.text, prefix, local)),
                    None => self.fail(
                        pos,
                        format!("the prefix '{prefix}' of <{qname}> is not bound to a namespace"),
                    ),
                }
            }
        }
    }

    /// Adds the attributes just read to `element`, each in the namespace
    /// its prefix is bound to, and records their expanded names in `keys`.
    fn add_attributes(&mut self, element: NodeId) -> PResult<()> {
        self.keys.clear();
        for i in 0..self.attrs.len() {
            let attr = &self.attrs[i];
            let name = &self.scratch[attr.name.clone()];
            let value = &self.scratch[attr.value.clone()];
            if !is_qname(name) {
                return self.fail(attr.pos, format!("'{name}' is not a valid qualified name"));
            }
            let key = match name.split_once(':') {
                None => {
                    let local = self.doc.intern(name);
                    let (ns, code) = if name == "xmlns" {
                        (AttrNamespace::Xmlns, 2)
                    } else {
                        (AttrNamespace::None, 0)
                    };
                    self.doc
                        .push_attribute(element, ns, AttrPrefix::None, local, value);
                    (code, local.index())
                }
                Some(("xmlns", local)) => {
                    let local = self.doc.intern(local);
                    self.doc.push_attribute(
                        element,
                        AttrNamespace::Xmlns,
                        AttrPrefix::Xmlns,
                        local,
                        value,
                    );
                    (2, local.index())
                }
                Some(("xml", local)) => {
                    let local = self.doc.intern(local);
                    self.doc.push_attribute(
                        element,
                        AttrNamespace::Xml,
                        AttrPrefix::Xml,
                        local,
                        value,
                    );
                    (1, local.index())
                }
                Some((prefix, local)) => {
                    let binding = self
                        .doc
                        .lookup_atom(prefix)
                        .and_then(|prefix| self.ns.lookup(prefix));
                    let Some(binding) = binding else {
                        return self.fail(
                            attr.pos,
                            format!(
                                "the prefix '{prefix}' of the attribute '{name}' is not bound to a namespace"
                            ),
                        );
                    };
                    let local = self.doc.intern(local);
                    if binding.kind == NsKind::XLink && prefix == "xlink" {
                        self.doc.push_attribute(
                            element,
                            AttrNamespace::XLink,
                            AttrPrefix::XLink,
                            local,
                            value,
                        );
                    } else {
                        self.doc
                            .push_attribute_ns(element, &binding.text, prefix, local, value);
                    }
                    (3 + u64::from(binding.uri.index()), local.index())
                }
            };
            self.keys.push((key, i));
        }
        Ok(())
    }

    /// Without namespace processing a name is just a name: every attribute
    /// is in no namespace, under its qualified name.
    fn add_plain_attributes(&mut self, element: NodeId) {
        self.keys.clear();
        for (i, attr) in self.attrs.iter().enumerate() {
            let local = self.doc.intern(&self.scratch[attr.name.clone()]);
            self.doc.push_attribute(
                element,
                AttrNamespace::None,
                AttrPrefix::None,
                local,
                &self.scratch[attr.value.clone()],
            );
            self.keys.push(((0, local.index()), i));
        }
    }

    /// "Unique Att Spec" (3.1) and, with namespaces, "Attributes Unique"
    /// (Namespaces in XML, 6.3): no two attributes of a tag have the same
    /// expanded name.
    fn check_unique_attributes(&mut self) -> PResult<()> {
        if self.keys.len() < 2 {
            return Ok(());
        }
        let duplicate = if self.keys.len() <= 8 {
            self.keys.iter().enumerate().find_map(|(n, (key, i))| {
                self.keys[..n]
                    .iter()
                    .any(|(earlier, _)| earlier == key)
                    .then_some(*i)
            })
        } else {
            // Stable, so of two equal names the later attribute is second.
            self.keys.sort();
            self.keys
                .windows(2)
                .find(|pair| pair[0].0 == pair[1].0)
                .map(|pair| pair[1].1)
        };
        match duplicate.and_then(|i| self.attrs.get(i)) {
            Some(attr) => self.fail(
                attr.pos,
                format!(
                    "attribute '{}' is given twice",
                    &self.scratch[attr.name.clone()]
                ),
            ),
            None => Ok(()),
        }
    }
}

/// The second step of attribute-value normalisation, for attributes whose
/// declared type is not CDATA: leading and trailing spaces go, and runs of
/// spaces become one.
pub(crate) fn normalize_tokens(value: &str) -> Cow<'_, str> {
    if !value.starts_with(' ') && !value.ends_with(' ') && !value.contains("  ") {
        return Cow::Borrowed(value);
    }
    let mut out = String::with_capacity(value.len());
    for token in value.split(' ').filter(|token| !token.is_empty()) {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(token);
    }
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_ends() {
        assert_eq!(normalize_line_ends("a\nb"), "a\nb");
        assert!(matches!(normalize_line_ends("a\nb"), Cow::Borrowed(_)));
        assert_eq!(normalize_line_ends("a\r\nb\rc\r\r\nd\r"), "a\nb\nc\n\nd\n");
        assert_eq!(normalize_line_ends("\r"), "\n");
    }

    #[test]
    fn positions() {
        let text = "ab\ncdé\u{1F600}f\n";
        assert_eq!(position(text, 0), (1, 1));
        assert_eq!(position(text, 2), (1, 3));
        assert_eq!(position(text, 3), (2, 1));
        // After "cdé" and the emoji (4 bytes, one character).
        assert_eq!(position(text, 3 + 2 + 2 + 4), (2, 5));
        // In the middle of a character: the character's own position.
        assert_eq!(position(text, 3 + 2 + 2 + 1), (2, 4));
        assert_eq!(position(text, 1000), (3, 1));
    }

    #[test]
    fn token_normalization() {
        assert_eq!(normalize_tokens("a b"), "a b");
        assert_eq!(normalize_tokens("  a   b  "), "a b");
        assert_eq!(normalize_tokens("   "), "");
        assert_eq!(normalize_tokens(""), "");
    }
}

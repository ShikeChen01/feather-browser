//! The document type declaration and its internal subset (2.8, 3.2-3.4,
//! 4.2, 4.7).
//!
//! A non-validating processor has to check every declaration for
//! well-formedness and to use three things from them: internal entities,
//! attribute defaults, and attribute types (for value normalisation).
//! External entities, the external subset included, are never fetched.

use std::collections::{HashMap, HashSet};

use crate::chars::{is_bad_char_at, is_pubid_byte, is_qname, scan_name, scan_nmtoken, skip_space};
use crate::parser::{PResult, Parser, normalize_tokens};

/// The public identifiers for which the HTML standard has a browser act as
/// if the external subset declared every HTML named character reference
/// ("Parsing XML documents").
const XHTML_PUBLIC_IDS: [&str; 11] = [
    "-//W3C//DTD XHTML 1.0 Transitional//EN",
    "-//W3C//DTD XHTML 1.1//EN",
    "-//W3C//DTD XHTML 1.0 Strict//EN",
    "-//W3C//DTD XHTML 1.0 Frameset//EN",
    "-//W3C//DTD XHTML Basic 1.0//EN",
    "-//W3C//DTD XHTML 1.1 plus MathML 2.0//EN",
    "-//W3C//DTD XHTML 1.1 plus MathML 2.0 plus SVG 1.1//EN",
    "-//W3C//DTD MathML 2.0//EN",
    "-//WAPFORUM//DTD XHTML Mobile 1.0//EN",
    "-//WAPFORUM//DTD XHTML Mobile 1.1//EN",
    "-//WAPFORUM//DTD XHTML Mobile 1.2//EN",
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum EntityKind {
    /// Declared with a value: the replacement text is at hand.
    Internal,
    /// An external parsed entity. Never fetched.
    External,
    /// Declared with `NDATA`.
    Unparsed,
}

pub(crate) struct Entity {
    pub kind: EntityKind,
    /// The replacement text of an internal entity. Empty while the entity
    /// is being expanded (see `expanding`).
    pub value: String,
    pub expanding: bool,
    /// Declared in the replacement text of a parameter entity.
    pub in_pe: bool,
}

pub(crate) struct ParamEntity {
    /// The replacement text; `None` for an external entity.
    value: Option<String>,
    expanding: bool,
}

/// One attribute of an attribute-list declaration.
pub(crate) struct AttDef {
    pub name: Box<str>,
    /// The declared type is CDATA.
    pub cdata: bool,
    /// The default value, normalised.
    pub default: Option<Box<str>>,
}

/// The attributes declared for one element type.
#[derive(Default)]
pub(crate) struct AttList {
    /// In declaration order.
    pub defs: Vec<AttDef>,
    /// The names in `defs`: the first declaration of an attribute is the
    /// one that counts, and a long list should not be searched for each.
    names: HashSet<Box<str>>,
}

/// What the parser keeps from the prolog.
#[derive(Default)]
pub(crate) struct Dtd {
    pub general: HashMap<String, Entity>,
    params: HashMap<String, ParamEntity>,
    /// Element type name -> its declared attributes.
    pub attlists: HashMap<String, AttList>,
    /// The DOCTYPE names an external subset.
    pub has_external_subset: bool,
    /// The internal subset refers to a parameter entity.
    pub has_pe_refs: bool,
    /// `standalone="yes"`.
    pub standalone: bool,
    /// A parameter entity that was not read has been referenced: entity
    /// and attribute-list declarations after it are not to be used (5.1).
    ignoring: bool,
    /// The DOCTYPE has one of the XHTML public identifiers.
    pub xhtml: bool,
}

/// Where a run of markup declarations is being read from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Subset {
    /// The internal subset: ends at `]`.
    Internal,
    /// The replacement text of a parameter entity: ends with the text.
    Entity,
}

impl Parser<'_> {
    /// White space, which must be there.
    fn space(&self, src: &str, pos: usize, what: &str) -> PResult<usize> {
        let after = skip_space(src.as_bytes(), pos);
        if after == pos {
            return self.fail(pos, format!("white space expected {what}"));
        }
        Ok(after)
    }

    /// A name, which must be there.
    fn name<'s>(&self, src: &'s str, pos: usize, what: &str) -> PResult<(&'s str, usize)> {
        match scan_name(src, pos) {
            Some(end) => Ok((&src[pos..end], end)),
            None => self.fail(pos, format!("{what} expected")),
        }
    }

    /// `doctypedecl` (production 28). `pos` is at `<!DOCTYPE`.
    pub(crate) fn doctype(&mut self, src: &str, pos: usize) -> PResult<usize> {
        let bytes = src.as_bytes();
        let mut p = self.space(src, pos + 9, "after '<!DOCTYPE'")?;
        let (name, name_end) = self.name(src, p, "the name of the document type")?;
        if self.opts.namespaces && !is_qname(name) {
            return self.fail(p, format!("'{name}' is not a valid qualified name"));
        }
        p = skip_space(bytes, name_end);
        let (mut public_id, mut system_id) = ("", "");
        if p > name_end && matches!(bytes.get(p), Some(b'S' | b'P')) {
            let (public, system, end) = self.external_id(src, p, false)?;
            public_id = public;
            system_id = system.unwrap_or("");
            self.dtd.has_external_subset = true;
            p = skip_space(bytes, end);
        }
        self.dtd.xhtml = XHTML_PUBLIC_IDS.contains(&public_id);
        let node = self.doc.create_doctype(name, public_id, system_id);
        self.doc.append_child(self.doc.root(), node);
        if bytes.get(p) == Some(&b'[') {
            p = self.subset(src, p + 1, Subset::Internal)?;
            p = skip_space(bytes, p + 1);
        }
        if bytes.get(p) != Some(&b'>') {
            return self.fail(p, "'>' expected at the end of the DOCTYPE declaration");
        }
        Ok(p + 1)
    }

    /// `ExternalID` (production 75) or, where `public_only` allows it,
    /// `PublicID` (production 83): the public identifier (empty for
    /// `SYSTEM`), the system identifier, and the position after them.
    fn external_id<'s>(
        &self,
        src: &'s str,
        pos: usize,
        public_only: bool,
    ) -> PResult<(&'s str, Option<&'s str>, usize)> {
        let bytes = src.as_bytes();
        let rest = &bytes[pos..];
        if rest.starts_with(b"SYSTEM") {
            let p = self.space(src, pos + 6, "after 'SYSTEM'")?;
            let (system, end) = self.quoted(src, p, "a system identifier in quotes")?;
            self.check_chars(src, p, end)?;
            return Ok(("", Some(system), end));
        }
        if !rest.starts_with(b"PUBLIC") {
            return self.fail(pos, "'SYSTEM' or 'PUBLIC' expected");
        }
        let p = self.space(src, pos + 6, "after 'PUBLIC'")?;
        let (public, end) = self.quoted(src, p, "a public identifier in quotes")?;
        if let Some(bad) = public.bytes().position(|b| !is_pubid_byte(b)) {
            return self.fail(p + 1 + bad, "character not allowed in a public identifier");
        }
        let q = skip_space(bytes, end);
        if !matches!(bytes.get(q), Some(b'"' | b'\'')) {
            if public_only {
                return Ok((public, None, end));
            }
            return self.fail(q, "a system identifier in quotes expected");
        }
        if q == end {
            return self.fail(q, "white space expected before the system identifier");
        }
        let (system, end) = self.quoted(src, q, "a system identifier in quotes")?;
        self.check_chars(src, q, end)?;
        Ok((public, Some(system), end))
    }

    /// Markup declarations and what may stand between them (`intSubset`,
    /// production 28b; `extSubsetDecl`, production 31, for the replacement
    /// text of a parameter entity). Returns the position of the closing
    /// `]` for the internal subset, and the end of the text for an entity.
    fn subset(&mut self, src: &str, mut pos: usize, level: Subset) -> PResult<usize> {
        let bytes = src.as_bytes();
        // `INCLUDE` sections that are open. They are counted, not recursed
        // into: what is in one is read as if the markers were not there.
        let mut included = 0usize;
        loop {
            pos = skip_space(bytes, pos);
            let rest = &bytes[pos..];
            match rest.first() {
                None => {
                    if included > 0 {
                        return self.fail(pos, "conditional section is not closed");
                    }
                    return match level {
                        Subset::Entity => Ok(pos),
                        Subset::Internal => self.fail(pos, "the DOCTYPE declaration is not closed"),
                    };
                }
                Some(b']') => {
                    if included > 0 && rest.starts_with(b"]]>") {
                        included -= 1;
                        pos += 3;
                    } else if level == Subset::Internal && included == 0 {
                        return Ok(pos);
                    } else {
                        return self.fail(pos, "']' without a section to close");
                    }
                }
                Some(b'%') => pos = self.pe_reference(src, pos)?,
                Some(b'<') => {
                    pos = if rest.starts_with(b"<!--") {
                        self.comment(src, pos, None)?
                    } else if rest.starts_with(b"<?") {
                        self.processing_instruction(src, pos, None)?
                    } else if rest.starts_with(b"<!ELEMENT") {
                        self.element_decl(src, pos)?
                    } else if rest.starts_with(b"<!ATTLIST") {
                        self.attlist_decl(src, pos)?
                    } else if rest.starts_with(b"<!ENTITY") {
                        self.entity_decl(src, pos, level != Subset::Internal)?
                    } else if rest.starts_with(b"<!NOTATION") {
                        self.notation_decl(src, pos)?
                    } else if rest.starts_with(b"<![") {
                        if level == Subset::Internal {
                            return self.fail(
                                pos,
                                "conditional sections are not allowed in the internal subset",
                            );
                        }
                        let (after, is_include) = self.conditional_section(src, pos)?;
                        included += usize::from(is_include);
                        after
                    } else {
                        return self.fail(pos, "this is not a markup declaration");
                    };
                }
                Some(_) => {
                    return self.fail(
                        pos,
                        "only markup declarations are allowed in the DOCTYPE declaration",
                    );
                }
            }
        }
    }

    /// A parameter-entity reference between declarations (`DeclSep`,
    /// production 28a). `pos` is at `%`.
    fn pe_reference(&mut self, src: &str, pos: usize) -> PResult<usize> {
        let (name, end) = self.name(src, pos + 1, "the name of a parameter entity")?;
        if src.as_bytes().get(end) != Some(&b';') {
            return self.fail(end, "';' expected after the name of a parameter entity");
        }
        self.dtd.has_pe_refs = true;
        let len = match self.dtd.params.get(name) {
            Some(entity) if entity.expanding => {
                return self.fail(pos, format!("parameter entity '{name}' refers to itself"));
            }
            Some(entity) => entity.value.as_ref().map(String::len),
            None => None,
        };
        let Some(len) = len else {
            // Not declared here, or external and so not read. The
            // declarations it stands for may override later ones, so those
            // may no longer be used, unless the document says that it
            // stands alone.
            if !self.dtd.standalone {
                self.dtd.ignoring = true;
            }
            return Ok(end + 1);
        };
        let saved = self.enter_entity(pos, len)?;
        let text = match self.dtd.params.get_mut(name) {
            Some(entity) => {
                entity.expanding = true;
                entity.value.take().unwrap_or_default()
            }
            None => String::new(),
        };
        let result = self.subset(&text, 0, Subset::Entity);
        self.leave_entity(saved);
        if let Some(entity) = self.dtd.params.get_mut(name) {
            entity.expanding = false;
            entity.value = Some(text);
        }
        result?;
        Ok(end + 1)
    }

    /// The start of a `conditionalSect` (production 61), which only the
    /// replacement text of a parameter entity may contain. `pos` is at
    /// `<![`. For `INCLUDE` this reads the opening `<![INCLUDE[` and
    /// returns true: the caller reads the contents and the `]]>`. For
    /// `IGNORE` it skips the whole section.
    fn conditional_section(&mut self, src: &str, pos: usize) -> PResult<(usize, bool)> {
        let bytes = src.as_bytes();
        let p = skip_space(bytes, pos + 3);
        let (keyword, end) = self.name(src, p, "'INCLUDE' or 'IGNORE'")?;
        let open = skip_space(bytes, end);
        if bytes.get(open) != Some(&b'[') {
            return self.fail(open, format!("'[' expected after '{keyword}'"));
        }
        match keyword {
            "INCLUDE" => Ok((open + 1, true)),
            "IGNORE" => {
                // `ignoreSectContents` (production 64): sections nest.
                let mut depth = 1usize;
                let mut p = open + 1;
                while depth > 0 {
                    let Some(next) = bytes[p..].iter().position(|&b| b == b'<' || b == b']') else {
                        return self.fail(pos, "conditional section is not closed");
                    };
                    p += next;
                    if bytes[p..].starts_with(b"<![") {
                        depth += 1;
                        p += 3;
                    } else if bytes[p..].starts_with(b"]]>") {
                        depth -= 1;
                        p += 3;
                    } else {
                        p += 1;
                    }
                }
                self.check_chars(src, open + 1, p)?;
                Ok((p, false))
            }
            _ => self.fail(p, "'INCLUDE' or 'IGNORE' expected"),
        }
    }

    /// The `>` that ends a declaration, after optional white space.
    fn end_of_declaration(&self, src: &str, pos: usize, what: &str) -> PResult<usize> {
        let p = skip_space(src.as_bytes(), pos);
        if src.as_bytes().get(p) != Some(&b'>') {
            return self.fail(
                p,
                format!("'>' expected at the end of the {what} declaration"),
            );
        }
        Ok(p + 1)
    }

    /// `elementdecl` (production 45). `pos` is at `<!ELEMENT`.
    fn element_decl(&mut self, src: &str, pos: usize) -> PResult<usize> {
        let bytes = src.as_bytes();
        let p = self.space(src, pos + 9, "after '<!ELEMENT'")?;
        let (name, end) = self.name(src, p, "an element name")?;
        if self.opts.namespaces && !is_qname(name) {
            return self.fail(p, format!("'{name}' is not a valid qualified name"));
        }
        let p = self.space(src, end, "after the element name")?;
        let rest = &bytes[p..];
        let end = if rest.starts_with(b"EMPTY") {
            p + 5
        } else if rest.starts_with(b"ANY") {
            p + 3
        } else if rest.starts_with(b"(") {
            self.content_model(src, p)?
        } else {
            return self.fail(
                p,
                "'EMPTY', 'ANY' or a content model in parentheses expected",
            );
        };
        self.end_of_declaration(src, end, "element")
    }

    /// `Mixed` or `children` (productions 51 and 47). `pos` is at the
    /// opening parenthesis. Groups nest on a stack of their own, not on
    /// the call stack.
    fn content_model(&mut self, src: &str, pos: usize) -> PResult<usize> {
        let bytes = src.as_bytes();
        let mut p = skip_space(bytes, pos + 1);
        if bytes[p..].starts_with(b"#PCDATA") {
            // Mixed content.
            p += 7;
            let mut names = false;
            loop {
                p = skip_space(bytes, p);
                match bytes.get(p) {
                    Some(b')') => {
                        p += 1;
                        break;
                    }
                    Some(b'|') => {
                        p = skip_space(bytes, p + 1);
                        let (name, end) = self.name(src, p, "an element name")?;
                        if self.opts.namespaces && !is_qname(name) {
                            return self.fail(p, format!("'{name}' is not a valid qualified name"));
                        }
                        names = true;
                        p = end;
                    }
                    _ => return self.fail(p, "'|' or ')' expected in mixed content"),
                }
            }
            if bytes.get(p) == Some(&b'*') {
                return Ok(p + 1);
            }
            if names {
                return self.fail(p, "mixed content with element names must end in ')*'");
            }
            return Ok(p);
        }
        // Element content. One entry per open group: the separator it uses
        // (0 while it has only one member).
        let mut groups: Vec<u8> = vec![0];
        p = pos + 1;
        loop {
            // A content particle.
            p = skip_space(bytes, p);
            if bytes.get(p) == Some(&b'(') {
                groups.push(0);
                p += 1;
                continue;
            }
            let (name, end) = self.name(src, p, "an element name or '('")?;
            if self.opts.namespaces && !is_qname(name) {
                return self.fail(p, format!("'{name}' is not a valid qualified name"));
            }
            p = end;
            if matches!(bytes.get(p), Some(b'?' | b'*' | b'+')) {
                p += 1;
            }
            // What follows a particle: a separator, or the end of groups.
            loop {
                p = skip_space(bytes, p);
                match bytes.get(p) {
                    Some(b')') => {
                        p += 1;
                        groups.pop();
                        if matches!(bytes.get(p), Some(b'?' | b'*' | b'+')) {
                            p += 1;
                        }
                        if groups.is_empty() {
                            return Ok(p);
                        }
                    }
                    Some(&separator @ (b'|' | b',')) => {
                        match groups.last_mut() {
                            Some(used) if *used == 0 => *used = separator,
                            Some(used) if *used == separator => {}
                            _ => {
                                return self.fail(p, "a group cannot mix ',' and '|'");
                            }
                        }
                        p += 1;
                        break;
                    }
                    _ => return self.fail(p, "',', '|' or ')' expected in a content model"),
                }
            }
        }
    }

    /// `AttlistDecl` (production 52). `pos` is at `<!ATTLIST`.
    fn attlist_decl(&mut self, src: &str, pos: usize) -> PResult<usize> {
        let bytes = src.as_bytes();
        let p = self.space(src, pos + 9, "after '<!ATTLIST'")?;
        let (element, mut p) = self.name(src, p, "an element name")?;
        if self.opts.namespaces && !is_qname(element) {
            return self.fail(pos, format!("'{element}' is not a valid qualified name"));
        }
        loop {
            let q = skip_space(bytes, p);
            if bytes.get(q) == Some(&b'>') {
                return Ok(q + 1);
            }
            if q == p {
                return self.fail(
                    q,
                    "white space or '>' expected in an attribute-list declaration",
                );
            }
            let (attribute, end) = self.name(src, q, "an attribute name")?;
            if self.opts.namespaces && !is_qname(attribute) {
                return self.fail(q, format!("'{attribute}' is not a valid qualified name"));
            }
            let mut r = self.space(src, end, "after the attribute name")?;
            // AttType
            let cdata;
            if bytes.get(r) == Some(&b'(') {
                r = self.enumeration(src, r, false)?;
                cdata = false;
            } else {
                let (kind, end) = self.name(src, r, "an attribute type")?;
                cdata = kind == "CDATA";
                match kind {
                    "CDATA" | "ID" | "IDREF" | "IDREFS" | "ENTITY" | "ENTITIES" | "NMTOKEN"
                    | "NMTOKENS" => r = end,
                    "NOTATION" => {
                        let open = self.space(src, end, "after 'NOTATION'")?;
                        if bytes.get(open) != Some(&b'(') {
                            return self.fail(open, "'(' expected after 'NOTATION'");
                        }
                        r = self.enumeration(src, open, true)?;
                    }
                    _ => return self.fail(r, format!("'{kind}' is not an attribute type")),
                }
            }
            r = self.space(src, r, "after the attribute type")?;
            // DefaultDecl
            let mut default = None;
            let mut literal = None;
            match bytes.get(r) {
                Some(b'#') => {
                    let (keyword, end) =
                        self.name(src, r + 1, "'REQUIRED', 'IMPLIED' or 'FIXED'")?;
                    match keyword {
                        "REQUIRED" | "IMPLIED" => r = end,
                        "FIXED" => literal = Some(self.space(src, end, "after '#FIXED'")?),
                        _ => {
                            return self
                                .fail(r, format!("'#{keyword}' is not a default declaration"));
                        }
                    }
                }
                Some(b'"' | b'\'') => literal = Some(r),
                _ => {
                    return self.fail(
                        r,
                        "'#REQUIRED', '#IMPLIED', '#FIXED' or a default value in quotes expected",
                    );
                }
            }
            if let Some(start) = literal {
                let quote = match bytes.get(start) {
                    Some(&quote @ (b'"' | b'\'')) => quote,
                    _ => return self.fail(start, "a default value in quotes expected"),
                };
                self.scratch.clear();
                r = self.attr_text(src, start + 1, Some(quote))?;
                default = Some(if cdata {
                    self.scratch.as_str().into()
                } else {
                    normalize_tokens(&self.scratch).into()
                });
            }
            // The first declaration of an attribute is the one that counts.
            if !self.dtd.ignoring {
                if !self.dtd.attlists.contains_key(element) {
                    self.dtd
                        .attlists
                        .insert(element.to_owned(), AttList::default());
                }
                if let Some(list) = self.dtd.attlists.get_mut(element)
                    && list.names.insert(attribute.into())
                {
                    list.defs.push(AttDef {
                        name: attribute.into(),
                        cdata,
                        default,
                    });
                }
            }
            p = r;
        }
    }

    /// `Enumeration` (production 59) or the parenthesised part of
    /// `NotationType` (production 58). `pos` is at `(`.
    fn enumeration(&self, src: &str, pos: usize, names: bool) -> PResult<usize> {
        let bytes = src.as_bytes();
        let mut p = pos + 1;
        loop {
            p = skip_space(bytes, p);
            let end = if names {
                scan_name(src, p)
            } else {
                scan_nmtoken(src, p)
            };
            let Some(end) = end else {
                return self.fail(p, "a name expected in the list of allowed values");
            };
            if names && self.opts.namespaces && src[p..end].contains(':') {
                return self.fail(p, "a notation name cannot contain a colon");
            }
            p = skip_space(bytes, end);
            match bytes.get(p) {
                Some(b'|') => p += 1,
                Some(b')') => return Ok(p + 1),
                _ => return self.fail(p, "'|' or ')' expected in the list of allowed values"),
            }
        }
    }

    /// `EntityDecl` (production 70). `pos` is at `<!ENTITY`. `in_pe` says
    /// that the declaration is in the replacement text of a parameter
    /// entity.
    fn entity_decl(&mut self, src: &str, pos: usize, in_pe: bool) -> PResult<usize> {
        let bytes = src.as_bytes();
        let mut p = self.space(src, pos + 8, "after '<!ENTITY'")?;
        let parameter = bytes.get(p) == Some(&b'%');
        if parameter {
            p = self.space(src, p + 1, "after '%'")?;
        }
        let (name, end) = self.name(src, p, "an entity name")?;
        if self.opts.namespaces && name.contains(':') {
            return self.fail(
                p,
                format!("an entity name cannot contain a colon: '{name}'"),
            );
        }
        p = self.space(src, end, "after the entity name")?;
        let mut kind = EntityKind::Internal;
        let mut value = None;
        if matches!(bytes.get(p), Some(b'"' | b'\'')) {
            let mut text = String::new();
            p = self.entity_value(src, p, &mut text)?;
            value = Some(text);
        } else {
            let (_, _, end) = self.external_id(src, p, false)?;
            kind = EntityKind::External;
            p = end;
            let q = skip_space(bytes, p);
            if bytes[q..].starts_with(b"NDATA") {
                if q == p {
                    return self.fail(q, "white space expected before 'NDATA'");
                }
                if parameter {
                    return self.fail(q, "a parameter entity cannot be an unparsed entity");
                }
                let q = self.space(src, q + 5, "after 'NDATA'")?;
                let (notation, end) = self.name(src, q, "a notation name")?;
                if self.opts.namespaces && notation.contains(':') {
                    return self.fail(q, "a notation name cannot contain a colon");
                }
                kind = EntityKind::Unparsed;
                p = end;
            }
        }
        let end = self.end_of_declaration(src, p, "entity")?;
        // The first declaration of an entity is the one that counts.
        if !self.dtd.ignoring {
            if parameter {
                if !self.dtd.params.contains_key(name) {
                    self.dtd.params.insert(
                        name.to_owned(),
                        ParamEntity {
                            value,
                            expanding: false,
                        },
                    );
                }
            } else if !self.dtd.general.contains_key(name) {
                self.dtd.general.insert(
                    name.to_owned(),
                    Entity {
                        kind,
                        value: value.unwrap_or_default(),
                        expanding: false,
                        in_pe,
                    },
                );
            }
        }
        Ok(end)
    }

    /// `EntityValue` (production 9) at `pos`, which is at the opening
    /// quote. Appends the replacement text (4.5) to `out`: character
    /// references are replaced, general-entity references are kept.
    fn entity_value(&self, src: &str, pos: usize, out: &mut String) -> PResult<usize> {
        let bytes = src.as_bytes();
        let quote = bytes[pos];
        let mut p = pos + 1;
        loop {
            let start = p;
            while let Some(&b) = bytes.get(p) {
                if b == quote
                    || matches!(b, b'%' | b'&' | 0xEF)
                    || (b < 0x20 && b != b'\n' && b != b'\t')
                {
                    break;
                }
                p += 1;
            }
            out.push_str(&src[start..p]);
            match bytes.get(p) {
                None => return self.fail(pos, "entity value is not closed"),
                Some(&b) if b == quote => return Ok(p + 1),
                Some(b'%') => {
                    return self.fail(
                        p,
                        if scan_name(src, p + 1).is_some() {
                            "in the internal subset, a parameter-entity reference cannot be used inside a declaration"
                        } else {
                            "'%' in an entity value must be written '&#37;'"
                        },
                    );
                }
                Some(b'&') => {
                    if bytes.get(p + 1) == Some(&b'#') {
                        let (c, end) = self.char_ref(src, p)?;
                        out.push(c);
                        p = end;
                    } else {
                        let end = self.entity_ref_name(src, p)? + 1;
                        out.push_str(&src[p..end]);
                        p = end;
                    }
                }
                Some(_) => {
                    if is_bad_char_at(bytes, p) {
                        return self.fail(p, "character not allowed in XML");
                    }
                    let c = src[p..].chars().next().unwrap_or('\u{FFFD}');
                    out.push(c);
                    p += c.len_utf8();
                }
            }
        }
    }

    /// `NotationDecl` (production 82). `pos` is at `<!NOTATION`.
    fn notation_decl(&mut self, src: &str, pos: usize) -> PResult<usize> {
        let p = self.space(src, pos + 10, "after '<!NOTATION'")?;
        let (name, end) = self.name(src, p, "a notation name")?;
        if self.opts.namespaces && name.contains(':') {
            return self.fail(
                p,
                format!("a notation name cannot contain a colon: '{name}'"),
            );
        }
        let p = self.space(src, end, "after the notation name")?;
        let (_, _, end) = self.external_id(src, p, true)?;
        self.end_of_declaration(src, end, "notation")
    }
}

//! WHATWG DOM §7.1 `DOMTokenList` (`classList`, `relList`, …) over an
//! element attribute of a [`feather_dom::Document`].

use std::fmt;

use feather_dom::{Atom, Document, NodeId, NodeKind};

use crate::mutation::MutationObservers;

/// `DOMTokenList` failures (DOMException names).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum TokenListError {
    /// A token was the empty string (`SyntaxError`).
    Syntax,
    /// A token contained ASCII whitespace (`InvalidCharacterError`).
    InvalidCharacter,
    /// `supports()` on an attribute that defines no supported tokens
    /// (`TypeError`).
    NoSupportedTokens,
    /// Allocation failure.
    OutOfMemory,
}

impl fmt::Display for TokenListError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Syntax => "SyntaxError: the token must not be empty",
            Self::InvalidCharacter => "InvalidCharacterError: the token must not contain ASCII whitespace",
            Self::NoSupportedTokens => "TypeError: the attribute has no supported tokens",
            Self::OutOfMemory => "out of memory",
        })
    }
}

impl std::error::Error for TokenListError {}

fn is_ascii_ws(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\x0C' | '\r' | ' ')
}

/// The DOM "ordered set parser": split on ASCII whitespace, drop duplicates,
/// keep first-occurrence order.
pub fn parse_ordered_set(input: &str) -> Vec<&str> {
    let mut out: Vec<&str> = Vec::new();
    for token in input.split(is_ascii_ws).filter(|t| !t.is_empty()) {
        if !out.contains(&token) {
            if out.try_reserve(1).is_err() {
                break;
            }
            out.push(token);
        }
    }
    out
}

/// Validates one token argument (§7.1 steps for add/remove/toggle/replace).
pub fn validate_token(token: &str) -> Result<(), TokenListError> {
    if token.is_empty() {
        return Err(TokenListError::Syntax);
    }
    if token.chars().any(is_ascii_ws) {
        return Err(TokenListError::InvalidCharacter);
    }
    Ok(())
}

/// `supports(token)` (DOM §7.1 "validation steps"): `supported` is the
/// attribute's supported tokens (e.g. the `rel` keywords the user agent
/// implements for `link.relList`), or `None` for attributes such as `class`
/// that define none.
pub fn supports(token: &str, supported: Option<&[&str]>) -> Result<bool, TokenListError> {
    let supported = supported.ok_or(TokenListError::NoSupportedTokens)?;
    Ok(supported.iter().any(|s| s.eq_ignore_ascii_case(token)))
}

/// A `DOMTokenList` bound to (`document`, `element`, `attribute`).
///
/// It is a short-lived view: it borrows the document mutably, so its token
/// set cannot go stale while it exists. A binding keeps only the
/// `(element, attribute)` ids in its `classList` object and builds a view
/// per call; the token set is reparsed from the attribute each time, which
/// is the standard's "attribute change steps" done lazily.
pub struct DomTokenList<'a> {
    doc: &'a mut Document,
    element: NodeId,
    attr: Atom,
    tokens: Vec<String>,
    observers: Option<&'a mut MutationObservers>,
}

impl<'a> DomTokenList<'a> {
    /// Binds a token list to `element`'s null-namespace attribute `attr`.
    pub fn new(doc: &'a mut Document, element: NodeId, attr: Atom) -> Self {
        let mut list = Self {
            doc,
            element,
            attr,
            tokens: Vec::new(),
            observers: None,
        };
        list.reparse();
        list
    }

    /// As [`new`](Self::new), queueing `attributes` mutation records on every
    /// attribute change.
    pub fn with_observers(
        doc: &'a mut Document,
        element: NodeId,
        attr: Atom,
        observers: &'a mut MutationObservers,
    ) -> Self {
        let mut list = Self::new(doc, element, attr);
        list.observers = Some(observers);
        list
    }

    fn reparse(&mut self) {
        self.tokens.clear();
        let value = self.doc.attribute(self.element, self.attr).unwrap_or("");
        for t in parse_ordered_set(value) {
            if self.tokens.try_reserve(1).is_err() {
                break;
            }
            self.tokens.push(t.to_owned());
        }
    }

    /// `length`.
    pub fn len(&self) -> usize {
        self.tokens.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tokens.is_empty()
    }

    /// `item(index)`.
    pub fn item(&self, index: usize) -> Option<&str> {
        self.tokens.get(index).map(String::as_str)
    }

    /// `contains(token)` (no validation, per spec).
    pub fn contains(&self, token: &str) -> bool {
        self.tokens.iter().any(|t| t == token)
    }

    /// Iterates tokens in order.
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.tokens.iter().map(String::as_str)
    }

    /// `value` getter: the attribute value (not the serialized set).
    pub fn value(&self) -> &str {
        self.doc.attribute(self.element, self.attr).unwrap_or("")
    }

    /// `value` setter: sets the attribute to `value` verbatim.
    pub fn set_value(&mut self, value: &str) {
        self.write_attribute(value);
        self.reparse();
    }

    /// `add(...tokens)`.
    pub fn add(&mut self, tokens: &[&str]) -> Result<(), TokenListError> {
        for t in tokens {
            validate_token(t)?;
        }
        for t in tokens {
            if !self.contains(t) {
                self.push_token(t)?;
            }
        }
        self.update();
        Ok(())
    }

    /// `remove(...tokens)`.
    pub fn remove(&mut self, tokens: &[&str]) -> Result<(), TokenListError> {
        for t in tokens {
            validate_token(t)?;
        }
        self.tokens.retain(|existing| !tokens.contains(&existing.as_str()));
        self.update();
        Ok(())
    }

    /// `toggle(token, force)`; returns whether `token` is now present.
    pub fn toggle(&mut self, token: &str, force: Option<bool>) -> Result<bool, TokenListError> {
        validate_token(token)?;
        if self.contains(token) {
            if force != Some(true) {
                self.tokens.retain(|t| t != token);
                self.update();
                return Ok(false);
            }
            return Ok(true);
        }
        if force != Some(false) {
            self.push_token(token)?;
            self.update();
            return Ok(true);
        }
        Ok(false)
    }

    /// `replace(token, newToken)`; returns whether `token` was present.
    pub fn replace(&mut self, token: &str, new_token: &str) -> Result<bool, TokenListError> {
        if token.is_empty() || new_token.is_empty() {
            return Err(TokenListError::Syntax);
        }
        validate_token(token)?;
        validate_token(new_token)?;
        let Some(first) = self
            .tokens
            .iter()
            .position(|t| t == token || t == new_token)
        else {
            return Ok(false);
        };
        if !self.contains(token) {
            return Ok(false);
        }
        // Ordered-set replace: the first of token/newToken becomes newToken,
        // all other instances of either are removed.
        let mut owned = String::new();
        owned
            .try_reserve_exact(new_token.len())
            .map_err(|_| TokenListError::OutOfMemory)?;
        owned.push_str(new_token);
        self.tokens[first] = owned;
        let mut index = 0usize;
        self.tokens.retain(|t| {
            let keep = index == first || (t != token && t != new_token);
            index += 1;
            keep
        });
        self.update();
        Ok(true)
    }

    /// The ordered set serializer: tokens joined by U+0020.
    pub fn serialize(&self) -> String {
        let total: usize = self
            .tokens
            .iter()
            .map(String::len)
            .sum::<usize>()
            .saturating_add(self.tokens.len());
        let mut out = String::new();
        if out.try_reserve(total).is_err() {
            return out;
        }
        for (i, t) in self.tokens.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            out.push_str(t);
        }
        out
    }

    fn push_token(&mut self, token: &str) -> Result<(), TokenListError> {
        self.tokens
            .try_reserve(1)
            .map_err(|_| TokenListError::OutOfMemory)?;
        let mut owned = String::new();
        owned
            .try_reserve_exact(token.len())
            .map_err(|_| TokenListError::OutOfMemory)?;
        owned.push_str(token);
        self.tokens.push(owned);
        Ok(())
    }

    /// DOM §7.1 "update steps": skip if the attribute is absent and the set
    /// is empty; otherwise write the serialized set.
    fn update(&mut self) {
        if !self.doc.has_attribute(self.element, self.attr) && self.tokens.is_empty() {
            return;
        }
        let value = self.serialize();
        self.write_attribute(&value);
    }

    fn write_attribute(&mut self, value: &str) {
        if self.doc.kind(self.element) != NodeKind::Element {
            return;
        }
        match self.observers.as_deref_mut() {
            Some(obs) => obs.set_attribute(self.doc, self.element, self.attr, value),
            None => self.doc.set_attribute(self.element, self.attr, value),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mutation::MutationObserverInit;
    use feather_dom::{Namespace, atom};

    fn setup(class: Option<&str>) -> (Document, NodeId) {
        let mut doc = Document::new();
        let div = doc.create_element(Namespace::Html, atom::DIV);
        if let Some(c) = class {
            doc.set_attribute(div, atom::CLASS, c);
        }
        (doc, div)
    }

    #[test]
    fn parse_dedupes_in_order() {
        let (mut doc, div) = setup(Some("  b a\tb\nc  a\x0C"));
        let list = DomTokenList::new(&mut doc, div, atom::CLASS);
        assert_eq!(list.len(), 3);
        assert_eq!(list.iter().collect::<Vec<_>>(), vec!["b", "a", "c"]);
        assert_eq!(list.item(1), Some("a"));
        assert_eq!(list.item(3), None);
        assert!(list.contains("c"));
        assert!(!list.contains(""));
        // value is the raw attribute, not the serialized set.
        assert_eq!(list.value(), "  b a\tb\nc  a\x0C");
    }

    #[test]
    fn add_remove_normalizes() {
        let (mut doc, div) = setup(Some(" a  a b "));
        let mut list = DomTokenList::new(&mut doc, div, atom::CLASS);
        assert!(list.add(&["a"]).is_ok());
        assert_eq!(list.value(), "a b");
        assert!(list.add(&["c", "d", "c"]).is_ok());
        assert_eq!(list.value(), "a b c d");
        assert!(list.remove(&["b", "zz"]).is_ok());
        assert_eq!(list.value(), "a c d");
        assert!(list.remove(&["a", "c", "d"]).is_ok());
        assert_eq!(list.value(), "");
        drop(list);
        assert_eq!(doc.attribute(div, atom::CLASS), Some(""));
    }

    #[test]
    fn errors_are_atomic() {
        let (mut doc, div) = setup(Some("a"));
        let mut list = DomTokenList::new(&mut doc, div, atom::CLASS);
        assert_eq!(list.add(&["b", ""]), Err(TokenListError::Syntax));
        assert_eq!(list.add(&["b", "c d"]), Err(TokenListError::InvalidCharacter));
        assert_eq!(list.value(), "a", "nothing added on error");
        assert_eq!(list.remove(&["a\t"]), Err(TokenListError::InvalidCharacter));
        assert_eq!(list.toggle("", None), Err(TokenListError::Syntax));
        assert_eq!(list.replace("", "x"), Err(TokenListError::Syntax));
        assert_eq!(list.replace("a b", ""), Err(TokenListError::Syntax), "empty wins over whitespace");
        assert_eq!(list.replace("a", "x y"), Err(TokenListError::InvalidCharacter));
        assert!(list.contains("a"));
    }

    #[test]
    fn no_attribute_created_needlessly() {
        let (mut doc, div) = setup(None);
        let mut list = DomTokenList::new(&mut doc, div, atom::CLASS);
        assert!(list.remove(&["x"]).is_ok());
        assert_eq!(list.toggle("x", Some(false)), Ok(false));
        assert_eq!(list.replace("x", "y"), Ok(false));
        drop(list);
        assert!(!doc.has_attribute(div, atom::CLASS));
        let mut list = DomTokenList::new(&mut doc, div, atom::CLASS);
        assert!(list.add(&[]).is_ok());
        drop(list);
        assert!(!doc.has_attribute(div, atom::CLASS), "empty add on absent attr");
    }

    #[test]
    fn toggle_and_force() {
        let (mut doc, div) = setup(Some("a"));
        let mut list = DomTokenList::new(&mut doc, div, atom::CLASS);
        assert_eq!(list.toggle("b", None), Ok(true));
        assert_eq!(list.value(), "a b");
        assert_eq!(list.toggle("a", None), Ok(false));
        assert_eq!(list.value(), "b");
        assert_eq!(list.toggle("b", Some(true)), Ok(true));
        assert_eq!(list.value(), "b");
        assert_eq!(list.toggle("c", Some(false)), Ok(false));
        assert_eq!(list.toggle("c", Some(true)), Ok(true));
        assert_eq!(list.value(), "b c");
    }

    #[test]
    fn replace_ordered_set_semantics() {
        let (mut doc, div) = setup(Some("a b c b a"));
        let mut list = DomTokenList::new(&mut doc, div, atom::CLASS);
        assert_eq!(list.replace("c", "a"), Ok(true));
        assert_eq!(list.value(), "a b");
        assert_eq!(list.replace("b", "z"), Ok(true));
        assert_eq!(list.value(), "a z");
        assert_eq!(list.replace("q", "a"), Ok(false));
        assert_eq!(list.value(), "a z");
        list.set_value("  x   y x ");
        assert_eq!(list.len(), 2);
        assert_eq!(list.value(), "  x   y x ");
    }

    #[test]
    fn records_mutations_when_observed() {
        let (mut doc, div) = setup(Some("a"));
        let mut mo = MutationObservers::new();
        let id = mo.create_observer().unwrap();
        let init = MutationObserverInit {
            attribute_old_value: Some(true),
            ..Default::default()
        };
        assert!(mo.observe(id, div, init).is_ok());
        {
            let mut list = DomTokenList::with_observers(&mut doc, div, atom::CLASS, &mut mo);
            assert!(list.add(&["b"]).is_ok());
            assert_eq!(list.toggle("b", Some(true)), Ok(true));
        }
        let recs = mo.take_records(id);
        assert_eq!(recs.len(), 1, "toggle with force=true on present token does not write");
        assert_eq!(recs[0].old_value.as_deref(), Some("a"));
    }

    #[test]
    fn supports_uses_ascii_case_insensitive_supported_tokens() {
        assert_eq!(supports("StyleSheet", Some(&["stylesheet", "preload"])), Ok(true));
        assert_eq!(supports("nope", Some(&["stylesheet"])), Ok(false));
        assert_eq!(supports("a", None), Err(TokenListError::NoSupportedTokens));
    }
}

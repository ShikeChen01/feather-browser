//! `<style>` sheets and the cascade for SVG properties.
//!
//! Every element's declarations are put in cascade order: presentation
//! attributes first (author origin, specificity zero, before every rule),
//! then the matching rules of the document's `<style>` sheets by
//! specificity and order, then the `style` attribute, then the
//! `!important` declarations of the sheets and of the `style` attribute.
//! Applying them in that order to a [`LocalStyle`](crate::paint::LocalStyle)
//! leaves the cascaded value of each property; inheritance happens while
//! rendering. Selectors are matched by `feather-style`.

use feather_css::{
    DeclarationItem, Rule, RuleItem, parse_declaration_list, parse_selector_list, parse_stylesheet,
};
use feather_dom::{Document, NodeId};
use feather_style::{Selector, Viewport};

use crate::paint::serialize_component_values;

/// Most style rules (selectors) kept from a document's sheets.
const MAX_RULES: usize = 4096;
/// Most selector match attempts in one document; elements past the budget
/// get presentation attributes and `style` attributes only.
const MAX_MATCHES: usize = 4_000_000;
/// Most nested `@media` / `@supports` blocks followed.
const MAX_BLOCK_DEPTH: usize = 8;
/// Most characters of style sheet text read from one document.
const MAX_SHEET_BYTES: usize = 1024 * 1024;

/// One declaration: lower-case property name, value text, `!important`.
pub(crate) type Decl = (String, String, bool);

/// Parses a declaration list (`style` attribute or rule body).
pub(crate) fn parse_declarations(text: &str) -> Vec<Decl> {
    let mut out = Vec::new();
    if text.trim().is_empty() {
        return out;
    }
    let list = parse_declaration_list(text);
    let arena = &list.arena;
    for item in &list.items {
        let DeclarationItem::Declaration(decl) = item else {
            continue;
        };
        let name = arena.str(decl.name).to_ascii_lowercase();
        let vals = arena.values(decl.value);
        let value = serialize_component_values(vals, arena);
        let value = value.trim();
        if value.is_empty() || name.starts_with("--") {
            continue;
        }
        out.push((name, value.to_owned(), decl.important));
    }
    out
}

/// A style rule with one complex selector.
pub(crate) struct StyleRule {
    selector: Selector,
    specificity: u32,
    order: u32,
    declarations: Vec<Decl>,
}

/// The rules of a document's style sheets, ready to match.
#[derive(Default)]
pub(crate) struct Sheets {
    rules: Vec<StyleRule>,
    matches: usize,
}

impl Sheets {
    /// Parses `texts` (the contents of `<style>` elements, in document
    /// order) against `dom`, whose names the selectors are resolved in.
    pub(crate) fn parse(dom: &Document, texts: &[String]) -> Sheets {
        let mut sheets = Sheets::default();
        let viewport = Viewport::default();
        let mut budget = MAX_SHEET_BYTES;
        let mut order = 0u32;
        // Work list of (sheet text, depth), processed in order: blocks of
        // conditional rules are parsed when reached, so order is kept.
        for text in texts {
            if budget == 0 {
                break;
            }
            let take = text.len().min(budget);
            let mut cut = take;
            while cut > 0 && !text.is_char_boundary(cut) {
                cut -= 1;
            }
            budget -= cut;
            let mut work: Vec<(String, usize)> = vec![(text[..cut].to_owned(), 0)];
            // Each popped sheet is processed fully; nested blocks are
            // processed immediately after their position by recursion on
            // an explicit stack of pending rule lists.
            while let Some((sheet_text, depth)) = work.pop() {
                let sheet = parse_stylesheet(&sheet_text);
                let arena = &sheet.arena;
                let mut nested: Vec<(String, usize)> = Vec::new();
                for item in &sheet.rules {
                    let RuleItem::Rule(rule) = item else {
                        continue;
                    };
                    match rule {
                        Rule::Qualified(q) => {
                            let prelude =
                                serialize_component_values(arena.values(q.prelude), arena);
                            let body = serialize_component_values(arena.values(q.block), arena);
                            let declarations = parse_declarations(&body);
                            if declarations.is_empty() {
                                continue;
                            }
                            for piece in split_selector_list(&prelude) {
                                if sheets.rules.len() >= MAX_RULES {
                                    break;
                                }
                                let Some(specificity) = specificity_of(piece) else {
                                    continue;
                                };
                                let Ok(selector) = Selector::parse(dom, piece) else {
                                    continue;
                                };
                                sheets.rules.push(StyleRule {
                                    selector,
                                    specificity,
                                    order,
                                    declarations: declarations.clone(),
                                });
                                order = order.saturating_add(1);
                            }
                        }
                        Rule::At(at) => {
                            if depth >= MAX_BLOCK_DEPTH {
                                continue;
                            }
                            let name = arena.str(at.name).to_ascii_lowercase();
                            let Some(block) = at.block else {
                                continue;
                            };
                            let prelude =
                                serialize_component_values(arena.values(at.prelude), arena);
                            let holds = match name.as_str() {
                                "media" => feather_style::media_matches(prelude.trim(), &viewport),
                                "supports" => feather_style::supports(prelude.trim()),
                                "layer" | "scope" | "container" => true,
                                _ => false,
                            };
                            if holds {
                                let body = serialize_component_values(arena.values(block), arena);
                                nested.push((body, depth + 1));
                            }
                        }
                    }
                }
                // Nested blocks come after the rules before them in the
                // sheet; giving them later order numbers is the usual
                // approximation (rules after a block in the same sheet
                // still win over it only by specificity).
                for n in nested.into_iter().rev() {
                    work.push(n);
                }
            }
        }
        sheets
    }

    /// Whether there are rules to match.
    pub(crate) fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// The declarations of the rules matching `node`, normal ones then
    /// important ones, each group in cascade order.
    pub(crate) fn matching(&mut self, dom: &Document, node: NodeId) -> (Vec<&Decl>, Vec<&Decl>) {
        let mut hits: Vec<(u32, u32, usize)> = Vec::new();
        for (i, rule) in self.rules.iter().enumerate() {
            if self.matches >= MAX_MATCHES {
                break;
            }
            self.matches += 1;
            if rule.selector.matches(dom, node) {
                hits.push((rule.specificity, rule.order, i));
            }
        }
        hits.sort_unstable();
        let mut normal = Vec::new();
        let mut important = Vec::new();
        for &(_, _, i) in &hits {
            for decl in &self.rules[i].declarations {
                if decl.2 {
                    important.push(decl);
                } else {
                    normal.push(decl);
                }
            }
        }
        (normal, important)
    }
}

/// Packs a selector's specificity as `ids << 20 | classes << 10 | types`.
fn specificity_of(selector: &str) -> Option<u32> {
    let list = parse_selector_list(selector).ok()?;
    let first = list.selectors.first()?;
    let s = first.specificity();
    let part = |v: u32| v.min(1023);
    Some(part(s.ids) << 20 | part(s.classes) << 10 | part(s.types))
}

/// Splits a selector list at its top-level commas.
fn split_selector_list(list: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut start = 0usize;
    let mut escaped = false;
    for (i, c) in list.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if c == '\\' {
            escaped = true;
            continue;
        }
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            ',' if depth == 0 => {
                let piece = list[start..i].trim();
                if !piece.is_empty() {
                    out.push(piece);
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    let piece = list[start..].trim();
    if !piece.is_empty() {
        out.push(piece);
    }
    out
}

/// Whether a `<style>` element's `type` is CSS (missing, empty or `text/css`).
pub(crate) fn is_css_type(type_attr: Option<&str>) -> bool {
    match type_attr {
        None => true,
        Some(t) => {
            let t = t.trim();
            t.is_empty() || t.eq_ignore_ascii_case("text/css")
        }
    }
}

/// Whether a `<style media=...>` applies.
pub(crate) fn media_applies(media: Option<&str>) -> bool {
    match media {
        None => true,
        Some(m) if m.trim().is_empty() => true,
        Some(m) => feather_style::media_matches(m, &Viewport::default()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selector_lists_split_at_top_level_commas() {
        assert_eq!(
            split_selector_list("a, b:is(c, d) , [x=\"1,2\"]"),
            vec!["a", "b:is(c, d)", "[x=\"1,2\"]"]
        );
    }

    #[test]
    fn declarations_keep_importance() {
        let d = parse_declarations("fill: red !important; stroke : blue");
        assert_eq!(d.len(), 2);
        assert_eq!(d[0], ("fill".into(), "red".into(), true));
        assert_eq!(d[1].1, "blue");
    }
}

//! The one piece of element behaviour the parser has to perform itself:
//! keeping `selectedcontent` elements in step with the selected `option`
//! of their `select` (HTML 4.10.7, 4.10.10 and 4.10.17).
//!
//! The standard hooks this to the parser in two places. Removing an element
//! from the stack of open elements "finishes parsing its children", and the
//! children parsed steps of an `option` copy its contents into the
//! `selectedcontent` elements of its `select` if the option is the selected
//! one. And inserting an `option` or a `selectedcontent` element runs
//! insertion steps that can do the same.
//!
//! Nothing here costs anything until a `selectedcontent` element turns up:
//! only then does its `select` get a [`SelectState`], and every hook
//! returns at once while there is none.
//!
//! Selectedness is tracked for the case without scripts or user input: an
//! option is selected if it has a `selected` attribute (the last such one in
//! tree order wins), and failing that the first option that is not disabled
//! is, provided the `select` shows one row. A `select` with a `multiple`
//! attribute is never mirrored.
//!
//! Two liberties are taken. Copies are plain nodes: an `option` or a
//! `selectedcontent` element inside a copy does not take part in any of
//! this. And a `select` keeps at most [`MAX_MIRRORS`] mirrors up to date,
//! which bounds the work one token can cause; further `selectedcontent`
//! elements in the same `select` stay as the markup left them.

use std::collections::HashMap;

use super::*;

/// What is known about a `select` element that has `selectedcontent`
/// descendants.
pub(super) struct SelectState {
    /// The option whose selectedness is true.
    selected: Option<NodeId>,
    /// The `selectedcontent` elements that mirror this select, in insertion
    /// order, each with the copies put into it by the last update. Those
    /// are nodes the parser never refers to, so they can be destroyed when
    /// they are replaced; anything else in a mirror is only detached.
    mirrors: Vec<(NodeId, Vec<NodeId>)>,
}

pub(super) type Selects = HashMap<NodeId, SelectState>;

/// How many `selectedcontent` elements one `select` keeps up to date. A
/// page has one, in the button of a customizable select.
const MAX_MIRRORS: usize = 16;

impl TreeBuilder<'_> {
    /// The insertion steps of the two elements that have any.
    pub(super) fn element_inserted(&mut self, element: NodeId, name: Atom) {
        match name {
            a::SELECTEDCONTENT => self.selectedcontent_inserted(element),
            a::OPTION if !self.selects.is_empty() => self.option_inserted(element),
            _ => {}
        }
    }

    /// "Finish parsing the children of an element": only `option` has
    /// children parsed steps with an effect on the tree.
    pub(super) fn children_parsed(&mut self, element: NodeId) {
        if self.selects.is_empty() || !self.doc.is_html_element(element, a::OPTION) {
            return;
        }
        let Some(select) = self.nearest_select(element) else {
            return;
        };
        if self
            .selects
            .get(&select)
            .is_some_and(|state| state.selected == Some(element))
        {
            self.update_mirrors(select);
        }
    }

    /// "Stop parsing" pops every node off the stack of open elements.
    pub(super) fn finish_open_elements(&mut self) {
        if !self.selects.is_empty() {
            for index in (0..self.open.len()).rev() {
                self.children_parsed(self.open[index]);
            }
        }
        self.cleanup_all_declarative_shadows();
    }

    fn selectedcontent_inserted(&mut self, element: NodeId) {
        // A `select` is never taken off the stack while something inside it
        // is still open, so without one on the stack there is none above
        // the new element either.
        if !self.is_open(a::SELECT) {
            return;
        }
        let (Some(select), false) = self.mirrored_select(element) else {
            return;
        };
        if !self.selects.contains_key(&select) {
            let selected = self.selected_option(select);
            self.selects.insert(
                select,
                SelectState {
                    selected,
                    mirrors: Vec::new(),
                },
            );
        }
        match self.selects.get_mut(&select) {
            Some(state) if state.mirrors.len() < MAX_MIRRORS => {
                state.mirrors.push((element, Vec::new()));
            }
            _ => return,
        }
        if self.is_connected(select) {
            self.update_mirrors(select);
        }
    }

    /// The selected option of a select that has mirrors (the outer `None`
    /// is a select that has none).
    fn selection(&mut self, select: NodeId) -> Option<Option<NodeId>> {
        let selected = self.selects.get(&select)?.selected;
        // An option can leave its select after it was selected: one inside
        // a mirror is carried off when the mirror is refilled, and the
        // adoption agency algorithm can move one. It no longer counts then.
        let selected = selected.filter(|&option| self.nearest_select(option) == Some(select));
        if let Some(state) = self.selects.get_mut(&select) {
            state.selected = selected;
        }
        Some(selected)
    }

    fn option_inserted(&mut self, option: NodeId) {
        let Some(select) = self.nearest_select(option) else {
            return;
        };
        if self.doc.has_attribute(select, a::MULTIPLE) {
            return;
        }
        let Some(previous) = self.selection(select) else {
            return;
        };
        // The selectedness setting algorithm, for one more option.
        let becomes_selected = if self.doc.has_attribute(option, a::SELECTED) {
            // Of two selected options the later one in tree order stays.
            previous.is_none_or(|previous| !self.precedes(option, previous))
        } else {
            previous.is_none() && self.shows_one_row(select) && !self.is_disabled_option(option)
        };
        if !becomes_selected {
            return;
        }
        if let Some(state) = self.selects.get_mut(&select) {
            state.selected = Some(option);
        }
        if self.is_connected(select) {
            self.update_mirrors(select);
        }
    }

    /// "Update a select's descendant selectedcontent elements."
    fn update_mirrors(&mut self, select: NodeId) {
        if self.doc.has_attribute(select, a::MULTIPLE) {
            return;
        }
        let Some(option) = self.selection(select) else {
            return;
        };
        let Some(state) = self.selects.get_mut(&select) else {
            return;
        };
        let mut mirrors = std::mem::take(&mut state.mirrors);
        // A mirror that has left the select, or has come to lie inside an
        // option or another mirror, is one no longer.
        mirrors.retain(|&(mirror, _)| self.mirrored_select(mirror) == (Some(select), false));
        for (mirror, copies) in &mut mirrors {
            // "Replace all" with a copy of the option's children. The last
            // copies go for good; whatever else is in the mirror came from
            // the parser, which may still hold on to it (open elements can
            // be in there), so those nodes are left alive.
            for copy in copies.drain(..) {
                if self.doc.parent(copy) == Some(*mirror) {
                    self.doc.destroy_subtree(copy);
                }
            }
            let mut child = self.doc.first_child(*mirror);
            while let Some(c) = child {
                child = self.doc.next_sibling(c);
                self.doc.detach(c);
            }
            let mut child = option.and_then(|option| self.doc.first_child(option));
            while let Some(c) = child {
                child = self.doc.next_sibling(c);
                if self.is_left_out_of_copies(c) {
                    continue;
                }
                if let Some(copy) = self.doc.clone_subtree(c) {
                    self.strip_copy(copy);
                    self.doc.append_child(*mirror, copy);
                    copies.push(copy);
                }
            }
        }
        if let Some(state) = self.selects.get_mut(&select) {
            state.mirrors = mirrors;
        }
    }

    /// The elements "clone an option into a selectedcontent" removes from
    /// the copy.
    fn is_left_out_of_copies(&self, node: NodeId) -> bool {
        match self.doc.element_name(node) {
            Some(ElementName {
                ns: Namespace::Html,
                local,
            }) => matches!(
                local,
                a::SCRIPT | a::FRAME | a::IFRAME | a::EMBED | a::OBJECT
            ),
            Some(ElementName {
                ns: Namespace::Svg,
                local,
            }) => local == a::SCRIPT,
            _ => false,
        }
    }

    fn strip_copy(&mut self, root: NodeId) {
        let mut unwanted = Vec::new();
        let mut node = self.doc.first_child(root);
        while let Some(n) = node {
            let skip = self.is_left_out_of_copies(n);
            if skip {
                unwanted.push(n);
            }
            node = self.next_in_tree_order(n, root, skip);
        }
        for n in unwanted {
            self.doc.destroy_subtree(n);
        }
    }

    /// The node after `node` in tree order inside `root`, optionally passing
    /// over `node`'s descendants.
    fn next_in_tree_order(
        &self,
        node: NodeId,
        root: NodeId,
        skip_children: bool,
    ) -> Option<NodeId> {
        if !skip_children && let Some(child) = self.doc.first_child(node) {
            return Some(child);
        }
        let mut node = node;
        loop {
            if node == root {
                return None;
            }
            if let Some(next) = self.doc.next_sibling(node) {
                return Some(next);
            }
            node = self.doc.parent(node)?;
        }
    }

    /// "Get the nearest ancestor select" of an option.
    fn nearest_select(&self, option: NodeId) -> Option<NodeId> {
        let mut in_optgroup = false;
        let mut node = self.doc.parent(option);
        while let Some(n) = node {
            match self.html_name(n) {
                Some(a::DATALIST | a::HR | a::OPTION) => return None,
                Some(a::OPTGROUP) if in_optgroup => return None,
                Some(a::OPTGROUP) => in_optgroup = true,
                Some(a::SELECT) => return Some(n),
                _ => {}
            }
            node = self.doc.parent(n);
        }
        None
    }

    /// "Recalculate a selectedcontent element's disabledness": the select
    /// it would mirror, and whether it is disabled.
    fn mirrored_select(&self, element: NodeId) -> (Option<NodeId>, bool) {
        let mut nearest = None;
        let mut node = self.doc.parent(element);
        while let Some(n) = node {
            match self.html_name(n) {
                Some(a::SELECT) if nearest.is_some() => return (nearest, true),
                Some(a::SELECT) => nearest = Some(n),
                Some(a::OPTION | a::SELECTEDCONTENT) => return (nearest, true),
                _ => {}
            }
            node = self.doc.parent(n);
        }
        (nearest, false)
    }

    /// An option is disabled by its own attribute or by that of the
    /// `optgroup` it is in.
    fn is_disabled_option(&self, option: NodeId) -> bool {
        if self.doc.has_attribute(option, a::DISABLED) {
            return true;
        }
        let mut node = self.doc.parent(option);
        while let Some(n) = node {
            match self.html_name(n) {
                Some(a::SELECT | a::HR | a::DATALIST | a::OPTION) => return false,
                Some(a::OPTGROUP) => return self.doc.has_attribute(n, a::DISABLED),
                _ => {}
            }
            node = self.doc.parent(n);
        }
        false
    }

    /// True if the display size of a `select` without `multiple` is 1: its
    /// `size` attribute is absent, is not a non-negative integer, or is 1.
    fn shows_one_row(&self, select: NodeId) -> bool {
        let Some(size) = self.doc.attribute(select, a::SIZE) else {
            return true;
        };
        let size = size.trim_start_matches(['\t', '\n', '\x0C', '\r', ' ']);
        let (negative, digits) = match size.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, size.strip_prefix('+').unwrap_or(size)),
        };
        let end = digits
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(digits.len());
        let digits = digits[..end].trim_start_matches('0');
        if end == 0 || (negative && !digits.is_empty()) {
            // Not a non-negative integer: the default applies.
            return true;
        }
        digits == "1"
    }

    /// The option of a select's list of options that is selected, worked
    /// out from the tree alone.
    fn selected_option(&self, select: NodeId) -> Option<NodeId> {
        let mut last_selected = None;
        let mut first_enabled = None;
        let mut node = self.doc.first_child(select);
        while let Some(n) = node {
            let skip = match self.html_name(n) {
                Some(a::OPTION) => {
                    if self.doc.has_attribute(n, a::SELECTED) {
                        last_selected = Some(n);
                    }
                    if first_enabled.is_none() && !self.is_disabled_option(n) {
                        first_enabled = Some(n);
                    }
                    true
                }
                Some(a::SELECT | a::HR | a::DATALIST) => true,
                // An optgroup inside an optgroup holds no options.
                Some(a::OPTGROUP) => {
                    let mut above = self.doc.parent(n);
                    let mut nested = false;
                    while let Some(p) = above.filter(|&p| p != select) {
                        nested |= self.doc.is_html_element(p, a::OPTGROUP);
                        above = self.doc.parent(p);
                    }
                    nested
                }
                _ => false,
            };
            node = self.next_in_tree_order(n, select, skip);
        }
        last_selected.or(first_enabled.filter(|_| self.shows_one_row(select)))
    }

    /// True if `first` comes before `second` in tree order.
    fn precedes(&self, first: NodeId, second: NodeId) -> bool {
        let path = |node: NodeId| {
            let mut path = vec![node];
            let mut node = node;
            while let Some(parent) = self.doc.parent(node) {
                path.push(parent);
                node = parent;
            }
            path.reverse();
            path
        };
        let (a_path, b_path) = (path(first), path(second));
        let common = a_path
            .iter()
            .zip(&b_path)
            .take_while(|(x, y)| x == y)
            .count();
        match (a_path.get(common), b_path.get(common)) {
            (Some(&x), Some(&y)) => {
                let mut node = self.doc.next_sibling(x);
                while let Some(n) = node {
                    if n == y {
                        return true;
                    }
                    node = self.doc.next_sibling(n);
                }
                false
            }
            // `first` is an ancestor of `second`.
            (None, Some(_)) => true,
            _ => false,
        }
    }

    /// Connected: in the document (including connected shadow trees), or
    /// (fragment case) in the fragment that stands in for the temporary
    /// document's `html` element. The contents of an inert `template` are not.
    fn is_connected(&self, node: NodeId) -> bool {
        let top = self.doc.composed_root(node);
        top == self.doc.root() || self.redirect.is_some_and(|(_, fragment)| top == fragment)
    }
}

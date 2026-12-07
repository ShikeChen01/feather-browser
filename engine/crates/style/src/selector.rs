//! Selector matching against a `feather_dom` tree (Selectors 4, with the
//! case rules and pseudo-class definitions of the HTML standard, section
//! 4.16).
//!
//! `feather-css` parses selectors; [`Compiler`] turns its syntax tree into
//! the form matched here, with names resolved to the document's atoms.

use std::collections::HashMap;

use feather_css as css;
use feather_css::CssArena;
use feather_dom::{Atom, AttrNamespace, Document, Namespace, NodeId, NodeKind, QuirksMode, atom};

use crate::interaction::{Dynamic, ElementState, InteractionState};

/// An interned id or class name. 0 is "no name".
pub(crate) type Sym = u32;

/// Interner for the id and class names of one document (or, for a
/// selector used on its own, of that selector).
#[derive(Default)]
pub(crate) struct Names {
    map: HashMap<Box<str>, Sym>,
    list: Vec<Box<str>>,
}

impl Names {
    pub(crate) fn new() -> Names {
        Names {
            map: HashMap::new(),
            list: vec!["".into()],
        }
    }

    pub(crate) fn intern(&mut self, name: &str) -> Sym {
        if let Some(&sym) = self.map.get(name) {
            return sym;
        }
        let Ok(sym) = Sym::try_from(self.list.len()) else {
            return 0;
        };
        self.list.push(name.into());
        self.map.insert(name.into(), sym);
        sym
    }

    pub(crate) fn get(&self, name: &str) -> Option<Sym> {
        self.map.get(name).copied()
    }

    pub(crate) fn resolve(&self, sym: Sym) -> &str {
        self.list.get(sym as usize).map_or("", |name| name)
    }

    pub(crate) fn len(&self) -> usize {
        self.list.len()
    }
}

/// Per-element data gathered once per document so that matching compares
/// integers: the id, the classes, and the position among siblings.
pub(crate) struct ElementTable {
    /// Indexed by `NodeId::get()`.
    ids: Vec<Sym>,
    class_ranges: Vec<(u32, u32)>,
    classes: Vec<Sym>,
    /// 1-based index among the parent's element children; 0 for nodes that
    /// are not elements.
    child_index: Vec<u32>,
    /// Number of element children.
    child_count: Vec<u32>,
    /// All shadow roots discovered in the document (empty on shadow-free docs).
    pub(crate) shadow_roots: Vec<NodeId>,
}

impl ElementTable {
    /// Scans the document (and any attached shadow trees), interning every id
    /// and class into `names`.
    pub(crate) fn build(doc: &Document, names: &mut Names) -> ElementTable {
        let slots = doc.node_count() + 1;
        let mut table = ElementTable {
            ids: vec![0; slots],
            class_ranges: vec![(0, 0); slots],
            classes: Vec::new(),
            child_index: vec![0; slots],
            child_count: vec![0; slots],
            shadow_roots: Vec::new(),
        };
        let quirks = doc.quirks_mode() == QuirksMode::Quirks;
        let mut lowered = String::new();
        let mut intern = |names: &mut Names, name: &str| {
            if quirks && name.bytes().any(|byte| byte.is_ascii_uppercase()) {
                lowered.clear();
                lowered.push_str(name);
                lowered.make_ascii_lowercase();
                names.intern(&lowered)
            } else {
                names.intern(name)
            }
        };
        let mut roots = vec![doc.root()];
        let max_roots = slots;
        let mut seen_roots = 0usize;
        while let Some(tree_root) = roots.pop() {
            seen_roots += 1;
            if seen_roots > max_roots {
                break;
            }
            let mut next = Some(tree_root);
            while let Some(node) = next {
                let slot = node.get() as usize;
                if slot < slots && doc.kind(node) == NodeKind::Element {
                    if let Some(id) = doc.attribute(node, atom::ID)
                        && !id.is_empty()
                    {
                        table.ids[slot] = intern(names, id);
                    }
                    if let Some(class) = doc.attribute(node, atom::CLASS) {
                        let start = table.classes.len();
                        for name in class.split_ascii_whitespace() {
                            let sym = intern(names, name);
                            table.classes.push(sym);
                        }
                        let (Ok(start), Ok(len)) = (
                            u32::try_from(start),
                            u32::try_from(table.classes.len() - start),
                        ) else {
                            break;
                        };
                        table.class_ranges[slot] = (start, len);
                    }
                    if let Some(sr) = doc.shadow_root(node)
                        && table.shadow_roots.len() < max_roots
                    {
                        table.shadow_roots.push(sr);
                        roots.push(sr);
                    }
                }
                if slot < slots {
                    let mut count = 0;
                    let mut child = doc.first_child(node);
                    while let Some(c) = child {
                        if doc.kind(c) == NodeKind::Element {
                            count += 1;
                            if let Some(index) = table.child_index.get_mut(c.get() as usize) {
                                *index = count;
                            }
                        }
                        child = doc.next_sibling(c);
                    }
                    table.child_count[slot] = count;
                }
                next = next_in_subtree(doc, tree_root, node);
            }
        }
        table
    }

    pub(crate) fn id(&self, node: NodeId) -> Sym {
        self.ids.get(node.get() as usize).copied().unwrap_or(0)
    }

    pub(crate) fn classes(&self, node: NodeId) -> &[Sym] {
        let (start, len) = self
            .class_ranges
            .get(node.get() as usize)
            .copied()
            .unwrap_or((0, 0));
        self.classes
            .get(start as usize..(start + len) as usize)
            .unwrap_or(&[])
    }
}

/// The node after `node` in tree order, anywhere in the tree.
pub(crate) fn next_in_tree(doc: &Document, node: NodeId) -> Option<NodeId> {
    if let Some(child) = doc.first_child(node) {
        return Some(child);
    }
    let mut at = node;
    loop {
        if let Some(sibling) = doc.next_sibling(at) {
            return Some(sibling);
        }
        at = doc.parent(at)?;
    }
}

/// The node after `node` in tree order that is still inside `root`'s
/// subtree.
pub(crate) fn next_in_subtree(doc: &Document, root: NodeId, node: NodeId) -> Option<NodeId> {
    if let Some(child) = doc.first_child(node) {
        return Some(child);
    }
    let mut at = node;
    loop {
        if at == root {
            return None;
        }
        if let Some(sibling) = doc.next_sibling(at) {
            return Some(sibling);
        }
        at = doc.parent(at)?;
    }
}

/// The node after `node`'s whole subtree, still inside `root`'s subtree.
fn next_skipping_children(doc: &Document, root: NodeId, node: NodeId) -> Option<NodeId> {
    let mut at = node;
    loop {
        if at == root {
            return None;
        }
        if let Some(sibling) = doc.next_sibling(at) {
            return Some(sibling);
        }
        at = doc.parent(at)?;
    }
}

pub(crate) fn parent_element(doc: &Document, node: NodeId) -> Option<NodeId> {
    doc.parent(node)
        .filter(|parent| doc.kind(*parent) == NodeKind::Element)
}

fn prev_element(doc: &Document, node: NodeId) -> Option<NodeId> {
    let mut at = doc.prev_sibling(node);
    while let Some(sibling) = at {
        if doc.kind(sibling) == NodeKind::Element {
            return Some(sibling);
        }
        at = doc.prev_sibling(sibling);
    }
    None
}

fn next_element(doc: &Document, node: NodeId) -> Option<NodeId> {
    let mut at = doc.next_sibling(node);
    while let Some(sibling) = at {
        if doc.kind(sibling) == NodeKind::Element {
            return Some(sibling);
        }
        at = doc.next_sibling(sibling);
    }
    None
}

// ----- the compiled form -----

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Combinator {
    Descendant,
    Child,
    NextSibling,
    SubsequentSibling,
}

/// Which pseudo-element a selector is for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Pseudo {
    /// The element itself.
    None,
    Before,
    After,
    FirstLine,
    FirstLetter,
    Marker,
}

impl Pseudo {
    /// How many there are, the element itself included.
    pub(crate) const COUNT: usize = 6;

    /// True for `::before` and `::after`, which make boxes of their own
    /// with content from the `content` property.
    pub(crate) fn generates_content(self) -> bool {
        matches!(self, Pseudo::Before | Pseudo::After)
    }
}

/// Shadow-DOM scoping target of a complex selector (CSS Scoping 1 / CSS Shadow Parts).
#[derive(Debug)]
pub(crate) enum ScopeTarget {
    /// Regular element selector (or `::before`/`::after`/`::first-line`/`::first-letter`/`::marker`).
    Normal,
    /// `::slotted(S)`: `compounds` matches the `<slot>` in the shadow tree,
    /// and the inner compound matches the light-DOM element assigned to it.
    Slotted(Box<Compound>),
    /// `::part(name...)`: `compounds` matches the shadow host in the outer scope,
    /// `names` must all be exposed by the inner shadow element, and `pseudos`
    /// (such as `:hover`) must match the inner shadow element.
    Part {
        names: Box<[Box<str>]>,
        pseudos: Box<[Simple]>,
    },
}

#[derive(Debug)]
pub(crate) struct Complex {
    /// The compound selectors from the subject (rightmost) leftwards.
    compounds: Box<[Compound]>,
    pub(crate) specificity: u32,
    pub(crate) pseudo: Pseudo,
    pub(crate) target: ScopeTarget,
    /// The selector cannot match anything in this document.
    pub(crate) never: bool,
}

#[derive(Debug)]
pub(crate) struct Compound {
    simples: Box<[Simple]>,
    /// How this compound relates to the one on its left (the next in
    /// `Complex::compounds`).
    combinator: Combinator,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum AttrOp {
    Exists,
    Exact,
    Includes,
    DashMatch,
    Prefix,
    Suffix,
    Substring,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum AttrCase {
    /// The `s` flag.
    Sensitive,
    /// The `i` flag.
    Insensitive,
    /// No flag: sensitive, except for the attributes HTML lists as
    /// case-insensitive on HTML elements.
    Default,
}

#[derive(Debug)]
pub(crate) struct AttrSelector {
    /// The name as an atom for HTML elements (lowercased) and for other
    /// elements (as written). `None` if the document has no such name.
    html_name: Option<Atom>,
    other_name: Option<Atom>,
    any_namespace: bool,
    op: AttrOp,
    value: Box<str>,
    case: AttrCase,
    /// The attribute is in HTML's list of case-insensitive values.
    html_insensitive: bool,
}

#[derive(Debug)]
pub(crate) enum Simple {
    Type {
        html: Option<Atom>,
        other: Option<Atom>,
    },
    Id(Sym),
    Class(Sym),
    Attr(Box<AttrSelector>),
    Root,
    Empty,
    FirstChild,
    LastChild,
    OnlyChild,
    FirstOfType,
    LastOfType,
    OnlyOfType,
    NthChild {
        a: i32,
        b: i32,
        last: bool,
        of: Option<Box<[Complex]>>,
    },
    NthOfType {
        a: i32,
        b: i32,
        last: bool,
    },
    Is(Box<[Complex]>),
    Not(Box<[Complex]>),
    Has(Box<[Relative]>),
    /// `:host` (`None`) or `:host(S)` (`Some(S)`) (CSS Scoping 1).
    Host(Option<Box<Compound>>),
    /// `:host-context(S)` (CSS Scoping 1).
    HostContext(Box<Compound>),
    Link,
    /// The pseudo-classes of user action: they match only against an
    /// [`InteractionState`](crate::InteractionState).
    Hover,
    Active,
    Focus,
    FocusWithin,
    FocusVisible,
    Checked,
    Indeterminate,
    Valid,
    Invalid,
    Disabled,
    Enabled,
    Required,
    Optional,
    ReadOnly,
    ReadWrite,
    PlaceholderShown,
    Defined,
    Open,
    Scope,
    Heading(Option<Box<[i32]>>),
    Lang(Box<[Box<str>]>),
    /// `:dir(rtl)` when true, `:dir(ltr)` when false.
    Dir(bool),
    /// The element `:has()` is being evaluated for.
    Anchor,
    Never,
}

#[derive(Debug)]
pub(crate) struct Relative {
    /// The relative selector with an extra leftmost compound that only
    /// matches the anchor.
    selector: Complex,
    /// Where candidates for the subject are, relative to the anchor.
    scope: RelativeScope,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RelativeScope {
    Children,
    Descendants,
    NextSibling,
    LaterSiblings,
    /// Later siblings and everything below them.
    LaterSiblingSubtrees,
}

/// What a rule is filed under in the rule index.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Key {
    Id(Sym),
    Class(Sym),
    Tag(Atom),
    Universal,
}

impl Complex {
    /// The keys under which an element matched by this selector is sure
    /// to be found: its id, one of its classes, its tag, or `Universal`.
    pub(crate) fn keys(&self, out: &mut Vec<Key>) {
        match self.compounds.first() {
            Some(compound) => compound.keys(out, 0),
            None => out.push(Key::Universal),
        }
    }

    /// True if the rightmost compound can match a shadow host via `:host`,
    /// `:host(S)`, or `:host-context(S)`.
    pub(crate) fn matches_shadow_host(&self) -> bool {
        self.compounds
            .first()
            .is_some_and(|c| c.matches_shadow_host(0))
    }

    /// True if the rightmost compound requires a shadow host (contains a
    /// top-level `:host` / `:host(S)` / `:host-context(S)`), so it can never
    /// match an inner element directly.
    pub(crate) fn host_only(&self) -> bool {
        self.compounds.first().is_some_and(Compound::is_host_only)
    }
}

impl Compound {
    fn is_host_only(&self) -> bool {
        self.simples
            .iter()
            .any(|s| matches!(s, Simple::Host(_) | Simple::HostContext(_)))
    }

    fn matches_shadow_host(&self, depth: usize) -> bool {
        if depth > 4 {
            return false;
        }
        self.simples.iter().any(|s| match s {
            Simple::Host(_) | Simple::HostContext(_) => true,
            Simple::Is(list) => list.iter().any(|alt| {
                alt.compounds
                    .first()
                    .is_some_and(|c| c.matches_shadow_host(depth + 1))
            }),
            _ => false,
        })
    }

    fn keys(&self, out: &mut Vec<Key>, depth: usize) {
        for simple in &*self.simples {
            if let Simple::Id(sym) = simple {
                out.push(Key::Id(*sym));
                return;
            }
        }
        for simple in &*self.simples {
            if let Simple::Class(sym) = simple {
                out.push(Key::Class(*sym));
                return;
            }
        }
        for simple in &*self.simples {
            if let Simple::Type { html, other } = simple {
                if let Some(atom) = html {
                    out.push(Key::Tag(*atom));
                }
                if let Some(atom) = other
                    && other != html
                {
                    out.push(Key::Tag(*atom));
                }
                return;
            }
        }
        // `:is(.a, .b)` alone: file under every alternative's key.
        if depth < 4 {
            for simple in &*self.simples {
                if let Simple::Is(list) = simple {
                    let start = out.len();
                    for alternative in &**list {
                        match alternative.compounds.first() {
                            Some(compound) => compound.keys(out, depth + 1),
                            None => out.push(Key::Universal),
                        }
                    }
                    if out[start..].contains(&Key::Universal) {
                        out.truncate(start);
                        break;
                    }
                    return;
                }
            }
        }
        out.push(Key::Universal);
    }
}

// ----- compiling -----

/// Selectors nested deeper than this (through `:is()`, `:not()`, `:has()`,
/// `:nth-child(of)` or CSS nesting) are refused.
const MAX_NESTING: usize = 40;

/// Complex selectors with more compounds than this are refused, to bound
/// the matcher's recursion.
const MAX_COMPOUNDS: usize = 128;

pub(crate) struct Compiler<'a> {
    pub doc: &'a Document,
    pub names: &'a mut Names,
    /// Intern class and id names the table does not know. Off when the
    /// table already holds every name in the document: an unknown name
    /// then cannot match.
    pub intern_missing: bool,
}

impl Compiler<'_> {
    fn quirks(&self) -> bool {
        self.doc.quirks_mode() == QuirksMode::Quirks
    }

    fn name(&mut self, name: &str) -> Option<Sym> {
        let lowered;
        let name = if self.quirks() && name.bytes().any(|byte| byte.is_ascii_uppercase()) {
            lowered = name.to_ascii_lowercase();
            &lowered
        } else {
            name
        };
        if self.intern_missing {
            Some(self.names.intern(name))
        } else {
            self.names.get(name)
        }
    }

    /// The atoms a name written in a selector can match: lowercased for
    /// HTML elements, as written for the others.
    fn atoms(&self, name: &str) -> (Option<Atom>, Option<Atom>) {
        let other = self.doc.lookup_atom(name);
        let html = if name.bytes().any(|byte| byte.is_ascii_uppercase()) {
            self.doc.lookup_atom(&name.to_ascii_lowercase())
        } else {
            other
        };
        (html, other)
    }

    /// Compiles a selector list. `None` if any selector cannot be
    /// represented (an undeclared namespace prefix, the column combinator,
    /// too much nesting): the whole list is then invalid.
    pub(crate) fn list(
        &mut self,
        selectors: &[css::ComplexSelector],
        arena: &CssArena,
    ) -> Option<Vec<Complex>> {
        selectors
            .iter()
            .map(|selector| self.complex(selector, arena, 0))
            .collect()
    }

    fn complex(
        &mut self,
        selector: &css::ComplexSelector,
        arena: &CssArena,
        depth: usize,
    ) -> Option<Complex> {
        if depth > MAX_NESTING || selector.rest.len() >= MAX_COMPOUNDS {
            return None;
        }
        let specificity = pack_specificity(selector.specificity());
        // Source order is left to right; store right to left.
        let mut compounds: Vec<Compound> = Vec::with_capacity(selector.rest.len() + 1);
        let mut pseudo = Pseudo::None;
        let mut target = ScopeTarget::Normal;
        let mut never = false;
        let count = selector.rest.len() + 1;
        for index in (0..count).rev() {
            let (source, combinator) = if index == 0 {
                (&selector.first, Combinator::Descendant)
            } else {
                let (combinator, compound) = &selector.rest[index - 1];
                let combinator = match combinator {
                    css::Combinator::Descendant => Combinator::Descendant,
                    css::Combinator::Child => Combinator::Child,
                    css::Combinator::NextSibling => Combinator::NextSibling,
                    css::Combinator::SubsequentSibling => Combinator::SubsequentSibling,
                    css::Combinator::Column => return None,
                };
                (compound, combinator)
            };
            if !source.pseudo_elements.is_empty() {
                if index + 1 != count {
                    return None;
                }
                match source.pseudo_elements.as_slice() {
                    [segment] if segment.pseudo_classes.is_empty() => {
                        match &segment.pseudo_element {
                            css::PseudoElement::Simple(name) => {
                                if let Some(p) = simple_pseudo_element(arena.str(*name)) {
                                    pseudo = p;
                                } else {
                                    never = true;
                                }
                            }
                            css::PseudoElement::Slotted(inner) => {
                                if depth + 1 > MAX_NESTING {
                                    return None;
                                }
                                let slotted = self.compound(inner, arena, depth + 1)?;
                                never |= simples_never(&slotted);
                                target = ScopeTarget::Slotted(Box::new(Compound {
                                    simples: slotted.into_boxed_slice(),
                                    combinator: Combinator::Descendant,
                                }));
                            }
                            css::PseudoElement::Part(part_names) => {
                                let names: Box<[Box<str>]> = part_names
                                    .iter()
                                    .map(|id| Box::from(arena.str(*id)))
                                    .collect();
                                never |= names.is_empty();
                                target = ScopeTarget::Part {
                                    names,
                                    pseudos: Box::new([]),
                                };
                            }
                            _ => {
                                never = true;
                            }
                        }
                    }
                    [first, rest @ ..] => match &first.pseudo_element {
                        css::PseudoElement::Slotted(inner) => {
                            if !first.pseudo_classes.is_empty() {
                                never = true;
                            }
                            if depth + 1 > MAX_NESTING {
                                return None;
                            }
                            let slotted = self.compound(inner, arena, depth + 1)?;
                            never |= simples_never(&slotted);
                            match rest {
                                [] => {}
                                [tail] if tail.pseudo_classes.is_empty() => {
                                    if let css::PseudoElement::Simple(name) = &tail.pseudo_element
                                        && let Some(p) = simple_pseudo_element(arena.str(*name))
                                    {
                                        pseudo = p;
                                    } else {
                                        never = true;
                                    }
                                }
                                _ => never = true,
                            }
                            target = ScopeTarget::Slotted(Box::new(Compound {
                                simples: slotted.into_boxed_slice(),
                                combinator: Combinator::Descendant,
                            }));
                        }
                        css::PseudoElement::Part(part_names) => {
                            if depth + 1 > MAX_NESTING {
                                return None;
                            }
                            let mut pseudos = Vec::with_capacity(first.pseudo_classes.len());
                            for pc in &first.pseudo_classes {
                                pseudos.push(self.pseudo_class(pc, arena, depth + 1)?);
                            }
                            match rest {
                                [] => {}
                                [tail] if tail.pseudo_classes.is_empty() => {
                                    if let css::PseudoElement::Simple(name) = &tail.pseudo_element
                                        && let Some(p) = simple_pseudo_element(arena.str(*name))
                                    {
                                        pseudo = p;
                                    } else {
                                        never = true;
                                    }
                                }
                                _ => never = true,
                            }
                            let names: Box<[Box<str>]> = part_names
                                .iter()
                                .map(|id| Box::from(arena.str(*id)))
                                .collect();
                            never |= names.is_empty() || simples_never(&pseudos);
                            target = ScopeTarget::Part {
                                names,
                                pseudos: pseudos.into_boxed_slice(),
                            };
                        }
                        _ => {
                            never = true;
                        }
                    },
                    [] => {}
                }
            }
            let simples = self.compound(source, arena, depth)?;
            never |= simples_never(&simples);
            compounds.push(Compound {
                simples: simples.into_boxed_slice(),
                combinator,
            });
        }
        // `combinator` was recorded on the right-hand compound of each
        // pair, which is where the matcher wants it.
        Some(Complex {
            compounds: compounds.into_boxed_slice(),
            specificity,
            pseudo,
            target,
            never,
        })
    }

    fn compound(
        &mut self,
        source: &css::CompoundSelector,
        arena: &CssArena,
        depth: usize,
    ) -> Option<Vec<Simple>> {
        let mut simples = Vec::with_capacity(source.subclasses.len() + 1);
        match source.type_selector {
            None => {}
            Some(css::TypeSelector::Universal { namespace }) => match namespace {
                css::NamespacePrefix::None | css::NamespacePrefix::Any => {}
                // Every element of an HTML document is in a namespace.
                css::NamespacePrefix::Empty => simples.push(Simple::Never),
                css::NamespacePrefix::Named(_) => return None,
            },
            Some(css::TypeSelector::Type { namespace, name }) => match namespace {
                css::NamespacePrefix::None | css::NamespacePrefix::Any => {
                    let (html, other) = self.atoms(arena.str(name));
                    simples.push(Simple::Type { html, other });
                }
                css::NamespacePrefix::Empty => simples.push(Simple::Never),
                css::NamespacePrefix::Named(_) => return None,
            },
        }
        for subclass in &source.subclasses {
            let simple = match subclass {
                css::SubclassSelector::Id(name) => match self.name(arena.str(*name)) {
                    Some(sym) => Simple::Id(sym),
                    None => Simple::Never,
                },
                css::SubclassSelector::Class(name) => match self.name(arena.str(*name)) {
                    Some(sym) => Simple::Class(sym),
                    None => Simple::Never,
                },
                css::SubclassSelector::Attribute(attribute) => {
                    let any_namespace = match attribute.namespace {
                        css::NamespacePrefix::None | css::NamespacePrefix::Empty => false,
                        css::NamespacePrefix::Any => true,
                        css::NamespacePrefix::Named(_) => return None,
                    };
                    let name = arena.str(attribute.name);
                    let (html_name, other_name) = self.atoms(name);
                    let (op, value, case) = match attribute.matcher {
                        None => (AttrOp::Exists, "", AttrCase::Default),
                        Some(matcher) => (
                            match matcher.op {
                                css::AttributeOp::Exact => AttrOp::Exact,
                                css::AttributeOp::Includes => AttrOp::Includes,
                                css::AttributeOp::DashMatch => AttrOp::DashMatch,
                                css::AttributeOp::Prefix => AttrOp::Prefix,
                                css::AttributeOp::Suffix => AttrOp::Suffix,
                                css::AttributeOp::Substring => AttrOp::Substring,
                            },
                            arena.str(matcher.value),
                            match matcher.case_sensitivity {
                                None => AttrCase::Default,
                                Some(css::CaseSensitivity::Insensitive) => AttrCase::Insensitive,
                                Some(css::CaseSensitivity::Sensitive) => AttrCase::Sensitive,
                            },
                        ),
                    };
                    let lowered = name.to_ascii_lowercase();
                    Simple::Attr(Box::new(AttrSelector {
                        html_name,
                        other_name,
                        any_namespace,
                        op,
                        value: value.into(),
                        case,
                        html_insensitive: HTML_CASE_INSENSITIVE_ATTRIBUTES
                            .binary_search(&lowered.as_str())
                            .is_ok(),
                    }))
                }
                css::SubclassSelector::PseudoClass(pseudo) => {
                    self.pseudo_class(pseudo, arena, depth)?
                }
            };
            simples.push(simple);
        }
        Some(simples)
    }

    fn nested_list(
        &mut self,
        list: &[css::ComplexSelector],
        arena: &CssArena,
        depth: usize,
    ) -> Option<Box<[Complex]>> {
        let mut out = Vec::with_capacity(list.len());
        for selector in list {
            let compiled = self.complex(selector, arena, depth + 1)?;
            // Pseudo-elements cannot appear inside these lists (the parser
            // refuses them); be safe anyway.
            if compiled.pseudo != Pseudo::None || !matches!(compiled.target, ScopeTarget::Normal) {
                return None;
            }
            out.push(compiled);
        }
        Some(out.into_boxed_slice())
    }

    fn pseudo_class(
        &mut self,
        pseudo: &css::PseudoClass,
        arena: &CssArena,
        depth: usize,
    ) -> Option<Simple> {
        Some(match pseudo {
            css::PseudoClass::Simple(name) => match arena.str(*name) {
                "root" => Simple::Root,
                "empty" => Simple::Empty,
                "first-child" => Simple::FirstChild,
                "last-child" => Simple::LastChild,
                "only-child" => Simple::OnlyChild,
                "first-of-type" => Simple::FirstOfType,
                "last-of-type" => Simple::LastOfType,
                "only-of-type" => Simple::OnlyOfType,
                "link" | "any-link" => Simple::Link,
                "hover" => Simple::Hover,
                "active" => Simple::Active,
                "focus" => Simple::Focus,
                "focus-within" => Simple::FocusWithin,
                "focus-visible" => Simple::FocusVisible,
                "checked" => Simple::Checked,
                "indeterminate" => Simple::Indeterminate,
                "valid" => Simple::Valid,
                "invalid" => Simple::Invalid,
                "disabled" => Simple::Disabled,
                "enabled" => Simple::Enabled,
                "required" => Simple::Required,
                "optional" => Simple::Optional,
                "read-only" => Simple::ReadOnly,
                "read-write" => Simple::ReadWrite,
                "placeholder-shown" => Simple::PlaceholderShown,
                "defined" => Simple::Defined,
                "open" => Simple::Open,
                "scope" => Simple::Scope,
                "heading" => Simple::Heading(None),
                "host" => Simple::Host(None),
                // Everything that depends on the user, on navigation, on
                // media playback or on scripts: a static page has none of it.
                _ => Simple::Never,
            },
            css::PseudoClass::Is(list) | css::PseudoClass::Where(list) => {
                // A forgiving list: an alternative this engine cannot
                // represent is dropped, as a browser drops one it cannot
                // parse.
                let mut alternatives = Vec::with_capacity(list.len());
                for selector in list {
                    if depth + 1 > MAX_NESTING {
                        return None;
                    }
                    if let Some(compiled) = self.complex(selector, arena, depth + 1)
                        && compiled.pseudo == Pseudo::None
                        && matches!(compiled.target, ScopeTarget::Normal)
                    {
                        alternatives.push(compiled);
                    }
                }
                Simple::Is(alternatives.into_boxed_slice())
            }
            css::PseudoClass::Not(list) => Simple::Not(self.nested_list(list, arena, depth)?),
            css::PseudoClass::Has(list) => {
                let mut relatives = Vec::with_capacity(list.len());
                for relative in list {
                    relatives.push(self.relative(relative, arena, depth)?);
                }
                Simple::Has(relatives.into_boxed_slice())
            }
            css::PseudoClass::NthChild { an_plus_b, of } => Simple::NthChild {
                a: an_plus_b.a,
                b: an_plus_b.b,
                last: false,
                of: match of {
                    Some(list) => Some(self.nested_list(list, arena, depth)?),
                    None => None,
                },
            },
            css::PseudoClass::NthLastChild { an_plus_b, of } => Simple::NthChild {
                a: an_plus_b.a,
                b: an_plus_b.b,
                last: true,
                of: match of {
                    Some(list) => Some(self.nested_list(list, arena, depth)?),
                    None => None,
                },
            },
            css::PseudoClass::NthOfType(an_plus_b) => Simple::NthOfType {
                a: an_plus_b.a,
                b: an_plus_b.b,
                last: false,
            },
            css::PseudoClass::NthLastOfType(an_plus_b) => Simple::NthOfType {
                a: an_plus_b.a,
                b: an_plus_b.b,
                last: true,
            },
            css::PseudoClass::Lang(ranges) => Simple::Lang(
                ranges
                    .iter()
                    .map(|range| Box::from(arena.str(*range)))
                    .collect(),
            ),
            css::PseudoClass::Dir(direction) => {
                let direction = arena.str(*direction);
                if direction.eq_ignore_ascii_case("rtl") {
                    Simple::Dir(true)
                } else if direction.eq_ignore_ascii_case("ltr") {
                    Simple::Dir(false)
                } else {
                    Simple::Never
                }
            }
            css::PseudoClass::Heading(levels) => {
                Simple::Heading(Some(levels.clone().into_boxed_slice()))
            }
            css::PseudoClass::Host(inner) => {
                if depth + 1 > MAX_NESTING {
                    return None;
                }
                let simples = self.compound(inner, arena, depth + 1)?;
                Simple::Host(Some(Box::new(Compound {
                    simples: simples.into_boxed_slice(),
                    combinator: Combinator::Descendant,
                })))
            }
            css::PseudoClass::HostContext(inner) => {
                if depth + 1 > MAX_NESTING {
                    return None;
                }
                let simples = self.compound(inner, arena, depth + 1)?;
                Simple::HostContext(Box::new(Compound {
                    simples: simples.into_boxed_slice(),
                    combinator: Combinator::Descendant,
                }))
            }
            css::PseudoClass::NthCol(_)
            | css::PseudoClass::NthLastCol(_)
            | css::PseudoClass::State(_) => Simple::Never,
        })
    }

    fn relative(
        &mut self,
        relative: &css::RelativeSelector,
        arena: &CssArena,
        depth: usize,
    ) -> Option<Relative> {
        let mut selector = self.complex(&relative.selector, arena, depth + 1)?;
        if selector.pseudo != Pseudo::None || !matches!(selector.target, ScopeTarget::Normal) {
            return None;
        }
        let leading = match relative.combinator {
            css::Combinator::Descendant => Combinator::Descendant,
            css::Combinator::Child => Combinator::Child,
            css::Combinator::NextSibling => Combinator::NextSibling,
            css::Combinator::SubsequentSibling => Combinator::SubsequentSibling,
            css::Combinator::Column => return None,
        };
        let single = selector.compounds.len() == 1;
        let scope = match leading {
            Combinator::Child if single => RelativeScope::Children,
            Combinator::Child | Combinator::Descendant => RelativeScope::Descendants,
            Combinator::NextSibling if single => RelativeScope::NextSibling,
            Combinator::SubsequentSibling if single => RelativeScope::LaterSiblings,
            Combinator::NextSibling | Combinator::SubsequentSibling => {
                RelativeScope::LaterSiblingSubtrees
            }
        };
        // Append the anchor as the new leftmost compound; the compound
        // that was leftmost now relates to it through `leading`.
        let mut compounds = std::mem::take(&mut selector.compounds).into_vec();
        if let Some(leftmost) = compounds.last_mut() {
            leftmost.combinator = leading;
        }
        compounds.push(Compound {
            simples: Box::new([Simple::Anchor]),
            combinator: Combinator::Descendant,
        });
        selector.compounds = compounds.into_boxed_slice();
        Some(Relative { selector, scope })
    }
}

/// Specificity as one number: ids, classes and types in 10 bits each.
pub(crate) fn pack_specificity(specificity: css::Specificity) -> u32 {
    let part = |count: u32| count.min(1023);
    part(specificity.ids) << 20 | part(specificity.classes) << 10 | part(specificity.types)
}

fn simple_pseudo_element(name: &str) -> Option<Pseudo> {
    match name {
        "before" => Some(Pseudo::Before),
        "after" => Some(Pseudo::After),
        "first-line" => Some(Pseudo::FirstLine),
        "first-letter" => Some(Pseudo::FirstLetter),
        "marker" => Some(Pseudo::Marker),
        _ => None,
    }
}

fn simples_never(simples: &[Simple]) -> bool {
    simples.iter().any(|simple| match simple {
        Simple::Never => true,
        Simple::Is(list) => list.iter().all(|alternative| alternative.never),
        Simple::Type { html, other } => html.is_none() && other.is_none(),
        Simple::Attr(attr) => attr.html_name.is_none() && attr.other_name.is_none(),
        Simple::Host(Some(inner)) | Simple::HostContext(inner) => simples_never(&inner.simples),
        _ => false,
    })
}

/// HTML, section 4.16.2: attributes whose values match ASCII
/// case-insensitively on HTML elements. Sorted.
const HTML_CASE_INSENSITIVE_ATTRIBUTES: [&str; 46] = [
    "accept",
    "accept-charset",
    "align",
    "alink",
    "axis",
    "bgcolor",
    "charset",
    "checked",
    "clear",
    "codetype",
    "color",
    "compact",
    "declare",
    "defer",
    "dir",
    "direction",
    "disabled",
    "enctype",
    "face",
    "frame",
    "hreflang",
    "http-equiv",
    "lang",
    "language",
    "link",
    "media",
    "method",
    "multiple",
    "nohref",
    "noresize",
    "noshade",
    "nowrap",
    "readonly",
    "rel",
    "rev",
    "rules",
    "scope",
    "scrolling",
    "selected",
    "shape",
    "target",
    "text",
    "type",
    "valign",
    "valuetype",
    "vlink",
];

// ----- matching -----

pub(crate) struct MatchContext<'a> {
    pub doc: &'a Document,
    pub names: &'a Names,
    /// The per-element table, when one was built for the document.
    pub table: Option<&'a ElementTable>,
    /// What `:scope` matches; `None` means the root element.
    pub scope: Option<NodeId>,
    /// The user's hover, press, focus and form state; `None`: a page
    /// nobody touches.
    pub dynamic: Option<&'a Dynamic<'a>>,
    /// The shadow root whose stylesheet is currently being matched, if any.
    pub shadow_root: Option<NodeId>,
    /// The shadow host of `shadow_root`, if any.
    pub shadow_host: Option<NodeId>,
    /// True while matching a compound against the shadow host as a featureless
    /// element (CSS Scoping 1 §3.1.1).
    featureless_host: bool,
    anchor: Option<NodeId>,
    quirks: bool,
}

impl<'a> MatchContext<'a> {
    pub(crate) fn new(
        doc: &'a Document,
        names: &'a Names,
        table: Option<&'a ElementTable>,
    ) -> MatchContext<'a> {
        MatchContext {
            doc,
            names,
            table,
            scope: None,
            dynamic: None,
            shadow_root: None,
            shadow_host: None,
            featureless_host: false,
            anchor: None,
            quirks: doc.quirks_mode() == QuirksMode::Quirks,
        }
    }

    /// The live form state, if any.
    fn elements(&self) -> Option<&'a dyn ElementState> {
        self.dynamic.and_then(|dynamic| dynamic.elements)
    }

    /// HTML's "actually disabled", with the live state's answer first.
    fn disabled(&self, node: NodeId) -> bool {
        match self.elements().and_then(|elements| elements.is_disabled(node)) {
            Some(disabled) => disabled,
            None => is_disabled(self.doc, node),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Matched,
    /// No match here; a later sibling of the candidate might do.
    RestartFromSibling,
    /// No match here; a closer ancestor might do.
    RestartFromDescendant,
    /// No candidate at all can match.
    Fail,
}

/// Whether `node` (an element) is matched by `selector`, ignoring any
/// pseudo-element the selector ends with.
pub(crate) fn matches_complex(selector: &Complex, node: NodeId, cx: &mut MatchContext) -> bool {
    matches_from(selector, 0, node, cx) == Outcome::Matched
}

/// Whether shadow host `host` is matched by a `:host` / `:host(S)` /
/// `:host-context(S)` selector from `sr`'s stylesheet.
pub(crate) fn matches_host(
    selector: &Complex,
    host: NodeId,
    sr: NodeId,
    cx: &mut MatchContext,
) -> bool {
    let saved = (cx.shadow_root, cx.shadow_host, cx.featureless_host);
    cx.shadow_root = Some(sr);
    cx.shadow_host = Some(host);
    cx.featureless_host = true;
    let ok = matches_from(selector, 0, host, cx) == Outcome::Matched;
    (cx.shadow_root, cx.shadow_host, cx.featureless_host) = saved;
    ok
}

/// Whether light-DOM element `slotted` assigned to `slot` (inside shadow root
/// `sr` with host `host`) matches a `::slotted(S)` selector from `sr`'s sheet.
pub(crate) fn matches_slotted(
    selector: &Complex,
    slotted: NodeId,
    slot: NodeId,
    sr: NodeId,
    host: Option<NodeId>,
    cx: &mut MatchContext,
) -> bool {
    let ScopeTarget::Slotted(inner) = &selector.target else {
        return false;
    };
    let saved = (cx.shadow_root, cx.shadow_host, cx.featureless_host);
    cx.shadow_root = None;
    cx.shadow_host = None;
    cx.featureless_host = false;
    let slotted_ok = matches_compound(inner, slotted, cx);
    let ok = if slotted_ok {
        cx.shadow_root = Some(sr);
        cx.shadow_host = host;
        matches_from(selector, 0, slot, cx) == Outcome::Matched
    } else {
        false
    };
    (cx.shadow_root, cx.shadow_host, cx.featureless_host) = saved;
    ok
}

/// Whether shadow element `node` exposing `exposed` part names via shadow host
/// `host` matches a `::part(...)` selector in the outer scope.
pub(crate) fn matches_part(
    selector: &Complex,
    node: NodeId,
    host: NodeId,
    exposed: &[Box<str>],
    outer_sr: Option<NodeId>,
    outer_host: Option<NodeId>,
    cx: &mut MatchContext,
) -> bool {
    let ScopeTarget::Part { names, pseudos } = &selector.target else {
        return false;
    };
    if !names.iter().all(|req| exposed.iter().any(|p| p == req)) {
        return false;
    }
    let saved = (cx.shadow_root, cx.shadow_host, cx.featureless_host);
    cx.shadow_root = None;
    cx.shadow_host = None;
    cx.featureless_host = false;
    let pseudos_ok = pseudos.iter().all(|s| matches_simple(s, node, cx));
    let ok = if pseudos_ok {
        cx.shadow_root = outer_sr;
        cx.shadow_host = outer_host;
        matches_from(selector, 0, host, cx) == Outcome::Matched
    } else {
        false
    };
    (cx.shadow_root, cx.shadow_host, cx.featureless_host) = saved;
    ok
}

fn matches_any(list: &[Complex], node: NodeId, cx: &mut MatchContext) -> bool {
    list.iter()
        .any(|selector| !selector.never && matches_complex(selector, node, cx))
}

/// The backtracking of WebKit and Servo: the outcome says where a retry
/// could still succeed, which keeps matching polynomial.
fn matches_from(selector: &Complex, index: usize, node: NodeId, cx: &mut MatchContext) -> Outcome {
    let Some(compound) = selector.compounds.get(index) else {
        return Outcome::Fail;
    };
    if !matches_compound(compound, node, cx) {
        return Outcome::RestartFromSibling;
    }
    if index + 1 == selector.compounds.len() {
        return Outcome::Matched;
    }
    // A shadow host is featureless and has no ancestors or siblings inside its
    // own shadow tree.
    if cx.featureless_host {
        return Outcome::Fail;
    }
    let combinator = compound.combinator;
    let sideways = matches!(
        combinator,
        Combinator::NextSibling | Combinator::SubsequentSibling
    );
    let mut current = node;
    loop {
        let next = if sideways {
            prev_element(cx.doc, current)
        } else {
            parent_element(cx.doc, current)
        };
        let Some(next) = next else {
            if !sideways
                && let (Some(sr), Some(host)) = (cx.shadow_root, cx.shadow_host)
                && cx.doc.parent(current) == Some(sr)
                && selector
                    .compounds
                    .get(index + 1)
                    .is_some_and(|next_c| next_c.matches_shadow_host(0))
            {
                let saved = cx.featureless_host;
                cx.featureless_host = true;
                let outcome = matches_from(selector, index + 1, host, cx);
                cx.featureless_host = saved;
                return if outcome == Outcome::Matched {
                    Outcome::Matched
                } else {
                    Outcome::Fail
                };
            }
            return if sideways {
                Outcome::RestartFromDescendant
            } else {
                Outcome::Fail
            };
        };
        let outcome = matches_from(selector, index + 1, next, cx);
        match (outcome, combinator) {
            (Outcome::Matched | Outcome::Fail, _) => return outcome,
            (_, Combinator::Child) => return Outcome::RestartFromDescendant,
            (_, Combinator::NextSibling) => return outcome,
            (Outcome::RestartFromDescendant, Combinator::SubsequentSibling) => return outcome,
            _ => {}
        }
        current = next;
    }
}

fn matches_compound(compound: &Compound, node: NodeId, cx: &mut MatchContext) -> bool {
    compound
        .simples
        .iter()
        .all(|simple| matches_simple(simple, node, cx))
}

pub(crate) fn is_html(doc: &Document, node: NodeId) -> bool {
    doc.element_name(node)
        .is_some_and(|name| name.ns == Namespace::Html)
}

pub(crate) fn html_name(doc: &Document, node: NodeId) -> Option<Atom> {
    doc.element_name(node)
        .filter(|name| name.ns == Namespace::Html)
        .map(|name| name.local)
}

fn matches_simple(simple: &Simple, node: NodeId, cx: &mut MatchContext) -> bool {
    let doc = cx.doc;
    if cx.featureless_host
        && !matches!(
            simple,
            Simple::Host(_)
                | Simple::HostContext(_)
                | Simple::Is(_)
                | Simple::Not(_)
                | Simple::Hover
                | Simple::Active
                | Simple::Focus
                | Simple::FocusWithin
                | Simple::FocusVisible
        )
    {
        return false;
    }
    match simple {
        Simple::Type { html, other } => match doc.element_name(node) {
            Some(name) if name.ns == Namespace::Html => Some(name.local) == *html,
            Some(name) => Some(name.local) == *other,
            None => false,
        },
        Simple::Id(sym) => match cx.table {
            Some(table) => table.id(node) == *sym,
            None => doc
                .attribute(node, atom::ID)
                .is_some_and(|id| name_eq(id, cx.names.resolve(*sym), cx.quirks)),
        },
        Simple::Class(sym) => match cx.table {
            Some(table) => table.classes(node).contains(sym),
            None => {
                let wanted = cx.names.resolve(*sym);
                doc.attribute(node, atom::CLASS).is_some_and(|classes| {
                    classes
                        .split_ascii_whitespace()
                        .any(|class| name_eq(class, wanted, cx.quirks))
                })
            }
        },
        Simple::Attr(attr) => matches_attribute(attr, node, doc),
        Simple::Root => doc
            .parent(node)
            .is_some_and(|parent| doc.kind(parent) == NodeKind::Document),
        Simple::Empty => doc.children(node).all(|child| match doc.kind(child) {
            NodeKind::Element => false,
            NodeKind::Text => doc.text(child).is_none_or(str::is_empty),
            _ => true,
        }),
        Simple::FirstChild => prev_element(doc, node).is_none(),
        Simple::LastChild => next_element(doc, node).is_none(),
        Simple::OnlyChild => prev_element(doc, node).is_none() && next_element(doc, node).is_none(),
        Simple::FirstOfType => type_index(doc, node, false) == 1,
        Simple::LastOfType => type_index(doc, node, true) == 1,
        Simple::OnlyOfType => type_index(doc, node, false) == 1 && type_index(doc, node, true) == 1,
        Simple::NthChild { a, b, last, of } => {
            let index = match of {
                None => match cx.table {
                    Some(table) => table_index(table, doc, node, *last),
                    None => sibling_index(doc, node, *last),
                },
                Some(list) => {
                    if !matches_any(list, node, cx) {
                        return false;
                    }
                    let mut index = 1i64;
                    let step = |at: NodeId| {
                        if *last {
                            next_element(doc, at)
                        } else {
                            prev_element(doc, at)
                        }
                    };
                    let mut at = step(node);
                    while let Some(sibling) = at {
                        if matches_any(list, sibling, cx) {
                            index += 1;
                        }
                        at = step(sibling);
                    }
                    index
                }
            };
            an_plus_b(*a, *b, index)
        }
        Simple::NthOfType { a, b, last } => an_plus_b(*a, *b, type_index(doc, node, *last)),
        Simple::Is(list) => matches_any(list, node, cx),
        Simple::Not(list) => !matches_any(list, node, cx),
        Simple::Has(relatives) => relatives
            .iter()
            .any(|relative| matches_relative(relative, node, cx)),
        Simple::Host(inner) => {
            if cx.shadow_host != Some(node) {
                return false;
            }
            match inner {
                None => true,
                Some(compound) => {
                    let saved = cx.featureless_host;
                    cx.featureless_host = false;
                    let ok = matches_compound(compound, node, cx);
                    cx.featureless_host = saved;
                    ok
                }
            }
        }
        Simple::HostContext(compound) => {
            if cx.shadow_host != Some(node) {
                return false;
            }
            let saved = cx.featureless_host;
            cx.featureless_host = false;
            let mut cur = Some(node);
            let max_steps = doc.node_count().saturating_add(1);
            let mut steps = 0usize;
            let mut matched = false;
            while let Some(anc) = cur {
                steps += 1;
                if steps > max_steps {
                    break;
                }
                if doc.kind(anc) == NodeKind::Element && matches_compound(compound, anc, cx) {
                    matched = true;
                    break;
                }
                cur = doc.parent(anc).or_else(|| doc.shadow_host(anc));
            }
            cx.featureless_host = saved;
            matched
        }
        Simple::Link => {
            matches!(html_name(doc, node), Some(atom::A | atom::AREA))
                && doc.has_attribute(node, atom::HREF)
        }
        Simple::Hover => cx.dynamic.is_some_and(|dynamic| dynamic.is_hovered(node)),
        Simple::Active => cx.dynamic.is_some_and(|dynamic| dynamic.is_active(node)),
        Simple::Focus => cx
            .dynamic
            .is_some_and(|dynamic| dynamic.focused() == Some(node)),
        Simple::FocusWithin => cx
            .dynamic
            .is_some_and(|dynamic| dynamic.has_focus_within(node)),
        Simple::FocusVisible => cx.dynamic.is_some_and(|dynamic| {
            dynamic.focused() == Some(node) && (dynamic.focus_visible || is_text_field(doc, node))
        }),
        Simple::Checked => {
            if let Some(checked) = cx.elements().and_then(|elements| elements.is_checked(node)) {
                return checked;
            }
            match html_name(doc, node) {
                Some(atom::INPUT) => {
                    doc.has_attribute(node, atom::CHECKED)
                        && doc.attribute(node, atom::TYPE).is_some_and(|ty| {
                            ty.eq_ignore_ascii_case("checkbox") || ty.eq_ignore_ascii_case("radio")
                        })
                }
                Some(atom::OPTION) => doc.has_attribute(node, atom::SELECTED),
                _ => false,
            }
        }
        Simple::Indeterminate => {
            if let Some(indeterminate) = cx
                .elements()
                .and_then(|elements| elements.is_indeterminate(node))
            {
                return indeterminate;
            }
            // The one case attributes decide: a progress bar without a
            // value.
            html_name(doc, node) == Some(atom::PROGRESS) && !doc.has_attribute(node, atom::VALUE)
        }
        Simple::Valid => cx
            .elements()
            .and_then(|elements| elements.is_valid(node))
            .is_some_and(|valid| valid),
        Simple::Invalid => cx
            .elements()
            .and_then(|elements| elements.is_valid(node))
            .is_some_and(|valid| !valid),
        Simple::Disabled => cx.disabled(node),
        Simple::Enabled => can_be_disabled(doc, node) && !cx.disabled(node),
        Simple::Required => {
            matches!(
                html_name(doc, node),
                Some(atom::INPUT | atom::SELECT | atom::TEXTAREA)
            ) && doc.has_attribute(node, atom::REQUIRED)
        }
        Simple::Optional => {
            matches!(
                html_name(doc, node),
                Some(atom::INPUT | atom::SELECT | atom::TEXTAREA)
            ) && !doc.has_attribute(node, atom::REQUIRED)
        }
        Simple::ReadWrite => is_read_write(doc, node, cx.disabled(node)),
        Simple::ReadOnly => !is_read_write(doc, node, cx.disabled(node)),
        Simple::PlaceholderShown => {
            if let Some(shown) = cx
                .elements()
                .and_then(|elements| elements.is_placeholder_shown(node))
            {
                return shown;
            }
            match html_name(doc, node) {
                Some(atom::INPUT) => {
                    doc.has_attribute(node, atom::PLACEHOLDER)
                        && doc.attribute(node, atom::VALUE).is_none_or(str::is_empty)
                }
                Some(atom::TEXTAREA) => {
                    doc.has_attribute(node, atom::PLACEHOLDER)
                        && doc
                            .children(node)
                            .all(|child| doc.text(child).is_none_or(str::is_empty))
                }
                _ => false,
            }
        }
        Simple::Defined => true,
        Simple::Open => {
            matches!(html_name(doc, node), Some(atom::DETAILS | atom::DIALOG))
                && doc.has_attribute(node, atom::OPEN)
        }
        Simple::Scope => match cx.scope {
            Some(scope) => scope == node,
            None => doc
                .parent(node)
                .is_some_and(|parent| doc.kind(parent) == NodeKind::Document),
        },
        Simple::Heading(levels) => {
            let level = match html_name(doc, node) {
                Some(atom::H1) => 1,
                Some(atom::H2) => 2,
                Some(atom::H3) => 3,
                Some(atom::H4) => 4,
                Some(atom::H5) => 5,
                Some(atom::H6) => 6,
                _ => return false,
            };
            levels.as_ref().is_none_or(|levels| levels.contains(&level))
        }
        Simple::Lang(ranges) => {
            let Some(language) = language_of(doc, node) else {
                return false;
            };
            ranges.iter().any(|range| lang_matches(range, language))
        }
        Simple::Dir(rtl) => is_rtl(doc, node) == *rtl,
        Simple::Anchor => cx.anchor == Some(node),
        Simple::Never => false,
    }
}

fn name_eq(a: &str, b: &str, quirks: bool) -> bool {
    if quirks {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

fn an_plus_b(a: i32, b: i32, index: i64) -> bool {
    let (a, b) = (i64::from(a), i64::from(b));
    if a == 0 {
        return index == b;
    }
    let difference = index - b;
    difference % a == 0 && difference / a >= 0
}

fn table_index(table: &ElementTable, doc: &Document, node: NodeId, last: bool) -> i64 {
    let index = table
        .child_index
        .get(node.get() as usize)
        .copied()
        .unwrap_or(0);
    if index == 0 {
        return sibling_index(doc, node, last);
    }
    if !last {
        return i64::from(index);
    }
    match doc.parent(node) {
        Some(parent) => {
            let count = table
                .child_count
                .get(parent.get() as usize)
                .copied()
                .unwrap_or(0);
            i64::from(count) - i64::from(index) + 1
        }
        None => sibling_index(doc, node, last),
    }
}

fn sibling_index(doc: &Document, node: NodeId, last: bool) -> i64 {
    let mut index = 1;
    let step = |at: NodeId| {
        if last {
            next_element(doc, at)
        } else {
            prev_element(doc, at)
        }
    };
    let mut at = step(node);
    while let Some(sibling) = at {
        index += 1;
        at = step(sibling);
    }
    index
}

fn type_index(doc: &Document, node: NodeId, last: bool) -> i64 {
    let name = doc.element_name(node);
    let mut index = 1;
    let step = |at: NodeId| {
        if last {
            next_element(doc, at)
        } else {
            prev_element(doc, at)
        }
    };
    let mut at = step(node);
    while let Some(sibling) = at {
        if doc.element_name(sibling) == name {
            index += 1;
        }
        at = step(sibling);
    }
    index
}

fn matches_attribute(attr: &AttrSelector, node: NodeId, doc: &Document) -> bool {
    let html = is_html(doc, node);
    let Some(name) = (if html {
        attr.html_name
    } else {
        attr.other_name
    }) else {
        return false;
    };
    let insensitive = match attr.case {
        AttrCase::Insensitive => true,
        AttrCase::Sensitive => false,
        AttrCase::Default => html && attr.html_insensitive,
    };
    doc.attributes(node).iter().any(|candidate| {
        candidate.name == name
            && (attr.any_namespace || candidate.ns == AttrNamespace::None)
            && attribute_value_matches(attr, doc.attr_value(candidate), insensitive)
    })
}

fn attribute_value_matches(attr: &AttrSelector, actual: &str, insensitive: bool) -> bool {
    let wanted: &str = &attr.value;
    let equal = |a: &str, b: &str| {
        if insensitive {
            a.eq_ignore_ascii_case(b)
        } else {
            a == b
        }
    };
    match attr.op {
        AttrOp::Exists => true,
        AttrOp::Exact => equal(actual, wanted),
        AttrOp::Includes => {
            !wanted.is_empty()
                && !wanted.bytes().any(|byte| byte.is_ascii_whitespace())
                && actual
                    .split_ascii_whitespace()
                    .any(|word| equal(word, wanted))
        }
        AttrOp::DashMatch => {
            equal(actual, wanted)
                || (actual.len() > wanted.len()
                    && actual.is_char_boundary(wanted.len())
                    && actual.as_bytes()[wanted.len()] == b'-'
                    && equal(&actual[..wanted.len()], wanted))
        }
        AttrOp::Prefix => {
            !wanted.is_empty()
                && actual.len() >= wanted.len()
                && actual.is_char_boundary(wanted.len())
                && equal(&actual[..wanted.len()], wanted)
        }
        AttrOp::Suffix => {
            let Some(start) = actual.len().checked_sub(wanted.len()) else {
                return false;
            };
            !wanted.is_empty() && actual.is_char_boundary(start) && equal(&actual[start..], wanted)
        }
        AttrOp::Substring => {
            if wanted.is_empty() {
                false
            } else if insensitive {
                let (hay, needle) = (actual.as_bytes(), wanted.as_bytes());
                hay.len() >= needle.len()
                    && hay
                        .windows(needle.len())
                        .any(|window| window.eq_ignore_ascii_case(needle))
            } else {
                actual.contains(wanted)
            }
        }
    }
}

fn matches_relative(relative: &Relative, anchor: NodeId, cx: &mut MatchContext) -> bool {
    if relative.selector.never {
        return false;
    }
    let doc = cx.doc;
    let saved = cx.anchor.replace(anchor);
    let mut found = false;
    match relative.scope {
        RelativeScope::Children => {
            let mut child = doc.first_child(anchor);
            while let Some(candidate) = child {
                if doc.kind(candidate) == NodeKind::Element
                    && matches_complex(&relative.selector, candidate, cx)
                {
                    found = true;
                    break;
                }
                child = doc.next_sibling(candidate);
            }
        }
        RelativeScope::Descendants => {
            let mut at = next_in_subtree(doc, anchor, anchor);
            while let Some(candidate) = at {
                if doc.kind(candidate) == NodeKind::Element
                    && matches_complex(&relative.selector, candidate, cx)
                {
                    found = true;
                    break;
                }
                at = next_in_subtree(doc, anchor, candidate);
            }
        }
        RelativeScope::NextSibling => {
            found = next_element(doc, anchor)
                .is_some_and(|candidate| matches_complex(&relative.selector, candidate, cx));
        }
        RelativeScope::LaterSiblings => {
            let mut at = next_element(doc, anchor);
            while let Some(candidate) = at {
                if matches_complex(&relative.selector, candidate, cx) {
                    found = true;
                    break;
                }
                at = next_element(doc, candidate);
            }
        }
        RelativeScope::LaterSiblingSubtrees => {
            // Everything after the anchor's subtree and inside its parent.
            if let Some(parent) = doc.parent(anchor) {
                let mut at = next_skipping_children(doc, parent, anchor);
                while let Some(candidate) = at {
                    if doc.kind(candidate) == NodeKind::Element
                        && matches_complex(&relative.selector, candidate, cx)
                    {
                        found = true;
                        break;
                    }
                    at = next_in_subtree(doc, parent, candidate);
                }
            }
        }
    }
    cx.anchor = saved;
    found
}

// ----- the HTML pseudo-classes -----

fn can_be_disabled(doc: &Document, node: NodeId) -> bool {
    matches!(
        html_name(doc, node),
        Some(
            atom::BUTTON
                | atom::INPUT
                | atom::SELECT
                | atom::TEXTAREA
                | atom::OPTGROUP
                | atom::OPTION
                | atom::FIELDSET
        )
    )
}

/// HTML's "actually disabled".
fn is_disabled(doc: &Document, node: NodeId) -> bool {
    let Some(name) = html_name(doc, node) else {
        return false;
    };
    match name {
        atom::BUTTON | atom::INPUT | atom::SELECT | atom::TEXTAREA | atom::FIELDSET => {
            if doc.has_attribute(node, atom::DISABLED) {
                return true;
            }
            // A descendant of a disabled fieldset, unless it is inside
            // that fieldset's first legend.
            let mut inside = node;
            let mut ancestor = doc.parent(node);
            while let Some(candidate) = ancestor {
                if doc.is_html_element(candidate, atom::FIELDSET)
                    && doc.has_attribute(candidate, atom::DISABLED)
                {
                    let first_legend = doc
                        .children(candidate)
                        .find(|child| doc.is_html_element(*child, atom::LEGEND));
                    if first_legend != Some(inside) {
                        return true;
                    }
                }
                inside = candidate;
                ancestor = doc.parent(candidate);
            }
            false
        }
        atom::OPTGROUP => doc.has_attribute(node, atom::DISABLED),
        atom::OPTION => {
            doc.has_attribute(node, atom::DISABLED)
                || doc.parent(node).is_some_and(|parent| {
                    doc.is_html_element(parent, atom::OPTGROUP)
                        && doc.has_attribute(parent, atom::DISABLED)
                })
        }
        _ => false,
    }
}

/// A text field: `textarea`, or an `input` of a type that edits text (an
/// unknown type is a text field). These match `:focus-visible` whenever
/// they have focus, however it came.
fn is_text_field(doc: &Document, node: NodeId) -> bool {
    match html_name(doc, node) {
        Some(atom::TEXTAREA) => true,
        Some(atom::INPUT) => {
            let ty = doc.attribute(node, atom::TYPE).unwrap_or("text");
            let mut buffer = [0u8; 16];
            !matches!(
                crate::calc::lowercase(ty, &mut buffer),
                Some(
                    "hidden"
                        | "checkbox"
                        | "radio"
                        | "file"
                        | "button"
                        | "submit"
                        | "reset"
                        | "image"
                        | "range"
                        | "color"
                )
            )
        }
        _ => false,
    }
}

fn is_read_write(doc: &Document, node: NodeId, disabled: bool) -> bool {
    match html_name(doc, node) {
        Some(atom::INPUT) => {
            let ty = doc.attribute(node, atom::TYPE).unwrap_or("text");
            let mut buffer = [0u8; 16];
            // The types the readonly attribute applies to; an unknown type
            // is a text field.
            let applies = !matches!(
                crate::calc::lowercase(ty, &mut buffer),
                Some(
                    "hidden"
                        | "checkbox"
                        | "radio"
                        | "file"
                        | "button"
                        | "submit"
                        | "reset"
                        | "image"
                        | "range"
                        | "color"
                )
            );
            applies && !doc.has_attribute(node, atom::READONLY) && !disabled
        }
        Some(atom::TEXTAREA) => !doc.has_attribute(node, atom::READONLY) && !disabled,
        Some(_) => {
            // An editing host, or inside one.
            let mut at = Some(node);
            while let Some(element) = at {
                if let Some(value) = doc.attribute(element, atom::CONTENTEDITABLE) {
                    if value.eq_ignore_ascii_case("false") {
                        return false;
                    }
                    if value.is_empty()
                        || value.eq_ignore_ascii_case("true")
                        || value.eq_ignore_ascii_case("plaintext-only")
                    {
                        return true;
                    }
                }
                at = parent_element(doc, element);
            }
            false
        }
        None => false,
    }
}

/// The element's language: the nearest `lang` attribute on it or an
/// ancestor.
fn language_of(doc: &Document, node: NodeId) -> Option<&str> {
    let mut at = Some(node);
    while let Some(element) = at {
        let own = doc.attributes(element).iter().find(|attribute| {
            attribute.name == atom::LANG
                && matches!(attribute.ns, AttrNamespace::None | AttrNamespace::Xml)
        });
        if let Some(attribute) = own {
            return Some(doc.attr_value(attribute));
        }
        at = parent_element(doc, element);
    }
    None
}

/// Extended filtering of RFC 4647, section 3.3.2, as `:lang()` requires.
fn lang_matches(range: &str, tag: &str) -> bool {
    if tag.is_empty() || range.is_empty() {
        return false;
    }
    let mut range_parts = range.split('-');
    let mut tag_parts = tag.split('-');
    let (Some(first_range), Some(first_tag)) = (range_parts.next(), tag_parts.next()) else {
        return false;
    };
    if first_range != "*" && !first_range.eq_ignore_ascii_case(first_tag) {
        return false;
    }
    let mut tag_part = tag_parts.next();
    for range_part in range_parts {
        if range_part == "*" {
            continue;
        }
        loop {
            let Some(current) = tag_part else {
                return false;
            };
            tag_part = tag_parts.next();
            if current.eq_ignore_ascii_case(range_part) {
                break;
            }
            if current.len() == 1 {
                return false;
            }
        }
    }
    true
}

/// The element's directionality (HTML, section 3.2.6.4), with the text of
/// `dir=auto` judged by script ranges instead of the full bidi tables.
fn is_rtl(doc: &Document, node: NodeId) -> bool {
    let mut at = Some(node);
    while let Some(element) = at {
        let html = is_html(doc, element);
        let dir = if html {
            doc.attribute(element, atom::DIR)
        } else {
            None
        };
        match dir {
            Some(value) if value.eq_ignore_ascii_case("rtl") => return true,
            Some(value) if value.eq_ignore_ascii_case("ltr") => return false,
            Some(value) if value.eq_ignore_ascii_case("auto") => {
                return auto_direction_is_rtl(doc, element);
            }
            _ => {}
        }
        if html && doc.is_html_element(element, atom::BDI) {
            return auto_direction_is_rtl(doc, element);
        }
        if html
            && doc.is_html_element(element, atom::INPUT)
            && doc
                .attribute(element, atom::TYPE)
                .is_some_and(|ty| ty.eq_ignore_ascii_case("tel"))
        {
            return false;
        }
        at = parent_element(doc, element);
    }
    false
}

fn auto_direction_is_rtl(doc: &Document, element: NodeId) -> bool {
    let mut at = next_in_subtree(doc, element, element);
    while let Some(node) = at {
        match doc.kind(node) {
            NodeKind::Element => {
                let skip = doc.has_attribute(node, atom::DIR)
                    || matches!(
                        html_name(doc, node),
                        Some(atom::BDI | atom::SCRIPT | atom::STYLE | atom::TEXTAREA)
                    );
                if skip {
                    at = next_skipping_children(doc, element, node);
                    continue;
                }
            }
            NodeKind::Text => {
                for c in doc.text(node).unwrap_or("").chars() {
                    if is_strong_rtl(c) {
                        return true;
                    }
                    if c.is_alphabetic() {
                        return false;
                    }
                }
            }
            _ => {}
        }
        at = next_in_subtree(doc, element, node);
    }
    false
}

fn is_strong_rtl(c: char) -> bool {
    matches!(
        c as u32,
        0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF | 0x10800..=0x10FFF | 0x1E800..=0x1EFFF
    )
}

// ----- the public selector API -----

/// Why a selector could not be used.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SelectorError {
    /// Not a valid selector list.
    Syntax(css::SelectorParseError),
    /// Valid, but uses something this engine has no support for (a
    /// namespace prefix, the `||` combinator, extreme nesting).
    Unsupported,
}

impl std::fmt::Display for SelectorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SelectorError::Syntax(error) => write!(f, "invalid selector: {error:?}"),
            SelectorError::Unsupported => write!(f, "unsupported selector"),
        }
    }
}

impl std::error::Error for SelectorError {}

/// A parsed selector list, ready to match against the document it was
/// parsed for (element and attribute names are resolved against that
/// document's names when parsing).
pub struct Selector {
    list: Vec<Complex>,
    names: Names,
}

impl Selector {
    /// Parses a selector list, as `querySelector` and `matches` do.
    pub fn parse(document: &Document, selector: &str) -> Result<Selector, SelectorError> {
        let parsed = css::parse_selector_list(selector).map_err(SelectorError::Syntax)?;
        let mut names = Names::new();
        let list = Compiler {
            doc: document,
            names: &mut names,
            intern_missing: true,
        }
        .list(&parsed.selectors, &parsed.arena)
        .ok_or(SelectorError::Unsupported)?;
        Ok(Selector { list, names })
    }

    fn matches_in(&self, cx: &mut MatchContext, node: NodeId) -> bool {
        self.list.iter().any(|selector| {
            // A selector with a pseudo-element matches no element.
            !selector.never
                && selector.pseudo == Pseudo::None
                && matches!(selector.target, ScopeTarget::Normal)
                && matches_complex(selector, node, cx)
        })
    }

    /// `Element.matches()`: true if `element` is matched by the selector.
    /// `:scope` stands for `element`.
    pub fn matches(&self, document: &Document, element: NodeId) -> bool {
        if document.kind(element) != NodeKind::Element {
            return false;
        }
        let mut cx = MatchContext::new(document, &self.names, None);
        cx.scope = Some(element);
        self.matches_in(&mut cx, element)
    }

    /// As [`matches`](Self::matches), with the user's hover, press, focus
    /// and form state.
    pub fn matches_with_state(
        &self,
        document: &Document,
        element: NodeId,
        state: &InteractionState<'_>,
    ) -> bool {
        if document.kind(element) != NodeKind::Element {
            return false;
        }
        let dynamic = Dynamic::new(document, state);
        let mut cx = MatchContext::new(document, &self.names, None);
        cx.scope = Some(element);
        cx.dynamic = Some(&dynamic);
        self.matches_in(&mut cx, element)
    }

    /// `querySelectorAll()`: the elements below `root` that match, in tree
    /// order. `:scope` stands for `root` when `root` is an element.
    pub fn query_all(&self, document: &Document, root: NodeId) -> Vec<NodeId> {
        let mut found = Vec::new();
        self.query(document, root, None, |node| {
            found.push(node);
            false
        });
        found
    }

    /// As [`query_all`](Self::query_all), with the user's state.
    pub fn query_all_with_state(
        &self,
        document: &Document,
        root: NodeId,
        state: &InteractionState<'_>,
    ) -> Vec<NodeId> {
        let dynamic = Dynamic::new(document, state);
        let mut found = Vec::new();
        self.query(document, root, Some(&dynamic), |node| {
            found.push(node);
            false
        });
        found
    }

    /// `querySelector()`: the first element below `root` that matches.
    pub fn query_first(&self, document: &Document, root: NodeId) -> Option<NodeId> {
        let mut first = None;
        self.query(document, root, None, |node| {
            first = Some(node);
            true
        });
        first
    }

    /// As [`query_first`](Self::query_first), with the user's state.
    pub fn query_first_with_state(
        &self,
        document: &Document,
        root: NodeId,
        state: &InteractionState<'_>,
    ) -> Option<NodeId> {
        let dynamic = Dynamic::new(document, state);
        let mut first = None;
        self.query(document, root, Some(&dynamic), |node| {
            first = Some(node);
            true
        });
        first
    }

    fn query(
        &self,
        document: &Document,
        root: NodeId,
        dynamic: Option<&Dynamic<'_>>,
        mut visit: impl FnMut(NodeId) -> bool,
    ) {
        let mut cx = MatchContext::new(document, &self.names, None);
        cx.dynamic = dynamic;
        if document.kind(root) == NodeKind::Element {
            cx.scope = Some(root);
        } else if document.is_shadow_root(root) {
            cx.shadow_root = Some(root);
            cx.shadow_host = document.shadow_host(root);
        }
        let mut at = next_in_subtree(document, root, root);
        while let Some(node) = at {
            if document.kind(node) == NodeKind::Element
                && self.matches_in(&mut cx, node)
                && visit(node)
            {
                return;
            }
            at = next_in_subtree(document, root, node);
        }
    }
}

/// `root.querySelectorAll(selector)`: the elements below `root` (a
/// document, fragment or element) matched by `selector`, in tree order.
pub fn query_selector_all(
    document: &Document,
    root: NodeId,
    selector: &str,
) -> Result<Vec<NodeId>, SelectorError> {
    Ok(Selector::parse(document, selector)?.query_all(document, root))
}

/// `root.querySelector(selector)`.
pub fn query_selector(
    document: &Document,
    root: NodeId,
    selector: &str,
) -> Result<Option<NodeId>, SelectorError> {
    Ok(Selector::parse(document, selector)?.query_first(document, root))
}

/// `element.matches(selector)`.
pub fn matches(
    document: &Document,
    element: NodeId,
    selector: &str,
) -> Result<bool, SelectorError> {
    Ok(Selector::parse(document, selector)?.matches(document, element))
}

/// `element.matches(selector)` on a page being used: `:hover`, `:focus`
/// and the like match against `state`, and the form pseudo-classes take
/// its live form state first.
pub fn matches_with_state(
    document: &Document,
    element: NodeId,
    selector: &str,
    state: &InteractionState<'_>,
) -> Result<bool, SelectorError> {
    Ok(Selector::parse(document, selector)?.matches_with_state(document, element, state))
}

/// `root.querySelector(selector)` on a page being used.
pub fn query_selector_with_state(
    document: &Document,
    root: NodeId,
    selector: &str,
    state: &InteractionState<'_>,
) -> Result<Option<NodeId>, SelectorError> {
    Ok(Selector::parse(document, selector)?.query_first_with_state(document, root, state))
}

/// `root.querySelectorAll(selector)` on a page being used.
pub fn query_selector_all_with_state(
    document: &Document,
    root: NodeId,
    selector: &str,
    state: &InteractionState<'_>,
) -> Result<Vec<NodeId>, SelectorError> {
    Ok(Selector::parse(document, selector)?.query_all_with_state(document, root, state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_plus_b_cases() {
        assert!(an_plus_b(2, 1, 1));
        assert!(an_plus_b(2, 1, 3));
        assert!(!an_plus_b(2, 1, 2));
        assert!(an_plus_b(0, 3, 3));
        assert!(!an_plus_b(0, 3, 4));
        assert!(an_plus_b(-1, 3, 1));
        assert!(an_plus_b(-1, 3, 3));
        assert!(!an_plus_b(-1, 3, 4));
        assert!(an_plus_b(3, -2, 1));
        assert!(an_plus_b(3, -2, 4));
        assert!(!an_plus_b(3, -2, 2));
        assert!(an_plus_b(i32::MAX, i32::MIN, 1) || !an_plus_b(i32::MAX, i32::MIN, 1));
    }

    #[test]
    fn language_ranges() {
        assert!(lang_matches("en", "en"));
        assert!(lang_matches("en", "en-US"));
        assert!(lang_matches("EN", "en-us"));
        assert!(!lang_matches("en", "eng"));
        assert!(!lang_matches("en-GB", "en"));
        assert!(lang_matches("de-DE", "de-Latn-DE"));
        assert!(lang_matches("*-CH", "de-CH"));
        assert!(lang_matches("*-CH", "fr-Latn-CH"));
        assert!(!lang_matches("de-DE", "de-x-DE"));
        assert!(!lang_matches("", "en"));
        assert!(!lang_matches("en", ""));
    }

    #[test]
    fn insensitive_attribute_names_are_sorted() {
        for pair in HTML_CASE_INSENSITIVE_ATTRIBUTES.windows(2) {
            assert!(pair[0] < pair[1], "{} !< {}", pair[0], pair[1]);
        }
    }
}

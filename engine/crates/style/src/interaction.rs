//! What a user is doing to a page: the element under the pointer, the one
//! being pressed, the one with focus, and the live state of form controls.
//! [`compute_with_state`](crate::compute_with_state) matches the
//! pseudo-classes of user action (`:hover`, `:active`, `:focus`,
//! `:focus-within`, `:focus-visible`) and of form state (`:checked`,
//! `:indeterminate`, `:disabled`, `:enabled`, `:read-only`, `:read-write`,
//! `:valid`, `:invalid`, `:placeholder-shown`) against it.
//!
//! Without an [`InteractionState`] the pseudo-classes of user action never
//! match and the form states come from attributes alone, as in
//! [`compute`](crate::compute).

use std::cell::Cell;

use feather_dom::{Document, NodeId};

/// Live state of form controls, which attributes alone do not tell: a
/// checkbox the user ticked, a text field the user typed into.
///
/// Every method answers for one element; `None` (the default) means "no
/// opinion": the pseudo-class then falls back to what the element's
/// attributes say.
pub trait ElementState {
    /// `:checked`: a ticked checkbox or radio button, a selected `<option>`.
    fn is_checked(&self, _node: NodeId) -> Option<bool> {
        None
    }

    /// `:indeterminate`: a checkbox whose `indeterminate` flag is set.
    fn is_indeterminate(&self, _node: NodeId) -> Option<bool> {
        None
    }

    /// `:disabled` (and its opposite `:enabled`).
    fn is_disabled(&self, _node: NodeId) -> Option<bool> {
        None
    }

    /// `:valid` when `Some(true)`, `:invalid` when `Some(false)`.
    fn is_valid(&self, _node: NodeId) -> Option<bool> {
        None
    }

    /// `:placeholder-shown`: a text field showing its placeholder.
    fn is_placeholder_shown(&self, _node: NodeId) -> Option<bool> {
        None
    }
}

/// The state of a page being used, for
/// [`compute_with_state`](crate::compute_with_state),
/// [`matches_with_state`](crate::matches_with_state) and
/// [`query_selector_with_state`](crate::query_selector_with_state).
///
/// ```
/// use feather_style::{InteractionState, SheetRef, Viewport, Rgba};
///
/// let document = feather_html::parse_document(
///     "<!doctype html><p><a href=x id=a>link</a></p>",
/// );
/// let sheet = feather_css::parse_stylesheet("p:hover a { color: rgb(1, 2, 3) }");
/// let a = feather_style::query_selector(&document, document.root(), "#a")
///     .unwrap()
///     .unwrap();
/// let state = InteractionState { hovered: Some(a), ..InteractionState::default() };
/// let styles = feather_style::compute_with_state(
///     &document,
///     &[SheetRef::new(&sheet)],
///     &Viewport::new(800.0, 600.0),
///     &feather_style::Options::default(),
///     &state,
/// );
/// assert_eq!(styles.get(a).color(), Rgba::rgb(1, 2, 3));
/// ```
#[derive(Clone, Copy, Default)]
pub struct InteractionState<'a> {
    /// The element under the pointer: it and its ancestors match `:hover`.
    pub hovered: Option<NodeId>,
    /// The element being pressed: it and its ancestors match `:active`.
    pub active: Option<NodeId>,
    /// The element with focus: it matches `:focus`, it and its ancestors
    /// `:focus-within`.
    pub focused: Option<NodeId>,
    /// The focus came from the keyboard: the focused element matches
    /// `:focus-visible` (a focused text field always does).
    pub focus_visible: bool,
    /// Live form state; `None` leaves the form pseudo-classes to the
    /// attributes.
    pub elements: Option<&'a dyn ElementState>,
}

impl std::fmt::Debug for InteractionState<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InteractionState")
            .field("hovered", &self.hovered)
            .field("active", &self.active)
            .field("focused", &self.focused)
            .field("focus_visible", &self.focus_visible)
            .field("elements", &self.elements.is_some())
            .finish()
    }
}

/// Which pseudo-classes of user action a set of styles depends on: the
/// ones the cascade had to ask about while it matched selectors. When the
/// pointer moves to another element and `hover` is false, styling the
/// page again gives the same styles, so a viewer need not.
///
/// It is exact for the state the styles were computed with: a selector
/// such as `:focus:hover` that never got to ask about `:hover` (nothing
/// had focus) does not count, and once focus changes the styles are
/// computed again and the answer with them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StateDependencies {
    /// A `:hover` was tested against some element.
    pub hover: bool,
    /// An `:active` was tested.
    pub active: bool,
    /// A `:focus`, `:focus-within` or `:focus-visible` was tested.
    pub focus: bool,
}

pub(crate) const USED_HOVER: u8 = 1;
pub(crate) const USED_ACTIVE: u8 = 2;
pub(crate) const USED_FOCUS: u8 = 4;

impl StateDependencies {
    pub(crate) fn from_bits(bits: u8) -> StateDependencies {
        StateDependencies {
            hover: bits & USED_HOVER != 0,
            active: bits & USED_ACTIVE != 0,
            focus: bits & USED_FOCUS != 0,
        }
    }
}

/// An [`InteractionState`] resolved against one document: the chains of
/// hovered, active and focus-containing elements, worked out once so that
/// matching each element is a binary search with no allocation.
pub(crate) struct Dynamic<'a> {
    hover: Vec<NodeId>,
    active: Vec<NodeId>,
    focus_within: Vec<NodeId>,
    focused: Option<NodeId>,
    pub focus_visible: bool,
    pub elements: Option<&'a dyn ElementState>,
    /// The `USED_*` bits of the pseudo-classes asked about.
    used: Cell<u8>,
}

/// `node` and its ancestors, sorted for binary search. Bounded by the
/// size of the document, so a malformed tree cannot make it loop.
fn chain(doc: &Document, node: Option<NodeId>) -> Vec<NodeId> {
    let mut out = Vec::new();
    let Some(start) = node else {
        return out;
    };
    let limit = doc.node_count().saturating_add(1);
    let mut at = Some(start);
    while let Some(current) = at {
        if out.len() >= limit {
            break;
        }
        out.push(current);
        at = doc.parent(current);
    }
    out.sort_unstable();
    out.dedup();
    out
}

impl<'a> Dynamic<'a> {
    pub(crate) fn new(doc: &Document, state: &InteractionState<'a>) -> Dynamic<'a> {
        Dynamic {
            hover: chain(doc, state.hovered),
            active: chain(doc, state.active),
            focus_within: chain(doc, state.focused),
            focused: state.focused,
            focus_visible: state.focus_visible,
            elements: state.elements,
            used: Cell::new(0),
        }
    }

    fn mark(&self, bit: u8) {
        self.used.set(self.used.get() | bit);
    }

    /// The `USED_*` bits of what was asked so far.
    pub(crate) fn used(&self) -> u8 {
        self.used.get()
    }

    pub(crate) fn is_hovered(&self, node: NodeId) -> bool {
        self.mark(USED_HOVER);
        self.hover.binary_search(&node).is_ok()
    }

    pub(crate) fn is_active(&self, node: NodeId) -> bool {
        self.mark(USED_ACTIVE);
        self.active.binary_search(&node).is_ok()
    }

    pub(crate) fn has_focus_within(&self, node: NodeId) -> bool {
        self.mark(USED_FOCUS);
        self.focus_within.binary_search(&node).is_ok()
    }

    /// The element with focus (`:focus`, `:focus-visible`).
    pub(crate) fn focused(&self) -> Option<NodeId> {
        self.mark(USED_FOCUS);
        self.focused
    }
}

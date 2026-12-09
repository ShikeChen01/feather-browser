//! The pseudo-classes of user action and of live form state, matched
//! against an `InteractionState` (`compute_with_state`,
//! `matches_with_state`, `query_selector_with_state`).

use feather_dom::{Document, NodeId};
use feather_style::{
    ElementState, InteractionState, LengthPercentageAuto, Options, Rgba, SheetRef, Styles,
    Viewport, compute, compute_with_state, matches, matches_with_state, query_selector,
    query_selector_with_state,
};

const RED: Rgba = Rgba::rgb(255, 0, 0);
const GREEN: Rgba = Rgba::rgb(0, 128, 0);
const BLUE: Rgba = Rgba::rgb(0, 0, 255);

fn doc(html: &str) -> Document {
    feather_html::parse_document(&format!("<!doctype html>{html}"))
}

fn node(doc: &Document, selector: &str) -> NodeId {
    query_selector(doc, doc.root(), selector)
        .unwrap()
        .unwrap_or_else(|| panic!("no element matches `{selector}`"))
}

fn styled(doc: &Document, css: &str, state: &InteractionState<'_>) -> Styles {
    let sheet = feather_css::parse_stylesheet(css);
    compute_with_state(
        doc,
        &[SheetRef::new(&sheet)],
        &Viewport::new(800.0, 600.0),
        &Options::default(),
        state,
    )
}

const HOVER_CSS: &str = "div:hover { color: green } a:hover { color: red }
     :active { margin-left: 3px } span:focus { color: blue }
     div:focus-within { margin-right: 4px } :focus-visible { margin-top: 5px }";

#[test]
fn hover_and_active_match_the_element_and_its_ancestors() {
    let d = doc("<div id=outer><p><span id=s tabindex=0>x</span></p></div><a href=x id=a>y</a>");
    let s = node(&d, "#s");
    let state = InteractionState {
        hovered: Some(s),
        active: Some(s),
        ..InteractionState::default()
    };
    let styles = styled(&d, HOVER_CSS, &state);
    assert_eq!(styles.get(node(&d, "#outer")).color(), GREEN);
    assert_ne!(styles.get(node(&d, "#a")).color(), RED);
    assert_eq!(
        styles.get(node(&d, "#outer")).margin.left,
        LengthPercentageAuto::Px(3.0)
    );
    assert_eq!(styles.get(s).margin.left, LengthPercentageAuto::Px(3.0));
    // The link is neither hovered nor pressed.
    assert_eq!(
        styles.get(node(&d, "#a")).margin.left,
        LengthPercentageAuto::Px(0.0)
    );
}

#[test]
fn focus_focus_within_and_focus_visible() {
    let d = doc("<div id=outer><span id=s tabindex=0>x</span></div><input id=t><input id=c type=checkbox>");
    let s = node(&d, "#s");
    let mouse = InteractionState {
        focused: Some(s),
        ..InteractionState::default()
    };
    let styles = styled(&d, HOVER_CSS, &mouse);
    assert_eq!(styles.get(s).color(), BLUE);
    assert_eq!(
        styles.get(node(&d, "#outer")).margin.right,
        LengthPercentageAuto::Px(4.0)
    );
    // Focused by the mouse: not focus-visible.
    assert_eq!(styles.get(s).margin.top, LengthPercentageAuto::Px(0.0));

    let keyboard = InteractionState {
        focus_visible: true,
        ..mouse
    };
    let styles = styled(&d, HOVER_CSS, &keyboard);
    assert_eq!(styles.get(s).margin.top, LengthPercentageAuto::Px(5.0));

    // A text field is focus-visible however it got focus; a checkbox is not.
    let t = node(&d, "#t");
    let c = node(&d, "#c");
    let styles = styled(
        &d,
        HOVER_CSS,
        &InteractionState {
            focused: Some(t),
            ..InteractionState::default()
        },
    );
    assert_eq!(styles.get(t).margin.top, LengthPercentageAuto::Px(5.0));
    let styles = styled(
        &d,
        HOVER_CSS,
        &InteractionState {
            focused: Some(c),
            ..InteractionState::default()
        },
    );
    assert_ne!(styles.get(c).margin.top, LengthPercentageAuto::Px(5.0));
}

#[test]
fn without_state_user_action_never_matches() {
    let d = doc("<div id=outer><span id=s>x</span></div>");
    let sheet = feather_css::parse_stylesheet(HOVER_CSS);
    let plain = compute(&d, &[SheetRef::new(&sheet)], &Viewport::new(800.0, 600.0));
    let defaulted = styled(&d, HOVER_CSS, &InteractionState::default());
    for selector in ["#outer", "#s"] {
        let n = node(&d, selector);
        assert_eq!(plain.get(n).color(), defaulted.get(n).color());
        assert_eq!(plain.get(n).margin.left, defaulted.get(n).margin.left);
        assert_eq!(plain.get(n).margin.top, defaulted.get(n).margin.top);
    }
    assert_ne!(plain.get(node(&d, "#outer")).color(), GREEN);
    // `:not(:hover)` matches when nothing is hovered.
    assert!(matches(&d, node(&d, "#s"), "span:not(:hover)").unwrap());
}

/// Live form state from a table.
struct Live {
    checked: Vec<NodeId>,
    unchecked: Vec<NodeId>,
    indeterminate: Vec<NodeId>,
    disabled: Vec<NodeId>,
    invalid: Vec<NodeId>,
    valid: Vec<NodeId>,
    placeholder_hidden: Vec<NodeId>,
}

impl ElementState for Live {
    fn is_checked(&self, node: NodeId) -> Option<bool> {
        if self.checked.contains(&node) {
            Some(true)
        } else if self.unchecked.contains(&node) {
            Some(false)
        } else {
            None
        }
    }
    fn is_indeterminate(&self, node: NodeId) -> Option<bool> {
        self.indeterminate.contains(&node).then_some(true)
    }
    fn is_disabled(&self, node: NodeId) -> Option<bool> {
        self.disabled.contains(&node).then_some(true)
    }
    fn is_valid(&self, node: NodeId) -> Option<bool> {
        if self.invalid.contains(&node) {
            Some(false)
        } else if self.valid.contains(&node) {
            Some(true)
        } else {
            None
        }
    }
    fn is_placeholder_shown(&self, node: NodeId) -> Option<bool> {
        self.placeholder_hidden.contains(&node).then_some(false)
    }
}

const FORM_CSS: &str = "input { order: 0 }
     :checked { order: 1 } :indeterminate { order: 2 } :disabled { order: 3 }
     :invalid { color: red } :valid { color: green }
     :placeholder-shown { margin-left: 7px } :read-only { margin-right: 1px }";

#[test]
fn element_state_overrides_attributes() {
    let d = doc(
        "<input id=a type=checkbox checked><input id=b type=checkbox>\
         <input id=c type=checkbox><input id=d><input id=e required placeholder=p>\
         <input id=f placeholder=q><progress id=g></progress>",
    );
    let [a, b, c, dd, e, f, g] = ["#a", "#b", "#c", "#d", "#e", "#f", "#g"].map(|s| node(&d, s));
    let live = Live {
        checked: vec![b],
        unchecked: vec![a],
        indeterminate: vec![c],
        disabled: vec![dd],
        invalid: vec![e],
        valid: vec![f],
        placeholder_hidden: vec![f],
    };
    let state = InteractionState {
        elements: Some(&live),
        ..InteractionState::default()
    };
    let styles = styled(&d, FORM_CSS, &state);
    assert_eq!(styles.get(a).flex.order, 0, "unticked by the user");
    assert_eq!(styles.get(b).flex.order, 1, "ticked by the user");
    assert_eq!(styles.get(c).flex.order, 2);
    assert_eq!(styles.get(dd).flex.order, 3);
    assert_eq!(styles.get(dd).margin.right, LengthPercentageAuto::Px(1.0));
    assert_eq!(styles.get(e).color(), RED);
    assert_eq!(styles.get(f).color(), GREEN);
    assert_eq!(styles.get(e).margin.left, LengthPercentageAuto::Px(7.0));
    assert_eq!(styles.get(f).margin.left, LengthPercentageAuto::Px(0.0));
    // A progress bar without a value is indeterminate by its attributes.
    assert_eq!(styles.get(g).flex.order, 2);
    assert!(matches(&d, g, ":indeterminate").unwrap());

    // Without the live state the attributes decide, and validity is unknown.
    let sheet = feather_css::parse_stylesheet(FORM_CSS);
    let plain = compute(&d, &[SheetRef::new(&sheet)], &Viewport::new(800.0, 600.0));
    assert_eq!(plain.get(a).flex.order, 1);
    assert_eq!(plain.get(b).flex.order, 0);
    assert_ne!(plain.get(e).color(), RED);
    assert_ne!(plain.get(f).color(), GREEN);
    assert_eq!(plain.get(f).margin.left, LengthPercentageAuto::Px(7.0));
}

#[test]
fn matches_and_query_selector_with_state() {
    let d = doc("<ul><li id=one>1</li><li id=two>2</li></ul>");
    let two = node(&d, "#two");
    let state = InteractionState {
        hovered: Some(two),
        focused: Some(two),
        ..InteractionState::default()
    };
    assert!(matches_with_state(&d, two, "li:hover", &state).unwrap());
    assert!(matches_with_state(&d, two, "ul:hover > li:focus", &state).unwrap());
    assert!(!matches_with_state(&d, node(&d, "#one"), "li:hover", &state).unwrap());
    assert!(!matches(&d, two, "li:hover").unwrap());
    assert_eq!(
        query_selector_with_state(&d, d.root(), "li:hover", &state).unwrap(),
        Some(two)
    );
    assert_eq!(
        query_selector_with_state(&d, d.root(), "ul:focus-within", &state).unwrap(),
        query_selector(&d, d.root(), "ul").unwrap()
    );
    assert_eq!(query_selector(&d, d.root(), "li:hover").unwrap(), None);
}

#[test]
fn foreign_and_stale_nodes_match_nothing() {
    let small = doc("<p>x</p>");
    let big = doc(&"<div>".repeat(300));
    let far = node(&big, "div div div div div div div div div div div div div div div");
    let state = InteractionState {
        hovered: Some(far),
        active: Some(far),
        focused: Some(far),
        focus_visible: true,
        elements: None,
    };
    let styles = styled(&small, HOVER_CSS, &state);
    let p = node(&small, "p");
    assert_eq!(styles.get(p).margin.left, LengthPercentageAuto::Px(0.0));
    assert_eq!(styles.get(p).margin.top, LengthPercentageAuto::Px(16.0));
}

#[test]
fn styles_report_which_user_actions_they_depend_on() {
    let d = doc("<p id=p>text</p><a href=x id=a>link</a>");
    let p = node(&d, "#p");
    let a = node(&d, "#a");
    let state = InteractionState {
        hovered: Some(p),
        ..InteractionState::default()
    };
    // No `:hover` or `:active` anywhere: moving the pointer changes nothing.
    let plain = styled(&d, "p { color: green }", &state);
    let deps = plain.state_dependencies();
    assert!(!deps.hover && !deps.active);
    // The user-agent sheet's `:focus-visible` is asked about.
    assert!(deps.focus);
    let hover = styled(&d, "a:hover { color: red }", &state).state_dependencies();
    assert!(hover.hover && !hover.active);
    // `:active:hover` with nothing pressed never gets to ask about `:hover`.
    let both = styled(&d, "a:active:hover { color: red }", &state).state_dependencies();
    assert!(both.active);
    // Computed without any state, nothing is asked.
    let sheet = feather_css::parse_stylesheet("a:hover { color: red }");
    let none = compute(&d, &[SheetRef::new(&sheet)], &Viewport::new(800.0, 600.0));
    assert_eq!(none.state_dependencies(), Default::default());

    // `same_as`: the same styles again, and different ones once the link
    // is hovered.
    let css = "a:hover { color: red }";
    let first = styled(&d, css, &state);
    let again = styled(&d, css, &InteractionState::default());
    assert!(first.same_as(&again));
    let hovered = styled(
        &d,
        css,
        &InteractionState {
            hovered: Some(a),
            ..InteractionState::default()
        },
    );
    assert!(!first.same_as(&hovered));
    assert_eq!(hovered.get(a).color(), RED);
}

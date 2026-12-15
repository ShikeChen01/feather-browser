//! A page somebody is using: the element under the pointer and the one
//! being pressed, focus (by click and by Tab), typing into text fields and
//! textareas, ticking checkboxes and radio buttons, choosing options, and
//! submitting forms.
//!
//! The window loop (`window.rs`) and the DevTools backend (`cdp.rs`) feed
//! the same calls here: [`Interaction::pointer_move`],
//! [`Interaction::pointer_down`], [`Interaction::pointer_up`],
//! [`Interaction::key_down`] and [`Interaction::text`]. Each says what
//! changed ([`Changes`]) and what the page asked for ([`Action`]: follow a
//! link, submit a form); [`refresh`] then styles, lays out and paints the
//! page again only when that can change what it shows.
//!
//! A page nobody touches costs nothing here: [`FormState`] keeps its maps
//! empty (no allocation) until a control is used.

use feather_dom::{Document, NodeId, NodeKind, atom};
use feather_forms::{
    ButtonType, FormError, FormMethod, FormState, FormSubmission, InputType, build_submission,
    check_validity, form_controls, form_owner, is_disabled, is_select_multiple, is_submit_button,
    labeled_control, select_display_size, select_options, will_validate,
};
use feather_runtime::{InputOutcome, KeyInput, KeyModifiers, PointerInput};
use feather_style::{ElementState, InteractionState};
use feather_url::Url;

use crate::{Page, link_href_of};

/// Virtual-key codes (Windows `VK_*`), as the window and DevTools send them.
pub mod key {
    pub const BACKSPACE: u32 = 0x08;
    pub const TAB: u32 = 0x09;
    pub const ENTER: u32 = 0x0D;
    pub const ESCAPE: u32 = 0x1B;
    pub const SPACE: u32 = 0x20;
    pub const PAGE_UP: u32 = 0x21;
    pub const PAGE_DOWN: u32 = 0x22;
    pub const END: u32 = 0x23;
    pub const HOME: u32 = 0x24;
    pub const LEFT: u32 = 0x25;
    pub const UP: u32 = 0x26;
    pub const RIGHT: u32 = 0x27;
    pub const DOWN: u32 = 0x28;
    pub const DELETE: u32 = 0x2E;
    pub const A: u32 = 0x41;
}

/// CSS pixels moved by an arrow key scroll.
pub(crate) const ARROW_SCROLL_STEP: f32 = 40.0;

/// Computes the new clamped viewport scroll position for an unhandled
/// scrolling key (`ArrowUp`/`Down`/`Left`/`Right`, `PageUp`/`PageDown`,
/// `Space`/`Shift+Space`, `Home`, `End`), or `None` if the key does not scroll.
pub(crate) fn scroll_key_target(
    vk: u32,
    key_name: Option<&str>,
    modifiers: Modifiers,
    scroll: (f32, f32),
    viewport: (f32, f32),
    page_size: (f32, f32),
) -> Option<(f32, f32)> {
    if modifiers.ctrl || modifiers.alt || modifiers.meta {
        return None;
    }
    let effective_vk = if vk != 0 {
        vk
    } else {
        match key_name? {
            "ArrowUp" => key::UP,
            "ArrowDown" => key::DOWN,
            "ArrowLeft" => key::LEFT,
            "ArrowRight" => key::RIGHT,
            "PageUp" => key::PAGE_UP,
            "PageDown" => key::PAGE_DOWN,
            "Home" => key::HOME,
            "End" => key::END,
            " " => key::SPACE,
            _ => return None,
        }
    };
    if modifiers.shift && effective_vk != key::SPACE {
        return None;
    }
    let max_x = (page_size.0 - viewport.0).max(0.0);
    let max_y = (page_size.1 - viewport.1).max(0.0);
    let page_step = (viewport.1 * 0.875).max(ARROW_SCROLL_STEP);
    let (next_x, next_y) = match effective_vk {
        key::UP => (scroll.0, scroll.1 - ARROW_SCROLL_STEP),
        key::DOWN => (scroll.0, scroll.1 + ARROW_SCROLL_STEP),
        key::LEFT => (scroll.0 - ARROW_SCROLL_STEP, scroll.1),
        key::RIGHT => (scroll.0 + ARROW_SCROLL_STEP, scroll.1),
        key::PAGE_UP => (scroll.0, scroll.1 - page_step),
        key::PAGE_DOWN => (scroll.0, scroll.1 + page_step),
        key::SPACE if modifiers.shift => (scroll.0, scroll.1 - page_step),
        key::SPACE => (scroll.0, scroll.1 + page_step),
        key::HOME => (scroll.0, 0.0),
        key::END => (scroll.0, max_y),
        _ => return None,
    };
    Some((next_x.clamp(0.0, max_x), next_y.clamp(0.0, max_y)))
}

fn percent_decode_fragment(input: &str) -> String {
    let hex = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    };
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Computes the viewport scroll position `(x, y)` for a URL fragment (`#id`,
/// `<a name="...">`, or `#top`/`#`) against `layout`, or `None` if no target
/// element exists.
pub(crate) fn fragment_scroll_target(
    document: &Document,
    layout: &feather_layout::Page,
    hash: &str,
) -> Option<(f32, f32)> {
    let raw = hash.strip_prefix('#').unwrap_or(hash);
    if raw.is_empty() || raw.eq_ignore_ascii_case("top") {
        return Some((0.0, 0.0));
    }
    let find = |needle: &str| -> Option<NodeId> {
        if needle.is_empty() {
            return None;
        }
        let mut by_name = None;
        for node in crate::elements(document) {
            if document.attribute(node, atom::ID) == Some(needle) {
                return Some(node);
            }
            if by_name.is_none()
                && document.is_html_element(node, atom::A)
                && document.attribute(node, atom::NAME) == Some(needle)
            {
                by_name = Some(node);
            }
        }
        by_name
    };
    let decoded = percent_decode_fragment(raw);
    let target = find(raw).or_else(|| if decoded != raw { find(&decoded) } else { None })?;
    let rect = layout.border_box(target)?;
    Some((rect.x.max(0.0), rect.y.max(0.0)))
}

/// Modifier keys held with a key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub meta: bool,
}

impl Modifiers {
    fn keys(self) -> KeyModifiers {
        KeyModifiers {
            shift: self.shift,
            ctrl: self.ctrl,
            alt: self.alt,
            meta: self.meta,
        }
    }
}

/// Which way a pointer went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerKind {
    Move,
    Down,
    Up,
}

/// A pointer input: what it is over, where, and which button.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pointer {
    pub hit: Hit,
    /// The viewport point, CSS pixels.
    pub x: f32,
    pub y: f32,
    /// The button that went down or up: 0 main, 1 middle, 2 secondary,
    /// 3 back, 4 forward.
    pub button: u16,
    pub modifiers: Modifiers,
}

/// A key going down or up.
#[derive(Clone, Debug, Default)]
pub struct Key {
    /// The Windows virtual-key code.
    pub vk: u32,
    /// The DOM `key` and `code` values, when the source knows them;
    /// otherwise they come from `vk`.
    pub key: Option<String>,
    pub code: Option<String>,
    /// 0 standard, 1 left, 2 right, 3 numpad (0: from `vk`).
    pub location: u32,
    pub repeat: bool,
    pub modifiers: Modifiers,
}

/// What the user is doing to one page.
#[derive(Clone, Debug, Default)]
pub struct Interaction {
    /// What was typed, ticked and chosen, and which element has focus.
    pub forms: FormState,
    /// The element under the pointer (`:hover`).
    pub hovered: Option<NodeId>,
    /// The element being pressed (`:active`).
    pub active: Option<NodeId>,
    /// Focus came from the keyboard (`:focus-visible`).
    pub focus_visible: bool,
    /// The element the pointer went down on, for a click.
    pressed: Option<NodeId>,
}

/// What an input changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    pub hover: bool,
    pub active: bool,
    pub focus: bool,
    /// Form state: text, checkedness, selected options.
    pub forms: bool,
}

impl Changes {
    pub fn any(&self) -> bool {
        self.hover || self.active || self.focus || self.forms
    }

    fn add(&mut self, other: Changes) {
        self.hover |= other.hover;
        self.active |= other.active;
        self.focus |= other.focus;
        self.forms |= other.forms;
    }
}

/// What the page asked for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Action {
    #[default]
    None,
    /// Follow a link.
    Navigate(Url),
    /// Submit a form.
    Submit(FormSubmission),
}

/// What one input did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    pub changes: Changes,
    pub action: Action,
}

/// Where the pointer is: the node hit, and for a list box the row.
#[derive(Clone, Copy, Debug, Default)]
pub struct Hit {
    pub node: Option<NodeId>,
    /// The fraction of the way down the hit element's border box (0 to 1),
    /// which picks the row of a list box.
    pub fraction_y: Option<f32>,
}

/// What is under viewport point `(x, y)` (CSS pixels) of `layout` drawn
/// at `scroll` with `container_scrolls`.
pub fn hit_at(
    document: &Document,
    layout: &feather_layout::Page,
    x: f32,
    y: f32,
    scroll: (f32, f32),
    container_scrolls: &[(NodeId, (f32, f32))],
) -> Hit {
    let node = layout.hit_test_with_scrolls(x, y, scroll, container_scrolls);
    let fraction_y = element_of(document, node)
        .and_then(|element| layout.border_box(element))
        .filter(|rect| rect.height > 0.0)
        .map(|rect| ((y + scroll.1 - rect.y) / rect.height).clamp(0.0, 1.0));
    Hit { node, fraction_y }
}

/// The element a node is or is in (text is in its parent).
fn element_of(doc: &Document, node: Option<NodeId>) -> Option<NodeId> {
    let mut at = node?;
    let mut guard = doc.node_count().saturating_add(1);
    while doc.kind(at) != NodeKind::Element {
        guard = guard.checked_sub(1)?;
        at = doc.parent(at)?;
    }
    Some(at)
}

/// `node` and its ancestors, nearest first, bounded by the document size.
fn ancestors(doc: &Document, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    let limit = doc.node_count().saturating_add(1);
    std::iter::successors(Some(node), move |&at| doc.parent(at)).take(limit)
}

fn is_text_control(doc: &Document, node: NodeId) -> bool {
    doc.is_html_element(node, atom::TEXTAREA)
        || (doc.is_html_element(node, atom::INPUT)
            && InputType::from_element(doc, node).is_text_editable())
}

/// The nearest element a click on `node` acts on: a link, a label or a
/// form control.
fn click_target(doc: &Document, node: NodeId) -> Option<NodeId> {
    ancestors(doc, node).find(|&at| {
        doc.is_html_element(at, atom::INPUT)
            || doc.is_html_element(at, atom::BUTTON)
            || doc.is_html_element(at, atom::SELECT)
            || doc.is_html_element(at, atom::TEXTAREA)
            || doc.is_html_element(at, atom::LABEL)
            || ((doc.is_html_element(at, atom::A) || doc.is_html_element(at, atom::AREA))
                && doc.has_attribute(at, atom::HREF))
    })
}

/// Whether a page at `from` may go to `target`: web addresses, `data:`,
/// and files only from a page that is itself a file.
pub fn may_navigate(from: &Url, target: &Url) -> bool {
    matches!(target.scheme(), "http" | "https" | "data" | "file")
        && (target.scheme() != "file" || from.scheme() == "file")
}

impl Interaction {
    /// A page nobody has touched yet.
    pub fn new() -> Interaction {
        Interaction::default()
    }

    /// The element with focus.
    pub fn focused(&self) -> Option<NodeId> {
        self.forms.focused()
    }

    /// The state for [`feather_style::compute_with_state`].
    pub fn style_state<'a>(&self, elements: &'a FormElements<'a>) -> InteractionState<'a> {
        InteractionState {
            hovered: self.hovered,
            active: self.active,
            focused: self.forms.focused(),
            focus_visible: self.focus_visible,
            elements: Some(elements),
        }
    }

    /// The state for a page as it was loaded: what its scripts put in its
    /// forms shows.
    pub fn for_page(page: &Page) -> Interaction {
        let mut interaction = Interaction::new();
        interaction.sync(page);
        interaction
    }

    /// Takes the form state (values, checkedness, selections, focus) from
    /// the page's scripts, for a scripted page: there script and the user
    /// share one state, kept by the runtime.
    pub fn sync(&mut self, page: &Page) {
        if let Some(script) = page.script.as_ref() {
            self.forms.clone_from(script.forms());
        }
    }

    /// A pointer input to `page`. A page with scripts gets its DOM events
    /// (Pointer Events and UI Events, in their order) and their default
    /// actions; a page without gets the default actions of the main
    /// button.
    pub fn pointer(&mut self, page: &mut Page, kind: PointerKind, pointer: &Pointer) -> Outcome {
        if page.script.is_none() {
            return match (kind, pointer.button) {
                (PointerKind::Down, 0) => self.pointer_down(&page.document, pointer.hit),
                (PointerKind::Up, 0) => self.pointer_up(page, pointer.hit),
                _ => self.pointer_move(&page.document, pointer.hit),
            };
        }
        // :hover and :active, as without scripts.
        let mut outcome = Outcome::default();
        let element = element_of(&page.document, pointer.hit.node);
        if element != self.hovered {
            self.hovered = element;
            outcome.changes.hover = true;
        }
        match (kind, pointer.button) {
            (PointerKind::Down, 0) => {
                self.pressed = element;
                if self.active != element {
                    self.active = element;
                    outcome.changes.active = true;
                }
                self.focus_visible = false;
            }
            (PointerKind::Up, 0) => {
                self.pressed = None;
                if self.active.take().is_some() {
                    outcome.changes.active = true;
                }
            }
            _ => {}
        }
        let input = PointerInput {
            target: pointer.hit.node,
            client_x: f64::from(pointer.x),
            client_y: f64::from(pointer.y),
            screen_x: f64::from(pointer.x),
            screen_y: f64::from(pointer.y),
            offset: None,
            button: pointer.button,
            modifiers: pointer.modifiers.keys(),
            row_fraction: pointer.hit.fraction_y,
        };
        self.scripted(page, &mut outcome, |script, doc| match kind {
            PointerKind::Move => script.pointer_move(doc, &input),
            PointerKind::Down => script.pointer_down(doc, &input),
            PointerKind::Up => script.pointer_up(doc, &input),
        });
        outcome
    }

    /// The wheel turned by `delta` CSS pixels over `pointer`. Returns
    /// whether the page canceled it (then it does not scroll).
    pub fn wheel(&mut self, page: &mut Page, pointer: &Pointer, delta: (f32, f32)) -> (Outcome, bool) {
        let mut outcome = Outcome::default();
        if page.script.is_none() {
            return (outcome, false);
        }
        let input = PointerInput {
            target: pointer.hit.node,
            client_x: f64::from(pointer.x),
            client_y: f64::from(pointer.y),
            screen_x: f64::from(pointer.x),
            screen_y: f64::from(pointer.y),
            modifiers: pointer.modifiers.keys(),
            ..PointerInput::default()
        };
        let delta = (f64::from(delta.0), f64::from(delta.1));
        let result = self.scripted(page, &mut outcome, |script, doc| script.wheel(doc, &input, delta));
        (outcome, result.prevented)
    }

    /// The page (`element` `None`) or a scroll container was scrolled to
    /// `scroll` (CSS pixels): a scripted page gets `scroll`.
    pub fn scrolled(&mut self, page: &mut Page, element: Option<NodeId>, scroll: (f32, f32)) {
        if let Some(script) = page.script.as_mut() {
            script.scrolled(element, (f64::from(scroll.0), f64::from(scroll.1)));
        }
    }

    /// A key went down. A page with scripts gets `keydown` and the key's
    /// default action unless canceled. `handled` says whether the page
    /// used the key (otherwise it may scroll the page).
    pub fn key(&mut self, page: &mut Page, key: &Key) -> (Outcome, bool) {
        if page.script.is_none() {
            return self.key_down(page, key.vk, key.modifiers);
        }
        let mut outcome = Outcome::default();
        let input = key_input(key);
        let before = self.forms.focused();
        let result = self.scripted(page, &mut outcome, |script, doc| script.key_down(doc, &input));
        if key.vk == key::TAB && result.handled {
            outcome.changes.focus |= self.forms.focused() != before || !self.focus_visible;
            self.focus_visible = true;
        }
        (outcome, result.handled || result.prevented)
    }

    /// A key came up: a scripted page gets `keyup`.
    pub fn key_up(&mut self, page: &mut Page, key: &Key) -> Outcome {
        let mut outcome = Outcome::default();
        if page.script.is_some() {
            let input = key_input(key);
            self.scripted(page, &mut outcome, |script, doc| script.key_up(doc, &input));
        }
        outcome
    }

    /// Text typed. A scripted page gets `keypress`, `beforeinput` and
    /// `input` around the insertion.
    pub fn typed(&mut self, page: &mut Page, text: &str, modifiers: Modifiers) -> Outcome {
        if page.script.is_none() {
            return self.text(&page.document, text);
        }
        let mut outcome = Outcome::default();
        self.scripted(page, &mut outcome, |script, doc| {
            script.text_input(doc, text, modifiers.keys())
        });
        outcome
    }

    /// Runs `f` against the page's scripts, then takes their form state
    /// and what they asked for (a link followed, a form sent).
    fn scripted(
        &mut self,
        page: &mut Page,
        outcome: &mut Outcome,
        f: impl FnOnce(&mut crate::PageScript, &mut Document) -> InputOutcome,
    ) -> InputOutcome {
        let Some(script) = page.script.as_mut() else {
            return InputOutcome::default();
        };
        let before = self.forms.focused();
        let epochs = script.epochs(&page.document);
        let result = f(script, &mut page.document);
        if script.epochs(&page.document) != epochs {
            outcome.changes.forms = true;
        }
        let navigation = script.take_navigation_request();
        let submission = script.take_submission();
        self.sync(page);
        if self.forms.focused() != before {
            outcome.changes.focus = true;
        }
        if let Some(submission) = submission {
            if may_navigate(&page.url, &submission.url) {
                outcome.action = Action::Submit(submission);
            }
        } else if let Some(address) = navigation
            && let Ok(url) = page.base.join(&address)
            && may_navigate(&page.url, &url)
        {
            outcome.action = Action::Navigate(url);
        }
        result
    }

    /// The pointer moved over `hit`.
    pub fn pointer_move(&mut self, doc: &Document, hit: Hit) -> Outcome {
        let element = element_of(doc, hit.node);
        let mut outcome = Outcome::default();
        if element != self.hovered {
            self.hovered = element;
            outcome.changes.hover = true;
        }
        outcome
    }

    /// The main button went down over `hit`: the element is pressed and
    /// takes focus (or focus goes, on something that cannot have it).
    pub fn pointer_down(&mut self, doc: &Document, hit: Hit) -> Outcome {
        let mut outcome = self.pointer_move(doc, hit);
        let element = element_of(doc, hit.node);
        self.pressed = element;
        if self.active != element {
            self.active = element;
            outcome.changes.active = true;
        }
        let before = self.forms.focused();
        let target = element
            .and_then(|element| ancestors(doc, element).find(|&at| self.forms.focus(doc, at)));
        if target.is_none() {
            self.forms.blur();
        }
        self.focus_visible = false;
        if self.forms.focused() != before {
            outcome.changes.focus = true;
        }
        outcome
    }

    /// The main button came up over `hit`. Released over the element it
    /// went down on, that is a click: links are followed, checkboxes and
    /// radio buttons ticked, options chosen, forms submitted or reset.
    pub fn pointer_up(&mut self, page: &Page, hit: Hit) -> Outcome {
        let doc = &page.document;
        let mut outcome = self.pointer_move(doc, hit);
        if self.active.take().is_some() {
            outcome.changes.active = true;
        }
        let pressed = self.pressed.take();
        let element = element_of(doc, hit.node);
        let (Some(pressed), Some(element)) = (pressed, element) else {
            return outcome;
        };
        // A click needs both ends on the same element, or one inside the
        // other (a press on a label's text, released on the label).
        let same = ancestors(doc, element).any(|at| at == pressed)
            || ancestors(doc, pressed).any(|at| at == element);
        if !same {
            return outcome;
        }
        let clicked = self.click(page, element, hit);
        outcome.changes.add(clicked.changes);
        outcome.action = clicked.action;
        outcome
    }

    /// A click on `element` (or on what it is in).
    fn click(&mut self, page: &Page, element: NodeId, hit: Hit) -> Outcome {
        let doc = &page.document;
        let mut outcome = Outcome::default();
        let Some(target) = click_target(doc, element) else {
            return outcome;
        };
        if doc.is_html_element(target, atom::A) || doc.is_html_element(target, atom::AREA) {
            if let Some(href) = link_href_of(doc, target)
                && let Ok(url) = page.base.join(href)
                && may_navigate(&page.url, &url)
            {
                outcome.action = Action::Navigate(url);
            }
            return outcome;
        }
        if doc.is_html_element(target, atom::SELECT) {
            outcome.changes.forms = self.choose(doc, target, hit.fraction_y);
            return outcome;
        }
        let control = if doc.is_html_element(target, atom::LABEL) {
            match labeled_control(doc, target) {
                Some(control) => control,
                None => return outcome,
            }
        } else {
            target
        };
        if is_disabled(doc, control) {
            return outcome;
        }
        let before = self.forms.focused();
        if doc.is_html_element(control, atom::INPUT) {
            match InputType::from_element(doc, control) {
                InputType::Checkbox | InputType::Radio | InputType::Reset => {
                    self.forms.activate_control(doc, control);
                    outcome.changes.forms = true;
                }
                InputType::Submit | InputType::Image => {
                    self.forms.activate_control(doc, control);
                    outcome.action = self.submit(page, control, Some(control));
                }
                ty if ty.is_text_editable() => {
                    self.forms.focus(doc, control);
                }
                _ => {
                    self.forms.activate_control(doc, control);
                }
            }
        } else if doc.is_html_element(control, atom::BUTTON) {
            self.forms.activate_control(doc, control);
            match ButtonType::from_element(doc, control) {
                ButtonType::Reset => outcome.changes.forms = true,
                ButtonType::Submit => outcome.action = self.submit(page, control, Some(control)),
                _ => {}
            }
        } else if doc.is_html_element(control, atom::SELECT)
            || doc.is_html_element(control, atom::TEXTAREA)
        {
            self.forms.focus(doc, control);
        }
        if self.forms.focused() != before {
            outcome.changes.focus = true;
        }
        outcome
    }

    /// Chooses an option of `select`: the row clicked in a list box, the
    /// next option of a drop-down (it has no menu to open).
    fn choose(&mut self, doc: &Document, select: NodeId, fraction_y: Option<f32>) -> bool {
        if is_disabled(doc, select) {
            return false;
        }
        self.forms.focus(doc, select);
        let options = select_options(doc, select);
        if options.is_empty() {
            return false;
        }
        let multiple = is_select_multiple(doc, select);
        let size = select_display_size(doc, select).max(1);
        if multiple || size > 1 {
            let Some(fraction) = fraction_y.filter(|f| f.is_finite()) else {
                return false;
            };
            let row = ((fraction.clamp(0.0, 0.9999) * size as f32) as usize).min(size - 1);
            // The rows shown are the first `size` options.
            let Some(&option) = options.get(row) else {
                return false;
            };
            return if multiple {
                self.forms.toggle_option(doc, select, option)
            } else {
                self.forms.select_option(doc, select, option)
            };
        }
        self.step_option(doc, select, 1)
    }

    /// Moves the selection of a one-choice `select` by `delta` options,
    /// skipping disabled ones and wrapping around.
    fn step_option(&mut self, doc: &Document, select: NodeId, delta: i64) -> bool {
        let options = select_options(doc, select);
        let count = options.len();
        if count == 0 {
            return false;
        }
        let current = self
            .forms
            .selected_option_indices(doc, select)
            .first()
            .copied();
        let start = current.unwrap_or(if delta > 0 { count - 1 } else { 0 });
        for step in 1..=count {
            let offset = (delta.signum() * step as i64).rem_euclid(count as i64) as usize;
            let index = (start + offset) % count;
            let option = options[index];
            if feather_forms::is_option_disabled(doc, option) {
                continue;
            }
            if Some(index) == current {
                return false;
            }
            return self.forms.select_option(doc, select, option);
        }
        false
    }

    /// Submits the form `control` belongs to, with `submitter`. An invalid
    /// form is not sent: its first invalid control takes focus.
    fn submit(&mut self, page: &Page, control: NodeId, submitter: Option<NodeId>) -> Action {
        let doc = &page.document;
        let Some(form) = form_owner(doc, control) else {
            return Action::None;
        };
        match build_submission(doc, &self.forms, form, submitter, &page.base) {
            Ok(submission) if may_navigate(&page.url, &submission.url) => {
                Action::Submit(submission)
            }
            Ok(_) => Action::None,
            Err(FormError::Invalid(invalid)) => {
                if let Some(&(first, _)) = invalid.first() {
                    self.forms.focus(doc, first);
                    self.focus_visible = true;
                }
                Action::None
            }
            Err(_) => Action::None,
        }
    }

    /// Enter in a text field: the form's first submit button is clicked,
    /// or the form is sent without one (HTML 4.10.21.2 implicit submission).
    fn implicit_submission(&mut self, page: &Page, field: NodeId) -> Action {
        let doc = &page.document;
        let Some(form) = form_owner(doc, field) else {
            return Action::None;
        };
        let default_button = form_controls(doc, form)
            .into_iter()
            .find(|&control| is_submit_button(doc, control));
        match default_button {
            Some(button) if is_disabled(doc, button) => Action::None,
            Some(button) => self.submit(page, button, Some(button)),
            None => self.submit(page, field, None),
        }
    }

    /// A key went down: `vk` is the Windows virtual-key code. Text comes
    /// separately, through [`Interaction::text`]. `handled` in the result
    /// says whether the key was used (otherwise it may scroll the page).
    pub fn key_down(&mut self, page: &Page, vk: u32, mods: Modifiers) -> (Outcome, bool) {
        let doc = &page.document;
        let mut outcome = Outcome::default();
        if vk == key::TAB && !mods.ctrl && !mods.alt {
            let before = self.forms.focused();
            if mods.shift {
                self.forms.prev_focusable(doc);
            } else {
                self.forms.next_focusable(doc);
            }
            // Even the same element again now shows `:focus-visible`.
            outcome.changes.focus = self.forms.focused() != before || !self.focus_visible;
            self.focus_visible = true;
            return (outcome, true);
        }
        let Some(focused) = self.forms.focused() else {
            return (outcome, false);
        };
        if vk == key::ESCAPE {
            self.forms.blur();
            outcome.changes.focus = true;
            return (outcome, true);
        }
        if is_text_control(doc, focused) {
            let multiline = doc.is_html_element(focused, atom::TEXTAREA);
            let forms = &mut self.forms;
            let mut handled = true;
            match vk {
                key::BACKSPACE => outcome.changes.forms = forms.backspace(doc, focused),
                key::DELETE => outcome.changes.forms = forms.delete_forward(doc, focused),
                key::LEFT => {
                    forms.move_left(doc, focused, mods.shift);
                    outcome.changes.forms = true;
                }
                key::RIGHT => {
                    forms.move_right(doc, focused, mods.shift);
                    outcome.changes.forms = true;
                }
                key::HOME => {
                    forms.move_home(doc, focused, mods.shift);
                    outcome.changes.forms = true;
                }
                key::END => {
                    forms.move_end(doc, focused, mods.shift);
                    outcome.changes.forms = true;
                }
                key::A if mods.ctrl => {
                    forms.select_all(doc, focused);
                    outcome.changes.forms = true;
                }
                key::ENTER if multiline => {
                    outcome.changes.forms = forms.insert_str(doc, focused, "\n");
                }
                key::ENTER => outcome.action = self.implicit_submission(page, focused),
                // Typing a space comes as text.
                key::SPACE => {}
                key::UP | key::DOWN if multiline => {}
                _ => handled = false,
            }
            return (outcome, handled);
        }
        if doc.is_html_element(focused, atom::SELECT) {
            let single = !is_select_multiple(doc, focused);
            return match vk {
                key::UP | key::LEFT if single => {
                    outcome.changes.forms = self.step_option(doc, focused, -1);
                    (outcome, true)
                }
                key::DOWN | key::RIGHT if single => {
                    outcome.changes.forms = self.step_option(doc, focused, 1);
                    (outcome, true)
                }
                _ => (outcome, false),
            };
        }
        if doc.is_html_element(focused, atom::INPUT)
            && InputType::from_element(doc, focused) == InputType::Range
        {
            let step = match vk {
                key::LEFT | key::DOWN => -1,
                key::RIGHT | key::UP => 1,
                _ => 0,
            };
            if step != 0 {
                let result = if step > 0 {
                    self.forms.step_up(doc, focused, 1)
                } else {
                    self.forms.step_down(doc, focused, 1)
                };
                outcome.changes.forms = result.is_ok();
                return (outcome, true);
            }
        }
        // Space and Enter press buttons, checkboxes and radio buttons;
        // Enter follows a link.
        let presses = match vk {
            key::SPACE => {
                doc.is_html_element(focused, atom::BUTTON)
                    || doc.is_html_element(focused, atom::INPUT)
            }
            key::ENTER => {
                doc.is_html_element(focused, atom::BUTTON)
                    || doc.is_html_element(focused, atom::A)
                    || doc.is_html_element(focused, atom::AREA)
                    || (doc.is_html_element(focused, atom::INPUT)
                        && matches!(
                            InputType::from_element(doc, focused),
                            InputType::Submit
                                | InputType::Image
                                | InputType::Reset
                                | InputType::Button
                        ))
            }
            _ => false,
        };
        if presses {
            let clicked = self.click(page, focused, Hit::default());
            outcome.changes.add(clicked.changes);
            outcome.action = clicked.action;
            return (outcome, true);
        }
        (outcome, false)
    }

    /// Text typed: goes into the focused text field or textarea. Control
    /// characters are left to [`Interaction::key_down`].
    pub fn text(&mut self, doc: &Document, text: &str) -> Outcome {
        let mut outcome = Outcome::default();
        let Some(focused) = self.forms.focused() else {
            return outcome;
        };
        if !is_text_control(doc, focused) {
            return outcome;
        }
        let printable: String = text.chars().filter(|ch| !ch.is_control()).collect();
        if !printable.is_empty() {
            outcome.changes.forms = self.forms.insert_str(doc, focused, &printable);
        }
        outcome
    }
}

/// The DOM `key` of a virtual-key code (letters by Shift), its physical
/// `code` and its location.
pub fn key_names(vk: u32, shift: bool) -> (String, String, u32) {
    let (key, code, location): (&str, &str, u32) = match vk {
        0x08 => ("Backspace", "Backspace", 0),
        0x09 => ("Tab", "Tab", 0),
        0x0D => ("Enter", "Enter", 0),
        0x10 => ("Shift", "ShiftLeft", 1),
        0x11 => ("Control", "ControlLeft", 1),
        0x12 => ("Alt", "AltLeft", 1),
        0x13 => ("Pause", "Pause", 0),
        0x14 => ("CapsLock", "CapsLock", 0),
        0x1B => ("Escape", "Escape", 0),
        0x20 => (" ", "Space", 0),
        0x21 => ("PageUp", "PageUp", 0),
        0x22 => ("PageDown", "PageDown", 0),
        0x23 => ("End", "End", 0),
        0x24 => ("Home", "Home", 0),
        0x25 => ("ArrowLeft", "ArrowLeft", 0),
        0x26 => ("ArrowUp", "ArrowUp", 0),
        0x27 => ("ArrowRight", "ArrowRight", 0),
        0x28 => ("ArrowDown", "ArrowDown", 0),
        0x2D => ("Insert", "Insert", 0),
        0x2E => ("Delete", "Delete", 0),
        0x30..=0x39 => {
            let digit = char::from_u32(vk).unwrap_or('0');
            return (digit.to_string(), format!("Digit{digit}"), 0);
        }
        0x41..=0x5A => {
            let upper = char::from_u32(vk).unwrap_or('A');
            let key = if shift { upper } else { upper.to_ascii_lowercase() };
            return (key.to_string(), format!("Key{upper}"), 0);
        }
        0x5B => ("Meta", "MetaLeft", 1),
        0x5C => ("Meta", "MetaRight", 2),
        0x60..=0x69 => {
            let digit = vk - 0x60;
            return (digit.to_string(), format!("Numpad{digit}"), 3);
        }
        0x70..=0x7B => {
            let n = vk - 0x6F;
            return (format!("F{n}"), format!("F{n}"), 0);
        }
        0xBA => (";", "Semicolon", 0),
        0xBB => ("=", "Equal", 0),
        0xBC => (",", "Comma", 0),
        0xBD => ("-", "Minus", 0),
        0xBE => (".", "Period", 0),
        0xBF => ("/", "Slash", 0),
        0xC0 => ("`", "Backquote", 0),
        0xDB => ("[", "BracketLeft", 0),
        0xDC => ("\\", "Backslash", 0),
        0xDD => ("]", "BracketRight", 0),
        0xDE => ("'", "Quote", 0),
        _ => ("Unidentified", "", 0),
    };
    (key.to_string(), code.to_string(), location)
}

fn key_input(key: &Key) -> KeyInput {
    let (name, code, location) = key_names(key.vk, key.modifiers.shift);
    KeyInput {
        key: key.key.clone().filter(|k| !k.is_empty()).unwrap_or(name),
        code: key.code.clone().filter(|c| !c.is_empty()).unwrap_or(code),
        location: if key.location != 0 { key.location } else { location },
        repeat: key.repeat,
        modifiers: key.modifiers.keys(),
        key_code: key.vk,
    }
}

/// The live form state as the style system asks for it.
pub struct FormElements<'a> {
    pub document: &'a Document,
    pub forms: &'a FormState,
}

impl ElementState for FormElements<'_> {
    fn is_checked(&self, node: NodeId) -> Option<bool> {
        let doc = self.document;
        if doc.is_html_element(node, atom::INPUT) {
            return match InputType::from_element(doc, node) {
                InputType::Checkbox | InputType::Radio => Some(self.forms.is_checked(doc, node)),
                _ => None,
            };
        }
        if doc.is_html_element(node, atom::OPTION) {
            let select = ancestors(doc, node)
                .skip(1)
                .take(2)
                .find(|&at| doc.is_html_element(at, atom::SELECT))?;
            return Some(self.forms.selected_options(doc, select).contains(&node));
        }
        None
    }

    fn is_indeterminate(&self, node: NodeId) -> Option<bool> {
        let doc = self.document;
        (doc.is_html_element(node, atom::INPUT)
            && InputType::from_element(doc, node) == InputType::Checkbox)
            .then(|| self.forms.is_indeterminate(node))
    }

    fn is_valid(&self, node: NodeId) -> Option<bool> {
        let doc = self.document;
        let control = doc.is_html_element(node, atom::INPUT)
            || doc.is_html_element(node, atom::TEXTAREA)
            || doc.is_html_element(node, atom::SELECT);
        if !control || !will_validate(doc, node) {
            return None;
        }
        Some(check_validity(doc, self.forms, node).is_valid())
    }

    fn is_placeholder_shown(&self, node: NodeId) -> Option<bool> {
        let doc = self.document;
        if !doc.has_attribute(node, atom::PLACEHOLDER) || !is_text_control(doc, node) {
            return None;
        }
        Some(self.forms.value(doc, node).is_empty())
    }
}

/// What a submission asks the session to fetch.
pub(crate) fn submission_request(submission: &FormSubmission) -> (&Url, Option<(&[u8], &str)>) {
    match submission.method {
        FormMethod::Post if matches!(submission.url.scheme(), "http" | "https") => (
            &submission.url,
            Some((
                submission.body.as_slice(),
                submission
                    .content_type
                    .as_deref()
                    .unwrap_or("application/x-www-form-urlencoded"),
            )),
        ),
        _ => (&submission.url, None),
    }
}

/// Whether `changes` can change what the page shows, given the styles it
/// was last drawn with: form state and focus always can (a caret, a
/// ticked box); hover and press only when some selector asked about them.
pub fn needs_restyle(changes: Changes, styles: &feather_style::Styles) -> bool {
    if changes.forms || changes.focus {
        return true;
    }
    let deps = styles.state_dependencies();
    (changes.hover && deps.hover) || (changes.active && deps.active)
}

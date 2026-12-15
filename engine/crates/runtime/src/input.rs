//! The user's input as DOM events (UI Events, Pointer Events, HTML): what
//! the embedder's pointer, wheel and keys become, in the order the
//! standards give, with the default actions that follow when nothing
//! canceled them.
//!
//! * The pointer: `pointerover` / `pointerenter` / `mouseover` /
//!   `mouseenter` and their `out` / `leave` counterparts when it moves to
//!   another element, then `pointermove` and `mousemove`; `pointerdown` and
//!   `mousedown` (a canceled `pointerdown` holds back the mouse events
//!   until the button comes up), then the focus change; `pointerup`,
//!   `mouseup`, and `click` (or `auxclick`, `contextmenu`) at the nearest
//!   common ancestor of where the button went down and came up, with the
//!   activation behavior of [`crate::forms`]; `dblclick` on the second
//!   click.
//! * The wheel: `wheel`, which a listener may cancel (unless passive) so
//!   the embedder does not scroll; `scroll` when the embedder scrolled.
//! * Keys: `keydown`, then the key's default action (focus navigation,
//!   editing, implicit submission, pressing buttons), `keypress` for keys
//!   that make characters, `beforeinput` / `input` around each edit,
//!   `keyup` (a space released on a button clicks it).

use std::collections::HashSet;

use feather_dom::{Document, NodeId, NodeKind, atom};
use feather_forms::{InputType, form_controls, form_owner, is_disabled, is_select_multiple, is_submit_button, select_display_size, select_options};
use feather_js::{Cx, JsResult, Value};

use crate::binding::{Iface, host, host_opt, wrap_opt};
use crate::event::{self, Flags, TargetKey};
use crate::forms;
use crate::host::HostState;

/// Modifier keys held during an input.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyModifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub meta: bool,
}

/// One pointer input (a mouse): where it is and what it is over.
#[derive(Clone, Copy, Debug, Default)]
pub struct PointerInput {
    /// The node under the pointer (a text node stands for its element);
    /// `None` outside the page.
    pub target: Option<NodeId>,
    /// Viewport coordinates, CSS pixels.
    pub client_x: f64,
    pub client_y: f64,
    pub screen_x: f64,
    pub screen_y: f64,
    /// Relative to the target's padding edge, if the embedder knows it.
    pub offset: Option<(f64, f64)>,
    /// The button that went down or up: 0 main, 1 auxiliary (middle), 2
    /// secondary, 3 back, 4 forward. Ignored for moves.
    pub button: u16,
    pub modifiers: KeyModifiers,
    /// For a list box: how far down its box the pointer is (0 to 1), to
    /// pick the row a click chooses.
    pub row_fraction: Option<f32>,
}

/// One key going down or up.
#[derive(Clone, Debug, Default)]
pub struct KeyInput {
    /// The key attribute value (`"a"`, `"A"`, `"Enter"`, `"ArrowLeft"`, ...).
    pub key: String,
    /// The physical key (`"KeyA"`, `"Enter"`, ...).
    pub code: String,
    /// 0 standard, 1 left, 2 right, 3 numpad.
    pub location: u32,
    pub repeat: bool,
    pub modifiers: KeyModifiers,
    /// The legacy `keyCode` (the Windows virtual-key code).
    pub key_code: u32,
}

/// What an input did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InputOutcome {
    /// A listener canceled the event, so the default action did not run
    /// (for the wheel: do not scroll).
    pub prevented: bool,
    /// The page used the input (a key that edited text, moved focus or
    /// pressed a button): the embedder should not act on it too.
    pub handled: bool,
}

/// The runtime's memory of the user's input between calls.
#[derive(Default)]
pub(crate) struct InputState {
    /// The element the pointer is over.
    pub hovered: Option<NodeId>,
    /// It and its ancestors when it became hovered, nearest first.
    pub hover_chain: Vec<NodeId>,
    /// Buttons held (`MouseEvent.buttons` bits).
    pub buttons: u16,
    /// Where each button went down.
    pub pressed: [Option<NodeId>; 5],
    /// The last click: element, button, time (ms), count.
    pub last_click: Option<(NodeId, u16, f64, u32)>,
    /// The count of the press in progress, per button.
    pub count: [u32; 5],
    pub last_position: Option<(f64, f64)>,
    /// `pointerdown` was canceled: mouse events wait for the button.
    pub compat_suppressed: bool,
    /// Text controls the user changed since their last `change`.
    pub edited: HashSet<NodeId>,
    /// Text controls whose value the user changed last (not a script).
    pub user_edited: HashSet<NodeId>,
    /// The last `keydown` was canceled: its characters are not typed.
    pub suppress_text: bool,
    /// The element a space went down on, clicked when it comes up.
    pub space_target: Option<NodeId>,
}

/// How long two clicks may be apart to count as one double click.
const DOUBLE_CLICK_MS: f64 = 500.0;

fn button_bit(button: u16) -> u16 {
    match button {
        0 => 1,
        1 => 4,
        2 => 2,
        3 => 8,
        4 => 16,
        _ => 0,
    }
}

/// The element a node is or is in.
fn element_of(doc: &Document, node: Option<NodeId>) -> Option<NodeId> {
    let mut at = node?;
    let mut guard = doc.node_count().saturating_add(1);
    while doc.kind(at) != NodeKind::Element {
        guard = guard.checked_sub(1)?;
        at = doc.parent(at)?;
    }
    Some(at)
}

/// `node` and its element ancestors, nearest first.
fn element_chain(doc: &Document, node: Option<NodeId>) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut at = node;
    let limit = doc.node_count().saturating_add(1);
    while let Some(n) = at {
        if out.len() > limit || doc.kind(n) != NodeKind::Element {
            break;
        }
        out.push(n);
        at = doc.parent(n);
    }
    out
}

/// The nearest common inclusive ancestor element of `a` and `b`.
fn common_ancestor(doc: &Document, a: NodeId, b: NodeId) -> Option<NodeId> {
    let chain = element_chain(doc, Some(a));
    element_chain(doc, Some(b)).into_iter().find(|n| chain.contains(n))
}

fn mods_fields(m: KeyModifiers) -> [(&'static str, Value); 4] {
    [
        ("ctrlKey", Value::boolean(m.ctrl)),
        ("shiftKey", Value::boolean(m.shift)),
        ("altKey", Value::boolean(m.alt)),
        ("metaKey", Value::boolean(m.meta)),
    ]
}

/// The kinds of mouse-like events.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Pointer,
    Mouse,
    Wheel(f64, f64, u32),
}

struct Fire<'a> {
    input: &'a PointerInput,
    kind: Kind,
    name: &'a str,
    target: NodeId,
    related: Option<NodeId>,
    button: i32,
    buttons: u16,
    detail: i32,
    bubbles: bool,
    cancelable: bool,
}

fn fire_mouse(cx: &mut Cx<'_>, f: Fire<'_>) -> JsResult<bool> {
    let iface = match f.kind {
        Kind::Pointer => Iface::PointerEvent,
        Kind::Mouse => Iface::MouseEvent,
        Kind::Wheel(..) => Iface::WheelEvent,
    };
    let (scroll, movement) = {
        let h = host!(cx);
        let movement = match (f.name, h.input.last_position) {
            ("mousemove" | "pointermove", Some((x, y))) => (f.input.client_x - x, f.input.client_y - y),
            _ => (0.0, 0.0),
        };
        (h.scroll, movement)
    };
    let mark = cx.roots_mark();
    let related = wrap_opt(cx, f.related);
    cx.root(related);
    let view = forms::window(cx);
    let i = f.input;
    let (ox, oy) = i.offset.unwrap_or((i.client_x + scroll.0, i.client_y + scroll.1));
    let mut fields: Vec<(&str, Value)> = vec![
        ("view", view),
        ("detail", Value::int(f.detail)),
        ("screenX", Value::number(i.screen_x)),
        ("screenY", Value::number(i.screen_y)),
        ("clientX", Value::number(i.client_x)),
        ("clientY", Value::number(i.client_y)),
        ("x", Value::number(i.client_x)),
        ("y", Value::number(i.client_y)),
        ("pageX", Value::number(i.client_x + scroll.0)),
        ("pageY", Value::number(i.client_y + scroll.1)),
        ("offsetX", Value::number(ox)),
        ("offsetY", Value::number(oy)),
        ("layerX", Value::number(i.client_x + scroll.0)),
        ("layerY", Value::number(i.client_y + scroll.1)),
        ("movementX", Value::number(movement.0)),
        ("movementY", Value::number(movement.1)),
        ("button", Value::int(f.button)),
        ("buttons", Value::int(i32::from(f.buttons))),
        ("relatedTarget", related),
        ("which", Value::int(if f.button >= 0 { f.button + 1 } else { 0 })),
    ];
    fields.extend(mods_fields(i.modifiers));
    let pointer_type;
    match f.kind {
        Kind::Pointer => {
            pointer_type = cx.string("mouse");
            cx.root(pointer_type);
            fields.extend([
                ("pointerId", Value::int(1)),
                ("pointerType", pointer_type),
                ("isPrimary", Value::TRUE),
                ("pressure", Value::number(if f.buttons != 0 { 0.5 } else { 0.0 })),
            ]);
        }
        Kind::Wheel(dx, dy, mode) => {
            fields.extend([
                ("deltaX", Value::number(dx)),
                ("deltaY", Value::number(dy)),
                ("deltaZ", Value::number(0.0)),
                ("deltaMode", Value::int(mode as i32)),
            ]);
        }
        Kind::Mouse => {}
    }
    let flags = Flags {
        bubbles: f.bubbles,
        cancelable: f.cancelable,
        // Enter and leave neither bubble nor cross shadow boundaries.
        composed: f.bubbles,
    };
    let result = event::fire_trusted(cx, TargetKey::Node(f.target), iface, f.name, flags, &fields);
    cx.reset_roots(mark);
    result
}

/// The pointer left `old` for `new`: the boundary events.
fn boundary(cx: &mut Cx<'_>, input: &PointerInput, old: Option<NodeId>, new: Option<NodeId>) -> JsResult<()> {
    let (old_chain, new_chain, buttons, old_el) = {
        let h = host!(cx);
        let new_chain = element_chain(&h.doc, new);
        // The element the pointer was over may be gone: its ancestors
        // that are still there were left, but nothing is fired at it.
        let (old_chain, old_el) = match old {
            Some(o) if h.doc.is_connected(o) => (element_chain(&h.doc, Some(o)), Some(o)),
            _ => (h.input.hover_chain.iter().copied().filter(|&n| h.doc.is_connected(n)).collect(), None),
        };
        h.input.hover_chain.clone_from(&new_chain);
        (old_chain, new_chain, h.input.buttons, old_el)
    };
    let new_el = new_chain.first().copied();
    let leaving: Vec<NodeId> = old_chain.iter().copied().filter(|n| !new_chain.contains(n)).collect();
    let entering: Vec<NodeId> = new_chain.iter().copied().filter(|n| !old_chain.contains(n)).rev().collect();
    for kind in [Kind::Pointer, Kind::Mouse] {
        let (out, leave, over, enter) = match kind {
            Kind::Pointer => ("pointerout", "pointerleave", "pointerover", "pointerenter"),
            _ => ("mouseout", "mouseleave", "mouseover", "mouseenter"),
        };
        let button = if kind == Kind::Pointer { -1 } else { 0 };
        let base = |name, target, related, bubbles| Fire {
            input,
            kind,
            name,
            target,
            related,
            button,
            buttons,
            detail: 0,
            bubbles,
            cancelable: bubbles,
        };
        if let Some(o) = old_el {
            fire_mouse(cx, base(out, o, new_el, true))?;
        }
        for &n in &leaving {
            fire_mouse(cx, base(leave, n, new_el, false))?;
        }
        if let Some(n) = new_el {
            fire_mouse(cx, base(over, n, old_el, true))?;
            for &e in &entering {
                fire_mouse(cx, base(enter, e, old_el, false))?;
            }
        }
    }
    Ok(())
}

/// Brings the hovered element up to date: boundary events if it changed.
fn update_hover(cx: &mut Cx<'_>, input: &PointerInput) -> JsResult<Option<NodeId>> {
    let (old, new) = {
        let h = host!(cx);
        let mut new = element_of(&h.doc, input.target);
        // A target taken out of the document: the pointer is over what
        // is left of the chain it was over.
        if let Some(n) = new
            && !h.doc.is_connected(n)
        {
            new = h.input.hover_chain.iter().copied().find(|&a| h.doc.is_connected(a));
        }
        let old = h.input.hovered;
        h.input.hovered = new;
        (old, new)
    };
    if old != new {
        boundary(cx, input, old, new)?;
    }
    Ok(new)
}

pub(crate) fn pointer_move(cx: &mut Cx<'_>, input: &PointerInput) -> JsResult<InputOutcome> {
    let target = update_hover(cx, input)?;
    let mut outcome = InputOutcome::default();
    if let Some(t) = target {
        let (buttons, suppressed) = {
            let h = host!(cx);
            (h.input.buttons, h.input.compat_suppressed)
        };
        let fire = |name, kind, button| Fire {
            input,
            kind,
            name,
            target: t,
            related: None,
            button,
            buttons,
            detail: 0,
            bubbles: true,
            cancelable: true,
        };
        fire_mouse(cx, fire("pointermove", Kind::Pointer, -1))?;
        if !suppressed {
            outcome.prevented = !fire_mouse(cx, fire("mousemove", Kind::Mouse, 0))?;
        }
    }
    if let Some(h) = host_opt(cx) {
        h.input.last_position = Some((input.client_x, input.client_y));
    }
    Ok(outcome)
}

pub(crate) fn pointer_down(cx: &mut Cx<'_>, input: &PointerInput) -> JsResult<InputOutcome> {
    let target = update_hover(cx, input)?;
    let mut outcome = InputOutcome::default();
    let Some(t) = target else {
        return Ok(outcome);
    };
    let b = usize::from(input.button.min(4));
    let (first, buttons, detail) = {
        let h = host!(cx);
        let first = h.input.buttons == 0;
        h.input.buttons |= button_bit(input.button);
        let now = h.now_ms();
        let detail = match h.input.last_click {
            Some((node, button, time, count)) if node == t && button == input.button && now - time <= DOUBLE_CLICK_MS => count + 1,
            _ => 1,
        };
        h.input.count[b] = detail;
        h.input.pressed[b] = Some(t);
        (first, h.input.buttons, detail)
    };
    let fire = |name, kind, button, detail| Fire {
        input,
        kind,
        name,
        target: t,
        related: None,
        button,
        buttons,
        detail,
        bubbles: true,
        cancelable: true,
    };
    if first {
        let ok = fire_mouse(cx, fire("pointerdown", Kind::Pointer, i32::from(input.button), 0))?;
        if let Some(h) = host_opt(cx) {
            h.input.compat_suppressed = !ok;
        }
    } else {
        fire_mouse(cx, fire("pointermove", Kind::Pointer, i32::from(input.button), 0))?;
    }
    let suppressed = host_opt(cx).is_some_and(|h| h.input.compat_suppressed);
    let mut prevented = false;
    if !suppressed {
        prevented = !fire_mouse(cx, fire("mousedown", Kind::Mouse, i32::from(input.button), detail as i32))?;
    }
    outcome.prevented = prevented;
    // The default action of a press of the main button: focus moves to
    // what was pressed (its nearest focusable ancestor), or away.
    if input.button == 0 && !prevented {
        let focus_target = {
            let h = host!(cx);
            let connected = h.doc.is_connected(t);
            if !connected {
                return Ok(outcome);
            }
            element_chain(&h.doc, Some(t)).into_iter().find(|&e| forms::is_focusable(&h.doc, e))
        };
        forms::move_focus(cx, focus_target)?;
    }
    Ok(outcome)
}

pub(crate) fn pointer_up(cx: &mut Cx<'_>, input: &PointerInput) -> JsResult<InputOutcome> {
    let target = update_hover(cx, input)?;
    let mut outcome = InputOutcome::default();
    let b = usize::from(input.button.min(4));
    let (last, buttons, pressed, detail, suppressed) = {
        let h = host!(cx);
        h.input.buttons &= !button_bit(input.button);
        let pressed = h.input.pressed[b].take();
        (h.input.buttons == 0, h.input.buttons, pressed, h.input.count[b].max(1), h.input.compat_suppressed)
    };
    let Some(t) = target else {
        if last && let Some(h) = host_opt(cx) {
            h.input.compat_suppressed = false;
        }
        return Ok(outcome);
    };
    let fire = |name, kind, button, detail, cancelable| Fire {
        input,
        kind,
        name,
        target: t,
        related: None,
        button,
        buttons,
        detail,
        bubbles: true,
        cancelable,
    };
    let button = i32::from(input.button);
    if last {
        fire_mouse(cx, fire("pointerup", Kind::Pointer, button, 0, true))?;
    } else {
        fire_mouse(cx, fire("pointermove", Kind::Pointer, button, 0, true))?;
    }
    if !suppressed {
        outcome.prevented = !fire_mouse(cx, fire("mouseup", Kind::Mouse, button, detail as i32, true))?;
    }
    if last && let Some(h) = host_opt(cx) {
        h.input.compat_suppressed = false;
    }
    // A click goes to the nearest common ancestor of the press and the
    // release.
    let click_target = {
        let h = host!(cx);
        match pressed {
            Some(p) if h.doc.is_connected(p) && h.doc.is_connected(t) => common_ancestor(&h.doc, p, t),
            _ => None,
        }
    };
    let Some(ct) = click_target else {
        return Ok(outcome);
    };
    {
        let h = host!(cx);
        let now = h.now_ms();
        h.input.last_click = Some((t, input.button, now, detail));
    }
    let ct_fire = |name, detail| Fire {
        input,
        kind: Kind::Pointer,
        name,
        target: ct,
        related: None,
        button,
        buttons,
        detail,
        bubbles: true,
        cancelable: true,
    };
    if input.button == 0 {
        // Clicks are not dispatched to disabled form controls.
        let disabled = {
            let h = host!(cx);
            element_chain(&h.doc, Some(ct)).into_iter().any(|e| forms::is_disabled_control(&h.doc, e))
        };
        if disabled {
            return Ok(outcome);
        }
        let (slot, ev) = make_pointer_event(cx, ct_fire("click", detail as i32))?;
        let mark = cx.roots_mark();
        cx.root(ev);
        let not_canceled = forms::dispatch_activation(cx, slot, ct, true);
        cx.reset_roots(mark);
        let not_canceled = not_canceled?;
        if not_canceled {
            choose_in_select(cx, ct, input.row_fraction)?;
        } else {
            outcome.prevented = true;
        }
        if detail == 2 {
            let mut f = ct_fire("dblclick", 2);
            f.kind = Kind::Mouse;
            fire_mouse(cx, f)?;
        }
    } else {
        fire_mouse(cx, ct_fire("auxclick", detail as i32))?;
        if input.button == 2 {
            outcome.prevented = !fire_mouse(cx, ct_fire("contextmenu", 0))?;
        }
    }
    Ok(outcome)
}

/// A trusted pointer event, not dispatched (for the activation steps).
fn make_pointer_event(cx: &mut Cx<'_>, f: Fire<'_>) -> JsResult<(u32, Value)> {
    // Fire with a throwaway target would dispatch; build the fields the
    // same way instead.
    let scroll = host_opt(cx).map_or((0.0, 0.0), |h| h.scroll);
    let mark = cx.roots_mark();
    let view = forms::window(cx);
    let pointer_type = cx.string("mouse");
    cx.root(pointer_type);
    let i = f.input;
    let (ox, oy) = i.offset.unwrap_or((i.client_x + scroll.0, i.client_y + scroll.1));
    let mut fields: Vec<(&str, Value)> = vec![
        ("view", view),
        ("detail", Value::int(f.detail)),
        ("screenX", Value::number(i.screen_x)),
        ("screenY", Value::number(i.screen_y)),
        ("clientX", Value::number(i.client_x)),
        ("clientY", Value::number(i.client_y)),
        ("x", Value::number(i.client_x)),
        ("y", Value::number(i.client_y)),
        ("pageX", Value::number(i.client_x + scroll.0)),
        ("pageY", Value::number(i.client_y + scroll.1)),
        ("offsetX", Value::number(ox)),
        ("offsetY", Value::number(oy)),
        ("layerX", Value::number(i.client_x + scroll.0)),
        ("layerY", Value::number(i.client_y + scroll.1)),
        ("button", Value::int(f.button)),
        ("buttons", Value::int(i32::from(f.buttons))),
        ("which", Value::int(f.button + 1)),
        ("pointerId", Value::int(1)),
        ("pointerType", pointer_type),
        ("isPrimary", Value::TRUE),
    ];
    fields.extend(mods_fields(i.modifiers));
    let flags = Flags {
        bubbles: true,
        cancelable: true,
        composed: true,
    };
    let r = event::new_trusted(cx, Iface::PointerEvent, f.name, flags, &fields);
    cx.reset_roots(mark);
    r
}

/// A click on a `<select>` (with no menu to open): a list box chooses
/// the row clicked, a drop-down the next option; `input` and `change`
/// follow a change.
fn choose_in_select(cx: &mut Cx<'_>, target: NodeId, row: Option<f32>) -> JsResult<()> {
    let changed = {
        let h = host!(cx);
        let Some(select) = element_chain(&h.doc, Some(target)).into_iter().find(|&e| h.doc.is_html_element(e, atom::SELECT)) else {
            return Ok(());
        };
        if is_disabled(&h.doc, select) {
            return Ok(());
        }
        let options = select_options(&h.doc, select);
        if options.is_empty() {
            return Ok(());
        }
        let multiple = is_select_multiple(&h.doc, select);
        let size = select_display_size(&h.doc, select).max(1);
        let picked = if multiple || size > 1 {
            // The option clicked: the target itself, or by row.
            match element_chain(&h.doc, Some(target)).into_iter().find(|&e| h.doc.is_html_element(e, atom::OPTION)) {
                Some(o) => Some(o),
                None => row.filter(|f| f.is_finite()).and_then(|f| {
                    let r = ((f.clamp(0.0, 0.9999) * size as f32) as usize).min(size - 1);
                    options.get(r).copied()
                }),
            }
        } else {
            next_option(h, select, 1)
        };
        match picked {
            Some(o) if !feather_forms::is_option_disabled(&h.doc, o) => {
                if forms::user_select(h, select, o, multiple) {
                    Some(select)
                } else {
                    None
                }
            }
            _ => None,
        }
    };
    if let Some(select) = changed {
        forms::fire_input(cx, select, None, "")?;
        event::fire(cx, TargetKey::Node(select), "change", true, false)?;
    }
    Ok(())
}

/// The option `delta` steps from the selected one of a one-choice
/// select, skipping disabled options and wrapping around.
fn next_option(h: &HostState, select: NodeId, delta: i64) -> Option<NodeId> {
    let options = select_options(&h.doc, select);
    let count = options.len();
    if count == 0 {
        return None;
    }
    let current = options.iter().position(|&o| crate::elements::option_selected(h, o));
    let start = current.unwrap_or(if delta > 0 { count - 1 } else { 0 });
    for step in 1..=count {
        let offset = (delta.signum() * step as i64).rem_euclid(count as i64) as usize;
        let index = (start + offset) % count;
        let option = options[index];
        if feather_forms::is_option_disabled(&h.doc, option) {
            continue;
        }
        if Some(index) == current {
            return None;
        }
        return Some(option);
    }
    None
}

pub(crate) fn wheel(cx: &mut Cx<'_>, input: &PointerInput, delta: (f64, f64), mode: u32) -> JsResult<InputOutcome> {
    let target = update_hover(cx, input)?;
    let mut outcome = InputOutcome::default();
    let Some(t) = target else {
        return Ok(outcome);
    };
    let buttons = host!(cx).input.buttons;
    outcome.prevented = !fire_mouse(
        cx,
        Fire {
            input,
            kind: Kind::Wheel(delta.0, delta.1, mode),
            name: "wheel",
            target: t,
            related: None,
            button: 0,
            buttons,
            detail: 0,
            bubbles: true,
            cancelable: true,
        },
    )?;
    Ok(outcome)
}

// ----- keys -----

/// Fires a keyboard event at the focused element (or the body).
fn fire_key(cx: &mut Cx<'_>, name: &str, key: &KeyInput, char_code: u32) -> JsResult<bool> {
    let target = {
        let h = host!(cx);
        forms::focused(h)
            .or_else(|| crate::dom::body_element(&h.doc))
            .or_else(|| crate::dom::document_element(&h.doc))
    };
    let Some(target) = target else {
        return Ok(true);
    };
    let mark = cx.roots_mark();
    let view = forms::window(cx);
    let k = cx.string(&key.key);
    cx.root(k);
    let c = cx.string(&key.code);
    cx.root(c);
    let key_code = if name == "keypress" { char_code } else { key.key_code };
    let mut fields: Vec<(&str, Value)> = vec![
        ("view", view),
        ("key", k),
        ("code", c),
        ("location", Value::int(key.location as i32)),
        ("repeat", Value::boolean(key.repeat)),
        ("keyCode", Value::number(f64::from(key_code))),
        ("charCode", Value::number(f64::from(char_code))),
        ("which", Value::number(f64::from(key_code))),
    ];
    fields.extend(mods_fields(key.modifiers));
    let flags = Flags {
        bubbles: true,
        cancelable: true,
        composed: true,
    };
    let r = event::fire_trusted(cx, TargetKey::Node(target), Iface::KeyboardEvent, name, flags, &fields);
    cx.reset_roots(mark);
    r
}

fn is_modifier(key: &str) -> bool {
    matches!(key, "Shift" | "Control" | "Alt" | "Meta" | "AltGraph" | "CapsLock" | "NumLock" | "ScrollLock" | "Fn" | "OS")
}

/// `beforeinput` (cancelable), the edit, then `input`.
fn edit(cx: &mut Cx<'_>, control: NodeId, input_type: &str, data: Option<&str>, apply: impl FnOnce(&mut HostState) -> bool) -> JsResult<bool> {
    let mark = cx.roots_mark();
    let view = forms::window(cx);
    let d = match data {
        Some(d) => cx.string(d),
        None => Value::NULL,
    };
    cx.root(d);
    let t = cx.string(input_type);
    cx.root(t);
    let flags = Flags {
        bubbles: true,
        cancelable: true,
        composed: true,
    };
    let r = event::fire_trusted(cx, TargetKey::Node(control), Iface::InputEvent, "beforeinput", flags, &[("view", view), ("data", d), ("inputType", t)]);
    cx.reset_roots(mark);
    if !r? {
        return Ok(false);
    }
    let changed = {
        let h = host!(cx);
        if !h.doc.is_connected(control) {
            return Ok(false);
        }
        let changed = apply(h);
        if changed {
            h.input.edited.insert(control);
            h.input.user_edited.insert(control);
            h.value_epoch = h.value_epoch.wrapping_add(1);
        }
        changed
    };
    if changed {
        forms::fire_input(cx, control, data, input_type)?;
    }
    Ok(changed)
}

/// Whether Space or Enter presses the focused element.
fn presses(doc: &Document, e: NodeId, key: &str) -> bool {
    let input = doc.is_html_element(e, atom::INPUT);
    match key {
        " " => doc.is_html_element(e, atom::BUTTON) || (input && !InputType::from_element(doc, e).is_text_editable()),
        "Enter" => {
            doc.is_html_element(e, atom::BUTTON)
                || ((doc.is_html_element(e, atom::A) || doc.is_html_element(e, atom::AREA)) && doc.has_attribute(e, atom::HREF))
                || (input
                    && matches!(
                        InputType::from_element(doc, e),
                        InputType::Submit | InputType::Image | InputType::Reset | InputType::Button
                    ))
                || doc.is_html_element(e, atom::SUMMARY)
        }
        _ => false,
    }
}

pub(crate) fn key_down(cx: &mut Cx<'_>, key: &KeyInput) -> JsResult<InputOutcome> {
    let mut outcome = InputOutcome::default();
    let target = host_opt(cx).and_then(|h| forms::focused(h));
    let ok = fire_key(cx, "keydown", key, 0)?;
    if let Some(h) = host_opt(cx) {
        h.input.suppress_text = !ok;
    }
    if !ok {
        outcome.prevented = true;
        outcome.handled = true;
        return Ok(outcome);
    }
    let m = key.modifiers;
    let focused = host_opt(cx).and_then(|h| forms::focused(h));
    // A listener moved focus: the key was for the element it left, so
    // the one focused now is not pressed or edited.
    if focused != target {
        outcome.handled = true;
        return Ok(outcome);
    }
    let k = key.key.as_str();
    if k == "Tab" && !m.ctrl && !m.alt && !m.meta {
        let next = {
            let h = host!(cx);
            let order: Vec<NodeId> = feather_forms::focusable_order(&h.doc).into_iter().filter(|&e| forms::is_focusable(&h.doc, e)).collect();
            if order.is_empty() {
                None
            } else {
                let at = focused.and_then(|f| order.iter().position(|&n| n == f));
                let i = match (at, m.shift) {
                    (Some(i), false) => (i + 1) % order.len(),
                    (Some(i), true) => (i + order.len() - 1) % order.len(),
                    (None, false) => 0,
                    (None, true) => order.len() - 1,
                };
                Some(order[i])
            }
        };
        if next.is_some() {
            forms::move_focus(cx, next)?;
        }
        outcome.handled = true;
        return Ok(outcome);
    }
    let Some(f) = focused else {
        return Ok(outcome);
    };
    if k == "Escape" {
        forms::move_focus(cx, None)?;
        outcome.handled = true;
        return Ok(outcome);
    }
    let (text, multiline, select, range) = {
        let h = host!(cx);
        let doc = &h.doc;
        (
            forms::is_text_control(doc, f),
            doc.is_html_element(f, atom::TEXTAREA),
            doc.is_html_element(f, atom::SELECT),
            doc.is_html_element(f, atom::INPUT) && InputType::from_element(doc, f) == InputType::Range,
        )
    };
    // A key that makes a character fires `keypress` (and types it, through
    // `text_input`); Enter does here.
    if k == "Enter" && !m.ctrl && !m.alt && !m.meta {
        let enter = KeyInput {
            key: "Enter".into(),
            code: key.code.clone(),
            ..key.clone()
        };
        if !fire_key(cx, "keypress", &enter, 13)? {
            outcome.prevented = true;
            outcome.handled = true;
            return Ok(outcome);
        }
    }
    if text {
        outcome.handled = true;
        match k {
            "Backspace" => {
                edit(cx, f, "deleteContentBackward", None, |h| h.forms.backspace(&h.doc, f))?;
            }
            "Delete" => {
                edit(cx, f, "deleteContentForward", None, |h| h.forms.delete_forward(&h.doc, f))?;
            }
            "ArrowLeft" | "ArrowRight" | "Home" | "End" => {
                let h = host!(cx);
                match k {
                    "ArrowLeft" => h.forms.move_left(&h.doc, f, m.shift),
                    "ArrowRight" => h.forms.move_right(&h.doc, f, m.shift),
                    "Home" => h.forms.move_home(&h.doc, f, m.shift),
                    _ => h.forms.move_end(&h.doc, f, m.shift),
                }
                h.value_epoch = h.value_epoch.wrapping_add(1);
            }
            "a" | "A" if m.ctrl => {
                let h = host!(cx);
                h.forms.select_all(&h.doc, f);
                h.value_epoch = h.value_epoch.wrapping_add(1);
            }
            "Enter" if multiline => {
                edit(cx, f, "insertLineBreak", None, |h| h.forms.insert_str(&h.doc, f, "\n"))?;
            }
            "Enter" => {
                forms::commit_change(cx, f)?;
                implicit_submission(cx, f)?;
            }
            "ArrowUp" | "ArrowDown" if multiline => {}
            _ => outcome.handled = k.chars().count() == 1 && !is_modifier(k),
        }
        return Ok(outcome);
    }
    if select {
        let single = host_opt(cx).is_some_and(|h| !is_select_multiple(&h.doc, f));
        let delta = match k {
            "ArrowUp" | "ArrowLeft" if single => -1,
            "ArrowDown" | "ArrowRight" if single => 1,
            _ => 0,
        };
        if delta != 0 {
            outcome.handled = true;
            let changed = {
                let h = host!(cx);
                match next_option(h, f, delta) {
                    Some(o) => forms::user_select(h, f, o, false),
                    None => false,
                }
            };
            if changed {
                forms::fire_input(cx, f, None, "")?;
                event::fire(cx, TargetKey::Node(f), "change", true, false)?;
            }
        }
        return Ok(outcome);
    }
    if range {
        let step = match k {
            "ArrowLeft" | "ArrowDown" => -1,
            "ArrowRight" | "ArrowUp" => 1,
            _ => 0,
        };
        if step != 0 {
            outcome.handled = true;
            let changed = {
                let h = host!(cx);
                let r = if step > 0 { h.forms.step_up(&h.doc, f, 1) } else { h.forms.step_down(&h.doc, f, 1) };
                h.value_epoch = h.value_epoch.wrapping_add(1);
                r.is_ok()
            };
            if changed {
                forms::fire_input(cx, f, None, "")?;
                event::fire(cx, TargetKey::Node(f), "change", true, false)?;
            }
        }
        return Ok(outcome);
    }
    let press = {
        let h = host!(cx);
        presses(&h.doc, f, k)
    };
    if press {
        outcome.handled = true;
        if k == " " {
            if let Some(h) = host_opt(cx) {
                h.input.space_target = Some(f);
            }
        } else {
            forms::click(cx, f, true)?;
        }
    }
    Ok(outcome)
}

/// Enter in a text field (HTML 4.10.21.2): the form's default button is
/// clicked, or the form is submitted if it has no submit button and at
/// most one field that blocks implicit submission.
fn implicit_submission(cx: &mut Cx<'_>, field: NodeId) -> JsResult<()> {
    let (form, button) = {
        let h = host!(cx);
        let Some(form) = form_owner(&h.doc, field) else {
            return Ok(());
        };
        let controls = form_controls(&h.doc, form);
        let button = controls.iter().copied().find(|&c| is_submit_button(&h.doc, c));
        (form, button)
    };
    match button {
        Some(b) => {
            let disabled = host_opt(cx).is_some_and(|h| is_disabled(&h.doc, b));
            if !disabled {
                forms::click(cx, b, true)?;
            }
            Ok(())
        }
        None => {
            let blocking = {
                let h = host!(cx);
                form_controls(&h.doc, form)
                    .into_iter()
                    .filter(|&c| {
                        h.doc.is_html_element(c, atom::INPUT)
                            && matches!(
                                InputType::from_element(&h.doc, c),
                                InputType::Text
                                    | InputType::Search
                                    | InputType::Url
                                    | InputType::Tel
                                    | InputType::Email
                                    | InputType::Password
                                    | InputType::Date
                                    | InputType::Month
                                    | InputType::Week
                                    | InputType::Time
                                    | InputType::DatetimeLocal
                                    | InputType::Number
                            )
                    })
                    .count()
            };
            if blocking <= 1 {
                forms::submit(cx, form, None, false)?;
            }
            Ok(())
        }
    }
}

pub(crate) fn key_up(cx: &mut Cx<'_>, key: &KeyInput) -> JsResult<InputOutcome> {
    let mut outcome = InputOutcome {
        prevented: !fire_key(cx, "keyup", key, 0)?,
        ..InputOutcome::default()
    };
    if key.key == " " {
        let armed = host_opt(cx).and_then(|h| h.input.space_target.take());
        let focused = host_opt(cx).and_then(|h| forms::focused(h));
        if let Some(a) = armed
            && focused == Some(a)
        {
            outcome.handled = true;
            forms::click(cx, a, true)?;
        }
    }
    Ok(outcome)
}

/// Text typed (each character after its `keydown`): `keypress`, then
/// `beforeinput`, the insertion into the focused text control, `input`.
pub(crate) fn text_input(cx: &mut Cx<'_>, text: &str, modifiers: KeyModifiers) -> JsResult<InputOutcome> {
    let mut outcome = InputOutcome::default();
    let suppressed = host_opt(cx).is_some_and(|h| std::mem::take(&mut h.input.suppress_text));
    if suppressed {
        outcome.prevented = true;
        return Ok(outcome);
    }
    for ch in text.chars().filter(|c| !c.is_control()) {
        let mut buffer = [0u8; 4];
        let s: &str = ch.encode_utf8(&mut buffer);
        let key = KeyInput {
            key: s.to_string(),
            code: String::new(),
            modifiers,
            key_code: u32::from(ch),
            ..KeyInput::default()
        };
        if !fire_key(cx, "keypress", &key, u32::from(ch))? {
            outcome.prevented = true;
            continue;
        }
        let target = {
            let h = host!(cx);
            forms::focused(h).filter(|&f| forms::is_text_control(&h.doc, f))
        };
        if let Some(f) = target {
            outcome.handled = true;
            if !edit(cx, f, "insertText", Some(s), |h| h.forms.insert_str(&h.doc, f, s))? {
                outcome.prevented = true;
            }
        }
    }
    Ok(outcome)
}

/// The embedder scrolled the viewport (`None`) or an element: `scroll`
/// is fired in a task.
pub(crate) fn scrolled(h: &mut HostState, element: Option<NodeId>, position: (f64, f64)) {
    match element {
        None => {
            if h.scroll == position {
                return;
            }
            h.scroll = position;
        }
        Some(e) => {
            if position == (0.0, 0.0) {
                h.element_scroll.remove(&e);
            } else {
                h.element_scroll.insert(e, position);
            }
        }
    }
    h.event_loop.post_task(
        feather_webcore::TaskSource::UserInteraction,
        crate::host::Task::Fire(crate::host::FireEvent::Scroll(element)),
    );
}

// ----- automation (test drivers) -----

fn modifier_bits(bits: u32) -> KeyModifiers {
    KeyModifiers {
        shift: bits & 1 != 0,
        ctrl: bits & 2 != 0,
        alt: bits & 4 != 0,
        meta: bits & 8 != 0,
    }
}

/// `pointer(kind, target, x, y, button, modifiers, dx, dy)`: kind is
/// "move", "down", "up" or "wheel". Returns whether it was canceled.
fn auto_pointer(cx: &mut Cx<'_>, _this: Value, args: feather_js::Args) -> JsResult<Value> {
    let kind = crate::util::arg_string(cx, &args, 0)?;
    let target = args.get(cx, 1);
    let target = crate::binding::node_of(cx, target);
    let x = cx.to_number(args.get(cx, 2))?;
    let y = cx.to_number(args.get(cx, 3))?;
    let button = cx.to_uint32(args.get(cx, 4))?.min(4) as u16;
    let mods = cx.to_uint32(args.get(cx, 5))?;
    let finite = |v: f64| if v.is_finite() { v } else { 0.0 };
    let input = PointerInput {
        target,
        client_x: finite(x),
        client_y: finite(y),
        screen_x: finite(x),
        screen_y: finite(y),
        offset: None,
        button,
        modifiers: modifier_bits(mods),
        row_fraction: None,
    };
    let outcome = match kind.as_str() {
        "move" => pointer_move(cx, &input)?,
        "down" => pointer_down(cx, &input)?,
        "up" => pointer_up(cx, &input)?,
        "wheel" => {
            let dx = cx.to_number(args.get(cx, 6))?;
            let dy = cx.to_number(args.get(cx, 7))?;
            wheel(cx, &input, (finite(dx), finite(dy)), 0)?
        }
        _ => InputOutcome::default(),
    };
    Ok(Value::boolean(outcome.prevented))
}

/// `key(kind, key, code, keyCode, location, modifiers)`: kind is "down"
/// or "up".
fn auto_key(cx: &mut Cx<'_>, _this: Value, args: feather_js::Args) -> JsResult<Value> {
    let kind = crate::util::arg_string(cx, &args, 0)?;
    let key = crate::util::arg_string(cx, &args, 1)?;
    let code = crate::util::arg_string(cx, &args, 2)?;
    let key_code = cx.to_uint32(args.get(cx, 3))?;
    let location = cx.to_uint32(args.get(cx, 4))?.min(3);
    let mods = cx.to_uint32(args.get(cx, 5))?;
    let input = KeyInput {
        key,
        code,
        location,
        repeat: false,
        modifiers: modifier_bits(mods),
        key_code,
    };
    let outcome = if kind == "up" { key_up(cx, &input)? } else { key_down(cx, &input)? };
    Ok(Value::boolean(outcome.prevented))
}

/// `text(characters, modifiers)`.
fn auto_text(cx: &mut Cx<'_>, _this: Value, args: feather_js::Args) -> JsResult<Value> {
    let text = crate::util::arg_string(cx, &args, 0)?;
    let mods = cx.to_uint32(args.get(cx, 1))?;
    let outcome = text_input(cx, &text, modifier_bits(mods))?;
    Ok(Value::boolean(outcome.prevented))
}

static AUTO_POINTER: feather_js::NativeSpec = feather_js::NativeSpec::function("pointer", 8, auto_pointer);
static AUTO_KEY: feather_js::NativeSpec = feather_js::NativeSpec::function("key", 6, auto_key);
static AUTO_TEXT: feather_js::NativeSpec = feather_js::NativeSpec::function("text", 2, auto_text);

/// Puts `__featherAutomation` (trusted input for a test driver) on the
/// global object.
pub(crate) fn install_automation(cx: &mut Cx<'_>) {
    let object = cx.new_object();
    cx.define_functions(object, std::slice::from_ref(&AUTO_POINTER));
    cx.define_functions(object, std::slice::from_ref(&AUTO_KEY));
    cx.define_functions(object, std::slice::from_ref(&AUTO_TEXT));
    let global = cx.global_object();
    cx.define_value(global, "__featherAutomation", Value::object(object), feather_js::ATTR_HIDDEN);
}

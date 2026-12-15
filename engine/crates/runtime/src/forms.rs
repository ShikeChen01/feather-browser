//! Form controls over `feather-forms`: values, checkedness and option
//! selectedness kept in the [`FormState`](feather_forms::FormState) the
//! embedder paints from; focus (HTML 6.6.4 focusing steps, with `blur`,
//! `focusout`, `focus`, `focusin` and `change` on commit); activation
//! behavior (DOM 2.9 / HTML 2.1: legacy pre-activation of checkboxes and
//! radio buttons, undone when the click is canceled; links, labels, submit
//! and reset buttons, `<summary>`); form submission (HTML 4.10.21.3:
//! `submit()`, `requestSubmit()`, the `invalid` and `submit` events) and
//! reset; constraint validation (`validity`, `checkValidity`,
//! `reportValidity`, `setCustomValidity`, `willValidate`,
//! `validationMessage`); the entry list behind `FormData`.

use feather_dom::{Document, NodeId, NodeKind, atom};
use feather_forms::{
    ButtonType, InputType, ValidityState, check_validity, form_controls, form_owner, is_disabled,
    labeled_control, select_options, will_validate,
};
use feather_js::{Args, Cx, JsResult, NativeSpec, Value};
use feather_webcore::TaskSource;

use crate::binding::{op, Iface, Interface, host, host_opt, ro, this_element, wrap_opt};
use crate::event::{self, Flags, TargetKey};
use crate::host::{HostState, TAG_VALIDITY, Task, split, word};
use crate::util::{arg_string, dom_error};

// ----- element kinds -----

fn is(doc: &Document, e: NodeId, name: feather_dom::Atom) -> bool {
    doc.is_html_element(e, name)
}

fn input_type(doc: &Document, e: NodeId) -> InputType {
    InputType::from_element(doc, e)
}

/// A text field or a textarea: what typing goes into.
pub(crate) fn is_text_control(doc: &Document, e: NodeId) -> bool {
    is(doc, e, atom::TEXTAREA) || (is(doc, e, atom::INPUT) && input_type(doc, e).is_text_editable())
}

/// A form control that can be disabled (`button`, `input`, `select`,
/// `textarea`, `fieldset`; `option` and `optgroup` too).
fn is_disableable(doc: &Document, e: NodeId) -> bool {
    [atom::BUTTON, atom::INPUT, atom::SELECT, atom::TEXTAREA, atom::FIELDSET]
        .iter()
        .any(|&n| is(doc, e, n))
}

/// A disabled form control (`click()` does nothing on it, and the user's
/// clicks are not dispatched to it).
pub(crate) fn is_disabled_control(doc: &Document, e: NodeId) -> bool {
    is_disableable(doc, e) && is_disabled(doc, e)
}

fn ancestors(doc: &Document, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    let limit = doc.node_count().saturating_add(1);
    std::iter::successors(Some(node), move |&at| doc.parent(at)).take(limit)
}

fn bump(h: &mut HostState) {
    h.value_epoch = h.value_epoch.wrapping_add(1);
}

// ----- values -----

fn value_mode_default(ty: InputType) -> bool {
    matches!(
        ty,
        InputType::Hidden | InputType::Submit | InputType::Image | InputType::Reset | InputType::Button
    )
}

/// `input.value`.
pub(crate) fn input_value(h: &HostState, e: NodeId) -> String {
    let doc = &h.doc;
    match input_type(doc, e) {
        InputType::Checkbox | InputType::Radio => doc.attribute(e, atom::VALUE).unwrap_or("on").to_string(),
        InputType::File => String::new(),
        ty if value_mode_default(ty) => doc.attribute(e, atom::VALUE).unwrap_or("").to_string(),
        _ => h.forms.value(doc, e),
    }
}

fn is_valid_float(s: &str) -> bool {
    let body = s.strip_prefix('-').unwrap_or(s);
    if body.is_empty() || body.ends_with('.') {
        return false;
    }
    let (mantissa, exponent) = match body.find(['e', 'E']) {
        Some(i) => (&body[..i], Some(&body[i + 1..])),
        None => (body, None),
    };
    let mut dot = false;
    for c in mantissa.chars() {
        match c {
            '0'..='9' => {}
            '.' if !dot => dot = true,
            _ => return false,
        }
    }
    if mantissa.is_empty() || mantissa.ends_with('.') {
        return false;
    }
    if let Some(x) = exponent {
        let x = x.strip_prefix(['+', '-']).unwrap_or(x);
        if x.is_empty() || !x.bytes().all(|c| c.is_ascii_digit()) {
            return false;
        }
    }
    s.parse::<f64>().is_ok_and(f64::is_finite)
}

/// A CSS color that resolves to sRGB, as `#rrggbb` (the color input's
/// value). Other color spaces and system colors are not resolved here.
fn css_color_hex(v: &str) -> Option<String> {
    let v = v.trim_matches(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0C'));
    if v.contains('\0') {
        return None;
    }
    match feather_css::parse_color(v)? {
        feather_css::Color::Srgb { r: Some(r), g: Some(g), b: Some(b), alpha } if alpha.is_none_or(|a| a > 0.0) => {
            let byte = |c: f64| c.round().clamp(0.0, 255.0) as u8;
            Some(format!("#{:02x}{:02x}{:02x}", byte(r), byte(g), byte(b)))
        }
        _ => None,
    }
}

fn digits(s: &str, n: usize) -> bool {
    s.len() == n && s.bytes().all(|c| c.is_ascii_digit())
}

fn valid_date(s: &str) -> bool {
    let parts: Vec<&str> = s.split('-').collect();
    if parts.len() != 3 || parts[0].len() < 4 || !parts[0].bytes().all(|c| c.is_ascii_digit()) {
        return false;
    }
    if !digits(parts[1], 2) || !digits(parts[2], 2) {
        return false;
    }
    let (Ok(y), Ok(m), Ok(d)) = (parts[0].parse::<u32>(), parts[1].parse::<u32>(), parts[2].parse::<u32>()) else {
        return false;
    };
    if y == 0 || !(1..=12).contains(&m) || d == 0 {
        return false;
    }
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let days = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    d <= days[(m - 1) as usize]
}

fn valid_month(s: &str) -> bool {
    match s.rsplit_once('-') {
        Some((y, m)) => {
            y.len() >= 4
                && y.bytes().all(|c| c.is_ascii_digit())
                && y.parse::<u32>().is_ok_and(|y| y > 0)
                && digits(m, 2)
                && m.parse::<u32>().is_ok_and(|m| (1..=12).contains(&m))
        }
        None => false,
    }
}

fn valid_week(s: &str) -> bool {
    match s.split_once("-W") {
        Some((y, w)) => {
            y.len() >= 4
                && y.bytes().all(|c| c.is_ascii_digit())
                && digits(w, 2)
                && w.parse::<u32>().is_ok_and(|w| (1..=53).contains(&w))
        }
        None => false,
    }
}

fn valid_time(s: &str) -> bool {
    let (hm, rest) = match s.len() {
        5 => (s, ""),
        n if n > 5 && s.is_char_boundary(5) => (&s[..5], &s[5..]),
        _ => return false,
    };
    let Some((h, m)) = hm.split_once(':') else {
        return false;
    };
    if !digits(h, 2) || !digits(m, 2) || h.parse::<u32>().unwrap_or(99) > 23 || m.parse::<u32>().unwrap_or(99) > 59 {
        return false;
    }
    if rest.is_empty() {
        return true;
    }
    let Some(sec) = rest.strip_prefix(':') else {
        return false;
    };
    let (whole, frac) = match sec.split_once('.') {
        Some((w, f)) => (w, Some(f)),
        None => (sec, None),
    };
    digits(whole, 2)
        && whole.parse::<u32>().unwrap_or(99) <= 59
        && frac.is_none_or(|f| (1..=3).contains(&f.len()) && f.bytes().all(|c| c.is_ascii_digit()))
}

/// The value sanitization algorithm of the input types (HTML 4.10.5.1).
fn sanitize(doc: &Document, e: NodeId, ty: InputType, v: &str) -> String {
    let strip = |s: &str| s.replace(['\r', '\n'], "");
    let trim = |s: &str| s.trim_matches(|c: char| matches!(c, ' ' | '\t' | '\n' | '\x0C' | '\r')).to_string();
    match ty {
        InputType::Text | InputType::Search | InputType::Tel | InputType::Password => strip(v),
        InputType::Url => trim(&strip(v)),
        InputType::Email => {
            let s = strip(v);
            if doc.has_attribute(e, atom::MULTIPLE) {
                s.split(',').map(trim).collect::<Vec<_>>().join(",")
            } else {
                trim(&s)
            }
        }
        InputType::Number => {
            if is_valid_float(v) {
                v.to_string()
            } else {
                String::new()
            }
        }
        InputType::Range => {
            if is_valid_float(v) {
                v.to_string()
            } else {
                let num = |name: feather_dom::Atom, d: f64| {
                    doc.attribute(e, name).filter(|s| is_valid_float(s)).and_then(|s| s.parse::<f64>().ok()).unwrap_or(d)
                };
                let (min, max) = (num(atom::MIN, 0.0), num(atom::MAX, 100.0));
                let mid = if max < min { min } else { min + (max - min) / 2.0 };
                let mut text = format!("{mid}");
                if text.ends_with(".0") {
                    text.truncate(text.len() - 2);
                }
                text
            }
        }
        InputType::Color => {
            let b = v.as_bytes();
            if b.len() == 7 && b[0] == b'#' && b[1..].iter().all(u8::is_ascii_hexdigit) {
                v.to_ascii_lowercase()
            } else {
                css_color_hex(v).unwrap_or_else(|| "#000000".into())
            }
        }
        InputType::Date => if valid_date(v) { v.into() } else { String::new() },
        InputType::Month => if valid_month(v) { v.into() } else { String::new() },
        InputType::Week => if valid_week(v) { v.into() } else { String::new() },
        InputType::Time => if valid_time(v) { v.into() } else { String::new() },
        InputType::DatetimeLocal => {
            let v = v.replacen(' ', "T", 1);
            match v.split_once('T') {
                Some((d, t)) if valid_date(d) && valid_time(t) => {
                    // The normalized form drops ":00" seconds.
                    let t = t.strip_suffix(":00").filter(|t| t.len() == 5).unwrap_or(t);
                    format!("{d}T{t}")
                }
                _ => String::new(),
            }
        }
        _ => v.to_string(),
    }
}

/// Sets `input.value` (HTML 4.10.5.4 "value" mode, sanitized).
pub(crate) fn set_input_value(cx: &mut Cx<'_>, e: NodeId, v: &str) -> JsResult<()> {
    let h = host!(cx);
    let ty = input_type(&h.doc, e);
    match ty {
        InputType::File => {
            if !v.is_empty() {
                return Err(dom_error(cx, "InvalidStateError", "This input element accepts a filename, which may only be programmatically set to the empty string."));
            }
            return Ok(());
        }
        InputType::Checkbox | InputType::Radio => {
            h.observers.set_attribute(&mut h.doc, e, atom::VALUE, v);
        }
        ty if value_mode_default(ty) => {
            h.observers.set_attribute(&mut h.doc, e, atom::VALUE, v);
        }
        _ => {
            let value = sanitize(&h.doc, e, ty, v);
            let old = h.forms.value(&h.doc, e);
            h.forms.set_value(&h.doc, e, &value);
            h.input.user_edited.remove(&e);
            // The caret goes to the end when the value changes.
            if old != value
                && let Some(editor) = h.forms.ensure_editor(&h.doc, e)
            {
                let len = editor.value().len();
                editor.set_selection(len, len);
            }
            bump(h);
        }
    }
    crate::misc::schedule_mutation_observers(cx);
    Ok(())
}

/// `textarea.value`.
pub(crate) fn textarea_value(h: &HostState, e: NodeId) -> String {
    h.forms.value(&h.doc, e)
}

pub(crate) fn set_textarea_value(h: &mut HostState, e: NodeId, v: &str) {
    let v = v.replace("\r\n", "\n").replace('\r', "\n");
    h.forms.set_value(&h.doc, e, &v);
    h.input.user_edited.remove(&e);
    if let Some(editor) = h.forms.ensure_editor(&h.doc, e) {
        let len = editor.value().len();
        editor.set_selection(len, len);
    }
    bump(h);
}

/// `input.checked`.
///
/// Checkedness is stored per element, as HTML keeps it: an element that
/// script or the user never checked follows its `checked` attribute; a
/// radio button checked unchecks the others of its group then and there,
/// so one taken out of the group keeps its state. The form state gets a
/// copy for painting and submission.
pub(crate) fn is_checked(h: &HostState, e: NodeId) -> bool {
    let attr = h.doc.has_attribute(e, atom::CHECKED);
    match h.checkedness.get(&e) {
        Some(c) if c.dirty || c.attr == attr => c.on,
        _ => attr,
    }
}

/// Sets checkedness. `dirty`: script or the user set it (the attribute
/// no longer matters). A radio button checked unchecks the rest of its
/// group.
fn store_checked(h: &mut HostState, e: NodeId, on: bool, dirty: bool) {
    let attr = h.doc.has_attribute(e, atom::CHECKED);
    let dirty = dirty || h.checkedness.get(&e).is_some_and(|c| c.dirty);
    h.checkedness.insert(e, crate::host::Checkedness { on, dirty, attr });
    h.forms.set_checked(&h.doc, e, on);
    if on && input_type(&h.doc, e) == InputType::Radio {
        for r in feather_forms::radio_group(&h.doc, e) {
            if r != e && is_checked(h, r) {
                let attr = h.doc.has_attribute(r, atom::CHECKED);
                let dirty = h.checkedness.get(&r).is_some_and(|c| c.dirty);
                h.checkedness.insert(r, crate::host::Checkedness { on: false, dirty, attr });
            }
        }
    }
}

/// Sets `input.checked` (the dirty checkedness flag; a radio button
/// unchecks the others of its group).
pub(crate) fn set_checked(h: &mut HostState, e: NodeId, on: bool) {
    store_checked(h, e, on, true);
    bump(h);
}

// ----- selects -----

/// Mirrors the option selectedness script and the user set into the
/// selected indices of the selects in the form state.
pub(crate) fn sync_selects(h: &mut HostState) {
    if h.touched_selects.is_empty() && h.selectedness.is_empty() {
        return;
    }
    // Options can be selected before they are put in a select.
    let late: Vec<NodeId> = h.selectedness.keys().filter_map(|&o| select_of(&h.doc, o)).collect();
    h.touched_selects.extend(late);
    let selects: Vec<NodeId> = h.touched_selects.iter().copied().collect();
    for select in selects {
        if !is(&h.doc, select, atom::SELECT) {
            h.touched_selects.remove(&select);
            continue;
        }
        let options = select_options(&h.doc, select);
        let indices: Vec<usize> = options
            .iter()
            .enumerate()
            .filter(|&(_, &o)| crate::elements::option_selected(h, o))
            .map(|(i, _)| i)
            .collect();
        h.forms.set_selected_indices(select, indices);
    }
}

/// The select an option is in (as its child, or in an optgroup child).
pub(crate) fn select_of(doc: &Document, option: NodeId) -> Option<NodeId> {
    feather_forms::option_select(doc, option)
}

/// Records that the options of `select` changed selectedness.
pub(crate) fn touch_select(h: &mut HostState, select: Option<NodeId>) {
    if let Some(s) = select {
        h.touched_selects.insert(s);
    }
    bump(h);
}

/// The user picks `option` of `select` (alone, or toggled in a multiple
/// select). Returns whether the selection changed.
pub(crate) fn user_select(h: &mut HostState, select: NodeId, option: NodeId, toggle: bool) -> bool {
    let options = select_options(&h.doc, select);
    let before: Vec<bool> = options.iter().map(|&o| crate::elements::option_selected(h, o)).collect();
    if toggle {
        let now = crate::elements::option_selected(h, option);
        for &o in &options {
            let keep = crate::elements::option_selected(h, o);
            h.selectedness.insert(o, keep);
        }
        h.selectedness.insert(option, !now);
    } else {
        for &o in &options {
            h.selectedness.insert(o, o == option);
        }
    }
    touch_select(h, Some(select));
    sync_selects(h);
    let after: Vec<bool> = options.iter().map(|&o| crate::elements::option_selected(h, o)).collect();
    before != after
}

/// Puts the options of the selects under `root` back to their defaults.
fn reset_selects(h: &mut HostState, controls: &[NodeId]) {
    for &c in controls {
        if is(&h.doc, c, atom::SELECT) {
            for o in select_options(&h.doc, c) {
                h.selectedness.remove(&o);
            }
            h.touched_selects.insert(c);
        }
    }
}

// ----- focus -----

fn has_hidden_or_inert_ancestor(doc: &Document, e: NodeId) -> bool {
    ancestors(doc, e).any(|a| doc.kind(a) == NodeKind::Element && (doc.has_attribute(a, atom::HIDDEN) || doc.has_attribute(a, atom::INERT)))
}

/// Whether `e` is a focusable area (HTML 6.6.2): connected, not disabled,
/// not hidden or inert, and natively focusable or with a `tabindex`.
pub(crate) fn is_focusable(doc: &Document, e: NodeId) -> bool {
    if doc.kind(e) != NodeKind::Element || !doc.is_connected(e) {
        return false;
    }
    if is_disabled_control(doc, e) || has_hidden_or_inert_ancestor(doc, e) {
        return false;
    }
    if doc
        .attribute(e, atom::TABINDEX)
        .and_then(crate::util::parse_integer)
        .is_some()
    {
        return true;
    }
    if doc.known_namespace(e) != Some(feather_dom::Namespace::Html) {
        return false;
    }
    if is(doc, e, atom::INPUT) {
        return input_type(doc, e) != InputType::Hidden;
    }
    if [atom::BUTTON, atom::SELECT, atom::TEXTAREA, atom::IFRAME].iter().any(|&n| is(doc, e, n)) {
        return true;
    }
    if is(doc, e, atom::A) || is(doc, e, atom::AREA) {
        return doc.has_attribute(e, atom::HREF);
    }
    if is(doc, e, atom::SUMMARY) {
        return is_details_summary(doc, e);
    }
    doc.attribute(e, atom::CONTENTEDITABLE)
        .is_some_and(|v| !v.eq_ignore_ascii_case("false"))
}

fn is_details_summary(doc: &Document, e: NodeId) -> bool {
    doc.parent(e).is_some_and(|p| {
        is(doc, p, atom::DETAILS) && doc.children(p).find(|&c| is(doc, c, atom::SUMMARY)) == Some(e)
    })
}

/// The focused element, if it is still in the document.
pub(crate) fn focused(h: &HostState) -> Option<NodeId> {
    h.forms.focused().filter(|&f| h.doc.is_connected(f))
}

/// The focusing steps (HTML 6.6.4) and the unfocusing steps: focus moves
/// to `new` (`None`: to the viewport, `activeElement` is the body).
/// A text control left with an edit not yet committed gets `change`,
/// then the old element `blur` and `focusout`, the new one `focus` and
/// `focusin`, each with the other as `relatedTarget`. Returns whether
/// focus moved.
pub(crate) fn move_focus(cx: &mut Cx<'_>, new: Option<NodeId>) -> JsResult<bool> {
    let old = {
        let h = host!(cx);
        let old = focused(h);
        if old == new {
            return Ok(false);
        }
        if let Some(n) = new
            && !is_focusable(&h.doc, n)
        {
            return Ok(false);
        }
        match new {
            Some(n) => {
                if !h.forms.focus(&h.doc, n) {
                    return Ok(false);
                }
            }
            None => h.forms.blur(),
        }
        bump(h);
        old
    };
    let mark = cx.roots_mark();
    let old_value = wrap_opt(cx, old);
    cx.root(old_value);
    let new_value = wrap_opt(cx, new);
    cx.root(new_value);
    let result = (|| {
        if let Some(o) = old {
            commit_change(cx, o)?;
            let focus = |bubbles| Flags {
                bubbles,
                cancelable: false,
                composed: true,
            };
            let view = window(cx);
            event::fire_trusted(cx, TargetKey::Node(o), Iface::FocusEvent, "blur", focus(false), &[("relatedTarget", new_value), ("view", view)])?;
            event::fire_trusted(cx, TargetKey::Node(o), Iface::FocusEvent, "focusout", focus(true), &[("relatedTarget", new_value), ("view", view)])?;
            // A blur handler that moved focus elsewhere wins.
            let now = host_opt(cx).and_then(|h| focused(h));
            if now != new {
                return Ok(());
            }
        }
        if let Some(n) = new {
            let focus = |bubbles| Flags {
                bubbles,
                cancelable: false,
                composed: true,
            };
            let view = window(cx);
            event::fire_trusted(cx, TargetKey::Node(n), Iface::FocusEvent, "focus", focus(false), &[("relatedTarget", old_value), ("view", view)])?;
            let now = host_opt(cx).and_then(|h| focused(h));
            if now == Some(n) {
                event::fire_trusted(cx, TargetKey::Node(n), Iface::FocusEvent, "focusin", focus(true), &[("relatedTarget", old_value), ("view", view)])?;
            }
        }
        Ok(())
    })();
    cx.reset_roots(mark);
    result.map(|()| true)
}

pub(crate) fn window(cx: &mut Cx<'_>) -> Value {
    host_opt(cx).map_or(Value::NULL, |h| h.realm.window)
}

/// A text control the user changed since its last `change` event gets
/// one now (on blur, on Enter).
pub(crate) fn commit_change(cx: &mut Cx<'_>, control: NodeId) -> JsResult<()> {
    let edited = host_opt(cx).is_some_and(|h| h.input.edited.remove(&control));
    if edited {
        event::fire(cx, TargetKey::Node(control), "change", true, false)?;
    }
    Ok(())
}

pub(crate) fn he_focus(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    // Focusing an element that is focused already does nothing; a
    // `<label>` is not focusable (its control is not focused either).
    move_focus(cx, Some(e))?;
    Ok(Value::UNDEFINED)
}

pub(crate) fn he_blur(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let is_focused = host_opt(cx).is_some_and(|h| focused(h) == Some(e));
    if is_focused {
        move_focus(cx, None)?;
    }
    Ok(Value::UNDEFINED)
}


// ----- activation -----

/// Whether `e` has activation behavior (DOM 2.9 activation target).
fn has_activation_behavior(doc: &Document, e: NodeId) -> bool {
    if doc.kind(e) != NodeKind::Element {
        return false;
    }
    [atom::A, atom::AREA, atom::INPUT, atom::BUTTON, atom::LABEL].iter().any(|&n| is(doc, e, n))
        || (is(doc, e, atom::SUMMARY) && is_details_summary(doc, e))
}

/// Interactive content (HTML 3.2.5.2.7).
fn is_interactive(doc: &Document, e: NodeId) -> bool {
    if doc.kind(e) != NodeKind::Element {
        return false;
    }
    [atom::BUTTON, atom::DETAILS, atom::EMBED, atom::IFRAME, atom::LABEL, atom::SELECT, atom::TEXTAREA].iter().any(|&n| is(doc, e, n))
        || (is(doc, e, atom::A) && doc.has_attribute(e, atom::HREF))
        || ((is(doc, e, atom::AUDIO) || is(doc, e, atom::VIDEO)) && doc.has_attribute(e, atom::CONTROLS))
        || (is(doc, e, atom::IMG) && doc.has_attribute(e, atom::USEMAP))
        || (is(doc, e, atom::INPUT) && input_type(doc, e) != InputType::Hidden)
}

/// What the legacy-pre-activation behavior changed, to undo it.
#[derive(Clone, Copy)]
pub(crate) enum Saved {
    Checkbox { checked: bool, indeterminate: bool },
    Radio { was_checked: bool, previous: Option<NodeId> },
}

fn pre_activate(h: &mut HostState, e: NodeId) -> Option<Saved> {
    if !is(&h.doc, e, atom::INPUT) {
        return None;
    }
    match input_type(&h.doc, e) {
        InputType::Checkbox => {
            let checked = is_checked(h, e);
            let indeterminate = h.forms.is_indeterminate(e);
            store_checked(h, e, !checked, true);
            h.forms.set_indeterminate(e, false);
            bump(h);
            Some(Saved::Checkbox { checked, indeterminate })
        }
        InputType::Radio => {
            let was_checked = is_checked(h, e);
            let previous = feather_forms::radio_group(&h.doc, e)
                .into_iter()
                .find(|&r| r != e && is_checked(h, r));
            store_checked(h, e, true, true);
            bump(h);
            Some(Saved::Radio { was_checked, previous })
        }
        _ => None,
    }
}

fn cancel_activation(h: &mut HostState, e: NodeId, saved: Saved) {
    match saved {
        Saved::Checkbox { checked, indeterminate } => {
            store_checked(h, e, checked, true);
            h.forms.set_indeterminate(e, indeterminate);
        }
        Saved::Radio { was_checked, previous } => {
            if !was_checked {
                match previous {
                    Some(p) if feather_forms::radio_group(&h.doc, e).contains(&p) => store_checked(h, p, true, true),
                    _ => store_checked(h, e, false, true),
                }
            }
        }
    }
    bump(h);
}

/// Dispatches the click-like event in `slot` at `target` with DOM 2.9's
/// activation steps: the activation target (the target, or with a bubbling
/// event its nearest ancestor with activation behavior) gets its legacy
/// pre-activation behavior first, then its activation behavior if the
/// event was not canceled, or its legacy-canceled-activation behavior.
pub(crate) fn dispatch_activation(cx: &mut Cx<'_>, slot: u32, target: NodeId, trusted: bool) -> JsResult<bool> {
    let (activation, saved) = {
        let h = host!(cx);
        let bubbles = h.events.get(slot as usize).and_then(Option::as_ref).is_some_and(|s| s.bubbles);
        let mut found = None;
        for (i, at) in ancestors(&h.doc, target).enumerate() {
            if i > 0 && !bubbles {
                break;
            }
            if has_activation_behavior(&h.doc, at) {
                found = Some(at);
                break;
            }
        }
        let saved = found.and_then(|a| pre_activate(h, a));
        (found, saved)
    };
    let not_canceled = event::dispatch(cx, slot, TargetKey::Node(target))?;
    if let Some(a) = activation {
        if not_canceled {
            activate(cx, a, target, saved, trusted)?;
        } else if let Some(s) = saved
            && let Some(h) = host_opt(cx)
        {
            cancel_activation(h, a, s);
        }
    }
    Ok(not_canceled)
}

/// The activation behavior of `e` (the click reached it uncanceled).
fn activate(cx: &mut Cx<'_>, e: NodeId, event_target: NodeId, saved: Option<Saved>, trusted: bool) -> JsResult<()> {
    enum Do {
        Nothing,
        InputChange,
        Submit(NodeId),
        Reset(NodeId),
        Link,
        Label(NodeId),
        Summary(NodeId),
    }
    let what = {
        let h = host!(cx);
        let doc = &h.doc;
        if is(doc, e, atom::INPUT) {
            let ty = input_type(doc, e);
            match ty {
                InputType::Checkbox => Do::InputChange,
                InputType::Radio => match saved {
                    Some(Saved::Radio { was_checked: false, .. }) => Do::InputChange,
                    _ => Do::Nothing,
                },
                _ if is_disabled(doc, e) => Do::Nothing,
                InputType::Submit | InputType::Image => match form_owner(doc, e) {
                    Some(f) => Do::Submit(f),
                    None => Do::Nothing,
                },
                InputType::Reset => match form_owner(doc, e) {
                    Some(f) => Do::Reset(f),
                    None => Do::Nothing,
                },
                _ => Do::Nothing,
            }
        } else if is(doc, e, atom::BUTTON) {
            if is_disabled(doc, e) {
                Do::Nothing
            } else {
                match (ButtonType::from_element(doc, e), form_owner(doc, e)) {
                    (ButtonType::Submit, Some(f)) => Do::Submit(f),
                    (ButtonType::Reset, Some(f)) => Do::Reset(f),
                    _ => Do::Nothing,
                }
            }
        } else if is(doc, e, atom::A) || is(doc, e, atom::AREA) {
            if doc.has_attribute(e, atom::HREF) { Do::Link } else { Do::Nothing }
        } else if is(doc, e, atom::LABEL) {
            // A click on the control itself, or on interactive content
            // inside the label, is not the label's.
            let own = ancestors(doc, event_target).take_while(|&a| a != e).any(|a| is_interactive(doc, a));
            match labeled_control(doc, e) {
                Some(c) if !own && !ancestors(doc, event_target).any(|a| a == c) => Do::Label(c),
                _ => Do::Nothing,
            }
        } else if is(doc, e, atom::SUMMARY) {
            doc.parent(e).map_or(Do::Nothing, Do::Summary)
        } else {
            Do::Nothing
        }
    };
    match what {
        Do::Nothing => Ok(()),
        Do::InputChange => {
            let connected = host_opt(cx).is_some_and(|h| h.doc.is_connected(e));
            if connected {
                fire_input(cx, e, None, "")?;
                event::fire(cx, TargetKey::Node(e), "change", true, false)?;
            }
            Ok(())
        }
        Do::Submit(form) => submit(cx, form, Some(e), false),
        Do::Reset(form) => reset(cx, form),
        Do::Link => follow_hyperlink(cx, e),
        Do::Label(control) => {
            let (disabled, text_like) = {
                let h = host!(cx);
                (is_disabled_control(&h.doc, control), is_text_control(&h.doc, control) || is(&h.doc, control, atom::SELECT))
            };
            if disabled {
                return Ok(());
            }
            if text_like {
                move_focus(cx, Some(control))?;
                Ok(())
            } else {
                click(cx, control, trusted)
            }
        }
        Do::Summary(details) => {
            let h = host!(cx);
            if h.doc.has_attribute(details, atom::OPEN) {
                h.observers.remove_attribute(&mut h.doc, details, atom::OPEN);
            } else {
                h.observers.set_attribute(&mut h.doc, details, atom::OPEN, "");
            }
            crate::misc::schedule_mutation_observers(cx);
            Ok(())
        }
    }
}

/// Fires `input` (an `InputEvent` with `inputType`, or a plain `Event`
/// for checkboxes and selects) at `e`.
pub(crate) fn fire_input(cx: &mut Cx<'_>, e: NodeId, data: Option<&str>, input_type: &str) -> JsResult<()> {
    if input_type.is_empty() {
        let flags = Flags {
            bubbles: true,
            cancelable: false,
            composed: true,
        };
        event::fire_trusted(cx, TargetKey::Node(e), Iface::Event, "input", flags, &[])?;
        return Ok(());
    }
    let flags = Flags {
        bubbles: true,
        cancelable: false,
        composed: true,
    };
    let mark = cx.roots_mark();
    let data = match data {
        Some(d) => cx.string(d),
        None => Value::NULL,
    };
    cx.root(data);
    let kind = cx.string(input_type);
    cx.root(kind);
    let view = window(cx);
    let r = event::fire_trusted(cx, TargetKey::Node(e), Iface::InputEvent, "input", flags, &[("data", data), ("inputType", kind), ("view", view)]);
    cx.reset_roots(mark);
    r.map(|_| ())
}

/// Follows the hyperlink of `a` / `area`: a fragment of this document
/// scrolls (and fires `hashchange`); anything else is a navigation for
/// the embedder.
fn follow_hyperlink(cx: &mut Cx<'_>, e: NodeId) -> JsResult<()> {
    let h = host!(cx);
    let Some(href) = h.doc.attribute(e, atom::HREF).map(str::to_string) else {
        return Ok(());
    };
    let base = crate::util::base_url(h);
    let Ok(url) = base.join(href.trim()) else {
        return Ok(());
    };
    if url.scheme() == "javascript" {
        return Ok(());
    }
    let mut current = h.url.clone();
    current.set_hash("");
    let mut target = url.clone();
    target.set_hash("");
    let same_document = current.href() == target.href();
    if same_document && (!url.hash().is_empty() || href.trim().starts_with('#')) {
        let old = h.url.href().to_string();
        let hash = url.hash().to_string();
        if url.href() != old {
            h.url = url;
            let new = h.url.href().to_string();
            h.pending_hashchange.push((old, new));
            h.event_loop.post_task(TaskSource::DomManipulation, Task::HashChange);
        }
        crate::cssom::scroll_to_fragment(h, &hash);
        return Ok(());
    }
    h.navigation_request = Some(url.href().to_string());
    Ok(())
}

/// A click at `e` as `click()` makes it (and as a label passes to its
/// control): a synthetic `PointerEvent` with the activation steps.
pub(crate) fn click(cx: &mut Cx<'_>, e: NodeId, trusted: bool) -> JsResult<()> {
    {
        let h = host!(cx);
        if is_disabled_control(&h.doc, e) || h.click_in_progress.contains(&e) {
            return Ok(());
        }
        h.click_in_progress.insert(e);
    }
    let result = (|| {
        let view = window(cx);
        let flags = Flags {
            bubbles: true,
            cancelable: true,
            composed: true,
        };
        let (slot, ev) = event::new_trusted(cx, Iface::PointerEvent, "click", flags, &[("view", view), ("pointerId", Value::int(-1))])?;
        event::set_trusted(cx, slot, trusted);
        let mark = cx.roots_mark();
        cx.root(ev);
        let r = dispatch_activation(cx, slot, e, trusted);
        cx.reset_roots(mark);
        r.map(|_| ())
    })();
    if let Some(h) = host_opt(cx) {
        h.click_in_progress.remove(&e);
    }
    result
}

pub(crate) fn he_click(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    click(cx, e, false)?;
    Ok(Value::UNDEFINED)
}


// ----- submission and reset -----

/// Fires `invalid` at each invalid control in `controls`; returns the
/// invalid ones (HTML "statically validate the constraints").
fn validate_controls(cx: &mut Cx<'_>, controls: &[NodeId]) -> JsResult<Vec<NodeId>> {
    let invalid: Vec<NodeId> = {
        let h = host!(cx);
        crate::forms::sync_selects(h);
        controls
            .iter()
            .copied()
            .filter(|&c| !validity_unsynced(h, c).is_valid())
            .collect()
    };
    let mut unhandled = Vec::new();
    for &c in &invalid {
        if event::fire(cx, TargetKey::Node(c), "invalid", false, true)? {
            unhandled.push(c);
        }
    }
    let _ = unhandled;
    Ok(invalid)
}

/// The submission algorithm (HTML 4.10.21.3) of `form` with `submitter`
/// (`None` or the form itself: no submit button). `from_method`:
/// `form.submit()`, which neither validates nor fires `submit`.
pub(crate) fn submit(cx: &mut Cx<'_>, form: NodeId, submitter: Option<NodeId>, from_method: bool) -> JsResult<()> {
    let submitter = submitter.filter(|&s| s != form);
    {
        let h = host!(cx);
        if !h.doc.is_connected(form) {
            return Ok(());
        }
    }
    if !from_method {
        let (novalidate, controls) = {
            let h = host!(cx);
            if h.firing_submission.contains(&form) {
                return Ok(());
            }
            h.firing_submission.insert(form);
            let doc = &h.doc;
            let novalidate = doc.has_attribute(form, atom::NOVALIDATE)
                || submitter.is_some_and(|s| doc.has_attribute(s, atom::FORMNOVALIDATE));
            (novalidate, form_controls(doc, form))
        };
        let result = (|| {
            if !novalidate {
                let invalid = validate_controls(cx, &controls)?;
                if let Some(&first) = invalid.first() {
                    move_focus(cx, Some(first))?;
                    return Ok(false);
                }
            }
            let mark = cx.roots_mark();
            let submitter_value = wrap_opt(cx, submitter);
            cx.root(submitter_value);
            let flags = Flags {
                bubbles: true,
                cancelable: true,
                composed: false,
            };
            let r = event::fire_trusted(cx, TargetKey::Node(form), Iface::SubmitEvent, "submit", flags, &[("submitter", submitter_value)]);
            cx.reset_roots(mark);
            r
        })();
        if let Some(h) = host_opt(cx) {
            h.firing_submission.remove(&form);
        }
        if !result? {
            return Ok(());
        }
    }
    let h = host!(cx);
    if !h.doc.is_connected(form) {
        return Ok(());
    }
    sync_selects(h);
    let base = crate::util::base_url(h);
    let method_dialog = h
        .doc
        .attribute(form, atom::METHOD)
        .is_some_and(|m| m.eq_ignore_ascii_case("dialog"));
    if method_dialog {
        return Ok(());
    }
    if let Ok(submission) = feather_forms::build_submission_unvalidated(&h.doc, &h.forms, form, submitter, &base)
        && submission.url.scheme() != "javascript"
    {
        h.submission = Some(submission);
    }
    Ok(())
}

/// Resets `form` (HTML 4.10.21.4): `reset` is fired; unless canceled every
/// control goes back to its default.
pub(crate) fn reset(cx: &mut Cx<'_>, form: NodeId) -> JsResult<()> {
    if !event::fire(cx, TargetKey::Node(form), "reset", true, true)? {
        return Ok(());
    }
    let h = host!(cx);
    let controls = form_controls(&h.doc, form);
    h.forms.reset_form(&h.doc, form);
    for c in &controls {
        h.checkedness.remove(c);
        h.input.user_edited.remove(c);
    }
    reset_selects(h, &controls);
    sync_selects(h);
    for c in &controls {
        h.input.edited.remove(c);
    }
    bump(h);
    Ok(())
}

fn form_submit(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    submit(cx, e, None, true)?;
    Ok(Value::UNDEFINED)
}

fn form_request_submit(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let given = args.get(cx, 0);
    let submitter = if given.is_nullish() {
        None
    } else {
        let Some(s) = crate::binding::node_of(cx, given) else {
            return Err(cx.type_error("Failed to execute 'requestSubmit' on 'HTMLFormElement': parameter 1 is not of type 'HTMLElement'."));
        };
        let h = host!(cx);
        if !feather_forms::is_submit_button(&h.doc, s) {
            return Err(cx.type_error("Failed to execute 'requestSubmit' on 'HTMLFormElement': The specified element is not a submit button."));
        }
        if form_owner(&h.doc, s) != Some(e) {
            return Err(dom_error(cx, "NotFoundError", "The specified element is not owned by this form element."));
        }
        Some(s)
    };
    submit(cx, e, submitter, false)?;
    Ok(Value::UNDEFINED)
}

fn form_reset(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    reset(cx, e)?;
    Ok(Value::UNDEFINED)
}

fn form_check_validity(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let controls = form_controls(&host!(cx).doc, e);
    let invalid = validate_controls(cx, &controls)?;
    Ok(Value::boolean(invalid.is_empty()))
}

pub(crate) static FORM_METHODS: &[NativeSpec] = &[
    op!("submit", 0, form_submit),
    op!("requestSubmit", 0, form_request_submit),
    op!("reset", 0, form_reset),
    op!("checkValidity", 0, form_check_validity),
    op!("reportValidity", 0, form_check_validity),
];

/// The entry list of `form` (`new FormData(form)`): `[[name, value], ...]`.
fn form_entries(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let form = args.get(cx, 0);
    let Some(form) = crate::binding::node_of(cx, form) else {
        return Err(cx.type_error("Failed to construct 'FormData': parameter 1 is not of type 'HTMLFormElement'."));
    };
    let submitter = args.get(cx, 1);
    let submitter = crate::binding::node_of(cx, submitter);
    let entries = {
        let h = host!(cx);
        if !is(&h.doc, form, atom::FORM) {
            return Err(cx.type_error("Failed to construct 'FormData': parameter 1 is not of type 'HTMLFormElement'."));
        }
        if let Some(s) = submitter {
            if !feather_forms::is_submit_button(&h.doc, s) {
                return Err(cx.type_error("Failed to construct 'FormData': The specified element is not a submit button."));
            }
            if form_owner(&h.doc, s) != Some(form) {
                return Err(dom_error(cx, "NotFoundError", "The specified element is not owned by this form element."));
            }
        }
        sync_selects(h);
        feather_forms::construct_entry_list(&h.doc, &h.forms, form, submitter)
    };
    let mark = cx.roots_mark();
    let mut pairs = Vec::with_capacity(entries.len());
    for entry in &entries {
        let name = cx.string(&entry.name);
        cx.root(name);
        let value = cx.string(&entry.value);
        cx.root(value);
        let pair = cx.array_from(&[name, value]);
        cx.root(Value::object(pair));
        pairs.push(Value::object(pair));
    }
    let array = cx.array_from(&pairs);
    cx.reset_roots(mark);
    Ok(Value::object(array))
}

pub(crate) static FORM_ENTRIES: NativeSpec = NativeSpec::function("formEntries", 2, form_entries);

// ----- constraint validation -----

/// Whether `e` takes part in constraint validation (`willValidate`).
fn candidate(doc: &Document, e: NodeId) -> bool {
    will_validate(doc, e)
}

fn validity_of(h: &mut HostState, e: NodeId) -> ValidityState {
    sync_selects(h);
    validity_unsynced(h, e)
}

/// The control's validity. A value too long or too short counts only when
/// the user typed it, not when a script set it (HTML 4.10.18.6).
fn validity_unsynced(h: &HostState, e: NodeId) -> ValidityState {
    let mut v = check_validity(&h.doc, &h.forms, e);
    if !h.input.user_edited.contains(&e) {
        v.too_long = false;
        v.too_short = false;
    }
    let doc = &h.doc;
    if is(doc, e, atom::SELECT) && will_validate(doc, e) {
        v.value_missing = doc.has_attribute(e, atom::REQUIRED) && select_value_missing(h, e);
    }
    v
}

/// A required select suffers from being missing when no option is
/// selected, or only its placeholder label option is.
fn select_value_missing(h: &HostState, select: NodeId) -> bool {
    let doc = &h.doc;
    let options = select_options(doc, select);
    let selected: Vec<NodeId> = options.iter().copied().filter(|&o| crate::elements::option_selected(h, o)).collect();
    if selected.is_empty() {
        return true;
    }
    let single = !doc.has_attribute(select, atom::MULTIPLE) && feather_forms::select_display_size(doc, select) <= 1;
    if !single || selected.len() != 1 {
        return false;
    }
    let first = options[0];
    let in_optgroup = ancestors(doc, first).skip(1).take_while(|&a| a != select).any(|a| is(doc, a, atom::OPTGROUP));
    let placeholder = !in_optgroup && feather_forms::option_value(doc, first).is_empty();
    placeholder && selected[0] == first
}

fn cv_will_validate(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    Ok(Value::boolean(candidate(&host!(cx).doc, e)))
}

fn cv_check_validity(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let valid = validity_of(host!(cx), e).is_valid();
    if !valid {
        event::fire(cx, TargetKey::Node(e), "invalid", false, true)?;
    }
    Ok(Value::boolean(valid))
}

fn cv_set_custom_validity(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let message = arg_string(cx, &args, 0)?;
    let h = host!(cx);
    h.forms.set_custom_validity(e, message);
    bump(h);
    Ok(Value::UNDEFINED)
}

fn cv_validation_message(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    let text = {
        let h = host!(cx);
        if !candidate(&h.doc, e) {
            String::new()
        } else {
            let v = validity_of(h, e);
            if v.custom_error {
                h.forms.custom_validity(e).to_string()
            } else if v.value_missing {
                "Please fill out this field.".into()
            } else if v.type_mismatch {
                "Please enter a valid value.".into()
            } else if v.pattern_mismatch {
                "Please match the requested format.".into()
            } else if v.too_long {
                "Please shorten this text.".into()
            } else if v.too_short {
                "Please lengthen this text.".into()
            } else if v.range_underflow {
                "Value must be greater than or equal to the minimum.".into()
            } else if v.range_overflow {
                "Value must be less than or equal to the maximum.".into()
            } else if v.step_mismatch {
                "Please enter a valid value (step).".into()
            } else if v.bad_input {
                "Please enter a number.".into()
            } else {
                String::new()
            }
        }
    };
    Ok(cx.string(&text))
}

fn cv_validity(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let e = this_element(cx, this)?;
    if let Some(&o) = host!(cx).validity_wrappers.get(&e.get()) {
        return Ok(Value::object(o));
    }
    let proto = crate::binding::proto_of(cx, Iface::ValidityState);
    let object = cx.new_host_object(proto, word(TAG_VALIDITY, e.get()), &[]);
    host!(cx).validity_wrappers.insert(e.get(), object);
    Ok(Value::object(object))
}

/// The attributes and methods of constraint validation, shared by the
/// control interfaces.
pub(crate) static CV_ATTRS_VALIDITY: crate::binding::Attr = ro("validity", cv_validity);
pub(crate) static CV_ATTRS_WILL: crate::binding::Attr = ro("willValidate", cv_will_validate);
pub(crate) static CV_ATTRS_MESSAGE: crate::binding::Attr = ro("validationMessage", cv_validation_message);
pub(crate) static CV_CHECK: NativeSpec = op!("checkValidity", 0, cv_check_validity);
pub(crate) static CV_REPORT: NativeSpec = op!("reportValidity", 0, cv_check_validity);
pub(crate) static CV_CUSTOM: NativeSpec = op!("setCustomValidity", 1, cv_set_custom_validity);

fn validity_flag(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let Some((TAG_VALIDITY, id)) = cx.host_data(this).map(split) else {
        return Err(cx.type_error("Illegal invocation"));
    };
    let Some(e) = NodeId::from_raw(id) else {
        return Ok(Value::FALSE);
    };
    let which = args.captured(cx, 0).as_int().unwrap_or(0);
    let v = validity_of(host!(cx), e);
    let flag = match which {
        0 => v.value_missing,
        1 => v.type_mismatch,
        2 => v.pattern_mismatch,
        3 => v.too_long,
        4 => v.too_short,
        5 => v.range_underflow,
        6 => v.range_overflow,
        7 => v.step_mismatch,
        8 => v.bad_input,
        9 => v.custom_error,
        _ => v.is_valid(),
    };
    Ok(Value::boolean(flag))
}

static VALIDITY_FLAG: NativeSpec = NativeSpec::function("", 0, validity_flag);

const VALIDITY_NAMES: &[&str] = &[
    "valueMissing",
    "typeMismatch",
    "patternMismatch",
    "tooLong",
    "tooShort",
    "rangeUnderflow",
    "rangeOverflow",
    "stepMismatch",
    "badInput",
    "customError",
    "valid",
];

pub(crate) static VALIDITY_STATE: Interface = Interface::new("ValidityState", None);

/// Defines the `ValidityState` getters (one native with the flag's index).
pub(crate) fn install(cx: &mut Cx<'_>) {
    let Some(proto) = crate::binding::proto_of(cx, Iface::ValidityState).as_object() else {
        return;
    };
    for (i, name) in VALIDITY_NAMES.iter().enumerate() {
        let get = cx.native_function_with(&VALIDITY_FLAG, &format!("get {name}"), &[Value::int(i as i32)]);
        let key = cx.key(name);
        let _ = cx.define_own_property(
            proto,
            key,
            &feather_js::Descriptor {
                get: Some(Value::object(get)),
                set: Some(Value::UNDEFINED),
                enumerable: Some(true),
                configurable: Some(true),
                ..feather_js::Descriptor::default()
            },
        );
    }
    // The entry list for the prelude's FormData.
    let global = cx.global_object();
    let f = cx.native_function_with(&FORM_ENTRIES, "formEntries", &[]);
    cx.define_value(global, "__featherFormEntries", Value::object(f), feather_js::ATTR_HIDDEN);
    // Constraint validation on every control interface.
    let attrs: [&'static crate::binding::Attr; 3] = [&CV_ATTRS_VALIDITY, &CV_ATTRS_WILL, &CV_ATTRS_MESSAGE];
    for iface in [
        Iface::HTMLInputElement,
        Iface::HTMLButtonElement,
        Iface::HTMLSelectElement,
        Iface::HTMLTextAreaElement,
        Iface::HTMLFieldSetElement,
        Iface::HTMLOutputElement,
        Iface::HTMLObjectElement,
    ] {
        let Some(p) = crate::binding::proto_of(cx, iface).as_object() else {
            continue;
        };
        for attr in attrs {
            crate::binding::define_accessor(cx, p, attr);
        }
        cx.define_functions(p, std::slice::from_ref(&CV_CHECK));
        cx.define_functions(p, std::slice::from_ref(&CV_REPORT));
        cx.define_functions(p, std::slice::from_ref(&CV_CUSTOM));
    }
}


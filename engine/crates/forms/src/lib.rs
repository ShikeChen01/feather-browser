//! Feather engine: HTML5 Form Controls, Text Editing, Constraint Validation,
//! and Form Submission over `feather-dom`, `feather-url`, and `feather-regexp`.
//!
//! This crate is 100% safe Rust (`#![forbid(unsafe_code)]`) with zero
//! third-party dependencies.

#![forbid(unsafe_code)]

pub mod assoc;
pub mod edit;
pub mod submit;
pub mod validate;

use std::collections::HashMap;
use std::fmt;

use feather_dom::{Document, NodeId, NodeKind, atom};

pub use assoc::{
    ButtonType, InputType, form_controls, form_owner, has_datalist_ancestor, is_disabled,
    is_form_associated, is_labelable, is_option_disabled, is_readonly, is_resettable,
    is_select_multiple, is_submit_button, is_submittable, labeled_control, labels_for, option_text,
    option_value, radio_group, select_display_size, select_options, option_select, textarea_default_value,
};
pub use edit::TextEditState;
pub use submit::{
    FormEnctype, FormEntry, FormError, FormMethod, FormSubmission, build_submission,
    build_submission_unvalidated,
    construct_entry_list,
};
pub use validate::{
    PATTERN_STEP_BUDGET, ValidityState, check_form_validity, check_validity, is_valid_email,
    will_validate,
};

use assoc::{
    html_local_name, is_ascii_whitespace, parse_html_int, parse_non_negative_int,
    select_display_size as display_size,
};
use edit::{normalize_lf, strip_line_breaks};
use validate::{parse_html_number, range_default_value, step_number};

/// Errors returned by [`FormState::step_up`] and [`FormState::step_down`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum StepError {
    /// Control is not `<input type="number">` or `<input type="range">`.
    UnsupportedControl,
    /// Control is disabled or readonly.
    NotEditable,
    /// Control specifies `step="any"`, so discrete stepping is disallowed.
    AnyStep,
    /// No valid step value fits between `min` and `max`.
    OutOfRange,
    /// Numeric step arithmetic overflowed representable bounds.
    Overflow,
}

impl fmt::Display for StepError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::UnsupportedControl => "control does not support numeric stepping",
            Self::NotEditable => "control is disabled or readonly",
            Self::AnyStep => "stepping is disallowed when step=\"any\"",
            Self::OutOfRange => "no valid step value within [min, max]",
            Self::Overflow => "numeric step overflow",
        })
    }
}

impl std::error::Error for StepError {}

/// Per-control live user-modified state stored inside [`FormState`].
#[derive(Clone, Debug, Default)]
struct ControlState {
    dirty_value: bool,
    dirty_checkedness: bool,
    text: Option<TextEditState>,
    checked: Option<bool>,
    indeterminate: bool,
    selected_options: Option<Vec<usize>>,
    custom_validity: String,
}

/// Live interactive form state store keyed by [`NodeId`].
///
/// Tracks dirty flags, UTF-8-safe text editors with caret/selection,
/// checkbox/radio checkedness and indeterminate state, `<select>` selected
/// option indices, numeric stepping, custom validity messages, and active
/// keyboard focus with Tab-order cycling.
#[derive(Clone, Debug, Default)]
pub struct FormState {
    controls: HashMap<NodeId, ControlState>,
    focused: Option<NodeId>,
}

impl FormState {
    /// Creates an empty form state store with no focused control.
    pub fn new() -> Self {
        Self::default()
    }

    /// True if `control`'s value has been modified by user or live state edits.
    pub fn is_dirty_value(&self, control: NodeId) -> bool {
        self.controls.get(&control).is_some_and(|c| c.dirty_value)
    }

    /// True if `control`'s checkedness has been modified.
    pub fn is_dirty_checkedness(&self, control: NodeId) -> bool {
        self.controls
            .get(&control)
            .is_some_and(|c| c.dirty_checkedness)
    }

    /// Returns the custom validity message for `control` (`""` if none).
    pub fn custom_validity(&self, control: NodeId) -> &str {
        self.controls
            .get(&control)
            .map_or("", |c| c.custom_validity.as_str())
    }

    /// Sets the custom validity message for `control` (`""` clears the error).
    pub fn set_custom_validity(&mut self, control: NodeId, message: impl Into<String>) {
        self.controls.entry(control).or_default().custom_validity = message.into();
    }

    /// Returns the raw text stored for `control` (including unparsed user text
    /// on `<input type="number">` for `bad_input` validation), falling back to
    /// its sanitized HTML default value.
    pub(crate) fn raw_text_value(&self, doc: &Document, control: NodeId) -> String {
        if let Some(cs) = self.controls.get(&control)
            && let Some(editor) = &cs.text
        {
            return editor.value().to_owned();
        }
        default_control_value(doc, control)
    }

    /// Returns the live HTML value of `control` (`<input>`, `<textarea>`,
    /// `<select>`, `<button>`, `<output>`).
    ///
    /// For `<input type="number">` holding user-typed non-numeric text, returns
    /// `""` per HTML §4.10.5.1.13 (while `check_validity` reports `bad_input`).
    pub fn value(&self, doc: &Document, control: NodeId) -> String {
        match html_local_name(doc, control) {
            Some(atom::SELECT) => {
                let selected = self.selected_options(doc, control);
                selected
                    .first()
                    .map(|&opt| option_value(doc, opt))
                    .unwrap_or_default()
            }
            Some(atom::INPUT) => {
                let ty = InputType::from_element(doc, control);
                let raw = self.raw_text_value(doc, control);
                if ty == InputType::Number && !raw.is_empty() && parse_html_number(&raw).is_none() {
                    String::new()
                } else {
                    raw
                }
            }
            Some(atom::TEXTAREA | atom::BUTTON | atom::OUTPUT) => self.raw_text_value(doc, control),
            _ => String::new(),
        }
    }

    /// Programmatically sets `control`'s text value and marks `dirty_value = true`.
    pub fn set_value(&mut self, doc: &Document, control: NodeId, value: &str) {
        let is_textarea = doc.is_html_element(control, atom::TEXTAREA);
        let is_password = doc.is_html_element(control, atom::INPUT)
            && InputType::from_element(doc, control) == InputType::Password;
        let cs = self.controls.entry(control).or_default();
        let mut editor = if is_password {
            TextEditState::new_password(value)
        } else {
            TextEditState::new(value, is_textarea)
        };
        editor.set_password(is_password);
        cs.text = Some(editor);
        cs.dirty_value = true;
    }

    /// Returns the display text for `control` (masks characters with `'•'` for
    /// `<input type="password">`).
    pub fn display_text(&self, doc: &Document, control: NodeId) -> String {
        if let Some(cs) = self.controls.get(&control)
            && let Some(editor) = &cs.text
        {
            return editor.display_text();
        }
        let raw = default_control_value(doc, control);
        if doc.is_html_element(control, atom::INPUT)
            && InputType::from_element(doc, control) == InputType::Password
        {
            TextEditState::new_password(&raw).display_text()
        } else {
            raw
        }
    }

    /// Returns a reference to an already-initialized [`TextEditState`] for `control`.
    pub fn editor(&self, control: NodeId) -> Option<&TextEditState> {
        self.controls.get(&control).and_then(|c| c.text.as_ref())
    }

    /// Ensures a [`TextEditState`] exists for a text-editable `<input>` or
    /// `<textarea>`, lazily initialized from its DOM default value.
    pub fn ensure_editor(&mut self, doc: &Document, control: NodeId) -> Option<&mut TextEditState> {
        let (multiline, password) = match html_local_name(doc, control) {
            Some(atom::TEXTAREA) => (true, false),
            Some(atom::INPUT) => {
                let ty = InputType::from_element(doc, control);
                if !ty.is_text_editable() {
                    return None;
                }
                (false, ty == InputType::Password)
            }
            _ => return None,
        };
        let cs = self.controls.entry(control).or_default();
        if cs.text.is_none() {
            let initial = default_control_value(doc, control);
            let mut ed = TextEditState::new(&initial, multiline);
            ed.set_password(password);
            cs.text = Some(ed);
        }
        cs.text.as_mut()
    }

    fn can_user_edit_text(&self, doc: &Document, control: NodeId) -> bool {
        if is_disabled(doc, control) || is_readonly(doc, control) {
            return false;
        }
        match html_local_name(doc, control) {
            Some(atom::TEXTAREA) => true,
            Some(atom::INPUT) => InputType::from_element(doc, control).is_text_editable(),
            _ => false,
        }
    }

    fn control_maxlength(doc: &Document, control: NodeId) -> Option<usize> {
        let applies = match html_local_name(doc, control) {
            Some(atom::TEXTAREA) => true,
            Some(atom::INPUT) => {
                InputType::from_element(doc, control).supports_text_length_constraints()
            }
            _ => false,
        };
        if applies {
            parse_non_negative_int(doc.attribute(control, atom::MAXLENGTH))
        } else {
            None
        }
    }

    /// Inserts `s` into `control`'s text editor, honoring `disabled`, `readonly`,
    /// single-line vs multi-line sanitization, and UTF-16 `maxlength`.
    /// Marks `dirty_value = true` when text changes.
    pub fn insert_str(&mut self, doc: &Document, control: NodeId, s: &str) -> bool {
        if !self.can_user_edit_text(doc, control) {
            return false;
        }
        let max_len = Self::control_maxlength(doc, control);
        let changed = self
            .ensure_editor(doc, control)
            .is_some_and(|ed| ed.insert_str(s, max_len));
        if changed {
            self.controls.entry(control).or_default().dirty_value = true;
        }
        changed
    }

    /// Performs Backspace on `control`'s text editor (respects `disabled`/`readonly`).
    pub fn backspace(&mut self, doc: &Document, control: NodeId) -> bool {
        if !self.can_user_edit_text(doc, control) {
            return false;
        }
        let changed = self
            .ensure_editor(doc, control)
            .is_some_and(TextEditState::backspace);
        if changed {
            self.controls.entry(control).or_default().dirty_value = true;
        }
        changed
    }

    /// Performs forward Delete on `control`'s text editor (respects `disabled`/`readonly`).
    pub fn delete_forward(&mut self, doc: &Document, control: NodeId) -> bool {
        if !self.can_user_edit_text(doc, control) {
            return false;
        }
        let changed = self
            .ensure_editor(doc, control)
            .is_some_and(TextEditState::delete_forward);
        if changed {
            self.controls.entry(control).or_default().dirty_value = true;
        }
        changed
    }

    /// Deletes the active selection in `control`'s text editor (respects `disabled`/`readonly`).
    pub fn delete_selection(&mut self, doc: &Document, control: NodeId) -> bool {
        if !self.can_user_edit_text(doc, control) {
            return false;
        }
        let changed = self
            .ensure_editor(doc, control)
            .is_some_and(TextEditState::delete_selection);
        if changed {
            self.controls.entry(control).or_default().dirty_value = true;
        }
        changed
    }

    /// Moves the caret left in `control`'s text editor (allowed even when `readonly`).
    pub fn move_left(&mut self, doc: &Document, control: NodeId, extend_selection: bool) {
        if is_disabled(doc, control) {
            return;
        }
        if let Some(ed) = self.ensure_editor(doc, control) {
            ed.move_left(extend_selection);
        }
    }

    /// Moves the caret right in `control`'s text editor (allowed even when `readonly`).
    pub fn move_right(&mut self, doc: &Document, control: NodeId, extend_selection: bool) {
        if is_disabled(doc, control) {
            return;
        }
        if let Some(ed) = self.ensure_editor(doc, control) {
            ed.move_right(extend_selection);
        }
    }

    /// Moves the caret to line start in `control`'s text editor.
    pub fn move_home(&mut self, doc: &Document, control: NodeId, extend_selection: bool) {
        if is_disabled(doc, control) {
            return;
        }
        if let Some(ed) = self.ensure_editor(doc, control) {
            ed.move_home(extend_selection);
        }
    }

    /// Moves the caret to line end in `control`'s text editor.
    pub fn move_end(&mut self, doc: &Document, control: NodeId, extend_selection: bool) {
        if is_disabled(doc, control) {
            return;
        }
        if let Some(ed) = self.ensure_editor(doc, control) {
            ed.move_end(extend_selection);
        }
    }

    /// Selects all text in `control`'s text editor.
    pub fn select_all(&mut self, doc: &Document, control: NodeId) {
        if is_disabled(doc, control) {
            return;
        }
        if let Some(ed) = self.ensure_editor(doc, control) {
            ed.select_all();
        }
    }

    /// Returns the currently selected text in `control` (`""` if none).
    pub fn selected_text(&self, control: NodeId) -> &str {
        self.editor(control)
            .map_or("", TextEditState::selected_text)
    }

    /// Returns the current caret byte offset in `control`.
    pub fn caret(&self, doc: &Document, control: NodeId) -> usize {
        if let Some(ed) = self.editor(control) {
            ed.caret()
        } else {
            default_control_value(doc, control).len()
        }
    }

    /// Returns the ordered `(start, end)` selection byte range in `control`.
    pub fn selection(&self, doc: &Document, control: NodeId) -> (usize, usize) {
        if let Some(ed) = self.editor(control) {
            ed.selection_range()
        } else {
            let len = default_control_value(doc, control).len();
            (len, len)
        }
    }

    // -----------------------------------------------------------------------
    // Checkboxes & Radio Buttons
    // -----------------------------------------------------------------------

    /// Returns the live checkedness of a checkbox or radio `<input>`.
    pub fn is_checked(&self, doc: &Document, control: NodeId) -> bool {
        if !doc.is_html_element(control, atom::INPUT) {
            return false;
        }
        let ty = InputType::from_element(doc, control);
        if !ty.is_checkable() {
            return false;
        }

        if let Some(cs) = self.controls.get(&control)
            && cs.dirty_checkedness
            && let Some(checked) = cs.checked
        {
            return checked;
        }

        if ty == InputType::Checkbox {
            return doc.has_attribute(control, atom::CHECKED);
        }

        // Radio button without dirty checkedness: check mutual exclusion within
        // its radio button group (HTML §4.10.5.1.16).
        let group = radio_group(doc, control);
        if group.len() <= 1 {
            return doc.has_attribute(control, atom::CHECKED);
        }
        // If another radio in the group was explicitly checked, this untouched
        // radio is unchecked.
        for &r in &group {
            if let Some(cs) = self.controls.get(&r)
                && cs.dirty_checkedness
                && cs.checked == Some(true)
            {
                return r == control;
            }
        }
        // Otherwise, among non-dirty radios with the `checked` attribute, the
        // last one in tree order wins per HTML §4.10.5.1.16.
        let last_default_checked = group
            .iter()
            .copied()
            .rev()
            .find(|&r| {
                let explicitly_unchecked = self
                    .controls
                    .get(&r)
                    .is_some_and(|cs| cs.dirty_checkedness && cs.checked == Some(false));
                !explicitly_unchecked && doc.has_attribute(r, atom::CHECKED)
            });
        last_default_checked == Some(control)
    }

    /// Sets the live checkedness of a checkbox or radio `<input>`.
    ///
    /// When checking a radio button (`checked == true`), automatically unchecks
    /// every other `<input type="radio">` in the same radio button group.
    pub fn set_checked(&mut self, doc: &Document, control: NodeId, checked: bool) {
        if !doc.is_html_element(control, atom::INPUT) {
            return;
        }
        let ty = InputType::from_element(doc, control);
        if !ty.is_checkable() {
            return;
        }
        if ty == InputType::Radio && checked {
            for other in radio_group(doc, control) {
                if other != control {
                    let entry = self.controls.entry(other).or_default();
                    entry.checked = Some(false);
                    entry.dirty_checkedness = true;
                }
            }
        }
        let entry = self.controls.entry(control).or_default();
        entry.checked = Some(checked);
        entry.dirty_checkedness = true;
    }

    /// True if `control` has its `indeterminate` checkbox flag set.
    pub fn is_indeterminate(&self, control: NodeId) -> bool {
        self.controls.get(&control).is_some_and(|c| c.indeterminate)
    }

    /// Sets or clears the `indeterminate` flag on a checkbox control.
    pub fn set_indeterminate(&mut self, control: NodeId, indeterminate: bool) {
        self.controls.entry(control).or_default().indeterminate = indeterminate;
    }

    /// Activates (clicks) `node` per HTML activation semantics:
    ///
    /// - `<label>`: delegates activation & focus to [`labeled_control`].
    /// - `<input type="checkbox">`: toggles `checked` and clears `indeterminate`.
    /// - `<input type="radio">`: sets `checked = true` and unchecks all other
    ///   radios with the same non-empty `name` in the same form owner (or same
    ///   tree if form-less).
    /// - `<input type="reset">` / `<button type="reset">`: resets form owner.
    /// - Other enabled interactive controls: focuses the control.
    ///
    /// Returns the activated control [`NodeId`], or `None` if disabled or not
    /// activatable.
    pub fn activate_control(&mut self, doc: &Document, node: NodeId) -> Option<NodeId> {
        if doc.is_html_element(node, atom::LABEL) {
            let target = labeled_control(doc, node)?;
            if is_disabled(doc, target) {
                return None;
            }
            return self.activate_resolved(doc, target);
        }
        self.activate_resolved(doc, node)
    }

    fn activate_resolved(&mut self, doc: &Document, control: NodeId) -> Option<NodeId> {
        if is_disabled(doc, control) {
            return None;
        }
        match html_local_name(doc, control) {
            Some(atom::INPUT) => {
                let ty = InputType::from_element(doc, control);
                match ty {
                    InputType::Hidden => None,
                    InputType::Checkbox => {
                        let next = !self.is_checked(doc, control);
                        let entry = self.controls.entry(control).or_default();
                        entry.checked = Some(next);
                        entry.dirty_checkedness = true;
                        entry.indeterminate = false;
                        self.focused = Some(control);
                        Some(control)
                    }
                    InputType::Radio => {
                        self.set_checked(doc, control, true);
                        self.focused = Some(control);
                        Some(control)
                    }
                    InputType::Reset => {
                        self.focused = Some(control);
                        if let Some(form) = form_owner(doc, control) {
                            self.reset_form(doc, form);
                        }
                        Some(control)
                    }
                    _ => {
                        self.focused = Some(control);
                        Some(control)
                    }
                }
            }
            Some(atom::BUTTON) => {
                self.focused = Some(control);
                if ButtonType::from_element(doc, control) == ButtonType::Reset
                    && let Some(form) = form_owner(doc, control)
                {
                    self.reset_form(doc, form);
                }
                Some(control)
            }
            Some(atom::TEXTAREA | atom::SELECT) => {
                self.focused = Some(control);
                Some(control)
            }
            Some(atom::METER | atom::OUTPUT | atom::PROGRESS) => Some(control),
            _ => None,
        }
    }

    // -----------------------------------------------------------------------
    // <select> controls
    // -----------------------------------------------------------------------

    /// Returns the sorted indices (into [`select_options`]) of currently
    /// selected `<option>` elements of `select`.
    pub fn selected_option_indices(&self, doc: &Document, select: NodeId) -> Vec<usize> {
        if !doc.is_html_element(select, atom::SELECT) {
            return Vec::new();
        }
        let options = select_options(doc, select);
        if let Some(cs) = self.controls.get(&select)
            && let Some(indices) = &cs.selected_options
        {
            return indices
                .iter()
                .copied()
                .filter(|&i| i < options.len())
                .collect();
        }
        default_selected_indices(doc, select, &options)
    }

    /// Returns the currently selected `<option>` [`NodeId`]s of `select` in
    /// document order.
    pub fn selected_options(&self, doc: &Document, select: NodeId) -> Vec<NodeId> {
        if !doc.is_html_element(select, atom::SELECT) {
            return Vec::new();
        }
        let options = select_options(doc, select);
        self.selected_option_indices(doc, select)
            .into_iter()
            .filter_map(|i| options.get(i).copied())
            .collect()
    }

    /// Selects `option` inside `select`.
    ///
    /// Rejects disabled `<select>`, disabled `<option>`, options inside
    /// `<optgroup disabled>`, or options not belonging to `select`.
    /// For single-select, replaces the selection with `[idx]`.
    /// For `<select multiple>`, adds `idx` to the selected set.
    pub fn select_option(&mut self, doc: &Document, select: NodeId, option: NodeId) -> bool {
        if !doc.is_html_element(select, atom::SELECT)
            || is_disabled(doc, select)
            || is_option_disabled(doc, option)
        {
            return false;
        }
        let options = select_options(doc, select);
        let Some(idx) = options.iter().position(|&o| o == option) else {
            return false;
        };

        if is_select_multiple(doc, select) {
            let mut current = self.selected_option_indices(doc, select);
            if !current.contains(&idx) {
                current.push(idx);
                current.sort_unstable();
            }
            self.controls.entry(select).or_default().selected_options = Some(current);
        } else {
            self.controls.entry(select).or_default().selected_options = Some(vec![idx]);
        }
        true
    }

    /// Deselects `option` inside a `<select multiple>` control.
    pub fn deselect_option(&mut self, doc: &Document, select: NodeId, option: NodeId) -> bool {
        if !is_select_multiple(doc, select) || is_disabled(doc, select) {
            return false;
        }
        let options = select_options(doc, select);
        let Some(idx) = options.iter().position(|&o| o == option) else {
            return false;
        };
        let mut current = self.selected_option_indices(doc, select);
        let before = current.len();
        current.retain(|&i| i != idx);
        self.controls.entry(select).or_default().selected_options = Some(current);
        before != self
            .controls
            .get(&select)
            .and_then(|c| c.selected_options.as_ref())
            .map_or(0, Vec::len)
    }

    /// Sets the selected option indices of `select` as they are, with no
    /// checks (script may select a disabled option); indices past the end
    /// are ignored when read.
    pub fn set_selected_indices(&mut self, select: NodeId, mut indices: Vec<usize>) {
        indices.sort_unstable();
        indices.dedup();
        self.controls.entry(select).or_default().selected_options = Some(indices);
    }

    /// Toggles `option` inside a `<select multiple>`, or selects it on a
    /// single `<select>`.
    pub fn toggle_option(&mut self, doc: &Document, select: NodeId, option: NodeId) -> bool {
        if !doc.is_html_element(select, atom::SELECT)
            || is_disabled(doc, select)
            || is_option_disabled(doc, option)
        {
            return false;
        }
        if !is_select_multiple(doc, select) {
            return self.select_option(doc, select, option);
        }
        let options = select_options(doc, select);
        let Some(idx) = options.iter().position(|&o| o == option) else {
            return false;
        };
        let mut current = self.selected_option_indices(doc, select);
        if let Some(pos) = current.iter().position(|&i| i == idx) {
            current.remove(pos);
        } else {
            current.push(idx);
            current.sort_unstable();
        }
        self.controls.entry(select).or_default().selected_options = Some(current);
        true
    }

    // -----------------------------------------------------------------------
    // Number & Range stepping
    // -----------------------------------------------------------------------

    /// Steps `<input type="number|range">` up by `n` steps (default `1`).
    pub fn step_up(&mut self, doc: &Document, control: NodeId, n: i64) -> Result<String, StepError> {
        self.step_by(doc, control, i128::from(n))
    }

    /// Steps `<input type="number|range">` down by `n` steps (default `1`).
    pub fn step_down(
        &mut self,
        doc: &Document,
        control: NodeId,
        n: i64,
    ) -> Result<String, StepError> {
        self.step_by(doc, control, -i128::from(n))
    }

    fn step_by(&mut self, doc: &Document, control: NodeId, steps: i128) -> Result<String, StepError> {
        if !doc.is_html_element(control, atom::INPUT)
            || !InputType::from_element(doc, control).is_numeric()
        {
            return Err(StepError::UnsupportedControl);
        }
        if is_disabled(doc, control) || is_readonly(doc, control) {
            return Err(StepError::NotEditable);
        }
        let current = self.raw_text_value(doc, control);
        let next = step_number(doc, control, &current, steps)?;
        self.set_value(doc, control, &next);
        Ok(next)
    }

    // -----------------------------------------------------------------------
    // Focus management & Tab-order cycling
    // -----------------------------------------------------------------------

    /// The currently focused node, if any.
    pub fn focused(&self) -> Option<NodeId> {
        self.focused
    }

    /// Focuses `node` if it is focusable (including `tabindex="-1"`, excluding
    /// disabled/hidden/inert elements). Returns `true` if focus was set.
    pub fn focus(&mut self, doc: &Document, node: NodeId) -> bool {
        if !is_focusable(doc, node) {
            return false;
        }
        self.focused = Some(node);
        true
    }

    /// Clears the active focus.
    pub fn blur(&mut self) {
        self.focused = None;
    }

    /// Advances focus to the next element in HTML sequential Tab order
    /// (respecting `tabindex`, `disabled`, `hidden`, and `inert`).
    pub fn next_focusable(&mut self, doc: &Document) -> Option<NodeId> {
        let order = focusable_order(doc);
        if order.is_empty() {
            self.focused = None;
            return None;
        }
        let next = match self.focused {
            Some(curr) => match order.iter().position(|&n| n == curr) {
                Some(idx) => order[(idx + 1) % order.len()],
                None => order[0],
            },
            None => order[0],
        };
        self.focused = Some(next);
        Some(next)
    }

    /// Moves focus backward to the previous element in HTML sequential Tab order
    /// (Shift+Tab), wrapping around to the last focusable element.
    pub fn prev_focusable(&mut self, doc: &Document) -> Option<NodeId> {
        let order = focusable_order(doc);
        if order.is_empty() {
            self.focused = None;
            return None;
        }
        let prev = match self.focused {
            Some(curr) => match order.iter().position(|&n| n == curr) {
                Some(idx) => order[(idx + order.len() - 1) % order.len()],
                None => order[order.len() - 1],
            },
            None => order[order.len() - 1],
        };
        self.focused = Some(prev);
        Some(prev)
    }

    // -----------------------------------------------------------------------
    // Form Reset
    // -----------------------------------------------------------------------

    /// Resets every resettable control owned by `form` back to its HTML
    /// attribute defaults, clearing dirty flags, edited text, checkedness,
    /// indeterminate state, and selected `<option>` overrides (HTML §4.10.21.4).
    pub fn reset_form(&mut self, doc: &Document, form: NodeId) {
        if !doc.is_html_element(form, atom::FORM) {
            return;
        }
        for control in form_controls(doc, form) {
            if !is_resettable(doc, control) {
                continue;
            }
            if let Some(cs) = self.controls.get_mut(&control) {
                cs.dirty_value = false;
                cs.dirty_checkedness = false;
                cs.text = None;
                cs.checked = None;
                cs.indeterminate = false;
                cs.selected_options = None;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Internal helpers for defaults and sequential focus order
// ---------------------------------------------------------------------------

fn default_control_value(doc: &Document, control: NodeId) -> String {
    match html_local_name(doc, control) {
        Some(atom::TEXTAREA) => textarea_default_value(doc, control),
        Some(atom::BUTTON) => doc.attribute(control, atom::VALUE).unwrap_or("").to_owned(),
        Some(atom::OUTPUT) => {
            let mut raw = String::new();
            for child in doc.children(control) {
                if doc.kind(child) == NodeKind::Text
                    && let Some(t) = doc.text(child)
                    && raw.try_reserve(t.len()).is_ok()
                {
                    raw.push_str(t);
                }
            }
            raw
        }
        Some(atom::INPUT) => {
            let ty = InputType::from_element(doc, control);
            match ty {
                InputType::Checkbox | InputType::Radio => doc
                    .attribute(control, atom::VALUE)
                    .unwrap_or("on")
                    .to_owned(),
                InputType::Number => doc
                    .attribute(control, atom::VALUE)
                    .filter(|v| parse_html_number(v).is_some())
                    .unwrap_or("")
                    .to_owned(),
                InputType::Range => match doc.attribute(control, atom::VALUE) {
                    Some(v) if parse_html_number(v).is_some() => v.to_owned(),
                    _ => range_default_value(doc, control),
                },
                InputType::Color => match doc.attribute(control, atom::VALUE) {
                    Some(v) if is_valid_simple_color(v) => v.to_ascii_lowercase(),
                    _ => "#000000".to_owned(),
                },
                InputType::Url | InputType::Email => {
                    let raw = doc.attribute(control, atom::VALUE).unwrap_or("");
                    strip_line_breaks(raw)
                        .trim_matches(is_ascii_whitespace)
                        .to_owned()
                }
                InputType::Text | InputType::Search | InputType::Tel | InputType::Password => {
                    let raw = doc.attribute(control, atom::VALUE).unwrap_or("");
                    strip_line_breaks(raw)
                }
                InputType::Hidden
                | InputType::Date
                | InputType::Month
                | InputType::Week
                | InputType::Time
                | InputType::DatetimeLocal
                | InputType::File
                | InputType::Submit
                | InputType::Image
                | InputType::Reset
                | InputType::Button => doc.attribute(control, atom::VALUE).unwrap_or("").to_owned(),
            }
        }
        _ => normalize_lf(doc.attribute(control, atom::VALUE).unwrap_or("")),
    }
}

fn is_valid_simple_color(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() == 7 && bytes[0] == b'#' && bytes[1..].iter().all(u8::is_ascii_hexdigit)
}

fn default_selected_indices(doc: &Document, select: NodeId, options: &[NodeId]) -> Vec<usize> {
    if options.is_empty() {
        return Vec::new();
    }
    let multiple = is_select_multiple(doc, select);
    let mut selected = Vec::new();
    for (idx, &opt) in options.iter().enumerate() {
        if doc.has_attribute(opt, atom::SELECTED) {
            selected.push(idx);
        }
    }
    if multiple {
        return selected;
    }
    // Single-select: if multiple `<option selected>` exist, the last one wins.
    if let Some(&last) = selected.last() {
        return vec![last];
    }
    // If none have `selected` and display size <= 1, select the first non-disabled option.
    if display_size(doc, select) <= 1
        && let Some(first_enabled) = options
            .iter()
            .position(|&opt| !is_option_disabled(doc, opt))
    {
        return vec![first_enabled];
    }
    Vec::new()
}

fn is_hidden_or_inert(doc: &Document, node: NodeId) -> bool {
    let limit = doc.node_count().saturating_add(1);
    let mut curr = Some(node);
    let mut steps = 0;
    while let Some(el) = curr {
        if steps >= limit {
            break;
        }
        steps += 1;
        if doc.has_attribute(el, atom::HIDDEN) || doc.has_attribute(el, atom::INERT) {
            return true;
        }
        curr = doc.parent(el);
    }
    false
}

fn is_natively_focusable(doc: &Document, node: NodeId) -> bool {
    match html_local_name(doc, node) {
        Some(atom::INPUT) => InputType::from_element(doc, node) != InputType::Hidden,
        Some(atom::BUTTON | atom::SELECT | atom::TEXTAREA | atom::IFRAME) => true,
        Some(atom::A | atom::AREA) => doc.has_attribute(node, atom::HREF),
        Some(atom::SUMMARY) => doc.parent(node).is_some_and(|p| {
            doc.is_html_element(p, atom::DETAILS)
                && doc
                    .children(p)
                    .find(|&c| doc.is_html_element(c, atom::SUMMARY))
                    == Some(node)
        }),
        Some(_) => doc
            .attribute(node, atom::CONTENTEDITABLE)
            .is_some_and(|v| !v.eq_ignore_ascii_case("false")),
        None => false,
    }
}

fn is_focusable(doc: &Document, node: NodeId) -> bool {
    if doc.kind(node) != NodeKind::Element {
        return false;
    }
    if is_disabled(doc, node) || is_hidden_or_inert(doc, node) || has_datalist_ancestor(doc, node) {
        return false;
    }
    parse_html_int(doc.attribute(node, atom::TABINDEX)).is_some() || is_natively_focusable(doc, node)
}

/// Returns all sequentially Tab-focusable elements in `doc` ordered per HTML
/// §6.6.3: positive `tabindex` ascending (ties in document tree order),
/// followed by `tabindex == 0` / natively focusable elements in tree order.
/// Elements with negative `tabindex`, `disabled`, `hidden`, or `inert` are
/// excluded.
pub fn focusable_order(doc: &Document) -> Vec<NodeId> {
    let root = doc.root();
    let limit = doc.node_count().saturating_add(1);
    let mut positive: Vec<(i32, usize, NodeId)> = Vec::new();
    let mut zero: Vec<NodeId> = Vec::new();

    let mut stack = Vec::new();
    if let Some(first) = doc.first_child(root) {
        stack.push(first);
    }
    let mut order_idx = 0usize;
    let mut steps = 0usize;
    while let Some(curr) = stack.pop() {
        if steps >= limit {
            break;
        }
        steps += 1;

        if let Some(sib) = doc.next_sibling(curr) {
            stack.push(sib);
        }

        if doc.kind(curr) == NodeKind::Element {
            // Skip entire hidden/inert/datalist subtrees.
            if doc.has_attribute(curr, atom::HIDDEN)
                || doc.has_attribute(curr, atom::INERT)
                || doc.is_html_element(curr, atom::DATALIST)
            {
                continue;
            }

            if !is_disabled(doc, curr) {
                match parse_html_int(doc.attribute(curr, atom::TABINDEX)) {
                    Some(ti) if ti > 0 => {
                        positive.push((ti, order_idx, curr));
                        order_idx += 1;
                    }
                    Some(0) => {
                        zero.push(curr);
                        order_idx += 1;
                    }
                    Some(_) => {
                        // Negative tabindex: programmatically focusable only, skipped in Tab order.
                    }
                    None => {
                        if is_natively_focusable(doc, curr) {
                            zero.push(curr);
                            order_idx += 1;
                        }
                    }
                }
            }
        }

        if let Some(child) = doc.first_child(curr) {
            stack.push(child);
        }
    }

    positive.sort_by_key(|&(ti, ord, _)| (ti, ord));
    let mut result = Vec::new();
    let _ = result.try_reserve(positive.len() + zero.len());
    result.extend(positive.into_iter().map(|(_, _, id)| id));
    result.extend(zero);
    result
}

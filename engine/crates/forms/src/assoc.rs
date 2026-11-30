//! Form ownership, `<label>` association, disabled state, and element classification
//! per the WHATWG HTML Living Standard (§4.10).

use feather_dom::{Document, Namespace, NodeId, NodeKind, atom};

/// Standard HTML `<input type="...">` states (HTML §4.10.5).
///
/// Missing or unrecognized attribute values default to [`InputType::Text`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum InputType {
    Hidden,
    #[default]
    Text,
    Search,
    Tel,
    Url,
    Email,
    Password,
    Date,
    Month,
    Week,
    Time,
    DatetimeLocal,
    Number,
    Range,
    Color,
    Checkbox,
    Radio,
    File,
    Submit,
    Image,
    Reset,
    Button,
}

impl InputType {
    /// Parses an HTML `<input>` `type` attribute value (ASCII case-insensitive),
    /// falling back to [`InputType::Text`] for unknown values.
    pub fn parse(value: &str) -> Self {
        if value.eq_ignore_ascii_case("hidden") {
            Self::Hidden
        } else if value.eq_ignore_ascii_case("text") {
            Self::Text
        } else if value.eq_ignore_ascii_case("search") {
            Self::Search
        } else if value.eq_ignore_ascii_case("tel") {
            Self::Tel
        } else if value.eq_ignore_ascii_case("url") {
            Self::Url
        } else if value.eq_ignore_ascii_case("email") {
            Self::Email
        } else if value.eq_ignore_ascii_case("password") {
            Self::Password
        } else if value.eq_ignore_ascii_case("date") {
            Self::Date
        } else if value.eq_ignore_ascii_case("month") {
            Self::Month
        } else if value.eq_ignore_ascii_case("week") {
            Self::Week
        } else if value.eq_ignore_ascii_case("time") {
            Self::Time
        } else if value.eq_ignore_ascii_case("datetime-local") {
            Self::DatetimeLocal
        } else if value.eq_ignore_ascii_case("number") {
            Self::Number
        } else if value.eq_ignore_ascii_case("range") {
            Self::Range
        } else if value.eq_ignore_ascii_case("color") {
            Self::Color
        } else if value.eq_ignore_ascii_case("checkbox") {
            Self::Checkbox
        } else if value.eq_ignore_ascii_case("radio") {
            Self::Radio
        } else if value.eq_ignore_ascii_case("file") {
            Self::File
        } else if value.eq_ignore_ascii_case("submit") {
            Self::Submit
        } else if value.eq_ignore_ascii_case("image") {
            Self::Image
        } else if value.eq_ignore_ascii_case("reset") {
            Self::Reset
        } else if value.eq_ignore_ascii_case("button") {
            Self::Button
        } else {
            Self::Text
        }
    }

    /// Reads the `type` attribute from `node`, defaulting to [`InputType::Text`].
    pub fn from_element(doc: &Document, node: NodeId) -> Self {
        doc.attribute(node, atom::TYPE)
            .map(Self::parse)
            .unwrap_or(Self::Text)
    }

    /// Canonical lowercase keyword name for this input type.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hidden => "hidden",
            Self::Text => "text",
            Self::Search => "search",
            Self::Tel => "tel",
            Self::Url => "url",
            Self::Email => "email",
            Self::Password => "password",
            Self::Date => "date",
            Self::Month => "month",
            Self::Week => "week",
            Self::Time => "time",
            Self::DatetimeLocal => "datetime-local",
            Self::Number => "number",
            Self::Range => "range",
            Self::Color => "color",
            Self::Checkbox => "checkbox",
            Self::Radio => "radio",
            Self::File => "file",
            Self::Submit => "submit",
            Self::Image => "image",
            Self::Reset => "reset",
            Self::Button => "button",
        }
    }

    /// True for button input types (`submit`, `image`, `reset`, `button`).
    pub const fn is_button(self) -> bool {
        matches!(self, Self::Submit | Self::Image | Self::Reset | Self::Button)
    }

    /// True for submit button input types (`submit`, `image`).
    pub const fn is_submit_button(self) -> bool {
        matches!(self, Self::Submit | Self::Image)
    }

    /// True for checkable input types (`checkbox`, `radio`).
    pub const fn is_checkable(self) -> bool {
        matches!(self, Self::Checkbox | Self::Radio)
    }

    /// True if an `<input>` of this type is labelable (all except `hidden`).
    pub const fn is_labelable(self) -> bool {
        !matches!(self, Self::Hidden)
    }

    /// True if `minlength` and `maxlength` apply to this input type.
    pub const fn supports_text_length_constraints(self) -> bool {
        matches!(
            self,
            Self::Text | Self::Search | Self::Url | Self::Tel | Self::Email | Self::Password
        )
    }

    /// True if the `pattern` attribute applies to this input type.
    pub const fn supports_pattern(self) -> bool {
        matches!(
            self,
            Self::Text | Self::Search | Self::Url | Self::Tel | Self::Email | Self::Password
        )
    }

    /// True if the `readonly` attribute applies to this input type.
    pub const fn supports_readonly(self) -> bool {
        matches!(
            self,
            Self::Text
                | Self::Search
                | Self::Url
                | Self::Tel
                | Self::Email
                | Self::Password
                | Self::Date
                | Self::Month
                | Self::Week
                | Self::Time
                | Self::DatetimeLocal
                | Self::Number
        )
    }

    /// True if the `required` attribute applies to this input type.
    pub const fn supports_required(self) -> bool {
        matches!(
            self,
            Self::Text
                | Self::Search
                | Self::Url
                | Self::Tel
                | Self::Email
                | Self::Password
                | Self::Date
                | Self::Month
                | Self::Week
                | Self::Time
                | Self::DatetimeLocal
                | Self::Number
                | Self::Checkbox
                | Self::Radio
                | Self::File
        )
    }

    /// True for numeric input types (`number`, `range`).
    pub const fn is_numeric(self) -> bool {
        matches!(self, Self::Number | Self::Range)
    }

    /// True for input types that support interactive text editing.
    pub const fn is_text_editable(self) -> bool {
        matches!(
            self,
            Self::Text
                | Self::Search
                | Self::Tel
                | Self::Url
                | Self::Email
                | Self::Password
                | Self::Number
                | Self::Date
                | Self::Month
                | Self::Week
                | Self::Time
                | Self::DatetimeLocal
                | Self::Color
        )
    }
}

/// HTML `<button type="...">` states (HTML §4.10.6).
///
/// Missing or unrecognized attribute values default to [`ButtonType::Submit`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum ButtonType {
    #[default]
    Submit,
    Reset,
    Button,
}

impl ButtonType {
    /// Parses a `<button>` `type` attribute value (ASCII case-insensitive),
    /// defaulting to [`ButtonType::Submit`].
    pub fn parse(value: &str) -> Self {
        if value.eq_ignore_ascii_case("reset") {
            Self::Reset
        } else if value.eq_ignore_ascii_case("button") {
            Self::Button
        } else {
            Self::Submit
        }
    }

    /// Reads the `type` attribute from a `<button>` element. With no
    /// valid `type`, a button with a `command` or `commandfor` attribute
    /// is a plain button (the Auto state), otherwise a submit button.
    pub fn from_element(doc: &Document, node: NodeId) -> Self {
        let valid = doc.attribute(node, atom::TYPE).filter(|v| {
            ["submit", "reset", "button"].iter().any(|t| v.eq_ignore_ascii_case(t))
        });
        match valid {
            Some(v) => Self::parse(v),
            None => {
                let commands = ["command", "commandfor"].iter().any(|name| {
                    doc.lookup_atom(name).is_some_and(|a| doc.has_attribute(node, a))
                });
                if commands { Self::Button } else { Self::Submit }
            }
        }
    }
}

#[inline]
pub(crate) fn is_ascii_whitespace(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\x0C' | '\r' | ' ')
}

#[inline]
pub(crate) fn html_local_name(doc: &Document, node: NodeId) -> Option<feather_dom::Atom> {
    if doc.known_namespace(node) != Some(Namespace::Html) {
        return None;
    }
    doc.element_name(node).map(|e| e.local)
}

/// Returns the topmost ancestor of `node` (its tree root), bounded by `doc.node_count()`.
pub(crate) fn tree_root(doc: &Document, node: NodeId) -> NodeId {
    if doc.is_connected(node) {
        return doc.root();
    }
    let limit = doc.node_count().saturating_add(1);
    let mut curr = node;
    for _ in 0..limit {
        match doc.parent(curr) {
            Some(parent) => curr = parent,
            None => break,
        }
    }
    curr
}

/// Finds the first element in `root`'s tree (in document pre-order) whose `id`
/// attribute equals `id`. Uses `Document::element_by_id` when connected.
pub(crate) fn find_element_by_id_in_tree(
    doc: &Document,
    reference: NodeId,
    id: &str,
) -> Option<NodeId> {
    if id.is_empty() {
        return None;
    }
    if doc.is_connected(reference) {
        return doc.element_by_id(id);
    }
    let root = tree_root(doc, reference);
    let limit = doc.node_count().saturating_add(1);
    let mut stack = Vec::new();
    stack.push(root);
    let mut steps = 0;
    while let Some(curr) = stack.pop() {
        if steps >= limit {
            break;
        }
        steps += 1;
        if doc.kind(curr) == NodeKind::Element && doc.attribute(curr, atom::ID) == Some(id) {
            return Some(curr);
        }
        if let Some(sib) = doc.next_sibling(curr)
            && curr != root
        {
            stack.push(sib);
        }
        if let Some(child) = doc.first_child(curr) {
            stack.push(child);
        }
    }
    None
}

/// True if `node` is an HTML form-associated element (`button`, `fieldset`,
/// `input`, `object`, `output`, `select`, `textarea`).
pub fn is_form_associated(doc: &Document, node: NodeId) -> bool {
    matches!(
        html_local_name(doc, node),
        Some(
            atom::BUTTON
                | atom::FIELDSET
                | atom::INPUT
                | atom::OBJECT
                | atom::OUTPUT
                | atom::SELECT
                | atom::TEXTAREA
        )
    )
}

/// True if `node` is an HTML submittable element (`button`, `input`, `object`,
/// `select`, `textarea`).
pub fn is_submittable(doc: &Document, node: NodeId) -> bool {
    matches!(
        html_local_name(doc, node),
        Some(atom::BUTTON | atom::INPUT | atom::OBJECT | atom::SELECT | atom::TEXTAREA)
    )
}

/// True if `node` is an HTML resettable element (`input`, `output`, `select`,
/// `textarea`).
pub fn is_resettable(doc: &Document, node: NodeId) -> bool {
    matches!(
        html_local_name(doc, node),
        Some(atom::INPUT | atom::OUTPUT | atom::SELECT | atom::TEXTAREA)
    )
}

/// True if `node` is an HTML labelable element (`button`, `input[type!=hidden]`,
/// `meter`, `output`, `progress`, `select`, `textarea`).
pub fn is_labelable(doc: &Document, node: NodeId) -> bool {
    match html_local_name(doc, node) {
        Some(
            atom::BUTTON
            | atom::METER
            | atom::OUTPUT
            | atom::PROGRESS
            | atom::SELECT
            | atom::TEXTAREA,
        ) => true,
        Some(atom::INPUT) => InputType::from_element(doc, node).is_labelable(),
        _ => false,
    }
}

/// True if `node` is a submit button (`<button type="submit">` or
/// `<input type="submit|image">`).
pub fn is_submit_button(doc: &Document, node: NodeId) -> bool {
    match html_local_name(doc, node) {
        Some(atom::BUTTON) => ButtonType::from_element(doc, node) == ButtonType::Submit,
        Some(atom::INPUT) => InputType::from_element(doc, node).is_submit_button(),
        _ => false,
    }
}

/// True if `control` has an effective `readonly` attribute (applies to
/// `<textarea>` and text/date/number `<input>` types).
pub fn is_readonly(doc: &Document, control: NodeId) -> bool {
    match html_local_name(doc, control) {
        Some(atom::TEXTAREA) => doc.has_attribute(control, atom::READONLY),
        Some(atom::INPUT) => {
            InputType::from_element(doc, control).supports_readonly()
                && doc.has_attribute(control, atom::READONLY)
        }
        _ => false,
    }
}

/// True if `node` has an HTML `<datalist>` ancestor.
pub fn has_datalist_ancestor(doc: &Document, node: NodeId) -> bool {
    let limit = doc.node_count().saturating_add(1);
    let mut curr = doc.parent(node);
    let mut steps = 0;
    while let Some(anc) = curr {
        if steps >= limit {
            break;
        }
        steps += 1;
        if doc.is_html_element(anc, atom::DATALIST) {
            return true;
        }
        curr = doc.parent(anc);
    }
    false
}

/// Determines the form owner of `control` per HTML §4.10.18.3.
///
/// If `control` is a connected form-associated element with a `form` attribute,
/// resolves `form="id"` via `doc.element_by_id` and returns it only if the
/// target is an HTML `<form>` element (returning `None` otherwise, without
/// falling back to an ancestor `<form>`). Otherwise returns the nearest
/// ancestor HTML `<form>` element, if any.
pub fn form_owner(doc: &Document, control: NodeId) -> Option<NodeId> {
    if !is_form_associated(doc, control) {
        return None;
    }

    if doc.is_connected(control)
        && let Some(form_id) = doc.attribute(control, atom::FORM)
    {
        return doc
            .element_by_id(form_id)
            .filter(|&target| doc.is_html_element(target, atom::FORM));
    }

    let limit = doc.node_count().saturating_add(1);
    let mut curr = doc.parent(control);
    let mut steps = 0;
    while let Some(anc) = curr {
        if steps >= limit {
            break;
        }
        steps += 1;
        if doc.is_html_element(anc, atom::FORM) {
            return Some(anc);
        }
        curr = doc.parent(anc);
    }
    None
}

/// True if an `<option>` element is disabled (has `disabled` attribute or is a
/// child of an `<optgroup disabled>`).
pub fn is_option_disabled(doc: &Document, option: NodeId) -> bool {
    if !doc.is_html_element(option, atom::OPTION) {
        return false;
    }
    if doc.has_attribute(option, atom::DISABLED) {
        return true;
    }
    if let Some(parent) = doc.parent(option)
        && doc.is_html_element(parent, atom::OPTGROUP)
        && doc.has_attribute(parent, atom::DISABLED)
    {
        return true;
    }
    false
}

/// True if `control` is disabled per HTML §4.10.18.5.
///
/// A form control (`button`, `input`, `select`, `textarea`, `fieldset`) is
/// disabled if it carries the `disabled` attribute OR is a descendant of a
/// `<fieldset disabled>` element and is NOT a descendant of that fieldset's
/// first `<legend>` element child. Also supports `<option>` and `<optgroup>`.
pub fn is_disabled(doc: &Document, control: NodeId) -> bool {
    let Some(local) = html_local_name(doc, control) else {
        return false;
    };
    match local {
        atom::OPTION => return is_option_disabled(doc, control),
        atom::OPTGROUP => return doc.has_attribute(control, atom::DISABLED),
        atom::BUTTON | atom::INPUT | atom::SELECT | atom::TEXTAREA | atom::FIELDSET => {}
        _ => return false,
    }

    if doc.has_attribute(control, atom::DISABLED) {
        return true;
    }

    let limit = doc.node_count().saturating_add(1);
    let mut child_on_path = control;
    let mut curr = doc.parent(control);
    let mut steps = 0;
    while let Some(parent) = curr {
        if steps >= limit {
            break;
        }
        steps += 1;
        if doc.is_html_element(parent, atom::FIELDSET)
            && doc.has_attribute(parent, atom::DISABLED)
        {
            let first_legend = doc
                .children(parent)
                .find(|&c| doc.is_html_element(c, atom::LEGEND));
            if first_legend != Some(child_on_path) {
                return true;
            }
        }
        child_on_path = parent;
        curr = doc.parent(parent);
    }
    false
}

/// Returns the labeled control of an HTML `<label>` element (HTML §4.10.4).
///
/// If the `<label>` has a `for` attribute, resolves the first element in the
/// same tree with matching `id` and returns it iff it is labelable (returning
/// `None` otherwise, without falling back to descendants). Otherwise returns
/// the first labelable descendant element in tree order.
pub fn labeled_control(doc: &Document, label: NodeId) -> Option<NodeId> {
    if !doc.is_html_element(label, atom::LABEL) {
        return None;
    }

    if let Some(for_id) = doc.attribute(label, atom::FOR) {
        return find_element_by_id_in_tree(doc, label, for_id)
            .filter(|&target| is_labelable(doc, target));
    }

    // No `for` attribute: find first labelable descendant in pre-order.
    let limit = doc.node_count().saturating_add(1);
    let mut stack = Vec::new();
    if let Some(first) = doc.first_child(label) {
        stack.push(first);
    }
    let mut steps = 0;
    while let Some(curr) = stack.pop() {
        if steps >= limit {
            break;
        }
        steps += 1;
        if is_labelable(doc, curr) {
            return Some(curr);
        }
        if let Some(sib) = doc.next_sibling(curr) {
            stack.push(sib);
        }
        if let Some(child) = doc.first_child(curr) {
            stack.push(child);
        }
    }
    None
}

/// Returns all HTML `<label>` elements in document tree order that are
/// associated with `control` (HTML §4.10.4).
pub fn labels_for(doc: &Document, control: NodeId) -> Vec<NodeId> {
    if !is_labelable(doc, control) {
        return Vec::new();
    }

    let control_id = doc.attribute(control, atom::ID).filter(|s| !s.is_empty());
    let matches_first_id = control_id
        .and_then(|id| find_element_by_id_in_tree(doc, control, id))
        == Some(control);

    // Collect ancestor `<label>` elements of `control` (without a `for` attribute)
    // whose first labelable descendant is `control`.
    let limit = doc.node_count().saturating_add(1);
    let mut wrapping_labels = Vec::new();
    let mut anc = doc.parent(control);
    let mut steps = 0;
    while let Some(node) = anc {
        if steps >= limit {
            break;
        }
        steps += 1;
        if doc.is_html_element(node, atom::LABEL)
            && !doc.has_attribute(node, atom::FOR)
            && labeled_control(doc, node) == Some(control)
        {
            wrapping_labels.push(node);
        }
        anc = doc.parent(node);
    }

    if !matches_first_id && wrapping_labels.is_empty() {
        return Vec::new();
    }

    let root = tree_root(doc, control);
    let mut result = Vec::new();
    let mut stack = Vec::new();
    stack.push(root);
    let mut walk_steps = 0;
    while let Some(curr) = stack.pop() {
        if walk_steps >= limit {
            break;
        }
        walk_steps += 1;
        if doc.is_html_element(curr, atom::LABEL) {
            if let Some(for_val) = doc.attribute(curr, atom::FOR) {
                if matches_first_id && Some(for_val) == control_id {
                    result.push(curr);
                }
            } else if wrapping_labels.contains(&curr) {
                result.push(curr);
            }
        }
        if let Some(sib) = doc.next_sibling(curr)
            && curr != root
        {
            stack.push(sib);
        }
        if let Some(child) = doc.first_child(curr) {
            stack.push(child);
        }
    }
    result
}

/// Returns all form-associated elements owned by `form` in document tree order.
pub fn form_controls(doc: &Document, form: NodeId) -> Vec<NodeId> {
    if !doc.is_html_element(form, atom::FORM) {
        return Vec::new();
    }
    let root = tree_root(doc, form);
    let limit = doc.node_count().saturating_add(1);
    let mut out = Vec::new();
    let mut stack = Vec::new();
    stack.push(root);
    let mut steps = 0;
    while let Some(curr) = stack.pop() {
        if steps >= limit {
            break;
        }
        steps += 1;
        if is_form_associated(doc, curr) && form_owner(doc, curr) == Some(form) {
            out.push(curr);
        }
        if let Some(sib) = doc.next_sibling(curr)
            && curr != root
        {
            stack.push(sib);
        }
        if let Some(child) = doc.first_child(curr) {
            stack.push(child);
        }
    }
    out
}

/// Returns all `<option>` elements belonging to a `<select>` element in tree
/// order (direct `<option>` children and `<option>` children of direct
/// `<optgroup>` children, per HTML §4.10.7).
pub fn select_options(doc: &Document, select: NodeId) -> Vec<NodeId> {
    if !doc.is_html_element(select, atom::SELECT) {
        return Vec::new();
    }
    // The option descendants in tree order, through optgroups and other
    // wrappers (a customizable select), but not inside a nested select,
    // datalist or option.
    let mut options = Vec::new();
    let limit = doc.node_count().saturating_add(1);
    let mut stack: Vec<NodeId> = doc.children(select).collect();
    stack.reverse();
    while let Some(node) = stack.pop() {
        if options.len() > limit {
            break;
        }
        if doc.is_html_element(node, atom::OPTION) {
            if option_select(doc, node) == Some(select) {
                options.push(node);
            }
            continue;
        }
        if blocks_options(doc, node) {
            continue;
        }
        let mark = stack.len();
        stack.extend(doc.children(node));
        stack[mark..].reverse();
    }
    options
}

/// Elements whose option descendants are not their select's options.
fn blocks_options(doc: &Document, node: NodeId) -> bool {
    [atom::SELECT, atom::DATALIST, atom::HR, atom::OPTION].iter().any(|&n| doc.is_html_element(node, n))
        || doc.lookup_atom("selectedcontent").is_some_and(|a| doc.is_html_element(node, a))
}

/// The select an option belongs to: its nearest select ancestor, unless a
/// datalist, hr, option or selectedcontent element, or a second optgroup,
/// comes first.
pub fn option_select(doc: &Document, option: NodeId) -> Option<NodeId> {
    let limit = doc.node_count().saturating_add(1);
    let mut at = doc.parent(option);
    let mut steps = 0;
    let mut optgroups = 0;
    while let Some(node) = at {
        steps += 1;
        if steps > limit {
            return None;
        }
        if doc.is_html_element(node, atom::SELECT) {
            return Some(node);
        }
        if doc.is_html_element(node, atom::OPTGROUP) {
            optgroups += 1;
            if optgroups > 1 {
                return None;
            }
        } else if blocks_options(doc, node) {
            return None;
        }
        at = doc.parent(node);
    }
    None
}

/// True if `select` is an HTML `<select>` with the `multiple` attribute.
pub fn is_select_multiple(doc: &Document, select: NodeId) -> bool {
    doc.is_html_element(select, atom::SELECT) && doc.has_attribute(select, atom::MULTIPLE)
}

/// Display size of a `<select>` element per HTML §4.10.7 (positive `size`
/// attribute if valid, else `4` if `multiple`, else `1`).
pub fn select_display_size(doc: &Document, select: NodeId) -> usize {
    if let Some(size) = parse_non_negative_int(doc.attribute(select, atom::SIZE))
        && size > 0
    {
        return size;
    }
    if is_select_multiple(doc, select) {
        4
    } else {
        1
    }
}

/// Collects the stripped-and-collapsed text of an `<option>` element
/// (`HTMLOptionElement.text`, HTML §4.10.10).
pub fn option_text(doc: &Document, option: NodeId) -> String {
    let limit = doc.node_count().saturating_add(1);
    let mut raw = String::new();
    let mut stack = Vec::new();
    if let Some(first) = doc.first_child(option) {
        stack.push(first);
    }
    let mut steps = 0;
    while let Some(curr) = stack.pop() {
        if steps >= limit {
            break;
        }
        steps += 1;
        if let Some(sib) = doc.next_sibling(curr) {
            stack.push(sib);
        }
        if doc.is_html_element(curr, atom::SCRIPT) {
            continue;
        }
        if doc.kind(curr) == NodeKind::Text
            && let Some(t) = doc.text(curr)
            && raw.try_reserve(t.len()).is_ok()
        {
            raw.push_str(t);
        } else if let Some(child) = doc.first_child(curr) {
            stack.push(child);
        }
    }

    // Strip and collapse ASCII whitespace.
    let mut collapsed = String::new();
    let mut in_ws = false;
    for ch in raw.trim_matches(is_ascii_whitespace).chars() {
        if is_ascii_whitespace(ch) {
            if !in_ws {
                collapsed.push(' ');
                in_ws = true;
            }
        } else {
            collapsed.push(ch);
            in_ws = false;
        }
    }
    collapsed
}

/// Effective value of an `<option>` element: its `value` attribute if present,
/// otherwise [`option_text`].
pub fn option_value(doc: &Document, option: NodeId) -> String {
    match doc.attribute(option, atom::VALUE) {
        Some(val) => val.to_owned(),
        None => option_text(doc, option),
    }
}

/// Default value of a `<textarea>` element: concatenation of child text nodes
/// with line breaks normalized to `\n`.
pub fn textarea_default_value(doc: &Document, textarea: NodeId) -> String {
    let mut raw = String::new();
    for child in doc.children(textarea) {
        if doc.kind(child) == NodeKind::Text
            && let Some(t) = doc.text(child)
            && raw.try_reserve(t.len()).is_ok()
        {
            raw.push_str(t);
        }
    }
    crate::edit::normalize_lf(&raw)
}

/// Returns all `<input type="radio">` elements in the same radio button group
/// as `radio` (HTML §4.10.5.1.16), in document tree order.
///
/// If `radio` has no `name` or an empty `name`, returns just `vec![radio]`
/// (when `radio` is an `<input type="radio">`) because unnamed radios never
/// group together.
pub fn radio_group(doc: &Document, radio: NodeId) -> Vec<NodeId> {
    if !doc.is_html_element(radio, atom::INPUT)
        || InputType::from_element(doc, radio) != InputType::Radio
    {
        return Vec::new();
    }
    let Some(name) = doc.attribute(radio, atom::NAME).filter(|s| !s.is_empty()) else {
        return vec![radio];
    };
    let owner = form_owner(doc, radio);
    let root = tree_root(doc, radio);
    let limit = doc.node_count().saturating_add(1);
    let mut out = Vec::new();
    let mut stack = Vec::new();
    stack.push(root);
    let mut steps = 0;
    while let Some(curr) = stack.pop() {
        if steps >= limit {
            break;
        }
        steps += 1;
        if doc.is_html_element(curr, atom::INPUT)
            && InputType::from_element(doc, curr) == InputType::Radio
            && doc.attribute(curr, atom::NAME) == Some(name)
            && form_owner(doc, curr) == owner
        {
            out.push(curr);
        }
        if let Some(sib) = doc.next_sibling(curr)
            && curr != root
        {
            stack.push(sib);
        }
        if let Some(child) = doc.first_child(curr) {
            stack.push(child);
        }
    }
    out
}

/// HTML §2.3.4.2 rules for parsing non-negative integers.
pub(crate) fn parse_non_negative_int(raw: Option<&str>) -> Option<usize> {
    let val = parse_html_int(raw)?;
    usize::try_from(val).ok()
}

/// HTML §2.3.4.3 rules for parsing signed integers.
pub(crate) fn parse_html_int(raw: Option<&str>) -> Option<i32> {
    let s = raw?.trim_start_matches(is_ascii_whitespace);
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let (neg, start) = match bytes[0] {
        b'-' => (true, 1),
        b'+' => (false, 1),
        _ => (false, 0),
    };
    let rest = bytes.get(start..)?;
    let digit_len = rest.iter().take_while(|b| b.is_ascii_digit()).count();
    if digit_len == 0 {
        return None;
    }
    let digits = s.get(start..start + digit_len)?;
    let mut acc: i64 = 0;
    for b in digits.bytes() {
        let d = i64::from(b - b'0');
        acc = acc.checked_mul(10)?.checked_add(d)?;
        if acc > i64::from(i32::MAX) + 1 {
            return None;
        }
    }
    if neg {
        i32::try_from(-acc).ok()
    } else {
        i32::try_from(acc).ok()
    }
}

/// Resolves the HTML directionality (`"ltr"` or `"rtl"`) of `node` for `dirname`
/// submission (HTML §3.2.6.4).
pub(crate) fn element_directionality(doc: &Document, node: NodeId) -> &'static str {
    let limit = doc.node_count().saturating_add(1);
    let mut curr = Some(node);
    let mut steps = 0;
    while let Some(el) = curr {
        if steps >= limit {
            break;
        }
        steps += 1;
        if let Some(dir) = doc.attribute(el, atom::DIR) {
            if dir.eq_ignore_ascii_case("rtl") {
                return "rtl";
            }
            if dir.eq_ignore_ascii_case("ltr") {
                return "ltr";
            }
        }
        curr = doc.parent(el);
    }
    "ltr"
}

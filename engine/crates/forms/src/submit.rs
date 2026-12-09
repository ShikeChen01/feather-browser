//! HTML5 Form Submission Construction (§4.10.21): entry-list construction,
//! `application/x-www-form-urlencoded`, `multipart/form-data`, and `text/plain`.

use std::fmt;

use feather_dom::{Document, NodeId, atom};
use feather_url::{Url, form_urlencoded};

use crate::FormState;
use crate::assoc::{
    InputType, element_directionality, form_controls, has_datalist_ancestor, html_local_name,
    is_disabled, is_option_disabled, is_submit_button, is_submittable, option_value,
};
use crate::validate::{ValidityState, check_form_validity};

/// HTTP submission method (HTML §4.10.18.6).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum FormMethod {
    #[default]
    Get,
    Post,
}

impl FormMethod {
    /// Parses a `method` / `formmethod` attribute value (ASCII case-insensitive),
    /// defaulting to [`FormMethod::Get`].
    pub fn parse(s: &str) -> Self {
        if s.eq_ignore_ascii_case("post") {
            Self::Post
        } else {
            Self::Get
        }
    }

    /// Uppercase HTTP method name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
        }
    }
}

/// Form submission encoding type (`enctype` / `formenctype`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum FormEnctype {
    #[default]
    UrlEncoded,
    Multipart,
    TextPlain,
}

impl FormEnctype {
    /// Parses an `enctype` / `formenctype` attribute value (ASCII case-insensitive),
    /// defaulting to [`FormEnctype::UrlEncoded`].
    pub fn parse(s: &str) -> Self {
        if s.eq_ignore_ascii_case("multipart/form-data") {
            Self::Multipart
        } else if s.eq_ignore_ascii_case("text/plain") {
            Self::TextPlain
        } else {
            Self::UrlEncoded
        }
    }

    /// MIME media type string.
    pub const fn as_mime(self) -> &'static str {
        match self {
            Self::UrlEncoded => "application/x-www-form-urlencoded",
            Self::Multipart => "multipart/form-data",
            Self::TextPlain => "text/plain",
        }
    }
}

/// One `(name, value)` pair produced by HTML form entry-list construction.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct FormEntry {
    pub name: String,
    pub value: String,
}

/// A fully constructed HTTP form submission request.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FormSubmission {
    pub method: FormMethod,
    pub url: Url,
    pub content_type: Option<String>,
    pub body: Vec<u8>,
}

/// Errors returned by [`build_submission`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum FormError {
    /// Target node is not an HTML `<form>` element.
    NotAForm,
    /// Constraint validation failed on one or more form controls.
    Invalid(Vec<(NodeId, ValidityState)>),
    /// The resolved `action` / `formaction` URL could not be parsed.
    InvalidActionUrl(String),
}

impl fmt::Display for FormError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAForm => f.write_str("target node is not an HTML <form> element"),
            Self::Invalid(list) => {
                write!(f, "form validation failed on {} control(s)", list.len())
            }
            Self::InvalidActionUrl(msg) => write!(f, "invalid form action URL: {msg}"),
        }
    }
}

impl std::error::Error for FormError {}

/// Normalizes lone `\r` and lone `\n` to `\r\n` (HTML §4.10.21.5 "create an entry").
fn normalize_crlf(s: &str) -> String {
    if !s.contains(['\r', '\n']) {
        return s.to_owned();
    }
    let mut out = String::new();
    let _ = out.try_reserve(s.len().saturating_add(8));
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    let _ = chars.next();
                }
                out.push_str("\r\n");
            }
            '\n' => out.push_str("\r\n"),
            other => out.push(other),
        }
    }
    out
}

fn push_entry(entries: &mut Vec<FormEntry>, name: &str, value: &str) {
    entries.push(FormEntry {
        name: normalize_crlf(name),
        value: normalize_crlf(value),
    });
}

/// Constructs the form entry list per HTML §4.10.21.5.
///
/// - Skips disabled controls, controls inside `<datalist>`, unchecked
///   checkboxes/radios, and unnamed controls (except `<input type="image">`).
/// - Includes a submit button ONLY when it is explicitly passed as `submitter`.
/// - Emits entries for selected non-disabled `<option>` elements of `<select>`.
/// - Supports `dirname` directionality entries on `<input>` and `<textarea>`.
pub fn construct_entry_list(
    doc: &Document,
    state: &FormState,
    form: NodeId,
    submitter: Option<NodeId>,
) -> Vec<FormEntry> {
    if !doc.is_html_element(form, atom::FORM) {
        return Vec::new();
    }

    let mut entries = Vec::new();
    for field in form_controls(doc, form) {
        if !is_submittable(doc, field) {
            continue;
        }
        if has_datalist_ancestor(doc, field) || is_disabled(doc, field) {
            continue;
        }

        let Some(local) = html_local_name(doc, field) else {
            continue;
        };

        // Buttons are included ONLY when they are the submitter.
        let is_button_el = local == atom::BUTTON
            || (local == atom::INPUT && InputType::from_element(doc, field).is_button());
        if is_button_el && (Some(field) != submitter || !is_submit_button(doc, field)) {
            continue;
        }

        // `<object>` has no plugin submission payload in Feather.
        if local == atom::OBJECT {
            continue;
        }

        if local == atom::INPUT {
            let ty = InputType::from_element(doc, field);
            if ty.is_checkable() && !state.is_checked(doc, field) {
                continue;
            }
            if ty == InputType::Image {
                let base_name = doc.attribute(field, atom::NAME).unwrap_or("");
                if base_name.is_empty() {
                    push_entry(&mut entries, "x", "0");
                    push_entry(&mut entries, "y", "0");
                } else {
                    push_entry(&mut entries, &format!("{base_name}.x"), "0");
                    push_entry(&mut entries, &format!("{base_name}.y"), "0");
                }
                continue;
            }
        }

        let Some(name) = doc.attribute(field, atom::NAME).filter(|s| !s.is_empty()) else {
            continue;
        };

        match local {
            atom::SELECT => {
                for opt in state.selected_options(doc, field) {
                    if !is_option_disabled(doc, opt) {
                        let val = option_value(doc, opt);
                        push_entry(&mut entries, name, &val);
                    }
                }
            }
            atom::INPUT => {
                let ty = InputType::from_element(doc, field);
                if ty == InputType::Hidden
                    && name.eq_ignore_ascii_case("_charset_")
                    && !doc.has_attribute(field, atom::VALUE)
                    && !state.is_dirty_value(field)
                {
                    push_entry(&mut entries, name, "UTF-8");
                } else {
                    let val = state.value(doc, field);
                    push_entry(&mut entries, name, &val);
                }
                if let Some(dirname) = doc
                    .attribute(field, atom::DIRNAME)
                    .filter(|s| !s.is_empty())
                {
                    let dir = element_directionality(doc, field);
                    push_entry(&mut entries, dirname, dir);
                }
            }
            atom::TEXTAREA => {
                let val = state.value(doc, field);
                push_entry(&mut entries, name, &val);
                if let Some(dirname) = doc
                    .attribute(field, atom::DIRNAME)
                    .filter(|s| !s.is_empty())
                {
                    let dir = element_directionality(doc, field);
                    push_entry(&mut entries, dirname, dir);
                }
            }
            atom::BUTTON => {
                let val = state.value(doc, field);
                push_entry(&mut entries, name, &val);
            }
            _ => {}
        }
    }

    entries
}

/// Validates (unless `novalidate`/`formnovalidate` is active) and builds a
/// [`FormSubmission`] request for `form`.
pub fn build_submission(
    doc: &Document,
    state: &FormState,
    form: NodeId,
    submitter: Option<NodeId>,
    page_base: &Url,
) -> Result<FormSubmission, FormError> {
    if !doc.is_html_element(form, atom::FORM) {
        return Err(FormError::NotAForm);
    }

    let valid_submitter = submitter.filter(|&s| is_submit_button(doc, s));

    let novalidate = doc.has_attribute(form, atom::NOVALIDATE)
        || valid_submitter.is_some_and(|s| doc.has_attribute(s, atom::FORMNOVALIDATE));

    if !novalidate {
        let invalid = check_form_validity(doc, state, form);
        if !invalid.is_empty() {
            return Err(FormError::Invalid(invalid));
        }
    }
    build_submission_unvalidated(doc, state, form, valid_submitter, page_base)
}

/// Builds the [`FormSubmission`] request for `form` without validating it
/// (`form.submit()` sends an invalid form as it is).
pub fn build_submission_unvalidated(
    doc: &Document,
    state: &FormState,
    form: NodeId,
    submitter: Option<NodeId>,
    page_base: &Url,
) -> Result<FormSubmission, FormError> {
    if !doc.is_html_element(form, atom::FORM) {
        return Err(FormError::NotAForm);
    }
    let valid_submitter = submitter.filter(|&s| is_submit_button(doc, s));

    // Resolve action URL (submitter `formaction` overrides `<form action>`).
    let action_attr = valid_submitter
        .and_then(|s| doc.attribute(s, atom::FORMACTION))
        .or_else(|| doc.attribute(form, atom::ACTION));

    let mut target_url = match action_attr.map(str::trim) {
        Some(a) if !a.is_empty() => page_base
            .join(a)
            .map_err(|e| FormError::InvalidActionUrl(e.to_string()))?,
        _ => page_base.join("").unwrap_or_else(|_| page_base.clone()),
    };

    // Resolve method (`formmethod` overrides `<form method>`).
    let method = valid_submitter
        .and_then(|s| doc.attribute(s, atom::FORMMETHOD))
        .or_else(|| doc.attribute(form, atom::METHOD))
        .map(FormMethod::parse)
        .unwrap_or(FormMethod::Get);

    // Resolve enctype (`formenctype` overrides `<form enctype>`).
    let enctype = valid_submitter
        .and_then(|s| doc.attribute(s, atom::FORMENCTYPE))
        .or_else(|| doc.attribute(form, atom::ENCTYPE))
        .map(FormEnctype::parse)
        .unwrap_or(FormEnctype::UrlEncoded);

    let entries = construct_entry_list(doc, state, form, valid_submitter);

    match method {
        FormMethod::Get => {
            let query = form_urlencoded::serialize(
                entries.iter().map(|e| (e.name.as_str(), e.value.as_str())),
            );
            target_url.set_search(&query);
            Ok(FormSubmission {
                method: FormMethod::Get,
                url: target_url,
                content_type: None,
                body: Vec::new(),
            })
        }
        FormMethod::Post => match enctype {
            FormEnctype::UrlEncoded => {
                let encoded = form_urlencoded::serialize(
                    entries.iter().map(|e| (e.name.as_str(), e.value.as_str())),
                );
                Ok(FormSubmission {
                    method: FormMethod::Post,
                    url: target_url,
                    content_type: Some(FormEnctype::UrlEncoded.as_mime().to_owned()),
                    body: encoded.into_bytes(),
                })
            }
            FormEnctype::Multipart => {
                let (boundary, body) = encode_multipart(&entries);
                Ok(FormSubmission {
                    method: FormMethod::Post,
                    url: target_url,
                    content_type: Some(format!("multipart/form-data; boundary={boundary}")),
                    body,
                })
            }
            FormEnctype::TextPlain => {
                let body = encode_text_plain(&entries);
                Ok(FormSubmission {
                    method: FormMethod::Post,
                    url: target_url,
                    content_type: Some(FormEnctype::TextPlain.as_mime().to_owned()),
                    body,
                })
            }
        },
    }
}

/// Escapes `name` for `Content-Disposition: form-data; name="..."` per
/// WHATWG HTML §4.10.21.8 (`\r` -> `%0D`, `\n` -> `%0A`, `"` -> `%22`).
fn escape_multipart_name(name: &str) -> String {
    let mut out = String::new();
    let _ = out.try_reserve(name.len());
    for ch in name.chars() {
        match ch {
            '\r' => out.push_str("%0D"),
            '\n' => out.push_str("%0A"),
            '"' => out.push_str("%22"),
            other => out.push(other),
        }
    }
    out
}

/// Checks whether `needle` occurs as a contiguous byte slice in `haystack`.
fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.len() > haystack.len() {
        return false;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// Generates a deterministic RFC 2046 boundary (<= 70 ASCII chars) verified not
/// to collide with any entry name or value.
fn choose_safe_boundary(entries: &[FormEntry], escaped_names: &[String]) -> String {
    const BASE: &str = "----FeatherFormBoundary7MA4YWxkTrZu0gW";
    let collides = |cand: &str| {
        let needle = cand.as_bytes();
        entries.iter().any(|e| {
            contains_bytes(e.name.as_bytes(), needle) || contains_bytes(e.value.as_bytes(), needle)
        }) || escaped_names
            .iter()
            .any(|n| contains_bytes(n.as_bytes(), needle))
    };

    if !collides(BASE) {
        return BASE.to_owned();
    }
    let mut counter: u64 = 1;
    loop {
        let cand = format!("----FeatherFormBoundary{counter:016x}");
        if !collides(&cand) {
            return cand;
        }
        counter = counter.wrapping_add(1);
    }
}

fn encode_multipart(entries: &[FormEntry]) -> (String, Vec<u8>) {
    let escaped_names: Vec<String> = entries
        .iter()
        .map(|e| escape_multipart_name(&e.name))
        .collect();
    let boundary = choose_safe_boundary(entries, &escaped_names);

    let mut body = Vec::new();
    for (entry, escaped_name) in entries.iter().zip(escaped_names.iter()) {
        let part_est = boundary.len() + escaped_name.len() + entry.value.len() + 64;
        if body.try_reserve(part_est).is_err() {
            break;
        }
        body.extend_from_slice(b"--");
        body.extend_from_slice(boundary.as_bytes());
        body.extend_from_slice(b"\r\nContent-Disposition: form-data; name=\"");
        body.extend_from_slice(escaped_name.as_bytes());
        body.extend_from_slice(b"\"\r\n\r\n");
        body.extend_from_slice(entry.value.as_bytes());
        body.extend_from_slice(b"\r\n");
    }
    let closing_len = boundary.len() + 6;
    if body.try_reserve(closing_len).is_ok() {
        body.extend_from_slice(b"--");
        body.extend_from_slice(boundary.as_bytes());
        body.extend_from_slice(b"--\r\n");
    }

    (boundary, body)
}

fn encode_text_plain(entries: &[FormEntry]) -> Vec<u8> {
    let mut body = Vec::new();
    for entry in entries {
        let line_len = entry.name.len() + entry.value.len() + 3;
        if body.try_reserve(line_len).is_err() {
            break;
        }
        body.extend_from_slice(entry.name.as_bytes());
        body.push(b'=');
        body.extend_from_slice(entry.value.as_bytes());
        body.extend_from_slice(b"\r\n");
    }
    body
}

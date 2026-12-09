//! HTML5 Constraint Validation (§4.10.20) and exact decimal number/step math.

use std::cmp::Ordering;

use feather_dom::{Document, NodeId, atom};
use feather_regexp::{Flags, Regex};
use feather_url::Url;

use crate::FormState;
use crate::StepError;
use crate::assoc::{
    ButtonType, InputType, form_controls, has_datalist_ancestor, html_local_name,
    is_ascii_whitespace, is_disabled, is_readonly, is_select_multiple, option_value,
    parse_non_negative_int, radio_group, select_display_size, select_options,
};

/// Step budget passed to `feather-regexp` when evaluating `<input pattern>`
/// so hostile catastrophic-backtracking patterns never hang or panic.
pub const PATTERN_STEP_BUDGET: u64 = 100_000;

/// Maximum UTF-16 code units fed into `feather-regexp` for pattern validation.
const MAX_PATTERN_INPUT_UTF16: usize = 1024 * 1024;

/// Maximum UTF-16 code units compiled for an HTML `pattern` attribute.
const MAX_PATTERN_SOURCE_UTF16: usize = 65_536;

/// HTML5 `ValidityState` flags (HTML §4.10.20.3).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct ValidityState {
    pub value_missing: bool,
    pub type_mismatch: bool,
    pub pattern_mismatch: bool,
    pub too_long: bool,
    pub too_short: bool,
    pub range_underflow: bool,
    pub range_overflow: bool,
    pub step_mismatch: bool,
    pub bad_input: bool,
    pub custom_error: bool,
}

impl ValidityState {
    /// A completely valid state (all error flags `false`).
    pub const fn valid() -> Self {
        Self {
            value_missing: false,
            type_mismatch: false,
            pattern_mismatch: false,
            too_long: false,
            too_short: false,
            range_underflow: false,
            range_overflow: false,
            step_mismatch: false,
            bad_input: false,
            custom_error: false,
        }
    }

    /// True iff none of the validity error flags are set.
    #[inline]
    pub const fn is_valid(&self) -> bool {
        !(self.value_missing
            || self.type_mismatch
            || self.pattern_mismatch
            || self.too_long
            || self.too_short
            || self.range_underflow
            || self.range_overflow
            || self.step_mismatch
            || self.bad_input
            || self.custom_error)
    }
}

/// True if `control` is a candidate for constraint validation (HTML §4.10.20.2).
///
/// Exempts disabled controls, readonly controls, `<input type="hidden|button|reset">`,
/// `<button type="button|reset">`, non-validatable elements (`<fieldset>`,
/// `<output>`, `<object>`), and any element inside a `<datalist>`.
pub fn will_validate(doc: &Document, control: NodeId) -> bool {
    let Some(local) = html_local_name(doc, control) else {
        return false;
    };

    match local {
        atom::BUTTON => {
            if ButtonType::from_element(doc, control) != ButtonType::Submit {
                return false;
            }
        }
        atom::INPUT => {
            let ty = InputType::from_element(doc, control);
            if matches!(ty, InputType::Hidden | InputType::Reset | InputType::Button) {
                return false;
            }
        }
        atom::SELECT | atom::TEXTAREA => {}
        _ => return false,
    }

    if is_disabled(doc, control) || is_readonly(doc, control) {
        return false;
    }

    if has_datalist_ancestor(doc, control) {
        return false;
    }

    true
}

/// Validates a single control against HTML5 constraint validation rules.
pub fn check_validity(doc: &Document, state: &FormState, control: NodeId) -> ValidityState {
    if !will_validate(doc, control) {
        return ValidityState::valid();
    }

    let mut v = ValidityState::valid();
    if !state.custom_validity(control).is_empty() {
        v.custom_error = true;
    }

    match html_local_name(doc, control) {
        Some(atom::BUTTON) => v,
        Some(atom::SELECT) => {
            validate_select(doc, state, control, &mut v);
            v
        }
        Some(atom::TEXTAREA) => {
            validate_textarea(doc, state, control, &mut v);
            v
        }
        Some(atom::INPUT) => {
            validate_input(doc, state, control, &mut v);
            v
        }
        _ => v,
    }
}

/// Validates every form-associated control owned by `form` in document tree
/// order and returns all invalid `(NodeId, ValidityState)` pairs.
pub fn check_form_validity(
    doc: &Document,
    state: &FormState,
    form: NodeId,
) -> Vec<(NodeId, ValidityState)> {
    let mut invalid = Vec::new();
    for control in form_controls(doc, form) {
        let validity = check_validity(doc, state, control);
        if !validity.is_valid() {
            invalid.push((control, validity));
        }
    }
    invalid
}

fn validate_select(doc: &Document, state: &FormState, select: NodeId, v: &mut ValidityState) {
    if !doc.has_attribute(select, atom::REQUIRED) {
        return;
    }
    let selected = state.selected_options(doc, select);
    if selected.is_empty() {
        v.value_missing = true;
        return;
    }

    // HTML §4.10.7: for single-select, placeholder label option (first direct
    // `<option>` child with empty value when size <= 1) or empty selected value
    // satisfies valueMissing.
    if !is_select_multiple(doc, select) {
        let size = select_display_size(doc, select);
        let placeholder_opt = if size <= 1 {
            select_options(doc, select)
                .first()
                .copied()
                .filter(|&opt| doc.parent(opt) == Some(select) && option_value(doc, opt).is_empty())
        } else {
            None
        };
        let has_non_empty = selected
            .iter()
            .any(|&opt| Some(opt) != placeholder_opt && !option_value(doc, opt).is_empty());
        if !has_non_empty {
            v.value_missing = true;
        }
    }
}

fn validate_textarea(doc: &Document, state: &FormState, textarea: NodeId, v: &mut ValidityState) {
    let val = state.value(doc, textarea);
    if doc.has_attribute(textarea, atom::REQUIRED) && val.is_empty() {
        v.value_missing = true;
    }
    check_text_length_constraints(doc, state, textarea, &val, v);
}

fn validate_input(doc: &Document, state: &FormState, input: NodeId, v: &mut ValidityState) {
    let ty = InputType::from_element(doc, input);

    match ty {
        InputType::Checkbox => {
            if doc.has_attribute(input, atom::REQUIRED) && !state.is_checked(doc, input) {
                v.value_missing = true;
            }
        }
        InputType::Radio => {
            let group = radio_group(doc, input);
            let group_required = group
                .iter()
                .any(|&r| doc.has_attribute(r, atom::REQUIRED));
            if group_required && !group.iter().any(|&r| state.is_checked(doc, r)) {
                v.value_missing = true;
            }
        }
        InputType::Text
        | InputType::Search
        | InputType::Tel
        | InputType::Url
        | InputType::Email
        | InputType::Password => {
            let raw_val = state.value(doc, input);
            let val: &str = match ty {
                InputType::Url | InputType::Email => raw_val.trim_matches(is_ascii_whitespace),
                _ => raw_val.as_str(),
            };
            if doc.has_attribute(input, atom::REQUIRED) && val.is_empty() {
                v.value_missing = true;
            }

            if !val.is_empty() {
                match ty {
                    InputType::Email => {
                        if doc.has_attribute(input, atom::MULTIPLE) {
                            let all_valid = val
                                .split(',')
                                .all(|part| is_valid_email(part.trim_matches(is_ascii_whitespace)));
                            if !all_valid {
                                v.type_mismatch = true;
                            }
                        } else if !is_valid_email(val) {
                            v.type_mismatch = true;
                        }
                    }
                    InputType::Url => {
                        if Url::parse(val, None).is_err() {
                            v.type_mismatch = true;
                        }
                    }
                    _ => {}
                }
            }

            check_text_length_constraints(doc, state, input, val, v);

            if let Some(pattern) = doc.attribute(input, atom::PATTERN)
                && !val.is_empty()
            {
                if ty == InputType::Email && doc.has_attribute(input, atom::MULTIPLE) {
                    let any_mismatch = val.split(',').any(|part| {
                        let item = part.trim_matches(is_ascii_whitespace);
                        !item.is_empty() && !matches_html_pattern(pattern, item)
                    });
                    if any_mismatch {
                        v.pattern_mismatch = true;
                    }
                } else if !matches_html_pattern(pattern, val) {
                    v.pattern_mismatch = true;
                }
            }
        }
        InputType::Number => {
            let raw = state.raw_text_value(doc, input);
            if raw.is_empty() {
                if doc.has_attribute(input, atom::REQUIRED) {
                    v.value_missing = true;
                }
                return;
            }
            let Some(num) = parse_html_number(&raw) else {
                // User-entered invalid number -> bad_input; untouched invalid
                // markup was already sanitized to empty by raw_text_value.
                v.bad_input = true;
                return;
            };
            validate_numeric_constraints(doc, input, num, false, v);
        }
        InputType::Range => {
            let raw = state.raw_text_value(doc, input);
            let num = parse_html_number(&raw)
                .or_else(|| parse_html_number(&range_default_value(doc, input)));
            if let Some(num) = num {
                validate_numeric_constraints(doc, input, num, true, v);
            }
        }
        InputType::Date
        | InputType::Month
        | InputType::Week
        | InputType::Time
        | InputType::DatetimeLocal
        | InputType::File => {
            let val = state.value(doc, input);
            if doc.has_attribute(input, atom::REQUIRED) && val.is_empty() {
                v.value_missing = true;
            }
        }
        InputType::Color
        | InputType::Hidden
        | InputType::Submit
        | InputType::Image
        | InputType::Reset
        | InputType::Button => {}
    }
}

fn check_text_length_constraints(
    doc: &Document,
    state: &FormState,
    control: NodeId,
    val: &str,
    v: &mut ValidityState,
) {
    // Per HTML §4.10.18.6, minlength/maxlength constraint validation only fires
    // when the dirty value flag is true.
    if !state.is_dirty_value(control) {
        return;
    }
    let len_u16 = val.encode_utf16().count();
    if !val.is_empty()
        && let Some(min_len) = parse_non_negative_int(doc.attribute(control, atom::MINLENGTH))
        && len_u16 < min_len
    {
        v.too_short = true;
    }
    if let Some(max_len) = parse_non_negative_int(doc.attribute(control, atom::MAXLENGTH))
        && len_u16 > max_len
    {
        v.too_long = true;
    }
}

/// Validates an email address according to HTML §4.10.5.1.5:
/// `/^[a-zA-Z0-9.!#$%&'*+\/=?^_`{|}~-]+@[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?(?:\.[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?)*$/`
pub fn is_valid_email(s: &str) -> bool {
    let Some((local, domain)) = s.split_once('@') else {
        return false;
    };
    if local.is_empty() || domain.is_empty() {
        return false;
    }
    if !local.bytes().all(is_email_local_byte) {
        return false;
    }
    for label in domain.split('.') {
        let bytes = label.as_bytes();
        if bytes.is_empty() || bytes.len() > 63 {
            return false;
        }
        let first = bytes[0];
        let last = bytes[bytes.len() - 1];
        if !first.is_ascii_alphanumeric() || !last.is_ascii_alphanumeric() {
            return false;
        }
        if !bytes
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return false;
        }
    }
    true
}

#[inline]
fn is_email_local_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'.' | b'!'
                | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'/'
                | b'='
                | b'?'
                | b'^'
                | b'_'
                | b'`'
                | b'{'
                | b'|'
                | b'}'
                | b'~'
                | b'-'
        )
}

/// Compiles `pattern` with `unicode_sets` (`v`) flag (falling back to `unicode`
/// (`u`) flag) as `^(?:<pattern>)$` and matches against `value` with a bounded
/// step budget of [`PATTERN_STEP_BUDGET`].
///
/// Per HTML §4.10.5.3.6, syntactically invalid patterns are ignored (returns `true`).
/// If evaluation exhausts the step budget (ReDoS guard), returns `false` without
/// hanging or panicking.
fn matches_html_pattern(pattern: &str, value: &str) -> bool {
    let Some(regex) = compile_html_pattern(pattern) else {
        // Invalid regex pattern: ignored per HTML spec.
        return true;
    };

    let mut input_u16 = Vec::new();
    let est = value.len().min(MAX_PATTERN_INPUT_UTF16);
    if input_u16.try_reserve(est).is_err() {
        return false;
    }
    for unit in value.encode_utf16() {
        if input_u16.len() >= MAX_PATTERN_INPUT_UTF16 {
            return false;
        }
        input_u16.push(unit);
    }

    let mut budget = PATTERN_STEP_BUDGET;
    match regex.exec_from(&input_u16, 0, &mut budget) {
        Ok(Some(_)) => true,
        Ok(None) => false,
        // Budget exhausted on catastrophic backtracking (occurs on failing
        // match paths): fail closed safely without hanging.
        Err(_) => false,
    }
}

fn compile_html_pattern(pattern: &str) -> Option<Regex> {
    let v_flags = Flags {
        unicode_sets: true,
        ..Flags::EMPTY
    };
    let u_flags = Flags {
        unicode: true,
        ..Flags::EMPTY
    };

    let mut raw_u16 = Vec::new();
    let cap = pattern.len().min(MAX_PATTERN_SOURCE_UTF16);
    if raw_u16.try_reserve(cap).is_err() {
        return None;
    }
    for unit in pattern.encode_utf16() {
        if raw_u16.len() >= MAX_PATTERN_SOURCE_UTF16 {
            return None;
        }
        raw_u16.push(unit);
    }

    let mut wrapped_u16 = Vec::new();
    if wrapped_u16
        .try_reserve(raw_u16.len().saturating_add(7))
        .is_err()
    {
        return None;
    }
    // ^(?:<pattern>)$
    wrapped_u16.extend_from_slice(&[b'^' as u16, b'(' as u16, b'?' as u16, b':' as u16]);
    wrapped_u16.extend_from_slice(&raw_u16);
    wrapped_u16.extend_from_slice(&[b')' as u16, b'$' as u16]);

    // Validate the bare pattern first so inputs like `a)(b` cannot accidentally
    // balance against our `^(?:...)$` wrapper.
    if feather_regexp::compile(&raw_u16, v_flags).is_ok()
        && let Ok(re) = feather_regexp::compile(&wrapped_u16, v_flags)
    {
        return Some(re);
    }
    if feather_regexp::compile(&raw_u16, u_flags).is_ok()
        && let Ok(re) = feather_regexp::compile(&wrapped_u16, u_flags)
    {
        return Some(re);
    }
    None
}

// ---------------------------------------------------------------------------
// Exact HTML floating-point / decimal arithmetic for min, max, step, stepUp/Down
// ---------------------------------------------------------------------------

/// Exact base-10 value `mantissa * 10^exp10` when representable in `i128`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Decimal {
    pub mantissa: i128,
    pub exp10: i32,
}

impl Decimal {
    pub const ZERO: Self = Self {
        mantissa: 0,
        exp10: 0,
    };
    pub const ONE: Self = Self {
        mantissa: 1,
        exp10: 0,
    };
    pub const HUNDRED: Self = Self {
        mantissa: 100,
        exp10: 0,
    };

    pub fn normalize(mut self) -> Self {
        if self.mantissa == 0 {
            return Self::ZERO;
        }
        while self.mantissa % 10 == 0 {
            if let Some(next_exp) = self.exp10.checked_add(1) {
                self.mantissa /= 10;
                self.exp10 = next_exp;
            } else {
                break;
            }
        }
        self
    }

    pub fn scale_to_exp(self, target_exp: i32) -> Option<i128> {
        if self.mantissa == 0 {
            return Some(0);
        }
        let diff = self.exp10.checked_sub(target_exp)?;
        if diff < 0 {
            return None;
        }
        let pow = u32::try_from(diff).ok()?;
        let factor = 10_i128.checked_pow(pow)?;
        self.mantissa.checked_mul(factor)
    }

    pub fn format_string(self, fallback_f64: f64) -> String {
        let d = self.normalize();
        if d.mantissa == 0 {
            return "0".to_owned();
        }
        if d.exp10 < -15 || d.exp10 > 15 {
            return format_clean_f64(fallback_f64);
        }
        let neg = d.mantissa < 0;
        let digits = d.mantissa.unsigned_abs().to_string();
        let mut out = String::new();
        if neg {
            out.push('-');
        }
        if d.exp10 >= 0 {
            out.push_str(&digits);
            for _ in 0..d.exp10 {
                out.push('0');
            }
        } else {
            let frac_places = (-d.exp10) as usize;
            if digits.len() > frac_places {
                let split = digits.len() - frac_places;
                if let Some(int_part) = digits.get(..split) {
                    out.push_str(int_part);
                }
                out.push('.');
                if let Some(frac_part) = digits.get(split..) {
                    out.push_str(frac_part);
                }
            } else {
                out.push_str("0.");
                for _ in 0..(frac_places - digits.len()) {
                    out.push('0');
                }
                out.push_str(&digits);
            }
        }
        out
    }
}

/// Parsed HTML floating-point number with optional exact [`Decimal`] form.
#[derive(Clone, Copy, Debug)]
pub(crate) struct HtmlNumber {
    pub dec: Option<Decimal>,
    pub f: f64,
}

impl HtmlNumber {
    pub const ZERO: Self = Self {
        dec: Some(Decimal::ZERO),
        f: 0.0,
    };
    pub const ONE: Self = Self {
        dec: Some(Decimal::ONE),
        f: 1.0,
    };
    pub const HUNDRED: Self = Self {
        dec: Some(Decimal::HUNDRED),
        f: 100.0,
    };

    pub fn cmp_num(self, other: Self) -> Ordering {
        if let (Some(a), Some(b)) = (self.dec, other.dec) {
            let min_exp = a.exp10.min(b.exp10);
            if let (Some(ma), Some(mb)) = (a.scale_to_exp(min_exp), b.scale_to_exp(min_exp)) {
                return ma.cmp(&mb);
            }
        }
        self.f.total_cmp(&other.f)
    }

    pub fn is_positive(self) -> bool {
        match self.dec {
            Some(d) => d.mantissa > 0,
            None => self.f > 0.0,
        }
    }

    pub fn to_string_clean(self) -> String {
        match self.dec {
            Some(d) => d.format_string(self.f),
            None => format_clean_f64(self.f),
        }
    }
}

fn format_clean_f64(v: f64) -> String {
    if v == 0.0 {
        return "0".to_owned();
    }
    format!("{v}")
}

/// Parses an HTML valid floating-point number (HTML §2.3.4.4).
pub(crate) fn parse_html_number(s: &str) -> Option<HtmlNumber> {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return None;
    }

    let mut i = 0;
    let neg = if bytes[i] == b'-' {
        i += 1;
        true
    } else {
        false
    };

    let int_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    let int_len = i - int_start;

    let mut frac_start = i;
    let mut frac_len = 0;
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        frac_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        frac_len = i - frac_start;
        if frac_len == 0 {
            return None;
        }
    }

    if int_len == 0 && frac_len == 0 {
        return None;
    }

    let mut exp_val: i32 = 0;
    let mut exp_overflow = false;
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        i += 1;
        let exp_neg = if i < bytes.len() && bytes[i] == b'-' {
            i += 1;
            true
        } else if i < bytes.len() && bytes[i] == b'+' {
            i += 1;
            false
        } else {
            false
        };
        let exp_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            let d = i32::from(bytes[i] - b'0');
            if let Some(next) = exp_val.checked_mul(10).and_then(|v| v.checked_add(d)) {
                exp_val = next;
            } else {
                exp_overflow = true;
            }
            i += 1;
        }
        if i == exp_start {
            return None;
        }
        if exp_neg {
            exp_val = exp_val.saturating_neg();
        }
    }

    if i != bytes.len() {
        return None;
    }

    let mut f = s.parse::<f64>().ok()?;
    if !f.is_finite() {
        return None;
    }
    if f == 0.0 {
        f = 0.0;
    }

    let dec = if exp_overflow {
        None
    } else {
        build_decimal(
            &bytes[int_start..int_start + int_len],
            &bytes[frac_start..frac_start + frac_len],
            exp_val,
            neg,
        )
    };

    Some(HtmlNumber { dec, f })
}

fn build_decimal(int_digits: &[u8], frac_digits: &[u8], exp: i32, neg: bool) -> Option<Decimal> {
    let mut mantissa: i128 = 0;
    let mut trailing_zeros: i32 = 0;
    let mut seen_nonzero = false;

    for &b in int_digits {
        let d = i128::from(b - b'0');
        if d == 0 && !seen_nonzero {
            continue;
        }
        seen_nonzero = true;
        if d == 0 {
            trailing_zeros = trailing_zeros.checked_add(1)?;
        } else {
            if trailing_zeros > 0 {
                let factor = 10_i128.checked_pow(u32::try_from(trailing_zeros).ok()?)?;
                mantissa = mantissa.checked_mul(factor)?;
                trailing_zeros = 0;
            }
            mantissa = mantissa.checked_mul(10)?.checked_add(d)?;
        }
    }

    let mut frac_used: i32 = 0;
    for &b in frac_digits {
        let d = i128::from(b - b'0');
        if d == 0 && !seen_nonzero {
            frac_used = frac_used.checked_add(1)?;
            continue;
        }
        seen_nonzero = true;
        if d == 0 {
            trailing_zeros = trailing_zeros.checked_add(1)?;
            frac_used = frac_used.checked_add(1)?;
        } else {
            if trailing_zeros > 0 {
                let factor = 10_i128.checked_pow(u32::try_from(trailing_zeros).ok()?)?;
                mantissa = mantissa.checked_mul(factor)?;
                trailing_zeros = 0;
            }
            mantissa = mantissa.checked_mul(10)?.checked_add(d)?;
            frac_used = frac_used.checked_add(1)?;
        }
    }

    if !seen_nonzero {
        return Some(Decimal::ZERO);
    }

    // Net exponent is exp - frac_used + trailing_zeros.
    let exp10 = exp.checked_sub(frac_used)?.checked_add(trailing_zeros)?;
    if neg {
        mantissa = mantissa.checked_neg()?;
    }
    Some(Decimal { mantissa, exp10 }.normalize())
}

/// Allowed value step for `<input type="number|range">` (HTML §4.10.5.3).
/// Returns `None` when `step="any"` (ASCII case-insensitive).
pub(crate) fn allowed_value_step(doc: &Document, control: NodeId) -> Option<HtmlNumber> {
    let Some(raw) = doc.attribute(control, atom::STEP) else {
        return Some(HtmlNumber::ONE);
    };
    if raw.eq_ignore_ascii_case("any") {
        return None;
    }
    match parse_html_number(raw) {
        Some(n) if n.is_positive() => Some(n),
        _ => Some(HtmlNumber::ONE),
    }
}

/// Step base for `<input type="number|range">` (HTML §4.10.5.3):
/// `min` attribute if valid, else `value` content attribute if valid, else `0`.
pub(crate) fn step_base(doc: &Document, control: NodeId) -> HtmlNumber {
    if let Some(min_raw) = doc.attribute(control, atom::MIN)
        && let Some(min_num) = parse_html_number(min_raw)
    {
        return min_num;
    }
    if let Some(val_raw) = doc.attribute(control, atom::VALUE)
        && let Some(val_num) = parse_html_number(val_raw)
    {
        return val_num;
    }
    HtmlNumber::ZERO
}

/// Effective `(min, max)` bounds for `<input type="range">` (HTML §4.10.5.1.14).
pub(crate) fn range_bounds(doc: &Document, control: NodeId) -> (HtmlNumber, HtmlNumber) {
    let min = doc
        .attribute(control, atom::MIN)
        .and_then(parse_html_number)
        .unwrap_or(HtmlNumber::ZERO);
    let raw_max = doc
        .attribute(control, atom::MAX)
        .and_then(parse_html_number)
        .unwrap_or(HtmlNumber::HUNDRED);
    let max = if raw_max.cmp_num(min) == Ordering::Less {
        min
    } else {
        raw_max
    };
    (min, max)
}

/// Default value string for `<input type="range">` when no valid `value` is set.
pub(crate) fn range_default_value(doc: &Document, control: NodeId) -> String {
    let (min, max) = range_bounds(doc, control);
    if max.cmp_num(min) != Ordering::Greater {
        return min.to_string_clean();
    }
    if let (Some(a), Some(b)) = (min.dec, max.dec) {
        let min_exp = a.exp10.min(b.exp10);
        if let (Some(ma), Some(mb)) = (a.scale_to_exp(min_exp), b.scale_to_exp(min_exp))
            && let Some(sum) = ma.checked_add(mb)
        {
            if sum % 2 == 0 {
                let mid = Decimal {
                    mantissa: sum / 2,
                    exp10: min_exp,
                }
                .normalize();
                return mid.format_string(min.f + (max.f - min.f) / 2.0);
            } else if let Some(scaled) = sum.checked_mul(5)
                && let Some(exp10) = min_exp.checked_sub(1)
            {
                let mid = Decimal {
                    mantissa: scaled,
                    exp10,
                }
                .normalize();
                return mid.format_string(min.f + (max.f - min.f) / 2.0);
            }
        }
    }
    format_clean_f64(min.f + (max.f - min.f) / 2.0)
}

fn is_step_aligned(val: HtmlNumber, base: HtmlNumber, step: HtmlNumber) -> bool {
    if let (Some(dv), Some(db), Some(ds)) = (val.dec, base.dec, step.dec) {
        let min_exp = dv.exp10.min(db.exp10).min(ds.exp10);
        if let (Some(mv), Some(mb), Some(ms)) = (
            dv.scale_to_exp(min_exp),
            db.scale_to_exp(min_exp),
            ds.scale_to_exp(min_exp),
        ) && ms > 0
            && let Some(diff) = mv.checked_sub(mb)
        {
            return diff % ms == 0;
        }
    }
    if step.f <= 0.0 || !step.f.is_finite() {
        return true;
    }
    let rem = ((val.f - base.f) % step.f).abs();
    let eps = step.f * 1e-9;
    rem <= eps || (step.f - rem).abs() <= eps
}

fn validate_numeric_constraints(
    doc: &Document,
    input: NodeId,
    val: HtmlNumber,
    is_range: bool,
    v: &mut ValidityState,
) {
    let (min_opt, max_opt) = if is_range {
        let (min, max) = range_bounds(doc, input);
        (Some(min), Some(max))
    } else {
        (
            doc.attribute(input, atom::MIN).and_then(parse_html_number),
            doc.attribute(input, atom::MAX).and_then(parse_html_number),
        )
    };

    if let Some(min) = min_opt
        && val.cmp_num(min) == Ordering::Less
    {
        v.range_underflow = true;
    }
    if let Some(max) = max_opt
        && val.cmp_num(max) == Ordering::Greater
    {
        v.range_overflow = true;
    }

    if let Some(step) = allowed_value_step(doc, input) {
        let base = step_base(doc, input);
        if !is_step_aligned(val, base, step) {
            v.step_mismatch = true;
        }
    }
}

#[inline]
fn div_floor_i128(a: i128, b: i128) -> Option<i128> {
    if b <= 0 {
        return None;
    }
    let q = a.checked_div(b)?;
    let r = a.checked_rem(b)?;
    if r < 0 { q.checked_sub(1) } else { Some(q) }
}

#[inline]
fn div_ceil_i128(a: i128, b: i128) -> Option<i128> {
    if b <= 0 {
        return None;
    }
    let q = a.checked_div(b)?;
    let r = a.checked_rem(b)?;
    if r > 0 { q.checked_add(1) } else { Some(q) }
}

/// Computes the stepped value for `<input type="number|range">` (`step_up` when
/// `steps > 0`, `step_down` when `steps < 0`).
pub(crate) fn step_number(
    doc: &Document,
    control: NodeId,
    current_raw: &str,
    steps: i128,
) -> Result<String, StepError> {
    let ty = InputType::from_element(doc, control);
    if !doc.is_html_element(control, atom::INPUT) || !ty.is_numeric() {
        return Err(StepError::UnsupportedControl);
    }
    let Some(step) = allowed_value_step(doc, control) else {
        return Err(StepError::AnyStep);
    };
    if steps == 0 {
        return Ok(current_raw.to_owned());
    }

    let current = parse_html_number(current_raw).unwrap_or(HtmlNumber::ZERO);
    let base = step_base(doc, control);

    let (min_opt, max_opt) = if ty == InputType::Range {
        let (min, max) = range_bounds(doc, control);
        (Some(min), Some(max))
    } else {
        (
            doc.attribute(control, atom::MIN).and_then(parse_html_number),
            doc.attribute(control, atom::MAX).and_then(parse_html_number),
        )
    };

    // Exact decimal stepping path when all operands fit in `i128`.
    if let (Some(dc), Some(db), Some(ds)) = (current.dec, base.dec, step.dec) {
        let mut min_exp = dc.exp10.min(db.exp10).min(ds.exp10);
        if let Some(dmin) = min_opt.and_then(|n| n.dec) {
            min_exp = min_exp.min(dmin.exp10);
        }
        if let Some(dmax) = max_opt.and_then(|n| n.dec) {
            min_exp = min_exp.min(dmax.exp10);
        }

        let min_scaled = match min_opt {
            Some(n) => n.dec.and_then(|d| d.scale_to_exp(min_exp)),
            None => Some(0), // unused
        };
        let max_scaled = match max_opt {
            Some(n) => n.dec.and_then(|d| d.scale_to_exp(min_exp)),
            None => Some(0), // unused
        };

        if let (Some(mc), Some(mb), Some(ms)) = (
            dc.scale_to_exp(min_exp),
            db.scale_to_exp(min_exp),
            ds.scale_to_exp(min_exp),
        ) && (min_opt.is_none() || min_scaled.is_some())
            && (max_opt.is_none() || max_scaled.is_some())
            && ms > 0
        {
            let diff = mc.checked_sub(mb).ok_or(StepError::Overflow)?;
            let target_k = if steps > 0 {
                div_floor_i128(diff, ms)
                    .and_then(|q| q.checked_add(steps))
                    .ok_or(StepError::Overflow)?
            } else {
                div_ceil_i128(diff, ms)
                    .and_then(|q| q.checked_add(steps))
                    .ok_or(StepError::Overflow)?
            };
            let mut next_m = target_k
                .checked_mul(ms)
                .and_then(|delta| mb.checked_add(delta))
                .ok_or(StepError::Overflow)?;

            let min_step_m = if let (Some(_), Some(m_min)) = (min_opt, min_scaled) {
                let d_min = m_min.checked_sub(mb).ok_or(StepError::Overflow)?;
                let k_min = div_ceil_i128(d_min, ms).ok_or(StepError::Overflow)?;
                Some(
                    k_min
                        .checked_mul(ms)
                        .and_then(|v| mb.checked_add(v))
                        .ok_or(StepError::Overflow)?,
                )
            } else {
                None
            };

            let max_step_m = if let (Some(_), Some(m_max)) = (max_opt, max_scaled) {
                let d_max = m_max.checked_sub(mb).ok_or(StepError::Overflow)?;
                let k_max = div_floor_i128(d_max, ms).ok_or(StepError::Overflow)?;
                Some(
                    k_max
                        .checked_mul(ms)
                        .and_then(|v| mb.checked_add(v))
                        .ok_or(StepError::Overflow)?,
                )
            } else {
                None
            };

            if let (Some(lo), Some(hi)) = (min_step_m, max_step_m)
                && lo > hi
            {
                return Err(StepError::OutOfRange);
            }
            if let Some(lo) = min_step_m
                && next_m < lo
            {
                next_m = lo;
            }
            if let Some(hi) = max_step_m
                && next_m > hi
            {
                next_m = hi;
            }

            let out_dec = Decimal {
                mantissa: next_m,
                exp10: min_exp,
            }
            .normalize();
            let approx_f = (next_m as f64) * 10_f64.powi(min_exp);
            return Ok(out_dec.format_string(approx_f));
        }
    }

    // Floating-point fallback for huge/extreme exponents.
    let q = (current.f - base.f) / step.f;
    let mut next_f = if steps > 0 {
        base.f + (q.floor() + (steps as f64)) * step.f
    } else {
        base.f + (q.ceil() + (steps as f64)) * step.f
    };
    if !next_f.is_finite() {
        return Err(StepError::Overflow);
    }
    let min_step_f = min_opt.map(|m| base.f + ((m.f - base.f) / step.f).ceil() * step.f);
    let max_step_f = max_opt.map(|m| base.f + ((m.f - base.f) / step.f).floor() * step.f);
    if let (Some(lo), Some(hi)) = (min_step_f, max_step_f)
        && lo > hi
    {
        return Err(StepError::OutOfRange);
    }
    if let Some(lo) = min_step_f
        && next_f < lo
    {
        next_f = lo;
    }
    if let Some(hi) = max_step_f
        && next_f > hi
    {
        next_f = hi;
    }
    Ok(format_clean_f64(next_f))
}

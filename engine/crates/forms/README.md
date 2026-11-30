# `feather-forms`

HTML5 form controls, text editing, constraint validation, and form submission for the Feather engine, built over `feather-dom`, `feather-url`, and `feather-regexp`.

- `#![forbid(unsafe_code)]`, zero third-party dependencies.
- Iterative, tree-size-bounded DOM traversals (no recursion, no native stack overflow on deeply nested markup).
- Bounded regex step budget (`PATTERN_STEP_BUDGET = 100_000`) for `<input pattern>` to prevent ReDoS hangs.

## Modules

- `assoc`: `InputType`, `ButtonType` (a `<button>` with no valid `type` and a `command` / `commandfor` attribute is a plain button), `form_owner` (HTML §4.10.18.3), `is_disabled` (`<fieldset disabled>` + first `<legend>` exemption, HTML §4.10.18.5), `labeled_control` / `labels_for` (HTML §4.10.4), `<select>` / `<option>` / radio-group helpers (`select_options` is the customizable-select list of options: options through wrappers and one level of `optgroup`, not inside `hr`, `datalist`, `option` or `selectedcontent`; `option_select` its inverse).
- `edit`: `TextEditState` — UTF-8 char-boundary-safe text buffer with single-line and multi-line newline handling, UTF-16 `maxlength` enforcement, `(anchor, focus)` selection & movement, and password masking (`display_text()`).
- `lib`: `FormState` live control state store (`dirty_value`, `dirty_checkedness`, checkbox/radio activation & mutual exclusion, `<select>` selection and `set_selected_indices` for an owner that tracks option selectedness itself, exact decimal `step_up`/`step_down`, custom validity, `reset_form`, and Tab-order focus cycling `next_focusable`/`prev_focusable`). `feather-runtime` keeps the state of a scripted page in one, which the viewer paints from.
- `validate`: `ValidityState`, `will_validate`, `check_validity`, `check_form_validity` (`required`, `email`, `url`, `min`/`max`/`step` with exact decimal math, `minlength`/`maxlength`, `pattern`, `bad_input`, `custom_error`).
- `submit`: `construct_entry_list`, `build_submission` (and `build_submission_unvalidated`, for `form.submit()`) (`GET`, `POST` `application/x-www-form-urlencoded`, collision-free `multipart/form-data`, `text/plain`, and submitter `formaction`/`formmethod`/`formenctype`/`formnovalidate` overrides).

## Running tests

```powershell
cargo clippy -p feather-forms --all-targets --target-dir target/forms -j 1 -- -D warnings
cargo test -p feather-forms --target-dir target/forms -j 1 -- --test-threads=2
```

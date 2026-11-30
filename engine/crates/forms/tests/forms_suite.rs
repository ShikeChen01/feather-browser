//! Comprehensive integration tests for `feather-forms`.

#![forbid(unsafe_code)]

use feather_dom::{Atom, Document, Namespace, NodeId, atom};
use feather_forms::{
    ButtonType, FormEnctype, FormEntry, FormError, FormMethod, FormState, InputType, StepError,
    TextEditState, ValidityState, build_submission, check_form_validity, check_validity,
    construct_entry_list, focusable_order, form_controls, form_owner, is_disabled, is_valid_email,
    labeled_control, labels_for, select_options, will_validate,
};
use feather_url::Url;

fn el(doc: &mut Document, parent: NodeId, tag: Atom, attrs: &[(Atom, &str)]) -> NodeId {
    let node = doc.create_element(Namespace::Html, tag);
    for &(name, value) in attrs {
        doc.set_attribute(node, name, value);
    }
    doc.append_child(parent, node);
    node
}

fn el_text(
    doc: &mut Document,
    parent: NodeId,
    tag: Atom,
    attrs: &[(Atom, &str)],
    text: &str,
) -> NodeId {
    let node = el(doc, parent, tag, attrs);
    doc.insert_text(node, None, text);
    node
}

fn with_url<F: FnOnce(Url)>(s: &str, f: F) {
    let parsed = Url::parse(s, None);
    assert!(parsed.is_ok(), "unexpected URL parse failure for {s}");
    if let Ok(url) = parsed {
        f(url);
    }
}

#[test]
fn input_type_and_button_type_parsing() {
    let cases = [
        ("hidden", InputType::Hidden),
        ("TEXT", InputType::Text),
        ("search", InputType::Search),
        ("Tel", InputType::Tel),
        ("URL", InputType::Url),
        ("email", InputType::Email),
        ("password", InputType::Password),
        ("date", InputType::Date),
        ("month", InputType::Month),
        ("week", InputType::Week),
        ("time", InputType::Time),
        ("datetime-local", InputType::DatetimeLocal),
        ("DATETIME-LOCAL", InputType::DatetimeLocal),
        ("number", InputType::Number),
        ("range", InputType::Range),
        ("color", InputType::Color),
        ("checkbox", InputType::Checkbox),
        ("radio", InputType::Radio),
        ("file", InputType::File),
        ("submit", InputType::Submit),
        ("image", InputType::Image),
        ("reset", InputType::Reset),
        ("button", InputType::Button),
        ("unknown-type", InputType::Text),
        ("", InputType::Text),
    ];
    for (raw, expected) in cases {
        assert_eq!(InputType::parse(raw), expected, "type={raw:?}");
    }

    assert_eq!(ButtonType::parse("submit"), ButtonType::Submit);
    assert_eq!(ButtonType::parse("RESET"), ButtonType::Reset);
    assert_eq!(ButtonType::parse("button"), ButtonType::Button);
    assert_eq!(ButtonType::parse("bogus"), ButtonType::Submit);
}

#[test]
fn form_ownership_ancestor_and_form_attribute() {
    let mut doc = Document::new();
    let root = doc.root();
    let body = el(&mut doc, root, atom::BODY, &[]);
    let form1 = el(&mut doc, body, atom::FORM, &[(atom::ID, "f1")]);
    let form2 = el(&mut doc, body, atom::FORM, &[(atom::ID, "f2")]);
    let not_a_form = el(&mut doc, body, atom::DIV, &[(atom::ID, "div1")]);

    let inside_f1 = el(&mut doc, form1, atom::INPUT, &[]);
    let reassociated_to_f2 = el(&mut doc, form1, atom::INPUT, &[(atom::FORM, "f2")]);
    let outside_to_f1 = el(&mut doc, body, atom::TEXTAREA, &[(atom::FORM, "f1")]);
    let broken_form_attr = el(&mut doc, form1, atom::INPUT, &[(atom::FORM, "missing")]);
    let non_form_attr = el(&mut doc, form1, atom::INPUT, &[(atom::FORM, "div1")]);
    let orphan = el(&mut doc, body, atom::INPUT, &[]);

    assert_eq!(form_owner(&doc, inside_f1), Some(form1));
    assert_eq!(form_owner(&doc, reassociated_to_f2), Some(form2));
    assert_eq!(form_owner(&doc, outside_to_f1), Some(form1));
    // Per HTML §4.10.18.3, invalid `form="..."` yields None (no ancestor fallback).
    assert_eq!(form_owner(&doc, broken_form_attr), None);
    assert_eq!(form_owner(&doc, non_form_attr), None);
    assert_eq!(form_owner(&doc, orphan), None);
    assert_eq!(form_owner(&doc, not_a_form), None);

    assert_eq!(form_controls(&doc, form1), vec![inside_f1, outside_to_f1]);
    assert_eq!(form_controls(&doc, form2), vec![reassociated_to_f2]);
}

#[test]
fn fieldset_disabled_and_first_legend_exemption() {
    let mut doc = Document::new();
    let root = doc.root();
    let body = el(&mut doc, root, atom::BODY, &[]);
    let fs = el(&mut doc, body, atom::FIELDSET, &[(atom::DISABLED, "")]);

    // A non-legend element before the first `<legend>` does not prevent the
    // `<legend>` from being the first `<legend>` child.
    let p_before = el(&mut doc, fs, atom::P, &[]);
    let in_p = el(&mut doc, p_before, atom::INPUT, &[]);

    let legend1 = el(&mut doc, fs, atom::LEGEND, &[]);
    let in_legend1 = el(&mut doc, legend1, atom::INPUT, &[]);
    let disabled_in_legend1 = el(&mut doc, legend1, atom::INPUT, &[(atom::DISABLED, "")]);

    // Nested disabled fieldset inside first legend still disables its children.
    let inner_fs = el(&mut doc, legend1, atom::FIELDSET, &[(atom::DISABLED, "")]);
    let in_inner_fs = el(&mut doc, inner_fs, atom::INPUT, &[]);

    // Second legend is NOT exempt!
    let legend2 = el(&mut doc, fs, atom::LEGEND, &[]);
    let in_legend2 = el(&mut doc, legend2, atom::INPUT, &[]);

    // Legend wrapped inside a `<div>` is NOT a direct child of `<fieldset>`.
    let wrapper = el(&mut doc, fs, atom::DIV, &[]);
    let nested_legend = el(&mut doc, wrapper, atom::LEGEND, &[]);
    let in_nested_legend = el(&mut doc, nested_legend, atom::INPUT, &[]);

    let direct_input = el(&mut doc, fs, atom::INPUT, &[]);

    assert!(is_disabled(&doc, in_p));
    assert!(!is_disabled(&doc, in_legend1));
    assert!(is_disabled(&doc, disabled_in_legend1));
    assert!(is_disabled(&doc, in_inner_fs));
    assert!(is_disabled(&doc, in_legend2));
    assert!(is_disabled(&doc, in_nested_legend));
    assert!(is_disabled(&doc, direct_input));
}

#[test]
fn label_association_and_activation() {
    let mut doc = Document::new();
    let root = doc.root();
    let body = el(&mut doc, root, atom::BODY, &[]);
    let lbl_for = el_text(&mut doc, body, atom::LABEL, &[(atom::FOR, "chk")], "Agree");
    let chk = el(
        &mut doc,
        body,
        atom::INPUT,
        &[(atom::ID, "chk"), (atom::TYPE, "checkbox")],
    );

    // Wrapping label skipping `<input type="hidden">` to find first labelable control.
    let lbl_wrap = el(&mut doc, body, atom::LABEL, &[]);
    let hidden = el(&mut doc, lbl_wrap, atom::INPUT, &[(atom::TYPE, "hidden")]);
    let wrapped_txt = el(&mut doc, lbl_wrap, atom::INPUT, &[(atom::TYPE, "text")]);

    // `<label for>` pointing to a non-labelable element returns None even if it wraps an input.
    let div_target = el(&mut doc, body, atom::DIV, &[(atom::ID, "not-labelable")]);
    let lbl_bad_for = el(
        &mut doc,
        body,
        atom::LABEL,
        &[(atom::FOR, "not-labelable")],
    );
    let _child_input = el(&mut doc, lbl_bad_for, atom::INPUT, &[]);

    assert_eq!(labeled_control(&doc, lbl_for), Some(chk));
    assert_eq!(labels_for(&doc, chk), vec![lbl_for]);
    assert_eq!(labeled_control(&doc, lbl_wrap), Some(wrapped_txt));
    assert_eq!(labels_for(&doc, wrapped_txt), vec![lbl_wrap]);
    assert_eq!(labels_for(&doc, hidden), Vec::<NodeId>::new());
    assert_eq!(labeled_control(&doc, lbl_bad_for), None);
    assert_eq!(labels_for(&doc, div_target), Vec::<NodeId>::new());

    // Activating a `<label>` delegates to its labeled control and focuses it.
    let mut state = FormState::new();
    assert!(!state.is_checked(&doc, chk));
    assert_eq!(state.activate_control(&doc, lbl_for), Some(chk));
    assert!(state.is_checked(&doc, chk));
    assert_eq!(state.focused(), Some(chk));

    assert_eq!(state.activate_control(&doc, lbl_wrap), Some(wrapped_txt));
    assert_eq!(state.focused(), Some(wrapped_txt));
}

#[test]
fn text_editor_utf8_selection_maxlength_and_password_masking() {
    // Standalone UTF-8 + emoji (2 UTF-16 code units) + maxlength checks.
    let mut ed = TextEditState::new("a😀b\r\nc", false);
    // Single-line strips `\r` and `\n`.
    assert_eq!(ed.value(), "a😀bc");
    assert_eq!(ed.utf16_len(), 5); // a(1) + 😀(2) + b(1) + c(1)

    // Caret moves across multi-byte UTF-8 boundaries safely.
    ed.move_left(false); // before 'c'
    ed.move_left(true); // select 'b'
    assert_eq!(ed.selected_text(), "b");
    ed.move_left(true); // extend selection over '😀'
    assert_eq!(ed.selected_text(), "😀b");
    assert_eq!(ed.selection_utf16_range(), (1, 4));

    // Delete selection, then re-insert with maxlength=4 UTF-16 code units.
    // Remaining text is "ac" (2 UTF-16 units); budget = 2 -> "é" (1) + "z" (1) fits, "!" truncated.
    assert!(ed.insert_str("éz!", Some(4)));
    assert_eq!(ed.value(), "aézc");
    assert_eq!(ed.utf16_len(), 4);

    // Surrogate pair '🚀' (2 UTF-16 units) cannot fit when only 1 unit remains.
    assert!(!ed.insert_str("🚀", Some(5)));
    assert_eq!(ed.value(), "aézc");
    // Fits when budget is 2 (maxlength = 6).
    assert!(ed.insert_str("🚀", Some(6)));
    assert_eq!(ed.value(), "aéz🚀c");

    // Backspace & delete_forward across multi-byte chars.
    assert!(ed.backspace()); // deletes '🚀'
    assert_eq!(ed.value(), "aézc");
    assert!(ed.delete_forward()); // deletes 'c'
    assert_eq!(ed.value(), "aéz");

    ed.move_home(false);
    assert_eq!(ed.caret(), 0);
    ed.move_end(true);
    assert_eq!(ed.selected_text(), "aéz");
    ed.select_all();
    assert!(ed.delete_selection());
    assert_eq!(ed.value(), "");

    // Multi-line `<textarea>` preserves `\n` and line Home/End.
    let mut ta = TextEditState::new("first\r\nsecond\rthird", true);
    assert_eq!(ta.value(), "first\nsecond\nthird");
    ta.set_caret(8); // inside "second"
    ta.move_home(false);
    assert_eq!(ta.caret(), 6);
    ta.move_end(true);
    assert_eq!(ta.selected_text(), "second");

    // Password masking replaces Unicode scalar values with '•'.
    let pw = TextEditState::new_password("p@ss😀");
    assert_eq!(pw.value(), "p@ss😀");
    assert_eq!(pw.display_text(), "•••••");
    assert_eq!(pw.display_text().chars().count(), 5);
}

#[test]
fn form_state_text_editing_respects_readonly_disabled_and_maxlength() {
    let mut doc = Document::new();
    let root = doc.root();
    let body = el(&mut doc, root, atom::BODY, &[]);
    let editable = el(
        &mut doc,
        body,
        atom::INPUT,
        &[(atom::TYPE, "password"), (atom::MAXLENGTH, "4")],
    );
    let ro = el(
        &mut doc,
        body,
        atom::INPUT,
        &[(atom::VALUE, "fixed"), (atom::READONLY, "")],
    );
    let dis = el(
        &mut doc,
        body,
        atom::INPUT,
        &[(atom::VALUE, "locked"), (atom::DISABLED, "")],
    );

    let mut state = FormState::new();
    assert!(state.insert_str(&doc, editable, "ab\ncdef"));
    assert_eq!(state.value(&doc, editable), "abcd");
    assert_eq!(state.display_text(&doc, editable), "••••");
    assert!(state.is_dirty_value(editable));

    // Readonly rejects mutation, but allows selection!
    assert!(!state.insert_str(&doc, ro, "x"));
    assert!(!state.backspace(&doc, ro));
    assert!(!state.delete_forward(&doc, ro));
    assert_eq!(state.value(&doc, ro), "fixed");
    assert!(!state.is_dirty_value(ro));
    state.select_all(&doc, ro);
    assert_eq!(state.selected_text(ro), "fixed");

    // Disabled rejects mutation.
    assert!(!state.insert_str(&doc, dis, "x"));
    assert_eq!(state.value(&doc, dis), "locked");
}

#[test]
fn radio_groups_checkbox_indeterminate_select_and_reset() {
    let mut doc = Document::new();
    let root = doc.root();
    let body = el(&mut doc, root, atom::BODY, &[]);
    let form1 = el(&mut doc, body, atom::FORM, &[(atom::ID, "f1")]);
    let form2 = el(&mut doc, body, atom::FORM, &[(atom::ID, "f2")]);

    // Form-scoped radios with same name "choice" in form1 and form2 must stay isolated.
    let f1_r1 = el(
        &mut doc,
        form1,
        atom::INPUT,
        &[
            (atom::TYPE, "radio"),
            (atom::NAME, "choice"),
            (atom::VALUE, "a"),
            (atom::CHECKED, ""),
        ],
    );
    let f1_r2 = el(
        &mut doc,
        form1,
        atom::INPUT,
        &[
            (atom::TYPE, "radio"),
            (atom::NAME, "choice"),
            (atom::VALUE, "b"),
        ],
    );
    let f2_r1 = el(
        &mut doc,
        form2,
        atom::INPUT,
        &[
            (atom::TYPE, "radio"),
            (atom::NAME, "choice"),
            (atom::VALUE, "c"),
            (atom::CHECKED, ""),
        ],
    );

    // Form-less radios in document share a group by name.
    let doc_r1 = el(
        &mut doc,
        body,
        atom::INPUT,
        &[
            (atom::TYPE, "radio"),
            (atom::NAME, "choice"),
            (atom::VALUE, "d1"),
            (atom::CHECKED, ""),
        ],
    );
    let doc_r2 = el(
        &mut doc,
        body,
        atom::INPUT,
        &[
            (atom::TYPE, "radio"),
            (atom::NAME, "choice"),
            (atom::VALUE, "d2"),
        ],
    );

    // Checkbox with indeterminate state.
    let cb = el(&mut doc, form1, atom::INPUT, &[(atom::TYPE, "checkbox")]);

    // Single select with first option disabled -> default selects first non-disabled option!
    let sel_single = el(&mut doc, form1, atom::SELECT, &[(atom::NAME, "s1")]);
    let s1_dis = el_text(
        &mut doc,
        sel_single,
        atom::OPTION,
        &[(atom::DISABLED, ""), (atom::VALUE, "0")],
        "Disabled",
    );
    let s1_opt1 = el_text(&mut doc, sel_single, atom::OPTION, &[], "  First   Opt  ");
    let grp_dis = el(&mut doc, sel_single, atom::OPTGROUP, &[(atom::DISABLED, "")]);
    let s1_in_dis_grp = el_text(&mut doc, grp_dis, atom::OPTION, &[(atom::VALUE, "x")], "X");
    let s1_opt2 = el_text(&mut doc, sel_single, atom::OPTION, &[(atom::VALUE, "2")], "Two");

    // Multiple select.
    let sel_multi = el(
        &mut doc,
        form1,
        atom::SELECT,
        &[(atom::NAME, "s2"), (atom::MULTIPLE, "")],
    );
    let m1 = el_text(
        &mut doc,
        sel_multi,
        atom::OPTION,
        &[(atom::VALUE, "m1"), (atom::SELECTED, "")],
        "M1",
    );
    let m2 = el_text(&mut doc, sel_multi, atom::OPTION, &[(atom::VALUE, "m2")], "M2");

    // Textarea + text input for reset testing.
    let txt = el(
        &mut doc,
        form1,
        atom::INPUT,
        &[(atom::NAME, "user"), (atom::VALUE, "alice")],
    );
    let ta = el_text(&mut doc, form1, atom::TEXTAREA, &[(atom::NAME, "bio")], "hello\nworld");

    let mut state = FormState::new();

    // Check radio mutual exclusion.
    assert!(state.is_checked(&doc, f1_r1));
    assert!(!state.is_checked(&doc, f1_r2));
    assert!(state.is_checked(&doc, f2_r1));
    assert!(state.is_checked(&doc, doc_r1));

    state.activate_control(&doc, f1_r2);
    assert!(!state.is_checked(&doc, f1_r1));
    assert!(state.is_checked(&doc, f1_r2));
    // form2 and form-less radios unaffected!
    assert!(state.is_checked(&doc, f2_r1));
    assert!(state.is_checked(&doc, doc_r1));

    state.activate_control(&doc, doc_r2);
    assert!(!state.is_checked(&doc, doc_r1));
    assert!(state.is_checked(&doc, doc_r2));
    assert!(state.is_checked(&doc, f1_r2));

    // Checkbox toggle clears indeterminate.
    state.set_indeterminate(cb, true);
    assert!(state.is_indeterminate(cb));
    state.activate_control(&doc, cb);
    assert!(state.is_checked(&doc, cb));
    assert!(!state.is_indeterminate(cb));

    // Select defaults & disabled option rejection.
    assert_eq!(select_options(&doc, sel_single).len(), 4);
    assert_eq!(state.selected_options(&doc, sel_single), vec![s1_opt1]);
    assert_eq!(state.value(&doc, sel_single), "First Opt");
    assert!(!state.select_option(&doc, sel_single, s1_dis));
    assert!(!state.select_option(&doc, sel_single, s1_in_dis_grp));
    assert!(state.select_option(&doc, sel_single, s1_opt2));
    assert_eq!(state.selected_options(&doc, sel_single), vec![s1_opt2]);
    assert_eq!(state.value(&doc, sel_single), "2");

    // Multiple select.
    assert_eq!(state.selected_options(&doc, sel_multi), vec![m1]);
    assert!(state.select_option(&doc, sel_multi, m2));
    assert_eq!(state.selected_options(&doc, sel_multi), vec![m1, m2]);
    assert!(state.deselect_option(&doc, sel_multi, m1));
    assert_eq!(state.selected_options(&doc, sel_multi), vec![m2]);

    // Modify text and textarea, then reset form1.
    state.insert_str(&doc, txt, "_edited");
    state.insert_str(&doc, ta, "\nline3");
    assert_eq!(state.value(&doc, txt), "alice_edited");
    assert_eq!(state.value(&doc, ta), "hello\nworld\nline3");

    state.reset_form(&doc, form1);
    assert!(!state.is_dirty_value(txt));
    assert!(!state.is_dirty_value(ta));
    assert_eq!(state.value(&doc, txt), "alice");
    assert_eq!(state.value(&doc, ta), "hello\nworld");
    assert!(state.is_checked(&doc, f1_r1));
    assert!(!state.is_checked(&doc, f1_r2));
    assert!(!state.is_checked(&doc, cb));
    assert_eq!(state.selected_options(&doc, sel_single), vec![s1_opt1]);
    assert_eq!(state.selected_options(&doc, sel_multi), vec![m1]);
    // form-less radio not reset by form1 reset.
    assert!(state.is_checked(&doc, doc_r2));
}

#[test]
fn constraint_validation_comprehensive_and_redos_safety() {
    let mut doc = Document::new();
    let root = doc.root();
    let body = el(&mut doc, root, atom::BODY, &[]);
    let form = el(&mut doc, body, atom::FORM, &[]);

    // will_validate exemptions.
    let dis = el(
        &mut doc,
        form,
        atom::INPUT,
        &[(atom::REQUIRED, ""), (atom::DISABLED, "")],
    );
    let ro = el(
        &mut doc,
        form,
        atom::INPUT,
        &[(atom::REQUIRED, ""), (atom::READONLY, "")],
    );
    let hid = el(
        &mut doc,
        form,
        atom::INPUT,
        &[(atom::TYPE, "hidden"), (atom::REQUIRED, "")],
    );
    let btn_plain = el(&mut doc, form, atom::BUTTON, &[(atom::TYPE, "button")]);
    let btn_reset = el(&mut doc, form, atom::INPUT, &[(atom::TYPE, "reset")]);
    let datalist = el(&mut doc, form, atom::DATALIST, &[]);
    let in_datalist = el(&mut doc, datalist, atom::INPUT, &[(atom::REQUIRED, "")]);

    assert!(!will_validate(&doc, dis));
    assert!(!will_validate(&doc, ro));
    assert!(!will_validate(&doc, hid));
    assert!(!will_validate(&doc, btn_plain));
    assert!(!will_validate(&doc, btn_reset));
    assert!(!will_validate(&doc, in_datalist));

    // Required text, email, url, checkbox, radio group, select.
    let req_txt = el(&mut doc, form, atom::INPUT, &[(atom::REQUIRED, "")]);
    let email = el(
        &mut doc,
        form,
        atom::INPUT,
        &[(atom::TYPE, "email"), (atom::MULTIPLE, "")],
    );
    let url_in = el(&mut doc, form, atom::INPUT, &[(atom::TYPE, "url")]);
    let cb = el(
        &mut doc,
        form,
        atom::INPUT,
        &[(atom::TYPE, "checkbox"), (atom::REQUIRED, "")],
    );
    let rad1 = el(
        &mut doc,
        form,
        atom::INPUT,
        &[
            (atom::TYPE, "radio"),
            (atom::NAME, "rg"),
            (atom::REQUIRED, ""),
        ],
    );
    let rad2 = el(
        &mut doc,
        form,
        atom::INPUT,
        &[(atom::TYPE, "radio"), (atom::NAME, "rg")],
    );
    let sel = el(&mut doc, form, atom::SELECT, &[(atom::REQUIRED, "")]);
    let _sel_placeholder = el_text(&mut doc, sel, atom::OPTION, &[(atom::VALUE, "")], "Pick...");
    let sel_real = el_text(&mut doc, sel, atom::OPTION, &[(atom::VALUE, "ok")], "OK");

    // minlength / maxlength (dirty_value gated, UTF-16 code units).
    let len_in = el(
        &mut doc,
        form,
        atom::INPUT,
        &[
            (atom::MINLENGTH, "3"),
            (atom::MAXLENGTH, "5"),
            (atom::VALUE, "a"),
        ],
    );

    // min / max / step for number & range + step="any" + exact decimal step base.
    let num = el(
        &mut doc,
        form,
        atom::INPUT,
        &[
            (atom::TYPE, "number"),
            (atom::MIN, "0"),
            (atom::MAX, "1"),
            (atom::STEP, "0.1"),
        ],
    );
    let num_any = el(
        &mut doc,
        form,
        atom::INPUT,
        &[(atom::TYPE, "number"), (atom::STEP, "any")],
    );
    let rng = el(
        &mut doc,
        form,
        atom::INPUT,
        &[
            (atom::TYPE, "range"),
            (atom::MIN, "10"),
            (atom::MAX, "20"),
            (atom::STEP, "2"),
        ],
    );

    // pattern: valid, invalid regex ignored, unbalanced parens ignored, and ReDoS guard.
    let pat_ok = el(
        &mut doc,
        form,
        atom::INPUT,
        &[(atom::PATTERN, "[A-Z]{2}-[0-9]{3}")],
    );
    let pat_invalid = el(&mut doc, form, atom::INPUT, &[(atom::PATTERN, "[unclosed")]);
    let pat_unbalanced = el(&mut doc, form, atom::INPUT, &[(atom::PATTERN, "a)(b")]);
    let pat_redos = el(&mut doc, form, atom::INPUT, &[(atom::PATTERN, "(a+)+$")]);

    let mut state = FormState::new();

    // Check required failures initially.
    assert!(check_validity(&doc, &state, req_txt).value_missing);
    assert!(check_validity(&doc, &state, cb).value_missing);
    assert!(check_validity(&doc, &state, rad1).value_missing);
    assert!(check_validity(&doc, &state, rad2).value_missing);
    assert!(check_validity(&doc, &state, sel).value_missing);

    // Selecting rad2 satisfies required on BOTH rad1 and rad2.
    state.activate_control(&doc, rad2);
    assert!(check_validity(&doc, &state, rad1).is_valid());
    assert!(check_validity(&doc, &state, rad2).is_valid());

    // Selecting non-empty option satisfies select required.
    state.select_option(&doc, sel, sel_real);
    assert!(check_validity(&doc, &state, sel).is_valid());

    // Email validation (single helper & multiple input).
    assert!(is_valid_email("user+tag@example.com"));
    assert!(is_valid_email("admin@localhost"));
    assert!(!is_valid_email("bad@-example.com"));
    assert!(!is_valid_email("bad@example..com"));
    assert!(!is_valid_email("no-at-sign"));

    state.set_value(&doc, email, "a@example.com, b@sub.example.org");
    assert!(check_validity(&doc, &state, email).is_valid());
    state.set_value(&doc, email, "a@example.com, invalid@");
    assert!(check_validity(&doc, &state, email).type_mismatch);

    // URL validation via feather-url.
    state.set_value(&doc, url_in, "https://example.org/path?q=1");
    assert!(check_validity(&doc, &state, url_in).is_valid());
    state.set_value(&doc, url_in, "/relative/path");
    assert!(check_validity(&doc, &state, url_in).type_mismatch);

    // minlength / maxlength: untouched "a" is NOT too_short until dirty_value is true!
    assert!(check_validity(&doc, &state, len_in).is_valid());
    state.set_value(&doc, len_in, "ab");
    assert!(check_validity(&doc, &state, len_in).too_short);
    // "a😀" is 1 + 2 = 3 UTF-16 code units -> satisfies minlength=3!
    state.set_value(&doc, len_in, "a😀");
    assert!(check_validity(&doc, &state, len_in).is_valid());
    // "😀😀😀" is 6 UTF-16 code units -> triggers too_long for maxlength=5!
    state.set_value(&doc, len_in, "😀😀😀");
    assert!(check_validity(&doc, &state, len_in).too_long);

    // Number: exact decimal 0.3 with step="0.1", underflow, overflow, step mismatch, bad_input, step_up/down.
    state.set_value(&doc, num, "0.3");
    assert!(check_validity(&doc, &state, num).is_valid());
    state.set_value(&doc, num, "0.35");
    assert!(check_validity(&doc, &state, num).step_mismatch);
    state.set_value(&doc, num, "-0.1");
    assert!(check_validity(&doc, &state, num).range_underflow);
    state.set_value(&doc, num, "1.2");
    assert!(check_validity(&doc, &state, num).range_overflow);
    state.set_value(&doc, num, "not-a-num");
    let bad = check_validity(&doc, &state, num);
    assert!(bad.bad_input);
    assert!(!bad.value_missing);
    assert_eq!(state.value(&doc, num), "");

    // Exact decimal stepping: 0.1 -> 0.2 -> 0.3 without binary float drift!
    state.set_value(&doc, num, "0.1");
    assert_eq!(state.step_up(&doc, num, 1), Ok("0.2".to_owned()));
    assert_eq!(state.step_up(&doc, num, 1), Ok("0.3".to_owned()));
    assert_eq!(state.step_down(&doc, num, 1), Ok("0.2".to_owned()));
    assert_eq!(state.step_up(&doc, num, 20), Ok("1".to_owned())); // clamped at max
    assert_eq!(state.step_down(&doc, num, 50), Ok("0".to_owned())); // clamped at min

    // step="any" allows arbitrary decimals and disallows step_up/down.
    state.set_value(&doc, num_any, "3.14159265");
    assert!(check_validity(&doc, &state, num_any).is_valid());
    assert_eq!(state.step_up(&doc, num_any, 1), Err(StepError::AnyStep));

    // Range validation & stepping.
    assert_eq!(state.value(&doc, rng), "15");
    assert!(check_validity(&doc, &state, rng).step_mismatch); // base=10, step=2 -> 15 off-step
    assert_eq!(state.step_up(&doc, rng, 1), Ok("16".to_owned()));
    assert!(check_validity(&doc, &state, rng).is_valid());

    // Pattern validation.
    state.set_value(&doc, pat_ok, "AB-123");
    assert!(check_validity(&doc, &state, pat_ok).is_valid());
    state.set_value(&doc, pat_ok, "AB-1234");
    assert!(check_validity(&doc, &state, pat_ok).pattern_mismatch);

    // Invalid regex patterns ignored per HTML spec.
    state.set_value(&doc, pat_invalid, "anything");
    assert!(check_validity(&doc, &state, pat_invalid).is_valid());
    state.set_value(&doc, pat_unbalanced, "ab");
    assert!(check_validity(&doc, &state, pat_unbalanced).is_valid());

    // Hostile ReDoS pattern hits step budget immediately without hanging or panicking!
    let hostile = format!("{}b", "a".repeat(40));
    state.set_value(&doc, pat_redos, &hostile);
    let redos_validity = check_validity(&doc, &state, pat_redos);
    assert!(redos_validity.pattern_mismatch);

    // Custom validity.
    state.set_custom_validity(req_txt, "Username taken");
    assert!(check_validity(&doc, &state, req_txt).custom_error);
    state.set_custom_validity(req_txt, "");
    assert!(!check_validity(&doc, &state, req_txt).custom_error);

    let all_invalid = check_form_validity(&doc, &state, form);
    assert!(!all_invalid.is_empty());
    assert!(ValidityState::valid().is_valid());
}

#[test]
fn form_submission_get_post_multipart_textplain_and_overrides() {
    let mut doc = Document::new();
    let root = doc.root();
    let body = el(&mut doc, root, atom::BODY, &[]);
    let form = el(
        &mut doc,
        body,
        atom::FORM,
        &[(atom::ACTION, "/submit?old=1"), (atom::METHOD, "get")],
    );

    let q = el(
        &mut doc,
        form,
        atom::INPUT,
        &[
            (atom::NAME, "q"),
            (atom::VALUE, "hello world"),
            (atom::DIRNAME, "q.dir"),
            (atom::DIR, "rtl"),
            (atom::REQUIRED, ""),
        ],
    );
    let _unnamed = el(&mut doc, form, atom::INPUT, &[(atom::VALUE, "ignored")]);
    let _disabled = el(
        &mut doc,
        form,
        atom::INPUT,
        &[
            (atom::NAME, "dis"),
            (atom::VALUE, "nope"),
            (atom::DISABLED, ""),
        ],
    );
    let _unchecked = el(
        &mut doc,
        form,
        atom::INPUT,
        &[(atom::TYPE, "checkbox"), (atom::NAME, "opt")],
    );
    let checked = el(
        &mut doc,
        form,
        atom::INPUT,
        &[
            (atom::TYPE, "checkbox"),
            (atom::NAME, "agree"),
            (atom::CHECKED, ""),
        ],
    );
    let ta = el_text(
        &mut doc,
        form,
        atom::TEXTAREA,
        &[(atom::NAME, "note")],
        "line1\nline2",
    );
    let sub_default = el(
        &mut doc,
        form,
        atom::BUTTON,
        &[
            (atom::TYPE, "submit"),
            (atom::NAME, "btn"),
            (atom::VALUE, "go"),
        ],
    );
    let sub_post_url = el(
        &mut doc,
        form,
        atom::BUTTON,
        &[
            (atom::TYPE, "submit"),
            (atom::NAME, "btn"),
            (atom::VALUE, "save"),
            (atom::FORMACTION, "/api/save"),
            (atom::FORMMETHOD, "post"),
            (atom::FORMENCTYPE, "application/x-www-form-urlencoded"),
        ],
    );
    let sub_multipart = el(
        &mut doc,
        form,
        atom::BUTTON,
        &[
            (atom::TYPE, "submit"),
            (atom::FORMACTION, "upload"),
            (atom::FORMMETHOD, "POST"),
            (atom::FORMENCTYPE, "multipart/form-data"),
            (atom::FORMNOVALIDATE, ""),
        ],
    );
    let sub_text = el(
        &mut doc,
        form,
        atom::BUTTON,
        &[
            (atom::TYPE, "submit"),
            (atom::FORMACTION, "/plain"),
            (atom::FORMMETHOD, "post"),
            (atom::FORMENCTYPE, "text/plain"),
        ],
    );

    with_url("https://example.org/app/page.html?x=9", |base| {
        let mut state = FormState::new();

        // Entry list excludes submit buttons when submitter is None.
        let entries_no_sub = construct_entry_list(&doc, &state, form, None);
        assert_eq!(
            entries_no_sub,
            vec![
                FormEntry {
                    name: "q".to_owned(),
                    value: "hello world".to_owned()
                },
                FormEntry {
                    name: "q.dir".to_owned(),
                    value: "rtl".to_owned()
                },
                FormEntry {
                    name: "agree".to_owned(),
                    value: "on".to_owned()
                },
                FormEntry {
                    name: "note".to_owned(),
                    value: "line1\r\nline2".to_owned()
                },
            ]
        );
        assert!(state.is_checked(&doc, checked));

        // GET submission replaces query string and includes passed submitter.
        let get_res = build_submission(&doc, &state, form, Some(sub_default), &base);
        assert!(get_res.is_ok());
        if let Ok(sub) = get_res {
            assert_eq!(sub.method, FormMethod::Get);
            assert_eq!(sub.content_type, None);
            assert!(sub.body.is_empty());
            assert_eq!(
                sub.url.href(),
                "https://example.org/submit?q=hello+world&q.dir=rtl&agree=on&note=line1%0D%0Aline2&btn=go"
            );
        }

        // POST application/x-www-form-urlencoded via submitter overrides.
        let post_url = build_submission(&doc, &state, form, Some(sub_post_url), &base);
        assert!(post_url.is_ok());
        if let Ok(sub) = post_url {
            assert_eq!(sub.method, FormMethod::Post);
            assert_eq!(sub.url.href(), "https://example.org/api/save");
            assert_eq!(
                sub.content_type.as_deref(),
                Some("application/x-www-form-urlencoded")
            );
            assert_eq!(
                String::from_utf8_lossy(&sub.body),
                "q=hello+world&q.dir=rtl&agree=on&note=line1%0D%0Aline2&btn=save"
            );
        }

        // POST text/plain via submitter override.
        let post_plain = build_submission(&doc, &state, form, Some(sub_text), &base);
        assert!(post_plain.is_ok());
        if let Ok(sub) = post_plain {
            assert_eq!(sub.method, FormMethod::Post);
            assert_eq!(sub.url.href(), "https://example.org/plain");
            assert_eq!(sub.content_type.as_deref(), Some("text/plain"));
            assert_eq!(
                String::from_utf8_lossy(&sub.body),
                "q=hello world\r\nq.dir=rtl\r\nagree=on\r\nnote=line1\r\nline2\r\n"
            );
        }

        // Clearing required `q` causes validation failure unless `formnovalidate` / `novalidate` is set.
        state.set_value(&doc, q, "");
        let invalid_res = build_submission(&doc, &state, form, Some(sub_default), &base);
        assert!(matches!(invalid_res, Err(FormError::Invalid(ref v)) if v.len() == 1 && v[0].0 == q));

        // Boundary collision avoidance & name escaping in multipart/form-data + formnovalidate bypass!
        let _quoted = el(
            &mut doc,
            form,
            atom::INPUT,
            &[(atom::NAME, "a\"b"), (atom::VALUE, "val")],
        );
        state.set_value(
            &doc,
            ta,
            "contains ----FeatherFormBoundary7MA4YWxkTrZu0gW inside body",
        );
        let mp_res = build_submission(&doc, &state, form, Some(sub_multipart), &base);
        assert!(mp_res.is_ok());
        if let Ok(sub) = mp_res {
            assert_eq!(sub.method, FormMethod::Post);
            assert_eq!(sub.url.href(), "https://example.org/app/upload");
            let ct = sub.content_type.unwrap_or_default();
            assert!(ct.starts_with("multipart/form-data; boundary="));
            let boundary = ct
                .strip_prefix("multipart/form-data; boundary=")
                .unwrap_or("");
            assert_ne!(boundary, "----FeatherFormBoundary7MA4YWxkTrZu0gW");
            let body_str = String::from_utf8_lossy(&sub.body);
            assert!(body_str.contains(&format!("--{boundary}\r\n")));
            assert!(body_str.contains(&format!("--{boundary}--\r\n")));
            assert!(body_str.contains("Content-Disposition: form-data; name=\"a%22b\"\r\n"));
            assert!(
                body_str.contains("contains ----FeatherFormBoundary7MA4YWxkTrZu0gW inside body")
            );
        }
    });

    // FormEnctype & FormMethod helpers.
    assert_eq!(FormMethod::parse("POST"), FormMethod::Post);
    assert_eq!(FormMethod::parse("dialog"), FormMethod::Get);
    assert_eq!(FormEnctype::parse("text/plain"), FormEnctype::TextPlain);
    assert_eq!(FormEnctype::parse("unknown"), FormEnctype::UrlEncoded);
}

#[test]
fn tab_focus_cycling_respects_tabindex_and_disabled() {
    let mut doc = Document::new();
    let root = doc.root();
    let body = el(&mut doc, root, atom::BODY, &[]);

    let a_zero = el(&mut doc, body, atom::INPUT, &[]);
    let b_pos2 = el(&mut doc, body, atom::INPUT, &[(atom::TABINDEX, "2")]);
    let c_neg = el(&mut doc, body, atom::INPUT, &[(atom::TABINDEX, "-1")]);
    let _d_dis = el(&mut doc, body, atom::INPUT, &[(atom::DISABLED, "")]);
    let e_pos1 = el(&mut doc, body, atom::BUTTON, &[(atom::TABINDEX, "1")]);
    let f_div0 = el(&mut doc, body, atom::DIV, &[(atom::TABINDEX, "0")]);
    let hidden_wrap = el(&mut doc, body, atom::DIV, &[(atom::HIDDEN, "")]);
    let _g_hid = el(&mut doc, hidden_wrap, atom::INPUT, &[]);
    let h_pos1_second = el(&mut doc, body, atom::TEXTAREA, &[(atom::TABINDEX, "1")]);

    let expected = vec![e_pos1, h_pos1_second, b_pos2, a_zero, f_div0];
    assert_eq!(focusable_order(&doc), expected);

    let mut state = FormState::new();
    for &node in &expected {
        assert_eq!(state.next_focusable(&doc), Some(node));
    }
    // Wraps around to first.
    assert_eq!(state.next_focusable(&doc), Some(e_pos1));
    // Shift+Tab wraps backward to last.
    assert_eq!(state.prev_focusable(&doc), Some(f_div0));
    assert_eq!(state.prev_focusable(&doc), Some(a_zero));

    // Negative tabindex can be programmatically focused, disabled cannot.
    assert!(state.focus(&doc, c_neg));
    assert_eq!(state.focused(), Some(c_neg));
    assert!(!state.focus(&doc, _d_dis));
    assert!(!state.focus(&doc, _g_hid));
}

#[test]
fn hostile_inputs_never_panic_or_overflow_stack() {
    // 1. Deeply nested DOM (2,000 levels) with fieldset/form/label at the top.
    let mut doc = Document::new();
    let root = doc.root();
    let form = el(&mut doc, root, atom::FORM, &[]);
    let fs = el(&mut doc, form, atom::FIELDSET, &[(atom::DISABLED, "")]);
    let mut parent = el(&mut doc, fs, atom::LEGEND, &[]);
    for _ in 0..2_000 {
        parent = el(&mut doc, parent, atom::DIV, &[]);
    }
    let deep_input = el(&mut doc, parent, atom::INPUT, &[(atom::NAME, "deep")]);
    assert_eq!(form_owner(&doc, deep_input), Some(form));
    assert!(!is_disabled(&doc, deep_input));

    // 2. Non-char-boundary indices & extreme step values.
    let mut ed = TextEditState::new("🦀é", false);
    ed.set_selection(1, 3); // inside 4-byte '🦀' -> safely clamped to char boundary 0!
    assert_eq!(ed.selection_range(), (0, 0));
    ed.set_caret(usize::MAX);
    assert_eq!(ed.caret(), ed.value().len());

    let mut state = FormState::new();
    let num = el(
        &mut doc,
        form,
        atom::INPUT,
        &[
            (atom::TYPE, "number"),
            (atom::VALUE, "1e300"),
            (atom::STEP, "1e-300"),
        ],
    );
    let _ = state.step_up(&doc, num, i64::MAX);
    let _ = state.step_down(&doc, num, i64::MIN);
    let _ = check_validity(&doc, &state, num);

    // 3. Non-form node and destroyed node handled safely.
    with_url("https://example.org/", |base| {
        assert_eq!(
            build_submission(&doc, &state, deep_input, None, &base),
            Err(FormError::NotAForm)
        );
    });
    let temp = el(&mut doc, form, atom::INPUT, &[]);
    doc.destroy_node(temp);
    assert_eq!(form_owner(&doc, temp), None);
    assert!(!is_disabled(&doc, temp));
    assert!(!will_validate(&doc, temp));
    assert!(check_validity(&doc, &state, temp).is_valid());
}

#[test]
fn advanced_html5_edge_cases() {
    let mut doc = Document::new();
    let root = doc.root();
    let body = el(&mut doc, root, atom::BODY, &[]);

    // 1. `<form novalidate>` bypasses invalid required field; non-submit button does not override.
    let form = el(
        &mut doc,
        body,
        atom::FORM,
        &[(atom::ACTION, "/ok"), (atom::NOVALIDATE, "")],
    );
    let _req = el(
        &mut doc,
        form,
        atom::INPUT,
        &[(atom::NAME, "req"), (atom::REQUIRED, "")],
    );
    let _charset = el(
        &mut doc,
        form,
        atom::INPUT,
        &[(atom::TYPE, "hidden"), (atom::NAME, "_charset_")],
    );
    let non_submit = el(
        &mut doc,
        form,
        atom::BUTTON,
        &[
            (atom::TYPE, "button"),
            (atom::NAME, "ignored_btn"),
            (atom::VALUE, "bad"),
            (atom::FORMACTION, "/evil"),
            (atom::FORMMETHOD, "post"),
        ],
    );
    let img_named = el(
        &mut doc,
        form,
        atom::INPUT,
        &[(atom::TYPE, "image"), (atom::NAME, "pin")],
    );
    let img_unnamed = el(&mut doc, form, atom::INPUT, &[(atom::TYPE, "image")]);
    let sel_multi = el(
        &mut doc,
        form,
        atom::SELECT,
        &[(atom::NAME, "tags"), (atom::MULTIPLE, "")],
    );
    let _t1 = el_text(
        &mut doc,
        sel_multi,
        atom::OPTION,
        &[(atom::VALUE, "rust"), (atom::SELECTED, "")],
        "Rust",
    );
    let _t2 = el_text(
        &mut doc,
        sel_multi,
        atom::OPTION,
        &[(atom::VALUE, "web"), (atom::SELECTED, "")],
        "Web",
    );
    let _t3_dis = el_text(
        &mut doc,
        sel_multi,
        atom::OPTION,
        &[
            (atom::VALUE, "skip"),
            (atom::SELECTED, ""),
            (atom::DISABLED, ""),
        ],
        "Skip",
    );
    let sel_size3 = el(&mut doc, form, atom::SELECT, &[(atom::SIZE, "3")]);
    let _sz_opt = el_text(&mut doc, sel_size3, atom::OPTION, &[(atom::VALUE, "a")], "A");

    let state = FormState::new();
    // size > 1 with no `selected` attr defaults to empty selection.
    assert!(state.selected_options(&doc, sel_size3).is_empty());

    with_url("https://example.org/dir/index.html", |base| {
        let res = build_submission(&doc, &state, form, Some(non_submit), &base);
        assert!(res.is_ok());
        if let Ok(sub) = res {
            assert_eq!(sub.method, FormMethod::Get);
            assert_eq!(
                sub.url.href(),
                "https://example.org/ok?req=&_charset_=UTF-8&tags=rust&tags=web"
            );
        }

        let img_entries = construct_entry_list(&doc, &state, form, Some(img_named));
        assert!(img_entries.contains(&FormEntry {
            name: "pin.x".to_owned(),
            value: "0".to_owned()
        }));
        assert!(img_entries.contains(&FormEntry {
            name: "pin.y".to_owned(),
            value: "0".to_owned()
        }));

        let unnamed_img_entries = construct_entry_list(&doc, &state, form, Some(img_unnamed));
        assert!(unnamed_img_entries.contains(&FormEntry {
            name: "x".to_owned(),
            value: "0".to_owned()
        }));
        assert!(unnamed_img_entries.contains(&FormEntry {
            name: "y".to_owned(),
            value: "0".to_owned()
        }));
    });

    // 2. Unnamed radios stay independent; duplicate `checked` radios pick last in tree order.
    let unnamed_r1 = el(&mut doc, body, atom::INPUT, &[(atom::TYPE, "radio")]);
    let unnamed_r2 = el(&mut doc, body, atom::INPUT, &[(atom::TYPE, "radio")]);
    let dup_r1 = el(
        &mut doc,
        body,
        atom::INPUT,
        &[
            (atom::TYPE, "radio"),
            (atom::NAME, "dup"),
            (atom::CHECKED, ""),
        ],
    );
    let dup_r2 = el(
        &mut doc,
        body,
        atom::INPUT,
        &[
            (atom::TYPE, "radio"),
            (atom::NAME, "dup"),
            (atom::CHECKED, ""),
        ],
    );
    let mut state2 = FormState::new();
    assert!(!state2.is_checked(&doc, dup_r1));
    assert!(state2.is_checked(&doc, dup_r2));
    state2.activate_control(&doc, unnamed_r1);
    state2.activate_control(&doc, unnamed_r2);
    assert!(state2.is_checked(&doc, unnamed_r1));
    assert!(state2.is_checked(&doc, unnamed_r2));

    // 3. Step base from `value` attribute when `min` is absent.
    let step_val_base = el(
        &mut doc,
        form,
        atom::INPUT,
        &[
            (atom::TYPE, "number"),
            (atom::VALUE, "0.5"),
            (atom::STEP, "1"),
        ],
    );
    state2.set_value(&doc, step_val_base, "2.5");
    assert!(check_validity(&doc, &state2, step_val_base).is_valid());
    state2.set_value(&doc, step_val_base, "2");
    assert!(check_validity(&doc, &state2, step_val_base).step_mismatch);

    // 4. Pattern unicodeSets (`v`) intersection AND `u`-mode fallback (`[--]+`).
    let pat_v = el(
        &mut doc,
        form,
        atom::INPUT,
        &[(atom::PATTERN, r"[\p{ASCII_Hex_Digit}&&[0-9a-f]]+")],
    );
    state2.set_value(&doc, pat_v, "deadbeef09");
    assert!(check_validity(&doc, &state2, pat_v).is_valid());
    state2.set_value(&doc, pat_v, "DEADBEEF");
    assert!(check_validity(&doc, &state2, pat_v).pattern_mismatch);

    let pat_u_fallback = el(&mut doc, form, atom::INPUT, &[(atom::PATTERN, "[--]+")]);
    state2.set_value(&doc, pat_u_fallback, "---");
    assert!(check_validity(&doc, &state2, pat_u_fallback).is_valid());
    state2.set_value(&doc, pat_u_fallback, "abc");
    assert!(check_validity(&doc, &state2, pat_u_fallback).pattern_mismatch);

    // 5. Reset button activation resets its owning form and clears dirty_value.
    let reset_form_node = el(&mut doc, body, atom::FORM, &[]);
    let ta_req = el_text(
        &mut doc,
        reset_form_node,
        atom::TEXTAREA,
        &[(atom::MINLENGTH, "5")],
        "hi",
    );
    let reset_btn = el(&mut doc, reset_form_node, atom::INPUT, &[(atom::TYPE, "reset")]);
    assert!(check_validity(&doc, &state2, ta_req).is_valid()); // untouched -> not dirty
    state2.insert_str(&doc, ta_req, "!");
    assert!(check_validity(&doc, &state2, ta_req).too_short);
    assert_eq!(state2.activate_control(&doc, reset_btn), Some(reset_btn));
    assert_eq!(state2.value(&doc, ta_req), "hi");
    assert!(!state2.is_dirty_value(ta_req));
    assert!(check_validity(&doc, &state2, ta_req).is_valid());

    // 6. TextEditState collapses selection cleanly on non-extending Left/Right.
    let mut ed = TextEditState::new("abcdef", false);
    ed.set_selection(2, 5); // "cde"
    ed.move_left(false);
    assert_eq!(ed.selection_range(), (2, 2));
    ed.set_selection(5, 2); // reversed selection "cde"
    ed.move_right(false);
    assert_eq!(ed.selection_range(), (5, 5));
}

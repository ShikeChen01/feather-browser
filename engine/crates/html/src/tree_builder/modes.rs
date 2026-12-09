//! The rules for parsing tokens: the insertion modes of 13.2.6.4, the
//! foreign content rules of 13.2.6.5, and the adoption agency algorithm.
//!
//! Each mode is one method that matches on the token in the order the
//! standard lists the cases. "Process the token using the rules for X" is a
//! call to X's method; "reprocess the token" is returning
//! [`Step::Reprocess`], which sends the token round the dispatcher again.

use super::*;

use ErrorCode as E;

impl TreeBuilder<'_> {
    pub(super) fn run_mode(&mut self, mode: Mode, tok: &Tok<'_>) -> Step {
        match mode {
            Mode::Initial => self.initial(tok),
            Mode::BeforeHtml => self.before_html(tok),
            Mode::BeforeHead => self.before_head(tok),
            Mode::InHead => self.in_head(tok),
            Mode::InHeadNoscript => self.in_head_noscript(tok),
            Mode::AfterHead => self.after_head(tok),
            Mode::InBody => self.in_body(tok),
            Mode::Text => self.text(tok),
            Mode::InTable => self.in_table(tok),
            Mode::InTableText => self.in_table_text(tok),
            Mode::InCaption => self.in_caption(tok),
            Mode::InColumnGroup => self.in_column_group(tok),
            Mode::InTableBody => self.in_table_body(tok),
            Mode::InRow => self.in_row(tok),
            Mode::InCell => self.in_cell(tok),
            Mode::InTemplate => self.in_template(tok),
            Mode::AfterBody => self.after_body(tok),
            Mode::InFrameset => self.in_frameset(tok),
            Mode::AfterFrameset => self.after_frameset(tok),
            Mode::AfterAfterBody => self.after_after_body(tok),
            Mode::AfterAfterFrameset => self.after_after_frameset(tok),
        }
    }

    /// A parse error whose token is then ignored.
    fn ignore(&mut self, code: ErrorCode) -> Step {
        self.error(code);
        Step::Done
    }

    fn document_location(&self) -> Option<Location> {
        Some((self.doc.root(), None))
    }

    /// The location "(the first element in the stack of open elements,
    /// null)".
    fn html_element_location(&self) -> Option<Location> {
        self.open.first().map(|&html| (html, None))
    }

    // ----- 13.2.6.4.1 The "initial" insertion mode -----

    fn initial(&mut self, tok: &Tok<'_>) -> Step {
        match *tok {
            Tok::Chars(_, Chars::Whitespace) => {}
            Tok::Comment(data) => self.insert_comment(data, self.document_location()),
            Tok::Pi(pi) => self.insert_processing_instruction(pi, self.document_location()),
            Tok::Doctype(doctype) => {
                if doctype.name() != Some("html")
                    || doctype.public_id().is_some()
                    || doctype
                        .system_id()
                        .is_some_and(|s| s != "about:legacy-compat")
                {
                    self.error(E::NonConformingDoctype);
                }
                let node = self.doc.create_doctype(
                    doctype.name().unwrap_or(""),
                    doctype.public_id().unwrap_or(""),
                    doctype.system_id().unwrap_or(""),
                );
                self.doc.append_child(self.doc.root(), node);
                if !self.options.iframe_srcdoc {
                    self.doc.set_quirks_mode(quirks_mode_for(doctype));
                }
                self.mode = Mode::BeforeHtml;
            }
            _ => {
                if !self.options.iframe_srcdoc {
                    self.error(E::MissingDoctype);
                    self.doc.set_quirks_mode(QuirksMode::Quirks);
                }
                self.mode = Mode::BeforeHtml;
                return Step::Reprocess;
            }
        }
        Step::Done
    }

    // ----- 13.2.6.4.2 The "before html" insertion mode -----

    fn before_html(&mut self, tok: &Tok<'_>) -> Step {
        match *tok {
            Tok::Doctype(_) => return self.ignore(E::UnexpectedDoctype),
            Tok::Comment(data) => self.insert_comment(data, self.document_location()),
            Tok::Pi(pi) => self.insert_processing_instruction(pi, self.document_location()),
            Tok::Chars(_, Chars::Whitespace) => {}
            Tok::Start(t) if t.name == a::HTML => {
                let element = self.create_element(&t, Namespace::Html);
                self.doc.append_child(self.doc.root(), element);
                self.push(element);
                self.mode = Mode::BeforeHead;
            }
            Tok::End(t) if !matches!(t.name, a::HEAD | a::BODY | a::HTML | a::BR) => {
                return self.ignore(E::UnexpectedEndTag);
            }
            _ => {
                let element = self.doc.create_element(Namespace::Html, a::HTML);
                self.doc.append_child(self.doc.root(), element);
                self.push(element);
                self.mode = Mode::BeforeHead;
                return Step::Reprocess;
            }
        }
        Step::Done
    }

    // ----- 13.2.6.4.3 The "before head" insertion mode -----

    fn before_head(&mut self, tok: &Tok<'_>) -> Step {
        match *tok {
            Tok::Chars(_, Chars::Whitespace) => {}
            Tok::Comment(data) => self.insert_comment(data, None),
            Tok::Pi(pi) => self.insert_processing_instruction(pi, None),
            Tok::Doctype(_) => return self.ignore(E::UnexpectedDoctype),
            Tok::Start(t) if t.name == a::HTML => return self.in_body(tok),
            Tok::Start(t) if t.name == a::HEAD => {
                let head = self.insert_html_element(&t);
                self.head = Some(head);
                self.mode = Mode::InHead;
            }
            Tok::End(t) if !matches!(t.name, a::HEAD | a::BODY | a::HTML | a::BR) => {
                return self.ignore(E::UnexpectedEndTag);
            }
            _ => {
                let head = self.insert_synthetic(a::HEAD);
                self.head = Some(head);
                self.mode = Mode::InHead;
                return Step::Reprocess;
            }
        }
        Step::Done
    }

    // ----- 13.2.6.4.4 The "in head" insertion mode -----

    fn in_head(&mut self, tok: &Tok<'_>) -> Step {
        match *tok {
            Tok::Chars(data, Chars::Whitespace) => self.insert_characters(data),
            Tok::Comment(data) => self.insert_comment(data, None),
            Tok::Pi(pi) => self.insert_processing_instruction(pi, None),
            Tok::Doctype(_) => return self.ignore(E::UnexpectedDoctype),
            Tok::Start(t) if t.name == a::HTML => return self.in_body(tok),
            Tok::Start(t)
                if matches!(
                    t.name,
                    a::BASE | a::BASEFONT | a::BGSOUND | a::LINK | a::META
                ) =>
            {
                // (A `meta` cannot change the encoding here: the input is
                // already decoded.)
                self.insert_html_element(&t);
                self.pop();
                self.acknowledge_self_closing();
            }
            Tok::Start(t) if t.name == a::TITLE => self.parse_text_element(&t, State::Rcdata),
            Tok::Start(t)
                if matches!(t.name, a::NOFRAMES | a::STYLE)
                    || (t.name == a::NOSCRIPT && self.options.scripting) =>
            {
                self.parse_text_element(&t, State::Rawtext)
            }
            Tok::Start(t) if t.name == a::NOSCRIPT => {
                self.insert_html_element(&t);
                self.mode = Mode::InHeadNoscript;
            }
            Tok::Start(t) if t.name == a::SCRIPT => {
                // Scripts are not run, so none of the script-specific flags
                // matter; what is left is a raw text element.
                self.insert_html_element(&t);
                self.switch_to = Some(State::ScriptData);
                self.original_mode = self.mode;
                self.mode = Mode::Text;
            }
            Tok::End(t) if t.name == a::HEAD => {
                self.pop();
                self.mode = Mode::AfterHead;
            }
            Tok::Start(t) if t.name == a::TEMPLATE => {
                self.insert_marker();
                self.frameset_ok = false;
                self.mode = Mode::InTemplate;
                self.template_modes.push(Mode::InTemplate);
                // Computed before the template is pushed: afterwards the
                // appropriate place would be inside its own contents (or
                // attached shadow root).
                let (parent, before) = self.appropriate_place(None);
                if let Some(init) = self.declarative_shadow_init(&t)
                    && self.declarative_shadows.try_reserve(1).is_ok()
                    && let Ok(shadow_root) = self.doc.attach_shadow(parent, init)
                {
                    // WHATWG HTML §13.2.6.4.4 (streaming declarative shadow
                    // DOM): attach the shadow root immediately, leave the
                    // declarative `<template>` out of the host's light tree,
                    // and route insertions into `shadow_root` until this
                    // scaffolding `<template>` is popped.
                    let template = self.doc.create_element(Namespace::Html, a::TEMPLATE);
                    self.declarative_shadows.push((template, shadow_root));
                    self.push(template);
                } else {
                    let template = self.create_element(&t, Namespace::Html);
                    self.push(template);
                    self.doc.insert_before(parent, template, before);
                }
            }
            Tok::End(t) if t.name == a::TEMPLATE => {
                if !self.is_open(a::TEMPLATE) {
                    return self.ignore(E::UnexpectedEndTag);
                }
                self.generate_all_implied_end_tags_thoroughly();
                if !self.current_is(a::TEMPLATE) {
                    self.error(E::UnclosedElements);
                }
                self.pop_until(a::TEMPLATE);
                self.clear_formatting_to_marker();
                self.template_modes.pop();
                self.reset_insertion_mode();
            }
            Tok::Start(t) if t.name == a::HEAD => return self.ignore(E::UnexpectedStartTag),
            Tok::End(t) if !matches!(t.name, a::BODY | a::HTML | a::BR) => {
                return self.ignore(E::UnexpectedEndTag);
            }
            _ => {
                self.pop();
                self.mode = Mode::AfterHead;
                return Step::Reprocess;
            }
        }
        Step::Done
    }

    // ----- 13.2.6.4.5 The "in head noscript" insertion mode -----

    fn in_head_noscript(&mut self, tok: &Tok<'_>) -> Step {
        match *tok {
            Tok::Doctype(_) => return self.ignore(E::UnexpectedDoctype),
            Tok::Start(t) if t.name == a::HTML => return self.in_body(tok),
            Tok::End(t) if t.name == a::NOSCRIPT => {
                self.pop();
                self.mode = Mode::InHead;
            }
            Tok::Chars(_, Chars::Whitespace) | Tok::Comment(_) | Tok::Pi(_) => {
                return self.in_head(tok);
            }
            Tok::Start(t)
                if matches!(
                    t.name,
                    a::BASEFONT | a::BGSOUND | a::LINK | a::META | a::NOFRAMES | a::STYLE
                ) =>
            {
                return self.in_head(tok);
            }
            Tok::Start(t) if matches!(t.name, a::HEAD | a::NOSCRIPT) => {
                return self.ignore(E::UnexpectedStartTag);
            }
            Tok::End(t) if t.name != a::BR => return self.ignore(E::UnexpectedEndTag),
            _ => {
                self.error(match tok {
                    Tok::Chars(..) => E::UnexpectedCharacter,
                    Tok::Eof => E::UnexpectedEof,
                    Tok::End(_) => E::UnexpectedEndTag,
                    _ => E::UnexpectedStartTag,
                });
                self.pop();
                self.mode = Mode::InHead;
                return Step::Reprocess;
            }
        }
        Step::Done
    }

    // ----- 13.2.6.4.6 The "after head" insertion mode -----

    fn after_head(&mut self, tok: &Tok<'_>) -> Step {
        match *tok {
            Tok::Chars(data, Chars::Whitespace) => self.insert_characters(data),
            Tok::Comment(data) => self.insert_comment(data, None),
            Tok::Pi(pi) => self.insert_processing_instruction(pi, None),
            Tok::Doctype(_) => return self.ignore(E::UnexpectedDoctype),
            Tok::Start(t) if t.name == a::HTML => return self.in_body(tok),
            Tok::Start(t) if t.name == a::BODY => {
                self.insert_html_element(&t);
                self.frameset_ok = false;
                self.mode = Mode::InBody;
            }
            Tok::Start(t) if t.name == a::FRAMESET => {
                self.insert_html_element(&t);
                self.mode = Mode::InFrameset;
            }
            Tok::Start(t)
                if matches!(
                    t.name,
                    a::BASE
                        | a::BASEFONT
                        | a::BGSOUND
                        | a::LINK
                        | a::META
                        | a::NOFRAMES
                        | a::SCRIPT
                        | a::STYLE
                        | a::TEMPLATE
                        | a::TITLE
                ) =>
            {
                self.error(E::UnexpectedStartTag);
                let Some(head) = self.head else {
                    return Step::Done;
                };
                self.push(head);
                let step = self.in_head(tok);
                // It might not be the current node any more.
                self.remove_from_stack(head);
                return step;
            }
            Tok::End(t) if t.name == a::TEMPLATE => return self.in_head(tok),
            Tok::Start(t) if t.name == a::HEAD => return self.ignore(E::UnexpectedStartTag),
            Tok::End(t) if !matches!(t.name, a::BODY | a::HTML | a::BR) => {
                return self.ignore(E::UnexpectedEndTag);
            }
            _ => {
                self.insert_synthetic(a::BODY);
                self.frameset_ok = true;
                self.mode = Mode::InBody;
                return Step::Reprocess;
            }
        }
        Step::Done
    }

    // ----- 13.2.6.4.7 The "in body" insertion mode -----

    /// The check `</body>`, `</html>` and end-of-file make: anything still
    /// open that an end tag would not be implied for is an error.
    fn check_open_elements_at_end(&mut self) {
        let unclosed = self.open.iter().any(|&element| {
            !matches!(
                self.html_name(element),
                Some(
                    a::DD
                        | a::DT
                        | a::LI
                        | a::OPTGROUP
                        | a::OPTION
                        | a::P
                        | a::RB
                        | a::RP
                        | a::RT
                        | a::RTC
                        | a::TBODY
                        | a::TD
                        | a::TFOOT
                        | a::TH
                        | a::THEAD
                        | a::TR
                        | a::BODY
                        | a::HTML
                )
            )
        });
        if unclosed {
            self.error(E::UnexpectedEof);
        }
    }

    /// The steps shared by the `li`, `dd` and `dt` start tags: close an
    /// open item of the same kind, unless a special element is in the way.
    fn close_open_list_item(&mut self, closes: impl Fn(Atom) -> bool) {
        for index in (0..self.open.len()).rev() {
            let Some(name) = self.doc.element_name(self.open[index]) else {
                continue;
            };
            if name.ns == Namespace::Html && closes(name.local) {
                self.generate_implied_end_tags(Some(name.local));
                if !self.current_is(name.local) {
                    self.error(E::UnclosedElements);
                }
                self.pop_until(name.local);
                break;
            }
            if is_special(name)
                && !(name.ns == Namespace::Html && matches!(name.local, a::ADDRESS | a::DIV | a::P))
            {
                break;
            }
        }
    }

    /// The steps of the end tags that close one named element in scope
    /// (`</div>`, `</ul>`, `</li>`, `</dd>`, ...).
    fn close_element_in_scope(&mut self, name: Atom, scope: Scope, except: Option<Atom>) {
        if !self.has_in_scope(name, scope) {
            self.error(E::UnexpectedEndTag);
            return;
        }
        self.generate_implied_end_tags(except);
        if !self.current_is(name) {
            self.error(E::UnclosedElements);
        }
        self.pop_until(name);
    }

    /// The "any other end tag" steps of the "in body" insertion mode.
    fn any_other_end_tag(&mut self, name: Atom) {
        for index in (0..self.open.len()).rev() {
            let node = self.open[index];
            if self.doc.is_html_element(node, name) {
                self.generate_implied_end_tags(Some(name));
                if self.current() != node {
                    self.error(E::UnclosedElements);
                }
                self.pop_until_node(node);
                return;
            }
            if self.doc.element_name(node).is_some_and(is_special) {
                self.error(E::UnexpectedEndTag);
                return;
            }
        }
    }

    fn in_body(&mut self, tok: &Tok<'_>) -> Step {
        match *tok {
            Tok::Chars(_, Chars::Null) => return self.ignore(E::UnexpectedNullCharacter),
            Tok::Chars(data, Chars::Whitespace) => {
                self.reconstruct_formatting();
                self.insert_characters(data);
            }
            Tok::Chars(data, Chars::Other) => {
                self.reconstruct_formatting();
                self.insert_characters(data);
                self.frameset_ok = false;
            }
            Tok::Comment(data) => self.insert_comment(data, None),
            Tok::Pi(pi) => self.insert_processing_instruction(pi, None),
            Tok::Doctype(_) => return self.ignore(E::UnexpectedDoctype),
            Tok::Start(t) if t.name == a::HTML => {
                self.error(E::UnexpectedStartTag);
                if !self.is_open(a::TEMPLATE)
                    && let Some(&html) = self.open.first()
                {
                    self.add_missing_attributes(html, &t);
                }
            }
            Tok::Start(t)
                if matches!(
                    t.name,
                    a::BASE
                        | a::BASEFONT
                        | a::BGSOUND
                        | a::LINK
                        | a::META
                        | a::NOFRAMES
                        | a::SCRIPT
                        | a::STYLE
                        | a::TEMPLATE
                        | a::TITLE
                ) =>
            {
                return self.in_head(tok);
            }
            Tok::End(t) if t.name == a::TEMPLATE => return self.in_head(tok),
            Tok::Start(t) if t.name == a::BODY => {
                self.error(E::UnexpectedStartTag);
                let body = self
                    .open
                    .get(1)
                    .copied()
                    .filter(|&e| self.doc.is_html_element(e, a::BODY));
                if let Some(body) = body
                    && !self.is_open(a::TEMPLATE)
                {
                    self.frameset_ok = false;
                    self.add_missing_attributes(body, &t);
                }
            }
            Tok::Start(t) if t.name == a::FRAMESET => {
                self.error(E::UnexpectedStartTag);
                let body = self
                    .open
                    .get(1)
                    .copied()
                    .filter(|&e| self.doc.is_html_element(e, a::BODY));
                if let Some(body) = body
                    && self.frameset_ok
                {
                    self.doc.detach(body);
                    while self.pop().is_some() {}
                    self.insert_html_element(&t);
                    self.mode = Mode::InFrameset;
                }
            }
            Tok::Eof => {
                if !self.template_modes.is_empty() {
                    return self.in_template(tok);
                }
                self.check_open_elements_at_end();
                // Stop parsing.
            }
            Tok::End(t) if t.name == a::BODY => {
                if !self.has_in_scope(a::BODY, Scope::Default) {
                    return self.ignore(E::UnexpectedEndTag);
                }
                self.check_open_elements_at_end();
                self.mode = Mode::AfterBody;
            }
            Tok::End(t) if t.name == a::HTML => {
                if !self.has_in_scope(a::BODY, Scope::Default) {
                    return self.ignore(E::UnexpectedEndTag);
                }
                self.check_open_elements_at_end();
                self.mode = Mode::AfterBody;
                return Step::Reprocess;
            }
            Tok::Start(t)
                if matches!(
                    t.name,
                    a::ADDRESS
                        | a::ARTICLE
                        | a::ASIDE
                        | a::BLOCKQUOTE
                        | a::CENTER
                        | a::DETAILS
                        | a::DIALOG
                        | a::DIR
                        | a::DIV
                        | a::DL
                        | a::FIELDSET
                        | a::FIGCAPTION
                        | a::FIGURE
                        | a::FOOTER
                        | a::HEADER
                        | a::HGROUP
                        | a::MAIN
                        | a::MENU
                        | a::NAV
                        | a::OL
                        | a::P
                        | a::SEARCH
                        | a::SECTION
                        | a::SUMMARY
                        | a::UL
                ) =>
            {
                self.close_p_if_in_button_scope();
                self.insert_html_element(&t);
            }
            Tok::Start(t) if is_heading(t.name) => {
                self.close_p_if_in_button_scope();
                if self
                    .current_name()
                    .is_some_and(|n| n.ns == Namespace::Html && is_heading(n.local))
                {
                    self.error(E::UnclosedElements);
                    self.pop();
                }
                self.insert_html_element(&t);
            }
            Tok::Start(t) if matches!(t.name, a::PRE | a::LISTING) => {
                self.close_p_if_in_button_scope();
                self.insert_html_element(&t);
                self.ignore_lf = true;
                self.frameset_ok = false;
            }
            Tok::Start(t) if t.name == a::FORM => {
                let in_template = self.parsing_template_contents();
                if self.form.is_some() && !in_template {
                    return self.ignore(E::UnexpectedStartTag);
                }
                self.close_p_if_in_button_scope();
                let form = self.insert_html_element(&t);
                if !in_template {
                    self.form = Some(form);
                }
            }
            Tok::Start(t) if t.name == a::LI => {
                self.frameset_ok = false;
                self.close_open_list_item(|n| n == a::LI);
                self.close_p_if_in_button_scope();
                self.insert_html_element(&t);
            }
            Tok::Start(t) if matches!(t.name, a::DD | a::DT) => {
                self.frameset_ok = false;
                self.close_open_list_item(|n| matches!(n, a::DD | a::DT));
                self.close_p_if_in_button_scope();
                self.insert_html_element(&t);
            }
            Tok::Start(t) if t.name == a::PLAINTEXT => {
                self.close_p_if_in_button_scope();
                self.insert_html_element(&t);
                self.switch_to = Some(State::Plaintext);
            }
            Tok::Start(t) if t.name == a::BUTTON => {
                if self.has_in_scope(a::BUTTON, Scope::Default) {
                    self.error(E::UnexpectedStartTag);
                    self.generate_implied_end_tags(None);
                    self.pop_until(a::BUTTON);
                }
                self.reconstruct_formatting();
                self.insert_html_element(&t);
                self.frameset_ok = false;
            }
            Tok::End(t)
                if matches!(
                    t.name,
                    a::ADDRESS
                        | a::ARTICLE
                        | a::ASIDE
                        | a::BLOCKQUOTE
                        | a::BUTTON
                        | a::CENTER
                        | a::DETAILS
                        | a::DIALOG
                        | a::DIR
                        | a::DIV
                        | a::DL
                        | a::FIELDSET
                        | a::FIGCAPTION
                        | a::FIGURE
                        | a::FOOTER
                        | a::HEADER
                        | a::HGROUP
                        | a::LISTING
                        | a::MAIN
                        | a::MENU
                        | a::NAV
                        | a::OL
                        | a::PRE
                        | a::SEARCH
                        | a::SECTION
                        | a::SELECT
                        | a::SUMMARY
                        | a::UL
                ) =>
            {
                self.close_element_in_scope(t.name, Scope::Default, None);
            }
            Tok::End(t) if t.name == a::FORM => {
                if !self.parsing_template_contents() {
                    let node = self.form.take();
                    let Some(node) = node.filter(|&n| self.has_node_in_scope(n)) else {
                        return self.ignore(E::UnexpectedEndTag);
                    };
                    self.generate_implied_end_tags(None);
                    if self.current() != node {
                        self.error(E::UnclosedElements);
                    }
                    self.remove_from_stack(node);
                } else {
                    self.close_element_in_scope(a::FORM, Scope::Default, None);
                }
            }
            Tok::End(t) if t.name == a::P => {
                if !self.has_in_scope(a::P, Scope::Button) {
                    self.error(E::UnexpectedEndTag);
                    self.insert_synthetic(a::P);
                }
                self.close_p_element();
            }
            Tok::End(t) if t.name == a::LI => {
                self.close_element_in_scope(a::LI, Scope::ListItem, Some(a::LI));
            }
            Tok::End(t) if matches!(t.name, a::DD | a::DT) => {
                self.close_element_in_scope(t.name, Scope::Default, Some(t.name));
            }
            Tok::End(t) if is_heading(t.name) => {
                if !self.has_in_scope_by(Scope::Default, is_heading) {
                    return self.ignore(E::UnexpectedEndTag);
                }
                self.generate_implied_end_tags(None);
                if !self.current_is(t.name) {
                    self.error(E::UnclosedElements);
                }
                self.pop_until_by(is_heading);
            }
            Tok::Start(t) if t.name == a::A => {
                let existing = self
                    .formatting
                    .iter()
                    .rev()
                    .map_while(|entry| *entry)
                    .find(|&e| self.doc.is_html_element(e, a::A));
                if let Some(existing) = existing {
                    self.error(E::UnexpectedStartTag);
                    self.adoption_agency(a::A);
                    if let Some(position) = self.formatting_position(existing) {
                        self.formatting.remove(position);
                    }
                    self.remove_from_stack(existing);
                }
                self.reconstruct_formatting();
                let element = self.insert_html_element(&t);
                self.push_formatting(element);
            }
            Tok::Start(t)
                if matches!(
                    t.name,
                    a::B | a::BIG
                        | a::CODE
                        | a::EM
                        | a::FONT
                        | a::I
                        | a::S
                        | a::SMALL
                        | a::STRIKE
                        | a::STRONG
                        | a::TT
                        | a::U
                ) =>
            {
                self.reconstruct_formatting();
                let element = self.insert_html_element(&t);
                self.push_formatting(element);
            }
            Tok::Start(t) if t.name == a::NOBR => {
                self.reconstruct_formatting();
                if self.has_in_scope(a::NOBR, Scope::Default) {
                    self.error(E::UnexpectedStartTag);
                    self.adoption_agency(a::NOBR);
                    self.reconstruct_formatting();
                }
                let element = self.insert_html_element(&t);
                self.push_formatting(element);
            }
            Tok::End(t)
                if matches!(
                    t.name,
                    a::A | a::B
                        | a::BIG
                        | a::CODE
                        | a::EM
                        | a::FONT
                        | a::I
                        | a::NOBR
                        | a::S
                        | a::SMALL
                        | a::STRIKE
                        | a::STRONG
                        | a::TT
                        | a::U
                ) =>
            {
                self.adoption_agency(t.name);
            }
            Tok::Start(t) if matches!(t.name, a::APPLET | a::MARQUEE | a::OBJECT) => {
                self.reconstruct_formatting();
                self.insert_html_element(&t);
                self.insert_marker();
                self.frameset_ok = false;
            }
            Tok::End(t) if matches!(t.name, a::APPLET | a::MARQUEE | a::OBJECT) => {
                if !self.has_in_scope(t.name, Scope::Default) {
                    return self.ignore(E::UnexpectedEndTag);
                }
                self.generate_implied_end_tags(None);
                if !self.current_is(t.name) {
                    self.error(E::UnclosedElements);
                }
                self.pop_until(t.name);
                self.clear_formatting_to_marker();
            }
            Tok::Start(t) if t.name == a::TABLE => {
                if self.doc.quirks_mode() != QuirksMode::Quirks {
                    self.close_p_if_in_button_scope();
                }
                self.insert_html_element(&t);
                self.frameset_ok = false;
                self.mode = Mode::InTable;
            }
            Tok::End(t) if t.name == a::BR => {
                // Treated as a `br` start tag without attributes.
                self.error(E::UnexpectedEndTag);
                return self.in_body(&Tok::Start(TagTok::synthetic(a::BR)));
            }
            Tok::Start(t)
                if matches!(
                    t.name,
                    a::AREA | a::BR | a::EMBED | a::IMG | a::KEYGEN | a::WBR
                ) =>
            {
                self.reconstruct_formatting();
                self.insert_html_element(&t);
                self.pop();
                self.acknowledge_self_closing();
                self.frameset_ok = false;
            }
            Tok::Start(t) if t.name == a::INPUT => {
                if self
                    .context
                    .is_some_and(|c| self.doc.is_html_element(c, a::SELECT))
                {
                    return self.ignore(E::UnexpectedStartTag);
                }
                if self.has_in_scope(a::SELECT, Scope::Default) {
                    self.error(E::UnexpectedStartTag);
                    self.pop_until(a::SELECT);
                }
                self.reconstruct_formatting();
                self.insert_html_element(&t);
                self.pop();
                self.acknowledge_self_closing();
                if !t
                    .attr("type")
                    .is_some_and(|v| v.eq_ignore_ascii_case("hidden"))
                {
                    self.frameset_ok = false;
                }
            }
            Tok::Start(t) if matches!(t.name, a::PARAM | a::SOURCE | a::TRACK) => {
                self.insert_html_element(&t);
                self.pop();
                self.acknowledge_self_closing();
            }
            Tok::Start(t) if t.name == a::HR => {
                self.close_p_if_in_button_scope();
                if self.has_in_scope(a::SELECT, Scope::Default) {
                    self.generate_implied_end_tags(None);
                    if self.has_in_scope(a::OPTION, Scope::Default)
                        || self.has_in_scope(a::OPTGROUP, Scope::Default)
                    {
                        self.error(E::UnexpectedStartTag);
                    }
                }
                self.insert_html_element(&t);
                self.pop();
                self.acknowledge_self_closing();
                self.frameset_ok = false;
            }
            Tok::Start(t) if t.name == a::IMAGE => {
                // "Don't ask."
                self.error(E::UnexpectedStartTag);
                return self.in_body(&Tok::Start(TagTok { name: a::IMG, ..t }));
            }
            Tok::Start(t) if t.name == a::TEXTAREA => {
                self.insert_html_element(&t);
                self.ignore_lf = true;
                self.switch_to = Some(State::Rcdata);
                self.original_mode = self.mode;
                self.frameset_ok = false;
                self.mode = Mode::Text;
            }
            Tok::Start(t) if t.name == a::XMP => {
                self.close_p_if_in_button_scope();
                self.reconstruct_formatting();
                self.frameset_ok = false;
                self.parse_text_element(&t, State::Rawtext);
            }
            Tok::Start(t) if t.name == a::IFRAME => {
                self.frameset_ok = false;
                self.parse_text_element(&t, State::Rawtext);
            }
            Tok::Start(t)
                if t.name == a::NOEMBED || (t.name == a::NOSCRIPT && self.options.scripting) =>
            {
                self.parse_text_element(&t, State::Rawtext);
            }
            Tok::Start(t) if t.name == a::SELECT => {
                if self
                    .context
                    .is_some_and(|c| self.doc.is_html_element(c, a::SELECT))
                {
                    return self.ignore(E::UnexpectedStartTag);
                }
                if self.has_in_scope(a::SELECT, Scope::Default) {
                    self.error(E::UnexpectedStartTag);
                    self.pop_until(a::SELECT);
                } else {
                    self.reconstruct_formatting();
                    self.insert_html_element(&t);
                    self.frameset_ok = false;
                }
            }
            Tok::Start(t) if t.name == a::OPTION => {
                if self.has_in_scope(a::SELECT, Scope::Default) {
                    self.generate_implied_end_tags(Some(a::OPTGROUP));
                    if self.has_in_scope(a::OPTION, Scope::Default) {
                        self.error(E::UnexpectedStartTag);
                    }
                } else if self.current_is(a::OPTION) {
                    self.pop();
                }
                self.reconstruct_formatting();
                self.insert_html_element(&t);
            }
            Tok::Start(t) if t.name == a::OPTGROUP => {
                if self.has_in_scope(a::SELECT, Scope::Default) {
                    self.generate_implied_end_tags(None);
                    if self.has_in_scope(a::OPTION, Scope::Default)
                        || self.has_in_scope(a::OPTGROUP, Scope::Default)
                    {
                        self.error(E::UnexpectedStartTag);
                    }
                } else if self.current_is(a::OPTION) {
                    self.pop();
                }
                self.reconstruct_formatting();
                self.insert_html_element(&t);
            }
            Tok::Start(t) if matches!(t.name, a::RB | a::RTC) => {
                if self.has_in_scope(a::RUBY, Scope::Default) {
                    self.generate_implied_end_tags(None);
                    if !self.current_is(a::RUBY) {
                        self.error(E::UnclosedElements);
                    }
                }
                self.insert_html_element(&t);
            }
            Tok::Start(t) if matches!(t.name, a::RP | a::RT) => {
                if self.has_in_scope(a::RUBY, Scope::Default) {
                    self.generate_implied_end_tags(Some(a::RTC));
                    if !self.current_is(a::RTC) && !self.current_is(a::RUBY) {
                        self.error(E::UnclosedElements);
                    }
                }
                self.insert_html_element(&t);
            }
            Tok::Start(t) if matches!(t.name, a::MATH | a::SVG) => {
                self.reconstruct_formatting();
                // The attribute adjustments happen when the element is
                // created in its namespace.
                let ns = if t.name == a::MATH {
                    Namespace::MathMl
                } else {
                    Namespace::Svg
                };
                self.insert_element(&t, ns);
                if t.self_closing {
                    self.pop();
                    self.acknowledge_self_closing();
                }
            }
            Tok::Start(t)
                if matches!(
                    t.name,
                    a::CAPTION
                        | a::COL
                        | a::COLGROUP
                        | a::FRAME
                        | a::HEAD
                        | a::TBODY
                        | a::TD
                        | a::TFOOT
                        | a::TH
                        | a::THEAD
                        | a::TR
                ) =>
            {
                return self.ignore(E::UnexpectedStartTag);
            }
            Tok::Start(t) => {
                self.reconstruct_formatting();
                self.insert_html_element(&t);
            }
            Tok::End(t) => self.any_other_end_tag(t.name),
        }
        Step::Done
    }

    /// The adoption agency algorithm, for the tag name `subject`.
    fn adoption_agency(&mut self, subject: Atom) {
        let current = self.current();
        if self.doc.is_html_element(current, subject) && self.formatting_position(current).is_none()
        {
            self.pop();
            return;
        }
        for _ in 0..8 {
            // The last element called `subject` after the last marker.
            let found = self
                .formatting
                .iter()
                .enumerate()
                .rev()
                .map_while(|(index, entry)| entry.map(|element| (index, element)))
                .find(|&(_, element)| self.doc.is_html_element(element, subject));
            let Some((formatting_index, formatting_element)) = found else {
                self.any_other_end_tag(subject);
                return;
            };
            let Some(stack_index) = self.stack_position(formatting_element) else {
                self.error(E::UnexpectedEndTag);
                self.formatting.remove(formatting_index);
                return;
            };
            if !self.has_node_in_scope(formatting_element) {
                self.error(E::UnexpectedEndTag);
                return;
            }
            if formatting_element != self.current() {
                self.error(E::UnclosedElements);
            }
            // The topmost special element below the formatting element.
            let furthest = (stack_index + 1..self.open.len())
                .find(|&i| self.doc.element_name(self.open[i]).is_some_and(is_special));
            let Some(furthest_index) = furthest else {
                self.pop_until_node(formatting_element);
                self.formatting.remove(formatting_index);
                return;
            };
            let furthest_block = self.open[furthest_index];
            let Some(&common_ancestor) = stack_index.checked_sub(1).and_then(|i| self.open.get(i))
            else {
                return;
            };
            let mut bookmark = formatting_index;
            let mut node_index = furthest_index;
            let mut last_node = furthest_block;
            let mut inner_loop_counter = 0;
            loop {
                inner_loop_counter += 1;
                // "The element immediately above node in the stack." When
                // node was just removed, everything above it kept its
                // index, so stepping one up is right in both cases.
                node_index -= 1;
                let node = self.open[node_index];
                if node == formatting_element {
                    break;
                }
                let mut position = self.formatting_position(node);
                if inner_loop_counter > 3
                    && let Some(p) = position
                {
                    self.formatting.remove(p);
                    if p < bookmark {
                        bookmark -= 1;
                    }
                    position = None;
                }
                let Some(position) = position else {
                    self.remove_from_stack_at(node_index);
                    continue;
                };
                // Replace node, in the list and on the stack, with a new
                // element made from the same token.
                let Some(replacement) = self.doc.clone_element_shallow(node) else {
                    continue;
                };
                self.formatting[position] = Some(replacement);
                self.note_closed(node);
                self.open[node_index] = replacement;
                self.note_opened(replacement);
                if last_node == furthest_block {
                    bookmark = position + 1;
                }
                self.doc.append_child(replacement, last_node);
                last_node = replacement;
            }
            let (parent, before) = self.appropriate_place(Some(common_ancestor));
            self.doc.insert_before(parent, last_node, before);

            let Some(new_element) = self.doc.clone_element_shallow(formatting_element) else {
                return;
            };
            self.doc.reparent_children(furthest_block, new_element);
            self.doc.append_child(furthest_block, new_element);

            if let Some(position) = self.formatting_position(formatting_element) {
                self.formatting.remove(position);
                if position < bookmark {
                    bookmark -= 1;
                }
            }
            let bookmark = bookmark.min(self.formatting.len());
            self.formatting.insert(bookmark, Some(new_element));

            self.remove_from_stack(formatting_element);
            let below = self
                .stack_position(furthest_block)
                .map_or(self.open.len(), |i| i + 1);
            self.open.insert(below, new_element);
            self.note_opened(new_element);
        }
    }

    // ----- 13.2.6.4.8 The "text" insertion mode -----

    fn text(&mut self, tok: &Tok<'_>) -> Step {
        match *tok {
            Tok::Chars(data, _) => self.insert_characters(data),
            Tok::Eof => {
                self.error(E::UnexpectedEof);
                self.pop();
                self.mode = self.original_mode;
                return Step::Reprocess;
            }
            Tok::End(_) => {
                // For `</script>` this is where a script runs: the parser
                // stops for the embedder when it asked to.
                let node = self.current();
                if self.options.pause_at_scripts && self.doc.is_html_element(node, a::SCRIPT) {
                    self.pending_script = Some(node);
                }
                self.pop();
                self.mode = self.original_mode;
            }
            _ => {}
        }
        Step::Done
    }

    // ----- 13.2.6.4.9 The "in table" insertion mode -----

    fn clear_stack_back_to_table_context(&mut self) {
        self.clear_stack_back_to(|n| n == a::TABLE);
    }

    fn in_table(&mut self, tok: &Tok<'_>) -> Step {
        match *tok {
            Tok::Chars(..)
                if matches!(
                    self.current_name(),
                    Some(ElementName {
                        ns: Namespace::Html,
                        local: a::TABLE | a::TBODY | a::TEMPLATE | a::TFOOT | a::THEAD | a::TR
                    })
                ) =>
            {
                self.pending_table_text.clear();
                self.pending_table_text_has_non_whitespace = false;
                self.original_mode = self.mode;
                self.mode = Mode::InTableText;
                return Step::Reprocess;
            }
            Tok::Comment(data) => self.insert_comment(data, None),
            Tok::Pi(pi) => self.insert_processing_instruction(pi, None),
            Tok::Doctype(_) => return self.ignore(E::UnexpectedDoctype),
            Tok::Start(t) if t.name == a::CAPTION => {
                self.clear_stack_back_to_table_context();
                self.insert_marker();
                self.insert_html_element(&t);
                self.mode = Mode::InCaption;
            }
            Tok::Start(t) if t.name == a::COLGROUP => {
                self.clear_stack_back_to_table_context();
                self.insert_html_element(&t);
                self.mode = Mode::InColumnGroup;
            }
            Tok::Start(t) if t.name == a::COL => {
                self.clear_stack_back_to_table_context();
                self.insert_synthetic(a::COLGROUP);
                self.mode = Mode::InColumnGroup;
                return Step::Reprocess;
            }
            Tok::Start(t) if matches!(t.name, a::TBODY | a::TFOOT | a::THEAD) => {
                self.clear_stack_back_to_table_context();
                self.insert_html_element(&t);
                self.mode = Mode::InTableBody;
            }
            Tok::Start(t) if matches!(t.name, a::TD | a::TH | a::TR) => {
                self.clear_stack_back_to_table_context();
                self.insert_synthetic(a::TBODY);
                self.mode = Mode::InTableBody;
                return Step::Reprocess;
            }
            Tok::Start(t) if t.name == a::TABLE => {
                self.error(E::UnexpectedStartTag);
                if self.has_in_scope(a::TABLE, Scope::Table) {
                    self.pop_until(a::TABLE);
                    self.reset_insertion_mode();
                    return Step::Reprocess;
                }
            }
            Tok::End(t) if t.name == a::TABLE => {
                if !self.has_in_scope(a::TABLE, Scope::Table) {
                    return self.ignore(E::UnexpectedEndTag);
                }
                self.pop_until(a::TABLE);
                self.reset_insertion_mode();
            }
            Tok::End(t)
                if matches!(
                    t.name,
                    a::BODY
                        | a::CAPTION
                        | a::COL
                        | a::COLGROUP
                        | a::HTML
                        | a::TBODY
                        | a::TD
                        | a::TFOOT
                        | a::TH
                        | a::THEAD
                        | a::TR
                ) =>
            {
                return self.ignore(E::UnexpectedEndTag);
            }
            Tok::Start(t) if matches!(t.name, a::STYLE | a::SCRIPT | a::TEMPLATE) => {
                return self.in_head(tok);
            }
            Tok::End(t) if t.name == a::TEMPLATE => return self.in_head(tok),
            Tok::Start(t)
                if t.name == a::INPUT
                    && t.attr("type")
                        .is_some_and(|v| v.eq_ignore_ascii_case("hidden")) =>
            {
                self.error(E::UnexpectedStartTag);
                self.insert_html_element(&t);
                self.pop();
                self.acknowledge_self_closing();
            }
            Tok::Start(t) if t.name == a::FORM => {
                self.error(E::UnexpectedStartTag);
                let in_template = self.parsing_template_contents();
                if self.form.is_none() || in_template {
                    let form = self.insert_html_element(&t);
                    if !in_template {
                        self.form = Some(form);
                    }
                    self.pop();
                }
            }
            Tok::Eof => return self.in_body(tok),
            _ => {
                self.error(match tok {
                    Tok::Chars(..) => E::UnexpectedCharacter,
                    Tok::End(_) => E::UnexpectedEndTag,
                    _ => E::UnexpectedStartTag,
                });
                self.foster_parenting = true;
                let step = self.in_body(tok);
                self.foster_parenting = false;
                return step;
            }
        }
        Step::Done
    }

    // ----- 13.2.6.4.10 The "in table text" insertion mode -----

    fn in_table_text(&mut self, tok: &Tok<'_>) -> Step {
        match *tok {
            Tok::Chars(_, Chars::Null) => self.ignore(E::UnexpectedNullCharacter),
            Tok::Chars(data, kind) => {
                self.pending_table_text.push_str(data);
                if kind == Chars::Other {
                    self.pending_table_text_has_non_whitespace = true;
                }
                Step::Done
            }
            _ => {
                let mut pending = std::mem::take(&mut self.pending_table_text);
                if self.pending_table_text_has_non_whitespace {
                    // The "anything else" entry of "in table": the "in
                    // body" rules, with foster parenting.
                    self.error(E::UnexpectedCharacter);
                    self.foster_parenting = true;
                    self.reconstruct_formatting();
                    self.insert_characters(&pending);
                    self.frameset_ok = false;
                    self.foster_parenting = false;
                } else {
                    self.insert_characters(&pending);
                }
                pending.clear();
                self.pending_table_text = pending;
                self.mode = self.original_mode;
                Step::Reprocess
            }
        }
    }

    // ----- 13.2.6.4.11 The "in caption" insertion mode -----

    /// Closes the caption. False (after a parse error) if there is none in
    /// table scope.
    fn close_caption(&mut self) -> bool {
        if !self.has_in_scope(a::CAPTION, Scope::Table) {
            self.error(E::UnexpectedEndTag);
            return false;
        }
        self.generate_implied_end_tags(None);
        if !self.current_is(a::CAPTION) {
            self.error(E::UnclosedElements);
        }
        self.pop_until(a::CAPTION);
        self.clear_formatting_to_marker();
        self.mode = Mode::InTable;
        true
    }

    fn in_caption(&mut self, tok: &Tok<'_>) -> Step {
        match *tok {
            Tok::End(t) if t.name == a::CAPTION => {
                self.close_caption();
                Step::Done
            }
            Tok::Start(TagTok {
                name:
                    a::CAPTION
                    | a::COL
                    | a::COLGROUP
                    | a::TBODY
                    | a::TD
                    | a::TFOOT
                    | a::TH
                    | a::THEAD
                    | a::TR,
                ..
            })
            | Tok::End(TagTok { name: a::TABLE, .. }) => {
                if self.close_caption() {
                    Step::Reprocess
                } else {
                    Step::Done
                }
            }
            Tok::End(t)
                if matches!(
                    t.name,
                    a::BODY
                        | a::COL
                        | a::COLGROUP
                        | a::HTML
                        | a::TBODY
                        | a::TD
                        | a::TFOOT
                        | a::TH
                        | a::THEAD
                        | a::TR
                ) =>
            {
                self.ignore(E::UnexpectedEndTag)
            }
            _ => self.in_body(tok),
        }
    }

    // ----- 13.2.6.4.12 The "in column group" insertion mode -----

    fn in_column_group(&mut self, tok: &Tok<'_>) -> Step {
        match *tok {
            Tok::Chars(data, Chars::Whitespace) => self.insert_characters(data),
            Tok::Comment(data) => self.insert_comment(data, None),
            Tok::Pi(pi) => self.insert_processing_instruction(pi, None),
            Tok::Doctype(_) => return self.ignore(E::UnexpectedDoctype),
            Tok::Start(t) if t.name == a::HTML => return self.in_body(tok),
            Tok::Start(t) if t.name == a::COL => {
                self.insert_html_element(&t);
                self.pop();
                self.acknowledge_self_closing();
            }
            Tok::End(t) if t.name == a::COLGROUP => {
                if !self.current_is(a::COLGROUP) {
                    return self.ignore(E::UnexpectedEndTag);
                }
                self.pop();
                self.mode = Mode::InTable;
            }
            Tok::End(t) if t.name == a::COL => return self.ignore(E::UnexpectedEndTag),
            Tok::Start(t) if t.name == a::TEMPLATE => return self.in_head(tok),
            Tok::End(t) if t.name == a::TEMPLATE => return self.in_head(tok),
            Tok::Eof => return self.in_body(tok),
            _ => {
                if !self.current_is(a::COLGROUP) {
                    return self.ignore(match tok {
                        Tok::Chars(..) => E::UnexpectedCharacter,
                        Tok::End(_) => E::UnexpectedEndTag,
                        _ => E::UnexpectedStartTag,
                    });
                }
                self.pop();
                self.mode = Mode::InTable;
                return Step::Reprocess;
            }
        }
        Step::Done
    }

    // ----- 13.2.6.4.13 The "in table body" insertion mode -----

    fn clear_stack_back_to_table_body_context(&mut self) {
        self.clear_stack_back_to(|n| matches!(n, a::TBODY | a::TFOOT | a::THEAD));
    }

    fn in_table_body(&mut self, tok: &Tok<'_>) -> Step {
        match *tok {
            Tok::Start(t) if t.name == a::TR => {
                self.clear_stack_back_to_table_body_context();
                self.insert_html_element(&t);
                self.mode = Mode::InRow;
            }
            Tok::Start(t) if matches!(t.name, a::TH | a::TD) => {
                self.error(E::UnexpectedStartTag);
                self.clear_stack_back_to_table_body_context();
                self.insert_synthetic(a::TR);
                self.mode = Mode::InRow;
                return Step::Reprocess;
            }
            Tok::End(t) if matches!(t.name, a::TBODY | a::TFOOT | a::THEAD) => {
                if !self.has_in_scope(t.name, Scope::Table) {
                    return self.ignore(E::UnexpectedEndTag);
                }
                self.clear_stack_back_to_table_body_context();
                self.pop();
                self.mode = Mode::InTable;
            }
            Tok::Start(TagTok {
                name: a::CAPTION | a::COL | a::COLGROUP | a::TBODY | a::TFOOT | a::THEAD,
                ..
            })
            | Tok::End(TagTok { name: a::TABLE, .. }) => {
                if !self.has_in_scope_by(Scope::Table, |n| {
                    matches!(n, a::TBODY | a::THEAD | a::TFOOT)
                }) {
                    return self.ignore(E::UnexpectedStartTag);
                }
                self.clear_stack_back_to_table_body_context();
                self.pop();
                self.mode = Mode::InTable;
                return Step::Reprocess;
            }
            Tok::End(t)
                if matches!(
                    t.name,
                    a::BODY | a::CAPTION | a::COL | a::COLGROUP | a::HTML | a::TD | a::TH | a::TR
                ) =>
            {
                return self.ignore(E::UnexpectedEndTag);
            }
            _ => return self.in_table(tok),
        }
        Step::Done
    }

    // ----- 13.2.6.4.14 The "in row" insertion mode -----

    fn clear_stack_back_to_table_row_context(&mut self) {
        self.clear_stack_back_to(|n| n == a::TR);
    }

    /// Leaves the row: clears back to it, pops it, and switches to "in
    /// table body".
    fn close_row(&mut self) {
        self.clear_stack_back_to_table_row_context();
        self.pop();
        self.mode = Mode::InTableBody;
    }

    fn in_row(&mut self, tok: &Tok<'_>) -> Step {
        match *tok {
            Tok::Start(t) if matches!(t.name, a::TH | a::TD) => {
                self.clear_stack_back_to_table_row_context();
                self.insert_html_element(&t);
                self.mode = Mode::InCell;
                self.insert_marker();
            }
            Tok::End(t) if t.name == a::TR => {
                if !self.has_in_scope(a::TR, Scope::Table) {
                    return self.ignore(E::UnexpectedEndTag);
                }
                self.close_row();
            }
            Tok::Start(TagTok {
                name: a::CAPTION | a::COL | a::COLGROUP | a::TBODY | a::TFOOT | a::THEAD | a::TR,
                ..
            })
            | Tok::End(TagTok { name: a::TABLE, .. }) => {
                if !self.has_in_scope(a::TR, Scope::Table) {
                    return self.ignore(E::UnexpectedStartTag);
                }
                self.close_row();
                return Step::Reprocess;
            }
            Tok::End(t) if matches!(t.name, a::TBODY | a::TFOOT | a::THEAD) => {
                if !self.has_in_scope(t.name, Scope::Table) {
                    return self.ignore(E::UnexpectedEndTag);
                }
                if !self.has_in_scope(a::TR, Scope::Table) {
                    return Step::Done;
                }
                self.close_row();
                return Step::Reprocess;
            }
            Tok::End(t)
                if matches!(
                    t.name,
                    a::BODY | a::CAPTION | a::COL | a::COLGROUP | a::HTML | a::TD | a::TH
                ) =>
            {
                return self.ignore(E::UnexpectedEndTag);
            }
            _ => return self.in_table(tok),
        }
        Step::Done
    }

    // ----- 13.2.6.4.15 The "in cell" insertion mode -----

    /// "Close the cell."
    fn close_cell(&mut self) {
        self.generate_implied_end_tags(None);
        if !self.current_is(a::TD) && !self.current_is(a::TH) {
            self.error(E::UnclosedElements);
        }
        self.pop_until_by(|n| matches!(n, a::TD | a::TH));
        self.clear_formatting_to_marker();
        self.mode = Mode::InRow;
    }

    fn in_cell(&mut self, tok: &Tok<'_>) -> Step {
        match *tok {
            Tok::End(t) if matches!(t.name, a::TD | a::TH) => {
                if !self.has_in_scope(t.name, Scope::Table) {
                    return self.ignore(E::UnexpectedEndTag);
                }
                self.generate_implied_end_tags(None);
                if !self.current_is(t.name) {
                    self.error(E::UnclosedElements);
                }
                self.pop_until(t.name);
                self.clear_formatting_to_marker();
                self.mode = Mode::InRow;
                Step::Done
            }
            Tok::Start(t)
                if matches!(
                    t.name,
                    a::CAPTION
                        | a::COL
                        | a::COLGROUP
                        | a::TBODY
                        | a::TD
                        | a::TFOOT
                        | a::TH
                        | a::THEAD
                        | a::TR
                ) =>
            {
                // The standard asserts a cell is in table scope here.
                if !self.has_in_scope_by(Scope::Table, |n| matches!(n, a::TD | a::TH)) {
                    return self.ignore(E::UnexpectedStartTag);
                }
                self.close_cell();
                Step::Reprocess
            }
            Tok::End(t)
                if matches!(
                    t.name,
                    a::BODY | a::CAPTION | a::COL | a::COLGROUP | a::HTML
                ) =>
            {
                self.ignore(E::UnexpectedEndTag)
            }
            Tok::End(t) if matches!(t.name, a::TABLE | a::TBODY | a::TFOOT | a::THEAD | a::TR) => {
                if !self.has_in_scope(t.name, Scope::Table) {
                    return self.ignore(E::UnexpectedEndTag);
                }
                self.close_cell();
                Step::Reprocess
            }
            _ => self.in_body(tok),
        }
    }

    // ----- 13.2.6.4.16 The "in template" insertion mode -----

    fn in_template(&mut self, tok: &Tok<'_>) -> Step {
        let switch_to = |builder: &mut Self, mode: Mode| {
            builder.template_modes.pop();
            builder.template_modes.push(mode);
            builder.mode = mode;
            Step::Reprocess
        };
        match *tok {
            Tok::Chars(..) | Tok::Comment(_) | Tok::Pi(_) | Tok::Doctype(_) => self.in_body(tok),
            Tok::Start(t)
                if matches!(
                    t.name,
                    a::BASE
                        | a::BASEFONT
                        | a::BGSOUND
                        | a::LINK
                        | a::META
                        | a::NOFRAMES
                        | a::SCRIPT
                        | a::STYLE
                        | a::TEMPLATE
                        | a::TITLE
                ) =>
            {
                self.in_head(tok)
            }
            Tok::End(t) if t.name == a::TEMPLATE => self.in_head(tok),
            Tok::Start(t)
                if matches!(
                    t.name,
                    a::CAPTION | a::COLGROUP | a::TBODY | a::TFOOT | a::THEAD
                ) =>
            {
                switch_to(self, Mode::InTable)
            }
            Tok::Start(t) if t.name == a::COL => switch_to(self, Mode::InColumnGroup),
            Tok::Start(t) if t.name == a::TR => switch_to(self, Mode::InTableBody),
            Tok::Start(t) if matches!(t.name, a::TD | a::TH) => switch_to(self, Mode::InRow),
            Tok::Start(_) => switch_to(self, Mode::InBody),
            Tok::End(_) => self.ignore(E::UnexpectedEndTag),
            Tok::Eof => {
                if !self.is_open(a::TEMPLATE) {
                    // Stop parsing (fragment case).
                    return Step::Done;
                }
                self.error(E::UnexpectedEof);
                self.pop_until(a::TEMPLATE);
                self.clear_formatting_to_marker();
                self.template_modes.pop();
                self.reset_insertion_mode();
                Step::Reprocess
            }
        }
    }

    // ----- 13.2.6.4.17 The "after body" insertion mode -----

    fn after_body(&mut self, tok: &Tok<'_>) -> Step {
        match *tok {
            Tok::Chars(_, Chars::Whitespace) => return self.in_body(tok),
            Tok::Comment(data) => self.insert_comment(data, self.html_element_location()),
            Tok::Pi(pi) => self.insert_processing_instruction(pi, self.html_element_location()),
            Tok::Doctype(_) => return self.ignore(E::UnexpectedDoctype),
            Tok::Start(t) if t.name == a::HTML => return self.in_body(tok),
            Tok::End(t) if t.name == a::HTML => {
                if self.context.is_some() {
                    return self.ignore(E::UnexpectedEndTag);
                }
                self.mode = Mode::AfterAfterBody;
            }
            Tok::Eof => {}
            _ => {
                self.error(match tok {
                    Tok::Chars(..) => E::UnexpectedCharacter,
                    Tok::End(_) => E::UnexpectedEndTag,
                    _ => E::UnexpectedStartTag,
                });
                self.mode = Mode::InBody;
                return Step::Reprocess;
            }
        }
        Step::Done
    }

    // ----- 13.2.6.4.18 The "in frameset" insertion mode -----

    fn in_frameset(&mut self, tok: &Tok<'_>) -> Step {
        match *tok {
            Tok::Chars(data, Chars::Whitespace) => self.insert_characters(data),
            Tok::Comment(data) => self.insert_comment(data, None),
            Tok::Pi(pi) => self.insert_processing_instruction(pi, None),
            Tok::Doctype(_) => return self.ignore(E::UnexpectedDoctype),
            Tok::Start(t) if t.name == a::HTML => return self.in_body(tok),
            Tok::Start(t) if t.name == a::FRAMESET => {
                self.insert_html_element(&t);
            }
            Tok::End(t) if t.name == a::FRAMESET => {
                if self.open.len() <= 1 {
                    // The current node is the root html element.
                    return self.ignore(E::UnexpectedEndTag);
                }
                self.pop();
                if self.context.is_none() && !self.current_is(a::FRAMESET) {
                    self.mode = Mode::AfterFrameset;
                }
            }
            Tok::Start(t) if t.name == a::FRAME => {
                self.insert_html_element(&t);
                self.pop();
                self.acknowledge_self_closing();
            }
            Tok::Start(t) if t.name == a::NOFRAMES => return self.in_head(tok),
            Tok::Eof => {
                if self.open.len() > 1 {
                    self.error(E::UnexpectedEof);
                }
            }
            Tok::Chars(..) => return self.ignore(E::UnexpectedCharacter),
            Tok::End(_) => return self.ignore(E::UnexpectedEndTag),
            Tok::Start(_) => return self.ignore(E::UnexpectedStartTag),
        }
        Step::Done
    }

    // ----- 13.2.6.4.19 The "after frameset" insertion mode -----

    fn after_frameset(&mut self, tok: &Tok<'_>) -> Step {
        match *tok {
            Tok::Chars(data, Chars::Whitespace) => self.insert_characters(data),
            Tok::Comment(data) => self.insert_comment(data, None),
            Tok::Pi(pi) => self.insert_processing_instruction(pi, None),
            Tok::Doctype(_) => return self.ignore(E::UnexpectedDoctype),
            Tok::Start(t) if t.name == a::HTML => return self.in_body(tok),
            Tok::End(t) if t.name == a::HTML => self.mode = Mode::AfterAfterFrameset,
            Tok::Start(t) if t.name == a::NOFRAMES => return self.in_head(tok),
            Tok::Eof => {}
            Tok::Chars(..) => return self.ignore(E::UnexpectedCharacter),
            Tok::End(_) => return self.ignore(E::UnexpectedEndTag),
            Tok::Start(_) => return self.ignore(E::UnexpectedStartTag),
        }
        Step::Done
    }

    // ----- 13.2.6.4.20 The "after after body" insertion mode -----

    fn after_after_body(&mut self, tok: &Tok<'_>) -> Step {
        match *tok {
            Tok::Comment(data) => self.insert_comment(data, self.document_location()),
            Tok::Pi(pi) => self.insert_processing_instruction(pi, self.document_location()),
            Tok::Doctype(_) | Tok::Chars(_, Chars::Whitespace) => return self.in_body(tok),
            Tok::Start(t) if t.name == a::HTML => return self.in_body(tok),
            Tok::Eof => {}
            _ => {
                self.error(match tok {
                    Tok::Chars(..) => E::UnexpectedCharacter,
                    Tok::End(_) => E::UnexpectedEndTag,
                    _ => E::UnexpectedStartTag,
                });
                self.mode = Mode::InBody;
                return Step::Reprocess;
            }
        }
        Step::Done
    }

    // ----- 13.2.6.4.21 The "after after frameset" insertion mode -----

    fn after_after_frameset(&mut self, tok: &Tok<'_>) -> Step {
        match *tok {
            Tok::Comment(data) => self.insert_comment(data, self.document_location()),
            Tok::Pi(pi) => self.insert_processing_instruction(pi, self.document_location()),
            Tok::Doctype(_) | Tok::Chars(_, Chars::Whitespace) => return self.in_body(tok),
            Tok::Start(t) if t.name == a::HTML => return self.in_body(tok),
            Tok::Eof => {}
            Tok::Start(t) if t.name == a::NOFRAMES => return self.in_head(tok),
            Tok::Chars(..) => return self.ignore(E::UnexpectedCharacter),
            Tok::End(_) => return self.ignore(E::UnexpectedEndTag),
            Tok::Start(_) => return self.ignore(E::UnexpectedStartTag),
        }
        Step::Done
    }

    // ----- 13.2.6.5 The rules for parsing tokens in foreign content -----

    /// True if `element`'s tag name, lowercased, is `name` (which is
    /// lowercase already, coming from a token).
    fn lowercase_name_is(&self, element: NodeId, name: Atom) -> bool {
        let Some(element_name) = self.doc.element_name(element) else {
            return false;
        };
        if element_name.local == name {
            return true;
        }
        let have = self.doc.atom_str(element_name.local);
        let want = self.doc.atom_str(name);
        have.len() == want.len()
            && have
                .bytes()
                .map(|b| b.to_ascii_lowercase())
                .eq(want.bytes())
    }

    pub(super) fn foreign_content(&mut self, tok: &Tok<'_>) -> Step {
        match *tok {
            Tok::Chars(data, Chars::Null) => {
                self.error(E::UnexpectedNullCharacter);
                let replaced = "\u{FFFD}".repeat(data.len());
                self.insert_characters(&replaced);
            }
            Tok::Chars(data, Chars::Whitespace) => self.insert_characters(data),
            Tok::Chars(data, Chars::Other) => {
                self.insert_characters(data);
                self.frameset_ok = false;
            }
            Tok::Comment(data) => self.insert_comment(data, None),
            Tok::Pi(pi) => self.insert_processing_instruction(pi, None),
            Tok::Doctype(_) => return self.ignore(E::UnexpectedDoctype),
            Tok::Start(t)
                if matches!(
                    t.name,
                    a::B | a::BIG
                        | a::BLOCKQUOTE
                        | a::BODY
                        | a::BR
                        | a::CENTER
                        | a::CODE
                        | a::DD
                        | a::DIV
                        | a::DL
                        | a::DT
                        | a::EM
                        | a::EMBED
                        | a::H1
                        | a::H2
                        | a::H3
                        | a::H4
                        | a::H5
                        | a::H6
                        | a::HEAD
                        | a::HR
                        | a::I
                        | a::IMG
                        | a::LI
                        | a::LISTING
                        | a::MENU
                        | a::META
                        | a::NOBR
                        | a::OL
                        | a::P
                        | a::PRE
                        | a::RUBY
                        | a::S
                        | a::SMALL
                        | a::SPAN
                        | a::STRONG
                        | a::STRIKE
                        | a::SUB
                        | a::SUP
                        | a::TABLE
                        | a::TT
                        | a::U
                        | a::UL
                        | a::VAR
                ) || (t.name == a::FONT
                    && t.tag.is_some_and(|tag| {
                        tag.attributes()
                            .any(|(name, _)| matches!(name, "color" | "face" | "size"))
                    })) =>
            {
                self.error(E::UnexpectedStartTag);
                return self.leave_foreign_content(tok);
            }
            Tok::End(t) if matches!(t.name, a::BR | a::P) => {
                self.error(E::UnexpectedEndTag);
                return self.leave_foreign_content(tok);
            }
            Tok::Start(t) => {
                let ns = self
                    .adjusted_current()
                    .and_then(|node| self.doc.element_name(node))
                    .map_or(Namespace::Html, |name| name.ns);
                let name = if ns == Namespace::Svg {
                    adjust_svg_tag_name(t.name)
                } else {
                    t.name
                };
                // Attributes are adjusted for `ns` when the element is
                // created.
                self.insert_element(&TagTok { name, ..t }, ns);
                if t.self_closing {
                    // For an SVG `script` this is where it would run.
                    self.pop();
                    self.acknowledge_self_closing();
                }
            }
            Tok::End(t)
                if t.name == a::SCRIPT
                    && self.current_name()
                        == Some(ElementName {
                            ns: Namespace::Svg,
                            local: a::SCRIPT,
                        }) =>
            {
                self.pop();
            }
            Tok::End(t) => {
                let mut index = self.open.len().saturating_sub(1);
                let Some(&node) = self.open.get(index) else {
                    return Step::Done;
                };
                if !self.lowercase_name_is(node, t.name) {
                    self.error(E::UnexpectedEndTag);
                }
                loop {
                    if index == 0 {
                        // Fragment case.
                        return Step::Done;
                    }
                    let node = self.open[index];
                    if self.lowercase_name_is(node, t.name) {
                        self.pop_until_node(node);
                        return Step::Done;
                    }
                    index -= 1;
                    let above = self.open[index];
                    if self
                        .doc
                        .element_name(above)
                        .is_some_and(|n| n.ns == Namespace::Html)
                    {
                        return self.run_mode(self.mode, tok);
                    }
                }
            }
            // The dispatcher never sends end-of-file here.
            Tok::Eof => return self.run_mode(self.mode, tok),
        }
        Step::Done
    }

    /// The breakout from foreign content: pop up to an integration point
    /// or an HTML element, then handle the token as HTML.
    fn leave_foreign_content(&mut self, tok: &Tok<'_>) -> Step {
        while let Some(&node) = self.open.last() {
            let Some(name) = self.doc.element_name(node) else {
                break;
            };
            if name.ns == Namespace::Html
                || Self::is_mathml_text_integration_point(name)
                || self.is_html_integration_point(node)
                || self.pop().is_none()
            {
                break;
            }
        }
        self.run_mode(self.mode, tok)
    }
}

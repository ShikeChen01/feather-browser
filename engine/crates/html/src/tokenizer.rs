//! The tokenizer: section 13.2.5 of the HTML standard, state by state.
//!
//! [`Tokenizer`] reads a `&str` and hands [`Token`]s to a [`TokenSink`].
//! Tokens borrow from the tokenizer's reusable buffers (or straight from the
//! input, for runs of text), so tokenizing allocates nothing per token.
//!
//! Newlines are normalized as the input is read (CR LF and lone CR become
//! LF), which is the standard's "preprocessing the input stream" step.

use std::collections::HashSet;

use crate::charref;
use crate::error::{ErrorCode, ParseError, is_control, is_noncharacter};

/// The tokenizer states of 13.2.5, in the standard's order.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum State {
    Data,
    Rcdata,
    Rawtext,
    ScriptData,
    Plaintext,
    TagOpen,
    EndTagOpen,
    TagName,
    RcdataLessThanSign,
    RcdataEndTagOpen,
    RcdataEndTagName,
    RawtextLessThanSign,
    RawtextEndTagOpen,
    RawtextEndTagName,
    ScriptDataLessThanSign,
    ScriptDataEndTagOpen,
    ScriptDataEndTagName,
    ScriptDataEscapeStart,
    ScriptDataEscapeStartDash,
    ScriptDataEscaped,
    ScriptDataEscapedDash,
    ScriptDataEscapedDashDash,
    ScriptDataEscapedLessThanSign,
    ScriptDataEscapedEndTagOpen,
    ScriptDataEscapedEndTagName,
    ScriptDataDoubleEscapeStart,
    ScriptDataDoubleEscaped,
    ScriptDataDoubleEscapedDash,
    ScriptDataDoubleEscapedDashDash,
    ScriptDataDoubleEscapedLessThanSign,
    ScriptDataDoubleEscapeEnd,
    BeforeAttributeName,
    AttributeName,
    AfterAttributeName,
    BeforeAttributeValue,
    AttributeValueDoubleQuoted,
    AttributeValueSingleQuoted,
    AttributeValueUnquoted,
    AfterAttributeValueQuoted,
    SelfClosingStartTag,
    BogusComment,
    MarkupDeclarationOpen,
    CommentStart,
    CommentStartDash,
    Comment,
    CommentLessThanSign,
    CommentLessThanSignBang,
    CommentLessThanSignBangDash,
    CommentLessThanSignBangDashDash,
    CommentEndDash,
    CommentEnd,
    CommentEndBang,
    Doctype,
    BeforeDoctypeName,
    DoctypeName,
    AfterDoctypeName,
    AfterDoctypePublicKeyword,
    BeforeDoctypePublicIdentifier,
    DoctypePublicIdentifierDoubleQuoted,
    DoctypePublicIdentifierSingleQuoted,
    AfterDoctypePublicIdentifier,
    BetweenDoctypePublicAndSystemIdentifiers,
    AfterDoctypeSystemKeyword,
    BeforeDoctypeSystemIdentifier,
    DoctypeSystemIdentifierDoubleQuoted,
    DoctypeSystemIdentifierSingleQuoted,
    AfterDoctypeSystemIdentifier,
    BogusDoctype,
    CdataSection,
    CdataSectionBracket,
    CdataSectionEnd,
    ProcessingInstructionOpen,
    ProcessingInstructionTarget,
    AfterProcessingInstructionTarget,
    ProcessingInstructionData,
    ProcessingInstructionQuestionable,
    CharacterReference,
    NamedCharacterReference,
    AmbiguousAmpersand,
    NumericCharacterReference,
    HexadecimalCharacterReferenceStart,
    HexadecimalCharacterReference,
    DecimalCharacterReference,
    NumericCharacterReferenceEnd,
}

#[derive(Clone, Copy)]
struct AttrSpan {
    name_start: usize,
    name_end: usize,
}

/// A start or end tag token. Attribute names and values share one buffer.
#[derive(Default)]
pub struct Tag {
    name: String,
    self_closing: bool,
    attrs: Vec<AttrSpan>,
    buf: String,
}

impl Tag {
    /// The tag name, ASCII-lowercased.
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn is_self_closing(&self) -> bool {
        self.self_closing
    }

    pub fn attribute_count(&self) -> usize {
        self.attrs.len()
    }

    fn attr_name(&self, index: usize) -> &str {
        let span = self.attrs[index];
        &self.buf[span.name_start..span.name_end]
    }

    fn attr_value(&self, index: usize) -> &str {
        let end = self
            .attrs
            .get(index + 1)
            .map_or(self.buf.len(), |next| next.name_start);
        &self.buf[self.attrs[index].name_end..end]
    }

    /// The attributes as `(name, value)` pairs, in source order. Names are
    /// ASCII-lowercased and unique.
    pub fn attributes(&self) -> impl Iterator<Item = (&str, &str)> {
        (0..self.attrs.len()).map(|i| (self.attr_name(i), self.attr_value(i)))
    }

    /// The value of the attribute called `name`.
    pub fn attribute(&self, name: &str) -> Option<&str> {
        (0..self.attrs.len())
            .find(|&i| self.attr_name(i) == name)
            .map(|i| self.attr_value(i))
    }

    fn reset(&mut self) {
        self.name.clear();
        self.self_closing = false;
        self.attrs.clear();
        self.buf.clear();
    }
}

/// A DOCTYPE token. A missing name or identifier is `None`, which is not
/// the same as an empty one.
#[derive(Default)]
pub struct Doctype {
    name: String,
    public_id: String,
    system_id: String,
    has_name: bool,
    has_public_id: bool,
    has_system_id: bool,
    force_quirks: bool,
}

impl Doctype {
    pub fn name(&self) -> Option<&str> {
        self.has_name.then_some(self.name.as_str())
    }

    pub fn public_id(&self) -> Option<&str> {
        self.has_public_id.then_some(self.public_id.as_str())
    }

    pub fn system_id(&self) -> Option<&str> {
        self.has_system_id.then_some(self.system_id.as_str())
    }

    pub fn force_quirks(&self) -> bool {
        self.force_quirks
    }

    fn reset(&mut self) {
        self.name.clear();
        self.public_id.clear();
        self.system_id.clear();
        self.has_name = false;
        self.has_public_id = false;
        self.has_system_id = false;
        self.force_quirks = false;
    }
}

/// A processing instruction token.
#[derive(Default)]
pub struct ProcessingInstruction {
    target: String,
    data: String,
}

impl ProcessingInstruction {
    pub fn target(&self) -> &str {
        &self.target
    }

    pub fn data(&self) -> &str {
        &self.data
    }
}

/// A token, borrowed from the tokenizer for the duration of
/// [`TokenSink::process_token`]. 24 bytes.
#[derive(Clone, Copy)]
pub enum Token<'a> {
    Doctype(&'a Doctype),
    StartTag(&'a Tag),
    EndTag(&'a Tag),
    Comment(&'a str),
    ProcessingInstruction(&'a ProcessingInstruction),
    /// One or more character tokens. Consecutive `Characters` tokens are
    /// not merged; a sink that wants them merged does it itself.
    Characters(&'a str),
    Eof,
}

/// What the sink wants the tokenizer to do after a token.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SinkResult {
    Continue,
    /// Switch to this state before reading on (`<title>` -> RCDATA, ...).
    SwitchTo(State),
}

/// Receives the tokenizer's output: the tree construction stage, or a test.
pub trait TokenSink {
    /// Handles one token. `offset` is the byte offset in the input just
    /// past the token.
    fn process_token(&mut self, token: Token<'_>, offset: usize) -> SinkResult;

    /// True if there is an adjusted current node and it is not an element
    /// in the HTML namespace. Decides whether `<![CDATA[` opens a CDATA
    /// section or a bogus comment.
    fn in_foreign_content(&self) -> bool {
        false
    }

    /// Asked once, before tokenizing starts. When false, the tokenizer
    /// does not call [`parse_error`](Self::parse_error).
    fn wants_parse_errors(&self) -> bool {
        false
    }

    fn parse_error(&mut self, _error: ParseError) {}

    /// Asked after each step: true stops [`Tokenizer::run`] where it is, so
    /// that the embedder can run a script; `run` again continues.
    #[inline]
    fn pause_requested(&self) -> bool {
        false
    }
}

/// Character tokens buffered above this many bytes are passed on even if
/// more text follows, to bound the buffer.
const TEXT_FLUSH: usize = 1 << 16;

/// Above this many attributes on one tag, duplicates are found with a hash
/// set instead of by comparing against each earlier name.
const ATTR_SET_THRESHOLD: usize = 16;

/// The HTML tokenizer. See the [module documentation](self).
pub struct Tokenizer<'i> {
    input: &'i str,
    /// Offset of the next input character.
    pos: usize,
    /// Offset of the current input character (the last one consumed).
    cur: usize,
    state: State,
    return_state: State,
    /// The temporary buffer.
    temp: String,
    /// Character tokens not passed to the sink yet.
    text: String,
    tag: Tag,
    tag_is_end: bool,
    /// The current attribute duplicated an earlier one and was removed.
    attr_dropped: bool,
    attr_names: HashSet<Box<str>>,
    comment: String,
    pi: ProcessingInstruction,
    doctype: Doctype,
    last_start_tag: String,
    char_ref_code: u32,
    report_errors: bool,
    done: bool,
}

fn is_whitespace(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\x0C' | ' ')
}

impl<'i> Tokenizer<'i> {
    pub fn new(input: &'i str) -> Self {
        Tokenizer {
            input,
            pos: 0,
            cur: 0,
            state: State::Data,
            return_state: State::Data,
            temp: String::new(),
            text: String::new(),
            tag: Tag::default(),
            tag_is_end: false,
            attr_dropped: false,
            attr_names: HashSet::new(),
            comment: String::new(),
            pi: ProcessingInstruction::default(),
            doctype: Doctype::default(),
            last_start_tag: String::new(),
            char_ref_code: 0,
            report_errors: false,
            done: false,
        }
    }

    /// Sets the state to start in (or continue in).
    pub fn set_state(&mut self, state: State) {
        self.state = state;
    }

    pub fn state(&self) -> State {
        self.state
    }

    /// Sets "the tag name of the last start tag to have been emitted",
    /// which decides which end tag closes RCDATA, RAWTEXT and script data.
    pub fn set_last_start_tag(&mut self, name: &str) {
        self.last_start_tag.clear();
        self.last_start_tag.push_str(name);
    }

    /// Byte offset of the next character to be read.
    pub fn offset(&self) -> usize {
        self.pos
    }

    /// Tokenizes the whole input, ending with [`Token::Eof`], or until the
    /// sink asks for a pause ([`TokenSink::pause_requested`]).
    pub fn run<S: TokenSink>(&mut self, sink: &mut S) {
        self.report_errors = sink.wants_parse_errors();
        while !self.done {
            self.step(sink);
            if sink.pause_requested() {
                return;
            }
        }
    }

    /// True once [`Token::Eof`] was emitted.
    pub fn is_done(&self) -> bool {
        self.done
    }

    // ----- input -----

    /// Consumes the next input character. `None` is EOF.
    #[inline]
    fn next(&mut self) -> Option<char> {
        let bytes = self.input.as_bytes();
        self.cur = self.pos;
        let b = *bytes.get(self.pos)?;
        if b < 0x80 {
            self.pos += 1;
            if b == b'\r' {
                if bytes.get(self.pos) == Some(&b'\n') {
                    self.pos += 1;
                }
                return Some('\n');
            }
            return Some(b as char);
        }
        let c = self.input.get(self.pos..)?.chars().next()?;
        self.pos += c.len_utf8();
        Some(c)
    }

    /// "Reconsume in the `state` state."
    #[inline]
    fn reconsume(&mut self, state: State) {
        self.pos = self.cur;
        self.state = state;
    }

    /// Consumes input up to the first byte for which `stop` holds (or the
    /// end) and returns it. `stop` must only hold for ASCII bytes.
    #[inline]
    fn scan(&mut self, stop: impl Fn(u8) -> bool) -> &'i str {
        let bytes = self.input.as_bytes();
        let start = self.pos;
        let mut end = start;
        while end < bytes.len() && !stop(bytes[end]) {
            end += 1;
        }
        self.pos = end;
        self.input.get(start..end).unwrap_or("")
    }

    // ----- output -----

    fn error<S: TokenSink>(&mut self, sink: &mut S, code: ErrorCode) {
        self.error_at(sink, code, self.cur);
    }

    fn error_at<S: TokenSink>(&mut self, sink: &mut S, code: ErrorCode, offset: usize) {
        if self.report_errors {
            sink.parse_error(ParseError { code, offset });
        }
    }

    fn flush_text<S: TokenSink>(&mut self, sink: &mut S) {
        if !self.text.is_empty() {
            sink.process_token(Token::Characters(&self.text), self.pos);
            self.text.clear();
        }
    }

    /// Emits a run of input that needs no processing as character tokens.
    #[inline]
    fn emit_run<S: TokenSink>(&mut self, sink: &mut S, stop: impl Fn(u8) -> bool) {
        let run = self.scan(stop);
        if run.is_empty() {
            return;
        }
        if self.text.is_empty() {
            sink.process_token(Token::Characters(run), self.pos);
        } else {
            self.text.push_str(run);
            if self.text.len() >= TEXT_FLUSH {
                self.flush_text(sink);
            }
        }
    }

    fn emit_eof<S: TokenSink>(&mut self, sink: &mut S) {
        self.flush_text(sink);
        sink.process_token(Token::Eof, self.pos);
        self.done = true;
    }

    fn emit_comment<S: TokenSink>(&mut self, sink: &mut S) {
        self.flush_text(sink);
        sink.process_token(Token::Comment(&self.comment), self.pos);
    }

    fn emit_doctype<S: TokenSink>(&mut self, sink: &mut S) {
        self.flush_text(sink);
        sink.process_token(Token::Doctype(&self.doctype), self.pos);
    }

    fn emit_pi<S: TokenSink>(&mut self, sink: &mut S) {
        self.flush_text(sink);
        sink.process_token(Token::ProcessingInstruction(&self.pi), self.pos);
    }

    fn emit_tag<S: TokenSink>(&mut self, sink: &mut S) {
        self.flush_text(sink);
        let result = if self.tag_is_end {
            if !self.tag.attrs.is_empty() {
                self.error(sink, ErrorCode::EndTagWithAttributes);
            }
            if self.tag.self_closing {
                self.error(sink, ErrorCode::EndTagWithTrailingSolidus);
            }
            sink.process_token(Token::EndTag(&self.tag), self.pos)
        } else {
            self.last_start_tag.clear();
            self.last_start_tag.push_str(&self.tag.name);
            sink.process_token(Token::StartTag(&self.tag), self.pos)
        };
        if let SinkResult::SwitchTo(state) = result {
            self.state = state;
        }
    }

    // ----- tokens under construction -----

    fn new_tag(&mut self, is_end: bool) {
        self.tag.reset();
        self.tag_is_end = is_end;
        self.attr_dropped = false;
        self.attr_names.clear();
    }

    fn start_attribute(&mut self) {
        let at = self.tag.buf.len();
        self.tag.attrs.push(AttrSpan {
            name_start: at,
            name_end: at,
        });
        self.attr_dropped = false;
    }

    /// Run when the attribute name state is left: closes the name and
    /// removes the attribute if the tag already has one of that name.
    fn finish_attribute_name<S: TokenSink>(&mut self, sink: &mut S) {
        let Some(&span) = self.tag.attrs.last() else {
            return;
        };
        let earlier = self.tag.attrs.len() - 1;
        let name = &self.tag.buf[span.name_start..];
        let duplicate = if earlier < ATTR_SET_THRESHOLD {
            (0..earlier).any(|i| self.tag.attr_name(i) == name)
        } else {
            if self.attr_names.is_empty() {
                for i in 0..earlier {
                    self.attr_names.insert(self.tag.attr_name(i).into());
                }
            }
            !self.attr_names.insert(name.into())
        };
        if duplicate {
            self.tag.buf.truncate(span.name_start);
            self.tag.attrs.pop();
            self.attr_dropped = true;
            self.error(sink, ErrorCode::DuplicateAttribute);
        } else if let Some(last) = self.tag.attrs.last_mut() {
            last.name_end = self.tag.buf.len();
        }
    }

    #[inline]
    fn push_attr_value(&mut self, c: char) {
        if !self.attr_dropped {
            self.tag.buf.push(c);
        }
    }

    fn new_doctype(&mut self) {
        self.doctype.reset();
    }

    /// "Convert the temporary buffer to a comment."
    fn temp_to_comment(&mut self) {
        self.comment.clear();
        self.comment.push('?');
        self.comment.push_str(&self.temp);
    }

    fn is_appropriate_end_tag(&self) -> bool {
        !self.last_start_tag.is_empty() && self.tag.name == self.last_start_tag
    }

    fn in_attribute(&self) -> bool {
        matches!(
            self.return_state,
            State::AttributeValueDoubleQuoted
                | State::AttributeValueSingleQuoted
                | State::AttributeValueUnquoted
        )
    }

    /// "Flush code points consumed as a character reference."
    fn flush_char_ref(&mut self) {
        if self.in_attribute() {
            if !self.attr_dropped {
                self.tag.buf.push_str(&self.temp);
            }
        } else {
            self.text.push_str(&self.temp);
        }
    }

    // ----- shared state bodies -----

    /// The RCDATA, RAWTEXT and script data (escaped) "less-than sign" step
    /// that only looks for a solidus.
    fn less_than_sign(&mut self, end_tag_open: State, back: State) {
        match self.next() {
            Some('/') => {
                self.temp.clear();
                self.state = end_tag_open;
            }
            _ => {
                self.text.push('<');
                self.reconsume(back);
            }
        }
    }

    fn raw_end_tag_open(&mut self, end_tag_name: State, back: State) {
        match self.next() {
            Some(c) if c.is_ascii_alphabetic() => {
                self.new_tag(true);
                self.reconsume(end_tag_name);
            }
            _ => {
                self.text.push_str("</");
                self.reconsume(back);
            }
        }
    }

    fn raw_end_tag_name<S: TokenSink>(&mut self, sink: &mut S, back: State) {
        match self.next() {
            Some(c) if is_whitespace(c) && self.is_appropriate_end_tag() => {
                self.state = State::BeforeAttributeName;
            }
            Some('/') if self.is_appropriate_end_tag() => {
                self.state = State::SelfClosingStartTag;
            }
            Some('>') if self.is_appropriate_end_tag() => {
                self.state = State::Data;
                self.emit_tag(sink);
            }
            Some(c) if c.is_ascii_uppercase() => {
                self.tag.name.push(c.to_ascii_lowercase());
                self.temp.push(c);
            }
            Some(c) if c.is_ascii_lowercase() => {
                self.tag.name.push(c);
                self.temp.push(c);
            }
            _ => {
                self.text.push_str("</");
                self.text.push_str(&self.temp);
                self.reconsume(back);
            }
        }
    }

    /// The two "script data double escape start/end" states.
    fn double_escape(&mut self, if_script: State, otherwise: State) {
        match self.next() {
            Some(c) if is_whitespace(c) || c == '/' || c == '>' => {
                self.state = if self.temp == "script" {
                    if_script
                } else {
                    otherwise
                };
                self.text.push(c);
            }
            Some(c) if c.is_ascii_alphabetic() => {
                self.temp.push(c.to_ascii_lowercase());
                self.text.push(c);
            }
            _ => self.reconsume(otherwise),
        }
    }

    fn eof_in_doctype<S: TokenSink>(&mut self, sink: &mut S) {
        self.error(sink, ErrorCode::EofInDoctype);
        self.doctype.force_quirks = true;
        self.emit_doctype(sink);
        self.emit_eof(sink);
    }

    /// A DOCTYPE error that turns on force-quirks and goes on in the bogus
    /// DOCTYPE state, reconsuming.
    fn bogus_doctype<S: TokenSink>(&mut self, sink: &mut S, code: ErrorCode) {
        self.error(sink, code);
        self.doctype.force_quirks = true;
        self.reconsume(State::BogusDoctype);
    }

    /// A DOCTYPE cut short by `>`: error, force-quirks, emit.
    fn abrupt_doctype<S: TokenSink>(&mut self, sink: &mut S, code: ErrorCode) {
        self.error(sink, code);
        self.doctype.force_quirks = true;
        self.state = State::Data;
        self.emit_doctype(sink);
    }

    fn doctype_identifier<S: TokenSink>(
        &mut self,
        sink: &mut S,
        quote: char,
        public: bool,
        after: State,
    ) {
        match self.next() {
            Some(c) if c == quote => self.state = after,
            Some('\0') => {
                self.error(sink, ErrorCode::UnexpectedNullCharacter);
                self.doctype_id(public).push('\u{FFFD}');
            }
            Some('>') => {
                let code = if public {
                    ErrorCode::AbruptDoctypePublicIdentifier
                } else {
                    ErrorCode::AbruptDoctypeSystemIdentifier
                };
                self.abrupt_doctype(sink, code);
            }
            None => self.eof_in_doctype(sink),
            Some(c) => self.doctype_id(public).push(c),
        }
    }

    fn doctype_id(&mut self, public: bool) -> &mut String {
        if public {
            &mut self.doctype.public_id
        } else {
            &mut self.doctype.system_id
        }
    }

    /// Sets the public or system identifier to the empty string (not
    /// missing) and switches to the matching quoted state.
    fn begin_doctype_id(&mut self, public: bool, quote: char) {
        if public {
            self.doctype.has_public_id = true;
            self.doctype.public_id.clear();
        } else {
            self.doctype.has_system_id = true;
            self.doctype.system_id.clear();
        }
        self.state = match (public, quote) {
            (true, '"') => State::DoctypePublicIdentifierDoubleQuoted,
            (true, _) => State::DoctypePublicIdentifierSingleQuoted,
            (false, '"') => State::DoctypeSystemIdentifierDoubleQuoted,
            (false, _) => State::DoctypeSystemIdentifierSingleQuoted,
        };
    }

    fn quoted_attribute_value<S: TokenSink>(&mut self, sink: &mut S, quote: u8) {
        let run = self.scan(|b| b == quote || matches!(b, b'&' | b'\r' | 0));
        if !self.attr_dropped {
            self.tag.buf.push_str(run);
        }
        match self.next() {
            Some(c) if c as u32 == quote as u32 => self.state = State::AfterAttributeValueQuoted,
            Some('&') => {
                self.return_state = self.state;
                self.state = State::CharacterReference;
            }
            Some('\0') => {
                self.error(sink, ErrorCode::UnexpectedNullCharacter);
                self.push_attr_value('\u{FFFD}');
            }
            None => {
                self.error(sink, ErrorCode::EofInTag);
                self.emit_eof(sink);
            }
            Some(c) => self.push_attr_value(c),
        }
    }

    // ----- the state machine -----

    fn step<S: TokenSink>(&mut self, sink: &mut S) {
        use ErrorCode as E;
        match self.state {
            // 13.2.5.1
            State::Data => {
                self.emit_run(sink, |b| matches!(b, b'<' | b'&' | b'\r' | 0));
                match self.next() {
                    Some('&') => {
                        self.return_state = State::Data;
                        self.state = State::CharacterReference;
                    }
                    Some('<') => self.state = State::TagOpen,
                    Some('\0') => {
                        self.error(sink, E::UnexpectedNullCharacter);
                        self.text.push('\0');
                    }
                    None => self.emit_eof(sink),
                    Some(c) => self.text.push(c),
                }
            }
            // 13.2.5.2
            State::Rcdata => {
                self.emit_run(sink, |b| matches!(b, b'<' | b'&' | b'\r' | 0));
                match self.next() {
                    Some('&') => {
                        self.return_state = State::Rcdata;
                        self.state = State::CharacterReference;
                    }
                    Some('<') => self.state = State::RcdataLessThanSign,
                    Some('\0') => {
                        self.error(sink, E::UnexpectedNullCharacter);
                        self.text.push('\u{FFFD}');
                    }
                    None => self.emit_eof(sink),
                    Some(c) => self.text.push(c),
                }
            }
            // 13.2.5.3
            State::Rawtext => {
                self.emit_run(sink, |b| matches!(b, b'<' | b'\r' | 0));
                match self.next() {
                    Some('<') => self.state = State::RawtextLessThanSign,
                    Some('\0') => {
                        self.error(sink, E::UnexpectedNullCharacter);
                        self.text.push('\u{FFFD}');
                    }
                    None => self.emit_eof(sink),
                    Some(c) => self.text.push(c),
                }
            }
            // 13.2.5.4
            State::ScriptData => {
                self.emit_run(sink, |b| matches!(b, b'<' | b'\r' | 0));
                match self.next() {
                    Some('<') => self.state = State::ScriptDataLessThanSign,
                    Some('\0') => {
                        self.error(sink, E::UnexpectedNullCharacter);
                        self.text.push('\u{FFFD}');
                    }
                    None => self.emit_eof(sink),
                    Some(c) => self.text.push(c),
                }
            }
            // 13.2.5.5
            State::Plaintext => {
                self.emit_run(sink, |b| matches!(b, b'\r' | 0));
                match self.next() {
                    Some('\0') => {
                        self.error(sink, E::UnexpectedNullCharacter);
                        self.text.push('\u{FFFD}');
                    }
                    None => self.emit_eof(sink),
                    Some(c) => self.text.push(c),
                }
            }
            // 13.2.5.6
            State::TagOpen => match self.next() {
                Some('!') => self.state = State::MarkupDeclarationOpen,
                Some('/') => self.state = State::EndTagOpen,
                Some(c) if c.is_ascii_alphabetic() => {
                    self.new_tag(false);
                    self.reconsume(State::TagName);
                }
                Some('?') => {
                    self.temp.clear();
                    self.state = State::ProcessingInstructionOpen;
                }
                None => {
                    self.error(sink, E::EofBeforeTagName);
                    self.text.push('<');
                    self.emit_eof(sink);
                }
                Some(_) => {
                    self.error(sink, E::InvalidFirstCharacterOfTagName);
                    self.text.push('<');
                    self.reconsume(State::Data);
                }
            },
            // 13.2.5.7
            State::EndTagOpen => match self.next() {
                Some(c) if c.is_ascii_alphabetic() => {
                    self.new_tag(true);
                    self.reconsume(State::TagName);
                }
                Some('>') => {
                    self.error(sink, E::MissingEndTagName);
                    self.state = State::Data;
                }
                None => {
                    self.error(sink, E::EofBeforeTagName);
                    self.text.push_str("</");
                    self.emit_eof(sink);
                }
                Some(_) => {
                    self.error(sink, E::InvalidFirstCharacterOfTagName);
                    self.comment.clear();
                    self.reconsume(State::BogusComment);
                }
            },
            // 13.2.5.8
            State::TagName => match self.next() {
                Some(c) if is_whitespace(c) => self.state = State::BeforeAttributeName,
                Some('/') => self.state = State::SelfClosingStartTag,
                Some('>') => {
                    self.state = State::Data;
                    self.emit_tag(sink);
                }
                Some('\0') => {
                    self.error(sink, E::UnexpectedNullCharacter);
                    self.tag.name.push('\u{FFFD}');
                }
                None => {
                    self.error(sink, E::EofInTag);
                    self.emit_eof(sink);
                }
                Some(c) => self.tag.name.push(c.to_ascii_lowercase()),
            },
            // 13.2.5.9 - 13.2.5.11
            State::RcdataLessThanSign => {
                self.less_than_sign(State::RcdataEndTagOpen, State::Rcdata)
            }
            State::RcdataEndTagOpen => {
                self.raw_end_tag_open(State::RcdataEndTagName, State::Rcdata)
            }
            State::RcdataEndTagName => self.raw_end_tag_name(sink, State::Rcdata),
            // 13.2.5.12 - 13.2.5.14
            State::RawtextLessThanSign => {
                self.less_than_sign(State::RawtextEndTagOpen, State::Rawtext)
            }
            State::RawtextEndTagOpen => {
                self.raw_end_tag_open(State::RawtextEndTagName, State::Rawtext)
            }
            State::RawtextEndTagName => self.raw_end_tag_name(sink, State::Rawtext),
            // 13.2.5.15
            State::ScriptDataLessThanSign => match self.next() {
                Some('/') => {
                    self.temp.clear();
                    self.state = State::ScriptDataEndTagOpen;
                }
                Some('!') => {
                    self.state = State::ScriptDataEscapeStart;
                    self.text.push_str("<!");
                }
                _ => {
                    self.text.push('<');
                    self.reconsume(State::ScriptData);
                }
            },
            // 13.2.5.16 - 13.2.5.17
            State::ScriptDataEndTagOpen => {
                self.raw_end_tag_open(State::ScriptDataEndTagName, State::ScriptData)
            }
            State::ScriptDataEndTagName => self.raw_end_tag_name(sink, State::ScriptData),
            // 13.2.5.18
            State::ScriptDataEscapeStart => match self.next() {
                Some('-') => {
                    self.state = State::ScriptDataEscapeStartDash;
                    self.text.push('-');
                }
                _ => self.reconsume(State::ScriptData),
            },
            // 13.2.5.19
            State::ScriptDataEscapeStartDash => match self.next() {
                Some('-') => {
                    self.state = State::ScriptDataEscapedDashDash;
                    self.text.push('-');
                }
                _ => self.reconsume(State::ScriptData),
            },
            // 13.2.5.20
            State::ScriptDataEscaped => match self.next() {
                Some('-') => {
                    self.state = State::ScriptDataEscapedDash;
                    self.text.push('-');
                }
                Some('<') => self.state = State::ScriptDataEscapedLessThanSign,
                Some('\0') => {
                    self.error(sink, E::UnexpectedNullCharacter);
                    self.text.push('\u{FFFD}');
                }
                None => {
                    self.error(sink, E::EofInScriptHtmlCommentLikeText);
                    self.emit_eof(sink);
                }
                Some(c) => self.text.push(c),
            },
            // 13.2.5.21
            State::ScriptDataEscapedDash => match self.next() {
                Some('-') => {
                    self.state = State::ScriptDataEscapedDashDash;
                    self.text.push('-');
                }
                Some('<') => self.state = State::ScriptDataEscapedLessThanSign,
                Some('\0') => {
                    self.error(sink, E::UnexpectedNullCharacter);
                    self.state = State::ScriptDataEscaped;
                    self.text.push('\u{FFFD}');
                }
                None => {
                    self.error(sink, E::EofInScriptHtmlCommentLikeText);
                    self.emit_eof(sink);
                }
                Some(c) => {
                    self.state = State::ScriptDataEscaped;
                    self.text.push(c);
                }
            },
            // 13.2.5.22
            State::ScriptDataEscapedDashDash => match self.next() {
                Some('-') => self.text.push('-'),
                Some('<') => self.state = State::ScriptDataEscapedLessThanSign,
                Some('>') => {
                    self.state = State::ScriptData;
                    self.text.push('>');
                }
                Some('\0') => {
                    self.error(sink, E::UnexpectedNullCharacter);
                    self.state = State::ScriptDataEscaped;
                    self.text.push('\u{FFFD}');
                }
                None => {
                    self.error(sink, E::EofInScriptHtmlCommentLikeText);
                    self.emit_eof(sink);
                }
                Some(c) => {
                    self.state = State::ScriptDataEscaped;
                    self.text.push(c);
                }
            },
            // 13.2.5.23
            State::ScriptDataEscapedLessThanSign => match self.next() {
                Some('/') => {
                    self.temp.clear();
                    self.state = State::ScriptDataEscapedEndTagOpen;
                }
                Some(c) if c.is_ascii_alphabetic() => {
                    self.temp.clear();
                    self.text.push('<');
                    self.reconsume(State::ScriptDataDoubleEscapeStart);
                }
                _ => {
                    self.text.push('<');
                    self.reconsume(State::ScriptDataEscaped);
                }
            },
            // 13.2.5.24 - 13.2.5.25
            State::ScriptDataEscapedEndTagOpen => {
                self.raw_end_tag_open(State::ScriptDataEscapedEndTagName, State::ScriptDataEscaped)
            }
            State::ScriptDataEscapedEndTagName => {
                self.raw_end_tag_name(sink, State::ScriptDataEscaped)
            }
            // 13.2.5.26
            State::ScriptDataDoubleEscapeStart => {
                self.double_escape(State::ScriptDataDoubleEscaped, State::ScriptDataEscaped)
            }
            // 13.2.5.27
            State::ScriptDataDoubleEscaped => match self.next() {
                Some('-') => {
                    self.state = State::ScriptDataDoubleEscapedDash;
                    self.text.push('-');
                }
                Some('<') => {
                    self.state = State::ScriptDataDoubleEscapedLessThanSign;
                    self.text.push('<');
                }
                Some('\0') => {
                    self.error(sink, E::UnexpectedNullCharacter);
                    self.text.push('\u{FFFD}');
                }
                None => {
                    self.error(sink, E::EofInScriptHtmlCommentLikeText);
                    self.emit_eof(sink);
                }
                Some(c) => self.text.push(c),
            },
            // 13.2.5.28
            State::ScriptDataDoubleEscapedDash => match self.next() {
                Some('-') => {
                    self.state = State::ScriptDataDoubleEscapedDashDash;
                    self.text.push('-');
                }
                Some('<') => {
                    self.state = State::ScriptDataDoubleEscapedLessThanSign;
                    self.text.push('<');
                }
                Some('\0') => {
                    self.error(sink, E::UnexpectedNullCharacter);
                    self.state = State::ScriptDataDoubleEscaped;
                    self.text.push('\u{FFFD}');
                }
                None => {
                    self.error(sink, E::EofInScriptHtmlCommentLikeText);
                    self.emit_eof(sink);
                }
                Some(c) => {
                    self.state = State::ScriptDataDoubleEscaped;
                    self.text.push(c);
                }
            },
            // 13.2.5.29
            State::ScriptDataDoubleEscapedDashDash => match self.next() {
                Some('-') => self.text.push('-'),
                Some('<') => {
                    self.state = State::ScriptDataDoubleEscapedLessThanSign;
                    self.text.push('<');
                }
                Some('>') => {
                    self.state = State::ScriptData;
                    self.text.push('>');
                }
                Some('\0') => {
                    self.error(sink, E::UnexpectedNullCharacter);
                    self.state = State::ScriptDataDoubleEscaped;
                    self.text.push('\u{FFFD}');
                }
                None => {
                    self.error(sink, E::EofInScriptHtmlCommentLikeText);
                    self.emit_eof(sink);
                }
                Some(c) => {
                    self.state = State::ScriptDataDoubleEscaped;
                    self.text.push(c);
                }
            },
            // 13.2.5.30
            State::ScriptDataDoubleEscapedLessThanSign => match self.next() {
                Some('/') => {
                    self.temp.clear();
                    self.state = State::ScriptDataDoubleEscapeEnd;
                    self.text.push('/');
                }
                _ => self.reconsume(State::ScriptDataDoubleEscaped),
            },
            // 13.2.5.31
            State::ScriptDataDoubleEscapeEnd => {
                self.double_escape(State::ScriptDataEscaped, State::ScriptDataDoubleEscaped)
            }
            // 13.2.5.32
            State::BeforeAttributeName => match self.next() {
                Some(c) if is_whitespace(c) => {}
                Some('/') | Some('>') | None => self.reconsume(State::AfterAttributeName),
                Some('=') => {
                    self.error(sink, E::UnexpectedEqualsSignBeforeAttributeName);
                    self.start_attribute();
                    self.tag.buf.push('=');
                    self.state = State::AttributeName;
                }
                Some(_) => {
                    self.start_attribute();
                    self.reconsume(State::AttributeName);
                }
            },
            // 13.2.5.33
            State::AttributeName => match self.next() {
                None | Some('/') | Some('>') => {
                    self.finish_attribute_name(sink);
                    self.reconsume(State::AfterAttributeName);
                }
                Some(c) if is_whitespace(c) => {
                    self.finish_attribute_name(sink);
                    self.reconsume(State::AfterAttributeName);
                }
                Some('=') => {
                    self.finish_attribute_name(sink);
                    self.state = State::BeforeAttributeValue;
                }
                Some('\0') => {
                    self.error(sink, E::UnexpectedNullCharacter);
                    self.tag.buf.push('\u{FFFD}');
                }
                Some(c @ ('"' | '\'' | '<')) => {
                    self.error(sink, E::UnexpectedCharacterInAttributeName);
                    self.tag.buf.push(c);
                }
                Some(c) => self.tag.buf.push(c.to_ascii_lowercase()),
            },
            // 13.2.5.34
            State::AfterAttributeName => match self.next() {
                Some(c) if is_whitespace(c) => {}
                Some('/') => self.state = State::SelfClosingStartTag,
                Some('=') => self.state = State::BeforeAttributeValue,
                Some('>') => {
                    self.state = State::Data;
                    self.emit_tag(sink);
                }
                None => {
                    self.error(sink, E::EofInTag);
                    self.emit_eof(sink);
                }
                Some(_) => {
                    self.start_attribute();
                    self.reconsume(State::AttributeName);
                }
            },
            // 13.2.5.35
            State::BeforeAttributeValue => match self.next() {
                Some(c) if is_whitespace(c) => {}
                Some('"') => self.state = State::AttributeValueDoubleQuoted,
                Some('\'') => self.state = State::AttributeValueSingleQuoted,
                Some('>') => {
                    self.error(sink, E::MissingAttributeValue);
                    self.state = State::Data;
                    self.emit_tag(sink);
                }
                _ => self.reconsume(State::AttributeValueUnquoted),
            },
            // 13.2.5.36
            State::AttributeValueDoubleQuoted => self.quoted_attribute_value(sink, b'"'),
            // 13.2.5.37
            State::AttributeValueSingleQuoted => self.quoted_attribute_value(sink, b'\''),
            // 13.2.5.38
            State::AttributeValueUnquoted => match self.next() {
                Some(c) if is_whitespace(c) => self.state = State::BeforeAttributeName,
                Some('&') => {
                    self.return_state = State::AttributeValueUnquoted;
                    self.state = State::CharacterReference;
                }
                Some('>') => {
                    self.state = State::Data;
                    self.emit_tag(sink);
                }
                Some('\0') => {
                    self.error(sink, E::UnexpectedNullCharacter);
                    self.push_attr_value('\u{FFFD}');
                }
                Some(c @ ('"' | '\'' | '<' | '=' | '`')) => {
                    self.error(sink, E::UnexpectedCharacterInUnquotedAttributeValue);
                    self.push_attr_value(c);
                }
                None => {
                    self.error(sink, E::EofInTag);
                    self.emit_eof(sink);
                }
                Some(c) => self.push_attr_value(c),
            },
            // 13.2.5.39
            State::AfterAttributeValueQuoted => match self.next() {
                Some(c) if is_whitespace(c) => self.state = State::BeforeAttributeName,
                Some('/') => self.state = State::SelfClosingStartTag,
                Some('>') => {
                    self.state = State::Data;
                    self.emit_tag(sink);
                }
                None => {
                    self.error(sink, E::EofInTag);
                    self.emit_eof(sink);
                }
                Some(_) => {
                    self.error(sink, E::MissingWhitespaceBetweenAttributes);
                    self.reconsume(State::BeforeAttributeName);
                }
            },
            // 13.2.5.40
            State::SelfClosingStartTag => match self.next() {
                Some('>') => {
                    self.tag.self_closing = true;
                    self.state = State::Data;
                    self.emit_tag(sink);
                }
                None => {
                    self.error(sink, E::EofInTag);
                    self.emit_eof(sink);
                }
                Some(_) => {
                    self.error(sink, E::UnexpectedSolidusInTag);
                    self.reconsume(State::BeforeAttributeName);
                }
            },
            // 13.2.5.41
            State::BogusComment => {
                let run = self.scan(|b| matches!(b, b'>' | b'\r' | 0));
                self.comment.push_str(run);
                match self.next() {
                    Some('>') => {
                        self.state = State::Data;
                        self.emit_comment(sink);
                    }
                    None => {
                        self.emit_comment(sink);
                        self.emit_eof(sink);
                    }
                    Some('\0') => {
                        self.error(sink, E::UnexpectedNullCharacter);
                        self.comment.push('\u{FFFD}');
                    }
                    Some(c) => self.comment.push(c),
                }
            }
            // 13.2.5.42
            State::MarkupDeclarationOpen => {
                let rest = self.input.as_bytes().get(self.pos..).unwrap_or(&[]);
                if rest.starts_with(b"--") {
                    self.pos += 2;
                    self.comment.clear();
                    self.state = State::CommentStart;
                } else if rest.len() >= 7 && rest[..7].eq_ignore_ascii_case(b"DOCTYPE") {
                    self.pos += 7;
                    self.state = State::Doctype;
                } else if rest.starts_with(b"[CDATA[") {
                    self.pos += 7;
                    // The sink has to have seen everything before this point
                    // to know where in the tree we are.
                    self.flush_text(sink);
                    if sink.in_foreign_content() {
                        self.state = State::CdataSection;
                    } else {
                        self.error_at(sink, E::CdataInHtmlContent, self.pos - 1);
                        self.comment.clear();
                        self.comment.push_str("[CDATA[");
                        self.state = State::BogusComment;
                    }
                } else {
                    self.error_at(sink, E::IncorrectlyOpenedComment, self.pos);
                    self.comment.clear();
                    self.state = State::BogusComment;
                }
            }
            // 13.2.5.43
            State::CommentStart => match self.next() {
                Some('-') => self.state = State::CommentStartDash,
                Some('>') => {
                    self.error(sink, E::AbruptClosingOfEmptyComment);
                    self.state = State::Data;
                    self.emit_comment(sink);
                }
                _ => self.reconsume(State::Comment),
            },
            // 13.2.5.44
            State::CommentStartDash => match self.next() {
                Some('-') => self.state = State::CommentEnd,
                Some('>') => {
                    self.error(sink, E::AbruptClosingOfEmptyComment);
                    self.state = State::Data;
                    self.emit_comment(sink);
                }
                None => {
                    self.error(sink, E::EofInComment);
                    self.emit_comment(sink);
                    self.emit_eof(sink);
                }
                Some(_) => {
                    self.comment.push('-');
                    self.reconsume(State::Comment);
                }
            },
            // 13.2.5.45
            State::Comment => {
                let run = self.scan(|b| matches!(b, b'<' | b'-' | b'\r' | 0));
                self.comment.push_str(run);
                match self.next() {
                    Some('<') => {
                        self.comment.push('<');
                        self.state = State::CommentLessThanSign;
                    }
                    Some('-') => self.state = State::CommentEndDash,
                    Some('\0') => {
                        self.error(sink, E::UnexpectedNullCharacter);
                        self.comment.push('\u{FFFD}');
                    }
                    None => {
                        self.error(sink, E::EofInComment);
                        self.emit_comment(sink);
                        self.emit_eof(sink);
                    }
                    Some(c) => self.comment.push(c),
                }
            }
            // 13.2.5.46
            State::CommentLessThanSign => match self.next() {
                Some('!') => {
                    self.comment.push('!');
                    self.state = State::CommentLessThanSignBang;
                }
                Some('<') => self.comment.push('<'),
                _ => self.reconsume(State::Comment),
            },
            // 13.2.5.47
            State::CommentLessThanSignBang => match self.next() {
                Some('-') => self.state = State::CommentLessThanSignBangDash,
                _ => self.reconsume(State::Comment),
            },
            // 13.2.5.48
            State::CommentLessThanSignBangDash => match self.next() {
                Some('-') => self.state = State::CommentLessThanSignBangDashDash,
                _ => self.reconsume(State::CommentEndDash),
            },
            // 13.2.5.49
            State::CommentLessThanSignBangDashDash => match self.next() {
                Some('>') | None => self.reconsume(State::CommentEnd),
                Some(_) => {
                    self.error(sink, E::NestedComment);
                    self.reconsume(State::CommentEnd);
                }
            },
            // 13.2.5.50
            State::CommentEndDash => match self.next() {
                Some('-') => self.state = State::CommentEnd,
                None => {
                    self.error(sink, E::EofInComment);
                    self.emit_comment(sink);
                    self.emit_eof(sink);
                }
                Some(_) => {
                    self.comment.push('-');
                    self.reconsume(State::Comment);
                }
            },
            // 13.2.5.51
            State::CommentEnd => match self.next() {
                Some('>') => {
                    self.state = State::Data;
                    self.emit_comment(sink);
                }
                Some('!') => self.state = State::CommentEndBang,
                Some('-') => self.comment.push('-'),
                None => {
                    self.error(sink, E::EofInComment);
                    self.emit_comment(sink);
                    self.emit_eof(sink);
                }
                Some(_) => {
                    self.comment.push_str("--");
                    self.reconsume(State::Comment);
                }
            },
            // 13.2.5.52
            State::CommentEndBang => match self.next() {
                Some('-') => {
                    self.comment.push_str("--!");
                    self.state = State::CommentEndDash;
                }
                Some('>') => {
                    self.error(sink, E::IncorrectlyClosedComment);
                    self.state = State::Data;
                    self.emit_comment(sink);
                }
                None => {
                    self.error(sink, E::EofInComment);
                    self.emit_comment(sink);
                    self.emit_eof(sink);
                }
                Some(_) => {
                    self.comment.push_str("--!");
                    self.reconsume(State::Comment);
                }
            },
            // 13.2.5.53
            State::Doctype => match self.next() {
                Some(c) if is_whitespace(c) => self.state = State::BeforeDoctypeName,
                Some('>') => self.reconsume(State::BeforeDoctypeName),
                None => {
                    self.new_doctype();
                    self.eof_in_doctype(sink);
                }
                Some(_) => {
                    self.error(sink, E::MissingWhitespaceBeforeDoctypeName);
                    self.reconsume(State::BeforeDoctypeName);
                }
            },
            // 13.2.5.54
            State::BeforeDoctypeName => match self.next() {
                Some(c) if is_whitespace(c) => {}
                Some('\0') => {
                    self.error(sink, E::UnexpectedNullCharacter);
                    self.new_doctype();
                    self.doctype.has_name = true;
                    self.doctype.name.push('\u{FFFD}');
                    self.state = State::DoctypeName;
                }
                Some('>') => {
                    self.new_doctype();
                    self.abrupt_doctype(sink, E::MissingDoctypeName);
                }
                None => {
                    self.new_doctype();
                    self.eof_in_doctype(sink);
                }
                Some(c) => {
                    self.new_doctype();
                    self.doctype.has_name = true;
                    self.doctype.name.push(c.to_ascii_lowercase());
                    self.state = State::DoctypeName;
                }
            },
            // 13.2.5.55
            State::DoctypeName => match self.next() {
                Some(c) if is_whitespace(c) => self.state = State::AfterDoctypeName,
                Some('>') => {
                    self.state = State::Data;
                    self.emit_doctype(sink);
                }
                Some('\0') => {
                    self.error(sink, E::UnexpectedNullCharacter);
                    self.doctype.name.push('\u{FFFD}');
                }
                None => self.eof_in_doctype(sink),
                Some(c) => self.doctype.name.push(c.to_ascii_lowercase()),
            },
            // 13.2.5.56
            State::AfterDoctypeName => match self.next() {
                Some(c) if is_whitespace(c) => {}
                Some('>') => {
                    self.state = State::Data;
                    self.emit_doctype(sink);
                }
                None => self.eof_in_doctype(sink),
                Some(_) => {
                    let six = self.input.as_bytes().get(self.cur..self.cur + 6);
                    if six.is_some_and(|s| s.eq_ignore_ascii_case(b"PUBLIC")) {
                        self.pos = self.cur + 6;
                        self.state = State::AfterDoctypePublicKeyword;
                    } else if six.is_some_and(|s| s.eq_ignore_ascii_case(b"SYSTEM")) {
                        self.pos = self.cur + 6;
                        self.state = State::AfterDoctypeSystemKeyword;
                    } else {
                        self.bogus_doctype(sink, E::InvalidCharacterSequenceAfterDoctypeName);
                    }
                }
            },
            // 13.2.5.57
            State::AfterDoctypePublicKeyword => match self.next() {
                Some(c) if is_whitespace(c) => self.state = State::BeforeDoctypePublicIdentifier,
                Some(c @ ('"' | '\'')) => {
                    self.error(sink, E::MissingWhitespaceAfterDoctypePublicKeyword);
                    self.begin_doctype_id(true, c);
                }
                Some('>') => self.abrupt_doctype(sink, E::MissingDoctypePublicIdentifier),
                None => self.eof_in_doctype(sink),
                Some(_) => self.bogus_doctype(sink, E::MissingQuoteBeforeDoctypePublicIdentifier),
            },
            // 13.2.5.58
            State::BeforeDoctypePublicIdentifier => match self.next() {
                Some(c) if is_whitespace(c) => {}
                Some(c @ ('"' | '\'')) => self.begin_doctype_id(true, c),
                Some('>') => self.abrupt_doctype(sink, E::MissingDoctypePublicIdentifier),
                None => self.eof_in_doctype(sink),
                Some(_) => self.bogus_doctype(sink, E::MissingQuoteBeforeDoctypePublicIdentifier),
            },
            // 13.2.5.59
            State::DoctypePublicIdentifierDoubleQuoted => {
                self.doctype_identifier(sink, '"', true, State::AfterDoctypePublicIdentifier)
            }
            // 13.2.5.60
            State::DoctypePublicIdentifierSingleQuoted => {
                self.doctype_identifier(sink, '\'', true, State::AfterDoctypePublicIdentifier)
            }
            // 13.2.5.61
            State::AfterDoctypePublicIdentifier => match self.next() {
                Some(c) if is_whitespace(c) => {
                    self.state = State::BetweenDoctypePublicAndSystemIdentifiers
                }
                Some('>') => {
                    self.state = State::Data;
                    self.emit_doctype(sink);
                }
                Some(c @ ('"' | '\'')) => {
                    self.error(
                        sink,
                        E::MissingWhitespaceBetweenDoctypePublicAndSystemIdentifiers,
                    );
                    self.begin_doctype_id(false, c);
                }
                None => self.eof_in_doctype(sink),
                Some(_) => self.bogus_doctype(sink, E::MissingQuoteBeforeDoctypeSystemIdentifier),
            },
            // 13.2.5.62
            State::BetweenDoctypePublicAndSystemIdentifiers => match self.next() {
                Some(c) if is_whitespace(c) => {}
                Some('>') => {
                    self.state = State::Data;
                    self.emit_doctype(sink);
                }
                Some(c @ ('"' | '\'')) => self.begin_doctype_id(false, c),
                None => self.eof_in_doctype(sink),
                Some(_) => self.bogus_doctype(sink, E::MissingQuoteBeforeDoctypeSystemIdentifier),
            },
            // 13.2.5.63
            State::AfterDoctypeSystemKeyword => match self.next() {
                Some(c) if is_whitespace(c) => self.state = State::BeforeDoctypeSystemIdentifier,
                Some(c @ ('"' | '\'')) => {
                    self.error(sink, E::MissingWhitespaceAfterDoctypeSystemKeyword);
                    self.begin_doctype_id(false, c);
                }
                Some('>') => self.abrupt_doctype(sink, E::MissingDoctypeSystemIdentifier),
                None => self.eof_in_doctype(sink),
                Some(_) => self.bogus_doctype(sink, E::MissingQuoteBeforeDoctypeSystemIdentifier),
            },
            // 13.2.5.64
            State::BeforeDoctypeSystemIdentifier => match self.next() {
                Some(c) if is_whitespace(c) => {}
                Some(c @ ('"' | '\'')) => self.begin_doctype_id(false, c),
                Some('>') => self.abrupt_doctype(sink, E::MissingDoctypeSystemIdentifier),
                None => self.eof_in_doctype(sink),
                Some(_) => self.bogus_doctype(sink, E::MissingQuoteBeforeDoctypeSystemIdentifier),
            },
            // 13.2.5.65
            State::DoctypeSystemIdentifierDoubleQuoted => {
                self.doctype_identifier(sink, '"', false, State::AfterDoctypeSystemIdentifier)
            }
            // 13.2.5.66
            State::DoctypeSystemIdentifierSingleQuoted => {
                self.doctype_identifier(sink, '\'', false, State::AfterDoctypeSystemIdentifier)
            }
            // 13.2.5.67
            State::AfterDoctypeSystemIdentifier => match self.next() {
                Some(c) if is_whitespace(c) => {}
                Some('>') => {
                    self.state = State::Data;
                    self.emit_doctype(sink);
                }
                None => self.eof_in_doctype(sink),
                Some(_) => {
                    // This one does not set force-quirks.
                    self.error(sink, E::UnexpectedCharacterAfterDoctypeSystemIdentifier);
                    self.reconsume(State::BogusDoctype);
                }
            },
            // 13.2.5.68
            State::BogusDoctype => match self.next() {
                Some('>') => {
                    self.state = State::Data;
                    self.emit_doctype(sink);
                }
                Some('\0') => self.error(sink, E::UnexpectedNullCharacter),
                None => {
                    self.emit_doctype(sink);
                    self.emit_eof(sink);
                }
                Some(_) => {}
            },
            // 13.2.5.69
            State::CdataSection => {
                self.emit_run(sink, |b| matches!(b, b']' | b'\r'));
                match self.next() {
                    Some(']') => self.state = State::CdataSectionBracket,
                    None => {
                        self.error(sink, E::EofInCdata);
                        self.emit_eof(sink);
                    }
                    Some(c) => self.text.push(c),
                }
            }
            // 13.2.5.70
            State::CdataSectionBracket => match self.next() {
                Some(']') => self.state = State::CdataSectionEnd,
                _ => {
                    self.text.push(']');
                    self.reconsume(State::CdataSection);
                }
            },
            // 13.2.5.71
            State::CdataSectionEnd => match self.next() {
                Some(']') => self.text.push(']'),
                Some('>') => self.state = State::Data,
                _ => {
                    self.text.push_str("]]");
                    self.reconsume(State::CdataSection);
                }
            },
            // 13.2.5.72
            State::ProcessingInstructionOpen => match self.next() {
                Some(c) if c.is_ascii_alphabetic() || c == '_' => {
                    self.reconsume(State::ProcessingInstructionTarget)
                }
                None => {
                    self.error(sink, E::EofInProcessingInstruction);
                    self.emit_eof(sink);
                }
                Some(_) => {
                    self.error(sink, E::InvalidFirstCharacterOfProcessingInstructionTarget);
                    self.temp_to_comment();
                    self.reconsume(State::BogusComment);
                }
            },
            // 13.2.5.73
            State::ProcessingInstructionTarget => match self.next() {
                Some(c) if is_whitespace(c) || c == '?' || c == '>' => {
                    if self.temp.eq_ignore_ascii_case("xml")
                        || self.temp.eq_ignore_ascii_case("xml-stylesheet")
                    {
                        self.error(sink, E::DisallowedProcessingInstructionTarget);
                        self.temp_to_comment();
                        self.reconsume(State::BogusComment);
                    } else {
                        self.pi.target.clear();
                        self.pi.target.push_str(&self.temp);
                        self.pi.data.clear();
                        self.reconsume(State::AfterProcessingInstructionTarget);
                    }
                }
                Some(c) if c.is_ascii_alphanumeric() || c == '-' || c == '_' => self.temp.push(c),
                None => {
                    self.error(sink, E::EofInProcessingInstruction);
                    self.emit_eof(sink);
                }
                Some(_) => {
                    self.error(sink, E::InvalidProcessingInstructionTarget);
                    self.temp_to_comment();
                    self.reconsume(State::BogusComment);
                }
            },
            // 13.2.5.74
            State::AfterProcessingInstructionTarget => match self.next() {
                Some(c) if is_whitespace(c) => {}
                _ => self.reconsume(State::ProcessingInstructionData),
            },
            // 13.2.5.75
            State::ProcessingInstructionData => match self.next() {
                Some('?') => self.state = State::ProcessingInstructionQuestionable,
                Some('>') => {
                    self.state = State::Data;
                    self.emit_pi(sink);
                }
                None => {
                    self.error(sink, E::EofInProcessingInstruction);
                    self.emit_eof(sink);
                }
                Some(c) => self.pi.data.push(c),
            },
            // 13.2.5.76
            State::ProcessingInstructionQuestionable => match self.next() {
                Some('>') => {
                    self.state = State::Data;
                    self.emit_pi(sink);
                }
                None => {
                    self.error(sink, E::EofInProcessingInstruction);
                    self.emit_eof(sink);
                }
                Some(_) => {
                    self.pi.data.push('?');
                    self.reconsume(State::ProcessingInstructionData);
                }
            },
            // 13.2.5.77
            State::CharacterReference => {
                self.temp.clear();
                self.temp.push('&');
                match self.next() {
                    Some(c) if c.is_ascii_alphanumeric() => {
                        self.reconsume(State::NamedCharacterReference)
                    }
                    Some('#') => {
                        self.temp.push('#');
                        self.state = State::NumericCharacterReference;
                    }
                    _ => {
                        self.flush_char_ref();
                        self.reconsume(self.return_state);
                    }
                }
            }
            // 13.2.5.78
            State::NamedCharacterReference => {
                let rest = self.input.as_bytes().get(self.pos..).unwrap_or(&[]);
                match charref::longest_match(rest) {
                    Some(found) => {
                        let ends_with_semicolon = rest[found.len - 1] == b';';
                        let next = rest.get(found.len).copied();
                        let name_start = self.pos;
                        self.pos += found.len;
                        self.cur = self.pos;
                        if self.in_attribute()
                            && !ends_with_semicolon
                            && next.is_some_and(|b| b == b'=' || b.is_ascii_alphanumeric())
                        {
                            // For historical reasons, left as written.
                            let name = self.input.get(name_start..self.pos).unwrap_or("");
                            self.temp.push_str(name);
                        } else {
                            if !ends_with_semicolon {
                                self.error(sink, E::MissingSemicolonAfterCharacterReference);
                            }
                            self.temp.clear();
                            self.temp.push(found.first);
                            if let Some(second) = found.second {
                                self.temp.push(second);
                            }
                        }
                        self.flush_char_ref();
                        self.state = self.return_state;
                    }
                    None => {
                        self.flush_char_ref();
                        self.state = State::AmbiguousAmpersand;
                    }
                }
            }
            // 13.2.5.79
            State::AmbiguousAmpersand => match self.next() {
                Some(c) if c.is_ascii_alphanumeric() => {
                    if self.in_attribute() {
                        self.push_attr_value(c);
                    } else {
                        self.text.push(c);
                    }
                }
                Some(';') => {
                    self.error(sink, E::UnknownNamedCharacterReference);
                    self.reconsume(self.return_state);
                }
                _ => self.reconsume(self.return_state),
            },
            // 13.2.5.80
            State::NumericCharacterReference => {
                self.char_ref_code = 0;
                match self.next() {
                    Some(c @ ('x' | 'X')) => {
                        self.temp.push(c);
                        self.state = State::HexadecimalCharacterReferenceStart;
                    }
                    Some(c) if c.is_ascii_digit() => {
                        self.reconsume(State::DecimalCharacterReference)
                    }
                    _ => {
                        self.error(sink, E::AbsenceOfDigitsInNumericCharacterReference);
                        self.flush_char_ref();
                        self.reconsume(self.return_state);
                    }
                }
            }
            // 13.2.5.81
            State::HexadecimalCharacterReferenceStart => match self.next() {
                Some(c) if c.is_ascii_hexdigit() => {
                    self.reconsume(State::HexadecimalCharacterReference)
                }
                _ => {
                    self.error(sink, E::AbsenceOfDigitsInNumericCharacterReference);
                    self.flush_char_ref();
                    self.reconsume(self.return_state);
                }
            },
            // 13.2.5.82
            State::HexadecimalCharacterReference => match self.next() {
                Some(c) if c.is_ascii_hexdigit() => {
                    let digit = c.to_digit(16).unwrap_or(0);
                    // Saturates far above U+10FFFF, which is all that matters.
                    self.char_ref_code =
                        self.char_ref_code.saturating_mul(16).saturating_add(digit);
                }
                Some(';') => self.state = State::NumericCharacterReferenceEnd,
                _ => {
                    self.error(sink, E::MissingSemicolonAfterCharacterReference);
                    self.reconsume(State::NumericCharacterReferenceEnd);
                }
            },
            // 13.2.5.83
            State::DecimalCharacterReference => match self.next() {
                Some(c) if c.is_ascii_digit() => {
                    let digit = c.to_digit(10).unwrap_or(0);
                    self.char_ref_code =
                        self.char_ref_code.saturating_mul(10).saturating_add(digit);
                }
                Some(';') => self.state = State::NumericCharacterReferenceEnd,
                _ => {
                    self.error(sink, E::MissingSemicolonAfterCharacterReference);
                    self.reconsume(State::NumericCharacterReferenceEnd);
                }
            },
            // 13.2.5.84
            State::NumericCharacterReferenceEnd => {
                let mut code = self.char_ref_code;
                // Errors here point just past the reference.
                let at = self.pos;
                if code == 0 {
                    self.error_at(sink, E::NullCharacterReference, at);
                    code = 0xFFFD;
                } else if code > 0x10FFFF {
                    self.error_at(sink, E::CharacterReferenceOutsideUnicodeRange, at);
                    code = 0xFFFD;
                } else if (0xD800..=0xDFFF).contains(&code) {
                    self.error_at(sink, E::SurrogateCharacterReference, at);
                    code = 0xFFFD;
                } else if is_noncharacter(code) {
                    self.error_at(sink, E::NoncharacterCharacterReference, at);
                } else if code == 0x0D
                    || (is_control(code) && !matches!(code, 0x09 | 0x0A | 0x0C | 0x20))
                {
                    self.error_at(sink, E::ControlCharacterReference, at);
                    code = match code {
                        0x80 => 0x20AC,
                        0x82 => 0x201A,
                        0x83 => 0x0192,
                        0x84 => 0x201E,
                        0x85 => 0x2026,
                        0x86 => 0x2020,
                        0x87 => 0x2021,
                        0x88 => 0x02C6,
                        0x89 => 0x2030,
                        0x8A => 0x0160,
                        0x8B => 0x2039,
                        0x8C => 0x0152,
                        0x8E => 0x017D,
                        0x91 => 0x2018,
                        0x92 => 0x2019,
                        0x93 => 0x201C,
                        0x94 => 0x201D,
                        0x95 => 0x2022,
                        0x96 => 0x2013,
                        0x97 => 0x2014,
                        0x98 => 0x02DC,
                        0x99 => 0x2122,
                        0x9A => 0x0161,
                        0x9B => 0x203A,
                        0x9C => 0x0153,
                        0x9E => 0x017E,
                        0x9F => 0x0178,
                        other => other,
                    };
                }
                self.temp.clear();
                self.temp.push(char::from_u32(code).unwrap_or('\u{FFFD}'));
                self.flush_char_ref();
                self.state = self.return_state;
            }
        }
    }
}

//! Parse errors.
//!
//! The tokenizer's errors carry the codes of the standard's "Parse errors"
//! table (13.2.2). Tree construction only ever says "this is a parse error",
//! so the codes for those are this crate's own.

use std::fmt;

/// What went wrong.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ErrorCode {
    // ----- codes from the standard's table -----
    AbruptClosingOfEmptyComment,
    AbruptDoctypePublicIdentifier,
    AbruptDoctypeSystemIdentifier,
    AbsenceOfDigitsInNumericCharacterReference,
    CdataInHtmlContent,
    CharacterReferenceOutsideUnicodeRange,
    ControlCharacterInInputStream,
    ControlCharacterReference,
    DisallowedProcessingInstructionTarget,
    DuplicateAttribute,
    EndTagWithAttributes,
    EndTagWithTrailingSolidus,
    EofBeforeTagName,
    EofInCdata,
    EofInComment,
    EofInDoctype,
    EofInProcessingInstruction,
    EofInScriptHtmlCommentLikeText,
    EofInTag,
    IncorrectlyClosedComment,
    IncorrectlyOpenedComment,
    InvalidCharacterSequenceAfterDoctypeName,
    InvalidFirstCharacterOfProcessingInstructionTarget,
    InvalidFirstCharacterOfTagName,
    InvalidProcessingInstructionTarget,
    MissingAttributeValue,
    MissingDoctypeName,
    MissingDoctypePublicIdentifier,
    MissingDoctypeSystemIdentifier,
    MissingEndTagName,
    MissingQuoteBeforeDoctypePublicIdentifier,
    MissingQuoteBeforeDoctypeSystemIdentifier,
    MissingSemicolonAfterCharacterReference,
    MissingWhitespaceAfterDoctypePublicKeyword,
    MissingWhitespaceAfterDoctypeSystemKeyword,
    MissingWhitespaceBeforeDoctypeName,
    MissingWhitespaceBetweenAttributes,
    MissingWhitespaceBetweenDoctypePublicAndSystemIdentifiers,
    NestedComment,
    NoncharacterCharacterReference,
    NoncharacterInInputStream,
    NonVoidHtmlElementStartTagWithTrailingSolidus,
    NullCharacterReference,
    SurrogateCharacterReference,
    UnexpectedCharacterAfterDoctypeSystemIdentifier,
    UnexpectedCharacterInAttributeName,
    UnexpectedCharacterInUnquotedAttributeValue,
    UnexpectedEqualsSignBeforeAttributeName,
    UnexpectedNullCharacter,
    UnexpectedSolidusInTag,
    UnknownNamedCharacterReference,

    // ----- tree construction (this crate's names) -----
    /// The document does not start with a DOCTYPE.
    MissingDoctype,
    /// A DOCTYPE other than `<!DOCTYPE html>` (or the legacy-compat form).
    NonConformingDoctype,
    /// A DOCTYPE anywhere but at the start.
    UnexpectedDoctype,
    /// A start tag that is not allowed where it appears.
    UnexpectedStartTag,
    /// An end tag that matches nothing open, or is not allowed here.
    UnexpectedEndTag,
    /// An end tag (or an implied one) closed elements that were still open.
    UnclosedElements,
    /// Character data where none is allowed.
    UnexpectedCharacter,
    /// The input ended with elements open that need an end tag.
    UnexpectedEof,
}

impl ErrorCode {
    /// The code as the standard spells it, e.g. `eof-in-comment`.
    pub fn as_str(self) -> &'static str {
        use ErrorCode::*;
        match self {
            AbruptClosingOfEmptyComment => "abrupt-closing-of-empty-comment",
            AbruptDoctypePublicIdentifier => "abrupt-doctype-public-identifier",
            AbruptDoctypeSystemIdentifier => "abrupt-doctype-system-identifier",
            AbsenceOfDigitsInNumericCharacterReference => {
                "absence-of-digits-in-numeric-character-reference"
            }
            CdataInHtmlContent => "cdata-in-html-content",
            CharacterReferenceOutsideUnicodeRange => "character-reference-outside-unicode-range",
            ControlCharacterInInputStream => "control-character-in-input-stream",
            ControlCharacterReference => "control-character-reference",
            DisallowedProcessingInstructionTarget => "disallowed-processing-instruction-target",
            DuplicateAttribute => "duplicate-attribute",
            EndTagWithAttributes => "end-tag-with-attributes",
            EndTagWithTrailingSolidus => "end-tag-with-trailing-solidus",
            EofBeforeTagName => "eof-before-tag-name",
            EofInCdata => "eof-in-cdata",
            EofInComment => "eof-in-comment",
            EofInDoctype => "eof-in-doctype",
            EofInProcessingInstruction => "eof-in-processing-instruction",
            EofInScriptHtmlCommentLikeText => "eof-in-script-html-comment-like-text",
            EofInTag => "eof-in-tag",
            IncorrectlyClosedComment => "incorrectly-closed-comment",
            IncorrectlyOpenedComment => "incorrectly-opened-comment",
            InvalidCharacterSequenceAfterDoctypeName => {
                "invalid-character-sequence-after-doctype-name"
            }
            InvalidFirstCharacterOfProcessingInstructionTarget => {
                "invalid-first-character-of-processing-instruction-target"
            }
            InvalidFirstCharacterOfTagName => "invalid-first-character-of-tag-name",
            InvalidProcessingInstructionTarget => "invalid-processing-instruction-target",
            MissingAttributeValue => "missing-attribute-value",
            MissingDoctypeName => "missing-doctype-name",
            MissingDoctypePublicIdentifier => "missing-doctype-public-identifier",
            MissingDoctypeSystemIdentifier => "missing-doctype-system-identifier",
            MissingEndTagName => "missing-end-tag-name",
            MissingQuoteBeforeDoctypePublicIdentifier => {
                "missing-quote-before-doctype-public-identifier"
            }
            MissingQuoteBeforeDoctypeSystemIdentifier => {
                "missing-quote-before-doctype-system-identifier"
            }
            MissingSemicolonAfterCharacterReference => {
                "missing-semicolon-after-character-reference"
            }
            MissingWhitespaceAfterDoctypePublicKeyword => {
                "missing-whitespace-after-doctype-public-keyword"
            }
            MissingWhitespaceAfterDoctypeSystemKeyword => {
                "missing-whitespace-after-doctype-system-keyword"
            }
            MissingWhitespaceBeforeDoctypeName => "missing-whitespace-before-doctype-name",
            MissingWhitespaceBetweenAttributes => "missing-whitespace-between-attributes",
            MissingWhitespaceBetweenDoctypePublicAndSystemIdentifiers => {
                "missing-whitespace-between-doctype-public-and-system-identifiers"
            }
            NestedComment => "nested-comment",
            NoncharacterCharacterReference => "noncharacter-character-reference",
            NoncharacterInInputStream => "noncharacter-in-input-stream",
            NonVoidHtmlElementStartTagWithTrailingSolidus => {
                "non-void-html-element-start-tag-with-trailing-solidus"
            }
            NullCharacterReference => "null-character-reference",
            SurrogateCharacterReference => "surrogate-character-reference",
            UnexpectedCharacterAfterDoctypeSystemIdentifier => {
                "unexpected-character-after-doctype-system-identifier"
            }
            UnexpectedCharacterInAttributeName => "unexpected-character-in-attribute-name",
            UnexpectedCharacterInUnquotedAttributeValue => {
                "unexpected-character-in-unquoted-attribute-value"
            }
            UnexpectedEqualsSignBeforeAttributeName => {
                "unexpected-equals-sign-before-attribute-name"
            }
            UnexpectedNullCharacter => "unexpected-null-character",
            UnexpectedSolidusInTag => "unexpected-solidus-in-tag",
            UnknownNamedCharacterReference => "unknown-named-character-reference",
            MissingDoctype => "missing-doctype",
            NonConformingDoctype => "non-conforming-doctype",
            UnexpectedDoctype => "unexpected-doctype",
            UnexpectedStartTag => "unexpected-start-tag",
            UnexpectedEndTag => "unexpected-end-tag",
            UnclosedElements => "unclosed-elements",
            UnexpectedCharacter => "unexpected-character",
            UnexpectedEof => "unexpected-eof",
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A parse error: what, and the byte offset in the input where it was
/// noticed. Use [`LineIndex`] to turn offsets into lines and columns.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ParseError {
    pub code: ErrorCode,
    pub offset: usize,
}

/// A 1-based line and column. Columns count UTF-16 code units (the
/// convention of the html5lib tests and of browser developer tools), and a
/// CR LF pair counts as the single newline the tokenizer sees.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct Position {
    pub line: usize,
    pub col: usize,
}

/// Converts byte offsets into [`Position`]s. Asking for offsets in
/// increasing order costs one pass over the input in total.
pub struct LineIndex<'a> {
    input: &'a str,
    offset: usize,
    line: usize,
    col: usize,
}

impl<'a> LineIndex<'a> {
    pub fn new(input: &'a str) -> Self {
        LineIndex {
            input,
            offset: 0,
            line: 1,
            col: 1,
        }
    }

    /// The position of the character starting at `offset` (or of the end of
    /// input when `offset` is the input's length).
    pub fn position(&mut self, offset: usize) -> Position {
        let offset = offset.min(self.input.len());
        if offset < self.offset {
            self.offset = 0;
            self.line = 1;
            self.col = 1;
        }
        let bytes = self.input.as_bytes();
        let mut i = self.offset;
        while i < offset {
            match bytes[i] {
                b'\r' => {
                    self.line += 1;
                    self.col = 1;
                }
                // The LF of a CR LF pair was counted with its CR.
                b'\n' if i > 0 && bytes[i - 1] == b'\r' => {}
                b'\n' => {
                    self.line += 1;
                    self.col = 1;
                }
                // Continuation bytes belong to a code point already counted.
                b if b & 0xC0 == 0x80 => {}
                // A four-byte sequence is two UTF-16 code units.
                b if b >= 0xF0 => self.col += 2,
                _ => self.col += 1,
            }
            i += 1;
        }
        self.offset = offset;
        Position {
            line: self.line,
            col: self.col,
        }
    }
}

/// True for the code points the standard calls noncharacters.
pub(crate) fn is_noncharacter(c: u32) -> bool {
    (0xFDD0..=0xFDEF).contains(&c) || (c & 0xFFFE) == 0xFFFE && c <= 0x10FFFF
}

/// True for the C0 and C1 control code points (U+0000..=U+001F and
/// U+007F..=U+009F).
pub(crate) fn is_control(c: u32) -> bool {
    c <= 0x1F || (0x7F..=0x9F).contains(&c)
}

/// Reports the errors of "Preprocessing the input stream" (13.2.3.5):
/// noncharacters, and controls other than ASCII whitespace and NUL. These
/// depend only on the input, not on how it tokenizes. (A `&str` cannot hold
/// a surrogate, so `surrogate-in-input-stream` never arises here.)
pub fn input_stream_errors(input: &str, mut report: impl FnMut(ParseError)) {
    for (offset, c) in input.char_indices() {
        if c.is_ascii() && !c.is_ascii_control() {
            continue;
        }
        let cp = c as u32;
        let code = if is_noncharacter(cp) {
            ErrorCode::NoncharacterInInputStream
        } else if is_control(cp) && !matches!(c, '\t' | '\n' | '\x0C' | '\r' | ' ' | '\0') {
            ErrorCode::ControlCharacterInInputStream
        } else {
            continue;
        };
        report(ParseError { code, offset });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions() {
        let input = "ab\r\ncd\ré\u{1F600}x\n";
        let mut index = LineIndex::new(input);
        assert_eq!(index.position(0), Position { line: 1, col: 1 });
        assert_eq!(index.position(2), Position { line: 1, col: 3 });
        assert_eq!(index.position(4), Position { line: 2, col: 1 });
        assert_eq!(index.position(6), Position { line: 2, col: 3 });
        assert_eq!(index.position(7), Position { line: 3, col: 1 });
        let x = input.find('x').unwrap();
        assert_eq!(index.position(x), Position { line: 3, col: 4 });
        assert_eq!(index.position(input.len()), Position { line: 4, col: 1 });
        // Going backwards restarts the scan.
        assert_eq!(index.position(2), Position { line: 1, col: 3 });
        assert_eq!(index.position(usize::MAX), Position { line: 4, col: 1 });
    }

    #[test]
    fn stream_errors() {
        let mut found = Vec::new();
        input_stream_errors("a\u{1}b\u{FDD0}\t\r\n\0\u{7f}\u{80}\u{1FFFF}", |e| {
            found.push((e.code.as_str(), e.offset))
        });
        assert_eq!(
            found,
            [
                ("control-character-in-input-stream", 1),
                ("noncharacter-in-input-stream", 3),
                ("control-character-in-input-stream", 10),
                ("control-character-in-input-stream", 11),
                ("noncharacter-in-input-stream", 13),
            ]
        );
    }

    #[test]
    fn code_classes() {
        assert!(is_noncharacter(0xFFFE));
        assert!(is_noncharacter(0x10FFFF));
        assert!(!is_noncharacter(0xFFFD));
        assert!(is_control(0x9F));
        assert!(!is_control(0xA0));
    }
}

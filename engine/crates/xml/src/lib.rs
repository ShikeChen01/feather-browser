//! Feather's XML parser: XML 1.0 (Fifth Edition) with Namespaces in XML
//! 1.0, producing a [`feather_dom::Document`]. It is what the engine reads
//! XHTML pages with (`.xht`, `application/xhtml+xml`).
//!
//! ```
//! let doc = feather_xml::parse_document(
//!     "<html xmlns='http://www.w3.org/1999/xhtml'><body><p>Hello</p><br/></body></html>",
//! )
//! .unwrap();
//! assert_eq!(
//!     doc.outer_html(doc.root()),
//!     "<html xmlns=\"http://www.w3.org/1999/xhtml\"><body><p>Hello</p><br></body></html>"
//! );
//!
//! // XML is not forgiving: a document that is not well-formed is an error.
//! let error = feather_xml::parse_document("<p>one<br>two</p>").err().unwrap();
//! assert_eq!((error.line, error.column), (1, 14));
//! assert_eq!(error.message, "end tag </p> does not match start tag <br>");
//! ```
//!
//! The parser does not validate. It checks well-formedness (of the DOCTYPE
//! declaration's internal subset too), includes internal entities, supplies
//! attribute defaults, and normalises attribute values by their declared
//! type. It never fetches anything: the external subset and external
//! entities are not read. For the DOCTYPEs with an XHTML public identifier
//! the HTML named character references (`&nbsp;`, `&eacute;`, ...) are
//! entities, as the HTML standard requires of a browser.
//!
//! Input is a `&str`. [`detect_encoding`] reads the encoding a document
//! declares, so that its bytes can be decoded first.

#![forbid(unsafe_code)]

mod chars;
mod dtd;
mod encoding;
mod parser;

use std::fmt;

use feather_dom::Document;

pub use encoding::{detect_encoding, encoding_declaration_conflicts};

/// Why a document is not well-formed, and where.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XmlError {
    /// Line, from 1. CR LF and a lone CR each end one line.
    pub line: u32,
    /// Column, from 1, in characters (a byte-order mark left at the start
    /// of the input counts as one). For an error inside the replacement
    /// text of an entity, the position is that of the reference in the
    /// document.
    pub column: u32,
    pub message: String,
}

impl fmt::Display for XmlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}: {}", self.line, self.column, self.message)
    }
}

impl std::error::Error for XmlError {}

/// Settings of a parse. The default follows the XML recommendations to the
/// letter; [`strict_entities`](Self::strict_entities) is the one place
/// where browsers are stricter than they are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParseOptions {
    /// Namespaces in XML: prefixes are resolved, and names that are not
    /// qualified names are errors. Without it a name is just a name
    /// (`a:b:c` is fine), and every element and attribute is in no
    /// namespace under the name as written. On by default.
    pub namespaces: bool,
    /// Treat every reference to an undeclared entity as an error.
    ///
    /// XML makes that a well-formedness error only when the document
    /// cannot have declared the entity somewhere this parser does not look
    /// (it has no external subset and no parameter-entity references, or
    /// says `standalone="yes"`). Otherwise the reference is skipped, which
    /// is the default here. Chromium and Firefox report an error in both
    /// cases, never having read an external subset. (With this on, one
    /// test of the W3C suite fails: the one about this rule.)
    pub strict_entities: bool,
    /// How many bytes of text the document may produce out of entity
    /// references and attribute defaults, in total, before parsing stops
    /// with an error. This is what bounds a "billion laughs" document.
    pub max_entity_expansion: usize,
    /// How deeply entity references may nest (an entity whose replacement
    /// text refers to another, and so on). Values above 64 count as 64:
    /// this is the one place where the parser recurses.
    pub max_entity_depth: usize,
    /// How deeply elements may nest. Unlimited by default: the parser
    /// keeps open elements on the heap. Code that walks the tree
    /// recursively may want a limit.
    pub max_element_depth: usize,
}

impl Default for ParseOptions {
    fn default() -> Self {
        ParseOptions {
            namespaces: true,
            strict_entities: false,
            max_entity_expansion: 10_000_000,
            max_entity_depth: 32,
            max_element_depth: usize::MAX,
        }
    }
}

/// What [`parse_document_with`] returns.
pub struct Parsed {
    /// The tree. After an error, everything up to the error: a browser
    /// shows the error and may show this below it.
    pub document: Document,
    /// The first (and fatal) error, if the document is not well-formed.
    pub error: Option<XmlError>,
}

/// Parses an XML document with the default [`ParseOptions`].
///
/// The whole document is an error if any of it is; use
/// [`parse_document_with`] to also get the tree built up to the error.
pub fn parse_document(input: &str) -> Result<Document, XmlError> {
    let parsed = parse_document_with(input, &ParseOptions::default());
    match parsed.error {
        Some(error) => Err(error),
        None => Ok(parsed.document),
    }
}

/// Parses an XML document.
///
/// `input` is the decoded document entity. A byte-order mark at its start
/// is skipped. The XML declaration is checked but its `encoding` is not
/// acted on.
pub fn parse_document_with(input: &str, options: &ParseOptions) -> Parsed {
    let mut parsed = parser::parse(input, options);
    parsed.document.shrink_to_fit();
    parsed
}

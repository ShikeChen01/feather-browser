//! Feather's HTML parser: the tokenizer and tree construction stages of the
//! WHATWG HTML standard (section 13.2), producing a [`feather_dom::Document`].
//!
//! ```
//! let doc = feather_html::parse_document("<!DOCTYPE html><p>Hello<p>World");
//! assert_eq!(
//!     doc.outer_html(doc.root()),
//!     "<!DOCTYPE html><html><head></head><body><p>Hello</p><p>World</p></body></html>"
//! );
//! ```
//!
//! Input is a `&str`: decoding bytes and sniffing the encoding happen before
//! this crate. Scripts are not run; the scripting flag only decides how
//! `noscript` is parsed and is off unless asked for.
//!
//! The pieces:
//!
//! * [`parse_document`] / [`parse_document_with`]: a whole document.
//! * [`parse_fragment`] / [`parse_fragment_into`]: the fragment parsing
//!   algorithm (what `innerHTML` uses), with a context element.
//! * [`tokenizer`]: the tokenizer on its own, feeding any [`TokenSink`].

#![forbid(unsafe_code)]

mod charref;
mod entities;
pub mod error;
pub mod tokenizer;
mod tree_builder;

use feather_dom::{AttrNamespace, AttrPrefix, Document, Namespace, NodeId, QuirksMode};

pub use error::{ErrorCode, LineIndex, ParseError, Position, input_stream_errors};
pub use tokenizer::{State, Token, TokenSink, Tokenizer};

use tree_builder::{BuilderOptions, TreeBuilder};

/// The characters the named character reference `&name;` stands for, one
/// or two of them: `named_character_reference("nbsp")` is U+00A0. `name`
/// is written without its `&` and `;`, and must be one of the 2,125 names
/// the standard lists with a semicolon.
///
/// This is the table an XML parser needs for a document with an XHTML
/// DOCTYPE, where the standard has these names declared as entities.
pub fn named_character_reference(name: &str) -> Option<(char, Option<char>)> {
    charref::exact(name)
}

/// Settings of a parse. The default is what a browser does for a page with
/// scripting disabled, and collects no errors.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ParseOptions {
    /// The scripting flag. Scripts are never run; when this is on,
    /// `noscript` content is kept as text instead of being parsed.
    pub scripting: bool,
    /// The document is an `iframe` `srcdoc` document: a missing DOCTYPE is
    /// then neither an error nor a reason for quirks mode.
    pub iframe_srcdoc: bool,
    /// Collect parse errors. Off by default; parsing is the same either
    /// way.
    pub collect_errors: bool,
    /// Whether `<template shadowrootmode="open|closed">` attaches a
    /// declarative shadow root (WHATWG HTML §13.2.6.4.4).
    ///
    /// When `None` (the default), follows the WHATWG HTML default for the
    /// entry point: enabled (`true`) for document parsing ([`parse_document`],
    /// [`parse_document_with`], [`parse_document_scripted`]) and disabled
    /// (`false`) for fragment parsing ([`parse_fragment`],
    /// [`parse_fragment_with`], [`parse_fragment_into`]). Pass `Some(true)`
    /// for `setHTMLUnsafe` / `parseHTMLUnsafe`, or `Some(false)` for
    /// `DOMParser.parseFromString`.
    pub allow_declarative_shadow_roots: Option<bool>,
}

impl ParseOptions {
    /// Returns a copy of these options with declarative shadow roots
    /// explicitly enabled or disabled.
    pub const fn with_declarative_shadow_roots(mut self, allow: bool) -> Self {
        self.allow_declarative_shadow_roots = Some(allow);
        self
    }

    fn builder(self, default_allow_dsd: bool) -> BuilderOptions {
        BuilderOptions {
            pause_at_scripts: false,
            scripting: self.scripting,
            iframe_srcdoc: self.iframe_srcdoc,
            collect_errors: self.collect_errors,
            allow_declarative_shadow_roots: self
                .allow_declarative_shadow_roots
                .unwrap_or(default_allow_dsd),
        }
    }
}

/// A parsed document and, if asked for, its parse errors in input order.
pub struct ParseOutput {
    pub document: Document,
    pub errors: Vec<ParseError>,
}

/// Parses a document with the default [`ParseOptions`].
pub fn parse_document(input: &str) -> Document {
    parse_document_with(input, &ParseOptions::default()).document
}

/// Parses a document.
pub fn parse_document_with(input: &str, options: &ParseOptions) -> ParseOutput {
    let mut document = Document::new();
    let mut builder = TreeBuilder::new(&mut document, options.builder(true));
    Tokenizer::new(input).run(&mut builder);
    let errors = finish_errors(input, builder.take_errors(), options);
    document.shrink_to_fit();
    ParseOutput { document, errors }
}

/// What runs the scripts of a page while it is parsed
/// ([`parse_document_scripted`]).
pub trait ScriptHook {
    /// The parser has just processed the end tag of the HTML `script`
    /// element `script` (it is in the tree, with its text) and stopped.
    /// The embedder prepares and runs it, or does nothing. What scripts
    /// wrote with `document.write` meanwhile is returned and is parsed
    /// next, before the rest of the input (the insertion point is right
    /// after the end tag).
    fn script_end_tag(&mut self, document: &mut Document, script: NodeId) -> Option<String>;
}

/// Parses a document, stopping at each `</script>` so that `hook` can run
/// the script (HTML 13.2.6.4.8, "text" insertion mode, an end tag whose
/// tag name is "script"). The scripting flag is taken from `options`; the
/// parser itself never runs anything.
///
/// Text returned by the hook is read before the rest of the input, as
/// `document.write` from a parser-inserted script would insert it. Parse
/// error offsets past such an insertion count from the start of the
/// inserted text and the rest of the input together.
pub fn parse_document_scripted(
    input: &str,
    options: &ParseOptions,
    hook: &mut dyn ScriptHook,
) -> ParseOutput {
    let mut document = Document::new();
    let mut builder_options = options.builder(true);
    builder_options.pause_at_scripts = true;
    let mut builder = TreeBuilder::new(&mut document, builder_options);
    // The input, or what is left of it after an insertion.
    let mut owned: Option<String> = None;
    let mut start = 0usize;
    loop {
        let text: &str = match &owned {
            Some(text) => text,
            None => input,
        };
        let mut tokenizer = Tokenizer::new(text.get(start..).unwrap_or(""));
        let mut inserted = None;
        loop {
            tokenizer.run(&mut builder);
            let Some(script) = builder.take_pending_script() else {
                break;
            };
            if let Some(written) = hook.script_end_tag(builder.document_mut(), script)
                && !written.is_empty()
            {
                inserted = Some(written);
                break;
            }
            if tokenizer.is_done() {
                break;
            }
        }
        let Some(mut written) = inserted else {
            break;
        };
        // After `</script>` the tokenizer is in the data state with nothing
        // buffered, so a new tokenizer over the inserted text followed by
        // the rest continues exactly where this one stopped.
        let rest = start + tokenizer.offset();
        written.push_str(text.get(rest..).unwrap_or(""));
        drop(tokenizer);
        owned = Some(written);
        start = 0;
    }
    let errors = builder.take_errors();
    let errors = finish_errors(input, errors, options);
    document.shrink_to_fit();
    ParseOutput { document, errors }
}

/// Adds the input stream's own errors and puts everything in input order.
fn finish_errors(
    input: &str,
    mut errors: Vec<ParseError>,
    options: &ParseOptions,
) -> Vec<ParseError> {
    if options.collect_errors {
        input_stream_errors(input, |e| errors.push(e));
        errors.sort_by_key(|e| e.offset);
    }
    errors
}

/// The element a fragment is parsed for, when there is no real one at hand.
#[derive(Clone, Copy, Debug)]
pub struct FragmentContext<'a> {
    pub namespace: Namespace,
    pub local_name: &'a str,
    /// Attributes of the context element, as `(name, value)`. They only
    /// matter for a MathML `annotation-xml` element, whose `encoding`
    /// decides whether it is an HTML integration point.
    pub attributes: &'a [(&'a str, &'a str)],
    /// The mode of the document the context element is in.
    pub quirks_mode: QuirksMode,
}

impl<'a> FragmentContext<'a> {
    /// An HTML element, such as `div` or `td`.
    pub fn html(local_name: &'a str) -> Self {
        Self::new(Namespace::Html, local_name)
    }

    pub fn new(namespace: Namespace, local_name: &'a str) -> Self {
        FragmentContext {
            namespace,
            local_name,
            attributes: &[],
            quirks_mode: QuirksMode::NoQuirks,
        }
    }
}

/// The result of [`parse_fragment`].
pub struct ParsedFragment {
    /// Owns the nodes. Its document node has no children.
    pub document: Document,
    /// The context element, detached.
    pub context: NodeId,
    /// The document fragment holding the parsed nodes.
    pub fragment: NodeId,
    pub errors: Vec<ParseError>,
}

/// Parses a fragment for a context element described by `context`, in a
/// document of its own.
pub fn parse_fragment(input: &str, context: &FragmentContext<'_>) -> ParsedFragment {
    parse_fragment_with(input, context, &ParseOptions::default())
}

/// Like [`parse_fragment`], with options.
pub fn parse_fragment_with(
    input: &str,
    context: &FragmentContext<'_>,
    options: &ParseOptions,
) -> ParsedFragment {
    let mut document = Document::new();
    document.set_quirks_mode(context.quirks_mode);
    let name = document.intern(context.local_name);
    let element = document.create_element(context.namespace, name);
    for (name, value) in context.attributes {
        let name = document.intern(name);
        document.push_attribute(element, AttrNamespace::None, AttrPrefix::None, name, value);
    }
    let (fragment, errors) = parse_fragment_into(&mut document, element, input, options);
    ParsedFragment {
        document,
        context: element,
        fragment,
        errors,
    }
}

/// The HTML fragment parsing algorithm: parses `input` as the children of
/// `context_element` would be parsed, creating the nodes in `document` and
/// returning the document fragment that holds them (together with the parse
/// errors, if collected). `context_element` itself is not changed; move the
/// fragment's children where they are wanted.
///
/// If `context_element` is not an element of `document`, the input is
/// parsed as if for a `body` element.
pub fn parse_fragment_into(
    document: &mut Document,
    context_element: NodeId,
    input: &str,
    options: &ParseOptions,
) -> (NodeId, Vec<ParseError>) {
    let context_element = match document.element_name(context_element) {
        Some(_) => context_element,
        None => document.create_element(Namespace::Html, feather_dom::atom::BODY),
    };
    let mut builder = TreeBuilder::new(document, options.builder(false));
    let (state, fragment) = builder.begin_fragment(context_element);
    let mut tokenizer = Tokenizer::new(input);
    tokenizer.set_state(state);
    tokenizer.run(&mut builder);
    builder.finish_fragment();
    let errors = finish_errors(input, builder.take_errors(), options);
    (fragment, errors)
}

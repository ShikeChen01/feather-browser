//! Tree construction: section 13.2.6 of the HTML standard.
//!
//! [`TreeBuilder`] is the tokenizer's sink. It keeps the parse state of
//! 13.2.4 (insertion mode, stack of open elements, list of active formatting
//! elements, element pointers, flags) and builds a [`Document`].
//!
//! The insertion modes are in [`modes`]; this file holds the state and the
//! algorithms the modes share. Nothing here recurses on the input: the stack
//! of open elements is a vector and "reprocess the token" is a loop, so
//! nesting depth is bounded by memory, not by the call stack.
//!
//! Two things in the current standard are deliberately left out because
//! nothing in this engine can use them yet: the sanitizer configuration and
//! content patching (`<template for>`). Declarative shadow roots
//! (`<template shadowrootmode="open|closed">`) follow WHATWG HTML §13.2.6.4.4.
//! Scripts are never run directly by the parser.

mod modes;
mod select;

use feather_dom::{
    Atom, AttrNamespace, AttrPrefix, Document, ElementName, Namespace, NodeId, QuirksMode,
    ShadowRootInit, ShadowRootMode, SlotAssignmentMode, atom as a,
};

use crate::error::{ErrorCode, ParseError};
use crate::tokenizer::{self, SinkResult, State, Tag, Token, TokenSink};

/// The insertion modes of 13.2.4.1.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Mode {
    Initial,
    BeforeHtml,
    BeforeHead,
    InHead,
    InHeadNoscript,
    AfterHead,
    InBody,
    Text,
    InTable,
    InTableText,
    InCaption,
    InColumnGroup,
    InTableBody,
    InRow,
    InCell,
    InTemplate,
    AfterBody,
    InFrameset,
    AfterFrameset,
    AfterAfterBody,
    AfterAfterFrameset,
}

/// A start or end tag as the tree builder sees it: the interned name and,
/// unless the tag was made up by the parser, the tokenizer's tag.
#[derive(Clone, Copy)]
pub(crate) struct TagTok<'a> {
    pub name: Atom,
    pub tag: Option<&'a Tag>,
    pub self_closing: bool,
}

impl<'a> TagTok<'a> {
    /// A start tag token with no attributes, for the elements the parser
    /// inserts on its own (`head`, `body`, `tbody`, ...).
    fn synthetic(name: Atom) -> Self {
        TagTok {
            name,
            tag: None,
            self_closing: false,
        }
    }

    fn attr(&self, name: &str) -> Option<&'a str> {
        self.tag.and_then(|t| t.attribute(name))
    }
}

/// What kind of characters a [`Tok::Chars`] holds.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Chars {
    /// Only U+0000.
    Null,
    /// Only tab, LF, FF, CR and space.
    Whitespace,
    /// No U+0000, and at least one character that is not whitespace.
    Other,
}

/// A token on its way through the insertion modes.
#[derive(Clone, Copy)]
pub(crate) enum Tok<'a> {
    Doctype(&'a tokenizer::Doctype),
    Start(TagTok<'a>),
    End(TagTok<'a>),
    Comment(&'a str),
    Pi(&'a tokenizer::ProcessingInstruction),
    Chars(&'a str, Chars),
    Eof,
}

/// What a mode's rules decided about the token.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    Done,
    /// Run the token through the tree construction dispatcher again.
    Reprocess,
}

/// The scopes of "has an element in scope" (13.2.4.2).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scope {
    Default,
    ListItem,
    Button,
    Table,
}

/// An insertion location: parent and the child to insert before.
pub(crate) type Location = (NodeId, Option<NodeId>);

fn is_scope_boundary(name: ElementName, scope: Scope) -> bool {
    match name.ns {
        Namespace::Html => match scope {
            Scope::Table => matches!(name.local, a::HTML | a::TABLE | a::TEMPLATE),
            _ => {
                matches!(
                    name.local,
                    a::APPLET
                        | a::CAPTION
                        | a::HTML
                        | a::TABLE
                        | a::TD
                        | a::TH
                        | a::MARQUEE
                        | a::OBJECT
                        | a::SELECT
                        | a::TEMPLATE
                ) || (scope == Scope::ListItem && matches!(name.local, a::OL | a::UL))
                    || (scope == Scope::Button && name.local == a::BUTTON)
            }
        },
        Namespace::MathMl => {
            scope != Scope::Table
                && matches!(
                    name.local,
                    a::MI | a::MO | a::MN | a::MS | a::MTEXT | a::ANNOTATION_XML
                )
        }
        Namespace::Svg => {
            scope != Scope::Table && matches!(name.local, a::FOREIGN_OBJECT | a::DESC | a::TITLE)
        }
    }
}

/// The "special" category of 13.2.4.2.
pub(crate) fn is_special(name: ElementName) -> bool {
    match name.ns {
        Namespace::Html => matches!(
            name.local,
            a::ADDRESS
                | a::APPLET
                | a::AREA
                | a::ARTICLE
                | a::ASIDE
                | a::BASE
                | a::BASEFONT
                | a::BGSOUND
                | a::BLOCKQUOTE
                | a::BODY
                | a::BR
                | a::BUTTON
                | a::CAPTION
                | a::CENTER
                | a::COL
                | a::COLGROUP
                | a::DD
                | a::DETAILS
                | a::DIR
                | a::DIV
                | a::DL
                | a::DT
                | a::EMBED
                | a::FIELDSET
                | a::FIGCAPTION
                | a::FIGURE
                | a::FOOTER
                | a::FORM
                | a::FRAME
                | a::FRAMESET
                | a::H1
                | a::H2
                | a::H3
                | a::H4
                | a::H5
                | a::H6
                | a::HEAD
                | a::HEADER
                | a::HGROUP
                | a::HR
                | a::HTML
                | a::IFRAME
                | a::IMG
                | a::INPUT
                | a::KEYGEN
                | a::LI
                | a::LINK
                | a::LISTING
                | a::MAIN
                | a::MARQUEE
                | a::MENU
                | a::META
                | a::NAV
                | a::NOEMBED
                | a::NOFRAMES
                | a::NOSCRIPT
                | a::OBJECT
                | a::OL
                | a::P
                | a::PARAM
                | a::PLAINTEXT
                | a::PRE
                | a::SCRIPT
                | a::SEARCH
                | a::SECTION
                | a::SELECT
                | a::SOURCE
                | a::STYLE
                | a::SUMMARY
                | a::TABLE
                | a::TBODY
                | a::TD
                | a::TEMPLATE
                | a::TEXTAREA
                | a::TFOOT
                | a::TH
                | a::THEAD
                | a::TITLE
                | a::TR
                | a::TRACK
                | a::UL
                | a::WBR
                | a::XMP
        ),
        Namespace::MathMl => matches!(
            name.local,
            a::MI | a::MO | a::MN | a::MS | a::MTEXT | a::ANNOTATION_XML
        ),
        Namespace::Svg => matches!(name.local, a::FOREIGN_OBJECT | a::DESC | a::TITLE),
    }
}

pub(crate) fn is_heading(name: Atom) -> bool {
    matches!(name, a::H1 | a::H2 | a::H3 | a::H4 | a::H5 | a::H6)
}

/// "Adjust SVG attributes" (13.2.6.1): restores the case of an attribute.
fn adjust_svg_attribute(name: Atom) -> Atom {
    match name {
        a::ATTRIBUTENAME => a::ATTRIBUTE_NAME,
        a::ATTRIBUTETYPE => a::ATTRIBUTE_TYPE,
        a::BASEFREQUENCY => a::BASE_FREQUENCY,
        a::BASEPROFILE => a::BASE_PROFILE,
        a::CALCMODE => a::CALC_MODE,
        a::CLIPPATHUNITS => a::CLIP_PATH_UNITS,
        a::DIFFUSECONSTANT => a::DIFFUSE_CONSTANT,
        a::EDGEMODE => a::EDGE_MODE,
        a::FILTERUNITS => a::FILTER_UNITS,
        a::GLYPHREF => a::GLYPH_REF,
        a::GRADIENTTRANSFORM => a::GRADIENT_TRANSFORM,
        a::GRADIENTUNITS => a::GRADIENT_UNITS,
        a::KERNELMATRIX => a::KERNEL_MATRIX,
        a::KERNELUNITLENGTH => a::KERNEL_UNIT_LENGTH,
        a::KEYPOINTS => a::KEY_POINTS,
        a::KEYSPLINES => a::KEY_SPLINES,
        a::KEYTIMES => a::KEY_TIMES,
        a::LENGTHADJUST => a::LENGTH_ADJUST,
        a::LIMITINGCONEANGLE => a::LIMITING_CONE_ANGLE,
        a::MARKERHEIGHT => a::MARKER_HEIGHT,
        a::MARKERUNITS => a::MARKER_UNITS,
        a::MARKERWIDTH => a::MARKER_WIDTH,
        a::MASKCONTENTUNITS => a::MASK_CONTENT_UNITS,
        a::MASKUNITS => a::MASK_UNITS,
        a::NUMOCTAVES => a::NUM_OCTAVES,
        a::PATHLENGTH => a::PATH_LENGTH,
        a::PATTERNCONTENTUNITS => a::PATTERN_CONTENT_UNITS,
        a::PATTERNTRANSFORM => a::PATTERN_TRANSFORM,
        a::PATTERNUNITS => a::PATTERN_UNITS,
        a::POINTSATX => a::POINTS_AT_X,
        a::POINTSATY => a::POINTS_AT_Y,
        a::POINTSATZ => a::POINTS_AT_Z,
        a::PRESERVEALPHA => a::PRESERVE_ALPHA,
        a::PRESERVEASPECTRATIO => a::PRESERVE_ASPECT_RATIO,
        a::PRIMITIVEUNITS => a::PRIMITIVE_UNITS,
        a::REFX => a::REF_X,
        a::REFY => a::REF_Y,
        a::REPEATCOUNT => a::REPEAT_COUNT,
        a::REPEATDUR => a::REPEAT_DUR,
        a::REQUIREDEXTENSIONS => a::REQUIRED_EXTENSIONS,
        a::REQUIREDFEATURES => a::REQUIRED_FEATURES,
        a::SPECULARCONSTANT => a::SPECULAR_CONSTANT,
        a::SPECULAREXPONENT => a::SPECULAR_EXPONENT,
        a::SPREADMETHOD => a::SPREAD_METHOD,
        a::STARTOFFSET => a::START_OFFSET,
        a::STDDEVIATION => a::STD_DEVIATION,
        a::STITCHTILES => a::STITCH_TILES,
        a::SURFACESCALE => a::SURFACE_SCALE,
        a::SYSTEMLANGUAGE => a::SYSTEM_LANGUAGE,
        a::TABLEVALUES => a::TABLE_VALUES,
        a::TARGETX => a::TARGET_X,
        a::TARGETY => a::TARGET_Y,
        a::TEXTLENGTH => a::TEXT_LENGTH,
        a::VIEWBOX => a::VIEW_BOX,
        a::VIEWTARGET => a::VIEW_TARGET,
        a::XCHANNELSELECTOR => a::X_CHANNEL_SELECTOR,
        a::YCHANNELSELECTOR => a::Y_CHANNEL_SELECTOR,
        a::ZOOMANDPAN => a::ZOOM_AND_PAN,
        other => other,
    }
}

/// The SVG tag name table of 13.2.6.5: restores the case of an element.
pub(crate) fn adjust_svg_tag_name(name: Atom) -> Atom {
    match name {
        a::ALTGLYPH => a::ALT_GLYPH,
        a::ALTGLYPHDEF => a::ALT_GLYPH_DEF,
        a::ALTGLYPHITEM => a::ALT_GLYPH_ITEM,
        a::ANIMATECOLOR => a::ANIMATE_COLOR,
        a::ANIMATEMOTION => a::ANIMATE_MOTION,
        a::ANIMATETRANSFORM => a::ANIMATE_TRANSFORM,
        a::CLIPPATH => a::CLIP_PATH,
        a::FEBLEND => a::FE_BLEND,
        a::FECOLORMATRIX => a::FE_COLOR_MATRIX,
        a::FECOMPONENTTRANSFER => a::FE_COMPONENT_TRANSFER,
        a::FECOMPOSITE => a::FE_COMPOSITE,
        a::FECONVOLVEMATRIX => a::FE_CONVOLVE_MATRIX,
        a::FEDIFFUSELIGHTING => a::FE_DIFFUSE_LIGHTING,
        a::FEDISPLACEMENTMAP => a::FE_DISPLACEMENT_MAP,
        a::FEDISTANTLIGHT => a::FE_DISTANT_LIGHT,
        a::FEDROPSHADOW => a::FE_DROP_SHADOW,
        a::FEFLOOD => a::FE_FLOOD,
        a::FEFUNCA => a::FE_FUNC_A,
        a::FEFUNCB => a::FE_FUNC_B,
        a::FEFUNCG => a::FE_FUNC_G,
        a::FEFUNCR => a::FE_FUNC_R,
        a::FEGAUSSIANBLUR => a::FE_GAUSSIAN_BLUR,
        a::FEIMAGE => a::FE_IMAGE,
        a::FEMERGE => a::FE_MERGE,
        a::FEMERGENODE => a::FE_MERGE_NODE,
        a::FEMORPHOLOGY => a::FE_MORPHOLOGY,
        a::FEOFFSET => a::FE_OFFSET,
        a::FEPOINTLIGHT => a::FE_POINT_LIGHT,
        a::FESPECULARLIGHTING => a::FE_SPECULAR_LIGHTING,
        a::FESPOTLIGHT => a::FE_SPOT_LIGHT,
        a::FETILE => a::FE_TILE,
        a::FETURBULENCE => a::FE_TURBULENCE,
        a::FOREIGNOBJECT => a::FOREIGN_OBJECT,
        a::GLYPHREF => a::GLYPH_REF,
        a::LINEARGRADIENT => a::LINEAR_GRADIENT,
        a::RADIALGRADIENT => a::RADIAL_GRADIENT,
        a::TEXTPATH => a::TEXT_PATH,
        other => other,
    }
}

/// "Adjust foreign attributes" (13.2.6.1).
fn adjust_foreign_attribute(name: Atom) -> (AttrNamespace, AttrPrefix, Atom) {
    use AttrNamespace as N;
    use AttrPrefix as P;
    match name {
        a::XLINK_ACTUATE => (N::XLink, P::XLink, a::ACTUATE),
        a::XLINK_ARCROLE => (N::XLink, P::XLink, a::ARCROLE),
        a::XLINK_HREF => (N::XLink, P::XLink, a::HREF),
        a::XLINK_ROLE => (N::XLink, P::XLink, a::ROLE),
        a::XLINK_SHOW => (N::XLink, P::XLink, a::SHOW),
        a::XLINK_TITLE => (N::XLink, P::XLink, a::TITLE),
        a::XLINK_TYPE => (N::XLink, P::XLink, a::TYPE),
        a::XML_LANG => (N::Xml, P::Xml, a::LANG),
        a::XML_SPACE => (N::Xml, P::Xml, a::SPACE),
        a::XMLNS => (N::Xmlns, P::None, a::XMLNS),
        a::XMLNS_XLINK => (N::Xmlns, P::Xmlns, a::XLINK),
        other => (N::None, P::None, other),
    }
}

/// Public identifier prefixes that put a document in quirks mode
/// (13.2.6.4.1), lowercased.
const QUIRKY_PUBLIC_PREFIXES: [&str; 55] = [
    "+//silmaril//dtd html pro v0r11 19970101//",
    "-//as//dtd html 3.0 aswedit + extensions//",
    "-//advasoft ltd//dtd html 3.0 aswedit + extensions//",
    "-//ietf//dtd html 2.0 level 1//",
    "-//ietf//dtd html 2.0 level 2//",
    "-//ietf//dtd html 2.0 strict level 1//",
    "-//ietf//dtd html 2.0 strict level 2//",
    "-//ietf//dtd html 2.0 strict//",
    "-//ietf//dtd html 2.0//",
    "-//ietf//dtd html 2.1e//",
    "-//ietf//dtd html 3.0//",
    "-//ietf//dtd html 3.2 final//",
    "-//ietf//dtd html 3.2//",
    "-//ietf//dtd html 3//",
    "-//ietf//dtd html level 0//",
    "-//ietf//dtd html level 1//",
    "-//ietf//dtd html level 2//",
    "-//ietf//dtd html level 3//",
    "-//ietf//dtd html strict level 0//",
    "-//ietf//dtd html strict level 1//",
    "-//ietf//dtd html strict level 2//",
    "-//ietf//dtd html strict level 3//",
    "-//ietf//dtd html strict//",
    "-//ietf//dtd html//",
    "-//metrius//dtd metrius presentational//",
    "-//microsoft//dtd internet explorer 2.0 html strict//",
    "-//microsoft//dtd internet explorer 2.0 html//",
    "-//microsoft//dtd internet explorer 2.0 tables//",
    "-//microsoft//dtd internet explorer 3.0 html strict//",
    "-//microsoft//dtd internet explorer 3.0 html//",
    "-//microsoft//dtd internet explorer 3.0 tables//",
    "-//netscape comm. corp.//dtd html//",
    "-//netscape comm. corp.//dtd strict html//",
    "-//o'reilly and associates//dtd html 2.0//",
    "-//o'reilly and associates//dtd html extended 1.0//",
    "-//o'reilly and associates//dtd html extended relaxed 1.0//",
    "-//sq//dtd html 2.0 hotmetal + extensions//",
    "-//softquad software//dtd hotmetal pro 6.0::19990601::extensions to html 4.0//",
    "-//softquad//dtd hotmetal pro 4.0::19971010::extensions to html 4.0//",
    "-//spyglass//dtd html 2.0 extended//",
    "-//sun microsystems corp.//dtd hotjava html//",
    "-//sun microsystems corp.//dtd hotjava strict html//",
    "-//w3c//dtd html 3 1995-03-24//",
    "-//w3c//dtd html 3.2 draft//",
    "-//w3c//dtd html 3.2 final//",
    "-//w3c//dtd html 3.2//",
    "-//w3c//dtd html 3.2s draft//",
    "-//w3c//dtd html 4.0 frameset//",
    "-//w3c//dtd html 4.0 transitional//",
    "-//w3c//dtd html experimental 19960712//",
    "-//w3c//dtd html experimental 970421//",
    "-//w3c//dtd w3 html//",
    "-//w3o//dtd w3 html 3.0//",
    "-//webtechs//dtd mozilla html 2.0//",
    "-//webtechs//dtd mozilla html//",
];

/// The mode a DOCTYPE token puts the document in (13.2.6.4.1).
fn quirks_mode_for(doctype: &tokenizer::Doctype) -> QuirksMode {
    if doctype.force_quirks() || doctype.name() != Some("html") {
        return QuirksMode::Quirks;
    }
    let public = doctype.public_id().map(str::to_ascii_lowercase);
    let system = doctype.system_id().map(str::to_ascii_lowercase);
    let system_missing_or_empty = system.as_deref().is_none_or(str::is_empty);
    let html401 = |p: &str| {
        p.starts_with("-//w3c//dtd html 4.01 frameset//")
            || p.starts_with("-//w3c//dtd html 4.01 transitional//")
    };
    if let Some(p) = public.as_deref()
        && (matches!(
            p,
            "-//w3o//dtd w3 html strict 3.0//en//" | "-/w3c/dtd html 4.0 transitional/en" | "html"
        ) || QUIRKY_PUBLIC_PREFIXES.iter().any(|q| p.starts_with(q))
            || (system_missing_or_empty && html401(p)))
    {
        return QuirksMode::Quirks;
    }
    if system.as_deref() == Some("http://www.ibm.com/data/dtd/v11/ibmxhtml1-transitional.dtd") {
        return QuirksMode::Quirks;
    }
    if let Some(p) = public.as_deref()
        && (p.starts_with("-//w3c//dtd xhtml 1.0 frameset//")
            || p.starts_with("-//w3c//dtd xhtml 1.0 transitional//")
            || (!system_missing_or_empty && html401(p)))
    {
        return QuirksMode::LimitedQuirks;
    }
    QuirksMode::NoQuirks
}

/// Settings of one parse.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct BuilderOptions {
    pub scripting: bool,
    /// Stop after the end tag of each HTML `script` element
    /// ([`TreeBuilder::take_pending_script`]).
    pub pause_at_scripts: bool,
    pub iframe_srcdoc: bool,
    pub collect_errors: bool,
    /// Allow `<template shadowrootmode="open|closed">` to attach declarative
    /// shadow roots (WHATWG HTML §13.2.6.4.4).
    pub allow_declarative_shadow_roots: bool,
}

/// The tree construction stage. See the [module documentation](self).
pub(crate) struct TreeBuilder<'d> {
    doc: &'d mut Document,
    options: BuilderOptions,
    mode: Mode,
    original_mode: Mode,
    template_modes: Vec<Mode>,
    /// The stack of open elements; the last entry is the current node.
    open: Vec<NodeId>,
    /// Scaffolding `<template>` elements on `open` that stand in for an
    /// attached declarative shadow root: `(template_node, shadow_root)`.
    /// They are never inserted into the document tree and are destroyed when
    /// popped (or when parsing finishes).
    declarative_shadows: Vec<(NodeId, NodeId)>,
    /// How many HTML elements with each static name are on the stack, so a
    /// scope check for a name that is not open at all costs nothing.
    open_counts: Vec<u32>,
    /// The list of active formatting elements; `None` is a marker.
    formatting: Vec<Option<NodeId>>,
    head: Option<NodeId>,
    form: Option<NodeId>,
    /// The fragment context element, in the fragment case.
    context: Option<NodeId>,
    /// In the fragment case: the root `html` element and the fragment that
    /// insertions into it are redirected to.
    redirect: Option<(NodeId, NodeId)>,
    frameset_ok: bool,
    foster_parenting: bool,
    /// Skip a U+000A that comes next (after `<pre>`, `<listing>`,
    /// `<textarea>`).
    ignore_lf: bool,
    pending_table_text: String,
    pending_table_text_has_non_whitespace: bool,
    /// A tokenizer state change asked for while handling the current token.
    switch_to: Option<State>,
    self_closing_acknowledged: bool,
    /// Offset in the input of the token being processed.
    offset: usize,
    errors: Vec<ParseError>,
    /// The `select` elements with `selectedcontent` descendants; see
    /// [`select`].
    selects: select::Selects,
    /// A `script` element whose end tag was just processed, waiting for
    /// the embedder to run it.
    pending_script: Option<NodeId>,
}

impl<'d> TreeBuilder<'d> {
    pub(crate) fn new(doc: &'d mut Document, options: BuilderOptions) -> Self {
        TreeBuilder {
            doc,
            options,
            mode: Mode::Initial,
            original_mode: Mode::Initial,
            template_modes: Vec::new(),
            open: Vec::new(),
            declarative_shadows: Vec::new(),
            open_counts: vec![0; Atom::STATIC_COUNT as usize],
            formatting: Vec::new(),
            head: None,
            form: None,
            context: None,
            redirect: None,
            frameset_ok: true,
            foster_parenting: false,
            ignore_lf: false,
            pending_table_text: String::new(),
            pending_table_text_has_non_whitespace: false,
            switch_to: None,
            self_closing_acknowledged: false,
            offset: 0,
            errors: Vec::new(),
            selects: select::Selects::new(),
            pending_script: None,
        }
    }

    /// The script element the parser stopped for, if any.
    pub(crate) fn take_pending_script(&mut self) -> Option<NodeId> {
        self.pending_script.take()
    }

    /// The document being built.
    pub(crate) fn document_mut(&mut self) -> &mut Document {
        self.doc
    }

    /// Sets the parser up for the fragment case (13.4, "initialize an HTML
    /// fragment parser"). Returns the tokenizer state to start in and the
    /// fragment that will receive the nodes.
    pub(crate) fn begin_fragment(&mut self, context: NodeId) -> (State, NodeId) {
        let name = self.doc.element_name(context);
        let state = match name {
            Some(ElementName {
                ns: Namespace::Html,
                local,
            }) => match local {
                a::TITLE | a::TEXTAREA => State::Rcdata,
                a::STYLE | a::XMP | a::IFRAME | a::NOEMBED | a::NOFRAMES => State::Rawtext,
                a::SCRIPT => State::ScriptData,
                a::NOSCRIPT if self.options.scripting => State::Rawtext,
                a::PLAINTEXT => State::Plaintext,
                _ => State::Data,
            },
            _ => State::Data,
        };
        self.context = Some(context);
        let root = self.doc.create_element(Namespace::Html, a::HTML);
        let fragment = self.doc.create_fragment();
        self.push(root);
        self.redirect = Some((root, fragment));
        if self.doc.is_html_element(context, a::TEMPLATE) {
            self.template_modes.push(Mode::InTemplate);
        }
        self.reset_insertion_mode();
        let mut node = Some(context);
        while let Some(n) = node {
            if self.doc.is_html_element(n, a::FORM) {
                self.form = Some(n);
                break;
            }
            node = self.doc.parent(n);
        }
        (state, fragment)
    }

    /// Ends the fragment case: the root `html` element was only scaffolding.
    pub(crate) fn finish_fragment(&mut self) {
        self.cleanup_all_declarative_shadows();
        if let Some((root, _)) = self.redirect.take() {
            self.open.clear();
            self.doc.destroy_node(root);
        }
    }

    // ----- declarative shadow roots (13.2.6.4.4) -----

    /// Parses declarative shadow DOM attributes on a `<template>` start tag
    /// token, returning `Some(ShadowRootInit)` when declarative shadow roots
    /// are enabled and `shadowrootmode` is ASCII case-insensitively `"open"`
    /// or `"closed"`.
    fn declarative_shadow_init(&self, tag: &TagTok<'_>) -> Option<ShadowRootInit> {
        if !self.options.allow_declarative_shadow_roots {
            return None;
        }
        let mode_attr = tag.attr("shadowrootmode")?;
        let mode = if mode_attr.eq_ignore_ascii_case("open") {
            ShadowRootMode::Open
        } else if mode_attr.eq_ignore_ascii_case("closed") {
            ShadowRootMode::Closed
        } else {
            return None;
        };
        let delegates_focus = tag.attr("shadowrootdelegatesfocus").is_some();
        let clonable = tag.attr("shadowrootclonable").is_some();
        let serializable = tag.attr("shadowrootserializable").is_some();
        let slot_assignment = if tag
            .attr("shadowrootslotassignment")
            .is_some_and(|v| v.eq_ignore_ascii_case("manual"))
        {
            SlotAssignmentMode::Manual
        } else {
            SlotAssignmentMode::Named
        };
        Some(ShadowRootInit {
            mode,
            delegates_focus,
            slot_assignment,
            clonable,
            serializable,
        })
    }

    /// The `ShadowRoot` routed to by a declarative `<template>` scaffolding
    /// node currently on the stack of open elements, if any.
    fn declarative_shadow_root(&self, template: NodeId) -> Option<NodeId> {
        self.declarative_shadows
            .iter()
            .rev()
            .find_map(|&(t, sr)| (t == template).then_some(sr))
    }

    /// Destroys a declarative `<template>` scaffolding node when it leaves
    /// the stack of open elements.
    fn cleanup_declarative_shadow(&mut self, element: NodeId) {
        if self.declarative_shadows.is_empty() {
            return;
        }
        let removed = if self
            .declarative_shadows
            .last()
            .is_some_and(|&(t, _)| t == element)
        {
            self.declarative_shadows.pop();
            true
        } else if let Some(idx) = self
            .declarative_shadows
            .iter()
            .rposition(|&(t, _)| t == element)
        {
            self.declarative_shadows.remove(idx);
            true
        } else {
            false
        };
        if removed {
            self.doc.destroy_node(element);
        }
    }

    /// Destroys any remaining declarative `<template>` scaffolding nodes at
    /// end of parse.
    pub(super) fn cleanup_all_declarative_shadows(&mut self) {
        for (template, _) in std::mem::take(&mut self.declarative_shadows) {
            self.doc.destroy_node(template);
        }
    }

    pub(crate) fn take_errors(&mut self) -> Vec<ParseError> {
        std::mem::take(&mut self.errors)
    }

    // ----- errors -----

    fn error(&mut self, code: ErrorCode) {
        if self.options.collect_errors {
            self.errors.push(ParseError {
                code,
                offset: self.offset,
            });
        }
    }

    // ----- the stack of open elements -----

    fn count_slot(&self, element: NodeId) -> Option<usize> {
        match self.doc.element_name(element) {
            Some(ElementName {
                ns: Namespace::Html,
                local,
            }) if local.is_static() => Some(local.index() as usize),
            _ => None,
        }
    }

    fn note_opened(&mut self, element: NodeId) {
        if let Some(slot) = self.count_slot(element) {
            self.open_counts[slot] += 1;
        }
    }

    fn note_closed(&mut self, element: NodeId) {
        if let Some(slot) = self.count_slot(element) {
            self.open_counts[slot] = self.open_counts[slot].saturating_sub(1);
        }
    }

    fn push(&mut self, element: NodeId) {
        self.note_opened(element);
        self.open.push(element);
    }

    /// Pops the current node. The root `html` element stays: it is only
    /// popped when parsing ends.
    fn pop(&mut self) -> Option<NodeId> {
        if self.open.len() <= 1 {
            return None;
        }
        let element = self.open.pop()?;
        self.note_closed(element);
        self.children_parsed(element);
        self.cleanup_declarative_shadow(element);
        Some(element)
    }

    fn remove_from_stack_at(&mut self, index: usize) {
        if index == 0 || index >= self.open.len() {
            return;
        }
        let element = self.open.remove(index);
        self.note_closed(element);
        self.children_parsed(element);
        self.cleanup_declarative_shadow(element);
    }

    fn remove_from_stack(&mut self, element: NodeId) {
        if let Some(index) = self.open.iter().rposition(|&e| e == element) {
            self.remove_from_stack_at(index);
        }
    }

    /// The current node. Before the `html` element exists this is the
    /// document itself, which no rule that asks for it then relies on.
    fn current(&self) -> NodeId {
        self.open.last().copied().unwrap_or(self.doc.root())
    }

    fn current_name(&self) -> Option<ElementName> {
        self.open.last().and_then(|&e| self.doc.element_name(e))
    }

    /// True if the current node is an HTML element called `name`.
    fn current_is(&self, name: Atom) -> bool {
        self.open
            .last()
            .is_some_and(|&e| self.doc.is_html_element(e, name))
    }

    fn adjusted_current(&self) -> Option<NodeId> {
        match self.context {
            Some(context) if self.open.len() == 1 => Some(context),
            _ => self.open.last().copied(),
        }
    }

    fn html_name(&self, element: NodeId) -> Option<Atom> {
        match self.doc.element_name(element) {
            Some(ElementName {
                ns: Namespace::Html,
                local,
            }) => Some(local),
            _ => None,
        }
    }

    /// True if an HTML element called `name` is on the stack at all.
    fn is_open(&self, name: Atom) -> bool {
        if name.is_static() {
            return self.open_counts[name.index() as usize] > 0;
        }
        self.open.iter().any(|&e| self.doc.is_html_element(e, name))
    }

    fn stack_position(&self, element: NodeId) -> Option<usize> {
        self.open.iter().rposition(|&e| e == element)
    }

    /// "Has an element in the specific scope", for elements picked by a
    /// predicate on HTML element names.
    fn has_in_scope_by(&self, scope: Scope, wanted: impl Fn(Atom) -> bool) -> bool {
        for &element in self.open.iter().rev() {
            let Some(name) = self.doc.element_name(element) else {
                continue;
            };
            if name.ns == Namespace::Html && wanted(name.local) {
                return true;
            }
            if is_scope_boundary(name, scope) {
                return false;
            }
        }
        false
    }

    /// "Has a `name` element in the given scope."
    fn has_in_scope(&self, name: Atom, scope: Scope) -> bool {
        self.is_open(name) && self.has_in_scope_by(scope, |n| n == name)
    }

    /// "Has `target` in scope", for one particular element.
    fn has_node_in_scope(&self, target: NodeId) -> bool {
        for &element in self.open.iter().rev() {
            if element == target {
                return true;
            }
            if self
                .doc
                .element_name(element)
                .is_some_and(|n| is_scope_boundary(n, Scope::Default))
            {
                return false;
            }
        }
        false
    }

    /// Pops until an HTML element called `name` has been popped.
    fn pop_until(&mut self, name: Atom) {
        while let Some(&element) = self.open.last() {
            let done = self.doc.is_html_element(element, name);
            if self.pop().is_none() || done {
                break;
            }
        }
    }

    /// Pops until an HTML element whose name satisfies `wanted` has been
    /// popped.
    fn pop_until_by(&mut self, wanted: impl Fn(Atom) -> bool) {
        while let Some(&element) = self.open.last() {
            let done = self.html_name(element).is_some_and(&wanted);
            if self.pop().is_none() || done {
                break;
            }
        }
    }

    /// Pops until `target` has been popped.
    fn pop_until_node(&mut self, target: NodeId) {
        while let Some(element) = self.pop() {
            if element == target {
                break;
            }
        }
    }

    /// "Generate implied end tags", optionally leaving one name alone.
    fn generate_implied_end_tags(&mut self, except: Option<Atom>) {
        while let Some(name) = self.current_name() {
            let implied = name.ns == Namespace::Html
                && matches!(
                    name.local,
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
                )
                && Some(name.local) != except;
            if !implied || self.pop().is_none() {
                break;
            }
        }
    }

    /// "Generate all implied end tags thoroughly."
    fn generate_all_implied_end_tags_thoroughly(&mut self) {
        while let Some(name) = self.current_name() {
            let implied = name.ns == Namespace::Html
                && matches!(
                    name.local,
                    a::CAPTION
                        | a::COLGROUP
                        | a::DD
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
                );
            if !implied || self.pop().is_none() {
                break;
            }
        }
    }

    /// "Close a p element."
    fn close_p_element(&mut self) {
        self.generate_implied_end_tags(Some(a::P));
        if !self.current_is(a::P) {
            self.error(ErrorCode::UnclosedElements);
        }
        self.pop_until(a::P);
    }

    fn close_p_if_in_button_scope(&mut self) {
        if self.has_in_scope(a::P, Scope::Button) {
            self.close_p_element();
        }
    }

    /// "Clear the stack back to a table / table body / table row context."
    fn clear_stack_back_to(&mut self, context: impl Fn(Atom) -> bool) {
        while let Some(&element) = self.open.last() {
            let stop = self
                .html_name(element)
                .is_some_and(|n| context(n) || matches!(n, a::TEMPLATE | a::HTML));
            if stop || self.pop().is_none() {
                break;
            }
        }
    }

    /// True while "the parser is parsing template contents".
    fn parsing_template_contents(&self) -> bool {
        self.is_open(a::TEMPLATE)
            || self
                .context
                .is_some_and(|c| self.doc.is_html_element(c, a::TEMPLATE))
    }

    /// "Reset the insertion mode appropriately" (13.2.4.1).
    fn reset_insertion_mode(&mut self) {
        for index in (0..self.open.len()).rev() {
            let last = index == 0;
            let mut node = self.open[index];
            if last && let Some(context) = self.context {
                node = context;
            }
            if let Some(name) = self.html_name(node) {
                let mode = match name {
                    a::TD | a::TH if !last => Some(Mode::InCell),
                    a::TR => Some(Mode::InRow),
                    a::TBODY | a::THEAD | a::TFOOT => Some(Mode::InTableBody),
                    a::CAPTION => Some(Mode::InCaption),
                    a::COLGROUP => Some(Mode::InColumnGroup),
                    a::TABLE => Some(Mode::InTable),
                    a::TEMPLATE => {
                        Some(self.template_modes.last().copied().unwrap_or(Mode::InBody))
                    }
                    a::HEAD if !last => Some(Mode::InHead),
                    a::BODY => Some(Mode::InBody),
                    a::FRAMESET => Some(Mode::InFrameset),
                    a::HTML => Some(if self.head.is_none() {
                        Mode::BeforeHead
                    } else {
                        Mode::AfterHead
                    }),
                    _ => None,
                };
                if let Some(mode) = mode {
                    self.mode = mode;
                    return;
                }
            }
            if last {
                self.mode = Mode::InBody;
                return;
            }
        }
    }

    // ----- the list of active formatting elements -----

    fn insert_marker(&mut self) {
        self.formatting.push(None);
    }

    /// "Clear the list of active formatting elements up to the last
    /// marker."
    fn clear_formatting_to_marker(&mut self) {
        while let Some(entry) = self.formatting.pop() {
            if entry.is_none() {
                break;
            }
        }
    }

    fn formatting_position(&self, element: NodeId) -> Option<usize> {
        self.formatting.iter().rposition(|&e| e == Some(element))
    }

    /// True if two elements have the same attributes, in any order.
    fn same_attributes(&self, x: NodeId, y: NodeId) -> bool {
        let xs = self.doc.attributes(x);
        let ys = self.doc.attributes(y);
        if xs.len() != ys.len() {
            return false;
        }
        let key = |attr: &feather_dom::Attribute| (attr.ns as u8, attr.name);
        if xs.len() <= 8 {
            return xs.iter().all(|ax| {
                ys.iter().any(|ay| {
                    key(ax) == key(ay) && self.doc.attr_value(ax) == self.doc.attr_value(ay)
                })
            });
        }
        // Names are unique within an element, so sorted lists line up.
        let mut xs: Vec<_> = xs.iter().collect();
        let mut ys: Vec<_> = ys.iter().collect();
        xs.sort_by_key(|attr| key(attr));
        ys.sort_by_key(|attr| key(attr));
        xs.iter().zip(&ys).all(|(ax, ay)| {
            key(ax) == key(ay) && self.doc.attr_value(ax) == self.doc.attr_value(ay)
        })
    }

    /// "Push onto the list of active formatting elements", with the Noah's
    /// Ark clause: at most three entries per name-and-attributes family
    /// after the last marker.
    fn push_formatting(&mut self, element: NodeId) {
        let name = self.doc.element_name(element);
        let mut same = 0;
        let mut earliest = None;
        for (index, entry) in self.formatting.iter().enumerate().rev() {
            let Some(other) = *entry else {
                break;
            };
            if self.doc.element_name(other) == name && self.same_attributes(other, element) {
                same += 1;
                earliest = Some(index);
            }
        }
        if same >= 3
            && let Some(index) = earliest
        {
            self.formatting.remove(index);
        }
        self.formatting.push(Some(element));
    }

    /// "Reconstruct the active formatting elements."
    fn reconstruct_formatting(&mut self) {
        let Some(&Some(last)) = self.formatting.last() else {
            // Empty list, or the last entry is a marker.
            return;
        };
        if self.stack_position(last).is_some() {
            return;
        }
        // Rewind to just after the last marker or open element.
        let mut index = self.formatting.len() - 1;
        while index > 0 {
            match self.formatting[index - 1] {
                Some(element) if self.stack_position(element).is_none() => index -= 1,
                _ => break,
            }
        }
        // Advance, creating an element for each entry.
        while index < self.formatting.len() {
            if let Some(entry) = self.formatting[index]
                && let Some(element) = self.doc.clone_element_shallow(entry)
            {
                let (parent, before) = self.appropriate_place(None);
                self.doc.insert_before(parent, element, before);
                self.push(element);
                self.formatting[index] = Some(element);
            }
            index += 1;
        }
    }

    // ----- creating and inserting nodes (13.2.6.1) -----

    /// The fragment case's "insertion target redirection": what goes into
    /// the root `html` element goes into the fragment instead.
    fn redirected(&self, location: Location) -> Location {
        match self.redirect {
            Some((root, fragment)) if location.0 == root => (fragment, None),
            _ => location,
        }
    }

    /// "The appropriate place for inserting a node", already adjusted.
    fn appropriate_place(&self, override_target: Option<NodeId>) -> Location {
        let target = override_target.unwrap_or(self.current());
        let mut location = (target, None);
        if self.foster_parenting
            && matches!(
                self.html_name(target),
                Some(a::TABLE | a::TBODY | a::TFOOT | a::THEAD | a::TR)
            )
        {
            let last = self
                .open
                .iter()
                .rposition(|&e| matches!(self.html_name(e), Some(a::TEMPLATE | a::TABLE)));
            location = match last {
                // Fragment case.
                None => (self.open.first().copied().unwrap_or(target), None),
                Some(index) => {
                    let element = self.open[index];
                    if self.doc.is_html_element(element, a::TEMPLATE) {
                        (element, None)
                    } else if let Some(parent) = self.doc.parent(element) {
                        (parent, Some(element))
                    } else {
                        (self.open[index.saturating_sub(1)], None)
                    }
                }
            };
        }
        if self.doc.is_html_element(location.0, a::TEMPLATE) {
            if let Some(shadow_root) = self.declarative_shadow_root(location.0) {
                location = (shadow_root, None);
            } else if let Some(contents) = self.doc.template_contents(location.0) {
                location = (contents, None);
            }
        }
        self.redirected(location)
    }

    /// "Create an element for a token": the element with the token's
    /// attributes, adjusted for the namespace it is created in.
    fn create_element(&mut self, tag: &TagTok<'_>, ns: Namespace) -> NodeId {
        let element = self.doc.create_element(ns, tag.name);
        if let Some(source) = tag.tag {
            for (name, value) in source.attributes() {
                let name = self.doc.intern(name);
                let (attr_ns, prefix, local) = match ns {
                    Namespace::Html => (AttrNamespace::None, AttrPrefix::None, name),
                    Namespace::MathMl => adjust_foreign_attribute(if name == a::DEFINITIONURL {
                        a::DEFINITION_URL
                    } else {
                        name
                    }),
                    Namespace::Svg => adjust_foreign_attribute(adjust_svg_attribute(name)),
                };
                self.doc
                    .push_attribute(element, attr_ns, prefix, local, value);
            }
        }
        if ns == Namespace::Html && tag.name == a::TEMPLATE {
            let contents = self.doc.create_fragment();
            self.doc.set_template_contents(element, contents);
        }
        element
    }

    /// "Insert a foreign element": create, insert at the appropriate place,
    /// push onto the stack.
    fn insert_element(&mut self, tag: &TagTok<'_>, ns: Namespace) -> NodeId {
        let element = self.create_element(tag, ns);
        let (parent, before) = self.appropriate_place(None);
        self.doc.insert_before(parent, element, before);
        self.push(element);
        if ns == Namespace::Html && matches!(tag.name, a::OPTION | a::SELECTEDCONTENT) {
            self.element_inserted(element, tag.name);
        }
        element
    }

    /// "Insert an HTML element."
    fn insert_html_element(&mut self, tag: &TagTok<'_>) -> NodeId {
        self.insert_element(tag, Namespace::Html)
    }

    /// Inserts an HTML element for a start tag token with no attributes.
    fn insert_synthetic(&mut self, name: Atom) -> NodeId {
        self.insert_html_element(&TagTok::synthetic(name))
    }

    /// "Insert a character" for a run of characters.
    ///
    /// The standard buffers these as "pending text" and writes them out at
    /// the next token that is not a character. Without scripts that can
    /// look at the tree in between, writing them at once (appending to the
    /// text node just before the insertion location, if any) builds the
    /// same tree.
    fn insert_characters(&mut self, data: &str) {
        let (parent, before) = self.appropriate_place(None);
        if parent == self.doc.root() {
            // A Document cannot have text children.
            return;
        }
        self.doc.insert_text(parent, before, data);
    }

    /// "Insert a comment", at `location` or the appropriate place.
    fn insert_comment(&mut self, data: &str, location: Option<Location>) {
        let (parent, before) = match location {
            Some(location) => self.redirected(location),
            None => self.appropriate_place(None),
        };
        let comment = self.doc.create_comment(data);
        self.doc.insert_before(parent, comment, before);
    }

    /// "Insert a processing instruction."
    fn insert_processing_instruction(
        &mut self,
        pi: &tokenizer::ProcessingInstruction,
        location: Option<Location>,
    ) {
        let (parent, before) = match location {
            Some(location) => self.redirected(location),
            None => self.appropriate_place(None),
        };
        let node = self
            .doc
            .create_processing_instruction(pi.target(), pi.data());
        self.doc.insert_before(parent, node, before);
    }

    fn acknowledge_self_closing(&mut self) {
        self.self_closing_acknowledged = true;
    }

    /// The generic raw text and generic RCDATA element parsing algorithms
    /// (13.2.6.2).
    fn parse_text_element(&mut self, tag: &TagTok<'_>, state: State) {
        self.insert_html_element(tag);
        self.switch_to = Some(state);
        self.original_mode = self.mode;
        self.mode = Mode::Text;
    }

    /// Adds the token's attributes the element does not have yet (for a
    /// stray `<html>` or `<body>` start tag).
    fn add_missing_attributes(&mut self, element: NodeId, tag: &TagTok<'_>) {
        let Some(source) = tag.tag else {
            return;
        };
        for (name, value) in source.attributes() {
            let name = self.doc.intern(name);
            if !self.doc.has_attribute(element, name) {
                self.doc.push_attribute(
                    element,
                    AttrNamespace::None,
                    AttrPrefix::None,
                    name,
                    value,
                );
            }
        }
    }

    // ----- integration points and the dispatcher (13.2.6) -----

    fn is_mathml_text_integration_point(name: ElementName) -> bool {
        name.ns == Namespace::MathMl
            && matches!(name.local, a::MI | a::MO | a::MN | a::MS | a::MTEXT)
    }

    fn is_html_integration_point(&self, element: NodeId) -> bool {
        match self.doc.element_name(element) {
            Some(ElementName {
                ns: Namespace::MathMl,
                local: a::ANNOTATION_XML,
            }) => self.doc.attribute(element, a::ENCODING).is_some_and(|v| {
                v.eq_ignore_ascii_case("text/html")
                    || v.eq_ignore_ascii_case("application/xhtml+xml")
            }),
            Some(ElementName {
                ns: Namespace::Svg,
                local,
            }) => matches!(local, a::FOREIGN_OBJECT | a::DESC | a::TITLE),
            _ => false,
        }
    }

    /// The tree construction dispatcher: true if the token is handled by
    /// the current insertion mode, false if by the foreign content rules.
    fn uses_html_rules(&self, tok: &Tok<'_>) -> bool {
        let Some(node) = self.adjusted_current() else {
            return true;
        };
        let Some(name) = self.doc.element_name(node) else {
            return true;
        };
        if name.ns == Namespace::Html {
            return true;
        }
        if Self::is_mathml_text_integration_point(name) {
            match tok {
                Tok::Start(t) if !matches!(t.name, a::MGLYPH | a::MALIGNMARK) => return true,
                Tok::Chars(..) => return true,
                _ => {}
            }
        }
        if name.ns == Namespace::MathMl
            && name.local == a::ANNOTATION_XML
            && matches!(tok, Tok::Start(t) if t.name == a::SVG)
        {
            return true;
        }
        if matches!(tok, Tok::Start(_) | Tok::Chars(..)) && self.is_html_integration_point(node) {
            return true;
        }
        matches!(tok, Tok::Eof)
    }

    /// Runs a token through the dispatcher until some rule consumes it.
    fn process(&mut self, tok: &Tok<'_>) {
        self.self_closing_acknowledged = false;
        loop {
            let step = if self.uses_html_rules(tok) {
                self.run_mode(self.mode, tok)
            } else {
                self.foreign_content(tok)
            };
            if step == Step::Done {
                break;
            }
        }
        if let Tok::Start(t) = tok
            && t.self_closing
            && !self.self_closing_acknowledged
        {
            self.error(ErrorCode::NonVoidHtmlElementStartTagWithTrailingSolidus);
        }
    }

    /// True if character tokens other than U+0000 are all treated alike
    /// where the parser is now (apart from the frameset-ok flag), so a
    /// whole run can be handled at once.
    fn text_is_uniform(&self) -> bool {
        if !self.uses_html_rules(&Tok::Chars("", Chars::Other)) {
            return true;
        }
        matches!(
            self.mode,
            Mode::InBody | Mode::Text | Mode::InCell | Mode::InCaption | Mode::InTemplate
        )
    }

    /// Splits a run of character tokens into pieces the rules treat as one
    /// and processes each.
    fn process_characters(&mut self, mut data: &str) {
        fn class(byte: u8) -> Chars {
            match byte {
                0 => Chars::Null,
                b'\t' | b'\n' | 0x0C | b'\r' | b' ' => Chars::Whitespace,
                _ => Chars::Other,
            }
        }
        if std::mem::take(&mut self.ignore_lf)
            && let Some(rest) = data.strip_prefix('\n')
        {
            data = rest;
        }
        while let Some(&first) = data.as_bytes().first() {
            let bytes = data.as_bytes();
            let mut kind = class(first);
            let mut end = 1;
            if kind != Chars::Null && self.text_is_uniform() {
                end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
                // Only the frameset-ok flag tells whitespace from the rest
                // here; once it is "not ok" there is nothing to tell.
                kind = if self.frameset_ok
                    && bytes[..end].iter().all(|&b| class(b) == Chars::Whitespace)
                {
                    Chars::Whitespace
                } else {
                    Chars::Other
                };
            } else {
                while end < bytes.len() && class(bytes[end]) == kind {
                    end += 1;
                }
            }
            let Some((chunk, rest)) = data.split_at_checked(end) else {
                break;
            };
            self.process(&Tok::Chars(chunk, kind));
            data = rest;
        }
    }
}

impl TokenSink for TreeBuilder<'_> {
    #[inline]
    fn pause_requested(&self) -> bool {
        self.pending_script.is_some()
    }

    fn process_token(&mut self, token: Token<'_>, offset: usize) -> SinkResult {
        self.offset = offset;
        self.switch_to = None;
        let tag = |builder: &mut Self, tag: &Tag| -> Atom { builder.doc.intern(tag.name()) };
        match token {
            Token::Characters(data) => {
                self.process_characters(data);
                return SinkResult::Continue;
            }
            Token::Doctype(doctype) => {
                self.ignore_lf = false;
                self.process(&Tok::Doctype(doctype));
            }
            Token::StartTag(t) => {
                self.ignore_lf = false;
                let name = tag(self, t);
                self.process(&Tok::Start(TagTok {
                    name,
                    tag: Some(t),
                    self_closing: t.is_self_closing(),
                }));
            }
            Token::EndTag(t) => {
                self.ignore_lf = false;
                let name = tag(self, t);
                self.process(&Tok::End(TagTok {
                    name,
                    tag: Some(t),
                    self_closing: t.is_self_closing(),
                }));
            }
            Token::Comment(data) => {
                self.ignore_lf = false;
                self.process(&Tok::Comment(data));
            }
            Token::ProcessingInstruction(pi) => {
                self.ignore_lf = false;
                self.process(&Tok::Pi(pi));
            }
            Token::Eof => {
                self.ignore_lf = false;
                self.process(&Tok::Eof);
                self.finish_open_elements();
            }
        }
        match self.switch_to.take() {
            Some(state) => SinkResult::SwitchTo(state),
            None => SinkResult::Continue,
        }
    }

    fn in_foreign_content(&self) -> bool {
        self.adjusted_current()
            .and_then(|node| self.doc.element_name(node))
            .is_some_and(|name| name.ns != Namespace::Html)
    }

    fn wants_parse_errors(&self) -> bool {
        self.options.collect_errors
    }

    fn parse_error(&mut self, error: ParseError) {
        self.errors.push(error);
    }
}

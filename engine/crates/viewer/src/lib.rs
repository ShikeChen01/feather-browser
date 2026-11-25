//! Loading a page and drawing it. [`load`] takes an address and returns
//! the parsed document with its parsed stylesheets and its font files;
//! [`render`] computes styles, lays the page out and paints it.
//!
//! ```no_run
//! let client = feather_net::Client::new("Feather/0.1").unwrap();
//! let page = feather_viewer::load(&client, "https://example.com/").unwrap();
//! println!("{} nodes, {} stylesheets", page.document.node_count(), page.sheets.len());
//! let drawn =
//!     feather_viewer::render(&page, &client, &feather_viewer::RenderOptions::default()).unwrap();
//! drawn.surface.save_png("example.png").unwrap();
//! ```

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use feather_dom::{Document, NodeId, NodeKind, atom};
use feather_encoding::{Encoding, Sniffed};
use feather_net::Client;
use feather_url::Url;

mod fonts;
mod images;
mod memory;
mod render;
mod resource;
mod window;

pub use fonts::{CharacterBlocks, FontFace, FontSource, Slant, font_faces};
pub use images::{MAX_IMAGE_BYTES, MAX_IMAGES, PageImages};
pub use memory::{ProcessMemory, process_memory};
pub use render::{RenderOptions, RenderTiming, Rendered, render};
pub use resource::{
    FETCHES_AT_ONCE, MAX_FILE_BYTES, Resource, address_of_file, fetch, fetch_all_from, fetch_from,
};
pub use window::{Event, Window, WindowOptions, show};

/// Stylesheets beyond this many are not fetched, imported ones included.
pub const MAX_LINKED_SHEETS: usize = 64;

/// How many `@import` rules may lead to a sheet, one inside the other.
pub const MAX_IMPORT_DEPTH: usize = 8;

/// Font files beyond this many are not fetched.
pub const MAX_FONT_FILES: usize = 32;

/// A font file a page brought with it through `@font-face`.
#[derive(Debug, Clone)]
pub struct LoadedFont {
    /// The family name the page's styles use for it.
    pub family: String,
    pub weight: u16,
    pub slant: Slant,
    /// The file's address after redirects.
    pub url: String,
    /// The file as it arrived. Shared when several rules name one file.
    pub bytes: Arc<[u8]>,
}

/// Which parser reads a page. Browsers decide by the media type the server
/// sends, never by looking at the content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Syntax {
    Html,
    /// XHTML and other XML: `application/xhtml+xml`, `text/xml`, `...+xml`.
    Xml,
}

impl Syntax {
    /// From the media type of a response, lower-cased and without parameters.
    pub fn for_media_type(media_type: Option<&str>) -> Syntax {
        match media_type {
            Some("text/xml" | "application/xml") => Syntax::Xml,
            Some(other) if other.ends_with("+xml") => Syntax::Xml,
            _ => Syntax::Html,
        }
    }

    /// From a file name, the way a web server picks the media type.
    pub fn for_file_name(name: &str) -> Syntax {
        let extension = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
        match extension.as_str() {
            "xht" | "xhtml" | "xml" | "svg" => Syntax::Xml,
            _ => Syntax::Html,
        }
    }
}

/// A page's bytes turned into a tree.
pub struct Parsed {
    pub document: Document,
    pub encoding: Sniffed,
    /// For XML that is not well-formed: where and why. `document` then
    /// holds the tree up to the error, as a browser shows it.
    pub xml_error: Option<String>,
}

/// Decodes and parses a page. `transport_charset` is the `charset` of the
/// `Content-Type` header, if there was one.
pub fn parse_page(bytes: &[u8], transport_charset: Option<&str>, syntax: Syntax) -> Parsed {
    match syntax {
        Syntax::Html => {
            let (text, encoding) = feather_encoding::decode_html(bytes, transport_charset);
            Parsed {
                document: feather_html::parse_document(&text),
                encoding,
                xml_error: None,
            }
        }
        Syntax::Xml => {
            let encoding = feather_encoding::sniff_xml(
                bytes,
                transport_charset,
                feather_xml::detect_encoding(bytes),
            );
            let text = encoding.encoding.decode(bytes);
            // Browsers treat every undeclared entity as an error.
            let options = feather_xml::ParseOptions {
                strict_entities: true,
                ..Default::default()
            };
            let parsed = feather_xml::parse_document_with(&text, &options);
            Parsed {
                document: parsed.document,
                encoding,
                xml_error: parsed.error.map(|error| error.to_string()),
            }
        }
    }
}

/// Where a stylesheet came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SheetSource {
    /// A `<style>` element.
    Inline,
    /// A `<link rel=stylesheet>` or an `<?xml-stylesheet?>` instruction,
    /// with the address after redirects.
    Linked(String),
    /// Brought in by an `@import` rule of another sheet, with the address
    /// after redirects. It comes before the sheet that imports it.
    Imported(String),
}

pub struct Sheet {
    pub source: SheetSource,
    /// The `media` attribute of the element, or the media queries of the
    /// `@import` rule, if there are any.
    pub media: Option<String>,
    /// For an imported sheet: the media of the sheets and the element that
    /// led to it, outermost first. All of them must match as well.
    pub inherited_media: Vec<String>,
    /// For a sheet imported with `layer` or `layer(name)`, or by a sheet
    /// that was: the cascade layer its rules are in (empty for a layer
    /// without a name).
    pub layer: Option<String>,
    /// Length of the stylesheet's text in bytes of UTF-8.
    pub text_bytes: usize,
    pub sheet: feather_css::Stylesheet,
}

impl Sheet {
    /// The sheet as the style system takes it for a window of this size,
    /// or `None` if the sheet does not apply there at all: a sheet reached
    /// through `<link media>` or `@import ... media` applies only where
    /// every one of those conditions holds. The sheet's own condition is
    /// left to the style system, with the address its `url()`s start from.
    pub fn style_ref(
        &self,
        viewport: &feather_style::Viewport,
    ) -> Option<feather_style::SheetRef<'_>> {
        if !self
            .inherited_media
            .iter()
            .all(|media| feather_style::media_matches(media, viewport))
        {
            return None;
        }
        let mut sheet = feather_style::SheetRef::with_media(&self.sheet, self.media.as_deref());
        if let SheetSource::Linked(address) | SheetSource::Imported(address) = &self.source {
            sheet = sheet.with_base(address);
        }
        if let Some(layer) = &self.layer {
            sheet = sheet.in_layer(layer);
        }
        Some(sheet)
    }
}

/// How long each step took.
#[derive(Debug, Clone, Copy, Default)]
pub struct Timing {
    pub fetch: Duration,
    /// Always zero now: decoding is counted in `parse_html`. Kept so that
    /// code written against the earlier loader still compiles.
    pub decode: Duration,
    /// Decoding and parsing the page.
    pub parse_html: Duration,
    /// Fetching and decoding the linked stylesheets, one after another.
    pub fetch_css: Duration,
    /// Parsing every stylesheet.
    pub parse_css: Duration,
    /// Fetching the font files, one after another.
    pub fetch_fonts: Duration,
}

pub struct Page {
    /// The document's address after redirects.
    pub url: Url,
    /// What relative addresses in the page resolve against: `url`, or the
    /// page's `<base href>`.
    pub base: Url,
    pub status: u16,
    pub encoding: Sniffed,
    /// The parser that read the page.
    pub syntax: Syntax,
    /// For an XML page that is not well-formed: where and why.
    pub xml_error: Option<String>,
    /// Size of the page as it came over the network, decompressed.
    pub html_bytes: usize,
    pub document: Document,
    /// In document order.
    pub sheets: Vec<Sheet>,
    /// The fonts of the stylesheets' `@font-face` rules, in rule order.
    /// Rules whose `unicode-range` covers nothing in the page's text are
    /// left out, as are sources in formats the engine cannot read.
    pub fonts: Vec<LoadedFont>,
    /// Stylesheets and fonts that could not be loaded: address and reason.
    pub failed: Vec<(String, String)>,
    pub timing: Timing,
}

#[derive(Debug)]
pub enum LoadError {
    /// The address is not a URL, or not one this engine can fetch.
    Address(String),
    Network(feather_net::Error),
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoadError::Address(reason) => write!(f, "{reason}"),
            LoadError::Network(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for LoadError {}

/// Fetches `address`, parses it, and fetches and parses its stylesheets.
pub fn load(client: &Client, address: &str) -> Result<Page, LoadError> {
    let requested =
        Url::parse(address, None).map_err(|_| LoadError::Address("not a valid address".into()))?;
    let mut timing = Timing::default();
    let started = Instant::now();
    // A page is shown whatever status the server answers with; a page in
    // a `data:` address has no status and counts as 200.
    let (status, response) = match requested.scheme() {
        "http" | "https" => {
            let response = client
                .get(requested.href_without_fragment())
                .map_err(LoadError::Network)?;
            let status = response.status;
            let response = Resource {
                media_type: response.media_type(),
                charset: response.charset(),
                url: response.url,
                body: response.body,
            };
            (status, response)
        }
        _ => (200, fetch(client, &requested).map_err(LoadError::Address)?),
    };
    timing.fetch = started.elapsed();
    let url = Url::parse(&response.url, None).unwrap_or(requested);

    let syntax = Syntax::for_media_type(response.media_type.as_deref());
    let started = Instant::now();
    let Parsed {
        document,
        encoding,
        xml_error,
    } = parse_page(&response.body, response.charset.as_deref(), syntax);
    timing.parse_html = started.elapsed();

    let base = base_url(&document, &url);

    // What the page asks for, in document order: XML stylesheet
    // instructions come before the root element, so before everything else.
    enum Wanted<'a> {
        Inline(NodeId),
        Linked(&'a str),
    }
    let instructions = match syntax {
        Syntax::Xml => stylesheet_instructions(&document),
        Syntax::Html => Vec::new(),
    };
    let from_instructions = instructions
        .iter()
        .map(|(href, media)| (Wanted::Linked(href), media.clone()));
    let from_elements = elements(&document).filter_map(|node| {
        let wanted = if document.is_html_element(node, atom::STYLE) {
            Wanted::Inline(node)
        } else {
            Wanted::Linked(stylesheet_link(&document, node)?)
        };
        let media = document.attribute(node, atom::MEDIA).map(str::to_string);
        Some((wanted, media))
    });

    let wanted: Vec<(Wanted, Option<String>)> = from_instructions.chain(from_elements).collect();

    // The linked sheets are fetched several at a time before any is
    // parsed. What they import is fetched as it is found.
    let mut linked: Vec<Url> = Vec::new();
    for (wanted, _) in &wanted {
        if let Wanted::Linked(href) = wanted
            && let Ok(address) = base.join(href)
            && linked.len() < MAX_LINKED_SHEETS
            && !linked
                .iter()
                .any(|known| known.href_without_fragment() == address.href_without_fragment())
        {
            linked.push(address);
        }
    }
    let started = Instant::now();
    let requests: Vec<(&Url, &Url)> = linked.iter().map(|address| (&base, address)).collect();
    let ready: HashMap<String, Result<Resource, String>> = linked
        .iter()
        .map(|address| address.href_without_fragment().to_string())
        .zip(fetch_all_from(client, &requests))
        .collect();
    timing.fetch_css += started.elapsed();

    let mut loader = SheetLoader {
        client,
        document_encoding: encoding.encoding,
        sheets: Vec::new(),
        failed: Vec::new(),
        timing: &mut timing,
        fetched: 0,
        ready,
    };
    for (wanted, media) in wanted {
        let context = SheetContext {
            media,
            ..SheetContext::default()
        };
        match wanted {
            Wanted::Inline(node) => {
                let css = text_content(&document, node);
                loader.add(css, SheetSource::Inline, &base, context, &mut Vec::new());
            }
            Wanted::Linked(href) => loader.fetch(&base, href, context, &mut Vec::new()),
        }
    }
    let SheetLoader {
        sheets, mut failed, ..
    } = loader;

    let started = Instant::now();
    let fonts = fetch_fonts(client, &document, &base, &sheets, &mut failed);
    timing.fetch_fonts = started.elapsed();

    Ok(Page {
        url,
        base,
        status,
        encoding,
        syntax,
        xml_error,
        html_bytes: response.body.len(),
        document,
        sheets,
        fonts,
        failed,
        timing,
    })
}

/// Where a stylesheet stands: what was said about it by whatever asked
/// for it.
#[derive(Clone, Default)]
struct SheetContext {
    media: Option<String>,
    inherited_media: Vec<String>,
    layer: Option<String>,
}

/// Collects a page's stylesheets in the order the cascade wants them.
struct SheetLoader<'a> {
    client: &'a Client,
    document_encoding: &'static Encoding,
    sheets: Vec<Sheet>,
    failed: Vec<(String, String)>,
    timing: &'a mut Timing,
    /// Stylesheets fetched or tried so far.
    fetched: usize,
    /// Answers already here, by address: each is taken once.
    ready: HashMap<String, Result<Resource, String>>,
}

impl SheetLoader<'_> {
    /// Fetches the stylesheet at `href` and adds it with everything it
    /// imports. `chain` holds the addresses of the sheets whose `@import`
    /// rules led here.
    fn fetch(&mut self, base: &Url, href: &str, context: SheetContext, chain: &mut Vec<String>) {
        let mut fail = |reason: &str| self.failed.push((href.to_string(), reason.to_string()));
        let Ok(address) = base.join(href) else {
            return fail("not a valid address");
        };
        let key = address.href_without_fragment().to_string();
        // A sheet that imports itself, directly or through others, is
        // taken once.
        if chain.contains(&key) {
            return;
        }
        if chain.len() >= MAX_IMPORT_DEPTH {
            return fail("imported too many sheets deep");
        }
        self.fetched += 1;
        if self.fetched > MAX_LINKED_SHEETS {
            return fail("too many stylesheets");
        }
        let started = Instant::now();
        let response = match self.ready.remove(&key) {
            Some(response) => response,
            None => fetch_from(self.client, base, &address),
        };
        self.timing.fetch_css += started.elapsed();
        let response = match response {
            Ok(response) => response,
            Err(reason) => return fail(&reason),
        };
        let css = decode_css(
            &response.body,
            response.charset.as_deref(),
            self.document_encoding,
        );
        // Addresses in the sheet are relative to where it really came from.
        let sheet_base = Url::parse(&response.url, None).unwrap_or(address);
        let source = if chain.is_empty() {
            SheetSource::Linked(response.url)
        } else {
            SheetSource::Imported(response.url)
        };
        chain.push(key);
        self.add(css, source, &sheet_base, context, chain);
        chain.pop();
    }

    /// Parses a stylesheet, fetches what it imports, and adds it after
    /// those: the rules of an imported sheet come before the rules of the
    /// sheet that imports it.
    fn add(
        &mut self,
        css: String,
        source: SheetSource,
        base: &Url,
        context: SheetContext,
        chain: &mut Vec<String>,
    ) {
        let started = Instant::now();
        let sheet = feather_css::parse_stylesheet(&css);
        self.timing.parse_css += started.elapsed();
        for import in feather_style::imports(&sheet) {
            if import
                .supports
                .as_deref()
                .is_some_and(|condition| !feather_style::supports(condition))
            {
                continue;
            }
            let layer = match (&context.layer, import.layer) {
                (Some(outer), Some(inner)) if !outer.is_empty() && !inner.is_empty() => {
                    Some(format!("{outer}.{inner}"))
                }
                (_, Some(inner)) => Some(inner),
                (outer, None) => outer.clone(),
            };
            let imported = SheetContext {
                media: import.media,
                inherited_media: context
                    .inherited_media
                    .iter()
                    .chain(&context.media)
                    .cloned()
                    .collect(),
                layer,
            };
            if chain.is_empty() {
                // An inline sheet has no address of its own to guard
                // against; give the chain a place for it.
                chain.push(String::new());
                self.fetch(base, &import.url, imported, chain);
                chain.pop();
            } else {
                self.fetch(base, &import.url, imported, chain);
            }
        }
        self.sheets.push(Sheet {
            source,
            media: context.media,
            inherited_media: context.inherited_media,
            layer: context.layer,
            text_bytes: css.len(),
            sheet,
        });
    }
}

/// Fetches the font files the stylesheets declare and the page's text may
/// need. For each rule the first source that can be fetched is taken.
fn fetch_fonts(
    client: &Client,
    document: &Document,
    base: &Url,
    sheets: &[Sheet],
    failed: &mut Vec<(String, String)>,
) -> Vec<LoadedFont> {
    let faces: Vec<(FontFace, Url)> = sheets
        .iter()
        .flat_map(|sheet| {
            // Addresses in a stylesheet are relative to the stylesheet.
            let sheet_base = match &sheet.source {
                SheetSource::Linked(address) | SheetSource::Imported(address) => {
                    Url::parse(address, None).ok()
                }
                SheetSource::Inline => None,
            };
            let sheet_base = sheet_base.unwrap_or_else(|| base.clone());
            font_faces(&sheet.sheet)
                .into_iter()
                .map(move |face| (face, sheet_base.clone()))
        })
        .collect();
    if faces.is_empty() {
        return Vec::new();
    }
    let mut blocks = CharacterBlocks::new();
    for node in descendants(document, document.root()) {
        if let Some(text) = document.text(node) {
            blocks.add(text);
        }
    }

    // The first source the engine can read of every face the page may
    // need, fetched several at a time. The loop below takes the answers
    // from here, and fetches by itself only the later sources of a face
    // whose first one failed.
    let mut first: Vec<(&Url, Url)> = Vec::new();
    for (face, sheet_base) in &faces {
        if !blocks.may_need(face) {
            continue;
        }
        let source = face
            .sources
            .iter()
            .filter(|source| source.is_usable())
            .find_map(|source| match source {
                FontSource::Url { url, .. } => Some(url),
                FontSource::Local(_) => None,
            });
        if let Some(url) = source
            && let Ok(address) = sheet_base.join(url)
            && first.len() < MAX_FONT_FILES
            && !first
                .iter()
                .any(|(_, known)| known.href_without_fragment() == address.href_without_fragment())
        {
            first.push((sheet_base, address));
        }
    }
    let requests: Vec<(&Url, &Url)> = first
        .iter()
        .map(|(from, address)| (*from, address))
        .collect();
    let mut ready: HashMap<String, Result<Resource, String>> = first
        .iter()
        .map(|(_, address)| address.href_without_fragment().to_string())
        .zip(fetch_all_from(client, &requests))
        .collect();

    let mut fonts = Vec::new();
    // Files already fetched, by address: several rules may name one file.
    let mut fetched: HashMap<String, (String, Arc<[u8]>)> = HashMap::new();
    for (face, sheet_base) in faces {
        if !blocks.may_need(&face) {
            continue;
        }
        for source in face.sources.iter().filter(|source| source.is_usable()) {
            let FontSource::Url { url, .. } = source else {
                continue;
            };
            let Ok(address) = sheet_base.join(url) else {
                failed.push((url.clone(), "not a valid address".into()));
                continue;
            };
            let key = address.href_without_fragment().to_string();
            if !fetched.contains_key(&key) {
                if fetched.len() >= MAX_FONT_FILES {
                    failed.push((url.clone(), "too many font files".into()));
                    continue;
                }
                let response = match ready.remove(&key) {
                    Some(response) => response,
                    None => fetch_from(client, &sheet_base, &address),
                };
                match response {
                    Ok(response) => {
                        fetched.insert(key.clone(), (response.url, response.body.into()));
                    }
                    Err(reason) => {
                        failed.push((url.clone(), reason));
                        continue;
                    }
                }
            }
            let (final_url, bytes) = &fetched[&key];
            fonts.push(LoadedFont {
                family: face.family.clone(),
                weight: face.weight,
                slant: face.slant,
                url: final_url.clone(),
                bytes: Arc::clone(bytes),
            });
            break;
        }
    }
    fonts
}

/// Every element of the document in tree order. Walks with the sibling and
/// parent links, so a deep tree costs no stack.
pub fn elements(document: &Document) -> impl Iterator<Item = NodeId> + '_ {
    descendants(document, document.root()).filter(|&node| document.kind(node) == NodeKind::Element)
}

/// Every node below `root` in tree order.
pub fn descendants(document: &Document, root: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    let mut next = document.first_child(root);
    std::iter::from_fn(move || {
        let current = next?;
        next = document.first_child(current).or_else(|| {
            let mut at = current;
            loop {
                if at == root {
                    return None;
                }
                if let Some(sibling) = document.next_sibling(at) {
                    return Some(sibling);
                }
                at = document.parent(at)?;
            }
        });
        Some(current)
    })
}

/// The text of every text node below `node`, joined.
pub fn text_content(document: &Document, node: NodeId) -> String {
    descendants(document, node)
        .filter_map(|child| document.text(child))
        .collect()
}

/// The text of the first `<title>`, with white space collapsed.
pub fn title(document: &Document) -> Option<String> {
    let title = elements(document).find(|&node| document.is_html_element(node, atom::TITLE))?;
    let text = text_content(document, title);
    Some(text.split_ascii_whitespace().collect::<Vec<_>>().join(" "))
}

/// The address relative URLs resolve against: the first `<base href>` that
/// parses, or the document's own address.
fn base_url(document: &Document, url: &Url) -> Url {
    elements(document)
        .filter(|&node| document.is_html_element(node, atom::BASE))
        .find_map(|node| url.join(document.attribute(node, atom::HREF)?).ok())
        // A page from the network cannot make its addresses start from
        // the files of this machine.
        .filter(|base| base.scheme() != "file" || url.scheme() == "file")
        .unwrap_or_else(|| url.clone())
}

/// The `href` of a `<link>` that asks for a stylesheet to be applied.
fn stylesheet_link(document: &Document, node: NodeId) -> Option<&str> {
    if !document.is_html_element(node, atom::LINK) || document.has_attribute(node, atom::DISABLED) {
        return None;
    }
    let rel = document.attribute(node, atom::REL)?;
    let has = |word: &str| {
        rel.split_ascii_whitespace()
            .any(|token| token.eq_ignore_ascii_case(word))
    };
    if !has("stylesheet") || has("alternate") {
        return None;
    }
    document
        .attribute(node, atom::HREF)
        .filter(|href| !href.is_empty())
}

/// The stylesheets an XML document asks for with `<?xml-stylesheet?>`
/// instructions before its root element: address and `media`.
fn stylesheet_instructions(document: &Document) -> Vec<(String, Option<String>)> {
    let mut found = Vec::new();
    let mut node = document.first_child(document.root());
    while let Some(current) = node {
        node = document.next_sibling(current);
        if document.kind(current) == NodeKind::Element {
            break;
        }
        let Some(instruction) = document.processing_instruction(current) else {
            continue;
        };
        if &*instruction.target != "xml-stylesheet" {
            continue;
        }
        let attributes = pseudo_attributes(&instruction.data);
        let value = |name: &str| {
            attributes
                .iter()
                .find(|(known, _)| known == name)
                .map(|(_, value)| value.as_str())
        };
        let is_css = value("type").is_none_or(|kind| {
            let essence = kind.split(';').next().unwrap_or("").trim();
            essence.is_empty() || essence.eq_ignore_ascii_case("text/css")
        });
        match value("href") {
            Some(href) if is_css && !href.is_empty() && value("alternate") != Some("yes") => {
                found.push((href.to_string(), value("media").map(str::to_string)));
            }
            _ => {}
        }
    }
    found
}

/// The `name="value"` pairs of a processing instruction's data, with the
/// five predefined entities and numeric character references decoded.
/// Anything that does not fit the pattern ends the list.
pub fn pseudo_attributes(data: &str) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    let mut rest = data.trim_start();
    while !rest.is_empty() {
        let Some((name, after)) = rest.split_once('=') else {
            break;
        };
        let after = after.trim_start();
        let Some(quote) = after
            .chars()
            .next()
            .filter(|quote| matches!(quote, '"' | '\''))
        else {
            break;
        };
        let Some((value, remaining)) = after[1..].split_once(quote) else {
            break;
        };
        pairs.push((name.trim().to_string(), decode_references(value)));
        rest = remaining.trim_start();
    }
    pairs
}

fn decode_references(value: &str) -> String {
    let mut decoded = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(start) = rest.find('&') {
        decoded.push_str(&rest[..start]);
        rest = &rest[start..];
        let known = rest.find(';').and_then(|end| {
            let name = &rest[1..end];
            let character = match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ => {
                    let number = name.strip_prefix('#')?;
                    let (digits, radix) = match number.strip_prefix('x') {
                        Some(hex) => (hex, 16),
                        None => (number, 10),
                    };
                    // Digits only: `from_str_radix` would also take a sign.
                    if !digits.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
                        return None;
                    }
                    let code = u32::from_str_radix(digits, radix).ok()?;
                    char::from_u32(code)
                }
            };
            character.map(|character| (character, end + 1))
        });
        match known {
            Some((character, length)) => {
                decoded.push(character);
                rest = &rest[length..];
            }
            None => {
                decoded.push('&');
                rest = &rest[1..];
            }
        }
    }
    decoded.push_str(rest);
    decoded
}

/// CSS Syntax section 3.2: a byte-order mark, then the HTTP charset, then a
/// leading `@charset "...";`, then the encoding of the referring document.
pub fn decode_css(
    bytes: &[u8],
    transport_charset: Option<&str>,
    document_encoding: &'static Encoding,
) -> String {
    let declared = || {
        let rest = bytes.strip_prefix(b"@charset \"")?;
        let end = rest.iter().take(1024).position(|&byte| byte == b'"')?;
        if !rest[end..].starts_with(b"\";") {
            return None;
        }
        let encoding = Encoding::for_label_bytes(&rest[..end])?;
        // The rule itself was readable as ASCII, so it is not UTF-16.
        Some(match encoding.name() {
            "UTF-16BE" | "UTF-16LE" => Encoding::utf8(),
            _ => encoding,
        })
    };
    transport_charset
        .and_then(Encoding::for_label)
        .or_else(declared)
        .unwrap_or(document_encoding)
        .decode(bytes)
}

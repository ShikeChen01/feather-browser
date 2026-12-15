//! The pictures of a page: which ones it asks for, fetching them, probing
//! their header sizes, and decoding pixels on demand at the size layout draws
//! them.

use std::cell::{OnceCell, RefCell};
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;

use feather_css::{Rule, RuleItem, Stylesheet, parse_stylesheet};
use feather_dom::{AttrNamespace, Document, Namespace, NodeId, atom};
use feather_gfx::{FontLibrary, Image};
use feather_net::Client;
use feather_security::{CspViolation, MixedContentKind, ReferrerPolicy, ResourceKind};
use feather_style::{
    BackgroundImage, Content, ContentItem, FontFamily, FontStyle, ListStyleImage, Selector, Styles,
    Viewport, Visibility,
};
use feather_svg::paint::serialize_component_values;
use feather_svg::{ExternalImage, ImageSource, SvgDocument};
use feather_url::Url;

use crate::resource::ResourceFetcher;
use crate::security::{PageSecurity, compute_subresource_referrer, evaluate_subresource_url};
use crate::{Resource, Sheet, descendants, elements};

/// Pictures beyond this many are not fetched.
pub const MAX_IMAGES: usize = 256;

/// A picture larger than this, as a file, is not fetched to the end.
pub const MAX_IMAGE_BYTES: usize = 32 * 1024 * 1024;

/// Maximum number of URLs retained in a [`RenderCache`](crate::RenderCache)'s
/// probed-file map across resizes.
const MAX_CACHED_IMAGES: usize = MAX_IMAGES * 4;

/// Most bytes of the page's style sheet text handed to one inline `<svg>`.
const MAX_HOST_CSS_BYTES: usize = 1024 * 1024;

/// Most style rules of the page considered for inline `<svg>`s.
const MAX_HOST_RULES: usize = 8192;

/// Most selector match attempts spent, per page, choosing the page's rules
/// that reach inline `<svg>`s. Rules met after that are handed over as
/// written (the SVG engine matches them within the `<svg>` alone).
const MAX_HOST_MATCHES: usize = 4_000_000;

/// Most nested `@media` / `@supports` / `@layer` blocks followed.
const MAX_HOST_BLOCK_DEPTH: usize = 8;

/// Most pixels of a raster picture handed to an inline `<svg>`'s `<image>`
/// (the SVG engine's own limit).
const MAX_SVG_IMAGE_PIXELS: u64 = 16 * 1024 * 1024;

/// What an inline `<svg>` takes from the page around it: the page's author
/// style sheets (SVG 2 styles an inline `<svg>` with the document's
/// sheets), the window they are matched for, and the page's web fonts for
/// `<text>`. An SVG document used as a picture (`<img>`, CSS) gets none
/// of this: it is its own document, styled by its own sheets, and loads
/// nothing from outside (`data:` URLs only).
#[derive(Default)]
pub(crate) struct SvgHost<'a> {
    pub(crate) sheets: &'a [Sheet],
    pub(crate) viewport: Viewport,
    pub(crate) fonts: Option<Rc<FontLibrary>>,
    /// Device pixels per CSS pixel (0 is taken as 1).
    pub(crate) scale: f32,
}

/// The result of fetching and header-probing one image URL, reusable across
/// re-renders without fetching over the network again.
#[derive(Clone)]
pub(crate) enum ProbedFile {
    Ok {
        bytes: Arc<[u8]>,
        width: u32,
        height: u32,
        /// Parsed vector document when this image is `image/svg+xml`.
        svg: Option<Arc<SvgDocument>>,
    },
    Err(String),
}

struct ImageEntry {
    /// Canonical URL (without fragment), matching keys in the resize cache.
    key: String,
    bytes: Arc<[u8]>,
    width: u32,
    height: u32,
    /// Parsed vector document when this image is `image/svg+xml`.
    svg: Option<Arc<SvgDocument>>,
    /// Full-resolution picture, populated only if [`Images::image`](feather_layout::Images::image)
    /// is called directly.
    full: OnceCell<Image>,
    /// Most recent on-demand decoded/rasterized copy (at scaled or native size).
    decoded: RefCell<Option<Image>>,
}

struct InlineSvgEntry {
    /// Synthetic cache key for reusing rasterized bitmaps across resizes:
    /// the node and a hash of its markup and the page CSS it was given, so
    /// a changed `<svg>` or page sheet is drawn again.
    key: String,
    doc: Arc<SvgDocument>,
    width: u32,
    height: u32,
    decoded: RefCell<Option<Image>>,
}

/// The loaded pictures of one page, found by the address the page used, plus
/// parsed inline `<svg>` elements.
///
/// Loading fetches the encoded files and reads only their header dimensions via
/// [`Image::probe`] (or [`SvgDocument::parse`] for SVGs); pixels are decoded
/// or rasterized on demand at the drawn device-pixel dimensions via
/// [`Image::decode_scaled`] / [`SvgDocument::render_rgba`].
#[derive(Default)]
pub struct PageImages {
    entries: Vec<ImageEntry>,
    /// From an address as an attribute or a style gives it to its entry.
    by_address: HashMap<String, u32>,
    /// Top-level inline `<svg>` elements parsed from the document DOM.
    inline_svgs: HashMap<NodeId, InlineSvgEntry>,
    /// The page's web fonts, for the `<text>` of inline `<svg>`s.
    svg_fonts: Option<Rc<FontLibrary>>,
    /// Device pixels per CSS pixel, for the viewport of an inline `<svg>`
    /// without a `viewBox`.
    svg_scale: f32,
    /// Decoded bitmaps carried over from the previous render so unchanged
    /// pictures do not re-decode on resize. Cleared once layout finishes.
    previous_decoded: HashMap<(String, u32, u32), Image>,
    /// The pixels of the page's canvases and videos, from its script.
    bitmaps: HashMap<NodeId, feather_runtime::CanvasFrame>,
    /// Pictures that could not be had: address and reason.
    pub failed: Vec<(String, String)>,
    /// CSP violations (enforced and report-only) observed while loading pictures.
    pub csp_violations: Vec<CspViolation>,
    /// Size of the fetched files in bytes, before decoding.
    pub file_bytes: usize,
}

/// Lightweight header-only image, inline-SVG, and video dimensions snapshot
/// handed to [`ScriptLayout`](crate::ScriptLayout) so CSSOM View geometry
/// (`getBoundingClientRect`, `elementFromPoint`, `DOM.getBoxModel`,
/// `scrollIntoView`) matches the painted layout without retaining decoded
/// pixel bitmaps.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ImageMetrics {
    by_address: HashMap<String, (u32, u32, bool)>,
    inline_svgs: HashMap<NodeId, (u32, u32)>,
    videos: HashMap<NodeId, (u32, u32)>,
}

impl feather_layout::Images for ImageMetrics {
    fn image(&self, _address: &str) -> Option<&Image> {
        None
    }

    fn image_size(&self, address: &str) -> Option<(u32, u32)> {
        self.by_address
            .get(address.trim())
            .map(|&(w, h, _)| (w, h))
    }

    fn is_vector(&self, address: &str) -> bool {
        self.by_address
            .get(address.trim())
            .is_some_and(|&(_, _, is_vec)| is_vec)
    }

    fn inline_svg_size(&self, node: NodeId) -> Option<(u32, u32)> {
        self.inline_svgs.get(&node).copied()
    }

    fn video_size(&self, node: NodeId) -> Option<(u32, u32)> {
        self.videos.get(&node).copied()
    }
}

impl PageImages {
    /// Exports a lightweight dimension-only snapshot for script layout.
    pub(crate) fn metrics(&self) -> ImageMetrics {
        let mut by_address = HashMap::with_capacity(self.by_address.len());
        for (addr, &idx) in &self.by_address {
            if let Some(entry) = self.entries.get(idx as usize) {
                by_address.insert(
                    addr.clone(),
                    (entry.width, entry.height, entry.svg.is_some()),
                );
            }
        }
        let inline_svgs = self
            .inline_svgs
            .iter()
            .map(|(&node, entry)| (node, (entry.width, entry.height)))
            .collect();
        let videos = self
            .bitmaps
            .iter()
            .map(|(&node, frame)| (node, (frame.width, frame.height)))
            .collect();
        ImageMetrics {
            by_address,
            inline_svgs,
            videos,
        }
    }

    /// The intrinsic pixel size probed for `address`, if loaded.
    pub(crate) fn intrinsic_size(&self, address: &str) -> Option<(u32, u32)> {
        let entry = self.entry(address)?;
        Some((entry.width, entry.height))
    }

    /// What the page's canvases and videos show, for
    /// [`canvas_bitmap`](feather_layout::Images::canvas_bitmap).
    pub(crate) fn set_bitmaps(&mut self, bitmaps: HashMap<NodeId, feather_runtime::CanvasFrame>) {
        self.bitmaps = bitmaps;
    }

    /// How many different pictures were loaded (their headers read).
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// How many inline `<svg>` root elements were parsed from the document.
    pub fn inline_svg_count(&self) -> usize {
        self.inline_svgs.len()
    }

    /// How many loaded pictures (including inline `<svg>`s) have been decoded
    /// or rasterized into pixels.
    pub fn decoded_count(&self) -> usize {
        let external = self
            .entries
            .iter()
            .filter(|entry| entry.decoded.borrow().is_some() || entry.full.get().is_some())
            .count();
        let inline = self
            .inline_svgs
            .values()
            .filter(|entry| entry.decoded.borrow().is_some())
            .count();
        external + inline
    }

    /// The pixel size of the decoded bitmap currently held for `address`, or
    /// `None` if it has not been decoded.
    pub fn decoded_dimensions(&self, address: &str) -> Option<(u32, u32)> {
        let index = *self.by_address.get(address.trim())?;
        let entry = self.entries.get(index as usize)?;
        if let Some(image) = entry.decoded.borrow().as_ref() {
            return Some((image.width(), image.height()));
        }
        entry
            .full
            .get()
            .map(|image| (image.width(), image.height()))
    }

    /// Total RGBA bytes of all decoded bitmaps currently held.
    pub fn decoded_pixel_bytes(&self) -> usize {
        let bytes = |img: &Image| img.width() as usize * img.height() as usize * 4;
        let external: usize = self
            .entries
            .iter()
            .map(|entry| {
                let scaled = entry.decoded.borrow();
                let full = entry.full.get();
                match (scaled.as_ref(), full) {
                    (Some(s), Some(f)) => {
                        if s.width() == f.width() && s.height() == f.height() {
                            bytes(s)
                        } else {
                            bytes(s) + bytes(f)
                        }
                    }
                    (Some(s), None) => bytes(s),
                    (None, Some(f)) => bytes(f),
                    (None, None) => 0,
                }
            })
            .sum();
        let inline: usize = self
            .inline_svgs
            .values()
            .filter_map(|entry| entry.decoded.borrow().as_ref().map(bytes))
            .sum();
        external + inline
    }

    /// Finds the pictures a page asks for, in its elements and in its
    /// computed styles, fetches each once, and probes its header dimensions.
    ///
    /// The files are fetched several at a time; headers are probed here, one
    /// by one, without decoding pixels. Must be called on the thread that
    /// draws: probing and later decoding belong to the drawing layer of their
    /// thread.
    pub fn load(client: &Client, document: &Document, styles: &Styles, base: &Url) -> PageImages {
        let mut cache = HashMap::new();
        let mut transport = client;
        let security = PageSecurity::default();
        Self::load_with_fetcher(
            &mut transport,
            document,
            styles,
            base,
            base,
            &security,
            &SvgHost::default(),
            &mut cache,
            HashMap::new(),
        )
    }

    /// Like [`load`](Self::load), reusing already-fetched and probed bytes from
    /// `cache` (keyed by canonical URL without fragment) and offering
    /// `previous_decoded` bitmaps to avoid redundant decodes on resize.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn load_with_fetcher(
        fetcher: &mut dyn ResourceFetcher,
        document: &Document,
        styles: &Styles,
        page_url: &Url,
        base: &Url,
        security: &PageSecurity,
        host: &SvgHost<'_>,
        cache: &mut HashMap<String, ProbedFile>,
        previous_decoded: HashMap<(String, u32, u32), Image>,
    ) -> PageImages {
        let mut loaded = PageImages {
            previous_decoded,
            svg_fonts: host.fonts.clone(),
            svg_scale: if host.scale.is_finite() && host.scale > 0.0 {
                host.scale
            } else {
                1.0
            },
            ..PageImages::default()
        };
        // Inline `<svg>`s first: the pictures their `<image>` elements name
        // are fetched with the page's.
        let svg_images = loaded.parse_inline_svgs(document, styles, host);
        let mut found = addresses(document, styles);
        found.extend(svg_images.into_iter().map(|address| (address, None)));
        // The addresses as written, each with the file it means: one file
        // may be named in several ways.
        let mut wanted: Vec<(String, usize)> = Vec::new();
        let mut files: Vec<(String, Url, Option<String>)> = Vec::new();
        let mut by_url: HashMap<String, usize> = HashMap::new();
        let mut seen: HashSet<String> = HashSet::new();
        for (address, element_referrer_policy) in found {
            if !seen.insert(address.clone()) {
                continue;
            }
            let Ok(raw_url) = base.join(&address) else {
                loaded.fail(&address, "not a valid address".into());
                continue;
            };
            // Enforce the file-origin boundary before consulting any shared cache.
            if raw_url.scheme() == "file" && base.scheme() != "file" {
                loaded.fail(
                    &address,
                    "only a page that is a file may read files of this machine".into(),
                );
                continue;
            }
            // Enforce upgrade-insecure-requests, Mixed Content Level 2, and CSP `img-src`.
            let check = evaluate_subresource_url(
                security,
                page_url,
                &raw_url,
                ResourceKind::Image,
                MixedContentKind::Image,
                None,
                None,
            );
            loaded.csp_violations.extend(check.violations);
            if !check.allowed {
                loaded.fail(
                    &address,
                    check
                        .block_reason
                        .unwrap_or("blocked by Content-Security-Policy")
                        .into(),
                );
                continue;
            }
            let url = check.url;
            let referer = compute_subresource_referrer(
                security.referrer_policy,
                element_referrer_policy,
                page_url,
                &url,
            );
            let key = url.href_without_fragment().to_string();
            let file = match by_url.get(&key) {
                Some(&file) => file,
                None if files.len() >= MAX_IMAGES => {
                    loaded.fail(&address, "too many pictures".into());
                    continue;
                }
                None => {
                    files.push((key.clone(), url, referer));
                    let index = files.len() - 1;
                    by_url.insert(key, index);
                    index
                }
            };
            wanted.push((address, file));
        }

        let to_fetch: Vec<(usize, &Url, Option<&str>)> = files
            .iter()
            .enumerate()
            .filter(|(_, (key, _, _))| !cache.contains_key(key))
            .map(|(index, (_, url, referer))| (index, url, referer.as_deref()))
            .collect();

        if !to_fetch.is_empty() {
            if cache.len() + to_fetch.len() > MAX_CACHED_IMAGES {
                cache.retain(|key, _| by_url.contains_key(key));
            }
            let requests: Vec<(&Url, &Url, Option<&str>)> = to_fetch
                .iter()
                .map(|(_, url, referer)| (base, *url, *referer))
                .collect();
            let responses = fetcher.fetch_subresources(&requests);
            for ((index, _, _), response) in to_fetch.into_iter().zip(responses) {
                let probed = probe_response(response);
                cache.insert(files[index].0.clone(), probed);
            }
        }

        let mut pictures: Vec<Option<u32>> = vec![None; files.len()];
        let mut handled: Vec<bool> = vec![false; files.len()];
        for (address, file) in wanted {
            if !handled[file] {
                handled[file] = true;
                let key = &files[file].0;
                match cache.get(key) {
                    Some(ProbedFile::Ok {
                        bytes,
                        width,
                        height,
                        svg,
                    }) => {
                        loaded.file_bytes += bytes.len();
                        let index = loaded.entries.len() as u32;
                        loaded.entries.push(ImageEntry {
                            key: key.clone(),
                            bytes: Arc::clone(bytes),
                            width: *width,
                            height: *height,
                            svg: svg.clone(),
                            full: OnceCell::new(),
                            decoded: RefCell::new(None),
                        });
                        pictures[file] = Some(index);
                    }
                    Some(ProbedFile::Err(reason)) => {
                        loaded.fail(&address, reason.clone());
                    }
                    None => {
                        loaded.fail(&address, "not fetched".into());
                    }
                }
            }
            if let Some(index) = pictures[file] {
                loaded.by_address.insert(address, index);
            }
        }

        loaded
    }

    /// Parses the top-level inline `<svg>` elements of `document`, each
    /// with the page's style rules that reach it and the inherited
    /// properties of the element around it, and returns the addresses
    /// their `<image>` elements name (not `data:` URLs), to be fetched
    /// like the page's other pictures.
    fn parse_inline_svgs(
        &mut self,
        document: &Document,
        styles: &Styles,
        host: &SvgHost<'_>,
    ) -> Vec<String> {
        let mut hrefs: Vec<String> = Vec::new();
        let mut rules: Option<Vec<HostRule>> = None;
        let mut budget = MAX_HOST_MATCHES;
        for node in elements(document) {
            if self.inline_svgs.len() >= MAX_IMAGES {
                break;
            }
            if !is_inline_svg_root(document, node) {
                continue;
            }
            let Some(markup) = serialize_inline_svg(document, node) else {
                continue;
            };
            let rules = rules.get_or_insert_with(|| host_rules(document, host));
            let inherited = inherited_rule(document, styles, node);
            let page_css = rules_for_svg(document, node, rules, &mut budget);
            let box_rule = box_rule(document, styles, node);
            let mut hasher = DefaultHasher::new();
            markup.hash(&mut hasher);
            inherited.hash(&mut hasher);
            page_css.hash(&mut hasher);
            box_rule.hash(&mut hasher);
            self.svg_scale.to_bits().hash(&mut hasher);
            let sheets = [inherited.as_str(), page_css.as_str(), box_rule.as_str()];
            if let Ok(doc) = SvgDocument::parse_with_stylesheets(markup.as_bytes(), &sheets) {
                let (width, height) = doc.intrinsic_size();
                if width > 0 && height > 0 {
                    for href in doc.image_hrefs() {
                        if !hrefs.iter().any(|seen| seen == href) {
                            hrefs.push(href.to_string());
                        }
                    }
                    self.inline_svgs.insert(
                        node,
                        InlineSvgEntry {
                            key: format!("inline-svg:{}:{:016x}", node.get(), hasher.finish()),
                            doc: Arc::new(doc),
                            width,
                            height,
                            decoded: RefCell::new(None),
                        },
                    );
                }
            }
        }
        hrefs
    }

    /// The loaded picture `address` names, as written in the page.
    fn entry(&self, address: &str) -> Option<&ImageEntry> {
        let index = *self.by_address.get(address.trim())?;
        self.entries.get(index as usize)
    }

    /// Draws an inline `<svg>` with the page's fonts and pictures, at
    /// `width` by `height` device pixels (its layout box), telling the SVG
    /// engine the box's CSS size: without a `viewBox` its user units are
    /// CSS pixels and the box is its viewport, and its `transform`
    /// attribute applies to the box.
    fn render_inline_svg(&self, doc: &SvgDocument, width: u32, height: u32) -> Option<Image> {
        let (w, h) = clamp_svg_target(width, height);
        let source = PagePictures { images: self };
        let scale = f64::from(self.svg_scale.max(f32::MIN_POSITIVE));
        let options = feather_svg::RenderOptions {
            fonts: self.svg_fonts.as_deref(),
            images: Some(&source),
            viewport: Some((
                f64::from(width.max(1)) / scale,
                f64::from(height.max(1)) / scale,
            )),
        };
        let rgba = doc.render_rgba_with(w, h, &options).ok()?;
        Image::from_rgba(w, h, &rgba).ok()
    }

    /// Exports only the decoded bitmaps used by this render (so a subsequent
    /// resize can reuse unchanged sizes) and drops any unused bitmaps carried
    /// over from an earlier render.
    pub(crate) fn finish_render(&mut self) -> HashMap<(String, u32, u32), Image> {
        self.previous_decoded.clear();
        self.previous_decoded.shrink_to_fit();
        let mut next = HashMap::new();
        for entry in &self.entries {
            if let Some(image) = entry.decoded.borrow().as_ref() {
                next.insert(
                    (entry.key.clone(), image.width(), image.height()),
                    image.clone(),
                );
            }
        }
        for entry in self.inline_svgs.values() {
            if let Some(image) = entry.decoded.borrow().as_ref() {
                next.insert(
                    (entry.key.clone(), image.width(), image.height()),
                    image.clone(),
                );
            }
        }
        next
    }

    fn fail(&mut self, address: &str, reason: String) {
        // A `data:` address can be very long; the start says enough.
        let shown: String = address.chars().take(120).collect();
        self.failed.push((shown, reason));
    }
}

fn is_inline_svg_root(document: &Document, node: NodeId) -> bool {
    if document.known_namespace(node) != Some(Namespace::Svg) {
        return false;
    }
    if document
        .element_name(node)
        .is_none_or(|name| document.atom_str(name.local) != "svg")
    {
        return false;
    }
    document
        .parent(node)
        .is_none_or(|parent| document.known_namespace(parent) != Some(Namespace::Svg))
}

/// Serializes an inline `<svg>` element via [`Document::outer_html`], ensuring
/// `xmlns="http://www.w3.org/2000/svg"` (and `xmlns:xlink` if needed) is
/// declared so `feather-svg` parses HTML-embedded SVGs cleanly.
fn serialize_inline_svg(document: &Document, node: NodeId) -> Option<String> {
    let mut markup = document.outer_html(node);
    if markup.len() > MAX_IMAGE_BYTES || !markup.starts_with("<svg") {
        return None;
    }
    let after_tag = markup.as_bytes().get(4).copied();
    if !matches!(after_tag, Some(b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/')) {
        return None;
    }
    let has_xmlns = document.attributes(node).iter().any(|attr| {
        (attr.ns == AttrNamespace::Xmlns && attr.name == atom::XMLNS)
            || (attr.ns == AttrNamespace::None && document.atom_str(attr.name) == "xmlns")
    });
    let needs_xlink = markup.contains("xlink:")
        && !document.attributes(node).iter().any(|attr| {
            (attr.ns == AttrNamespace::Xmlns && document.atom_str(attr.name) == "xlink")
                || (attr.ns == AttrNamespace::None && document.atom_str(attr.name) == "xmlns:xlink")
        });
    if !has_xmlns || needs_xlink {
        let mut inject = String::new();
        if !has_xmlns {
            inject.push_str(" xmlns=\"http://www.w3.org/2000/svg\"");
        }
        if needs_xlink {
            inject.push_str(" xmlns:xlink=\"http://www.w3.org/1999/xlink\"");
        }
        if markup.len().saturating_add(inject.len()) > MAX_IMAGE_BYTES {
            return None;
        }
        markup.insert_str(4, &inject);
    }
    Some(markup)
}

fn url_has_svg_extension(url: &str) -> bool {
    let without_frag = url.split('#').next().unwrap_or(url);
    let path = without_frag.split('?').next().unwrap_or(without_frag);
    path.len() >= 4 && path[path.len() - 4..].eq_ignore_ascii_case(".svg")
}

/// Fast, bounded check for whether raw bytes start with an `<svg` document
/// (after optional UTF-8 BOM, XML declaration, comments, or DOCTYPE).
fn looks_like_svg(bytes: &[u8]) -> bool {
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
        return feather_svg::probe(bytes).is_ok();
    }
    let mut rest = &bytes[..bytes.len().min(4096)];
    for _ in 0..16 {
        let ws = rest
            .iter()
            .position(|b| !b.is_ascii_whitespace())
            .unwrap_or(rest.len());
        rest = &rest[ws..];
        if rest.starts_with(b"<?") {
            let Some(end) = rest.windows(2).position(|w| w == b"?>") else {
                return false;
            };
            rest = &rest[end + 2..];
        } else if rest.starts_with(b"<!--") {
            let Some(end) = rest.windows(3).position(|w| w == b"-->") else {
                return false;
            };
            rest = &rest[end + 3..];
        } else if rest.len() >= 9 && rest[..9].eq_ignore_ascii_case(b"<!doctype") {
            let Some(end) = rest.iter().position(|&b| b == b'>') else {
                return false;
            };
            rest = &rest[end + 1..];
        } else {
            break;
        }
    }
    if rest.len() < 4 || !rest[..4].eq_ignore_ascii_case(b"<svg") {
        return false;
    }
    matches!(
        rest.get(4),
        Some(b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/')
    )
}

fn clamp_svg_target(width: u32, height: u32) -> (u32, u32) {
    let mut w = width.max(1);
    let mut h = height.max(1);
    let max_pixels = feather_svg::MAX_RENDER_PIXELS as u64;
    let pixels = u64::from(w) * u64::from(h);
    if pixels > max_pixels {
        let scale = (max_pixels as f64 / pixels as f64).sqrt();
        w = ((f64::from(w) * scale).floor() as u32).max(1);
        h = ((f64::from(h) * scale).floor() as u32).max(1);
        while u64::from(w) * u64::from(h) > max_pixels {
            if w >= h && w > 1 {
                w -= 1;
            } else if h > 1 {
                h -= 1;
            } else {
                break;
            }
        }
    }
    (w, h)
}

fn render_svg_image(doc: &SvgDocument, width: u32, height: u32) -> Option<Image> {
    let (w, h) = clamp_svg_target(width, height);
    let rgba = doc.render_rgba(w, h).ok()?;
    Image::from_rgba(w, h, &rgba).ok()
}

/// Validates a fetched file and reads its intrinsic pixel size from its header
/// without decoding any pixels.
fn probe_response(response: Result<Resource, String>) -> ProbedFile {
    let response = match response {
        Ok(response) => response,
        Err(reason) => return ProbedFile::Err(reason),
    };
    if response.body.len() > MAX_IMAGE_BYTES {
        return ProbedFile::Err("the file is too large".into());
    }
    // Say what it is when it plainly is not a picture to decode.
    if matches!(
        response.media_type.as_deref(),
        Some("text/html" | "application/xhtml+xml" | "text/plain" | "text/css")
    ) {
        return ProbedFile::Err("a document, not a picture".into());
    }
    let explicit_svg = response.media_type.as_deref() == Some("image/svg+xml")
        || url_has_svg_extension(&response.url);
    if explicit_svg || looks_like_svg(&response.body) {
        match SvgDocument::parse(&response.body) {
            Ok(doc) => {
                let (width, height) = doc.intrinsic_size();
                if width > 0 && height > 0 {
                    return ProbedFile::Ok {
                        bytes: response.body.into(),
                        width,
                        height,
                        svg: Some(Arc::new(doc)),
                    };
                }
                return ProbedFile::Err(
                    "not a picture the engine can read: empty dimensions".into(),
                );
            }
            Err(error) => {
                if explicit_svg {
                    return ProbedFile::Err(format!("not a picture the engine can read: {error}"));
                }
            }
        }
    }
    match Image::probe(&response.body) {
        Ok((width, height)) if width > 0 && height > 0 => ProbedFile::Ok {
            bytes: response.body.into(),
            width,
            height,
            svg: None,
        },
        Ok(_) => ProbedFile::Err("not a picture the engine can read: empty dimensions".into()),
        Err(error) => ProbedFile::Err(format!("not a picture the engine can read: {error}")),
    }
}

impl feather_layout::Images for PageImages {
    fn image(&self, address: &str) -> Option<&Image> {
        let index = *self.by_address.get(address.trim())?;
        let entry = self.entries.get(index as usize)?;
        if let Some(full) = entry.full.get() {
            return Some(full);
        }
        // Reuse the on-demand bitmap if it is already at native size.
        let existing_full = entry
            .decoded
            .borrow()
            .as_ref()
            .filter(|img| img.width() == entry.width && img.height() == entry.height)
            .cloned();
        let image = match existing_full {
            Some(image) => image,
            None => match &entry.svg {
                Some(doc) => render_svg_image(doc, entry.width, entry.height)?,
                None => Image::decode(&entry.bytes).ok()?,
            },
        };
        let _ = entry.full.set(image);
        entry.full.get()
    }

    fn image_size(&self, address: &str) -> Option<(u32, u32)> {
        let index = *self.by_address.get(address.trim())?;
        let entry = self.entries.get(index as usize)?;
        Some((entry.width, entry.height))
    }

    fn is_vector(&self, address: &str) -> bool {
        self.by_address
            .get(address.trim())
            .and_then(|&index| self.entries.get(index as usize))
            .is_some_and(|entry| entry.svg.is_some())
    }

    fn image_scaled(&self, address: &str, width: u32, height: u32) -> Option<Image> {
        let index = *self.by_address.get(address.trim())?;
        let entry = self.entries.get(index as usize)?;

        if let Some(svg) = &entry.svg {
            let (target_w, target_h) = clamp_svg_target(width, height);
            if let Some(cached) = entry.decoded.borrow().as_ref()
                && cached.width() == target_w
                && cached.height() == target_h
            {
                return Some(cached.clone());
            }
            if let Some(prev) = self
                .previous_decoded
                .get(&(entry.key.clone(), target_w, target_h))
            {
                let mut slot = entry.decoded.borrow_mut();
                if slot.as_ref().is_none_or(|c| {
                    u64::from(target_w) * u64::from(target_h)
                        >= u64::from(c.width()) * u64::from(c.height())
                }) {
                    *slot = Some(prev.clone());
                }
                return Some(prev.clone());
            }
            let image = render_svg_image(svg, target_w, target_h)?;
            let mut slot = entry.decoded.borrow_mut();
            if slot.as_ref().is_none_or(|c| {
                u64::from(target_w) * u64::from(target_h)
                    >= u64::from(c.width()) * u64::from(c.height())
            }) {
                *slot = Some(image.clone());
            }
            return Some(image);
        }

        let target_w = width.clamp(1, entry.width);
        let target_h = height.clamp(1, entry.height);

        // Reuse an image already decoded for this render if it is at least as
        // large as needed.
        if let Some(cached) = entry.decoded.borrow().as_ref()
            && cached.width() >= target_w
            && cached.height() >= target_h
        {
            return Some(cached.clone());
        }
        if let Some(full) = entry.full.get() {
            return Some(full.clone());
        }

        // If a smaller copy was decoded earlier in this render for another
        // address aliasing the same file, cover both without upscaling either.
        let (decode_w, decode_h) = match entry.decoded.borrow().as_ref() {
            Some(prev) => (target_w.max(prev.width()), target_h.max(prev.height())),
            None => (target_w, target_h),
        };

        // Reuse a decoded image carried over from the previous render when the
        // exact target size matches.
        if let Some(prev) = self
            .previous_decoded
            .get(&(entry.key.clone(), decode_w, decode_h))
        {
            *entry.decoded.borrow_mut() = Some(prev.clone());
            return Some(prev.clone());
        }

        let image = Image::decode_scaled(&entry.bytes, decode_w, decode_h).ok()?;
        *entry.decoded.borrow_mut() = Some(image.clone());
        Some(image)
    }

    fn inline_svg_size(&self, node: NodeId) -> Option<(u32, u32)> {
        self.inline_svgs
            .get(&node)
            .map(|entry| (entry.width, entry.height))
    }

    fn inline_svg_scaled(&self, node: NodeId, width: u32, height: u32) -> Option<Image> {
        let entry = self.inline_svgs.get(&node)?;
        let (target_w, target_h) = clamp_svg_target(width, height);
        if let Some(cached) = entry.decoded.borrow().as_ref()
            && cached.width() == target_w
            && cached.height() == target_h
        {
            return Some(cached.clone());
        }
        if let Some(prev) = self
            .previous_decoded
            .get(&(entry.key.clone(), target_w, target_h))
        {
            *entry.decoded.borrow_mut() = Some(prev.clone());
            return Some(prev.clone());
        }
        let image = self.render_inline_svg(&entry.doc, width, height)?;
        *entry.decoded.borrow_mut() = Some(image.clone());
        Some(image)
    }

    fn canvas_bitmap(&self, node: NodeId, _width: u32, _height: u32) -> Option<Image> {
        // What script drew (or the video's frame), made a picture only when
        // the element is painted.
        let frame = self.bitmaps.get(&node)?;
        Image::from_rgba(frame.width, frame.height, &frame.rgba).ok()
    }

    fn video_size(&self, node: NodeId) -> Option<(u32, u32)> {
        self.bitmaps.get(&node).map(|frame| (frame.width, frame.height))
    }
}

/// The pictures an inline `<svg>`'s `<image>` elements name: those the page
/// fetched for it (through the page's fetcher, with its Content Security
/// Policy `img-src` and mixed-content checks), by the address as written.
/// A picture that was refused or failed is not there, and is not drawn.
struct PagePictures<'a> {
    images: &'a PageImages,
}

impl ImageSource for PagePictures<'_> {
    fn image(&self, href: &str) -> Option<ExternalImage> {
        let entry = self.images.entry(href)?;
        if let Some(svg) = &entry.svg {
            // A picture: styled by its own sheets only, and it loads nothing
            // by URL (its addresses are not the page's, so this source has
            // none of them).
            return Some(ExternalImage::Svg(Arc::clone(svg)));
        }
        // Decoded only for this drawing, at most as large as the SVG
        // engine takes; the pixels go when the drawing is done.
        let (mut w, mut h) = (entry.width.max(1), entry.height.max(1));
        let pixels = u64::from(w) * u64::from(h);
        if pixels > MAX_SVG_IMAGE_PIXELS {
            let scale = (MAX_SVG_IMAGE_PIXELS as f64 / pixels as f64).sqrt();
            w = ((f64::from(w) * scale).floor() as u32).max(1);
            h = ((f64::from(h) * scale).floor() as u32).max(1);
        }
        let native = (w, h) == (entry.width, entry.height);
        let held = entry
            .decoded
            .borrow()
            .as_ref()
            .filter(|image| native && (image.width(), image.height()) == (w, h))
            .cloned()
            .or_else(|| entry.full.get().filter(|_| native).cloned());
        let image = match held {
            Some(image) => image,
            None => Image::decode_scaled(&entry.bytes, w, h).ok()?,
        };
        let rgba = image.to_rgba().ok()?;
        Some(ExternalImage::Rgba {
            width: image.width(),
            height: image.height(),
            rgba,
        })
    }
}

/// One style rule of the page, for inline `<svg>`s: its selectors, each
/// compiled against the page, and its declarations.
struct HostRule {
    pieces: Vec<(String, Option<Selector>)>,
    block: String,
}

/// The page's style rules that apply in this window, in cascade order, with
/// the blocks of `@media`, `@supports`, `@layer` and the like that hold
/// opened up. A sheet reached through `<link media>` or `@import ... media`
/// is left out unless all its conditions hold.
fn host_rules(document: &Document, host: &SvgHost<'_>) -> Vec<HostRule> {
    let mut rules = Vec::new();
    let mut bytes = 0usize;
    for sheet in host.sheets {
        if sheet.style_ref(&host.viewport).is_none() {
            continue;
        }
        if let Some(media) = &sheet.media
            && !feather_style::media_matches(media, &host.viewport)
        {
            continue;
        }
        collect_rules(
            document,
            &sheet.sheet,
            &host.viewport,
            0,
            &mut rules,
            &mut bytes,
        );
    }
    rules
}

fn collect_rules(
    document: &Document,
    sheet: &Stylesheet,
    viewport: &Viewport,
    depth: usize,
    out: &mut Vec<HostRule>,
    bytes: &mut usize,
) {
    let arena = &sheet.arena;
    for item in &sheet.rules {
        if out.len() >= MAX_HOST_RULES || *bytes >= MAX_HOST_CSS_BYTES {
            return;
        }
        let RuleItem::Rule(rule) = item else {
            continue;
        };
        match rule {
            Rule::Qualified(rule) => {
                let prelude = serialize_component_values(arena.values(rule.prelude), arena);
                let block = serialize_component_values(arena.values(rule.block), arena);
                if block.trim().is_empty() {
                    continue;
                }
                *bytes = bytes.saturating_add(prelude.len() + block.len());
                let pieces = split_selector_list(&prelude)
                    .into_iter()
                    .map(|piece| {
                        let selector = Selector::parse(document, piece).ok();
                        (piece.to_string(), selector)
                    })
                    .collect();
                out.push(HostRule { pieces, block });
            }
            Rule::At(at) => {
                if depth >= MAX_HOST_BLOCK_DEPTH {
                    continue;
                }
                let Some(block) = at.block else {
                    continue;
                };
                let name = arena.str(at.name).to_ascii_lowercase();
                let prelude = serialize_component_values(arena.values(at.prelude), arena);
                let holds = match name.as_str() {
                    "media" => feather_style::media_matches(prelude.trim(), viewport),
                    "supports" => feather_style::supports(prelude.trim()),
                    "layer" | "scope" | "container" => true,
                    _ => false,
                };
                if holds {
                    let body = serialize_component_values(arena.values(block), arena);
                    let nested = parse_stylesheet(&body);
                    collect_rules(document, &nested, viewport, depth + 1, out, bytes);
                }
            }
        }
    }
}

/// The page's rules that reach the inline `<svg>` at `root`, as CSS text
/// for the SVG engine, which matches selectors within the `<svg>` alone.
///
/// Each selector is matched against the page first: one that matches
/// nothing in this `<svg>` (`:root`, `body > p`) is left out, so it cannot
/// match wrongly in there. One that does but leans on elements outside
/// (`body rect`, `.wrapper circle`) is handed over as `:is(S, P)`, where
/// `S` is the shortest tail of `P` that matches the same elements of the
/// `<svg>`: it matches without the outside, and keeps `P`'s specificity.
fn rules_for_svg(
    document: &Document,
    root: NodeId,
    rules: &[HostRule],
    budget: &mut usize,
) -> String {
    let subtree: Vec<NodeId> = std::iter::once(root)
        .chain(descendants(document, root))
        .filter(|&node| document.kind(node) == feather_dom::NodeKind::Element)
        .collect();
    let matched = |selector: &Selector, budget: &mut usize| -> Option<Vec<bool>> {
        if *budget < subtree.len() {
            return None;
        }
        *budget -= subtree.len();
        Some(
            subtree
                .iter()
                .map(|&node| selector.matches(document, node))
                .collect(),
        )
    };
    let mut css = String::new();
    for rule in rules {
        let mut kept: Vec<String> = Vec::new();
        for (piece, selector) in &rule.pieces {
            let Some(selector) = selector else {
                continue;
            };
            let Some(hits) = matched(selector, budget) else {
                // Out of budget: as written.
                kept.push(piece.clone());
                continue;
            };
            if !hits.iter().any(|&hit| hit) {
                continue;
            }
            let mut chosen: Option<&str> = None;
            for tail in selector_tails(piece) {
                let Ok(tail_selector) = Selector::parse(document, tail) else {
                    continue;
                };
                match matched(&tail_selector, budget) {
                    Some(tail_hits) if tail_hits == hits => {
                        chosen = Some(tail);
                        break;
                    }
                    Some(_) => {}
                    None => break,
                }
            }
            match chosen {
                Some(tail) => kept.push(format!(":is({tail}, {piece})")),
                None => kept.push(piece.clone()),
            }
        }
        if kept.is_empty() {
            continue;
        }
        css.push_str(&kept.join(", "));
        css.push('{');
        css.push_str(&rule.block);
        css.push_str("}\n");
    }
    css
}

/// The tails of a complex selector, shortest first, the whole selector left
/// out: for `body > div rect` they are `rect` and `div rect`.
fn selector_tails(piece: &str) -> Vec<&str> {
    let mut starts: Vec<usize> = Vec::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut in_combinator = false;
    for (i, c) in piece.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if let Some(q) = quote {
            if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        let combinator = c.is_whitespace() || matches!(c, '>' | '+' | '~');
        if depth == 0 && combinator {
            in_combinator = true;
            continue;
        }
        if depth == 0 && in_combinator {
            starts.push(i);
            in_combinator = false;
        }
        match c {
            '\\' => escaped = true,
            '"' | '\'' => quote = Some(c),
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            _ => {}
        }
    }
    starts.iter().rev().map(|&start| &piece[start..]).collect()
}

/// Splits a selector list at its top-level commas.
fn split_selector_list(list: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut start = 0usize;
    let mut escaped = false;
    for (i, c) in list.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if c == '\\' {
            escaped = true;
            continue;
        }
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            ',' if depth == 0 => {
                let piece = list[start..i].trim();
                if !piece.is_empty() {
                    out.push(piece);
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    let piece = list[start..].trim();
    if !piece.is_empty() {
        out.push(piece);
    }
    out
}

/// What layout already does for the box of the inline `<svg>` at `node`,
/// taken back from the SVG engine so it is not done twice: layout applies
/// the CSS `transform` and `opacity` of the root (from the page's rules or
/// its `style` attribute) to the box, so the SVG engine gets only the
/// `transform` and `opacity` attributes, which layout does not read, and
/// only where CSS does not override them. The `:not(#a#b#c#d#e)` (never
/// false) makes it outweigh the page's `!important` rules.
fn box_rule(document: &Document, styles: &Styles, node: NodeId) -> String {
    let attribute = |name: &str| {
        document
            .attributes(node)
            .iter()
            .find(|attr| attr.ns == AttrNamespace::None && document.atom_str(attr.name) == name)
            .map(|attr| {
                document
                    .attr_value(attr)
                    .chars()
                    .filter(|c| !matches!(c, '{' | '}' | ';' | '!' | '<' | '\\'))
                    .collect::<String>()
            })
            .filter(|value| !value.trim().is_empty())
    };
    let style = styles.get(node);
    let transform = match style.transform().is_none() {
        true => attribute("transform").unwrap_or_else(|| "none".into()),
        false => "none".into(),
    };
    let opacity = match style.paint.opacity >= 1.0 {
        true => attribute("opacity").unwrap_or_else(|| "1".into()),
        false => "1".into(),
    };
    format!(
        ":root:not(#a#b#c#d#e){{transform:{transform} !important;opacity:{opacity} !important}}"
    )
}

/// What the inline `<svg>` at `node` inherits from the element around it
/// (`color`, the font, `visibility`), as a rule for its root that every
/// other rule and attribute overrides: `:where(:root)` has no specificity
/// and comes first, and a property the root sets as an attribute is left
/// out (a sheet rule would beat a presentation attribute).
fn inherited_rule(document: &Document, styles: &Styles, node: NodeId) -> String {
    let Some(parent) = document
        .parent(node)
        .filter(|&parent| document.kind(parent) == feather_dom::NodeKind::Element)
    else {
        return String::new();
    };
    let style = styles.get(parent);
    let has_attribute = |name: &str| {
        document
            .attributes(node)
            .iter()
            .any(|attr| attr.ns == AttrNamespace::None && document.atom_str(attr.name) == name)
    };
    let mut out = String::from(":where(:root){");
    if !has_attribute("color") {
        let c = style.text.color;
        out.push_str(&format!(
            "color:rgba({},{},{},{});",
            c.r,
            c.g,
            c.b,
            f32::from(c.a) / 255.0
        ));
    }
    if !has_attribute("font-family") {
        let families: Vec<String> = style
            .font
            .family
            .iter()
            .map(|family| match family {
                FontFamily::Named(name) => format!("\"{}\"", name.replace(['\\', '"'], "")),
                FontFamily::Generic(generic) => generic.as_css().to_string(),
            })
            .collect();
        if !families.is_empty() {
            out.push_str("font-family:");
            out.push_str(&families.join(","));
            out.push(';');
        }
    }
    let size = style.font.size;
    if !has_attribute("font-size") && size.is_finite() && size >= 0.0 {
        out.push_str(&format!("font-size:{size}px;"));
    }
    if !has_attribute("font-weight") {
        out.push_str(&format!("font-weight:{};", style.font.weight));
    }
    if !has_attribute("font-style") && style.font.style != FontStyle::Normal {
        out.push_str(&format!("font-style:{};", style.font.style.as_css()));
    }
    if !has_attribute("visibility") && style.text.visibility != Visibility::Visible {
        out.push_str(&format!("visibility:{};", style.text.visibility.as_css()));
    }
    out.push('}');
    out
}

/// Every address at which the page expects a picture, as written, in the
/// order found: elements first, then styles. May repeat.
fn addresses(document: &Document, styles: &Styles) -> Vec<(String, Option<ReferrerPolicy>)> {
    let mut found = Vec::new();
    for node in elements(document) {
        let (attribute, supports_ref_policy) = if document.is_html_element(node, atom::IMG) {
            (atom::SRC, true)
        } else if document.is_html_element(node, atom::EMBED) {
            (atom::SRC, false)
        } else if document.is_html_element(node, atom::VIDEO) {
            (atom::POSTER, false)
        } else if document.is_html_element(node, atom::INPUT) {
            let is_image = document
                .attribute(node, atom::TYPE)
                .is_some_and(|kind| kind.eq_ignore_ascii_case("image"));
            if !is_image {
                continue;
            }
            (atom::SRC, false)
        } else if document.is_html_element(node, atom::OBJECT) {
            (atom::DATA, false)
        } else {
            continue;
        };
        if let Some(address) = document.attribute(node, attribute) {
            let address = address.trim();
            if !address.is_empty() {
                let ref_policy = if supports_ref_policy {
                    document
                        .attribute(node, atom::REFERRERPOLICY)
                        .and_then(ReferrerPolicy::parse_token)
                } else {
                    None
                };
                found.push((address.to_string(), ref_policy));
            }
        }
    }
    for style in styles.unique() {
        if let BackgroundImage::Url(address) = &style.paint.background_image {
            found.push((address.to_string(), None));
        }
        if let ListStyleImage::Url(address) = &style.text.list_style_image {
            found.push((address.to_string(), None));
        }
        if let Content::Items(items) = &style.paint.content {
            for item in items.iter() {
                if let ContentItem::Image(address) = item {
                    found.push((address.to_string(), None));
                }
            }
        }
    }
    found.retain(|(address, _)| !address.is_empty());
    found
}

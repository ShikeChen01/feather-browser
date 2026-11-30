//! The pictures of a page: which ones it asks for, fetching them, probing
//! their header sizes, and decoding pixels on demand at the size layout draws
//! them.

use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use feather_dom::{AttrNamespace, Document, Namespace, NodeId, atom};
use feather_gfx::Image;
use feather_net::Client;
use feather_security::{CspViolation, MixedContentKind, ReferrerPolicy, ResourceKind};
use feather_style::{BackgroundImage, Content, ContentItem, ListStyleImage, Styles};
use feather_svg::SvgDocument;
use feather_url::Url;

use crate::resource::ResourceFetcher;
use crate::security::{PageSecurity, compute_subresource_referrer, evaluate_subresource_url};
use crate::{Resource, elements};

/// Pictures beyond this many are not fetched.
pub const MAX_IMAGES: usize = 256;

/// A picture larger than this, as a file, is not fetched to the end.
pub const MAX_IMAGE_BYTES: usize = 32 * 1024 * 1024;

/// Maximum number of URLs retained in a [`RenderCache`](crate::RenderCache)'s
/// probed-file map across resizes.
const MAX_CACHED_IMAGES: usize = MAX_IMAGES * 4;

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
    /// Synthetic cache key for reusing rasterized bitmaps across resizes.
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
    /// Decoded bitmaps carried over from the previous render so unchanged
    /// pictures do not re-decode on resize. Cleared once layout finishes.
    previous_decoded: HashMap<(String, u32, u32), Image>,
    /// Pictures that could not be had: address and reason.
    pub failed: Vec<(String, String)>,
    /// CSP violations (enforced and report-only) observed while loading pictures.
    pub csp_violations: Vec<CspViolation>,
    /// Size of the fetched files in bytes, before decoding.
    pub file_bytes: usize,
}

impl PageImages {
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
        cache: &mut HashMap<String, ProbedFile>,
        previous_decoded: HashMap<(String, u32, u32), Image>,
    ) -> PageImages {
        let mut loaded = PageImages {
            previous_decoded,
            ..PageImages::default()
        };
        // The addresses as written, each with the file it means: one file
        // may be named in several ways.
        let mut wanted: Vec<(String, usize)> = Vec::new();
        let mut files: Vec<(String, Url, Option<String>)> = Vec::new();
        let mut by_url: HashMap<String, usize> = HashMap::new();
        let mut seen: HashSet<String> = HashSet::new();
        for (address, element_referrer_policy) in addresses(document, styles) {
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

        // Parse top-level inline `<svg>` elements directly from the DOM.
        for node in elements(document) {
            if loaded.inline_svgs.len() >= MAX_IMAGES {
                break;
            }
            if !is_inline_svg_root(document, node) {
                continue;
            }
            let Some(markup) = serialize_inline_svg(document, node) else {
                continue;
            };
            if let Ok(doc) = SvgDocument::parse_str(&markup) {
                let (width, height) = doc.intrinsic_size();
                if width > 0 && height > 0 {
                    loaded.inline_svgs.insert(
                        node,
                        InlineSvgEntry {
                            key: format!("inline-svg:{}", node.get()),
                            doc: Arc::new(doc),
                            width,
                            height,
                            decoded: RefCell::new(None),
                        },
                    );
                }
            }
        }

        loaded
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
        let image = render_svg_image(&entry.doc, target_w, target_h)?;
        *entry.decoded.borrow_mut() = Some(image.clone());
        Some(image)
    }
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

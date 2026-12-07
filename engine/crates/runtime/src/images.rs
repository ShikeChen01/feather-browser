//! Pictures for script: the pixels of an `<img>` that a canvas draws
//! (`drawImage`, `createPattern`, `createImageBitmap`), its natural size,
//! and the `load` and `error` events of parser-inserted and script-updated
//! images.
//!
//! The embedder draws the page's pictures itself; the runtime fetches and
//! probes an image header only when script needs it: when a `load`/`error`
//! listener is attached to an `<img>`, or when script reads its natural size
//! or pixels. Reading `naturalWidth`/`naturalHeight` (or firing `load`) only
//! probes the image header via `feather-gfx::Image::probe`; full RGBA pixel
//! decoding runs lazily only when a `<canvas>` draws or reads pixels from it.
//! Decoded pictures are kept per element and shared by address while some
//! element holds them; unreachable elements release them at the next GC.

use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};

use feather_canvas::ImageData;
use feather_dom::{NodeId, NodeKind, atom};
use feather_js::{Cx, JsResult};

use crate::event::TargetKey;
use crate::host::{HostState, Task};

/// The most pixels a picture decoded for script may have.
const MAX_IMAGE_PIXELS: u64 = 64 * 1024 * 1024;
/// The largest picture file fetched for script.
const MAX_IMAGE_BYTES: usize = 64 << 20;
/// Largest single encoded file retained in `Loaded::Probed` for lazy canvas decoding.
const MAX_RETAINED_FILE_BYTES: usize = 16 << 20;
/// Total cap on retained encoded file bytes across all `Loaded::Probed` entries.
const MAX_TOTAL_PROBED_BYTES: usize = 32 << 20;
/// Most connected `<img>` elements whose initial load is scheduled per document.
const MAX_SCANNED_IMAGES: usize = 256;
/// Lossily UTF-8 decoded PNG signature (`0x89` -> U+FFFD `EF BF BD`) + IHDR chunk header.
const LOSSY_PNG_IHDR_PREFIX: &[u8] = b"\xEF\xBF\xBDPNG\r\n\x1a\n\x00\x00\x00\rIHDR";

pub(crate) enum Loaded {
    /// Header dimensions known without decoding full RGBA pixels.
    /// Encoded raw bytes are optionally retained so canvas operations can decode lazily.
    Probed {
        width: u32,
        height: u32,
        bytes: Option<Rc<[u8]>>,
    },
    /// Full straight-alpha RGBA pixels decoded for canvas operations.
    Ready(Rc<ImageData>),
    /// Fetch or decode failed (natural size 0x0, fires `error`).
    Broken,
}

impl Loaded {
    fn is_available(&self) -> bool {
        matches!(self, Loaded::Probed { .. } | Loaded::Ready(_))
    }

    fn dimensions(&self) -> (u32, u32) {
        match self {
            Loaded::Probed { width, height, .. } => (*width, *height),
            Loaded::Ready(data) => (data.width(), data.height()),
            Loaded::Broken => (0, 0),
        }
    }
}

enum FetchedBytes {
    /// Exact unmodified binary bytes (from `data:`, `Fetcher`, or `ScriptLoader::fetch_bytes`).
    Raw(Vec<u8>),
    /// Lossily UTF-8 decoded text from a `ScriptLoader` implementing only `fetch`.
    LossyText(String),
}

#[derive(Default)]
pub(crate) struct ImageState {
    /// What each image element shows, for the address it was loaded from.
    by_node: HashMap<NodeId, (String, Rc<Loaded>)>,
    /// Probed or decoded pictures by address while some element holds them.
    by_url: HashMap<String, Weak<Loaded>>,
    /// Images with a load task queued.
    pending: HashMap<NodeId, String>,
    /// Image elements whose initial load has already been scheduled.
    seen: HashSet<NodeId>,
    /// Embedder-supplied natural dimensions (`Runtime::set_image_dimensions`),
    /// cleared whenever script mutates `src` / `srcset`.
    embedder_sizes: HashMap<NodeId, (u32, u32)>,
    /// Node-count watermark already scanned by `scan_new`.
    scanned: usize,
}

impl ImageState {
    /// Whether `node` has an in-flight image load task and should stay alive
    /// across GC until its `load`/`error` task runs.
    pub(crate) fn keeps_alive(&self, node: NodeId) -> bool {
        self.pending.contains_key(&node)
    }

    /// Forgets the pictures of elements that are gone (`keep` says
    /// whether one is still reachable).
    pub(crate) fn retain(&mut self, keep: &dyn Fn(NodeId) -> bool) {
        self.by_node.retain(|n, _| keep(*n));
        self.pending.retain(|n, _| keep(*n));
        self.seen.retain(|n| keep(*n));
        self.embedder_sizes.retain(|n, _| keep(*n));
        self.by_url.retain(|_, w| w.strong_count() > 0);
    }

    pub(crate) fn bytes(&self) -> usize {
        let mut counted = HashSet::new();
        self.by_node
            .values()
            .filter(|(_, l)| counted.insert(Rc::as_ptr(l) as usize))
            .map(|(_, l)| match &**l {
                Loaded::Ready(d) => d.data().len(),
                Loaded::Probed { bytes: Some(b), .. } => b.len(),
                Loaded::Probed { bytes: None, .. } | Loaded::Broken => 0,
            })
            .sum()
    }

    fn probed_bytes(&self) -> usize {
        let mut counted = HashSet::new();
        self.by_node
            .values()
            .filter(|(_, l)| counted.insert(Rc::as_ptr(l) as usize))
            .map(|(_, l)| match &**l {
                Loaded::Probed { bytes: Some(b), .. } => b.len(),
                _ => 0,
            })
            .sum()
    }
}

pub(crate) enum Pixels {
    Ready(Rc<ImageData>),
    Loading,
    Broken,
    NotAnImage,
}

fn is_html(h: &HostState, node: NodeId, name: feather_dom::Atom) -> bool {
    h.doc.element_name(node).is_some_and(|n| n.local == name)
        && h.doc.known_namespace(node) == Some(feather_dom::Namespace::Html)
}

/// Extracts the first candidate URL from a `srcset` attribute value.
fn first_srcset_candidate(srcset: &str) -> Option<&str> {
    let trimmed = srcset.trim_start_matches(|c: char| c.is_ascii_whitespace());
    if trimmed.is_empty() {
        return None;
    }
    let token = trimmed
        .split(|c: char| c.is_ascii_whitespace())
        .next()
        .unwrap_or("");
    let candidate = if token
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
    {
        token
    } else {
        token.trim_end_matches(',')
    };
    (!candidate.is_empty()).then_some(candidate)
}

/// The address an image element shows: its `src` (or first `srcset` candidate),
/// resolved against its owner document's base URL (`None`: no source or empty).
fn address(h: &HostState, node: NodeId) -> Option<String> {
    let raw = h
        .doc
        .attribute(node, atom::SRC)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| h.doc.attribute(node, atom::SRCSET).and_then(first_srcset_candidate))?;
    let base = crate::util::base_url_of(h, h.node_document(node));
    base.join(raw).ok().map(|u| u.href().to_string())
}

fn fetch_via_loader(h: &mut HostState, url: &str) -> Option<FetchedBytes> {
    let loader = h.loader.as_mut()?;
    if let Some(res) = loader.fetch_bytes(url) {
        let bytes = res.ok()?;
        return (bytes.len() <= MAX_IMAGE_BYTES).then_some(FetchedBytes::Raw(bytes));
    }
    let text = loader.fetch(url).ok()?;
    (text.len() <= MAX_IMAGE_BYTES).then_some(FetchedBytes::LossyText(text))
}

fn fetch_bytes(h: &mut HostState, node: NodeId, url: &str) -> Option<FetchedBytes> {
    if !crate::csp::allow_image_url(h, node, url) {
        return None;
    }
    if url.starts_with("data:") {
        let resp = crate::net::data_url(url)?;
        return (resp.body.len() <= MAX_IMAGE_BYTES).then_some(FetchedBytes::Raw(resp.body));
    }
    if url.starts_with("blob:") {
        return None;
    }
    let parsed = feather_url::Url::parse(url, None).ok()?;
    let page = h.document_url(h.node_document(node)).clone();
    match parsed.scheme() {
        "file" => {
            if page.scheme() != "file" {
                return None;
            }
            fetch_via_loader(h, url)
        }
        "http" | "https" => {
            if let Some(fetcher) = h.net.fetcher.clone() {
                let mut request = feather_fetch::FetchRequest::get(url);
                request.origin = Some(feather_fetch::Origin::from_url(&page));
                request.referrer = Some(page.href().to_string());
                if let Some(policy) = feather_fetch::ReferrerPolicy::parse_token(&h.referrer_policy) {
                    request.referrer_policy = policy;
                }
                request.mode = feather_fetch::RequestMode::NoCors;
                request.mixed_content = Some(feather_fetch::MixedContentKind::Image);
                let response = fetcher.fetch(&request).ok()?;
                if !(200..300).contains(&response.status) && response.status != 0 {
                    return None;
                }
                return (response.body.len() <= MAX_IMAGE_BYTES)
                    .then_some(FetchedBytes::Raw(response.body));
            }
            fetch_via_loader(h, url)
        }
        _ => None,
    }
}

fn valid_dimensions(w: u32, h: u32) -> bool {
    w > 0 && h > 0 && u64::from(w) * u64::from(h) <= MAX_IMAGE_PIXELS
}

/// Probes dimensions from a lossily UTF-8 decoded PNG or GIF header when an
/// embedder's `ScriptLoader` only implements UTF-8 `fetch` (turning non-ASCII
/// bytes like PNG's leading `0x89` into U+FFFD `EF BF BD`).
///
/// Rejects any header whose dimension bytes were non-ASCII (`>= 0x80`) so a
/// lossy replacement can never produce fabricated dimensions.
fn probe_lossy_utf8_header(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() >= LOSSY_PNG_IHDR_PREFIX.len() + 13
        && bytes.starts_with(LOSSY_PNG_IHDR_PREFIX)
    {
        let ihdr = &bytes[LOSSY_PNG_IHDR_PREFIX.len()..LOSSY_PNG_IHDR_PREFIX.len() + 13];
        if ihdr[..8].iter().all(|&b| b < 0x80)
            && matches!(ihdr[8], 1 | 2 | 4 | 8 | 16)
            && matches!(ihdr[9], 0 | 2 | 3 | 4 | 6)
            && ihdr[10] == 0
            && ihdr[11] == 0
            && ihdr[12] <= 1
        {
            let w = u32::from_be_bytes([ihdr[0], ihdr[1], ihdr[2], ihdr[3]]);
            let h = u32::from_be_bytes([ihdr[4], ihdr[5], ihdr[6], ihdr[7]]);
            if valid_dimensions(w, h) {
                return Some((w, h));
            }
        }
        return None;
    }
    if bytes.len() >= 10
        && (bytes.starts_with(b"GIF89a") || bytes.starts_with(b"GIF87a"))
        && bytes[6..10].iter().all(|&b| b < 0x80)
    {
        let w = u32::from(u16::from_le_bytes([bytes[6], bytes[7]]));
        let h = u32::from(u16::from_le_bytes([bytes[8], bytes[9]]));
        if valid_dimensions(w, h) {
            return Some((w, h));
        }
    }
    None
}

fn probe_fetched(fetched: FetchedBytes, can_retain: bool) -> Loaded {
    match fetched {
        FetchedBytes::Raw(bytes) => {
            let Ok((w, h)) = feather_gfx::Image::probe(&bytes) else {
                return Loaded::Broken;
            };
            if !valid_dimensions(w, h) {
                return Loaded::Broken;
            }
            let kept = (can_retain && bytes.len() <= MAX_RETAINED_FILE_BYTES)
                .then(|| Rc::<[u8]>::from(bytes));
            Loaded::Probed {
                width: w,
                height: h,
                bytes: kept,
            }
        }
        FetchedBytes::LossyText(text) => {
            if let Ok((w, h)) = feather_gfx::Image::probe(text.as_bytes())
                && valid_dimensions(w, h)
            {
                let kept = (!text.contains('\u{FFFD}')
                    && can_retain
                    && text.len() <= MAX_RETAINED_FILE_BYTES)
                    .then(|| Rc::<[u8]>::from(text.into_bytes()));
                return Loaded::Probed {
                    width: w,
                    height: h,
                    bytes: kept,
                };
            }
            match probe_lossy_utf8_header(text.as_bytes()) {
                Some((width, height)) => Loaded::Probed {
                    width,
                    height,
                    bytes: None,
                },
                None => Loaded::Broken,
            }
        }
    }
}

fn decode_pixels(bytes: &[u8]) -> Loaded {
    let Ok((w, h)) = feather_gfx::Image::probe(bytes) else {
        return Loaded::Broken;
    };
    if !valid_dimensions(w, h) {
        return Loaded::Broken;
    }
    let Ok(image) = feather_gfx::Image::decode(bytes) else {
        return Loaded::Broken;
    };
    match image
        .to_rgba()
        .ok()
        .and_then(|rgba| ImageData::from_rgba(image.width(), image.height(), rgba).ok())
    {
        Some(data) => Loaded::Ready(Rc::new(data)),
        None => Loaded::Broken,
    }
}

/// Fetches and header-probes what `node` shows (without decoding full RGBA pixels).
fn probe_node(h: &mut HostState, node: NodeId) -> Option<Rc<Loaded>> {
    let url = address(h, node)?;
    if let Some((u, l)) = h.images.by_node.get(&node)
        && *u == url
    {
        return Some(Rc::clone(l));
    }
    let loaded = match h.images.by_url.get(&url).and_then(Weak::upgrade) {
        Some(l) => l,
        None => {
            let can_retain = h.images.probed_bytes() < MAX_TOTAL_PROBED_BYTES;
            let state = fetch_bytes(h, node, &url)
                .map_or(Loaded::Broken, |b| probe_fetched(b, can_retain));
            let l = Rc::new(state);
            h.images.by_url.insert(url.clone(), Rc::downgrade(&l));
            l
        }
    };
    h.images.by_node.insert(node, (url, Rc::clone(&loaded)));
    Some(loaded)
}

/// Ensures full decoded RGBA pixels for `node` (used by canvas operations).
fn load_pixels(h: &mut HostState, node: NodeId) -> Option<Rc<Loaded>> {
    let url = address(h, node)?;
    let entry = probe_node(h, node)?;
    match &*entry {
        Loaded::Ready(_) | Loaded::Broken => Some(entry),
        Loaded::Probed { bytes, .. } => {
            // Another element for the same URL may already have upgraded it to `Ready`.
            if let Some(shared) = h.images.by_url.get(&url).and_then(Weak::upgrade)
                && matches!(&*shared, Loaded::Ready(_))
            {
                h.images.by_node.insert(node, (url, Rc::clone(&shared)));
                return Some(shared);
            }
            let decoded = if let Some(raw) = bytes.as_ref() {
                decode_pixels(raw)
            } else {
                match fetch_bytes(h, node, &url) {
                    Some(FetchedBytes::Raw(raw)) => decode_pixels(&raw),
                    Some(FetchedBytes::LossyText(text)) if !text.contains('\u{FFFD}') => {
                        decode_pixels(text.as_bytes())
                    }
                    _ => Loaded::Broken,
                }
            };
            let ready = Rc::new(decoded);
            h.images.by_url.insert(url.clone(), Rc::downgrade(&ready));
            for (u, slot) in h.images.by_node.values_mut() {
                if *u == url {
                    *slot = Rc::clone(&ready);
                }
            }
            h.images.by_node.insert(node, (url, Rc::clone(&ready)));
            Some(ready)
        }
    }
}

/// Supplies embedder-probed natural dimensions for `node` (`(0, 0)` clears).
pub(crate) fn set_embedder_dimensions(h: &mut HostState, node: NodeId, width: u32, height: u32) {
    if valid_dimensions(width, height) {
        h.images.embedder_sizes.insert(node, (width, height));
    } else {
        h.images.embedder_sizes.remove(&node);
    }
}

/// The pixels of an image source element, for the canvas.
pub(crate) fn pixels_of(h: &mut HostState, node: NodeId) -> Pixels {
    if is_html(h, node, atom::IMG) {
        if address(h, node).is_none() {
            return Pixels::Broken;
        }
        return match load_pixels(h, node).as_deref() {
            Some(Loaded::Ready(p)) => Pixels::Ready(Rc::clone(p)),
            Some(Loaded::Broken) | Some(Loaded::Probed { .. }) => Pixels::Broken,
            None => Pixels::Loading,
        };
    }
    if is_html(h, node, atom::VIDEO) {
        return match crate::media::video_pixels(h, node) {
            Some(p) => Pixels::Ready(p),
            None => Pixels::Loading,
        };
    }
    let svg_image = h
        .doc
        .element_name(node)
        .is_some_and(|n| h.doc.atom_str(n.local) == "image")
        && h.doc.known_namespace(node) == Some(feather_dom::Namespace::Svg);
    if svg_image {
        return Pixels::Broken;
    }
    Pixels::NotAnImage
}

/// `naturalWidth` and `naturalHeight` (0 by 0 while not available).
pub(crate) fn natural_size(h: &mut HostState, node: NodeId) -> (u32, u32) {
    if !is_html(h, node, atom::IMG) || address(h, node).is_none() {
        return (0, 0);
    }
    if let Some(&dims) = h.images.embedder_sizes.get(&node) {
        return dims;
    }
    probe_node(h, node).map_or((0, 0), |l| l.dimensions())
}

/// `complete`: no load is waiting.
pub(crate) fn complete(h: &HostState, node: NodeId) -> bool {
    !h.images.pending.contains_key(&node)
}

fn schedule_initial(h: &mut HostState, node: NodeId) {
    if h.images.seen.len() >= MAX_SCANNED_IMAGES {
        return;
    }
    if !is_html(h, node, atom::IMG)
        || !h.in_browsing_context(node)
        || h.images.seen.contains(&node)
    {
        return;
    }
    let has_source =
        h.doc.has_attribute(node, atom::SRC) || h.doc.has_attribute(node, atom::SRCSET);
    if !has_source {
        return;
    }
    h.images.seen.insert(node);
    let url = address(h, node).unwrap_or_default();
    h.images.pending.insert(node, url);
    h.event_loop
        .post_task(feather_webcore::TaskSource::DomManipulation, Task::ImageLoad(node));
}

/// Schedules initial loads for parser-inserted `<img>` elements not seen yet.
pub(crate) fn scan_new(h: &mut HostState) {
    let count = h.doc.node_count();
    let from = h.images.scanned;
    h.images.scanned = count;
    if from >= count || h.images.seen.len() >= MAX_SCANNED_IMAGES {
        return;
    }
    let mut found = Vec::new();
    for raw in from..count {
        let Some(node) = NodeId::from_raw(raw as u32 + 1) else {
            continue;
        };
        if h.doc.kind(node) == NodeKind::Element
            && is_html(h, node, atom::IMG)
            && !h.images.seen.contains(&node)
        {
            found.push(node);
            if found.len() >= MAX_SCANNED_IMAGES {
                break;
            }
        }
    }
    for node in found {
        schedule_initial(h, node);
    }
}

/// Schedules initial loads for `<img>` elements just connected by DOM insertion
/// (e.g. `innerHTML` or appending a detached subtree).
pub(crate) fn after_insert(h: &mut HostState, nodes: &[NodeId]) {
    if h.images.seen.len() >= MAX_SCANNED_IMAGES {
        return;
    }
    let mut found = Vec::new();
    let mut steps = 0usize;
    for &n in nodes {
        if !h.in_browsing_context(n) {
            continue;
        }
        if is_html(h, n, atom::IMG) && !h.images.seen.contains(&n) {
            found.push(n);
        }
        let mut at = h.doc.first_child(n);
        while let Some(c) = at {
            steps += 1;
            if steps > 100_000 || found.len() >= MAX_SCANNED_IMAGES {
                break;
            }
            if is_html(h, c, atom::IMG) && !h.images.seen.contains(&c) {
                found.push(c);
            }
            at = crate::util::next_in_tree(&h.doc, n, c);
        }
        if found.len() >= MAX_SCANNED_IMAGES {
            break;
        }
    }
    for node in found {
        schedule_initial(h, node);
    }
}

/// Script set or removed an image's `src` (or `srcset`): queue the fetch,
/// whose task fires `load` or `error`.
pub(crate) fn src_changed(h: &mut HostState, node: NodeId) {
    if !is_html(h, node, atom::IMG) {
        return;
    }
    h.images.by_node.remove(&node);
    h.images.embedder_sizes.remove(&node);
    let has_source =
        h.doc.has_attribute(node, atom::SRC) || h.doc.has_attribute(node, atom::SRCSET);
    if !has_source {
        h.images.pending.remove(&node);
        return;
    }
    if h.images.seen.len() < MAX_SCANNED_IMAGES {
        h.images.seen.insert(node);
    }
    let url = address(h, node).unwrap_or_default();
    h.images.pending.insert(node, url);
    h.event_loop
        .post_task(feather_webcore::TaskSource::DomManipulation, Task::ImageLoad(node));
}

fn is_listened(h: &HostState, node: NodeId) -> bool {
    if h.doc.attribute(node, atom::ONLOAD).is_some()
        || h.doc.attribute(node, atom::ONERROR).is_some()
    {
        return true;
    }
    if h.listeners.count() == 0 {
        return false;
    }
    let key = TargetKey::Node(node);
    if h.listeners.has(key, "load") || h.listeners.has(key, "error") {
        return true;
    }
    if h.doc.is_connected(node)
        && (h.listeners.has_capturing(TargetKey::Window, "load")
            || h.listeners.has_capturing(TargetKey::Window, "error"))
    {
        return true;
    }
    let mut cur = h.doc.parent(node);
    let mut steps = 0usize;
    let limit = h.doc.node_count();
    while let Some(anc) = cur {
        let ak = TargetKey::Node(anc);
        if h.listeners.has_capturing(ak, "load") || h.listeners.has_capturing(ak, "error") {
            return true;
        }
        steps += 1;
        if steps > limit {
            break;
        }
        cur = h.doc.parent(anc);
    }
    false
}

/// The task of an image load: probe header, then fire `load` or `error`.
pub(crate) fn run_load(cx: &mut Cx<'_>, node: NodeId) -> JsResult<()> {
    let ok = {
        let Some(h) = crate::binding::host_opt(cx) else {
            return Ok(());
        };
        let Some(url) = h.images.pending.remove(&node) else {
            return Ok(());
        };
        // A later `src` replaced this one: its own task reports.
        if address(h, node).unwrap_or_default() != url {
            return Ok(());
        }
        // Nobody listens: the picture is fetched only if script reads it.
        if !is_listened(h, node) {
            return Ok(());
        }
        if url.is_empty() {
            false
        } else if h.images.embedder_sizes.contains_key(&node) {
            true
        } else {
            probe_node(h, node).is_some_and(|l| l.is_available())
        }
    };
    let kind = if ok { "load" } else { "error" };
    crate::event::fire(cx, TargetKey::Node(node), kind, false, false).map(|_| ())
}

//! Pictures for script: the pixels of an `<img>` that a canvas draws
//! (`drawImage`, `createPattern`, `createImageBitmap`), its natural size,
//! and the `load` and `error` events of an image whose `src` script set.
//!
//! The embedder draws the page's pictures itself; the runtime fetches and
//! decodes one only when script needs it: when script sets an image's
//! `src` (a task fetches it, decodes it with `feather-gfx` and fires `load`
//! or `error`), or when script reads its pixels or natural size. A page
//! whose script never looks at its images costs nothing here. Decoded
//! pixels are kept per element and shared by address while some element
//! holds them; an element nothing refers to any more lets go of them at
//! the next collection.

use std::collections::HashMap;
use std::rc::{Rc, Weak};

use feather_canvas::ImageData;
use feather_dom::{NodeId, atom};
use feather_js::{Cx, JsResult};

use crate::event::TargetKey;
use crate::host::{HostState, Task};

/// The most pixels a picture decoded for script may have.
const MAX_IMAGE_PIXELS: u64 = 64 * 1024 * 1024;
/// The largest picture file fetched for script.
const MAX_IMAGE_BYTES: usize = 64 << 20;

pub(crate) enum Loaded {
    Ready(Rc<ImageData>),
    Broken,
}

#[derive(Default)]
pub(crate) struct ImageState {
    /// What each image element shows, for the address it was loaded from.
    by_node: HashMap<NodeId, (String, Rc<Loaded>)>,
    /// Decoded pictures by address while some element holds them.
    by_url: HashMap<String, Weak<Loaded>>,
    /// Images with a load task queued.
    pending: HashMap<NodeId, String>,
}

impl ImageState {
    /// Forgets the pictures of elements that are gone (`keep` says
    /// whether one is still reachable).
    pub(crate) fn retain(&mut self, keep: &dyn Fn(NodeId) -> bool) {
        self.by_node.retain(|n, _| keep(*n));
        self.pending.retain(|n, _| keep(*n));
        self.by_url.retain(|_, w| w.strong_count() > 0);
    }

    pub(crate) fn bytes(&self) -> usize {
        self.by_node
            .values()
            .map(|(_, l)| match &**l {
                Loaded::Ready(d) => d.data().len(),
                Loaded::Broken => 0,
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

/// The address an image element shows: its `src`, resolved (`None`: no
/// `src` or an empty one).
fn address(h: &HostState, node: NodeId) -> Option<String> {
    let src = h.doc.attribute(node, atom::SRC)?;
    if src.trim().is_empty() {
        return None;
    }
    crate::util::resolve_url(h, src)
}

fn fetch_bytes(h: &HostState, url: &str) -> Option<Vec<u8>> {
    if url.starts_with("data:") {
        return crate::net::data_url(url).map(|r| r.body);
    }
    if url.starts_with("blob:") {
        return None;
    }
    let fetcher = h.net.fetcher.clone()?;
    let mut request = feather_fetch::FetchRequest::get(url);
    request.mode = feather_fetch::RequestMode::NoCors;
    request.mixed_content = Some(feather_fetch::MixedContentKind::Image);
    let response = fetcher.fetch(&request).ok()?;
    if !(200..300).contains(&response.status) && response.status != 0 {
        return None;
    }
    (response.body.len() <= MAX_IMAGE_BYTES).then_some(response.body)
}

fn decode(bytes: &[u8]) -> Loaded {
    let Ok((w, h)) = feather_gfx::Image::probe(bytes) else {
        return Loaded::Broken;
    };
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > MAX_IMAGE_PIXELS {
        return Loaded::Broken;
    }
    let Ok(image) = feather_gfx::Image::decode(bytes) else {
        return Loaded::Broken;
    };
    match image.to_rgba().ok().and_then(|rgba| ImageData::from_rgba(image.width(), image.height(), rgba).ok()) {
        Some(data) => Loaded::Ready(Rc::new(data)),
        None => Loaded::Broken,
    }
}

/// Loads (fetching and decoding now if needed) what `node` shows.
fn load(h: &mut HostState, node: NodeId) -> Option<Rc<Loaded>> {
    let url = address(h, node)?;
    if let Some((u, l)) = h.images.by_node.get(&node)
        && *u == url
    {
        return Some(Rc::clone(l));
    }
    let loaded = match h.images.by_url.get(&url).and_then(Weak::upgrade) {
        Some(l) => l,
        None => {
            let l = Rc::new(fetch_bytes(h, &url).map_or(Loaded::Broken, |b| decode(&b)));
            h.images.by_url.insert(url.clone(), Rc::downgrade(&l));
            l
        }
    };
    h.images.by_node.insert(node, (url, Rc::clone(&loaded)));
    Some(loaded)
}

/// The pixels of an image source element, for the canvas.
pub(crate) fn pixels_of(h: &mut HostState, node: NodeId) -> Pixels {
    if is_html(h, node, atom::IMG) {
        if address(h, node).is_none() {
            return Pixels::Broken;
        }
        return match load(h, node).as_deref() {
            Some(Loaded::Ready(p)) => Pixels::Ready(Rc::clone(p)),
            Some(Loaded::Broken) => Pixels::Broken,
            None => Pixels::Loading,
        };
    }
    if is_html(h, node, atom::VIDEO) {
        return match crate::media::video_pixels(h, node) {
            Some(p) => Pixels::Ready(p),
            None => Pixels::Loading,
        };
    }
    let svg_image = h.doc.element_name(node).is_some_and(|n| h.doc.atom_str(n.local) == "image")
        && h.doc.known_namespace(node) == Some(feather_dom::Namespace::Svg);
    if svg_image {
        return Pixels::Broken;
    }
    Pixels::NotAnImage
}

/// `naturalWidth` and `naturalHeight` (0 by 0 while not available).
pub(crate) fn natural_size(h: &mut HostState, node: NodeId) -> (u32, u32) {
    match pixels_of(h, node) {
        Pixels::Ready(p) => (p.width(), p.height()),
        _ => (0, 0),
    }
}

/// `complete`: no load is waiting.
pub(crate) fn complete(h: &HostState, node: NodeId) -> bool {
    !h.images.pending.contains_key(&node)
}

/// Script set an image's `src` (or `srcset`): queue the fetch, whose
/// task fires `load` or `error`.
pub(crate) fn src_changed(h: &mut HostState, node: NodeId) {
    if !is_html(h, node, atom::IMG) {
        return;
    }
    let url = address(h, node).unwrap_or_default();
    h.images.by_node.remove(&node);
    h.images.pending.insert(node, url);
    h.event_loop
        .post_task(feather_webcore::TaskSource::DomManipulation, Task::ImageLoad(node));
}

/// The task of an image load: decode, then `load` or `error`.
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
        let key = TargetKey::Node(node);
        let listened = h.listeners.has(key, "load")
            || h.listeners.has(key, "error")
            || h.doc.attribute(node, atom::ONLOAD).is_some()
            || h.doc.attribute(node, atom::ONERROR).is_some();
        if !listened {
            return Ok(());
        }
        !url.is_empty() && matches!(load(h, node).as_deref(), Some(Loaded::Ready(_)))
    };
    let kind = if ok { "load" } else { "error" };
    crate::event::fire(cx, TargetKey::Node(node), kind, false, false).map(|_| ())
}

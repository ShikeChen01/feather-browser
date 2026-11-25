//! The pictures of a page: which ones it asks for, fetching them, and
//! handing them to layout decoded.

use std::collections::{HashMap, HashSet};

use feather_dom::{Document, atom};
use feather_gfx::Image;
use feather_net::Client;
use feather_style::{BackgroundImage, Content, ContentItem, ListStyleImage, Styles};
use feather_url::Url;

use crate::{Resource, elements};

/// Pictures beyond this many are not fetched.
pub const MAX_IMAGES: usize = 256;

/// A picture larger than this, as a file, is not fetched to the end.
pub const MAX_IMAGE_BYTES: usize = 32 * 1024 * 1024;

/// The decoded pictures of one page, found by the address the page used.
#[derive(Default)]
pub struct PageImages {
    images: Vec<Image>,
    /// From an address as an attribute or a style gives it to its picture.
    by_address: HashMap<String, u32>,
    /// Pictures that could not be had: address and reason.
    pub failed: Vec<(String, String)>,
    /// Size of the fetched files in bytes, before decoding.
    pub file_bytes: usize,
}

impl PageImages {
    /// How many different pictures were loaded.
    pub fn len(&self) -> usize {
        self.images.len()
    }

    pub fn is_empty(&self) -> bool {
        self.images.is_empty()
    }

    /// Finds the pictures a page asks for, in its elements and in its
    /// computed styles, and fetches and decodes each once.
    ///
    /// The files are fetched several at a time; they are decoded here, one
    /// by one. Must be called on the thread that draws: decoded pictures
    /// belong to the drawing layer of their thread.
    pub fn load(client: &Client, document: &Document, styles: &Styles, base: &Url) -> PageImages {
        let mut loaded = PageImages::default();
        // The addresses as written, each with the file it means: one file
        // may be named in several ways.
        let mut wanted: Vec<(String, usize)> = Vec::new();
        let mut files: Vec<Url> = Vec::new();
        let mut by_url: HashMap<String, usize> = HashMap::new();
        let mut seen: HashSet<String> = HashSet::new();
        for address in addresses(document, styles) {
            if !seen.insert(address.clone()) {
                continue;
            }
            let Ok(url) = base.join(&address) else {
                loaded.fail(&address, "not a valid address".into());
                continue;
            };
            let key = url.href_without_fragment().to_string();
            let file = match by_url.get(&key) {
                Some(&file) => file,
                None if files.len() >= MAX_IMAGES => {
                    loaded.fail(&address, "too many pictures".into());
                    continue;
                }
                None => {
                    files.push(url);
                    by_url.insert(key, files.len() - 1);
                    files.len() - 1
                }
            };
            wanted.push((address, file));
        }

        let requests: Vec<(&Url, &Url)> = files.iter().map(|url| (base, url)).collect();
        let mut fetched: Vec<Option<Result<Resource, String>>> =
            crate::fetch_all_from(client, &requests)
                .into_iter()
                .map(Some)
                .collect();
        // A file is decoded when the first address that means it comes up,
        // and its bytes are let go at once.
        let mut pictures: Vec<Option<u32>> = vec![None; files.len()];
        for (address, file) in wanted {
            if let Some(response) = fetched[file].take() {
                pictures[file] = match loaded.decode(response) {
                    Ok(index) => Some(index),
                    Err(reason) => {
                        loaded.fail(&address, reason);
                        None
                    }
                };
            }
            if let Some(index) = pictures[file] {
                loaded.by_address.insert(address, index);
            }
        }
        loaded
    }

    fn fail(&mut self, address: &str, reason: String) {
        // A `data:` address can be very long; the start says enough.
        let shown: String = address.chars().take(120).collect();
        self.failed.push((shown, reason));
    }

    /// Decodes a fetched file and keeps the picture.
    fn decode(&mut self, response: Result<Resource, String>) -> Result<u32, String> {
        let response = response?;
        if response.body.len() > MAX_IMAGE_BYTES {
            return Err("the file is too large".into());
        }
        // Say what it is when it plainly is not a picture to decode.
        match response.media_type.as_deref() {
            Some("image/svg+xml") => return Err("SVG pictures are not drawn yet".into()),
            Some("text/html" | "application/xhtml+xml" | "text/plain" | "text/css") => {
                return Err("a document, not a picture".into());
            }
            _ => {}
        }
        match Image::decode(&response.body) {
            Ok(image) => {
                self.file_bytes += response.body.len();
                self.images.push(image);
                Ok(self.images.len() as u32 - 1)
            }
            Err(error) => Err(format!("not a picture the engine can read: {error}")),
        }
    }
}

impl feather_layout::Images for PageImages {
    fn image(&self, address: &str) -> Option<&Image> {
        let index = *self.by_address.get(address.trim())?;
        self.images.get(index as usize)
    }
}

/// Every address at which the page expects a picture, as written, in the
/// order found: elements first, then styles. May repeat.
fn addresses(document: &Document, styles: &Styles) -> Vec<String> {
    let mut found = Vec::new();
    for node in elements(document) {
        let attribute = if document.is_html_element(node, atom::IMG)
            || document.is_html_element(node, atom::EMBED)
        {
            atom::SRC
        } else if document.is_html_element(node, atom::INPUT) {
            let is_image = document
                .attribute(node, atom::TYPE)
                .is_some_and(|kind| kind.eq_ignore_ascii_case("image"));
            if !is_image {
                continue;
            }
            atom::SRC
        } else if document.is_html_element(node, atom::OBJECT) {
            atom::DATA
        } else {
            continue;
        };
        if let Some(address) = document.attribute(node, attribute) {
            let address = address.trim();
            if !address.is_empty() {
                found.push(address.to_string());
            }
        }
    }
    for style in styles.unique() {
        if let BackgroundImage::Url(address) = &style.paint.background_image {
            found.push(address.to_string());
        }
        if let ListStyleImage::Url(address) = &style.text.list_style_image {
            found.push(address.to_string());
        }
        if let Content::Items(items) = &style.paint.content {
            for item in items.iter() {
                if let ContentItem::Image(address) = item {
                    found.push(address.to_string());
                }
            }
        }
    }
    found.retain(|address| !address.is_empty());
    found
}

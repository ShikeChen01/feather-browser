//! What the tests share: a page from a string or a file, laid out by the
//! whole engine for a window of 800 by 600.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use feather_viewer::{RenderOptions, Rendered};

/// A page that was loaded and laid out.
pub struct Laid {
    pub page: feather_viewer::Page,
    pub rendered: Rendered,
}

impl Laid {
    pub fn dump(&self) -> String {
        self.rendered.layout.dump_document(&self.page.document)
    }

    /// The border box of the element with this `id`, as x, y, width,
    /// height.
    pub fn rect(&self, id: &str) -> Option<[f32; 4]> {
        let node = self.element(id)?;
        self.rendered
            .layout
            .border_box(node)
            .map(|r| [r.x, r.y, r.width, r.height])
    }

    /// Like [`rect`](Self::rect), failing the test when there is no box.
    #[track_caller]
    pub fn at(&self, id: &str) -> [f32; 4] {
        match self.rect(id) {
            Some(rect) => rect,
            None => panic!("no box for #{id}\n{}", self.dump()),
        }
    }

    pub fn rects(&self, id: &str) -> Vec<[f32; 4]> {
        let Some(node) = self.element(id) else {
            return Vec::new();
        };
        self.rendered
            .layout
            .border_boxes(node)
            .iter()
            .map(|r| [r.x, r.y, r.width, r.height])
            .collect()
    }

    pub fn element(&self, id: &str) -> Option<feather_dom::NodeId> {
        let document = &self.page.document;
        feather_viewer::elements(document)
            .find(|&node| document.attribute(node, feather_dom::atom::ID) == Some(id))
    }

    /// The colour of a pixel of the picture, as r, g, b.
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 3] {
        let pixels = self.rendered.surface.read_pixels().expect("pixels");
        let at = ((y * self.rendered.surface.width() + x) * 4) as usize;
        [pixels[at], pixels[at + 1], pixels[at + 2]]
    }
}

pub fn engine_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("the engine folder")
}

pub fn file_address(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let text = text.strip_prefix("//?/").unwrap_or(&text);
    format!("file:///{}", text.trim_start_matches('/'))
}

/// The address of the Ahem font of the test suite: every glyph is a
/// square of one em, 0.8 em above the baseline and 0.2 em below.
pub fn ahem() -> String {
    file_address(
        &engine_root()
            .join("conformance")
            .join("wpt-css2")
            .join("fonts")
            .join("Ahem.ttf"),
    )
}

/// Lays out a page at an address.
pub fn load(address: &str) -> Result<Laid, String> {
    load_sized(address, 800, 600)
}

pub fn load_sized(address: &str, width: u32, height: u32) -> Result<Laid, String> {
    let client = feather_net::Client::new("FeatherLayoutTests/0.1").map_err(|e| e.to_string())?;
    let page = feather_viewer::load(&client, address).map_err(|e| e.to_string())?;
    let options = RenderOptions {
        width,
        height,
        scale: 1.0,
    };
    let rendered = feather_viewer::render(&page, &client, &options).map_err(|e| e.to_string())?;
    Ok(Laid { page, rendered })
}

static COUNTER: AtomicU32 = AtomicU32::new(0);

/// Lays out a page given as the contents of its `body`, with `style` as
/// its stylesheet. The Ahem font is there as `font-family: Ahem`, and
/// the page starts from `body { margin: 0 }` and 20px Ahem text with a
/// line height of 20px unless `style` says otherwise.
pub fn page(style: &str, body: &str) -> Laid {
    let html = format!(
        "<!DOCTYPE html><html><head><style>\
         @font-face {{ font-family: Ahem; src: url(\"{}\"); }}\
         html {{ font: 20px/1 Ahem; }} body {{ margin: 0; }}\
         {style}</style></head><body>{body}</body></html>",
        ahem()
    );
    document(&html)
}

/// Lays out a whole document given as text.
pub fn document(html: &str) -> Laid {
    document_named(html, "html")
}

pub fn document_named(html: &str, extension: &str) -> Laid {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join("layout-pages");
    std::fs::create_dir_all(&folder).expect("a folder for test pages");
    let number = COUNTER.fetch_add(1, Ordering::Relaxed);
    let path = folder.join(format!("{}-{number}.{extension}", std::process::id()));
    std::fs::write(&path, html).expect("writing a test page");
    let laid = load(&file_address(&path));
    let _ = std::fs::remove_file(&path);
    laid.expect("laying out a test page")
}

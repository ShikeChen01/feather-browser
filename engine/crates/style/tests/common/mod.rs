//! Shared by the integration tests: a document with its computed styles.

#![allow(dead_code)]

use feather_dom::{Document, NodeId};
use feather_style::{ComputedStyle, Rgba, SheetRef, Styles, Viewport, compute, query_selector};

pub struct Page {
    pub doc: Document,
    pub styles: Styles,
}

/// Styles `html` (a doctype is added: no-quirks mode) with one author
/// sheet, for an 800 by 600 viewport.
pub fn page(html: &str, css: &str) -> Page {
    page_at(&format!("<!doctype html>{html}"), &[css], 800.0, 600.0)
}

/// Styles `html` as written, with several author sheets.
pub fn page_at(html: &str, sheets: &[&str], width: f32, height: f32) -> Page {
    let doc = feather_html::parse_document(html);
    let parsed: Vec<feather_css::Stylesheet> = sheets
        .iter()
        .map(|text| feather_css::parse_stylesheet(text))
        .collect();
    let refs: Vec<SheetRef> = parsed.iter().map(SheetRef::new).collect();
    let styles = compute(&doc, &refs, &Viewport::new(width, height));
    Page { doc, styles }
}

impl Page {
    /// The first element matching `selector`.
    pub fn node(&self, selector: &str) -> NodeId {
        query_selector(&self.doc, self.doc.root(), selector)
            .unwrap_or_else(|error| panic!("selector `{selector}`: {error}"))
            .unwrap_or_else(|| panic!("no element matches `{selector}`"))
    }

    /// The style of the first element matching `selector`.
    pub fn style(&self, selector: &str) -> &ComputedStyle {
        self.styles.get(self.node(selector))
    }

    pub fn color(&self, selector: &str) -> Rgba {
        self.style(selector).color()
    }
}

pub const RED: Rgba = Rgba::rgb(255, 0, 0);
pub const GREEN: Rgba = Rgba::rgb(0, 128, 0);
pub const BLUE: Rgba = Rgba::rgb(0, 0, 255);
pub const BLACK: Rgba = Rgba::rgb(0, 0, 0);
pub const WHITE: Rgba = Rgba::rgb(255, 255, 255);

/// Compares lengths with a tolerance: computed lengths are `f32`.
pub fn close(actual: f32, expected: f32) -> bool {
    (actual - expected).abs() < 0.01
}

#[track_caller]
pub fn assert_close(actual: f32, expected: f32) {
    assert!(close(actual, expected), "{actual} is not {expected}");
}

#![forbid(unsafe_code)]
//! Zero-dependency, pure-Rust PDF 1.4 writer for CDP `Page.printToPDF`.
//!
//! Renders a document under `@media print` one page slice at a time into a
//! single reusable RGBA surface (keeping peak RAM constant regardless of page
//! count), composites each slice onto opaque white RGB888, compresses it
//! immediately with [`feather_canvas::zlib_compress`] (`/Filter /FlateDecode`),
//! and assembles a valid PDF 1.4 document with exact byte-offset `xref` table
//! and `%%EOF` trailer.

use std::fmt::Write as _;

use feather_cdp::JsonValue;

use crate::interact::Interaction;
use crate::render::render_state;
use crate::resource::ResourceFetcher;
use crate::{EmulatedMedia, Page, RenderCache, RenderOptions};

/// Maximum number of pages generated in a single `Page.printToPDF` call.
pub const MAX_PDF_PAGES: usize = 200;

/// Maximum cumulative compressed image bytes retained across all pages (24 MiB).
pub const MAX_PDF_COMPRESSED_BYTES: usize = 24 * 1024 * 1024;

/// Options accepted by CDP `Page.printToPDF`.
#[derive(Debug, Clone, PartialEq)]
pub struct PdfOptions {
    pub landscape: bool,
    pub scale: f32,
    pub paper_width: f32,
    pub paper_height: f32,
    pub margin_top: f32,
    pub margin_bottom: f32,
    pub margin_left: f32,
    pub margin_right: f32,
    pub print_background: bool,
    pub page_ranges: Option<String>,
}

impl Default for PdfOptions {
    fn default() -> Self {
        Self {
            landscape: false,
            scale: 1.0,
            paper_width: 8.5,
            paper_height: 11.0,
            margin_top: 0.4,
            margin_bottom: 0.4,
            margin_left: 0.4,
            margin_right: 0.4,
            print_background: false,
            page_ranges: None,
        }
    }
}

impl PdfOptions {
    /// Parses CDP `Page.printToPDF` JSON parameters with strict bounds checks.
    pub fn parse_from_cdp(params: &JsonValue) -> Result<Self, String> {
        let mut opts = Self::default();
        if let Some(v) = params.get("landscape") {
            opts.landscape = v
                .as_bool()
                .ok_or_else(|| "'landscape' must be a boolean".to_owned())?;
        }
        if let Some(v) = params.get("scale") {
            let s = v
                .as_f64()
                .filter(|x| x.is_finite())
                .ok_or_else(|| "'scale' must be a finite number".to_owned())? as f32;
            if !(0.1..=2.0).contains(&s) {
                return Err("'scale' must be in 0.1..=2.0".to_owned());
            }
            opts.scale = s;
        }
        if let Some(v) = params.get("paperWidth") {
            let w = v
                .as_f64()
                .filter(|x| x.is_finite())
                .ok_or_else(|| "'paperWidth' must be a finite number".to_owned())? as f32;
            if !(1.0..=100.0).contains(&w) {
                return Err("'paperWidth' must be in 1.0..=100.0 inches".to_owned());
            }
            opts.paper_width = w;
        }
        if let Some(v) = params.get("paperHeight") {
            let h = v
                .as_f64()
                .filter(|x| x.is_finite())
                .ok_or_else(|| "'paperHeight' must be a finite number".to_owned())? as f32;
            if !(1.0..=100.0).contains(&h) {
                return Err("'paperHeight' must be in 1.0..=100.0 inches".to_owned());
            }
            opts.paper_height = h;
        }
        for (field, target) in [
            ("marginTop", &mut opts.margin_top),
            ("marginBottom", &mut opts.margin_bottom),
            ("marginLeft", &mut opts.margin_left),
            ("marginRight", &mut opts.margin_right),
        ] {
            if let Some(v) = params.get(field) {
                let m = v
                    .as_f64()
                    .filter(|x| x.is_finite())
                    .ok_or_else(|| format!("'{field}' must be a finite number"))? as f32;
                if !(0.0..=50.0).contains(&m) {
                    return Err(format!("'{field}' must be in 0.0..=50.0 inches"));
                }
                *target = m;
            }
        }
        if let Some(v) = params.get("printBackground") {
            opts.print_background = v
                .as_bool()
                .ok_or_else(|| "'printBackground' must be a boolean".to_owned())?;
        }
        if let Some(v) = params.get("pageRanges")
            && !matches!(v, JsonValue::Null)
        {
            let s = v
                .as_str()
                .ok_or_else(|| "'pageRanges' must be a string".to_owned())?;
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                opts.page_ranges = Some(trimmed.to_owned());
            }
        }
        // Validate printable area is strictly positive.
        let _ = opts.printable_css_viewport()?;
        Ok(opts)
    }

    /// Serializes options into the internal broker/worker IPC JSON envelope.
    pub fn to_ipc_json(&self) -> JsonValue {
        let mut obj = JsonValue::obj([
            ("landscape", JsonValue::Bool(self.landscape)),
            ("scale", JsonValue::Number(f64::from(self.scale))),
            ("paper_width", JsonValue::Number(f64::from(self.paper_width))),
            ("paper_height", JsonValue::Number(f64::from(self.paper_height))),
            ("margin_top", JsonValue::Number(f64::from(self.margin_top))),
            ("margin_bottom", JsonValue::Number(f64::from(self.margin_bottom))),
            ("margin_left", JsonValue::Number(f64::from(self.margin_left))),
            ("margin_right", JsonValue::Number(f64::from(self.margin_right))),
            ("print_background", JsonValue::Bool(self.print_background)),
        ]);
        if let Some(pr) = &self.page_ranges {
            obj.set("page_ranges", JsonValue::from(pr.as_str()));
        }
        obj
    }

    /// Deserializes options from the internal broker/worker IPC JSON envelope.
    pub fn from_ipc_json(obj: &JsonValue) -> Result<Self, String> {
        let mut opts = Self::default();
        if let Some(b) = obj.get("landscape").and_then(JsonValue::as_bool) {
            opts.landscape = b;
        }
        if let Some(v) = obj.get("scale").and_then(JsonValue::as_f64) {
            opts.scale = (v as f32).clamp(0.1, 2.0);
        }
        if let Some(v) = obj.get("paper_width").and_then(JsonValue::as_f64) {
            opts.paper_width = (v as f32).clamp(1.0, 100.0);
        }
        if let Some(v) = obj.get("paper_height").and_then(JsonValue::as_f64) {
            opts.paper_height = (v as f32).clamp(1.0, 100.0);
        }
        if let Some(v) = obj.get("margin_top").and_then(JsonValue::as_f64) {
            opts.margin_top = (v as f32).clamp(0.0, 50.0);
        }
        if let Some(v) = obj.get("margin_bottom").and_then(JsonValue::as_f64) {
            opts.margin_bottom = (v as f32).clamp(0.0, 50.0);
        }
        if let Some(v) = obj.get("margin_left").and_then(JsonValue::as_f64) {
            opts.margin_left = (v as f32).clamp(0.0, 50.0);
        }
        if let Some(v) = obj.get("margin_right").and_then(JsonValue::as_f64) {
            opts.margin_right = (v as f32).clamp(0.0, 50.0);
        }
        if let Some(b) = obj.get("print_background").and_then(JsonValue::as_bool) {
            opts.print_background = b;
        }
        if let Some(s) = obj.get("page_ranges").and_then(JsonValue::as_str)
            && !s.trim().is_empty()
        {
            opts.page_ranges = Some(s.trim().to_owned());
        }
        let _ = opts.printable_css_viewport()?;
        Ok(opts)
    }

    /// Paper dimensions in inches after applying `landscape` orientation.
    pub fn effective_paper_inches(&self) -> (f32, f32) {
        if self.landscape {
            (self.paper_height, self.paper_width)
        } else {
            (self.paper_width, self.paper_height)
        }
    }

    /// Printable CSS viewport `(width, height)` in CSS pixels (at 96 CSS px/in,
    /// inversely scaled by `self.scale`).
    pub fn printable_css_viewport(&self) -> Result<(u32, u32), String> {
        let (pw_in, ph_in) = self.effective_paper_inches();
        let content_w_in = pw_in - self.margin_left - self.margin_right;
        let content_h_in = ph_in - self.margin_top - self.margin_bottom;
        if content_w_in <= 0.05 || content_h_in <= 0.05 {
            return Err("PDF margins exceed paper dimensions".to_owned());
        }
        let css_w = ((content_w_in * 96.0) / self.scale)
            .round()
            .clamp(16.0, 4096.0) as u32;
        let css_h = ((content_h_in * 96.0) / self.scale)
            .round()
            .clamp(16.0, 4096.0) as u32;
        Ok((css_w, css_h))
    }
}

/// Parses a Chromium-compatible 1-based `pageRanges` string (e.g. `"1-2, 4"`,
/// `"2-"`, `"-3"`) into sorted, deduplicated 0-based page indices within
/// `0..total_pages`.
pub fn parse_page_ranges(ranges: Option<&str>, total_pages: usize) -> Result<Vec<usize>, String> {
    if total_pages == 0 {
        return Ok(Vec::new());
    }
    let Some(raw) = ranges.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok((0..total_pages).collect());
    };
    let mut selected = vec![false; total_pages];
    let mut any_selected = false;
    for part in raw.split(',') {
        let token = part.trim();
        if token.is_empty() {
            return Err(format!("invalid empty page range in '{raw}'"));
        }
        if let Some((start_str, end_str)) = token.split_once('-') {
            let start: usize = if start_str.trim().is_empty() {
                1
            } else {
                start_str
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| format!("invalid page range start '{token}'"))?
            };
            let end: usize = if end_str.trim().is_empty() {
                total_pages
            } else {
                end_str
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| format!("invalid page range end '{token}'"))?
            };
            if start == 0 || end == 0 || start > end {
                return Err(format!("invalid page range '{token}'"));
            }
            if start <= total_pages {
                let clamped_end = end.min(total_pages);
                for slot in &mut selected[(start - 1)..clamped_end] {
                    *slot = true;
                    any_selected = true;
                }
            }
        } else {
            let page_num = token
                .parse::<usize>()
                .map_err(|_| format!("invalid page number '{token}'"))?;
            if page_num == 0 {
                return Err(format!("page numbers are 1-based, got '{token}'"));
            }
            if page_num <= total_pages {
                selected[page_num - 1] = true;
                any_selected = true;
            }
        }
    }
    if !any_selected {
        return Err(format!(
            "pageRanges '{raw}' does not match any of the {total_pages} page(s)"
        ));
    }
    Ok(selected
        .into_iter()
        .enumerate()
        .filter_map(|(i, on)| on.then_some(i))
        .collect())
}

struct CompressedPdfPage {
    px_width: u32,
    px_height: u32,
    flate_rgb: Vec<u8>,
}

/// Pure-Rust PDF 1.4 document builder holding only FlateDecode-compressed RGB
/// page images until [`finish`](Self::finish) emits the complete PDF bytes.
pub struct PdfWriter {
    paper_w_pt: f32,
    paper_h_pt: f32,
    margin_left_pt: f32,
    margin_bottom_pt: f32,
    content_w_pt: f32,
    content_h_pt: f32,
    pages: Vec<CompressedPdfPage>,
    compressed_bytes: usize,
}

impl PdfWriter {
    pub fn new(options: &PdfOptions) -> Result<Self, String> {
        let (pw_in, ph_in) = options.effective_paper_inches();
        let content_w_in = pw_in - options.margin_left - options.margin_right;
        let content_h_in = ph_in - options.margin_top - options.margin_bottom;
        if content_w_in <= 0.05 || content_h_in <= 0.05 {
            return Err("PDF margins exceed paper dimensions".to_owned());
        }
        Ok(Self {
            paper_w_pt: pw_in * 72.0,
            paper_h_pt: ph_in * 72.0,
            margin_left_pt: options.margin_left * 72.0,
            margin_bottom_pt: options.margin_bottom * 72.0,
            content_w_pt: content_w_in * 72.0,
            content_h_pt: content_h_in * 72.0,
            pages: Vec::new(),
            compressed_bytes: 0,
        })
    }

    /// Composites one straight-alpha RGBA8888 page bitmap onto opaque white,
    /// compresses the RGB scanlines immediately via zlib/DEFLATE, and appends
    /// the compressed page.
    pub fn add_rgba_page(&mut self, width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
        if self.pages.len() >= MAX_PDF_PAGES {
            return Err(format!("PDF page count exceeds limit of {MAX_PDF_PAGES}"));
        }
        let pixels = (width as usize)
            .checked_mul(height as usize)
            .ok_or_else(|| "PDF page dimensions overflow".to_owned())?;
        let expected_rgba = pixels
            .checked_mul(4)
            .ok_or_else(|| "PDF RGBA size overflow".to_owned())?;
        if width == 0 || height == 0 || rgba.len() != expected_rgba {
            return Err("invalid RGBA buffer length for PDF page".to_owned());
        }
        let rgb_len = pixels
            .checked_mul(3)
            .ok_or_else(|| "PDF RGB size overflow".to_owned())?;
        let mut rgb = Vec::new();
        rgb.try_reserve_exact(rgb_len)
            .map_err(|_| "out of memory allocating PDF RGB buffer".to_owned())?;
        for px in rgba.as_chunks::<4>().0 {
            let a = u16::from(px[3]);
            if a == 255 {
                rgb.push(px[0]);
                rgb.push(px[1]);
                rgb.push(px[2]);
            } else if a == 0 {
                rgb.push(255);
                rgb.push(255);
                rgb.push(255);
            } else {
                let inv = 255 - a;
                let r = (u16::from(px[0]) * a + 255 * inv + 127) / 255;
                let g = (u16::from(px[1]) * a + 255 * inv + 127) / 255;
                let b = (u16::from(px[2]) * a + 255 * inv + 127) / 255;
                rgb.push(r as u8);
                rgb.push(g as u8);
                rgb.push(b as u8);
            }
        }
        let flate_rgb = feather_canvas::zlib_compress(&rgb)
            .map_err(|e| format!("PDF FlateDecode compression failed: {e:?}"))?;
        drop(rgb);

        let next_total = self.compressed_bytes.saturating_add(flate_rgb.len());
        if next_total > MAX_PDF_COMPRESSED_BYTES {
            return Err(format!(
                "PDF compressed payload exceeds limit of {MAX_PDF_COMPRESSED_BYTES} bytes"
            ));
        }
        self.compressed_bytes = next_total;
        self.pages.push(CompressedPdfPage {
            px_width: width,
            px_height: height,
            flate_rgb,
        });
        Ok(())
    }

    /// Emits a complete, valid PDF 1.4 byte stream with exact `xref` table.
    pub fn finish(&self) -> Result<Vec<u8>, String> {
        if self.pages.is_empty() {
            return Err("cannot build PDF with zero pages".to_owned());
        }
        let page_count = self.pages.len();
        let total_objs = 2 + page_count * 3;
        let mut offsets: Vec<usize> = Vec::with_capacity(total_objs + 1);
        offsets.push(0); // Object 0 (free head)

        let mut out = Vec::with_capacity(self.compressed_bytes + page_count * 512 + 1024);
        // Header + 4 high-bit binary comment bytes per PDF 1.4 spec.
        out.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");

        // Object 1: Catalog
        offsets.push(out.len());
        out.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

        // Object 2: Pages tree
        offsets.push(out.len());
        let mut kids = String::new();
        for i in 0..page_count {
            let page_obj_id = 3 + i * 3;
            let _ = write!(&mut kids, "{page_obj_id} 0 R ");
        }
        let pages_obj = format!(
            "2 0 obj\n<< /Type /Pages /Count {page_count} /Kids [ {kids}] >>\nendobj\n"
        );
        out.extend_from_slice(pages_obj.as_bytes());

        // Per-page objects: Page, Content stream, Image XObject.
        for (i, page) in self.pages.iter().enumerate() {
            let page_id = 3 + i * 3;
            let content_id = page_id + 1;
            let img_id = page_id + 2;

            offsets.push(out.len());
            let page_dict = format!(
                "{page_id} 0 obj\n\
                 << /Type /Page /Parent 2 0 R \
                 /MediaBox [0 0 {:.3} {:.3}] \
                 /Resources << /XObject << /Im0 {img_id} 0 R >> >> \
                 /Contents {content_id} 0 R >>\n\
                 endobj\n",
                self.paper_w_pt, self.paper_h_pt
            );
            out.extend_from_slice(page_dict.as_bytes());

            let content_stream = format!(
                "q\n{:.3} 0 0 {:.3} {:.3} {:.3} cm\n/Im0 Do\nQ\n",
                self.content_w_pt, self.content_h_pt, self.margin_left_pt, self.margin_bottom_pt
            );
            offsets.push(out.len());
            let content_obj = format!(
                "{content_id} 0 obj\n<< /Length {} >>\nstream\n{}endstream\nendobj\n",
                content_stream.len(),
                content_stream
            );
            out.extend_from_slice(content_obj.as_bytes());

            offsets.push(out.len());
            let img_header = format!(
                "{img_id} 0 obj\n\
                 << /Type /XObject /Subtype /Image \
                 /Width {} /Height {} \
                 /ColorSpace /DeviceRGB /BitsPerComponent 8 \
                 /Filter /FlateDecode /Length {} >>\n\
                 stream\n",
                page.px_width,
                page.px_height,
                page.flate_rgb.len()
            );
            out.extend_from_slice(img_header.as_bytes());
            out.extend_from_slice(&page.flate_rgb);
            out.extend_from_slice(b"\nendstream\nendobj\n");
        }

        // Cross-reference table with exact 20-byte entries.
        let xref_offset = out.len();
        let mut xref = format!("xref\n0 {}\n0000000000 65535 f \n", total_objs + 1);
        for &off in &offsets[1..] {
            let _ = writeln!(&mut xref, "{off:010} 00000 n ");
        }
        out.extend_from_slice(xref.as_bytes());

        let trailer = format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
            total_objs + 1
        );
        out.extend_from_slice(trailer.as_bytes());
        Ok(out)
    }
}

/// Renders `page` temporarily under [`EmulatedMedia::print()`], paginates one
/// slice at a time into a single reusable surface, and returns the assembled
/// PDF 1.4 bytes.
///
/// Always restores `page.script` emulated media and viewport before returning,
/// even if rendering fails. Callers are responsible for re-rendering their
/// screen framebuffer if desired.
pub(crate) fn render_page_to_pdf_bytes(
    page: &mut Page,
    fetcher: &mut dyn ResourceFetcher,
    cache: &mut RenderCache,
    interaction: &Interaction,
    saved_options: &RenderOptions,
    pdf_options: &PdfOptions,
) -> Result<Vec<u8>, String> {
    let (css_w, css_h) = pdf_options.printable_css_viewport()?;
    let print_media = EmulatedMedia::print();
    let print_options = RenderOptions {
        width: css_w,
        height: css_h,
        scale: 1.0,
        media: print_media,
    };

    if let Some(script) = page.script.as_mut() {
        script.set_emulated_media(print_media);
        script.set_viewport((css_w, css_h));
    }

    let result = (|| -> Result<Vec<u8>, String> {
        let mut rendered = render_state(
            page,
            fetcher,
            &print_options,
            cache,
            Some(interaction),
            None,
        )
        .map_err(|e| format!("PDF print layout failed: {e}"))?;

        let total_h = rendered.layout.size().1.max(1.0);
        let total_pages = ((total_h / css_h as f32).ceil() as usize).clamp(1, MAX_PDF_PAGES);
        let selected_pages = parse_page_ranges(pdf_options.page_ranges.as_deref(), total_pages)?;

        let mut writer = PdfWriter::new(pdf_options)?;
        for page_idx in selected_pages {
            let scroll_y = (page_idx as f32) * (css_h as f32);
            rendered
                .layout
                .paint_document_with_scrolls(
                    &page.document,
                    &mut rendered.surface,
                    (0.0, scroll_y),
                    &[],
                )
                .map_err(|e| format!("PDF page {} paint failed: {e}", page_idx + 1))?;
            let rgba = rendered
                .surface
                .read_pixels()
                .map_err(|e| format!("PDF page {} read_pixels failed: {e}", page_idx + 1))?;
            let w = rendered.surface.width();
            let h = rendered.surface.height();
            writer.add_rgba_page(w, h, &rgba)?;
        }
        writer.finish()
    })();

    // Always restore script's viewport and emulated media.
    if let Some(script) = page.script.as_mut() {
        script.set_emulated_media(saved_options.media);
        script.set_viewport((saved_options.width, saved_options.height));
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_page_ranges_handles_singles_ranges_and_errors() {
        assert_eq!(parse_page_ranges(None, 4).unwrap(), vec![0, 1, 2, 3]);
        assert_eq!(parse_page_ranges(Some(""), 4).unwrap(), vec![0, 1, 2, 3]);
        assert_eq!(
            parse_page_ranges(Some("1-2, 4"), 5).unwrap(),
            vec![0, 1, 3]
        );
        assert_eq!(
            parse_page_ranges(Some("-2, 4-"), 5).unwrap(),
            vec![0, 1, 3, 4]
        );
        assert_eq!(
            parse_page_ranges(Some("2, 2, 1-2"), 3).unwrap(),
            vec![0, 1]
        );
        assert!(parse_page_ranges(Some("0"), 3).is_err());
        assert!(parse_page_ranges(Some("3-1"), 3).is_err());
        assert!(parse_page_ranges(Some("abc"), 3).is_err());
        assert!(parse_page_ranges(Some("10-12"), 3).is_err());
    }

    #[test]
    fn pdf_writer_emits_valid_multipage_pdf_1_4_with_exact_xref() {
        let opts = PdfOptions {
            landscape: true,
            ..PdfOptions::default()
        };
        let mut writer = PdfWriter::new(&opts).unwrap();
        // Page 1: 4x4 opaque red, Page 2: 4x4 semi-transparent blue.
        let mut p1 = vec![0u8; 4 * 4 * 4];
        for px in p1.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&[255, 0, 0, 255]);
        }
        let mut p2 = vec![0u8; 4 * 4 * 4];
        for px in p2.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&[0, 0, 255, 128]);
        }
        writer.add_rgba_page(4, 4, &p1).unwrap();
        writer.add_rgba_page(4, 4, &p2).unwrap();

        let bytes = writer.finish().unwrap();
        assert!(bytes.starts_with(b"%PDF-1.4\n"));
        assert!(bytes.ends_with(b"%%EOF\n"));

        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("/Type /Catalog /Pages 2 0 R"));
        assert!(text.contains("/Type /Pages /Count 2 /Kids [ 3 0 R 6 0 R ]"));
        // Landscape swaps 8.5x11 in -> 792x612 pt.
        assert!(text.contains("/MediaBox [0 0 792.000 612.000]"));
        assert!(text.contains("/Filter /FlateDecode"));

        // Verify startxref points directly to "xref\n" and every xref offset
        // points to its exact "<id> 0 obj\n" header.
        let startxref_pos = text.rfind("startxref\n").unwrap();
        let after = &text[startxref_pos + "startxref\n".len()..];
        let xref_off: usize = after.lines().next().unwrap().trim().parse().unwrap();
        assert_eq!(&bytes[xref_off..xref_off + 5], b"xref\n");

        let xref_section = std::str::from_utf8(&bytes[xref_off..]).unwrap();
        let mut lines = xref_section.lines();
        assert_eq!(lines.next(), Some("xref"));
        assert_eq!(lines.next(), Some("0 9"));
        assert_eq!(lines.next(), Some("0000000000 65535 f "));
        for obj_id in 1..=8 {
            let line = lines.next().unwrap();
            let off: usize = line[..10].parse().unwrap();
            let expected = format!("{obj_id} 0 obj\n");
            assert_eq!(
                &bytes[off..off + expected.len()],
                expected.as_bytes(),
                "xref offset mismatch for obj {obj_id}"
            );
        }
    }
}

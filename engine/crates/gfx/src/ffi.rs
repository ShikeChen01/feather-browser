//! Raw declarations for the C ABI in `native/feather_gfx.h`. Keep the two in
//! step: the header is where each function's contract is written down.

use std::ffi::c_void;

use crate::{Color, FontMetrics, Rect};

macro_rules! opaque {
    ($($name:ident),*) => {$(
        #[repr(C)]
        pub struct $name {
            _opaque: [u8; 0],
        }
    )*};
}
opaque!(FgContext, FgFont, FgFontLibrary, FgSurface, FgImage);

pub type FgStatus = i32;

pub const FG_OK: FgStatus = 0;
pub const FG_ERR_INVALID_ARG: FgStatus = 1;
pub const FG_ERR_OUT_OF_MEMORY: FgStatus = 2;
pub const FG_ERR_COM: FgStatus = 3;
pub const FG_ERR_DWRITE: FgStatus = 4;
pub const FG_ERR_D2D: FgStatus = 5;
pub const FG_ERR_WIC: FgStatus = 6;
pub const FG_ERR_UNSUPPORTED_IMAGE: FgStatus = 7;
pub const FG_ERR_BAD_IMAGE: FgStatus = 8;
pub const FG_ERR_TOO_LARGE: FgStatus = 9;
pub const FG_ERR_IO: FgStatus = 10;
pub const FG_ERR_GDI: FgStatus = 11;
pub const FG_ERR_CLIP_STACK: FgStatus = 12;
// 13 (busy), 14 (wrong thread) and 15 (internal) are not told apart here.
pub const FG_ERR_BAD_FONT: FgStatus = 16;

pub const FG_STYLE_NORMAL: u8 = 0;
pub const FG_STYLE_OBLIQUE: u8 = 1;
pub const FG_STYLE_ITALIC: u8 = 2;

#[repr(C)]
pub struct FgStr {
    pub ptr: *const u8,
    pub len: usize,
}

#[repr(C)]
pub struct FgFontDesc {
    pub families: *const FgStr,
    pub family_count: usize,
    pub size: f32,
    pub weight: u16,
    pub italic: u8,
}

#[repr(C)]
pub struct FgFaceOverride {
    pub family: FgStr,
    pub weight: u16,
    pub style: u8,
}

#[repr(C)]
#[derive(Default)]
pub struct FgFaceInfo {
    pub weight: u16,
    pub style: u8,
    pub own_name: u8,
}

unsafe extern "C" {
    pub safe fn fg_last_hresult() -> i32;
    pub safe fn fg_process_private_bytes() -> u64;

    pub fn fg_context_create(out: *mut *mut FgContext) -> FgStatus;
    pub fn fg_context_destroy(ctx: *mut FgContext) -> FgStatus;

    pub fn fg_font_create(
        ctx: *mut FgContext,
        library: *mut FgFontLibrary,
        desc: *const FgFontDesc,
        out: *mut *mut FgFont,
    ) -> FgStatus;
    pub fn fg_font_destroy(font: *mut FgFont);
    pub fn fg_font_metrics(font: *const FgFont, out: *mut FontMetrics) -> FgStatus;
    pub fn fg_font_family(
        font: *const FgFont,
        buf: *mut u8,
        cap: usize,
        out_len: *mut usize,
    ) -> FgStatus;
    pub fn fg_font_measure(
        font: *const FgFont,
        utf8: *const u8,
        len: usize,
        advances: *mut f32,
        cap: usize,
        out_count: *mut usize,
        out_width: *mut f32,
    ) -> FgStatus;

    pub fn fg_font_library_create(ctx: *mut FgContext, out: *mut *mut FgFontLibrary) -> FgStatus;
    pub fn fg_font_library_destroy(library: *mut FgFontLibrary);
    pub fn fg_font_library_add(
        library: *mut FgFontLibrary,
        bytes: *const u8,
        len: usize,
        face_override: *const FgFaceOverride,
        out_source: *mut u32,
        out_faces: *mut u32,
    ) -> FgStatus;
    pub fn fg_font_library_face(
        library: *const FgFontLibrary,
        source: u32,
        index: u32,
        out: *mut FgFaceInfo,
        buf: *mut u8,
        cap: usize,
        out_len: *mut usize,
    ) -> FgStatus;
    pub fn fg_font_library_remove(
        library: *mut FgFontLibrary,
        source: u32,
        out_removed: *mut u8,
    ) -> FgStatus;

    pub fn fg_image_decode(
        ctx: *mut FgContext,
        bytes: *const u8,
        len: usize,
        out: *mut *mut FgImage,
    ) -> FgStatus;
    pub fn fg_image_from_rgba(
        ctx: *mut FgContext,
        width: u32,
        height: u32,
        rgba: *const u8,
        len: usize,
        out: *mut *mut FgImage,
    ) -> FgStatus;
    pub fn fg_image_probe(
        ctx: *mut FgContext,
        bytes: *const u8,
        len: usize,
        width: *mut u32,
        height: *mut u32,
    ) -> FgStatus;
    pub fn fg_image_decode_scaled(
        ctx: *mut FgContext,
        bytes: *const u8,
        len: usize,
        width: u32,
        height: u32,
        out: *mut *mut FgImage,
    ) -> FgStatus;
    pub fn fg_image_destroy(image: *mut FgImage);
    pub fn fg_image_size(image: *const FgImage, width: *mut u32, height: *mut u32) -> FgStatus;
    pub fn fg_image_read_rgba(image: *const FgImage, out: *mut u8, out_len: usize) -> FgStatus;

    pub fn fg_surface_create(
        ctx: *mut FgContext,
        width: u32,
        height: u32,
        scale: f32,
        out: *mut *mut FgSurface,
    ) -> FgStatus;
    pub fn fg_surface_destroy(surface: *mut FgSurface);
    pub fn fg_surface_clear(surface: *mut FgSurface, color: Color) -> FgStatus;
    pub fn fg_surface_fill_rect(surface: *mut FgSurface, rect: Rect, color: Color) -> FgStatus;
    pub fn fg_surface_stroke_rect(
        surface: *mut FgSurface,
        rect: Rect,
        width: f32,
        color: Color,
    ) -> FgStatus;
    pub fn fg_surface_draw_border(
        surface: *mut FgSurface,
        rect: Rect,
        widths: *const f32,
        colors: *const Color,
    ) -> FgStatus;
    pub fn fg_surface_draw_text(
        surface: *mut FgSurface,
        font: *const FgFont,
        utf8: *const u8,
        len: usize,
        x: f32,
        baseline: f32,
        color: Color,
    ) -> FgStatus;
    pub fn fg_surface_draw_image(
        surface: *mut FgSurface,
        image: *const FgImage,
        dest: Rect,
    ) -> FgStatus;
    pub fn fg_surface_push_clip(surface: *mut FgSurface, rect: Rect) -> FgStatus;
    pub fn fg_surface_pop_clip(surface: *mut FgSurface) -> FgStatus;
    pub fn fg_surface_read_rgba(surface: *mut FgSurface, out: *mut u8, out_len: usize) -> FgStatus;
    pub fn fg_surface_save_png(surface: *mut FgSurface, path: *const u16) -> FgStatus;
    pub fn fg_surface_present(
        surface: *mut FgSurface,
        hwnd: *mut c_void,
        x: i32,
        y: i32,
    ) -> FgStatus;
    pub fn fg_surface_blit_dc(
        surface: *mut FgSurface,
        hdc: *mut c_void,
        x: i32,
        y: i32,
    ) -> FgStatus;
}

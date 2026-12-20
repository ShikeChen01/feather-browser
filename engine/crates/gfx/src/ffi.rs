//! Raw declarations for the C ABI in `native/feather_gfx.h`. Keep the two in
//! step: the header is where each function's contract is written down.

use std::ffi::c_void;

use crate::{Color, FontCacheStats, FontMetrics, GlyphCacheStats, GradientStop, LayerStats, Rect};

macro_rules! opaque {
    ($($name:ident),*) => {$(
        #[repr(C)]
        pub struct $name {
            _opaque: [u8; 0],
        }
    )*};
}
opaque!(
    FgContext,
    FgFont,
    FgFontLibrary,
    FgSurface,
    FgImage,
    FgTextRun
);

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
pub struct FgFeature {
    pub tag: u32,
    pub value: u32,
}

pub const FG_MAX_RUN_FEATURES: usize = 32;

#[repr(C)]
pub struct FgRunOptions {
    pub letter_spacing: f32,
    pub word_spacing: f32,
    pub features: *const FgFeature,
    pub feature_count: usize,
    pub right_to_left: u8,
    pub stretch: u8,
}

pub const FG_PATH_MOVE: u8 = 0;
pub const FG_PATH_LINE: u8 = 1;
pub const FG_PATH_CUBIC: u8 = 2;
pub const FG_PATH_CLOSE: u8 = 3;
pub const FG_PATH_QUAD: u8 = 4;

pub const FG_FILL_NON_ZERO: u8 = 0;
pub const FG_FILL_EVEN_ODD: u8 = 1;

pub const FG_MAX_ENCODE_SIDE: u32 = 8192;
pub const FG_MAX_CLIP_CMDS: usize = 65_536;

pub type FgAllocFn = unsafe extern "C" fn(user: *mut c_void, len: usize) -> *mut u8;

#[repr(C)]
pub struct FgTextRunInfo {
    pub width: f32,
    pub has_ink: u8,
    pub truncated: u8,
    pub ink_left: f32,
    pub ink_top: f32,
    pub ink_right: f32,
    pub ink_bottom: f32,
    pub verbs: *const u8,
    pub verb_count: usize,
    pub coords: *const f32,
    pub coord_count: usize,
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
    pub fn fg_context_glyph_stats(ctx: *mut FgContext, out: *mut GlyphCacheStats) -> FgStatus;
    pub fn fg_context_set_glyph_budget(ctx: *mut FgContext, bytes: u64) -> FgStatus;
    pub fn fg_context_trim_glyphs(ctx: *mut FgContext) -> FgStatus;
    pub safe fn fg_set_default_glyph_budget(bytes: u64) -> FgStatus;

    pub fn fg_font_cache_stats(out: *mut FontCacheStats) -> FgStatus;
    pub safe fn fg_font_cache_set_budget(unused_file_bytes: u64) -> FgStatus;
    pub safe fn fg_font_cache_trim() -> FgStatus;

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
    pub fn fg_font_upright_advances(
        font: *const FgFont,
        utf8: *const u8,
        len: usize,
        advances: *mut f32,
        cap: usize,
        out_count: *mut usize,
    ) -> FgStatus;
    pub fn fg_font_shape_run(
        font: *const FgFont,
        utf8: *const u8,
        len: usize,
        options: *const FgRunOptions,
        want_outline: u8,
        out: *mut *mut FgTextRun,
    ) -> FgStatus;
    pub fn fg_text_run_info(run: *const FgTextRun, out: *mut FgTextRunInfo) -> FgStatus;
    pub fn fg_text_run_destroy(run: *mut FgTextRun);

    pub fn fg_font_library_create(ctx: *mut FgContext, out: *mut *mut FgFontLibrary) -> FgStatus;
    pub fn fg_font_library_destroy(library: *mut FgFontLibrary);
    pub fn fg_font_library_set_partition(library: *mut FgFontLibrary, partition: FgStr)
    -> FgStatus;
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
    pub fn fg_encode_rgba_png(
        ctx: *mut FgContext,
        width: u32,
        height: u32,
        rgba: *const u8,
        len: usize,
        alloc: FgAllocFn,
        user: *mut c_void,
        out_len: *mut usize,
    ) -> FgStatus;
    #[allow(clippy::too_many_arguments)]
    pub fn fg_encode_rgba_jpeg(
        ctx: *mut FgContext,
        width: u32,
        height: u32,
        rgba: *const u8,
        len: usize,
        quality: f32,
        alloc: FgAllocFn,
        user: *mut c_void,
        out_len: *mut usize,
    ) -> FgStatus;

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
    pub fn fg_surface_fill_rounded_rect(
        surface: *mut FgSurface,
        rect: Rect,
        radii: *const f32,
        color: Color,
    ) -> FgStatus;
    pub fn fg_surface_stroke_rect(
        surface: *mut FgSurface,
        rect: Rect,
        width: f32,
        color: Color,
    ) -> FgStatus;
    pub fn fg_surface_stroke_rounded_rect(
        surface: *mut FgSurface,
        rect: Rect,
        radii: *const f32,
        width: f32,
        color: Color,
    ) -> FgStatus;
    pub fn fg_surface_draw_border(
        surface: *mut FgSurface,
        rect: Rect,
        widths: *const f32,
        colors: *const Color,
    ) -> FgStatus;
    pub fn fg_surface_draw_rounded_border(
        surface: *mut FgSurface,
        rect: Rect,
        radii: *const f32,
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
    #[allow(clippy::too_many_arguments)]
    pub fn fg_surface_draw_text_upright(
        surface: *mut FgSurface,
        font: *const FgFont,
        utf8: *const u8,
        len: usize,
        center_x: f32,
        top: f32,
        advance: f32,
        baseline: f32,
        color: Color,
    ) -> FgStatus;
    pub fn fg_surface_draw_image_sampled(
        surface: *mut FgSurface,
        image: *const FgImage,
        dest: Rect,
        nearest: u8,
    ) -> FgStatus;
    pub fn fg_surface_blit_image_device(
        surface: *mut FgSurface,
        image: *const FgImage,
        dev_x: i32,
        dev_y: i32,
    ) -> FgStatus;
    pub fn fg_surface_push_clip(surface: *mut FgSurface, rect: Rect) -> FgStatus;
    pub fn fg_surface_pop_clip(surface: *mut FgSurface) -> FgStatus;
    pub fn fg_surface_push_rounded_clip(
        surface: *mut FgSurface,
        rect: Rect,
        radii: *const f32,
    ) -> FgStatus;
    pub fn fg_surface_pop_rounded_clip(surface: *mut FgSurface) -> FgStatus;
    pub fn fg_surface_push_clip_path(
        surface: *mut FgSurface,
        verbs: *const u8,
        verb_count: usize,
        coords: *const f32,
        coord_count: usize,
        fill_rule: u8,
        bounds: Rect,
    ) -> FgStatus;
    pub fn fg_surface_pop_clip_path(surface: *mut FgSurface) -> FgStatus;
    pub fn fg_surface_fill_linear_gradient(
        surface: *mut FgSurface,
        rect: Rect,
        radii: *const f32,
        start_x: f32,
        start_y: f32,
        end_x: f32,
        end_y: f32,
        stops: *const GradientStop,
        stop_count: usize,
        repeating: u8,
    ) -> FgStatus;
    pub fn fg_surface_fill_radial_gradient(
        surface: *mut FgSurface,
        rect: Rect,
        radii: *const f32,
        center_x: f32,
        center_y: f32,
        radius_x: f32,
        radius_y: f32,
        stops: *const GradientStop,
        stop_count: usize,
        repeating: u8,
    ) -> FgStatus;
    pub fn fg_surface_push_opacity(surface: *mut FgSurface, opacity: f32) -> FgStatus;
    pub fn fg_surface_pop_opacity(surface: *mut FgSurface) -> FgStatus;
    pub fn fg_surface_layer_stats(surface: *mut FgSurface, out: *mut LayerStats) -> FgStatus;
    pub fn fg_surface_set_layer_budget(surface: *mut FgSurface, bytes: u64) -> FgStatus;
    pub fn fg_surface_push_transform(surface: *mut FgSurface, matrix: *const f32) -> FgStatus;
    pub fn fg_surface_pop_transform(surface: *mut FgSurface) -> FgStatus;
    pub fn fg_surface_draw_box_shadow(
        surface: *mut FgSurface,
        rect: Rect,
        radii: *const f32,
        offset_x: f32,
        offset_y: f32,
        blur: f32,
        spread: f32,
        color: Color,
        inset: u8,
    ) -> FgStatus;
    pub fn fg_surface_read_rgba(surface: *mut FgSurface, out: *mut u8, out_len: usize) -> FgStatus;
    #[cfg(windows)]
    pub fn fg_surface_save_png(surface: *mut FgSurface, path: *const u16) -> FgStatus;
    pub fn fg_surface_encode_png(
        surface: *mut FgSurface,
        alloc: FgAllocFn,
        user: *mut c_void,
        out_len: *mut usize,
    ) -> FgStatus;
    pub fn fg_surface_encode_jpeg(
        surface: *mut FgSurface,
        quality: f32,
        alloc: FgAllocFn,
        user: *mut c_void,
        out_len: *mut usize,
    ) -> FgStatus;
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

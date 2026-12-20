// Linux headless 2D graphics, font, shaping, outline, and image backend for
// feather-gfx implementing the full `native/feather_gfx.h` C ABI via `dlopen`
// (no `-dev` headers required at build time).
//
// Runtime shared libraries loaded via `dlopen`:
//   - libcairo.so.2       (2D surfaces, clips, paths, gradients, transforms, text)
//   - libfreetype.so.6    (face loading for Cairo FT font faces)
//   - libfontconfig.so.1  (CSS family resolution, generic families, fallback)
//   - libharfbuzz.so.0    (OpenType shaping, metrics, features, outlines, vertical)
//   - libz.so.1           (PNG encode/decode & WOFF1 decompression)
//   - libjpeg.so.8 / .62  (JPEG decode, DCT-scaled decode, JPEG encode)
//   - libwebp.so.7        (WebP probe & decode, optional)

#include "feather_gfx.h"
#include "unix_codecs.h"

#include <dlfcn.h>
#include <pthread.h>
#include <unistd.h>

#include <algorithm>
#include <array>
#include <atomic>
#include <cctype>
#include <cerrno>
#include <cmath>
#include <csetjmp>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <fstream>
#include <functional>
#include <limits>
#include <memory>
#include <mutex>
#include <new>
#include <optional>
#include <string>
#include <unordered_map>
#include <unordered_set>
#include <utility>
#include <vector>

namespace {

// ---- Error reporting & thread-local HRESULT ---------------------------------

constexpr int32_t kHrInvalidArg = static_cast<int32_t>(0x80070057u);
constexpr int32_t kHrOutOfMemory = static_cast<int32_t>(0x8007000Eu);
constexpr int32_t kHrFail = static_cast<int32_t>(0x80004005u);
constexpr int32_t kHrUnexpected = static_cast<int32_t>(0x8000FFFFu);
constexpr int32_t kHrWrongThread = static_cast<int32_t>(0x8001010Eu);

thread_local int32_t tl_last_hr = 0;

FgStatus fail(FgStatus status, int32_t hr = kHrFail) noexcept {
    tl_last_hr = hr ? hr : kHrFail;
    return status;
}

template <typename Body>
FgStatus guarded(Body&& body) noexcept {
    try {
        return body();
    } catch (const std::bad_alloc&) {
        return fail(FG_ERR_OUT_OF_MEMORY, kHrOutOfMemory);
    } catch (...) {
        return fail(FG_ERR_INTERNAL, kHrUnexpected);
    }
}

#define FG_REQUIRE(cond)                                    \
    do {                                                    \
        if (!(cond)) return fail(FG_ERR_INVALID_ARG, kHrInvalidArg); \
    } while (0)

#define FG_ON_THREAD(context)                               \
    do {                                                    \
        if (!pthread_equal((context)->thread_id, pthread_self())) \
            return fail(FG_ERR_WRONG_THREAD, kHrWrongThread);     \
    } while (0)

// ---- Minimal ABI-stable C declarations for dlopen libraries -----------------

// Cairo opaque types & enums
struct cairo_surface_t;
struct cairo_t;
struct cairo_pattern_t;
struct cairo_font_face_t;
struct cairo_font_options_t;
struct cairo_user_data_key_t { int unused; };
struct cairo_matrix_t { double xx, yx, xy, yy, x0, y0; };
struct cairo_glyph_t { unsigned long index; double x; double y; };

constexpr int CAIRO_FORMAT_ARGB32 = 0;
constexpr int CAIRO_FORMAT_A8 = 2;
constexpr int CAIRO_OPERATOR_SOURCE = 1;
constexpr int CAIRO_OPERATOR_OVER = 2;
constexpr int CAIRO_FILL_RULE_WINDING = 0;
constexpr int CAIRO_FILL_RULE_EVEN_ODD = 1;
constexpr int CAIRO_ANTIALIAS_NONE = 1;
constexpr int CAIRO_ANTIALIAS_GRAY = 2;
constexpr int CAIRO_FILTER_BILINEAR = 4;
constexpr int CAIRO_FILTER_NEAREST = 3;
constexpr int CAIRO_EXTEND_REPEAT = 1;
constexpr int CAIRO_EXTEND_PAD = 3;
constexpr int CAIRO_HINT_STYLE_NONE = 1;
constexpr int CAIRO_HINT_METRICS_OFF = 1;
constexpr unsigned int CAIRO_FT_SYNTHESIZE_BOLD = 1u << 0;
constexpr unsigned int CAIRO_FT_SYNTHESIZE_OBLIQUE = 1u << 1;

// FreeType opaque types
struct FT_LibraryRec_;
struct FT_FaceRec_;
using FT_Library = FT_LibraryRec_*;
using FT_Face = FT_FaceRec_*;
using FT_Error = int;
using FT_Long = long;
constexpr int FT_LOAD_NO_HINTING = 1 << 1;

// Fontconfig opaque types
struct FcConfig;
struct FcPattern;
struct FcObjectSet;
struct FcCharSet;
struct FcFontSet { int nfont; int sfont; FcPattern** fonts; };
constexpr int FcMatchPattern = 0;
constexpr int FcResultMatch = 0;
constexpr int FC_SLANT_ROMAN = 0;
constexpr int FC_SLANT_ITALIC = 100;
constexpr int FC_SLANT_OBLIQUE = 110;

// HarfBuzz opaque types & ABI-frozen structs
struct hb_blob_t;
struct hb_face_t;
struct hb_font_t;
struct hb_buffer_t;
struct hb_draw_funcs_t;
struct hb_draw_state_t {
    int path_open;
    float path_start_x, path_start_y;
    float current_x, current_y;
    uint32_t reserved[7];
};
struct hb_feature_t { uint32_t tag; uint32_t value; unsigned int start; unsigned int end; };
struct hb_glyph_info_t { uint32_t codepoint; uint32_t mask; uint32_t cluster; uint32_t var1; uint32_t var2; };
struct hb_glyph_position_t { int32_t x_advance; int32_t y_advance; int32_t x_offset; int32_t y_offset; uint32_t var; };
struct hb_font_extents_t { int32_t ascender; int32_t descender; int32_t line_gap; int32_t reserved[9]; };

constexpr int HB_MEMORY_MODE_READONLY = 1;
constexpr int HB_DIRECTION_LTR = 4;
constexpr int HB_DIRECTION_RTL = 5;
constexpr int HB_DIRECTION_TTB = 6;
constexpr int HB_BUFFER_CLUSTER_LEVEL_MONOTONE_CHARACTERS = 1;

constexpr uint32_t hb_tag(char a, char b, char c, char d) {
    return (uint32_t{static_cast<uint8_t>(a)} << 24) |
           (uint32_t{static_cast<uint8_t>(b)} << 16) |
           (uint32_t{static_cast<uint8_t>(c)} << 8) |
           uint32_t{static_cast<uint8_t>(d)};
}

// ---- Dynamic library table --------------------------------------------------

struct DynLibs {
    void* cairo = nullptr;
    void* ft = nullptr;
    void* fc = nullptr;
    void* hb = nullptr;
    void* z = nullptr;
    void* jpeg = nullptr;
    void* webp = nullptr;
    int jpeg_version = 0;
    size_t jpeg_decompress_size = 0;
    size_t jpeg_compress_size = 0;
    bool ok = false;

    // Cairo
    cairo_surface_t* (*cairo_image_surface_create)(int, int, int) = nullptr;
    cairo_surface_t* (*cairo_image_surface_create_for_data)(unsigned char*, int, int, int, int) = nullptr;
    unsigned char* (*cairo_image_surface_get_data)(cairo_surface_t*) = nullptr;
    int (*cairo_image_surface_get_stride)(cairo_surface_t*) = nullptr;
    void (*cairo_surface_flush)(cairo_surface_t*) = nullptr;
    void (*cairo_surface_mark_dirty)(cairo_surface_t*) = nullptr;
    void (*cairo_surface_destroy)(cairo_surface_t*) = nullptr;
    int (*cairo_surface_status)(cairo_surface_t*) = nullptr;
    cairo_t* (*cairo_create)(cairo_surface_t*) = nullptr;
    void (*cairo_destroy)(cairo_t*) = nullptr;
    int (*cairo_status)(cairo_t*) = nullptr;
    void (*cairo_save)(cairo_t*) = nullptr;
    void (*cairo_restore)(cairo_t*) = nullptr;
    void (*cairo_set_operator)(cairo_t*, int) = nullptr;
    void (*cairo_set_source_rgba)(cairo_t*, double, double, double, double) = nullptr;
    void (*cairo_set_source_surface)(cairo_t*, cairo_surface_t*, double, double) = nullptr;
    void (*cairo_set_source)(cairo_t*, cairo_pattern_t*) = nullptr;
    cairo_pattern_t* (*cairo_get_source)(cairo_t*) = nullptr;
    void (*cairo_paint)(cairo_t*) = nullptr;
    void (*cairo_paint_with_alpha)(cairo_t*, double) = nullptr;
    void (*cairo_new_path)(cairo_t*) = nullptr;
    void (*cairo_new_sub_path)(cairo_t*) = nullptr;
    void (*cairo_move_to)(cairo_t*, double, double) = nullptr;
    void (*cairo_line_to)(cairo_t*, double, double) = nullptr;
    void (*cairo_curve_to)(cairo_t*, double, double, double, double, double, double) = nullptr;
    void (*cairo_arc)(cairo_t*, double, double, double, double, double) = nullptr;
    void (*cairo_close_path)(cairo_t*) = nullptr;
    void (*cairo_rectangle)(cairo_t*, double, double, double, double) = nullptr;
    void (*cairo_fill)(cairo_t*) = nullptr;
    void (*cairo_clip)(cairo_t*) = nullptr;
    void (*cairo_reset_clip)(cairo_t*) = nullptr;
    void (*cairo_set_fill_rule)(cairo_t*, int) = nullptr;
    void (*cairo_set_antialias)(cairo_t*, int) = nullptr;
    void (*cairo_set_matrix)(cairo_t*, const cairo_matrix_t*) = nullptr;
    void (*cairo_identity_matrix)(cairo_t*) = nullptr;
    cairo_pattern_t* (*cairo_pattern_create_linear)(double, double, double, double) = nullptr;
    cairo_pattern_t* (*cairo_pattern_create_radial)(double, double, double, double, double, double) = nullptr;
    cairo_pattern_t* (*cairo_pattern_create_for_surface)(cairo_surface_t*) = nullptr;
    void (*cairo_pattern_add_color_stop_rgba)(cairo_pattern_t*, double, double, double, double, double) = nullptr;
    void (*cairo_pattern_set_extend)(cairo_pattern_t*, int) = nullptr;
    void (*cairo_pattern_set_filter)(cairo_pattern_t*, int) = nullptr;
    void (*cairo_pattern_set_matrix)(cairo_pattern_t*, const cairo_matrix_t*) = nullptr;
    void (*cairo_pattern_destroy)(cairo_pattern_t*) = nullptr;
    cairo_font_face_t* (*cairo_ft_font_face_create_for_ft_face)(FT_Face, int) = nullptr;
    void (*cairo_ft_font_face_set_synthesize)(cairo_font_face_t*, unsigned int) = nullptr;
    int (*cairo_font_face_set_user_data)(cairo_font_face_t*, const cairo_user_data_key_t*, void*, void (*)(void*)) = nullptr;
    void (*cairo_font_face_destroy)(cairo_font_face_t*) = nullptr;
    void (*cairo_set_font_face)(cairo_t*, cairo_font_face_t*) = nullptr;
    void (*cairo_set_font_matrix)(cairo_t*, const cairo_matrix_t*) = nullptr;
    void (*cairo_set_font_options)(cairo_t*, const cairo_font_options_t*) = nullptr;
    cairo_font_options_t* (*cairo_font_options_create)() = nullptr;
    void (*cairo_font_options_destroy)(cairo_font_options_t*) = nullptr;
    void (*cairo_font_options_set_antialias)(cairo_font_options_t*, int) = nullptr;
    void (*cairo_font_options_set_hint_style)(cairo_font_options_t*, int) = nullptr;
    void (*cairo_font_options_set_hint_metrics)(cairo_font_options_t*, int) = nullptr;
    void (*cairo_show_glyphs)(cairo_t*, const cairo_glyph_t*, int) = nullptr;

    // FreeType
    FT_Error (*FT_Init_FreeType)(FT_Library*) = nullptr;
    FT_Error (*FT_Done_FreeType)(FT_Library) = nullptr;
    FT_Error (*FT_New_Memory_Face)(FT_Library, const unsigned char*, FT_Long, FT_Long, FT_Face*) = nullptr;
    FT_Error (*FT_Done_Face)(FT_Face) = nullptr;

    // Fontconfig
    int (*FcInit)() = nullptr;
    FcConfig* (*FcConfigGetCurrent)() = nullptr;
    FcPattern* (*FcPatternCreate)() = nullptr;
    void (*FcPatternDestroy)(FcPattern*) = nullptr;
    int (*FcPatternAddString)(FcPattern*, const char*, const unsigned char*) = nullptr;
    int (*FcPatternAddInteger)(FcPattern*, const char*, int) = nullptr;
    int (*FcPatternAddCharSet)(FcPattern*, const char*, const FcCharSet*) = nullptr;
    int (*FcPatternGetString)(const FcPattern*, const char*, int, unsigned char**) = nullptr;
    int (*FcPatternGetInteger)(const FcPattern*, const char*, int, int*) = nullptr;
    int (*FcConfigSubstitute)(FcConfig*, FcPattern*, int) = nullptr;
    void (*FcDefaultSubstitute)(FcPattern*) = nullptr;
    FcPattern* (*FcFontMatch)(FcConfig*, FcPattern*, int*) = nullptr;
    FcObjectSet* (*FcObjectSetBuild)(const char*, ...) = nullptr;
    void (*FcObjectSetDestroy)(FcObjectSet*) = nullptr;
    FcFontSet* (*FcFontList)(FcConfig*, FcPattern*, FcObjectSet*) = nullptr;
    void (*FcFontSetDestroy)(FcFontSet*) = nullptr;
    FcCharSet* (*FcCharSetCreate)() = nullptr;
    void (*FcCharSetDestroy)(FcCharSet*) = nullptr;
    int (*FcCharSetAddChar)(FcCharSet*, uint32_t) = nullptr;

    // HarfBuzz
    hb_blob_t* (*hb_blob_create)(const char*, unsigned int, int, void*, void (*)(void*)) = nullptr;
    void (*hb_blob_destroy)(hb_blob_t*) = nullptr;
    const char* (*hb_blob_get_data)(hb_blob_t*, unsigned int*) = nullptr;
    unsigned int (*hb_face_count)(hb_blob_t*) = nullptr;
    hb_face_t* (*hb_face_create)(hb_blob_t*, unsigned int) = nullptr;
    void (*hb_face_destroy)(hb_face_t*) = nullptr;
    unsigned int (*hb_face_get_upem)(const hb_face_t*) = nullptr;
    hb_blob_t* (*hb_face_reference_table)(const hb_face_t*, uint32_t) = nullptr;
    hb_font_t* (*hb_font_create)(hb_face_t*) = nullptr;
    void (*hb_font_destroy)(hb_font_t*) = nullptr;
    void (*hb_font_set_scale)(hb_font_t*, int, int) = nullptr;
    void (*hb_font_set_synthetic_bold)(hb_font_t*, float, float, int) = nullptr;
    void (*hb_font_set_synthetic_slant)(hb_font_t*, float) = nullptr;
    int (*hb_font_get_nominal_glyph)(hb_font_t*, uint32_t, uint32_t*) = nullptr;
    int (*hb_font_get_h_extents)(hb_font_t*, hb_font_extents_t*) = nullptr;
    int32_t (*hb_font_get_glyph_v_advance)(hb_font_t*, uint32_t) = nullptr;
    int (*hb_font_get_glyph_v_origin)(hb_font_t*, uint32_t, int32_t*, int32_t*) = nullptr;
    int (*hb_ot_metrics_get_position_with_fallback)(hb_font_t*, uint32_t, int32_t*) = nullptr;
    unsigned int (*hb_ot_name_get_utf8)(const hb_face_t*, uint32_t, const void*, unsigned int*, char*) = nullptr;
    hb_buffer_t* (*hb_buffer_create)() = nullptr;
    void (*hb_buffer_destroy)(hb_buffer_t*) = nullptr;
    void (*hb_buffer_add_codepoints)(hb_buffer_t*, const uint32_t*, int, unsigned int, int) = nullptr;
    void (*hb_buffer_set_direction)(hb_buffer_t*, int) = nullptr;
    void (*hb_buffer_set_cluster_level)(hb_buffer_t*, int) = nullptr;
    void (*hb_buffer_guess_segment_properties)(hb_buffer_t*) = nullptr;
    void (*hb_shape)(hb_font_t*, hb_buffer_t*, const hb_feature_t*, unsigned int) = nullptr;
    hb_glyph_info_t* (*hb_buffer_get_glyph_infos)(hb_buffer_t*, unsigned int*) = nullptr;
    hb_glyph_position_t* (*hb_buffer_get_glyph_positions)(hb_buffer_t*, unsigned int*) = nullptr;
    hb_draw_funcs_t* (*hb_draw_funcs_create)() = nullptr;
    void (*hb_draw_funcs_destroy)(hb_draw_funcs_t*) = nullptr;
    void (*hb_draw_funcs_set_move_to_func)(hb_draw_funcs_t*, void (*)(hb_draw_funcs_t*, void*, hb_draw_state_t*, float, float, void*), void*, void (*)(void*)) = nullptr;
    void (*hb_draw_funcs_set_line_to_func)(hb_draw_funcs_t*, void (*)(hb_draw_funcs_t*, void*, hb_draw_state_t*, float, float, void*), void*, void (*)(void*)) = nullptr;
    void (*hb_draw_funcs_set_quadratic_to_func)(hb_draw_funcs_t*, void (*)(hb_draw_funcs_t*, void*, hb_draw_state_t*, float, float, float, float, void*), void*, void (*)(void*)) = nullptr;
    void (*hb_draw_funcs_set_cubic_to_func)(hb_draw_funcs_t*, void (*)(hb_draw_funcs_t*, void*, hb_draw_state_t*, float, float, float, float, float, float, void*), void*, void (*)(void*)) = nullptr;
    void (*hb_draw_funcs_set_close_path_func)(hb_draw_funcs_t*, void (*)(hb_draw_funcs_t*, void*, hb_draw_state_t*, void*), void*, void (*)(void*)) = nullptr;
    void (*hb_font_draw_glyph)(hb_font_t*, uint32_t, hb_draw_funcs_t*, void*) = nullptr;

    // Zlib
    fg_unix::ZlibFuncs zlib{};

    // libjpeg
    void* (*jpeg_std_error)(void*) = nullptr;
    void (*jpeg_CreateDecompress)(void*, int, size_t) = nullptr;
    void (*jpeg_destroy_decompress)(void*) = nullptr;
    void (*jpeg_mem_src)(void*, const unsigned char*, unsigned long) = nullptr;
    int (*jpeg_read_header)(void*, int) = nullptr;
    int (*jpeg_start_decompress)(void*) = nullptr;
    unsigned int (*jpeg_read_scanlines)(void*, unsigned char**, unsigned int) = nullptr;
    int (*jpeg_finish_decompress)(void*) = nullptr;
    void (*jpeg_CreateCompress)(void*, int, size_t) = nullptr;
    void (*jpeg_destroy_compress)(void*) = nullptr;
    void (*jpeg_mem_dest)(void*, unsigned char**, unsigned long*) = nullptr;
    void (*jpeg_set_defaults)(void*) = nullptr;
    void (*jpeg_set_quality)(void*, int, int) = nullptr;
    void (*jpeg_start_compress)(void*, int) = nullptr;
    unsigned int (*jpeg_write_scanlines)(void*, unsigned char**, unsigned int) = nullptr;
    void (*jpeg_finish_compress)(void*) = nullptr;

    // libwebp (optional)
    int (*WebPGetInfo)(const uint8_t*, size_t, int*, int*) = nullptr;
    uint8_t* (*WebPDecodeBGRAInto)(const uint8_t*, size_t, uint8_t*, size_t, int) = nullptr;
};

template <typename Fn>
bool load_sym(void* lib, const char* name, Fn& out) {
    if (!lib) return false;
    void* sym = dlsym(lib, name);
    if (!sym) return false;
    std::memcpy(&out, &sym, sizeof(out));
    return true;
}

const DynLibs& libs() {
    static const DynLibs inst = []() {
        DynLibs l{};
        l.cairo = dlopen("libcairo.so.2", RTLD_LAZY | RTLD_LOCAL);
        l.ft = dlopen("libfreetype.so.6", RTLD_LAZY | RTLD_LOCAL);
        l.fc = dlopen("libfontconfig.so.1", RTLD_LAZY | RTLD_LOCAL);
        l.hb = dlopen("libharfbuzz.so.0", RTLD_LAZY | RTLD_LOCAL);
        l.z = dlopen("libz.so.1", RTLD_LAZY | RTLD_LOCAL);

        l.jpeg = dlopen("libjpeg.so.8", RTLD_LAZY | RTLD_LOCAL);
        if (l.jpeg) {
            l.jpeg_version = 80;
            l.jpeg_decompress_size = 0x290;
            l.jpeg_compress_size = 0x248;
        } else {
            l.jpeg = dlopen("libjpeg.so.62", RTLD_LAZY | RTLD_LOCAL);
            if (l.jpeg) {
                l.jpeg_version = 62;
                l.jpeg_decompress_size = 0x270;
                l.jpeg_compress_size = 0x228;
            }
        }
        l.webp = dlopen("libwebp.so.7", RTLD_LAZY | RTLD_LOCAL);
        if (!l.webp) l.webp = dlopen("libwebp.so.6", RTLD_LAZY | RTLD_LOCAL);

        bool good = true;
        good &= load_sym(l.cairo, "cairo_image_surface_create", l.cairo_image_surface_create);
        good &= load_sym(l.cairo, "cairo_image_surface_create_for_data", l.cairo_image_surface_create_for_data);
        good &= load_sym(l.cairo, "cairo_image_surface_get_data", l.cairo_image_surface_get_data);
        good &= load_sym(l.cairo, "cairo_image_surface_get_stride", l.cairo_image_surface_get_stride);
        good &= load_sym(l.cairo, "cairo_surface_flush", l.cairo_surface_flush);
        good &= load_sym(l.cairo, "cairo_surface_mark_dirty", l.cairo_surface_mark_dirty);
        good &= load_sym(l.cairo, "cairo_surface_destroy", l.cairo_surface_destroy);
        good &= load_sym(l.cairo, "cairo_surface_status", l.cairo_surface_status);
        good &= load_sym(l.cairo, "cairo_create", l.cairo_create);
        good &= load_sym(l.cairo, "cairo_destroy", l.cairo_destroy);
        good &= load_sym(l.cairo, "cairo_status", l.cairo_status);
        good &= load_sym(l.cairo, "cairo_save", l.cairo_save);
        good &= load_sym(l.cairo, "cairo_restore", l.cairo_restore);
        good &= load_sym(l.cairo, "cairo_set_operator", l.cairo_set_operator);
        good &= load_sym(l.cairo, "cairo_set_source_rgba", l.cairo_set_source_rgba);
        good &= load_sym(l.cairo, "cairo_set_source_surface", l.cairo_set_source_surface);
        good &= load_sym(l.cairo, "cairo_set_source", l.cairo_set_source);
        good &= load_sym(l.cairo, "cairo_get_source", l.cairo_get_source);
        good &= load_sym(l.cairo, "cairo_paint", l.cairo_paint);
        good &= load_sym(l.cairo, "cairo_paint_with_alpha", l.cairo_paint_with_alpha);
        good &= load_sym(l.cairo, "cairo_new_path", l.cairo_new_path);
        good &= load_sym(l.cairo, "cairo_new_sub_path", l.cairo_new_sub_path);
        good &= load_sym(l.cairo, "cairo_move_to", l.cairo_move_to);
        good &= load_sym(l.cairo, "cairo_line_to", l.cairo_line_to);
        good &= load_sym(l.cairo, "cairo_curve_to", l.cairo_curve_to);
        good &= load_sym(l.cairo, "cairo_arc", l.cairo_arc);
        good &= load_sym(l.cairo, "cairo_close_path", l.cairo_close_path);
        good &= load_sym(l.cairo, "cairo_rectangle", l.cairo_rectangle);
        good &= load_sym(l.cairo, "cairo_fill", l.cairo_fill);
        good &= load_sym(l.cairo, "cairo_clip", l.cairo_clip);
        good &= load_sym(l.cairo, "cairo_reset_clip", l.cairo_reset_clip);
        good &= load_sym(l.cairo, "cairo_set_fill_rule", l.cairo_set_fill_rule);
        good &= load_sym(l.cairo, "cairo_set_antialias", l.cairo_set_antialias);
        good &= load_sym(l.cairo, "cairo_set_matrix", l.cairo_set_matrix);
        good &= load_sym(l.cairo, "cairo_identity_matrix", l.cairo_identity_matrix);
        good &= load_sym(l.cairo, "cairo_pattern_create_linear", l.cairo_pattern_create_linear);
        good &= load_sym(l.cairo, "cairo_pattern_create_radial", l.cairo_pattern_create_radial);
        good &= load_sym(l.cairo, "cairo_pattern_create_for_surface", l.cairo_pattern_create_for_surface);
        good &= load_sym(l.cairo, "cairo_pattern_add_color_stop_rgba", l.cairo_pattern_add_color_stop_rgba);
        good &= load_sym(l.cairo, "cairo_pattern_set_extend", l.cairo_pattern_set_extend);
        good &= load_sym(l.cairo, "cairo_pattern_set_filter", l.cairo_pattern_set_filter);
        good &= load_sym(l.cairo, "cairo_pattern_set_matrix", l.cairo_pattern_set_matrix);
        good &= load_sym(l.cairo, "cairo_pattern_destroy", l.cairo_pattern_destroy);
        good &= load_sym(l.cairo, "cairo_ft_font_face_create_for_ft_face", l.cairo_ft_font_face_create_for_ft_face);
        load_sym(l.cairo, "cairo_ft_font_face_set_synthesize", l.cairo_ft_font_face_set_synthesize);
        good &= load_sym(l.cairo, "cairo_font_face_set_user_data", l.cairo_font_face_set_user_data);
        good &= load_sym(l.cairo, "cairo_font_face_destroy", l.cairo_font_face_destroy);
        good &= load_sym(l.cairo, "cairo_set_font_face", l.cairo_set_font_face);
        good &= load_sym(l.cairo, "cairo_set_font_matrix", l.cairo_set_font_matrix);
        good &= load_sym(l.cairo, "cairo_set_font_options", l.cairo_set_font_options);
        good &= load_sym(l.cairo, "cairo_font_options_create", l.cairo_font_options_create);
        good &= load_sym(l.cairo, "cairo_font_options_destroy", l.cairo_font_options_destroy);
        good &= load_sym(l.cairo, "cairo_font_options_set_antialias", l.cairo_font_options_set_antialias);
        good &= load_sym(l.cairo, "cairo_font_options_set_hint_style", l.cairo_font_options_set_hint_style);
        good &= load_sym(l.cairo, "cairo_font_options_set_hint_metrics", l.cairo_font_options_set_hint_metrics);
        good &= load_sym(l.cairo, "cairo_show_glyphs", l.cairo_show_glyphs);

        good &= load_sym(l.ft, "FT_Init_FreeType", l.FT_Init_FreeType);
        good &= load_sym(l.ft, "FT_Done_FreeType", l.FT_Done_FreeType);
        good &= load_sym(l.ft, "FT_New_Memory_Face", l.FT_New_Memory_Face);
        good &= load_sym(l.ft, "FT_Done_Face", l.FT_Done_Face);

        good &= load_sym(l.fc, "FcInit", l.FcInit);
        good &= load_sym(l.fc, "FcConfigGetCurrent", l.FcConfigGetCurrent);
        good &= load_sym(l.fc, "FcPatternCreate", l.FcPatternCreate);
        good &= load_sym(l.fc, "FcPatternDestroy", l.FcPatternDestroy);
        good &= load_sym(l.fc, "FcPatternAddString", l.FcPatternAddString);
        good &= load_sym(l.fc, "FcPatternAddInteger", l.FcPatternAddInteger);
        good &= load_sym(l.fc, "FcPatternAddCharSet", l.FcPatternAddCharSet);
        good &= load_sym(l.fc, "FcPatternGetString", l.FcPatternGetString);
        good &= load_sym(l.fc, "FcPatternGetInteger", l.FcPatternGetInteger);
        good &= load_sym(l.fc, "FcConfigSubstitute", l.FcConfigSubstitute);
        good &= load_sym(l.fc, "FcDefaultSubstitute", l.FcDefaultSubstitute);
        good &= load_sym(l.fc, "FcFontMatch", l.FcFontMatch);
        good &= load_sym(l.fc, "FcObjectSetBuild", l.FcObjectSetBuild);
        good &= load_sym(l.fc, "FcObjectSetDestroy", l.FcObjectSetDestroy);
        good &= load_sym(l.fc, "FcFontList", l.FcFontList);
        good &= load_sym(l.fc, "FcFontSetDestroy", l.FcFontSetDestroy);
        good &= load_sym(l.fc, "FcCharSetCreate", l.FcCharSetCreate);
        good &= load_sym(l.fc, "FcCharSetDestroy", l.FcCharSetDestroy);
        good &= load_sym(l.fc, "FcCharSetAddChar", l.FcCharSetAddChar);

        good &= load_sym(l.hb, "hb_blob_create", l.hb_blob_create);
        good &= load_sym(l.hb, "hb_blob_destroy", l.hb_blob_destroy);
        good &= load_sym(l.hb, "hb_blob_get_data", l.hb_blob_get_data);
        good &= load_sym(l.hb, "hb_face_count", l.hb_face_count);
        good &= load_sym(l.hb, "hb_face_create", l.hb_face_create);
        good &= load_sym(l.hb, "hb_face_destroy", l.hb_face_destroy);
        good &= load_sym(l.hb, "hb_face_get_upem", l.hb_face_get_upem);
        good &= load_sym(l.hb, "hb_face_reference_table", l.hb_face_reference_table);
        good &= load_sym(l.hb, "hb_font_create", l.hb_font_create);
        good &= load_sym(l.hb, "hb_font_destroy", l.hb_font_destroy);
        good &= load_sym(l.hb, "hb_font_set_scale", l.hb_font_set_scale);
        load_sym(l.hb, "hb_font_set_synthetic_bold", l.hb_font_set_synthetic_bold);
        load_sym(l.hb, "hb_font_set_synthetic_slant", l.hb_font_set_synthetic_slant);
        good &= load_sym(l.hb, "hb_font_get_nominal_glyph", l.hb_font_get_nominal_glyph);
        good &= load_sym(l.hb, "hb_font_get_h_extents", l.hb_font_get_h_extents);
        good &= load_sym(l.hb, "hb_font_get_glyph_v_advance", l.hb_font_get_glyph_v_advance);
        good &= load_sym(l.hb, "hb_font_get_glyph_v_origin", l.hb_font_get_glyph_v_origin);
        load_sym(l.hb, "hb_ot_metrics_get_position_with_fallback", l.hb_ot_metrics_get_position_with_fallback);
        load_sym(l.hb, "hb_ot_name_get_utf8", l.hb_ot_name_get_utf8);
        good &= load_sym(l.hb, "hb_buffer_create", l.hb_buffer_create);
        good &= load_sym(l.hb, "hb_buffer_destroy", l.hb_buffer_destroy);
        good &= load_sym(l.hb, "hb_buffer_add_codepoints", l.hb_buffer_add_codepoints);
        good &= load_sym(l.hb, "hb_buffer_set_direction", l.hb_buffer_set_direction);
        good &= load_sym(l.hb, "hb_buffer_set_cluster_level", l.hb_buffer_set_cluster_level);
        good &= load_sym(l.hb, "hb_buffer_guess_segment_properties", l.hb_buffer_guess_segment_properties);
        good &= load_sym(l.hb, "hb_shape", l.hb_shape);
        good &= load_sym(l.hb, "hb_buffer_get_glyph_infos", l.hb_buffer_get_glyph_infos);
        good &= load_sym(l.hb, "hb_buffer_get_glyph_positions", l.hb_buffer_get_glyph_positions);
        load_sym(l.hb, "hb_draw_funcs_create", l.hb_draw_funcs_create);
        load_sym(l.hb, "hb_draw_funcs_destroy", l.hb_draw_funcs_destroy);
        load_sym(l.hb, "hb_draw_funcs_set_move_to_func", l.hb_draw_funcs_set_move_to_func);
        load_sym(l.hb, "hb_draw_funcs_set_line_to_func", l.hb_draw_funcs_set_line_to_func);
        load_sym(l.hb, "hb_draw_funcs_set_quadratic_to_func", l.hb_draw_funcs_set_quadratic_to_func);
        load_sym(l.hb, "hb_draw_funcs_set_cubic_to_func", l.hb_draw_funcs_set_cubic_to_func);
        load_sym(l.hb, "hb_draw_funcs_set_close_path_func", l.hb_draw_funcs_set_close_path_func);
        load_sym(l.hb, "hb_font_draw_glyph", l.hb_font_draw_glyph);

        load_sym(l.z, "compress2", l.zlib.compress2);
        load_sym(l.z, "uncompress", l.zlib.uncompress);

        if (l.jpeg) {
            load_sym(l.jpeg, "jpeg_std_error", l.jpeg_std_error);
            load_sym(l.jpeg, "jpeg_CreateDecompress", l.jpeg_CreateDecompress);
            load_sym(l.jpeg, "jpeg_destroy_decompress", l.jpeg_destroy_decompress);
            load_sym(l.jpeg, "jpeg_mem_src", l.jpeg_mem_src);
            load_sym(l.jpeg, "jpeg_read_header", l.jpeg_read_header);
            load_sym(l.jpeg, "jpeg_start_decompress", l.jpeg_start_decompress);
            load_sym(l.jpeg, "jpeg_read_scanlines", l.jpeg_read_scanlines);
            load_sym(l.jpeg, "jpeg_finish_decompress", l.jpeg_finish_decompress);
            load_sym(l.jpeg, "jpeg_CreateCompress", l.jpeg_CreateCompress);
            load_sym(l.jpeg, "jpeg_destroy_compress", l.jpeg_destroy_compress);
            load_sym(l.jpeg, "jpeg_mem_dest", l.jpeg_mem_dest);
            load_sym(l.jpeg, "jpeg_set_defaults", l.jpeg_set_defaults);
            load_sym(l.jpeg, "jpeg_set_quality", l.jpeg_set_quality);
            load_sym(l.jpeg, "jpeg_start_compress", l.jpeg_start_compress);
            load_sym(l.jpeg, "jpeg_write_scanlines", l.jpeg_write_scanlines);
            load_sym(l.jpeg, "jpeg_finish_compress", l.jpeg_finish_compress);
        }

        if (l.webp) {
            load_sym(l.webp, "WebPGetInfo", l.WebPGetInfo);
            load_sym(l.webp, "WebPDecodeBGRAInto", l.WebPDecodeBGRAInto);
        }

        l.ok = good;
        return l;
    }();
    return inst;
}

// ---- Process-wide FreeType library (mutex-protected for face create/free) ---

struct FtGlobal {
    std::mutex mu;
    FT_Library lib = nullptr;
    bool init_done = false;
};

FtGlobal& ft_global() {
    static FtGlobal g;
    return g;
}

bool ensure_ft_init() {
    auto& g = ft_global();
    std::lock_guard<std::mutex> lock(g.mu);
    if (!g.init_done) {
        const auto& l = libs();
        if (!l.ok) return false;
        if (l.FT_Init_FreeType(&g.lib) != 0) return false;
        l.FcInit();
        g.init_done = true;
    }
    return g.lib != nullptr;
}

// ---- String helpers ---------------------------------------------------------

std::string ascii_lower(std::string s) {
    for (char& c : s) {
        if (c >= 'A' && c <= 'Z') c = static_cast<char>(c - 'A' + 'a');
    }
    return s;
}

std::string trim_family(const FgStr& s) {
    if (!s.ptr || s.len == 0 || s.len > 256) return {};
    size_t a = 0, b = s.len;
    auto is_ws = [](unsigned char c) { return c == ' ' || (c >= 0x09 && c <= 0x0D); };
    while (a < b && is_ws(static_cast<unsigned char>(s.ptr[a]))) ++a;
    while (b > a && is_ws(static_cast<unsigned char>(s.ptr[b - 1]))) --b;
    std::string out;
    out.reserve(b - a);
    for (size_t i = a; i < b; ++i) {
        if (s.ptr[i] != '\0') out.push_back(s.ptr[i]);
    }
    return out;
}

// ---- Shared font face data (immutable bytes + HarfBuzz face + Cairo FT face) -

struct FontBytes {
    std::vector<uint8_t> data;
    std::string key;
    uint64_t original_size = 0;
    bool was_packed = false;
};

struct CairoFtHolder {
    std::shared_ptr<FontBytes> bytes;
    FT_Face ft_face = nullptr;
};

cairo_user_data_key_t kCairoFtKey{};

void destroy_cairo_ft_holder(void* ptr) {
    auto* holder = static_cast<CairoFtHolder*>(ptr);
    if (!holder) return;
    if (holder->ft_face) {
        auto& g = ft_global();
        std::lock_guard<std::mutex> lock(g.mu);
        libs().FT_Done_Face(holder->ft_face);
    }
    delete holder;
}

struct FontFaceData {
    std::shared_ptr<FontBytes> bytes;
    uint32_t face_index = 0;
    std::string family;
    uint16_t weight = 400;
    uint8_t style = FG_STYLE_NORMAL;
    hb_blob_t* hb_blob = nullptr;
    hb_face_t* hb_face = nullptr;
    hb_font_t* hb_font = nullptr;  // unscaled (scale = upem)
    uint32_t upem = 1000;
    bool has_vmtx = false;

    ~FontFaceData() {
        const auto& l = libs();
        if (hb_font) l.hb_font_destroy(hb_font);
        if (hb_face) l.hb_face_destroy(hb_face);
        if (hb_blob) l.hb_blob_destroy(hb_blob);
    }

    cairo_font_face_t* create_cairo_face(bool synth_bold, bool synth_oblique) const {
        const auto& l = libs();
        if (!bytes || bytes->data.empty() || !ensure_ft_init()) return nullptr;
        FT_Face ft_face = nullptr;
        {
            auto& g = ft_global();
            std::lock_guard<std::mutex> lock(g.mu);
            const FT_Error err = l.FT_New_Memory_Face(
                g.lib, bytes->data.data(), static_cast<FT_Long>(bytes->data.size()),
                static_cast<FT_Long>(face_index), &ft_face);
            if (err != 0 || !ft_face) return nullptr;
        }
        cairo_font_face_t* ff = l.cairo_ft_font_face_create_for_ft_face(ft_face, FT_LOAD_NO_HINTING);
        if (!ff) {
            auto& g = ft_global();
            std::lock_guard<std::mutex> lock(g.mu);
            l.FT_Done_Face(ft_face);
            return nullptr;
        }
        auto* holder = new CairoFtHolder{bytes, ft_face};
        if (l.cairo_font_face_set_user_data(ff, &kCairoFtKey, holder, destroy_cairo_ft_holder) != 0) {
            destroy_cairo_ft_holder(holder);
            l.cairo_font_face_destroy(ff);
            return nullptr;
        }
        if (l.cairo_ft_font_face_set_synthesize) {
            unsigned int synth = 0;
            if (synth_bold) synth |= CAIRO_FT_SYNTHESIZE_BOLD;
            if (synth_oblique) synth |= CAIRO_FT_SYNTHESIZE_OBLIQUE;
            if (synth) l.cairo_ft_font_face_set_synthesize(ff, synth);
        }
        return ff;
    }
};

std::string read_hb_family_name(hb_face_t* face) {
    const auto& l = libs();
    if (!l.hb_ot_name_get_utf8) return {};
    for (uint32_t name_id : {16u, 1u}) {
        unsigned int len = 256;
        char buf[256];
        const unsigned int got = l.hb_ot_name_get_utf8(face, name_id, nullptr, &len, buf);
        if (got > 0 && len > 0) {
            return std::string(buf, std::min<size_t>(len, sizeof(buf) - 1));
        }
    }
    return {};
}

void read_os2_weight_style(hb_face_t* face, uint16_t* out_weight, uint8_t* out_style) {
    *out_weight = 400;
    *out_style = FG_STYLE_NORMAL;
    const auto& l = libs();
    hb_blob_t* os2 = l.hb_face_reference_table(face, hb_tag('O', 'S', '/', '2'));
    if (!os2) return;
    unsigned int len = 0;
    const char* raw = l.hb_blob_get_data(os2, &len);
    const auto* d = reinterpret_cast<const uint8_t*>(raw);
    if (d && len >= 64) {
        const uint16_t w = fg_unix::read_be16(d + 4);
        if (w >= 1 && w <= 999) *out_weight = w;
        const uint16_t sel = fg_unix::read_be16(d + 62);
        if (sel & 0x0001u) *out_style = FG_STYLE_ITALIC;
        else if (sel & 0x0200u) *out_style = FG_STYLE_OBLIQUE;
    }
    l.hb_blob_destroy(os2);
}

std::shared_ptr<FontFaceData> build_face_data(const std::shared_ptr<FontBytes>& bytes,
                                              uint32_t face_index,
                                              const std::string& fallback_family = {}) {
    const auto& l = libs();
    if (!bytes || bytes->data.empty()) return nullptr;
    hb_blob_t* blob = l.hb_blob_create(
        reinterpret_cast<const char*>(bytes->data.data()),
        static_cast<unsigned int>(bytes->data.size()),
        HB_MEMORY_MODE_READONLY, nullptr, nullptr);
    if (!blob) return nullptr;
    hb_face_t* face = l.hb_face_create(blob, face_index);
    if (!face) {
        l.hb_blob_destroy(blob);
        return nullptr;
    }
    const unsigned int upem = l.hb_face_get_upem(face);
    if (upem == 0) {
        l.hb_face_destroy(face);
        l.hb_blob_destroy(blob);
        return nullptr;
    }
    hb_font_t* font = l.hb_font_create(face);
    if (!font) {
        l.hb_face_destroy(face);
        l.hb_blob_destroy(blob);
        return nullptr;
    }
    l.hb_font_set_scale(font, static_cast<int>(upem), static_cast<int>(upem));

    auto out = std::make_shared<FontFaceData>();
    out->bytes = bytes;
    out->face_index = face_index;
    out->hb_blob = blob;
    out->hb_face = face;
    out->hb_font = font;
    out->upem = upem;
    out->family = read_hb_family_name(face);
    if (out->family.empty()) out->family = fallback_family;
    read_os2_weight_style(face, &out->weight, &out->style);

    hb_blob_t* vmtx = l.hb_face_reference_table(face, hb_tag('v', 'm', 't', 'x'));
    if (vmtx) {
        unsigned int vlen = 0;
        l.hb_blob_get_data(vmtx, &vlen);
        out->has_vmtx = (vlen > 0);
        l.hb_blob_destroy(vmtx);
    }
    return out;
}

FgFontMetrics compute_font_metrics(const FontFaceData& face, float size) {
    FgFontMetrics m{};
    if (size <= 0.0f || face.upem == 0u || !face.hb_face) return m;
    const auto& l = libs();
    const double em = static_cast<double>(face.upem);
    auto px = [&](double units) -> float { return static_cast<float>(units * size / em); };

    int16_t hhea_asc = 0, hhea_desc = 0, hhea_gap = 0;
    bool has_hhea = false;
    if (hb_blob_t* b = l.hb_face_reference_table(face.hb_face, hb_tag('h', 'h', 'e', 'a'))) {
        unsigned int len = 0;
        const auto* d = reinterpret_cast<const uint8_t*>(l.hb_blob_get_data(b, &len));
        if (d && len >= 10) {
            hhea_asc = static_cast<int16_t>(fg_unix::read_be16(d + 4));
            hhea_desc = static_cast<int16_t>(fg_unix::read_be16(d + 6));
            hhea_gap = static_cast<int16_t>(fg_unix::read_be16(d + 8));
            has_hhea = true;
        }
        l.hb_blob_destroy(b);
    }

    bool has_os2 = false;
    uint16_t os2_ver = 0, os2_sel = 0, win_asc = 0, win_desc = 0;
    int16_t typo_asc = 0, typo_desc = 0, typo_gap = 0;
    int16_t strike_pos = 0, strike_size = 0, x_h = 0, cap_h = 0;
    if (hb_blob_t* b = l.hb_face_reference_table(face.hb_face, hb_tag('O', 'S', '/', '2'))) {
        unsigned int len = 0;
        const auto* d = reinterpret_cast<const uint8_t*>(l.hb_blob_get_data(b, &len));
        if (d && len >= 78) {
            has_os2 = true;
            os2_ver = fg_unix::read_be16(d + 0);
            strike_size = static_cast<int16_t>(fg_unix::read_be16(d + 26));
            strike_pos = static_cast<int16_t>(fg_unix::read_be16(d + 28));
            os2_sel = fg_unix::read_be16(d + 62);
            typo_asc = static_cast<int16_t>(fg_unix::read_be16(d + 68));
            typo_desc = static_cast<int16_t>(fg_unix::read_be16(d + 70));
            typo_gap = static_cast<int16_t>(fg_unix::read_be16(d + 72));
            win_asc = fg_unix::read_be16(d + 74);
            win_desc = fg_unix::read_be16(d + 76);
            if (os2_ver >= 2 && len >= 90) {
                x_h = static_cast<int16_t>(fg_unix::read_be16(d + 86));
                cap_h = static_cast<int16_t>(fg_unix::read_be16(d + 88));
            }
        }
        l.hb_blob_destroy(b);
    }

    int16_t ul_pos = 0, ul_thick = 0;
    if (hb_blob_t* b = l.hb_face_reference_table(face.hb_face, hb_tag('p', 'o', 's', 't'))) {
        unsigned int len = 0;
        const auto* d = reinterpret_cast<const uint8_t*>(l.hb_blob_get_data(b, &len));
        if (d && len >= 12) {
            ul_pos = static_cast<int16_t>(fg_unix::read_be16(d + 8));
            ul_thick = static_cast<int16_t>(fg_unix::read_be16(d + 10));
        }
        l.hb_blob_destroy(b);
    }

    double asc = 0.0, desc = 0.0, gap = 0.0;
    if (has_os2 && (os2_sel & 0x0080u) && (typo_asc != 0 || typo_desc != 0)) {
        asc = typo_asc;
        desc = -static_cast<double>(typo_desc);
        gap = std::max(0.0, static_cast<double>(typo_gap));
    } else if (has_os2 && (win_asc > 0 || win_desc > 0)) {
        asc = win_asc;
        desc = win_desc;
        if (has_hhea) {
            const double hhea_total = static_cast<double>(hhea_asc) - static_cast<double>(hhea_desc) +
                                      static_cast<double>(hhea_gap);
            gap = std::max(0.0, hhea_total - (asc + desc));
        }
    } else if (has_hhea) {
        asc = hhea_asc;
        desc = -static_cast<double>(hhea_desc);
        gap = std::max(0.0, static_cast<double>(hhea_gap));
    } else {
        asc = em * 0.8;
        desc = em * 0.2;
        gap = 0.0;
    }

    m.ascent = std::max(0.0f, px(asc));
    m.descent = std::max(0.0f, px(desc));
    m.line_gap = std::max(0.0f, px(gap));

    m.x_height = (x_h > 0) ? px(x_h) : (size * 0.5f);
    if (cap_h > 0) {
        m.cap_height = px(cap_h);
    } else {
        m.cap_height = std::min(m.ascent * 0.9f, std::max(m.x_height * 1.35f, size * 0.7f));
    }
    if (m.x_height >= m.cap_height && m.cap_height > 0.0f) {
        m.x_height = m.cap_height * 0.72f;
    }
    if (m.cap_height >= m.ascent && m.ascent > 0.0f) {
        m.cap_height = m.ascent * 0.85f;
        if (m.x_height >= m.cap_height) m.x_height = m.cap_height * 0.72f;
    }

    m.underline_offset = (ul_pos != 0) ? std::max(0.5f, -px(ul_pos)) : std::max(1.0f, m.descent * 0.45f);
    m.underline_thickness = (ul_thick > 0) ? px(ul_thick) : std::max(1.0f, size / 16.0f);
    m.strikethrough_offset = (strike_pos > 0) ? -px(strike_pos) : -(m.x_height * 0.6f);
    m.strikethrough_thickness = (strike_size > 0) ? px(strike_size) : std::max(1.0f, size / 16.0f);
    return m;
}

// ---- Process-wide font cache & Fontconfig resolution ------------------------

struct SystemFontCache {
    std::mutex mu;
    bool families_loaded = false;
    std::unordered_set<std::string> installed_lower;
    std::unordered_map<std::string, std::shared_ptr<FontBytes>> file_cache;
    std::unordered_map<std::string, std::shared_ptr<FontFaceData>> face_cache;
    std::unordered_map<uint32_t, std::shared_ptr<FontFaceData>> fallback_cache;

    // Library font file cache + stats
    std::unordered_map<std::string, std::weak_ptr<FontBytes>> lib_files;
    std::vector<std::shared_ptr<FontBytes>> unused_files;
    FgFontCacheStats stats{};
    uint64_t default_glyph_budget = FG_DEFAULT_GLYPH_BUDGET;

    SystemFontCache() { stats.file_budget = uint64_t{8} << 20; }
};

SystemFontCache& font_cache() {
    static SystemFontCache c;
    return c;
}

void ensure_installed_families_locked(SystemFontCache& fc) {
    if (fc.families_loaded) return;
    fc.families_loaded = true;
    if (!ensure_ft_init()) return;
    const auto& l = libs();
    FcPattern* pat = l.FcPatternCreate();
    FcObjectSet* os = l.FcObjectSetBuild("family", static_cast<const char*>(nullptr));
    if (pat && os) {
        FcFontSet* fs = l.FcFontList(l.FcConfigGetCurrent(), pat, os);
        if (fs) {
            for (int i = 0; i < fs->nfont; ++i) {
                unsigned char* fam = nullptr;
                for (int k = 0; l.FcPatternGetString(fs->fonts[i], "family", k, &fam) == FcResultMatch; ++k) {
                    if (fam) fc.installed_lower.insert(ascii_lower(reinterpret_cast<const char*>(fam)));
                }
            }
            l.FcFontSetDestroy(fs);
        }
    }
    if (os) l.FcObjectSetDestroy(os);
    if (pat) l.FcPatternDestroy(pat);
}

std::shared_ptr<FontFaceData> load_system_face_from_file(const std::string& path, int index,
                                                         const std::string& family_hint) {
    auto& fc = font_cache();
    const std::string fkey = path + "#" + std::to_string(index);
    {
        std::lock_guard<std::mutex> lock(fc.mu);
        auto it = fc.face_cache.find(fkey);
        if (it != fc.face_cache.end()) return it->second;
    }
    std::shared_ptr<FontBytes> fb;
    {
        std::lock_guard<std::mutex> lock(fc.mu);
        auto it = fc.file_cache.find(path);
        if (it != fc.file_cache.end()) fb = it->second;
    }
    if (!fb) {
        std::ifstream ifs(path, std::ios::binary | std::ios::ate);
        if (!ifs) return nullptr;
        const std::streamsize sz = ifs.tellg();
        if (sz <= 0 || static_cast<uint64_t>(sz) > FG_MAX_FONT_BYTES) return nullptr;
        ifs.seekg(0, std::ios::beg);
        auto created = std::make_shared<FontBytes>();
        created->data.resize(static_cast<size_t>(sz));
        if (!ifs.read(reinterpret_cast<char*>(created->data.data()), sz)) return nullptr;
        created->original_size = created->data.size();
        std::lock_guard<std::mutex> lock(fc.mu);
        auto& slot = fc.file_cache[path];
        if (!slot) slot = created;
        fb = slot;
    }
    auto face = build_face_data(fb, static_cast<uint32_t>(std::max(0, index)), family_hint);
    if (!face) return nullptr;
    std::lock_guard<std::mutex> lock(fc.mu);
    fc.face_cache[fkey] = face;
    return face;
}

int css_weight_to_fc(uint16_t weight) {
    if (weight <= 150) return 0;    // FC_WEIGHT_THIN
    if (weight <= 250) return 40;   // FC_WEIGHT_EXTRALIGHT
    if (weight <= 350) return 50;   // FC_WEIGHT_LIGHT
    if (weight <= 450) return 80;   // FC_WEIGHT_REGULAR
    if (weight <= 550) return 100;  // FC_WEIGHT_MEDIUM
    if (weight <= 650) return 180;  // FC_WEIGHT_SEMIBOLD
    if (weight <= 750) return 200;  // FC_WEIGHT_BOLD
    if (weight <= 850) return 205;  // FC_WEIGHT_EXTRABOLD
    return 210;                     // FC_WEIGHT_BLACK
}

int css_stretch_to_fc(uint8_t stretch) {
    switch (stretch) {
        case 1: return 50;
        case 2: return 63;
        case 3: return 75;
        case 4: return 87;
        case 6: return 113;
        case 7: return 125;
        case 8: return 150;
        case 9: return 200;
        default: return 100;
    }
}

std::shared_ptr<FontFaceData> match_fc_family(const std::string& family, uint16_t weight,
                                              bool italic, uint8_t stretch = 5) {
    if (!ensure_ft_init()) return nullptr;
    const auto& l = libs();
    FcPattern* pat = l.FcPatternCreate();
    if (!pat) return nullptr;
    l.FcPatternAddString(pat, "family", reinterpret_cast<const unsigned char*>(family.c_str()));
    l.FcPatternAddInteger(pat, "weight", css_weight_to_fc(weight));
    l.FcPatternAddInteger(pat, "slant", italic ? FC_SLANT_ITALIC : FC_SLANT_ROMAN);
    if (stretch != 0 && stretch != 5) {
        l.FcPatternAddInteger(pat, "width", css_stretch_to_fc(stretch));
    }
    l.FcConfigSubstitute(l.FcConfigGetCurrent(), pat, FcMatchPattern);
    l.FcDefaultSubstitute(pat);
    int res = 0;
    FcPattern* match = l.FcFontMatch(l.FcConfigGetCurrent(), pat, &res);
    l.FcPatternDestroy(pat);
    if (!match) return nullptr;
    unsigned char* file = nullptr;
    unsigned char* fam = nullptr;
    int index = 0;
    std::shared_ptr<FontFaceData> out;
    if (l.FcPatternGetString(match, "file", 0, &file) == FcResultMatch && file) {
        l.FcPatternGetInteger(match, "index", 0, &index);
        std::string fam_str;
        if (l.FcPatternGetString(match, "family", 0, &fam) == FcResultMatch && fam) {
            fam_str = reinterpret_cast<const char*>(fam);
        }
        out = load_system_face_from_file(reinterpret_cast<const char*>(file), index, fam_str);
    }
    l.FcPatternDestroy(match);
    return out;
}

std::shared_ptr<FontFaceData> fallback_face_for_codepoint(uint32_t cp, uint16_t weight, bool italic) {
    auto& fc = font_cache();
    const uint32_t key = cp;
    {
        std::lock_guard<std::mutex> lock(fc.mu);
        auto it = fc.fallback_cache.find(key);
        if (it != fc.fallback_cache.end()) return it->second;
    }
    if (!ensure_ft_init()) return nullptr;
    const auto& l = libs();
    FcPattern* pat = l.FcPatternCreate();
    FcCharSet* cs = l.FcCharSetCreate();
    if (!pat || !cs) {
        if (cs) l.FcCharSetDestroy(cs);
        if (pat) l.FcPatternDestroy(pat);
        return nullptr;
    }
    l.FcCharSetAddChar(cs, cp);
    l.FcPatternAddCharSet(pat, "charset", cs);
    l.FcPatternAddInteger(pat, "weight", css_weight_to_fc(weight));
    l.FcPatternAddInteger(pat, "slant", italic ? FC_SLANT_ITALIC : FC_SLANT_ROMAN);
    l.FcConfigSubstitute(l.FcConfigGetCurrent(), pat, FcMatchPattern);
    l.FcDefaultSubstitute(pat);
    int res = 0;
    FcPattern* match = l.FcFontMatch(l.FcConfigGetCurrent(), pat, &res);
    l.FcCharSetDestroy(cs);
    l.FcPatternDestroy(pat);
    if (!match) return nullptr;
    unsigned char* file = nullptr;
    unsigned char* fam = nullptr;
    int index = 0;
    std::shared_ptr<FontFaceData> face;
    if (l.FcPatternGetString(match, "file", 0, &file) == FcResultMatch && file) {
        l.FcPatternGetInteger(match, "index", 0, &index);
        std::string fam_str;
        if (l.FcPatternGetString(match, "family", 0, &fam) == FcResultMatch && fam) {
            fam_str = reinterpret_cast<const char*>(fam);
        }
        face = load_system_face_from_file(reinterpret_cast<const char*>(file), index, fam_str);
    }
    l.FcPatternDestroy(match);
    if (face) {
        std::lock_guard<std::mutex> lock(fc.mu);
        if (fc.fallback_cache.size() < 4096) fc.fallback_cache[key] = face;
    }
    return face;
}

bool is_generic_family(const std::string& lower, std::string* fc_generic) {
    auto& fc = font_cache();
    auto pick = [&](const char* preferred, const char* fallback) {
        std::lock_guard<std::mutex> lock(fc.mu);
        ensure_installed_families_locked(fc);
        if (preferred && fc.installed_lower.count(ascii_lower(preferred))) {
            *fc_generic = preferred;
        } else {
            *fc_generic = fallback;
        }
    };
    if (lower == "serif" || lower == "ui-serif" || lower == "fangsong" || lower == "math") {
        pick("Liberation Serif", "serif");
        return true;
    }
    if (lower == "sans-serif" || lower == "system-ui" || lower == "ui-sans-serif" ||
        lower == "cursive" || lower == "fantasy" || lower == "emoji") {
        pick("Liberation Sans", "sans-serif");
        return true;
    }
    if (lower == "monospace" || lower == "ui-monospace") {
        pick("Liberation Mono", "monospace");
        return true;
    }
    return false;
}

std::string resolve_system_alias(const std::string& name, bool* found) {
    auto& fc = font_cache();
    std::lock_guard<std::mutex> lock(fc.mu);
    ensure_installed_families_locked(fc);
    const std::string lower = ascii_lower(name);
    if (fc.installed_lower.count(lower)) {
        *found = true;
        return name;
    }
    // Common CSS/Windows web font metric-compatible aliases on Linux
    struct Alias { const char* from; const char* candidates[3]; };
    static constexpr Alias kAliases[] = {
        {"arial", {"Liberation Sans", "DejaVu Sans", "Nimbus Sans"}},
        {"helvetica", {"Liberation Sans", "Nimbus Sans", "DejaVu Sans"}},
        {"segoe ui", {"DejaVu Sans", "Liberation Sans", nullptr}},
        {"calibri", {"Carlito", "Liberation Sans", "DejaVu Sans"}},
        {"bahnschrift", {"Liberation Sans", "Nimbus Sans", "DejaVu Sans"}},
        {"times new roman", {"Liberation Serif", "Nimbus Roman", "DejaVu Serif"}},
        {"times", {"Liberation Serif", "Nimbus Roman", "DejaVu Serif"}},
        {"georgia", {"DejaVu Serif", "Liberation Serif", nullptr}},
        {"consolas", {"DejaVu Sans Mono", "Liberation Mono", "Noto Sans Mono"}},
        {"courier new", {"Liberation Mono", "Nimbus Mono PS", "DejaVu Sans Mono"}},
        {"courier", {"Liberation Mono", "Nimbus Mono PS", "DejaVu Sans Mono"}},
        {"yu gothic", {"Droid Sans Fallback", "Noto Sans CJK JP", nullptr}},
        {"ms gothic", {"Droid Sans Fallback", "Noto Sans CJK JP", nullptr}},
        {"meiryo", {"Droid Sans Fallback", "Noto Sans CJK JP", nullptr}},
    };
    for (const auto& a : kAliases) {
        if (lower == a.from) {
            for (const char* cand : a.candidates) {
                if (cand && fc.installed_lower.count(ascii_lower(cand))) {
                    *found = true;
                    return cand;
                }
            }
        }
    }
    *found = false;
    return {};
}

// ---- Core Fg* structs -------------------------------------------------------

struct LibraryFace {
    std::shared_ptr<FontFaceData> data;
    std::string family;
    uint16_t weight = 400;
    uint8_t style = FG_STYLE_NORMAL;
    bool own_name = true;
};

struct LibrarySource {
    uint32_t id = 0;
    std::shared_ptr<FontBytes> bytes;
    std::vector<LibraryFace> faces;
};

struct LibrarySnapshot {
    std::vector<std::shared_ptr<LibrarySource>> sources;  // oldest first
};

}  // namespace

struct FgContext {
    pthread_t thread_id{};
    uint32_t live = 0;
    uint64_t glyph_estimate = 0;
    uint64_t glyph_budget = FG_DEFAULT_GLYPH_BUDGET;
    uint64_t glyph_generations = 1;
};

struct FgFontLibrary {
    FgContext* ctx = nullptr;
    uint32_t next_id = 1;
    std::string partition;
    std::vector<std::shared_ptr<LibrarySource>> sources;
    std::shared_ptr<LibrarySnapshot> snapshot;
};

struct FgFont {
    FgContext* ctx = nullptr;
    std::shared_ptr<LibrarySnapshot> snapshot;
    std::shared_ptr<FontFaceData> face;
    std::string family;
    float size = 0.0f;
    uint16_t weight = 400;
    bool italic = false;
    bool synth_bold = false;
    bool synth_italic = false;
    FgFontMetrics metrics{};
};

struct FgTextRun {
    float width = 0.0f;
    bool has_ink = false;
    bool truncated = false;
    float ink_left = 0.0f, ink_top = 0.0f, ink_right = 0.0f, ink_bottom = 0.0f;
    std::vector<uint8_t> verbs;
    std::vector<float> coords;
};

struct FgImage {
    FgContext* ctx = nullptr;
    uint32_t width = 0;
    uint32_t height = 0;
    std::vector<uint8_t> pbgra;  // tightly packed width * height * 4
};

// ---- Surface & Lazy Opacity Group Engine ------------------------------------

namespace {

enum class LayerKind : uint8_t { AxisClip, RoundedClip, PathClip, Opacity };
enum class GroupState : uint8_t { Pending, Target, Direct, Culled };

struct DevRect {
    float x0 = 0.0f, y0 = 0.0f, x1 = 0.0f, y1 = 0.0f;
    bool empty() const { return !(x1 > x0) || !(y1 > y0); }
};

DevRect intersect(const DevRect& a, const DevRect& b) {
    return {std::max(a.x0, b.x0), std::max(a.y0, b.y0),
            std::min(a.x1, b.x1), std::min(a.y1, b.y1)};
}

struct Mat2D {
    float m[6] = {1.0f, 0.0f, 0.0f, 1.0f, 0.0f, 0.0f};
};

Mat2D multiply_mat(const Mat2D& child, const Mat2D& parent) {
    Mat2D r;
    r.m[0] = child.m[0] * parent.m[0] + child.m[1] * parent.m[2];
    r.m[1] = child.m[0] * parent.m[1] + child.m[1] * parent.m[3];
    r.m[2] = child.m[2] * parent.m[0] + child.m[3] * parent.m[2];
    r.m[3] = child.m[2] * parent.m[1] + child.m[3] * parent.m[3];
    r.m[4] = child.m[4] * parent.m[0] + child.m[5] * parent.m[2] + parent.m[4];
    r.m[5] = child.m[4] * parent.m[1] + child.m[5] * parent.m[3] + parent.m[5];
    return r;
}

struct GroupTarget {
    cairo_surface_t* surf = nullptr;
    cairo_t* cr = nullptr;
    int32_t x = 0, y = 0;
    uint32_t width = 0, height = 0;
    uint64_t bytes = 0;

    ~GroupTarget() {
        const auto& l = libs();
        if (cr) l.cairo_destroy(cr);
        if (surf) l.cairo_surface_destroy(surf);
    }
};

struct LayerEntry {
    LayerKind kind = LayerKind::AxisClip;
    FgRect rect{};
    float radii[4] = {0, 0, 0, 0};
    std::vector<uint8_t> verbs;
    std::vector<float> coords;
    uint8_t fill_rule = FG_FILL_NON_ZERO;
    Mat2D transform{};
    DevRect clip_dev{};
    bool bounds_group = false;
    // Opacity
    float opacity = 1.0f;
    GroupState state = GroupState::Pending;
    bool bounded = false;
    std::unique_ptr<GroupTarget> group;
};

struct HeldItem {
    std::function<FgStatus(FgSurface*)> draw;
    size_t owner = 0;
    float alpha = 1.0f;
    std::vector<LayerEntry> saved_clips;  // clips active at draw time (not opacity)
    Mat2D transform{};
};

constexpr float kMaxScale = 64.0f;
constexpr uint64_t kMinLayerBudget = uint64_t{64} << 20;
constexpr size_t kNone = static_cast<size_t>(-1);

bool is_finite_rect(const FgRect& r) {
    return std::isfinite(r.x) && std::isfinite(r.y) && std::isfinite(r.w) && std::isfinite(r.h);
}

bool is_finite_radii(const float* r) {
    return r && std::isfinite(r[0]) && std::isfinite(r[1]) && std::isfinite(r[2]) && std::isfinite(r[3]);
}

bool is_empty_rect(const FgRect& r) { return !(r.w > 0.0f) || !(r.h > 0.0f); }

void clamp_radii(float w, float h, const float* in, float out[4]) {
    for (int i = 0; i < 4; ++i) out[i] = std::max(0.0f, in[i]);
    const float top = out[0] + out[1];
    const float right = out[1] + out[2];
    const float bottom = out[2] + out[3];
    const float left = out[3] + out[0];
    float f = 1.0f;
    if (top > 0.0f) f = std::min(f, w / top);
    if (bottom > 0.0f) f = std::min(f, w / bottom);
    if (left > 0.0f) f = std::min(f, h / left);
    if (right > 0.0f) f = std::min(f, h / right);
    if (f < 1.0f) {
        for (int i = 0; i < 4; ++i) out[i] *= f;
    }
}

void add_rounded_rect_path(cairo_t* cr, const FgRect& rect, const float r[4]) {
    const auto& l = libs();
    const double x = rect.x, y = rect.y, w = rect.w, h = rect.h;
    constexpr double kPi = 3.14159265358979323846;
    l.cairo_new_sub_path(cr);
    if (r[0] > 0.0f) l.cairo_arc(cr, x + r[0], y + r[0], r[0], kPi, 1.5 * kPi);
    else l.cairo_move_to(cr, x, y);
    if (r[1] > 0.0f) l.cairo_arc(cr, x + w - r[1], y + r[1], r[1], 1.5 * kPi, 2.0 * kPi);
    else l.cairo_line_to(cr, x + w, y);
    if (r[2] > 0.0f) l.cairo_arc(cr, x + w - r[2], y + h - r[2], r[2], 0.0, 0.5 * kPi);
    else l.cairo_line_to(cr, x + w, y + h);
    if (r[3] > 0.0f) l.cairo_arc(cr, x + r[3], y + h - r[3], r[3], 0.5 * kPi, kPi);
    else l.cairo_line_to(cr, x, y + h);
    l.cairo_close_path(cr);
}

void add_clip_path_cmds(cairo_t* cr, const uint8_t* verbs, size_t verb_count,
                        const float* coords, size_t coord_count) {
    const auto& l = libs();
    l.cairo_new_path(cr);
    if (verb_count == 0) {
        l.cairo_rectangle(cr, 0.0, 0.0, 0.0, 0.0);
        return;
    }
    size_t ci = 0;
    bool has_current = false;
    double cx = 0.0, cy = 0.0;
    for (size_t i = 0; i < verb_count; ++i) {
        switch (verbs[i]) {
            case FG_PATH_MOVE:
                if (ci + 2 <= coord_count) {
                    cx = coords[ci]; cy = coords[ci + 1]; ci += 2;
                    l.cairo_move_to(cr, cx, cy);
                    has_current = true;
                }
                break;
            case FG_PATH_LINE:
                if (ci + 2 <= coord_count) {
                    const double x = coords[ci], y = coords[ci + 1]; ci += 2;
                    if (!has_current) { l.cairo_move_to(cr, x, y); has_current = true; }
                    else l.cairo_line_to(cr, x, y);
                    cx = x; cy = y;
                }
                break;
            case FG_PATH_QUAD:
                if (ci + 4 <= coord_count) {
                    const double qx = coords[ci], qy = coords[ci + 1];
                    const double ex = coords[ci + 2], ey = coords[ci + 3];
                    ci += 4;
                    if (!has_current) { l.cairo_move_to(cr, qx, qy); cx = qx; cy = qy; has_current = true; }
                    const double c1x = cx + (2.0 / 3.0) * (qx - cx);
                    const double c1y = cy + (2.0 / 3.0) * (qy - cy);
                    const double c2x = ex + (2.0 / 3.0) * (qx - ex);
                    const double c2y = ey + (2.0 / 3.0) * (qy - ey);
                    l.cairo_curve_to(cr, c1x, c1y, c2x, c2y, ex, ey);
                    cx = ex; cy = ey;
                }
                break;
            case FG_PATH_CUBIC:
                if (ci + 6 <= coord_count) {
                    const double c1x = coords[ci], c1y = coords[ci + 1];
                    const double c2x = coords[ci + 2], c2y = coords[ci + 3];
                    const double ex = coords[ci + 4], ey = coords[ci + 5];
                    ci += 6;
                    if (!has_current) { l.cairo_move_to(cr, c1x, c1y); has_current = true; }
                    l.cairo_curve_to(cr, c1x, c1y, c2x, c2y, ex, ey);
                    cx = ex; cy = ey;
                }
                break;
            case FG_PATH_CLOSE:
                if (has_current) {
                    l.cairo_close_path(cr);
                    has_current = false;
                }
                break;
            default:
                break;
        }
    }
}

}  // namespace

struct FgSurface {
    FgContext* ctx = nullptr;
    uint32_t width = 0;
    uint32_t height = 0;
    float scale = 1.0f;
    cairo_surface_t* root_surf = nullptr;
    cairo_t* root_cr = nullptr;

    // Active target (root or innermost Target opacity group)
    cairo_t* cr = nullptr;
    int32_t origin_x = 0;
    int32_t origin_y = 0;
    float alpha = 1.0f;

    std::vector<LayerEntry> layers;
    std::optional<HeldItem> held;
    std::vector<Mat2D> transforms;
    Mat2D current_transform{};
    FgLayerStats stats{};

    ~FgSurface() {
        layers.clear();
        const auto& l = libs();
        if (root_cr) l.cairo_destroy(root_cr);
        if (root_surf) l.cairo_surface_destroy(root_surf);
    }
};

namespace {

DevRect surface_dev_rect(const FgSurface* s) {
    return {0.0f, 0.0f, static_cast<float>(s->width), static_cast<float>(s->height)};
}

DevRect current_clip_dev(const FgSurface* s) {
    return s->layers.empty() ? surface_dev_rect(s) : s->layers.back().clip_dev;
}

DevRect device_bounds(const FgSurface* s, const FgRect& r, const Mat2D& m) {
    const float xs[2] = {r.x, r.x + std::max(r.w, 0.0f)};
    const float ys[2] = {r.y, r.y + std::max(r.h, 0.0f)};
    DevRect out{INFINITY, INFINITY, -INFINITY, -INFINITY};
    for (float x : xs) {
        for (float y : ys) {
            const float dx = (x * m.m[0] + y * m.m[2] + m.m[4]) * s->scale;
            const float dy = (x * m.m[1] + y * m.m[3] + m.m[5]) * s->scale;
            out.x0 = std::min(out.x0, dx);
            out.y0 = std::min(out.y0, dy);
            out.x1 = std::max(out.x1, dx);
            out.y1 = std::max(out.y1, dy);
        }
    }
    if (!std::isfinite(out.x0) || !std::isfinite(out.y0) ||
        !std::isfinite(out.x1) || !std::isfinite(out.y1)) {
        return {-1.0e30f, -1.0e30f, 1.0e30f, 1.0e30f};
    }
    return out;
}

cairo_matrix_t to_cairo_matrix(const FgSurface* s, const Mat2D& m, int32_t ox, int32_t oy) {
    cairo_matrix_t cm;
    cm.xx = static_cast<double>(m.m[0]) * s->scale;
    cm.yx = static_cast<double>(m.m[1]) * s->scale;
    cm.xy = static_cast<double>(m.m[2]) * s->scale;
    cm.yy = static_cast<double>(m.m[3]) * s->scale;
    cm.x0 = static_cast<double>(m.m[4]) * s->scale - static_cast<double>(ox);
    cm.y0 = static_cast<double>(m.m[5]) * s->scale - static_cast<double>(oy);
    return cm;
}

bool is_axis_aligned_mat(const Mat2D& m) {
    return std::fabs(m.m[1]) < 1e-6f && std::fabs(m.m[2]) < 1e-6f;
}

void apply_clip_entry(const FgSurface* s, cairo_t* cr, int32_t ox, int32_t oy,
                      const LayerEntry& entry) {
    const auto& l = libs();
    if (entry.kind == LayerKind::AxisClip) {
        if (is_axis_aligned_mat(entry.transform)) {
            const DevRect db = device_bounds(s, entry.rect, entry.transform);
            const double x0 = std::round(db.x0) - ox;
            const double y0 = std::round(db.y0) - oy;
            const double x1 = std::round(db.x1) - ox;
            const double y1 = std::round(db.y1) - oy;
            l.cairo_identity_matrix(cr);
            l.cairo_new_path(cr);
            l.cairo_rectangle(cr, x0, y0, std::max(0.0, x1 - x0), std::max(0.0, y1 - y0));
            l.cairo_set_fill_rule(cr, CAIRO_FILL_RULE_WINDING);
            l.cairo_clip(cr);
        } else {
            const cairo_matrix_t cm = to_cairo_matrix(s, entry.transform, ox, oy);
            l.cairo_set_matrix(cr, &cm);
            l.cairo_new_path(cr);
            l.cairo_rectangle(cr, entry.rect.x, entry.rect.y,
                              std::max(0.0f, entry.rect.w), std::max(0.0f, entry.rect.h));
            l.cairo_set_fill_rule(cr, CAIRO_FILL_RULE_WINDING);
            l.cairo_clip(cr);
        }
    } else if (entry.kind == LayerKind::RoundedClip) {
        const cairo_matrix_t cm = to_cairo_matrix(s, entry.transform, ox, oy);
        l.cairo_set_matrix(cr, &cm);
        l.cairo_new_path(cr);
        if (is_empty_rect(entry.rect)) {
            l.cairo_rectangle(cr, 0.0, 0.0, 0.0, 0.0);
        } else {
            float r[4];
            clamp_radii(entry.rect.w, entry.rect.h, entry.radii, r);
            add_rounded_rect_path(cr, entry.rect, r);
        }
        l.cairo_set_fill_rule(cr, CAIRO_FILL_RULE_WINDING);
        l.cairo_clip(cr);
    } else if (entry.kind == LayerKind::PathClip) {
        const cairo_matrix_t cm = to_cairo_matrix(s, entry.transform, ox, oy);
        l.cairo_set_matrix(cr, &cm);
        add_clip_path_cmds(cr, entry.verbs.data(), entry.verbs.size(),
                           entry.coords.data(), entry.coords.size());
        l.cairo_set_fill_rule(cr, entry.fill_rule == FG_FILL_EVEN_ODD ? CAIRO_FILL_RULE_EVEN_ODD
                                                                      : CAIRO_FILL_RULE_WINDING);
        l.cairo_clip(cr);
    }
}

void rebuild_active_target_state(FgSurface* s, const std::vector<LayerEntry>* override_clips = nullptr,
                                 const Mat2D* override_mat = nullptr) {
    const auto& l = libs();
    // Find active target (innermost Target opacity group, or root)
    size_t target_idx = kNone;
    float direct_alpha = 1.0f;
    for (size_t i = 0; i < s->layers.size(); ++i) {
        const auto& e = s->layers[i];
        if (e.kind == LayerKind::Opacity) {
            if (e.state == GroupState::Target && e.group) {
                target_idx = i;
                direct_alpha = 1.0f;
            } else if (e.state == GroupState::Direct) {
                direct_alpha *= e.opacity;
            }
        }
    }
    if (target_idx == kNone) {
        s->cr = s->root_cr;
        s->origin_x = 0;
        s->origin_y = 0;
    } else {
        auto& g = *s->layers[target_idx].group;
        s->cr = g.cr;
        s->origin_x = g.x;
        s->origin_y = g.y;
    }
    s->alpha = direct_alpha;

    l.cairo_reset_clip(s->cr);
    if (override_clips) {
        for (const auto& c : *override_clips) {
            apply_clip_entry(s, s->cr, s->origin_x, s->origin_y, c);
        }
    } else {
        const size_t start = (target_idx == kNone) ? 0 : (target_idx + 1);
        for (size_t i = start; i < s->layers.size(); ++i) {
            if (s->layers[i].kind != LayerKind::Opacity) {
                apply_clip_entry(s, s->cr, s->origin_x, s->origin_y, s->layers[i]);
            }
        }
    }
    const Mat2D& mat = override_mat ? *override_mat : s->current_transform;
    const cairo_matrix_t cm = to_cairo_matrix(s, mat, s->origin_x, s->origin_y);
    l.cairo_set_matrix(s->cr, &cm);
    l.cairo_set_operator(s->cr, CAIRO_OPERATOR_OVER);
    l.cairo_set_antialias(s->cr, CAIRO_ANTIALIAS_GRAY);
    l.cairo_set_fill_rule(s->cr, CAIRO_FILL_RULE_WINDING);
}

void set_source_color(FgSurface* s, FgColor c) {
    const double a = (static_cast<double>(c.a) / 255.0) * static_cast<double>(s->alpha);
    libs().cairo_set_source_rgba(s->cr, c.r / 255.0, c.g / 255.0, c.b / 255.0, a);
}

size_t innermost_pending_group(const FgSurface* s) {
    for (size_t i = s->layers.size(); i-- > 0;) {
        if (s->layers[i].kind == LayerKind::Opacity && s->layers[i].state == GroupState::Pending) {
            return i;
        }
    }
    return kNone;
}

bool inside_culled_group(const FgSurface* s) {
    for (const auto& e : s->layers) {
        if (e.kind == LayerKind::Opacity && e.state == GroupState::Culled) return true;
    }
    return false;
}

FgStatus materialize_group(FgSurface* s, size_t idx) {
    auto& e = s->layers[idx];
    if (e.kind != LayerKind::Opacity || e.state != GroupState::Pending) return FG_OK;
    // Determine group bounds in device pixels: either the bounding clip just above it,
    // or the group's own clip_dev.
    DevRect box = e.clip_dev;
    if (e.bounded && idx + 1 < s->layers.size() && s->layers[idx + 1].bounds_group) {
        box = s->layers[idx + 1].clip_dev;
    }
    const int32_t x0 = std::max(0, static_cast<int32_t>(std::floor(box.x0)));
    const int32_t y0 = std::max(0, static_cast<int32_t>(std::floor(box.y0)));
    const int32_t x1 = std::min(static_cast<int32_t>(s->width), static_cast<int32_t>(std::ceil(box.x1)));
    const int32_t y1 = std::min(static_cast<int32_t>(s->height), static_cast<int32_t>(std::ceil(box.y1)));
    if (x1 <= x0 || y1 <= y0) {
        e.state = GroupState::Culled;
        return FG_OK;
    }
    const uint32_t gw = static_cast<uint32_t>(x1 - x0);
    const uint32_t gh = static_cast<uint32_t>(y1 - y0);
    const uint64_t bytes = uint64_t{gw} * uint64_t{gh} * 4u;
    if (s->stats.layer_bytes + bytes > s->stats.layer_budget) {
        e.state = GroupState::Direct;
        ++s->stats.over_budget;
        return FG_OK;
    }
    const auto& l = libs();
    auto gt = std::make_unique<GroupTarget>();
    gt->surf = l.cairo_image_surface_create(CAIRO_FORMAT_ARGB32, static_cast<int>(gw),
                                            static_cast<int>(gh));
    if (!gt->surf || l.cairo_surface_status(gt->surf) != 0) {
        return fail(FG_ERR_OUT_OF_MEMORY, kHrOutOfMemory);
    }
    gt->cr = l.cairo_create(gt->surf);
    if (!gt->cr || l.cairo_status(gt->cr) != 0) {
        return fail(FG_ERR_OUT_OF_MEMORY, kHrOutOfMemory);
    }
    gt->x = x0;
    gt->y = y0;
    gt->width = gw;
    gt->height = gh;
    gt->bytes = bytes;
    e.group = std::move(gt);
    e.state = GroupState::Target;

    ++s->stats.layers;
    s->stats.layer_bytes += bytes;
    s->stats.peak_layer_bytes = std::max(s->stats.peak_layer_bytes, s->stats.layer_bytes);
    s->stats.largest_layer_bytes = std::max(s->stats.largest_layer_bytes, bytes);
    return FG_OK;
}

FgStatus flush_held_to_targets(FgSurface* s) {
    if (!s->held) return FG_OK;
    HeldItem item = std::move(*s->held);
    s->held.reset();

    // Materialize every Pending group up through item.owner.
    for (size_t i = 0; i <= item.owner && i < s->layers.size(); ++i) {
        if (s->layers[i].kind == LayerKind::Opacity && s->layers[i].state == GroupState::Pending) {
            FgStatus st = materialize_group(s, i);
            if (st != FG_OK) return st;
        }
    }
    rebuild_active_target_state(s, &item.saved_clips, &item.transform);
    const float prev_alpha = s->alpha;
    s->alpha *= item.alpha;
    FgStatus st = item.draw(s);
    s->alpha = prev_alpha;
    rebuild_active_target_state(s);
    return st;
}

FgStatus composite_group_into_parent(FgSurface* s, size_t idx, bool clear_after) {
    auto& e = s->layers[idx];
    if (e.kind != LayerKind::Opacity || e.state != GroupState::Target || !e.group) return FG_OK;
    const auto& l = libs();
    l.cairo_surface_flush(e.group->surf);

    // Find parent target (enclosing Target group or root)
    size_t parent_idx = kNone;
    float direct_alpha = e.opacity;
    for (size_t i = 0; i < idx; ++i) {
        if (s->layers[i].kind == LayerKind::Opacity) {
            if (s->layers[i].state == GroupState::Target && s->layers[i].group) {
                parent_idx = i;
                direct_alpha = e.opacity;
            } else if (s->layers[i].state == GroupState::Direct) {
                direct_alpha *= s->layers[i].opacity;
            }
        }
    }
    cairo_t* pcr = (parent_idx == kNone) ? s->root_cr : s->layers[parent_idx].group->cr;
    const int32_t pox = (parent_idx == kNone) ? 0 : s->layers[parent_idx].group->x;
    const int32_t poy = (parent_idx == kNone) ? 0 : s->layers[parent_idx].group->y;

    l.cairo_save(pcr);
    l.cairo_reset_clip(pcr);
    const size_t clip_start = (parent_idx == kNone) ? 0 : (parent_idx + 1);
    for (size_t i = clip_start; i < idx; ++i) {
        if (s->layers[i].kind != LayerKind::Opacity) {
            apply_clip_entry(s, pcr, pox, poy, s->layers[i]);
        }
    }
    l.cairo_identity_matrix(pcr);
    l.cairo_set_operator(pcr, CAIRO_OPERATOR_OVER);
    l.cairo_set_source_surface(pcr, e.group->surf,
                               static_cast<double>(e.group->x - pox),
                               static_cast<double>(e.group->y - poy));
    if (direct_alpha >= 1.0f) {
        l.cairo_paint(pcr);
    } else {
        l.cairo_paint_with_alpha(pcr, static_cast<double>(direct_alpha));
    }
    l.cairo_restore(pcr);

    if (clear_after) {
        l.cairo_save(e.group->cr);
        l.cairo_reset_clip(e.group->cr);
        l.cairo_set_operator(e.group->cr, CAIRO_OPERATOR_SOURCE);
        l.cairo_set_source_rgba(e.group->cr, 0.0, 0.0, 0.0, 0.0);
        l.cairo_paint(e.group->cr);
        l.cairo_restore(e.group->cr);
    }
    return FG_OK;
}

template <typename DrawFn>
FgStatus emit_draw(FgSurface* s, const DevRect& item_dev_bounds, bool can_hold, DrawFn&& fn) {
    const DevRect clip = current_clip_dev(s);
    if (inside_culled_group(s) || intersect(clip, item_dev_bounds).empty()) {
        ++s->stats.culled_items;
        return FG_OK;
    }

    const size_t pending = innermost_pending_group(s);
    if (pending != kNone) {
        if (can_hold && !s->held) {
            // Collect clips currently in effect above the active Target group.
            size_t target_idx = kNone;
            for (size_t i = 0; i < s->layers.size(); ++i) {
                if (s->layers[i].kind == LayerKind::Opacity &&
                    s->layers[i].state == GroupState::Target && s->layers[i].group) {
                    target_idx = i;
                }
            }
            std::vector<LayerEntry> saved_clips;
            const size_t start = (target_idx == kNone) ? 0 : (target_idx + 1);
            for (size_t i = start; i < s->layers.size(); ++i) {
                if (s->layers[i].kind != LayerKind::Opacity) {
                    LayerEntry copy;
                    copy.kind = s->layers[i].kind;
                    copy.rect = s->layers[i].rect;
                    std::memcpy(copy.radii, s->layers[i].radii, sizeof(copy.radii));
                    copy.verbs = s->layers[i].verbs;
                    copy.coords = s->layers[i].coords;
                    copy.fill_rule = s->layers[i].fill_rule;
                    copy.transform = s->layers[i].transform;
                    copy.clip_dev = s->layers[i].clip_dev;
                    saved_clips.push_back(std::move(copy));
                }
            }
            s->held = HeldItem{std::forward<DrawFn>(fn), pending, 1.0f,
                               std::move(saved_clips), s->current_transform};
            return FG_OK;
        }
        // Second item (or non-holdable item): materialize pending groups and flush held item.
        if (s->held) {
            FgStatus st = flush_held_to_targets(s);
            if (st != FG_OK) return st;
        }
        for (size_t i = 0; i < s->layers.size(); ++i) {
            if (s->layers[i].kind == LayerKind::Opacity && s->layers[i].state == GroupState::Pending) {
                FgStatus st = materialize_group(s, i);
                if (st != FG_OK) return st;
            }
        }
        rebuild_active_target_state(s);
    } else {
        rebuild_active_target_state(s);
    }

    return fn(s);
}

// ---- JPEG Decode & Encode via libjpeg.so.8 / libjpeg.so.62 ------------------

struct JpegErrMgr {
    void (*error_exit)(void*) = nullptr;
    void (*emit_message)(void*, int) = nullptr;
    void (*output_message)(void*) = nullptr;
    uint8_t pad[512]{};
    std::jmp_buf jmp{};
    bool failed = false;
};

void jpeg_err_exit(void* cinfo) {
    auto* err = *reinterpret_cast<JpegErrMgr**>(cinfo);
    err->failed = true;
    std::longjmp(err->jmp, 1);
}

void jpeg_silent_msg(void*) {}

bool is_jpeg_signature(const uint8_t* bytes, size_t len) {
    return len >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF;
}

FgStatus probe_jpeg(const uint8_t* bytes, size_t len, uint32_t* out_w, uint32_t* out_h) {
    if (!is_jpeg_signature(bytes, len)) return FG_ERR_UNSUPPORTED_IMAGE;
    const auto& l = libs();
    if (!l.jpeg || !l.jpeg_CreateDecompress || !l.jpeg_mem_src) return FG_ERR_UNSUPPORTED_IMAGE;

    alignas(16) uint8_t cinfo_buf[1024]{};
    JpegErrMgr jerr{};
    *reinterpret_cast<void**>(cinfo_buf) = l.jpeg_std_error(&jerr);
    jerr.error_exit = jpeg_err_exit;
    jerr.output_message = jpeg_silent_msg;

    if (setjmp(jerr.jmp) != 0) {
        l.jpeg_destroy_decompress(cinfo_buf);
        return FG_ERR_BAD_IMAGE;
    }
    l.jpeg_CreateDecompress(cinfo_buf, l.jpeg_version, l.jpeg_decompress_size);
    l.jpeg_mem_src(cinfo_buf, bytes, static_cast<unsigned long>(len));
    if (l.jpeg_read_header(cinfo_buf, 1) != 1) {
        l.jpeg_destroy_decompress(cinfo_buf);
        return FG_ERR_BAD_IMAGE;
    }
    uint32_t w = 0, h = 0;
    std::memcpy(&w, cinfo_buf + 0x30, 4);
    std::memcpy(&h, cinfo_buf + 0x34, 4);
    l.jpeg_destroy_decompress(cinfo_buf);
    if (w == 0 || h == 0) return FG_ERR_BAD_IMAGE;
    if (fg_unix::image_dims_too_large(w, h)) return FG_ERR_TOO_LARGE;
    *out_w = w;
    *out_h = h;
    return FG_OK;
}

FgStatus decode_jpeg(const uint8_t* bytes, size_t len, uint32_t req_w, uint32_t req_h,
                     uint32_t* out_w, uint32_t* out_h, std::vector<uint8_t>& out_pbgra) {
    if (!is_jpeg_signature(bytes, len)) return FG_ERR_UNSUPPORTED_IMAGE;
    const auto& l = libs();
    if (!l.jpeg || !l.jpeg_CreateDecompress || !l.jpeg_mem_src) return FG_ERR_UNSUPPORTED_IMAGE;

    alignas(16) uint8_t cinfo_buf[1024]{};
    JpegErrMgr jerr{};
    *reinterpret_cast<void**>(cinfo_buf) = l.jpeg_std_error(&jerr);
    jerr.error_exit = jpeg_err_exit;
    jerr.output_message = jpeg_silent_msg;

    if (setjmp(jerr.jmp) != 0) {
        l.jpeg_destroy_decompress(cinfo_buf);
        return FG_ERR_BAD_IMAGE;
    }
    l.jpeg_CreateDecompress(cinfo_buf, l.jpeg_version, l.jpeg_decompress_size);
    l.jpeg_mem_src(cinfo_buf, bytes, static_cast<unsigned long>(len));
    if (l.jpeg_read_header(cinfo_buf, 1) != 1) {
        l.jpeg_destroy_decompress(cinfo_buf);
        return FG_ERR_BAD_IMAGE;
    }
    uint32_t iw = 0, ih = 0;
    std::memcpy(&iw, cinfo_buf + 0x30, 4);
    std::memcpy(&ih, cinfo_buf + 0x34, 4);
    if (iw == 0 || ih == 0) {
        l.jpeg_destroy_decompress(cinfo_buf);
        return FG_ERR_BAD_IMAGE;
    }
    if (fg_unix::image_dims_too_large(iw, ih)) {
        l.jpeg_destroy_decompress(cinfo_buf);
        return FG_ERR_TOO_LARGE;
    }

    // Request JCS_RGB (2)
    const int jcs_rgb = 2;
    std::memcpy(cinfo_buf + 0x40, &jcs_rgb, 4);

    // Optional DCT downscaling (1/8, 1/4, 1/2)
    if (req_w > 0 && req_h > 0 && (req_w < iw || req_h < ih)) {
        uint32_t denom = 1;
        for (uint32_t cand : {8u, 4u, 2u}) {
            if ((iw + cand - 1u) / cand >= req_w && (ih + cand - 1u) / cand >= req_h) {
                denom = cand;
                break;
            }
        }
        const uint32_t num = 1u;
        std::memcpy(cinfo_buf + 0x44, &num, 4);
        std::memcpy(cinfo_buf + 0x48, &denom, 4);
    }

    l.jpeg_start_decompress(cinfo_buf);
    uint32_t ow = 0, oh = 0;
    int ocomp = 0;
    std::memcpy(&ow, cinfo_buf + 0x88, 4);
    std::memcpy(&oh, cinfo_buf + 0x8C, 4);
    std::memcpy(&ocomp, cinfo_buf + 0x94, 4);
    if (ow == 0 || oh == 0 || (ocomp != 3 && ocomp != 1) || fg_unix::image_dims_too_large(ow, oh)) {
        l.jpeg_destroy_decompress(cinfo_buf);
        return FG_ERR_BAD_IMAGE;
    }

    std::vector<uint8_t> scanline(size_t{ow} * static_cast<size_t>(ocomp));
    out_pbgra.resize(size_t{ow} * size_t{oh} * 4u);
    uint32_t y = 0;
    while (y < oh) {
        unsigned char* row_ptr = scanline.data();
        const unsigned int got = l.jpeg_read_scanlines(cinfo_buf, &row_ptr, 1);
        if (got == 0) break;
        uint8_t* dst = out_pbgra.data() + size_t{y} * ow * 4u;
        if (ocomp == 3) {
            for (uint32_t x = 0; x < ow; ++x) {
                dst[x * 4u + 0u] = scanline[x * 3u + 2u];
                dst[x * 4u + 1u] = scanline[x * 3u + 1u];
                dst[x * 4u + 2u] = scanline[x * 3u + 0u];
                dst[x * 4u + 3u] = 255u;
            }
        } else {
            for (uint32_t x = 0; x < ow; ++x) {
                const uint8_t g = scanline[x];
                dst[x * 4u + 0u] = g;
                dst[x * 4u + 1u] = g;
                dst[x * 4u + 2u] = g;
                dst[x * 4u + 3u] = 255u;
            }
        }
        ++y;
    }
    l.jpeg_finish_decompress(cinfo_buf);
    l.jpeg_destroy_decompress(cinfo_buf);
    *out_w = ow;
    *out_h = oh;
    return FG_OK;
}

FgStatus encode_jpeg_rgba(uint32_t width, uint32_t height, const uint8_t* rgba, float quality,
                          FgAllocFn alloc, void* user, size_t* out_len) {
    const auto& l = libs();
    if (!l.jpeg || !l.jpeg_CreateCompress || !l.jpeg_mem_dest) return FG_ERR_WIC;

    alignas(16) uint8_t cinfo_buf[1024]{};
    JpegErrMgr jerr{};
    *reinterpret_cast<void**>(cinfo_buf) = l.jpeg_std_error(&jerr);
    jerr.error_exit = jpeg_err_exit;
    jerr.output_message = jpeg_silent_msg;

    unsigned char* mem_buf = nullptr;
    unsigned long mem_size = 0;
    if (setjmp(jerr.jmp) != 0) {
        l.jpeg_destroy_compress(cinfo_buf);
        if (mem_buf) std::free(mem_buf);
        return FG_ERR_WIC;
    }
    l.jpeg_CreateCompress(cinfo_buf, l.jpeg_version, l.jpeg_compress_size);
    l.jpeg_mem_dest(cinfo_buf, &mem_buf, &mem_size);

    const int in_comp = 3;
    const int jcs_rgb = 2;
    std::memcpy(cinfo_buf + 0x30, &width, 4);
    std::memcpy(cinfo_buf + 0x34, &height, 4);
    std::memcpy(cinfo_buf + 0x38, &in_comp, 4);
    std::memcpy(cinfo_buf + 0x3C, &jcs_rgb, 4);

    l.jpeg_set_defaults(cinfo_buf);
    const int q = std::clamp(static_cast<int>(std::lround(std::clamp(quality, 0.0f, 1.0f) * 100.0f)), 1, 100);
    l.jpeg_set_quality(cinfo_buf, q, 1);
    l.jpeg_start_compress(cinfo_buf, 1);

    std::vector<uint8_t> row(size_t{width} * 3u);
    for (uint32_t y = 0; y < height; ++y) {
        const uint8_t* src = rgba + size_t{y} * width * 4u;
        for (uint32_t x = 0; x < width; ++x) {
            const uint32_t a = src[x * 4u + 3u];
            // Composite over black
            row[x * 3u + 0u] = fg_unix::premultiply(src[x * 4u + 0u], a);
            row[x * 3u + 1u] = fg_unix::premultiply(src[x * 4u + 1u], a);
            row[x * 3u + 2u] = fg_unix::premultiply(src[x * 4u + 2u], a);
        }
        unsigned char* rp = row.data();
        l.jpeg_write_scanlines(cinfo_buf, &rp, 1);
    }
    l.jpeg_finish_compress(cinfo_buf);
    l.jpeg_destroy_compress(cinfo_buf);

    if (!mem_buf || mem_size == 0) {
        if (mem_buf) std::free(mem_buf);
        return FG_ERR_WIC;
    }
    uint8_t* dst = alloc(user, static_cast<size_t>(mem_size));
    if (!dst) {
        std::free(mem_buf);
        return FG_ERR_OUT_OF_MEMORY;
    }
    std::memcpy(dst, mem_buf, static_cast<size_t>(mem_size));
    *out_len = static_cast<size_t>(mem_size);
    std::free(mem_buf);
    return FG_OK;
}

bool is_webp_signature(const uint8_t* bytes, size_t len) {
    return len >= 12 && std::memcmp(bytes, "RIFF", 4) == 0 && std::memcmp(bytes + 8, "WEBP", 4) == 0;
}

// ---- Shaping engine (HarfBuzz + Fontconfig fallback + simple BiDi) ----------

bool is_rtl_char(uint32_t cp) {
    return (cp >= 0x0590u && cp <= 0x08FFu) ||
           (cp >= 0xFB1Du && cp <= 0xFDFFu) ||
           (cp >= 0xFE70u && cp <= 0xFEFFu);
}

bool is_ltr_char(uint32_t cp) {
    return (cp >= 'A' && cp <= 'Z') || (cp >= 'a' && cp <= 'z') ||
           (cp >= 0x00C0u && cp <= 0x024Fu) ||
           (cp >= 0x0370u && cp <= 0x052Fu) ||
           (cp >= 0x0900u && cp <= 0x1FFFu) ||
           (cp >= 0x3040u && cp <= 0x9FFFu) ||
           (cp >= 0xAC00u && cp <= 0xD7AFu);
}

bool is_word_separator(uint32_t cp) {
    return cp == 0x0020u || cp == 0x00A0u || cp == 0x1361u;
}

struct ShapedGlyph {
    std::shared_ptr<FontFaceData> face;
    uint32_t glyph_id = 0;
    uint32_t cluster = 0;  // index into codepoints[]
    float x = 0.0f;        // visual x position from run start (CSS px)
    float y = 0.0f;        // visual y offset from baseline (CSS px, Y down)
    float x_advance = 0.0f;
    bool synth_bold = false;
    bool synth_italic = false;
};

struct ShapedRunResult {
    std::vector<ShapedGlyph> glyphs;
    std::vector<float> char_advances;  // size n + 1, logical order
    float width = 0.0f;
};

struct LogicalSegment {
    size_t start = 0;
    size_t end = 0;
    std::shared_ptr<FontFaceData> face;
    bool rtl = false;
    bool is_primary = true;
};

ShapedRunResult shape_text(const FgFont* font, const char* utf8, size_t len,
                           const FgRunOptions* opts) {
    ShapedRunResult res;
    std::vector<uint32_t> cps;
    fg_unix::decode_utf8(utf8, len, true, cps);
    const size_t n = cps.size();
    res.char_advances.assign(n + 1, 0.0f);
    if (n == 0 || font->size <= 0.0f || !font->face) {
        return res;
    }

    const auto& l = libs();
    const float letter_spacing = opts ? opts->letter_spacing : 0.0f;
    const float word_spacing = opts ? opts->word_spacing : 0.0f;
    const bool base_rtl = opts && opts->right_to_left != 0;

    // Resolve optional stretched primary face
    std::shared_ptr<FontFaceData> primary_face = font->face;
    if (opts && opts->stretch != 0 && opts->stretch != 5 && !font->snapshot) {
        std::shared_ptr<FontFaceData> stretched;
        if (opts->stretch < 5) {
            bool found_narrow = false;
            const std::string narrow = resolve_system_alias(font->family + " Narrow", &found_narrow);
            if (found_narrow) {
                stretched = match_fc_family(narrow, font->weight, font->italic, opts->stretch);
            }
        }
        if (!stretched) {
            stretched = match_fc_family(font->family, font->weight, font->italic, opts->stretch);
        }
        if (stretched) primary_face = stretched;
    }

    // Determine font face & BiDi direction per codepoint
    std::vector<std::shared_ptr<FontFaceData>> char_faces(n);
    std::vector<bool> char_is_primary(n, true);
    std::vector<bool> char_rtl(n, base_rtl);
    bool cur_rtl = base_rtl;

    for (size_t i = 0; i < n; ++i) {
        const uint32_t cp = cps[i];
        if (is_rtl_char(cp)) cur_rtl = true;
        else if (is_ltr_char(cp)) cur_rtl = false;
        else if (cp == ' ') cur_rtl = base_rtl;
        char_rtl[i] = cur_rtl;

        uint32_t gid = 0;
        if (l.hb_font_get_nominal_glyph(primary_face->hb_font, cp, &gid)) {
            char_faces[i] = primary_face;
            char_is_primary[i] = true;
        } else {
            auto fb = fallback_face_for_codepoint(cp, font->weight, font->italic);
            if (fb && l.hb_font_get_nominal_glyph(fb->hb_font, cp, &gid)) {
                char_faces[i] = fb;
                char_is_primary[i] = false;
            } else {
                char_faces[i] = primary_face;
                char_is_primary[i] = true;
            }
        }
    }

    // Group into contiguous segments with same (face, rtl)
    std::vector<LogicalSegment> segs;
    size_t pos = 0;
    while (pos < n) {
        size_t end = pos + 1;
        while (end < n && char_faces[end] == char_faces[pos] && char_rtl[end] == char_rtl[pos]) {
            ++end;
        }
        segs.push_back({pos, end, char_faces[pos], char_rtl[pos], char_is_primary[pos]});
        pos = end;
    }

    // Build HarfBuzz features
    std::vector<hb_feature_t> hb_feats;
    if (opts && opts->features && opts->feature_count > 0) {
        hb_feats.reserve(opts->feature_count);
        for (size_t i = 0; i < opts->feature_count; ++i) {
            const uint32_t t = opts->features[i].tag;
            // Convert little-endian DWRITE tag to big-endian HarfBuzz tag
            const uint32_t hb_t = ((t & 0xFFu) << 24) | ((t & 0xFF00u) << 8) |
                                  ((t >> 8) & 0xFF00u) | ((t >> 24) & 0xFFu);
            hb_feats.push_back({hb_t, opts->features[i].value, 0u, static_cast<unsigned int>(-1)});
        }
    }

    // Shape each segment and collect per-character logical advances + glyph lists
    struct SegShaped {
        LogicalSegment seg;
        std::vector<ShapedGlyph> glyphs;
        double width = 0.0;
    };
    std::vector<SegShaped> shaped_segs;
    shaped_segs.reserve(segs.size());
    std::vector<double> char_widths(n, 0.0);

    for (const auto& seg : segs) {
        SegShaped ss;
        ss.seg = seg;

        hb_buffer_t* buf = l.hb_buffer_create();
        l.hb_buffer_add_codepoints(buf, cps.data() + seg.start,
                                   static_cast<int>(seg.end - seg.start), 0,
                                   static_cast<int>(seg.end - seg.start));
        l.hb_buffer_set_direction(buf, seg.rtl ? HB_DIRECTION_RTL : HB_DIRECTION_LTR);
        l.hb_buffer_set_cluster_level(buf, HB_BUFFER_CLUSTER_LEVEL_MONOTONE_CHARACTERS);
        l.hb_buffer_guess_segment_properties(buf);

        // Apply synthetic bold on a temporary sub-font if needed
        hb_font_t* shape_font = seg.face->hb_font;
        hb_font_t* temp_font = nullptr;
        const bool use_sbold = seg.is_primary && font->synth_bold;
        const bool use_sitalic = seg.is_primary && font->synth_italic;
        if (use_sbold) {
            temp_font = l.hb_font_create(seg.face->hb_face);
            l.hb_font_set_scale(temp_font, static_cast<int>(seg.face->upem),
                                static_cast<int>(seg.face->upem));
            if (l.hb_font_set_synthetic_bold) {
                l.hb_font_set_synthetic_bold(temp_font, 0.02f, 0.0f, 1);
            }
            shape_font = temp_font;
        }

        l.hb_shape(shape_font, buf, hb_feats.empty() ? nullptr : hb_feats.data(),
                   static_cast<unsigned int>(hb_feats.size()));

        unsigned int gcount = 0;
        const hb_glyph_info_t* infos = l.hb_buffer_get_glyph_infos(buf, &gcount);
        const hb_glyph_position_t* positions = l.hb_buffer_get_glyph_positions(buf, &gcount);
        const double scale_px = static_cast<double>(font->size) / static_cast<double>(seg.face->upem);

        // Track glyph advances per logical cluster inside this segment
        const size_t seg_len = seg.end - seg.start;
        std::vector<double> cluster_adv(seg_len, 0.0);
        std::vector<bool> cluster_starts(seg_len, false);

        double pen = 0.0;
        for (unsigned int gi = 0; gi < gcount; ++gi) {
            const uint32_t local_cluster = std::min<uint32_t>(infos[gi].cluster, static_cast<uint32_t>(seg_len - 1));
            const size_t global_cluster = seg.start + local_cluster;
            double adv = static_cast<double>(positions[gi].x_advance) * scale_px;
            const double xoff = static_cast<double>(positions[gi].x_offset) * scale_px;
            const double yoff = -static_cast<double>(positions[gi].y_offset) * scale_px;

            // Add letter_spacing and word_spacing on the last glyph of a cluster
            const bool is_cluster_last = (gi + 1 == gcount) || (infos[gi + 1].cluster != infos[gi].cluster);
            if (is_cluster_last) {
                adv += letter_spacing;
                if (is_word_separator(cps[global_cluster])) {
                    adv += word_spacing;
                }
            }

            cluster_starts[local_cluster] = true;
            cluster_adv[local_cluster] += adv;

            ShapedGlyph g;
            g.face = seg.face;
            g.glyph_id = infos[gi].codepoint;
            g.cluster = static_cast<uint32_t>(global_cluster);
            g.x = static_cast<float>(pen + xoff);
            g.y = static_cast<float>(yoff);
            g.x_advance = static_cast<float>(adv);
            g.synth_bold = use_sbold;
            g.synth_italic = use_sitalic;
            ss.glyphs.push_back(std::move(g));
            pen += adv;
        }
        ss.width = pen;

        // Distribute each cluster's advance equally among its chars (logical order)
        size_t ci = 0;
        while (ci < seg_len) {
            size_t cend = ci + 1;
            while (cend < seg_len && !cluster_starts[cend]) ++cend;
            const double total = std::max(0.0, cluster_adv[ci]);
            const double per_char = total / static_cast<double>(cend - ci);
            for (size_t k = ci; k < cend; ++k) {
                char_widths[seg.start + k] = per_char;
            }
            ci = cend;
        }

        if (temp_font) l.hb_font_destroy(temp_font);
        l.hb_buffer_destroy(buf);
        shaped_segs.push_back(std::move(ss));
    }

    // Compute cumulative logical advances
    double accum = 0.0;
    res.char_advances[0] = 0.0f;
    for (size_t i = 0; i < n; ++i) {
        accum += std::max(0.0, char_widths[i]);
        res.char_advances[i + 1] = static_cast<float>(accum);
    }

    // Visual ordering of segments (if base_rtl, reverse segment order)
    std::vector<size_t> order(shaped_segs.size());
    for (size_t i = 0; i < order.size(); ++i) order[i] = i;
    if (base_rtl) std::reverse(order.begin(), order.end());

    std::vector<double> seg_vis_x(shaped_segs.size(), 0.0);
    double vis_x = 0.0;
    for (size_t idx : order) {
        seg_vis_x[idx] = vis_x;
        vis_x += shaped_segs[idx].width;
    }
    // Emit glyphs in logical segment order with their visual x offsets
    // (matching DirectWrite's run emission order for mixed BiDi runs).
    for (size_t idx = 0; idx < shaped_segs.size(); ++idx) {
        const auto& ss = shaped_segs[idx];
        const float ox = static_cast<float>(seg_vis_x[idx]);
        for (auto g : ss.glyphs) {
            g.x += ox;
            res.glyphs.push_back(std::move(g));
        }
    }
    res.width = static_cast<float>(vis_x);
    if (!res.char_advances.empty()) {
        res.char_advances.back() = res.width;
        // Enforce monotonicity
        for (size_t i = 1; i < res.char_advances.size(); ++i) {
            if (res.char_advances[i] < res.char_advances[i - 1]) {
                res.char_advances[i] = res.char_advances[i - 1];
            }
        }
    }
    return res;
}

// ---- HarfBuzz outline extraction --------------------------------------------

struct OutlineCollector {
    FgTextRun* run = nullptr;
    bool want_outline = false;
    float gx = 0.0f;
    float gy = 0.0f;
    double scale = 1.0;
    float slant = 0.0f;

    void note_point(float x, float y) {
        if (!run->has_ink) {
            run->has_ink = true;
            run->ink_left = run->ink_right = x;
            run->ink_top = run->ink_bottom = y;
        } else {
            run->ink_left = std::min(run->ink_left, x);
            run->ink_right = std::max(run->ink_right, x);
            run->ink_top = std::min(run->ink_top, y);
            run->ink_bottom = std::max(run->ink_bottom, y);
        }
    }

    void map_pt(float fx, float fy, float& ox, float& oy) const {
        const double sx = static_cast<double>(fx) * scale;
        const double sy = -static_cast<double>(fy) * scale;
        ox = static_cast<float>(gx + sx - sy * slant);
        oy = static_cast<float>(gy + sy);
    }

    bool can_push() {
        if (run->verbs.size() >= FG_MAX_OUTLINE_VERBS) {
            run->truncated = true;
            return false;
        }
        return true;
    }
};

void hb_cb_move_to(hb_draw_funcs_t*, void* dd, hb_draw_state_t*, float x, float y, void*) {
    auto* c = static_cast<OutlineCollector*>(dd);
    float px = 0, py = 0;
    c->map_pt(x, y, px, py);
    c->note_point(px, py);
    if (c->want_outline && c->can_push()) {
        c->run->verbs.push_back(FG_PATH_MOVE);
        c->run->coords.push_back(px);
        c->run->coords.push_back(py);
    }
}

void hb_cb_line_to(hb_draw_funcs_t*, void* dd, hb_draw_state_t*, float x, float y, void*) {
    auto* c = static_cast<OutlineCollector*>(dd);
    float px = 0, py = 0;
    c->map_pt(x, y, px, py);
    c->note_point(px, py);
    if (c->want_outline && c->can_push()) {
        c->run->verbs.push_back(FG_PATH_LINE);
        c->run->coords.push_back(px);
        c->run->coords.push_back(py);
    }
}

void hb_cb_quad_to(hb_draw_funcs_t*, void* dd, hb_draw_state_t* st,
                   float cx, float cy, float tx, float ty, void*) {
    auto* c = static_cast<OutlineCollector*>(dd);
    float p0x = 0, p0y = 0, qx = 0, qy = 0, p2x = 0, p2y = 0;
    c->map_pt(st->current_x, st->current_y, p0x, p0y);
    c->map_pt(cx, cy, qx, qy);
    c->map_pt(tx, ty, p2x, p2y);
    c->note_point(qx, qy);
    c->note_point(p2x, p2y);
    if (c->want_outline && c->can_push()) {
        // Elevate quadratic to cubic (outline.rs expects MOVE/LINE/CUBIC/CLOSE)
        const float c1x = p0x + (2.0f / 3.0f) * (qx - p0x);
        const float c1y = p0y + (2.0f / 3.0f) * (qy - p0y);
        const float c2x = p2x + (2.0f / 3.0f) * (qx - p2x);
        const float c2y = p2y + (2.0f / 3.0f) * (qy - p2y);
        c->run->verbs.push_back(FG_PATH_CUBIC);
        c->run->coords.insert(c->run->coords.end(), {c1x, c1y, c2x, c2y, p2x, p2y});
    }
}

void hb_cb_cubic_to(hb_draw_funcs_t*, void* dd, hb_draw_state_t*,
                    float c1x, float c1y, float c2x, float c2y, float tx, float ty, void*) {
    auto* c = static_cast<OutlineCollector*>(dd);
    float p1x = 0, p1y = 0, p2x = 0, p2y = 0, ex = 0, ey = 0;
    c->map_pt(c1x, c1y, p1x, p1y);
    c->map_pt(c2x, c2y, p2x, p2y);
    c->map_pt(tx, ty, ex, ey);
    c->note_point(p1x, p1y);
    c->note_point(p2x, p2y);
    c->note_point(ex, ey);
    if (c->want_outline && c->can_push()) {
        c->run->verbs.push_back(FG_PATH_CUBIC);
        c->run->coords.insert(c->run->coords.end(), {p1x, p1y, p2x, p2y, ex, ey});
    }
}

void hb_cb_close_path(hb_draw_funcs_t*, void* dd, hb_draw_state_t*, void*) {
    auto* c = static_cast<OutlineCollector*>(dd);
    if (c->want_outline && c->can_push()) {
        c->run->verbs.push_back(FG_PATH_CLOSE);
    }
}

hb_draw_funcs_t* shared_draw_funcs() {
    static hb_draw_funcs_t* funcs = []() {
        const auto& l = libs();
        if (!l.hb_draw_funcs_create) return static_cast<hb_draw_funcs_t*>(nullptr);
        hb_draw_funcs_t* f = l.hb_draw_funcs_create();
        l.hb_draw_funcs_set_move_to_func(f, hb_cb_move_to, nullptr, nullptr);
        l.hb_draw_funcs_set_line_to_func(f, hb_cb_line_to, nullptr, nullptr);
        l.hb_draw_funcs_set_quadratic_to_func(f, hb_cb_quad_to, nullptr, nullptr);
        l.hb_draw_funcs_set_cubic_to_func(f, hb_cb_cubic_to, nullptr, nullptr);
        l.hb_draw_funcs_set_close_path_func(f, hb_cb_close_path, nullptr, nullptr);
        return f;
    }();
    return funcs;
}

// ---- Surface drawing helpers ------------------------------------------------

void draw_cairo_glyphs_run(FgSurface* s, const std::vector<ShapedGlyph>& glyphs,
                           float font_size, float origin_x, float origin_y, FgColor color) {
    if (glyphs.empty() || font_size <= 0.0f) return;
    const auto& l = libs();

    // Snap baseline Y to device pixels when untransformed (matching Direct2D)
    float snap_y = origin_y;
    if (is_axis_aligned_mat(s->current_transform)) {
        const double dev_y = (static_cast<double>(origin_y) * s->current_transform.m[3] +
                              s->current_transform.m[5]) * s->scale;
        const double snapped_dev_y = std::round(dev_y);
        if (std::fabs(s->current_transform.m[3]) > 1e-6f) {
            snap_y = static_cast<float>((snapped_dev_y / s->scale - s->current_transform.m[5]) /
                                        s->current_transform.m[3]);
        }
    }

    cairo_font_options_t* opts = l.cairo_font_options_create();
    l.cairo_font_options_set_antialias(opts, CAIRO_ANTIALIAS_GRAY);
    l.cairo_font_options_set_hint_style(opts, CAIRO_HINT_STYLE_NONE);
    l.cairo_font_options_set_hint_metrics(opts, CAIRO_HINT_METRICS_OFF);
    l.cairo_set_font_options(s->cr, opts);
    l.cairo_font_options_destroy(opts);

    set_source_color(s, color);

    size_t i = 0;
    while (i < glyphs.size()) {
        size_t j = i + 1;
        while (j < glyphs.size() && glyphs[j].face == glyphs[i].face &&
               glyphs[j].synth_bold == glyphs[i].synth_bold &&
               glyphs[j].synth_italic == glyphs[i].synth_italic) {
            ++j;
        }
        cairo_font_face_t* cff = glyphs[i].face->create_cairo_face(
            glyphs[i].synth_bold, glyphs[i].synth_italic);
        if (cff) {
            l.cairo_set_font_face(s->cr, cff);
            cairo_matrix_t fm{font_size, 0.0,
                              glyphs[i].synth_italic ? (-0.25 * font_size) : 0.0,
                              font_size, 0.0, 0.0};
            l.cairo_set_font_matrix(s->cr, &fm);

            std::vector<cairo_glyph_t> cg;
            cg.reserve(j - i);
            for (size_t k = i; k < j; ++k) {
                cg.push_back({glyphs[k].glyph_id,
                              static_cast<double>(origin_x + glyphs[k].x),
                              static_cast<double>(snap_y + glyphs[k].y)});
            }
            l.cairo_show_glyphs(s->cr, cg.data(), static_cast<int>(cg.size()));
            l.cairo_font_face_destroy(cff);
        }
        i = j;
    }

    // Track glyph cache budget estimate cleanly
    if (s->ctx && s->ctx->glyph_budget > 0) {
        s->ctx->glyph_estimate += glyphs.size() * 64u;
        if (s->ctx->glyph_estimate > s->ctx->glyph_budget) {
            s->ctx->glyph_estimate = 0;
            ++s->ctx->glyph_generations;
        }
    }
}

FgColor eval_gradient_stops(const FgGradientStop* stops, size_t count, float t) {
    if (count == 0) return {0, 0, 0, 0};
    if (t <= stops[0].offset) return stops[0].color;
    for (size_t i = 1; i < count; ++i) {
        if (t < stops[i].offset) {
            const float a = stops[i - 1].offset;
            const float b = stops[i].offset;
            if (b <= a) return stops[i].color;
            const float f = std::clamp((t - a) / (b - a), 0.0f, 1.0f);
            const auto lerp_u8 = [&](uint8_t c0, uint8_t c1) -> uint8_t {
                return static_cast<uint8_t>(std::lround(c0 + (c1 - c0) * f));
            };
            // Premultiplied interpolation matching CSS Images 3
            const float a0 = stops[i - 1].color.a / 255.0f;
            const float a1 = stops[i].color.a / 255.0f;
            const float ao = a0 + (a1 - a0) * f;
            if (ao <= 1e-6f) return {0, 0, 0, 0};
            const float r = (stops[i - 1].color.r * a0 * (1.0f - f) + stops[i].color.r * a1 * f) / ao;
            const float g = (stops[i - 1].color.g * a0 * (1.0f - f) + stops[i].color.g * a1 * f) / ao;
            const float bl = (stops[i - 1].color.b * a0 * (1.0f - f) + stops[i].color.b * a1 * f) / ao;
            return {static_cast<uint8_t>(std::clamp(std::lround(r), 0L, 255L)),
                    static_cast<uint8_t>(std::clamp(std::lround(g), 0L, 255L)),
                    static_cast<uint8_t>(std::clamp(std::lround(bl), 0L, 255L)),
                    lerp_u8(stops[i - 1].color.a, stops[i].color.a)};
        }
    }
    return stops[count - 1].color;
}

}  // namespace

// ============================================================================
// Extern "C" ABI Implementation
// ============================================================================

extern "C" int32_t fg_last_hresult(void) { return tl_last_hr; }

extern "C" uint64_t fg_process_private_bytes(void) {
    // Prefer /proc/self/smaps_rollup (Private_Clean + Private_Dirty)
    {
        std::ifstream f("/proc/self/smaps_rollup");
        if (f) {
            uint64_t priv_kb = 0;
            bool found = false;
            std::string line;
            while (std::getline(f, line)) {
                if (line.rfind("Private_Clean:", 0) == 0 || line.rfind("Private_Dirty:", 0) == 0) {
                    const char* p = line.c_str() + 14;
                    while (*p == ' ' || *p == '\t') ++p;
                    priv_kb += std::strtoull(p, nullptr, 10);
                    found = true;
                }
            }
            if (found) return priv_kb * 1024ull;
        }
    }
    // Fallback to /proc/self/statm
    std::ifstream statm("/proc/self/statm");
    if (statm) {
        uint64_t size = 0, resident = 0, shared = 0;
        if (statm >> size >> resident >> shared) {
            const long page = sysconf(_SC_PAGESIZE);
            const uint64_t ps = (page > 0) ? static_cast<uint64_t>(page) : 4096ull;
            const uint64_t priv = (resident > shared) ? (resident - shared) : resident;
            return priv * ps;
        }
    }
    return 0;
}

// ---- Context ----------------------------------------------------------------

extern "C" FgStatus fg_context_create(FgContext** out) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(out);
        *out = nullptr;
        if (!libs().ok || !ensure_ft_init()) return fail(FG_ERR_D2D, kHrFail);
        auto* ctx = new FgContext();
        ctx->thread_id = pthread_self();
        {
            std::lock_guard<std::mutex> lock(font_cache().mu);
            ctx->glyph_budget = font_cache().default_glyph_budget;
        }
        *out = ctx;
        return FG_OK;
    });
}

extern "C" FgStatus fg_context_destroy(FgContext* ctx) {
    return guarded([&]() -> FgStatus {
        if (!ctx) return FG_OK;
        FG_ON_THREAD(ctx);
        if (ctx->live != 0) return fail(FG_ERR_BUSY, kHrFail);
        delete ctx;
        return FG_OK;
    });
}

extern "C" FgStatus fg_context_glyph_stats(FgContext* ctx, FgGlyphStats* out) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(ctx && out);
        FG_ON_THREAD(ctx);
        out->estimate = ctx->glyph_estimate;
        out->budget = ctx->glyph_budget;
        out->generations = ctx->glyph_generations;
        return FG_OK;
    });
}

extern "C" FgStatus fg_context_set_glyph_budget(FgContext* ctx, uint64_t bytes) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(ctx);
        FG_ON_THREAD(ctx);
        ctx->glyph_budget = bytes;
        return FG_OK;
    });
}

extern "C" FgStatus fg_context_trim_glyphs(FgContext* ctx) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(ctx);
        FG_ON_THREAD(ctx);
        ctx->glyph_estimate = 0;
        ++ctx->glyph_generations;
        return FG_OK;
    });
}

extern "C" FgStatus fg_set_default_glyph_budget(uint64_t bytes) {
    return guarded([&]() -> FgStatus {
        std::lock_guard<std::mutex> lock(font_cache().mu);
        font_cache().default_glyph_budget = bytes;
        return FG_OK;
    });
}

// ---- Font Cache -------------------------------------------------------------

extern "C" FgStatus fg_font_cache_stats(FgFontCacheStats* out) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(out);
        auto& fc = font_cache();
        std::lock_guard<std::mutex> lock(fc.mu);
        // Recompute live counts
        uint64_t files = 0, file_bytes = 0, unused = 0, unused_bytes = 0;
        for (auto it = fc.lib_files.begin(); it != fc.lib_files.end();) {
            if (auto sp = it->second.lock()) {
                ++files;
                file_bytes += sp->data.size();
                ++it;
            } else {
                it = fc.lib_files.erase(it);
            }
        }
        for (const auto& u : fc.unused_files) {
            ++unused;
            unused_bytes += u->data.size();
        }
        fc.stats.files = files;
        fc.stats.file_bytes = file_bytes;
        fc.stats.unused_files = unused;
        fc.stats.unused_file_bytes = unused_bytes;
        *out = fc.stats;
        return FG_OK;
    });
}

extern "C" FgStatus fg_font_cache_set_budget(uint64_t unused_file_bytes) {
    return guarded([&]() -> FgStatus {
        auto& fc = font_cache();
        std::lock_guard<std::mutex> lock(fc.mu);
        fc.stats.file_budget = unused_file_bytes;
        uint64_t total = 0;
        for (const auto& u : fc.unused_files) total += u->data.size();
        while (!fc.unused_files.empty() && total > unused_file_bytes) {
            total -= fc.unused_files.front()->data.size();
            fc.unused_files.erase(fc.unused_files.begin());
            ++fc.stats.file_evictions;
        }
        return FG_OK;
    });
}

extern "C" FgStatus fg_font_cache_trim(void) {
    return guarded([&]() -> FgStatus {
        auto& fc = font_cache();
        std::lock_guard<std::mutex> lock(fc.mu);
        fc.stats.file_evictions += fc.unused_files.size();
        fc.unused_files.clear();
        for (auto it = fc.lib_files.begin(); it != fc.lib_files.end();) {
            if (it->second.expired()) it = fc.lib_files.erase(it);
            else ++it;
        }
        return FG_OK;
    });
}

// ---- Font Library -----------------------------------------------------------

extern "C" FgStatus fg_font_library_create(FgContext* ctx, FgFontLibrary** out) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(out);
        *out = nullptr;
        FG_REQUIRE(ctx);
        FG_ON_THREAD(ctx);
        auto* lib = new FgFontLibrary();
        lib->ctx = ctx;
        ++ctx->live;
        *out = lib;
        return FG_OK;
    });
}

extern "C" FgStatus fg_font_library_set_partition(FgFontLibrary* library, FgStr partition) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(library);
        FG_ON_THREAD(library->ctx);
        FG_REQUIRE(partition.len <= 256 && (partition.ptr || partition.len == 0));
        library->partition.assign(partition.ptr ? partition.ptr : "", partition.len);
        return FG_OK;
    });
}

extern "C" void fg_font_library_destroy(FgFontLibrary* library) {
    if (!library) return;
    if (library->ctx && library->ctx->live > 0) --library->ctx->live;
    delete library;
}

extern "C" FgStatus fg_font_library_add(FgFontLibrary* library, const uint8_t* bytes, size_t len,
                                        const FgFaceOverride* face_override, uint32_t* out_source,
                                        uint32_t* out_faces) {
    return guarded([&]() -> FgStatus {
        if (out_source) *out_source = 0;
        if (out_faces) *out_faces = 0;
        FG_REQUIRE(library && out_source && out_faces);
        FG_ON_THREAD(library->ctx);
        FG_REQUIRE(bytes || len == 0);

        std::string ov_family;
        uint16_t ov_weight = 400;
        uint8_t ov_style = FG_STYLE_NORMAL;
        if (face_override) {
            FG_REQUIRE(face_override->style <= FG_STYLE_ITALIC);
            FG_REQUIRE(face_override->family.ptr && face_override->family.len > 0 &&
                       face_override->family.len <= 256);
            ov_family = trim_family(face_override->family);
            FG_REQUIRE(!ov_family.empty());
            ov_weight = std::clamp<uint16_t>(face_override->weight, 1, 999);
            ov_style = face_override->style;
        }

        if (len > FG_MAX_FONT_BYTES) return fail(FG_ERR_TOO_LARGE, kHrInvalidArg);
        if (len < 12) return fail(FG_ERR_BAD_FONT, kHrFail);

        // Unpack WOFF1 if needed, or validate SFNT
        std::vector<uint8_t> sfnt;
        bool was_packed = false;
        if (std::memcmp(bytes, "wOFF", 4) == 0) {
            const FgStatus st = fg_unix::unpack_woff1(bytes, len, libs().zlib, sfnt);
            if (st != FG_OK) return fail(st, kHrFail);
            was_packed = true;
        } else {
            if (!fg_unix::sfnt_is_whole(bytes, len)) return fail(FG_ERR_BAD_FONT, kHrFail);
            sfnt.assign(bytes, bytes + len);
        }

        // Deduplicate by (partition, content hash + size) in font cache
        const uint32_t crc = fg_unix::png_crc32(bytes, len);
        std::string key = library->partition + "|" + std::to_string(len) + "|" + std::to_string(crc);
        std::shared_ptr<FontBytes> fb;
        {
            auto& fc = font_cache();
            std::lock_guard<std::mutex> lock(fc.mu);
            auto it = fc.lib_files.find(key);
            if (it != fc.lib_files.end()) {
                auto existing = it->second.lock();
                if (existing && existing->data == sfnt) {
                    fb = existing;
                    ++fc.stats.file_hits;
                }
            }
            if (!fb) {
                fb = std::make_shared<FontBytes>();
                fb->data = std::move(sfnt);
                fb->key = key;
                fb->original_size = len;
                fb->was_packed = was_packed;
                fc.lib_files[key] = fb;
                ++fc.stats.file_misses;
                if (was_packed) ++fc.stats.unpacks;
            }
        }

        const auto& l = libs();
        hb_blob_t* probe_blob = l.hb_blob_create(
            reinterpret_cast<const char*>(fb->data.data()),
            static_cast<unsigned int>(fb->data.size()),
            HB_MEMORY_MODE_READONLY, nullptr, nullptr);
        if (!probe_blob) return fail(FG_ERR_BAD_FONT, kHrFail);
        const unsigned int count = l.hb_face_count(probe_blob);
        l.hb_blob_destroy(probe_blob);
        if (count == 0) return fail(FG_ERR_BAD_FONT, kHrFail);

        auto src = std::make_shared<LibrarySource>();
        src->id = library->next_id++;
        src->bytes = fb;

        const uint32_t load_count = face_override ? 1u : count;
        for (uint32_t fi = 0; fi < load_count; ++fi) {
            auto fd = build_face_data(fb, fi);
            if (!fd) return fail(FG_ERR_BAD_FONT, kHrFail);
            // Verify FreeType can also open this face
            cairo_font_face_t* test_cf = fd->create_cairo_face(false, false);
            if (!test_cf) return fail(FG_ERR_BAD_FONT, kHrFail);
            l.cairo_font_face_destroy(test_cf);

            LibraryFace lf;
            lf.data = fd;
            if (face_override) {
                lf.family = ov_family;
                lf.weight = ov_weight;
                lf.style = ov_style;
                lf.own_name = false;
            } else {
                lf.family = fd->family.empty() ? "Unnamed" : fd->family;
                lf.weight = fd->weight;
                lf.style = fd->style;
                lf.own_name = true;
            }
            src->faces.push_back(std::move(lf));
        }

        library->sources.push_back(src);
        library->snapshot.reset();
        *out_source = src->id;
        *out_faces = static_cast<uint32_t>(src->faces.size());
        return FG_OK;
    });
}

extern "C" FgStatus fg_font_library_face(const FgFontLibrary* library, uint32_t source,
                                         uint32_t index, FgFaceInfo* out, char* buf, size_t cap,
                                         size_t* out_len) {
    return guarded([&]() -> FgStatus {
        if (out_len) *out_len = 0;
        FG_REQUIRE(library && out && out_len && (buf || cap == 0));
        FG_ON_THREAD(library->ctx);
        for (const auto& s : library->sources) {
            if (s->id == source) {
                if (index >= s->faces.size()) return fail(FG_ERR_INVALID_ARG, kHrInvalidArg);
                const auto& f = s->faces[index];
                out->weight = f.weight;
                out->style = f.style;
                out->own_name = f.own_name ? 1 : 0;
                *out_len = f.family.size();
                if (buf && cap > 0) {
                    std::memcpy(buf, f.family.data(), std::min(cap, f.family.size()));
                }
                return FG_OK;
            }
        }
        return fail(FG_ERR_INVALID_ARG, kHrInvalidArg);
    });
}

extern "C" FgStatus fg_font_library_remove(FgFontLibrary* library, uint32_t source,
                                           uint8_t* out_removed) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(library && out_removed);
        FG_ON_THREAD(library->ctx);
        *out_removed = 0;
        for (auto it = library->sources.begin(); it != library->sources.end(); ++it) {
            if ((*it)->id == source) {
                library->sources.erase(it);
                library->snapshot.reset();
                *out_removed = 1;
                break;
            }
        }
        return FG_OK;
    });
}

// ---- Fonts, Metrics, Measurement & Outlines ---------------------------------

extern "C" FgStatus fg_font_create(FgContext* ctx, FgFontLibrary* library, const FgFontDesc* desc,
                                   FgFont** out) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(out);
        *out = nullptr;
        FG_REQUIRE(ctx && desc);
        FG_ON_THREAD(ctx);
        FG_REQUIRE(std::isfinite(desc->size) && desc->size >= 0.0f);
        FG_REQUIRE(desc->families || desc->family_count == 0);
        if (library) FG_ON_THREAD(library->ctx);

        const uint16_t req_weight = std::clamp<uint16_t>(desc->weight, 1, 999);
        const bool req_italic = desc->italic != 0;

        std::shared_ptr<LibrarySnapshot> snap;
        if (library && !library->sources.empty()) {
            if (!library->snapshot) {
                library->snapshot = std::make_shared<LibrarySnapshot>();
                library->snapshot->sources = library->sources;
            }
            snap = library->snapshot;
        }

        std::shared_ptr<FontFaceData> matched_face;
        std::string matched_family;
        uint16_t face_weight = 400;
        uint8_t face_style = FG_STYLE_NORMAL;
        bool from_lib = false;

        auto find_in_snap = [&](const std::string& name) -> bool {
            if (!snap) return false;
            const std::string lower = ascii_lower(name);
            const LibraryFace* best = nullptr;
            int best_score = INT32_MAX;
            // Newest source wins on ties
            for (size_t si = snap->sources.size(); si-- > 0;) {
                const auto& src = snap->sources[si];
                for (const auto& f : src->faces) {
                    if (ascii_lower(f.family) != lower) continue;
                    const bool f_italic = (f.style != FG_STYLE_NORMAL);
                    const int style_pen = (f_italic == req_italic) ? 0 : 10000;
                    const int weight_pen = std::abs(static_cast<int>(f.weight) - static_cast<int>(req_weight));
                    const int score = style_pen + weight_pen;
                    if (score < best_score) {
                        best_score = score;
                        best = &f;
                    }
                }
            }
            if (!best) return false;
            matched_face = best->data;
            matched_family = best->family;
            face_weight = best->weight;
            face_style = best->style;
            from_lib = true;
            return true;
        };

        for (size_t i = 0; i < desc->family_count && !matched_face; ++i) {
            const std::string name = trim_family(desc->families[i]);
            if (name.empty()) continue;
            const std::string lower = ascii_lower(name);
            std::string fc_gen;
            if (is_generic_family(lower, &fc_gen)) {
                matched_face = match_fc_family(fc_gen, req_weight, req_italic);
                if (matched_face) {
                    matched_family = matched_face->family;
                    face_weight = matched_face->weight;
                    face_style = matched_face->style;
                }
                continue;
            }
            if (find_in_snap(name)) break;
            bool sys_found = false;
            const std::string resolved = resolve_system_alias(name, &sys_found);
            if (sys_found) {
                matched_face = match_fc_family(resolved, req_weight, req_italic);
                if (matched_face) {
                    matched_family = matched_face->family;
                    face_weight = matched_face->weight;
                    face_style = matched_face->style;
                }
            }
        }

        if (!matched_face) {
            std::string def_serif;
            is_generic_family("serif", &def_serif);
            matched_face = match_fc_family(def_serif, req_weight, req_italic);
            if (!matched_face) matched_face = match_fc_family("sans-serif", req_weight, req_italic);
            if (!matched_face) return fail(FG_ERR_DWRITE, kHrFail);
            matched_family = matched_face->family;
            face_weight = matched_face->weight;
            face_style = matched_face->style;
        }

        auto* font = new FgFont();
        font->ctx = ctx;
        if (from_lib) font->snapshot = snap;
        font->face = matched_face;
        font->family = matched_family;
        font->size = desc->size;
        font->weight = req_weight;
        font->italic = req_italic;
        font->synth_bold = (req_weight >= 600 && face_weight < 600);
        font->synth_italic = (req_italic && face_style == FG_STYLE_NORMAL);
        font->metrics = compute_font_metrics(*matched_face, desc->size);
        ++ctx->live;
        *out = font;
        return FG_OK;
    });
}

extern "C" void fg_font_destroy(FgFont* font) {
    if (!font) return;
    if (font->ctx && font->ctx->live > 0) --font->ctx->live;
    delete font;
}

extern "C" FgStatus fg_font_metrics(const FgFont* font, FgFontMetrics* out) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(font && out);
        FG_ON_THREAD(font->ctx);
        *out = font->metrics;
        return FG_OK;
    });
}

extern "C" FgStatus fg_font_family(const FgFont* font, char* buf, size_t cap, size_t* out_len) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(font && out_len && (buf || cap == 0));
        FG_ON_THREAD(font->ctx);
        *out_len = font->family.size();
        if (buf && cap > 0) {
            std::memcpy(buf, font->family.data(), std::min(cap, font->family.size()));
        }
        return FG_OK;
    });
}

extern "C" FgStatus fg_font_measure(const FgFont* font, const char* utf8, size_t len,
                                    float* advances, size_t cap, size_t* out_count,
                                    float* out_width) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(font && out_count && out_width && (utf8 || len == 0) && (advances || cap == 0));
        FG_ON_THREAD(font->ctx);
        if (len > (size_t{1} << 24)) return fail(FG_ERR_TOO_LARGE, kHrInvalidArg);
        const auto shaped = shape_text(font, utf8, len, nullptr);
        *out_count = shaped.char_advances.size();
        *out_width = shaped.width;
        if (advances && cap > 0) {
            const size_t n = std::min(cap, shaped.char_advances.size());
            std::memcpy(advances, shaped.char_advances.data(), n * sizeof(float));
        }
        return FG_OK;
    });
}

extern "C" FgStatus fg_font_upright_advances(const FgFont* font, const char* utf8, size_t len,
                                             float* advances, size_t cap, size_t* out_count) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(font && out_count && (utf8 || len == 0) && (advances || cap == 0));
        FG_ON_THREAD(font->ctx);
        if (len > (size_t{1} << 24)) return fail(FG_ERR_TOO_LARGE, kHrInvalidArg);
        std::vector<uint32_t> cps;
        fg_unix::decode_utf8(utf8, len, true, cps);
        const size_t n = cps.size();
        *out_count = n;
        if (n == 0) return FG_OK;

        std::vector<float> res(n, 0.0f);
        if (font->size > 0.0f && font->face) {
            const auto& l = libs();
            // Shape horizontally first to detect multi-char clusters (combining marks)
            const auto shaped = shape_text(font, utf8, len, nullptr);
            std::vector<bool> is_cluster_start(n, false);
            for (const auto& g : shaped.glyphs) {
                if (g.cluster < n) is_cluster_start[g.cluster] = true;
            }
            const float default_adv = font->metrics.ascent + font->metrics.descent;
            for (size_t i = 0; i < n; ++i) {
                if (!is_cluster_start[i]) {
                    res[i] = 0.0f;
                    continue;
                }
                const uint32_t cp = cps[i];
                auto face = font->face;
                uint32_t gid = 0;
                if (!l.hb_font_get_nominal_glyph(face->hb_font, cp, &gid)) {
                    auto fb = fallback_face_for_codepoint(cp, font->weight, font->italic);
                    if (fb && l.hb_font_get_nominal_glyph(fb->hb_font, cp, &gid)) {
                        face = fb;
                    }
                }
                if (face->has_vmtx && gid != 0) {
                    const int32_t vadv = l.hb_font_get_glyph_v_advance(face->hb_font, gid);
                    const float px = static_cast<float>(std::abs(vadv) * static_cast<double>(font->size) /
                                                        static_cast<double>(face->upem));
                    res[i] = px > 0.0f ? px : default_adv;
                } else {
                    res[i] = default_adv > 0.0f ? default_adv : font->size;
                }
            }
        }
        if (advances && cap > 0) {
            std::memcpy(advances, res.data(), std::min(cap, n) * sizeof(float));
        }
        return FG_OK;
    });
}

extern "C" FgStatus fg_font_shape_run(const FgFont* font, const char* utf8, size_t len,
                                      const FgRunOptions* options, uint8_t want_outline,
                                      FgTextRun** out) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(out);
        *out = nullptr;
        FG_REQUIRE(font && (utf8 || len == 0));
        FG_ON_THREAD(font->ctx);
        if (options) {
            FG_REQUIRE(std::isfinite(options->letter_spacing) && std::isfinite(options->word_spacing));
            FG_REQUIRE(options->feature_count <= FG_MAX_RUN_FEATURES);
            FG_REQUIRE(options->features || options->feature_count == 0);
        }
        if (len > (size_t{1} << 24)) return fail(FG_ERR_TOO_LARGE, kHrInvalidArg);

        auto* run = new FgTextRun();
        const auto shaped = shape_text(font, utf8, len, options);
        run->width = shaped.width;

        const auto& l = libs();
        hb_draw_funcs_t* df = shared_draw_funcs();
        if (df && l.hb_font_draw_glyph && font->size > 0.0f) {
            for (const auto& g : shaped.glyphs) {
                OutlineCollector col;
                col.run = run;
                col.want_outline = (want_outline != 0);
                col.gx = g.x;
                col.gy = g.y;
                col.scale = static_cast<double>(font->size) / static_cast<double>(g.face->upem);
                col.slant = g.synth_italic ? 0.25f : 0.0f;
                l.hb_font_draw_glyph(g.face->hb_font, g.glyph_id, df, &col);
            }
        }
        *out = run;
        return FG_OK;
    });
}

extern "C" FgStatus fg_text_run_info(const FgTextRun* run, FgTextRunInfo* out) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(run && out);
        out->width = run->width;
        out->has_ink = run->has_ink ? 1 : 0;
        out->truncated = run->truncated ? 1 : 0;
        out->ink_left = run->ink_left;
        out->ink_top = run->ink_top;
        out->ink_right = run->ink_right;
        out->ink_bottom = run->ink_bottom;
        out->verbs = run->verbs.empty() ? nullptr : run->verbs.data();
        out->verb_count = run->verbs.size();
        out->coords = run->coords.empty() ? nullptr : run->coords.data();
        out->coord_count = run->coords.size();
        return FG_OK;
    });
}

extern "C" void fg_text_run_destroy(FgTextRun* run) { delete run; }

// ---- Images -----------------------------------------------------------------

namespace {

FgStatus decode_any_image(const uint8_t* bytes, size_t len, uint32_t req_w, uint32_t req_h,
                          uint32_t* out_w, uint32_t* out_h, std::vector<uint8_t>& out_pbgra) {
    if (len == 0) return fail(FG_ERR_UNSUPPORTED_IMAGE, kHrFail);
    if (fg_unix::is_png_signature(bytes, len)) {
        const FgStatus st = fg_unix::decode_png(bytes, len, libs().zlib, out_w, out_h, out_pbgra);
        return st == FG_OK ? FG_OK : fail(st, kHrFail);
    }
    if (is_jpeg_signature(bytes, len)) {
        const FgStatus st = decode_jpeg(bytes, len, req_w, req_h, out_w, out_h, out_pbgra);
        return st == FG_OK ? FG_OK : fail(st, kHrFail);
    }
    if (fg_unix::is_bmp_signature(bytes, len)) {
        const FgStatus st = fg_unix::decode_bmp(bytes, len, out_w, out_h, out_pbgra);
        return st == FG_OK ? FG_OK : fail(st, kHrFail);
    }
    if (fg_unix::is_gif_signature(bytes, len)) {
        const FgStatus st = fg_unix::decode_gif(bytes, len, out_w, out_h, out_pbgra);
        return st == FG_OK ? FG_OK : fail(st, kHrFail);
    }
    if (is_webp_signature(bytes, len)) {
        const auto& l = libs();
        if (!l.WebPGetInfo || !l.WebPDecodeBGRAInto) {
            return fail(FG_ERR_UNSUPPORTED_IMAGE, kHrFail);
        }
        int w = 0, h = 0;
        if (!l.WebPGetInfo(bytes, len, &w, &h) || w <= 0 || h <= 0) {
            return fail(FG_ERR_BAD_IMAGE, kHrFail);
        }
        if (fg_unix::image_dims_too_large(static_cast<uint32_t>(w), static_cast<uint32_t>(h))) {
            return fail(FG_ERR_TOO_LARGE, kHrInvalidArg);
        }
        std::vector<uint8_t> bgra(size_t{static_cast<uint32_t>(w)} * size_t{static_cast<uint32_t>(h)} * 4u);
        if (!l.WebPDecodeBGRAInto(bytes, len, bgra.data(), bgra.size(), w * 4)) {
            return fail(FG_ERR_BAD_IMAGE, kHrFail);
        }
        // Premultiply BGRA in place
        for (size_t i = 0; i < bgra.size(); i += 4) {
            const uint32_t a = bgra[i + 3];
            if (a == 0) {
                bgra[i] = bgra[i + 1] = bgra[i + 2] = 0;
            } else if (a < 255) {
                bgra[i + 0] = fg_unix::premultiply(bgra[i + 0], a);
                bgra[i + 1] = fg_unix::premultiply(bgra[i + 1], a);
                bgra[i + 2] = fg_unix::premultiply(bgra[i + 2], a);
            }
        }
        out_pbgra = std::move(bgra);
        *out_w = static_cast<uint32_t>(w);
        *out_h = static_cast<uint32_t>(h);
        return FG_OK;
    }
    return fail(FG_ERR_UNSUPPORTED_IMAGE, kHrFail);
}

}  // namespace

extern "C" FgStatus fg_image_probe(FgContext* ctx, const uint8_t* bytes, size_t len,
                                   uint32_t* width, uint32_t* height) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(ctx && width && height && (bytes || len == 0));
        FG_ON_THREAD(ctx);
        *width = *height = 0;
        if (len == 0) return fail(FG_ERR_UNSUPPORTED_IMAGE, kHrFail);
        if (fg_unix::is_png_signature(bytes, len)) {
            const FgStatus st = fg_unix::probe_png(bytes, len, width, height);
            return st == FG_OK ? FG_OK : fail(st, kHrFail);
        }
        if (is_jpeg_signature(bytes, len)) {
            const FgStatus st = probe_jpeg(bytes, len, width, height);
            return st == FG_OK ? FG_OK : fail(st, kHrFail);
        }
        if (fg_unix::is_bmp_signature(bytes, len)) {
            const FgStatus st = fg_unix::probe_bmp(bytes, len, width, height);
            return st == FG_OK ? FG_OK : fail(st, kHrFail);
        }
        if (fg_unix::is_gif_signature(bytes, len)) {
            const FgStatus st = fg_unix::probe_gif(bytes, len, width, height);
            return st == FG_OK ? FG_OK : fail(st, kHrFail);
        }
        if (is_webp_signature(bytes, len)) {
            const auto& l = libs();
            if (!l.WebPGetInfo) return fail(FG_ERR_UNSUPPORTED_IMAGE, kHrFail);
            int w = 0, h = 0;
            if (!l.WebPGetInfo(bytes, len, &w, &h) || w <= 0 || h <= 0) {
                return fail(FG_ERR_BAD_IMAGE, kHrFail);
            }
            if (fg_unix::image_dims_too_large(static_cast<uint32_t>(w), static_cast<uint32_t>(h))) {
                return fail(FG_ERR_TOO_LARGE, kHrInvalidArg);
            }
            *width = static_cast<uint32_t>(w);
            *height = static_cast<uint32_t>(h);
            return FG_OK;
        }
        return fail(FG_ERR_UNSUPPORTED_IMAGE, kHrFail);
    });
}

extern "C" FgStatus fg_image_decode(FgContext* ctx, const uint8_t* bytes, size_t len,
                                    FgImage** out) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(out);
        *out = nullptr;
        FG_REQUIRE(ctx && (bytes || len == 0));
        FG_ON_THREAD(ctx);
        uint32_t w = 0, h = 0;
        std::vector<uint8_t> pbgra;
        const FgStatus st = decode_any_image(bytes, len, 0, 0, &w, &h, pbgra);
        if (st != FG_OK) return st;
        auto* img = new FgImage();
        img->ctx = ctx;
        img->width = w;
        img->height = h;
        img->pbgra = std::move(pbgra);
        ++ctx->live;
        *out = img;
        return FG_OK;
    });
}

extern "C" FgStatus fg_image_decode_scaled(FgContext* ctx, const uint8_t* bytes, size_t len,
                                           uint32_t width, uint32_t height, FgImage** out) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(out);
        *out = nullptr;
        FG_REQUIRE(ctx && (bytes || len == 0) && width > 0 && height > 0);
        FG_ON_THREAD(ctx);
        uint32_t sw = 0, sh = 0;
        std::vector<uint8_t> pbgra;
        const FgStatus st = decode_any_image(bytes, len, width, height, &sw, &sh, pbgra);
        if (st != FG_OK) return st;
        const uint32_t tw = std::min(width, sw);
        const uint32_t th = std::min(height, sh);
        if (tw != sw || th != sh) {
            std::vector<uint8_t> scaled(size_t{tw} * size_t{th} * 4u);
            fg_unix::scale_pbgra(pbgra.data(), sw, sh, scaled.data(), tw, th);
            pbgra = std::move(scaled);
            sw = tw;
            sh = th;
        }
        auto* img = new FgImage();
        img->ctx = ctx;
        img->width = sw;
        img->height = sh;
        img->pbgra = std::move(pbgra);
        ++ctx->live;
        *out = img;
        return FG_OK;
    });
}

extern "C" FgStatus fg_image_from_rgba(FgContext* ctx, uint32_t width, uint32_t height,
                                       const uint8_t* rgba, size_t len, FgImage** out) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(out);
        *out = nullptr;
        FG_REQUIRE(ctx && width > 0 && height > 0);
        FG_ON_THREAD(ctx);
        if (fg_unix::image_dims_too_large(width, height)) {
            return fail(FG_ERR_TOO_LARGE, kHrInvalidArg);
        }
        const uint64_t expected = uint64_t{width} * uint64_t{height} * 4u;
        FG_REQUIRE(rgba && len == expected);
        auto* img = new FgImage();
        img->ctx = ctx;
        img->width = width;
        img->height = height;
        img->pbgra.resize(static_cast<size_t>(expected));
        for (uint32_t y = 0; y < height; ++y) {
            fg_unix::rgba_row_to_pbgra(rgba + size_t{y} * width * 4u,
                                       img->pbgra.data() + size_t{y} * width * 4u, width);
        }
        ++ctx->live;
        *out = img;
        return FG_OK;
    });
}

extern "C" void fg_image_destroy(FgImage* image) {
    if (!image) return;
    if (image->ctx && image->ctx->live > 0) --image->ctx->live;
    delete image;
}

extern "C" FgStatus fg_image_size(const FgImage* image, uint32_t* width, uint32_t* height) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(image && width && height);
        FG_ON_THREAD(image->ctx);
        *width = image->width;
        *height = image->height;
        return FG_OK;
    });
}

extern "C" FgStatus fg_image_read_rgba(const FgImage* image, uint8_t* out, size_t out_len) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(image && out);
        FG_ON_THREAD(image->ctx);
        const size_t expected = size_t{image->width} * size_t{image->height} * 4u;
        FG_REQUIRE(out_len == expected);
        for (uint32_t y = 0; y < image->height; ++y) {
            fg_unix::pbgra_row_to_rgba(image->pbgra.data() + size_t{y} * image->width * 4u,
                                       out + size_t{y} * image->width * 4u, image->width);
        }
        return FG_OK;
    });
}

extern "C" FgStatus fg_encode_rgba_png(FgContext* ctx, uint32_t width, uint32_t height,
                                       const uint8_t* rgba, size_t len, FgAllocFn alloc,
                                       void* user, size_t* out_len) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(ctx && rgba && alloc && out_len && width > 0 && height > 0);
        FG_ON_THREAD(ctx);
        if (width > FG_MAX_ENCODE_SIDE || height > FG_MAX_ENCODE_SIDE) {
            return fail(FG_ERR_TOO_LARGE, kHrInvalidArg);
        }
        FG_REQUIRE(len == size_t{width} * size_t{height} * 4u);
        const FgStatus st = fg_unix::encode_png_rgba(width, height, rgba, libs().zlib, alloc, user, out_len);
        return st == FG_OK ? FG_OK : fail(st, kHrFail);
    });
}

extern "C" FgStatus fg_encode_rgba_jpeg(FgContext* ctx, uint32_t width, uint32_t height,
                                        const uint8_t* rgba, size_t len, float quality,
                                        FgAllocFn alloc, void* user, size_t* out_len) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(ctx && rgba && alloc && out_len && width > 0 && height > 0 && std::isfinite(quality));
        FG_ON_THREAD(ctx);
        if (width > FG_MAX_ENCODE_SIDE || height > FG_MAX_ENCODE_SIDE) {
            return fail(FG_ERR_TOO_LARGE, kHrInvalidArg);
        }
        FG_REQUIRE(len == size_t{width} * size_t{height} * 4u);
        const FgStatus st = encode_jpeg_rgba(width, height, rgba, quality, alloc, user, out_len);
        return st == FG_OK ? FG_OK : fail(st, kHrFail);
    });
}

// ---- Surfaces ---------------------------------------------------------------

extern "C" FgStatus fg_surface_create(FgContext* ctx, uint32_t width, uint32_t height, float scale,
                                      FgSurface** out) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(out);
        *out = nullptr;
        FG_REQUIRE(ctx && width > 0 && height > 0 && std::isfinite(scale) &&
                   scale > 0.0f && scale <= kMaxScale);
        FG_ON_THREAD(ctx);
        if (width > FG_MAX_SURFACE_SIDE || height > FG_MAX_SURFACE_SIDE) {
            return fail(FG_ERR_TOO_LARGE, kHrInvalidArg);
        }
        const auto& l = libs();
        auto* s = new FgSurface();
        s->ctx = ctx;
        s->width = width;
        s->height = height;
        s->scale = scale;
        s->root_surf = l.cairo_image_surface_create(CAIRO_FORMAT_ARGB32,
                                                    static_cast<int>(width), static_cast<int>(height));
        if (!s->root_surf || l.cairo_surface_status(s->root_surf) != 0) {
            delete s;
            return fail(FG_ERR_OUT_OF_MEMORY, kHrOutOfMemory);
        }
        s->root_cr = l.cairo_create(s->root_surf);
        if (!s->root_cr || l.cairo_status(s->root_cr) != 0) {
            delete s;
            return fail(FG_ERR_OUT_OF_MEMORY, kHrOutOfMemory);
        }
        s->cr = s->root_cr;
        s->stats.layer_budget = std::max(kMinLayerBudget, uint64_t{width} * uint64_t{height} * 8u);
        rebuild_active_target_state(s);
        ++ctx->live;
        *out = s;
        return FG_OK;
    });
}

extern "C" void fg_surface_destroy(FgSurface* surface) {
    if (!surface) return;
    if (surface->ctx && surface->ctx->live > 0) --surface->ctx->live;
    delete surface;
}

extern "C" FgStatus fg_surface_clear(FgSurface* surface, FgColor color) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface);
        FG_ON_THREAD(surface->ctx);
        return emit_draw(surface, surface_dev_rect(surface), false, [color](FgSurface* s) {
            const auto& l = libs();
            l.cairo_set_operator(s->cr, CAIRO_OPERATOR_SOURCE);
            set_source_color(s, color);
            l.cairo_paint(s->cr);
            l.cairo_set_operator(s->cr, CAIRO_OPERATOR_OVER);
            return FG_OK;
        });
    });
}

extern "C" FgStatus fg_surface_fill_rect(FgSurface* surface, FgRect rect, FgColor color) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && is_finite_rect(rect));
        FG_ON_THREAD(surface->ctx);
        if (is_empty_rect(rect) || color.a == 0) return FG_OK;
        const DevRect db = device_bounds(surface, rect, surface->current_transform);
        return emit_draw(surface, db, true, [rect, color](FgSurface* s) {
            const auto& l = libs();
            set_source_color(s, color);
            l.cairo_new_path(s->cr);
            l.cairo_rectangle(s->cr, rect.x, rect.y, rect.w, rect.h);
            l.cairo_fill(s->cr);
            return FG_OK;
        });
    });
}

extern "C" FgStatus fg_surface_fill_rounded_rect(FgSurface* surface, FgRect rect,
                                                 const float* radii, FgColor color) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && is_finite_rect(rect) && is_finite_radii(radii));
        FG_ON_THREAD(surface->ctx);
        if (is_empty_rect(rect) || color.a == 0) return FG_OK;
        std::array<float, 4> rv{radii[0], radii[1], radii[2], radii[3]};
        const DevRect db = device_bounds(surface, rect, surface->current_transform);
        return emit_draw(surface, db, true, [rect, rv, color](FgSurface* s) {
            const auto& l = libs();
            float r[4];
            clamp_radii(rect.w, rect.h, rv.data(), r);
            set_source_color(s, color);
            l.cairo_new_path(s->cr);
            add_rounded_rect_path(s->cr, rect, r);
            l.cairo_fill(s->cr);
            return FG_OK;
        });
    });
}

extern "C" FgStatus fg_surface_stroke_rect(FgSurface* surface, FgRect rect, float width,
                                           FgColor color) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && is_finite_rect(rect) && std::isfinite(width));
        FG_ON_THREAD(surface->ctx);
        if (is_empty_rect(rect) || !(width > 0.0f) || color.a == 0) return FG_OK;
        const DevRect db = device_bounds(surface, rect, surface->current_transform);
        return emit_draw(surface, db, true, [rect, width, color](FgSurface* s) {
            const auto& l = libs();
            set_source_color(s, color);
            l.cairo_new_path(s->cr);
            l.cairo_rectangle(s->cr, rect.x, rect.y, rect.w, rect.h);
            const float iw = rect.w - 2.0f * width;
            const float ih = rect.h - 2.0f * width;
            if (iw > 0.0f && ih > 0.0f) {
                l.cairo_rectangle(s->cr, rect.x + width, rect.y + width, iw, ih);
            }
            l.cairo_set_fill_rule(s->cr, CAIRO_FILL_RULE_EVEN_ODD);
            l.cairo_fill(s->cr);
            l.cairo_set_fill_rule(s->cr, CAIRO_FILL_RULE_WINDING);
            return FG_OK;
        });
    });
}

extern "C" FgStatus fg_surface_stroke_rounded_rect(FgSurface* surface, FgRect rect,
                                                   const float* radii, float width, FgColor color) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && is_finite_rect(rect) && is_finite_radii(radii) && std::isfinite(width));
        FG_ON_THREAD(surface->ctx);
        if (is_empty_rect(rect) || !(width > 0.0f) || color.a == 0) return FG_OK;
        std::array<float, 4> rv{radii[0], radii[1], radii[2], radii[3]};
        const DevRect db = device_bounds(surface, rect, surface->current_transform);
        return emit_draw(surface, db, true, [rect, rv, width, color](FgSurface* s) {
            const auto& l = libs();
            float r_out[4];
            clamp_radii(rect.w, rect.h, rv.data(), r_out);
            set_source_color(s, color);
            l.cairo_new_path(s->cr);
            add_rounded_rect_path(s->cr, rect, r_out);
            const float iw = rect.w - 2.0f * width;
            const float ih = rect.h - 2.0f * width;
            if (iw > 0.0f && ih > 0.0f) {
                FgRect inner{rect.x + width, rect.y + width, iw, ih};
                float r_in[4];
                for (int i = 0; i < 4; ++i) r_in[i] = std::max(0.0f, r_out[i] - width);
                clamp_radii(iw, ih, r_in, r_in);
                add_rounded_rect_path(s->cr, inner, r_in);
            }
            l.cairo_set_fill_rule(s->cr, CAIRO_FILL_RULE_EVEN_ODD);
            l.cairo_fill(s->cr);
            l.cairo_set_fill_rule(s->cr, CAIRO_FILL_RULE_WINDING);
            return FG_OK;
        });
    });
}

extern "C" FgStatus fg_surface_draw_border(FgSurface* surface, FgRect rect, const float* widths,
                                           const FgColor* colors) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && is_finite_rect(rect) && widths && colors);
        FG_ON_THREAD(surface->ctx);
        for (int i = 0; i < 4; ++i) FG_REQUIRE(std::isfinite(widths[i]));
        if (is_empty_rect(rect)) return FG_OK;
        std::array<float, 4> wv{std::max(0.0f, widths[0]), std::max(0.0f, widths[1]),
                                std::max(0.0f, widths[2]), std::max(0.0f, widths[3])};
        if (wv[0] == 0.0f && wv[1] == 0.0f && wv[2] == 0.0f && wv[3] == 0.0f) return FG_OK;
        std::array<FgColor, 4> cv{colors[0], colors[1], colors[2], colors[3]};
        const DevRect db = device_bounds(surface, rect, surface->current_transform);

        return emit_draw(surface, db, true, [rect, wv, cv](FgSurface* s) {
            const auto& l = libs();
            float wt = wv[0], wr = wv[1], wb = wv[2], wl = wv[3];
            if (wt + wb > rect.h) {
                const float k = rect.h / (wt + wb);
                wt *= k; wb *= k;
            }
            if (wl + wr > rect.w) {
                const float k = rect.w / (wl + wr);
                wl *= k; wr *= k;
            }
            const float x0 = rect.x, y0 = rect.y, x1 = rect.x + rect.w, y1 = rect.y + rect.h;
            const float ix0 = x0 + wl, iy0 = y0 + wt, ix1 = x1 - wr, iy1 = y1 - wb;

            auto same_col = [](FgColor a, FgColor b) {
                return a.r == b.r && a.g == b.g && a.b == b.b && a.a == b.a;
            };
            if (same_col(cv[0], cv[1]) && same_col(cv[1], cv[2]) && same_col(cv[2], cv[3])) {
                if (cv[0].a == 0) return FG_OK;
                set_source_color(s, cv[0]);
                l.cairo_new_path(s->cr);
                l.cairo_rectangle(s->cr, x0, y0, rect.w, rect.h);
                if (ix1 > ix0 && iy1 > iy0) l.cairo_rectangle(s->cr, ix0, iy0, ix1 - ix0, iy1 - iy0);
                l.cairo_set_fill_rule(s->cr, CAIRO_FILL_RULE_EVEN_ODD);
                l.cairo_fill(s->cr);
                l.cairo_set_fill_rule(s->cr, CAIRO_FILL_RULE_WINDING);
                return FG_OK;
            }

            // Disable AA on mitered seams when axis-aligned so adjacent trapezoids share zero gap.
            const bool sharp = is_axis_aligned_mat(s->current_transform);
            if (sharp) l.cairo_set_antialias(s->cr, CAIRO_ANTIALIAS_NONE);
            auto fill_quad = [&](FgColor col, float ax, float ay, float bx, float by,
                                 float cx, float cy, float dx, float dy) {
                if (col.a == 0) return;
                set_source_color(s, col);
                l.cairo_new_path(s->cr);
                l.cairo_move_to(s->cr, ax, ay);
                l.cairo_line_to(s->cr, bx, by);
                l.cairo_line_to(s->cr, cx, cy);
                l.cairo_line_to(s->cr, dx, dy);
                l.cairo_close_path(s->cr);
                l.cairo_fill(s->cr);
            };
            if (wt > 0.0f) fill_quad(cv[0], x0, y0, x1, y0, ix1, iy0, ix0, iy0);
            if (wr > 0.0f) fill_quad(cv[1], x1, y0, x1, y1, ix1, iy1, ix1, iy0);
            if (wb > 0.0f) fill_quad(cv[2], x1, y1, x0, y1, ix0, iy1, ix1, iy1);
            if (wl > 0.0f) fill_quad(cv[3], x0, y1, x0, y0, ix0, iy0, ix0, iy1);
            if (sharp) l.cairo_set_antialias(s->cr, CAIRO_ANTIALIAS_GRAY);
            return FG_OK;
        });
    });
}

extern "C" FgStatus fg_surface_draw_rounded_border(FgSurface* surface, FgRect rect,
                                                   const float* radii, const float* widths,
                                                   const FgColor* colors) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && is_finite_rect(rect) && is_finite_radii(radii) && widths && colors);
        FG_ON_THREAD(surface->ctx);
        for (int i = 0; i < 4; ++i) FG_REQUIRE(std::isfinite(widths[i]));
        if (is_empty_rect(rect)) return FG_OK;
        std::array<float, 4> rv{radii[0], radii[1], radii[2], radii[3]};
        std::array<float, 4> wv{std::max(0.0f, widths[0]), std::max(0.0f, widths[1]),
                                std::max(0.0f, widths[2]), std::max(0.0f, widths[3])};
        if (wv[0] == 0.0f && wv[1] == 0.0f && wv[2] == 0.0f && wv[3] == 0.0f) return FG_OK;
        std::array<FgColor, 4> cv{colors[0], colors[1], colors[2], colors[3]};
        const DevRect db = device_bounds(surface, rect, surface->current_transform);

        return emit_draw(surface, db, true, [rect, rv, wv, cv](FgSurface* s) {
            const auto& l = libs();
            float wt = wv[0], wr = wv[1], wb = wv[2], wl = wv[3];
            if (wt + wb > rect.h) { const float k = rect.h / (wt + wb); wt *= k; wb *= k; }
            if (wl + wr > rect.w) { const float k = rect.w / (wl + wr); wl *= k; wr *= k; }
            float r_out[4];
            clamp_radii(rect.w, rect.h, rv.data(), r_out);
            const float x0 = rect.x, y0 = rect.y, x1 = rect.x + rect.w, y1 = rect.y + rect.h;
            const float ix0 = x0 + wl, iy0 = y0 + wt, ix1 = x1 - wr, iy1 = y1 - wb;

            l.cairo_save(s->cr);
            l.cairo_new_path(s->cr);
            add_rounded_rect_path(s->cr, rect, r_out);
            if (ix1 > ix0 && iy1 > iy0) {
                FgRect inner{ix0, iy0, ix1 - ix0, iy1 - iy0};
                float r_in[4] = {
                    std::max(0.0f, r_out[0] - std::max(wt, wl)),
                    std::max(0.0f, r_out[1] - std::max(wt, wr)),
                    std::max(0.0f, r_out[2] - std::max(wb, wr)),
                    std::max(0.0f, r_out[3] - std::max(wb, wl)),
                };
                clamp_radii(inner.w, inner.h, r_in, r_in);
                add_rounded_rect_path(s->cr, inner, r_in);
            }
            l.cairo_set_fill_rule(s->cr, CAIRO_FILL_RULE_EVEN_ODD);
            l.cairo_clip(s->cr);
            l.cairo_set_fill_rule(s->cr, CAIRO_FILL_RULE_WINDING);

            const float mx = (x0 + x1) * 0.5f;
            const float my = (y0 + y1) * 0.5f;
            auto fill_side = [&](FgColor col, float ax, float ay, float bx, float by,
                                 float cx, float cy, float dx, float dy) {
                if (col.a == 0) return;
                set_source_color(s, col);
                l.cairo_new_path(s->cr);
                l.cairo_move_to(s->cr, ax, ay);
                l.cairo_line_to(s->cr, bx, by);
                l.cairo_line_to(s->cr, cx, cy);
                l.cairo_line_to(s->cr, dx, dy);
                l.cairo_close_path(s->cr);
                l.cairo_fill(s->cr);
            };
            if (wt > 0.0f) fill_side(cv[0], x0, y0, x1, y0, mx, my, mx, my);
            if (wr > 0.0f) fill_side(cv[1], x1, y0, x1, y1, mx, my, mx, my);
            if (wb > 0.0f) fill_side(cv[2], x1, y1, x0, y1, mx, my, mx, my);
            if (wl > 0.0f) fill_side(cv[3], x0, y1, x0, y0, mx, my, mx, my);
            l.cairo_restore(s->cr);
            return FG_OK;
        });
    });
}

extern "C" FgStatus fg_surface_draw_text(FgSurface* surface, const FgFont* font, const char* utf8,
                                         size_t len, float x, float baseline, FgColor color) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && font && (utf8 || len == 0) && std::isfinite(x) && std::isfinite(baseline));
        FG_ON_THREAD(surface->ctx);
        FG_ON_THREAD(font->ctx);
        if (len > (size_t{1} << 24)) return fail(FG_ERR_TOO_LARGE, kHrInvalidArg);
        if (len == 0 || font->size <= 0.0f || color.a == 0) return FG_OK;

        const auto shaped = shape_text(font, utf8, len, nullptr);
        if (shaped.glyphs.empty()) return FG_OK;
        const FgRect approx{x - font->size,
                            baseline - font->metrics.ascent - font->size,
                            shaped.width + 2.0f * font->size,
                            font->metrics.ascent + font->metrics.descent + 2.0f * font->size};
        const DevRect db = device_bounds(surface, approx, surface->current_transform);
        const float fsize = font->size;
        return emit_draw(surface, db, true,
                         [glyphs = shaped.glyphs, fsize, x, baseline, color](FgSurface* s) {
                             draw_cairo_glyphs_run(s, glyphs, fsize, x, baseline, color);
                             return FG_OK;
                         });
    });
}

extern "C" FgStatus fg_surface_draw_text_upright(FgSurface* surface, const FgFont* font,
                                                 const char* utf8, size_t len, float center_x,
                                                 float top, float advance, float baseline,
                                                 FgColor color) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && font && (utf8 || len == 0) &&
                   std::isfinite(center_x) && std::isfinite(top) &&
                   std::isfinite(advance) && std::isfinite(baseline));
        FG_ON_THREAD(surface->ctx);
        FG_ON_THREAD(font->ctx);
        if (len > (size_t{1} << 24)) return fail(FG_ERR_TOO_LARGE, kHrInvalidArg);
        if (len == 0 || font->size <= 0.0f || color.a == 0) return FG_OK;

        std::vector<uint32_t> cps;
        fg_unix::decode_utf8(utf8, len, true, cps);
        const size_t n = cps.size();
        if (n == 0) return FG_OK;

        const auto& l = libs();
        const float default_adv = (font->metrics.ascent + font->metrics.descent) > 0.0f
                                      ? (font->metrics.ascent + font->metrics.descent)
                                      : font->size;
        const float cell_h_est = (advance > 0.0f) ? advance : default_adv;
        const FgRect approx{center_x - font->size, top - font->size,
                            2.0f * font->size, cell_h_est * static_cast<float>(n) + 2.0f * font->size};
        const DevRect db = device_bounds(surface, approx, surface->current_transform);

        // Pre-shape each upright cluster
        const auto hshaped = shape_text(font, utf8, len, nullptr);
        std::vector<ShapedGlyph> out_glyphs;
        out_glyphs.reserve(hshaped.glyphs.size());

        const hb_feature_t vert_feats[2] = {
            {hb_tag('v', 'e', 'r', 't'), 1u, 0u, static_cast<unsigned int>(-1)},
            {hb_tag('v', 'r', 't', '2'), 1u, 0u, static_cast<unsigned int>(-1)},
        };

        float pen_y = top;
        size_t gi = 0;
        while (gi < hshaped.glyphs.size()) {
            const uint32_t cluster = hshaped.glyphs[gi].cluster;
            size_t gj = gi + 1;
            while (gj < hshaped.glyphs.size() && hshaped.glyphs[gj].cluster == cluster) ++gj;

            const auto& face = hshaped.glyphs[gi].face;
            const double scale_px = static_cast<double>(font->size) / static_cast<double>(face->upem);

            // Try vertical form substitution via HarfBuzz
            hb_buffer_t* vbuf = l.hb_buffer_create();
            const uint32_t cp = cps[std::min<size_t>(cluster, n - 1)];
            l.hb_buffer_add_codepoints(vbuf, &cp, 1, 0, 1);
            l.hb_buffer_set_direction(vbuf, HB_DIRECTION_TTB);
            l.hb_buffer_guess_segment_properties(vbuf);
            l.hb_shape(face->hb_font, vbuf, vert_feats, 2);
            unsigned int vcount = 0;
            const hb_glyph_info_t* vinfos = l.hb_buffer_get_glyph_infos(vbuf, &vcount);
            const uint32_t vgid = (vcount > 0) ? vinfos[0].codepoint : hshaped.glyphs[gi].glyph_id;
            const bool is_vert_sub = (vgid != hshaped.glyphs[gi].glyph_id);
            l.hb_buffer_destroy(vbuf);

            float cell_adv = advance;
            if (!(cell_adv > 0.0f)) {
                if (face->has_vmtx && vgid != 0) {
                    const int32_t va = l.hb_font_get_glyph_v_advance(face->hb_font, vgid);
                    cell_adv = static_cast<float>(std::abs(va) * scale_px);
                }
                if (!(cell_adv > 0.0f)) cell_adv = default_adv;
            }

            if (is_vert_sub || face->has_vmtx) {
                int32_t vox = 0, voy = 0;
                const bool got_orig = l.hb_font_get_glyph_v_origin(face->hb_font, vgid, &vox, &voy) != 0;
                ShapedGlyph g = hshaped.glyphs[gi];
                g.glyph_id = vgid;
                if (got_orig) {
                    g.x = center_x - static_cast<float>(vox * scale_px);
                    g.y = pen_y + static_cast<float>(voy * scale_px);
                } else {
                    g.x = center_x - g.x_advance * 0.5f;
                    g.y = pen_y + baseline;
                }
                out_glyphs.push_back(std::move(g));
            } else {
                float cw = 0.0f;
                for (size_t k = gi; k < gj; ++k) cw += hshaped.glyphs[k].x_advance;
                float lx = center_x - cw * 0.5f;
                for (size_t k = gi; k < gj; ++k) {
                    ShapedGlyph g = hshaped.glyphs[k];
                    g.x = lx + (g.x - hshaped.glyphs[gi].x);
                    g.y = pen_y + baseline + g.y;
                    out_glyphs.push_back(std::move(g));
                }
            }
            pen_y += cell_adv;
            gi = gj;
        }

        const float fsize = font->size;
        return emit_draw(surface, db, true,
                         [glyphs = std::move(out_glyphs), fsize, color](FgSurface* s) {
                             draw_cairo_glyphs_run(s, glyphs, fsize, 0.0f, 0.0f, color);
                             return FG_OK;
                         });
    });
}

extern "C" FgStatus fg_surface_draw_image_sampled(FgSurface* surface, const FgImage* image,
                                                  FgRect dest, uint8_t nearest) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && image && is_finite_rect(dest));
        FG_ON_THREAD(surface->ctx);
        FG_ON_THREAD(image->ctx);
        if (is_empty_rect(dest) || image->width == 0 || image->height == 0) return FG_OK;
        const DevRect db = device_bounds(surface, dest, surface->current_transform);
        // Copy pixels into lambda so image can be dropped immediately after draw_image returns
        // (even if held inside a pending opacity group).
        auto pixels_copy = std::make_shared<std::vector<uint8_t>>(image->pbgra);
        const uint32_t iw = image->width, ih = image->height;
        return emit_draw(surface, db, true,
                         [pixels_copy, iw, ih, dest, nearest](FgSurface* s) -> FgStatus {
                             const auto& l = libs();
                             cairo_surface_t* img_surf = l.cairo_image_surface_create_for_data(
                                 pixels_copy->data(), CAIRO_FORMAT_ARGB32,
                                 static_cast<int>(iw), static_cast<int>(ih),
                                 static_cast<int>(iw * 4u));
                             if (!img_surf || l.cairo_surface_status(img_surf) != 0) {
                                 if (img_surf) l.cairo_surface_destroy(img_surf);
                                 return fail(FG_ERR_D2D, kHrFail);
                             }
                             cairo_pattern_t* pat = l.cairo_pattern_create_for_surface(img_surf);
                             cairo_matrix_t pm;
                             pm.xx = static_cast<double>(iw) / static_cast<double>(dest.w);
                             pm.yx = 0.0;
                             pm.xy = 0.0;
                             pm.yy = static_cast<double>(ih) / static_cast<double>(dest.h);
                             pm.x0 = -static_cast<double>(dest.x) * pm.xx;
                             pm.y0 = -static_cast<double>(dest.y) * pm.yy;
                             l.cairo_pattern_set_matrix(pat, &pm);
                             l.cairo_pattern_set_extend(pat, CAIRO_EXTEND_PAD);
                             l.cairo_pattern_set_filter(pat, nearest ? CAIRO_FILTER_NEAREST
                                                                     : CAIRO_FILTER_BILINEAR);
                             l.cairo_save(s->cr);
                             l.cairo_set_source(s->cr, pat);
                             l.cairo_new_path(s->cr);
                             l.cairo_rectangle(s->cr, dest.x, dest.y, dest.w, dest.h);
                             if (s->alpha < 1.0f) {
                                 l.cairo_clip(s->cr);
                                 l.cairo_paint_with_alpha(s->cr, static_cast<double>(s->alpha));
                             } else {
                                 l.cairo_fill(s->cr);
                             }
                             l.cairo_restore(s->cr);
                             l.cairo_pattern_destroy(pat);
                             l.cairo_surface_destroy(img_surf);
                             return FG_OK;
                         });
    });
}

extern "C" FgStatus fg_surface_draw_image(FgSurface* surface, const FgImage* image, FgRect dest) {
    return fg_surface_draw_image_sampled(surface, image, dest, 0);
}

extern "C" FgStatus fg_surface_blit_image_device(FgSurface* surface, const FgImage* image,
                                                 int32_t dev_x, int32_t dev_y) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && image);
        FG_ON_THREAD(surface->ctx);
        FG_ON_THREAD(image->ctx);
        if (image->width == 0 || image->height == 0) return FG_OK;
        const DevRect db{static_cast<float>(dev_x), static_cast<float>(dev_y),
                         static_cast<float>(dev_x) + static_cast<float>(image->width),
                         static_cast<float>(dev_y) + static_cast<float>(image->height)};
        auto pixels_copy = std::make_shared<std::vector<uint8_t>>(image->pbgra);
        const uint32_t iw = image->width, ih = image->height;
        return emit_draw(surface, db, true,
                         [pixels_copy, iw, ih, dev_x, dev_y](FgSurface* s) -> FgStatus {
                             const auto& l = libs();
                             cairo_surface_t* img_surf = l.cairo_image_surface_create_for_data(
                                 pixels_copy->data(), CAIRO_FORMAT_ARGB32,
                                 static_cast<int>(iw), static_cast<int>(ih),
                                 static_cast<int>(iw * 4u));
                             if (!img_surf) return fail(FG_ERR_D2D, kHrFail);
                             l.cairo_save(s->cr);
                             l.cairo_identity_matrix(s->cr);
                             l.cairo_set_source_surface(s->cr, img_surf,
                                                        static_cast<double>(dev_x - s->origin_x),
                                                        static_cast<double>(dev_y - s->origin_y));
                             l.cairo_pattern_set_filter(l.cairo_get_source(s->cr), CAIRO_FILTER_NEAREST);
                             if (s->alpha < 1.0f) {
                                 l.cairo_new_path(s->cr);
                                 l.cairo_rectangle(s->cr, dev_x - s->origin_x, dev_y - s->origin_y, iw, ih);
                                 l.cairo_clip(s->cr);
                                 l.cairo_paint_with_alpha(s->cr, static_cast<double>(s->alpha));
                             } else {
                                 l.cairo_paint(s->cr);
                             }
                             l.cairo_restore(s->cr);
                             l.cairo_surface_destroy(img_surf);
                             return FG_OK;
                         });
    });
}

// ---- Clips ------------------------------------------------------------------

extern "C" FgStatus fg_surface_push_clip(FgSurface* surface, FgRect rect) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && is_finite_rect(rect));
        FG_ON_THREAD(surface->ctx);
        LayerEntry entry;
        entry.kind = LayerKind::AxisClip;
        entry.rect = rect;
        entry.transform = surface->current_transform;
        DevRect db = device_bounds(surface, rect, surface->current_transform);
        if (is_axis_aligned_mat(surface->current_transform)) {
            db.x0 = std::round(db.x0);
            db.y0 = std::round(db.y0);
            db.x1 = std::round(db.x1);
            db.y1 = std::round(db.y1);
        }
        entry.clip_dev = intersect(current_clip_dev(surface), db);
        // Mark as bounding clip if pushed immediately inside a Pending opacity group.
        if (!surface->layers.empty() &&
            surface->layers.back().kind == LayerKind::Opacity &&
            surface->layers.back().state == GroupState::Pending &&
            !surface->layers.back().bounded) {
            surface->layers.back().bounded = true;
            entry.bounds_group = true;
        }
        surface->layers.push_back(std::move(entry));
        rebuild_active_target_state(surface);
        return FG_OK;
    });
}

extern "C" FgStatus fg_surface_pop_clip(FgSurface* surface) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface);
        FG_ON_THREAD(surface->ctx);
        if (surface->layers.empty() || surface->layers.back().kind != LayerKind::AxisClip) {
            return fail(FG_ERR_CLIP_STACK, kHrInvalidArg);
        }
        const bool was_bounds = surface->layers.back().bounds_group;
        // If we are leaving the bounding clip of a Target opacity group, composite it first
        // if subsequent content might draw outside the bounding clip!
        if (was_bounds && surface->layers.size() >= 2) {
            auto& grp = surface->layers[surface->layers.size() - 2];
            if (grp.kind == LayerKind::Opacity) {
                if (grp.state == GroupState::Target && grp.group) {
                    // Composite and release the tightly-sized target so any items after
                    // the bounding clip can still draw over the broader group area.
                    composite_group_into_parent(surface, surface->layers.size() - 2, false);
                    surface->stats.layer_bytes -= grp.group->bytes;
                    grp.group.reset();
                    grp.state = GroupState::Direct;
                }
                grp.bounded = false;
            }
        }
        surface->layers.pop_back();
        rebuild_active_target_state(surface);
        return FG_OK;
    });
}

extern "C" FgStatus fg_surface_push_rounded_clip(FgSurface* surface, FgRect rect,
                                                 const float* radii) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && is_finite_rect(rect) && is_finite_radii(radii));
        FG_ON_THREAD(surface->ctx);
        LayerEntry entry;
        entry.kind = LayerKind::RoundedClip;
        entry.rect = rect;
        std::memcpy(entry.radii, radii, sizeof(entry.radii));
        entry.transform = surface->current_transform;
        entry.clip_dev = intersect(current_clip_dev(surface),
                                   device_bounds(surface, rect, surface->current_transform));
        surface->layers.push_back(std::move(entry));
        rebuild_active_target_state(surface);
        return FG_OK;
    });
}

extern "C" FgStatus fg_surface_pop_rounded_clip(FgSurface* surface) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface);
        FG_ON_THREAD(surface->ctx);
        if (surface->layers.empty() || surface->layers.back().kind != LayerKind::RoundedClip) {
            return fail(FG_ERR_CLIP_STACK, kHrInvalidArg);
        }
        surface->layers.pop_back();
        rebuild_active_target_state(surface);
        return FG_OK;
    });
}

extern "C" FgStatus fg_surface_push_clip_path(FgSurface* surface, const uint8_t* verbs,
                                              size_t verb_count, const float* coords,
                                              size_t coord_count, uint8_t fill_rule,
                                              FgRect bounds) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && is_finite_rect(bounds));
        FG_ON_THREAD(surface->ctx);
        if (verb_count > FG_MAX_CLIP_CMDS) return fail(FG_ERR_TOO_LARGE, kHrInvalidArg);
        FG_REQUIRE(verbs || verb_count == 0);
        FG_REQUIRE(coords || coord_count == 0);
        for (size_t i = 0; i < coord_count; ++i) FG_REQUIRE(std::isfinite(coords[i]));
        LayerEntry entry;
        entry.kind = LayerKind::PathClip;
        entry.rect = bounds;
        entry.verbs.assign(verbs, verbs + verb_count);
        entry.coords.assign(coords, coords + coord_count);
        entry.fill_rule = fill_rule;
        entry.transform = surface->current_transform;
        entry.clip_dev = (verb_count == 0)
                             ? DevRect{0, 0, 0, 0}
                             : intersect(current_clip_dev(surface),
                                         device_bounds(surface, bounds, surface->current_transform));
        surface->layers.push_back(std::move(entry));
        rebuild_active_target_state(surface);
        return FG_OK;
    });
}

extern "C" FgStatus fg_surface_pop_clip_path(FgSurface* surface) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface);
        FG_ON_THREAD(surface->ctx);
        if (surface->layers.empty() || surface->layers.back().kind != LayerKind::PathClip) {
            return fail(FG_ERR_CLIP_STACK, kHrInvalidArg);
        }
        surface->layers.pop_back();
        rebuild_active_target_state(surface);
        return FG_OK;
    });
}

// ---- Gradients --------------------------------------------------------------

extern "C" FgStatus fg_surface_fill_linear_gradient(FgSurface* surface, FgRect rect,
                                                    const float* radii, float start_x,
                                                    float start_y, float end_x, float end_y,
                                                    const FgGradientStop* stops, size_t stop_count,
                                                    uint8_t repeating) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && is_finite_rect(rect) && is_finite_radii(radii) &&
                   std::isfinite(start_x) && std::isfinite(start_y) &&
                   std::isfinite(end_x) && std::isfinite(end_y));
        FG_ON_THREAD(surface->ctx);
        if (stop_count > FG_MAX_GRADIENT_STOPS) return fail(FG_ERR_TOO_LARGE, kHrInvalidArg);
        FG_REQUIRE(stops || stop_count == 0);
        if (is_empty_rect(rect) || stop_count == 0) return FG_OK;

        std::array<float, 4> rv{radii[0], radii[1], radii[2], radii[3]};
        std::vector<FgGradientStop> sv(stops, stops + stop_count);
        for (const auto& st : sv) FG_REQUIRE(std::isfinite(st.offset));
        const DevRect db = device_bounds(surface, rect, surface->current_transform);

        return emit_draw(surface, db, true,
                         [rect, rv, start_x, start_y, end_x, end_y, sv = std::move(sv), repeating](
                             FgSurface* s) {
                             const auto& l = libs();
                             bool has_hard_stop = false;
                             for (size_t i = 1; i < sv.size(); ++i) {
                                 if (std::fabs(sv[i].offset - sv[i - 1].offset) < 1e-6f) {
                                     has_hard_stop = true;
                                     break;
                                 }
                             }
                             const bool no_radii = (rv[0] <= 0.0f && rv[1] <= 0.0f &&
                                                    rv[2] <= 0.0f && rv[3] <= 0.0f);
                             const bool horiz = std::fabs(start_y - end_y) < 1e-5f && std::fabs(end_x - start_x) > 1e-5f;
                             const bool vert = std::fabs(start_x - end_x) < 1e-5f && std::fabs(end_y - start_y) > 1e-5f;

                             // Pixel-exact axis-aligned hard-stop linear gradient path
                             if (!repeating && has_hard_stop && no_radii && (horiz || vert) &&
                                 is_axis_aligned_mat(s->current_transform)) {
                                 const DevRect rdb = device_bounds(s, rect, s->current_transform);
                                 const int32_t x0 = static_cast<int32_t>(std::floor(rdb.x0));
                                 const int32_t y0 = static_cast<int32_t>(std::floor(rdb.y0));
                                 const int32_t x1 = static_cast<int32_t>(std::ceil(rdb.x1));
                                 const int32_t y1 = static_cast<int32_t>(std::ceil(rdb.y1));
                                 const int32_t bw = std::max(0, x1 - x0);
                                 const int32_t bh = std::max(0, y1 - y0);
                                 if (bw > 0 && bh > 0 && bw <= 16384 && bh <= 16384) {
                                     const int32_t ramp_len = horiz ? bw : bh;
                                     std::vector<uint8_t> ramp(size_t{static_cast<uint32_t>(ramp_len)} * 4u);
                                     const float scale_axis = horiz ? (s->current_transform.m[0] * s->scale)
                                                                    : (s->current_transform.m[3] * s->scale);
                                     const float off_axis = horiz ? (s->current_transform.m[4] * s->scale)
                                                                  : (s->current_transform.m[5] * s->scale);
                                     const double p0 = (horiz ? start_x : start_y) * scale_axis + off_axis;
                                     const double p1 = (horiz ? end_x : end_y) * scale_axis + off_axis;
                                     const double span = p1 - p0;
                                     for (int32_t k = 0; k < ramp_len; ++k) {
                                         const double center = static_cast<double>((horiz ? x0 : y0) + k) + 0.5;
                                         const float t = static_cast<float>((center - p0) / span);
                                         const FgColor c = eval_gradient_stops(sv.data(), sv.size(), t);
                                         const uint32_t a = static_cast<uint32_t>(std::lround(c.a * s->alpha));
                                         ramp[k * 4u + 0u] = fg_unix::premultiply(c.b, a);
                                         ramp[k * 4u + 1u] = fg_unix::premultiply(c.g, a);
                                         ramp[k * 4u + 2u] = fg_unix::premultiply(c.r, a);
                                         ramp[k * 4u + 3u] = static_cast<uint8_t>(a);
                                     }
                                     cairo_surface_t* rs = l.cairo_image_surface_create_for_data(
                                         ramp.data(), CAIRO_FORMAT_ARGB32,
                                         horiz ? ramp_len : 1, horiz ? 1 : ramp_len,
                                         (horiz ? ramp_len : 1) * 4);
                                     if (rs) {
                                         cairo_pattern_t* pat = l.cairo_pattern_create_for_surface(rs);
                                         l.cairo_pattern_set_extend(pat, CAIRO_EXTEND_PAD);
                                         l.cairo_pattern_set_filter(pat, CAIRO_FILTER_NEAREST);
                                         cairo_matrix_t pm{1, 0, 0, 1,
                                                           static_cast<double>(s->origin_x - x0),
                                                           static_cast<double>(s->origin_y - y0)};
                                         l.cairo_pattern_set_matrix(pat, &pm);
                                         l.cairo_save(s->cr);
                                         l.cairo_identity_matrix(s->cr);
                                         l.cairo_set_source(s->cr, pat);
                                         l.cairo_new_path(s->cr);
                                         l.cairo_rectangle(s->cr, x0 - s->origin_x, y0 - s->origin_y, bw, bh);
                                         l.cairo_fill(s->cr);
                                         l.cairo_restore(s->cr);
                                         l.cairo_pattern_destroy(pat);
                                         l.cairo_surface_destroy(rs);
                                         return FG_OK;
                                     }
                                 }
                             }

                             // Standard Cairo linear gradient (with repeating period normalization)
                             double gx0 = start_x, gy0 = start_y, gx1 = end_x, gy1 = end_y;
                             std::vector<FgGradientStop> norm = sv;
                             if (repeating && norm.size() >= 2) {
                                 const float lo = norm.front().offset;
                                 const float hi = norm.back().offset;
                                 const float span = hi - lo;
                                 if (span > 1e-6f) {
                                     const double dx = end_x - start_x, dy = end_y - start_y;
                                     gx0 = start_x + dx * lo;
                                     gy0 = start_y + dy * lo;
                                     gx1 = start_x + dx * hi;
                                     gy1 = start_y + dy * hi;
                                     for (auto& st : norm) st.offset = (st.offset - lo) / span;
                                 }
                             }
                             cairo_pattern_t* pat = l.cairo_pattern_create_linear(gx0, gy0, gx1, gy1);
                             l.cairo_pattern_set_extend(pat, repeating ? CAIRO_EXTEND_REPEAT : CAIRO_EXTEND_PAD);
                             for (const auto& st : norm) {
                                 const double a = (st.color.a / 255.0) * static_cast<double>(s->alpha);
                                 l.cairo_pattern_add_color_stop_rgba(
                                     pat, static_cast<double>(st.offset),
                                     st.color.r / 255.0, st.color.g / 255.0, st.color.b / 255.0, a);
                             }
                             float r[4];
                             clamp_radii(rect.w, rect.h, rv.data(), r);
                             l.cairo_set_source(s->cr, pat);
                             l.cairo_new_path(s->cr);
                             add_rounded_rect_path(s->cr, rect, r);
                             l.cairo_fill(s->cr);
                             l.cairo_pattern_destroy(pat);
                             return FG_OK;
                         });
    });
}

extern "C" FgStatus fg_surface_fill_radial_gradient(FgSurface* surface, FgRect rect,
                                                    const float* radii, float center_x,
                                                    float center_y, float radius_x, float radius_y,
                                                    const FgGradientStop* stops, size_t stop_count,
                                                    uint8_t repeating) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && is_finite_rect(rect) && is_finite_radii(radii) &&
                   std::isfinite(center_x) && std::isfinite(center_y) &&
                   std::isfinite(radius_x) && std::isfinite(radius_y));
        FG_ON_THREAD(surface->ctx);
        if (stop_count > FG_MAX_GRADIENT_STOPS) return fail(FG_ERR_TOO_LARGE, kHrInvalidArg);
        FG_REQUIRE(stops || stop_count == 0);
        if (is_empty_rect(rect) || stop_count == 0) return FG_OK;

        std::array<float, 4> rv{radii[0], radii[1], radii[2], radii[3]};
        std::vector<FgGradientStop> sv(stops, stops + stop_count);
        for (const auto& st : sv) FG_REQUIRE(std::isfinite(st.offset));
        const DevRect db = device_bounds(surface, rect, surface->current_transform);

        return emit_draw(surface, db, true,
                         [rect, rv, center_x, center_y, radius_x, radius_y,
                          sv = std::move(sv), repeating](FgSurface* s) {
                             const auto& l = libs();
                             const double rx = std::max(1e-4, static_cast<double>(radius_x));
                             const double ry = std::max(1e-4, static_cast<double>(radius_y));
                             std::vector<FgGradientStop> norm = sv;
                             double r0 = 0.0, r1 = 1.0;
                             if (repeating && norm.size() >= 2) {
                                 const float lo = norm.front().offset;
                                 const float hi = norm.back().offset;
                                 const float span = hi - lo;
                                 if (span > 1e-6f) {
                                     r0 = lo;
                                     r1 = hi;
                                     for (auto& st : norm) st.offset = (st.offset - lo) / span;
                                 }
                             }
                             cairo_pattern_t* pat = l.cairo_pattern_create_radial(0.0, 0.0, r0, 0.0, 0.0, r1);
                             cairo_matrix_t pm{1.0 / rx, 0.0, 0.0, 1.0 / ry,
                                               -static_cast<double>(center_x) / rx,
                                               -static_cast<double>(center_y) / ry};
                             l.cairo_pattern_set_matrix(pat, &pm);
                             l.cairo_pattern_set_extend(pat, repeating ? CAIRO_EXTEND_REPEAT : CAIRO_EXTEND_PAD);
                             for (const auto& st : norm) {
                                 const double a = (st.color.a / 255.0) * static_cast<double>(s->alpha);
                                 l.cairo_pattern_add_color_stop_rgba(
                                     pat, static_cast<double>(st.offset),
                                     st.color.r / 255.0, st.color.g / 255.0, st.color.b / 255.0, a);
                             }
                             float r[4];
                             clamp_radii(rect.w, rect.h, rv.data(), r);
                             l.cairo_set_source(s->cr, pat);
                             l.cairo_new_path(s->cr);
                             add_rounded_rect_path(s->cr, rect, r);
                             l.cairo_fill(s->cr);
                             l.cairo_pattern_destroy(pat);
                             return FG_OK;
                         });
    });
}

// ---- Opacity Groups & Layer Stats -------------------------------------------

extern "C" FgStatus fg_surface_push_opacity(FgSurface* surface, float opacity) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && std::isfinite(opacity));
        FG_ON_THREAD(surface->ctx);
        // If a held item exists in an outer pending group and we're pushing a child
        // opacity group, materialize the outer group first if needed? Wait:
        // If nested single-item groups (push 0.5 -> push 0.5 -> fill_rect -> pop -> pop):
        // there is NO held item yet when the second push_opacity happens!
        // If there IS a held item already (push 0.5 -> fill_rect -> push 0.5 -> ...):
        // flush the held item so the outer group gets its Target before the inner group!
        if (surface->held) {
            FgStatus st = flush_held_to_targets(surface);
            if (st != FG_OK) return st;
        }
        const float clamped = std::clamp(opacity, 0.0f, 1.0f);
        LayerEntry entry;
        entry.kind = LayerKind::Opacity;
        entry.opacity = clamped;
        entry.clip_dev = current_clip_dev(surface);
        entry.state = (clamped <= 0.0f || entry.clip_dev.empty())
                          ? GroupState::Culled
                          : GroupState::Pending;
        ++surface->stats.groups;
        surface->layers.push_back(std::move(entry));
        rebuild_active_target_state(surface);
        return FG_OK;
    });
}

extern "C" FgStatus fg_surface_pop_opacity(FgSurface* surface) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface);
        FG_ON_THREAD(surface->ctx);
        if (surface->layers.empty() || surface->layers.back().kind != LayerKind::Opacity) {
            return fail(FG_ERR_CLIP_STACK, kHrInvalidArg);
        }
        const size_t idx = surface->layers.size() - 1;
        auto& e = surface->layers[idx];

        if (e.state == GroupState::Pending) {
            if (surface->held && surface->held->owner == idx) {
                ++surface->stats.single_items;
                surface->held->alpha *= e.opacity;
                // Check if there is an outer pending group to pass ownership up to
                size_t outer = kNone;
                for (size_t i = idx; i-- > 0;) {
                    if (surface->layers[i].kind == LayerKind::Opacity &&
                        surface->layers[i].state == GroupState::Pending) {
                        outer = i;
                        break;
                    }
                }
                surface->layers.pop_back();
                if (outer != kNone) {
                    surface->held->owner = outer;
                } else {
                    // Draw directly with accumulated single-item alpha!
                    HeldItem item = std::move(*surface->held);
                    surface->held.reset();
                    rebuild_active_target_state(surface, &item.saved_clips, &item.transform);
                    const float prev_alpha = surface->alpha;
                    surface->alpha *= item.alpha;
                    FgStatus st = item.draw(surface);
                    surface->alpha = prev_alpha;
                    rebuild_active_target_state(surface);
                    return st;
                }
                rebuild_active_target_state(surface);
                return FG_OK;
            }
            ++surface->stats.empty;
            surface->layers.pop_back();
            rebuild_active_target_state(surface);
            return FG_OK;
        }

        if (e.state == GroupState::Culled) {
            ++surface->stats.empty;
            surface->layers.pop_back();
            rebuild_active_target_state(surface);
            return FG_OK;
        }

        if (e.state == GroupState::Target && e.group) {
            composite_group_into_parent(surface, idx, false);
            surface->stats.layer_bytes -= e.group->bytes;
            e.group.reset();
        }
        surface->layers.pop_back();
        rebuild_active_target_state(surface);
        return FG_OK;
    });
}

extern "C" FgStatus fg_surface_layer_stats(FgSurface* surface, FgLayerStats* out) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && out);
        FG_ON_THREAD(surface->ctx);
        *out = surface->stats;
        return FG_OK;
    });
}

extern "C" FgStatus fg_surface_set_layer_budget(FgSurface* surface, uint64_t bytes) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface);
        FG_ON_THREAD(surface->ctx);
        surface->stats.layer_budget = bytes;
        return FG_OK;
    });
}

// ---- Transforms -------------------------------------------------------------

extern "C" FgStatus fg_surface_push_transform(FgSurface* surface, const float* matrix) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && matrix);
        FG_ON_THREAD(surface->ctx);
        Mat2D m;
        for (int i = 0; i < 6; ++i) {
            FG_REQUIRE(std::isfinite(matrix[i]));
            m.m[i] = matrix[i];
        }
        surface->transforms.push_back(surface->current_transform);
        surface->current_transform = multiply_mat(m, surface->current_transform);
        rebuild_active_target_state(surface);
        return FG_OK;
    });
}

extern "C" FgStatus fg_surface_pop_transform(FgSurface* surface) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface);
        FG_ON_THREAD(surface->ctx);
        if (surface->transforms.empty()) return fail(FG_ERR_CLIP_STACK, kHrInvalidArg);
        surface->current_transform = surface->transforms.back();
        surface->transforms.pop_back();
        rebuild_active_target_state(surface);
        return FG_OK;
    });
}

// ---- Box Shadow -------------------------------------------------------------

extern "C" FgStatus fg_surface_draw_box_shadow(FgSurface* surface, FgRect rect, const float* radii,
                                               float offset_x, float offset_y, float blur,
                                               float spread, FgColor color, uint8_t inset) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && is_finite_rect(rect) && is_finite_radii(radii) &&
                   std::isfinite(offset_x) && std::isfinite(offset_y) &&
                   std::isfinite(blur) && std::isfinite(spread));
        FG_ON_THREAD(surface->ctx);
        if (is_empty_rect(rect) || color.a == 0) return FG_OK;
        blur = std::max(0.0f, blur);
        std::array<float, 4> rv{radii[0], radii[1], radii[2], radii[3]};

        const float margin = std::max(0.0f, spread) + blur * 1.5f + std::fabs(offset_x) + std::fabs(offset_y) + 4.0f;
        const FgRect cover = inset ? rect
                                   : FgRect{rect.x - margin, rect.y - margin,
                                            rect.w + 2.0f * margin, rect.h + 2.0f * margin};
        const DevRect db = device_bounds(surface, cover, surface->current_transform);

        return emit_draw(surface, db, true,
                         [rect, rv, offset_x, offset_y, blur, spread, color, inset](FgSurface* s) -> FgStatus {
                             const auto& l = libs();
                             float elem_r[4];
                             clamp_radii(rect.w, rect.h, rv.data(), elem_r);

                             auto draw_sharp = [&](cairo_t* cr, const FgRect& sr, const float sr_r[4]) {
                                 if (!inset) {
                                     l.cairo_save(cr);
                                     // Exclude element interior using even-odd clip
                                     const double pad = std::max(sr.w, sr.h) + std::fabs(offset_x) +
                                                        std::fabs(offset_y) + blur * 4.0 + 1000.0;
                                     l.cairo_new_path(cr);
                                     l.cairo_rectangle(cr, rect.x - pad, rect.y - pad,
                                                       rect.w + 2.0 * pad, rect.h + 2.0 * pad);
                                     add_rounded_rect_path(cr, rect, elem_r);
                                     l.cairo_set_fill_rule(cr, CAIRO_FILL_RULE_EVEN_ODD);
                                     l.cairo_clip(cr);
                                     l.cairo_set_fill_rule(cr, CAIRO_FILL_RULE_WINDING);
                                     l.cairo_new_path(cr);
                                     add_rounded_rect_path(cr, sr, sr_r);
                                     l.cairo_fill(cr);
                                     l.cairo_restore(cr);
                                 } else {
                                     l.cairo_save(cr);
                                     l.cairo_new_path(cr);
                                     add_rounded_rect_path(cr, rect, elem_r);
                                     l.cairo_clip(cr);
                                     l.cairo_new_path(cr);
                                     add_rounded_rect_path(cr, rect, elem_r);
                                     if (!is_empty_rect(sr)) {
                                         add_rounded_rect_path(cr, sr, sr_r);
                                     }
                                     l.cairo_set_fill_rule(cr, CAIRO_FILL_RULE_EVEN_ODD);
                                     l.cairo_fill(cr);
                                     l.cairo_set_fill_rule(cr, CAIRO_FILL_RULE_WINDING);
                                     l.cairo_restore(cr);
                                 }
                             };

                             // Shadow geometry
                             FgRect sr;
                             float sr_r[4];
                             if (!inset) {
                                 sr = {rect.x + offset_x - spread, rect.y + offset_y - spread,
                                       rect.w + 2.0f * spread, rect.h + 2.0f * spread};
                                 if (is_empty_rect(sr)) return FG_OK;
                                 for (int i = 0; i < 4; ++i) {
                                     sr_r[i] = elem_r[i] > 0.0f ? std::max(0.0f, elem_r[i] + spread) : 0.0f;
                                 }
                                 clamp_radii(sr.w, sr.h, sr_r, sr_r);
                             } else {
                                 sr = {rect.x + offset_x + spread, rect.y + offset_y + spread,
                                       rect.w - 2.0f * spread, rect.h - 2.0f * spread};
                                 for (int i = 0; i < 4; ++i) {
                                     sr_r[i] = std::max(0.0f, elem_r[i] - spread);
                                 }
                                 if (!is_empty_rect(sr)) clamp_radii(sr.w, sr.h, sr_r, sr_r);
                             }

                             if (blur <= 0.01f) {
                                 set_source_color(s, color);
                                 draw_sharp(s->cr, sr, sr_r);
                                 return FG_OK;
                             }

                             // Blurred box shadow via tight temporary A8 mask + 3-pass separable box blur
                             const float sigma_css = std::min(blur * 0.5f, 128.0f);
                             const float pad_css = std::ceil(sigma_css * 3.0f) + 2.0f;
                             const FgRect mask_box = inset
                                 ? FgRect{rect.x - pad_css, rect.y - pad_css,
                                          rect.w + 2.0f * pad_css, rect.h + 2.0f * pad_css}
                                 : FgRect{sr.x - pad_css, sr.y - pad_css,
                                          sr.w + 2.0f * pad_css, sr.h + 2.0f * pad_css};
                             const DevRect mdb = device_bounds(s, mask_box, s->current_transform);
                             const int32_t mx0 = static_cast<int32_t>(std::floor(mdb.x0));
                             const int32_t my0 = static_cast<int32_t>(std::floor(mdb.y0));
                             const int32_t mx1 = static_cast<int32_t>(std::ceil(mdb.x1));
                             const int32_t my1 = static_cast<int32_t>(std::ceil(mdb.y1));
                             if (mx1 <= mx0 || my1 <= my0) return FG_OK;

                             const uint32_t raw_w = static_cast<uint32_t>(mx1 - mx0);
                             const uint32_t raw_h = static_cast<uint32_t>(my1 - my0);
                             const float down = std::max(1.0f, std::max(raw_w, raw_h) / 1024.0f);
                             const uint32_t mw = std::max(1u, static_cast<uint32_t>(std::ceil(raw_w / down)));
                             const uint32_t mh = std::max(1u, static_cast<uint32_t>(std::ceil(raw_h / down)));

                             cairo_surface_t* mask_surf = l.cairo_image_surface_create(
                                 CAIRO_FORMAT_A8, static_cast<int>(mw), static_cast<int>(mh));
                             if (!mask_surf || l.cairo_surface_status(mask_surf) != 0) {
                                 if (mask_surf) l.cairo_surface_destroy(mask_surf);
                                 return fail(FG_ERR_OUT_OF_MEMORY, kHrOutOfMemory);
                             }
                             cairo_t* mcr = l.cairo_create(mask_surf);
                             cairo_matrix_t mcm = to_cairo_matrix(s, s->current_transform, mx0, my0);
                             mcm.xx /= down; mcm.yx /= down; mcm.xy /= down; mcm.yy /= down;
                             mcm.x0 /= down; mcm.y0 /= down;
                             l.cairo_set_matrix(mcr, &mcm);
                             l.cairo_set_source_rgba(mcr, 1.0, 1.0, 1.0, 1.0);
                             if (!inset) {
                                 l.cairo_new_path(mcr);
                                 add_rounded_rect_path(mcr, sr, sr_r);
                                 l.cairo_fill(mcr);
                             } else {
                                 // Fill everything outside the inner shadow hole
                                 l.cairo_save(mcr);
                                 l.cairo_identity_matrix(mcr);
                                 l.cairo_rectangle(mcr, 0.0, 0.0, mw, mh);
                                 l.cairo_restore(mcr);
                                 if (!is_empty_rect(sr)) {
                                     add_rounded_rect_path(mcr, sr, sr_r);
                                 }
                                 l.cairo_set_fill_rule(mcr, CAIRO_FILL_RULE_EVEN_ODD);
                                 l.cairo_fill(mcr);
                             }
                             l.cairo_destroy(mcr);
                             l.cairo_surface_flush(mask_surf);

                             const int stride = l.cairo_image_surface_get_stride(mask_surf);
                             unsigned char* data = l.cairo_image_surface_get_data(mask_surf);
                             std::vector<uint8_t> alpha_buf(size_t{mw} * size_t{mh});
                             for (uint32_t y = 0; y < mh; ++y) {
                                 std::memcpy(alpha_buf.data() + size_t{y} * mw,
                                             data + size_t{y} * static_cast<size_t>(stride), mw);
                             }
                             const float sigma_dev = sigma_css * s->scale / down;
                             fg_unix::box_blur_alpha(alpha_buf, mw, mh, sigma_dev);

                             // Build tinted premultiplied BGRA shadow surface
                             std::vector<uint8_t> tinted(size_t{mw} * size_t{mh} * 4u);
                             const float col_a = (color.a / 255.0f) * s->alpha;
                             for (size_t i = 0; i < alpha_buf.size(); ++i) {
                                 const uint32_t a = static_cast<uint32_t>(
                                     std::clamp(std::lround(alpha_buf[i] * col_a), 0L, 255L));
                                 tinted[i * 4u + 0u] = fg_unix::premultiply(color.b, a);
                                 tinted[i * 4u + 1u] = fg_unix::premultiply(color.g, a);
                                 tinted[i * 4u + 2u] = fg_unix::premultiply(color.r, a);
                                 tinted[i * 4u + 3u] = static_cast<uint8_t>(a);
                             }
                             l.cairo_surface_destroy(mask_surf);

                             cairo_surface_t* sh_surf = l.cairo_image_surface_create_for_data(
                                 tinted.data(), CAIRO_FORMAT_ARGB32,
                                 static_cast<int>(mw), static_cast<int>(mh),
                                 static_cast<int>(mw * 4u));
                             if (!sh_surf) return fail(FG_ERR_D2D, kHrFail);

                             l.cairo_save(s->cr);
                             if (!inset) {
                                 const double pad = std::max(rect.w, rect.h) + pad_css * 4.0 + 1000.0;
                                 l.cairo_new_path(s->cr);
                                 l.cairo_rectangle(s->cr, rect.x - pad, rect.y - pad,
                                                   rect.w + 2.0 * pad, rect.h + 2.0 * pad);
                                 add_rounded_rect_path(s->cr, rect, elem_r);
                                 l.cairo_set_fill_rule(s->cr, CAIRO_FILL_RULE_EVEN_ODD);
                                 l.cairo_clip(s->cr);
                                 l.cairo_set_fill_rule(s->cr, CAIRO_FILL_RULE_WINDING);
                             } else {
                                 l.cairo_new_path(s->cr);
                                 add_rounded_rect_path(s->cr, rect, elem_r);
                                 l.cairo_clip(s->cr);
                             }
                             l.cairo_identity_matrix(s->cr);
                             cairo_pattern_t* pat = l.cairo_pattern_create_for_surface(sh_surf);
                             cairo_matrix_t pm{1.0 / down, 0.0, 0.0, 1.0 / down,
                                               -static_cast<double>(mx0 - s->origin_x) / down,
                                               -static_cast<double>(my0 - s->origin_y) / down};
                             l.cairo_pattern_set_matrix(pat, &pm);
                             l.cairo_pattern_set_filter(pat, CAIRO_FILTER_BILINEAR);
                             l.cairo_set_source(s->cr, pat);
                             l.cairo_new_path(s->cr);
                             l.cairo_rectangle(s->cr, mx0 - s->origin_x, my0 - s->origin_y, raw_w, raw_h);
                             l.cairo_fill(s->cr);
                             l.cairo_pattern_destroy(pat);
                             l.cairo_restore(s->cr);
                             l.cairo_surface_destroy(sh_surf);
                             return FG_OK;
                         });
    });
}

// ---- Readback, Encoding & Headless Present ----------------------------------

namespace {

FgStatus flush_for_read(FgSurface* s) {
    // If a held item is sitting in a pending group, materialize & draw it.
    if (s->held) {
        FgStatus st = flush_held_to_targets(s);
        if (st != FG_OK) return st;
    }
    // Composite any active Target groups from innermost to outermost, clearing them
    // afterwards so subsequent drawing inside an open group keeps working cleanly!
    for (size_t i = s->layers.size(); i-- > 0;) {
        if (s->layers[i].kind == LayerKind::Opacity &&
            s->layers[i].state == GroupState::Target && s->layers[i].group) {
            FgStatus st = composite_group_into_parent(s, i, true);
            if (st != FG_OK) return st;
        }
    }
    libs().cairo_surface_flush(s->root_surf);
    rebuild_active_target_state(s);
    return FG_OK;
}

}  // namespace

extern "C" FgStatus fg_surface_read_rgba(FgSurface* surface, uint8_t* out, size_t out_len) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && out);
        FG_ON_THREAD(surface->ctx);
        const size_t expected = size_t{surface->width} * size_t{surface->height} * 4u;
        FG_REQUIRE(out_len == expected);
        FgStatus st = flush_for_read(surface);
        if (st != FG_OK) return st;
        const auto& l = libs();
        const unsigned char* data = l.cairo_image_surface_get_data(surface->root_surf);
        const int stride = l.cairo_image_surface_get_stride(surface->root_surf);
        if (!data || stride < static_cast<int>(surface->width * 4u)) {
            return fail(FG_ERR_D2D, kHrFail);
        }
        for (uint32_t y = 0; y < surface->height; ++y) {
            fg_unix::pbgra_row_to_rgba(data + size_t{y} * static_cast<size_t>(stride),
                                       out + size_t{y} * surface->width * 4u, surface->width);
        }
        return FG_OK;
    });
}

extern "C" FgStatus fg_surface_save_png(FgSurface* surface, const uint16_t* path) {
    // On Unix, Rust Surface::save_png calls encode_png() + std::fs::write directly.
    (void)surface;
    (void)path;
    return fail(FG_ERR_IO, kHrInvalidArg);
}

extern "C" FgStatus fg_surface_encode_png(FgSurface* surface, FgAllocFn alloc, void* user,
                                          size_t* out_len) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && alloc && out_len);
        FG_ON_THREAD(surface->ctx);
        std::vector<uint8_t> rgba(size_t{surface->width} * size_t{surface->height} * 4u);
        FgStatus st = fg_surface_read_rgba(surface, rgba.data(), rgba.size());
        if (st != FG_OK) return st;
        const FgStatus enc = fg_unix::encode_png_rgba(surface->width, surface->height, rgba.data(),
                                                      libs().zlib, alloc, user, out_len);
        return enc == FG_OK ? FG_OK : fail(enc, kHrFail);
    });
}

extern "C" FgStatus fg_surface_encode_jpeg(FgSurface* surface, float quality, FgAllocFn alloc,
                                           void* user, size_t* out_len) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && alloc && out_len && std::isfinite(quality));
        FG_ON_THREAD(surface->ctx);
        std::vector<uint8_t> rgba(size_t{surface->width} * size_t{surface->height} * 4u);
        FgStatus st = fg_surface_read_rgba(surface, rgba.data(), rgba.size());
        if (st != FG_OK) return st;
        const FgStatus enc = encode_jpeg_rgba(surface->width, surface->height, rgba.data(),
                                              quality, alloc, user, out_len);
        return enc == FG_OK ? FG_OK : fail(enc, kHrFail);
    });
}

extern "C" FgStatus fg_surface_present(FgSurface* surface, void* hwnd, int32_t x, int32_t y) {
    (void)surface; (void)hwnd; (void)x; (void)y;
    return fail(FG_ERR_GDI, kHrFail);
}

extern "C" FgStatus fg_surface_blit_dc(FgSurface* surface, void* hdc, int32_t x, int32_t y) {
    (void)surface; (void)hdc; (void)x; (void)y;
    return fail(FG_ERR_GDI, kHrFail);
}

// Feather graphics platform layer: the C ABI between the C++ implementation
// (DirectWrite, Direct2D, Windows Imaging Component) and the Rust wrapper in
// src/ffi.rs. Keep the two in step.
//
// Conventions
//   * Every function that can fail returns an FgStatus. FG_OK is zero. After a
//     failure, fg_last_hresult() returns the Windows HRESULT behind it.
//   * No C++ exception leaves this ABI: each entry point catches everything
//     and reports FG_ERR_OUT_OF_MEMORY or FG_ERR_INTERNAL.
//   * A context and everything created from it belong to the thread that
//     created the context; calls from another thread return
//     FG_ERR_WRONG_THREAD. Different threads may each have their own context.
//     The font cache under them is one for the process and thread-safe.
//   * Lengths and positions are in CSS pixels (1/96 inch at scale 1) as 32-bit
//     floats, with y growing downwards. A surface's scale factor maps them to
//     device pixels. Colours are 8-bit sRGB with straight (not premultiplied)
//     alpha.
//   * Text is UTF-8 with an explicit byte length. Bytes that are not valid
//     UTF-8 are treated as U+FFFD, one per byte; nothing is rejected.
#pragma once

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct FgContext FgContext;
typedef struct FgFont FgFont;
typedef struct FgFontLibrary FgFontLibrary;
typedef struct FgSurface FgSurface;
typedef struct FgImage FgImage;

// ---- Status ----------------------------------------------------------------

typedef int32_t FgStatus;
enum {
    FG_OK = 0,
    FG_ERR_INVALID_ARG = 1,        // null pointer, non-finite number, wrong buffer size
    FG_ERR_OUT_OF_MEMORY = 2,
    FG_ERR_COM = 3,                // COM could not be initialised on this thread
    FG_ERR_DWRITE = 4,             // a DirectWrite call failed
    FG_ERR_D2D = 5,                // a Direct2D call failed
    FG_ERR_WIC = 6,                // a Windows Imaging Component call failed
    FG_ERR_UNSUPPORTED_IMAGE = 7,  // no installed codec recognises the bytes
    FG_ERR_BAD_IMAGE = 8,          // a codec recognised the bytes but they are corrupt
    FG_ERR_TOO_LARGE = 9,          // surface or image dimensions over the limits below
    FG_ERR_IO = 10,                // a file could not be written
    FG_ERR_GDI = 11,               // drawing into a window or device context failed
    FG_ERR_CLIP_STACK = 12,        // fg_surface_pop_clip without a matching push
    FG_ERR_BUSY = 13,              // context destroyed while its objects are alive
    FG_ERR_WRONG_THREAD = 14,      // called from a thread that does not own the context
    FG_ERR_INTERNAL = 15,          // an unexpected C++ exception was caught
    FG_ERR_BAD_FONT = 16           // the bytes are not a font file DirectWrite can use
};

// Largest surface side, in device pixels.
#define FG_MAX_SURFACE_SIDE 16384u
// Largest decoded image, in pixels (four bytes each).
#define FG_MAX_IMAGE_PIXELS (1u << 27)
// Largest font file, in bytes, as given and after unpacking WOFF or WOFF2.
#define FG_MAX_FONT_BYTES (1u << 28)
// Largest number of gradient stops accepted in one call.
#define FG_MAX_GRADIENT_STOPS 65536u
// Largest side for standalone RGBA in-memory PNG/JPEG encoding.
#define FG_MAX_ENCODE_SIDE 8192u
// Largest number of path commands accepted in one clip-path call.
#define FG_MAX_CLIP_CMDS 65536u

// Callback used by in-memory encoders to allocate the output buffer once the
// encoded byte length is known. Must return a writable buffer of at least
// `len` bytes, or NULL on allocation failure (reported as FG_ERR_OUT_OF_MEMORY).
typedef uint8_t* (*FgAllocFn)(void* user, size_t len);

// The HRESULT of the most recent failure on the calling thread (0 if none).
int32_t fg_last_hresult(void);

// Private bytes committed by this process. For memory measurements only.
uint64_t fg_process_private_bytes(void);

// ---- Context ---------------------------------------------------------------

// Initialises COM on the calling thread (single-threaded apartment; an
// existing initialisation in either mode is reused) and creates the
// DirectWrite, Direct2D and WIC factories.
FgStatus fg_context_create(FgContext** out);

// Releases the factories and, if fg_context_create initialised COM, balances
// it. Fails with FG_ERR_BUSY, changing nothing, while fonts, font libraries,
// surfaces or images made from the context are alive. Null is accepted.
FgStatus fg_context_destroy(FgContext* ctx);

// Direct2D keeps every glyph it rasterises in a cache that belongs to its
// factory and only shrinks when the factory goes. At the end of a drawing
// that drew text, a context moves its surfaces to a new factory, so the old
// cache goes, when the factory is 2 seconds old, or at once when what
// carrying out its drawing (EndDraw, Flush) added to the process's private
// bytes passes the budget (an estimate: other threads allocate too). A page
// drawn once and then left holds no glyphs; one that is redrawn all the time
// draws a frame with a cold cache every 2 seconds. A budget of 0 turns this
// off: the cache then grows for the life of the context.
#define FG_DEFAULT_GLYPH_BUDGET (4ull << 20)

typedef struct FgGlyphStats {
    uint64_t estimate;     // bytes counted against the budget since the last new factory
    uint64_t budget;
    uint64_t generations;  // new factories started because of the budget or a trim
} FgGlyphStats;

FgStatus fg_context_glyph_stats(FgContext* ctx, FgGlyphStats* out);
FgStatus fg_context_set_glyph_budget(FgContext* ctx, uint64_t bytes);
// Starts a new factory now, whatever the estimate: the glyph cache goes as
// soon as no surface draws with the old one (immediately for surfaces that
// are not inside a group).
FgStatus fg_context_trim_glyphs(FgContext* ctx);
// The budget of contexts created from now on (FG_DEFAULT_GLYPH_BUDGET).
FgStatus fg_set_default_glyph_budget(uint64_t bytes);

// ---- The font cache ----------------------------------------------------------

// One for the process, shared by every context on every thread: the
// DirectWrite factory and system font collection, loaded font files (shared
// by content within a partition), and matched faces and text formats (shared
// by every font made from the same description). Created with the first
// context and destroyed with the last.
typedef struct FgFontCacheStats {
    uint64_t files;              // distinct loaded font files held
    uint64_t file_bytes;         // their bytes as given (packed WOFF/WOFF2)
    uint64_t unused_files;       // files no library holds, kept for reuse
    uint64_t unused_file_bytes;
    uint64_t file_budget;        // the most unused_file_bytes may be
    uint64_t unpacked_bytes;     // WOFF/WOFF2 files unpacked now (while DirectWrite reads them)
    uint64_t unpacks;            // times a packed file was unpacked
    uint64_t file_hits;          // adds that found the bytes already loaded
    uint64_t file_misses;
    uint64_t file_evictions;
    uint64_t snapshots;          // library collections alive
    uint64_t snapshot_hits;      // libraries that got another's collection
    uint64_t snapshot_misses;
    uint64_t faces;              // matched faces (family lookups) held
    uint64_t face_hits;
    uint64_t face_misses;
    uint64_t face_evictions;
    uint64_t formats;            // text formats held (a face at a size)
    uint64_t format_hits;        // fonts that got an existing format
    uint64_t format_misses;
    uint64_t format_evictions;
} FgFontCacheStats;

// Works with or without a cache (all zero but the budget without one).
FgStatus fg_font_cache_stats(FgFontCacheStats* out);
// The most bytes of unused files to keep (8 MiB at first); lower evicts now.
FgStatus fg_font_cache_set_budget(uint64_t unused_file_bytes);
// Lets go of every unused file, face and format now.
FgStatus fg_font_cache_trim(void);

// ---- Fonts and text measurement --------------------------------------------

typedef struct FgStr {
    const char* ptr;  // UTF-8, not NUL-terminated
    size_t len;       // bytes
} FgStr;

typedef struct FgFontDesc {
    // Family names in order of preference. The first one that is loaded or
    // installed wins. Generic names (serif, sans-serif, monospace, cursive,
    // fantasy, system-ui, ui-serif, ui-sans-serif, ui-monospace, emoji, math,
    // fangsong) map to Windows fonts. If none match, the default serif is
    // used, so creation does not fail for an unknown family.
    const FgStr* families;
    size_t family_count;
    float size;       // CSS pixels; 0 is allowed and measures and draws nothing
    uint16_t weight;  // 1..999 as in CSS; 400 regular, 700 bold
    uint8_t italic;   // 0 upright, non-zero italic (synthesised if needed)
} FgFontDesc;

// All in CSS pixels for the font's size.
typedef struct FgFontMetrics {
    float ascent;       // baseline to top of the line box, positive
    float descent;      // baseline to bottom of the line box, positive
    float line_gap;     // extra spacing recommended between lines
    float x_height;     // height of lowercase x (0.5 em if the font has none)
    float cap_height;   // height of capital letters
    // Top edge of the decoration lines as an offset from the baseline,
    // positive downwards (so the strikethrough offset is negative).
    float underline_offset;
    float underline_thickness;
    float strikethrough_offset;
    float strikethrough_thickness;
} FgFontMetrics;

// Creates a font from the installed fonts and, if `library` is not null, the
// fonts loaded into it (see "Loaded fonts" below). Every family is looked up
// in the library before the system: the first name in the list that either
// has wins, and for a name both have, the library's font does. Generic names
// are never looked up in the library. The font keeps what it needs of the
// library: it stays usable after its file is removed from the library and
// after the library is destroyed.
FgStatus fg_font_create(FgContext* ctx, FgFontLibrary* library, const FgFontDesc* desc,
                        FgFont** out);
void fg_font_destroy(FgFont* font);
FgStatus fg_font_metrics(const FgFont* font, FgFontMetrics* out);

// The family that was chosen from the description, as UTF-8. Writes at most
// `cap` bytes (no terminator) and stores the full length in `out_len`.
FgStatus fg_font_family(const FgFont* font, char* buf, size_t cap, size_t* out_len);

// Shapes and measures one run of text on a single line. Whitespace is
// measured as given. Tabs and line-break characters are measured as one
// space each: the caller breaks lines.
//
// A text of n characters (Unicode scalar values) has n + 1 character
// boundaries. `out_count` receives n + 1 and `out_width` the advance of the
// whole run. If `advances` is not null, the first min(cap, n + 1) boundaries
// are written to it: advances[i] is the advance from the start of the run to
// the boundary before character i, in logical order, so advances[0] is 0,
// the values never decrease, and advances[n] equals `out_width`. Characters
// that shape into one cluster (a base with combining marks, a ligature)
// share the cluster's advance equally.
FgStatus fg_font_measure(const FgFont* font, const char* utf8, size_t len, float* advances,
                         size_t cap, size_t* out_count, float* out_width);

// The advance of each character of `text` set upright in vertical writing:
// the advance height of its glyph (from the face's vmtx table, synthesized
// by DirectWrite from the ascent and descent when there is none), its
// vertical form when the face has one; 0 for the characters after the first
// of a cluster. `out_count` receives the number of characters n; the first
// min(cap, n) advances are written.
FgStatus fg_font_upright_advances(const FgFont* font, const char* utf8, size_t len,
                                  float* advances, size_t cap, size_t* out_count);

// ---- Shaped runs and glyph outlines ----------------------------------------
//
// For callers that rasterise text themselves (the canvas): a run shaped as
// fg_font_measure shapes it, with spacing, features, width and direction on
// top, and the outlines of its glyphs as path commands.

// An OpenType feature: `tag` as DWRITE_MAKE_OPENTYPE_TAG builds it (the first
// letter in the lowest byte), `value` 0 to turn it off, 1 (or an alternate
// number) to turn it on.
typedef struct FgFeature {
    uint32_t tag;
    uint32_t value;
} FgFeature;

// At most this many features in one run.
#define FG_MAX_RUN_FEATURES 32u
// At most this many path commands in one run's outline; the rest is dropped
// and the run says it was truncated.
#define FG_MAX_OUTLINE_VERBS (1u << 20)

typedef struct FgRunOptions {
    float letter_spacing;  // CSS px added after every character; may be negative
    float word_spacing;    // CSS px added after every U+0020, U+00A0 and U+1361
    const FgFeature* features;
    size_t feature_count;  // at most FG_MAX_RUN_FEATURES
    uint8_t right_to_left; // base direction of the run
    uint8_t stretch;       // DWRITE_FONT_STRETCH: 1 ultra-condensed .. 9 ultra-expanded; 0 is 5
} FgRunOptions;

// Path verbs, and how many coordinates (x, y pairs flattened) each takes.
enum {
    FG_PATH_MOVE = 0,   // 2: start a figure
    FG_PATH_LINE = 1,   // 2
    FG_PATH_CUBIC = 2,  // 6: two control points, then the end point
    FG_PATH_CLOSE = 3,  // 0: close the figure
    FG_PATH_QUAD = 4    // 4: one quadratic control point, then the end point
};

// Path fill rules for clip-path geometries.
enum {
    FG_FILL_NON_ZERO = 0,
    FG_FILL_EVEN_ODD = 1
};

typedef struct FgTextRun FgTextRun;

typedef struct FgTextRunInfo {
    float width;  // advance of the whole run, trailing whitespace and spacing included
    // The exact bounds of the glyph outlines, when there are any (has_ink):
    // x from the run's left edge, y from the baseline, positive downwards.
    uint8_t has_ink;
    uint8_t truncated;  // more than FG_MAX_OUTLINE_VERBS verbs; the rest is missing
    float ink_left, ink_top, ink_right, ink_bottom;
    // With want_outline: the outline, in the same coordinates. Owned by the
    // run and valid until fg_text_run_destroy. Glyphs that have no outline
    // (bitmap-only fonts) contribute nothing; colour glyphs give their base
    // outline. Glyph outlines are filled with the non-zero rule.
    const uint8_t* verbs;
    size_t verb_count;
    const float* coords;
    size_t coord_count;
} FgTextRunInfo;

// Shapes one run of text on a single line, as fg_font_measure does, with
// `options` applied, and lays it out from x = 0 (its left edge, whatever the
// direction) to x = width. The bounds of its ink are always computed; the
// outline is kept only if `want_outline` is non-zero.
FgStatus fg_font_shape_run(const FgFont* font, const char* utf8, size_t len,
                           const FgRunOptions* options, uint8_t want_outline, FgTextRun** out);
FgStatus fg_text_run_info(const FgTextRun* run, FgTextRunInfo* out);
void fg_text_run_destroy(FgTextRun* run);

// ---- Loaded fonts ----------------------------------------------------------

// Font files given as bytes instead of installed in Windows. A library is a
// private set of them: nothing outside it, and no other library, sees its
// fonts.

enum {
    FG_STYLE_NORMAL = 0,
    FG_STYLE_OBLIQUE = 1,
    FG_STYLE_ITALIC = 2
};

// Registers a face under a name, weight and style chosen by the caller
// instead of the font's own, as a CSS @font-face rule does.
typedef struct FgFaceOverride {
    FgStr family;     // not empty, at most 256 bytes
    uint16_t weight;  // 1..999
    uint8_t style;    // FG_STYLE_*
} FgFaceOverride;

typedef struct FgFaceInfo {
    uint16_t weight;   // 1..999
    uint8_t style;     // FG_STYLE_*
    uint8_t own_name;  // 1 if family, weight and style are the font's own
} FgFaceInfo;

FgStatus fg_font_library_create(FgContext* ctx, FgFontLibrary** out);

// Files added from now on are shared only with libraries of the same
// partition (an origin, say), not with all: an empty partition, the default,
// is shared by every library that has none. At most 256 bytes.
FgStatus fg_font_library_set_partition(FgFontLibrary* library, FgStr partition);

// Fonts made with the library stay valid. The memory of a font file is
// released when the library and every font made while it held the file are
// gone.
void fg_font_library_destroy(FgFontLibrary* library);

// Adds one font file: TrueType or OpenType (.ttf, .otf), a collection of them
// (.ttc, .otc), or either packed as WOFF or WOFF2. The bytes are copied,
// once per process: a file with the same bytes as one already in the font
// cache (in this library or another of the same partition) is shared.
// `out_source` receives a number that names the file in this library, never
// reused, and `out_faces` how many faces it added (at least 1).
//
// Without `face_override`, every face in the file is added under its own
// family name, weight and style. With it, only the first face is, under the
// given ones. Among faces registered alike, the one added last is used.
//
// Bytes that are not a font fail with FG_ERR_BAD_FONT and change nothing.
FgStatus fg_font_library_add(FgFontLibrary* library, const uint8_t* bytes, size_t len,
                             const FgFaceOverride* face_override, uint32_t* out_source,
                             uint32_t* out_faces);

// Describes face `index` (from 0) of the file `source`. The family name is
// written as fg_font_family writes it.
FgStatus fg_font_library_face(const FgFontLibrary* library, uint32_t source, uint32_t index,
                              FgFaceInfo* out, char* buf, size_t cap, size_t* out_len);

// Takes a file out of the library. `out_removed` receives 1, or 0 if the
// library has no such file. Fonts already made keep working.
FgStatus fg_font_library_remove(FgFontLibrary* library, uint32_t source, uint8_t* out_removed);

// ---- Images ----------------------------------------------------------------

// Decodes the first frame of an encoded image with the codecs installed in
// Windows (PNG, JPEG, GIF, BMP, ICO, TIFF; WebP and others when their codec
// is present).
FgStatus fg_image_decode(FgContext* ctx, const uint8_t* bytes, size_t len, FgImage** out);

// Copies `width * height` straight-alpha RGBA pixels, rows top to bottom.
// `len` must be exactly width * height * 4.
FgStatus fg_image_from_rgba(FgContext* ctx, uint32_t width, uint32_t height, const uint8_t* rgba,
                            size_t len, FgImage** out);

// Reads the size in pixels of an encoded image from its header. No pixel
// is decoded and nothing is kept.
FgStatus fg_image_probe(FgContext* ctx, const uint8_t* bytes, size_t len, uint32_t* width,
                        uint32_t* height);

// Like fg_image_decode, but the image comes out `width` by `height` pixels
// (both above zero), or its own size where that is smaller: an image is
// never made larger than its file. A JPEG is decoded at an eighth, a
// quarter or half of its size when that is enough, which takes that much
// less time and memory.
FgStatus fg_image_decode_scaled(FgContext* ctx, const uint8_t* bytes, size_t len, uint32_t width,
                                uint32_t height, FgImage** out);

void fg_image_destroy(FgImage* image);
FgStatus fg_image_size(const FgImage* image, uint32_t* width, uint32_t* height);

// Writes straight-alpha RGBA, rows top to bottom. `out_len` must be exactly
// width * height * 4. Images are stored premultiplied, so the colour of
// pixels with alpha below 255 comes back rounded (and is lost at alpha 0).
FgStatus fg_image_read_rgba(const FgImage* image, uint8_t* out, size_t out_len);

// Encodes straight-alpha RGBA pixels to PNG in memory (zero temp files on disk)
// via WIC + SHCreateMemStream, reserving the exact result buffer through `alloc`.
FgStatus fg_encode_rgba_png(FgContext* ctx, uint32_t width, uint32_t height, const uint8_t* rgba,
                            size_t len, FgAllocFn alloc, void* user, size_t* out_len);

// Encodes straight-alpha RGBA pixels to JPEG in memory (zero temp files on disk;
// transparent pixels composited over black; `quality` clamped to 0.0..=1.0).
FgStatus fg_encode_rgba_jpeg(FgContext* ctx, uint32_t width, uint32_t height, const uint8_t* rgba,
                             size_t len, float quality, FgAllocFn alloc, void* user,
                             size_t* out_len);

// ---- Surfaces --------------------------------------------------------------

typedef struct FgColor {
    uint8_t r, g, b, a;
} FgColor;

typedef struct FgRect {
    float x, y, w, h;
} FgRect;

typedef struct FgGradientStop {
    float offset;
    FgColor color;
} FgGradientStop;

// Creates an off-screen surface of `width` x `height` device pixels, cleared
// to transparent. Drawing coordinates are CSS pixels: one unit covers `scale`
// device pixels, so the drawable area is (width / scale) x (height / scale).
FgStatus fg_surface_create(FgContext* ctx, uint32_t width, uint32_t height, float scale,
                           FgSurface** out);
void fg_surface_destroy(FgSurface* surface);

// Sets every pixel inside the current clip to `color` (no blending).
FgStatus fg_surface_clear(FgSurface* surface, FgColor color);

FgStatus fg_surface_fill_rect(FgSurface* surface, FgRect rect, FgColor color);

// Fills a rectangle with rounded corners. `radii` holds four radii in CSS
// order: top-left, top-right, bottom-right, bottom-left. Overlapping radii are
// clamped proportionally per CSS Backgrounds 3 §5.5.
FgStatus fg_surface_fill_rounded_rect(FgSurface* surface, FgRect rect, const float* radii,
                                      FgColor color);

// A solid band of `width` just inside the edges of `rect`.
FgStatus fg_surface_stroke_rect(FgSurface* surface, FgRect rect, float width, FgColor color);

// A solid rounded band of `width` just inside the edges of `(rect, radii)`.
FgStatus fg_surface_stroke_rounded_rect(FgSurface* surface, FgRect rect, const float* radii,
                                        float width, FgColor color);

// Solid borders just inside the edges of `rect`. `widths` and `colors` hold
// four entries in CSS order: top, right, bottom, left. Corners are mitred
// where neighbouring sides differ in colour.
FgStatus fg_surface_draw_border(FgSurface* surface, FgRect rect, const float* widths,
                                const FgColor* colors);

// Solid rounded borders just inside the edges of `(rect, radii)`. `radii` holds
// four corner radii (tl, tr, br, bl); `widths` and `colors` hold four entries
// in CSS order (top, right, bottom, left).
FgStatus fg_surface_draw_rounded_border(FgSurface* surface, FgRect rect, const float* radii,
                                        const float* widths, const FgColor* colors);

// Draws a run with its left edge at `x` and its baseline at `baseline`,
// shaped exactly as fg_font_measure measures it. Greyscale anti-aliasing.
FgStatus fg_surface_draw_text(FgSurface* surface, const FgFont* font, const char* utf8,
                              size_t len, float x, float baseline, FgColor color);

// Draws a run of upright text in vertical writing, top to bottom from `top`,
// each character's glyphs centred on `center_x` in a cell `advance` long
// (their own advance height when `advance` is not positive). A glyph the
// face has a vertical form for ('vert' / 'vrt2') is drawn as that form, and
// it and any glyph of a face with vertical metrics are placed by their
// vertical origin; other glyphs have their baseline `baseline` below the
// top of their cell, as horizontal text centred in it would.
FgStatus fg_surface_draw_text_upright(FgSurface* surface, const FgFont* font,
                                      const char* utf8, size_t len, float center_x, float top,
                                      float advance, float baseline, FgColor color);

// Draws the whole image scaled into `dest` with bilinear filtering.
FgStatus fg_surface_draw_image(FgSurface* surface, const FgImage* image, FgRect dest);
// Like fg_surface_draw_image; nonzero `nearest` samples the nearest image
// pixel instead of filtering (CSS image-rendering: pixelated, crisp-edges).
FgStatus fg_surface_draw_image_sampled(FgSurface* surface, const FgImage* image, FgRect dest,
                                       uint8_t nearest);

// Draws `image` at device-pixel origin `(dev_x, dev_y)` 1:1 with nearest
// sampling, bypassing the active CSS transform while respecting active clips
// and opacity groups (used to composite filtered offscreen layers).
FgStatus fg_surface_blit_image_device(FgSurface* surface, const FgImage* image, int32_t dev_x,
                                      int32_t dev_y);

// Restricts drawing to the intersection of `rect` and the current clip until
// the matching pop. Clip edges snap to device pixels.
FgStatus fg_surface_push_clip(FgSurface* surface, FgRect rect);
FgStatus fg_surface_pop_clip(FgSurface* surface);

// Restricts drawing to the rounded rectangle `(rect, radii)` until the
// matching pop.
FgStatus fg_surface_push_rounded_clip(FgSurface* surface, FgRect rect, const float* radii);
FgStatus fg_surface_pop_rounded_clip(FgSurface* surface);

// Restricts drawing to the arbitrary path mask `(verbs, coords, fill_rule)`
// bounded by `bounds` until the matching pop.
FgStatus fg_surface_push_clip_path(FgSurface* surface, const uint8_t* verbs, size_t verb_count,
                                   const float* coords, size_t coord_count, uint8_t fill_rule,
                                   FgRect bounds);
FgStatus fg_surface_pop_clip_path(FgSurface* surface);

// Fills `(rect, radii)` with a linear gradient from (start_x, start_y) to
// (end_x, end_y).
FgStatus fg_surface_fill_linear_gradient(FgSurface* surface, FgRect rect, const float* radii,
                                         float start_x, float start_y, float end_x, float end_y,
                                         const FgGradientStop* stops, size_t stop_count,
                                         uint8_t repeating);

// Fills `(rect, radii)` with a radial gradient centred at (center_x, center_y)
// with semi-axes (radius_x, radius_y).
FgStatus fg_surface_fill_radial_gradient(FgSurface* surface, FgRect rect, const float* radii,
                                         float center_x, float center_y, float radius_x,
                                         float radius_y, const FgGradientStop* stops,
                                         size_t stop_count, uint8_t repeating);

// Composites subsequent drawing at `opacity` (clamped to 0.0..=1.0) until the
// matching pop. A group costs nothing until something visible is drawn into
// it; then it gets a bitmap of the part of the surface its clips leave, cut
// further by an axis-aligned clip pushed first inside it (its bounds), and
// gives it back at the pop. A group whose only content is one drawing call
// draws it directly at the opacity. A group that would take the live bitmap
// bytes past the surface's layer budget is drawn without a bitmap, its
// opacity applied to each item (too dark where its items overlap).
FgStatus fg_surface_push_opacity(FgSurface* surface, float opacity);
FgStatus fg_surface_pop_opacity(FgSurface* surface);

// What the opacity groups of a surface have cost since it was made.
typedef struct FgLayerStats {
    uint64_t groups;               // opacity groups pushed
    uint64_t layers;               // given a bitmap of their own
    uint64_t single_items;         // ended with one item, drawn at the opacity
    uint64_t empty;                // nothing visible drawn into them
    uint64_t over_budget;          // drawn without a bitmap: budget spent
    uint64_t culled_items;         // drawing calls skipped, outside every clip
    uint64_t layer_bytes;          // bitmap bytes alive now
    uint64_t peak_layer_bytes;     // most alive at once
    uint64_t largest_layer_bytes;  // the largest single bitmap
    uint64_t layer_budget;         // the cap on layer_bytes
} FgLayerStats;

FgStatus fg_surface_layer_stats(FgSurface* surface, FgLayerStats* out);

// Sets the cap on live group bitmap bytes. The default is 64 MiB or twice
// the surface's own pixels, whichever is more.
FgStatus fg_surface_set_layer_budget(FgSurface* surface, uint64_t bytes);

// Post-multiplies a 2D affine matrix `[a, b, c, d, e, f]` (x' = a*x + c*y + e,
// y' = b*x + d*y + f) into the surface's current transform, restoring the saved
// matrix on pop.
FgStatus fg_surface_push_transform(FgSurface* surface, const float* matrix);
FgStatus fg_surface_pop_transform(FgSurface* surface);

// Draws a CSS outer (`inset == 0`) or inset (`inset != 0`) box shadow for
// `(rect, radii)`.
FgStatus fg_surface_draw_box_shadow(FgSurface* surface, FgRect rect, const float* radii,
                                    float offset_x, float offset_y, float blur, float spread,
                                    FgColor color, uint8_t inset);

// Writes the surface as straight-alpha RGBA, rows top to bottom. `out_len`
// must be exactly width * height * 4 (device pixels).
FgStatus fg_surface_read_rgba(FgSurface* surface, uint8_t* out, size_t out_len);

// Writes the surface as a PNG with alpha. `path` is NUL-terminated UTF-16.
FgStatus fg_surface_save_png(FgSurface* surface, const uint16_t* path);

// Encodes the surface as PNG in memory (zero temp files on disk) via WIC +
// SHCreateMemStream, writing directly into the buffer returned by `alloc`.
FgStatus fg_surface_encode_png(FgSurface* surface, FgAllocFn alloc, void* user, size_t* out_len);

// Encodes the surface as JPEG in memory (zero temp files on disk; `quality`
// clamped to 0.0..=1.0), writing directly into the buffer returned by `alloc`.
FgStatus fg_surface_encode_jpeg(FgSurface* surface, float quality, FgAllocFn alloc, void* user,
                                size_t* out_len);

// Copies the surface, unscaled, into the client area of the window `hwnd`
// with its top-left corner at device pixel (x, y). Does not validate the
// window's update region. The alpha channel is ignored: clear the surface to
// an opaque colour first.
FgStatus fg_surface_present(FgSurface* surface, void* hwnd, int32_t x, int32_t y);

// The same into any GDI device context (an HDC), for example the one
// BeginPaint returns.
FgStatus fg_surface_blit_dc(FgSurface* surface, void* hdc, int32_t x, int32_t y);

#ifdef __cplusplus
}
#endif

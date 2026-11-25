// Feather graphics platform layer: the C ABI between the C++ implementation
// (DirectWrite, Direct2D, Windows Imaging Component) and the Rust wrapper in
// src/ffi.rs. Keep the two in step.
//
// Conventions
//   * Every function that can fail returns an FgStatus. FG_OK is zero. After a
//     failure, fg_last_hresult() returns the Windows HRESULT behind it.
//   * No C++ exception leaves this ABI: each entry point catches everything
//     and reports FG_ERR_OUT_OF_MEMORY or FG_ERR_INTERNAL.
//   * Single-threaded. A context and everything created from it belong to the
//     thread that created the context; calls from another thread return
//     FG_ERR_WRONG_THREAD. Different threads may each have their own context.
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

// Fonts made with the library stay valid. The memory of a font file is
// released when the library and every font made while it held the file are
// gone.
void fg_font_library_destroy(FgFontLibrary* library);

// Adds one font file: TrueType or OpenType (.ttf, .otf), a collection of them
// (.ttc, .otc), or either packed as WOFF or WOFF2. The bytes are copied.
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

// ---- Surfaces --------------------------------------------------------------

typedef struct FgColor {
    uint8_t r, g, b, a;
} FgColor;

typedef struct FgRect {
    float x, y, w, h;
} FgRect;

// Creates an off-screen surface of `width` x `height` device pixels, cleared
// to transparent. Drawing coordinates are CSS pixels: one unit covers `scale`
// device pixels, so the drawable area is (width / scale) x (height / scale).
FgStatus fg_surface_create(FgContext* ctx, uint32_t width, uint32_t height, float scale,
                           FgSurface** out);
void fg_surface_destroy(FgSurface* surface);

// Sets every pixel inside the current clip to `color` (no blending).
FgStatus fg_surface_clear(FgSurface* surface, FgColor color);

FgStatus fg_surface_fill_rect(FgSurface* surface, FgRect rect, FgColor color);

// A solid band of `width` just inside the edges of `rect`.
FgStatus fg_surface_stroke_rect(FgSurface* surface, FgRect rect, float width, FgColor color);

// Solid borders just inside the edges of `rect`. `widths` and `colors` hold
// four entries in CSS order: top, right, bottom, left. Corners are mitred
// where neighbouring sides differ in colour.
FgStatus fg_surface_draw_border(FgSurface* surface, FgRect rect, const float* widths,
                                const FgColor* colors);

// Draws a run with its left edge at `x` and its baseline at `baseline`,
// shaped exactly as fg_font_measure measures it. Greyscale anti-aliasing.
FgStatus fg_surface_draw_text(FgSurface* surface, const FgFont* font, const char* utf8,
                              size_t len, float x, float baseline, FgColor color);

// Draws the whole image scaled into `dest` with bilinear filtering.
FgStatus fg_surface_draw_image(FgSurface* surface, const FgImage* image, FgRect dest);

// Restricts drawing to the intersection of `rect` and the current clip until
// the matching pop. Clip edges snap to device pixels.
FgStatus fg_surface_push_clip(FgSurface* surface, FgRect rect);
FgStatus fg_surface_pop_clip(FgSurface* surface);

// Writes the surface as straight-alpha RGBA, rows top to bottom. `out_len`
// must be exactly width * height * 4 (device pixels).
FgStatus fg_surface_read_rgba(FgSurface* surface, uint8_t* out, size_t out_len);

// Writes the surface as a PNG with alpha. `path` is NUL-terminated UTF-16.
FgStatus fg_surface_save_png(FgSurface* surface, const uint16_t* path);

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

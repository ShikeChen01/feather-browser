// macOS headless 2D graphics, font, shaping, outline, and image backend for
// feather-gfx implementing the full `native/feather_gfx.h` C ABI over
// CoreGraphics, CoreText, CoreFoundation, and ImageIO.

#include "feather_gfx.h"
#include "unix_codecs.h"

#import <CoreFoundation/CoreFoundation.h>
#import <CoreGraphics/CoreGraphics.h>
#import <CoreText/CoreText.h>
#import <Foundation/Foundation.h>
#import <ImageIO/ImageIO.h>
#include <mach/mach.h>
#include <pthread.h>
#include <zlib.h>

#include <algorithm>
#include <array>
#include <cmath>
#include <cstdint>
#include <cstring>
#include <functional>
#include <limits>
#include <memory>
#include <mutex>
#include <new>
#include <optional>
#include <string>
#include <unordered_map>
#include <utility>
#include <vector>

namespace {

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

template <typename T>
struct CFRef {
    T ptr = nullptr;
    CFRef() = default;
    explicit CFRef(T p) : ptr(p) {}
    CFRef(const CFRef&) = delete;
    CFRef& operator=(const CFRef&) = delete;
    CFRef(CFRef&& o) noexcept : ptr(o.ptr) { o.ptr = nullptr; }
    CFRef& operator=(CFRef&& o) noexcept {
        if (this != &o) { reset(); ptr = o.ptr; o.ptr = nullptr; }
        return *this;
    }
    ~CFRef() { reset(); }
    void reset(T p = nullptr) {
        if (ptr) CFRelease(ptr);
        ptr = p;
    }
    T get() const { return ptr; }
    explicit operator bool() const { return ptr != nullptr; }
};

CGColorSpaceRef srgb_space() {
    static CGColorSpaceRef cs = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    return cs;
}

fg_unix::ZlibFuncs mac_zlib() {
    fg_unix::ZlibFuncs z;
    z.compress2 = [](uint8_t* dst, unsigned long* dlen, const uint8_t* src,
                     unsigned long slen, int level) -> int {
        uLongf dl = static_cast<uLongf>(*dlen);
        const int rc = ::compress2(dst, &dl, src, static_cast<uLong>(slen), level);
        *dlen = static_cast<unsigned long>(dl);
        return rc;
    };
    z.uncompress = [](uint8_t* dst, unsigned long* dlen, const uint8_t* src,
                      unsigned long slen) -> int {
        uLongf dl = static_cast<uLongf>(*dlen);
        const int rc = ::uncompress(dst, &dl, src, static_cast<uLong>(slen));
        *dlen = static_cast<unsigned long>(dl);
        return rc;
    };
    return z;
}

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

std::string cfstring_to_utf8(CFStringRef s) {
    if (!s) return {};
    const CFIndex len = CFStringGetLength(s);
    const CFIndex max_bytes = CFStringGetMaximumSizeForEncoding(len, kCFStringEncodingUTF8) + 1;
    std::string out(static_cast<size_t>(max_bytes), '\0');
    if (CFStringGetCString(s, out.data(), max_bytes, kCFStringEncodingUTF8)) {
        out.resize(std::strlen(out.c_str()));
        return out;
    }
    return {};
}

// ---- Font cache & CoreText helpers ------------------------------------------

struct MacFontCache {
    std::mutex mu;
    FgFontCacheStats stats{};
    uint64_t default_glyph_budget = FG_DEFAULT_GLYPH_BUDGET;
    MacFontCache() { stats.file_budget = uint64_t{8} << 20; }
};

MacFontCache& mac_font_cache() {
    static MacFontCache c;
    return c;
}

struct MacLibraryFace {
    CGFontRef cg_font = nullptr;
    std::string family;
    uint16_t weight = 400;
    uint8_t style = FG_STYLE_NORMAL;
    bool own_name = true;
    ~MacLibraryFace() {
        if (cg_font) CGFontRelease(cg_font);
    }
};

struct MacLibrarySource {
    uint32_t id = 0;
    std::vector<std::shared_ptr<MacLibraryFace>> faces;
};

struct MacLibrarySnapshot {
    std::vector<std::shared_ptr<MacLibrarySource>> sources;
};

const char* map_generic_macos(const std::string& lower) {
    if (lower == "serif" || lower == "ui-serif" || lower == "fangsong" || lower == "math") return "Times";
    if (lower == "sans-serif" || lower == "system-ui" || lower == "ui-sans-serif") return "Helvetica Neue";
    if (lower == "monospace" || lower == "ui-monospace") return "Menlo";
    if (lower == "cursive") return "Apple Chancery";
    if (lower == "fantasy") return "Papyrus";
    if (lower == "emoji") return "Apple Color Emoji";
    return nullptr;
}

CTFontRef create_ct_font_for_family(const std::string& family, float size, uint16_t weight,
                                    bool italic, uint8_t stretch = 5) {
    CFRef<CFStringRef> cf_fam(
        CFStringCreateWithBytes(kCFAllocatorDefault,
                                reinterpret_cast<const UInt8*>(family.data()),
                                static_cast<CFIndex>(family.size()),
                                kCFStringEncodingUTF8, false));
    if (!cf_fam) return nullptr;

    // Normalize CSS weight 1..999 into CoreText -1.0..1.0
    const double ct_weight = (static_cast<double>(weight) - 400.0) / 500.0;
    const double ct_width = (stretch != 0 && stretch != 5)
                                ? ((static_cast<double>(stretch) - 5.0) / 4.0)
                                : 0.0;
    CTFontSymbolicTraits sym = 0;
    if (weight >= 600) sym |= kCTFontBoldTrait;
    if (italic) sym |= kCTFontItalicTrait;

    CFRef<CFMutableDictionaryRef> traits(
        CFDictionaryCreateMutable(kCFAllocatorDefault, 4, &kCFTypeDictionaryKeyCallBacks,
                                  &kCFTypeDictionaryValueCallBacks));
    CFRef<CFNumberRef> n_sym(CFNumberCreate(kCFAllocatorDefault, kCFNumberSInt32Type, &sym));
    CFRef<CFNumberRef> n_w(CFNumberCreate(kCFAllocatorDefault, kCFNumberDoubleType, &ct_weight));
    CFRef<CFNumberRef> n_wd(CFNumberCreate(kCFAllocatorDefault, kCFNumberDoubleType, &ct_width));
    CFDictionarySetValue(traits.get(), kCTFontSymbolicTrait, n_sym.get());
    CFDictionarySetValue(traits.get(), kCTFontWeightTrait, n_w.get());
    if (stretch != 0 && stretch != 5) {
        CFDictionarySetValue(traits.get(), kCTFontWidthTrait, n_wd.get());
    }

    CFRef<CFMutableDictionaryRef> attrs(
        CFDictionaryCreateMutable(kCFAllocatorDefault, 2, &kCFTypeDictionaryKeyCallBacks,
                                  &kCFTypeDictionaryValueCallBacks));
    CFDictionarySetValue(attrs.get(), kCTFontFamilyNameAttribute, cf_fam.get());
    CFDictionarySetValue(attrs.get(), kCTFontTraitsAttribute, traits.get());

    CFRef<CTFontDescriptorRef> desc(CTFontDescriptorCreateWithAttributes(attrs.get()));
    const CGFloat pt = size > 0.0f ? static_cast<CGFloat>(size) : 12.0;
    return CTFontCreateWithFontDescriptor(desc.get(), pt, nullptr);
}

FgFontMetrics compute_ct_metrics(CTFontRef ct, float size) {
    FgFontMetrics m{};
    if (!ct || size <= 0.0f) return m;
    m.ascent = static_cast<float>(CTFontGetAscent(ct));
    m.descent = static_cast<float>(CTFontGetDescent(ct));
    m.line_gap = std::max(0.0f, static_cast<float>(CTFontGetLeading(ct)));
    const float xh = static_cast<float>(CTFontGetXHeight(ct));
    const float ch = static_cast<float>(CTFontGetCapHeight(ct));
    m.x_height = xh > 0.0f ? xh : size * 0.5f;
    m.cap_height = ch > 0.0f ? ch : std::min(m.ascent * 0.9f, size * 0.7f);
    m.underline_offset = std::max(0.5f, static_cast<float>(-CTFontGetUnderlinePosition(ct)));
    m.underline_thickness = std::max(0.5f, static_cast<float>(CTFontGetUnderlineThickness(ct)));
    m.strikethrough_offset = -(m.x_height * 0.6f);
    m.strikethrough_thickness = m.underline_thickness;
    return m;
}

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
    std::vector<std::shared_ptr<MacLibrarySource>> sources;
    std::shared_ptr<MacLibrarySnapshot> snapshot;
};

struct FgFont {
    FgContext* ctx = nullptr;
    std::shared_ptr<MacLibrarySnapshot> snapshot;
    CTFontRef ct_font = nullptr;
    std::string family;
    float size = 0.0f;
    uint16_t weight = 400;
    bool italic = false;
    FgFontMetrics metrics{};
    ~FgFont() {
        if (ct_font) CFRelease(ct_font);
    }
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
    std::vector<uint8_t> pbgra;
};

// ---- Surface (CGBitmapContext premultiplied BGRA) ---------------------------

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

struct MacGroupTarget {
    std::vector<uint8_t> pbgra;
    CGContextRef cg = nullptr;
    int32_t x = 0, y = 0;
    uint32_t width = 0, height = 0;
    uint64_t bytes = 0;
    ~MacGroupTarget() {
        if (cg) CGContextRelease(cg);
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
    float opacity = 1.0f;
    GroupState state = GroupState::Pending;
    bool bounded = false;
    std::unique_ptr<MacGroupTarget> group;
};

struct HeldItem {
    std::function<FgStatus(FgSurface*)> draw;
    size_t owner = 0;
    float alpha = 1.0f;
    std::vector<LayerEntry> saved_clips;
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
    if (f < 1.0f) { for (int i = 0; i < 4; ++i) out[i] *= f; }
}

void add_rounded_rect_cg(CGMutablePathRef path, const FgRect& rect, const float r[4]) {
    const CGFloat x = rect.x, y = rect.y, w = rect.w, h = rect.h;
    CGPathMoveToPoint(path, nullptr, x + r[0], y);
    CGPathAddLineToPoint(path, nullptr, x + w - r[1], y);
    if (r[1] > 0.0f) CGPathAddArcToPoint(path, nullptr, x + w, y, x + w, y + r[1], r[1]);
    CGPathAddLineToPoint(path, nullptr, x + w, y + h - r[2]);
    if (r[2] > 0.0f) CGPathAddArcToPoint(path, nullptr, x + w, y + h, x + w - r[2], y + h, r[2]);
    CGPathAddLineToPoint(path, nullptr, x + r[3], y + h);
    if (r[3] > 0.0f) CGPathAddArcToPoint(path, nullptr, x, y + h, x, y + h - r[3], r[3]);
    CGPathAddLineToPoint(path, nullptr, x, y + r[0]);
    if (r[0] > 0.0f) CGPathAddArcToPoint(path, nullptr, x, y, x + r[0], y, r[0]);
    CGPathCloseSubpath(path);
}

CGContextRef create_bgra_cg(std::vector<uint8_t>& buf, uint32_t w, uint32_t h) {
    buf.assign(size_t{w} * size_t{h} * 4u, 0u);
    const CGBitmapInfo info =
        static_cast<CGBitmapInfo>(kCGBitmapByteOrder32Little) | static_cast<CGBitmapInfo>(kCGImageAlphaPremultipliedFirst);
    CGContextRef cg = CGBitmapContextCreate(buf.data(), w, h, 8, size_t{w} * 4u, srgb_space(), info);
    return cg;
}

}  // namespace

struct FgSurface {
    FgContext* ctx = nullptr;
    uint32_t width = 0;
    uint32_t height = 0;
    float scale = 1.0f;
    std::vector<uint8_t> root_pbgra;
    CGContextRef root_cg = nullptr;

    CGContextRef cg = nullptr;
    uint32_t target_h = 0;
    int32_t origin_x = 0;
    int32_t origin_y = 0;
    float alpha = 1.0f;
    int cg_save_depth = 0;

    std::vector<LayerEntry> layers;
    std::optional<HeldItem> held;
    std::vector<Mat2D> transforms;
    Mat2D current_transform{};
    FgLayerStats stats{};

    ~FgSurface() {
        layers.clear();
        if (root_cg) CGContextRelease(root_cg);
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
    return out;
}

// Sets Y-down CSS coordinate transform on a Y-up CGBitmapContext
void apply_y_down_ctm(CGContextRef cg, uint32_t target_h, float scale,
                      int32_t ox, int32_t oy, const Mat2D& m) {
    // Device Y-up -> Device Y-down
    CGContextTranslateCTM(cg, 0.0, static_cast<CGFloat>(target_h));
    CGContextScaleCTM(cg, 1.0, -1.0);
    // Offset + CSS scale + matrix
    CGContextTranslateCTM(cg, -static_cast<CGFloat>(ox), -static_cast<CGFloat>(oy));
    CGContextScaleCTM(cg, static_cast<CGFloat>(scale), static_cast<CGFloat>(scale));
    const CGAffineTransform tx = CGAffineTransformMake(m.m[0], m.m[1], m.m[2], m.m[3], m.m[4], m.m[5]);
    CGContextConcatCTM(cg, tx);
}

void begin_cg_state(FgSurface* s, const std::vector<LayerEntry>* override_clips = nullptr,
                    const Mat2D* override_mat = nullptr) {
    size_t target_idx = kNone;
    float direct_alpha = 1.0f;
    for (size_t i = 0; i < s->layers.size(); ++i) {
        if (s->layers[i].kind == LayerKind::Opacity) {
            if (s->layers[i].state == GroupState::Target && s->layers[i].group) {
                target_idx = i;
                direct_alpha = 1.0f;
            } else if (s->layers[i].state == GroupState::Direct) {
                direct_alpha *= s->layers[i].opacity;
            }
        }
    }
    if (target_idx == kNone) {
        s->cg = s->root_cg;
        s->target_h = s->height;
        s->origin_x = 0;
        s->origin_y = 0;
    } else {
        auto& g = *s->layers[target_idx].group;
        s->cg = g.cg;
        s->target_h = g.height;
        s->origin_x = g.x;
        s->origin_y = g.y;
    }
    s->alpha = direct_alpha;
    CGContextSaveGState(s->cg);
    ++s->cg_save_depth;

    auto apply_clip = [&](const LayerEntry& e) {
        CGContextSaveGState(s->cg);
        apply_y_down_ctm(s->cg, s->target_h, s->scale, s->origin_x, s->origin_y, e.transform);
        if (e.kind == LayerKind::AxisClip) {
            CGContextClipToRect(s->cg, CGRectMake(e.rect.x, e.rect.y,
                                                  std::max(0.0f, e.rect.w), std::max(0.0f, e.rect.h)));
        } else if (e.kind == LayerKind::RoundedClip) {
            CFRef<CGMutablePathRef> p(CGPathCreateMutable());
            if (!is_empty_rect(e.rect)) {
                float r[4];
                clamp_radii(e.rect.w, e.rect.h, e.radii, r);
                add_rounded_rect_cg(p.get(), e.rect, r);
            }
            CGContextAddPath(s->cg, p.get());
            CGContextClip(s->cg);
        } else if (e.kind == LayerKind::PathClip) {
            CFRef<CGMutablePathRef> p(CGPathCreateMutable());
            size_t ci = 0;
            bool has_cur = false;
            for (uint8_t v : e.verbs) {
                if (v == FG_PATH_MOVE && ci + 2 <= e.coords.size()) {
                    CGPathMoveToPoint(p.get(), nullptr, e.coords[ci], e.coords[ci + 1]);
                    ci += 2; has_cur = true;
                } else if (v == FG_PATH_LINE && ci + 2 <= e.coords.size()) {
                    if (!has_cur) { CGPathMoveToPoint(p.get(), nullptr, e.coords[ci], e.coords[ci + 1]); has_cur = true; }
                    else CGPathAddLineToPoint(p.get(), nullptr, e.coords[ci], e.coords[ci + 1]);
                    ci += 2;
                } else if (v == FG_PATH_QUAD && ci + 4 <= e.coords.size()) {
                    if (!has_cur) { CGPathMoveToPoint(p.get(), nullptr, e.coords[ci], e.coords[ci + 1]); has_cur = true; }
                    CGPathAddQuadCurveToPoint(p.get(), nullptr, e.coords[ci], e.coords[ci + 1],
                                              e.coords[ci + 2], e.coords[ci + 3]);
                    ci += 4;
                } else if (v == FG_PATH_CUBIC && ci + 6 <= e.coords.size()) {
                    if (!has_cur) { CGPathMoveToPoint(p.get(), nullptr, e.coords[ci], e.coords[ci + 1]); has_cur = true; }
                    CGPathAddCurveToPoint(p.get(), nullptr, e.coords[ci], e.coords[ci + 1],
                                          e.coords[ci + 2], e.coords[ci + 3], e.coords[ci + 4], e.coords[ci + 5]);
                    ci += 6;
                } else if (v == FG_PATH_CLOSE && has_cur) {
                    CGPathCloseSubpath(p.get());
                    has_cur = false;
                }
            }
            CGContextAddPath(s->cg, p.get());
            if (e.fill_rule == FG_FILL_EVEN_ODD) CGContextEOClip(s->cg);
            else CGContextClip(s->cg);
        }
        // Keep clip in device space while restoring CTM: re-apply clip directly on current state
        CGContextRestoreGState(s->cg);
        // CoreGraphics clips are part of GState, so apply without Save/Restore around clip:
        const CGAffineTransform cur_ctm = CGContextGetCTM(s->cg);
        CGAffineTransform inv = CGAffineTransformInvert(cur_ctm);
        CGContextConcatCTM(s->cg, inv);
        apply_y_down_ctm(s->cg, s->target_h, s->scale, s->origin_x, s->origin_y, e.transform);
        if (e.kind == LayerKind::AxisClip) {
            CGContextClipToRect(s->cg, CGRectMake(e.rect.x, e.rect.y,
                                                  std::max(0.0f, e.rect.w), std::max(0.0f, e.rect.h)));
        } else if (e.kind == LayerKind::RoundedClip) {
            CFRef<CGMutablePathRef> p(CGPathCreateMutable());
            if (!is_empty_rect(e.rect)) {
                float r[4];
                clamp_radii(e.rect.w, e.rect.h, e.radii, r);
                add_rounded_rect_cg(p.get(), e.rect, r);
            }
            CGContextAddPath(s->cg, p.get());
            CGContextClip(s->cg);
        } else if (e.kind == LayerKind::PathClip) {
            CFRef<CGMutablePathRef> p(CGPathCreateMutable());
            size_t ci = 0;
            bool has_cur = false;
            for (uint8_t v : e.verbs) {
                if (v == FG_PATH_MOVE && ci + 2 <= e.coords.size()) {
                    CGPathMoveToPoint(p.get(), nullptr, e.coords[ci], e.coords[ci + 1]);
                    ci += 2; has_cur = true;
                } else if (v == FG_PATH_LINE && ci + 2 <= e.coords.size()) {
                    if (!has_cur) { CGPathMoveToPoint(p.get(), nullptr, e.coords[ci], e.coords[ci + 1]); has_cur = true; }
                    else CGPathAddLineToPoint(p.get(), nullptr, e.coords[ci], e.coords[ci + 1]);
                    ci += 2;
                } else if (v == FG_PATH_QUAD && ci + 4 <= e.coords.size()) {
                    if (!has_cur) { CGPathMoveToPoint(p.get(), nullptr, e.coords[ci], e.coords[ci + 1]); has_cur = true; }
                    CGPathAddQuadCurveToPoint(p.get(), nullptr, e.coords[ci], e.coords[ci + 1],
                                              e.coords[ci + 2], e.coords[ci + 3]);
                    ci += 4;
                } else if (v == FG_PATH_CUBIC && ci + 6 <= e.coords.size()) {
                    if (!has_cur) { CGPathMoveToPoint(p.get(), nullptr, e.coords[ci], e.coords[ci + 1]); has_cur = true; }
                    CGPathAddCurveToPoint(p.get(), nullptr, e.coords[ci], e.coords[ci + 1],
                                          e.coords[ci + 2], e.coords[ci + 3], e.coords[ci + 4], e.coords[ci + 5]);
                    ci += 6;
                } else if (v == FG_PATH_CLOSE && has_cur) {
                    CGPathCloseSubpath(p.get());
                    has_cur = false;
                }
            }
            CGContextAddPath(s->cg, p.get());
            if (e.fill_rule == FG_FILL_EVEN_ODD) CGContextEOClip(s->cg);
            else CGContextClip(s->cg);
        }
    };

    if (override_clips) {
        for (const auto& c : *override_clips) apply_clip(c);
    } else {
        const size_t start = (target_idx == kNone) ? 0 : (target_idx + 1);
        for (size_t i = start; i < s->layers.size(); ++i) {
            if (s->layers[i].kind != LayerKind::Opacity) apply_clip(s->layers[i]);
        }
    }
    const CGAffineTransform cur_ctm = CGContextGetCTM(s->cg);
    CGContextConcatCTM(s->cg, CGAffineTransformInvert(cur_ctm));
    apply_y_down_ctm(s->cg, s->target_h, s->scale, s->origin_x, s->origin_y,
                     override_mat ? *override_mat : s->current_transform);
}

void end_cg_state(FgSurface* s) {
    if (s->cg_save_depth > 0) {
        CGContextRestoreGState(s->cg);
        --s->cg_save_depth;
    }
}

void set_fill_color_cg(FgSurface* s, FgColor c) {
    CGContextSetRGBFillColor(s->cg, c.r / 255.0, c.g / 255.0, c.b / 255.0,
                             (c.a / 255.0) * static_cast<double>(s->alpha));
}

FgStatus materialize_group_mac(FgSurface* s, size_t idx) {
    auto& e = s->layers[idx];
    if (e.kind != LayerKind::Opacity || e.state != GroupState::Pending) return FG_OK;
    DevRect box = e.clip_dev;
    if (e.bounded && idx + 1 < s->layers.size() && s->layers[idx + 1].bounds_group) {
        box = s->layers[idx + 1].clip_dev;
    }
    const int32_t x0 = std::max(0, static_cast<int32_t>(std::floor(box.x0)));
    const int32_t y0 = std::max(0, static_cast<int32_t>(std::floor(box.y0)));
    const int32_t x1 = std::min(static_cast<int32_t>(s->width), static_cast<int32_t>(std::ceil(box.x1)));
    const int32_t y1 = std::min(static_cast<int32_t>(s->height), static_cast<int32_t>(std::ceil(box.y1)));
    if (x1 <= x0 || y1 <= y0) { e.state = GroupState::Culled; return FG_OK; }
    const uint32_t gw = static_cast<uint32_t>(x1 - x0);
    const uint32_t gh = static_cast<uint32_t>(y1 - y0);
    const uint64_t bytes = uint64_t{gw} * uint64_t{gh} * 4u;
    if (s->stats.layer_bytes + bytes > s->stats.layer_budget) {
        e.state = GroupState::Direct;
        ++s->stats.over_budget;
        return FG_OK;
    }
    auto gt = std::make_unique<MacGroupTarget>();
    gt->cg = create_bgra_cg(gt->pbgra, gw, gh);
    if (!gt->cg) return fail(FG_ERR_OUT_OF_MEMORY, kHrOutOfMemory);
    gt->x = x0; gt->y = y0; gt->width = gw; gt->height = gh; gt->bytes = bytes;
    e.group = std::move(gt);
    e.state = GroupState::Target;
    ++s->stats.layers;
    s->stats.layer_bytes += bytes;
    s->stats.peak_layer_bytes = std::max(s->stats.peak_layer_bytes, s->stats.layer_bytes);
    s->stats.largest_layer_bytes = std::max(s->stats.largest_layer_bytes, bytes);
    return FG_OK;
}

FgStatus composite_group_mac(FgSurface* s, size_t idx, bool clear_after) {
    auto& e = s->layers[idx];
    if (e.kind != LayerKind::Opacity || e.state != GroupState::Target || !e.group) return FG_OK;
    CFRef<CGImageRef> img(CGBitmapContextCreateImage(e.group->cg));
    if (!img) return fail(FG_ERR_D2D, kHrFail);

    size_t parent_idx = kNone;
    float direct_alpha = e.opacity;
    for (size_t i = 0; i < idx; ++i) {
        if (s->layers[i].kind == LayerKind::Opacity) {
            if (s->layers[i].state == GroupState::Target && s->layers[i].group) {
                parent_idx = i; direct_alpha = e.opacity;
            } else if (s->layers[i].state == GroupState::Direct) {
                direct_alpha *= s->layers[i].opacity;
            }
        }
    }
    CGContextRef pcg = (parent_idx == kNone) ? s->root_cg : s->layers[parent_idx].group->cg;
    const uint32_t ph = (parent_idx == kNone) ? s->height : s->layers[parent_idx].group->height;
    const int32_t pox = (parent_idx == kNone) ? 0 : s->layers[parent_idx].group->x;
    const int32_t poy = (parent_idx == kNone) ? 0 : s->layers[parent_idx].group->y;

    CGContextSaveGState(pcg);
    CGContextSetAlpha(pcg, static_cast<CGFloat>(direct_alpha));
    const CGFloat dx = static_cast<CGFloat>(e.group->x - pox);
    const CGFloat dy_top = static_cast<CGFloat>(e.group->y - poy);
    const CGFloat dy_up = static_cast<CGFloat>(ph) - dy_top - static_cast<CGFloat>(e.group->height);
    CGContextDrawImage(pcg, CGRectMake(dx, dy_up, e.group->width, e.group->height), img.get());
    CGContextRestoreGState(pcg);

    if (clear_after) {
        std::fill(e.group->pbgra.begin(), e.group->pbgra.end(), 0u);
    }
    return FG_OK;
}

FgStatus flush_held_mac(FgSurface* s) {
    if (!s->held) return FG_OK;
    HeldItem item = std::move(*s->held);
    s->held.reset();
    for (size_t i = 0; i <= item.owner && i < s->layers.size(); ++i) {
        if (s->layers[i].kind == LayerKind::Opacity && s->layers[i].state == GroupState::Pending) {
            FgStatus st = materialize_group_mac(s, i);
            if (st != FG_OK) return st;
        }
    }
    begin_cg_state(s, &item.saved_clips, &item.transform);
    const float prev_a = s->alpha;
    s->alpha *= item.alpha;
    FgStatus st = item.draw(s);
    s->alpha = prev_a;
    end_cg_state(s);
    return st;
}

template <typename DrawFn>
FgStatus emit_draw_mac(FgSurface* s, const DevRect& item_dev_bounds, bool can_hold, DrawFn&& fn) {
    if (intersect(current_clip_dev(s), item_dev_bounds).empty()) {
        ++s->stats.culled_items;
        return FG_OK;
    }
    for (const auto& e : s->layers) {
        if (e.kind == LayerKind::Opacity && e.state == GroupState::Culled) {
            ++s->stats.culled_items;
            return FG_OK;
        }
    }
    size_t pending = kNone;
    for (size_t i = s->layers.size(); i-- > 0;) {
        if (s->layers[i].kind == LayerKind::Opacity && s->layers[i].state == GroupState::Pending) {
            pending = i;
            break;
        }
    }
    if (pending != kNone) {
        if (can_hold && !s->held) {
            std::vector<LayerEntry> saved_clips;
            for (const auto& e : s->layers) {
                if (e.kind != LayerKind::Opacity) {
                    LayerEntry c;
                    c.kind = e.kind; c.rect = e.rect;
                    std::memcpy(c.radii, e.radii, sizeof(c.radii));
                    c.verbs = e.verbs; c.coords = e.coords; c.fill_rule = e.fill_rule;
                    c.transform = e.transform; c.clip_dev = e.clip_dev;
                    saved_clips.push_back(std::move(c));
                }
            }
            s->held = HeldItem{std::forward<DrawFn>(fn), pending, 1.0f,
                               std::move(saved_clips), s->current_transform};
            return FG_OK;
        }
        if (s->held) {
            FgStatus st = flush_held_mac(s);
            if (st != FG_OK) return st;
        }
        for (size_t i = 0; i < s->layers.size(); ++i) {
            if (s->layers[i].kind == LayerKind::Opacity && s->layers[i].state == GroupState::Pending) {
                FgStatus st = materialize_group_mac(s, i);
                if (st != FG_OK) return st;
            }
        }
    }
    begin_cg_state(s);
    FgStatus st = fn(s);
    end_cg_state(s);
    return st;
}

FgStatus encode_imageio(uint32_t w, uint32_t h, const uint8_t* rgba, CFStringRef uti,
                        float quality, bool composite_black, FgAllocFn alloc, void* user,
                        size_t* out_len) {
    std::vector<uint8_t> buf(size_t{w} * size_t{h} * 4u);
    if (composite_black) {
        for (size_t i = 0; i < buf.size(); i += 4) {
            const uint32_t a = rgba[i + 3];
            buf[i + 0] = fg_unix::premultiply(rgba[i + 0], a);
            buf[i + 1] = fg_unix::premultiply(rgba[i + 1], a);
            buf[i + 2] = fg_unix::premultiply(rgba[i + 2], a);
            buf[i + 3] = 255u;
        }
    } else {
        std::memcpy(buf.data(), rgba, buf.size());
    }
    const CGBitmapInfo bi =
        composite_black ? (static_cast<CGBitmapInfo>(kCGBitmapByteOrder32Big) | static_cast<CGBitmapInfo>(kCGImageAlphaNoneSkipLast))
                        : (static_cast<CGBitmapInfo>(kCGBitmapByteOrder32Big) | static_cast<CGBitmapInfo>(kCGImageAlphaLast));
    CFRef<CGDataProviderRef> prov(CGDataProviderCreateWithData(nullptr, buf.data(), buf.size(), nullptr));
    CFRef<CGImageRef> cg_img(CGImageCreate(w, h, 8, 32, size_t{w} * 4u, srgb_space(), bi,
                                           prov.get(), nullptr, false, kCGRenderingIntentDefault));
    if (!cg_img) return fail(FG_ERR_WIC, kHrFail);

    CFRef<CFMutableDataRef> out_data(CFDataCreateMutable(kCFAllocatorDefault, 0));
    CFRef<CGImageDestinationRef> dest(CGImageDestinationCreateWithData(out_data.get(), uti, 1, nullptr));
    if (!dest) return fail(FG_ERR_WIC, kHrFail);
    CFRef<CFDictionaryRef> props;
    if (composite_black) {
        const float q = std::clamp(quality, 0.0f, 1.0f);
        CFRef<CFNumberRef> nq(CFNumberCreate(kCFAllocatorDefault, kCFNumberFloat32Type, &q));
        const void* keys[1] = {kCGImageDestinationLossyCompressionQuality};
        const void* vals[1] = {nq.get()};
        props.reset(CFDictionaryCreate(kCFAllocatorDefault, keys, vals, 1,
                                       &kCFTypeDictionaryKeyCallBacks,
                                       &kCFTypeDictionaryValueCallBacks));
    }
    CGImageDestinationAddImage(dest.get(), cg_img.get(), props.get());
    if (!CGImageDestinationFinalize(dest.get())) return fail(FG_ERR_WIC, kHrFail);

    const CFIndex len = CFDataGetLength(out_data.get());
    uint8_t* dst = alloc(user, static_cast<size_t>(len));
    if (!dst) return fail(FG_ERR_OUT_OF_MEMORY, kHrOutOfMemory);
    std::memcpy(dst, CFDataGetBytePtr(out_data.get()), static_cast<size_t>(len));
    *out_len = static_cast<size_t>(len);
    return FG_OK;
}

}  // namespace

// ============================================================================
// Extern "C" ABI Implementation (macOS)
// ============================================================================

extern "C" int32_t fg_last_hresult(void) { return tl_last_hr; }

extern "C" uint64_t fg_process_private_bytes(void) {
    task_vm_info_data_t info{};
    mach_msg_type_number_t count = TASK_VM_INFO_COUNT;
    if (task_info(mach_task_self(), TASK_VM_INFO, reinterpret_cast<task_info_t>(&info), &count) ==
        KERN_SUCCESS) {
        return static_cast<uint64_t>(info.phys_footprint);
    }
    return 0;
}

extern "C" FgStatus fg_context_create(FgContext** out) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(out);
        *out = nullptr;
        auto* ctx = new FgContext();
        ctx->thread_id = pthread_self();
        {
            std::lock_guard<std::mutex> lock(mac_font_cache().mu);
            ctx->glyph_budget = mac_font_cache().default_glyph_budget;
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
        std::lock_guard<std::mutex> lock(mac_font_cache().mu);
        mac_font_cache().default_glyph_budget = bytes;
        return FG_OK;
    });
}

extern "C" FgStatus fg_font_cache_stats(FgFontCacheStats* out) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(out);
        std::lock_guard<std::mutex> lock(mac_font_cache().mu);
        *out = mac_font_cache().stats;
        return FG_OK;
    });
}

extern "C" FgStatus fg_font_cache_set_budget(uint64_t unused_file_bytes) {
    return guarded([&]() -> FgStatus {
        std::lock_guard<std::mutex> lock(mac_font_cache().mu);
        mac_font_cache().stats.file_budget = unused_file_bytes;
        return FG_OK;
    });
}

extern "C" FgStatus fg_font_cache_trim(void) { return FG_OK; }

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
        FG_REQUIRE(library && partition.len <= 256 && (partition.ptr || partition.len == 0));
        FG_ON_THREAD(library->ctx);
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
        FG_REQUIRE(library && out_source && out_faces && (bytes || len == 0));
        FG_ON_THREAD(library->ctx);
        std::string ov_fam;
        uint16_t ov_weight = 400;
        uint8_t ov_style = FG_STYLE_NORMAL;
        if (face_override) {
            FG_REQUIRE(face_override->style <= FG_STYLE_ITALIC);
            FG_REQUIRE(face_override->family.ptr && face_override->family.len > 0 &&
                       face_override->family.len <= 256);
            ov_fam = trim_family(face_override->family);
            FG_REQUIRE(!ov_fam.empty());
            ov_weight = std::clamp<uint16_t>(face_override->weight, 1, 999);
            ov_style = face_override->style;
        }
        if (len > FG_MAX_FONT_BYTES) return fail(FG_ERR_TOO_LARGE, kHrInvalidArg);
        if (len < 12) return fail(FG_ERR_BAD_FONT, kHrFail);

        std::vector<uint8_t> sfnt;
        if (std::memcmp(bytes, "wOFF", 4) == 0) {
            const FgStatus st = fg_unix::unpack_woff1(bytes, len, mac_zlib(), sfnt);
            if (st != FG_OK) return fail(st, kHrFail);
        } else {
            if (!fg_unix::sfnt_is_whole(bytes, len)) return fail(FG_ERR_BAD_FONT, kHrFail);
            sfnt.assign(bytes, bytes + len);
        }

        CFRef<CFDataRef> cf_data(CFDataCreate(kCFAllocatorDefault, sfnt.data(),
                                              static_cast<CFIndex>(sfnt.size())));
        CFRef<CGDataProviderRef> prov(CGDataProviderCreateWithCFData(cf_data.get()));
        CGFontRef cg_font = CGFontCreateWithDataProvider(prov.get());
        if (!cg_font) return fail(FG_ERR_BAD_FONT, kHrFail);

        CFRef<CTFontRef> probe_ct(CTFontCreateWithGraphicsFont(cg_font, 16.0, nullptr, nullptr));
        CFRef<CFStringRef> fam_cf(probe_ct ? CTFontCopyFamilyName(probe_ct.get()) : nullptr);
        std::string fam_str = cfstring_to_utf8(fam_cf.get());
        if (fam_str.empty()) fam_str = "Unnamed";

        auto face = std::make_shared<MacLibraryFace>();
        face->cg_font = cg_font;
        if (face_override) {
            face->family = ov_fam;
            face->weight = ov_weight;
            face->style = ov_style;
            face->own_name = false;
        } else {
            face->family = fam_str;
            face->weight = 400;
            face->style = FG_STYLE_NORMAL;
            face->own_name = true;
        }

        auto src = std::make_shared<MacLibrarySource>();
        src->id = library->next_id++;
        src->faces.push_back(std::move(face));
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
                const auto& f = *s->faces[index];
                out->weight = f.weight;
                out->style = f.style;
                out->own_name = f.own_name ? 1 : 0;
                *out_len = f.family.size();
                if (buf && cap > 0) std::memcpy(buf, f.family.data(), std::min(cap, f.family.size()));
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

extern "C" FgStatus fg_font_create(FgContext* ctx, FgFontLibrary* library, const FgFontDesc* desc,
                                   FgFont** out) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(out);
        *out = nullptr;
        FG_REQUIRE(ctx && desc && std::isfinite(desc->size) && desc->size >= 0.0f);
        FG_REQUIRE(desc->families || desc->family_count == 0);
        FG_ON_THREAD(ctx);

        const uint16_t weight = std::clamp<uint16_t>(desc->weight, 1, 999);
        const bool italic = desc->italic != 0;
        std::shared_ptr<MacLibrarySnapshot> snap;
        if (library && !library->sources.empty()) {
            if (!library->snapshot) {
                library->snapshot = std::make_shared<MacLibrarySnapshot>();
                library->snapshot->sources = library->sources;
            }
            snap = library->snapshot;
        }

        CTFontRef ct = nullptr;
        std::string chosen_family;
        bool from_lib = false;

        for (size_t i = 0; i < desc->family_count && !ct; ++i) {
            const std::string name = trim_family(desc->families[i]);
            if (name.empty()) continue;
            const std::string lower = ascii_lower(name);
            if (const char* gen = map_generic_macos(lower)) {
                ct = create_ct_font_for_family(gen, desc->size, weight, italic);
                if (ct) {
                    CFRef<CFStringRef> f(CTFontCopyFamilyName(ct));
                    chosen_family = cfstring_to_utf8(f.get());
                }
                continue;
            }
            if (snap) {
                for (size_t si = snap->sources.size(); si-- > 0 && !ct;) {
                    for (const auto& f : snap->sources[si]->faces) {
                        if (ascii_lower(f->family) == lower) {
                            const CGFloat pt = desc->size > 0.0f ? desc->size : 12.0;
                            ct = CTFontCreateWithGraphicsFont(f->cg_font, pt, nullptr, nullptr);
                            chosen_family = f->family;
                            from_lib = true;
                            break;
                        }
                    }
                }
            }
            if (!ct) {
                CTFontRef cand = create_ct_font_for_family(name, desc->size, weight, italic);
                if (cand) {
                    CFRef<CFStringRef> f(CTFontCopyFamilyName(cand));
                    const std::string got = cfstring_to_utf8(f.get());
                    if (ascii_lower(got) == lower) {
                        ct = cand;
                        chosen_family = got;
                    } else {
                        CFRelease(cand);
                    }
                }
            }
        }
        if (!ct) {
            ct = create_ct_font_for_family("Times", desc->size, weight, italic);
            if (ct) {
                CFRef<CFStringRef> f(CTFontCopyFamilyName(ct));
                chosen_family = cfstring_to_utf8(f.get());
            }
        }
        if (!ct) return fail(FG_ERR_DWRITE, kHrFail);

        auto* font = new FgFont();
        font->ctx = ctx;
        if (from_lib) font->snapshot = snap;
        font->ct_font = ct;
        font->family = chosen_family;
        font->size = desc->size;
        font->weight = weight;
        font->italic = italic;
        font->metrics = compute_ct_metrics(ct, desc->size);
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
        if (buf && cap > 0) std::memcpy(buf, font->family.data(), std::min(cap, font->family.size()));
        return FG_OK;
    });
}

namespace {

CFRef<CTLineRef> create_ct_line(const FgFont* font, const std::vector<uint32_t>& cps,
                                std::vector<CFIndex>& cp_to_u16) {
    std::vector<UniChar> u16;
    u16.reserve(cps.size());
    cp_to_u16.clear();
    cp_to_u16.reserve(cps.size() + 1);
    for (uint32_t cp : cps) {
        cp_to_u16.push_back(static_cast<CFIndex>(u16.size()));
        if (cp <= 0xFFFFu) {
            u16.push_back(static_cast<UniChar>(cp));
        } else {
            const uint32_t v = cp - 0x10000u;
            u16.push_back(static_cast<UniChar>(0xD800u + (v >> 10)));
            u16.push_back(static_cast<UniChar>(0xDC00u + (v & 0x3FFu)));
        }
    }
    cp_to_u16.push_back(static_cast<CFIndex>(u16.size()));

    CFRef<CFStringRef> str(CFStringCreateWithCharacters(kCFAllocatorDefault, u16.data(),
                                                        static_cast<CFIndex>(u16.size())));
    const void* keys[2] = {kCTFontAttributeName, kCTForegroundColorFromContextAttributeName};
    const void* vals[2] = {font->ct_font, kCFBooleanTrue};
    CFRef<CFDictionaryRef> attrs(CFDictionaryCreate(kCFAllocatorDefault, keys, vals, 2,
                                                    &kCFTypeDictionaryKeyCallBacks,
                                                    &kCFTypeDictionaryValueCallBacks));
    CFRef<CFAttributedStringRef> astr(CFAttributedStringCreate(kCFAllocatorDefault, str.get(), attrs.get()));
    return CFRef<CTLineRef>(CTLineCreateWithAttributedString(astr.get()));
}

}  // namespace

extern "C" FgStatus fg_font_measure(const FgFont* font, const char* utf8, size_t len,
                                    float* advances, size_t cap, size_t* out_count,
                                    float* out_width) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(font && out_count && out_width && (utf8 || len == 0) && (advances || cap == 0));
        FG_ON_THREAD(font->ctx);
        std::vector<uint32_t> cps;
        fg_unix::decode_utf8(utf8, len, true, cps);
        const size_t n = cps.size();
        *out_count = n + 1;
        if (n == 0 || font->size <= 0.0f) {
            *out_width = 0.0f;
            if (advances && cap > 0) std::fill_n(advances, std::min(cap, n + 1), 0.0f);
            return FG_OK;
        }
        std::vector<CFIndex> map;
        auto line = create_ct_line(font, cps, map);
        const double ct_total = CTLineGetTypographicBounds(line.get(), nullptr, nullptr, nullptr);
        const size_t u16_len = static_cast<size_t>(map.back());
        std::vector<size_t> u16_to_cp(u16_len + 1, n);
        for (size_t i = 0; i < n; ++i) {
            const size_t a = static_cast<size_t>(map[i]);
            const size_t b = static_cast<size_t>(map[i + 1]);
            for (size_t u = a; u < b && u <= u16_len; ++u) u16_to_cp[u] = i;
        }
        std::vector<double> cp_adv(n, 0.0);
        CFArrayRef runs = CTLineGetGlyphRuns(line.get());
        const CFIndex run_count = runs ? CFArrayGetCount(runs) : 0;
        for (CFIndex ri = 0; ri < run_count; ++ri) {
            CTRunRef run = static_cast<CTRunRef>(CFArrayGetValueAtIndex(runs, ri));
            const CFIndex gc = CTRunGetGlyphCount(run);
            if (gc <= 0) continue;
            const CFRange rng = CTRunGetStringRange(run);
            if (rng.location < 0 || rng.length <= 0) continue;
            const size_t run_start_u = std::min(static_cast<size_t>(rng.location), u16_len);
            const size_t run_end_u = std::min(static_cast<size_t>(rng.location + rng.length), u16_len);
            const size_t run_start_cp = std::min(u16_to_cp[run_start_u], n);
            const size_t run_end_cp = std::min(u16_to_cp[run_end_u], n);
            if (run_end_cp <= run_start_cp) continue;

            std::vector<CFIndex> indices(static_cast<size_t>(gc));
            std::vector<CGSize> gadvs(static_cast<size_t>(gc));
            CTRunGetStringIndices(run, CFRangeMake(0, gc), indices.data());
            CTRunGetAdvances(run, CFRangeMake(0, gc), gadvs.data());

            const size_t run_cps = run_end_cp - run_start_cp;
            std::vector<double> raw_adv(run_cps, 0.0);
            for (CFIndex gi = 0; gi < gc; ++gi) {
                const size_t u = std::min(static_cast<size_t>(std::max<CFIndex>(0, indices[static_cast<size_t>(gi)])), u16_len);
                size_t ci = u16_to_cp[u];
                if (ci < run_start_cp) ci = run_start_cp;
                if (ci >= run_end_cp) ci = run_end_cp - 1;
                raw_adv[ci - run_start_cp] += std::max(0.0, static_cast<double>(gadvs[static_cast<size_t>(gi)].width));
            }
            // Merge zero-advance combining marks and multi-char ligature slots into
            // their owning cluster and distribute each cluster's advance evenly.
            std::vector<size_t> starts;
            starts.push_back(0);
            for (size_t k = 1; k < run_cps; ++k) {
                if (raw_adv[k] > 0.0) starts.push_back(k);
            }
            for (size_t si = 0; si < starts.size(); ++si) {
                const size_t c0 = starts[si];
                const size_t c1 = (si + 1 < starts.size()) ? starts[si + 1] : run_cps;
                double sum = 0.0;
                for (size_t k = c0; k < c1; ++k) sum += raw_adv[k];
                const double each = sum / static_cast<double>(c1 - c0);
                for (size_t k = c0; k < c1; ++k) cp_adv[run_start_cp + k] += each;
            }
        }
        double acc_total = 0.0;
        for (double v : cp_adv) acc_total += v;
        const double total = acc_total > 0.0 ? acc_total : std::max(0.0, ct_total);
        *out_width = static_cast<float>(total);
        if (advances && cap > 0) {
            const size_t write_n = std::min(cap, n + 1);
            double acc = 0.0;
            for (size_t i = 0; i < write_n; ++i) {
                advances[i] = static_cast<float>(acc);
                if (i < n) acc += cp_adv[i];
                if (i > 0 && advances[i] < advances[i - 1]) advances[i] = advances[i - 1];
            }
            if (write_n == n + 1) advances[n] = *out_width;
        }
        return FG_OK;
    });
}

extern "C" FgStatus fg_font_upright_advances(const FgFont* font, const char* utf8, size_t len,
                                             float* advances, size_t cap, size_t* out_count) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(font && out_count && (utf8 || len == 0) && (advances || cap == 0));
        FG_ON_THREAD(font->ctx);
        std::vector<uint32_t> cps;
        fg_unix::decode_utf8(utf8, len, true, cps);
        *out_count = cps.size();
        const float adv = font->size > 0.0f ? (font->metrics.ascent + font->metrics.descent) : 0.0f;
        if (advances && cap > 0) {
            std::fill_n(advances, std::min(cap, cps.size()), adv);
        }
        return FG_OK;
    });
}

namespace {

struct CGPathCollectCtx {
    FgTextRun* run = nullptr;
    bool want_outline = false;
    float gx = 0.0f, gy = 0.0f;
    void note(float x, float y) {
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
    bool can_push() {
        if (run->verbs.size() >= FG_MAX_OUTLINE_VERBS) { run->truncated = true; return false; }
        return true;
    }
};

void cg_path_applier(void* info, const CGPathElement* el) {
    auto* c = static_cast<CGPathCollectCtx*>(info);
    auto mx = [&](CGPoint p) { return c->gx + static_cast<float>(p.x); };
    auto my = [&](CGPoint p) { return c->gy - static_cast<float>(p.y); };
    switch (el->type) {
        case kCGPathElementMoveToPoint: {
            const float x = mx(el->points[0]), y = my(el->points[0]);
            c->note(x, y);
            if (c->want_outline && c->can_push()) {
                c->run->verbs.push_back(FG_PATH_MOVE);
                c->run->coords.insert(c->run->coords.end(), {x, y});
            }
            break;
        }
        case kCGPathElementAddLineToPoint: {
            const float x = mx(el->points[0]), y = my(el->points[0]);
            c->note(x, y);
            if (c->want_outline && c->can_push()) {
                c->run->verbs.push_back(FG_PATH_LINE);
                c->run->coords.insert(c->run->coords.end(), {x, y});
            }
            break;
        }
        case kCGPathElementAddQuadCurveToPoint: {
            const float qx = mx(el->points[0]), qy = my(el->points[0]);
            const float ex = mx(el->points[1]), ey = my(el->points[1]);
            c->note(qx, qy); c->note(ex, ey);
            if (c->want_outline && c->can_push()) {
                const float p0x = c->run->coords.size() >= 2 ? c->run->coords[c->run->coords.size() - 2] : qx;
                const float p0y = c->run->coords.size() >= 2 ? c->run->coords[c->run->coords.size() - 1] : qy;
                const float c1x = p0x + (2.0f / 3.0f) * (qx - p0x);
                const float c1y = p0y + (2.0f / 3.0f) * (qy - p0y);
                const float c2x = ex + (2.0f / 3.0f) * (qx - ex);
                const float c2y = ey + (2.0f / 3.0f) * (qy - ey);
                c->run->verbs.push_back(FG_PATH_CUBIC);
                c->run->coords.insert(c->run->coords.end(), {c1x, c1y, c2x, c2y, ex, ey});
            }
            break;
        }
        case kCGPathElementAddCurveToPoint: {
            const float c1x = mx(el->points[0]), c1y = my(el->points[0]);
            const float c2x = mx(el->points[1]), c2y = my(el->points[1]);
            const float ex = mx(el->points[2]), ey = my(el->points[2]);
            c->note(c1x, c1y); c->note(c2x, c2y); c->note(ex, ey);
            if (c->want_outline && c->can_push()) {
                c->run->verbs.push_back(FG_PATH_CUBIC);
                c->run->coords.insert(c->run->coords.end(), {c1x, c1y, c2x, c2y, ex, ey});
            }
            break;
        }
        case kCGPathElementCloseSubpath:
            if (c->want_outline && c->can_push()) c->run->verbs.push_back(FG_PATH_CLOSE);
            break;
    }
}

}  // namespace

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
        }
        auto* run = new FgTextRun();
        std::vector<uint32_t> cps;
        fg_unix::decode_utf8(utf8, len, true, cps);
        if (cps.empty() || font->size <= 0.0f) {
            *out = run;
            return FG_OK;
        }
        std::vector<CFIndex> map;
        auto line = create_ct_line(font, cps, map);
        const float ls = options ? options->letter_spacing : 0.0f;
        const float ws = options ? options->word_spacing : 0.0f;
        CFArrayRef runs = CTLineGetGlyphRuns(line.get());
        const CFIndex rcount = CFArrayGetCount(runs);
        float extra = 0.0f;
        for (CFIndex ri = 0; ri < rcount; ++ri) {
            CTRunRef r = static_cast<CTRunRef>(CFArrayGetValueAtIndex(runs, ri));
            const CFIndex gc = CTRunGetGlyphCount(r);
            if (gc <= 0) continue;
            CFDictionaryRef rattrs = CTRunGetAttributes(r);
            CTFontRef rfont = static_cast<CTFontRef>(CFDictionaryGetValue(rattrs, kCTFontAttributeName));
            if (!rfont) rfont = font->ct_font;
            std::vector<CGGlyph> glyphs(static_cast<size_t>(gc));
            std::vector<CGPoint> positions(static_cast<size_t>(gc));
            std::vector<CFIndex> indices(static_cast<size_t>(gc));
            CTRunGetGlyphs(r, CFRangeMake(0, gc), glyphs.data());
            CTRunGetPositions(r, CFRangeMake(0, gc), positions.data());
            CTRunGetStringIndices(r, CFRangeMake(0, gc), indices.data());
            for (CFIndex gi = 0; gi < gc; ++gi) {
                CFRef<CGPathRef> gp(CTFontCreatePathForGlyph(rfont, glyphs[gi], nullptr));
                if (gp) {
                    CGPathCollectCtx ctx{run, want_outline != 0,
                                         static_cast<float>(positions[gi].x) + extra,
                                         -static_cast<float>(positions[gi].y)};
                    CGPathApply(gp.get(), &ctx, cg_path_applier);
                }
                extra += ls;
                const size_t si = static_cast<size_t>(indices[gi]);
                if (si < cps.size() && (cps[si] == 0x20u || cps[si] == 0xA0u || cps[si] == 0x1361u)) {
                    extra += ws;
                }
            }
        }
        const double base_w = CTLineGetTypographicBounds(line.get(), nullptr, nullptr, nullptr);
        run->width = static_cast<float>(std::max(0.0, base_w + extra));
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

// ---- Images (ImageIO) -------------------------------------------------------

extern "C" FgStatus fg_image_probe(FgContext* ctx, const uint8_t* bytes, size_t len,
                                   uint32_t* width, uint32_t* height) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(ctx && width && height && (bytes || len == 0));
        FG_ON_THREAD(ctx);
        *width = *height = 0;
        if (len == 0) return fail(FG_ERR_UNSUPPORTED_IMAGE, kHrFail);
        {
            // Check container headers first so oversized image bombs (e.g., 20000x20000 BMP)
            // report FG_ERR_TOO_LARGE deterministically even if ImageIO rejects them as corrupt.
            uint32_t hw = 0, hh = 0;
            if (fg_unix::probe_png(bytes, len, &hw, &hh) == FG_ERR_TOO_LARGE ||
                fg_unix::probe_bmp(bytes, len, &hw, &hh) == FG_ERR_TOO_LARGE ||
                fg_unix::probe_gif(bytes, len, &hw, &hh) == FG_ERR_TOO_LARGE) {
                return fail(FG_ERR_TOO_LARGE, kHrInvalidArg);
            }
        }
        CFRef<CFDataRef> data(CFDataCreateWithBytesNoCopy(kCFAllocatorDefault, bytes,
                                                          static_cast<CFIndex>(len), kCFAllocatorNull));
        CFRef<CGImageSourceRef> src(CGImageSourceCreateWithData(data.get(), nullptr));
        if (!src || CGImageSourceGetCount(src.get()) == 0) {
            if (fg_unix::is_bmp_signature(bytes, len)) {
                const FgStatus bs = fg_unix::probe_bmp(bytes, len, width, height);
                if (bs == FG_OK) return FG_OK;
                return fail(bs, kHrFail);
            }
            return fail(FG_ERR_UNSUPPORTED_IMAGE, kHrFail);
        }
        CFRef<CFDictionaryRef> props(CGImageSourceCopyPropertiesAtIndex(src.get(), 0, nullptr));
        if (!props) return fail(FG_ERR_BAD_IMAGE, kHrFail);
        int32_t w = 0, h = 0;
        CFNumberRef nw = static_cast<CFNumberRef>(CFDictionaryGetValue(props.get(), kCGImagePropertyPixelWidth));
        CFNumberRef nh = static_cast<CFNumberRef>(CFDictionaryGetValue(props.get(), kCGImagePropertyPixelHeight));
        if (!nw || !nh || !CFNumberGetValue(nw, kCFNumberSInt32Type, &w) ||
            !CFNumberGetValue(nh, kCFNumberSInt32Type, &h) || w <= 0 || h <= 0) {
            return fail(FG_ERR_BAD_IMAGE, kHrFail);
        }
        if (fg_unix::image_dims_too_large(static_cast<uint32_t>(w), static_cast<uint32_t>(h))) {
            return fail(FG_ERR_TOO_LARGE, kHrInvalidArg);
        }
        *width = static_cast<uint32_t>(w);
        *height = static_cast<uint32_t>(h);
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
        FgStatus pst = fg_image_probe(ctx, bytes, len, &sw, &sh);
        if (pst != FG_OK) return pst;

        std::vector<uint8_t> pbgra;
        CFRef<CFDataRef> data(CFDataCreateWithBytesNoCopy(kCFAllocatorDefault, bytes,
                                                          static_cast<CFIndex>(len), kCFAllocatorNull));
        CFRef<CGImageSourceRef> src(CGImageSourceCreateWithData(data.get(), nullptr));
        CFRef<CGImageRef> cg_img(src ? CGImageSourceCreateImageAtIndex(src.get(), 0, nullptr) : nullptr);
        if (cg_img) {
            CGContextRef cg = create_bgra_cg(pbgra, sw, sh);
            if (!cg) return fail(FG_ERR_OUT_OF_MEMORY, kHrOutOfMemory);
            CGContextDrawImage(cg, CGRectMake(0, 0, sw, sh), cg_img.get());
            CGContextRelease(cg);
        } else if (fg_unix::is_bmp_signature(bytes, len)) {
            const FgStatus bs = fg_unix::decode_bmp(bytes, len, &sw, &sh, pbgra);
            if (bs != FG_OK) return fail(bs, kHrFail);
        } else {
            return fail(FG_ERR_BAD_IMAGE, kHrFail);
        }

        const uint32_t tw = std::min(width, sw);
        const uint32_t th = std::min(height, sh);
        if (tw != sw || th != sh) {
            std::vector<uint8_t> scaled(size_t{tw} * size_t{th} * 4u);
            fg_unix::scale_pbgra(pbgra.data(), sw, sh, scaled.data(), tw, th);
            pbgra = std::move(scaled);
            sw = tw; sh = th;
        }
        auto* img = new FgImage();
        img->ctx = ctx; img->width = sw; img->height = sh; img->pbgra = std::move(pbgra);
        ++ctx->live;
        *out = img;
        return FG_OK;
    });
}

extern "C" FgStatus fg_image_decode(FgContext* ctx, const uint8_t* bytes, size_t len, FgImage** out) {
    return fg_image_decode_scaled(ctx, bytes, len, UINT32_MAX, UINT32_MAX, out);
}

extern "C" FgStatus fg_image_from_rgba(FgContext* ctx, uint32_t width, uint32_t height,
                                       const uint8_t* rgba, size_t len, FgImage** out) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(out);
        *out = nullptr;
        FG_REQUIRE(ctx && width > 0 && height > 0);
        FG_ON_THREAD(ctx);
        if (fg_unix::image_dims_too_large(width, height)) return fail(FG_ERR_TOO_LARGE, kHrInvalidArg);
        const uint64_t expected = uint64_t{width} * uint64_t{height} * 4u;
        FG_REQUIRE(rgba && len == expected);
        auto* img = new FgImage();
        img->ctx = ctx; img->width = width; img->height = height;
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
        *width = image->width; *height = image->height;
        return FG_OK;
    });
}

extern "C" FgStatus fg_image_read_rgba(const FgImage* image, uint8_t* out, size_t out_len) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(image && out);
        FG_ON_THREAD(image->ctx);
        FG_REQUIRE(out_len == size_t{image->width} * size_t{image->height} * 4u);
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
        if (width > FG_MAX_ENCODE_SIDE || height > FG_MAX_ENCODE_SIDE) return fail(FG_ERR_TOO_LARGE, kHrInvalidArg);
        FG_REQUIRE(len == size_t{width} * size_t{height} * 4u);
        return encode_imageio(width, height, rgba, CFSTR("public.png"), 1.0f, false, alloc, user, out_len);
    });
}

extern "C" FgStatus fg_encode_rgba_jpeg(FgContext* ctx, uint32_t width, uint32_t height,
                                        const uint8_t* rgba, size_t len, float quality,
                                        FgAllocFn alloc, void* user, size_t* out_len) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(ctx && rgba && alloc && out_len && width > 0 && height > 0 && std::isfinite(quality));
        FG_ON_THREAD(ctx);
        if (width > FG_MAX_ENCODE_SIDE || height > FG_MAX_ENCODE_SIDE) return fail(FG_ERR_TOO_LARGE, kHrInvalidArg);
        FG_REQUIRE(len == size_t{width} * size_t{height} * 4u);
        return encode_imageio(width, height, rgba, CFSTR("public.jpeg"), quality, true, alloc, user, out_len);
    });
}

// ---- Surfaces (CoreGraphics) ------------------------------------------------

extern "C" FgStatus fg_surface_create(FgContext* ctx, uint32_t width, uint32_t height, float scale,
                                      FgSurface** out) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(out);
        *out = nullptr;
        FG_REQUIRE(ctx && width > 0 && height > 0 && std::isfinite(scale) && scale > 0.0f && scale <= kMaxScale);
        FG_ON_THREAD(ctx);
        if (width > FG_MAX_SURFACE_SIDE || height > FG_MAX_SURFACE_SIDE) return fail(FG_ERR_TOO_LARGE, kHrInvalidArg);
        auto* s = new FgSurface();
        s->ctx = ctx; s->width = width; s->height = height; s->scale = scale;
        s->root_cg = create_bgra_cg(s->root_pbgra, width, height);
        if (!s->root_cg) { delete s; return fail(FG_ERR_OUT_OF_MEMORY, kHrOutOfMemory); }
        s->cg = s->root_cg;
        s->target_h = height;
        s->stats.layer_budget = std::max(kMinLayerBudget, uint64_t{width} * uint64_t{height} * 8u);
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
        return emit_draw_mac(surface, surface_dev_rect(surface), false, [color](FgSurface* s) {
            CGContextSetBlendMode(s->cg, kCGBlendModeCopy);
            set_fill_color_cg(s, color);
            const CGRect full = CGRectMake(-1e6, -1e6, 2e6, 2e6);
            CGContextFillRect(s->cg, full);
            CGContextSetBlendMode(s->cg, kCGBlendModeNormal);
            return FG_OK;
        });
    });
}

extern "C" FgStatus fg_surface_fill_rect(FgSurface* surface, FgRect rect, FgColor color) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && is_finite_rect(rect));
        FG_ON_THREAD(surface->ctx);
        if (is_empty_rect(rect) || color.a == 0) return FG_OK;
        return emit_draw_mac(surface, device_bounds(surface, rect, surface->current_transform), true,
                             [rect, color](FgSurface* s) {
                                 set_fill_color_cg(s, color);
                                 CGContextFillRect(s->cg, CGRectMake(rect.x, rect.y, rect.w, rect.h));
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
        return emit_draw_mac(surface, device_bounds(surface, rect, surface->current_transform), true,
                             [rect, rv, color](FgSurface* s) {
                                 float r[4];
                                 clamp_radii(rect.w, rect.h, rv.data(), r);
                                 CFRef<CGMutablePathRef> p(CGPathCreateMutable());
                                 add_rounded_rect_cg(p.get(), rect, r);
                                 set_fill_color_cg(s, color);
                                 CGContextAddPath(s->cg, p.get());
                                 CGContextFillPath(s->cg);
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
        return emit_draw_mac(surface, device_bounds(surface, rect, surface->current_transform), true,
                             [rect, width, color](FgSurface* s) {
                                 set_fill_color_cg(s, color);
                                 CGContextAddRect(s->cg, CGRectMake(rect.x, rect.y, rect.w, rect.h));
                                 const float iw = rect.w - 2.0f * width, ih = rect.h - 2.0f * width;
                                 if (iw > 0.0f && ih > 0.0f) {
                                     CGContextAddRect(s->cg, CGRectMake(rect.x + width, rect.y + width, iw, ih));
                                 }
                                 CGContextEOFillPath(s->cg);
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
        return emit_draw_mac(surface, device_bounds(surface, rect, surface->current_transform), true,
                             [rect, rv, width, color](FgSurface* s) {
                                 float r_out[4];
                                 clamp_radii(rect.w, rect.h, rv.data(), r_out);
                                 CFRef<CGMutablePathRef> p(CGPathCreateMutable());
                                 add_rounded_rect_cg(p.get(), rect, r_out);
                                 const float iw = rect.w - 2.0f * width, ih = rect.h - 2.0f * width;
                                 if (iw > 0.0f && ih > 0.0f) {
                                     FgRect inner{rect.x + width, rect.y + width, iw, ih};
                                     float r_in[4];
                                     for (int i = 0; i < 4; ++i) r_in[i] = std::max(0.0f, r_out[i] - width);
                                     clamp_radii(iw, ih, r_in, r_in);
                                     add_rounded_rect_cg(p.get(), inner, r_in);
                                 }
                                 set_fill_color_cg(s, color);
                                 CGContextAddPath(s->cg, p.get());
                                 CGContextEOFillPath(s->cg);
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
        std::array<FgColor, 4> cv{colors[0], colors[1], colors[2], colors[3]};
        return emit_draw_mac(surface, device_bounds(surface, rect, surface->current_transform), true,
                             [rect, wv, cv](FgSurface* s) {
                                 float wt = wv[0], wr = wv[1], wb = wv[2], wl = wv[3];
                                 if (wt + wb > rect.h) { const float k = rect.h / (wt + wb); wt *= k; wb *= k; }
                                 if (wl + wr > rect.w) { const float k = rect.w / (wl + wr); wl *= k; wr *= k; }
                                 const float x0 = rect.x, y0 = rect.y, x1 = rect.x + rect.w, y1 = rect.y + rect.h;
                                 const float ix0 = x0 + wl, iy0 = y0 + wt, ix1 = x1 - wr, iy1 = y1 - wb;
                                 auto quad = [&](FgColor col, float ax, float ay, float bx, float by,
                                                 float cx, float cy, float dx, float dy) {
                                     if (col.a == 0) return;
                                     set_fill_color_cg(s, col);
                                     CGContextMoveToPoint(s->cg, ax, ay);
                                     CGContextAddLineToPoint(s->cg, bx, by);
                                     CGContextAddLineToPoint(s->cg, cx, cy);
                                     CGContextAddLineToPoint(s->cg, dx, dy);
                                     CGContextClosePath(s->cg);
                                     CGContextFillPath(s->cg);
                                 };
                                 CGContextSaveGState(s->cg);
                                 CGContextSetShouldAntialias(s->cg, false);
                                 // Draw horizontal sides before vertical sides so flipped-Y CG
                                 // diagonal tie-breaking matches pixel-center Direct2D/Cairo.
                                 if (wt > 0.0f) quad(cv[0], x0, y0, x1, y0, ix1, iy0, ix0, iy0);
                                 if (wb > 0.0f) quad(cv[2], x1, y1, x0, y1, ix0, iy1, ix1, iy1);
                                 if (wr > 0.0f) quad(cv[1], x1, y0, x1, y1, ix1, iy1, ix1, iy0);
                                 if (wl > 0.0f) quad(cv[3], x0, y1, x0, y0, ix0, iy0, ix0, iy1);
                                 CGContextRestoreGState(s->cg);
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
        std::array<FgColor, 4> cv{colors[0], colors[1], colors[2], colors[3]};
        return emit_draw_mac(surface, device_bounds(surface, rect, surface->current_transform), true,
                             [rect, rv, wv, cv](FgSurface* s) {
                                 float wt = wv[0], wr = wv[1], wb = wv[2], wl = wv[3];
                                 if (wt + wb > rect.h) { const float k = rect.h / (wt + wb); wt *= k; wb *= k; }
                                 if (wl + wr > rect.w) { const float k = rect.w / (wl + wr); wl *= k; wr *= k; }
                                 float r_out[4];
                                 clamp_radii(rect.w, rect.h, rv.data(), r_out);
                                 const float x0 = rect.x, y0 = rect.y, x1 = rect.x + rect.w, y1 = rect.y + rect.h;
                                 const float ix0 = x0 + wl, iy0 = y0 + wt, ix1 = x1 - wr, iy1 = y1 - wb;
                                 CGContextSaveGState(s->cg);
                                 CFRef<CGMutablePathRef> p(CGPathCreateMutable());
                                 add_rounded_rect_cg(p.get(), rect, r_out);
                                 if (ix1 > ix0 && iy1 > iy0) {
                                     FgRect inner{ix0, iy0, ix1 - ix0, iy1 - iy0};
                                     float r_in[4] = {
                                         std::max(0.0f, r_out[0] - std::max(wt, wl)),
                                         std::max(0.0f, r_out[1] - std::max(wt, wr)),
                                         std::max(0.0f, r_out[2] - std::max(wb, wr)),
                                         std::max(0.0f, r_out[3] - std::max(wb, wl)),
                                     };
                                     clamp_radii(inner.w, inner.h, r_in, r_in);
                                     add_rounded_rect_cg(p.get(), inner, r_in);
                                 }
                                 CGContextAddPath(s->cg, p.get());
                                 CGContextEOClip(s->cg);
                                 const float mx = (x0 + x1) * 0.5f, my = (y0 + y1) * 0.5f;
                                 auto tri = [&](FgColor col, float ax, float ay, float bx, float by) {
                                     if (col.a == 0) return;
                                     set_fill_color_cg(s, col);
                                     CGContextMoveToPoint(s->cg, ax, ay);
                                     CGContextAddLineToPoint(s->cg, bx, by);
                                     CGContextAddLineToPoint(s->cg, mx, my);
                                     CGContextClosePath(s->cg);
                                     CGContextFillPath(s->cg);
                                 };
                                 if (wt > 0.0f) tri(cv[0], x0, y0, x1, y0);
                                 if (wr > 0.0f) tri(cv[1], x1, y0, x1, y1);
                                 if (wb > 0.0f) tri(cv[2], x1, y1, x0, y1);
                                 if (wl > 0.0f) tri(cv[3], x0, y1, x0, y0);
                                 CGContextRestoreGState(s->cg);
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
        if (len == 0 || font->size <= 0.0f || color.a == 0) return FG_OK;
        std::vector<uint32_t> cps;
        fg_unix::decode_utf8(utf8, len, true, cps);
        if (cps.empty()) return FG_OK;
        const FgRect approx{x - font->size, baseline - font->metrics.ascent - font->size,
                            font->size * static_cast<float>(cps.size() + 2),
                            font->metrics.ascent + font->metrics.descent + 2.0f * font->size};
        CTFontRef ct_ref = font->ct_font;
        CFRetain(ct_ref);
        auto ct_holder = std::shared_ptr<const void>(ct_ref, [](const void* p) { CFRelease(p); });
        return emit_draw_mac(surface, device_bounds(surface, approx, surface->current_transform), true,
                             [ct_holder, cps = std::move(cps), x, baseline, color](FgSurface* s) {
                                 FgFont tmp{};
                                 tmp.ct_font = static_cast<CTFontRef>(const_cast<void*>(ct_holder.get()));
                                 std::vector<CFIndex> map;
                                 auto line = create_ct_line(&tmp, cps, map);
                                 tmp.ct_font = nullptr;
                                 CGContextSaveGState(s->cg);
                                 CGContextTranslateCTM(s->cg, x, baseline);
                                 CGContextScaleCTM(s->cg, 1.0, -1.0);
                                 CGContextSetTextMatrix(s->cg, CGAffineTransformIdentity);
                                 CGContextSetTextPosition(s->cg, 0.0, 0.0);
                                 set_fill_color_cg(s, color);
                                 CTLineDraw(line.get(), s->cg);
                                 CGContextRestoreGState(s->cg);
                                 return FG_OK;
                             });
    });
}

extern "C" FgStatus fg_surface_draw_text_upright(FgSurface* surface, const FgFont* font,
                                                 const char* utf8, size_t len, float center_x,
                                                 float top, float advance, float baseline,
                                                 FgColor color) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && font && (utf8 || len == 0) && std::isfinite(center_x) &&
                   std::isfinite(top) && std::isfinite(advance) && std::isfinite(baseline));
        FG_ON_THREAD(surface->ctx);
        FG_ON_THREAD(font->ctx);
        if (len == 0 || font->size <= 0.0f || color.a == 0) return FG_OK;
        std::vector<uint32_t> cps;
        fg_unix::decode_utf8(utf8, len, true, cps);
        const float step = advance > 0.0f ? advance : (font->metrics.ascent + font->metrics.descent);
        float y = top;
        for (uint32_t cp : cps) {
            char utf[4];
            size_t ulen = 0;
            if (cp < 0x80u) { utf[0] = static_cast<char>(cp); ulen = 1; }
            else if (cp < 0x800u) {
                utf[0] = static_cast<char>(0xC0u | (cp >> 6));
                utf[1] = static_cast<char>(0x80u | (cp & 0x3Fu));
                ulen = 2;
            } else if (cp < 0x10000u) {
                utf[0] = static_cast<char>(0xE0u | (cp >> 12));
                utf[1] = static_cast<char>(0x80u | ((cp >> 6) & 0x3Fu));
                utf[2] = static_cast<char>(0x80u | (cp & 0x3Fu));
                ulen = 3;
            } else {
                utf[0] = static_cast<char>(0xF0u | (cp >> 18));
                utf[1] = static_cast<char>(0x80u | ((cp >> 12) & 0x3Fu));
                utf[2] = static_cast<char>(0x80u | ((cp >> 6) & 0x3Fu));
                utf[3] = static_cast<char>(0x80u | (cp & 0x3Fu));
                ulen = 4;
            }
            size_t cnt = 0; float w = 0.0f;
            fg_font_measure(font, utf, ulen, nullptr, 0, &cnt, &w);
            FgStatus st = fg_surface_draw_text(surface, font, utf, ulen, center_x - w * 0.5f, y + baseline, color);
            if (st != FG_OK) return st;
            y += step;
        }
        return FG_OK;
    });
}

extern "C" FgStatus fg_surface_draw_image_sampled(FgSurface* surface, const FgImage* image,
                                                  FgRect dest, uint8_t nearest) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && image && is_finite_rect(dest));
        FG_ON_THREAD(surface->ctx);
        FG_ON_THREAD(image->ctx);
        if (is_empty_rect(dest) || image->width == 0 || image->height == 0) return FG_OK;
        auto px = std::make_shared<std::vector<uint8_t>>(image->pbgra);
        const uint32_t iw = image->width, ih = image->height;
        return emit_draw_mac(surface, device_bounds(surface, dest, surface->current_transform), true,
                             [px, iw, ih, dest, nearest](FgSurface* s) -> FgStatus {
                                 const CGBitmapInfo bi = static_cast<CGBitmapInfo>(kCGBitmapByteOrder32Little) |
                                                         static_cast<CGBitmapInfo>(kCGImageAlphaPremultipliedFirst);
                                 CFRef<CGDataProviderRef> prov(CGDataProviderCreateWithData(nullptr, px->data(), px->size(), nullptr));
                                 CFRef<CGImageRef> img(CGImageCreate(iw, ih, 8, 32, size_t{iw} * 4u, srgb_space(), bi,
                                                                     prov.get(), nullptr, false, kCGRenderingIntentDefault));
                                 if (!img) return fail(FG_ERR_D2D, kHrFail);
                                 CGContextSaveGState(s->cg);
                                 CGContextSetAlpha(s->cg, static_cast<CGFloat>(s->alpha));
                                 CGContextSetInterpolationQuality(s->cg, nearest ? kCGInterpolationNone : kCGInterpolationMedium);
                                 CGContextTranslateCTM(s->cg, dest.x, dest.y + dest.h);
                                 CGContextScaleCTM(s->cg, 1.0, -1.0);
                                 CGContextDrawImage(s->cg, CGRectMake(0, 0, dest.w, dest.h), img.get());
                                 CGContextRestoreGState(s->cg);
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
                         static_cast<float>(dev_x + static_cast<int32_t>(image->width)),
                         static_cast<float>(dev_y + static_cast<int32_t>(image->height))};
        auto px = std::make_shared<std::vector<uint8_t>>(image->pbgra);
        const uint32_t iw = image->width, ih = image->height;
        return emit_draw_mac(surface, db, true,
                             [px, iw, ih, dev_x, dev_y](FgSurface* s) -> FgStatus {
                                 const CGBitmapInfo bi = static_cast<CGBitmapInfo>(kCGBitmapByteOrder32Little) |
                                                         static_cast<CGBitmapInfo>(kCGImageAlphaPremultipliedFirst);
                                 CFRef<CGDataProviderRef> prov(CGDataProviderCreateWithData(nullptr, px->data(), px->size(), nullptr));
                                 CFRef<CGImageRef> img(CGImageCreate(iw, ih, 8, 32, size_t{iw} * 4u, srgb_space(), bi,
                                                                     prov.get(), nullptr, false, kCGRenderingIntentDefault));
                                 if (!img) return fail(FG_ERR_D2D, kHrFail);
                                 CGContextSaveGState(s->cg);
                                 const CGAffineTransform cur = CGContextGetCTM(s->cg);
                                 CGContextConcatCTM(s->cg, CGAffineTransformInvert(cur));
                                 CGContextSetAlpha(s->cg, static_cast<CGFloat>(s->alpha));
                                 CGContextSetInterpolationQuality(s->cg, kCGInterpolationNone);
                                 const CGFloat dx = static_cast<CGFloat>(dev_x - s->origin_x);
                                 const CGFloat dy = static_cast<CGFloat>(s->target_h) -
                                                    static_cast<CGFloat>(dev_y - s->origin_y) - static_cast<CGFloat>(ih);
                                 CGContextDrawImage(s->cg, CGRectMake(dx, dy, iw, ih), img.get());
                                 CGContextRestoreGState(s->cg);
                                 return FG_OK;
                             });
    });
}

extern "C" FgStatus fg_surface_push_clip(FgSurface* surface, FgRect rect) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && is_finite_rect(rect));
        FG_ON_THREAD(surface->ctx);
        LayerEntry e;
        e.kind = LayerKind::AxisClip;
        e.rect = rect;
        e.transform = surface->current_transform;
        e.clip_dev = intersect(current_clip_dev(surface),
                               device_bounds(surface, rect, surface->current_transform));
        if (!surface->layers.empty() && surface->layers.back().kind == LayerKind::Opacity &&
            surface->layers.back().state == GroupState::Pending && !surface->layers.back().bounded) {
            surface->layers.back().bounded = true;
            e.bounds_group = true;
        }
        surface->layers.push_back(std::move(e));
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
        if (surface->layers.back().bounds_group && surface->layers.size() >= 2) {
            auto& grp = surface->layers[surface->layers.size() - 2];
            if (grp.kind == LayerKind::Opacity) {
                if (grp.state == GroupState::Target && grp.group) {
                    composite_group_mac(surface, surface->layers.size() - 2, false);
                    surface->stats.layer_bytes -= grp.group->bytes;
                    grp.group.reset();
                    grp.state = GroupState::Direct;
                }
                grp.bounded = false;
            }
        }
        surface->layers.pop_back();
        return FG_OK;
    });
}

extern "C" FgStatus fg_surface_push_rounded_clip(FgSurface* surface, FgRect rect, const float* radii) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && is_finite_rect(rect) && is_finite_radii(radii));
        FG_ON_THREAD(surface->ctx);
        LayerEntry e;
        e.kind = LayerKind::RoundedClip; e.rect = rect;
        std::memcpy(e.radii, radii, sizeof(e.radii));
        e.transform = surface->current_transform;
        e.clip_dev = intersect(current_clip_dev(surface),
                               device_bounds(surface, rect, surface->current_transform));
        surface->layers.push_back(std::move(e));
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
        FG_REQUIRE((verbs || verb_count == 0) && (coords || coord_count == 0));
        for (size_t i = 0; i < coord_count; ++i) FG_REQUIRE(std::isfinite(coords[i]));
        LayerEntry e;
        e.kind = LayerKind::PathClip; e.rect = bounds;
        e.verbs.assign(verbs, verbs + verb_count);
        e.coords.assign(coords, coords + coord_count);
        e.fill_rule = fill_rule; e.transform = surface->current_transform;
        e.clip_dev = verb_count == 0 ? DevRect{0, 0, 0, 0}
                                     : intersect(current_clip_dev(surface),
                                                 device_bounds(surface, bounds, surface->current_transform));
        surface->layers.push_back(std::move(e));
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
        return FG_OK;
    });
}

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
        if (is_empty_rect(rect) || stop_count == 0) return FG_OK;
        std::array<float, 4> rv{radii[0], radii[1], radii[2], radii[3]};
        std::vector<FgGradientStop> sv(stops, stops + stop_count);
        const bool rep = repeating != 0;
        return emit_draw_mac(surface, device_bounds(surface, rect, surface->current_transform), true,
                             [rect, rv, start_x, start_y, end_x, end_y, rep, sv = std::move(sv)](FgSurface* s) {
                                 CGFloat gx0 = start_x, gy0 = start_y, gx1 = end_x, gy1 = end_y;
                                 std::vector<CGFloat> comps;
                                 std::vector<CGFloat> locs;
                                 const double span = sv.size() >= 2 ? static_cast<double>(sv.back().offset - sv.front().offset) : 0.0;
                                 if (rep && sv.size() >= 2 && span > 1e-6) {
                                     const double dx = static_cast<double>(end_x) - start_x;
                                     const double dy = static_cast<double>(end_y) - start_y;
                                     const double len2 = dx * dx + dy * dy;
                                     double t_min = 0.0, t_max = 1.0;
                                     if (len2 > 1e-9) {
                                         const double cx[4] = {rect.x, rect.x + rect.w, rect.x, rect.x + rect.w};
                                         const double cy[4] = {rect.y, rect.y, rect.y + rect.h, rect.y + rect.h};
                                         t_min = 1e9; t_max = -1e9;
                                         for (int i = 0; i < 4; ++i) {
                                             const double t = ((cx[i] - start_x) * dx + (cy[i] - start_y) * dy) / len2;
                                             t_min = std::min(t_min, t);
                                             t_max = std::max(t_max, t);
                                         }
                                     }
                                     const double s0 = sv.front().offset;
                                     int k0 = static_cast<int>(std::floor((t_min - s0) / span));
                                     int k1 = static_cast<int>(std::ceil((t_max - s0) / span));
                                     if (k1 <= k0) k1 = k0 + 1;
                                     if (k1 - k0 > 256) k1 = k0 + 256;
                                     const double t_start = s0 + static_cast<double>(k0) * span;
                                     const double t_end = s0 + static_cast<double>(k1) * span;
                                     const double t_range = std::max(1e-9, t_end - t_start);
                                     gx0 = start_x + dx * t_start;
                                     gy0 = start_y + dy * t_start;
                                     gx1 = start_x + dx * t_end;
                                     gy1 = start_y + dy * t_end;
                                     for (int k = k0; k < k1; ++k) {
                                         for (size_t i = 0; i < sv.size(); ++i) {
                                             const double t = s0 + static_cast<double>(k) * span + (sv[i].offset - s0);
                                             locs.push_back(std::clamp((t - t_start) / t_range, 0.0, 1.0));
                                             comps.push_back(sv[i].color.r / 255.0);
                                             comps.push_back(sv[i].color.g / 255.0);
                                             comps.push_back(sv[i].color.b / 255.0);
                                             comps.push_back((sv[i].color.a / 255.0) * s->alpha);
                                         }
                                     }
                                 } else {
                                     comps.resize(sv.size() * 4u);
                                     locs.resize(sv.size());
                                     for (size_t i = 0; i < sv.size(); ++i) {
                                         comps[i * 4 + 0] = sv[i].color.r / 255.0;
                                         comps[i * 4 + 1] = sv[i].color.g / 255.0;
                                         comps[i * 4 + 2] = sv[i].color.b / 255.0;
                                         comps[i * 4 + 3] = (sv[i].color.a / 255.0) * s->alpha;
                                         locs[i] = sv[i].offset;
                                     }
                                 }
                                 CFRef<CGGradientRef> grad(CGGradientCreateWithColorComponents(
                                     srgb_space(), comps.data(), locs.data(), locs.size()));
                                 float r[4];
                                 clamp_radii(rect.w, rect.h, rv.data(), r);
                                 CGContextSaveGState(s->cg);
                                 CFRef<CGMutablePathRef> p(CGPathCreateMutable());
                                 add_rounded_rect_cg(p.get(), rect, r);
                                 CGContextAddPath(s->cg, p.get());
                                 CGContextClip(s->cg);
                                 CGContextDrawLinearGradient(s->cg, grad.get(),
                                                             CGPointMake(gx0, gy0),
                                                             CGPointMake(gx1, gy1),
                                                             kCGGradientDrawsBeforeStartLocation |
                                                                 kCGGradientDrawsAfterEndLocation);
                                 CGContextRestoreGState(s->cg);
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
        if (is_empty_rect(rect) || stop_count == 0) return FG_OK;
        std::array<float, 4> rv{radii[0], radii[1], radii[2], radii[3]};
        std::vector<FgGradientStop> sv(stops, stops + stop_count);
        const bool rep = repeating != 0;
        return emit_draw_mac(surface, device_bounds(surface, rect, surface->current_transform), true,
                             [rect, rv, center_x, center_y, radius_x, radius_y, rep, sv = std::move(sv)](FgSurface* s) {
                                 const CGFloat rx = std::max<CGFloat>(1e-4, radius_x);
                                 const CGFloat ry = std::max<CGFloat>(1e-4, radius_y);
                                 std::vector<CGFloat> comps;
                                 std::vector<CGFloat> locs;
                                 CGFloat end_r = 1.0;
                                 const double span = sv.size() >= 2 ? static_cast<double>(sv.back().offset - sv.front().offset) : 0.0;
                                 if (rep && sv.size() >= 2 && span > 1e-6) {
                                     const double cx[4] = {rect.x, rect.x + rect.w, rect.x, rect.x + rect.w};
                                     const double cy[4] = {rect.y, rect.y, rect.y + rect.h, rect.y + rect.h};
                                     double max_t = 1.0;
                                     for (int i = 0; i < 4; ++i) {
                                         const double nx = (cx[i] - center_x) / rx;
                                         const double ny = (cy[i] - center_y) / ry;
                                         max_t = std::max(max_t, std::hypot(nx, ny));
                                     }
                                     const double s0 = sv.front().offset;
                                     int k0 = static_cast<int>(std::floor((0.0 - s0) / span));
                                     int k1 = static_cast<int>(std::ceil((max_t - s0) / span));
                                     if (k1 <= k0) k1 = k0 + 1;
                                     if (k1 - k0 > 256) k1 = k0 + 256;
                                     const double t_end = std::max(1e-6, s0 + static_cast<double>(k1) * span);
                                     end_r = t_end;
                                     for (int k = k0; k < k1; ++k) {
                                         for (size_t i = 0; i < sv.size(); ++i) {
                                             const double t = s0 + static_cast<double>(k) * span + (sv[i].offset - s0);
                                             if (t < 0.0) continue;
                                             locs.push_back(std::clamp(t / t_end, 0.0, 1.0));
                                             comps.push_back(sv[i].color.r / 255.0);
                                             comps.push_back(sv[i].color.g / 255.0);
                                             comps.push_back(sv[i].color.b / 255.0);
                                             comps.push_back((sv[i].color.a / 255.0) * s->alpha);
                                         }
                                     }
                                 } else {
                                     comps.resize(sv.size() * 4u);
                                     locs.resize(sv.size());
                                     for (size_t i = 0; i < sv.size(); ++i) {
                                         comps[i * 4 + 0] = sv[i].color.r / 255.0;
                                         comps[i * 4 + 1] = sv[i].color.g / 255.0;
                                         comps[i * 4 + 2] = sv[i].color.b / 255.0;
                                         comps[i * 4 + 3] = (sv[i].color.a / 255.0) * s->alpha;
                                         locs[i] = sv[i].offset;
                                     }
                                 }
                                 CFRef<CGGradientRef> grad(CGGradientCreateWithColorComponents(
                                     srgb_space(), comps.data(), locs.data(), locs.size()));
                                 float r[4];
                                 clamp_radii(rect.w, rect.h, rv.data(), r);
                                 CGContextSaveGState(s->cg);
                                 CFRef<CGMutablePathRef> p(CGPathCreateMutable());
                                 add_rounded_rect_cg(p.get(), rect, r);
                                 CGContextAddPath(s->cg, p.get());
                                 CGContextClip(s->cg);
                                 CGContextTranslateCTM(s->cg, center_x, center_y);
                                 CGContextScaleCTM(s->cg, rx, ry);
                                 CGContextDrawRadialGradient(s->cg, grad.get(), CGPointZero, 0.0,
                                                             CGPointZero, end_r,
                                                             kCGGradientDrawsBeforeStartLocation |
                                                                 kCGGradientDrawsAfterEndLocation);
                                 CGContextRestoreGState(s->cg);
                                 return FG_OK;
                             });
    });
}

extern "C" FgStatus fg_surface_push_opacity(FgSurface* surface, float opacity) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && std::isfinite(opacity));
        FG_ON_THREAD(surface->ctx);
        if (surface->held) {
            FgStatus st = flush_held_mac(surface);
            if (st != FG_OK) return st;
        }
        const float clamped = std::clamp(opacity, 0.0f, 1.0f);
        LayerEntry e;
        e.kind = LayerKind::Opacity;
        e.opacity = clamped;
        e.clip_dev = current_clip_dev(surface);
        e.state = (clamped <= 0.0f || e.clip_dev.empty()) ? GroupState::Culled : GroupState::Pending;
        ++surface->stats.groups;
        surface->layers.push_back(std::move(e));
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
                size_t outer = kNone;
                for (size_t i = idx; i-- > 0;) {
                    if (surface->layers[i].kind == LayerKind::Opacity &&
                        surface->layers[i].state == GroupState::Pending) { outer = i; break; }
                }
                surface->layers.pop_back();
                if (outer != kNone) {
                    surface->held->owner = outer;
                } else {
                    HeldItem item = std::move(*surface->held);
                    surface->held.reset();
                    begin_cg_state(surface, &item.saved_clips, &item.transform);
                    const float pa = surface->alpha;
                    surface->alpha *= item.alpha;
                    FgStatus st = item.draw(surface);
                    surface->alpha = pa;
                    end_cg_state(surface);
                    return st;
                }
                return FG_OK;
            }
            ++surface->stats.empty;
            surface->layers.pop_back();
            return FG_OK;
        }
        if (e.state == GroupState::Culled) {
            ++surface->stats.empty;
            surface->layers.pop_back();
            return FG_OK;
        }
        if (e.state == GroupState::Target && e.group) {
            composite_group_mac(surface, idx, false);
            surface->stats.layer_bytes -= e.group->bytes;
            e.group.reset();
        }
        surface->layers.pop_back();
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

extern "C" FgStatus fg_surface_push_transform(FgSurface* surface, const float* matrix) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && matrix);
        FG_ON_THREAD(surface->ctx);
        Mat2D m;
        for (int i = 0; i < 6; ++i) { FG_REQUIRE(std::isfinite(matrix[i])); m.m[i] = matrix[i]; }
        surface->transforms.push_back(surface->current_transform);
        surface->current_transform = multiply_mat(m, surface->current_transform);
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
        return FG_OK;
    });
}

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
        const FgRect cover = inset ? rect : FgRect{rect.x - margin, rect.y - margin, rect.w + 2 * margin, rect.h + 2 * margin};
        return emit_draw_mac(surface, device_bounds(surface, cover, surface->current_transform), true,
                             [rect, rv, offset_x, offset_y, blur, spread, color, inset](FgSurface* s) {
                                 float elem_r[4];
                                 clamp_radii(rect.w, rect.h, rv.data(), elem_r);
                                 CGContextSaveGState(s->cg);
                                 const CGFloat comps[4] = {color.r / 255.0, color.g / 255.0, color.b / 255.0,
                                                           (color.a / 255.0) * s->alpha};
                                 CFRef<CGColorRef> cg_col(CGColorCreate(srgb_space(), comps));
                                 if (!inset) {
                                     const CGFloat pad = std::max(rect.w, rect.h) + blur * 4.0 + 1000.0;
                                     CFRef<CGMutablePathRef> clip(CGPathCreateMutable());
                                     CGPathAddRect(clip.get(), nullptr,
                                                   CGRectMake(rect.x - pad, rect.y - pad, rect.w + 2 * pad, rect.h + 2 * pad));
                                     add_rounded_rect_cg(clip.get(), rect, elem_r);
                                     CGContextAddPath(s->cg, clip.get());
                                     CGContextEOClip(s->cg);

                                     FgRect sr{rect.x + offset_x - spread, rect.y + offset_y - spread,
                                               rect.w + 2 * spread, rect.h + 2 * spread};
                                     if (!is_empty_rect(sr)) {
                                         float sr_r[4];
                                         for (int i = 0; i < 4; ++i) sr_r[i] = elem_r[i] > 0.0f ? std::max(0.0f, elem_r[i] + spread) : 0.0f;
                                         clamp_radii(sr.w, sr.h, sr_r, sr_r);
                                         if (blur > 0.01f) {
                                             CGContextSetShadowWithColor(s->cg, CGSizeMake(0, 0), blur, cg_col.get());
                                         }
                                         set_fill_color_cg(s, color);
                                         CFRef<CGMutablePathRef> sp(CGPathCreateMutable());
                                         add_rounded_rect_cg(sp.get(), sr, sr_r);
                                         CGContextAddPath(s->cg, sp.get());
                                         CGContextFillPath(s->cg);
                                     }
                                 } else {
                                     CFRef<CGMutablePathRef> clip(CGPathCreateMutable());
                                     add_rounded_rect_cg(clip.get(), rect, elem_r);
                                     CGContextAddPath(s->cg, clip.get());
                                     CGContextClip(s->cg);
                                     FgRect sr{rect.x + offset_x + spread, rect.y + offset_y + spread,
                                               rect.w - 2 * spread, rect.h - 2 * spread};
                                     CFRef<CGMutablePathRef> ring(CGPathCreateMutable());
                                     const CGFloat pad = blur * 4.0 + 100.0;
                                     CGPathAddRect(ring.get(), nullptr,
                                                   CGRectMake(rect.x - pad, rect.y - pad, rect.w + 2 * pad, rect.h + 2 * pad));
                                     if (!is_empty_rect(sr)) {
                                         float sr_r[4];
                                         for (int i = 0; i < 4; ++i) sr_r[i] = std::max(0.0f, elem_r[i] - spread);
                                         clamp_radii(sr.w, sr.h, sr_r, sr_r);
                                         add_rounded_rect_cg(ring.get(), sr, sr_r);
                                     }
                                     if (blur > 0.01f) {
                                         CGContextSetShadowWithColor(s->cg, CGSizeMake(0, 0), blur, cg_col.get());
                                     }
                                     set_fill_color_cg(s, color);
                                     CGContextAddPath(s->cg, ring.get());
                                     CGContextEOFillPath(s->cg);
                                 }
                                 CGContextRestoreGState(s->cg);
                                 return FG_OK;
                             });
    });
}

extern "C" FgStatus fg_surface_read_rgba(FgSurface* surface, uint8_t* out, size_t out_len) {
    return guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && out);
        FG_ON_THREAD(surface->ctx);
        FG_REQUIRE(out_len == size_t{surface->width} * size_t{surface->height} * 4u);
        if (surface->held) {
            FgStatus st = flush_held_mac(surface);
            if (st != FG_OK) return st;
        }
        for (size_t i = surface->layers.size(); i-- > 0;) {
            if (surface->layers[i].kind == LayerKind::Opacity &&
                surface->layers[i].state == GroupState::Target && surface->layers[i].group) {
                FgStatus st = composite_group_mac(surface, i, true);
                if (st != FG_OK) return st;
            }
        }
        CGContextFlush(surface->root_cg);
        for (uint32_t y = 0; y < surface->height; ++y) {
            fg_unix::pbgra_row_to_rgba(surface->root_pbgra.data() + size_t{y} * surface->width * 4u,
                                       out + size_t{y} * surface->width * 4u, surface->width);
        }
        return FG_OK;
    });
}

extern "C" FgStatus fg_surface_save_png(FgSurface* surface, const uint16_t* path) {
    (void)surface; (void)path;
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
        return encode_imageio(surface->width, surface->height, rgba.data(), CFSTR("public.png"),
                              1.0f, false, alloc, user, out_len);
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
        return encode_imageio(surface->width, surface->height, rgba.data(), CFSTR("public.jpeg"),
                              quality, true, alloc, user, out_len);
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

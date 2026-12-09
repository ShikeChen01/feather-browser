// Off-screen surfaces: a WIC bitmap in memory with a Direct2D software render
// target drawing into it.
//
// Direct2D wants drawing bracketed by BeginDraw and EndDraw, and the bitmap
// can only be read between brackets. The surface hides that: the first
// drawing call opens a bracket, and reading, saving or presenting closes it.
// Clips, groups and transforms that are still pushed are taken off for the
// read and put back when drawing resumes.
//
// Opacity groups. Direct2D's own layers are not used for them: on a software
// target every PushLayer allocates a bitmap (the whole target with infinite
// content bounds, even when nothing is drawn into it), they all live until the
// batch is carried out, and Direct2D keeps that memory in a process-wide pool
// afterwards (100 empty full-window layers: 408 MB, still held after the
// factory is released). Instead a group is drawn into a bitmap of its own:
//
// - Lazily. Pushing a group allocates nothing. A group in which nothing
//   visible is drawn never gets a bitmap ("empty"); drawing calls whose
//   bounds miss the current clip are skipped.
// - Sized to what can show: the clips around the group, the surface, and, if
//   the first thing pushed inside the group is an axis-aligned clip, that clip
//   (the group's bounds; feather-layout puts one there).
// - Released at the pop, after it is composited and the parent flushed.
// - Skipped for one item. The first item drawn into pending groups is held;
//   if the group ends with only that item, the item is drawn directly with the
//   group's opacity on its brush or bitmap, which composites the same pixels.
// - Within a budget of live bitmap bytes (fg_surface_set_layer_budget). A
//   group that would exceed it is drawn without a bitmap, with its opacity
//   applied to every item in it: exact for items that do not overlap, too
//   dark where they do ("over budget").

#include "common.h"

#include <algorithm>
#include <array>
#include <cmath>
#include <cstring>
#include <functional>
#include <optional>

namespace {

enum class LayerKind : uint8_t {
    AxisClip,
    RoundedClip,
    PathClip,
    Opacity,
};

bool is_geometry_clip(LayerKind kind) {
    return kind == LayerKind::RoundedClip || kind == LayerKind::PathClip;
}

enum class GroupState : uint8_t {
    Pending,  // nothing drawn into it yet (except a held item): no pixels
    Target,   // drawing into its own bitmap, composited at the pop
    Direct,   // over budget: drawn onto its parent, opacity on each item
    Culled,   // nothing in it can show
};

// A rectangle in the surface's device pixels.
struct DevRect {
    float x0 = 0.0f, y0 = 0.0f, x1 = 0.0f, y1 = 0.0f;
    bool empty() const { return !(x1 > x0) || !(y1 > y0); }
};

DevRect intersect(const DevRect& a, const DevRect& b) {
    return {std::max(a.x0, b.x0), std::max(a.y0, b.y0), std::min(a.x1, b.x1),
            std::min(a.y1, b.y1)};
}

// The bitmap an opacity group draws into.
struct GroupTarget {
    ComPtr<IWICBitmap> bitmap;
    ComPtr<ID2D1RenderTarget> target;
    ComPtr<ID2D1SolidColorBrush> brush;
    int32_t x = 0, y = 0;  // device-pixel origin in the surface
    uint32_t width = 0, height = 0;
    uint64_t bytes = 0;
    bool needs_clear = false;  // composited for a read; starts again empty
};

struct LayerEntry {
    LayerKind kind = LayerKind::AxisClip;
    D2D1_RECT_F clip = D2D1::RectF(0, 0, 0, 0);
    ComPtr<ID2D1Geometry> geometry;  // RoundedClip (null when empty)
    D2D1_MATRIX_3X2_F transform = D2D1::Matrix3x2F::Identity();
    DevRect clip_dev;                 // what can show inside this entry
    ID2D1RenderTarget* on = nullptr;  // clips: where it is pushed now, or null
    bool as_axis = false;             // RoundedClip pushed as its rectangle
    bool bounds_group = false;        // AxisClip: the bounds of the group below
    // Opacity
    float opacity = 1.0f;
    GroupState state = GroupState::Pending;
    bool bounded = false;  // the entry above it is its bounding clip
    std::unique_ptr<GroupTarget> group;
};

// The one item drawn so far into pending groups, kept until it is known
// whether it is alone in them.
struct HeldItem {
    std::function<FgStatus(FgSurface*)> draw;
    size_t owner = 0;    // index of the innermost pending group it is in
    float alpha = 1.0f;  // opacities of pending groups that ended around it
    DevRect clip;        // the clip it was drawn under
    D2D1_MATRIX_3X2_F transform = D2D1::Matrix3x2F::Identity();
};

}  // namespace

struct FgSurface {
    FgContext* ctx = nullptr;
    // The factory `root` (and every group target and geometry) is made
    // from, and its generation (see FgContext).
    ComPtr<ID2D1Factory> d2d;
    uint64_t generation = 0;
    uint32_t width = 0;
    uint32_t height = 0;
    float scale = 1.0f;
    ComPtr<IWICBitmap> bitmap;  // 32-bit premultiplied BGRA
    ComPtr<ID2D1RenderTarget> root;
    ComPtr<ID2D1SolidColorBrush> root_brush;
    // Where drawing goes now: the root or the innermost group's bitmap.
    ComPtr<ID2D1RenderTarget> target;
    ComPtr<ID2D1SolidColorBrush> brush;
    int32_t origin_x = 0, origin_y = 0;  // device origin of `target`
    float alpha = 1.0f;  // opacity of over-budget groups, applied to each item
    std::vector<LayerEntry> layers;
    std::optional<HeldItem> held;
    std::vector<D2D1_MATRIX_3X2_F> transforms;
    D2D1_MATRIX_3X2_F current_transform = D2D1::Matrix3x2F::Identity();
    bool drawing = false;
    FgLayerStats stats{};
};

namespace {

// Counts what a Direct2D call kept of the process's private bytes against
// the glyph budget of the surface's context, when the surface draws with the
// current factory. Direct2D carries out batched drawing, and rasterises and
// caches glyphs, in EndDraw and Flush, so those are the calls measured: two
// cheap reads a frame. Other threads allocate meanwhile, so it is an
// estimate; what they free counts against it.
class GlyphMeter {
public:
    explicit GlyphMeter(FgSurface* s)
        : s_(s->generation == s->ctx->d2d_generation && s->ctx->glyph_budget ? s : nullptr),
          before_(s_ ? fg::private_bytes() : 0) {}
    ~GlyphMeter() {
        if (!s_) return;
        const uint64_t after = fg::private_bytes();
        uint64_t& estimate = s_->ctx->glyph_estimate;
        if (after >= before_) {
            estimate += after - before_;
        } else {
            estimate -= std::min(estimate, before_ - after);
        }
    }
    GlyphMeter(const GlyphMeter&) = delete;
    GlyphMeter& operator=(const GlyphMeter&) = delete;

private:
    FgSurface* s_;
    uint64_t before_;
};

constexpr float kMaxScale = 64.0f;
// How long a Direct2D factory, and so its glyph cache, is kept while text is
// drawn with it, in milliseconds (unless the glyph budget is passed first).
constexpr uint64_t kGlyphAge = 2000;
constexpr float kMaxShadowSigmaCss = 128.0f;
constexpr uint32_t kMaxShadowBitmapSide = 1024u;
constexpr size_t kNone = static_cast<size_t>(-1);
constexpr uint64_t kMinLayerBudget = uint64_t{64} << 20;

bool is_finite(const FgRect& r) {
    return std::isfinite(r.x) && std::isfinite(r.y) && std::isfinite(r.w) && std::isfinite(r.h);
}

bool finite_radii(const float* r) {
    return r && std::isfinite(r[0]) && std::isfinite(r[1]) && std::isfinite(r[2]) &&
           std::isfinite(r[3]);
}

bool is_empty(const FgRect& r) { return !(r.w > 0.0f) || !(r.h > 0.0f); }

D2D1_RECT_F to_d2d(const FgRect& r) {
    return D2D1::RectF(r.x, r.y, r.x + std::max(r.w, 0.0f), r.y + std::max(r.h, 0.0f));
}

D2D1_COLOR_F to_d2d(FgColor c) {
    return D2D1::ColorF(c.r / 255.0f, c.g / 255.0f, c.b / 255.0f, c.a / 255.0f);
}

bool same_color(FgColor a, FgColor b) {
    return a.r == b.r && a.g == b.g && a.b == b.b && a.a == b.a;
}

// Row-vector composition: (v * child) * parent = v * multiply_matrix(child, parent).
D2D1_MATRIX_3X2_F multiply_matrix(const D2D1_MATRIX_3X2_F& child,
                                  const D2D1_MATRIX_3X2_F& parent) {
    D2D1_MATRIX_3X2_F r;
    r._11 = child._11 * parent._11 + child._12 * parent._21;
    r._12 = child._11 * parent._12 + child._12 * parent._22;
    r._21 = child._21 * parent._11 + child._22 * parent._21;
    r._22 = child._21 * parent._12 + child._22 * parent._22;
    r._31 = child._31 * parent._11 + child._32 * parent._21 + parent._31;
    r._32 = child._31 * parent._12 + child._32 * parent._22 + parent._32;
    return r;
}

DevRect surface_rect(const FgSurface* s) {
    return {0.0f, 0.0f, static_cast<float>(s->width), static_cast<float>(s->height)};
}

DevRect current_clip(const FgSurface* s) {
    return s->layers.empty() ? surface_rect(s) : s->layers.back().clip_dev;
}

// The device-pixel bounding box of a rectangle given in CSS pixels under `m`.
DevRect device_bounds(const FgSurface* s, const D2D1_RECT_F& r, const D2D1_MATRIX_3X2_F& m) {
    const float xs[2] = {r.left, r.right};
    const float ys[2] = {r.top, r.bottom};
    DevRect out{INFINITY, INFINITY, -INFINITY, -INFINITY};
    for (float x : xs) {
        for (float y : ys) {
            const float dx = (x * m._11 + y * m._21 + m._31) * s->scale;
            const float dy = (x * m._12 + y * m._22 + m._32) * s->scale;
            out.x0 = std::min(out.x0, dx);
            out.y0 = std::min(out.y0, dy);
            out.x1 = std::max(out.x1, dx);
            out.y1 = std::max(out.y1, dy);
        }
    }
    if (!std::isfinite(out.x0) || !std::isfinite(out.y0) || !std::isfinite(out.x1) ||
        !std::isfinite(out.y1)) {
        // Overflowed: treat it as covering everything rather than nothing.
        return {-1.0e30f, -1.0e30f, 1.0e30f, 1.0e30f};
    }
    return out;
}

// `m` for a target whose device origin is (ox, oy) in the surface.
D2D1_MATRIX_3X2_F with_origin(const FgSurface* s, const D2D1_MATRIX_3X2_F& m, int32_t ox,
                              int32_t oy) {
    D2D1_MATRIX_3X2_F r = m;
    r._31 -= static_cast<float>(ox) / s->scale;
    r._32 -= static_cast<float>(oy) / s->scale;
    return r;
}

void apply_transform(FgSurface* s) {
    s->target->SetTransform(with_origin(s, s->current_transform, s->origin_x, s->origin_y));
}

bool is_target_group(const LayerEntry& e) {
    return e.kind == LayerKind::Opacity && e.state == GroupState::Target && e.group;
}

// Index of the innermost group with a bitmap below index `k`, or kNone.
size_t target_group_below(const FgSurface* s, size_t k) {
    for (size_t i = std::min(k, s->layers.size()); i-- > 0;) {
        if (is_target_group(s->layers[i])) return i;
    }
    return kNone;
}

// A target to draw into, and its device origin.
struct TargetRef {
    ID2D1RenderTarget* target = nullptr;
    ID2D1SolidColorBrush* brush = nullptr;
    int32_t x = 0, y = 0;
};

TargetRef target_of(FgSurface* s, size_t group) {
    if (group == kNone) return {s->root.Get(), s->root_brush.Get(), 0, 0};
    const GroupTarget& g = *s->layers[group].group;
    return {g.target.Get(), g.brush.Get(), g.x, g.y};
}

// The product of the over-budget groups' opacities after index `from` (the
// group whose bitmap is drawn into, or kNone for the root) up to `to`.
float direct_alpha(const FgSurface* s, size_t from, size_t to) {
    float alpha = 1.0f;
    for (size_t i = from == kNone ? 0 : from + 1; i <= to && i < s->layers.size(); ++i) {
        const LayerEntry& e = s->layers[i];
        if (e.kind == LayerKind::Opacity && e.state == GroupState::Direct) alpha *= e.opacity;
    }
    return alpha;
}

// Points `target`, `brush`, the origin and `alpha` at the innermost group.
void retarget(FgSurface* s) {
    const size_t owner = target_group_below(s, s->layers.size());
    const TargetRef t = target_of(s, owner);
    s->target = t.target;
    s->brush = t.brush;
    s->origin_x = t.x;
    s->origin_y = t.y;
    s->alpha = s->layers.empty() ? 1.0f : direct_alpha(s, owner, s->layers.size() - 1);
    if (s->drawing) apply_transform(s);
}

// Pushes a clip entry onto `t`.
void push_clip_on(FgSurface* s, LayerEntry& e, const TargetRef& t) {
    t.target->SetTransform(with_origin(s, e.transform, t.x, t.y));
    ComPtr<ID2D1Layer> layer;
    if (is_geometry_clip(e.kind) && e.geometry &&
        SUCCEEDED(t.target->CreateLayer(nullptr, &layer))) {
        // A layer is a resource of the target it is pushed on, so it is made
        // here; it holds no pixels until something is drawn through it.
        const D2D1_LAYER_PARAMETERS params = D2D1::LayerParameters(
            e.clip, e.geometry.Get(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1::IdentityMatrix(),
            1.0f, nullptr, D2D1_LAYER_OPTIONS_NONE);
        t.target->PushLayer(&params, layer.Get());
    } else {
        // No layer to be had: clip to the rectangle rather than not at all.
        e.as_axis = is_geometry_clip(e.kind);
        t.target->PushAxisAlignedClip(e.clip, D2D1_ANTIALIAS_MODE_ALIASED);
    }
    e.on = t.target;
}

void pop_clip_off(LayerEntry& e) {
    if (!e.on) return;
    if (e.kind == LayerKind::AxisClip || e.as_axis) {
        e.on->PopAxisAlignedClip();
    } else {
        e.on->PopLayer();
    }
    e.on = nullptr;
}

// The device-pixel spacing of origins that are whole in both device and CSS
// pixels (5 at scale 1.25), or 0 if there is none worth using.
float origin_step(float scale) {
    for (int css = 1; css <= 64; ++css) {
        const float device = static_cast<float>(css) * scale;
        if (std::fabs(device - std::round(device)) < 1.0e-3f && std::round(device) >= 1.0f) {
            return std::round(device);
        }
    }
    return 0.0f;
}

// Gives group `k` a bitmap of its own, or makes it over budget.
void open_group(FgSurface* s, size_t k) {
    LayerEntry& e = s->layers[k];
    DevRect r = e.clip_dev;
    if (e.bounded && k + 1 < s->layers.size() && s->layers[k + 1].bounds_group) {
        r = intersect(r, s->layers[k + 1].clip_dev);
    }
    r = intersect(r, surface_rect(s));
    // The bitmap starts on a device pixel that is also a whole CSS pixel:
    // Direct2D snaps text to rows in CSS pixels, so an origin between them
    // would move text in the bitmap against text drawn on the surface.
    const float step = origin_step(s->scale);
    const float fx0 = step > 0.0f ? std::floor(r.x0 / step) * step : 0.0f;
    const float fy0 = step > 0.0f ? std::floor(r.y0 / step) * step : 0.0f;
    const float fx1 = std::ceil(r.x1), fy1 = std::ceil(r.y1);
    const uint32_t w = fx1 > fx0 ? static_cast<uint32_t>(fx1 - fx0) : 0u;
    const uint32_t h = fy1 > fy0 ? static_cast<uint32_t>(fy1 - fy0) : 0u;
    const uint64_t bytes = uint64_t{w} * h * 4u;
    if (w == 0 || h == 0 || s->stats.layer_bytes + bytes > s->stats.layer_budget) {
        e.state = GroupState::Direct;
        ++s->stats.over_budget;
        return;
    }
    auto g = std::make_unique<GroupTarget>();
    g->x = static_cast<int32_t>(fx0);
    g->y = static_cast<int32_t>(fy0);
    g->width = w;
    g->height = h;
    g->bytes = bytes;
    const D2D1_RENDER_TARGET_PROPERTIES properties = D2D1::RenderTargetProperties(
        D2D1_RENDER_TARGET_TYPE_SOFTWARE,
        D2D1::PixelFormat(DXGI_FORMAT_B8G8R8A8_UNORM, D2D1_ALPHA_MODE_PREMULTIPLIED),
        96.0f * s->scale, 96.0f * s->scale);
    if (FAILED(s->ctx->wic->CreateBitmap(w, h, GUID_WICPixelFormat32bppPBGRA,
                                         WICBitmapCacheOnLoad, &g->bitmap)) ||
        FAILED(s->d2d->CreateWicBitmapRenderTarget(g->bitmap.Get(), properties,
                                                        &g->target)) ||
        FAILED(g->target->CreateSolidColorBrush(D2D1::ColorF(0, 0, 0, 1), &g->brush))) {
        // Out of memory or similar: never fail the paint for it.
        e.state = GroupState::Direct;
        ++s->stats.over_budget;
        return;
    }
    g->target->SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
    g->target->BeginDraw();
    g->target->Clear(D2D1::ColorF(0, 0, 0, 0));
    s->stats.layer_bytes += bytes;
    s->stats.peak_layer_bytes = std::max(s->stats.peak_layer_bytes, s->stats.layer_bytes);
    s->stats.largest_layer_bytes = std::max(s->stats.largest_layer_bytes, bytes);
    ++s->stats.layers;
    e.group = std::move(g);
    e.state = GroupState::Target;
}

// Composites group `k`'s bitmap into the target below it. With `keep` the
// bitmap stays for more drawing after a read; otherwise it is released.
void composite_group(FgSurface* s, size_t k, bool keep) {
    LayerEntry& e = s->layers[k];
    if (!e.group) return;
    GroupTarget& g = *e.group;
    {
        const GlyphMeter meter(s);
        (void)g.target->EndDraw();
    }
    const size_t parent_index = target_group_below(s, k);
    const TargetRef parent = target_of(s, parent_index);
    const float opacity =
        k == 0 ? e.opacity : e.opacity * direct_alpha(s, parent_index, k - 1);
    const D2D1_BITMAP_PROPERTIES properties = D2D1::BitmapProperties(
        D2D1::PixelFormat(DXGI_FORMAT_B8G8R8A8_UNORM, D2D1_ALPHA_MODE_PREMULTIPLIED));
    ComPtr<ID2D1Bitmap> bitmap;
    ComPtr<IWICBitmapLock> lock;
    const WICRect whole{0, 0, static_cast<INT>(g.width), static_cast<INT>(g.height)};
    HRESULT hr = g.bitmap->Lock(&whole, WICBitmapLockRead, &lock);
    if (SUCCEEDED(hr)) {
        hr = parent.target->CreateSharedBitmap(__uuidof(IWICBitmapLock), lock.Get(), &properties,
                                               &bitmap);
    }
    if (FAILED(hr)) {
        lock.Reset();
        hr = parent.target->CreateBitmapFromWicBitmap(g.bitmap.Get(), &properties, &bitmap);
    }
    if (SUCCEEDED(hr) && opacity > 0.0f) {
        parent.target->SetTransform(
            with_origin(s, D2D1::Matrix3x2F::Identity(), parent.x, parent.y));
        const float inv = 1.0f / s->scale;
        const float x1 = static_cast<float>(g.x) + static_cast<float>(g.width);
        const float y1 = static_cast<float>(g.y) + static_cast<float>(g.height);
        parent.target->DrawBitmap(bitmap.Get(),
                                  D2D1::RectF(static_cast<float>(g.x) * inv,
                                              static_cast<float>(g.y) * inv, x1 * inv, y1 * inv),
                                  opacity, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
                                  nullptr);
        // Carry the drawing out now, so that the bitmap can go.
        const GlyphMeter meter(s);
        (void)parent.target->Flush();
    }
    bitmap.Reset();
    lock.Reset();
    if (keep) {
        g.needs_clear = true;
        return;
    }
    s->stats.layer_bytes -= std::min(s->stats.layer_bytes, g.bytes);
    e.group.reset();
}

// Draws `item` onto the current target, under the clip and transform it was
// drawn with, at the current alpha times its own.
FgStatus draw_held(FgSurface* s, HeldItem& item) {
    const float saved = s->alpha;
    const float inv = 1.0f / s->scale;
    s->target->SetTransform(
        with_origin(s, D2D1::Matrix3x2F::Identity(), s->origin_x, s->origin_y));
    s->target->PushAxisAlignedClip(D2D1::RectF(item.clip.x0 * inv, item.clip.y0 * inv,
                                               item.clip.x1 * inv, item.clip.y1 * inv),
                                   D2D1_ANTIALIAS_MODE_ALIASED);
    s->target->SetTransform(with_origin(s, item.transform, s->origin_x, s->origin_y));
    s->alpha = saved * item.alpha;
    s->brush->SetOpacity(s->alpha);
    const FgStatus status = item.draw(s);
    s->alpha = saved;
    s->brush->SetOpacity(s->alpha);
    s->target->PopAxisAlignedClip();
    apply_transform(s);
    return status;
}

// Indexes of the outermost and the innermost of the pending groups at the top
// of the stack (with only clips between them); kNone when there is none.
void pending_range(const FgSurface* s, size_t* lowest, size_t* highest) {
    *lowest = kNone;
    *highest = kNone;
    for (size_t i = s->layers.size(); i-- > 0;) {
        const LayerEntry& e = s->layers[i];
        if (e.kind != LayerKind::Opacity) continue;
        if (e.state != GroupState::Pending) break;
        if (*highest == kNone) *highest = i;
        *lowest = i;
    }
}

// Opens the pending groups up to index `upto`, moves the clips above the
// first of them onto the new bitmaps, and draws the held item into its group.
FgStatus materialize(FgSurface* s, size_t upto) {
    size_t lowest = kNone, highest = kNone;
    pending_range(s, &lowest, &highest);
    if (lowest == kNone || lowest > upto) return FG_OK;
    for (size_t i = s->layers.size(); i-- > lowest + 1;) pop_clip_off(s->layers[i]);
    size_t owner = target_group_below(s, lowest);
    FgStatus status = FG_OK;
    for (size_t i = lowest; i < s->layers.size(); ++i) {
        LayerEntry& e = s->layers[i];
        if (e.kind == LayerKind::Opacity) {
            if (e.state == GroupState::Pending && i <= upto) {
                open_group(s, i);
                if (e.state == GroupState::Target) owner = i;
            }
        } else if (!e.clip_dev.empty() && s->drawing) {
            push_clip_on(s, e, target_of(s, owner));
        }
        if (s->held && s->held->owner == i) {
            // Draw it where it belongs: on the bitmap now innermost, with the
            // over-budget opacities up to its group.
            HeldItem item = std::move(*s->held);
            s->held.reset();
            const TargetRef t = target_of(s, owner);
            s->target = t.target;
            s->brush = t.brush;
            s->origin_x = t.x;
            s->origin_y = t.y;
            s->alpha = direct_alpha(s, owner, i);
            status = draw_held(s, item);
            if (status != FG_OK) break;
        }
    }
    retarget(s);
    return status;
}

void begin(FgSurface* s) {
    if (s->drawing) return;
    if (s->generation != s->ctx->d2d_generation) (void)fg::surface_regenerate(s);
    s->root->BeginDraw();
    s->drawing = true;
    size_t owner = kNone;
    for (size_t i = 0; i < s->layers.size(); ++i) {
        LayerEntry& e = s->layers[i];
        if (e.kind == LayerKind::Opacity) {
            if (is_target_group(e)) {
                GroupTarget& g = *e.group;
                g.target->BeginDraw();
                if (g.needs_clear) {
                    g.target->Clear(D2D1::ColorF(0, 0, 0, 0));
                    g.needs_clear = false;
                }
                owner = i;
            }
        } else if (!e.clip_dev.empty()) {
            push_clip_on(s, e, target_of(s, owner));
        }
    }
    retarget(s);
}

// Finishes pending drawing so that the bitmap holds the result. Direct2D
// reports the errors of all drawing calls since BeginDraw here. Open groups
// are composited as they are and start again empty when drawing resumes.
HRESULT end(FgSurface* s) {
    if (!s->drawing) return S_OK;
    if (s->held) (void)materialize(s, s->held->owner);
    for (size_t i = s->layers.size(); i-- > 0;) {
        LayerEntry& e = s->layers[i];
        if (e.kind == LayerKind::Opacity) {
            if (is_target_group(e)) composite_group(s, i, true);
        } else {
            pop_clip_off(e);
        }
    }
    s->root->SetTransform(D2D1::Matrix3x2F::Identity());
    s->drawing = false;
    s->target = s->root;
    s->brush = s->root_brush;
    s->origin_x = 0;
    s->origin_y = 0;
    HRESULT hr = S_OK;
    {
        const GlyphMeter meter(s);
        hr = s->root->EndDraw();
    }
    // The glyph cache is given back, with its factory, at the end of a
    // drawing that drew text: at once when what drawing kept is over the
    // budget, and otherwise when the factory is kGlyphAge old. A page that
    // was drawn and is now only read holds no glyphs; one that scrolls draws
    // one frame cold every kGlyphAge.
    FgContext* ctx = s->ctx;
    if (ctx->glyph_budget != 0 && ctx->drew_text &&
        (ctx->glyph_estimate > ctx->glyph_budget ||
         GetTickCount64() - ctx->glyph_generation_ms >= kGlyphAge)) {
        (void)fg::new_d2d_generation(ctx);
    }
    return hr;
}

// Runs one drawing call given its touched bounds already in device pixels.
template <typename Draw>
FgStatus draw_item_device(FgSurface* s, const DevRect& touched, bool holdable, Draw&& draw) {
    begin(s);
    const DevRect clip = current_clip(s);
    if (intersect(touched, clip).empty()) {
        ++s->stats.culled_items;
        return FG_OK;
    }
    if (s->held) {
        if (const FgStatus status = materialize(s, s->held->owner)) return status;
    }
    size_t lowest = kNone, highest = kNone;
    pending_range(s, &lowest, &highest);
    if (lowest != kNone) {
        bool geom_clip = false;
        for (size_t i = lowest + 1; i < s->layers.size(); ++i) {
            if (is_geometry_clip(s->layers[i].kind)) geom_clip = true;
        }
        if (holdable && !geom_clip) {
            HeldItem item;
            item.draw = std::forward<Draw>(draw);
            item.owner = highest;
            item.clip = clip;
            item.transform = s->current_transform;
            s->held = std::move(item);
            return FG_OK;
        }
        if (const FgStatus status = materialize(s, highest)) return status;
    }
    s->brush->SetOpacity(s->alpha);
    return draw(s);
}

// Runs one drawing call: skipped when it cannot show, held when it may be
// alone in pending groups, otherwise drawn (opening pending groups first).
// `bounds` is what it can touch, in CSS pixels under the current transform.
template <typename Draw>
FgStatus draw_item(FgSurface* s, const D2D1_RECT_F& bounds, bool holdable, Draw&& draw) {
    DevRect touched = device_bounds(s, bounds, s->current_transform);
    touched = {touched.x0 - 1.0f, touched.y0 - 1.0f, touched.x1 + 1.0f, touched.y1 + 1.0f};
    return draw_item_device(s, touched, holdable, std::forward<Draw>(draw));
}

void fill(FgSurface* s, float left, float top, float right, float bottom, FgColor color) {
    if (!(right > left) || !(bottom > top) || color.a == 0) return;
    s->brush->SetColor(to_d2d(color));
    s->target->FillRectangle(D2D1::RectF(left, top, right, bottom), s->brush.Get());
}

// Restores the render target's anti-aliasing mode on scope exit.
struct AliasedScope {
    ID2D1RenderTarget* target;
    D2D1_ANTIALIAS_MODE saved;
    explicit AliasedScope(ID2D1RenderTarget* t) : target(t), saved(t->GetAntialiasMode()) {
        target->SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
    }
    ~AliasedScope() { target->SetAntialiasMode(saved); }
    AliasedScope(const AliasedScope&) = delete;
    AliasedScope& operator=(const AliasedScope&) = delete;
};

// Pops a temporary layer on scope exit.
struct LayerGuard {
    ID2D1RenderTarget* target = nullptr;
    explicit LayerGuard(ID2D1RenderTarget* t) : target(t) {}
    ~LayerGuard() {
        if (target) target->PopLayer();
    }
    LayerGuard(const LayerGuard&) = delete;
    LayerGuard& operator=(const LayerGuard&) = delete;
};

float side_width(float width) { return std::isfinite(width) && width > 0.0f ? width : 0.0f; }

// CSS Backgrounds 3 §5.5 proportional corner-radius clamping.
void clamp_radii(float w, float h, const float in[4], float out[4]) {
    for (int i = 0; i < 4; ++i) out[i] = std::max(0.0f, in[i]);
    if (!(w > 0.0f) || !(h > 0.0f)) {
        out[0] = out[1] = out[2] = out[3] = 0.0f;
        return;
    }
    float f = 1.0f;
    const float top = out[0] + out[1];
    const float right = out[1] + out[2];
    const float bottom = out[2] + out[3];
    const float left = out[3] + out[0];
    if (top > 0.0f) f = std::min(f, w / top);
    if (right > 0.0f) f = std::min(f, h / right);
    if (bottom > 0.0f) f = std::min(f, w / bottom);
    if (left > 0.0f) f = std::min(f, h / left);
    if (f < 1.0f) {
        for (int i = 0; i < 4; ++i) out[i] *= f;
    }
}

void clamp_elliptical_radii(float w, float h, float rx[4], float ry[4]) {
    for (int i = 0; i < 4; ++i) {
        rx[i] = std::max(0.0f, rx[i]);
        ry[i] = std::max(0.0f, ry[i]);
        if (rx[i] == 0.0f || ry[i] == 0.0f) {
            rx[i] = 0.0f;
            ry[i] = 0.0f;
        }
    }
    if (!(w > 0.0f) || !(h > 0.0f)) {
        for (int i = 0; i < 4; ++i) rx[i] = ry[i] = 0.0f;
        return;
    }
    float f = 1.0f;
    if (rx[0] + rx[1] > 0.0f) f = std::min(f, w / (rx[0] + rx[1]));
    if (rx[2] + rx[3] > 0.0f) f = std::min(f, w / (rx[2] + rx[3]));
    if (ry[1] + ry[2] > 0.0f) f = std::min(f, h / (ry[1] + ry[2]));
    if (ry[3] + ry[0] > 0.0f) f = std::min(f, h / (ry[3] + ry[0]));
    if (f < 1.0f) {
        for (int i = 0; i < 4; ++i) {
            rx[i] *= f;
            ry[i] *= f;
        }
    }
}

bool has_any_radius(const float r[4]) {
    return r[0] > 0.0f || r[1] > 0.0f || r[2] > 0.0f || r[3] > 0.0f;
}

bool is_uniform_radii(const float r[4]) {
    return r[0] == r[1] && r[1] == r[2] && r[2] == r[3];
}

void add_rounded_rect_figure(ID2D1GeometrySink* sink, float x0, float y0, float x1, float y1,
                             const float rx[4], const float ry[4]) {
    sink->BeginFigure(D2D1::Point2F(x0 + rx[0], y0), D2D1_FIGURE_BEGIN_FILLED);
    if (x1 - rx[1] > x0 + rx[0]) {
        sink->AddLine(D2D1::Point2F(x1 - rx[1], y0));
    }
    if (rx[1] > 0.0f && ry[1] > 0.0f) {
        sink->AddArc(D2D1::ArcSegment(D2D1::Point2F(x1, y0 + ry[1]),
                                      D2D1::SizeF(rx[1], ry[1]), 0.0f,
                                      D2D1_SWEEP_DIRECTION_CLOCKWISE, D2D1_ARC_SIZE_SMALL));
    }
    if (y1 - ry[2] > y0 + ry[1]) {
        sink->AddLine(D2D1::Point2F(x1, y1 - ry[2]));
    }
    if (rx[2] > 0.0f && ry[2] > 0.0f) {
        sink->AddArc(D2D1::ArcSegment(D2D1::Point2F(x1 - rx[2], y1),
                                      D2D1::SizeF(rx[2], ry[2]), 0.0f,
                                      D2D1_SWEEP_DIRECTION_CLOCKWISE, D2D1_ARC_SIZE_SMALL));
    }
    if (x0 + rx[3] < x1 - rx[2]) {
        sink->AddLine(D2D1::Point2F(x0 + rx[3], y1));
    }
    if (rx[3] > 0.0f && ry[3] > 0.0f) {
        sink->AddArc(D2D1::ArcSegment(D2D1::Point2F(x0, y1 - ry[3]),
                                      D2D1::SizeF(rx[3], ry[3]), 0.0f,
                                      D2D1_SWEEP_DIRECTION_CLOCKWISE, D2D1_ARC_SIZE_SMALL));
    }
    if (y0 + ry[0] < y1 - ry[3]) {
        sink->AddLine(D2D1::Point2F(x0, y0 + ry[0]));
    }
    if (rx[0] > 0.0f && ry[0] > 0.0f) {
        sink->AddArc(D2D1::ArcSegment(D2D1::Point2F(x0 + rx[0], y0),
                                      D2D1::SizeF(rx[0], ry[0]), 0.0f,
                                      D2D1_SWEEP_DIRECTION_CLOCKWISE, D2D1_ARC_SIZE_SMALL));
    }
    sink->EndFigure(D2D1_FIGURE_END_CLOSED);
}

HRESULT make_rounded_rect_path(ID2D1Factory* factory, const FgRect& rect, const float rx[4],
                               const float ry[4], ID2D1PathGeometry** out) {
    ComPtr<ID2D1PathGeometry> path;
    HRESULT hr = factory->CreatePathGeometry(&path);
    if (FAILED(hr)) return hr;
    ComPtr<ID2D1GeometrySink> sink;
    hr = path->Open(&sink);
    if (FAILED(hr)) return hr;
    add_rounded_rect_figure(sink.Get(), rect.x, rect.y, rect.x + rect.w, rect.y + rect.h, rx, ry);
    hr = sink->Close();
    if (FAILED(hr)) return hr;
    *out = path.Detach();
    return S_OK;
}

HRESULT make_rounded_geometry(ID2D1Factory* factory, const FgRect& rect, const float clamped[4],
                              ID2D1Geometry** out) {
    const D2D1_RECT_F d2d_rect = to_d2d(rect);
    if (!has_any_radius(clamped)) {
        ComPtr<ID2D1RectangleGeometry> geom;
        const HRESULT hr = factory->CreateRectangleGeometry(d2d_rect, &geom);
        if (FAILED(hr)) return hr;
        *out = geom.Detach();
        return S_OK;
    }
    if (is_uniform_radii(clamped)) {
        ComPtr<ID2D1RoundedRectangleGeometry> geom;
        const HRESULT hr = factory->CreateRoundedRectangleGeometry(
            D2D1::RoundedRect(d2d_rect, clamped[0], clamped[0]), &geom);
        if (FAILED(hr)) return hr;
        *out = geom.Detach();
        return S_OK;
    }
    ComPtr<ID2D1PathGeometry> path;
    const HRESULT hr = make_rounded_rect_path(factory, rect, clamped, clamped, &path);
    if (FAILED(hr)) return hr;
    *out = path.Detach();
    return S_OK;
}

FgStatus fill_shape(FgSurface* s, const FgRect& rect, const float clamped[4], ID2D1Brush* brush) {
    if (is_empty(rect)) return FG_OK;
    brush->SetOpacity(s->alpha);
    const D2D1_RECT_F d2d_rect = to_d2d(rect);
    if (!has_any_radius(clamped)) {
        s->target->FillRectangle(d2d_rect, brush);
        return FG_OK;
    }
    if (is_uniform_radii(clamped)) {
        s->target->FillRoundedRectangle(D2D1::RoundedRect(d2d_rect, clamped[0], clamped[0]),
                                        brush);
        return FG_OK;
    }
    ComPtr<ID2D1PathGeometry> path;
    FG_HR(make_rounded_rect_path(s->d2d.Get(), rect, clamped, clamped, &path), FG_ERR_D2D);
    s->target->FillGeometry(path.Get(), brush);
    return FG_OK;
}

// `widths` and `colors` are top, right, bottom, left.
FgStatus draw_border(FgSurface* s, const FgRect& rect, const float* widths,
                     const FgColor* colors) {
    if (is_empty(rect)) return FG_OK;
    float w[4] = {side_width(widths[0]), side_width(widths[1]), side_width(widths[2]),
                  side_width(widths[3])};
    // Opposite sides may not overlap.
    w[0] = std::min(w[0], rect.h);
    w[2] = std::min(w[2], rect.h - w[0]);
    w[3] = std::min(w[3], rect.w);
    w[1] = std::min(w[1], rect.w - w[3]);

    const FgColor* first = nullptr;
    bool uniform = true;
    for (int i = 0; i < 4; ++i) {
        if (w[i] <= 0.0f) continue;
        if (!first) {
            first = &colors[i];
        } else if (!same_color(*first, colors[i])) {
            uniform = false;
        }
    }
    if (!first) return FG_OK;

    const float x0 = rect.x, y0 = rect.y, x1 = rect.x + rect.w, y1 = rect.y + rect.h;
    begin(s);
    if (uniform) {
        // Four rectangles that do not overlap, so a translucent colour is not
        // applied twice at the corners.
        fill(s, x0, y0, x1, y0 + w[0], *first);
        fill(s, x0, y1 - w[2], x1, y1, *first);
        fill(s, x0, y0 + w[0], x0 + w[3], y1 - w[2], *first);
        fill(s, x1 - w[1], y0 + w[0], x1, y1 - w[2], *first);
        return FG_OK;
    }

    // One quadrilateral per side, meeting on the corner diagonals. Aliased, so
    // that every pixel on a diagonal belongs to exactly one side instead of
    // letting the background show through two half-covered edges.
    const D2D1_POINT_2F outer[4] = {{x0, y0}, {x1, y0}, {x1, y1}, {x0, y1}};
    const D2D1_POINT_2F inner[4] = {{x0 + w[3], y0 + w[0]},
                                    {x1 - w[1], y0 + w[0]},
                                    {x1 - w[1], y1 - w[2]},
                                    {x0 + w[3], y1 - w[2]}};
    const AliasedScope aliased(s->target.Get());
    for (int i = 0; i < 4; ++i) {
        if (w[i] <= 0.0f || colors[i].a == 0) continue;
        const int j = (i + 1) % 4;
        ComPtr<ID2D1PathGeometry> path;
        FG_HR(s->d2d->CreatePathGeometry(&path), FG_ERR_D2D);
        ComPtr<ID2D1GeometrySink> sink;
        FG_HR(path->Open(&sink), FG_ERR_D2D);
        sink->BeginFigure(outer[i], D2D1_FIGURE_BEGIN_FILLED);
        const D2D1_POINT_2F rest[3] = {outer[j], inner[j], inner[i]};
        sink->AddLines(rest, ARRAYSIZE(rest));
        sink->EndFigure(D2D1_FIGURE_END_CLOSED);
        FG_HR(sink->Close(), FG_ERR_D2D);
        s->brush->SetColor(to_d2d(colors[i]));
        s->target->FillGeometry(path.Get(), s->brush.Get());
    }
    return FG_OK;
}

FgStatus draw_rounded_border(FgSurface* s, const FgRect& rect, const float* radii_in,
                             const float* widths, const FgColor* colors) {
    if (is_empty(rect)) return FG_OK;
    float outer_r[4];
    clamp_radii(rect.w, rect.h, radii_in, outer_r);
    if (!has_any_radius(outer_r)) {
        return draw_border(s, rect, widths, colors);
    }

    float w[4] = {side_width(widths[0]), side_width(widths[1]), side_width(widths[2]),
                  side_width(widths[3])};
    w[0] = std::min(w[0], rect.h);
    w[2] = std::min(w[2], rect.h - w[0]);
    w[3] = std::min(w[3], rect.w);
    w[1] = std::min(w[1], rect.w - w[3]);

    const FgColor* first = nullptr;
    bool uniform = true;
    for (int i = 0; i < 4; ++i) {
        if (w[i] <= 0.0f) continue;
        if (!first) {
            first = &colors[i];
        } else if (!same_color(*first, colors[i])) {
            uniform = false;
        }
    }
    if (!first) return FG_OK;

    const float x0 = rect.x, y0 = rect.y, x1 = rect.x + rect.w, y1 = rect.y + rect.h;
    const float ix0 = x0 + w[3];
    const float iy0 = y0 + w[0];
    const float ix1 = x1 - w[1];
    const float iy1 = y1 - w[2];
    const float iw = ix1 - ix0;
    const float ih = iy1 - iy0;

    // Even-odd ring geometry: outer rounded rect minus inner rounded rect.
    ComPtr<ID2D1PathGeometry> ring;
    FG_HR(s->d2d->CreatePathGeometry(&ring), FG_ERR_D2D);
    ComPtr<ID2D1GeometrySink> sink;
    FG_HR(ring->Open(&sink), FG_ERR_D2D);
    sink->SetFillMode(D2D1_FILL_MODE_ALTERNATE);
    add_rounded_rect_figure(sink.Get(), x0, y0, x1, y1, outer_r, outer_r);
    if (iw > 0.0f && ih > 0.0f) {
        float irx[4] = {std::max(0.0f, outer_r[0] - w[3]), std::max(0.0f, outer_r[1] - w[1]),
                        std::max(0.0f, outer_r[2] - w[1]), std::max(0.0f, outer_r[3] - w[3])};
        float iry[4] = {std::max(0.0f, outer_r[0] - w[0]), std::max(0.0f, outer_r[1] - w[0]),
                        std::max(0.0f, outer_r[2] - w[2]), std::max(0.0f, outer_r[3] - w[2])};
        clamp_elliptical_radii(iw, ih, irx, iry);
        add_rounded_rect_figure(sink.Get(), ix0, iy0, ix1, iy1, irx, iry);
    }
    FG_HR(sink->Close(), FG_ERR_D2D);

    begin(s);
    if (uniform) {
        if (first->a == 0) return FG_OK;
        s->brush->SetColor(to_d2d(*first));
        s->target->FillGeometry(ring.Get(), s->brush.Get());
        return FG_OK;
    }

    // Multi-colour rounded border: mask with the ring geometry, then fill four
    // aliased side wedges meeting at the corner split lines.
    ComPtr<ID2D1Layer> layer;
    FG_HR(s->target->CreateLayer(nullptr, &layer), FG_ERR_D2D);
    const D2D1_LAYER_PARAMETERS params =
        D2D1::LayerParameters(to_d2d(rect), ring.Get(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                              D2D1::IdentityMatrix(), 1.0f, nullptr, D2D1_LAYER_OPTIONS_NONE);
    s->target->PushLayer(&params, layer.Get());
    const LayerGuard guard(s->target.Get());

    // Inner split points (TL, TR, BR, BL) so each side wedge covers its corner
    // arc without overlapping adjacent sides.
    float left_top = w[3] > 0.0f ? std::max(w[3], outer_r[0]) : 0.0f;
    float right_top = w[1] > 0.0f ? std::max(w[1], outer_r[1]) : 0.0f;
    if (left_top + right_top > rect.w && left_top + right_top > 0.0f) {
        const float k = rect.w / (left_top + right_top);
        left_top *= k;
        right_top *= k;
    }
    float left_bot = w[3] > 0.0f ? std::max(w[3], outer_r[3]) : 0.0f;
    float right_bot = w[1] > 0.0f ? std::max(w[1], outer_r[2]) : 0.0f;
    if (left_bot + right_bot > rect.w && left_bot + right_bot > 0.0f) {
        const float k = rect.w / (left_bot + right_bot);
        left_bot *= k;
        right_bot *= k;
    }
    float top_left = w[0] > 0.0f ? std::max(w[0], outer_r[0]) : 0.0f;
    float bot_left = w[2] > 0.0f ? std::max(w[2], outer_r[3]) : 0.0f;
    if (top_left + bot_left > rect.h && top_left + bot_left > 0.0f) {
        const float k = rect.h / (top_left + bot_left);
        top_left *= k;
        bot_left *= k;
    }
    float top_right = w[0] > 0.0f ? std::max(w[0], outer_r[1]) : 0.0f;
    float bot_right = w[2] > 0.0f ? std::max(w[2], outer_r[2]) : 0.0f;
    if (top_right + bot_right > rect.h && top_right + bot_right > 0.0f) {
        const float k = rect.h / (top_right + bot_right);
        top_right *= k;
        bot_right *= k;
    }

    const D2D1_POINT_2F outer[4] = {{x0, y0}, {x1, y0}, {x1, y1}, {x0, y1}};
    const D2D1_POINT_2F split[4] = {{x0 + left_top, y0 + top_left},
                                    {x1 - right_top, y0 + top_right},
                                    {x1 - right_bot, y1 - bot_right},
                                    {x0 + left_bot, y1 - bot_left}};
    const AliasedScope aliased(s->target.Get());
    for (int i = 0; i < 4; ++i) {
        if (w[i] <= 0.0f || colors[i].a == 0) continue;
        const int j = (i + 1) % 4;
        ComPtr<ID2D1PathGeometry> path;
        FG_HR(s->d2d->CreatePathGeometry(&path), FG_ERR_D2D);
        ComPtr<ID2D1GeometrySink> psink;
        FG_HR(path->Open(&psink), FG_ERR_D2D);
        psink->BeginFigure(outer[i], D2D1_FIGURE_BEGIN_FILLED);
        const D2D1_POINT_2F rest[3] = {outer[j], split[j], split[i]};
        psink->AddLines(rest, ARRAYSIZE(rest));
        psink->EndFigure(D2D1_FIGURE_END_CLOSED);
        FG_HR(psink->Close(), FG_ERR_D2D);
        s->brush->SetColor(to_d2d(colors[i]));
        s->target->FillGeometry(path.Get(), s->brush.Get());
    }
    return FG_OK;
}

D2D1_COLOR_F lerp_color(const D2D1_COLOR_F& a, const D2D1_COLOR_F& b, float t) {
    t = std::clamp(t, 0.0f, 1.0f);
    return D2D1::ColorF(a.r + (b.r - a.r) * t, a.g + (b.g - a.g) * t, a.b + (b.b - a.b) * t,
                        a.a + (b.a - a.a) * t);
}

D2D1_COLOR_F sample_stops(const std::vector<D2D1_GRADIENT_STOP>& stops, float t) {
    if (stops.empty()) return D2D1::ColorF(0, 0, 0, 0);
    if (t <= stops.front().position) return stops.front().color;
    if (t >= stops.back().position) return stops.back().color;
    for (size_t i = 1; i < stops.size(); ++i) {
        if (t <= stops[i].position) {
            const float span = stops[i].position - stops[i - 1].position;
            if (span <= 1e-7f) return stops[i].color;
            return lerp_color(stops[i - 1].color, stops[i].color,
                              (t - stops[i - 1].position) / span);
        }
    }
    return stops.back().color;
}

// Normalises raw gradient stops so offsets are monotonically non-decreasing.
bool prepare_stops(const FgGradientStop* raw, size_t count,
                   std::vector<D2D1_GRADIENT_STOP>* out) {
    out->clear();
    out->reserve(count);
    for (size_t i = 0; i < count; ++i) {
        if (!std::isfinite(raw[i].offset)) return false;
        float pos = raw[i].offset;
        if (!out->empty() && pos < out->back().position) {
            pos = out->back().position;
        }
        out->push_back(D2D1::GradientStop(pos, to_d2d(raw[i].color)));
    }
    return true;
}

// Remaps `stops` from `[0, 1]` shifted by `phase` in `[0, 1)` for repeating
// radial gradients whose first stop is non-zero.
void rotate_repeating_stops(const std::vector<D2D1_GRADIENT_STOP>& unit, float phase,
                            std::vector<D2D1_GRADIENT_STOP>* out) {
    out->clear();
    // For output position u in [0, 1], source position is (u - phase) mod 1.
    // Specifically, u in [0, phase] maps to src in [1 - phase, 1], and
    // u in [phase, 1] maps to src in [0, 1 - phase].
    const float split = 1.0f - phase;
    const D2D1_COLOR_F edge = sample_stops(unit, split);
    out->push_back(D2D1::GradientStop(0.0f, edge));
    for (const auto& s : unit) {
        if (s.position > split) {
            out->push_back(D2D1::GradientStop(s.position - split, s.color));
        }
    }
    for (const auto& s : unit) {
        if (s.position < split) {
            out->push_back(D2D1::GradientStop(s.position + phase, s.color));
        }
    }
    out->push_back(D2D1::GradientStop(1.0f, edge));
}

// Separable 1D box blur pass with sliding window (O(w * h) regardless of radius).
void box_blur_h(const float* src, float* dst, uint32_t w, uint32_t h, int radius, float edge) {
    const double inv = 1.0 / static_cast<double>(2 * radius + 1);
    for (uint32_t y = 0; y < h; ++y) {
        const float* row = src + size_t{y} * w;
        float* out = dst + size_t{y} * w;
        double sum = 0.0;
        for (int k = -radius; k <= radius; ++k) {
            sum += (k >= 0 && k < static_cast<int>(w)) ? row[k] : edge;
        }
        out[0] = static_cast<float>(sum * inv);
        for (uint32_t x = 1; x < w; ++x) {
            const int leave = static_cast<int>(x) - radius - 1;
            const int enter = static_cast<int>(x) + radius;
            const double v_leave = (leave >= 0 && leave < static_cast<int>(w)) ? row[leave] : edge;
            const double v_enter = (enter >= 0 && enter < static_cast<int>(w)) ? row[enter] : edge;
            sum += v_enter - v_leave;
            out[x] = static_cast<float>(sum * inv);
        }
    }
}

void box_blur_v(const float* src, float* dst, uint32_t w, uint32_t h, int radius, float edge) {
    const double inv = 1.0 / static_cast<double>(2 * radius + 1);
    for (uint32_t x = 0; x < w; ++x) {
        double sum = 0.0;
        for (int k = -radius; k <= radius; ++k) {
            sum += (k >= 0 && k < static_cast<int>(h)) ? src[size_t{static_cast<uint32_t>(k)} * w + x]
                                                       : edge;
        }
        dst[x] = static_cast<float>(sum * inv);
        for (uint32_t y = 1; y < h; ++y) {
            const int leave = static_cast<int>(y) - radius - 1;
            const int enter = static_cast<int>(y) + radius;
            const double v_leave =
                (leave >= 0 && leave < static_cast<int>(h))
                    ? src[size_t{static_cast<uint32_t>(leave)} * w + x]
                    : edge;
            const double v_enter =
                (enter >= 0 && enter < static_cast<int>(h))
                    ? src[size_t{static_cast<uint32_t>(enter)} * w + x]
                    : edge;
            sum += v_enter - v_leave;
            dst[size_t{y} * w + x] = static_cast<float>(sum * inv);
        }
    }
}

// Approximates a Gaussian blur of standard deviation `sigma` (in pixels) on an
// alpha buffer of size `w * h`.
void blur_alpha(std::vector<float>& buf, uint32_t w, uint32_t h, float sigma, float edge) {
    if (w == 0 || h == 0 || !(sigma > 0.0f)) return;
    std::vector<float> tmp(size_t{w} * h);
    if (sigma < 0.85f) {
        // Small sigma: exact 3-tap separable Gaussian kernel so 1px..2px blurs
        // still feather smoothly.
        const float side = std::exp(-0.5f / (sigma * sigma));
        const float norm = 1.0f / (1.0f + 2.0f * side);
        const float w0 = norm;
        const float w1 = side * norm;
        for (uint32_t y = 0; y < h; ++y) {
            const float* row = buf.data() + size_t{y} * w;
            float* out = tmp.data() + size_t{y} * w;
            for (uint32_t x = 0; x < w; ++x) {
                const float l = x > 0 ? row[x - 1] : edge;
                const float r = x + 1 < w ? row[x + 1] : edge;
                out[x] = w1 * l + w0 * row[x] + w1 * r;
            }
        }
        for (uint32_t y = 0; y < h; ++y) {
            const float* up = y > 0 ? tmp.data() + size_t{y - 1} * w : nullptr;
            const float* mid = tmp.data() + size_t{y} * w;
            const float* dn = y + 1 < h ? tmp.data() + size_t{y + 1} * w : nullptr;
            float* out = buf.data() + size_t{y} * w;
            for (uint32_t x = 0; x < w; ++x) {
                const float u = up ? up[x] : edge;
                const float d = dn ? dn[x] : edge;
                out[x] = w1 * u + w0 * mid[x] + w1 * d;
            }
        }
        return;
    }

    // 3-pass box blur matching Gaussian variance sigma^2 (Kovesi / SVG formula).
    const float w_ideal = std::sqrt(4.0f * sigma * sigma + 1.0f);
    int wl = static_cast<int>(std::floor(w_ideal));
    if (wl % 2 == 0) --wl;
    if (wl < 1) wl = 1;
    const int wu = wl + 2;
    const float m_ideal =
        (12.0f * sigma * sigma - 3.0f * wl * wl - 12.0f * wl - 9.0f) / (-4.0f * wl - 4.0f);
    const int m = std::clamp(static_cast<int>(std::lround(m_ideal)), 0, 3);
    for (int pass = 0; pass < 3; ++pass) {
        const int radius = ((pass < m ? wl : wu) - 1) / 2;
        if (radius <= 0) continue;
        box_blur_h(buf.data(), tmp.data(), w, h, radius, edge);
        box_blur_v(tmp.data(), buf.data(), w, h, radius, edge);
    }
}

// Adjusts corner radii for box-shadow spread per CSS Backgrounds 3 §7.1.1.
float adjust_shadow_radius(float r, float delta) {
    if (!(r > 0.0f)) return 0.0f;
    if (delta >= 0.0f) return r + delta;
    if (r >= -delta) return r + delta;
    const float ratio = r / (-delta);
    const float k = 1.0f - ratio;
    return std::max(0.0f, r + delta * (1.0f - k * k * k));
}

FgStatus draw_box_shadow(FgSurface* s, const FgRect& rect, const float* radii_in, float offset_x,
                         float offset_y, float blur, float spread, FgColor color, bool inset) {
    if (color.a == 0) return FG_OK;
    if (is_empty(rect) && inset) return FG_OK;

    float box_r[4];
    clamp_radii(rect.w, rect.h, radii_in, box_r);

    // Shadow box (outer: expanded by spread; inset: inner hole contracted by spread).
    const float sign = inset ? -1.0f : 1.0f;
    const FgRect srect{rect.x + offset_x - sign * spread, rect.y + offset_y - sign * spread,
                       rect.w + 2.0f * sign * spread, rect.h + 2.0f * sign * spread};
    float shadow_r[4];
    for (int i = 0; i < 4; ++i) {
        shadow_r[i] = adjust_shadow_radius(box_r[i], sign * spread);
    }
    clamp_radii(srect.w, srect.h, shadow_r, shadow_r);

    if (!inset && is_empty(srect)) return FG_OK;

    begin(s);

    // Mask geometry:
    //   - outer shadow: exclude the element's border box (even-odd cutout)
    //   - inset shadow: clip strictly inside the element's box
    const float sigma_css = std::min(blur * 0.5f, kMaxShadowSigmaCss);
    const float pad_css = blur > 0.0f ? (std::ceil(sigma_css * 3.0f) + 2.0f) : 0.0f;

    const FgRect extent =
        inset ? rect
              : FgRect{srect.x - pad_css, srect.y - pad_css, srect.w + 2.0f * pad_css,
                       srect.h + 2.0f * pad_css};
    if (is_empty(extent)) return FG_OK;

    ComPtr<ID2D1Geometry> mask_geom;
    if (inset) {
        FG_HR(make_rounded_geometry(s->d2d.Get(), rect, box_r, &mask_geom), FG_ERR_D2D);
    } else if (!is_empty(rect)) {
        ComPtr<ID2D1PathGeometry> cutout;
        FG_HR(s->d2d->CreatePathGeometry(&cutout), FG_ERR_D2D);
        ComPtr<ID2D1GeometrySink> sink;
        FG_HR(cutout->Open(&sink), FG_ERR_D2D);
        sink->SetFillMode(D2D1_FILL_MODE_ALTERNATE);
        const float z[4] = {0, 0, 0, 0};
        add_rounded_rect_figure(sink.Get(), extent.x - 2.0f, extent.y - 2.0f,
                                extent.x + extent.w + 2.0f, extent.y + extent.h + 2.0f, z, z);
        add_rounded_rect_figure(sink.Get(), rect.x, rect.y, rect.x + rect.w, rect.y + rect.h,
                                box_r, box_r);
        FG_HR(sink->Close(), FG_ERR_D2D);
        mask_geom = cutout;
    }

    ComPtr<ID2D1Layer> mask_layer;
    std::unique_ptr<LayerGuard> mask_guard;
    if (mask_geom) {
        FG_HR(s->target->CreateLayer(nullptr, &mask_layer), FG_ERR_D2D);
        const D2D1_LAYER_PARAMETERS params = D2D1::LayerParameters(
            to_d2d(extent), mask_geom.Get(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            D2D1::IdentityMatrix(), 1.0f, nullptr, D2D1_LAYER_OPTIONS_NONE);
        s->target->PushLayer(&params, mask_layer.Get());
        mask_guard = std::make_unique<LayerGuard>(s->target.Get());
    }

    // Fast path: sharp shadow (blur == 0).
    if (blur <= 0.0f) {
        s->brush->SetColor(to_d2d(color));
        if (!inset) {
            return fill_shape(s, srect, shadow_r, s->brush.Get());
        }
        if (is_empty(srect)) {
            // Inset hole vanished: entire box receives the shadow colour.
            return fill_shape(s, rect, box_r, s->brush.Get());
        }
        ComPtr<ID2D1PathGeometry> frame;
        FG_HR(s->d2d->CreatePathGeometry(&frame), FG_ERR_D2D);
        ComPtr<ID2D1GeometrySink> sink;
        FG_HR(frame->Open(&sink), FG_ERR_D2D);
        sink->SetFillMode(D2D1_FILL_MODE_ALTERNATE);
        const float z[4] = {0, 0, 0, 0};
        add_rounded_rect_figure(sink.Get(), rect.x - 2.0f, rect.y - 2.0f,
                                rect.x + rect.w + 2.0f, rect.y + rect.h + 2.0f, z, z);
        add_rounded_rect_figure(sink.Get(), srect.x, srect.y, srect.x + srect.w, srect.y + srect.h,
                                shadow_r, shadow_r);
        FG_HR(sink->Close(), FG_ERR_D2D);
        s->target->FillGeometry(frame.Get(), s->brush.Get());
        return FG_OK;
    }

    // Blurred shadow: rasterise shadow alpha into a bounded off-screen WIC
    // bitmap, run a 3-pass separable box blur, premultiply with `color`, and
    // composite onto the surface through `mask_layer`.
    float off_x0 = inset ? (rect.x - pad_css) : extent.x;
    float off_y0 = inset ? (rect.y - pad_css) : extent.y;
    float off_x1 = inset ? (rect.x + rect.w + pad_css) : (extent.x + extent.w);
    float off_y1 = inset ? (rect.y + rect.h + pad_css) : (extent.y + extent.h);

    // When the active transform is a pure translation/identity, clip the
    // off-screen buffer to the visible surface plus blur margin so very large
    // containers stay small in memory.
    const D2D1_MATRIX_3X2_F& tx = s->current_transform;
    if (tx._11 == 1.0f && tx._12 == 0.0f && tx._21 == 0.0f && tx._22 == 1.0f) {
        const float vx0 = -tx._31 - pad_css;
        const float vy0 = -tx._32 - pad_css;
        const float vx1 = static_cast<float>(s->width) / s->scale - tx._31 + pad_css;
        const float vy1 = static_cast<float>(s->height) / s->scale - tx._32 + pad_css;
        off_x0 = std::max(off_x0, vx0);
        off_y0 = std::max(off_y0, vy0);
        off_x1 = std::min(off_x1, vx1);
        off_y1 = std::min(off_y1, vy1);
    }
    const float off_w = off_x1 - off_x0;
    const float off_h = off_y1 - off_y0;
    if (!(off_w > 0.0f) || !(off_h > 0.0f)) return FG_OK;

    float local_scale = s->scale;
    const float max_side = std::max(off_w, off_h);
    if (max_side * local_scale > static_cast<float>(kMaxShadowBitmapSide)) {
        local_scale = static_cast<float>(kMaxShadowBitmapSide) / max_side;
    }
    const uint32_t bmp_w =
        std::clamp(static_cast<uint32_t>(std::ceil(off_w * local_scale)), 1u, kMaxShadowBitmapSide);
    const uint32_t bmp_h =
        std::clamp(static_cast<uint32_t>(std::ceil(off_h * local_scale)), 1u, kMaxShadowBitmapSide);
    const float scale_x = static_cast<float>(bmp_w) / off_w;
    const float scale_y = static_cast<float>(bmp_h) / off_h;

    ComPtr<IWICBitmap> off_wic;
    FG_HR(s->ctx->wic->CreateBitmap(bmp_w, bmp_h, GUID_WICPixelFormat32bppPBGRA,
                                    WICBitmapCacheOnLoad, &off_wic),
          FG_ERR_WIC);
    const D2D1_RENDER_TARGET_PROPERTIES rt_props = D2D1::RenderTargetProperties(
        D2D1_RENDER_TARGET_TYPE_SOFTWARE,
        D2D1::PixelFormat(DXGI_FORMAT_B8G8R8A8_UNORM, D2D1_ALPHA_MODE_PREMULTIPLIED), 96.0f, 96.0f);
    ComPtr<ID2D1RenderTarget> off_rt;
    FG_HR(s->d2d->CreateWicBitmapRenderTarget(off_wic.Get(), rt_props, &off_rt), FG_ERR_D2D);
    ComPtr<ID2D1SolidColorBrush> off_brush;
    FG_HR(off_rt->CreateSolidColorBrush(D2D1::ColorF(1, 1, 1, 1), &off_brush), FG_ERR_D2D);

    off_rt->BeginDraw();
    off_rt->Clear(D2D1::ColorF(0, 0, 0, 0));
    // Map CSS coordinates into off-screen device pixels.
    off_rt->SetTransform(D2D1::Matrix3x2F::Translation(-off_x0, -off_y0) *
                         D2D1::Matrix3x2F::Scale(scale_x, scale_y));
    if (!inset) {
        if (!has_any_radius(shadow_r)) {
            off_rt->FillRectangle(to_d2d(srect), off_brush.Get());
        } else if (is_uniform_radii(shadow_r)) {
            off_rt->FillRoundedRectangle(D2D1::RoundedRect(to_d2d(srect), shadow_r[0], shadow_r[0]),
                                         off_brush.Get());
        } else {
            ComPtr<ID2D1PathGeometry> path;
            if (SUCCEEDED(make_rounded_rect_path(s->d2d.Get(), srect, shadow_r, shadow_r,
                                                 &path))) {
                off_rt->FillGeometry(path.Get(), off_brush.Get());
            }
        }
    } else if (is_empty(srect)) {
        off_rt->Clear(D2D1::ColorF(1, 1, 1, 1));
    } else {
        ComPtr<ID2D1PathGeometry> frame;
        if (SUCCEEDED(s->d2d->CreatePathGeometry(&frame))) {
            ComPtr<ID2D1GeometrySink> sink;
            if (SUCCEEDED(frame->Open(&sink))) {
                sink->SetFillMode(D2D1_FILL_MODE_ALTERNATE);
                const float z[4] = {0, 0, 0, 0};
                add_rounded_rect_figure(sink.Get(), off_x0 - 2.0f, off_y0 - 2.0f, off_x1 + 2.0f,
                                        off_y1 + 2.0f, z, z);
                add_rounded_rect_figure(sink.Get(), srect.x, srect.y, srect.x + srect.w,
                                        srect.y + srect.h, shadow_r, shadow_r);
                if (SUCCEEDED(sink->Close())) {
                    off_rt->FillGeometry(frame.Get(), off_brush.Get());
                }
            }
        }
    }
    FG_HR(off_rt->EndDraw(), FG_ERR_D2D);
    off_brush.Reset();
    off_rt.Reset();

    // Extract alpha, blur, and tint back into premultiplied BGRA.
    {
        ComPtr<IWICBitmapLock> lock;
        const WICRect whole{0, 0, static_cast<INT>(bmp_w), static_cast<INT>(bmp_h)};
        FG_HR(off_wic->Lock(&whole, WICBitmapLockRead | WICBitmapLockWrite, &lock), FG_ERR_WIC);
        UINT stride = 0, size = 0;
        BYTE* data = nullptr;
        FG_HR(lock->GetStride(&stride), FG_ERR_WIC);
        FG_HR(lock->GetDataPointer(&size, &data), FG_ERR_WIC);
        if (!data || stride < bmp_w * 4) return fg::fail(FG_ERR_WIC, E_UNEXPECTED);

        std::vector<float> alpha(size_t{bmp_w} * bmp_h);
        for (uint32_t y = 0; y < bmp_h; ++y) {
            const BYTE* row = data + size_t{y} * stride;
            float* dst = alpha.data() + size_t{y} * bmp_w;
            for (uint32_t x = 0; x < bmp_w; ++x) {
                dst[x] = static_cast<float>(row[x * 4 + 3]);
            }
        }

        const float sigma_px = sigma_css * 0.5f * (scale_x + scale_y);
        blur_alpha(alpha, bmp_w, bmp_h, sigma_px, inset ? 255.0f : 0.0f);

        for (uint32_t y = 0; y < bmp_h; ++y) {
            BYTE* row = data + size_t{y} * stride;
            const float* src = alpha.data() + size_t{y} * bmp_w;
            for (uint32_t x = 0; x < bmp_w; ++x) {
                const uint32_t a_blur =
                    static_cast<uint32_t>(std::clamp(std::lround(src[x]), 0L, 255L));
                const uint32_t out_a = (a_blur * color.a + 127u) / 255u;
                row[x * 4 + 0] = fg::premultiply(color.b, out_a);
                row[x * 4 + 1] = fg::premultiply(color.g, out_a);
                row[x * 4 + 2] = fg::premultiply(color.r, out_a);
                row[x * 4 + 3] = static_cast<BYTE>(out_a);
            }
        }
    }

    const D2D1_BITMAP_PROPERTIES bmp_props = D2D1::BitmapProperties(
        D2D1::PixelFormat(DXGI_FORMAT_B8G8R8A8_UNORM, D2D1_ALPHA_MODE_PREMULTIPLIED));
    ComPtr<ID2D1Bitmap> d2d_bmp;
    FG_HR(s->target->CreateBitmapFromWicBitmap(off_wic.Get(), &bmp_props, &d2d_bmp), FG_ERR_D2D);
    s->target->DrawBitmap(d2d_bmp.Get(), D2D1::RectF(off_x0, off_y0, off_x1, off_y1), s->alpha,
                          D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, nullptr);
    return FG_OK;
}

// A read lock on the whole bitmap of a surface whose drawing has ended.
struct Pixels {
    ComPtr<IWICBitmapLock> lock;
    BYTE* data = nullptr;
    UINT stride = 0;
};

FgStatus lock_pixels(FgSurface* s, Pixels* out) {
    FG_HR(end(s), FG_ERR_D2D);
    const WICRect whole{0, 0, static_cast<INT>(s->width), static_cast<INT>(s->height)};
    FG_HR(s->bitmap->Lock(&whole, WICBitmapLockRead, &out->lock), FG_ERR_WIC);
    UINT size = 0;
    FG_HR(out->lock->GetStride(&out->stride), FG_ERR_WIC);
    FG_HR(out->lock->GetDataPointer(&size, &out->data), FG_ERR_WIC);
    if (!out->data || out->stride < s->width * 4) return fg::fail(FG_ERR_WIC, E_UNEXPECTED);
    return FG_OK;
}

FgStatus blit(FgSurface* s, HDC dc, int32_t x, int32_t y) {
    Pixels pixels;
    if (const FgStatus status = lock_pixels(s, &pixels)) return status;
    // The bitmap is what GDI calls a top-down 32-bit DIB, so it goes to the
    // device as it is.
    BITMAPINFO info{};
    info.bmiHeader.biSize = sizeof(info.bmiHeader);
    info.bmiHeader.biWidth = static_cast<LONG>(pixels.stride / 4);
    info.bmiHeader.biHeight = -static_cast<LONG>(s->height);
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = BI_RGB;
    const int lines = SetDIBitsToDevice(dc, x, y, s->width, s->height, 0, 0, 0, s->height,
                                        pixels.data, &info, DIB_RGB_COLORS);
    if (lines <= 0) return fg::fail(FG_ERR_GDI, HRESULT_FROM_WIN32(GetLastError()));
    return FG_OK;
}

// Characters that may come from a colour font, whose layers overlap each
// other: such a run is not drawn with a group's opacity on its brush, since
// that would blend the overlapping layers separately.
bool may_have_color_glyphs(const wchar_t* text, uint32_t size) {
    for (uint32_t i = 0; i < size; ++i) {
        const uint32_t c = text[i];
        if ((c >= 0xD800 && c <= 0xDFFF) || c == 0x203C || c == 0x2049 || c == 0x20E3 ||
            c == 0x2122 || c == 0x2139 || (c >= 0x2190 && c <= 0x21FF) ||
            (c >= 0x2300 && c <= 0x23FF) || c == 0x24C2 || (c >= 0x25A0 && c <= 0x27BF) ||
            (c >= 0x2900 && c <= 0x297F) || (c >= 0x2B00 && c <= 0x2BFF) || c == 0x3030 ||
            c == 0x303D || c == 0x3297 || c == 0x3299 || c == 0xFE0F) {
            return true;
        }
    }
    return false;
}

D2D1_RECT_F grown(const FgRect& r, float by) {
    return D2D1::RectF(r.x - by, r.y - by, r.x + std::max(r.w, 0.0f) + by,
                       r.y + std::max(r.h, 0.0f) + by);
}

}  // namespace

namespace fg {

HRESULT surface_regenerate(FgSurface* s) {
    if (s->drawing || !s->layers.empty() || s->held) return S_FALSE;
    FgContext* ctx = s->ctx;
    // Raising the DPI is how Direct2D is told the scale: coordinates stay
    // in CSS pixels and it multiplies them on the way to the bitmap.
    const D2D1_RENDER_TARGET_PROPERTIES properties = D2D1::RenderTargetProperties(
        D2D1_RENDER_TARGET_TYPE_SOFTWARE,
        D2D1::PixelFormat(DXGI_FORMAT_B8G8R8A8_UNORM, D2D1_ALPHA_MODE_PREMULTIPLIED),
        96.0f * s->scale, 96.0f * s->scale);
    ComPtr<ID2D1RenderTarget> root;
    HRESULT hr = ctx->d2d->CreateWicBitmapRenderTarget(s->bitmap.Get(), properties, &root);
    if (FAILED(hr)) return hr;
    ComPtr<ID2D1SolidColorBrush> brush;
    hr = root->CreateSolidColorBrush(D2D1::ColorF(0, 0, 0, 1), &brush);
    if (FAILED(hr)) return hr;
    // Greyscale is right on a surface that may be transparent; ClearType
    // needs to know the colour underneath.
    root->SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
    // Only now, when nothing can fail: the old target (and with it, at
    // last, the old factory) goes.
    s->root = std::move(root);
    s->root_brush = std::move(brush);
    s->target = s->root;
    s->brush = s->root_brush;
    s->d2d = ctx->d2d;
    s->generation = ctx->d2d_generation;
    return S_OK;
}

HRESULT new_d2d_generation(FgContext* ctx) {
    ComPtr<ID2D1Factory> fresh;
    D2D1_FACTORY_OPTIONS options{};
    options.debugLevel = D2D1_DEBUG_LEVEL_NONE;
    const HRESULT hr = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED,
                                         __uuidof(ID2D1Factory), &options,
                                         reinterpret_cast<void**>(fresh.GetAddressOf()));
    if (FAILED(hr)) return hr;
    ctx->d2d = std::move(fresh);
    ctx->glyph_generation_ms = GetTickCount64();
    ++ctx->d2d_generation;
    ++ctx->glyph_generations;
    ctx->glyph_estimate = 0;
    ctx->drew_text = false;
    // Surfaces that are drawing (or inside a group) move at their next begin.
    for (FgSurface* surface : ctx->surfaces) (void)surface_regenerate(surface);
    return S_OK;
}

}  // namespace fg

extern "C" FgStatus fg_surface_create(FgContext* ctx, uint32_t width, uint32_t height,
                                      float scale, FgSurface** out) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(out);
        *out = nullptr;
        FG_REQUIRE(ctx);
        FG_ON_THREAD(ctx);
        FG_REQUIRE(width > 0 && height > 0);
        FG_REQUIRE(std::isfinite(scale) && scale > 0.0f && scale <= kMaxScale);
        if (width > FG_MAX_SURFACE_SIDE || height > FG_MAX_SURFACE_SIDE) {
            return fg::fail(FG_ERR_TOO_LARGE, E_INVALIDARG);
        }

        auto s = std::make_unique<FgSurface>();
        s->ctx = ctx;
        s->width = width;
        s->height = height;
        s->scale = scale;
        s->stats.layer_budget = std::max(kMinLayerBudget, uint64_t{width} * height * 4u * 2u);
        FG_HR(ctx->wic->CreateBitmap(width, height, GUID_WICPixelFormat32bppPBGRA,
                                     WICBitmapCacheOnLoad, &s->bitmap),
              FG_ERR_WIC);

        FG_HR(fg::surface_regenerate(s.get()), FG_ERR_D2D);

        begin(s.get());
        s->target->Clear(D2D1::ColorF(0, 0, 0, 0));
        FG_HR(end(s.get()), FG_ERR_D2D);

        ctx->surfaces.push_back(s.get());
        ++ctx->live;
        *out = s.release();
        return FG_OK;
    });
}

extern "C" void fg_surface_destroy(FgSurface* surface) {
    if (!surface) return;
    auto& surfaces = surface->ctx->surfaces;
    surfaces.erase(std::remove(surfaces.begin(), surfaces.end(), surface), surfaces.end());
    // Direct2D complains about a target released inside a bracket; whether
    // the last drawing calls worked no longer matters.
    try {
        (void)end(surface);
    } catch (...) {
    }
    --surface->ctx->live;
    delete surface;
}

extern "C" FgStatus fg_surface_clear(FgSurface* surface, FgColor color) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface);
        FG_ON_THREAD(surface->ctx);
        const D2D1_RECT_F everything = D2D1::RectF(-1.0e30f, -1.0e30f, 1.0e30f, 1.0e30f);
        return draw_item(surface, everything, false, [color](FgSurface* s) -> FgStatus {
            s->target->Clear(to_d2d(color));
            return FG_OK;
        });
    });
}

extern "C" FgStatus fg_surface_fill_rect(FgSurface* surface, FgRect rect, FgColor color) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && is_finite(rect));
        FG_ON_THREAD(surface->ctx);
        if (is_empty(rect) || color.a == 0) return FG_OK;
        return draw_item(surface, to_d2d(rect), true, [rect, color](FgSurface* s) -> FgStatus {
            fill(s, rect.x, rect.y, rect.x + rect.w, rect.y + rect.h, color);
            return FG_OK;
        });
    });
}

extern "C" FgStatus fg_surface_fill_rounded_rect(FgSurface* surface, FgRect rect,
                                                 const float* radii, FgColor color) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && is_finite(rect) && finite_radii(radii));
        FG_ON_THREAD(surface->ctx);
        if (is_empty(rect) || color.a == 0) return FG_OK;
        std::array<float, 4> clamped{};
        clamp_radii(rect.w, rect.h, radii, clamped.data());
        return draw_item(surface, to_d2d(rect), true,
                         [rect, clamped, color](FgSurface* s) -> FgStatus {
                             s->brush->SetColor(to_d2d(color));
                             return fill_shape(s, rect, clamped.data(), s->brush.Get());
                         });
    });
}

// Borders draw inside their rectangle, and their parts never overlap.
static FgStatus border_item(FgSurface* surface, FgRect rect, const float* radii, const float* widths,
                     const FgColor* colors) {
    if (is_empty(rect)) return FG_OK;
    std::array<float, 4> r{};
    if (radii) std::copy(radii, radii + 4, r.begin());
    const std::array<float, 4> w{widths[0], widths[1], widths[2], widths[3]};
    const std::array<FgColor, 4> c{colors[0], colors[1], colors[2], colors[3]};
    const bool rounded = radii != nullptr;
    return draw_item(surface, to_d2d(rect), true, [rect, r, w, c, rounded](FgSurface* s) {
        return rounded ? draw_rounded_border(s, rect, r.data(), w.data(), c.data())
                       : draw_border(s, rect, w.data(), c.data());
    });
}

extern "C" FgStatus fg_surface_stroke_rect(FgSurface* surface, FgRect rect, float width,
                                           FgColor color) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && is_finite(rect) && std::isfinite(width));
        FG_ON_THREAD(surface->ctx);
        const float widths[4] = {width, width, width, width};
        const FgColor colors[4] = {color, color, color, color};
        return border_item(surface, rect, nullptr, widths, colors);
    });
}

extern "C" FgStatus fg_surface_stroke_rounded_rect(FgSurface* surface, FgRect rect,
                                                   const float* radii, float width,
                                                   FgColor color) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && is_finite(rect) && finite_radii(radii) && std::isfinite(width));
        FG_ON_THREAD(surface->ctx);
        const float widths[4] = {width, width, width, width};
        const FgColor colors[4] = {color, color, color, color};
        return border_item(surface, rect, radii, widths, colors);
    });
}

extern "C" FgStatus fg_surface_draw_border(FgSurface* surface, FgRect rect, const float* widths,
                                           const FgColor* colors) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && widths && colors && is_finite(rect));
        FG_ON_THREAD(surface->ctx);
        return border_item(surface, rect, nullptr, widths, colors);
    });
}

extern "C" FgStatus fg_surface_draw_rounded_border(FgSurface* surface, FgRect rect,
                                                   const float* radii, const float* widths,
                                                   const FgColor* colors) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && finite_radii(radii) && widths && colors && is_finite(rect));
        FG_ON_THREAD(surface->ctx);
        return border_item(surface, rect, radii, widths, colors);
    });
}

extern "C" FgStatus fg_surface_draw_text(FgSurface* surface, const FgFont* font,
                                         const char* utf8, size_t len, float x, float baseline,
                                         FgColor color) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && font && (utf8 || len == 0));
        FG_REQUIRE(std::isfinite(x) && std::isfinite(baseline));
        FG_ON_THREAD(surface->ctx);
        FG_REQUIRE(font->ctx == surface->ctx);
        if (len > fg::kMaxTextBytes) return fg::fail(FG_ERR_TOO_LARGE, E_INVALIDARG);
        if (!font->format || len == 0 || color.a == 0) return FG_OK;

        const fg::Utf16 text(utf8, len, true);
        ComPtr<IDWriteTextLayout> layout;
        FG_HR(fg::make_layout(font, text, &layout), FG_ERR_DWRITE);

        // The layout is positioned by its top-left corner. Its baseline can
        // sit lower than the font's ascent when a fallback font is taller, so
        // ask the layout rather than the font.
        DWRITE_LINE_METRICS line{};
        std::vector<DWRITE_LINE_METRICS> lines;
        UINT32 count = 0;
        HRESULT hr = layout->GetLineMetrics(&line, 1, &count);
        if (hr == E_NOT_SUFFICIENT_BUFFER) {
            lines.resize(count);
            hr = layout->GetLineMetrics(lines.data(), count, &count);
            if (SUCCEEDED(hr) && count > 0) line = lines[0];
        }
        FG_HR(hr, FG_ERR_DWRITE);
        DWRITE_TEXT_METRICS metrics{};
        FG_HR(layout->GetMetrics(&metrics), FG_ERR_DWRITE);

        const D2D1_POINT_2F origin = D2D1::Point2F(x, baseline - line.baseline);
        // Ink can reach past the layout's box (overhangs, accents, tall
        // fallback glyphs); two ems of margin keep culling on the safe side.
        const float pad = 2.0f * std::max(font->format->GetFontSize(), 1.0f);
        const float width = std::max(metrics.width, metrics.widthIncludingTrailingWhitespace);
        const D2D1_RECT_F bounds =
            D2D1::RectF(origin.x + metrics.left - pad, origin.y + metrics.top - pad,
                        origin.x + metrics.left + width + pad,
                        origin.y + metrics.top + metrics.height + pad);
        const bool holdable = !may_have_color_glyphs(text.data(), text.size());
        surface->ctx->drew_text = true;
        // The layout holds the font's collection; the snapshot holds the
        // library's files, in case the font goes before the item is drawn.
        std::shared_ptr<fg::FontSnapshot> snapshot = font->snapshot;
        return draw_item(surface, bounds, holdable,
                         [layout, snapshot, origin, color](FgSurface* s) -> FgStatus {
                             s->brush->SetColor(to_d2d(color));
                             s->target->DrawTextLayout(origin, layout.Get(), s->brush.Get(),
                                                       D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT);
                             return FG_OK;
                         });
    });
}

extern "C" FgStatus fg_surface_draw_text_upright(FgSurface* surface, const FgFont* font,
                                                 const char* utf8, size_t len, float center_x,
                                                 float top, float advance, float baseline,
                                                 FgColor color) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && font && (utf8 || len == 0));
        FG_REQUIRE(std::isfinite(center_x) && std::isfinite(top) && std::isfinite(advance) &&
                   std::isfinite(baseline));
        FG_ON_THREAD(surface->ctx);
        FG_REQUIRE(font->ctx == surface->ctx);
        if (len > fg::kMaxTextBytes) return fg::fail(FG_ERR_TOO_LARGE, E_INVALIDARG);
        if (!font->format || len == 0 || color.a == 0) return FG_OK;

        const fg::Utf16 text(utf8, len, true);
        auto glyphs = std::make_shared<std::vector<fg::UprightGlyph>>();
        FG_HR(fg::upright_glyphs(font, text, glyphs.get()), FG_ERR_DWRITE);
        if (glyphs->empty()) return FG_OK;

        // Where each glyph's baseline origin goes: centred across the line,
        // its cell `advance` long (or its own advance height), and in it a
        // vertical form or a face with vertical metrics placed by its
        // vertical origin, any other glyph at `baseline` below the cell's top.
        auto origins = std::make_shared<std::vector<D2D1_POINT_2F>>();
        origins->reserve(glyphs->size());
        float cell_top = top;
        uint32_t cell = glyphs->front().cell;
        float cell_size = 0.0f;
        float bottom = top;
        float half_width = 0.0f;
        for (const fg::UprightGlyph& glyph : *glyphs) {
            if (glyph.cell != cell) {
                cell_top += cell_size;
                cell = glyph.cell;
                cell_size = 0.0f;
            }
            const float own = std::max(0.0f, glyph.advance_height);
            const float size = advance > 0.0f ? advance : own;
            cell_size = std::max(cell_size, size);
            const float y = glyph.vertical ? cell_top + (size - own) / 2.0f + glyph.origin_y
                                           : cell_top + baseline;
            origins->push_back(D2D1::Point2F(center_x - glyph.advance_width / 2.0f, y));
            bottom = std::max(bottom, cell_top + size);
            half_width = std::max(half_width, glyph.advance_width / 2.0f);
        }
        const float pad = 2.0f * std::max(font->format->GetFontSize(), 1.0f);
        const D2D1_RECT_F bounds = D2D1::RectF(center_x - half_width - pad, top - pad,
                                               center_x + half_width + pad, bottom + pad);
        surface->ctx->drew_text = true;
        std::shared_ptr<fg::FontSnapshot> snapshot = font->snapshot;
        return draw_item(surface, bounds, true,
                         [glyphs, origins, snapshot, color](FgSurface* s) -> FgStatus {
                             s->brush->SetColor(to_d2d(color));
                             for (size_t i = 0; i < glyphs->size(); ++i) {
                                 const fg::UprightGlyph& glyph = (*glyphs)[i];
                                 const UINT16 index = glyph.glyph;
                                 const FLOAT none = 0.0f;
                                 DWRITE_GLYPH_RUN run{};
                                 run.fontFace = glyph.face.Get();
                                 run.fontEmSize = glyph.em;
                                 run.glyphCount = 1;
                                 run.glyphIndices = &index;
                                 run.glyphAdvances = &none;
                                 run.glyphOffsets = nullptr;
                                 run.isSideways = FALSE;
                                 run.bidiLevel = 0;
                                 s->target->DrawGlyphRun((*origins)[i], &run, s->brush.Get());
                             }
                             return FG_OK;
                         });
    });
}

extern "C" FgStatus fg_surface_draw_image(FgSurface* surface, const FgImage* image,
                                          FgRect dest) {
    return fg_surface_draw_image_sampled(surface, image, dest, 0);
}

extern "C" FgStatus fg_surface_draw_image_sampled(FgSurface* surface, const FgImage* image,
                                                  FgRect dest, uint8_t nearest) {
    const D2D1_BITMAP_INTERPOLATION_MODE mode = nearest
        ? D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR
        : D2D1_BITMAP_INTERPOLATION_MODE_LINEAR;
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && image && is_finite(dest));
        FG_ON_THREAD(surface->ctx);
        FG_REQUIRE(image->ctx == surface->ctx);
        if (is_empty(dest)) return FG_OK;

        ComPtr<IWICBitmap> pixels = image->bitmap;
        const uint32_t iw = image->width, ih = image->height;
        return draw_item(surface, to_d2d(dest), true,
                         [pixels, iw, ih, dest, mode](FgSurface* s) -> FgStatus {
            const D2D1_BITMAP_PROPERTIES properties = D2D1::BitmapProperties(
                D2D1::PixelFormat(DXGI_FORMAT_B8G8R8A8_UNORM, D2D1_ALPHA_MODE_PREMULTIPLIED));
            ComPtr<ID2D1Bitmap> bitmap;

            // A software target can draw straight from the image's own memory.
            // The bitmap keeps the lock, and with it the pixels, until Direct2D
            // has used them.
            ComPtr<IWICBitmapLock> lock;
            const WICRect whole{0, 0, static_cast<INT>(iw), static_cast<INT>(ih)};
            HRESULT hr = pixels->Lock(&whole, WICBitmapLockRead, &lock);
            if (SUCCEEDED(hr)) {
                hr = s->target->CreateSharedBitmap(__uuidof(IWICBitmapLock), lock.Get(),
                                                   &properties, &bitmap);
            }
            if (FAILED(hr)) {
                // Otherwise let Direct2D take a copy.
                lock.Reset();
                FG_HR(s->target->CreateBitmapFromWicBitmap(pixels.Get(), &properties, &bitmap),
                      FG_ERR_D2D);
            }
            s->target->DrawBitmap(bitmap.Get(), to_d2d(dest), s->alpha, mode, nullptr);
            return FG_OK;
        });
    });
}

extern "C" FgStatus fg_surface_blit_image_device(FgSurface* surface, const FgImage* image,
                                                 int32_t dev_x, int32_t dev_y) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && image);
        FG_ON_THREAD(surface->ctx);
        FG_REQUIRE(image->ctx == surface->ctx);

        ComPtr<IWICBitmap> pixels = image->bitmap;
        const uint32_t iw = image->width, ih = image->height;
        const DevRect touched{static_cast<float>(dev_x), static_cast<float>(dev_y),
                              static_cast<float>(dev_x) + static_cast<float>(iw),
                              static_cast<float>(dev_y) + static_cast<float>(ih)};
        return draw_item_device(surface, touched, true,
                                [pixels, iw, ih, dev_x, dev_y](FgSurface* s) -> FgStatus {
            const D2D1_BITMAP_PROPERTIES properties = D2D1::BitmapProperties(
                D2D1::PixelFormat(DXGI_FORMAT_B8G8R8A8_UNORM, D2D1_ALPHA_MODE_PREMULTIPLIED));
            ComPtr<ID2D1Bitmap> bitmap;
            ComPtr<IWICBitmapLock> lock;
            const WICRect whole{0, 0, static_cast<INT>(iw), static_cast<INT>(ih)};
            HRESULT hr = pixels->Lock(&whole, WICBitmapLockRead, &lock);
            if (SUCCEEDED(hr)) {
                hr = s->target->CreateSharedBitmap(__uuidof(IWICBitmapLock), lock.Get(),
                                                   &properties, &bitmap);
            }
            if (FAILED(hr)) {
                lock.Reset();
                FG_HR(s->target->CreateBitmapFromWicBitmap(pixels.Get(), &properties, &bitmap),
                      FG_ERR_D2D);
            }
            s->target->SetTransform(
                with_origin(s, D2D1::Matrix3x2F::Identity(), s->origin_x, s->origin_y));
            const float inv = 1.0f / s->scale;
            const D2D1_RECT_F dest = D2D1::RectF(
                static_cast<float>(dev_x) * inv, static_cast<float>(dev_y) * inv,
                (static_cast<float>(dev_x) + static_cast<float>(iw)) * inv,
                (static_cast<float>(dev_y) + static_cast<float>(ih)) * inv);
            s->target->DrawBitmap(bitmap.Get(), dest, s->alpha,
                                  D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, nullptr);
            apply_transform(s);
            return FG_OK;
        });
    });
}

// Pushes a clip entry; `geometry` is null for an axis-aligned one.
static FgStatus push_clip_entry(FgSurface* surface, LayerKind kind, FgRect rect,
                         ComPtr<ID2D1Geometry> geometry) {
    LayerEntry entry;
    entry.kind = kind;
    entry.clip = to_d2d(rect);
    const bool empty_path = (kind == LayerKind::PathClip && !geometry);
    entry.geometry = std::move(geometry);
    entry.transform = surface->current_transform;
    entry.clip_dev = empty_path
        ? DevRect{}
        : intersect(current_clip(surface), device_bounds(surface, entry.clip, entry.transform));
    if (kind == LayerKind::AxisClip && !surface->layers.empty()) {
        // The first thing pushed into a group that has nothing yet bounds it.
        LayerEntry& below = surface->layers.back();
        const size_t index = surface->layers.size() - 1;
        if (below.kind == LayerKind::Opacity && below.state == GroupState::Pending &&
            !below.bounded && !(surface->held && surface->held->owner >= index)) {
            below.bounded = true;
            entry.bounds_group = true;
        }
    }
    surface->layers.push_back(std::move(entry));
    LayerEntry& pushed = surface->layers.back();
    if (surface->drawing && !pushed.clip_dev.empty()) {
        push_clip_on(surface, pushed,
                     {surface->target.Get(), surface->brush.Get(), surface->origin_x,
                      surface->origin_y});
        apply_transform(surface);
    }
    return FG_OK;
}

static FgStatus pop_clip_entry(FgSurface* surface, LayerKind kind) {
    if (surface->layers.empty() || surface->layers.back().kind != kind) {
        return fg::fail(FG_ERR_CLIP_STACK, D2DERR_POP_CALL_DID_NOT_MATCH_PUSH);
    }
    LayerEntry& entry = surface->layers.back();
    pop_clip_off(entry);
    const bool bounds_group = entry.bounds_group;
    surface->layers.pop_back();
    if (bounds_group && !surface->layers.empty()) {
        // What the group draws from now on may lie outside these bounds: its
        // bitmap is composited now and drawing goes on in a new one.
        const size_t k = surface->layers.size() - 1;
        LayerEntry& group = surface->layers[k];
        group.bounded = false;
        if (is_target_group(group)) {
            composite_group(surface, k, false);
            group.state = GroupState::Pending;
            retarget(surface);
        }
    }
    if (surface->drawing) apply_transform(surface);
    return FG_OK;
}

extern "C" FgStatus fg_surface_push_clip(FgSurface* surface, FgRect rect) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && is_finite(rect));
        FG_ON_THREAD(surface->ctx);
        return push_clip_entry(surface, LayerKind::AxisClip, rect, nullptr);
    });
}

extern "C" FgStatus fg_surface_pop_clip(FgSurface* surface) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface);
        FG_ON_THREAD(surface->ctx);
        return pop_clip_entry(surface, LayerKind::AxisClip);
    });
}

extern "C" FgStatus fg_surface_push_rounded_clip(FgSurface* surface, FgRect rect,
                                                 const float* radii) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && is_finite(rect) && finite_radii(radii));
        FG_ON_THREAD(surface->ctx);
        ComPtr<ID2D1Geometry> geometry;
        if (!is_empty(rect)) {
            float clamped[4];
            clamp_radii(rect.w, rect.h, radii, clamped);
            FG_HR(make_rounded_geometry(surface->d2d.Get(), rect, clamped, &geometry),
                  FG_ERR_D2D);
        }
        return push_clip_entry(surface, LayerKind::RoundedClip, rect, std::move(geometry));
    });
}

extern "C" FgStatus fg_surface_pop_rounded_clip(FgSurface* surface) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface);
        FG_ON_THREAD(surface->ctx);
        return pop_clip_entry(surface, LayerKind::RoundedClip);
    });
}

extern "C" FgStatus fg_surface_push_clip_path(FgSurface* surface, const uint8_t* verbs,
                                              size_t verb_count, const float* coords,
                                              size_t coord_count, uint8_t fill_rule,
                                              FgRect bounds) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && is_finite(bounds));
        FG_REQUIRE(fill_rule == FG_FILL_NON_ZERO || fill_rule == FG_FILL_EVEN_ODD);
        FG_REQUIRE(verbs || verb_count == 0);
        FG_REQUIRE(coords || coord_count == 0);
        FG_ON_THREAD(surface->ctx);
        if (verb_count > FG_MAX_CLIP_CMDS) {
            return fg::fail(FG_ERR_TOO_LARGE, E_INVALIDARG);
        }

        // Validate verbs, exact coordinate count, and finiteness up front so
        // an invalid call never mutates the clip stack.
        size_t needed_coords = 0;
        for (size_t i = 0; i < verb_count; ++i) {
            switch (verbs[i]) {
                case FG_PATH_MOVE:
                case FG_PATH_LINE:
                    needed_coords += 2;
                    break;
                case FG_PATH_QUAD:
                    needed_coords += 4;
                    break;
                case FG_PATH_CUBIC:
                    needed_coords += 6;
                    break;
                case FG_PATH_CLOSE:
                    break;
                default:
                    return fg::fail(FG_ERR_INVALID_ARG, E_INVALIDARG);
            }
        }
        FG_REQUIRE(needed_coords == coord_count);
        for (size_t i = 0; i < coord_count; ++i) {
            FG_REQUIRE(std::isfinite(coords[i]));
        }

        if (is_empty(bounds) || verb_count == 0) {
            return push_clip_entry(surface, LayerKind::PathClip, bounds, nullptr);
        }

        ComPtr<ID2D1PathGeometry> path;
        FG_HR(surface->d2d->CreatePathGeometry(&path), FG_ERR_D2D);
        ComPtr<ID2D1GeometrySink> sink;
        FG_HR(path->Open(&sink), FG_ERR_D2D);
        sink->SetFillMode(fill_rule == FG_FILL_EVEN_ODD ? D2D1_FILL_MODE_ALTERNATE
                                                        : D2D1_FILL_MODE_WINDING);

        bool in_figure = false;
        bool has_segment = false;
        D2D1_POINT_2F start = D2D1::Point2F(0.0f, 0.0f);
        D2D1_POINT_2F cur = D2D1::Point2F(0.0f, 0.0f);
        size_t at = 0;
        for (size_t i = 0; i < verb_count; ++i) {
            switch (verbs[i]) {
                case FG_PATH_MOVE: {
                    if (in_figure) sink->EndFigure(D2D1_FIGURE_END_OPEN);
                    const D2D1_POINT_2F pt = D2D1::Point2F(coords[at], coords[at + 1]);
                    at += 2;
                    sink->BeginFigure(pt, D2D1_FIGURE_BEGIN_FILLED);
                    in_figure = true;
                    start = cur = pt;
                    break;
                }
                case FG_PATH_LINE: {
                    const D2D1_POINT_2F pt = D2D1::Point2F(coords[at], coords[at + 1]);
                    at += 2;
                    if (!in_figure) {
                        sink->BeginFigure(pt, D2D1_FIGURE_BEGIN_FILLED);
                        in_figure = true;
                        start = cur = pt;
                    } else {
                        sink->AddLine(pt);
                        cur = pt;
                        has_segment = true;
                    }
                    break;
                }
                case FG_PATH_QUAD: {
                    const D2D1_POINT_2F c1 = D2D1::Point2F(coords[at], coords[at + 1]);
                    const D2D1_POINT_2F end_pt = D2D1::Point2F(coords[at + 2], coords[at + 3]);
                    at += 4;
                    if (!in_figure) {
                        sink->BeginFigure(cur, D2D1_FIGURE_BEGIN_FILLED);
                        in_figure = true;
                        start = cur;
                    }
                    sink->AddQuadraticBezier(D2D1::QuadraticBezierSegment(c1, end_pt));
                    cur = end_pt;
                    has_segment = true;
                    break;
                }
                case FG_PATH_CUBIC: {
                    const D2D1_POINT_2F c1 = D2D1::Point2F(coords[at], coords[at + 1]);
                    const D2D1_POINT_2F c2 = D2D1::Point2F(coords[at + 2], coords[at + 3]);
                    const D2D1_POINT_2F end_pt = D2D1::Point2F(coords[at + 4], coords[at + 5]);
                    at += 6;
                    if (!in_figure) {
                        sink->BeginFigure(cur, D2D1_FIGURE_BEGIN_FILLED);
                        in_figure = true;
                        start = cur;
                    }
                    sink->AddBezier(D2D1::BezierSegment(c1, c2, end_pt));
                    cur = end_pt;
                    has_segment = true;
                    break;
                }
                case FG_PATH_CLOSE: {
                    if (in_figure) {
                        sink->EndFigure(D2D1_FIGURE_END_CLOSED);
                        in_figure = false;
                        cur = start;
                    }
                    break;
                }
                default:
                    break;
            }
        }
        if (in_figure) {
            sink->EndFigure(D2D1_FIGURE_END_OPEN);
        }
        FG_HR(sink->Close(), FG_ERR_D2D);
        ComPtr<ID2D1Geometry> geom;
        if (has_segment) geom = path;
        return push_clip_entry(surface, LayerKind::PathClip, bounds, std::move(geom));
    });
}

extern "C" FgStatus fg_surface_pop_clip_path(FgSurface* surface) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface);
        FG_ON_THREAD(surface->ctx);
        return pop_clip_entry(surface, LayerKind::PathClip);
    });
}

// Direct2D draws a gradient from a texture and blurs a hard colour change
// (two stops at one position) over part of a pixel, where browsers give
// every pixel the colour at its centre. A non-repeating gradient along x
// or y, under a transform that keeps axes, is therefore drawn as bands cut
// at its hard stops: each edge snapped to a device pixel boundary (halves
// up, as for any edge), each band filled through an aliased clip with the
// stops between its two edges only, so no band can see the colour across
// an edge. Returns false (nothing drawn) when that does not apply: no hard
// stop, a slanted gradient or a rotating transform.
bool fill_hard_linear(FgSurface* s, const FgRect& rect, const float clamped[4],
                      const std::vector<D2D1_GRADIENT_STOP>& stops, float sx, float sy, float ex,
                      float ey, FgStatus* status) {
    // Within a millionth of the gradient's length: angles in degrees come
    // through sine and cosine, which miss zero by a little.
    const float slack = 1e-6f * (std::fabs(ex - sx) + std::fabs(ey - sy));
    const bool along_x = std::fabs(ey - sy) <= slack && std::fabs(ex - sx) > slack;
    const bool along_y = std::fabs(ex - sx) <= slack && std::fabs(ey - sy) > slack;
    if (!along_x && !along_y) return false;
    D2D1_MATRIX_3X2_F m;
    s->target->GetTransform(&m);
    if (m._12 != 0.0f || m._21 != 0.0f) return false;
    const float m_scale = along_x ? m._11 : m._22;
    const float m_shift = along_x ? m._31 : m._32;
    if (!(std::fabs(m_scale) > 1e-6f) || !(s->scale > 0.0f)) return false;
    auto same = [](const D2D1_COLOR_F& a, const D2D1_COLOR_F& b) {
        return a.r == b.r && a.g == b.g && a.b == b.b && a.a == b.a;
    };
    // Indexes where a hard change starts: stops[i] and stops[i + 1] meet.
    std::vector<size_t> cuts;
    for (size_t i = 0; i + 1 < stops.size(); ++i) {
        if (stops[i + 1].position == stops[i].position &&
            !same(stops[i].color, stops[i + 1].color)) {
            cuts.push_back(i);
        }
    }
    if (cuts.empty() || cuts.size() > FG_MAX_GRADIENT_STOPS) return false;

    const float from = along_x ? sx : sy;
    const float length = (along_x ? ex : ey) - from;
    // A local coordinate along the axis on a device pixel boundary.
    auto snapped = [&](float t) {
        const float local = from + length * t;
        const float device = (local * m_scale + m_shift) * s->scale;
        const float edge = std::floor(device + 0.5f);
        return (edge / s->scale - m_shift) / m_scale;
    };
    const float lo = (along_x ? rect.x : rect.y) - 1.0f;
    const float hi = (along_x ? rect.x + rect.w : rect.y + rect.h) + 1.0f;
    size_t first = 0;
    for (size_t k = 0; k <= cuts.size(); ++k) {
        const size_t last = k < cuts.size() ? cuts[k] : stops.size() - 1;
        // The gradient's start and end beyond the rectangle, in the
        // direction it runs.
        const float before = length > 0.0f ? lo : hi;
        const float after = length > 0.0f ? hi : lo;
        float a = k == 0 ? before : snapped(stops[first].position);
        float b = k < cuts.size() ? snapped(stops[last].position) : after;
        if (a > b) std::swap(a, b);
        a = std::max(a, lo);
        b = std::min(b, hi);
        if (b > a) {
            const D2D1_RECT_F band = along_x
                                         ? D2D1::RectF(a, rect.y - 1.0f, b, rect.y + rect.h + 1.0f)
                                         : D2D1::RectF(rect.x - 1.0f, a, rect.x + rect.w + 1.0f, b);
            bool flat = true;
            for (size_t i = first + 1; i <= last; ++i) {
                if (!same(stops[i].color, stops[first].color)) flat = false;
            }
            s->target->PushAxisAlignedClip(band, D2D1_ANTIALIAS_MODE_ALIASED);
            FgStatus drawn = FG_OK;
            if (flat) {
                s->brush->SetColor(stops[first].color);
                drawn = fill_shape(s, rect, clamped, s->brush.Get());
            } else {
                ComPtr<ID2D1GradientStopCollection> collection;
                ComPtr<ID2D1LinearGradientBrush> brush;
                HRESULT hr = s->target->CreateGradientStopCollection(
                    stops.data() + first, static_cast<UINT32>(last - first + 1), D2D1_GAMMA_2_2,
                    D2D1_EXTEND_MODE_CLAMP, &collection);
                if (SUCCEEDED(hr)) {
                    hr = s->target->CreateLinearGradientBrush(
                        D2D1::LinearGradientBrushProperties(D2D1::Point2F(sx, sy),
                                                            D2D1::Point2F(ex, ey)),
                        collection.Get(), &brush);
                }
                drawn = SUCCEEDED(hr) ? fill_shape(s, rect, clamped, brush.Get())
                                      : fg::fail(FG_ERR_D2D, hr);
            }
            s->target->PopAxisAlignedClip();
            if (drawn != FG_OK) {
                *status = drawn;
                return true;
            }
        }
        if (k < cuts.size()) first = cuts[k] + 1;
    }
    *status = FG_OK;
    return true;
}

extern "C" FgStatus fg_surface_fill_linear_gradient(FgSurface* surface, FgRect rect,
                                                    const float* radii, float start_x,
                                                    float start_y, float end_x, float end_y,
                                                    const FgGradientStop* stops, size_t stop_count,
                                                    uint8_t repeating) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && is_finite(rect) && finite_radii(radii));
        FG_REQUIRE(std::isfinite(start_x) && std::isfinite(start_y) && std::isfinite(end_x) &&
                   std::isfinite(end_y));
        FG_REQUIRE(stops || stop_count == 0);
        FG_ON_THREAD(surface->ctx);
        if (stop_count > FG_MAX_GRADIENT_STOPS) {
            return fg::fail(FG_ERR_TOO_LARGE, E_INVALIDARG);
        }
        if (is_empty(rect) || stop_count == 0) return FG_OK;

        std::vector<D2D1_GRADIENT_STOP> prepared;
        if (!prepare_stops(stops, stop_count, &prepared)) {
            return fg::fail(FG_ERR_INVALID_ARG, E_INVALIDARG);
        }

        std::array<float, 4> clamped_radii{};
        clamp_radii(rect.w, rect.h, radii, clamped_radii.data());
        return draw_item(surface, to_d2d(rect), true, [=](FgSurface* s) -> FgStatus {
            std::vector<D2D1_GRADIENT_STOP> d2d_stops = prepared;
            const float* clamped = clamped_radii.data();
            if (d2d_stops.size() == 1) {
                s->brush->SetColor(d2d_stops[0].color);
                return fill_shape(s, rect, clamped, s->brush.Get());
            }

            const float dx = end_x - start_x;
            const float dy = end_y - start_y;
            const float len = std::hypot(dx, dy);
            const float t_min = d2d_stops.front().position;
            const float t_max = d2d_stops.back().position;
            const float span = t_max - t_min;

            if (!(len > 1e-6f) || (repeating && !(span > 1e-6f))) {
                s->brush->SetColor(d2d_stops.back().color);
                return fill_shape(s, rect, clamped, s->brush.Get());
            }

            float sx = start_x, sy = start_y, ex = end_x, ey = end_y;
            if (repeating || t_min < 0.0f || t_max > 1.0f) {
                if (span > 1e-6f) {
                    sx = start_x + dx * t_min;
                    sy = start_y + dy * t_min;
                    ex = start_x + dx * t_max;
                    ey = start_y + dy * t_max;
                    for (auto& st : d2d_stops) {
                        st.position = std::clamp((st.position - t_min) / span, 0.0f, 1.0f);
                    }
                } else {
                    // Non-repeating hard stop outside [0, 1]: shift segment so
                    // hard transition sits at 0.5.
                    const float mid = t_min;
                    const float half = 0.5f;
                    sx = start_x + dx * (mid - half);
                    sy = start_y + dy * (mid - half);
                    ex = start_x + dx * (mid + half);
                    ey = start_y + dy * (mid + half);
                    for (auto& st : d2d_stops) st.position = 0.5f;
                }
            }

            if (!repeating) {
                FgStatus hard = FG_OK;
                if (fill_hard_linear(s, rect, clamped, d2d_stops, sx, sy, ex, ey, &hard)) {
                    return hard;
                }
            }
            const D2D1_EXTEND_MODE extend =
                repeating ? D2D1_EXTEND_MODE_WRAP : D2D1_EXTEND_MODE_CLAMP;
            ComPtr<ID2D1GradientStopCollection> collection;
            FG_HR(s->target->CreateGradientStopCollection(d2d_stops.data(),
                                                          static_cast<UINT32>(d2d_stops.size()),
                                                          D2D1_GAMMA_2_2, extend, &collection),
                  FG_ERR_D2D);
            ComPtr<ID2D1LinearGradientBrush> brush;
            FG_HR(s->target->CreateLinearGradientBrush(
                      D2D1::LinearGradientBrushProperties(D2D1::Point2F(sx, sy),
                                                          D2D1::Point2F(ex, ey)),
                      collection.Get(), &brush),
                  FG_ERR_D2D);
            return fill_shape(s, rect, clamped, brush.Get());
        });
    });
}

extern "C" FgStatus fg_surface_fill_radial_gradient(FgSurface* surface, FgRect rect,
                                                    const float* radii, float center_x,
                                                    float center_y, float radius_x, float radius_y,
                                                    const FgGradientStop* stops, size_t stop_count,
                                                    uint8_t repeating) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && is_finite(rect) && finite_radii(radii));
        FG_REQUIRE(std::isfinite(center_x) && std::isfinite(center_y) && std::isfinite(radius_x) &&
                   std::isfinite(radius_y));
        FG_REQUIRE(stops || stop_count == 0);
        FG_ON_THREAD(surface->ctx);
        if (stop_count > FG_MAX_GRADIENT_STOPS) {
            return fg::fail(FG_ERR_TOO_LARGE, E_INVALIDARG);
        }
        if (is_empty(rect) || stop_count == 0) return FG_OK;

        std::vector<D2D1_GRADIENT_STOP> prepared;
        if (!prepare_stops(stops, stop_count, &prepared)) {
            return fg::fail(FG_ERR_INVALID_ARG, E_INVALIDARG);
        }

        std::array<float, 4> clamped_radii{};
        clamp_radii(rect.w, rect.h, radii, clamped_radii.data());
        return draw_item(surface, to_d2d(rect), true, [=](FgSurface* s) -> FgStatus {
            std::vector<D2D1_GRADIENT_STOP> d2d_stops = prepared;
            const float* clamped = clamped_radii.data();
            if (d2d_stops.size() == 1 || !(radius_x > 1e-6f) || !(radius_y > 1e-6f)) {
                s->brush->SetColor(d2d_stops.back().color);
                return fill_shape(s, rect, clamped, s->brush.Get());
            }

            const float t_min = d2d_stops.front().position;
            const float t_max = d2d_stops.back().position;
            const float span = t_max - t_min;
            float rx = radius_x;
            float ry = radius_y;

            if (repeating) {
                if (!(span > 1e-6f)) {
                    s->brush->SetColor(d2d_stops.back().color);
                    return fill_shape(s, rect, clamped, s->brush.Get());
                }
                rx *= span;
                ry *= span;
                std::vector<D2D1_GRADIENT_STOP> unit;
                unit.reserve(d2d_stops.size());
                for (const auto& st : d2d_stops) {
                    unit.push_back(D2D1::GradientStop(
                        std::clamp((st.position - t_min) / span, 0.0f, 1.0f), st.color));
                }
                float phase = std::fmod(t_min / span, 1.0f);
                if (phase < 0.0f) phase += 1.0f;
                if (phase > 1e-5f && phase < 1.0f - 1e-5f) {
                    rotate_repeating_stops(unit, phase, &d2d_stops);
                } else {
                    d2d_stops = std::move(unit);
                }
            } else {
                // Non-repeating: radial offsets < 0 are clipped at 0; offsets > 1
                // expand the brush radii so D2D's [0, 1] covers the full span.
                const float scale = std::max(1.0f, t_max);
                if (t_min < 0.0f) {
                    const D2D1_COLOR_F c0 = sample_stops(d2d_stops, 0.0f);
                    std::vector<D2D1_GRADIENT_STOP> clipped;
                    clipped.push_back(D2D1::GradientStop(0.0f, c0));
                    for (const auto& st : d2d_stops) {
                        if (st.position > 0.0f) clipped.push_back(st);
                    }
                    if (clipped.size() == 1) {
                        s->brush->SetColor(clipped[0].color);
                        return fill_shape(s, rect, clamped, s->brush.Get());
                    }
                    d2d_stops = std::move(clipped);
                }
                if (scale > 1.0f) {
                    rx *= scale;
                    ry *= scale;
                    for (auto& st : d2d_stops) {
                        st.position = std::clamp(st.position / scale, 0.0f, 1.0f);
                    }
                }
            }

            const D2D1_EXTEND_MODE extend =
                repeating ? D2D1_EXTEND_MODE_WRAP : D2D1_EXTEND_MODE_CLAMP;
            ComPtr<ID2D1GradientStopCollection> collection;
            FG_HR(s->target->CreateGradientStopCollection(d2d_stops.data(),
                                                          static_cast<UINT32>(d2d_stops.size()),
                                                          D2D1_GAMMA_2_2, extend, &collection),
                  FG_ERR_D2D);
            ComPtr<ID2D1RadialGradientBrush> brush;
            FG_HR(s->target->CreateRadialGradientBrush(
                      D2D1::RadialGradientBrushProperties(D2D1::Point2F(center_x, center_y),
                                                          D2D1::Point2F(0.0f, 0.0f), rx, ry),
                      collection.Get(), &brush),
                  FG_ERR_D2D);
            return fill_shape(s, rect, clamped, brush.Get());
        });
    });
}

extern "C" FgStatus fg_surface_push_opacity(FgSurface* surface, float opacity) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && std::isfinite(opacity));
        FG_ON_THREAD(surface->ctx);
        LayerEntry entry;
        entry.kind = LayerKind::Opacity;
        entry.opacity = std::clamp(opacity, 0.0f, 1.0f);
        entry.transform = surface->current_transform;
        entry.clip_dev = current_clip(surface);
        // Nothing in a fully transparent group shows either.
        if (entry.clip_dev.empty() || entry.opacity <= 0.0f) {
            entry.state = GroupState::Culled;
            entry.clip_dev = DevRect{};
        }
        ++surface->stats.groups;
        surface->layers.push_back(std::move(entry));
        return FG_OK;
    });
}

extern "C" FgStatus fg_surface_pop_opacity(FgSurface* surface) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface);
        FG_ON_THREAD(surface->ctx);
        if (surface->layers.empty() || surface->layers.back().kind != LayerKind::Opacity) {
            return fg::fail(FG_ERR_CLIP_STACK, D2DERR_POP_CALL_DID_NOT_MATCH_PUSH);
        }
        const size_t k = surface->layers.size() - 1;
        LayerEntry& entry = surface->layers[k];
        FgStatus status = FG_OK;
        switch (entry.state) {
            case GroupState::Target:
                if (surface->drawing) {
                    composite_group(surface, k, false);
                } else {
                    // Composited for the last read; nothing was drawn since.
                    surface->stats.layer_bytes -=
                        std::min(surface->stats.layer_bytes, entry.group->bytes);
                    entry.group.reset();
                }
                break;
            case GroupState::Pending:
                if (surface->held && surface->held->owner == k) {
                    // The group holds one item: it takes the opacity itself,
                    // or passes it on to an enclosing pending group.
                    surface->held->alpha *= entry.opacity;
                    size_t outer = kNone;
                    for (size_t i = k; i-- > 0;) {
                        if (surface->layers[i].kind == LayerKind::Opacity) {
                            outer = i;
                            break;
                        }
                    }
                    ++surface->stats.single_items;
                    if (outer != kNone && surface->layers[outer].state == GroupState::Pending) {
                        surface->held->owner = outer;
                    } else {
                        HeldItem item = std::move(*surface->held);
                        surface->held.reset();
                        begin(surface);
                        status = draw_held(surface, item);
                    }
                } else {
                    ++surface->stats.empty;
                }
                break;
            case GroupState::Culled:
                ++surface->stats.empty;
                break;
            case GroupState::Direct:
                break;
        }
        surface->layers.pop_back();
        retarget(surface);
        return status;
    });
}

extern "C" FgStatus fg_surface_push_transform(FgSurface* surface, const float* matrix) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && matrix);
        for (int i = 0; i < 6; ++i) {
            FG_REQUIRE(std::isfinite(matrix[i]));
        }
        FG_ON_THREAD(surface->ctx);
        const D2D1_MATRIX_3X2_F local =
            D2D1::Matrix3x2F(matrix[0], matrix[1], matrix[2], matrix[3], matrix[4], matrix[5]);
        const D2D1_MATRIX_3X2_F next = multiply_matrix(local, surface->current_transform);
        surface->transforms.push_back(surface->current_transform);
        surface->current_transform = next;
        if (surface->drawing) apply_transform(surface);
        return FG_OK;
    });
}

extern "C" FgStatus fg_surface_pop_transform(FgSurface* surface) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface);
        FG_ON_THREAD(surface->ctx);
        if (surface->transforms.empty()) {
            return fg::fail(FG_ERR_CLIP_STACK, D2DERR_POP_CALL_DID_NOT_MATCH_PUSH);
        }
        surface->current_transform = surface->transforms.back();
        surface->transforms.pop_back();
        if (surface->drawing) apply_transform(surface);
        return FG_OK;
    });
}

extern "C" FgStatus fg_surface_draw_box_shadow(FgSurface* surface, FgRect rect, const float* radii,
                                               float offset_x, float offset_y, float blur,
                                               float spread, FgColor color, uint8_t inset) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && is_finite(rect) && finite_radii(radii));
        FG_REQUIRE(std::isfinite(offset_x) && std::isfinite(offset_y) && std::isfinite(blur) &&
                   blur >= 0.0f && std::isfinite(spread));
        FG_ON_THREAD(surface->ctx);
        if (color.a == 0) return FG_OK;
        // An outer shadow reaches the offset box grown by the spread and three
        // blur sigmas (draw_box_shadow's padding); an inset one stays inside.
        D2D1_RECT_F bounds = to_d2d(rect);
        if (!inset) {
            const float reach = std::fabs(spread) +
                                std::ceil(std::min(blur * 0.5f, kMaxShadowSigmaCss) * 3.0f) +
                                4.0f;
            bounds = D2D1::RectF(std::min(bounds.left, bounds.left + offset_x) - reach,
                                 std::min(bounds.top, bounds.top + offset_y) - reach,
                                 std::max(bounds.right, bounds.right + offset_x) + reach,
                                 std::max(bounds.bottom, bounds.bottom + offset_y) + reach);
        }
        const std::array<float, 4> r{radii[0], radii[1], radii[2], radii[3]};
        return draw_item(surface, bounds, true, [=](FgSurface* s) -> FgStatus {
            return draw_box_shadow(s, rect, r.data(), offset_x, offset_y, blur, spread, color,
                                   inset != 0);
        });
    });
}

extern "C" FgStatus fg_surface_layer_stats(FgSurface* surface, FgLayerStats* out) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && out);
        FG_ON_THREAD(surface->ctx);
        *out = surface->stats;
        return FG_OK;
    });
}

extern "C" FgStatus fg_surface_set_layer_budget(FgSurface* surface, uint64_t bytes) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface);
        FG_ON_THREAD(surface->ctx);
        surface->stats.layer_budget = bytes;
        return FG_OK;
    });
}

extern "C" FgStatus fg_surface_read_rgba(FgSurface* surface, uint8_t* out, size_t out_len) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && out);
        FG_ON_THREAD(surface->ctx);
        FG_REQUIRE(out_len == size_t{surface->width} * surface->height * 4);
        FG_HR(end(surface), FG_ERR_D2D);
        FG_HR(fg::read_rgba(surface->bitmap.Get(), surface->width, surface->height, out),
              FG_ERR_WIC);
        return FG_OK;
    });
}

extern "C" FgStatus fg_surface_save_png(FgSurface* surface, const uint16_t* path) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface && path);
        FG_ON_THREAD(surface->ctx);
        Pixels pixels;
        if (const FgStatus status = lock_pixels(surface, &pixels)) return status;
        IWICImagingFactory* wic = surface->ctx->wic.Get();

        ComPtr<IWICStream> stream;
        FG_HR(wic->CreateStream(&stream), FG_ERR_WIC);
        FG_HR(stream->InitializeFromFilename(reinterpret_cast<const wchar_t*>(path),
                                             GENERIC_WRITE),
              FG_ERR_IO);
        ComPtr<IWICBitmapEncoder> encoder;
        FG_HR(wic->CreateEncoder(GUID_ContainerFormatPng, nullptr, &encoder), FG_ERR_WIC);
        FG_HR(encoder->Initialize(stream.Get(), WICBitmapEncoderNoCache), FG_ERR_IO);
        ComPtr<IWICBitmapFrameEncode> frame;
        FG_HR(encoder->CreateNewFrame(&frame, nullptr), FG_ERR_WIC);
        FG_HR(frame->Initialize(nullptr), FG_ERR_WIC);
        FG_HR(frame->SetSize(surface->width, surface->height), FG_ERR_WIC);
        WICPixelFormatGUID format = GUID_WICPixelFormat32bppBGRA;
        FG_HR(frame->SetPixelFormat(&format), FG_ERR_WIC);
        if (!IsEqualGUID(format, GUID_WICPixelFormat32bppBGRA)) {
            return fg::fail(FG_ERR_WIC, WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT);
        }

        // PNG stores straight alpha. Convert and hand over a strip of rows at
        // a time (about a megabyte) rather than a second copy of the surface.
        const uint32_t row_bytes = surface->width * 4;
        const uint32_t strip_rows = std::clamp((1u << 20) / row_bytes, 1u, surface->height);
        std::vector<uint8_t> strip(size_t{row_bytes} * strip_rows);
        for (uint32_t y = 0; y < surface->height; y += strip_rows) {
            const uint32_t rows = std::min(strip_rows, surface->height - y);
            for (uint32_t row = 0; row < rows; ++row) {
                fg::unpremultiply_row(pixels.data + size_t{y + row} * pixels.stride,
                                      strip.data() + size_t{row} * row_bytes, surface->width,
                                      false);
            }
            FG_HR(frame->WritePixels(rows, row_bytes, rows * row_bytes, strip.data()), FG_ERR_IO);
        }
        FG_HR(frame->Commit(), FG_ERR_IO);
        FG_HR(encoder->Commit(), FG_ERR_IO);
        return FG_OK;
    });
}

namespace {

struct SurfaceRows {
    const BYTE* data = nullptr;
    UINT stride = 0;
    uint32_t width = 0;
};

void surface_to_bgra_row(uint32_t y, uint8_t* out, void* ctx) {
    const auto* rows = static_cast<const SurfaceRows*>(ctx);
    fg::unpremultiply_row(rows->data + size_t{y} * rows->stride, out, rows->width, false);
}

void surface_to_bgr_row(uint32_t y, uint8_t* out, void* ctx) {
    const auto* rows = static_cast<const SurfaceRows*>(ctx);
    const BYTE* src = rows->data + size_t{y} * rows->stride;
    for (uint32_t x = 0; x < rows->width; ++x, src += 4, out += 3) {
        out[0] = src[0];
        out[1] = src[1];
        out[2] = src[2];
    }
}

}  // namespace

extern "C" FgStatus fg_surface_encode_png(FgSurface* surface, FgAllocFn alloc, void* user,
                                          size_t* out_len) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(out_len);
        *out_len = 0;
        FG_REQUIRE(surface && alloc);
        FG_ON_THREAD(surface->ctx);
        Pixels pixels;
        if (const FgStatus status = lock_pixels(surface, &pixels)) return status;
        SurfaceRows rows{pixels.data, pixels.stride, surface->width};
        return fg::encode_mem_png(surface->ctx->wic.Get(), surface->width, surface->height,
                                  surface_to_bgra_row, &rows, alloc, user, out_len);
    });
}

extern "C" FgStatus fg_surface_encode_jpeg(FgSurface* surface, float quality, FgAllocFn alloc,
                                           void* user, size_t* out_len) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(out_len);
        *out_len = 0;
        FG_REQUIRE(surface && alloc && std::isfinite(quality));
        FG_ON_THREAD(surface->ctx);
        Pixels pixels;
        if (const FgStatus status = lock_pixels(surface, &pixels)) return status;
        SurfaceRows rows{pixels.data, pixels.stride, surface->width};
        return fg::encode_mem_jpeg(surface->ctx->wic.Get(), surface->width, surface->height,
                                   quality, surface_to_bgr_row, &rows, alloc, user, out_len);
    });
}

extern "C" FgStatus fg_surface_present(FgSurface* surface, void* hwnd, int32_t x, int32_t y) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface);
        FG_ON_THREAD(surface->ctx);
        const HWND window = static_cast<HWND>(hwnd);
        FG_REQUIRE(window && IsWindow(window));
        const HDC dc = GetDC(window);
        if (!dc) return fg::fail(FG_ERR_GDI, E_FAIL);
        const FgStatus status = blit(surface, dc, x, y);
        ReleaseDC(window, dc);
        return status;
    });
}

extern "C" FgStatus fg_surface_blit_dc(FgSurface* surface, void* hdc, int32_t x, int32_t y) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(surface);
        FG_ON_THREAD(surface->ctx);
        const HDC dc = static_cast<HDC>(hdc);
        FG_REQUIRE(dc && GetObjectType(dc) != 0);
        return blit(surface, dc, x, y);
    });
}

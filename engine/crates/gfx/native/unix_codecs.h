// Pure C++20 image codecs (PNG, BMP, GIF), pixel conversions, downscaler,
// alpha blur, UTF-8 decoder, and SFNT/WOFF1 font validation shared by the
// Linux and macOS feather-gfx backends.
#pragma once

#include "feather_gfx.h"

#include <algorithm>
#include <array>
#include <cmath>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <string>
#include <vector>

namespace fg_unix {

// ---- Pixel format conversions (exact round-trip with Windows backend) -------

inline uint8_t premultiply(uint32_t value, uint32_t alpha) noexcept {
    const uint32_t product = value * alpha + 128u;
    return static_cast<uint8_t>((product + (product >> 8)) >> 8);
}

inline uint8_t unpremultiply(uint32_t value, uint32_t alpha) noexcept {
    const uint32_t straight = (value * 255u + alpha / 2u) / alpha;
    return static_cast<uint8_t>(straight > 255u ? 255u : straight);
}

inline void rgba_row_to_pbgra(const uint8_t* rgba, uint8_t* pbgra, uint32_t width) noexcept {
    for (uint32_t x = 0; x < width; ++x, rgba += 4, pbgra += 4) {
        const uint32_t a = rgba[3];
        if (a == 255u) {
            pbgra[0] = rgba[2];
            pbgra[1] = rgba[1];
            pbgra[2] = rgba[0];
            pbgra[3] = 255u;
        } else if (a == 0u) {
            pbgra[0] = pbgra[1] = pbgra[2] = pbgra[3] = 0u;
        } else {
            pbgra[0] = premultiply(rgba[2], a);
            pbgra[1] = premultiply(rgba[1], a);
            pbgra[2] = premultiply(rgba[0], a);
            pbgra[3] = static_cast<uint8_t>(a);
        }
    }
}

inline void pbgra_row_to_rgba(const uint8_t* pbgra, uint8_t* rgba, uint32_t width) noexcept {
    for (uint32_t x = 0; x < width; ++x, pbgra += 4, rgba += 4) {
        const uint32_t a = pbgra[3];
        if (a == 255u) {
            rgba[0] = pbgra[2];
            rgba[1] = pbgra[1];
            rgba[2] = pbgra[0];
            rgba[3] = 255u;
        } else if (a == 0u) {
            rgba[0] = rgba[1] = rgba[2] = rgba[3] = 0u;
        } else {
            rgba[0] = unpremultiply(pbgra[2], a);
            rgba[1] = unpremultiply(pbgra[1], a);
            rgba[2] = unpremultiply(pbgra[0], a);
            rgba[3] = static_cast<uint8_t>(a);
        }
    }
}

inline bool image_dims_too_large(uint32_t w, uint32_t h) noexcept {
    return w == 0u || h == 0u || uint64_t{w} * uint64_t{h} > FG_MAX_IMAGE_PIXELS;
}

// ---- Big/Little Endian readers ----------------------------------------------

inline uint16_t read_be16(const uint8_t* p) noexcept {
    return static_cast<uint16_t>((uint16_t{p[0]} << 8) | uint16_t{p[1]});
}

inline uint32_t read_be32(const uint8_t* p) noexcept {
    return (uint32_t{p[0]} << 24) | (uint32_t{p[1]} << 16) | (uint32_t{p[2]} << 8) | uint32_t{p[3]};
}

inline uint16_t read_le16(const uint8_t* p) noexcept {
    return static_cast<uint16_t>(uint16_t{p[0]} | (uint16_t{p[1]} << 8));
}

inline uint32_t read_le32(const uint8_t* p) noexcept {
    return uint32_t{p[0]} | (uint32_t{p[1]} << 8) | (uint32_t{p[2]} << 16) | (uint32_t{p[3]} << 24);
}

inline int32_t read_le32s(const uint8_t* p) noexcept {
    int32_t v = 0;
    const uint32_t u = read_le32(p);
    std::memcpy(&v, &u, sizeof(v));
    return v;
}

inline void write_be32(std::vector<uint8_t>& out, uint32_t v) {
    out.push_back(static_cast<uint8_t>((v >> 24) & 0xFFu));
    out.push_back(static_cast<uint8_t>((v >> 16) & 0xFFu));
    out.push_back(static_cast<uint8_t>((v >> 8) & 0xFFu));
    out.push_back(static_cast<uint8_t>(v & 0xFFu));
}

// ---- UTF-8 decoding (exact U+FFFD per invalid byte, optional single_line) ---

inline void decode_utf8(const char* utf8, size_t len, bool single_line,
                        std::vector<uint32_t>& out) {
    out.clear();
    if (!utf8 || len == 0) return;
    out.reserve(len);
    const auto* s = reinterpret_cast<const uint8_t*>(utf8);
    size_t i = 0;
    while (i < len) {
        const uint8_t b0 = s[i];
        uint32_t cp = 0xFFFDu;
        size_t adv = 1;
        if (b0 < 0x80u) {
            cp = b0;
        } else if (b0 >= 0xC2u && b0 <= 0xDFu) {
            if (i + 1 < len && (s[i + 1] & 0xC0u) == 0x80u) {
                cp = (uint32_t{b0 & 0x1Fu} << 6) | uint32_t{s[i + 1] & 0x3Fu};
                adv = 2;
            }
        } else if (b0 == 0xE0u) {
            if (i + 2 < len && s[i + 1] >= 0xA0u && s[i + 1] <= 0xBFu &&
                (s[i + 2] & 0xC0u) == 0x80u) {
                cp = (uint32_t{b0 & 0x0Fu} << 12) | (uint32_t{s[i + 1] & 0x3Fu} << 6) |
                     uint32_t{s[i + 2] & 0x3Fu};
                adv = 3;
            }
        } else if ((b0 >= 0xE1u && b0 <= 0xECu) || (b0 >= 0xEEu && b0 <= 0xEFu)) {
            if (i + 2 < len && (s[i + 1] & 0xC0u) == 0x80u && (s[i + 2] & 0xC0u) == 0x80u) {
                cp = (uint32_t{b0 & 0x0Fu} << 12) | (uint32_t{s[i + 1] & 0x3Fu} << 6) |
                     uint32_t{s[i + 2] & 0x3Fu};
                adv = 3;
            }
        } else if (b0 == 0xEDu) {
            if (i + 2 < len && s[i + 1] >= 0x80u && s[i + 1] <= 0x9Fu &&
                (s[i + 2] & 0xC0u) == 0x80u) {
                cp = (uint32_t{b0 & 0x0Fu} << 12) | (uint32_t{s[i + 1] & 0x3Fu} << 6) |
                     uint32_t{s[i + 2] & 0x3Fu};
                adv = 3;
            }
        } else if (b0 == 0xF0u) {
            if (i + 3 < len && s[i + 1] >= 0x90u && s[i + 1] <= 0xBFu &&
                (s[i + 2] & 0xC0u) == 0x80u && (s[i + 3] & 0xC0u) == 0x80u) {
                cp = (uint32_t{b0 & 0x07u} << 18) | (uint32_t{s[i + 1] & 0x3Fu} << 12) |
                     (uint32_t{s[i + 2] & 0x3Fu} << 6) | uint32_t{s[i + 3] & 0x3Fu};
                adv = 4;
            }
        } else if (b0 >= 0xF1u && b0 <= 0xF3u) {
            if (i + 3 < len && (s[i + 1] & 0xC0u) == 0x80u && (s[i + 2] & 0xC0u) == 0x80u &&
                (s[i + 3] & 0xC0u) == 0x80u) {
                cp = (uint32_t{b0 & 0x07u} << 18) | (uint32_t{s[i + 1] & 0x3Fu} << 12) |
                     (uint32_t{s[i + 2] & 0x3Fu} << 6) | uint32_t{s[i + 3] & 0x3Fu};
                adv = 4;
            }
        } else if (b0 == 0xF4u) {
            if (i + 3 < len && s[i + 1] >= 0x80u && s[i + 1] <= 0x8Fu &&
                (s[i + 2] & 0xC0u) == 0x80u && (s[i + 3] & 0xC0u) == 0x80u) {
                cp = (uint32_t{b0 & 0x07u} << 18) | (uint32_t{s[i + 1] & 0x3Fu} << 12) |
                     (uint32_t{s[i + 2] & 0x3Fu} << 6) | uint32_t{s[i + 3] & 0x3Fu};
                adv = 4;
            }
        }
        if (single_line &&
            (cp == 0x09u || cp == 0x0Au || cp == 0x0Bu || cp == 0x0Cu || cp == 0x0Du ||
             cp == 0x85u || cp == 0x2028u || cp == 0x2029u)) {
            cp = 0x20u;
        }
        out.push_back(cp);
        i += adv;
    }
}

// ---- CRC32 (ISO 3309 / PNG) -------------------------------------------------

inline uint32_t png_crc32(const uint8_t* data, size_t len, uint32_t init = 0u) noexcept {
    static const auto table = []() {
        std::array<uint32_t, 256> t{};
        for (uint32_t n = 0; n < 256u; ++n) {
            uint32_t c = n;
            for (int k = 0; k < 8; ++k) {
                c = (c & 1u) ? (0xEDB88320u ^ (c >> 1)) : (c >> 1);
            }
            t[n] = c;
        }
        return t;
    }();
    uint32_t c = ~init;
    for (size_t i = 0; i < len; ++i) {
        c = table[(c ^ data[i]) & 0xFFu] ^ (c >> 8);
    }
    return ~c;
}

// ---- Zlib function interface (provided by dlopen libz.so.1 or -lz) ----------

struct ZlibFuncs {
    using Compress2Fn = int (*)(uint8_t* dest, unsigned long* dest_len, const uint8_t* src,
                                unsigned long src_len, int level);
    using UncompressFn = int (*)(uint8_t* dest, unsigned long* dest_len, const uint8_t* src,
                                 unsigned long src_len);
    Compress2Fn compress2 = nullptr;
    UncompressFn uncompress = nullptr;
};

// ---- PNG Probe, Decode & Encode ---------------------------------------------

inline bool is_png_signature(const uint8_t* bytes, size_t len) noexcept {
    static constexpr uint8_t kSig[8] = {0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A};
    return len >= 8 && std::memcmp(bytes, kSig, 8) == 0;
}

inline FgStatus probe_png(const uint8_t* bytes, size_t len, uint32_t* out_w, uint32_t* out_h) {
    if (!is_png_signature(bytes, len)) return FG_ERR_UNSUPPORTED_IMAGE;
    if (len < 33) return FG_ERR_BAD_IMAGE;
    const uint32_t ihdr_len = read_be32(bytes + 8);
    if (ihdr_len != 13u || std::memcmp(bytes + 12, "IHDR", 4) != 0) return FG_ERR_BAD_IMAGE;
    const uint32_t crc_expected = read_be32(bytes + 29);
    const uint32_t crc_actual = png_crc32(bytes + 12, 17);
    if (crc_expected != crc_actual) return FG_ERR_BAD_IMAGE;
    const uint32_t w = read_be32(bytes + 16);
    const uint32_t h = read_be32(bytes + 20);
    const uint8_t bit_depth = bytes[24];
    const uint8_t color_type = bytes[25];
    const uint8_t comp = bytes[26];
    const uint8_t filt = bytes[27];
    const uint8_t interlace = bytes[28];
    if (w == 0u || h == 0u || w > 0x7FFFFFFFu || h > 0x7FFFFFFFu) return FG_ERR_BAD_IMAGE;
    if (comp != 0u || filt != 0u || (interlace != 0u && interlace != 1u)) return FG_ERR_BAD_IMAGE;
    bool valid_fmt = false;
    if (color_type == 0u) valid_fmt = (bit_depth == 1 || bit_depth == 2 || bit_depth == 4 || bit_depth == 8 || bit_depth == 16);
    else if (color_type == 2u || color_type == 4u || color_type == 6u) valid_fmt = (bit_depth == 8 || bit_depth == 16);
    else if (color_type == 3u) valid_fmt = (bit_depth == 1 || bit_depth == 2 || bit_depth == 4 || bit_depth == 8);
    if (!valid_fmt) return FG_ERR_BAD_IMAGE;
    if (image_dims_too_large(w, h)) return FG_ERR_TOO_LARGE;
    *out_w = w;
    *out_h = h;
    return FG_OK;
}

inline uint8_t paeth_predictor(int a, int b, int c) noexcept {
    const int p = a + b - c;
    const int pa = std::abs(p - a);
    const int pb = std::abs(p - b);
    const int pc = std::abs(p - c);
    if (pa <= pb && pa <= pc) return static_cast<uint8_t>(a);
    if (pb <= pc) return static_cast<uint8_t>(b);
    return static_cast<uint8_t>(c);
}

inline FgStatus decode_png(const uint8_t* bytes, size_t len, const ZlibFuncs& zlib,
                           uint32_t* out_w, uint32_t* out_h, std::vector<uint8_t>& out_pbgra) {
    uint32_t w = 0, h = 0;
    const FgStatus ps = probe_png(bytes, len, &w, &h);
    if (ps != FG_OK) return ps;
    if (!zlib.uncompress) return FG_ERR_WIC;

    const uint8_t bit_depth = bytes[24];
    const uint8_t color_type = bytes[25];
    const uint8_t interlace = bytes[28];

    std::vector<uint8_t> idat;
    std::vector<uint8_t> palette;
    std::vector<uint8_t> trns;
    bool saw_iend = false;

    size_t pos = 8;
    while (pos + 12 <= len) {
        const uint32_t clen = read_be32(bytes + pos);
        const uint8_t* ctype = bytes + pos + 4;
        if (clen > len - pos - 12) return FG_ERR_BAD_IMAGE;
        const uint8_t* cdata = bytes + pos + 8;
        const uint32_t crc_file = read_be32(cdata + clen);
        const bool critical = (ctype[0] & 0x20u) == 0u;
        if (critical || std::memcmp(ctype, "tRNS", 4) == 0) {
            if (png_crc32(ctype, size_t{clen} + 4u) != crc_file) return FG_ERR_BAD_IMAGE;
        }
        if (std::memcmp(ctype, "PLTE", 4) == 0) {
            if (clen == 0u || clen % 3u != 0u || clen > 768u) return FG_ERR_BAD_IMAGE;
            palette.assign(cdata, cdata + clen);
        } else if (std::memcmp(ctype, "tRNS", 4) == 0) {
            trns.assign(cdata, cdata + clen);
        } else if (std::memcmp(ctype, "IDAT", 4) == 0) {
            if (idat.size() + clen > (size_t{256} << 20)) return FG_ERR_TOO_LARGE;
            idat.insert(idat.end(), cdata, cdata + clen);
        } else if (std::memcmp(ctype, "IEND", 4) == 0) {
            saw_iend = true;
            break;
        }
        pos += size_t{clen} + 12u;
    }
    if (!saw_iend || idat.empty()) return FG_ERR_BAD_IMAGE;
    if (color_type == 3u && palette.empty()) return FG_ERR_BAD_IMAGE;

    uint32_t channels = 1u;
    if (color_type == 2u) channels = 3u;
    else if (color_type == 4u) channels = 2u;
    else if (color_type == 6u) channels = 4u;
    const uint32_t bpp = std::max(1u, (channels * bit_depth + 7u) / 8u);

    auto row_bytes_for = [&](uint32_t pw) -> size_t {
        const uint64_t bits = uint64_t{pw} * channels * bit_depth;
        return static_cast<size_t>((bits + 7u) / 8u);
    };

    static constexpr uint32_t kAdam7X0[7] = {0, 4, 0, 2, 0, 1, 0};
    static constexpr uint32_t kAdam7Y0[7] = {0, 0, 4, 0, 2, 0, 1};
    static constexpr uint32_t kAdam7DX[7] = {8, 8, 4, 4, 2, 2, 1};
    static constexpr uint32_t kAdam7DY[7] = {8, 8, 8, 4, 4, 2, 2};

    size_t raw_size = 0;
    if (interlace == 0u) {
        raw_size = (row_bytes_for(w) + 1u) * size_t{h};
    } else {
        for (int p = 0; p < 7; ++p) {
            if (w <= kAdam7X0[p] || h <= kAdam7Y0[p]) continue;
            const uint32_t pw = (w - kAdam7X0[p] + kAdam7DX[p] - 1u) / kAdam7DX[p];
            const uint32_t ph = (h - kAdam7Y0[p] + kAdam7DY[p] - 1u) / kAdam7DY[p];
            raw_size += (row_bytes_for(pw) + 1u) * size_t{ph};
        }
    }
    if (raw_size == 0 || raw_size > (size_t{512} << 20)) return FG_ERR_TOO_LARGE;

    std::vector<uint8_t> raw(raw_size);
    unsigned long dst_len = static_cast<unsigned long>(raw.size());
    const int zrc = zlib.uncompress(raw.data(), &dst_len, idat.data(),
                                    static_cast<unsigned long>(idat.size()));
    if (zrc != 0 || dst_len != raw_size) return FG_ERR_BAD_IMAGE;

    std::vector<uint8_t> straight_rgba(size_t{w} * size_t{h} * 4u, 0u);

    auto scale_sample = [&](uint32_t val, uint8_t bd) -> uint8_t {
        if (bd == 8u) return static_cast<uint8_t>(val);
        if (bd == 16u) return static_cast<uint8_t>(val >> 8);
        const uint32_t maxv = (1u << bd) - 1u;
        return static_cast<uint8_t>((val * 255u + maxv / 2u) / maxv);
    };

    auto decode_pass = [&](size_t& raw_off, uint32_t pw, uint32_t ph, uint32_t x0, uint32_t y0,
                           uint32_t dx, uint32_t dy) -> bool {
        const size_t rb = row_bytes_for(pw);
        std::vector<uint8_t> prev(rb, 0u);
        std::vector<uint8_t> cur(rb, 0u);
        for (uint32_t py = 0; py < ph; ++py) {
            if (raw_off + 1u + rb > raw.size()) return false;
            const uint8_t filt = raw[raw_off++];
            const uint8_t* src = raw.data() + raw_off;
            raw_off += rb;
            switch (filt) {
                case 0:
                    std::memcpy(cur.data(), src, rb);
                    break;
                case 1:
                    for (size_t i = 0; i < rb; ++i) {
                        const uint8_t a = i >= bpp ? cur[i - bpp] : 0u;
                        cur[i] = static_cast<uint8_t>(src[i] + a);
                    }
                    break;
                case 2:
                    for (size_t i = 0; i < rb; ++i) {
                        cur[i] = static_cast<uint8_t>(src[i] + prev[i]);
                    }
                    break;
                case 3:
                    for (size_t i = 0; i < rb; ++i) {
                        const uint8_t a = i >= bpp ? cur[i - bpp] : 0u;
                        cur[i] = static_cast<uint8_t>(src[i] + ((int{a} + int{prev[i]}) >> 1));
                    }
                    break;
                case 4:
                    for (size_t i = 0; i < rb; ++i) {
                        const uint8_t a = i >= bpp ? cur[i - bpp] : 0u;
                        const uint8_t b = prev[i];
                        const uint8_t c = i >= bpp ? prev[i - bpp] : 0u;
                        cur[i] = static_cast<uint8_t>(src[i] + paeth_predictor(a, b, c));
                    }
                    break;
                default:
                    return false;
            }
            const uint32_t dst_y = y0 + py * dy;
            for (uint32_t px = 0; px < pw; ++px) {
                const uint32_t dst_x = x0 + px * dx;
                uint8_t r = 0, g = 0, b = 0, a = 255;
                if (color_type == 6u) {
                    if (bit_depth == 8u) {
                        const uint8_t* p = cur.data() + px * 4u;
                        r = p[0]; g = p[1]; b = p[2]; a = p[3];
                    } else {
                        const uint8_t* p = cur.data() + px * 8u;
                        r = p[0]; g = p[2]; b = p[4]; a = p[6];
                    }
                } else if (color_type == 2u) {
                    if (bit_depth == 8u) {
                        const uint8_t* p = cur.data() + px * 3u;
                        r = p[0]; g = p[1]; b = p[2];
                        if (trns.size() >= 6 &&
                            r == trns[1] && g == trns[3] && b == trns[5]) a = 0;
                    } else {
                        const uint8_t* p = cur.data() + px * 6u;
                        const uint16_t r16 = read_be16(p), g16 = read_be16(p + 2), b16 = read_be16(p + 4);
                        r = static_cast<uint8_t>(r16 >> 8);
                        g = static_cast<uint8_t>(g16 >> 8);
                        b = static_cast<uint8_t>(b16 >> 8);
                        if (trns.size() >= 6 &&
                            r16 == read_be16(trns.data()) && g16 == read_be16(trns.data() + 2) &&
                            b16 == read_be16(trns.data() + 4)) a = 0;
                    }
                } else if (color_type == 0u) {
                    uint32_t v = 0;
                    if (bit_depth == 16u) {
                        v = read_be16(cur.data() + px * 2u);
                    } else if (bit_depth == 8u) {
                        v = cur[px];
                    } else {
                        const uint32_t ppb = 8u / bit_depth;
                        const uint32_t shift = (ppb - 1u - (px % ppb)) * bit_depth;
                        v = (cur[px / ppb] >> shift) & ((1u << bit_depth) - 1u);
                    }
                    const uint8_t gray = scale_sample(v, bit_depth);
                    r = g = b = gray;
                    if (trns.size() >= 2 && v == read_be16(trns.data())) a = 0;
                } else if (color_type == 4u) {
                    if (bit_depth == 8u) {
                        const uint8_t* p = cur.data() + px * 2u;
                        r = g = b = p[0]; a = p[1];
                    } else {
                        const uint8_t* p = cur.data() + px * 4u;
                        r = g = b = p[0]; a = p[2];
                    }
                } else if (color_type == 3u) {
                    uint32_t idx = 0;
                    if (bit_depth == 8u) {
                        idx = cur[px];
                    } else {
                        const uint32_t ppb = 8u / bit_depth;
                        const uint32_t shift = (ppb - 1u - (px % ppb)) * bit_depth;
                        idx = (cur[px / ppb] >> shift) & ((1u << bit_depth) - 1u);
                    }
                    if (idx * 3u + 2u >= palette.size()) return false;
                    r = palette[idx * 3u];
                    g = palette[idx * 3u + 1u];
                    b = palette[idx * 3u + 2u];
                    if (idx < trns.size()) a = trns[idx];
                }
                uint8_t* dst = straight_rgba.data() + (size_t{dst_y} * size_t{w} + size_t{dst_x}) * 4u;
                dst[0] = r; dst[1] = g; dst[2] = b; dst[3] = a;
            }
            std::swap(prev, cur);
        }
        return true;
    };

    size_t raw_off = 0;
    if (interlace == 0u) {
        if (!decode_pass(raw_off, w, h, 0, 0, 1, 1)) return FG_ERR_BAD_IMAGE;
    } else {
        for (int p = 0; p < 7; ++p) {
            if (w <= kAdam7X0[p] || h <= kAdam7Y0[p]) continue;
            const uint32_t pw = (w - kAdam7X0[p] + kAdam7DX[p] - 1u) / kAdam7DX[p];
            const uint32_t ph = (h - kAdam7Y0[p] + kAdam7DY[p] - 1u) / kAdam7DY[p];
            if (!decode_pass(raw_off, pw, ph, kAdam7X0[p], kAdam7Y0[p], kAdam7DX[p], kAdam7DY[p])) {
                return FG_ERR_BAD_IMAGE;
            }
        }
    }

    out_pbgra.resize(size_t{w} * size_t{h} * 4u);
    for (uint32_t y = 0; y < h; ++y) {
        rgba_row_to_pbgra(straight_rgba.data() + size_t{y} * w * 4u,
                          out_pbgra.data() + size_t{y} * w * 4u, w);
    }
    *out_w = w;
    *out_h = h;
    return FG_OK;
}

inline FgStatus encode_png_rgba(uint32_t width, uint32_t height, const uint8_t* rgba,
                                const ZlibFuncs& zlib, FgAllocFn alloc, void* user,
                                size_t* out_len) {
    if (!zlib.compress2) return FG_ERR_WIC;
    const size_t row_bytes = size_t{width} * 4u;
    const size_t raw_len = (row_bytes + 1u) * size_t{height};
    std::vector<uint8_t> raw(raw_len);
    for (uint32_t y = 0; y < height; ++y) {
        uint8_t* dst = raw.data() + size_t{y} * (row_bytes + 1u);
        const uint8_t* src = rgba + size_t{y} * row_bytes;
        // Filter type 1 (Sub) compresses flat UI regions very well.
        dst[0] = 1u;
        for (size_t i = 0; i < row_bytes; ++i) {
            const uint8_t left = i >= 4u ? src[i - 4u] : 0u;
            dst[1u + i] = static_cast<uint8_t>(src[i] - left);
        }
    }
    unsigned long comp_cap = static_cast<unsigned long>(raw_len + (raw_len >> 10) + 64u);
    std::vector<uint8_t> comp(comp_cap);
    const int zrc = zlib.compress2(comp.data(), &comp_cap, raw.data(),
                                   static_cast<unsigned long>(raw_len), 6);
    if (zrc != 0) return FG_ERR_WIC;
    comp.resize(static_cast<size_t>(comp_cap));

    std::vector<uint8_t> png;
    png.reserve(64u + comp.size());
    static constexpr uint8_t kSig[8] = {0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A};
    png.insert(png.end(), kSig, kSig + 8);

    auto append_chunk = [&](const char tag[4], const uint8_t* data, size_t dlen) {
        write_be32(png, static_cast<uint32_t>(dlen));
        const size_t start = png.size();
        png.insert(png.end(), reinterpret_cast<const uint8_t*>(tag),
                   reinterpret_cast<const uint8_t*>(tag) + 4);
        if (dlen > 0) png.insert(png.end(), data, data + dlen);
        write_be32(png, png_crc32(png.data() + start, dlen + 4u));
    };

    uint8_t ihdr[13];
    ihdr[0] = static_cast<uint8_t>((width >> 24) & 0xFFu);
    ihdr[1] = static_cast<uint8_t>((width >> 16) & 0xFFu);
    ihdr[2] = static_cast<uint8_t>((width >> 8) & 0xFFu);
    ihdr[3] = static_cast<uint8_t>(width & 0xFFu);
    ihdr[4] = static_cast<uint8_t>((height >> 24) & 0xFFu);
    ihdr[5] = static_cast<uint8_t>((height >> 16) & 0xFFu);
    ihdr[6] = static_cast<uint8_t>((height >> 8) & 0xFFu);
    ihdr[7] = static_cast<uint8_t>(height & 0xFFu);
    ihdr[8] = 8u;   // bit depth
    ihdr[9] = 6u;   // RGBA
    ihdr[10] = 0u;  // deflate
    ihdr[11] = 0u;  // adaptive filter
    ihdr[12] = 0u;  // non-interlaced
    append_chunk("IHDR", ihdr, 13);
    append_chunk("IDAT", comp.data(), comp.size());
    append_chunk("IEND", nullptr, 0);

    uint8_t* dst = alloc(user, png.size());
    if (!dst) return FG_ERR_OUT_OF_MEMORY;
    std::memcpy(dst, png.data(), png.size());
    *out_len = png.size();
    return FG_OK;
}

// ---- BMP Probe & Decode (BI_RGB, BI_BITFIELDS, BI_RLE8, BI_RLE4) ------------

inline bool is_bmp_signature(const uint8_t* bytes, size_t len) noexcept {
    return len >= 2 && bytes[0] == 'B' && bytes[1] == 'M';
}

inline FgStatus probe_bmp(const uint8_t* bytes, size_t len, uint32_t* out_w, uint32_t* out_h) {
    if (!is_bmp_signature(bytes, len)) return FG_ERR_UNSUPPORTED_IMAGE;
    if (len < 26) return FG_ERR_BAD_IMAGE;
    const uint32_t hdr_size = read_le32(bytes + 14);
    uint32_t w = 0, h = 0;
    if (hdr_size == 12u) {
        w = read_le16(bytes + 18);
        h = read_le16(bytes + 20);
    } else if (hdr_size >= 40u && len >= 14u + 40u) {
        const int32_t sw = read_le32s(bytes + 18);
        const int32_t sh = read_le32s(bytes + 22);
        if (sw <= 0 || sh == 0 || sh == INT32_MIN) return FG_ERR_BAD_IMAGE;
        w = static_cast<uint32_t>(sw);
        h = static_cast<uint32_t>(sh < 0 ? -sh : sh);
    } else {
        return FG_ERR_BAD_IMAGE;
    }
    if (w == 0u || h == 0u) return FG_ERR_BAD_IMAGE;
    if (image_dims_too_large(w, h)) return FG_ERR_TOO_LARGE;
    *out_w = w;
    *out_h = h;
    return FG_OK;
}

inline FgStatus decode_bmp(const uint8_t* bytes, size_t len, uint32_t* out_w, uint32_t* out_h,
                           std::vector<uint8_t>& out_pbgra) {
    uint32_t w = 0, h = 0;
    const FgStatus ps = probe_bmp(bytes, len, &w, &h);
    if (ps != FG_OK) return ps;

    const uint32_t pixel_off = read_le32(bytes + 10);
    const uint32_t hdr_size = read_le32(bytes + 14);
    if (pixel_off > len || 14u + hdr_size > len) return FG_ERR_BAD_IMAGE;

    bool bottom_up = true;
    uint16_t bpp = 0;
    uint32_t comp = 0;
    uint32_t clr_used = 0;
    uint32_t palette_entry_size = 4u;
    if (hdr_size == 12u) {
        bpp = read_le16(bytes + 24);
        palette_entry_size = 3u;
    } else {
        const int32_t sh = read_le32s(bytes + 22);
        bottom_up = sh > 0;
        bpp = read_le16(bytes + 28);
        comp = read_le32(bytes + 30);
        clr_used = read_le32(bytes + 46);
    }
    if (bpp != 1u && bpp != 4u && bpp != 8u && bpp != 16u && bpp != 24u && bpp != 32u) {
        return FG_ERR_BAD_IMAGE;
    }
    if (comp > 3u) return FG_ERR_BAD_IMAGE;

    std::vector<uint8_t> palette;
    if (bpp <= 8u) {
        const uint32_t max_entries = 1u << bpp;
        const uint32_t n = (clr_used > 0u && clr_used <= max_entries) ? clr_used : max_entries;
        const size_t pal_off = 14u + size_t{hdr_size};
        if (pal_off + size_t{n} * palette_entry_size > len) return FG_ERR_BAD_IMAGE;
        palette.resize(size_t{max_entries} * 4u, 0u);
        for (uint32_t i = 0; i < n; ++i) {
            const uint8_t* p = bytes + pal_off + size_t{i} * palette_entry_size;
            palette[i * 4u + 0u] = p[0];  // B
            palette[i * 4u + 1u] = p[1];  // G
            palette[i * 4u + 2u] = p[2];  // R
            palette[i * 4u + 3u] = 255u;  // A
        }
    }

    out_pbgra.assign(size_t{w} * size_t{h} * 4u, 0u);

    if (comp == 1u && bpp == 8u) {
        // BI_RLE8
        for (size_t i = 0; i < size_t{w} * size_t{h}; ++i) {
            out_pbgra[i * 4u + 3u] = 255u;
        }
        size_t pos = pixel_off;
        uint32_t x = 0, y = 0;
        while (pos + 2u <= len) {
            const uint8_t count = bytes[pos++];
            const uint8_t val = bytes[pos++];
            if (count > 0u) {
                if (y >= h) break;
                const uint32_t dst_y = bottom_up ? (h - 1u - y) : y;
                const uint8_t* c = palette.data() + size_t{val} * 4u;
                for (uint32_t k = 0; k < count && x < w; ++k, ++x) {
                    std::memcpy(out_pbgra.data() + (size_t{dst_y} * w + x) * 4u, c, 4);
                }
            } else if (val == 0u) {
                x = 0;
                ++y;
            } else if (val == 1u) {
                break;  // end of bitmap
            } else if (val == 2u) {
                if (pos + 2u > len) return FG_ERR_BAD_IMAGE;
                x += bytes[pos++];
                y += bytes[pos++];
            } else {
                const uint32_t abs_n = val;
                if (pos + abs_n > len) return FG_ERR_BAD_IMAGE;
                const uint32_t dst_y = (y < h) ? (bottom_up ? (h - 1u - y) : y) : 0u;
                for (uint32_t k = 0; k < abs_n; ++k) {
                    const uint8_t idx = bytes[pos++];
                    if (y < h && x < w) {
                        std::memcpy(out_pbgra.data() + (size_t{dst_y} * w + x) * 4u,
                                    palette.data() + size_t{idx} * 4u, 4);
                        ++x;
                    }
                }
                if (abs_n & 1u) {
                    if (pos < len) ++pos;
                }
            }
        }
        *out_w = w;
        *out_h = h;
        return FG_OK;
    }

    if (comp == 2u && bpp == 4u) {
        // BI_RLE4
        for (size_t i = 0; i < size_t{w} * size_t{h}; ++i) {
            out_pbgra[i * 4u + 3u] = 255u;
        }
        size_t pos = pixel_off;
        uint32_t x = 0, y = 0;
        while (pos + 2u <= len) {
            const uint8_t count = bytes[pos++];
            const uint8_t val = bytes[pos++];
            if (count > 0u) {
                if (y >= h) break;
                const uint32_t dst_y = bottom_up ? (h - 1u - y) : y;
                for (uint32_t k = 0; k < count && x < w; ++k, ++x) {
                    const uint8_t idx = (k & 1u) == 0u ? (val >> 4) : (val & 0x0Fu);
                    std::memcpy(out_pbgra.data() + (size_t{dst_y} * w + x) * 4u,
                                palette.data() + size_t{idx} * 4u, 4);
                }
            } else if (val == 0u) {
                x = 0; ++y;
            } else if (val == 1u) {
                break;
            } else if (val == 2u) {
                if (pos + 2u > len) return FG_ERR_BAD_IMAGE;
                x += bytes[pos++];
                y += bytes[pos++];
            } else {
                const uint32_t abs_n = val;
                const size_t byte_n = (abs_n + 1u) / 2u;
                if (pos + byte_n > len) return FG_ERR_BAD_IMAGE;
                const uint32_t dst_y = (y < h) ? (bottom_up ? (h - 1u - y) : y) : 0u;
                for (uint32_t k = 0; k < abs_n; ++k) {
                    const uint8_t b = bytes[pos + (k / 2u)];
                    const uint8_t idx = (k & 1u) == 0u ? (b >> 4) : (b & 0x0Fu);
                    if (y < h && x < w) {
                        std::memcpy(out_pbgra.data() + (size_t{dst_y} * w + x) * 4u,
                                    palette.data() + size_t{idx} * 4u, 4);
                        ++x;
                    }
                }
                pos += (byte_n + 1u) & ~size_t{1u};
            }
        }
        *out_w = w;
        *out_h = h;
        return FG_OK;
    }

    if (comp != 0u && comp != 3u) return FG_ERR_BAD_IMAGE;

    const size_t row_stride = ((size_t{w} * bpp + 31u) / 32u) * 4u;
    if (size_t{pixel_off} + row_stride * size_t{h} > len) return FG_ERR_BAD_IMAGE;

    uint32_t rmask = 0x00FF0000u, gmask = 0x0000FF00u, bmask = 0x000000FFu, amask = 0u;
    if (bpp == 16u && comp == 0u) {
        rmask = 0x7C00u; gmask = 0x03E0u; bmask = 0x001Fu; amask = 0u;
    } else if (comp == 3u && (bpp == 16u || bpp == 32u)) {
        const size_t mask_off = (hdr_size >= 52u) ? 54u : (14u + hdr_size);
        if (mask_off + 12u > len) return FG_ERR_BAD_IMAGE;
        rmask = read_le32(bytes + mask_off);
        gmask = read_le32(bytes + mask_off + 4u);
        bmask = read_le32(bytes + mask_off + 8u);
        if (hdr_size >= 56u && mask_off + 16u <= len) amask = read_le32(bytes + mask_off + 12u);
    }

    auto extract_masked = [](uint32_t px, uint32_t mask) -> uint8_t {
        if (mask == 0u) return 0u;
        uint32_t shift = 0;
        while (((mask >> shift) & 1u) == 0u) ++shift;
        const uint32_t maxv = mask >> shift;
        if (maxv == 0u) return 0u;
        const uint32_t v = (px & mask) >> shift;
        return static_cast<uint8_t>((v * 255u + maxv / 2u) / maxv);
    };

    for (uint32_t y = 0; y < h; ++y) {
        const uint32_t src_y = bottom_up ? (h - 1u - y) : y;
        const uint8_t* row = bytes + pixel_off + size_t{src_y} * row_stride;
        uint8_t* dst = out_pbgra.data() + size_t{y} * w * 4u;
        for (uint32_t x = 0; x < w; ++x) {
            if (bpp == 24u) {
                dst[x * 4u + 0u] = row[x * 3u + 0u];
                dst[x * 4u + 1u] = row[x * 3u + 1u];
                dst[x * 4u + 2u] = row[x * 3u + 2u];
                dst[x * 4u + 3u] = 255u;
            } else if (bpp == 32u) {
                if (comp == 3u) {
                    const uint32_t px = read_le32(row + x * 4u);
                    const uint8_t r = extract_masked(px, rmask);
                    const uint8_t g = extract_masked(px, gmask);
                    const uint8_t b = extract_masked(px, bmask);
                    const uint8_t a = amask ? extract_masked(px, amask) : 255u;
                    dst[x * 4u + 0u] = premultiply(b, a);
                    dst[x * 4u + 1u] = premultiply(g, a);
                    dst[x * 4u + 2u] = premultiply(r, a);
                    dst[x * 4u + 3u] = a;
                } else {
                    dst[x * 4u + 0u] = row[x * 4u + 0u];
                    dst[x * 4u + 1u] = row[x * 4u + 1u];
                    dst[x * 4u + 2u] = row[x * 4u + 2u];
                    dst[x * 4u + 3u] = 255u;
                }
            } else if (bpp == 16u) {
                const uint32_t px = read_le16(row + x * 2u);
                dst[x * 4u + 0u] = extract_masked(px, bmask);
                dst[x * 4u + 1u] = extract_masked(px, gmask);
                dst[x * 4u + 2u] = extract_masked(px, rmask);
                dst[x * 4u + 3u] = 255u;
            } else {
                const uint32_t ppb = 8u / bpp;
                const uint32_t shift = (ppb - 1u - (x % ppb)) * bpp;
                const uint32_t idx = (row[x / ppb] >> shift) & ((1u << bpp) - 1u);
                std::memcpy(dst + x * 4u, palette.data() + size_t{idx} * 4u, 4);
            }
        }
    }
    *out_w = w;
    *out_h = h;
    return FG_OK;
}

// ---- GIF Probe & First-Frame Decode (GIF87a / GIF89a) -----------------------

inline bool is_gif_signature(const uint8_t* bytes, size_t len) noexcept {
    return len >= 6 && (std::memcmp(bytes, "GIF87a", 6) == 0 || std::memcmp(bytes, "GIF89a", 6) == 0);
}

inline FgStatus probe_gif(const uint8_t* bytes, size_t len, uint32_t* out_w, uint32_t* out_h) {
    if (!is_gif_signature(bytes, len)) return FG_ERR_UNSUPPORTED_IMAGE;
    if (len < 13) return FG_ERR_BAD_IMAGE;
    const uint32_t w = read_le16(bytes + 6);
    const uint32_t h = read_le16(bytes + 8);
    if (w == 0u || h == 0u) return FG_ERR_BAD_IMAGE;
    if (image_dims_too_large(w, h)) return FG_ERR_TOO_LARGE;
    *out_w = w;
    *out_h = h;
    return FG_OK;
}

inline FgStatus decode_gif(const uint8_t* bytes, size_t len, uint32_t* out_w, uint32_t* out_h,
                           std::vector<uint8_t>& out_pbgra) {
    uint32_t canvas_w = 0, canvas_h = 0;
    const FgStatus ps = probe_gif(bytes, len, &canvas_w, &canvas_h);
    if (ps != FG_OK) return ps;

    const uint8_t packed = bytes[10];
    size_t pos = 13;
    std::vector<uint8_t> gct;
    if (packed & 0x80u) {
        const size_t gct_entries = size_t{1} << ((packed & 0x07u) + 1u);
        if (pos + gct_entries * 3u > len) return FG_ERR_BAD_IMAGE;
        gct.assign(bytes + pos, bytes + pos + gct_entries * 3u);
        pos += gct_entries * 3u;
    }

    bool has_trans = false;
    uint8_t trans_idx = 0;

    auto skip_subblocks = [&]() -> bool {
        while (pos < len) {
            const uint8_t sz = bytes[pos++];
            if (sz == 0u) return true;
            if (pos + sz > len) return false;
            pos += sz;
        }
        return false;
    };

    while (pos < len) {
        const uint8_t intro = bytes[pos++];
        if (intro == 0x3Bu) return FG_ERR_BAD_IMAGE;  // trailer before image
        if (intro == 0x21u) {
            if (pos >= len) return FG_ERR_BAD_IMAGE;
            const uint8_t label = bytes[pos++];
            if (label == 0xF9u) {
                if (pos + 6u > len || bytes[pos] != 4u) return FG_ERR_BAD_IMAGE;
                const uint8_t gce_flags = bytes[pos + 1u];
                has_trans = (gce_flags & 0x01u) != 0u;
                trans_idx = bytes[pos + 4u];
                pos += 6u;
                if (bytes[pos - 1u] != 0u) return FG_ERR_BAD_IMAGE;
            } else {
                if (!skip_subblocks()) return FG_ERR_BAD_IMAGE;
            }
            continue;
        }
        if (intro != 0x2Cu) return FG_ERR_BAD_IMAGE;

        if (pos + 9u > len) return FG_ERR_BAD_IMAGE;
        const uint32_t left = read_le16(bytes + pos);
        const uint32_t top = read_le16(bytes + pos + 2u);
        const uint32_t iw = read_le16(bytes + pos + 4u);
        const uint32_t ih = read_le16(bytes + pos + 6u);
        const uint8_t ipacked = bytes[pos + 8u];
        pos += 9u;
        if (iw == 0u || ih == 0u || left + iw > canvas_w || top + ih > canvas_h) {
            return FG_ERR_BAD_IMAGE;
        }

        const bool interlaced = (ipacked & 0x40u) != 0u;
        std::vector<uint8_t> lct;
        if (ipacked & 0x80u) {
            const size_t lct_entries = size_t{1} << ((ipacked & 0x07u) + 1u);
            if (pos + lct_entries * 3u > len) return FG_ERR_BAD_IMAGE;
            lct.assign(bytes + pos, bytes + pos + lct_entries * 3u);
            pos += lct_entries * 3u;
        }
        const std::vector<uint8_t>& ct = lct.empty() ? gct : lct;
        if (ct.empty() || pos >= len) return FG_ERR_BAD_IMAGE;

        const uint8_t min_code_size = bytes[pos++];
        if (min_code_size < 2u || min_code_size > 8u) return FG_ERR_BAD_IMAGE;

        std::vector<uint8_t> lzw_data;
        while (pos < len) {
            const uint8_t sz = bytes[pos++];
            if (sz == 0u) break;
            if (pos + sz > len) return FG_ERR_BAD_IMAGE;
            lzw_data.insert(lzw_data.end(), bytes + pos, bytes + pos + sz);
            pos += sz;
        }
        if (lzw_data.empty()) return FG_ERR_BAD_IMAGE;

        // LZW decompress
        const uint32_t clear_code = 1u << min_code_size;
        const uint32_t eoi_code = clear_code + 1u;
        uint32_t code_size = min_code_size + 1u;
        uint32_t next_code = eoi_code + 1u;

        std::array<int32_t, 4096> prefix{};
        std::array<uint8_t, 4096> suffix{};
        std::array<uint8_t, 4096> stack{};
        for (uint32_t i = 0; i < clear_code; ++i) {
            prefix[i] = -1;
            suffix[i] = static_cast<uint8_t>(i);
        }

        const size_t total_px = size_t{iw} * size_t{ih};
        std::vector<uint8_t> indices;
        indices.reserve(total_px);

        uint32_t bit_buf = 0;
        uint32_t bit_cnt = 0;
        size_t byte_pos = 0;
        int32_t prev_code = -1;
        uint8_t first_char = 0;

        while (indices.size() < total_px) {
            while (bit_cnt < code_size) {
                if (byte_pos >= lzw_data.size()) break;
                bit_buf |= uint32_t{lzw_data[byte_pos++]} << bit_cnt;
                bit_cnt += 8u;
            }
            if (bit_cnt < code_size) return FG_ERR_BAD_IMAGE;
            const uint32_t code = bit_buf & ((1u << code_size) - 1u);
            bit_buf >>= code_size;
            bit_cnt -= code_size;

            if (code == clear_code) {
                code_size = min_code_size + 1u;
                next_code = eoi_code + 1u;
                prev_code = -1;
                continue;
            }
            if (code == eoi_code) break;
            if (code > next_code || code >= 4096u) return FG_ERR_BAD_IMAGE;

            uint32_t cur = code;
            size_t sp = 0;
            if (cur == next_code) {
                if (prev_code < 0) return FG_ERR_BAD_IMAGE;
                stack[sp++] = first_char;
                cur = static_cast<uint32_t>(prev_code);
            }
            while (cur >= clear_code) {
                if (sp >= 4096u || prefix[cur] < 0) return FG_ERR_BAD_IMAGE;
                stack[sp++] = suffix[cur];
                cur = static_cast<uint32_t>(prefix[cur]);
            }
            first_char = suffix[cur];
            stack[sp++] = first_char;

            while (sp > 0u && indices.size() < total_px) {
                indices.push_back(stack[--sp]);
            }
            if (prev_code >= 0 && next_code < 4096u) {
                prefix[next_code] = prev_code;
                suffix[next_code] = first_char;
                ++next_code;
                if (next_code == (1u << code_size) && code_size < 12u) {
                    ++code_size;
                }
            }
            prev_code = static_cast<int32_t>(code);
        }
        if (indices.size() != total_px) return FG_ERR_BAD_IMAGE;

        out_pbgra.assign(size_t{canvas_w} * size_t{canvas_h} * 4u, 0u);
        const size_t ct_count = ct.size() / 3u;
        auto write_row = [&](uint32_t src_row, uint32_t dst_row) {
            for (uint32_t x = 0; x < iw; ++x) {
                const uint8_t idx = indices[size_t{src_row} * iw + x];
                if (has_trans && idx == trans_idx) continue;
                if (idx >= ct_count) continue;
                uint8_t* dst = out_pbgra.data() + (size_t{top + dst_row} * canvas_w + (left + x)) * 4u;
                dst[0] = ct[size_t{idx} * 3u + 2u];
                dst[1] = ct[size_t{idx} * 3u + 1u];
                dst[2] = ct[size_t{idx} * 3u + 0u];
                dst[3] = 255u;
            }
        };

        if (!interlaced) {
            for (uint32_t y = 0; y < ih; ++y) write_row(y, y);
        } else {
            static constexpr uint32_t kStart[4] = {0, 4, 2, 1};
            static constexpr uint32_t kStep[4] = {8, 8, 4, 2};
            uint32_t src_row = 0;
            for (int p = 0; p < 4; ++p) {
                for (uint32_t y = kStart[p]; y < ih; y += kStep[p]) {
                    write_row(src_row++, y);
                }
            }
        }
        *out_w = canvas_w;
        *out_h = canvas_h;
        return FG_OK;
    }
    return FG_ERR_BAD_IMAGE;
}

// ---- Premultiplied BGRA area-average downscaler -----------------------------

inline void scale_pbgra(const uint8_t* src, uint32_t sw, uint32_t sh, uint8_t* dst, uint32_t dw,
                        uint32_t dh) noexcept {
    const double sx = static_cast<double>(sw) / static_cast<double>(dw);
    const double sy = static_cast<double>(sh) / static_cast<double>(dh);
    for (uint32_t dy = 0; dy < dh; ++dy) {
        const double y0 = dy * sy;
        const double y1 = (dy + 1u) * sy;
        const uint32_t iy0 = static_cast<uint32_t>(std::floor(y0));
        const uint32_t iy1 = std::min(sh, static_cast<uint32_t>(std::ceil(y1)));
        for (uint32_t dx = 0; dx < dw; ++dx) {
            const double x0 = dx * sx;
            const double x1 = (dx + 1u) * sx;
            const uint32_t ix0 = static_cast<uint32_t>(std::floor(x0));
            const uint32_t ix1 = std::min(sw, static_cast<uint32_t>(std::ceil(x1)));
            double sum_b = 0.0, sum_g = 0.0, sum_r = 0.0, sum_a = 0.0, sum_w = 0.0;
            for (uint32_t y = iy0; y < iy1; ++y) {
                const double wy = std::min(y1, static_cast<double>(y + 1u)) -
                                  std::max(y0, static_cast<double>(y));
                const uint8_t* row = src + size_t{y} * sw * 4u;
                for (uint32_t x = ix0; x < ix1; ++x) {
                    const double wx = std::min(x1, static_cast<double>(x + 1u)) -
                                      std::max(x0, static_cast<double>(x));
                    const double w = wx * wy;
                    const uint8_t* p = row + x * 4u;
                    sum_b += p[0] * w;
                    sum_g += p[1] * w;
                    sum_r += p[2] * w;
                    sum_a += p[3] * w;
                    sum_w += w;
                }
            }
            uint8_t* out = dst + (size_t{dy} * dw + dx) * 4u;
            if (sum_w > 0.0) {
                const double inv = 1.0 / sum_w;
                const uint32_t a = static_cast<uint32_t>(std::clamp(std::lround(sum_a * inv), 0L, 255L));
                const uint32_t b = static_cast<uint32_t>(std::clamp(std::lround(sum_b * inv), 0L, static_cast<long>(a)));
                const uint32_t g = static_cast<uint32_t>(std::clamp(std::lround(sum_g * inv), 0L, static_cast<long>(a)));
                const uint32_t r = static_cast<uint32_t>(std::clamp(std::lround(sum_r * inv), 0L, static_cast<long>(a)));
                out[0] = static_cast<uint8_t>(b);
                out[1] = static_cast<uint8_t>(g);
                out[2] = static_cast<uint8_t>(r);
                out[3] = static_cast<uint8_t>(a);
            } else {
                out[0] = out[1] = out[2] = out[3] = 0u;
            }
        }
    }
}

// ---- Fast 3-pass separable box blur on single-channel alpha mask ------------

inline void box_blur_alpha(std::vector<uint8_t>& alpha, uint32_t w, uint32_t h, float sigma) {
    if (w == 0u || h == 0u || sigma <= 0.0f) return;
    const float clamped_sigma = std::min(sigma, 128.0f);
    const int radius = std::max(1, static_cast<int>(std::floor(clamped_sigma * 1.15f + 0.5f)));
    std::vector<uint8_t> tmp(size_t{w} * size_t{h}, 0u);
    const int diam = 2 * radius + 1;

    for (int pass = 0; pass < 3; ++pass) {
        // Horizontal
        for (uint32_t y = 0; y < h; ++y) {
            const uint8_t* row = alpha.data() + size_t{y} * w;
            uint8_t* dst = tmp.data() + size_t{y} * w;
            uint32_t sum = 0;
            for (int k = -radius; k <= radius; ++k) {
                const int x = std::clamp(k, 0, static_cast<int>(w) - 1);
                sum += row[x];
            }
            for (uint32_t x = 0; x < w; ++x) {
                dst[x] = static_cast<uint8_t>((sum + static_cast<uint32_t>(diam / 2)) /
                                              static_cast<uint32_t>(diam));
                const int old_x = std::clamp(static_cast<int>(x) - radius, 0, static_cast<int>(w) - 1);
                const int new_x = std::clamp(static_cast<int>(x) + radius + 1, 0, static_cast<int>(w) - 1);
                sum = sum - row[old_x] + row[new_x];
            }
        }
        // Vertical
        for (uint32_t x = 0; x < w; ++x) {
            uint32_t sum = 0;
            for (int k = -radius; k <= radius; ++k) {
                const int y = std::clamp(k, 0, static_cast<int>(h) - 1);
                sum += tmp[size_t{static_cast<uint32_t>(y)} * w + x];
            }
            for (uint32_t y = 0; y < h; ++y) {
                alpha[size_t{y} * w + x] = static_cast<uint8_t>(
                    (sum + static_cast<uint32_t>(diam / 2)) / static_cast<uint32_t>(diam));
                const int old_y = std::clamp(static_cast<int>(y) - radius, 0, static_cast<int>(h) - 1);
                const int new_y = std::clamp(static_cast<int>(y) + radius + 1, 0, static_cast<int>(h) - 1);
                sum = sum - tmp[size_t{static_cast<uint32_t>(old_y)} * w + x] +
                      tmp[size_t{static_cast<uint32_t>(new_y)} * w + x];
            }
        }
    }
}

// ---- SFNT table bounds check & WOFF1 unpacker -------------------------------

inline bool sfnt_offset_table_whole(const uint8_t* data, size_t size, size_t off) noexcept {
    if (off + 12u > size) return false;
    const uint32_t tag = read_be32(data + off);
    if (tag != 0x00010000u && tag != 0x4F54544Fu /* OTTO */ && tag != 0x74727565u /* true */) {
        return false;
    }
    const uint16_t num_tables = read_be16(data + off + 4u);
    if (num_tables == 0u) return false;
    if (off + 12u + size_t{num_tables} * 16u > size) return false;
    for (uint16_t i = 0; i < num_tables; ++i) {
        const uint8_t* rec = data + off + 12u + size_t{i} * 16u;
        const uint32_t toff = read_be32(rec + 8u);
        const uint32_t tlen = read_be32(rec + 12u);
        if (uint64_t{toff} + uint64_t{tlen} > size) return false;
    }
    return true;
}

inline bool sfnt_is_whole(const uint8_t* data, size_t size) noexcept {
    if (!data || size < 12u) return false;
    const uint32_t tag = read_be32(data);
    if (tag == 0x74746366u /* ttcf */) {
        if (size < 12u) return false;
        const uint32_t count = read_be32(data + 8u);
        if (count == 0u || count > 4096u) return false;
        if (12u + size_t{count} * 4u > size) return false;
        for (uint32_t i = 0; i < count; ++i) {
            const uint32_t foff = read_be32(data + 12u + size_t{i} * 4u);
            if (!sfnt_offset_table_whole(data, size, foff)) return false;
        }
        return true;
    }
    return sfnt_offset_table_whole(data, size, 0u);
}

inline FgStatus unpack_woff1(const uint8_t* bytes, size_t len, const ZlibFuncs& zlib,
                             std::vector<uint8_t>& out_sfnt) {
    if (len < 44u || std::memcmp(bytes, "wOFF", 4) != 0) return FG_ERR_BAD_FONT;
    const uint32_t flavor = read_be32(bytes + 4u);
    const uint32_t length = read_be32(bytes + 8u);
    const uint16_t num_tables = read_be16(bytes + 12u);
    const uint32_t total_sfnt = read_be32(bytes + 16u);
    if (length != len || num_tables == 0u) return FG_ERR_BAD_FONT;
    if (total_sfnt > FG_MAX_FONT_BYTES) return FG_ERR_TOO_LARGE;
    if (44u + size_t{num_tables} * 20u > len) return FG_ERR_BAD_FONT;
    if (!zlib.uncompress) return FG_ERR_BAD_FONT;

    uint16_t entry_sel = 0;
    uint16_t search_range = 16u;
    while (static_cast<uint32_t>(search_range) * 2u <= static_cast<uint32_t>(num_tables) * 16u) {
        search_range *= 2u;
        ++entry_sel;
    }
    const uint16_t range_shift = static_cast<uint16_t>(num_tables * 16u - search_range);

    const size_t header_end = 12u + size_t{num_tables} * 16u;
    if (total_sfnt < header_end) return FG_ERR_BAD_FONT;
    out_sfnt.assign(header_end, 0u);
    // Offset table
    auto put16 = [&](size_t off, uint16_t v) {
        out_sfnt[off] = static_cast<uint8_t>(v >> 8);
        out_sfnt[off + 1u] = static_cast<uint8_t>(v & 0xFFu);
    };
    auto put32 = [&](size_t off, uint32_t v) {
        out_sfnt[off] = static_cast<uint8_t>(v >> 24);
        out_sfnt[off + 1u] = static_cast<uint8_t>((v >> 16) & 0xFFu);
        out_sfnt[off + 2u] = static_cast<uint8_t>((v >> 8) & 0xFFu);
        out_sfnt[off + 3u] = static_cast<uint8_t>(v & 0xFFu);
    };
    put32(0, flavor);
    put16(4, num_tables);
    put16(6, search_range);
    put16(8, entry_sel);
    put16(10, range_shift);

    for (uint16_t i = 0; i < num_tables; ++i) {
        const uint8_t* wrec = bytes + 44u + size_t{i} * 20u;
        const uint32_t tag = read_be32(wrec);
        const uint32_t offset = read_be32(wrec + 4u);
        const uint32_t comp_len = read_be32(wrec + 8u);
        const uint32_t orig_len = read_be32(wrec + 12u);
        const uint32_t orig_csum = read_be32(wrec + 16u);
        if (comp_len > orig_len || uint64_t{offset} + uint64_t{comp_len} > len) {
            return FG_ERR_BAD_FONT;
        }
        const size_t dst_off = out_sfnt.size();
        const size_t padded = (size_t{orig_len} + 3u) & ~size_t{3u};
        if (dst_off + padded > FG_MAX_FONT_BYTES) return FG_ERR_TOO_LARGE;
        out_sfnt.resize(dst_off + padded, 0u);
        if (comp_len == orig_len) {
            std::memcpy(out_sfnt.data() + dst_off, bytes + offset, orig_len);
        } else {
            unsigned long ulen = orig_len;
            const int rc = zlib.uncompress(out_sfnt.data() + dst_off, &ulen, bytes + offset, comp_len);
            if (rc != 0 || ulen != orig_len) return FG_ERR_BAD_FONT;
        }
        const size_t trec = 12u + size_t{i} * 16u;
        put32(trec + 0u, tag);
        put32(trec + 4u, orig_csum);
        put32(trec + 8u, static_cast<uint32_t>(dst_off));
        put32(trec + 12u, orig_len);
    }
    return sfnt_is_whole(out_sfnt.data(), out_sfnt.size()) ? FG_OK : FG_ERR_BAD_FONT;
}

}  // namespace fg_unix

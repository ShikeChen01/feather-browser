// Ad/tracker request matcher.
//
// Runs once for every network request a page makes, so it is written for
// zero heap allocations per lookup and minimal memory footprint: all blocked
// domain strings live packed inside a single contiguous byte arena indexed by
// an open-addressed FNV-1a 64-bit hash table (no per-entry std::string or
// hash-node heap allocations).

#include "feather_native.h"

#include <cstdint>
#include <cstring>
#include <string_view>
#include <vector>

namespace {

constexpr size_t kMaxHost = 253;  // longest legal DNS name

struct Slot {
    uint64_t hash = 0;    // 0 == empty slot (non-zero sentinel guaranteed)
    uint32_t offset = 0;  // byte offset inside `arena`
    uint32_t len = 0;     // byte length inside `arena`
};

uint64_t fnv1a_64(const char* data, size_t len) noexcept {
    uint64_t h = 14695981039346656037ULL;
    for (size_t i = 0; i < len; ++i) {
        h ^= static_cast<unsigned char>(data[i]);
        h *= 1099511628211ULL;
    }
    return (h == 0) ? 1ULL : h;
}

class FlatDomainSet {
public:
    size_t size() const noexcept { return count_; }
    bool empty() const noexcept { return count_ == 0; }

    void reserve_additional(size_t extra_domains, size_t extra_bytes) {
        if (extra_bytes > 0) {
            arena_.reserve(arena_.size() + extra_bytes);
        }
        size_t need_slots = 16;
        const size_t target = (count_ + extra_domains) * 2;
        while (need_slots < target) need_slots <<= 1;
        if (need_slots > slots_.size()) {
            rehash(need_slots);
        }
    }

    bool insert(const char* data, size_t len) {
        if (len == 0 || len > kMaxHost) return false;
        if (slots_.empty()) {
            rehash(256);
        } else if ((count_ + 1) * 10 >= slots_.size() * 7) {
            rehash(slots_.size() * 2);
        }

        const uint64_t h = fnv1a_64(data, len);
        const size_t mask = slots_.size() - 1;
        size_t idx = static_cast<size_t>(h) & mask;
        while (true) {
            Slot& slot = slots_[idx];
            if (slot.hash == 0) {
                const uint32_t off = static_cast<uint32_t>(arena_.size());
                arena_.insert(arena_.end(), data, data + len);
                slot.hash = h;
                slot.offset = off;
                slot.len = static_cast<uint32_t>(len);
                ++count_;
                return true;
            }
            if (slot.hash == h && slot.len == len &&
                std::memcmp(arena_.data() + slot.offset, data, len) == 0) {
                return false;
            }
            idx = (idx + 1) & mask;
        }
    }

    bool contains(std::string_view key) const noexcept {
        if (count_ == 0 || slots_.empty()) return false;
        const uint64_t h = fnv1a_64(key.data(), key.size());
        const size_t mask = slots_.size() - 1;
        size_t idx = static_cast<size_t>(h) & mask;
        const char* base = arena_.data();
        while (true) {
            const Slot& slot = slots_[idx];
            if (slot.hash == 0) return false;
            if (slot.hash == h && slot.len == key.size() &&
                std::memcmp(base + slot.offset, key.data(), key.size()) == 0) {
                return true;
            }
            idx = (idx + 1) & mask;
        }
    }

private:
    void rehash(size_t new_cap) {
        std::vector<Slot> next(new_cap);
        const size_t mask = new_cap - 1;
        for (const Slot& s : slots_) {
            if (s.hash == 0) continue;
            size_t idx = static_cast<size_t>(s.hash) & mask;
            while (next[idx].hash != 0) idx = (idx + 1) & mask;
            next[idx] = s;
        }
        slots_.swap(next);
    }

    std::vector<char> arena_;
    std::vector<Slot> slots_;
    size_t count_ = 0;
};

FlatDomainSet& domains() {
    static FlatDomainSet set;
    return set;
}

bool is_host_char(char c) noexcept {
    return (c >= 'a' && c <= 'z') || (c >= '0' && c <= '9') || c == '-' || c == '.' || c == '_';
}

char lower(char c) noexcept {
    return (c >= 'A' && c <= 'Z') ? static_cast<char>(c - 'A' + 'a') : c;
}

// Takes one whitespace-separated token and stores it if it is a plain domain.
bool add_token(std::string_view token) {
    while (!token.empty() && token.back() == '.') token.remove_suffix(1);
    if (token.size() < 4 || token.size() > kMaxHost) return false;
    if (token.find('.') == std::string_view::npos) return false;  // "localhost", junk

    char buf[kMaxHost];
    bool has_letter = false;
    for (size_t i = 0; i < token.size(); ++i) {
        char c = lower(token[i]);
        if (!is_host_char(c)) return false;
        if (c >= 'a' && c <= 'z') has_letter = true;
        buf[i] = c;
    }
    if (!has_letter) return false;  // an IP address such as 0.0.0.0
    return domains().insert(buf, token.size());
}

}  // namespace

extern "C" size_t feather_blocker_load(const char* data, size_t len) {
    if (!data || len == 0) return 0;

    // Pre-size once based on newline count to avoid repeated arena/table growth.
    size_t est_lines = 1;
    for (size_t i = 0; i < len; ++i) {
        if (data[i] == '\n') ++est_lines;
    }
    domains().reserve_additional(est_lines, len);

    std::string_view text(data, len);
    size_t added = 0;

    while (!text.empty()) {
        size_t end = text.find('\n');
        std::string_view line = text.substr(0, end);
        text = (end == std::string_view::npos) ? std::string_view{} : text.substr(end + 1);

        size_t comment = line.find('#');
        if (comment != std::string_view::npos) line = line.substr(0, comment);

        // A hosts line is "<ip> <domain>"; a plain list is just "<domain>".
        // Either way the last token on the line is the domain.
        std::string_view last;
        size_t pos = 0;
        while (pos < line.size()) {
            while (pos < line.size() && (line[pos] == ' ' || line[pos] == '\t' || line[pos] == '\r')) ++pos;
            size_t start = pos;
            while (pos < line.size() && line[pos] != ' ' && line[pos] != '\t' && line[pos] != '\r') ++pos;
            if (pos > start) last = line.substr(start, pos - start);
        }
        if (!last.empty() && add_token(last)) ++added;
    }
    return added;
}

extern "C" size_t feather_blocker_count(void) {
    return domains().size();
}

extern "C" int feather_blocker_match_url(const wchar_t* url) {
    if (!url || domains().empty()) return 0;

    // Find "://", then the authority runs up to the next '/', '?' or '#'.
    const wchar_t* p = url;
    while (*p && *p != L':' && *p != L'/' && *p != L'?' && *p != L'#') ++p;
    if (p[0] != L':' || p[1] != L'/' || p[2] != L'/') return 0;
    const wchar_t* host = p + 3;

    const wchar_t* end = host;
    while (*end && *end != L'/' && *end != L'?' && *end != L'#') ++end;

    // Skip "user:password@".
    for (const wchar_t* q = host; q < end; ++q) {
        if (*q == L'@') host = q + 1;
    }
    // Drop ":port". IPv6 literals ("[::1]") are never in the set.
    if (host < end && *host == L'[') return 0;
    for (const wchar_t* q = host; q < end; ++q) {
        if (*q == L':') {
            end = q;
            break;
        }
    }
    while (end > host && end[-1] == L'.') --end;

    size_t len = static_cast<size_t>(end - host);
    if (len == 0 || len > kMaxHost) return 0;

    char buffer[kMaxHost];
    for (size_t i = 0; i < len; ++i) {
        wchar_t c = host[i];
        if (c > 0x7f) return 0;  // non-ASCII hosts arrive punycoded; anything else is not ours
        buffer[i] = lower(static_cast<char>(c));
    }

    // Test the host and each parent domain: a.b.example.com, b.example.com,
    // example.com. The bare top-level label is never tested.
    std::string_view name(buffer, len);
    const auto& set = domains();
    while (true) {
        if (set.contains(name)) return 1;
        size_t dot = name.find('.');
        if (dot == std::string_view::npos) return 0;
        name.remove_prefix(dot + 1);
        if (name.find('.') == std::string_view::npos) return 0;
    }
}

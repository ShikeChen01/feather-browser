// Ad/tracker request matcher.
//
// Runs once for every network request a page makes, so it is written to do
// no heap allocation per lookup: the host is lower-cased into a stack buffer
// and probed against the set through string_view.

#include "feather_native.h"

#include <string>
#include <string_view>
#include <unordered_set>

namespace {

struct ViewHash {
    using is_transparent = void;
    size_t operator()(std::string_view text) const noexcept {
        return std::hash<std::string_view>{}(text);
    }
};

std::unordered_set<std::string, ViewHash, std::equal_to<>>& domains() {
    static std::unordered_set<std::string, ViewHash, std::equal_to<>> set;
    return set;
}

constexpr size_t kMaxHost = 253;  // longest legal DNS name

bool is_host_char(char c) {
    return (c >= 'a' && c <= 'z') || (c >= '0' && c <= '9') || c == '-' || c == '.' || c == '_';
}

char lower(char c) {
    return (c >= 'A' && c <= 'Z') ? static_cast<char>(c - 'A' + 'a') : c;
}

// Takes one whitespace-separated token and stores it if it is a plain domain.
bool add_token(std::string_view token) {
    while (!token.empty() && token.back() == '.') token.remove_suffix(1);
    if (token.size() < 4 || token.size() > kMaxHost) return false;
    if (token.find('.') == std::string_view::npos) return false;  // "localhost", junk

    std::string domain;
    domain.reserve(token.size());
    bool has_letter = false;
    for (char raw : token) {
        char c = lower(raw);
        if (!is_host_char(c)) return false;
        if (c >= 'a' && c <= 'z') has_letter = true;
        domain.push_back(c);
    }
    if (!has_letter) return false;  // an IP address such as 0.0.0.0
    return domains().insert(std::move(domain)).second;
}

}  // namespace

extern "C" size_t feather_blocker_load(const char* data, size_t len) {
    if (!data) return 0;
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
        if (set.find(name) != set.end()) return 1;
        size_t dot = name.find('.');
        if (dot == std::string_view::npos) return 0;
        name.remove_prefix(dot + 1);
        if (name.find('.') == std::string_view::npos) return 0;
    }
}

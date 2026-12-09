// The process-wide font cache: one DirectWrite factory and system font
// collection for every thread, loaded font files shared by content, library
// snapshots shared while alive, and matched faces and text formats shared by
// every font made from the same description.
//
// Loaded files. A file is known by the SHA-256 of its bytes, their length and
// the partition its library is in, so two libraries, or one library under
// two @font-face rules, that add the same bytes share one copy. DirectWrite
// reads a file through the cache's own loader and stream (`Loader`,
// `Stream`) instead of an in-memory loader, which would copy the bytes once
// more. TrueType and OpenType files are read in place. WOFF and WOFF2 files
// are kept packed until DirectWrite first opens them to shape text, then
// unpacked once, and only the unpacked copy is kept: faces nobody draws with
// cost their packed size, and no file is ever held twice.
//
// Lifetimes. Libraries hold their files through sources; snapshots hold
// sources; fonts hold snapshots through their entries. A file nobody holds
// stays in the cache for the next page while the unused files together are
// under the budget (fg_font_cache_set_budget), least recently used first out.
// Text formats of installed fonts stay up to a fixed number when unused;
// those of loaded fonts go with their last font, so that a library's files
// are given back as soon as nothing uses them.
//
// Threads. One lock guards the tables. DirectWrite calls the loader on any
// thread and while the lock is held (when a file is parsed), so the loader
// takes a second lock of its own and never the first. The DirectWrite objects
// handed out (factory, collections, fonts, formats) are only read once made,
// which DirectWrite allows from any thread.

#include "common.h"

#include <bcrypt.h>

#include <algorithm>
#include <array>
#include <atomic>
#include <climits>
#include <cwchar>
#include <mutex>
#include <unordered_map>

namespace {

// ---- File bytes, and the streams DirectWrite reads them through -----------

std::atomic<uint64_t> g_unpacked_bytes{0};
std::atomic<uint64_t> g_unpacks{0};

// The bytes of one distinct font file. A TrueType or OpenType file is read
// where it is. A packed one (WOFF, WOFF2) is kept packed until DirectWrite
// first opens it to shape text; then it is unpacked once, and from then on
// only the unpacked copy is kept (the packed bytes can no longer be needed).
struct FileData {
    DWRITE_CONTAINER_TYPE container = DWRITE_CONTAINER_TYPE_UNKNOWN;
    ComPtr<IDWriteFactory5> factory;

    SRWLOCK lock = SRWLOCK_INIT;
    std::vector<uint8_t> bytes;  // as given; emptied once a packed file is unpacked
    uint32_t open = 0;           // streams open on it
    bool checking = false;       // the cache is checking it: keep the packed bytes
    // DirectWrite's unpacked copy of a packed file.
    ComPtr<IDWriteFontFileStream> unpacked;
    const void* unpacked_data = nullptr;
    void* fragment = nullptr;
    UINT64 unpacked_size = 0;
    bool too_large = false;  // unpacked, it would be over FG_MAX_FONT_BYTES
    // What it holds now, readable without the lock.
    std::atomic<uint64_t> held{0};

    FileData() = default;
    FileData(const FileData&) = delete;
    FileData& operator=(const FileData&) = delete;
    ~FileData() { drop_unpacked(); }

    void drop_unpacked() {
        if (!unpacked) return;
        unpacked->ReleaseFileFragment(fragment);
        unpacked.Reset();
        g_unpacked_bytes -= unpacked_size;
        unpacked_data = nullptr;
        fragment = nullptr;
        unpacked_size = 0;
        held = bytes.size();
    }

    // Opens the file for reading: where its sfnt bytes are, and how many.
    HRESULT open_file(const void** data, UINT64* size) {
        AcquireSRWLockExclusive(&lock);
        HRESULT hr = S_OK;
        if (container == DWRITE_CONTAINER_TYPE_UNKNOWN) {
            *data = bytes.data();
            *size = bytes.size();
        } else {
            if (!unpacked) hr = unpack();
            if (SUCCEEDED(hr) && !checking && !bytes.empty()) {
                // In use: the unpacked copy is what stays.
                std::vector<uint8_t>().swap(bytes);
                held = unpacked_size;
            }
            *data = unpacked_data;
            *size = unpacked_size;
        }
        if (SUCCEEDED(hr)) ++open;
        ReleaseSRWLockExclusive(&lock);
        return hr;
    }

    void close_file() {
        AcquireSRWLockExclusive(&lock);
        if (open > 0) --open;
        ReleaseSRWLockExclusive(&lock);
    }

    // After the check: a packed file goes back to its packed size, since
    // nothing may ever shape text with it.
    void checked() {
        AcquireSRWLockExclusive(&lock);
        checking = false;
        if (open == 0 && !bytes.empty()) drop_unpacked();
        ReleaseSRWLockExclusive(&lock);
    }

private:
    HRESULT unpack() {
        if (bytes.empty()) return DWRITE_E_FILEFORMAT;
        ComPtr<IDWriteFontFileStream> stream;
        HRESULT hr = factory->UnpackFontFile(container, bytes.data(),
                                             static_cast<UINT32>(bytes.size()), &stream);
        if (FAILED(hr)) return hr;
        if (!stream) return DWRITE_E_FILEFORMAT;
        UINT64 whole = 0;
        hr = stream->GetFileSize(&whole);
        if (FAILED(hr)) return hr;
        if (whole == 0) return DWRITE_E_FILEFORMAT;
        if (whole > FG_MAX_FONT_BYTES) {
            too_large = true;
            return E_INVALIDARG;
        }
        const void* start = nullptr;
        void* context = nullptr;
        hr = stream->ReadFileFragment(&start, 0, whole, &context);
        if (FAILED(hr)) return hr;
        if (!start) return DWRITE_E_FILEFORMAT;
        unpacked = std::move(stream);
        unpacked_data = start;
        fragment = context;
        unpacked_size = whole;
        held = bytes.size() + whole;
        g_unpacked_bytes += whole;
        ++g_unpacks;
        return S_OK;
    }
};

// One open stream on a file. The bytes stay where they are until it closes.
class Stream final : public IDWriteFontFileStream {
public:
    static HRESULT open(std::shared_ptr<FileData> data, Stream** out) {
        *out = nullptr;
        const void* bytes = nullptr;
        UINT64 size = 0;
        const HRESULT hr = data->open_file(&bytes, &size);
        if (FAILED(hr)) return hr;
        auto* stream = new (std::nothrow) Stream(std::move(data), bytes, size);
        if (!stream) {
            // The constructor did not run, so `data` is still ours.
            data->close_file();
            return E_OUTOFMEMORY;
        }
        *out = stream;
        return S_OK;
    }

    const void* bytes() const { return bytes_; }
    UINT64 size() const { return size_; }

    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID iid, void** out) override {
        if (!out) return E_POINTER;
        if (iid == __uuidof(IUnknown) || iid == __uuidof(IDWriteFontFileStream)) {
            *out = static_cast<IDWriteFontFileStream*>(this);
            AddRef();
            return S_OK;
        }
        *out = nullptr;
        return E_NOINTERFACE;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return ++refs_; }
    ULONG STDMETHODCALLTYPE Release() override {
        const ULONG left = --refs_;
        if (left == 0) delete this;
        return left;
    }

    HRESULT STDMETHODCALLTYPE ReadFileFragment(const void** start, UINT64 offset, UINT64 size,
                                               void** context) override {
        if (!start || !context) return E_POINTER;
        *start = nullptr;
        *context = nullptr;
        if (offset > size_ || size > size_ - offset) return E_FAIL;
        *start = static_cast<const uint8_t*>(bytes_) + offset;
        return S_OK;
    }
    void STDMETHODCALLTYPE ReleaseFileFragment(void*) override {}
    HRESULT STDMETHODCALLTYPE GetFileSize(UINT64* size) override {
        if (!size) return E_POINTER;
        *size = size_;
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE GetLastWriteTime(UINT64* time) override {
        // Files are never rewritten: a file id always names the same bytes.
        if (!time) return E_POINTER;
        *time = 0;
        return S_OK;
    }

private:
    Stream(std::shared_ptr<FileData> data, const void* bytes, UINT64 size)
        : data_(std::move(data)), bytes_(bytes), size_(size) {}
    ~Stream() { data_->close_file(); }

    std::atomic<ULONG> refs_{1};
    std::shared_ptr<FileData> data_;
    const void* bytes_;
    UINT64 size_;
};

// The ids the loader knows, guarded by a lock of their own (see the top).
SRWLOCK g_ids_lock = SRWLOCK_INIT;
std::unordered_map<uint64_t, std::weak_ptr<FileData>>* g_ids = nullptr;

void forget_id(uint64_t id) {
    AcquireSRWLockExclusive(&g_ids_lock);
    if (g_ids) g_ids->erase(id);
    ReleaseSRWLockExclusive(&g_ids_lock);
}

// Gives DirectWrite a stream for a file key: the 8-byte id of a cached file.
class Loader final : public IDWriteFontFileLoader {
public:
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID iid, void** out) override {
        if (!out) return E_POINTER;
        if (iid == __uuidof(IUnknown) || iid == __uuidof(IDWriteFontFileLoader)) {
            *out = static_cast<IDWriteFontFileLoader*>(this);
            AddRef();
            return S_OK;
        }
        *out = nullptr;
        return E_NOINTERFACE;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return ++refs_; }
    ULONG STDMETHODCALLTYPE Release() override {
        const ULONG left = --refs_;
        if (left == 0) delete this;
        return left;
    }

    HRESULT STDMETHODCALLTYPE CreateStreamFromKey(const void* key, UINT32 key_size,
                                                  IDWriteFontFileStream** out) override {
        if (!out) return E_POINTER;
        *out = nullptr;
        if (!key || key_size != sizeof(uint64_t)) return E_INVALIDARG;
        uint64_t id = 0;
        memcpy(&id, key, sizeof id);
        std::shared_ptr<FileData> data;
        AcquireSRWLockShared(&g_ids_lock);
        if (g_ids) {
            const auto found = g_ids->find(id);
            if (found != g_ids->end()) data = found->second.lock();
        }
        ReleaseSRWLockShared(&g_ids_lock);
        // A file the cache has let go of: DirectWrite only asks for it if it
        // kept a reference somewhere, and then gets an error, not other bytes.
        if (!data) return DWRITE_E_FILENOTFOUND;
        try {
            Stream* stream = nullptr;
            const HRESULT hr = Stream::open(std::move(data), &stream);
            if (FAILED(hr)) return hr;
            *out = stream;
            return S_OK;
        } catch (...) {
            return E_OUTOFMEMORY;
        }
    }

private:
    std::atomic<ULONG> refs_{1};
};

using Digest = std::array<uint8_t, 32>;

// SHA-256 of the bytes, so that a file is known by its content without
// keeping (or comparing) its bytes: a packed file's bytes go once it is
// unpacked. BCrypt is Windows' own; nothing is linked in for this.
bool digest_of(const uint8_t* p, size_t n, Digest* out) {
    if (n > ULONG_MAX) return false;
    return BCRYPT_SUCCESS(BCryptHash(BCRYPT_SHA256_ALG_HANDLE, nullptr, 0,
                                     const_cast<PUCHAR>(p), static_cast<ULONG>(n), out->data(),
                                     static_cast<ULONG>(out->size())));
}

uint64_t bucket_of(const Digest& digest) {
    uint64_t bucket = 0;
    memcpy(&bucket, digest.data(), sizeof bucket);
    return bucket;
}

// Unused text formats of installed fonts kept for the next page, and unused
// matched faces (a face is a family lookup, kept for every size).
constexpr size_t kUnusedFormats = 256;
constexpr size_t kUnusedFaces = 128;
constexpr uint64_t kDefaultFileBudget = uint64_t{8} << 20;

}  // namespace

namespace fg {

struct FontFile {
    uint64_t id = 0;
    Digest digest{};   // of the bytes as given
    size_t size = 0;   // how many there were
    std::string partition;
    std::shared_ptr<FileData> data;
    ComPtr<IDWriteFontFile> file;  // the cache's loader and `id`
    ComPtr<IDWriteFontSet> set;    // its faces under their own properties
    std::vector<LoadedFace> faces;
    uint64_t last_used = 0;

    FontFile() = default;
    FontFile(const FontFile&) = delete;
    FontFile& operator=(const FontFile&) = delete;
    ~FontFile() {
        set.Reset();
        file.Reset();
        if (id) forget_id(id);
    }
};

// A family lookup: the face a description gets in a library snapshot or the
// system, for every size.
struct FaceEntry {
    std::string key;
    std::shared_ptr<FontSnapshot> library;  // part of the key, so held
    Matched match;
    std::wstring name;   // the family's display name, for text formats
    std::string family;  // the same, UTF-8
    uint64_t last_used = 0;
};

// A face at one size.
struct FormatEntry {
    std::string key;
    std::shared_ptr<FaceEntry> face;
    ComPtr<IDWriteTextFormat> format;  // null for size 0
    FgFontMetrics metrics{};
    uint64_t last_used = 0;
};

}  // namespace fg

namespace {

struct Cache {
    uint32_t refs = 0;
    ComPtr<IDWriteFactory5> factory;
    ComPtr<IDWriteFontCollection> system;
    ComPtr<IDWriteGdiInterop> gdi;
    ComPtr<Loader> loader;  // registered with `factory`
    uint64_t next_id = 1;
    uint64_t tick = 0;

    std::unordered_multimap<uint64_t, std::shared_ptr<fg::FontFile>> files;  // by digest
    std::unordered_map<std::string, std::weak_ptr<fg::FontSnapshot>> snapshots;
    std::unordered_map<std::string, std::shared_ptr<fg::FaceEntry>> faces;
    std::unordered_map<std::string, std::shared_ptr<fg::FormatEntry>> formats;

    FgFontCacheStats stats{};
};

std::mutex g_lock;
Cache* g_cache = nullptr;
uint64_t g_file_budget = kDefaultFileBudget;
uint64_t g_glyph_budget = FG_DEFAULT_GLYPH_BUDGET;

void destroy(Cache* cache) {
    // Entries first: they hold DirectWrite objects made from the factory.
    cache->formats.clear();
    cache->faces.clear();
    cache->snapshots.clear();
    cache->files.clear();
    if (cache->loader) cache->factory->UnregisterFontFileLoader(cache->loader.Get());
    cache->loader.Reset();
    cache->gdi.Reset();
    cache->system.Reset();
    cache->factory.Reset();
    delete cache;
}

// Lets go of unused files, least recently used first, until the unused ones
// are within the budget.
void trim_files(Cache& cache, uint64_t budget) {
    for (;;) {
        uint64_t unused = 0;
        auto oldest = cache.files.end();
        for (auto it = cache.files.begin(); it != cache.files.end(); ++it) {
            if (it->second.use_count() != 1) continue;
            unused += it->second->data->held;
            if (oldest == cache.files.end() || it->second->last_used < oldest->second->last_used) {
                oldest = it;
            }
        }
        if (oldest == cache.files.end() || unused <= budget) return;
        cache.files.erase(oldest);
        ++cache.stats.file_evictions;
    }
}

// Lets go of the oldest unused entries beyond `keep`, in a table whose
// entries are unused when only the table holds them.
template <typename Table>
void trim_table(Table& table, size_t keep, uint64_t* evictions) {
    std::vector<typename Table::iterator> unused;
    for (auto it = table.begin(); it != table.end(); ++it) {
        if (it->second.use_count() == 1) unused.push_back(it);
    }
    if (unused.size() <= keep) return;
    std::sort(unused.begin(), unused.end(), [](const auto& a, const auto& b) {
        return a->second->last_used < b->second->last_used;
    });
    const size_t drop = unused.size() - keep;
    for (size_t i = 0; i < drop; ++i) {
        table.erase(unused[i]);
        ++*evictions;
    }
}

void trim_entries(Cache& cache, size_t formats, size_t faces) {
    trim_table(cache.formats, formats, &cache.stats.format_evictions);
    trim_table(cache.faces, faces, &cache.stats.face_evictions);
}

void fill_counts(const Cache& cache, FgFontCacheStats* out) {
    *out = cache.stats;
    out->files = 0;
    out->file_bytes = 0;
    out->unused_files = 0;
    out->unused_file_bytes = 0;
    for (const auto& [hash, file] : cache.files) {
        ++out->files;
        out->file_bytes += file->data->held;
        if (file.use_count() == 1) {
            ++out->unused_files;
            out->unused_file_bytes += file->data->held;
        }
    }
    out->unpacked_bytes = g_unpacked_bytes.load();
    out->unpacks = g_unpacks.load();
    out->faces = cache.faces.size();
    out->formats = cache.formats.size();
    out->snapshots = 0;
    for (const auto& [key, snapshot] : cache.snapshots) {
        if (!snapshot.expired()) ++out->snapshots;
    }
}

std::string face_key(const fg::FontRequest& request) {
    std::string key;
    char head[64];
    snprintf(head, sizeof head, "%p|%u|%u|", static_cast<const void*>(request.library.get()),
             static_cast<unsigned>(request.weight), static_cast<unsigned>(request.style));
    key += head;
    for (const std::wstring& name : request.families) {
        key += fg::to_utf8(name);
        key += '\x1f';
    }
    return key;
}

// Registers every face of `parsed` again, on `file`, with the properties
// DirectWrite read for it, so that matching fonts by name, weight and style
// needs nothing from the file itself.
HRESULT register_faces(IDWriteFactory5* factory, IDWriteFontSet* parsed, IDWriteFontFile* file,
                       ComPtr<IDWriteFontSet>* out) {
    static constexpr DWRITE_FONT_PROPERTY_ID kCopied[] = {
        DWRITE_FONT_PROPERTY_ID_WEIGHT_STRETCH_STYLE_FAMILY_NAME,
        DWRITE_FONT_PROPERTY_ID_TYPOGRAPHIC_FAMILY_NAME,
        DWRITE_FONT_PROPERTY_ID_WEIGHT_STRETCH_STYLE_FACE_NAME,
        DWRITE_FONT_PROPERTY_ID_FULL_NAME,
        DWRITE_FONT_PROPERTY_ID_WIN32_FAMILY_NAME,
        DWRITE_FONT_PROPERTY_ID_POSTSCRIPT_NAME,
        DWRITE_FONT_PROPERTY_ID_WEIGHT,
        DWRITE_FONT_PROPERTY_ID_STRETCH,
        DWRITE_FONT_PROPERTY_ID_STYLE,
        DWRITE_FONT_PROPERTY_ID_TYPOGRAPHIC_FACE_NAME,
    };
    ComPtr<IDWriteFactory6> factory6;
    (void)factory->QueryInterface(IID_PPV_ARGS(&factory6));
    ComPtr<IDWriteFontSetBuilder1> builder;
    HRESULT hr = factory->CreateFontSetBuilder(builder.GetAddressOf());
    if (FAILED(hr)) return hr;
    for (UINT32 i = 0; i < parsed->GetFontCount(); ++i) {
        ComPtr<IDWriteFontFaceReference> was;
        hr = parsed->GetFontFaceReference(i, &was);
        if (FAILED(hr)) return hr;
        const UINT32 index = was->GetFontFaceIndex();
        const DWRITE_FONT_SIMULATIONS simulations = was->GetSimulations();

        // A named instance of a variable font is the same face with other
        // axis values.
        ComPtr<IDWriteFontFaceReference> ref;
        ComPtr<IDWriteFontFaceReference1> was1;
        std::vector<DWRITE_FONT_AXIS_VALUE> axes;
        if (SUCCEEDED(was.As(&was1))) {
            axes.resize(was1->GetFontAxisValueCount());
            if (!axes.empty()) {
                hr = was1->GetFontAxisValues(axes.data(), static_cast<UINT32>(axes.size()));
                if (FAILED(hr)) return hr;
            }
        }
        if (!axes.empty() && factory6) {
            ComPtr<IDWriteFontFaceReference1> made;
            hr = factory6->CreateFontFaceReference(file, index, simulations, axes.data(),
                                                   static_cast<UINT32>(axes.size()), &made);
            if (FAILED(hr)) return hr;
            ref = made;
        } else {
            hr = factory->CreateFontFaceReference(file, index, simulations, &ref);
            if (FAILED(hr)) return hr;
        }

        std::vector<std::wstring> values;  // reserved up front: pointers into it are kept
        std::vector<std::wstring> locales;
        std::vector<std::pair<DWRITE_FONT_PROPERTY_ID, size_t>> found;
        values.reserve(64);
        locales.reserve(64);
        for (const DWRITE_FONT_PROPERTY_ID id : kCopied) {
            BOOL exists = FALSE;
            ComPtr<IDWriteLocalizedStrings> strings;
            hr = parsed->GetPropertyValues(i, id, &exists, &strings);
            if (FAILED(hr)) return hr;
            if (!exists || !strings) continue;
            for (UINT32 k = 0; k < strings->GetCount() && values.size() < 64; ++k) {
                UINT32 length = 0;
                hr = strings->GetStringLength(k, &length);
                if (FAILED(hr)) return hr;
                std::wstring value(size_t{length} + 1, L'\0');
                hr = strings->GetString(k, value.data(), length + 1);
                if (FAILED(hr)) return hr;
                value.resize(length);
                hr = strings->GetLocaleNameLength(k, &length);
                if (FAILED(hr)) return hr;
                std::wstring locale(size_t{length} + 1, L'\0');
                hr = strings->GetLocaleName(k, locale.data(), length + 1);
                if (FAILED(hr)) return hr;
                locale.resize(length);
                values.push_back(std::move(value));
                locales.push_back(std::move(locale));
                found.emplace_back(id, values.size() - 1);
            }
        }
        std::vector<DWRITE_FONT_PROPERTY> properties;
        properties.reserve(found.size());
        for (const auto& [id, at] : found) {
            properties.push_back({id, values[at].c_str(),
                                  locales[at].empty() ? nullptr : locales[at].c_str()});
        }
        hr = builder->AddFontFaceReference(ref.Get(), properties.data(),
                                           static_cast<UINT32>(properties.size()));
        if (FAILED(hr)) return hr;
    }
    return builder->CreateFontSet(out->ReleaseAndGetAddressOf());
}

// Whether the snapshot knows any of the names (ignoring case, as
// DirectWrite's lookup does).
bool names_any(const fg::FontSnapshot& snapshot, const std::vector<std::wstring>& families) {
    for (const std::wstring& family : families) {
        if (family.empty()) continue;
        for (const std::wstring& name : snapshot.names) {
            if (CompareStringOrdinal(family.c_str(), static_cast<int>(family.size()), name.c_str(),
                                     static_cast<int>(name.size()), TRUE) == CSTR_EQUAL) {
                return true;
            }
        }
    }
    return false;
}

FgStatus bad_font(HRESULT hr) noexcept {
    if (SUCCEEDED(hr)) hr = DWRITE_E_FILEFORMAT;
    return fg::fail(hr == E_OUTOFMEMORY ? FG_ERR_OUT_OF_MEMORY : FG_ERR_BAD_FONT, hr);
}

}  // namespace

namespace fg {

HRESULT cache_acquire(ComPtr<IDWriteFactory5>* out) {
    std::lock_guard<std::mutex> hold(g_lock);
    if (!g_cache) {
        auto cache = std::make_unique<Cache>();
        HRESULT hr = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED, __uuidof(IDWriteFactory5),
                                         reinterpret_cast<IUnknown**>(cache->factory.GetAddressOf()));
        if (FAILED(hr)) return hr;
        hr = cache->factory->GetSystemFontCollection(&cache->system, FALSE);
        if (FAILED(hr)) return hr;
        hr = cache->factory->GetGdiInterop(&cache->gdi);
        if (FAILED(hr)) return hr;
        cache->loader.Attach(new Loader());
        hr = cache->factory->RegisterFontFileLoader(cache->loader.Get());
        if (FAILED(hr)) {
            cache->loader.Reset();
            return hr;
        }
        {
            AcquireSRWLockExclusive(&g_ids_lock);
            if (!g_ids) g_ids = new (std::nothrow) std::unordered_map<uint64_t, std::weak_ptr<FileData>>();
            const bool ok = g_ids != nullptr;
            ReleaseSRWLockExclusive(&g_ids_lock);
            if (!ok) {
                cache->factory->UnregisterFontFileLoader(cache->loader.Get());
                cache->loader.Reset();
                return E_OUTOFMEMORY;
            }
        }
        g_cache = cache.release();
    }
    ++g_cache->refs;
    *out = g_cache->factory;
    return S_OK;
}

void cache_release() {
    std::lock_guard<std::mutex> hold(g_lock);
    if (!g_cache || --g_cache->refs != 0) return;
    destroy(g_cache);
    g_cache = nullptr;
}

IDWriteFontSet* file_set(const FontFile& file) { return file.set.Get(); }
const std::vector<LoadedFace>& file_faces(const FontFile& file) { return file.faces; }
uint64_t file_id(const FontFile& file) { return file.id; }

FgStatus cache_file(const std::string& partition, const uint8_t* bytes, size_t len,
                    std::shared_ptr<FontFile>* out) {
    out->reset();
    Digest digest{};
    if (!digest_of(bytes, len, &digest)) return fail(FG_ERR_INTERNAL, E_FAIL);
    const uint64_t hash = bucket_of(digest);
    const auto same = [&](const FontFile& file) {
        return file.size == len && file.digest == digest && file.partition == partition;
    };
    ComPtr<IDWriteFactory5> factory;
    ComPtr<Loader> loader;
    uint64_t id = 0;
    {
        std::lock_guard<std::mutex> hold(g_lock);
        if (!g_cache) return fail(FG_ERR_INTERNAL, E_UNEXPECTED);
        const auto range = g_cache->files.equal_range(hash);
        for (auto it = range.first; it != range.second; ++it) {
            if (!same(*it->second)) continue;
            it->second->last_used = ++g_cache->tick;
            ++g_cache->stats.file_hits;
            *out = it->second;
            return FG_OK;
        }
        factory = g_cache->factory;
        loader = g_cache->loader;
        id = g_cache->next_id++;
    }

    // A new file, read outside the lock: DirectWrite parses it here.
    auto data = std::make_shared<FileData>();
    data->bytes.assign(bytes, bytes + len);
    data->held = len;
    data->checking = true;
    data->factory = factory;
    data->container = factory->AnalyzeContainerType(bytes, static_cast<UINT32>(len));
    auto file = std::make_shared<FontFile>();
    file->digest = digest;
    file->size = len;
    file->partition = partition;
    file->data = data;
    {
        AcquireSRWLockExclusive(&g_ids_lock);
        bool ok = false;
        try {
            (*g_ids)[id] = data;
            ok = true;
        } catch (...) {
        }
        ReleaseSRWLockExclusive(&g_ids_lock);
        if (!ok) return fail(FG_ERR_OUT_OF_MEMORY, E_OUTOFMEMORY);
        file->id = id;  // from here on ~FontFile forgets it
    }

    // Kept open while the file is checked, so a packed file is unpacked once.
    ComPtr<Stream> open;
    {
        Stream* stream = nullptr;
        const HRESULT hr = Stream::open(data, &stream);
        if (FAILED(hr)) {
            if (data->too_large) return fail(FG_ERR_TOO_LARGE, E_INVALIDARG);
            return bad_font(hr);
        }
        open.Attach(stream);
    }
    if (open->size() > FG_MAX_FONT_BYTES) return fail(FG_ERR_TOO_LARGE, E_INVALIDARG);

    // This is where DirectWrite reads the file: every face in it and their
    // names, weights and styles. Anything it cannot use is refused. The file
    // object used here caches the open stream for its life, so it is only
    // for checking: the faces are then registered again, with the
    // properties read here, on a file object that DirectWrite opens only
    // when it shapes text with one of them.
    ComPtr<IDWriteFontSet> parsed;
    {
        ComPtr<IDWriteFontFile> checking;
        FG_HR(factory->CreateCustomFontFileReference(&file->id, sizeof file->id, loader.Get(),
                                                     &checking),
              FG_ERR_DWRITE);
        ComPtr<IDWriteFontSetBuilder1> builder;
        FG_HR(factory->CreateFontSetBuilder(builder.GetAddressOf()), FG_ERR_DWRITE);
        HRESULT hr = builder->AddFontFile(checking.Get());
        if (FAILED(hr)) return bad_font(hr);
        hr = builder->CreateFontSet(&parsed);
        if (FAILED(hr) || !parsed || parsed->GetFontCount() == 0) return bad_font(hr);
    }
    if (!font_is_whole(static_cast<const uint8_t*>(open->bytes()),
                       static_cast<size_t>(open->size()))) {
        return bad_font(DWRITE_E_FILEFORMAT);
    }
    FG_HR(describe_faces(parsed.Get(), true, &file->faces), FG_ERR_DWRITE);
    if (file->faces.empty()) return bad_font(DWRITE_E_FILEFORMAT);

    FG_HR(factory->CreateCustomFontFileReference(&file->id, sizeof file->id, loader.Get(),
                                                 &file->file),
          FG_ERR_DWRITE);
    FG_HR(register_faces(factory.Get(), parsed.Get(), file->file.Get(), &file->set),
          FG_ERR_DWRITE);
    if (file->set->GetFontCount() != parsed->GetFontCount()) return bad_font(DWRITE_E_FILEFORMAT);
    parsed.Reset();
    open.Reset();
    // Nothing reads it now: a packed file goes back to its packed size.
    data->checked();


    std::lock_guard<std::mutex> hold(g_lock);
    if (!g_cache) return fail(FG_ERR_INTERNAL, E_UNEXPECTED);
    // Another thread may have added the same bytes meanwhile.
    const auto range = g_cache->files.equal_range(hash);
    for (auto it = range.first; it != range.second; ++it) {
        if (!same(*it->second)) continue;
        it->second->last_used = ++g_cache->tick;
        ++g_cache->stats.file_hits;
        *out = it->second;
        return FG_OK;
    }
    file->last_used = ++g_cache->tick;
    g_cache->files.emplace(hash, file);
    ++g_cache->stats.file_misses;
    *out = std::move(file);
    trim_files(*g_cache, g_file_budget);
    return FG_OK;
}

void cache_sources_released() {
    std::lock_guard<std::mutex> hold(g_lock);
    if (g_cache) trim_files(*g_cache, g_file_budget);
}

std::shared_ptr<FontSnapshot> cache_find_snapshot(const std::string& key) {
    std::lock_guard<std::mutex> hold(g_lock);
    if (!g_cache) return nullptr;
    const auto found = g_cache->snapshots.find(key);
    if (found == g_cache->snapshots.end()) return nullptr;
    std::shared_ptr<FontSnapshot> alive = found->second.lock();
    if (alive) ++g_cache->stats.snapshot_hits;
    return alive;
}

void cache_put_snapshot(const std::shared_ptr<FontSnapshot>& snapshot) {
    std::lock_guard<std::mutex> hold(g_lock);
    if (!g_cache) return;
    auto& table = g_cache->snapshots;
    if (table.size() >= 64) {
        for (auto it = table.begin(); it != table.end();) {
            it = it->second.expired() ? table.erase(it) : std::next(it);
        }
    }
    table[snapshot->key] = snapshot;
    ++g_cache->stats.snapshot_misses;
}

FgStatus cache_font(const FontRequest& asked, FgFont* font) {
    // A library none of whose family names are asked for cannot change the
    // match: the request is then one for installed fonts, shared by every
    // page that asks for them.
    const FontRequest* effective = &asked;
    FontRequest without_library;
    if (asked.library && !names_any(*asked.library, asked.families)) {
        without_library.families = asked.families;
        without_library.weight = asked.weight;
        without_library.style = asked.style;
        without_library.size = asked.size;
        effective = &without_library;
    }
    const FontRequest& request = *effective;

    std::lock_guard<std::mutex> hold(g_lock);
    if (!g_cache) return fail(FG_ERR_INTERNAL, E_UNEXPECTED);
    Cache& cache = *g_cache;
    const uint64_t now = ++cache.tick;

    const std::string fkey = face_key(request);
    char size_key[32];
    snprintf(size_key, sizeof size_key, "#%08x", [&] {
        uint32_t bits = 0;
        memcpy(&bits, &request.size, sizeof bits);
        return bits;
    }());
    const std::string key = fkey + size_key;

    std::shared_ptr<FormatEntry> entry;
    if (const auto found = cache.formats.find(key); found != cache.formats.end()) {
        entry = found->second;
        ++cache.stats.format_hits;
    } else {
        std::shared_ptr<FaceEntry> face;
        if (const auto known = cache.faces.find(fkey); known != cache.faces.end()) {
            face = known->second;
            ++cache.stats.face_hits;
        } else {
            face = std::make_shared<FaceEntry>();
            face->key = fkey;
            face->library = request.library;
            FG_HR(match_font(request, cache.system.Get(), cache.gdi.Get(), &face->match),
                  FG_ERR_DWRITE);
            FG_HR(family_display_name(face->match.family.Get(), &face->name), FG_ERR_DWRITE);
            face->family = to_utf8(face->name);
            cache.faces.emplace(fkey, face);
            ++cache.stats.face_misses;
        }
        face->last_used = now;

        auto made = std::make_shared<FormatEntry>();
        made->key = key;
        made->face = face;
        if (request.size > 0.0f) {
            // A null collection is the system's.
            IDWriteFontCollection* collection =
                face->match.from_library ? face->library->collection.Get() : nullptr;
            FG_HR(cache.factory->CreateTextFormat(face->name.c_str(), collection,
                                                  face->match.weight, face->match.style,
                                                  face->match.stretch, request.size, kLocale,
                                                  &made->format),
                  FG_ERR_DWRITE);
            FG_HR(made->format->SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP), FG_ERR_DWRITE);
            made->metrics = scaled_metrics(face->match.font.Get(), request.size);
        }
        cache.formats.emplace(key, made);
        ++cache.stats.format_misses;
        entry = std::move(made);
        if (cache.formats.size() > kUnusedFormats * 2 || cache.faces.size() > kUnusedFaces * 2) {
            trim_entries(cache, kUnusedFormats, kUnusedFaces);
        }
    }
    entry->last_used = now;
    entry->face->last_used = now;

    font->entry = entry;
    font->format = entry->format;
    font->metrics = entry->metrics;
    font->family = entry->face->family;
    font->snapshot = entry->face->match.from_library ? entry->face->library : nullptr;
    return FG_OK;
}

void cache_font_released(FgFont* font) {
    font->format.Reset();
    // Every copy of an entry is made and dropped with the lock held, so the
    // counts read below are exact.
    std::lock_guard<std::mutex> hold(g_lock);
    std::shared_ptr<FormatEntry> entry = std::move(font->entry);
    font->snapshot.reset();
    if (!entry || !g_cache) return;
    Cache& cache = *g_cache;
    // A loaded font's entries go with its last font, so that its library's
    // files can go too; installed ones stay for the next page.
    if (entry->face->library && entry.use_count() == 2) {
        std::shared_ptr<FaceEntry> face = entry->face;
        cache.formats.erase(entry->key);
        entry.reset();
        if (face.use_count() == 2) cache.faces.erase(face->key);
        face.reset();
        trim_files(cache, g_file_budget);
    }
}

uint64_t default_glyph_budget() {
    std::lock_guard<std::mutex> hold(g_lock);
    return g_glyph_budget;
}

}  // namespace fg

extern "C" FgStatus fg_font_cache_stats(FgFontCacheStats* out) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(out);
        std::lock_guard<std::mutex> hold(g_lock);
        *out = FgFontCacheStats{};
        if (g_cache) fill_counts(*g_cache, out);
        out->file_budget = g_file_budget;
        return FG_OK;
    });
}

extern "C" FgStatus fg_font_cache_set_budget(uint64_t unused_file_bytes) {
    return fg::guarded([&]() -> FgStatus {
        std::lock_guard<std::mutex> hold(g_lock);
        g_file_budget = unused_file_bytes;
        if (g_cache) trim_files(*g_cache, g_file_budget);
        return FG_OK;
    });
}

extern "C" FgStatus fg_font_cache_trim(void) {
    return fg::guarded([&]() -> FgStatus {
        std::lock_guard<std::mutex> hold(g_lock);
        if (!g_cache) return FG_OK;
        trim_entries(*g_cache, 0, 0);
        trim_files(*g_cache, 0);
        return FG_OK;
    });
}

extern "C" FgStatus fg_set_default_glyph_budget(uint64_t bytes) {
    return fg::guarded([&]() -> FgStatus {
        std::lock_guard<std::mutex> hold(g_lock);
        g_glyph_budget = bytes;
        return FG_OK;
    });
}

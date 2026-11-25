// Loaded fonts: font files given as bytes, held in memory by DirectWrite and
// grouped into one private collection per library.
//
// Every file gets an in-memory font file loader of its own. The loader is
// what holds DirectWrite's copy of the bytes, so a file's memory can only be
// given back by unregistering and releasing its loader, and one loader for a
// whole library would keep every file until the library went.
//
// DirectWrite parses the file (IDWriteFontSetBuilder1::AddFontFile) and
// unpacks WOFF and WOFF2 (IDWriteFactory5::UnpackFontFile). The one thing
// checked here is that the file is whole (see is_whole): that reads the table
// directory, never a table.

#include "common.h"

#include <algorithm>
#include <cwchar>

namespace {

// A font DirectWrite turned down. Running out of memory is not the font's
// fault.
FgStatus bad_font(HRESULT hr) noexcept {
    if (SUCCEEDED(hr)) hr = DWRITE_E_FILEFORMAT;
    return fg::fail(hr == E_OUTOFMEMORY ? FG_ERR_OUT_OF_MEMORY : FG_ERR_BAD_FONT, hr);
}

uint32_t be16(const uint8_t* p) { return (uint32_t{p[0]} << 8) | p[1]; }

uint32_t be32(const uint8_t* p) { return (be16(p) << 16) | be16(p + 2); }

// Whether every table listed by the table directory at `at` lies inside the
// file. A directory is a 12-byte header with the number of tables at byte 4,
// then 16 bytes per table: tag, checksum, offset from the start of the file,
// length.
bool tables_fit(const uint8_t* data, size_t size, size_t at) {
    if (at > size || size - at < 12) return false;
    const size_t count = be16(data + at + 4);
    if ((size - at - 12) / 16 < count) return false;
    for (size_t i = 0; i < count; ++i) {
        const uint8_t* record = data + at + 12 + i * 16;
        if (uint64_t{be32(record + 8)} + be32(record + 12) > size) return false;
    }
    return true;
}

// DirectWrite reads a table when it first needs it, and to add a font it
// needs only a few. A file that was cut off inside a table it reads later or
// never ('post' in the Ahem font) is therefore accepted, and would fail, or
// quietly lack something, long after loading. Browsers refuse such a font
// outright, so this does too: the file is whole if every table its directory
// lists is inside it. A collection ("ttcf", the number of fonts at byte 8,
// then the offset of each font's directory) is whole if all its fonts are.
bool is_whole(const uint8_t* data, size_t size) {
    if (size < 12) return false;
    if (memcmp(data, "ttcf", 4) != 0) return tables_fit(data, size, 0);
    const size_t fonts = be32(data + 8);
    if ((size - 12) / 4 < fonts) return false;
    for (size_t i = 0; i < fonts; ++i) {
        if (!tables_fit(data, size, be32(data + 12 + i * 4))) return false;
    }
    return true;
}

// A WOFF or WOFF2 file unpacked by DirectWrite, readable as one block for as
// long as this lives.
struct Unpacked {
    ComPtr<IDWriteFontFileStream> stream;
    void* fragment = nullptr;
    bool reading = false;

    Unpacked() = default;
    Unpacked(const Unpacked&) = delete;
    Unpacked& operator=(const Unpacked&) = delete;
    ~Unpacked() {
        if (reading) stream->ReleaseFileFragment(fragment);
    }
};

// One property of face `index` of a font set, as text.
HRESULT property(IDWriteFontSet* set, UINT32 index, DWRITE_FONT_PROPERTY_ID id,
                 std::wstring* out) {
    out->clear();
    BOOL exists = FALSE;
    ComPtr<IDWriteLocalizedStrings> values;
    const HRESULT hr = set->GetPropertyValues(index, id, &exists, &values);
    if (FAILED(hr) || !exists) return hr;
    return fg::localized_text(values.Get(), out);
}

// Weight, stretch and style are stored as decimal numbers.
HRESULT number_property(IDWriteFontSet* set, UINT32 index, DWRITE_FONT_PROPERTY_ID id,
                        unsigned long fallback, unsigned long* out) {
    std::wstring text;
    const HRESULT hr = property(set, index, id, &text);
    if (FAILED(hr)) return hr;
    wchar_t* end = nullptr;
    const unsigned long value = text.empty() ? fallback : wcstoul(text.c_str(), &end, 10);
    *out = (end && *end == L'\0') ? value : fallback;
    return S_OK;
}

// What the library says about each face of a font set.
HRESULT describe(IDWriteFontSet* set, bool own_name, std::vector<fg::LoadedFace>* out) {
    const UINT32 count = set->GetFontCount();
    out->reserve(count);
    for (UINT32 i = 0; i < count; ++i) {
        std::wstring family;
        HRESULT hr = property(set, i, DWRITE_FONT_PROPERTY_ID_FAMILY_NAME, &family);
        if (FAILED(hr)) return hr;
        unsigned long weight = 400, style = FG_STYLE_NORMAL;
        hr = number_property(set, i, DWRITE_FONT_PROPERTY_ID_WEIGHT, 400, &weight);
        if (FAILED(hr)) return hr;
        hr = number_property(set, i, DWRITE_FONT_PROPERTY_ID_STYLE, FG_STYLE_NORMAL, &style);
        if (FAILED(hr)) return hr;

        fg::LoadedFace face;
        face.family = fg::to_utf8(family);
        face.weight = static_cast<uint16_t>(weight < 1 ? 1 : weight > 999 ? 999 : weight);
        face.style = static_cast<uint8_t>(style > FG_STYLE_ITALIC ? FG_STYLE_NORMAL : style);
        face.own_name = own_name;
        out->push_back(std::move(face));
    }
    return S_OK;
}

const std::shared_ptr<fg::FontSource>* find_source(const FgFontLibrary* library, uint32_t id) {
    for (const auto& [source_id, source] : library->sources) {
        if (source_id == id) return &source;
    }
    return nullptr;
}

}  // namespace

namespace fg {

FontSource::~FontSource() {
    set.Reset();
    if (loader) factory->UnregisterFontFileLoader(loader.Get());
}

HRESULT library_snapshot(FgFontLibrary* library, std::shared_ptr<FontSnapshot>* out) {
    out->reset();
    if (!library->snapshot && !library->sources.empty()) {
        auto snapshot = std::make_shared<FontSnapshot>();
        ComPtr<IDWriteFontSetBuilder1> builder;
        HRESULT hr = library->factory->CreateFontSetBuilder(builder.GetAddressOf());
        if (FAILED(hr)) return hr;
        // Newest first: of two faces registered under the same family, weight
        // and style, DirectWrite uses the one that comes first in the set,
        // and it is the later @font-face rule that has to win.
        for (auto it = library->sources.rbegin(); it != library->sources.rend(); ++it) {
            hr = builder->AddFontSet(it->second->set.Get());
            if (FAILED(hr)) return hr;
            snapshot->sources.push_back(it->second);
        }
        hr = builder->CreateFontSet(&snapshot->set);
        if (FAILED(hr)) return hr;
        hr = library->factory->CreateFontCollectionFromFontSet(snapshot->set.Get(),
                                                               &snapshot->collection);
        if (FAILED(hr)) return hr;
        library->snapshot = std::move(snapshot);
    }
    *out = library->snapshot;
    return S_OK;
}

}  // namespace fg

extern "C" FgStatus fg_font_library_create(FgContext* ctx, FgFontLibrary** out) {
    return fg::guarded([&]() -> FgStatus {
        FG_REQUIRE(out);
        *out = nullptr;
        FG_REQUIRE(ctx);
        FG_ON_THREAD(ctx);
        auto library = std::make_unique<FgFontLibrary>();
        library->ctx = ctx;
        // In-memory fonts need IDWriteFactory5: Windows 10 version 1703.
        FG_HR(ctx->dwrite.As(&library->factory), FG_ERR_DWRITE);
        ++ctx->live;
        *out = library.release();
        return FG_OK;
    });
}

extern "C" void fg_font_library_destroy(FgFontLibrary* library) {
    if (!library) return;
    --library->ctx->live;
    delete library;
}

extern "C" FgStatus fg_font_library_add(FgFontLibrary* library, const uint8_t* bytes, size_t len,
                                        const FgFaceOverride* face_override,
                                        uint32_t* out_source, uint32_t* out_faces) {
    return fg::guarded([&]() -> FgStatus {
        if (out_source) *out_source = 0;
        if (out_faces) *out_faces = 0;
        FG_REQUIRE(library && out_source && out_faces && (bytes || len == 0));
        FG_ON_THREAD(library->ctx);
        std::wstring family;
        if (face_override) {
            family = fg::family_name(face_override->family);
            FG_REQUIRE(!family.empty() && face_override->style <= FG_STYLE_ITALIC);
        }
        if (len == 0) return bad_font(DWRITE_E_FILEFORMAT);
        if (len > FG_MAX_FONT_BYTES) return fg::fail(FG_ERR_TOO_LARGE, E_INVALIDARG);

        IDWriteFactory5* factory = library->factory.Get();
        const void* data = bytes;
        auto size = static_cast<UINT32>(len);

        Unpacked unpacked;
        const DWRITE_CONTAINER_TYPE container = factory->AnalyzeContainerType(bytes, size);
        if (container != DWRITE_CONTAINER_TYPE_UNKNOWN) {
            HRESULT hr = factory->UnpackFontFile(container, bytes, size, &unpacked.stream);
            if (FAILED(hr) || !unpacked.stream) return bad_font(hr);
            UINT64 whole = 0;
            hr = unpacked.stream->GetFileSize(&whole);
            if (FAILED(hr) || whole == 0) return bad_font(hr);
            if (whole > FG_MAX_FONT_BYTES) return fg::fail(FG_ERR_TOO_LARGE, E_INVALIDARG);
            hr = unpacked.stream->ReadFileFragment(&data, 0, whole, &unpacked.fragment);
            if (FAILED(hr) || !data) return bad_font(hr);
            unpacked.reading = true;
            size = static_cast<UINT32>(whole);
        }

        auto source = std::make_shared<fg::FontSource>();
        source->factory = factory;
        ComPtr<IDWriteInMemoryFontFileLoader> loader;
        FG_HR(factory->CreateInMemoryFontFileLoader(&loader), FG_ERR_DWRITE);
        FG_HR(factory->RegisterFontFileLoader(loader.Get()), FG_ERR_DWRITE);
        source->loader = loader;  // from here on ~FontSource unregisters it

        // No owner object is passed, so DirectWrite copies the bytes and the
        // caller's buffer, or the unpacked stream, is not needed afterwards.
        ComPtr<IDWriteFontFile> file;
        FG_HR(loader->CreateInMemoryFontFileReference(factory, data, size, nullptr, &file),
              FG_ERR_DWRITE);

        // This is where DirectWrite reads the file: every face in it and
        // their names, weights and styles. Anything it cannot use is refused.
        ComPtr<IDWriteFontSetBuilder1> builder;
        FG_HR(factory->CreateFontSetBuilder(builder.GetAddressOf()), FG_ERR_DWRITE);
        HRESULT hr = builder->AddFontFile(file.Get());
        if (FAILED(hr)) return bad_font(hr);
        ComPtr<IDWriteFontSet> own;
        hr = builder->CreateFontSet(&own);
        if (FAILED(hr) || !own || own->GetFontCount() == 0) return bad_font(hr);
        if (!is_whole(static_cast<const uint8_t*>(data), size)) {
            return bad_font(DWRITE_E_FILEFORMAT);
        }

        if (!face_override) {
            source->set = own;
        } else {
            // The first face again, with the caller's properties in place of
            // the ones DirectWrite read from the font.
            ComPtr<IDWriteFontFaceReference> first;
            hr = own->GetFontFaceReference(0, &first);
            if (FAILED(hr)) return bad_font(hr);
            wchar_t weight[8];
            swprintf_s(weight, L"%u", std::clamp<unsigned>(face_override->weight, 1, 999));
            const wchar_t style[2] = {static_cast<wchar_t>(L'0' + face_override->style), 0};
            const DWRITE_FONT_PROPERTY properties[] = {
                {DWRITE_FONT_PROPERTY_ID_FAMILY_NAME, family.c_str(), fg::kLocale},
                {DWRITE_FONT_PROPERTY_ID_WEIGHT, weight, nullptr},
                {DWRITE_FONT_PROPERTY_ID_STRETCH, L"5", nullptr},  // normal
                {DWRITE_FONT_PROPERTY_ID_STYLE, style, nullptr},
            };
            ComPtr<IDWriteFontSetBuilder1> renamed;
            FG_HR(factory->CreateFontSetBuilder(renamed.GetAddressOf()), FG_ERR_DWRITE);
            FG_HR(renamed->AddFontFaceReference(first.Get(), properties, ARRAYSIZE(properties)),
                  FG_ERR_DWRITE);
            FG_HR(renamed->CreateFontSet(&source->set), FG_ERR_DWRITE);
        }
        FG_HR(describe(source->set.Get(), !face_override, &source->faces), FG_ERR_DWRITE);
        if (source->faces.empty()) return bad_font(DWRITE_E_FILEFORMAT);

        const uint32_t id = library->next_id++;
        *out_faces = static_cast<uint32_t>(source->faces.size());
        library->sources.emplace_back(id, std::move(source));
        library->snapshot.reset();
        *out_source = id;
        return FG_OK;
    });
}

extern "C" FgStatus fg_font_library_face(const FgFontLibrary* library, uint32_t source,
                                         uint32_t index, FgFaceInfo* out, char* buf, size_t cap,
                                         size_t* out_len) {
    return fg::guarded([&]() -> FgStatus {
        if (out_len) *out_len = 0;
        FG_REQUIRE(library && out && out_len && (buf || cap == 0));
        FG_ON_THREAD(library->ctx);
        const std::shared_ptr<fg::FontSource>* found = find_source(library, source);
        FG_REQUIRE(found && index < (*found)->faces.size());
        const fg::LoadedFace& face = (*found)->faces[index];
        out->weight = face.weight;
        out->style = face.style;
        out->own_name = face.own_name ? 1 : 0;
        *out_len = face.family.size();
        const size_t count = cap < face.family.size() ? cap : face.family.size();
        if (count) memcpy(buf, face.family.data(), count);
        return FG_OK;
    });
}

extern "C" FgStatus fg_font_library_remove(FgFontLibrary* library, uint32_t source,
                                           uint8_t* out_removed) {
    return fg::guarded([&]() -> FgStatus {
        if (out_removed) *out_removed = 0;
        FG_REQUIRE(library && out_removed);
        FG_ON_THREAD(library->ctx);
        for (auto it = library->sources.begin(); it != library->sources.end(); ++it) {
            if (it->first != source) continue;
            library->sources.erase(it);
            library->snapshot.reset();
            *out_removed = 1;
            break;
        }
        return FG_OK;
    });
}

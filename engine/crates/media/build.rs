//! Compiles the Windows Media Foundation C++ layer in `native/` and links the
//! COM libraries it needs at load time (Media Foundation itself is loaded
//! on first use).

fn main() {
    println!("cargo:rerun-if-changed=native");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        // Linux and macOS use the pure-Rust WAV/AVI decoder and headless audio
        // backend in `src/`; no native C++ compilation or Windows libs needed.
        return;
    }

    cc::Build::new()
        .cpp(true)
        .std("c++20")
        .file("native/wmf.cpp")
        .file("native/wasapi.cpp")
        .include("native")
        .define("UNICODE", None)
        .define("_UNICODE", None)
        .define("NOMINMAX", None)
        .define("WIN32_LEAN_AND_MEAN", None)
        .flag_if_supported("/EHsc")
        .flag_if_supported("/W4")
        .warnings(true)
        .compile("feather_media_native");

    // mfplat, mfreadwrite and shlwapi are loaded by `native/wmf.cpp` on
    // first use (`LoadLibraryExW`), not linked, so a process that plays no
    // media never maps them. `mfuuid` is a static library of GUIDs;
    // `PropVariantClear` is in ole32.
    for lib in ["mfuuid", "ole32"] {
        println!("cargo:rustc-link-lib={lib}");
    }
}

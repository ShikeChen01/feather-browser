//! Compiles the C++ platform layer in `native/` and links the Windows
//! libraries it calls.

fn main() {
    println!("cargo:rerun-if-changed=native");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        panic!("feather-gfx is the Windows platform layer and only builds for Windows targets");
    }

    cc::Build::new()
        .cpp(true)
        .std("c++20")
        .file("native/context.cpp")
        .file("native/text.cpp")
        .file("native/fonts.cpp")
        .file("native/cache.cpp")
        .file("native/surface.cpp")
        .file("native/image.cpp")
        .file("native/outline.cpp")
        .file("native/upright.cpp")
        .include("native")
        .define("UNICODE", None)
        .define("_UNICODE", None)
        .flag_if_supported("/EHsc")
        .warnings(true)
        .compile("feather_gfx_native");

    for lib in [
        "d2d1",
        "dwrite",
        "windowscodecs",
        "ole32",
        "shlwapi",
        "user32",
        "gdi32",
        "bcrypt",
    ] {
        println!("cargo:rustc-link-lib={lib}");
    }
}

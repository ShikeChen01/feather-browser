//! Compiles the Windows Media Foundation C++ layer in `native/` and links the
//! standard Windows Media Foundation and COM libraries.

fn main() {
    println!("cargo:rerun-if-changed=native");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        panic!("feather-media is a Windows Media Foundation layer and only builds on Windows");
    }

    cc::Build::new()
        .cpp(true)
        .std("c++20")
        .file("native/wmf.cpp")
        .include("native")
        .define("UNICODE", None)
        .define("_UNICODE", None)
        .define("NOMINMAX", None)
        .define("WIN32_LEAN_AND_MEAN", None)
        .flag_if_supported("/EHsc")
        .flag_if_supported("/W4")
        .warnings(true)
        .compile("feather_media_native");

    for lib in [
        "mfplat",
        "mfreadwrite",
        "mfuuid",
        "ole32",
        "shlwapi",
        "propsys",
    ] {
        println!("cargo:rustc-link-lib={lib}");
    }
}

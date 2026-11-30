//! Compiles the C++ layer in `native/` over Windows CNG and links bcrypt.

fn main() {
    println!("cargo:rerun-if-changed=native");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        panic!("feather-wincrypto binds Windows CNG and only builds for Windows targets");
    }

    cc::Build::new()
        .cpp(true)
        .std("c++20")
        .file("native/cng.cpp")
        .include("native")
        .define("UNICODE", None)
        .define("_UNICODE", None)
        .define("WIN32_LEAN_AND_MEAN", None)
        .flag_if_supported("/EHsc")
        .warnings(true)
        .compile("feather_wincrypto_native");

    println!("cargo:rustc-link-lib=bcrypt");
}

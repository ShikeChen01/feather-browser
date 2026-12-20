//! Compiles the C++ layer in `native/` over Windows CNG and links bcrypt on
//! Windows targets. Unix targets bind OpenSSL / CommonCrypto directly in Rust.

fn main() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "windows" {
        println!("cargo:rerun-if-changed=native");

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
    } else if std::env::var_os("CARGO_CFG_UNIX").is_some() {
        // Linux uses dlopen("libcrypto.so.*") + getrandom(2); macOS uses
        // CommonCrypto from libSystem. No native C++ shim is compiled.
    } else {
        panic!("feather-wincrypto only supports Windows and Unix targets");
    }
}

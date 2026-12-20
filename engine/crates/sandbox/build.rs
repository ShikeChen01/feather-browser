//! Compiles the native OS sandboxing C++ layer in `native/` and links the
//! platform security and process APIs.

fn main() {
    println!("cargo:rerun-if-changed=native");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_family = std::env::var("CARGO_CFG_TARGET_FAMILY").unwrap_or_default();

    if target_os == "windows" {
        cc::Build::new()
            .cpp(true)
            .std("c++20")
            .file("native/sandbox.cpp")
            .include("native")
            .define("UNICODE", None)
            .define("_UNICODE", None)
            .define("NOMINMAX", None)
            .define("WIN32_LEAN_AND_MEAN", None)
            .define("PSAPI_VERSION", Some("2"))
            .flag_if_supported("/EHsc")
            .flag_if_supported("/W4")
            .warnings(true)
            .compile("feather_sandbox_native");

        for lib in ["advapi32", "kernel32"] {
            println!("cargo:rustc-link-lib={lib}");
        }
    } else if target_family == "unix" {
        cc::Build::new()
            .cpp(true)
            .std("c++20")
            .file("native/sandbox_unix.cpp")
            .include("native")
            .flag_if_supported("-Wall")
            .flag_if_supported("-Wextra")
            .warnings(true)
            .compile("feather_sandbox_native");
    } else {
        panic!("feather-sandbox only supports Windows and Unix targets (got {target_os})");
    }
}

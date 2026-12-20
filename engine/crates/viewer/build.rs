fn main() {
    println!("cargo:rerun-if-changed=native");
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "windows" {
        cc::Build::new()
            .cpp(true)
            .std("c++20")
            .define("UNICODE", None)
            .define("_UNICODE", None)
            .flag_if_supported("/EHsc")
            .file("native/window.cpp")
            .include("native")
            .warnings(true)
            .compile("feather_viewer_native");
        println!("cargo:rustc-link-lib=user32");
        println!("cargo:rustc-link-lib=dwmapi");
    }
}

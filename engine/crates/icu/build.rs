fn main() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();

    let mut build = cc::Build::new();
    build
        .cpp(true)
        .std("c++20")
        .file("native/icu_bridge.cpp")
        .file("native/intl_ext.cpp")
        .include("native")
        .warnings(true);

    if target_os == "windows" {
        build.flag_if_supported("/EHsc").flag_if_supported("/W4");
    } else {
        build
            .flag_if_supported("-Wall")
            .flag_if_supported("-Wextra");
    }

    build.compile("feather_icu_native");

    if target_os == "linux" {
        println!("cargo:rustc-link-lib=dl");
    }

    println!("cargo:rerun-if-changed=native");
}

fn main() {
    cc::Build::new()
        .cpp(true)
        .std("c++20")
        .flag_if_supported("/EHsc")
        .flag_if_supported("/W4")
        .file("native/icu_bridge.cpp")
        .file("native/intl_ext.cpp")
        .include("native")
        .warnings(true)
        .compile("feather_icu_native");
    println!("cargo:rerun-if-changed=native");
}

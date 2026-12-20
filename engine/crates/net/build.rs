fn main() {
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        cc::Build::new()
            .cpp(true)
            .std("c++20")
            .flag_if_supported("/EHsc")
            .flag_if_supported("/W4")
            .file("native/winhttp_fetch.cpp")
            .file("native/winhttp_websocket.cpp")
            .include("native")
            .warnings(true)
            .compile("feather_net_native");
        println!("cargo:rustc-link-lib=winhttp");
        println!("cargo:rerun-if-changed=native");
    }
}

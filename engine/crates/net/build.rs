fn main() {
    cc::Build::new()
        .cpp(true)
        .std("c++20")
        .file("native/winhttp_fetch.cpp")
        .include("native")
        .warnings(true)
        .compile("feather_net_native");
    println!("cargo:rustc-link-lib=winhttp");
    println!("cargo:rerun-if-changed=native");
}

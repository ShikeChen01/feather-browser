fn main() {
    println!("cargo:rerun-if-changed=native");

    cc::Build::new()
        .cpp(true)
        .std("c++20")
        .file("native/memstat.cpp")
        .file("native/blocker.cpp")
        .include("native")
        .warnings(true)
        .compile("feather_native");

    // GetProcessMemoryInfo lives in psapi on older SDK configurations.
    println!("cargo:rustc-link-lib=psapi");
}

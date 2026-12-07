fn main() {
    println!("cargo:rerun-if-changed=native");

    cc::Build::new()
        .cpp(true)
        .std("c++20")
        .file("native/memstat.cpp")
        .file("native/blocker.cpp")
        .file("native/surface_host.cpp")
        .include("native")
        .warnings(true)
        .compile("feather_native");

    // GetProcessMemoryInfo lives in psapi on older SDK configurations;
    // surface_host uses Win32 user32/gdi32 for child HWND + StretchDIBits.
    println!("cargo:rustc-link-lib=psapi");
    println!("cargo:rustc-link-lib=user32");
    println!("cargo:rustc-link-lib=gdi32");
}

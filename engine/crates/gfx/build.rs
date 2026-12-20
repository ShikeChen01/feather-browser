//! Compiles the native C++/Objective-C++ platform layer in `native/` and links
//! the OS libraries it calls (Windows: Direct2D/DirectWrite/WIC; Linux: dlopen
//! over Cairo/FreeType/Fontconfig/HarfBuzz/libjpeg/libwebp/zlib; macOS:
//! CoreGraphics/CoreText/ImageIO).

fn main() {
    println!("cargo:rerun-if-changed=native");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    match target_os.as_str() {
        "windows" => {
            cc::Build::new()
                .cpp(true)
                .std("c++20")
                .file("native/context.cpp")
                .file("native/text.cpp")
                .file("native/fonts.cpp")
                .file("native/cache.cpp")
                .file("native/surface.cpp")
                .file("native/image.cpp")
                .file("native/outline.cpp")
                .file("native/upright.cpp")
                .include("native")
                .define("UNICODE", None)
                .define("_UNICODE", None)
                .flag_if_supported("/EHsc")
                .warnings(true)
                .compile("feather_gfx_native");

            for lib in [
                "d2d1",
                "dwrite",
                "windowscodecs",
                "ole32",
                "shlwapi",
                "user32",
                "gdi32",
                "bcrypt",
            ] {
                println!("cargo:rustc-link-lib={lib}");
            }
        }
        "linux" => {
            cc::Build::new()
                .cpp(true)
                .std("c++20")
                .file("native/unix_linux.cpp")
                .include("native")
                .flag("-Wall")
                .flag("-Wextra")
                .warnings(true)
                .compile("feather_gfx_native");

            println!("cargo:rustc-link-lib=dl");
            println!("cargo:rustc-link-lib=pthread");
        }
        "macos" => {
            cc::Build::new()
                .cpp(true)
                .std("c++20")
                .file("native/unix_macos.mm")
                .include("native")
                .flag("-fobjc-arc")
                .flag("-Wall")
                .flag("-Wextra")
                .warnings(true)
                .compile("feather_gfx_native");

            for fw in [
                "CoreGraphics",
                "CoreText",
                "CoreFoundation",
                "ImageIO",
                "Foundation",
            ] {
                println!("cargo:rustc-link-lib=framework={fw}");
            }
            println!("cargo:rustc-link-lib=z");
        }
        other => {
            panic!("feather-gfx does not support target_os={other:?}");
        }
    }
}

#[path = "src/sha256.rs"]
mod sha256;

use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const PAYLOAD_MAGIC: &[u8; 8] = b"FTHRPK01";
const PAYLOAD_VERSION: u32 = 1;
const COMPRESS_ALGORITHM_LZMS: u32 = 5;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;

#[link(name = "cabinet")]
unsafe extern "system" {
    fn CreateCompressor(
        algorithm: u32,
        allocation_routines: *const c_void,
        compressor_handle: *mut *mut c_void,
    ) -> i32;
    fn Compress(
        compressor_handle: *mut c_void,
        uncompressed_data: *const c_void,
        uncompressed_data_size: usize,
        compressed_buffer: *mut c_void,
        compressed_buffer_size: usize,
        compressed_data_size: *mut usize,
    ) -> i32;
    fn CloseCompressor(compressor_handle: *mut c_void) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetLastError() -> u32;
}

fn compress_lzms(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut handle: *mut c_void = std::ptr::null_mut();
    // SAFETY: `CreateCompressor` writes an opaque handle to `handle` on success.
    let ok = unsafe { CreateCompressor(COMPRESS_ALGORITHM_LZMS, std::ptr::null(), &mut handle) };
    if ok == 0 || handle.is_null() {
        let err = unsafe { GetLastError() };
        return Err(format!("CreateCompressor(LZMS) failed (Win32 error {err})"));
    }

    let result = (|| -> Result<Vec<u8>, String> {
        let mut required: usize = 0;
        // SAFETY: Query required output size with NULL output buffer per Compress API docs.
        let query_ok = unsafe {
            Compress(
                handle,
                data.as_ptr().cast::<c_void>(),
                data.len(),
                std::ptr::null_mut(),
                0,
                &mut required,
            )
        };
        if query_ok == 0 {
            let err = unsafe { GetLastError() };
            if err != ERROR_INSUFFICIENT_BUFFER || required == 0 {
                return Err(format!(
                    "Compress(LZMS) size query failed (Win32 error {err})"
                ));
            }
        }

        let mut out = vec![0u8; required];
        let mut written: usize = 0;
        // SAFETY: `out` is a valid writable buffer of `required` bytes.
        let comp_ok = unsafe {
            Compress(
                handle,
                data.as_ptr().cast::<c_void>(),
                data.len(),
                out.as_mut_ptr().cast::<c_void>(),
                out.len(),
                &mut written,
            )
        };
        if comp_ok == 0 {
            let err = unsafe { GetLastError() };
            return Err(format!("Compress(LZMS) failed (Win32 error {err})"));
        }
        out.truncate(written);
        Ok(out)
    })();

    // SAFETY: `handle` was successfully created by `CreateCompressor`.
    unsafe {
        let _ = CloseCompressor(handle);
    }
    result
}

fn resolve_payload_path(env_key: &str, manifest_dir: &Path, default_rel: &str) -> PathBuf {
    println!("cargo:rerun-if-env-changed={env_key}");
    if let Some(val) = std::env::var_os(env_key)
        && !val.is_empty()
    {
        return PathBuf::from(val);
    }
    manifest_dir.join(default_rel)
}

fn build_payload(manifest_dir: &Path, out_dir: &Path) -> Result<(), String> {
    let shell_path = resolve_payload_path(
        "FEATHER_PAYLOAD_SHELL",
        manifest_dir,
        "../target/release/feather.exe",
    );
    let worker_path = resolve_payload_path(
        "FEATHER_PAYLOAD_WORKER",
        manifest_dir,
        "../engine/target/viewer/release/feather-viewer.exe",
    );

    println!("cargo:rerun-if-changed={}", shell_path.display());
    println!("cargo:rerun-if-changed={}", worker_path.display());

    let shell_bytes = fs::read(&shell_path).map_err(|e| {
        format!(
            "failed to read FEATHER_PAYLOAD_SHELL ({}): {e}",
            shell_path.display()
        )
    })?;
    let worker_bytes = fs::read(&worker_path).map_err(|e| {
        format!(
            "failed to read FEATHER_PAYLOAD_WORKER ({}): {e}",
            worker_path.display()
        )
    })?;

    if shell_bytes.is_empty() || worker_bytes.is_empty() {
        return Err("payload executable cannot be empty".to_owned());
    }

    let shell_hash = sha256::sha256(&shell_bytes);
    let worker_hash = sha256::sha256(&worker_bytes);

    let mut combined = Vec::with_capacity(shell_bytes.len() + worker_bytes.len());
    combined.extend_from_slice(&shell_bytes);
    combined.extend_from_slice(&worker_bytes);

    let compressed = compress_lzms(&combined)?;

    let mut bundle = Vec::with_capacity(104 + compressed.len());
    bundle.extend_from_slice(PAYLOAD_MAGIC);
    bundle.extend_from_slice(&PAYLOAD_VERSION.to_le_bytes());
    bundle.extend_from_slice(&COMPRESS_ALGORITHM_LZMS.to_le_bytes());
    bundle.extend_from_slice(&(shell_bytes.len() as u64).to_le_bytes());
    bundle.extend_from_slice(&(worker_bytes.len() as u64).to_le_bytes());
    bundle.extend_from_slice(&(compressed.len() as u64).to_le_bytes());
    bundle.extend_from_slice(&shell_hash);
    bundle.extend_from_slice(&worker_hash);
    bundle.extend_from_slice(&compressed);

    let payload_path = out_dir.join("payload.bin");
    fs::write(&payload_path, &bundle)
        .map_err(|e| format!("failed to write {}: {e}", payload_path.display()))?;
    Ok(())
}

/// Generates a crisp multi-resolution Windows `.ico` matching Feather's teal-disc
/// and diagonal quill window icon (`src/main.rs::window_icon`).
fn generate_feather_ico() -> Vec<u8> {
    const SIZES: [u32; 5] = [16, 32, 48, 64, 128];
    let mut images: Vec<(u32, Vec<u8>)> = Vec::with_capacity(SIZES.len());

    for &size in &SIZES {
        let mut dib = Vec::new();
        let xor_size = size * size * 4;
        let and_stride = size.div_ceil(32) * 4;
        let and_size = and_stride * size;

        // BITMAPINFOHEADER (40 bytes)
        dib.extend_from_slice(&40u32.to_le_bytes());
        dib.extend_from_slice(&(size as i32).to_le_bytes());
        dib.extend_from_slice(&((size * 2) as i32).to_le_bytes());
        dib.extend_from_slice(&1u16.to_le_bytes());
        dib.extend_from_slice(&32u16.to_le_bytes());
        dib.extend_from_slice(&0u32.to_le_bytes());
        dib.extend_from_slice(&(xor_size + and_size).to_le_bytes());
        dib.extend_from_slice(&[0u8; 16]);

        let mut and_mask = vec![0u8; and_size as usize];

        // Bottom-up 32-bit BGRA pixels with 4x4 supersampled anti-aliasing.
        for y in (0..size).rev() {
            let mask_row = ((size - 1 - y) * and_stride) as usize;
            for x in 0..size {
                let mut r_sum = 0.0f32;
                let mut g_sum = 0.0f32;
                let mut b_sum = 0.0f32;
                let mut a_sum = 0.0f32;

                for sy in 0..4 {
                    for sx in 0..4 {
                        let fx = (x as f32 + (sx as f32 + 0.5) * 0.25) / size as f32;
                        let fy = (y as f32 + (sy as f32 + 0.5) * 0.25) / size as f32;
                        let dx = fx - 0.5;
                        let dy = fy - 0.5;
                        let dist = (dx * dx + dy * dy).sqrt();
                        if dist <= 0.46875 {
                            let on_quill = (fx + fy - 1.0).abs() <= 0.055
                                && (0.19..=0.81).contains(&fx)
                                && (0.19..=0.81).contains(&fy);
                            let (r, g, b) = if on_quill {
                                (240.0, 253.0, 250.0)
                            } else {
                                (15.0, 118.0, 110.0)
                            };
                            r_sum += r;
                            g_sum += g;
                            b_sum += b;
                            a_sum += 255.0;
                        }
                    }
                }

                let alpha = (a_sum / 16.0).round().clamp(0.0, 255.0) as u8;
                let (r, g, b) = if a_sum > 0.0 {
                    let coverage = a_sum / 255.0;
                    (
                        (r_sum / coverage).round().clamp(0.0, 255.0) as u8,
                        (g_sum / coverage).round().clamp(0.0, 255.0) as u8,
                        (b_sum / coverage).round().clamp(0.0, 255.0) as u8,
                    )
                } else {
                    (0, 0, 0)
                };

                dib.extend_from_slice(&[b, g, r, alpha]);
                if alpha == 0 {
                    let byte_idx = mask_row + (x / 8) as usize;
                    let bit = 7 - (x % 8);
                    and_mask[byte_idx] |= 1u8 << bit;
                }
            }
        }
        dib.extend_from_slice(&and_mask);
        images.push((size, dib));
    }

    let mut ico = Vec::new();
    // ICONDIR
    ico.extend_from_slice(&0u16.to_le_bytes());
    ico.extend_from_slice(&1u16.to_le_bytes());
    ico.extend_from_slice(&(images.len() as u16).to_le_bytes());

    let mut offset = 6u32 + (images.len() as u32) * 16;
    for (size, dib) in &images {
        let dim = if *size >= 256 { 0u8 } else { *size as u8 };
        ico.push(dim);
        ico.push(dim);
        ico.push(0);
        ico.push(0);
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&32u16.to_le_bytes());
        ico.extend_from_slice(&(dib.len() as u32).to_le_bytes());
        ico.extend_from_slice(&offset.to_le_bytes());
        offset += dib.len() as u32;
    }
    for (_, dib) in &images {
        ico.extend_from_slice(dib);
    }
    ico
}

fn find_rc_exe(target: &str) -> PathBuf {
    if let Some(tool) = cc::windows_registry::find_tool(target, "rc.exe") {
        return tool.path().to_path_buf();
    }

    let kits_bin = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    if let Ok(entries) = fs::read_dir(kits_bin) {
        let mut candidates: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path().join("x64").join("rc.exe"))
            .filter(|p| p.is_file())
            .collect();
        candidates.sort();
        if let Some(latest) = candidates.pop() {
            return latest;
        }
    }

    PathBuf::from("rc.exe")
}

fn parse_win_version_quad(semver: &str) -> (u16, u16, u16, u16) {
    let core = semver.split(['-', '+']).next().unwrap_or(semver);
    let mut parts = core.split('.');
    let major = parts.next().and_then(|s| s.parse::<u16>().ok()).unwrap_or(0);
    let minor = parts.next().and_then(|s| s.parse::<u16>().ok()).unwrap_or(1);
    let patch = parts.next().and_then(|s| s.parse::<u16>().ok()).unwrap_or(0);
    let build = parts.next().and_then(|s| s.parse::<u16>().ok()).unwrap_or(0);
    (major, minor, patch, build)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BuildEdition {
    Lite,
    Full,
}

impl BuildEdition {
    fn from_env() -> Result<Self, String> {
        println!("cargo:rerun-if-env-changed=FEATHER_EDITION");
        match std::env::var("FEATHER_EDITION") {
            Ok(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("lite") {
                    Ok(Self::Lite)
                } else if trimmed.eq_ignore_ascii_case("full") {
                    Ok(Self::Full)
                } else {
                    Err(format!(
                        "invalid FEATHER_EDITION '{raw}' (expected 'lite' or 'full')"
                    ))
                }
            }
            Err(std::env::VarError::NotPresent) => Ok(Self::Lite),
            Err(std::env::VarError::NotUnicode(_)) => {
                Err("FEATHER_EDITION environment variable is not valid UTF-8".to_owned())
            }
        }
    }

    fn as_env_value(self) -> &'static str {
        match self {
            Self::Lite => "lite",
            Self::Full => "full",
        }
    }

    fn product_name(self) -> &'static str {
        match self {
            Self::Lite => "Feather Browser Lite",
            Self::Full => "Feather Browser Full",
        }
    }

    fn file_description(self) -> &'static str {
        match self {
            Self::Lite => "Feather Browser Lite Setup",
            Self::Full => "Feather Browser Full Setup",
        }
    }

    fn original_filename(self) -> &'static str {
        match self {
            Self::Lite => "FeatherLiteSetup.exe",
            Self::Full => "FeatherFullSetup.exe",
        }
    }

    fn internal_name(self) -> &'static str {
        match self {
            Self::Lite => "FeatherLiteSetup",
            Self::Full => "FeatherFullSetup",
        }
    }

    fn assembly_name(self) -> &'static str {
        match self {
            Self::Lite => "FeatherBrowser.Lite.Setup",
            Self::Full => "FeatherBrowser.Full.Setup",
        }
    }
}

fn build_resources(
    manifest_dir: &Path,
    out_dir: &Path,
    target: &str,
    edition: BuildEdition,
) -> Result<(), String> {
    let pkg_version = env!("CARGO_PKG_VERSION");
    let (v_maj, v_min, v_pat, v_bld) = parse_win_version_quad(pkg_version);
    let quad_dot = format!("{v_maj}.{v_min}.{v_pat}.{v_bld}");
    let quad_comma = format!("{v_maj},{v_min},{v_pat},{v_bld}");
    let product_name = edition.product_name();
    let file_description = edition.file_description();
    let original_filename = edition.original_filename();
    let internal_name = edition.internal_name();
    let assembly_name = edition.assembly_name();

    let repo_icon = manifest_dir.join("../assets/feather.ico");
    println!("cargo:rerun-if-changed={}", repo_icon.display());

    let icon_dest = out_dir.join("feather.ico");
    if repo_icon.is_file() {
        fs::copy(&repo_icon, &icon_dest)
            .map_err(|e| format!("failed to copy {}: {e}", repo_icon.display()))?;
    } else {
        fs::write(&icon_dest, generate_feather_ico())
            .map_err(|e| format!("failed to write {}: {e}", icon_dest.display()))?;
    }

    let manifest = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity
      version="{quad_dot}"
      processorArchitecture="*"
      name="{assembly_name}"
      type="win32"/>
  <description>{file_description}</description>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity
          type="win32"
          name="Microsoft.Windows.Common-Controls"
          version="6.0.0.0"
          processorArchitecture="*"
          publicKeyToken="6595b64144ccf1df"
          language="*"/>
    </dependentAssembly>
  </dependency>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}}"/>
    </application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
    </windowsSettings>
  </application>
</assembly>
"#
    );
    let manifest_path = out_dir.join("FeatherSetup.manifest");
    fs::write(&manifest_path, manifest)
        .map_err(|e| format!("failed to write {}: {e}", manifest_path.display()))?;

    let rc_content = format!(
        r#"1 ICON "feather.ico"
1 24 "FeatherSetup.manifest"

1 VERSIONINFO
FILEVERSION {quad_comma}
PRODUCTVERSION {quad_comma}
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904b0"
        BEGIN
            VALUE "CompanyName", "Feather Browser\0"
            VALUE "FileDescription", "{file_description}\0"
            VALUE "FileVersion", "{quad_dot}\0"
            VALUE "InternalName", "{internal_name}\0"
            VALUE "OriginalFilename", "{original_filename}\0"
            VALUE "ProductName", "{product_name}\0"
            VALUE "ProductVersion", "{pkg_version}\0"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#
    );
    let rc_path = out_dir.join("installer.rc");
    fs::write(&rc_path, rc_content)
        .map_err(|e| format!("failed to write {}: {e}", rc_path.display()))?;

    let res_path = out_dir.join("installer.res");
    let rc_exe = find_rc_exe(target);
    let status = Command::new(&rc_exe)
        .current_dir(out_dir)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res_path)
        .arg(&rc_path)
        .status()
        .map_err(|e| format!("failed to invoke {}: {e}", rc_exe.display()))?;
    if !status.success() {
        return Err(format!(
            "resource compiler {} failed with status {status}",
            rc_exe.display()
        ));
    }

    println!("cargo:rustc-link-arg={}", res_path.display());
    Ok(())
}

fn main() {
    println!("cargo:rerun-if-changed=native");
    println!("cargo:rerun-if-changed=src/sha256.rs");

    let manifest_dir =
        PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let target = std::env::var("TARGET").unwrap_or_else(|_| "x86_64-pc-windows-msvc".to_owned());

    let edition = match BuildEdition::from_env() {
        Ok(ed) => ed,
        Err(err) => panic!("{err}"),
    };
    println!(
        "cargo:rustc-env=FEATHER_EDITION_RESOLVED={}",
        edition.as_env_value()
    );

    if let Err(err) = build_payload(&manifest_dir, &out_dir) {
        panic!("installer payload packaging failed: {err}");
    }

    if let Err(err) = build_resources(&manifest_dir, &out_dir, &target, edition) {
        panic!("installer resource compilation failed: {err}");
    }

    cc::Build::new()
        .cpp(true)
        .std("c++20")
        .file("native/installer.cpp")
        .include("native")
        .warnings(true)
        .extra_warnings(true)
        .warnings_into_errors(true)
        .flag_if_supported("/W4")
        .flag_if_supported("/utf-8")
        .compile("feather_installer_native");

    for lib in [
        "comctl32", "ole32", "shell32", "advapi32", "cabinet", "user32",
    ] {
        println!("cargo:rustc-link-lib={lib}");
    }
}

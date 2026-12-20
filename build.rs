#[cfg(windows)]
mod win_build {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    fn parse_win_version_quad(semver: &str) -> (u16, u16, u16, u16) {
        let core = semver.split(['-', '+']).next().unwrap_or(semver);
        let mut parts = core.split('.');
        let major = parts
            .next()
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(0);
        let minor = parts
            .next()
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(1);
        let patch = parts
            .next()
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(0);
        let build = parts
            .next()
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(0);
        (major, minor, patch, build)
    }

    fn generate_feather_ico() -> Vec<u8> {
        const SIZES: [u32; 5] = [16, 32, 48, 64, 128];
        let mut images: Vec<(u32, Vec<u8>)> = Vec::with_capacity(SIZES.len());

        for &size in &SIZES {
            let mut dib = Vec::new();
            let xor_size = size * size * 4;
            let and_stride = size.div_ceil(32) * 4;
            let and_size = and_stride * size;

            dib.extend_from_slice(&40u32.to_le_bytes());
            dib.extend_from_slice(&(size as i32).to_le_bytes());
            dib.extend_from_slice(&((size * 2) as i32).to_le_bytes());
            dib.extend_from_slice(&1u16.to_le_bytes());
            dib.extend_from_slice(&32u16.to_le_bytes());
            dib.extend_from_slice(&0u32.to_le_bytes());
            dib.extend_from_slice(&(xor_size + and_size).to_le_bytes());
            dib.extend_from_slice(&[0u8; 16]);

            let mut and_mask = vec![0u8; and_size as usize];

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

    fn build_windows_resources(
        manifest_dir: &Path,
        out_dir: &Path,
        target: &str,
    ) -> Result<(), String> {
        let pkg_version = env!("CARGO_PKG_VERSION");
        let (v_maj, v_min, v_pat, v_bld) = parse_win_version_quad(pkg_version);
        let quad_dot = format!("{v_maj}.{v_min}.{v_pat}.{v_bld}");
        let quad_comma = format!("{v_maj},{v_min},{v_pat},{v_bld}");

        let repo_icon = manifest_dir.join("assets/feather.ico");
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
      name="FeatherBrowser.App"
      type="win32"/>
  <description>Feather Browser</description>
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
        let manifest_path = out_dir.join("feather.manifest");
        fs::write(&manifest_path, manifest)
            .map_err(|e| format!("failed to write {}: {e}", manifest_path.display()))?;

        let rc_content = format!(
            r#"1 ICON "feather.ico"
1 24 "feather.manifest"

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
            VALUE "FileDescription", "Feather Browser\0"
            VALUE "FileVersion", "{quad_dot}\0"
            VALUE "InternalName", "feather\0"
            VALUE "OriginalFilename", "feather.exe\0"
            VALUE "ProductName", "Feather Browser\0"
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
        let rc_path = out_dir.join("feather.rc");
        fs::write(&rc_path, rc_content)
            .map_err(|e| format!("failed to write {}: {e}", rc_path.display()))?;

        let res_path = out_dir.join("feather.res");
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

        println!("cargo:rustc-link-arg-bin=feather={}", res_path.display());
        Ok(())
    }

    pub fn run() {
        println!("cargo:rerun-if-changed=native");
        println!("cargo:rerun-if-changed=build.rs");

        cc::Build::new()
            .cpp(true)
            .std("c++20")
            .file("native/memstat.cpp")
            .file("native/blocker.cpp")
            .file("native/surface_host.cpp")
            .file("native/toolbar_host.cpp")
            .file("native/win_shell.cpp")
            .include("native")
            .warnings(true)
            .compile("feather_native");

        println!("cargo:rustc-link-lib=psapi");
        println!("cargo:rustc-link-lib=user32");
        println!("cargo:rustc-link-lib=gdi32");
        println!("cargo:rustc-link-lib=comdlg32");
        println!("cargo:rustc-link-lib=shell32");
        println!("cargo:rustc-link-lib=ole32");

        let target =
            std::env::var("TARGET").unwrap_or_else(|_| "x86_64-pc-windows-msvc".to_owned());
        let manifest_dir =
            PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
        let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
        if let Err(err) = build_windows_resources(&manifest_dir, &out_dir, &target) {
            panic!("feather Windows resource compilation failed: {err}");
        }
    }
}

fn main() {
    println!("cargo:rerun-if-changed=assets/blocklist.txt");
    #[cfg(windows)]
    win_build::run();
}

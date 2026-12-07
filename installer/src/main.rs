//! Native Windows Installer & Uninstaller for Feather Browser (`FeatherSetup.exe`).
//!
//! Embeds LZMS-compressed `feather.exe` and `feather-viewer.exe` payloads verified
//! by SHA-256, presents a native Windows 11 `TaskDialogIndirect` GUI when double-clicked,
//! and supports `--silent` CLI automation for scripted deployment and verification.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod sha256;

use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const PAYLOAD_MAGIC: &[u8; 8] = b"FTHRPK01";
const PAYLOAD_VERSION: u32 = 1;
const COMPRESS_ALGORITHM_LZMS: u32 = 5;
const PAYLOAD_HEADER_LEN: usize = 104;
const MAX_UNCOMPRESSED_PAYLOAD_BYTES: usize = 256 * 1024 * 1024;

const FOLDER_LOCAL_APPDATA: i32 = 0;
const FOLDER_START_MENU_PROGRAMS: i32 = 1;
const FOLDER_DESKTOP: i32 = 2;

const CHOICE_CANCEL: i32 = 0;
const CHOICE_RUST_ENGINE: i32 = 1;
const CHOICE_WEBVIEW2_ENGINE: i32 = 2;

static EMBEDDED_PAYLOAD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/payload.bin"));

unsafe extern "C" {
    fn feather_attach_parent_console_if_needed();
    fn feather_decompress_lzms(
        src: *const u8,
        src_len: usize,
        dst: *mut u8,
        dst_len: usize,
        out_len: *mut usize,
    ) -> u32;
    fn feather_get_known_folder(
        folder_id: i32,
        out_buf: *mut u16,
        out_cap: usize,
        out_len: *mut usize,
    ) -> u32;
    fn feather_create_shortcut(
        lnk_path: *const u16,
        target_path: *const u16,
        arguments: *const u16,
        working_dir: *const u16,
        icon_path: *const u16,
        icon_index: i32,
        description: *const u16,
    ) -> u32;
    fn feather_register_uninstall(
        install_dir: *const u16,
        display_version: *const u16,
        estimated_size_kb: u32,
    ) -> u32;
    fn feather_unregister_uninstall() -> u32;
    fn feather_ui_show_install_dialog(install_dir: *const u16, out_choice: *mut i32) -> u32;
    fn feather_ui_show_install_complete_dialog(
        install_dir: *const u16,
        engine_label: *const u16,
        out_launch: *mut i32,
    ) -> u32;
    fn feather_ui_show_uninstall_confirm_dialog(
        install_dir: *const u16,
        out_confirmed: *mut i32,
    ) -> u32;
    fn feather_ui_show_uninstall_complete_dialog();
    fn feather_ui_show_error_dialog(title: *const u16, message: *const u16);
    fn feather_launch_browser(
        exe_path: *const u16,
        engine_arg: *const u16,
        working_dir: *const u16,
    ) -> u32;
    fn feather_schedule_self_delete(
        install_dir: *const u16,
        uninstall_exe_path: *const u16,
    ) -> u32;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EngineChoice {
    Feather,
    WebView2,
}

impl EngineChoice {
    fn cli_value(self) -> &'static str {
        match self {
            Self::Feather => "feather",
            Self::WebView2 => "webview2",
        }
    }

    fn display_label(self) -> &'static str {
        match self {
            Self::Feather => "Feather Rust Engine (sandboxed)",
            Self::WebView2 => "Windows WebView2 Engine",
        }
    }

    fn parse(raw: &str) -> Result<Self, String> {
        if raw.eq_ignore_ascii_case("feather") {
            Ok(Self::Feather)
        } else if raw.eq_ignore_ascii_case("webview2") {
            Ok(Self::WebView2)
        } else {
            Err(format!(
                "invalid --engine value '{raw}' (expected 'feather' or 'webview2')"
            ))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CliOptions {
    silent: bool,
    uninstall: bool,
    install_dir: Option<PathBuf>,
    engine: EngineChoice,
    no_shortcuts: bool,
    no_registry: bool,
    no_config: bool,
    help: bool,
}

impl Default for CliOptions {
    fn default() -> Self {
        Self {
            silent: false,
            uninstall: false,
            install_dir: None,
            engine: EngineChoice::Feather,
            no_shortcuts: false,
            no_registry: false,
            no_config: false,
            help: false,
        }
    }
}

fn parse_cli<I, S>(args: I) -> Result<CliOptions, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut opts = CliOptions::default();
    let mut iter = args.into_iter();
    while let Some(raw) = iter.next() {
        let arg = raw.as_ref();
        match arg {
            "--silent" | "/S" | "/silent" => opts.silent = true,
            "--uninstall" => opts.uninstall = true,
            "--no-shortcuts" => opts.no_shortcuts = true,
            "--no-registry" => opts.no_registry = true,
            "--no-config" => opts.no_config = true,
            "--help" | "-h" | "/?" => opts.help = true,
            "--install-dir" => {
                let Some(val) = iter.next() else {
                    return Err("--install-dir requires a directory path".to_owned());
                };
                if val.as_ref().trim().is_empty() {
                    return Err("--install-dir path cannot be empty".to_owned());
                }
                opts.install_dir = Some(PathBuf::from(val.as_ref()));
            }
            s if s.starts_with("--install-dir=") => {
                let val = &s["--install-dir=".len()..];
                if val.trim().is_empty() {
                    return Err("--install-dir path cannot be empty".to_owned());
                }
                opts.install_dir = Some(PathBuf::from(val));
            }
            "--engine" => {
                let Some(val) = iter.next() else {
                    return Err("--engine requires a value ('feather' or 'webview2')".to_owned());
                };
                opts.engine = EngineChoice::parse(val.as_ref())?;
            }
            s if s.starts_with("--engine=") => {
                opts.engine = EngineChoice::parse(&s["--engine=".len()..])?;
            }
            other => {
                return Err(format!("unknown argument '{other}' (use --help for usage)"));
            }
        }
    }
    Ok(opts)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PayloadHeader {
    shell_size: usize,
    worker_size: usize,
    compressed_size: usize,
    shell_sha256: [u8; 32],
    worker_sha256: [u8; 32],
}

fn parse_payload_header(bundle: &[u8]) -> Result<(PayloadHeader, &[u8]), String> {
    if bundle.len() < PAYLOAD_HEADER_LEN {
        return Err("embedded installer payload is truncated".to_owned());
    }
    if &bundle[0..8] != PAYLOAD_MAGIC {
        return Err("embedded installer payload magic mismatch".to_owned());
    }
    let version = u32::from_le_bytes([bundle[8], bundle[9], bundle[10], bundle[11]]);
    if version != PAYLOAD_VERSION {
        return Err(format!("unsupported payload format version {version}"));
    }
    let algorithm = u32::from_le_bytes([bundle[12], bundle[13], bundle[14], bundle[15]]);
    if algorithm != COMPRESS_ALGORITHM_LZMS {
        return Err(format!("unsupported compression algorithm {algorithm}"));
    }

    let shell_size_u64 = u64::from_le_bytes(bundle[16..24].try_into().unwrap_or([0; 8]));
    let worker_size_u64 = u64::from_le_bytes(bundle[24..32].try_into().unwrap_or([0; 8]));
    let compressed_size_u64 = u64::from_le_bytes(bundle[32..40].try_into().unwrap_or([0; 8]));

    let shell_size = usize::try_from(shell_size_u64)
        .map_err(|_| "shell payload size overflows platform address space".to_owned())?;
    let worker_size = usize::try_from(worker_size_u64)
        .map_err(|_| "worker payload size overflows platform address space".to_owned())?;
    let compressed_size = usize::try_from(compressed_size_u64)
        .map_err(|_| "compressed payload size overflows platform address space".to_owned())?;

    if shell_size == 0 || worker_size == 0 || compressed_size == 0 {
        return Err("embedded installer payload contains an empty entry".to_owned());
    }
    let total_uncompressed = shell_size
        .checked_add(worker_size)
        .ok_or_else(|| "payload uncompressed size overflow".to_owned())?;
    if total_uncompressed > MAX_UNCOMPRESSED_PAYLOAD_BYTES {
        return Err(format!(
            "payload uncompressed size ({total_uncompressed} bytes) exceeds safety cap"
        ));
    }
    let expected_bundle_len = PAYLOAD_HEADER_LEN
        .checked_add(compressed_size)
        .ok_or_else(|| "payload bundle size overflow".to_owned())?;
    if bundle.len() != expected_bundle_len {
        return Err(format!(
            "payload size mismatch (expected {expected_bundle_len} bytes, found {})",
            bundle.len()
        ));
    }

    let mut shell_sha256 = [0u8; 32];
    let mut worker_sha256 = [0u8; 32];
    shell_sha256.copy_from_slice(&bundle[40..72]);
    worker_sha256.copy_from_slice(&bundle[72..104]);

    let header = PayloadHeader {
        shell_size,
        worker_size,
        compressed_size,
        shell_sha256,
        worker_sha256,
    };
    Ok((header, &bundle[PAYLOAD_HEADER_LEN..]))
}

struct ExtractedPayload {
    shell_bytes: Vec<u8>,
    worker_bytes: Vec<u8>,
}

fn extract_and_verify_payload(bundle: &[u8]) -> Result<ExtractedPayload, String> {
    let (header, compressed) = parse_payload_header(bundle)?;
    let total_uncompressed = header.shell_size + header.worker_size;

    let mut raw = Vec::new();
    raw.try_reserve_exact(total_uncompressed)
        .map_err(|_| format!("out of memory allocating {total_uncompressed} bytes for payload"))?;
    raw.resize(total_uncompressed, 0);

    let mut actual_len: usize = 0;
    // SAFETY: `compressed` and `raw` are valid slices with exact lengths passed to C++ FFI.
    let rc = unsafe {
        feather_decompress_lzms(
            compressed.as_ptr(),
            compressed.len(),
            raw.as_mut_ptr(),
            raw.len(),
            &mut actual_len,
        )
    };
    if rc != 0 {
        return Err(format!("LZMS decompression failed (Win32 error {rc})"));
    }
    if actual_len != total_uncompressed {
        return Err(format!(
            "LZMS decompressed length mismatch (expected {total_uncompressed}, got {actual_len})"
        ));
    }

    let worker_bytes = raw.split_off(header.shell_size);
    let shell_bytes = raw;

    if sha256::sha256(&shell_bytes) != header.shell_sha256 {
        return Err("integrity check failed: feather.exe SHA-256 mismatch".to_owned());
    }
    if sha256::sha256(&worker_bytes) != header.worker_sha256 {
        return Err("integrity check failed: feather-viewer.exe SHA-256 mismatch".to_owned());
    }

    Ok(ExtractedPayload {
        shell_bytes,
        worker_bytes,
    })
}

fn to_wide_null(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn str_to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

fn known_folder_path(folder_id: i32) -> Result<PathBuf, String> {
    let mut buf = vec![0u16; 1024];
    let mut len: usize = 0;
    // SAFETY: `buf` has capacity `buf.len()` wide characters and `len` is a valid out pointer.
    let rc = unsafe { feather_get_known_folder(folder_id, buf.as_mut_ptr(), buf.len(), &mut len) };
    if rc != 0 {
        return Err(format!(
            "SHGetKnownFolderPath({folder_id}) failed (code 0x{rc:08X})"
        ));
    }
    let os = std::ffi::OsString::from_wide(&buf[..len]);
    Ok(PathBuf::from(os))
}

fn default_install_dir() -> Result<PathBuf, String> {
    let local_app_data = known_folder_path(FOLDER_LOCAL_APPDATA)?;
    Ok(local_app_data.join("Programs").join("Feather"))
}

fn normalize_install_dir(raw: &Path) -> Result<PathBuf, String> {
    let abs = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| format!("failed to resolve current directory: {e}"))?
            .join(raw)
    };

    let mut clean = PathBuf::new();
    for comp in abs.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                clean.pop();
            }
            other => clean.push(other.as_os_str()),
        }
    }

    // Refuse installing or uninstalling directly at a drive/filesystem root (e.g. `C:\`).
    if clean.parent().is_none() || clean.file_name().is_none() {
        return Err(format!(
            "refusing to use filesystem root as install directory: {}",
            clean.display()
        ));
    }

    Ok(clean)
}

fn resolve_install_dir(opts: &CliOptions) -> Result<PathBuf, String> {
    if let Some(ref custom) = opts.install_dir {
        return normalize_install_dir(custom);
    }

    if opts.uninstall
        && let Ok(exe) = std::env::current_exe()
        && exe
            .file_name()
            .and_then(OsStr::to_str)
            .is_some_and(|name| name.eq_ignore_ascii_case("uninstall.exe"))
        && let Some(parent) = exe.parent()
    {
        return normalize_install_dir(parent);
    }

    normalize_install_dir(&default_install_dir()?)
}

fn write_file_atomic(target: &Path, bytes: &[u8]) -> Result<(), String> {
    let file_name = target
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or("payload");
    let tmp = target.with_file_name(format!("{file_name}.tmp"));

    if let Err(err) = fs::write(&tmp, bytes) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("failed to write {}: {err}", tmp.display()));
    }

    if let Err(err) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(format!(
            "failed to install {} (is Feather Browser currently running?): {err}",
            target.display()
        ));
    }
    Ok(())
}

fn paths_refer_to_same_file(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca
            .as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case(&cb.as_os_str().to_string_lossy()),
        _ => a
            .as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case(&b.as_os_str().to_string_lossy()),
    }
}

fn build_default_config_json(engine: EngineChoice) -> String {
    format!(
        "{{\n  \"engine\": \"{}\",\n  \"search_url\": \"https://www.google.com/search?q={{}}\",\n  \"suspend_after_secs\": 30,\n  \"discard_after_secs\": 600,\n  \"memory_budget_mb\": 1200,\n  \"block_trackers\": true,\n  \"restore_session\": true,\n  \"process_per_site\": false,\n  \"remote_debugging_port\": 0\n}}\n",
        engine.cli_value()
    )
}

fn write_config_if_absent(config_dir: &Path, engine: EngineChoice) -> Result<(), String> {
    fs::create_dir_all(config_dir).map_err(|e| {
        format!(
            "failed to create config directory {}: {e}",
            config_dir.display()
        )
    })?;

    let config_path = config_dir.join("config.json");
    match OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&config_path)
    {
        Ok(mut file) => {
            let content = build_default_config_json(engine);
            file.write_all(content.as_bytes())
                .map_err(|e| format!("failed to write {}: {e}", config_path.display()))?;
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(err) => Err(format!("failed to create {}: {err}", config_path.display())),
    }
}

fn create_shortcut(
    lnk_path: &Path,
    target_exe: &Path,
    engine: EngineChoice,
    install_dir: &Path,
) -> Result<(), String> {
    if let Some(parent) = lnk_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create shortcut folder {}: {e}", parent.display()))?;
    }

    let lnk_w = to_wide_null(lnk_path.as_os_str());
    let target_w = to_wide_null(target_exe.as_os_str());
    let args_w = str_to_wide_null(&format!("--engine {}", engine.cli_value()));
    let work_w = to_wide_null(install_dir.as_os_str());
    let icon_w = to_wide_null(target_exe.as_os_str());
    let desc_w = str_to_wide_null("Feather Browser");

    // SAFETY: All wide strings are NUL-terminated for the duration of the FFI call.
    let rc = unsafe {
        feather_create_shortcut(
            lnk_w.as_ptr(),
            target_w.as_ptr(),
            args_w.as_ptr(),
            work_w.as_ptr(),
            icon_w.as_ptr(),
            0,
            desc_w.as_ptr(),
        )
    };
    if rc != 0 {
        return Err(format!(
            "failed to create shortcut {} (code 0x{rc:08X})",
            lnk_path.display()
        ));
    }
    Ok(())
}

fn create_user_shortcuts(
    install_dir: &Path,
    target_exe: &Path,
    engine: EngineChoice,
) -> Result<(), String> {
    let start_menu = known_folder_path(FOLDER_START_MENU_PROGRAMS)?;
    create_shortcut(
        &start_menu.join("Feather Browser.lnk"),
        target_exe,
        engine,
        install_dir,
    )?;

    let desktop = known_folder_path(FOLDER_DESKTOP)?;
    create_shortcut(
        &desktop.join("Feather Browser.lnk"),
        target_exe,
        engine,
        install_dir,
    )?;
    Ok(())
}

fn remove_file_if_exists(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("failed to remove {}: {err}", path.display())),
    }
}

fn remove_user_shortcuts() -> Result<(), String> {
    if let Ok(start_menu) = known_folder_path(FOLDER_START_MENU_PROGRAMS) {
        remove_file_if_exists(&start_menu.join("Feather Browser.lnk"))?;
    }
    if let Ok(desktop) = known_folder_path(FOLDER_DESKTOP) {
        remove_file_if_exists(&desktop.join("Feather Browser.lnk"))?;
    }
    Ok(())
}

fn register_installed_app(install_dir: &Path, total_bytes: u64) -> Result<(), String> {
    let size_kb = u32::try_from(total_bytes.div_ceil(1024)).unwrap_or(u32::MAX);
    let dir_w = to_wide_null(install_dir.as_os_str());
    let ver_w = str_to_wide_null(APP_VERSION);

    // SAFETY: `dir_w` and `ver_w` are NUL-terminated UTF-16 buffers.
    let rc = unsafe { feather_register_uninstall(dir_w.as_ptr(), ver_w.as_ptr(), size_kb) };
    if rc != 0 {
        return Err(format!(
            "failed to register Feather Browser in Installed Apps (Win32 error {rc})"
        ));
    }
    Ok(())
}

fn unregister_installed_app() -> Result<(), String> {
    // SAFETY: Pure Win32 registry delete call with no pointer arguments.
    let rc = unsafe { feather_unregister_uninstall() };
    if rc != 0 {
        return Err(format!(
            "failed to remove Installed Apps registry entry (Win32 error {rc})"
        ));
    }
    Ok(())
}

fn run_install(opts: &CliOptions) -> Result<(), String> {
    let install_dir = resolve_install_dir(opts)?;
    let mut engine = opts.engine;

    if !opts.silent {
        let dir_w = to_wide_null(install_dir.as_os_str());
        let mut choice: i32 = CHOICE_CANCEL;
        // SAFETY: `dir_w` is NUL-terminated UTF-16 and `choice` is a valid out pointer.
        let rc = unsafe { feather_ui_show_install_dialog(dir_w.as_ptr(), &mut choice) };
        if rc != 0 {
            return Err(format!(
                "failed to display setup window (HRESULT 0x{rc:08X})"
            ));
        }
        engine = match choice {
            CHOICE_RUST_ENGINE => EngineChoice::Feather,
            CHOICE_WEBVIEW2_ENGINE => EngineChoice::WebView2,
            _ => return Ok(()),
        };
    }

    let payload = extract_and_verify_payload(EMBEDDED_PAYLOAD)?;

    fs::create_dir_all(&install_dir).map_err(|e| {
        format!(
            "failed to create install directory {}: {e}",
            install_dir.display()
        )
    })?;

    let shell_dst = install_dir.join("feather.exe");
    let worker_dst = install_dir.join("feather-viewer.exe");
    let uninstall_dst = install_dir.join("uninstall.exe");

    write_file_atomic(&shell_dst, &payload.shell_bytes)?;
    write_file_atomic(&worker_dst, &payload.worker_bytes)?;

    let current_exe =
        std::env::current_exe().map_err(|e| format!("failed to locate current executable: {e}"))?;
    let self_len = fs::metadata(&current_exe).map(|m| m.len()).unwrap_or(0);
    if !paths_refer_to_same_file(&current_exe, &uninstall_dst) {
        let uninstall_tmp = install_dir.join("uninstall.exe.tmp");
        fs::copy(&current_exe, &uninstall_tmp).map_err(|e| {
            let _ = fs::remove_file(&uninstall_tmp);
            format!("failed to copy uninstaller to {}: {e}", uninstall_tmp.display())
        })?;
        fs::rename(&uninstall_tmp, &uninstall_dst).map_err(|e| {
            let _ = fs::remove_file(&uninstall_tmp);
            format!(
                "failed to install {}: {e}",
                uninstall_dst.display()
            )
        })?;
    }

    if !opts.no_config {
        let config_dir = known_folder_path(FOLDER_LOCAL_APPDATA)?.join("Feather");
        write_config_if_absent(&config_dir, engine)?;
    }

    if !opts.no_shortcuts {
        create_user_shortcuts(&install_dir, &shell_dst, engine)?;
    }

    if !opts.no_registry {
        let total_bytes =
            payload.shell_bytes.len() as u64 + payload.worker_bytes.len() as u64 + self_len;
        register_installed_app(&install_dir, total_bytes)?;
    }

    if !opts.silent {
        let dir_w = to_wide_null(install_dir.as_os_str());
        let label_w = str_to_wide_null(engine.display_label());
        let mut launch: i32 = 0;
        // SAFETY: All pointers are valid NUL-terminated UTF-16 buffers / valid out pointer.
        let rc = unsafe {
            feather_ui_show_install_complete_dialog(dir_w.as_ptr(), label_w.as_ptr(), &mut launch)
        };
        if rc != 0 {
            return Err(format!(
                "failed to display completion dialog (HRESULT 0x{rc:08X})"
            ));
        }
        if launch != 0 {
            let exe_w = to_wide_null(shell_dst.as_os_str());
            let eng_w = str_to_wide_null(engine.cli_value());
            // SAFETY: All pointers are valid NUL-terminated UTF-16 buffers.
            let launch_rc =
                unsafe { feather_launch_browser(exe_w.as_ptr(), eng_w.as_ptr(), dir_w.as_ptr()) };
            if launch_rc != 0 {
                return Err(format!(
                    "installed successfully, but failed to launch feather.exe (Win32 error {launch_rc})"
                ));
            }
        }
    }

    Ok(())
}

fn run_uninstall(opts: &CliOptions) -> Result<(), String> {
    let install_dir = resolve_install_dir(opts)?;

    if !opts.silent {
        let dir_w = to_wide_null(install_dir.as_os_str());
        let mut confirmed: i32 = 0;
        // SAFETY: `dir_w` is NUL-terminated UTF-16 and `confirmed` is a valid out pointer.
        let rc = unsafe { feather_ui_show_uninstall_confirm_dialog(dir_w.as_ptr(), &mut confirmed) };
        if rc != 0 {
            return Err(format!(
                "failed to display uninstall dialog (HRESULT 0x{rc:08X})"
            ));
        }
        if confirmed == 0 {
            return Ok(());
        }
    }

    for name in [
        "feather.exe",
        "feather-viewer.exe",
        "feather.exe.tmp",
        "feather-viewer.exe.tmp",
        "uninstall.exe.tmp",
    ] {
        remove_file_if_exists(&install_dir.join(name))?;
    }

    if !opts.no_shortcuts {
        remove_user_shortcuts()?;
    }

    if !opts.no_registry {
        unregister_installed_app()?;
    }

    let uninstall_exe = install_dir.join("uninstall.exe");
    let running_from_uninstall = std::env::current_exe()
        .map(|exe| paths_refer_to_same_file(&exe, &uninstall_exe))
        .unwrap_or(false);

    if running_from_uninstall {
        if !opts.silent {
            // SAFETY: Self-contained Win32 dialog with no external pointers.
            unsafe {
                feather_ui_show_uninstall_complete_dialog();
            }
        }
        let dir_w = to_wide_null(install_dir.as_os_str());
        let exe_w = to_wide_null(uninstall_exe.as_os_str());
        // SAFETY: Both buffers are valid NUL-terminated UTF-16 paths.
        let rc = unsafe { feather_schedule_self_delete(dir_w.as_ptr(), exe_w.as_ptr()) };
        if rc != 0 {
            return Err(format!(
                "removed binaries, but failed to schedule self-cleanup (Win32 error {rc})"
            ));
        }
    } else {
        remove_file_if_exists(&uninstall_exe)?;
        // Remove install directory only if empty; ignore errors if user files remain.
        let _ = fs::remove_dir(&install_dir);
        if !opts.silent {
            // SAFETY: Self-contained Win32 dialog with no external pointers.
            unsafe {
                feather_ui_show_uninstall_complete_dialog();
            }
        }
    }

    Ok(())
}

fn print_help() {
    println!(
        "Feather Browser Setup v{APP_VERSION}\n\
         \n\
         Usage:\n\
           FeatherSetup.exe [OPTIONS]\n\
         \n\
         Options:\n\
           --silent                  Run without interactive GUI dialogs\n\
           --install-dir <path>      Override install folder (default: %LOCALAPPDATA%\\Programs\\Feather)\n\
           --engine feather|webview2 Default engine written to config/shortcuts (default: feather)\n\
           --no-shortcuts            Skip Start Menu and Desktop shortcut creation/removal\n\
           --no-registry             Skip HKCU Installed Apps registry registration/removal\n\
           --no-config               Skip creating %LOCALAPPDATA%\\Feather\\config.json\n\
           --uninstall               Uninstall Feather Browser\n\
           --help, -h                Show this help text"
    );
}

fn report_error(silent: bool, message: &str) {
    if silent {
        // SAFETY: Attaches parent console only when stdio handles are missing.
        unsafe {
            feather_attach_parent_console_if_needed();
        }
        eprintln!("FeatherSetup: {message}");
    } else {
        let title_w = str_to_wide_null("Feather Browser Setup");
        let msg_w = str_to_wide_null(message);
        // SAFETY: Both buffers are valid NUL-terminated UTF-16 strings.
        unsafe {
            feather_ui_show_error_dialog(title_w.as_ptr(), msg_w.as_ptr());
        }
    }
}

fn main() -> ExitCode {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let opts = match parse_cli(&raw_args) {
        Ok(opts) => opts,
        Err(err) => {
            let silent = raw_args
                .iter()
                .any(|a| a == "--silent" || a == "/S" || a == "/silent");
            report_error(silent, &err);
            return ExitCode::FAILURE;
        }
    };

    if opts.help {
        // SAFETY: Attaches parent console only when stdio handles are missing.
        unsafe {
            feather_attach_parent_console_if_needed();
        }
        print_help();
        return ExitCode::SUCCESS;
    }

    let result = if opts.uninstall {
        run_uninstall(&opts)
    } else {
        run_install(&opts)
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            report_error(opts.silent, &err);
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len() * 2);
        for b in bytes {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "{b:02x}");
        }
        out
    }

    #[test]
    fn sha256_matches_fips_vectors() {
        assert_eq!(
            hex(&sha256::sha256(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex(&sha256::sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex(&sha256::sha256(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn cli_parsing_supports_all_installer_flags() {
        let opts = parse_cli([
            "--silent",
            "--install-dir",
            r"C:\Temp\FeatherTest",
            "--engine",
            "webview2",
            "--no-shortcuts",
            "--no-registry",
            "--no-config",
            "--uninstall",
        ])
        .expect("parse valid flags");
        assert!(opts.silent);
        assert!(opts.uninstall);
        assert_eq!(opts.install_dir, Some(PathBuf::from(r"C:\Temp\FeatherTest")));
        assert_eq!(opts.engine, EngineChoice::WebView2);
        assert!(opts.no_shortcuts);
        assert!(opts.no_registry);
        assert!(opts.no_config);

        let eq_opts = parse_cli(["--engine=feather", "--install-dir=D:\\Apps\\Feather"])
            .expect("parse equals flags");
        assert_eq!(eq_opts.engine, EngineChoice::Feather);
        assert_eq!(eq_opts.install_dir, Some(PathBuf::from(r"D:\Apps\Feather")));

        assert!(parse_cli(["--engine", "gecko"]).is_err());
        assert!(parse_cli(["--install-dir", ""]).is_err());
        assert!(parse_cli(["--bogus-flag"]).is_err());
    }

    #[test]
    fn payload_header_rejects_corrupt_or_oversized_inputs() {
        assert!(parse_payload_header(b"short").is_err());

        let mut bad_magic = vec![0u8; PAYLOAD_HEADER_LEN + 4];
        bad_magic[0..8].copy_from_slice(b"BADMAGIC");
        assert!(parse_payload_header(&bad_magic).is_err());

        let mut oversized = vec![0u8; PAYLOAD_HEADER_LEN + 4];
        oversized[0..8].copy_from_slice(PAYLOAD_MAGIC);
        oversized[8..12].copy_from_slice(&PAYLOAD_VERSION.to_le_bytes());
        oversized[12..16].copy_from_slice(&COMPRESS_ALGORITHM_LZMS.to_le_bytes());
        oversized[16..24].copy_from_slice(&((MAX_UNCOMPRESSED_PAYLOAD_BYTES as u64) + 1).to_le_bytes());
        oversized[24..32].copy_from_slice(&1u64.to_le_bytes());
        oversized[32..40].copy_from_slice(&4u64.to_le_bytes());
        assert!(parse_payload_header(&oversized).is_err());
    }

    #[test]
    fn embedded_payload_decompresses_and_verifies_sha256() {
        let extracted =
            extract_and_verify_payload(EMBEDDED_PAYLOAD).expect("embedded payload must verify");
        assert!(extracted.shell_bytes.starts_with(b"MZ"));
        assert!(extracted.worker_bytes.starts_with(b"MZ"));
    }

    #[test]
    fn write_config_if_absent_does_not_clobber_existing_file() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "feather-installer-cfg-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp_dir);

        write_config_if_absent(&tmp_dir, EngineChoice::Feather).expect("initial write");
        let cfg_path = tmp_dir.join("config.json");
        let first = fs::read_to_string(&cfg_path).expect("read initial config");
        assert!(first.contains(r#""engine": "feather""#));

        fs::write(&cfg_path, r#"{"engine": "webview2", "custom": true}"#)
            .expect("simulate user edit");
        write_config_if_absent(&tmp_dir, EngineChoice::Feather)
            .expect("must not fail or overwrite");
        let second = fs::read_to_string(&cfg_path).expect("read preserved config");
        assert_eq!(second, r#"{"engine": "webview2", "custom": true}"#);

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn normalize_install_dir_rejects_filesystem_root() {
        assert!(normalize_install_dir(Path::new(r"C:\")).is_err());
        let ok = normalize_install_dir(Path::new(r"C:\Users\Test\AppData\Local\Programs\Feather"))
            .expect("valid dir");
        assert_eq!(
            ok,
            PathBuf::from(r"C:\Users\Test\AppData\Local\Programs\Feather")
        );
    }
}

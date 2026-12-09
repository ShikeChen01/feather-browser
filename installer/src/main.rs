//! Native Windows Installer & Uninstaller for Feather Browser
//! (`FeatherLiteSetup.exe` and `FeatherFullSetup.exe`).
//!
//! Embeds LZMS-compressed `feather.exe` and `feather-viewer.exe` payloads verified
//! by SHA-256, presents a native Windows 11 `TaskDialogIndirect` GUI when double-clicked,
//! supports side-by-side Lite/Full installations with isolated install folders,
//! shortcuts, and Installed Apps registry keys, and supports `--silent` CLI automation
//! for scripted deployment and verification.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod sha256;

use std::ffi::OsStr;
use std::fs;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const COMPILED_EDITION: &str = env!("FEATHER_EDITION_RESOLVED");
const PAYLOAD_MAGIC: &[u8; 8] = b"FTHRPK01";
const PAYLOAD_VERSION: u32 = 1;
const COMPRESS_ALGORITHM_LZMS: u32 = 5;
const PAYLOAD_HEADER_LEN: usize = 104;
const MAX_UNCOMPRESSED_PAYLOAD_BYTES: usize = 256 * 1024 * 1024;

const FOLDER_LOCAL_APPDATA: i32 = 0;
const FOLDER_START_MENU_PROGRAMS: i32 = 1;
const FOLDER_DESKTOP: i32 = 2;

const EDITION_LITE: i32 = 0;
const EDITION_FULL: i32 = 1;

const CHOICE_CANCEL: i32 = 0;
const CHOICE_PRIMARY: i32 = 1;
const CHOICE_SECONDARY: i32 = 2;

const STATUS_FRESH: i32 = 0;
const STATUS_OLDER: i32 = 1;
const STATUS_WRONG: i32 = 2;
const STATUS_UP_TO_DATE: i32 = 3;

const WIN32_ERROR_FILE_NOT_FOUND: u32 = 2;
const WIN32_ERROR_PATH_NOT_FOUND: u32 = 3;
const PROCESS_STOP_TIMEOUT_MS: u32 = 3_000;
const FILE_RETRY_ATTEMPTS: usize = 10;
const FILE_RETRY_DELAY_MS: u64 = 100;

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
        reg_subkey: *const u16,
        app_name: *const u16,
        install_dir: *const u16,
        display_version: *const u16,
        payload_sha256: *const u16,
        estimated_size_kb: u32,
    ) -> u32;
    fn feather_query_installed_app(
        reg_subkey: *const u16,
        out_version_buf: *mut u16,
        out_version_cap: usize,
        out_version_len: *mut usize,
        out_install_dir_buf: *mut u16,
        out_install_dir_cap: usize,
        out_install_dir_len: *mut usize,
        out_payload_sha256_buf: *mut u16,
        out_payload_sha256_cap: usize,
        out_payload_sha256_len: *mut usize,
    ) -> u32;
    fn feather_unregister_uninstall(reg_subkey: *const u16) -> u32;
    fn feather_detect_webview2_runtime(
        out_ver_buf: *mut u16,
        out_ver_cap: usize,
        out_ver_len: *mut usize,
    ) -> u32;
    fn feather_stop_running_processes(
        dir_path: *const u16,
        timeout_ms: u32,
        out_stopped_count: *mut u32,
    ) -> u32;
    fn feather_ui_show_install_dialog(
        app_name: *const u16,
        edition: i32,
        install_dir: *const u16,
        app_version: *const u16,
        install_status: i32,
        status_summary: *const u16,
        out_choice: *mut i32,
    ) -> u32;
    fn feather_ui_show_install_complete_dialog(
        app_name: *const u16,
        install_dir: *const u16,
        app_version: *const u16,
        mode_label: *const u16,
        was_reinstall: i32,
        out_launch: *mut i32,
    ) -> u32;
    fn feather_ui_show_uninstall_confirm_dialog(
        app_name: *const u16,
        install_dir: *const u16,
        out_confirmed: *mut i32,
    ) -> u32;
    fn feather_ui_show_uninstall_complete_dialog(app_name: *const u16);
    fn feather_ui_show_error_dialog(title: *const u16, message: *const u16);
    fn feather_launch_browser(
        exe_path: *const u16,
        launch_args: *const u16,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LaunchProfile {
    engine: EngineChoice,
    native_ui: bool,
    launch_args: &'static str,
    display_label: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Edition {
    Lite,
    Full,
}

impl Edition {
    fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("lite") {
            Ok(Self::Lite)
        } else if trimmed.eq_ignore_ascii_case("full") {
            Ok(Self::Full)
        } else {
            Err(format!(
                "invalid edition '{raw}' (expected 'lite' or 'full')"
            ))
        }
    }

    fn current() -> Self {
        Self::parse(COMPILED_EDITION).unwrap_or(Self::Lite)
    }

    fn as_cli_name(self) -> &'static str {
        match self {
            Self::Lite => "lite",
            Self::Full => "full",
        }
    }

    fn as_ffi(self) -> i32 {
        match self {
            Self::Lite => EDITION_LITE,
            Self::Full => EDITION_FULL,
        }
    }

    fn app_name(self) -> &'static str {
        match self {
            Self::Lite => "Feather Browser Lite",
            Self::Full => "Feather Browser Full",
        }
    }

    fn setup_title(self) -> &'static str {
        match self {
            Self::Lite => "Feather Browser Lite Setup",
            Self::Full => "Feather Browser Full Setup",
        }
    }

    fn setup_exe_name(self) -> &'static str {
        match self {
            Self::Lite => "FeatherLiteSetup.exe",
            Self::Full => "FeatherFullSetup.exe",
        }
    }

    fn setup_log_prefix(self) -> &'static str {
        match self {
            Self::Lite => "FeatherLiteSetup",
            Self::Full => "FeatherFullSetup",
        }
    }

    fn default_data_subdir(self) -> &'static str {
        match self {
            Self::Lite => "Feather Lite",
            Self::Full => "Feather Full",
        }
    }

    fn default_install_subdir(self) -> &'static str {
        match self {
            Self::Lite => "Feather Lite",
            Self::Full => "Feather Full",
        }
    }

    fn default_install_dir_from(self, local_app_data: &Path) -> PathBuf {
        local_app_data
            .join("Programs")
            .join(self.default_install_subdir())
    }

    fn shortcut_name(self) -> &'static str {
        match self {
            Self::Lite => "Feather Browser Lite.lnk",
            Self::Full => "Feather Browser Full.lnk",
        }
    }

    fn reg_subkey(self) -> &'static str {
        match self {
            Self::Lite => r"Software\Microsoft\Windows\CurrentVersion\Uninstall\FeatherBrowserLite",
            Self::Full => r"Software\Microsoft\Windows\CurrentVersion\Uninstall\FeatherBrowserFull",
        }
    }

    fn default_engine(self) -> EngineChoice {
        match self {
            Self::Lite => EngineChoice::Feather,
            Self::Full => EngineChoice::WebView2,
        }
    }

    fn default_native_ui(self) -> bool {
        match self {
            Self::Lite | Self::Full => true,
        }
    }

    fn default_launch_profile(self) -> LaunchProfile {
        match self {
            Self::Lite => LaunchProfile {
                engine: EngineChoice::Feather,
                native_ui: true,
                launch_args: "--engine feather --native-ui",
                display_label: "Feather Lite (Pure Rust, Zero WebView2 \u{2014} Native Win32 UI)",
            },
            Self::Full => LaunchProfile {
                engine: EngineChoice::WebView2,
                native_ui: true,
                launch_args: "--engine webview2 --native-ui",
                display_label:
                    "Feather Full (Tuned WebView2 + Native UI \u{2014} 100% Web Compatibility)",
            },
        }
    }

    fn resolve_dialog_choice(self, choice: i32) -> Option<LaunchProfile> {
        match (self, choice) {
            (Self::Lite, CHOICE_PRIMARY) => Some(self.default_launch_profile()),
            (Self::Lite, CHOICE_SECONDARY) => Some(LaunchProfile {
                engine: EngineChoice::Feather,
                native_ui: false,
                launch_args: "--engine feather --webview-ui",
                display_label: "Feather Rust Engine + HTML Toolbar",
            }),
            (Self::Full, CHOICE_PRIMARY) => Some(self.default_launch_profile()),
            (Self::Full, CHOICE_SECONDARY) => Some(LaunchProfile {
                engine: EngineChoice::WebView2,
                native_ui: false,
                launch_args: "--engine webview2 --webview-ui",
                display_label: "Feather Full (WebView2 + HTML Toolbar)",
            }),
            _ => None,
        }
    }

    fn resolve_cli_profile(
        self,
        engine_override: Option<EngineChoice>,
        native_ui_override: Option<bool>,
    ) -> LaunchProfile {
        let engine = engine_override.unwrap_or_else(|| self.default_engine());
        let native_ui = native_ui_override.unwrap_or_else(|| self.default_native_ui());
        match engine {
            EngineChoice::WebView2 => {
                if native_ui {
                    LaunchProfile {
                        engine: EngineChoice::WebView2,
                        native_ui: true,
                        launch_args: "--engine webview2 --native-ui",
                        display_label:
                            "Feather Full (Tuned WebView2 + Native UI \u{2014} 100% Web Compatibility)",
                    }
                } else {
                    LaunchProfile {
                        engine: EngineChoice::WebView2,
                        native_ui: false,
                        launch_args: "--engine webview2 --webview-ui",
                        display_label: "Feather Full (WebView2 + HTML Toolbar)",
                    }
                }
            }
            EngineChoice::Feather => {
                if native_ui {
                    LaunchProfile {
                        engine: EngineChoice::Feather,
                        native_ui: true,
                        launch_args: "--engine feather --native-ui",
                        display_label:
                            "Feather Lite (Pure Rust, Zero WebView2 \u{2014} Native Win32 UI)",
                    }
                } else if self == Self::Lite {
                    LaunchProfile {
                        engine: EngineChoice::Feather,
                        native_ui: false,
                        launch_args: "--engine feather --webview-ui",
                        display_label: "Feather Rust Engine + HTML Toolbar",
                    }
                } else {
                    LaunchProfile {
                        engine: EngineChoice::Feather,
                        native_ui: false,
                        launch_args: "--engine feather",
                        display_label: "Feather Rust Engine (sandboxed)",
                    }
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct CliOptions {
    silent: bool,
    uninstall: bool,
    force: bool,
    check: bool,
    install_dir: Option<PathBuf>,
    engine: Option<EngineChoice>,
    native_ui: Option<bool>,
    no_shortcuts: bool,
    no_registry: bool,
    no_config: bool,
    help: bool,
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
            "--force" | "--reinstall" => opts.force = true,
            "--check" => opts.check = true,
            "--native-ui" => opts.native_ui = Some(true),
            "--webview-ui" => opts.native_ui = Some(false),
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
                opts.engine = Some(EngineChoice::parse(val.as_ref())?);
            }
            s if s.starts_with("--engine=") => {
                opts.engine = Some(EngineChoice::parse(&s["--engine=".len()..])?);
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

fn default_install_dir(edition: Edition) -> Result<PathBuf, String> {
    let local_app_data = known_folder_path(FOLDER_LOCAL_APPDATA)?;
    Ok(edition.default_install_dir_from(&local_app_data))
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

fn resolve_install_dir(edition: Edition, opts: &CliOptions) -> Result<PathBuf, String> {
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

    normalize_install_dir(&default_install_dir(edition)?)
}

fn is_retryable_lock_error(err: &std::io::Error) -> bool {
    if err.kind() == std::io::ErrorKind::PermissionDenied {
        return true;
    }
    matches!(err.raw_os_error(), Some(5 | 32 | 33))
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

    let mut last_err = None;
    for attempt in 0..FILE_RETRY_ATTEMPTS {
        match fs::rename(&tmp, target) {
            Ok(()) => return Ok(()),
            Err(err) if is_retryable_lock_error(&err) && attempt + 1 < FILE_RETRY_ATTEMPTS => {
                last_err = Some(err);
                std::thread::sleep(std::time::Duration::from_millis(FILE_RETRY_DELAY_MS));
            }
            Err(err) => {
                last_err = Some(err);
                break;
            }
        }
    }

    let _ = fs::remove_file(&tmp);
    let err = last_err.expect("rename loop exits only after capturing error");
    Err(format!(
        "failed to install {} (is Feather Browser currently running?): {err}",
        target.display()
    ))
}

fn sha256_hex(digest: &[u8; 32]) -> String {
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn payload_fingerprint(header: &PayloadHeader) -> String {
    format!(
        "{}:{}",
        sha256_hex(&header.shell_sha256),
        sha256_hex(&header.worker_sha256)
    )
}

fn file_matches_sha256(path: &Path, expected: &[u8; 32]) -> bool {
    match fs::read(path) {
        Ok(bytes) => sha256::sha256(&bytes) == *expected,
        Err(_) => false,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SemVer {
    major: u64,
    minor: u64,
    patch: u64,
    prerelease: Vec<String>,
}

impl SemVer {
    fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let trimmed = trimmed.strip_prefix('v').or_else(|| trimmed.strip_prefix('V')).unwrap_or(trimmed);
        // Strip optional SemVer build metadata (`+...`) which does not affect precedence.
        let without_build = trimmed.split('+').next()?;
        let (core, pre_opt) = match without_build.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (without_build, None),
        };
        let mut parts = core.split('.');
        let major = parts.next()?.parse::<u64>().ok()?;
        let minor = parts.next()?.parse::<u64>().ok()?;
        let patch = parts.next()?.parse::<u64>().ok()?;
        if parts.next().is_some() {
            return None;
        }
        let mut prerelease = Vec::new();
        if let Some(pre) = pre_opt {
            if pre.is_empty() {
                return None;
            }
            for ident in pre.split('.') {
                if ident.is_empty() {
                    return None;
                }
                prerelease.push(ident.to_owned());
            }
        }
        Some(Self {
            major,
            minor,
            patch,
            prerelease,
        })
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        match (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch)) {
            Ordering::Equal => {}
            ord => return ord,
        }
        match (self.prerelease.is_empty(), other.prerelease.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => {
                for (a, b) in self.prerelease.iter().zip(other.prerelease.iter()) {
                    let ord = match (a.parse::<u64>(), b.parse::<u64>()) {
                        (Ok(an), Ok(bn)) => an.cmp(&bn),
                        (Ok(_), Err(_)) => Ordering::Less,
                        (Err(_), Ok(_)) => Ordering::Greater,
                        (Err(_), Err(_)) => a.cmp(b),
                    };
                    if ord != Ordering::Equal {
                        return ord;
                    }
                }
                self.prerelease.len().cmp(&other.prerelease.len())
            }
        }
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct InstalledAppRegistry {
    display_version: Option<String>,
    install_location: Option<PathBuf>,
    payload_sha256: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InstallStatus {
    Fresh,
    OlderVersion,
    WrongOrCorrupted,
    UpToDate,
}

impl InstallStatus {
    fn as_ffi(self) -> i32 {
        match self {
            Self::Fresh => STATUS_FRESH,
            Self::OlderVersion => STATUS_OLDER,
            Self::WrongOrCorrupted => STATUS_WRONG,
            Self::UpToDate => STATUS_UP_TO_DATE,
        }
    }

    fn as_cli_name(self) -> &'static str {
        match self {
            Self::Fresh => "fresh",
            Self::OlderVersion => "older",
            Self::WrongOrCorrupted => "wrong",
            Self::UpToDate => "up-to-date",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ExistingInstall {
    status: InstallStatus,
    installed_version: Option<String>,
    previous_install_dir: Option<PathBuf>,
    reason: String,
}

impl ExistingInstall {
    fn dialog_summary(&self, edition: Edition, app_version: &str) -> String {
        let app_name = edition.app_name();
        match self.status {
            InstallStatus::Fresh => match edition {
                Edition::Lite => {
                    "Pure-Rust Windows browser with zero WebView2 dependency (~25 MiB/tab) \
                     and a crisp native Win32 toolbar."
                        .to_owned()
                }
                Edition::Full => {
                    "100% modern web compatibility powered by Windows WebView2, with built-in \
                     tracker blocking, automatic tab freezing, and Feather's sandboxed Rust \
                     engine included."
                        .to_owned()
                }
            },
            InstallStatus::OlderVersion => format!(
                "{}.\nSetup will automatically close any running {app_name} windows, remove \
                 older application files, and cleanly reinstall v{app_version}.\nYour settings \
                 and profile data will be preserved.",
                self.reason
            ),
            InstallStatus::WrongOrCorrupted => format!(
                "{}.\nSetup will automatically close any running {app_name} windows, remove \
                 mismatched files, and perform a clean reinstall of v{app_version}.\nYour \
                 settings and profile data will be preserved.",
                self.reason
            ),
            InstallStatus::UpToDate => format!(
                "{app_name} v{app_version} is already installed and all application files match \
                 this build.\nChoose a mode below to reinstall or switch defaults, or click \
                 Cancel to exit."
            ),
        }
    }
}

fn dirs_equal_ci(a: &Path, b: &Path) -> bool {
    let norm_a = normalize_install_dir(a).unwrap_or_else(|_| a.to_path_buf());
    let norm_b = normalize_install_dir(b).unwrap_or_else(|_| b.to_path_buf());
    norm_a
        .as_os_str()
        .to_string_lossy()
        .eq_ignore_ascii_case(&norm_b.as_os_str().to_string_lossy())
}

fn detect_existing_install(
    edition: Edition,
    install_dir: &Path,
    reg: Option<&InstalledAppRegistry>,
    header: &PayloadHeader,
    app_version: &str,
    require_registry: bool,
) -> ExistingInstall {
    let app_name = edition.app_name();
    let shell_path = install_dir.join("feather.exe");
    let worker_path = install_dir.join("feather-viewer.exe");
    let uninstall_path = install_dir.join("uninstall.exe");

    let has_shell = shell_path.is_file();
    let has_worker = worker_path.is_file();
    let has_uninstall = uninstall_path.is_file();
    let target_has_any = has_shell || has_worker || has_uninstall;

    let shell_ok = has_shell && file_matches_sha256(&shell_path, &header.shell_sha256);
    let worker_ok = has_worker && file_matches_sha256(&worker_path, &header.worker_sha256);

    let installed_version = reg.and_then(|r| r.display_version.clone());
    let raw_reg_dir = reg.and_then(|r| r.install_location.as_deref());
    let reg_dir_differs = raw_reg_dir.is_some_and(|dir| !dirs_equal_ci(dir, install_dir));
    let previous_install_dir = if reg_dir_differs {
        raw_reg_dir.and_then(|dir| normalize_install_dir(dir).ok())
    } else {
        None
    };

    if !target_has_any && reg.is_none() {
        return ExistingInstall {
            status: InstallStatus::Fresh,
            installed_version: None,
            previous_install_dir: None,
            reason: format!("No existing {app_name} installation detected"),
        };
    }

    if let Some(reg_info) = reg {
        let target_ver = SemVer::parse(app_version);
        let inst_ver = installed_version.as_deref().and_then(SemVer::parse);

        match (inst_ver, target_ver) {
            (Some(inst), Some(cur)) if inst < cur => {
                let reason = format!(
                    "Older version detected: {app_name} v{} (this setup installs v{app_version})",
                    installed_version.as_deref().unwrap_or("unknown")
                );
                return ExistingInstall {
                    status: InstallStatus::OlderVersion,
                    installed_version,
                    previous_install_dir,
                    reason,
                };
            }
            (Some(inst), Some(cur)) if inst > cur => {
                let reason = format!(
                    "Different version detected: {app_name} v{} (this setup installs v{app_version})",
                    installed_version.as_deref().unwrap_or("unknown")
                );
                return ExistingInstall {
                    status: InstallStatus::WrongOrCorrupted,
                    installed_version,
                    previous_install_dir,
                    reason,
                };
            }
            (None, _) => {
                return if let Some(ref raw_ver) = installed_version {
                    ExistingInstall {
                        status: InstallStatus::WrongOrCorrupted,
                        installed_version: installed_version.clone(),
                        previous_install_dir,
                        reason: format!(
                            "Unrecognized installed version '{raw_ver}' (expected v{app_version})"
                        ),
                    }
                } else {
                    ExistingInstall {
                        status: InstallStatus::OlderVersion,
                        installed_version: None,
                        previous_install_dir,
                        reason: format!(
                            "Legacy {app_name} installation detected without version metadata"
                        ),
                    }
                };
            }
            (Some(_), Some(_)) | (Some(_), None) => {}
        }

        if reg_dir_differs {
            let prev_display = raw_reg_dir
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "another folder".to_owned());
            return ExistingInstall {
                status: InstallStatus::WrongOrCorrupted,
                installed_version,
                previous_install_dir,
                reason: format!(
                    "Existing {app_name} installation found in a different folder ({prev_display})"
                ),
            };
        }

        let expected_fp = payload_fingerprint(header);
        let reg_fp_mismatch = reg_info
            .payload_sha256
            .as_deref()
            .is_some_and(|fp| !fp.eq_ignore_ascii_case(&expected_fp));

        if !has_shell || !has_worker || !has_uninstall {
            return ExistingInstall {
                status: InstallStatus::WrongOrCorrupted,
                installed_version,
                previous_install_dir,
                reason: format!("Installed {app_name} files are missing or incomplete"),
            };
        }

        if !shell_ok || !worker_ok || reg_fp_mismatch {
            return ExistingInstall {
                status: InstallStatus::WrongOrCorrupted,
                installed_version,
                previous_install_dir,
                reason: "Installed binaries do not match this release build (older or modified build detected)"
                    .to_owned(),
            };
        }

        return ExistingInstall {
            status: InstallStatus::UpToDate,
            installed_version,
            previous_install_dir: None,
            reason: format!("{app_name} v{app_version} is already installed and up to date"),
        };
    }

    // No registry entry found, but files already exist in `install_dir`.
    if !has_shell || !has_worker {
        return ExistingInstall {
            status: InstallStatus::WrongOrCorrupted,
            installed_version: None,
            previous_install_dir: None,
            reason: format!("Incomplete {app_name} files found in the install folder"),
        };
    }
    if !shell_ok || !worker_ok {
        return ExistingInstall {
            status: InstallStatus::OlderVersion,
            installed_version: None,
            previous_install_dir: None,
            reason: format!("Older or mismatched {app_name} binaries found in the install folder"),
        };
    }
    if !has_uninstall {
        return ExistingInstall {
            status: InstallStatus::WrongOrCorrupted,
            installed_version: None,
            previous_install_dir: None,
            reason: "Uninstaller (uninstall.exe) is missing from the install folder".to_owned(),
        };
    }
    if require_registry {
        return ExistingInstall {
            status: InstallStatus::WrongOrCorrupted,
            installed_version: None,
            previous_install_dir: None,
            reason: "Windows Installed Apps registration is missing for this installation"
                .to_owned(),
        };
    }

    ExistingInstall {
        status: InstallStatus::UpToDate,
        installed_version: None,
        previous_install_dir: None,
        reason: format!("{app_name} v{app_version} binaries match this release build"),
    }
}

fn query_installed_app(edition: Edition) -> Result<Option<InstalledAppRegistry>, String> {
    let subkey_w = str_to_wide_null(edition.reg_subkey());
    let mut ver_buf = vec![0u16; 128];
    let mut ver_len: usize = 0;
    let mut dir_buf = vec![0u16; 1024];
    let mut dir_len: usize = 0;
    let mut sha_buf = vec![0u16; 256];
    let mut sha_len: usize = 0;

    // SAFETY: `subkey_w` is NUL-terminated UTF-16 and all output buffers/length pointers are valid.
    let rc = unsafe {
        feather_query_installed_app(
            subkey_w.as_ptr(),
            ver_buf.as_mut_ptr(),
            ver_buf.len(),
            &mut ver_len,
            dir_buf.as_mut_ptr(),
            dir_buf.len(),
            &mut dir_len,
            sha_buf.as_mut_ptr(),
            sha_buf.len(),
            &mut sha_len,
        )
    };
    if rc == WIN32_ERROR_FILE_NOT_FOUND || rc == WIN32_ERROR_PATH_NOT_FOUND {
        return Ok(None);
    }
    if rc != 0 {
        return Err(format!(
            "failed to query existing installation in registry (Win32 error {rc})"
        ));
    }

    let display_version = if ver_len > 0 {
        Some(String::from_utf16_lossy(&ver_buf[..ver_len]))
    } else {
        None
    };
    let install_location = if dir_len > 0 {
        Some(PathBuf::from(std::ffi::OsString::from_wide(
            &dir_buf[..dir_len],
        )))
    } else {
        None
    };
    let payload_sha256 = if sha_len > 0 {
        Some(String::from_utf16_lossy(&sha_buf[..sha_len]))
    } else {
        None
    };

    Ok(Some(InstalledAppRegistry {
        display_version,
        install_location,
        payload_sha256,
    }))
}

fn stop_running_processes(dir: &Path) -> Result<u32, String> {
    if !dir.is_dir() {
        return Ok(0);
    }
    let dir_w = to_wide_null(dir.as_os_str());
    let mut stopped: u32 = 0;
    // SAFETY: `dir_w` is NUL-terminated UTF-16 and `stopped` is a valid out pointer.
    let rc =
        unsafe { feather_stop_running_processes(dir_w.as_ptr(), PROCESS_STOP_TIMEOUT_MS, &mut stopped) };
    if rc != 0 {
        return Err(format!(
            "failed to close running Feather Browser processes in {} (Win32 error {rc})",
            dir.display()
        ));
    }
    Ok(stopped)
}

fn clean_install_dir_binaries(dir: &Path, current_exe: &Path, remove_dir_if_empty: bool) -> Result<(), String> {
    if !dir.is_dir() {
        return Ok(());
    }
    stop_running_processes(dir)?;

    for name in [
        "feather.exe",
        "feather-viewer.exe",
        "feather.exe.tmp",
        "feather-viewer.exe.tmp",
        "uninstall.exe.tmp",
    ] {
        remove_file_if_exists(&dir.join(name))?;
    }

    let uninstall_exe = dir.join("uninstall.exe");
    if !paths_refer_to_same_file(current_exe, &uninstall_exe) {
        remove_file_if_exists(&uninstall_exe)?;
    }

    if remove_dir_if_empty {
        // Remove directory only if empty; leaves any unrelated user files untouched.
        let _ = fs::remove_dir(dir);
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

const DEFAULT_SEARCH_URL: &str = "https://html.duckduckgo.com/html/?q={}";
const LEGACY_GOOGLE_SEARCH_URL: &str = "https://www.google.com/search?q={}";
const MAX_JSON_DEPTH: usize = 64;

fn build_default_config_json(engine: EngineChoice, native_ui: bool) -> String {
    format!(
        "{{\n  \"engine\": \"{}\",\n  \"native_ui\": {},\n  \"search_url\": \"{DEFAULT_SEARCH_URL}\",\n  \"suspend_after_secs\": 30,\n  \"discard_after_secs\": 600,\n  \"memory_budget_mb\": 1200,\n  \"block_trackers\": true,\n  \"restore_session\": true,\n  \"process_per_site\": false,\n  \"remote_debugging_port\": 0\n}}\n",
        engine.cli_value(),
        native_ui,
    )
}

fn skip_json_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\r' | b'\n') {
        i += 1;
    }
    i
}

/// Scans a JSON string literal starting at `bytes[start] == b'"'`, returning
/// `(end_exclusive, decoded_value)` or `None` on invalid JSON syntax.
fn scan_json_string(text: &str, start: usize) -> Option<(usize, String)> {
    let bytes = text.as_bytes();
    if bytes.get(start) != Some(&b'"') {
        return None;
    }
    let mut i = start + 1;
    let mut out = String::new();
    while i < bytes.len() {
        match bytes[i] {
            b'"' => return Some((i + 1, out)),
            b'\\' => {
                i += 1;
                let esc = *bytes.get(i)?;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let hex = text.get(i + 1..i + 5)?;
                        let cp = u32::from_str_radix(hex, 16).ok()?;
                        if let Some(ch) = char::from_u32(cp) {
                            out.push(ch);
                        }
                        i += 4;
                    }
                    _ => return None,
                }
                i += 1;
            }
            b if b < 0x20 => return None,
            _ => {
                let ch = text[i..].chars().next()?;
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    None
}

/// Skips one JSON value starting at `start` (after whitespace) and returns its
/// exclusive end byte offset, or `None` if malformed or deeper than `MAX_JSON_DEPTH`.
fn skip_json_value(text: &str, start: usize, depth: usize) -> Option<usize> {
    if depth > MAX_JSON_DEPTH {
        return None;
    }
    let bytes = text.as_bytes();
    let i = skip_json_ws(bytes, start);
    let first = *bytes.get(i)?;
    match first {
        b'"' => scan_json_string(text, i).map(|(end, _)| end),
        b'{' => {
            let mut pos = skip_json_ws(bytes, i + 1);
            if bytes.get(pos) == Some(&b'}') {
                return Some(pos + 1);
            }
            loop {
                let (key_end, _) = scan_json_string(text, pos)?;
                pos = skip_json_ws(bytes, key_end);
                if bytes.get(pos) != Some(&b':') {
                    return None;
                }
                pos = skip_json_value(text, pos + 1, depth + 1)?;
                pos = skip_json_ws(bytes, pos);
                match bytes.get(pos) {
                    Some(&b',') => pos = skip_json_ws(bytes, pos + 1),
                    Some(&b'}') => return Some(pos + 1),
                    _ => return None,
                }
            }
        }
        b'[' => {
            let mut pos = skip_json_ws(bytes, i + 1);
            if bytes.get(pos) == Some(&b']') {
                return Some(pos + 1);
            }
            loop {
                pos = skip_json_value(text, pos, depth + 1)?;
                pos = skip_json_ws(bytes, pos);
                match bytes.get(pos) {
                    Some(&b',') => pos = skip_json_ws(bytes, pos + 1),
                    Some(&b']') => return Some(pos + 1),
                    _ => return None,
                }
            }
        }
        _ => {
            let mut pos = i;
            while pos < bytes.len()
                && !matches!(
                    bytes[pos],
                    b' ' | b'\t' | b'\r' | b'\n' | b',' | b'}' | b']'
                )
            {
                pos += 1;
            }
            (pos > i).then_some(pos)
        }
    }
}

/// Upgrades an existing `config.json` text cleanly in place:
/// - Updates top-level `"engine"` to `engine` (inserting it if absent).
/// - Updates top-level `"native_ui"` to `native_ui` (inserting it if absent).
/// - When `engine == EngineChoice::Feather` and top-level `"search_url"` is
///   still the legacy Google template, migrates it to [`DEFAULT_SEARCH_URL`].
/// - Preserves all other fields, custom search URLs, and formatting untouched.
///
/// Returns `None` if `existing` is not a valid top-level JSON object.
fn upgrade_config_json(existing: &str, engine: EngineChoice, native_ui: bool) -> Option<String> {
    let text = existing.strip_prefix('\u{FEFF}').unwrap_or(existing);
    let bytes = text.as_bytes();
    let open = skip_json_ws(bytes, 0);
    if bytes.get(open) != Some(&b'{') {
        return None;
    }

    let mut pos = skip_json_ws(bytes, open + 1);
    let mut has_entries = false;
    let mut engine_spans: Vec<(usize, usize)> = Vec::new();
    let mut native_ui_spans: Vec<(usize, usize)> = Vec::new();
    let mut search_url_entry: Option<(usize, usize, String)> = None;

    if bytes.get(pos) == Some(&b'}') {
        pos += 1;
    } else {
        has_entries = true;
        loop {
            let (key_end, key) = scan_json_string(text, pos)?;
            pos = skip_json_ws(bytes, key_end);
            if bytes.get(pos) != Some(&b':') {
                return None;
            }
            let val_start = skip_json_ws(bytes, pos + 1);
            let val_end = skip_json_value(text, val_start, 1)?;
            if key == "engine" {
                engine_spans.push((val_start, val_end));
            } else if key == "native_ui" {
                native_ui_spans.push((val_start, val_end));
            } else if key == "search_url"
                && bytes.get(val_start) == Some(&b'"')
                && let Some((str_end, decoded)) = scan_json_string(text, val_start)
                && str_end == val_end
            {
                search_url_entry = Some((val_start, val_end, decoded));
            }
            pos = skip_json_ws(bytes, val_end);
            match bytes.get(pos) {
                Some(&b',') => pos = skip_json_ws(bytes, pos + 1),
                Some(&b'}') => {
                    pos += 1;
                    break;
                }
                _ => return None,
            }
        }
    }

    if skip_json_ws(bytes, pos) != bytes.len() {
        return None;
    }

    let mut replacements: Vec<(usize, usize, String)> = Vec::new();
    for &(start, end) in &engine_spans {
        replacements.push((start, end, format!("\"{}\"", engine.cli_value())));
    }
    for &(start, end) in &native_ui_spans {
        replacements.push((start, end, native_ui.to_string()));
    }
    if engine == EngineChoice::Feather
        && let Some((start, end, decoded)) = search_url_entry
        && decoded == LEGACY_GOOGLE_SEARCH_URL
    {
        replacements.push((start, end, format!("\"{DEFAULT_SEARCH_URL}\"")));
    }

    let mut updated = text.to_owned();
    replacements.sort_by_key(|(start, _, _)| std::cmp::Reverse(*start));
    for (start, end, replacement) in replacements {
        updated.replace_range(start..end, &replacement);
    }

    let mut missing_fields: Vec<String> = Vec::new();
    if engine_spans.is_empty() {
        missing_fields.push(format!("\"engine\": \"{}\"", engine.cli_value()));
    }
    if native_ui_spans.is_empty() {
        missing_fields.push(format!("\"native_ui\": {native_ui}"));
    }

    if !missing_fields.is_empty() {
        let insertion = if !has_entries {
            format!("\n  {}\n", missing_fields.join(",\n  "))
        } else if updated.contains('\n') {
            format!("\n  {},", missing_fields.join(",\n  "))
        } else {
            format!("{}, ", missing_fields.join(", "))
        };
        updated.insert_str(open + 1, &insertion);
    }

    Some(updated)
}

fn write_or_upgrade_config(
    config_dir: &Path,
    engine: EngineChoice,
    native_ui: bool,
) -> Result<(), String> {
    fs::create_dir_all(config_dir).map_err(|e| {
        format!(
            "failed to create config directory {}: {e}",
            config_dir.display()
        )
    })?;

    let config_path = config_dir.join("config.json");
    match fs::read_to_string(&config_path) {
        Ok(existing) => {
            let content = match upgrade_config_json(&existing, engine, native_ui) {
                Some(upgraded) => upgraded,
                None if existing.trim().is_empty() => build_default_config_json(engine, native_ui),
                None => return Ok(()),
            };
            write_file_atomic(&config_path, content.as_bytes())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let content = build_default_config_json(engine, native_ui);
            write_file_atomic(&config_path, content.as_bytes())
        }
        Err(err) => Err(format!("failed to read {}: {err}", config_path.display())),
    }
}

fn create_shortcut(
    lnk_path: &Path,
    target_exe: &Path,
    launch_args: &str,
    install_dir: &Path,
    description: &str,
) -> Result<(), String> {
    if let Some(parent) = lnk_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create shortcut folder {}: {e}", parent.display()))?;
    }

    let lnk_w = to_wide_null(lnk_path.as_os_str());
    let target_w = to_wide_null(target_exe.as_os_str());
    let args_w = str_to_wide_null(launch_args);
    let work_w = to_wide_null(install_dir.as_os_str());
    let icon_w = to_wide_null(target_exe.as_os_str());
    let desc_w = str_to_wide_null(description);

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
    edition: Edition,
    install_dir: &Path,
    target_exe: &Path,
    launch_args: &str,
) -> Result<(), String> {
    let shortcut_name = edition.shortcut_name();
    let description = edition.app_name();

    let start_menu = known_folder_path(FOLDER_START_MENU_PROGRAMS)?;
    create_shortcut(
        &start_menu.join(shortcut_name),
        target_exe,
        launch_args,
        install_dir,
        description,
    )?;

    let desktop = known_folder_path(FOLDER_DESKTOP)?;
    create_shortcut(
        &desktop.join(shortcut_name),
        target_exe,
        launch_args,
        install_dir,
        description,
    )?;
    Ok(())
}

fn remove_file_if_exists(path: &Path) -> Result<(), String> {
    for attempt in 0..FILE_RETRY_ATTEMPTS {
        match fs::remove_file(path) {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) if is_retryable_lock_error(&err) && attempt + 1 < FILE_RETRY_ATTEMPTS => {
                std::thread::sleep(std::time::Duration::from_millis(FILE_RETRY_DELAY_MS));
            }
            Err(err) => return Err(format!("failed to remove {}: {err}", path.display())),
        }
    }
    Ok(())
}

fn remove_user_shortcuts(edition: Edition) -> Result<(), String> {
    let shortcut_name = edition.shortcut_name();
    if let Ok(start_menu) = known_folder_path(FOLDER_START_MENU_PROGRAMS) {
        remove_file_if_exists(&start_menu.join(shortcut_name))?;
    }
    if let Ok(desktop) = known_folder_path(FOLDER_DESKTOP) {
        remove_file_if_exists(&desktop.join(shortcut_name))?;
    }
    Ok(())
}

fn register_installed_app(
    edition: Edition,
    install_dir: &Path,
    fingerprint: &str,
    total_bytes: u64,
) -> Result<(), String> {
    let size_kb = u32::try_from(total_bytes.div_ceil(1024)).unwrap_or(u32::MAX);
    let subkey_w = str_to_wide_null(edition.reg_subkey());
    let name_w = str_to_wide_null(edition.app_name());
    let dir_w = to_wide_null(install_dir.as_os_str());
    let ver_w = str_to_wide_null(APP_VERSION);
    let fp_w = str_to_wide_null(fingerprint);

    // SAFETY: All UTF-16 buffers are NUL-terminated for the duration of the FFI call.
    let rc = unsafe {
        feather_register_uninstall(
            subkey_w.as_ptr(),
            name_w.as_ptr(),
            dir_w.as_ptr(),
            ver_w.as_ptr(),
            fp_w.as_ptr(),
            size_kb,
        )
    };
    if rc != 0 {
        return Err(format!(
            "failed to register {} in Installed Apps (Win32 error {rc})",
            edition.app_name()
        ));
    }
    Ok(())
}

fn detect_webview2_runtime_version() -> Option<String> {
    let mut buf = vec![0u16; 128];
    let mut len: usize = 0;
    // SAFETY: `buf` has capacity `buf.len()` and `len` is a valid out pointer.
    let rc = unsafe { feather_detect_webview2_runtime(buf.as_mut_ptr(), buf.len(), &mut len) };
    if rc == 0 && len > 0 && len <= buf.len() {
        Some(String::from_utf16_lossy(&buf[..len]))
    } else {
        None
    }
}

fn unregister_installed_app(edition: Edition) -> Result<(), String> {
    let subkey_w = str_to_wide_null(edition.reg_subkey());
    // SAFETY: `subkey_w` is NUL-terminated UTF-16 for the duration of the FFI call.
    let rc = unsafe { feather_unregister_uninstall(subkey_w.as_ptr()) };
    if rc != 0 {
        return Err(format!(
            "failed to remove {} Installed Apps registry entry (Win32 error {rc})",
            edition.app_name()
        ));
    }
    Ok(())
}

fn run_install(edition: Edition, opts: &CliOptions) -> Result<(), String> {
    let install_dir = resolve_install_dir(edition, opts)?;
    let (header, _) = parse_payload_header(EMBEDDED_PAYLOAD)?;
    let reg_info = if opts.no_registry {
        None
    } else {
        query_installed_app(edition)?
    };
    let existing = detect_existing_install(
        edition,
        &install_dir,
        reg_info.as_ref(),
        &header,
        APP_VERSION,
        !opts.no_registry,
    );

    if opts.check {
        // SAFETY: Attaches parent console only when stdio handles are missing.
        unsafe {
            feather_attach_parent_console_if_needed();
        }
        println!("edition={}", edition.as_cli_name());
        println!("status={}", existing.status.as_cli_name());
        println!("installer_version={APP_VERSION}");
        println!(
            "installed_version={}",
            existing.installed_version.as_deref().unwrap_or("none")
        );
        println!("install_dir={}", install_dir.display());
        println!("detail={}", existing.reason);
        return Ok(());
    }

    let mut profile = edition.resolve_cli_profile(opts.engine, opts.native_ui);

    let mut summary = existing.dialog_summary(edition, APP_VERSION);
    if edition == Edition::Full && detect_webview2_runtime_version().is_none() {
        summary.push_str(
            "\n\nNote: Microsoft Edge WebView2 Runtime was not detected on this PC. \
             Download the free Evergreen Runtime from https://developer.microsoft.com/en-us/microsoft-edge/webview2/ \
             if pages do not render on Windows 10.",
        );
    }

    if !opts.silent {
        let name_w = str_to_wide_null(edition.app_name());
        let dir_w = to_wide_null(install_dir.as_os_str());
        let ver_w = str_to_wide_null(APP_VERSION);
        let summary_w = str_to_wide_null(&summary);
        let mut choice: i32 = CHOICE_CANCEL;
        // SAFETY: All wide strings are NUL-terminated UTF-16 and `choice` is a valid out pointer.
        let rc = unsafe {
            feather_ui_show_install_dialog(
                name_w.as_ptr(),
                edition.as_ffi(),
                dir_w.as_ptr(),
                ver_w.as_ptr(),
                existing.status.as_ffi(),
                summary_w.as_ptr(),
                &mut choice,
            )
        };
        if rc != 0 {
            return Err(format!(
                "failed to display setup window (HRESULT 0x{rc:08X})"
            ));
        }
        match edition.resolve_dialog_choice(choice) {
            Some(selected) => profile = selected,
            None => return Ok(()),
        }
    }

    let was_reinstall = existing.status != InstallStatus::Fresh;
    let should_install_binaries =
        !opts.silent || opts.force || existing.status != InstallStatus::UpToDate;

    let shell_dst = install_dir.join("feather.exe");
    let worker_dst = install_dir.join("feather-viewer.exe");
    let uninstall_dst = install_dir.join("uninstall.exe");
    let current_exe =
        std::env::current_exe().map_err(|e| format!("failed to locate current executable: {e}"))?;
    let self_len = fs::metadata(&current_exe).map(|m| m.len()).unwrap_or(0);

    let total_bytes = if should_install_binaries {
        let payload = extract_and_verify_payload(EMBEDDED_PAYLOAD)?;

        if was_reinstall {
            // Cleanly stop any running Feather instances in this edition's install folder
            // and remove older/mismatched binaries without affecting the other edition.
            if let Some(ref prev_dir) = existing.previous_install_dir {
                clean_install_dir_binaries(prev_dir, &current_exe, true)?;
            }
            clean_install_dir_binaries(&install_dir, &current_exe, false)?;
            if !opts.no_shortcuts {
                let _ = remove_user_shortcuts(edition);
            }
            if !opts.no_registry {
                let _ = unregister_installed_app(edition);
            }
        }

        fs::create_dir_all(&install_dir).map_err(|e| {
            format!(
                "failed to create install directory {}: {e}",
                install_dir.display()
            )
        })?;

        write_file_atomic(&shell_dst, &payload.shell_bytes)?;
        write_file_atomic(&worker_dst, &payload.worker_bytes)?;

        if !paths_refer_to_same_file(&current_exe, &uninstall_dst) {
            let self_bytes = fs::read(&current_exe).map_err(|e| {
                format!("failed to read current installer {}: {e}", current_exe.display())
            })?;
            write_file_atomic(&uninstall_dst, &self_bytes)?;
        }

        payload.shell_bytes.len() as u64 + payload.worker_bytes.len() as u64 + self_len
    } else {
        header.shell_size as u64 + header.worker_size as u64 + self_len
    };

    if !opts.no_config {
        let config_dir = known_folder_path(FOLDER_LOCAL_APPDATA)?.join(edition.default_data_subdir());
        write_or_upgrade_config(&config_dir, profile.engine, profile.native_ui)?;
    }

    if !opts.no_shortcuts {
        create_user_shortcuts(edition, &install_dir, &shell_dst, profile.launch_args)?;
    }

    if !opts.no_registry {
        let fingerprint = payload_fingerprint(&header);
        register_installed_app(edition, &install_dir, &fingerprint, total_bytes)?;
    }

    if !opts.silent {
        let name_w = str_to_wide_null(edition.app_name());
        let dir_w = to_wide_null(install_dir.as_os_str());
        let ver_w = str_to_wide_null(APP_VERSION);
        let label_w = str_to_wide_null(profile.display_label);
        let mut launch: i32 = 0;
        // SAFETY: All pointers are valid NUL-terminated UTF-16 buffers / valid out pointer.
        let rc = unsafe {
            feather_ui_show_install_complete_dialog(
                name_w.as_ptr(),
                dir_w.as_ptr(),
                ver_w.as_ptr(),
                label_w.as_ptr(),
                i32::from(was_reinstall),
                &mut launch,
            )
        };
        if rc != 0 {
            return Err(format!(
                "failed to display completion dialog (HRESULT 0x{rc:08X})"
            ));
        }
        if launch != 0 {
            let exe_w = to_wide_null(shell_dst.as_os_str());
            let args_w = str_to_wide_null(profile.launch_args);
            // SAFETY: All pointers are valid NUL-terminated UTF-16 buffers.
            let launch_rc =
                unsafe { feather_launch_browser(exe_w.as_ptr(), args_w.as_ptr(), dir_w.as_ptr()) };
            if launch_rc != 0 {
                return Err(format!(
                    "installed successfully, but failed to launch feather.exe (Win32 error {launch_rc})"
                ));
            }
        }
    }

    Ok(())
}

fn run_uninstall(edition: Edition, opts: &CliOptions) -> Result<(), String> {
    let install_dir = resolve_install_dir(edition, opts)?;
    let name_w = str_to_wide_null(edition.app_name());

    if !opts.silent {
        let dir_w = to_wide_null(install_dir.as_os_str());
        let mut confirmed: i32 = 0;
        // SAFETY: `name_w` and `dir_w` are NUL-terminated UTF-16 and `confirmed` is a valid out pointer.
        let rc = unsafe {
            feather_ui_show_uninstall_confirm_dialog(
                name_w.as_ptr(),
                dir_w.as_ptr(),
                &mut confirmed,
            )
        };
        if rc != 0 {
            return Err(format!(
                "failed to display uninstall dialog (HRESULT 0x{rc:08X})"
            ));
        }
        if confirmed == 0 {
            return Ok(());
        }
    }

    stop_running_processes(&install_dir)?;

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
        remove_user_shortcuts(edition)?;
    }

    if !opts.no_registry {
        unregister_installed_app(edition)?;
    }

    let uninstall_exe = install_dir.join("uninstall.exe");
    let running_from_uninstall = std::env::current_exe()
        .map(|exe| paths_refer_to_same_file(&exe, &uninstall_exe))
        .unwrap_or(false);

    if running_from_uninstall {
        if !opts.silent {
            // SAFETY: `name_w` is NUL-terminated UTF-16 for the duration of the FFI call.
            unsafe {
                feather_ui_show_uninstall_complete_dialog(name_w.as_ptr());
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
            // SAFETY: `name_w` is NUL-terminated UTF-16 for the duration of the FFI call.
            unsafe {
                feather_ui_show_uninstall_complete_dialog(name_w.as_ptr());
            }
        }
    }

    Ok(())
}

fn print_help(edition: Edition) {
    let title = edition.setup_title();
    let exe_name = edition.setup_exe_name();
    let subdir = edition.default_install_subdir();
    let default_engine = edition.default_engine().cli_value();
    let app_name = edition.app_name();
    println!(
        "{title} v{APP_VERSION}\n\
         \n\
         Usage:\n\
           {exe_name} [OPTIONS]\n\
         \n\
         Options:\n\
           --silent                  Run without interactive GUI dialogs (auto-reinstalls if older/wrong)\n\
           --check                   Detect installed version/integrity status and exit without changing files\n\
           --force, --reinstall      Force clean reinstall even when installed files are already up to date\n\
           --install-dir <path>      Override install folder (default: %LOCALAPPDATA%\\Programs\\{subdir})\n\
           --engine feather|webview2 Default engine written to config/shortcuts (default: {default_engine})\n\
           --native-ui               Use pure Win32 native toolbar (when using Feather Rust engine)\n\
           --webview-ui              Use HTML toolbar (when using Feather Rust engine)\n\
           --no-shortcuts            Skip Start Menu and Desktop shortcut creation/removal\n\
           --no-registry             Skip HKCU Installed Apps registry registration/removal\n\
           --no-config               Skip creating/upgrading %LOCALAPPDATA%\\Feather\\config.json\n\
           --uninstall               Uninstall {app_name}\n\
           --help, -h                Show this help text"
    );
}

fn report_error(edition: Edition, silent: bool, message: &str) {
    if silent {
        // SAFETY: Attaches parent console only when stdio handles are missing.
        unsafe {
            feather_attach_parent_console_if_needed();
        }
        eprintln!("{}: {message}", edition.setup_log_prefix());
    } else {
        let title_w = str_to_wide_null(edition.setup_title());
        let msg_w = str_to_wide_null(message);
        // SAFETY: Both buffers are valid NUL-terminated UTF-16 strings.
        unsafe {
            feather_ui_show_error_dialog(title_w.as_ptr(), msg_w.as_ptr());
        }
    }
}

fn main() -> ExitCode {
    let edition = Edition::current();
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let opts = match parse_cli(&raw_args) {
        Ok(opts) => opts,
        Err(err) => {
            let silent = raw_args
                .iter()
                .any(|a| a == "--silent" || a == "/S" || a == "/silent");
            report_error(edition, silent, &err);
            return ExitCode::FAILURE;
        }
    };

    if opts.help {
        // SAFETY: Attaches parent console only when stdio handles are missing.
        unsafe {
            feather_attach_parent_console_if_needed();
        }
        print_help(edition);
        return ExitCode::SUCCESS;
    }

    let result = if opts.uninstall {
        run_uninstall(edition, &opts)
    } else {
        run_install(edition, &opts)
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            report_error(edition, opts.silent, &err);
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
    fn edition_metadata_and_profiles_cover_lite_and_full() {
        assert_eq!(Edition::parse("lite"), Ok(Edition::Lite));
        assert_eq!(Edition::parse("LITE"), Ok(Edition::Lite));
        assert_eq!(Edition::parse("full"), Ok(Edition::Full));
        assert_eq!(Edition::parse("Full"), Ok(Edition::Full));
        assert!(Edition::parse("pro").is_err());

        // Compiled edition must always be one of the two supported variants.
        assert!(matches!(Edition::current(), Edition::Lite | Edition::Full));

        let local = Path::new(r"C:\Users\Test\AppData\Local");

        // Lite edition metadata & defaults.
        assert_eq!(Edition::Lite.as_cli_name(), "lite");
        assert_eq!(Edition::Lite.as_ffi(), EDITION_LITE);
        assert_eq!(Edition::Lite.app_name(), "Feather Browser Lite");
        assert_eq!(Edition::Lite.setup_title(), "Feather Browser Lite Setup");
        assert_eq!(Edition::Lite.setup_exe_name(), "FeatherLiteSetup.exe");
        assert_eq!(Edition::Lite.shortcut_name(), "Feather Browser Lite.lnk");
        assert_eq!(
            Edition::Lite.reg_subkey(),
            r"Software\Microsoft\Windows\CurrentVersion\Uninstall\FeatherBrowserLite"
        );
        assert_eq!(
            Edition::Lite.default_install_dir_from(local),
            PathBuf::from(r"C:\Users\Test\AppData\Local\Programs\Feather Lite")
        );
        let lite_default = Edition::Lite.default_launch_profile();
        assert_eq!(lite_default.engine, EngineChoice::Feather);
        assert!(lite_default.native_ui);
        assert_eq!(lite_default.launch_args, "--engine feather --native-ui");

        assert_eq!(
            Edition::Lite.resolve_dialog_choice(CHOICE_PRIMARY),
            Some(lite_default)
        );
        let lite_secondary = Edition::Lite
            .resolve_dialog_choice(CHOICE_SECONDARY)
            .expect("lite secondary choice");
        assert_eq!(lite_secondary.engine, EngineChoice::Feather);
        assert!(!lite_secondary.native_ui);
        assert_eq!(lite_secondary.launch_args, "--engine feather --webview-ui");
        assert_eq!(Edition::Lite.resolve_dialog_choice(CHOICE_CANCEL), None);

        // Full edition metadata & defaults.
        assert_eq!(Edition::Full.as_cli_name(), "full");
        assert_eq!(Edition::Full.as_ffi(), EDITION_FULL);
        assert_eq!(Edition::Full.app_name(), "Feather Browser Full");
        assert_eq!(Edition::Full.setup_title(), "Feather Browser Full Setup");
        assert_eq!(Edition::Full.setup_exe_name(), "FeatherFullSetup.exe");
        assert_eq!(Edition::Full.shortcut_name(), "Feather Browser Full.lnk");
        assert_eq!(
            Edition::Full.reg_subkey(),
            r"Software\Microsoft\Windows\CurrentVersion\Uninstall\FeatherBrowserFull"
        );
        assert_eq!(
            Edition::Full.default_install_dir_from(local),
            PathBuf::from(r"C:\Users\Test\AppData\Local\Programs\Feather Full")
        );
        let full_default = Edition::Full.default_launch_profile();
        assert_eq!(full_default.engine, EngineChoice::WebView2);
        assert!(full_default.native_ui);
        assert_eq!(full_default.launch_args, "--engine webview2 --native-ui");

        assert_eq!(
            Edition::Full.resolve_dialog_choice(CHOICE_PRIMARY),
            Some(full_default)
        );
        let full_secondary = Edition::Full
            .resolve_dialog_choice(CHOICE_SECONDARY)
            .expect("full secondary choice");
        assert_eq!(full_secondary.engine, EngineChoice::WebView2);
        assert!(!full_secondary.native_ui);
        assert_eq!(full_secondary.launch_args, "--engine webview2 --webview-ui");
        assert_eq!(Edition::Full.resolve_dialog_choice(CHOICE_CANCEL), None);

        // Side-by-side isolation invariants: distinct install dirs, shortcuts, and registry keys.
        assert_ne!(
            Edition::Lite.default_install_dir_from(local),
            Edition::Full.default_install_dir_from(local)
        );
        assert_ne!(Edition::Lite.shortcut_name(), Edition::Full.shortcut_name());
        assert_ne!(Edition::Lite.reg_subkey(), Edition::Full.reg_subkey());

        // CLI profile resolution for both editions (default + explicit overrides).
        assert_eq!(Edition::Lite.resolve_cli_profile(None, None), lite_default);
        assert_eq!(
            Edition::Lite.resolve_cli_profile(None, Some(false)),
            lite_secondary
        );
        let lite_wv2 = Edition::Lite.resolve_cli_profile(Some(EngineChoice::WebView2), None);
        assert_eq!(lite_wv2.engine, EngineChoice::WebView2);
        assert!(lite_wv2.native_ui);
        assert_eq!(lite_wv2.launch_args, "--engine webview2 --native-ui");

        assert_eq!(Edition::Full.resolve_cli_profile(None, None), full_default);
        assert_eq!(
            Edition::Full.resolve_cli_profile(None, Some(false)),
            full_secondary
        );
        let full_native =
            Edition::Full.resolve_cli_profile(Some(EngineChoice::Feather), Some(true));
        assert_eq!(full_native.engine, EngineChoice::Feather);
        assert!(full_native.native_ui);
        assert_eq!(full_native.launch_args, "--engine feather --native-ui");
    }

    #[test]
    fn cli_parsing_supports_all_installer_flags() {
        let defaults = parse_cli(Vec::<&str>::new()).expect("empty args");
        assert!(!defaults.silent);
        assert!(!defaults.force);
        assert!(!defaults.check);
        assert!(!defaults.uninstall);
        assert_eq!(defaults.engine, None);
        assert_eq!(defaults.native_ui, None);

        let opts = parse_cli([
            "--silent",
            "--force",
            "--check",
            "--install-dir",
            r"C:\Temp\FeatherTest",
            "--engine",
            "webview2",
            "--webview-ui",
            "--no-shortcuts",
            "--no-registry",
            "--no-config",
            "--uninstall",
        ])
        .expect("parse valid flags");
        assert!(opts.silent);
        assert!(opts.force);
        assert!(opts.check);
        assert!(opts.uninstall);
        assert_eq!(opts.install_dir, Some(PathBuf::from(r"C:\Temp\FeatherTest")));
        assert_eq!(opts.engine, Some(EngineChoice::WebView2));
        assert_eq!(opts.native_ui, Some(false));
        assert!(opts.no_shortcuts);
        assert!(opts.no_registry);
        assert!(opts.no_config);

        let eq_opts = parse_cli([
            "--reinstall",
            "--engine=feather",
            "--native-ui",
            "--install-dir=D:\\Apps\\Feather Lite",
        ])
        .expect("parse equals flags");
        assert!(eq_opts.force);
        assert_eq!(eq_opts.engine, Some(EngineChoice::Feather));
        assert_eq!(eq_opts.native_ui, Some(true));
        assert_eq!(
            eq_opts.install_dir,
            Some(PathBuf::from(r"D:\Apps\Feather Lite"))
        );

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

    fn assert_valid_json_object(text: &str) {
        let end = skip_json_value(text, 0, 0).unwrap_or_else(|| panic!("invalid JSON: {text}"));
        assert_eq!(
            skip_json_ws(text.as_bytes(), end),
            text.len(),
            "trailing tokens in JSON: {text}"
        );
    }

    #[test]
    fn write_or_upgrade_config_writes_fresh_and_upgrades_legacy_cleanly() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "feather-installer-cfg-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp_dir);

        // 1a. Fresh Lite install writes engine=feather, native_ui=true, DuckDuckGo search URL.
        write_or_upgrade_config(&tmp_dir, EngineChoice::Feather, true).expect("lite write");
        let cfg_path = tmp_dir.join("config.json");
        let lite_cfg = fs::read_to_string(&cfg_path).expect("read lite config");
        assert_valid_json_object(&lite_cfg);
        assert!(lite_cfg.contains(r#""engine": "feather""#), "lite_cfg={lite_cfg}");
        assert!(lite_cfg.contains(r#""native_ui": true"#), "lite_cfg={lite_cfg}");
        assert!(lite_cfg.contains(r#""search_url": "https://html.duckduckgo.com/html/?q={}""#));
        assert!(!tmp_dir.join("config.json.tmp").exists());

        // 1b. Fresh Full install writes engine=webview2, native_ui=false, DuckDuckGo search URL.
        fs::remove_file(&cfg_path).expect("clear cfg");
        write_or_upgrade_config(&tmp_dir, EngineChoice::WebView2, false).expect("full write");
        let full_cfg = fs::read_to_string(&cfg_path).expect("read full config");
        assert_valid_json_object(&full_cfg);
        assert!(full_cfg.contains(r#""engine": "webview2""#), "full_cfg={full_cfg}");
        assert!(full_cfg.contains(r#""native_ui": false"#), "full_cfg={full_cfg}");
        assert!(full_cfg.contains(r#""search_url": "https://html.duckduckgo.com/html/?q={}""#));

        // 2. Upgrading a legacy v0.1.x config (engine: webview2, no native_ui, Google
        //    search_url, custom memory_budget_mb: 800) with Lite updates engine -> feather,
        //    inserts native_ui -> true, and migrates search_url -> DuckDuckGo while
        //    preserving custom keys.
        let legacy = "{\n  \"engine\": \"webview2\",\n  \"search_url\": \"https://www.google.com/search?q={}\",\n  \"memory_budget_mb\": 800,\n  \"block_trackers\": false\n}\n";
        fs::write(&cfg_path, legacy).expect("write legacy config");
        write_or_upgrade_config(&tmp_dir, EngineChoice::Feather, true)
            .expect("upgrade legacy config");
        let upgraded = fs::read_to_string(&cfg_path).expect("read upgraded config");
        assert_valid_json_object(&upgraded);
        assert!(upgraded.contains(r#""engine": "feather""#), "upgraded={upgraded}");
        assert!(upgraded.contains(r#""native_ui": true"#), "upgraded={upgraded}");
        assert!(
            upgraded.contains(r#""search_url": "https://html.duckduckgo.com/html/?q={}""#),
            "upgraded={upgraded}"
        );
        assert!(upgraded.contains(r#""memory_budget_mb": 800"#), "upgraded={upgraded}");
        assert!(upgraded.contains(r#""block_trackers": false"#), "upgraded={upgraded}");
        assert!(!tmp_dir.join("config.json.tmp").exists());

        // 3. Upgrading preserves any non-Google custom search_url untouched and flips native_ui.
        let custom_search = "{\n  \"engine\": \"webview2\",\n  \"native_ui\": true,\n  \"search_url\": \"https://search.brave.com/search?q={}\",\n  \"memory_budget_mb\": 800\n}\n";
        fs::write(&cfg_path, custom_search).expect("write custom search config");
        write_or_upgrade_config(&tmp_dir, EngineChoice::Feather, false)
            .expect("upgrade custom search");
        let preserved = fs::read_to_string(&cfg_path).expect("read preserved custom search");
        assert_valid_json_object(&preserved);
        assert!(preserved.contains(r#""engine": "feather""#), "preserved={preserved}");
        assert!(preserved.contains(r#""native_ui": false"#), "preserved={preserved}");
        assert!(
            preserved.contains(r#""search_url": "https://search.brave.com/search?q={}""#),
            "preserved={preserved}"
        );
        assert!(preserved.contains(r#""memory_budget_mb": 800"#), "preserved={preserved}");

        // 4. Choosing WebView2 (Full) updates engine -> webview2 and native_ui -> false
        //    without rewriting search_url.
        let google_for_wv2 = "{\n  \"engine\": \"feather\",\n  \"native_ui\": true,\n  \"search_url\": \"https://www.google.com/search?q={}\",\n  \"custom\": true\n}\n";
        fs::write(&cfg_path, google_for_wv2).expect("write google config");
        write_or_upgrade_config(&tmp_dir, EngineChoice::WebView2, false)
            .expect("switch to webview2");
        let wv2 = fs::read_to_string(&cfg_path).expect("read webview2 config");
        assert_valid_json_object(&wv2);
        assert!(wv2.contains(r#""engine": "webview2""#), "wv2={wv2}");
        assert!(wv2.contains(r#""native_ui": false"#), "wv2={wv2}");
        assert!(
            wv2.contains(r#""search_url": "https://www.google.com/search?q={}""#),
            "wv2={wv2}"
        );
        assert!(wv2.contains(r#""custom": true"#), "wv2={wv2}");

        // 5. Minimal single-line config without `"engine"` or `"native_ui"` inserts both cleanly.
        fs::write(&cfg_path, r#"{"memory_budget_mb": 640}"#).expect("write minimal config");
        write_or_upgrade_config(&tmp_dir, EngineChoice::Feather, true).expect("insert fields");
        let inserted = fs::read_to_string(&cfg_path).expect("read inserted config");
        assert_valid_json_object(&inserted);
        assert!(inserted.contains(r#""engine": "feather""#), "inserted={inserted}");
        assert!(inserted.contains(r#""native_ui": true"#), "inserted={inserted}");
        assert!(inserted.contains(r#""memory_budget_mb": 640"#), "inserted={inserted}");

        // 6. Empty JSON object `{}` inserts both `"engine"` and `"native_ui"` cleanly.
        fs::write(&cfg_path, "{}").expect("write empty object");
        write_or_upgrade_config(&tmp_dir, EngineChoice::WebView2, false)
            .expect("populate empty object");
        let populated = fs::read_to_string(&cfg_path).expect("read populated object");
        assert_valid_json_object(&populated);
        assert!(populated.contains(r#""engine": "webview2""#), "populated={populated}");
        assert!(populated.contains(r#""native_ui": false"#), "populated={populated}");

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn normalize_install_dir_rejects_filesystem_root() {
        assert!(normalize_install_dir(Path::new(r"C:\")).is_err());
        let ok_lite = normalize_install_dir(Path::new(
            r"C:\Users\Test\AppData\Local\Programs\Feather Lite",
        ))
        .expect("valid lite dir");
        assert_eq!(
            ok_lite,
            PathBuf::from(r"C:\Users\Test\AppData\Local\Programs\Feather Lite")
        );
        let ok_full = normalize_install_dir(Path::new(
            r"C:\Users\Test\AppData\Local\Programs\Feather Full",
        ))
        .expect("valid full dir");
        assert_eq!(
            ok_full,
            PathBuf::from(r"C:\Users\Test\AppData\Local\Programs\Feather Full")
        );
    }

    #[test]
    fn semver_parsing_and_ordering() {
        let v010 = SemVer::parse("0.1.0").expect("0.1.0");
        let v011_rc1 = SemVer::parse("0.1.1-rc.1").expect("0.1.1-rc.1");
        let v011_rc2 = SemVer::parse("0.1.1-rc.2").expect("0.1.1-rc.2");
        let v011_rc10 = SemVer::parse("0.1.1-rc.10").expect("0.1.1-rc.10");
        let v011 = SemVer::parse("0.1.1").expect("0.1.1");
        let v011_prefixed = SemVer::parse("v0.1.1+build.42").expect("v0.1.1+build.42");
        let v020 = SemVer::parse("0.2.0").expect("0.2.0");
        let v100 = SemVer::parse("1.0.0").expect("1.0.0");

        assert!(v010 < v011_rc1);
        assert!(v011_rc1 < v011_rc2);
        assert!(v011_rc2 < v011_rc10);
        assert!(v011_rc10 < v011);
        assert_eq!(v011, v011_prefixed);
        assert!(v011 < v020);
        assert!(v020 < v100);

        assert!(SemVer::parse("").is_none());
        assert!(SemVer::parse("0.1").is_none());
        assert!(SemVer::parse("0.1.0.0").is_none());
        assert!(SemVer::parse("0.1.0-").is_none());
        assert!(SemVer::parse("broken").is_none());
    }

    #[test]
    fn detect_existing_install_covers_fresh_older_wrong_and_up_to_date() {
        let tmp_root = std::env::temp_dir().join(format!(
            "feather-installer-detect-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp_root);
        let install_dir = tmp_root.join("Current");
        let prev_dir = tmp_root.join("Previous");
        fs::create_dir_all(&install_dir).expect("create install_dir");
        fs::create_dir_all(&prev_dir).expect("create prev_dir");

        let shell_bytes = b"MZ-feather-shell-v0.2.0-test";
        let worker_bytes = b"MZ-feather-worker-v0.2.0-test";
        let header = PayloadHeader {
            shell_size: shell_bytes.len(),
            worker_size: worker_bytes.len(),
            compressed_size: 16,
            shell_sha256: sha256::sha256(shell_bytes),
            worker_sha256: sha256::sha256(worker_bytes),
        };
        let expected_fp = payload_fingerprint(&header);

        // 1. Fresh install: empty dir + no registry (tested for both Lite and Full).
        let fresh_lite =
            detect_existing_install(Edition::Lite, &install_dir, None, &header, "0.2.0", true);
        assert_eq!(fresh_lite.status, InstallStatus::Fresh);
        assert!(fresh_lite.reason.contains("Feather Browser Lite"));
        assert!(fresh_lite
            .dialog_summary(Edition::Lite, "0.2.0")
            .contains("zero WebView2"));

        let fresh_full =
            detect_existing_install(Edition::Full, &install_dir, None, &header, "0.2.0", true);
        assert_eq!(fresh_full.status, InstallStatus::Fresh);
        assert!(fresh_full.reason.contains("Feather Browser Full"));
        assert!(fresh_full
            .dialog_summary(Edition::Full, "0.2.0")
            .contains("100% modern web compatibility"));

        // Write matching binaries into install_dir.
        fs::write(install_dir.join("feather.exe"), shell_bytes).expect("write shell");
        fs::write(install_dir.join("feather-viewer.exe"), worker_bytes).expect("write worker");
        fs::write(install_dir.join("uninstall.exe"), b"MZ-uninstall").expect("write uninstall");

        // 2. Up-to-date install: matching version, dir, fingerprint, and on-disk SHA-256.
        let reg_ok = InstalledAppRegistry {
            display_version: Some("0.2.0".to_owned()),
            install_location: Some(install_dir.clone()),
            payload_sha256: Some(expected_fp.clone()),
        };
        let up_to_date = detect_existing_install(
            Edition::Full,
            &install_dir,
            Some(&reg_ok),
            &header,
            "0.2.0",
            true,
        );
        assert_eq!(up_to_date.status, InstallStatus::UpToDate);
        assert!(up_to_date.previous_install_dir.is_none());
        assert!(up_to_date.reason.contains("Feather Browser Full"));

        // 3. Older version detected via SemVer (0.1.1 < 0.2.0).
        let reg_older = InstalledAppRegistry {
            display_version: Some("0.1.1".to_owned()),
            install_location: Some(install_dir.clone()),
            payload_sha256: None,
        };
        let older = detect_existing_install(
            Edition::Lite,
            &install_dir,
            Some(&reg_older),
            &header,
            "0.2.0",
            true,
        );
        assert_eq!(older.status, InstallStatus::OlderVersion);
        assert_eq!(older.installed_version.as_deref(), Some("0.1.1"));
        assert!(older
            .dialog_summary(Edition::Lite, "0.2.0")
            .contains("Feather Browser Lite"));

        // 4. Newer / wrong version detected (0.3.0 != 0.2.0).
        let reg_newer = InstalledAppRegistry {
            display_version: Some("0.3.0".to_owned()),
            install_location: Some(install_dir.clone()),
            payload_sha256: Some(expected_fp.clone()),
        };
        let newer = detect_existing_install(
            Edition::Lite,
            &install_dir,
            Some(&reg_newer),
            &header,
            "0.2.0",
            true,
        );
        assert_eq!(newer.status, InstallStatus::WrongOrCorrupted);

        // 5. Unparseable version string detected as WrongOrCorrupted.
        let reg_bad_ver = InstalledAppRegistry {
            display_version: Some("corrupt-ver".to_owned()),
            install_location: Some(install_dir.clone()),
            payload_sha256: None,
        };
        let bad_ver = detect_existing_install(
            Edition::Full,
            &install_dir,
            Some(&reg_bad_ver),
            &header,
            "0.2.0",
            true,
        );
        assert_eq!(bad_ver.status, InstallStatus::WrongOrCorrupted);

        // 6. Different InstallLocation detected and previous_install_dir populated safely.
        let reg_moved = InstalledAppRegistry {
            display_version: Some("0.2.0".to_owned()),
            install_location: Some(prev_dir.clone()),
            payload_sha256: Some(expected_fp.clone()),
        };
        let moved = detect_existing_install(
            Edition::Lite,
            &install_dir,
            Some(&reg_moved),
            &header,
            "0.2.0",
            true,
        );
        assert_eq!(moved.status, InstallStatus::WrongOrCorrupted);
        assert_eq!(moved.previous_install_dir.as_deref(), Some(prev_dir.as_path()));

        // Drive root in corrupt registry InstallLocation is never returned as cleanup dir.
        let reg_root = InstalledAppRegistry {
            display_version: Some("0.2.0".to_owned()),
            install_location: Some(PathBuf::from(r"C:\")),
            payload_sha256: Some(expected_fp.clone()),
        };
        let root_case = detect_existing_install(
            Edition::Lite,
            &install_dir,
            Some(&reg_root),
            &header,
            "0.2.0",
            true,
        );
        assert_eq!(root_case.status, InstallStatus::WrongOrCorrupted);
        assert!(root_case.previous_install_dir.is_none());

        // 7. Same version string (0.2.0), but different on-disk binary SHA-256 (wrong build!).
        fs::write(install_dir.join("feather-viewer.exe"), b"OLD-BUILD-BYTES")
            .expect("corrupt worker");
        let wrong_hash = detect_existing_install(
            Edition::Full,
            &install_dir,
            Some(&reg_ok),
            &header,
            "0.2.0",
            true,
        );
        assert_eq!(wrong_hash.status, InstallStatus::WrongOrCorrupted);

        // 8. Missing binary detected as WrongOrCorrupted.
        fs::remove_file(install_dir.join("feather-viewer.exe")).expect("remove worker");
        let missing = detect_existing_install(
            Edition::Full,
            &install_dir,
            Some(&reg_ok),
            &header,
            "0.2.0",
            true,
        );
        assert_eq!(missing.status, InstallStatus::WrongOrCorrupted);

        // 9. No-registry mode with matching binaries is UpToDate; with require_registry=true is WrongOrCorrupted.
        fs::write(install_dir.join("feather-viewer.exe"), worker_bytes).expect("restore worker");
        let no_reg_ok =
            detect_existing_install(Edition::Lite, &install_dir, None, &header, "0.2.0", false);
        assert_eq!(no_reg_ok.status, InstallStatus::UpToDate);
        let missing_reg =
            detect_existing_install(Edition::Lite, &install_dir, None, &header, "0.2.0", true);
        assert_eq!(missing_reg.status, InstallStatus::WrongOrCorrupted);

        // 10. Clean reinstall helper removes old binaries & temp files, preserving unrelated files.
        fs::write(install_dir.join("feather.exe.tmp"), b"stale").expect("write stale tmp");
        fs::write(install_dir.join("user-note.txt"), b"keep me").expect("write user note");
        let fake_setup = tmp_root.join("FeatherLiteSetup.exe");
        clean_install_dir_binaries(&install_dir, &fake_setup, false).expect("clean install dir");
        assert!(!install_dir.join("feather.exe").exists());
        assert!(!install_dir.join("feather-viewer.exe").exists());
        assert!(!install_dir.join("uninstall.exe").exists());
        assert!(!install_dir.join("feather.exe.tmp").exists());
        assert!(install_dir.join("user-note.txt").is_file());

        let _ = fs::remove_dir_all(&tmp_root);
    }
}

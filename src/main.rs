//! Feather Browser entrypoint.
//!
//! - On **Windows**: runs the native Win32 + tuned WebView2 desktop & headless
//!   CDP shell (`src/win_main.rs`), plus optional `--engine feather` pure-Rust
//!   AppContainer worker mode.
//! - On **Linux & macOS**: runs the lightweight cross-platform AI Agent CDP host
//!   (`src/unix_host.rs`) with Feather's memory-tuned Chromium flags, embedded
//!   4,805-domain ad/tracker blocker, process-tree memory accounting, idle tab
//!   reaping, and loopback agent control API.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
mod config;
#[cfg(windows)]
mod control;
#[cfg(windows)]
mod extensions;
#[cfg(windows)]
mod feather_cdp_bridge;
#[cfg(windows)]
mod feather_tab;
#[cfg(windows)]
mod input;
#[cfg(windows)]
mod native;
#[cfg(windows)]
mod native_ui;
#[cfg(windows)]
mod single_instance;
#[cfg(windows)]
mod surface_host;
#[cfg(windows)]
mod view;
#[cfg(windows)]
mod win_main;

#[cfg(windows)]
pub(crate) use win_main::{Ev, Key};
#[cfg(all(windows, test))]
pub(crate) use win_main::BUILTIN_BLOCKLIST;

#[cfg(not(windows))]
mod unix_host;

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    win_main::main()
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    unix_host::main()
}

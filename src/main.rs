//! Feather Browser entrypoint.
//!
//! - On **Windows**: runs the native Win32 + memory-tuned WebView2 desktop &
//!   headless CDP shell (`src/win_main.rs`), with Feather's 4,570-domain
//!   ad/tracker blocker, automatic tab hibernation, loopback control API, and
//!   full Chrome DevTools Protocol support.
//! - On **Linux & macOS**: runs the lightweight cross-platform AI Agent CDP host
//!   (`src/unix_host.rs`) with Feather's memory-tuned Chromium flags, embedded
//!   4,570-domain ad/tracker blocker, process-tree memory accounting, unused-tab
//!   closing, and loopback agent control API.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(any(not(windows), test))]
mod blocklist;
#[cfg(not(windows))]
mod cdp_ws;

#[cfg(windows)]
mod config;
#[cfg(windows)]
mod control;
#[cfg(windows)]
mod extensions;
mod http_guard;
#[cfg(windows)]
mod input;
#[cfg(windows)]
mod native;
#[cfg(windows)]
mod native_ui;
#[cfg(windows)]
mod single_instance;
#[cfg(any(not(windows), test))]
mod tab_reaper;
#[cfg(windows)]
mod view;
#[cfg(windows)]
mod win_main;

#[cfg(windows)]
pub(crate) use win_main::{Ev, Key};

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

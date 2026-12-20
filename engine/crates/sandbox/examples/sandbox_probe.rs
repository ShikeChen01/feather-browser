//! Sandboxed child probe binary used by `feather-sandbox` integration tests.
//!
//! Connects to the parent process via [`IpcChannel::from_child_env`] and
//! services live security inspection, dynamic-code, child-spawn, filesystem,
//! network, process, window-station, memory-cap, IPC echo, shared-memory
//! framebuffer rendering (`shm-render` / `SHM_*`), and sleep commands.

#![deny(unsafe_code)]

use std::time::Duration;

use feather_sandbox::{
    ENV_SHM_HANDLE, ENV_SHM_SIZE, FrameReadyNotice, IpcChannel, IpcError, SharedFrameSlot,
    SharedMemory, ShmError, UserCall, attempt_find_window, attempt_open_process,
    attempt_open_window_station, attempt_spawn_child, attempt_thread_desktop_name,
    attempt_virtual_alloc_rwx, attempt_virtual_protect_rx, probe_current_process,
};

fn fill_deterministic_rgba(pixels: &mut [u8], width: u32, height: u32, generation: u64) {
    let gen_lo = (generation & 0xFF) as u8;
    let row_bytes = (width as usize).saturating_mul(4);
    for (y, row) in pixels.chunks_exact_mut(row_bytes).enumerate() {
        if y >= height as usize {
            break;
        }
        let y_byte = (y & 0xFF) as u8;
        let b_val = y_byte.wrapping_mul(7).wrapping_add(gen_lo);
        for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let x_byte = (x & 0xFF) as u8;
            px[0] = (x_byte ^ y_byte).wrapping_add(gen_lo);
            px[1] = x_byte.wrapping_mul(3).wrapping_add(y_byte);
            px[2] = b_val;
            px[3] = 0xFF;
        }
    }
}

fn render_into_slot(
    slot: &mut Option<SharedFrameSlot>,
    width: u32,
    height: u32,
    generation: u64,
) -> Result<[u8; 16], ShmError> {
    if slot.is_none() {
        *slot = Some(SharedFrameSlot::from_child_env(false)?);
    }
    let Some(active) = slot.as_mut() else {
        return Err(ShmError::InvalidFrame("slot unavailable"));
    };
    let hdr = active.write_frame_with(width, height, generation, |pixels| {
        fill_deterministic_rgba(pixels, width, height, generation);
    })?;
    Ok(FrameReadyNotice::new(hdr.generation, hdr.width, hdr.height).to_bytes())
}

fn user_call_reply(outcome: UserCall) -> String {
    match outcome {
        UserCall::Succeeded => "OK".to_string(),
        UserCall::Failed(code) => format!("ERR:{code}"),
        UserCall::User32Unavailable(code) => format!("NOUSER32:{code}"),
    }
}

fn main() {
    let mut ipc = match IpcChannel::from_child_env() {
        Ok(ch) => ch,
        Err(err) => {
            eprintln!("sandbox_probe: failed to attach IPC: {err}");
            std::process::exit(2);
        }
    };

    let mut held_buffers: Vec<Vec<u8>> = Vec::new();
    let mut primary_slot: Option<SharedFrameSlot> = None;

    // Optional immediate `shm-render <width> <height> <generation>` probe mode:
    // paints a deterministic RGBA framebuffer directly into the inherited
    // SharedMemory section and pushes the 16-byte FrameReadyNotice over IPC
    // before entering the interactive command loop.
    let cli_args: Vec<String> = std::env::args().skip(1).collect();
    if cli_args.first().map(String::as_str) == Some("shm-render") {
        let width = cli_args
            .get(1)
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(1920);
        let height = cli_args
            .get(2)
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(1080);
        let generation = cli_args
            .get(3)
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(1);
        match render_into_slot(&mut primary_slot, width, height, generation) {
            Ok(notice) => {
                if ipc.send(&notice).is_err() {
                    std::process::exit(4);
                }
            }
            Err(err) => {
                let _ = ipc.send(format!("ERR:{err}").as_bytes());
                std::process::exit(5);
            }
        }
    }

    loop {
        let msg = match ipc.recv() {
            Ok(m) => m,
            Err(IpcError::Closed) => break,
            Err(err) => {
                eprintln!("sandbox_probe: recv error: {err}");
                std::process::exit(3);
            }
        };

        if msg == b"PING" {
            if ipc.send(b"PONG").is_err() {
                break;
            }
            continue;
        }

        if msg == b"DOUBLE_TAKE_IPC" {
            let reply = match IpcChannel::from_child_env() {
                Err(IpcError::AlreadyTaken) => b"ALREADY_TAKEN".as_slice(),
                Ok(_) => b"UNEXPECTED_OK".as_slice(),
                Err(_) => b"OTHER_ERR".as_slice(),
            };
            if ipc.send(reply).is_err() {
                break;
            }
            continue;
        }

        if msg == b"QUIT" {
            let _ = ipc.send(b"BYE");
            break;
        }

        if let Some(payload) = msg.strip_prefix(b"ECHO:") {
            if ipc.send(payload).is_err() {
                break;
            }
            continue;
        }

        if msg == b"ARGS" {
            let args: Vec<String> = std::env::args().skip(1).collect();
            let reply = args.join("|");
            if ipc.send(reply.as_bytes()).is_err() {
                break;
            }
            continue;
        }

        if msg == b"PROBE" {
            let p = probe_current_process();
            let flags = [
                ("acg_enforced", p.acg_enforced),
                ("acg_policy_enabled", p.acg_policy_enabled),
                ("in_job", p.in_job),
                ("child_process_restricted", p.child_process_restricted),
                ("strict_handle_checks", p.strict_handle_checks),
                ("extension_points_disabled", p.extension_points_disabled),
                ("microsoft_signed_only", p.microsoft_signed_only),
                ("is_app_container", p.is_app_container),
                ("win32k_disabled", p.win32k_disabled),
                ("image_load_no_remote", p.image_load_no_remote),
                ("image_load_no_low_label", p.image_load_no_low_label),
                ("image_load_prefer_system32", p.image_load_prefer_system32),
                ("non_system_fonts_disabled", p.non_system_fonts_disabled),
                ("control_flow_guard", p.control_flow_guard),
                ("cet_shadow_stacks", p.cet_shadow_stacks),
                ("bottom_up_aslr", p.bottom_up_aslr),
                ("high_entropy_aslr", p.high_entropy_aslr),
                ("force_relocate_images", p.force_relocate_images),
            ];
            let mut reply = String::new();
            for (name, value) in flags {
                reply.push_str(&format!("{name}={}\n", u8::from(value)));
            }
            reply.push_str(&format!(
                "acg_error_code={}\n\
                 integrity_rid={}\n\
                 enabled_group_count={}\n\
                 privilege_count={}\n\
                 app_container_sid={}\n\
                 desktop={}",
                p.acg_error_code,
                p.integrity_rid,
                p.enabled_group_count,
                p.privilege_count,
                p.app_container_sid,
                p.desktop,
            ));
            if ipc.send(reply.as_bytes()).is_err() {
                break;
            }
            continue;
        }

        if let Some(path_bytes) = msg.strip_prefix(b"TRY_READ_FILE:") {
            let path_str = String::from_utf8_lossy(path_bytes);
            let reply = match std::fs::read(path_str.as_ref()) {
                Ok(bytes) => format!("OK:{}", String::from_utf8_lossy(&bytes)),
                Err(err) => format!("ERR:{}", err.raw_os_error().unwrap_or(0)),
            };
            if ipc.send(reply.as_bytes()).is_err() {
                break;
            }
            continue;
        }

        if let Some(addr_bytes) = msg.strip_prefix(b"TRY_CONNECT:") {
            let addr_str = String::from_utf8_lossy(addr_bytes);
            let reply = match addr_str.trim().parse::<std::net::SocketAddr>() {
                Ok(addr) => {
                    match std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(3)) {
                        Ok(_) => "OK".to_string(),
                        // A silently dropped SYN times out with no OS code.
                        Err(err) => {
                            format!("ERR:{}:{:?}", err.raw_os_error().unwrap_or(0), err.kind())
                        }
                    }
                }
                Err(_) => "ERR:BAD_ADDR".to_string(),
            };
            if ipc.send(reply.as_bytes()).is_err() {
                break;
            }
            continue;
        }

        if let Some(spec_bytes) = msg.strip_prefix(b"TRY_OPEN_PROCESS:") {
            let spec = String::from_utf8_lossy(spec_bytes);
            let reply = match spec.trim().split_once(':') {
                Some((pid_s, access_s)) => match (pid_s.parse::<u32>(), access_s.parse::<u32>()) {
                    (Ok(pid), Ok(access)) => match attempt_open_process(pid, access) {
                        Ok(()) => "OK".to_string(),
                        Err(code) => format!("ERR:{code}"),
                    },
                    _ => "ERR:BAD_SPEC".to_string(),
                },
                None => "ERR:BAD_SPEC".to_string(),
            };
            if ipc.send(reply.as_bytes()).is_err() {
                break;
            }
            continue;
        }

        if let Some(name_bytes) = msg.strip_prefix(b"TRY_OPEN_WINSTA:") {
            let name = String::from_utf8_lossy(name_bytes);
            let reply = user_call_reply(attempt_open_window_station(&name));
            if ipc.send(reply.as_bytes()).is_err() {
                break;
            }
            continue;
        }

        if msg == b"THREAD_DESKTOP" {
            let reply = match attempt_thread_desktop_name() {
                Ok(name) => format!("OK:{name}"),
                Err(outcome) => user_call_reply(outcome),
            };
            if ipc.send(reply.as_bytes()).is_err() {
                break;
            }
            continue;
        }

        if let Some(class_bytes) = msg.strip_prefix(b"TRY_FIND_WINDOW:") {
            let class = String::from_utf8_lossy(class_bytes);
            let reply = user_call_reply(attempt_find_window(&class));
            if ipc.send(reply.as_bytes()).is_err() {
                break;
            }
            continue;
        }

        if msg == b"TRY_RWX" {
            let reply = match attempt_virtual_alloc_rwx() {
                Ok(()) => "OK".to_string(),
                Err(code) => format!("ERR:{code}"),
            };
            if ipc.send(reply.as_bytes()).is_err() {
                break;
            }
            continue;
        }

        if msg == b"TRY_RX_PROTECT" {
            let reply = match attempt_virtual_protect_rx() {
                Ok(()) => "OK".to_string(),
                Err(code) => format!("ERR:{code}"),
            };
            if ipc.send(reply.as_bytes()).is_err() {
                break;
            }
            continue;
        }

        if msg == b"TRY_SPAWN_CMD" {
            #[cfg(windows)]
            let reply = {
                let system_root =
                    std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
                let cmd_exe = format!(r"{system_root}\System32\cmd.exe");
                match attempt_spawn_child(&cmd_exe, &["/C", "exit", "0"]) {
                    Ok(()) => "OK".to_string(),
                    Err(code) => format!("ERR:{code}"),
                }
            };
            #[cfg(unix)]
            let reply = {
                let true_bin = if std::path::Path::new("/usr/bin/true").exists() {
                    "/usr/bin/true"
                } else {
                    "/bin/true"
                };
                match attempt_spawn_child(true_bin, &[]) {
                    Ok(()) => "OK".to_string(),
                    Err(code) => format!("ERR:{code}"),
                }
            };
            if ipc.send(reply.as_bytes()).is_err() {
                break;
            }
            continue;
        }

        if let Some(path_bytes) = msg.strip_prefix(b"TRY_WRITE_FILE:") {
            let path_str = String::from_utf8_lossy(path_bytes);
            let reply = match std::fs::write(path_str.as_ref(), b"low-integrity-write-probe") {
                Ok(()) => "OK".to_string(),
                Err(err) => format!("ERR:{}", err.raw_os_error().unwrap_or(0)),
            };
            if ipc.send(reply.as_bytes()).is_err() {
                break;
            }
            continue;
        }

        if let Some(size_bytes) = msg.strip_prefix(b"TRY_ALLOC:") {
            let size_str = String::from_utf8_lossy(size_bytes);
            let reply = match size_str.trim().parse::<usize>() {
                Ok(bytes) => {
                    let mut buf: Vec<u8> = Vec::new();
                    if buf.try_reserve_exact(bytes).is_err() {
                        "OOM".to_string()
                    } else {
                        buf.resize(bytes, 0);
                        // Touch one byte per 4 KiB page to ensure commit/fault.
                        for offset in (0..bytes).step_by(4096) {
                            buf[offset] = 0x5A;
                        }
                        format!("ALLOCATED:{bytes}")
                    }
                }
                Err(_) => "ERR:BAD_SIZE".to_string(),
            };
            if ipc.send(reply.as_bytes()).is_err() {
                break;
            }
            continue;
        }

        if let Some(spec_bytes) = msg.strip_prefix(b"ALLOC_STEPS:") {
            let spec = String::from_utf8_lossy(spec_bytes);
            let reply = match spec.trim().split_once(':') {
                Some((chunk_s, count_s)) => {
                    match (chunk_s.parse::<usize>(), count_s.parse::<usize>()) {
                        (Ok(chunk), Ok(count)) => {
                            let mut total = 0usize;
                            let mut hit_oom = false;
                            if held_buffers.try_reserve(count.min(4096)).is_err() {
                                hit_oom = true;
                            } else {
                                for _ in 0..count {
                                    let mut buf: Vec<u8> = Vec::new();
                                    if buf.try_reserve_exact(chunk).is_err() {
                                        hit_oom = true;
                                        break;
                                    }
                                    buf.resize(chunk, 0);
                                    for offset in (0..chunk).step_by(4096) {
                                        buf[offset] = 0xA5;
                                    }
                                    total = total.saturating_add(chunk);
                                    held_buffers.push(buf);
                                }
                            }
                            // Drop held buffers after reporting check so child stays healthy.
                            held_buffers.clear();
                            if hit_oom {
                                format!("OOM:{total}")
                            } else {
                                format!("ALLOCATED:{total}")
                            }
                        }
                        _ => "ERR:BAD_SPEC".to_string(),
                    }
                }
                None => "ERR:BAD_SPEC".to_string(),
            };
            if ipc.send(reply.as_bytes()).is_err() {
                break;
            }
            continue;
        }

        if let Some(ms_bytes) = msg.strip_prefix(b"SLEEP:") {
            let ms_str = String::from_utf8_lossy(ms_bytes);
            let ms = ms_str.trim().parse::<u64>().unwrap_or(10_000);
            if ipc.send(b"SLEEPING").is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(ms));
            let _ = ipc.send(b"WOKE");
            continue;
        }

        if let Some(spec_bytes) = msg.strip_prefix(b"SHM_RENDER:") {
            let spec = String::from_utf8_lossy(spec_bytes);
            let parts: Vec<&str> = spec.trim().split(':').collect();
            let parsed = if parts.len() == 3 {
                match (
                    parts[0].parse::<u32>(),
                    parts[1].parse::<u32>(),
                    parts[2].parse::<u64>(),
                ) {
                    (Ok(w), Ok(h), Ok(g)) => Some((w, h, g)),
                    _ => None,
                }
            } else {
                None
            };
            let send_res = match parsed {
                Some((w, h, g)) => match render_into_slot(&mut primary_slot, w, h, g) {
                    Ok(notice) => ipc.send(&notice),
                    Err(err) => ipc.send(format!("ERR:{err}").as_bytes()),
                },
                None => ipc.send(b"ERR:BAD_SPEC"),
            };
            if send_res.is_err() {
                break;
            }
            continue;
        }

        if msg == b"SHM_TRY_WRITE_RO" {
            let reply = match (
                std::env::var(ENV_SHM_HANDLE)
                    .ok()
                    .and_then(|s| s.parse::<u64>().ok()),
                std::env::var(ENV_SHM_SIZE)
                    .ok()
                    .and_then(|s| s.parse::<usize>().ok()),
            ) {
                (Some(raw_h), Some(size)) => {
                    let escalate = match SharedMemory::from_inherited(raw_h, size, false) {
                        Err(ShmError::MapFailed { code }) => format!("MAP_ERR_{code}"),
                        Err(other) => format!("OTHER_{other}"),
                        Ok(_) => "UNEXPECTED_RW_OK".to_string(),
                    };
                    match SharedMemory::from_child_env(true) {
                        Ok(mut ro) => {
                            let ro_write = match ro.as_mut_slice() {
                                Err(ShmError::ReadOnly) => "RO_DENIED",
                                Ok(_) => "UNEXPECTED_MUT",
                                Err(_) => "OTHER_ERR",
                            };
                            let double_take = match SharedMemory::from_child_env(true) {
                                Err(ShmError::AlreadyTaken) => "DOUBLE_TAKEN_BLOCKED",
                                Ok(_) => "UNEXPECTED_DOUBLE",
                                Err(_) => "OTHER_DOUBLE_ERR",
                            };
                            let prefix_len = ro
                                .as_slice()
                                .iter()
                                .position(|&b| b == 0)
                                .unwrap_or(ro.as_slice().len().min(64));
                            let text = String::from_utf8_lossy(&ro.as_slice()[..prefix_len]);
                            format!("OK:{escalate}:{ro_write}:{double_take}:{text}")
                        }
                        Err(err) => format!("ERR_RO_OPEN:{err}"),
                    }
                }
                _ => "ERR:MISSING_ENV".to_string(),
            };
            if ipc.send(reply.as_bytes()).is_err() {
                break;
            }
            continue;
        }

        if let Some(extra_bytes) = msg.strip_prefix(b"SHM_TRY_OVERSIZED:") {
            let extra_str = String::from_utf8_lossy(extra_bytes);
            let reply = match (
                extra_str.trim().parse::<usize>(),
                std::env::var(ENV_SHM_HANDLE)
                    .ok()
                    .and_then(|s| s.parse::<u64>().ok()),
                std::env::var(ENV_SHM_SIZE)
                    .ok()
                    .and_then(|s| s.parse::<usize>().ok()),
            ) {
                (Ok(extra), Some(raw_h), Some(size)) => {
                    match SharedMemory::from_inherited(raw_h, size.saturating_add(extra), true) {
                        Err(ShmError::SizeMismatch { .. }) => "SIZE_MISMATCH".to_string(),
                        Err(err) => format!("ERR:{err}"),
                        Ok(_) => "UNEXPECTED_OK".to_string(),
                    }
                }
                _ => "ERR:BAD_SPEC".to_string(),
            };
            if ipc.send(reply.as_bytes()).is_err() {
                break;
            }
            continue;
        }

        if let Some(spec_bytes) = msg.strip_prefix(b"SHM_TRY_UNINHERITED:") {
            let spec = String::from_utf8_lossy(spec_bytes);
            let reply = match spec.trim().split_once(':') {
                Some((h_s, sz_s)) => match (h_s.parse::<u64>(), sz_s.parse::<usize>()) {
                    (Ok(raw_h), Ok(size)) => {
                        match SharedMemory::from_inherited(raw_h, size, true) {
                            Err(ShmError::InvalidHandle { code }) => {
                                format!("INVALID_HANDLE:{code}")
                            }
                            Err(ShmError::MapFailed { code }) => format!("MAP_FAILED:{code}"),
                            Err(err) => format!("ERR:{err}"),
                            Ok(_) => "UNEXPECTED_OK".to_string(),
                        }
                    }
                    _ => "ERR:BAD_SPEC".to_string(),
                },
                None => "ERR:BAD_SPEC".to_string(),
            };
            if ipc.send(reply.as_bytes()).is_err() {
                break;
            }
            continue;
        }

        if let Some(spec_bytes) = msg.strip_prefix(b"SHM_READ_NAMED:") {
            let spec = String::from_utf8_lossy(spec_bytes);
            let parts: Vec<&str> = spec.trim().split(':').collect();
            let reply = if parts.len() == 3 {
                match parts[2].parse::<usize>() {
                    Ok(read_len) => {
                        match SharedMemory::from_child_env_named(parts[0], parts[1], true) {
                            Ok(shm) => {
                                let n = read_len.min(shm.len());
                                format!("OK:{}", String::from_utf8_lossy(&shm.as_slice()[..n]))
                            }
                            Err(err) => format!("ERR:{err}"),
                        }
                    }
                    Err(_) => "ERR:BAD_LEN".to_string(),
                }
            } else {
                "ERR:BAD_SPEC".to_string()
            };
            if ipc.send(reply.as_bytes()).is_err() {
                break;
            }
            continue;
        }

        if let Some(spec_bytes) = msg.strip_prefix(b"SHM_OPEN_HANDLE:") {
            let spec = String::from_utf8_lossy(spec_bytes);
            let parts: Vec<&str> = spec.trim().split(':').collect();
            let reply = if parts.len() == 3 {
                match (
                    parts[0].parse::<u64>(),
                    parts[1].parse::<usize>(),
                    parts[2].parse::<usize>(),
                ) {
                    (Ok(raw_h), Ok(size), Ok(read_len)) => {
                        match SharedMemory::from_inherited(raw_h, size, true) {
                            Ok(shm) => {
                                let n = read_len.min(shm.len());
                                format!("OK:{}", String::from_utf8_lossy(&shm.as_slice()[..n]))
                            }
                            Err(err) => format!("ERR:{err}"),
                        }
                    }
                    _ => "ERR:BAD_SPEC".to_string(),
                }
            } else {
                "ERR:BAD_SPEC".to_string()
            };
            if ipc.send(reply.as_bytes()).is_err() {
                break;
            }
            continue;
        }

        if let Some(key_bytes) = msg.strip_prefix(b"GET_ENV:") {
            let key = String::from_utf8_lossy(key_bytes);
            let reply = match std::env::var(key.trim()) {
                Ok(v) => format!("OK:{v}"),
                Err(_) => "MISSING".to_string(),
            };
            if ipc.send(reply.as_bytes()).is_err() {
                break;
            }
            continue;
        }

        if ipc.send(b"ERR:UNKNOWN_CMD").is_err() {
            break;
        }
    }
}

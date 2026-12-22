//! Safe wrappers over the C++ module in `native/`.

use std::ffi::c_char;

use windows::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
use windows::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, TCP_TABLE_OWNER_PID_CONNECTIONS,
};
use windows::Win32::Networking::WinSock::AF_INET;

#[repr(C)]
#[derive(Default, Clone, Copy, Debug)]
pub struct MemStats {
    pub private_working_set: u64,
    pub private_commit: u64,
    pub process_count: u32,
}

unsafe extern "C" {
    fn feather_mem_tree(roots: *const u32, root_count: usize, out: *mut MemStats) -> i32;
    fn feather_trim_tree(roots: *const u32, root_count: usize, exclude_pid: u32) -> u32;
    fn feather_blocker_load(data: *const c_char, len: usize) -> usize;
    fn feather_blocker_count() -> usize;
    fn feather_blocker_match_url(url: *const u16) -> i32;
}

/// Memory used by the given processes and all of their descendants.
pub fn mem_tree(roots: &[u32]) -> Option<MemStats> {
    let mut stats = MemStats::default();
    let ok = unsafe { feather_mem_tree(roots.as_ptr(), roots.len(), &mut stats) };
    (ok != 0).then_some(stats)
}

/// Trims cold working-set pages across all processes in the trees rooted at
/// `roots` (skipping `exclude_pid` when non-zero). Returns how many processes
/// were trimmed.
pub fn trim_tree(roots: &[u32], exclude_pid: u32) -> u32 {
    unsafe { feather_trim_tree(roots.as_ptr(), roots.len(), exclude_pid) }
}

/// Adds domains (plain list or hosts-file format) to the blocker.
/// Must only be called before the first page loads.
/// Whether a process other than `ignore_pid` has a connection open to `port` on
/// `127.0.0.1`. `None` if Windows would not say.
pub fn loopback_port_has_client(port: u16, ignore_pid: u32) -> Option<bool> {
    const ESTABLISHED: u32 = 5;
    // One row: state, local address, local port, remote address, remote port, owner.
    const ROW_WORDS: usize = 6;
    let mut table: Vec<u32> = vec![0; 4096];
    for _ in 0..4 {
        let mut bytes = u32::try_from(table.len() * size_of::<u32>()).ok()?;
        // SAFETY: `table` is writable for `bytes` bytes and aligned for a table of `u32`s.
        let status = unsafe {
            GetExtendedTcpTable(
                Some(table.as_mut_ptr().cast()),
                &mut bytes,
                false,
                u32::from(AF_INET.0),
                TCP_TABLE_OWNER_PID_CONNECTIONS,
                0,
            )
        };
        if status == ERROR_INSUFFICIENT_BUFFER.0 {
            // Leave room for connections opened before the next try.
            table.resize(bytes as usize / size_of::<u32>() + 1024, 0);
            continue;
        }
        if status != 0 {
            return None;
        }
        let rows = table[1..].chunks_exact(ROW_WORDS).take(table[0] as usize);
        // Addresses and ports are stored in network byte order.
        let loopback = u32::from_ne_bytes([127, 0, 0, 1]);
        let port = u32::from(port.to_be());
        return Some(rows.into_iter().any(|row| {
            row[0] == ESTABLISHED
                && row[3] == loopback
                && row[4] & 0xFFFF == port
                && row[5] != ignore_pid
        }));
    }
    None
}

pub fn blocker_load(text: &str) -> usize {
    unsafe { feather_blocker_load(text.as_ptr().cast(), text.len()) }
}

pub fn blocker_count() -> usize {
    unsafe { feather_blocker_count() }
}

/// Whether the URL's host is on the blocklist.
///
/// # Safety
/// `url` must be null or point to a NUL-terminated UTF-16 string.
pub unsafe fn blocker_match_url(url: *const u16) -> bool {
    unsafe { feather_blocker_match_url(url) != 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn blocked(url: &str) -> bool {
        let url = wide(url);
        unsafe { blocker_match_url(url.as_ptr()) }
    }

    #[test]
    fn blocker_matches_hosts_and_subdomains_only() {
        let added = blocker_load(
            "# comment\n0.0.0.0 ads.example.com\nTracker.Test.  # trailing dot, mixed case\n\
             127.0.0.1 localhost\n0.0.0.0 0.0.0.0\nbad domain!\n",
        );
        assert_eq!(added, 2);
        assert!(blocker_count() >= 2);

        assert!(blocked("https://ads.example.com/x.js"));
        assert!(blocked("https://a.b.ads.example.com:8443/x?y#z"));
        assert!(blocked("http://user:pw@TRACKER.test/pixel"));
        assert!(blocked("wss://tracker.test."));

        assert!(!blocked("https://example.com/ads.example.com"));
        assert!(!blocked("https://notads.example.com/"));
        assert!(!blocked("https://example.com/?u=https://tracker.test/"));
        assert!(!blocked("https://xtracker.test/"));
        assert!(!blocked("data:text/html,tracker.test"));
        assert!(!blocked("https://[::1]/"));
        assert!(!blocked(""));
    }

    #[test]
    fn sees_clients_of_a_loopback_port_except_the_ignored_process() {
        let me = std::process::id();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("address");
        assert_eq!(loopback_port_has_client(addr.port(), 0), Some(false));
        let client = std::net::TcpStream::connect(addr).expect("connect");
        let _server = listener.accept().expect("accept");
        assert_eq!(loopback_port_has_client(addr.port(), 0), Some(true));
        assert_eq!(loopback_port_has_client(addr.port(), me), Some(false));
        drop(client);
    }

    #[test]
    fn mem_tree_counts_this_process() {
        let stats = mem_tree(&[std::process::id()]).expect("snapshot");
        assert!(stats.process_count >= 1);
        assert!(stats.private_commit > 0);
        assert!(stats.private_working_set > 0);
        // `exclude_pid` skips the current process without crashing.
        assert_eq!(trim_tree(&[std::process::id()], std::process::id()), 0);
    }
}

//! What this process holds in memory, as Windows counts it.
//!
//! Three numbers, because they answer different questions:
//!
//! - *private bytes* (commit): memory the process has asked for and nobody
//!   else can use, whether or not it is in RAM right now. What a browser
//!   costs the machine when many tabs are open.
//! - *private working set*: the part of that which is in RAM. The "Memory"
//!   column of Task Manager.
//! - *working set*: everything of the process in RAM, including system
//!   libraries it shares with every other program.

use std::ffi::c_void;

/// `PROCESS_MEMORY_COUNTERS_EX2`. The last two fields exist from Windows 10
/// 22H2 on; without them the call is made again with the shorter size.
#[repr(C)]
#[derive(Default)]
struct Counters {
    size: u32,
    page_fault_count: u32,
    peak_working_set: usize,
    working_set: usize,
    quota_peak_paged_pool: usize,
    quota_paged_pool: usize,
    quota_peak_non_paged_pool: usize,
    quota_non_paged_pool: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
    private_usage: usize,
    private_working_set: usize,
    shared_commit: u64,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcess() -> *mut c_void;
    fn K32GetProcessMemoryInfo(process: *mut c_void, counters: *mut Counters, size: u32) -> i32;
}

/// A reading of the process's memory, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessMemory {
    /// Committed memory that belongs to this process alone.
    pub private_bytes: usize,
    /// The most `private_bytes` has been.
    pub peak_private_bytes: usize,
    /// Of the private memory, what is in RAM. `None` on a Windows that
    /// does not report it.
    pub private_working_set: Option<usize>,
    /// Everything of the process in RAM, shared libraries included.
    pub working_set: usize,
    /// The most `working_set` has been.
    pub peak_working_set: usize,
}

/// Reads the counters of this process. `None` if Windows refuses.
pub fn process_memory() -> Option<ProcessMemory> {
    let full = size_of::<Counters>() as u32;
    // Without the two newest fields.
    let short = (std::mem::offset_of!(Counters, private_working_set)) as u32;
    for size in [full, short] {
        let mut counters = Counters {
            size,
            ..Counters::default()
        };
        // SAFETY: `counters` is valid for a write of `size` bytes, which is
        // at most its own size; the process handle is the pseudo-handle of
        // this process and needs no closing.
        let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) };
        if ok != 0 {
            return Some(ProcessMemory {
                private_bytes: counters.private_usage,
                peak_private_bytes: counters.peak_pagefile_usage,
                private_working_set: (size == full).then_some(counters.private_working_set),
                working_set: counters.working_set,
                peak_working_set: counters.peak_working_set,
            });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::process_memory;

    #[test]
    fn the_counters_move_with_what_is_held() {
        let before = process_memory().expect("Windows reports the counters");
        assert!(before.private_bytes > 0 && before.working_set > 0);
        assert!(before.peak_working_set >= before.working_set);
        assert!(before.peak_private_bytes >= before.private_bytes);

        // 64 MiB, every page written so that it is in RAM.
        const HELD: usize = 64 << 20;
        let mut block = vec![0u8; HELD];
        for page in block.chunks_mut(4096) {
            page[0] = 1;
        }
        let during = process_memory().unwrap();
        assert_eq!(
            block
                .iter()
                .step_by(4096)
                .map(|&byte| byte as usize)
                .sum::<usize>(),
            HELD / 4096
        );
        // Other tests run in this process at the same time, so the checks
        // allow a wide margin: at least three quarters of the block shows.
        let floor = HELD / 4 * 3;
        assert!(
            during.private_bytes >= before.private_bytes + floor,
            "{before:?} {during:?}"
        );
        assert!(during.working_set >= before.working_set.saturating_sub(HELD / 4) + floor / 2);
        if let (Some(private_before), Some(private_during)) =
            (before.private_working_set, during.private_working_set)
        {
            assert!(private_during + HELD / 4 >= private_before + floor / 2);
        }
        drop(block);
    }
}

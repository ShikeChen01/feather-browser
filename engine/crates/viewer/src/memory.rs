//! What this process holds in memory, as the operating system counts it.
//!
//! Three numbers, because they answer different questions:
//!
//! - *private bytes* (commit / footprint): memory the process has asked for and
//!   nobody else can use, whether or not it is in RAM right now. What a browser
//!   costs the machine when many tabs are open.
//! - *private working set*: the part of that which is in RAM. The "Memory"
//!   column of Task Manager.
//! - *working set*: everything of the process in RAM, including system
//!   libraries it shares with every other program.

/// A reading of the process's memory, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessMemory {
    /// Committed memory that belongs to this process alone.
    pub private_bytes: usize,
    /// The most `private_bytes` has been.
    pub peak_private_bytes: usize,
    /// Of the private memory, what is in RAM. `None` on platforms or OS
    /// versions that do not report it separately.
    pub private_working_set: Option<usize>,
    /// Everything of the process in RAM, shared libraries included.
    pub working_set: usize,
    /// The most `working_set` has been.
    pub peak_working_set: usize,
}

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;

    use super::ProcessMemory;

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
        fn K32GetProcessMemoryInfo(process: *mut c_void, counters: *mut Counters, size: u32)
        -> i32;
    }

    pub(super) fn process_memory() -> Option<ProcessMemory> {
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

    #[repr(C)]
    #[derive(Default)]
    struct HeapSummary {
        cb: u32,
        allocated: usize,
        committed: usize,
        reserved: usize,
        max_reserve: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetProcessHeap() -> *mut c_void;
        fn HeapSummary(heap: *mut c_void, flags: u32, summary: *mut HeapSummary) -> i32;
    }

    pub(super) fn process_heap() -> Option<(usize, usize)> {
        let mut summary = HeapSummary {
            cb: size_of::<HeapSummary>() as u32,
            ..HeapSummary::default()
        };
        // SAFETY: `summary` is valid for a write and its size is in `cb`; the
        // heap handle is the process's own, which needs no closing.
        let ok = unsafe { HeapSummary(GetProcessHeap(), 0, &mut summary) };
        (ok != 0).then_some((summary.allocated, summary.committed))
    }

    #[repr(C)]
    struct OptimizeResources {
        version: u32,
        flags: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn HeapSetInformation(
            heap: *mut c_void,
            class: u32,
            information: *const c_void,
            length: usize,
        ) -> i32;
    }

    pub(super) fn trim_heaps() {
        const HEAP_OPTIMIZE_RESOURCES: u32 = 3;
        let information = OptimizeResources {
            version: 1,
            flags: 0,
        };
        // SAFETY: a null heap means every heap of the process; `information` is
        // a valid HEAP_OPTIMIZE_RESOURCES_INFORMATION for the call's duration.
        unsafe {
            HeapSetInformation(
                std::ptr::null_mut(),
                HEAP_OPTIMIZE_RESOURCES,
                (&raw const information).cast(),
                size_of::<OptimizeResources>(),
            );
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::ProcessMemory;

    static PEAK_PRIVATE_BYTES: AtomicUsize = AtomicUsize::new(0);

    fn parse_kb_field(text: &str, prefix: &str) -> Option<usize> {
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix(prefix) {
                let kb = rest.split_whitespace().next()?.parse::<u64>().ok()?;
                return usize::try_from(kb.saturating_mul(1024)).ok();
            }
        }
        None
    }

    pub(super) fn process_memory() -> Option<ProcessMemory> {
        let smaps = std::fs::read_to_string("/proc/self/smaps_rollup").ok();
        let status = std::fs::read_to_string("/proc/self/status").ok();
        if smaps.is_none() && status.is_none() {
            return None;
        }

        let priv_clean = smaps
            .as_deref()
            .and_then(|s| parse_kb_field(s, "Private_Clean:"))
            .unwrap_or(0);
        let priv_dirty = smaps
            .as_deref()
            .and_then(|s| parse_kb_field(s, "Private_Dirty:"))
            .unwrap_or(0);
        let smaps_rss = smaps
            .as_deref()
            .and_then(|s| parse_kb_field(s, "Rss:"))
            .unwrap_or(0);

        let vm_rss = status
            .as_deref()
            .and_then(|s| parse_kb_field(s, "VmRSS:"))
            .unwrap_or(0);
        let vm_hwm = status
            .as_deref()
            .and_then(|s| parse_kb_field(s, "VmHWM:"))
            .unwrap_or(0);
        let vm_data = status
            .as_deref()
            .and_then(|s| parse_kb_field(s, "VmData:"))
            .unwrap_or(0);

        let working_set = if smaps_rss > 0 { smaps_rss } else { vm_rss };
        let peak_working_set = vm_hwm.max(working_set);
        let priv_resident = priv_clean.saturating_add(priv_dirty);
        let private_bytes = if priv_resident > 0 {
            priv_resident
        } else if vm_data > 0 {
            vm_data
        } else {
            working_set
        };
        let peak_private_bytes = PEAK_PRIVATE_BYTES
            .fetch_max(private_bytes, Ordering::Relaxed)
            .max(private_bytes);

        Some(ProcessMemory {
            private_bytes,
            peak_private_bytes,
            private_working_set: (priv_resident > 0).then_some(priv_resident),
            working_set,
            peak_working_set,
        })
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub(super) fn process_heap() -> Option<(usize, usize)> {
        None
    }

    #[cfg(target_env = "gnu")]
    pub(super) fn trim_heaps() {
        unsafe extern "C" {
            fn malloc_trim(pad: usize) -> std::ffi::c_int;
        }
        // SAFETY: `malloc_trim(0)` is a thread-safe glibc heap-compaction hint
        // taking a single scalar argument with no pointer borrows.
        unsafe {
            let _ = malloc_trim(0);
        }
    }

    #[cfg(not(target_env = "gnu"))]
    pub(super) fn trim_heaps() {}
}

#[cfg(target_os = "macos")]
mod platform {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::ProcessMemory;

    static PEAK_PRIVATE_BYTES: AtomicUsize = AtomicUsize::new(0);

    // Darwin `task_vm_info_data_t` through `TASK_VM_INFO_REV1_COUNT` (38 u32s).
    #[repr(C)]
    #[derive(Default)]
    struct TaskVmInfoRev1 {
        virtual_size: u64,
        region_count: i32,
        page_size: i32,
        resident_size: u64,
        resident_size_peak: u64,
        device: u64,
        device_peak: u64,
        internal: u64,
        internal_peak: u64,
        external: u64,
        external_peak: u64,
        reusable: u64,
        reusable_peak: u64,
        purgeable_volatile_pmap: u64,
        purgeable_volatile_resident: u64,
        purgeable_volatile_virtual: u64,
        compressed: u64,
        compressed_peak: u64,
        compressed_lifetime: u64,
        phys_footprint: u64,
    }

    unsafe extern "C" {
        static mach_task_self_: u32;
        fn task_info(
            target_task: u32,
            flavor: i32,
            task_info_out: *mut c_void,
            task_info_out_cnt: *mut u32,
        ) -> i32;
        fn malloc_zone_pressure_relief(zone: *mut c_void, goal: usize) -> usize;
    }

    pub(super) fn process_memory() -> Option<ProcessMemory> {
        const TASK_VM_INFO: i32 = 22;
        const KERN_SUCCESS: i32 = 0;

        let mut info = TaskVmInfoRev1::default();
        let mut count = (size_of::<TaskVmInfoRev1>() / size_of::<u32>()) as u32;
        // SAFETY: `info` has exact size `count * sizeof(natural_t)` matching
        // `TASK_VM_INFO_REV1_COUNT`, and `mach_task_self_` is the current task port.
        let kr = unsafe {
            task_info(
                mach_task_self_,
                TASK_VM_INFO,
                (&raw mut info).cast::<c_void>(),
                &raw mut count,
            )
        };
        if kr != KERN_SUCCESS {
            return None;
        }

        let private_bytes = usize::try_from(info.phys_footprint).unwrap_or(usize::MAX);
        let working_set = usize::try_from(info.resident_size).unwrap_or(usize::MAX);
        let peak_working_set = usize::try_from(info.resident_size_peak)
            .unwrap_or(usize::MAX)
            .max(working_set);
        let peak_private_bytes = PEAK_PRIVATE_BYTES
            .fetch_max(private_bytes, Ordering::Relaxed)
            .max(private_bytes);

        Some(ProcessMemory {
            private_bytes,
            peak_private_bytes,
            private_working_set: Some(private_bytes),
            working_set,
            peak_working_set,
        })
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub(super) fn process_heap() -> Option<(usize, usize)> {
        None
    }

    pub(super) fn trim_heaps() {
        // SAFETY: passing NULL relieves pressure across all registered macOS
        // malloc zones; `goal = 0` asks to release all readily reclaimable memory.
        unsafe {
            let _ = malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
        }
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod platform {
    use super::ProcessMemory;

    pub(super) fn process_memory() -> Option<ProcessMemory> {
        None
    }

    #[allow(dead_code)]
    pub(super) fn process_heap() -> Option<(usize, usize)> {
        None
    }

    pub(super) fn trim_heaps() {}
}

/// Reads the counters of this process. `None` if the OS refuses.
pub fn process_memory() -> Option<ProcessMemory> {
    platform::process_memory()
}

/// The process heap's allocated and committed bytes: where Rust's
/// allocator, C++ `new`, DirectWrite, Direct2D and WIC take memory from.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn process_heap() -> Option<(usize, usize)> {
    platform::process_heap()
}

/// Asks the OS allocator to give back free heap pages after a page has loaded
/// and been drawn.
pub(crate) fn trim_heaps() {
    platform::trim_heaps();
}

#[cfg(test)]
mod tests {
    use super::process_memory;

    #[test]
    fn the_counters_move_with_what_is_held() {
        let before = process_memory().expect("OS reports process memory counters");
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

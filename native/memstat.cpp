// Process-tree memory accounting.
//
// A browser's memory is spread over many processes (browser, GPU, network,
// one renderer per site), so the shell's own counters say almost nothing.
// This walks the real process tree and adds everything up.

#include "feather_native.h"

#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <psapi.h>
#include <tlhelp32.h>

#include <unordered_map>
#include <unordered_set>
#include <vector>

namespace {

// PROCESS_MEMORY_COUNTERS_EX2 (Windows 10 22H2+) adds the private working
// set. Declared here so the build does not depend on the SDK version.
struct MemCountersEx2 {
    DWORD cb;
    DWORD PageFaultCount;
    SIZE_T PeakWorkingSetSize;
    SIZE_T WorkingSetSize;
    SIZE_T QuotaPeakPagedPoolUsage;
    SIZE_T QuotaPagedPoolUsage;
    SIZE_T QuotaPeakNonPagedPoolUsage;
    SIZE_T QuotaNonPagedPoolUsage;
    SIZE_T PagefileUsage;
    SIZE_T PeakPagefileUsage;
    SIZE_T PrivateUsage;
    SIZE_T PrivateWorkingSetSize;
    ULONG64 SharedCommitUsage;
};

struct Handle {
    HANDLE h;
    explicit Handle(HANDLE handle) : h(handle) {}
    ~Handle() {
        if (h && h != INVALID_HANDLE_VALUE) CloseHandle(h);
    }
    Handle(const Handle&) = delete;
    Handle& operator=(const Handle&) = delete;
    explicit operator bool() const { return h && h != INVALID_HANDLE_VALUE; }
};

uint64_t creation_time(HANDLE process) {
    FILETIME created{}, exited{}, kernel{}, user{};
    if (!GetProcessTimes(process, &created, &exited, &kernel, &user)) return 0;
    return (static_cast<uint64_t>(created.dwHighDateTime) << 32) | created.dwLowDateTime;
}

}  // namespace

extern "C" int feather_mem_tree(const uint32_t* roots, size_t root_count, FeatherMemStats* out) {
    if (!out) return 0;
    *out = FeatherMemStats{};
    if (!roots || root_count == 0) return 1;

    Handle snapshot(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0));
    if (!snapshot) return 0;

    // parent pid -> child pids
    std::unordered_map<uint32_t, std::vector<uint32_t>> children;
    PROCESSENTRY32W entry{};
    entry.dwSize = sizeof(entry);
    if (Process32FirstW(snapshot.h, &entry)) {
        do {
            children[entry.th32ParentProcessID].push_back(entry.th32ProcessID);
        } while (Process32NextW(snapshot.h, &entry));
    }

    struct Item {
        uint32_t pid;
        uint64_t parent_created;  // 0 for roots
    };
    std::vector<Item> stack;
    std::unordered_set<uint32_t> seen;
    for (size_t i = 0; i < root_count; ++i) {
        if (roots[i] != 0 && seen.insert(roots[i]).second) stack.push_back({roots[i], 0});
    }

    while (!stack.empty()) {
        Item item = stack.back();
        stack.pop_back();

        Handle process(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, item.pid));
        if (!process) continue;

        // Windows reuses pids, and a snapshot only records the parent's pid.
        // A real child cannot be older than its parent, so an older process
        // is an unrelated one that inherited a dead parent's pid.
        uint64_t created = creation_time(process.h);
        if (item.parent_created != 0 && created != 0 && created < item.parent_created) continue;

        MemCountersEx2 counters{};
        counters.cb = sizeof(counters);
        if (GetProcessMemoryInfo(process.h, reinterpret_cast<PROCESS_MEMORY_COUNTERS*>(&counters),
                                 sizeof(counters))) {
            out->private_working_set += counters.PrivateWorkingSetSize;
            out->private_commit += counters.PrivateUsage;
            out->process_count += 1;
        } else {
            // Older Windows: no private working set, fall back to the total.
            PROCESS_MEMORY_COUNTERS_EX legacy{};
            legacy.cb = sizeof(legacy);
            if (GetProcessMemoryInfo(process.h, reinterpret_cast<PROCESS_MEMORY_COUNTERS*>(&legacy),
                                     sizeof(legacy))) {
                out->private_working_set += legacy.WorkingSetSize;
                out->private_commit += legacy.PrivateUsage;
                out->process_count += 1;
            }
        }

        auto found = children.find(item.pid);
        if (found == children.end()) continue;
        for (uint32_t child : found->second) {
            if (seen.insert(child).second) stack.push_back({child, created});
        }
    }
    return 1;
}

extern "C" uint32_t feather_trim_tree(const uint32_t* roots, size_t root_count, uint32_t exclude_pid) {
    if (!roots || root_count == 0) return 0;

    Handle snapshot(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0));
    if (!snapshot) return 0;

    std::unordered_map<uint32_t, std::vector<uint32_t>> children;
    PROCESSENTRY32W entry{};
    entry.dwSize = sizeof(entry);
    if (Process32FirstW(snapshot.h, &entry)) {
        do {
            children[entry.th32ParentProcessID].push_back(entry.th32ProcessID);
        } while (Process32NextW(snapshot.h, &entry));
    }

    struct Item {
        uint32_t pid;
        uint64_t parent_created;
    };
    std::vector<Item> stack;
    std::unordered_set<uint32_t> seen;
    for (size_t i = 0; i < root_count; ++i) {
        if (roots[i] != 0 && seen.insert(roots[i]).second) stack.push_back({roots[i], 0});
    }

    uint32_t trimmed = 0;
    while (!stack.empty()) {
        Item item = stack.back();
        stack.pop_back();

        Handle query_proc(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, item.pid));
        if (!query_proc) continue;
        uint64_t created = creation_time(query_proc.h);
        if (item.parent_created != 0 && created != 0 && created < item.parent_created) continue;

        if (item.pid != exclude_pid) {
            Handle trim_proc(OpenProcess(PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION, FALSE, item.pid));
            if (trim_proc && EmptyWorkingSet(trim_proc.h)) {
                ++trimmed;
            }
        }

        auto found = children.find(item.pid);
        if (found == children.end()) continue;
        for (uint32_t child : found->second) {
            if (seen.insert(child).second) stack.push_back({child, created});
        }
    }
    return trimmed;
}

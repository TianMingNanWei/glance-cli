use crate::model::Memory;
use windows_sys::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

pub fn sample() -> Memory {
    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        dwMemoryLoad: 0,
        ullTotalPhys: 0,
        ullAvailPhys: 0,
        ullTotalPageFile: 0,
        ullAvailPageFile: 0,
        ullTotalVirtual: 0,
        ullAvailVirtual: 0,
        ullAvailExtendedVirtual: 0,
    };
    if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 {
        return Memory {
            total_bytes: 0,
            used_bytes: 0,
            wired_bytes: 0,
            active_bytes: 0,
            inactive_bytes: 0,
            compressed_bytes: 0,
            free_bytes: 0,
            swap_bytes: 0,
            pressure: "n/a".into(),
        };
    }

    let total = status.ullTotalPhys;
    let avail = status.ullAvailPhys;
    let used = total.saturating_sub(avail);
    let commit_used = status
        .ullTotalPageFile
        .saturating_sub(status.ullAvailPageFile);
    let swap_bytes = commit_used.saturating_sub(used);

    let mut perf = unsafe { std::mem::zeroed::<PERFORMANCE_INFORMATION>() };
    perf.cb = std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32;
    let (kernel_nonpaged, kernel_paged, system_cache) =
        if unsafe { GetPerformanceInfo(&mut perf, perf.cb) } != 0 {
            let page = perf.PageSize as u64;
            (
                perf.KernelNonpaged as u64 * page,
                perf.KernelPaged as u64 * page,
                perf.SystemCache as u64 * page,
            )
        } else {
            (0, 0, 0)
        };

    let active = used
        .saturating_sub(kernel_nonpaged)
        .saturating_sub(kernel_paged);
    let pressure = if status.dwMemoryLoad >= 90 {
        "critical".into()
    } else if status.dwMemoryLoad >= 75 {
        "warning".into()
    } else {
        "normal".into()
    };

    Memory {
        total_bytes: total,
        used_bytes: used,
        wired_bytes: kernel_nonpaged,
        active_bytes: active,
        inactive_bytes: system_cache,
        compressed_bytes: kernel_paged,
        free_bytes: avail,
        swap_bytes,
        pressure,
    }
}

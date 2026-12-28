use super::host::get_proc;
use crate::model::{Cluster, Core, Cpu};
use std::collections::BTreeMap;
use std::ffi::c_void;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, LoadLibraryA};
use windows_sys::Win32::System::Power::{CallNtPowerInformation, ProcessorInformation};
use windows_sys::Win32::System::SystemInformation::{
    GetLogicalProcessorInformationEx, RelationProcessorCore,
    SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
};
use windows_sys::Win32::System::Threading::{GetActiveProcessorCount, ALL_PROCESSOR_GROUPS};

const SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION: i32 = 8;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SystemProcessorPerformanceInformation {
    idle_time: i64,
    kernel_time: i64,
    user_time: i64,
    dpc_time: i64,
    interrupt_time: i64,
    interrupt_count: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ProcessorPowerInformation {
    number: u32,
    max_mhz: u32,
    current_mhz: u32,
    mhz_limit: u32,
    max_idle_state: u32,
    current_idle_state: u32,
}

type NtQuerySystemInformationFn = unsafe extern "system" fn(i32, *mut c_void, u32, *mut u32) -> i32;

#[derive(Clone, Copy)]
struct Tick {
    busy: u64,
    total: u64,
}

struct Topology {
    levels: Vec<u32>,
    names: Vec<String>,
    kinds: Vec<String>,
    counts: Vec<u32>,
    cluster_cores: Vec<Vec<usize>>,
}

pub struct CpuSampler {
    nt_query: Option<NtQuerySystemInformationFn>,
    previous: Option<Vec<Tick>>,
    topology: Topology,
    core_count: usize,
}

impl CpuSampler {
    pub fn new() -> Self {
        let core_count = logical_cores().max(1);
        let ntdll = unsafe {
            let h = GetModuleHandleA(c"ntdll.dll".as_ptr().cast());
            if !h.is_null() {
                h
            } else {
                LoadLibraryA(c"ntdll.dll".as_ptr().cast())
            }
        };
        let nt_query = if ntdll.is_null() {
            None
        } else {
            get_proc(ntdll, c"NtQuerySystemInformation")
        };
        Self {
            nt_query,
            previous: None,
            topology: Topology::detect(core_count),
            core_count,
        }
    }

    pub fn sample(&mut self) -> Cpu {
        let ticks = self.read_ticks();
        if !ticks.is_empty() && ticks.len() != self.topology.levels.len() {
            self.core_count = ticks.len();
            self.topology = Topology::detect(ticks.len());
        }
        let utilization = match &self.previous {
            Some(previous) => per_core(previous, &ticks),
            None => vec![0.0; ticks.len()],
        };
        self.previous = Some(ticks);
        let freqs = read_frequencies_hz(self.core_count);
        self.topology.snapshot(&utilization, &freqs)
    }

    fn read_ticks(&self) -> Vec<Tick> {
        let Some(nt_query) = self.nt_query else {
            return Vec::new();
        };
        let count = self.core_count.max(1);
        let mut buffer = vec![SystemProcessorPerformanceInformation::default(); count];
        let byte_len =
            (buffer.len() * std::mem::size_of::<SystemProcessorPerformanceInformation>()) as u32;
        let mut returned = 0u32;
        let status = unsafe {
            nt_query(
                SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION,
                buffer.as_mut_ptr().cast(),
                byte_len,
                &mut returned,
            )
        };
        if status < 0 {
            return Vec::new();
        }
        let valid = (returned as usize
            / std::mem::size_of::<SystemProcessorPerformanceInformation>())
        .min(buffer.len());
        buffer[..valid]
            .iter()
            .map(|entry| {
                // On Windows, kernel_time includes idle_time.
                let kernel = entry.kernel_time.max(0) as u64;
                let idle = entry.idle_time.max(0) as u64;
                let user = entry.user_time.max(0) as u64;
                let busy = kernel.saturating_sub(idle).saturating_add(user);
                let total = kernel.saturating_add(user);
                Tick { busy, total }
            })
            .collect()
    }
}

fn per_core(previous: &[Tick], current: &[Tick]) -> Vec<f64> {
    previous
        .iter()
        .zip(current)
        .map(|(before, after)| {
            let total = after.total.saturating_sub(before.total);
            let busy = after.busy.saturating_sub(before.busy);
            if total == 0 {
                0.0
            } else {
                (busy as f64 / total as f64).clamp(0.0, 1.0)
            }
        })
        .collect()
}

fn logical_cores() -> usize {
    let count = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) };
    if count > 0 {
        count as usize
    } else {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
    }
}

fn read_frequencies_hz(core_count: usize) -> Vec<Option<f64>> {
    let mut info = vec![ProcessorPowerInformation::default(); core_count];
    let byte_len = (info.len() * std::mem::size_of::<ProcessorPowerInformation>()) as u32;
    let status = unsafe {
        CallNtPowerInformation(
            ProcessorInformation,
            std::ptr::null(),
            0,
            info.as_mut_ptr().cast(),
            byte_len,
        )
    };
    if status != 0 {
        return vec![None; core_count];
    }
    info.into_iter()
        .map(|entry| (entry.current_mhz > 0).then_some(entry.current_mhz as f64 * 1_000_000.0))
        .collect()
}

impl Topology {
    fn detect(logical: usize) -> Self {
        let mut buckets: BTreeMap<u8, Vec<usize>> = BTreeMap::new();
        let mut byte_len = 0u32;
        unsafe {
            GetLogicalProcessorInformationEx(
                RelationProcessorCore,
                std::ptr::null_mut(),
                &mut byte_len,
            );
        }
        if byte_len > 0 {
            let mut buffer = vec![0u8; byte_len as usize];
            if unsafe {
                GetLogicalProcessorInformationEx(
                    RelationProcessorCore,
                    buffer.as_mut_ptr().cast(),
                    &mut byte_len,
                )
            } != 0
            {
                let mut offset = 0usize;
                while offset + 8 <= byte_len as usize {
                    let info = unsafe {
                        &*(buffer.as_ptr().add(offset)
                            as *const SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX)
                    };
                    let size = info.Size as usize;
                    if size < 8 || offset + size > byte_len as usize {
                        break;
                    }
                    if info.Relationship == RelationProcessorCore {
                        let proc = unsafe { &info.Anonymous.Processor };
                        let class = proc.EfficiencyClass;
                        let group_count = (proc.GroupCount as usize).max(1);
                        let groups = unsafe {
                            std::slice::from_raw_parts(proc.GroupMask.as_ptr(), group_count)
                        };
                        for group_mask in groups {
                            let base = group_mask.Group as usize * 64;
                            let mut mask = group_mask.Mask;
                            while mask != 0 {
                                let bit = mask.trailing_zeros() as usize;
                                let core = base + bit;
                                if core < logical {
                                    buckets.entry(class).or_default().push(core);
                                }
                                mask &= mask - 1;
                            }
                        }
                    }
                    offset += size;
                }
            }
        }

        if buckets.is_empty() {
            buckets.insert(0, (0..logical).collect());
        }
        for cores in buckets.values_mut() {
            cores.sort_unstable();
            cores.dedup();
        }

        // Higher EfficiencyClass means higher performance on Windows.
        let groups: Vec<Vec<usize>> = buckets.into_values().rev().collect();
        let tier_count = groups.len().max(1);
        let mut levels = vec![0u32; logical];
        let mut names = Vec::with_capacity(tier_count);
        let mut kinds = Vec::with_capacity(tier_count);
        let mut counts = Vec::with_capacity(tier_count);
        let mut cluster_cores = Vec::with_capacity(tier_count);

        for (index, cores) in groups.into_iter().enumerate() {
            for &core in &cores {
                if core < levels.len() {
                    levels[core] = index as u32;
                }
            }
            let (name, kind) = match (tier_count, index) {
                (1, _) => ("CPU".to_string(), "P".to_string()),
                (2, 0) => ("Performance".to_string(), "P".to_string()),
                (2, _) => ("Efficiency".to_string(), "E".to_string()),
                (_, 0) => ("Prime".to_string(), "S".to_string()),
                (n, i) if i + 1 == n => ("Efficiency".to_string(), "E".to_string()),
                _ => ("Performance".to_string(), "P".to_string()),
            };
            counts.push(cores.len() as u32);
            names.push(name);
            kinds.push(kind);
            cluster_cores.push(cores);
        }

        Self {
            levels,
            names,
            kinds,
            counts,
            cluster_cores,
        }
    }

    fn snapshot(&self, utilization: &[f64], freqs: &[Option<f64>]) -> Cpu {
        let total = if utilization.is_empty() {
            0.0
        } else {
            utilization.iter().sum::<f64>() / utilization.len() as f64
        };
        let clusters = (0..self.names.len())
            .map(|level| {
                let cores = &self.cluster_cores[level];
                let (sum, count) = cores
                    .iter()
                    .filter_map(|&core| utilization.get(core).copied())
                    .fold((0.0, 0usize), |(s, c), v| (s + v, c + 1));
                let (f_sum, f_count) = cores
                    .iter()
                    .filter_map(|&core| freqs.get(core).copied().flatten())
                    .fold((0.0, 0usize), |(s, c), v| (s + v, c + 1));
                Cluster {
                    name: self.names[level].clone(),
                    kind: self.kinds[level].clone(),
                    core_count: self.counts[level],
                    utilization: if count > 0 { sum / count as f64 } else { 0.0 },
                    frequency_hz: if f_count > 0 {
                        Some(f_sum / f_count as f64)
                    } else {
                        None
                    },
                    power_watts: None,
                }
            })
            .collect();
        let cores = utilization
            .iter()
            .enumerate()
            .map(|(index, value)| Core {
                id: index as u32,
                level: self.levels.get(index).copied().unwrap_or(0),
                utilization: *value,
            })
            .collect();
        Cpu {
            utilization: total,
            power_watts: None,
            temperature_c: None,
            clusters,
            cores,
        }
    }
}

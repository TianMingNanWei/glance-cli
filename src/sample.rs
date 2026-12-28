#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "linux")]
use linux as backend;
#[cfg(target_os = "macos")]
use macos as backend;
#[cfg(target_os = "windows")]
use windows as backend;

use crate::model::Snapshot;
use std::collections::HashMap;

const ANE_ACTIVE_WATTS: f64 = 0.05;

#[derive(Clone, Debug, Default)]
pub struct SocReading {
    pub cpu_watts: Option<f64>,
    pub gpu_watts: Option<f64>,
    pub ane_watts: Option<f64>,
    pub dram_watts: Option<f64>,
    /// Explicit total package/SoC power when the hardware reports a combined rail (e.g. Jetson VDD_IN).
    pub total_watts: Option<f64>,
    pub cluster_hz: HashMap<String, f64>,
    pub cluster_watts: HashMap<String, f64>,
    pub gpu_hz: Option<f64>,
    pub gpu_active: Option<f64>,
    pub temperature_c: Option<f64>,
}

impl SocReading {
    pub fn chip_watts(&self) -> Option<f64> {
        if let Some(total) = self.total_watts {
            return Some(total);
        }
        let parts: Vec<f64> = [
            self.cpu_watts,
            self.gpu_watts,
            self.ane_watts,
            self.dram_watts,
        ]
        .into_iter()
        .flatten()
        .collect();
        if parts.is_empty() {
            None
        } else {
            Some(parts.iter().sum())
        }
    }

    pub fn ane_active(&self) -> Option<bool> {
        self.ane_watts.map(|watts| watts >= ANE_ACTIVE_WATTS)
    }
}

pub struct Sampler {
    cpu: backend::cpu::CpuSampler,
    gpu: backend::gpu::GpuSampler,
    disk: backend::disk::DiskSampler,
    network: backend::network::NetworkSampler,
    processes: backend::process::ProcessSampler,
    soc: backend::SocSampler,
    host: crate::model::HostInfo,
}

impl Sampler {
    pub fn new() -> Self {
        let mut sampler = Self {
            cpu: backend::cpu::CpuSampler::new(),
            gpu: backend::gpu::GpuSampler::new(),
            disk: backend::disk::DiskSampler::new(),
            network: backend::network::NetworkSampler::new(),
            processes: backend::process::ProcessSampler::new(),
            soc: backend::SocSampler::new(),
            host: backend::host::current(),
        };
        // The first pass only stores counters. The pause gives the next pass a real delta.
        sampler.sample(true);
        std::thread::sleep(std::time::Duration::from_millis(300));
        sampler
    }

    pub fn sample(&mut self, include_processes: bool) -> Snapshot {
        self.host.uptime_seconds = backend::host::uptime_seconds();
        let mut cpu = self.cpu.sample();
        let mut gpu = self.gpu.sample();
        let memory = backend::memory::sample();
        let disk = self.disk.sample();
        let battery = backend::disk::battery();
        let network = self.network.sample();
        let soc = self.soc.sample();

        if cpu.power_watts.is_none() {
            cpu.power_watts = soc.cpu_watts;
        }
        if cpu.temperature_c.is_none() {
            cpu.temperature_c = soc.temperature_c;
        }
        for cluster in &mut cpu.clusters {
            if let Some(hertz) = soc.cluster_hz.get(&cluster.kind) {
                cluster.frequency_hz = Some(*hertz);
            }
            if let Some(watts) = soc.cluster_watts.get(&cluster.kind) {
                cluster.power_watts = Some(*watts);
            }
        }
        if gpu.frequency_hz.is_none() {
            gpu.frequency_hz = soc.gpu_hz;
        }
        if gpu.power_watts.is_none() {
            gpu.power_watts = soc.gpu_watts;
        }
        if gpu.active.is_none() {
            gpu.active = soc.gpu_active;
        }
        if gpu.utilization.is_none() {
            gpu.utilization = soc.gpu_active;
        }

        let gpu_watts = soc.gpu_watts.or(gpu.power_watts);
        let merged_soc = SocReading { gpu_watts, ..soc };

        let processes = if include_processes {
            self.processes.sample()
        } else {
            Vec::new()
        };
        Snapshot {
            host: self.host.clone(),
            cpu,
            gpu,
            npu: crate::model::Npu {
                supported: cfg!(all(target_os = "macos", target_arch = "aarch64")),
                power_watts: merged_soc.ane_watts,
                active: merged_soc.ane_active(),
            },
            memory,
            disk,
            battery,
            network,
            power: crate::model::Power {
                cpu_watts: merged_soc.cpu_watts,
                gpu_watts: merged_soc.gpu_watts,
                npu_watts: merged_soc.ane_watts,
                memory_watts: merged_soc.dram_watts,
                chip_watts: merged_soc.chip_watts(),
            },
            processes,
        }
    }
}

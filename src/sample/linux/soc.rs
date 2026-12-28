use crate::sample::SocReading;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

pub struct SocSampler {
    rapl: Vec<RaplDomain>,
    previous_rapl: HashMap<PathBuf, (u64, Instant)>,
}

struct RaplDomain {
    name: String,
    energy_path: PathBuf,
    max_range_uj: u64,
}

impl SocSampler {
    pub fn new() -> Self {
        Self {
            rapl: discover_rapl(),
            previous_rapl: HashMap::new(),
        }
    }

    pub fn sample(&mut self) -> SocReading {
        let mut reading = SocReading {
            temperature_c: cpu_temperature(),
            ..SocReading::default()
        };

        // 1. Intel/AMD RAPL energy counters (when readable without root).
        let now = Instant::now();
        for domain in &self.rapl {
            let Some(energy_uj) = read_u64(&domain.energy_path) else {
                continue;
            };
            if let Some((before_uj, then)) = self.previous_rapl.get(&domain.energy_path) {
                let elapsed = now.duration_since(*then).as_secs_f64();
                if elapsed > 0.0 {
                    let delta = if energy_uj >= *before_uj {
                        energy_uj - *before_uj
                    } else if domain.max_range_uj > *before_uj {
                        (domain.max_range_uj - *before_uj).saturating_add(energy_uj)
                    } else {
                        0
                    };
                    let watts = (delta as f64 / 1_000_000.0) / elapsed;
                    let lower = domain.name.to_ascii_lowercase();
                    if lower.starts_with("package") {
                        reading.cpu_watts = Some(reading.cpu_watts.unwrap_or(0.0) + watts);
                    } else if lower.contains("dram") {
                        reading.dram_watts = Some(reading.dram_watts.unwrap_or(0.0) + watts);
                    }
                }
            }
            self.previous_rapl
                .insert(domain.energy_path.clone(), (energy_uj, now));
        }

        // 2. Jetson / ARM INA3221 shunt power rails (no root required).
        sample_ina3221(&mut reading);

        reading
    }
}

fn discover_rapl() -> Vec<RaplDomain> {
    let Ok(entries) = fs::read_dir("/sys/class/powercap") else {
        return Vec::new();
    };
    let mut domains = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let energy_path = path.join("energy_uj");
        if read_u64(&energy_path).is_none() {
            continue;
        }
        let name = fs::read_to_string(path.join("name"))
            .map(|text| text.trim().to_string())
            .unwrap_or_default();
        let max_range_uj = read_u64(&path.join("max_energy_range_uj")).unwrap_or(0);
        domains.push(RaplDomain {
            name,
            energy_path,
            max_range_uj,
        });
    }
    domains
}

fn sample_ina3221(reading: &mut SocReading) {
    let Ok(entries) = fs::read_dir("/sys/class/hwmon") else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(name) = fs::read_to_string(path.join("name")) else {
            continue;
        };
        if !name.trim().starts_with("ina3221") {
            continue;
        }
        for channel in 1..=3 {
            let Some(label) = fs::read_to_string(path.join(format!("in{channel}_label")))
                .ok()
                .map(|text| text.trim().to_ascii_uppercase())
            else {
                continue;
            };
            let Some(millivolts) = read_f64(&path.join(format!("in{channel}_input"))) else {
                continue;
            };
            let Some(milliamps) = read_f64(&path.join(format!("curr{channel}_input"))) else {
                continue;
            };
            let watts = (millivolts * milliamps / 1_000_000.0).max(0.0);
            if label.contains("VDD_IN") || label.contains("5V_IN") {
                reading.total_watts = Some(watts);
            } else if label.contains("CPU") {
                reading.cpu_watts = Some(reading.cpu_watts.unwrap_or(0.0) + watts);
            } else if label.contains("GPU") {
                reading.gpu_watts = Some(reading.gpu_watts.unwrap_or(0.0) + watts);
            } else if label.contains("SOC") || label.contains("MEM") || label.contains("DDR") {
                reading.dram_watts = Some(reading.dram_watts.unwrap_or(0.0) + watts);
            }
        }
    }
}

fn cpu_temperature() -> Option<f64> {
    let mut best: Option<(i32, f64)> = None;

    if let Ok(entries) = fs::read_dir("/sys/class/hwmon") {
        for entry in entries.flatten() {
            let path = entry.path();
            let name = fs::read_to_string(path.join("name"))
                .map(|text| text.trim().to_ascii_lowercase())
                .unwrap_or_default();
            let priority = match name.as_str() {
                "k10temp" | "coretemp" | "zenpower" | "cpu_thermal" => 100,
                "soc_thermal" | "thinkpad" | "dell_smm" => 70,
                "acpitz" => 30,
                _ => continue,
            };
            if let Some(temp) = best_hwmon_temp(&path) {
                if best.is_none_or(|(best_p, _)| priority > best_p) {
                    best = Some((priority, temp));
                }
            }
        }
    }

    if let Ok(entries) = fs::read_dir("/sys/class/thermal") {
        for entry in entries.flatten() {
            let path = entry.path();
            let zone_type = fs::read_to_string(path.join("type"))
                .map(|text| text.trim().to_ascii_lowercase())
                .unwrap_or_default();
            let priority = match zone_type.as_str() {
                "x86_pkg_temp" | "cpu-thermal" | "cpu_thermal" => 95,
                "tj-thermal" | "soc0-thermal" | "soc-thermal" => 60,
                "acpitz" => 25,
                _ => continue,
            };
            if let Some(milli_c) = read_f64(&path.join("temp")) {
                let c = milli_c / 1000.0;
                if (1.0..=140.0).contains(&c) && best.is_none_or(|(best_p, _)| priority > best_p) {
                    best = Some((priority, c));
                }
            }
        }
    }

    best.map(|(_, temp)| temp)
}

fn best_hwmon_temp(dir: &Path) -> Option<f64> {
    let mut best: Option<(i32, f64)> = None;
    for index in 1..=8 {
        let Some(milli_c) = read_f64(&dir.join(format!("temp{index}_input"))) else {
            continue;
        };
        let c = milli_c / 1000.0;
        if !(1.0..=140.0).contains(&c) {
            continue;
        }
        let label = fs::read_to_string(dir.join(format!("temp{index}_label")))
            .map(|text| text.trim().to_ascii_lowercase())
            .unwrap_or_default();
        let rank = if label.contains("package") || label.contains("tctl") || label.contains("tdie")
        {
            10
        } else if index == 1 {
            5
        } else {
            1
        };
        if best.is_none_or(|(best_r, _)| rank > best_r) {
            best = Some((rank, c));
        }
    }
    best.map(|(_, temp)| temp)
}

fn read_f64(path: &Path) -> Option<f64> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

fn read_u64(path: &Path) -> Option<u64> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

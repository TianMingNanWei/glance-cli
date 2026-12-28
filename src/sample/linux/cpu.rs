use crate::model::{Cluster, Core, Cpu};
use std::collections::BTreeMap;
use std::fs;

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
    previous: Option<Vec<Tick>>,
    topology: Topology,
}

impl CpuSampler {
    pub fn new() -> Self {
        let initial = read_ticks();
        let count = initial.len().max(1);
        Self {
            previous: None,
            topology: Topology::detect(count),
        }
    }

    pub fn sample(&mut self) -> Cpu {
        let ticks = read_ticks();
        if !ticks.is_empty() && ticks.len() != self.topology.levels.len() {
            self.topology = Topology::detect(ticks.len());
        }
        let utilization = match &self.previous {
            Some(previous) => per_core(previous, &ticks),
            None => vec![0.0; ticks.len()],
        };
        self.previous = Some(ticks);
        self.topology.snapshot(&utilization)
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

fn read_ticks() -> Vec<Tick> {
    let Ok(content) = fs::read_to_string("/proc/stat") else {
        return Vec::new();
    };
    parse_proc_stat(&content)
}

fn parse_proc_stat(content: &str) -> Vec<Tick> {
    let mut entries: Vec<(usize, Tick)> = Vec::new();
    for line in content.lines() {
        let Some(rest) = line.strip_prefix("cpu") else {
            continue;
        };
        if !rest.starts_with(|ch: char| ch.is_ascii_digit()) {
            continue;
        }
        let mut parts = rest.split_whitespace();
        let Some(id) = parts.next().and_then(|token| token.parse::<usize>().ok()) else {
            continue;
        };
        let values: Vec<u64> = parts
            .filter_map(|token| token.parse::<u64>().ok())
            .collect();
        if values.len() < 4 {
            continue;
        }
        let user = values[0];
        let nice = values[1];
        let system = values[2];
        let idle = values[3];
        let iowait = values.get(4).copied().unwrap_or(0);
        let irq = values.get(5).copied().unwrap_or(0);
        let softirq = values.get(6).copied().unwrap_or(0);
        let steal = values.get(7).copied().unwrap_or(0);
        let busy = user
            .saturating_add(nice)
            .saturating_add(system)
            .saturating_add(irq)
            .saturating_add(softirq)
            .saturating_add(steal);
        let total = busy.saturating_add(idle).saturating_add(iowait);
        entries.push((id, Tick { busy, total }));
    }
    entries.sort_by_key(|(id, _)| *id);
    entries.into_iter().map(|(_, tick)| tick).collect()
}

impl Topology {
    fn detect(logical: usize) -> Self {
        // Group cores by their maximum frequency tier (bucketed to 50 MHz to ignore minor variance).
        let mut buckets: BTreeMap<u64, Vec<usize>> = BTreeMap::new();
        for core in 0..logical {
            let max_khz = read_u64(&format!(
                "/sys/devices/system/cpu/cpu{core}/cpufreq/cpuinfo_max_freq"
            ))
            .or_else(|| {
                read_u64(&format!(
                    "/sys/devices/system/cpu/cpu{core}/cpufreq/scaling_max_freq"
                ))
            })
            .unwrap_or(0);
            let tier = if max_khz > 0 {
                (max_khz + 25_000) / 50_000
            } else {
                0
            };
            buckets.entry(tier).or_default().push(core);
        }

        // Highest frequency tier first.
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

        if names.is_empty() {
            names.push("CPU".into());
            kinds.push("P".into());
            counts.push(logical as u32);
            cluster_cores.push((0..logical).collect());
        }

        Self {
            levels,
            names,
            kinds,
            counts,
            cluster_cores,
        }
    }

    fn snapshot(&self, utilization: &[f64]) -> Cpu {
        let total = if utilization.is_empty() {
            0.0
        } else {
            utilization.iter().sum::<f64>() / utilization.len() as f64
        };
        let cpuinfo_mhz = cpuinfo_frequencies();
        let clusters = (0..self.names.len())
            .map(|level| {
                let cores = &self.cluster_cores[level];
                let (sum, count) = cores
                    .iter()
                    .filter_map(|&core| utilization.get(core).copied())
                    .fold((0.0, 0usize), |(s, c), v| (s + v, c + 1));
                Cluster {
                    name: self.names[level].clone(),
                    kind: self.kinds[level].clone(),
                    core_count: self.counts[level],
                    utilization: if count > 0 { sum / count as f64 } else { 0.0 },
                    frequency_hz: cluster_frequency_hz(cores, &cpuinfo_mhz),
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

fn cluster_frequency_hz(cores: &[usize], cpuinfo_mhz: &[f64]) -> Option<f64> {
    let mut sum = 0.0;
    let mut count = 0usize;
    for &core in cores {
        if let Some(khz) = read_u64(&format!(
            "/sys/devices/system/cpu/cpu{core}/cpufreq/scaling_cur_freq"
        )) {
            if khz > 0 {
                sum += khz as f64 * 1_000.0;
                count += 1;
                continue;
            }
        }
        if let Some(&mhz) = cpuinfo_mhz.get(core) {
            if mhz > 0.0 {
                sum += mhz * 1_000_000.0;
                count += 1;
            }
        }
    }
    if count > 0 {
        Some(sum / count as f64)
    } else {
        None
    }
}

fn cpuinfo_frequencies() -> Vec<f64> {
    let Ok(content) = fs::read_to_string("/proc/cpuinfo") else {
        return Vec::new();
    };
    content
        .lines()
        .filter_map(|line| {
            let (key, value) = line.split_once(':')?;
            if key.trim() == "cpu MHz" {
                value.trim().parse::<f64>().ok()
            } else {
                None
            }
        })
        .collect()
}

fn read_u64(path: &str) -> Option<u64> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_per_core_proc_stat() {
        let sample = "\
cpu  100 0 50 850 10 0 0 0 0 0
cpu0 60 0 20 420 5 0 0 0 0 0
cpu1 40 0 30 430 5 0 0 0 0 0
intr 12345
";
        let ticks = parse_proc_stat(sample);
        assert_eq!(ticks.len(), 2);
        assert_eq!(ticks[0].busy, 80);
        assert_eq!(ticks[0].total, 505);
        assert_eq!(ticks[1].busy, 70);
        assert_eq!(ticks[1].total, 505);
    }
}

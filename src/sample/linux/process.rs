use crate::model::Process;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::time::Instant;

pub struct ProcessSampler {
    previous: HashMap<i32, (u64, Instant)>,
    ticks_per_second: f64,
    page_size: u64,
}

impl ProcessSampler {
    pub fn new() -> Self {
        let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        Self {
            previous: HashMap::new(),
            ticks_per_second: if ticks > 0 { ticks as f64 } else { 100.0 },
            page_size: if page > 0 { page as u64 } else { 4096 },
        }
    }

    pub fn sample(&mut self) -> Vec<Process> {
        let Ok(entries) = fs::read_dir("/proc") else {
            return Vec::new();
        };
        let now = Instant::now();
        let mut records = Vec::new();
        for entry in entries.flatten() {
            let Ok(pid) = entry.file_name().to_string_lossy().parse::<i32>() else {
                continue;
            };
            if pid <= 0 {
                continue;
            }
            if let Some(record) = self.record(&entry.path(), pid, now) {
                records.push(record);
            }
        }
        records.sort_by(|left, right| {
            right
                .cpu
                .partial_cmp(&left.cpu)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        self.previous
            .retain(|_, (_, seen)| now.duration_since(*seen).as_secs() < 30);
        records
    }

    fn record(&mut self, dir: &Path, pid: i32, now: Instant) -> Option<Process> {
        let stat = fs::read_to_string(dir.join("stat")).ok()?;
        let parsed = parse_proc_stat(&stat)?;
        let cpu = if let Some((before, then)) = self.previous.get(&pid) {
            let elapsed = now.duration_since(*then).as_secs_f64();
            if elapsed > 0.0 {
                parsed.cpu_ticks.saturating_sub(*before) as f64 / (self.ticks_per_second * elapsed)
            } else {
                0.0
            }
        } else {
            0.0
        };
        self.previous.insert(pid, (parsed.cpu_ticks, now));
        Some(Process {
            pid,
            name: parsed.name,
            identifier: identifier(dir),
            threads: parsed.threads,
            cpu: cpu.max(0.0),
            memory_bytes: parsed.rss_pages.saturating_mul(self.page_size),
        })
    }
}

struct StatFields {
    name: String,
    cpu_ticks: u64,
    threads: u32,
    rss_pages: u64,
}

fn parse_proc_stat(stat: &str) -> Option<StatFields> {
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    if close <= open {
        return None;
    }
    let name = stat[open + 1..close].to_string();
    let fields: Vec<&str> = stat[close + 1..].split_whitespace().collect();
    if fields.len() < 22 {
        return None;
    }
    let utime = fields[11].parse::<u64>().ok()?;
    let stime = fields[12].parse::<u64>().ok()?;
    let threads = fields[17].parse::<u32>().unwrap_or(1);
    let rss_pages = fields[21].parse::<i64>().unwrap_or(0).max(0) as u64;
    Some(StatFields {
        name,
        cpu_ticks: utime.saturating_add(stime),
        threads,
        rss_pages,
    })
}

fn identifier(dir: &Path) -> String {
    if let Ok(path) = fs::read_link(dir.join("exe")) {
        let text = path.to_string_lossy();
        let cleaned = text.strip_suffix(" (deleted)").unwrap_or(&text);
        if !cleaned.is_empty() {
            return cleaned.to_string();
        }
    }
    if let Ok(raw) = fs::read(dir.join("cmdline")) {
        let joined = raw
            .split(|byte| *byte == 0)
            .filter(|part| !part.is_empty())
            .map(|part| String::from_utf8_lossy(part).into_owned())
            .collect::<Vec<_>>()
            .join(" ");
        if !joined.is_empty() {
            return joined;
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proc_stat_with_parens_in_name() {
        let sample = "42 (Web Content (1)) S 1 42 42 0 -1 4194304 100 0 0 0 150 50 0 0 20 0 12 0 1000 100000 2048 18446744073709551615";
        let parsed = parse_proc_stat(sample).unwrap();
        assert_eq!(parsed.name, "Web Content (1)");
        assert_eq!(parsed.cpu_ticks, 200);
        assert_eq!(parsed.threads, 12);
        assert_eq!(parsed.rss_pages, 2048);
    }
}

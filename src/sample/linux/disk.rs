use crate::model::{Battery, Charger, Disk};
use std::fs;
use std::path::Path;
use std::time::Instant;

pub struct DiskSampler {
    previous_read: Option<u64>,
    previous_write: Option<u64>,
    previous: Option<Instant>,
}

impl DiskSampler {
    pub fn new() -> Self {
        Self {
            previous_read: None,
            previous_write: None,
            previous: None,
        }
    }

    pub fn sample(&mut self) -> Disk {
        let (free, total) = capacity();
        let (read, write) = throughput();
        let now = Instant::now();
        let rates = match (self.previous_read, self.previous_write, self.previous) {
            (Some(before_read), Some(before_write), Some(before)) => {
                let elapsed = now.duration_since(before).as_secs_f64();
                if elapsed > 0.0 {
                    (
                        Some(read.saturating_sub(before_read) as f64 / elapsed),
                        Some(write.saturating_sub(before_write) as f64 / elapsed),
                    )
                } else {
                    (None, None)
                }
            }
            _ => (None, None),
        };
        self.previous_read = Some(read);
        self.previous_write = Some(write);
        self.previous = Some(now);
        Disk {
            total_bytes: total,
            free_bytes: free,
            read_bytes_per_second: rates.0,
            write_bytes_per_second: rates.1,
        }
    }
}

fn capacity() -> (u64, u64) {
    let mut stats = unsafe { std::mem::zeroed::<libc::statvfs>() };
    if unsafe { libc::statvfs(c"/".as_ptr(), &mut stats) } != 0 {
        return (0, 0);
    }
    let block = if stats.f_frsize > 0 {
        stats.f_frsize as u64
    } else {
        stats.f_bsize as u64
    };
    (stats.f_bavail as u64 * block, stats.f_blocks as u64 * block)
}

fn throughput() -> (u64, u64) {
    let Ok(content) = fs::read_to_string("/proc/diskstats") else {
        return (0, 0);
    };
    let mut read_sectors = 0u64;
    let mut write_sectors = 0u64;
    for line in content.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 10 {
            continue;
        }
        let name = fields[2];
        if !is_whole_physical_disk(name) {
            continue;
        }
        if let (Ok(r), Ok(w)) = (fields[5].parse::<u64>(), fields[9].parse::<u64>()) {
            read_sectors = read_sectors.saturating_add(r);
            write_sectors = write_sectors.saturating_add(w);
        }
    }
    (
        read_sectors.saturating_mul(512),
        write_sectors.saturating_mul(512),
    )
}

fn is_whole_physical_disk(name: &str) -> bool {
    if name.starts_with("loop")
        || name.starts_with("ram")
        || name.starts_with("zram")
        || name.starts_with("dm-")
        || name.starts_with("sr")
    {
        return false;
    }
    Path::new("/sys/block").join(name).exists()
}

pub fn battery() -> Option<Battery> {
    let entries = fs::read_dir("/sys/class/power_supply").ok()?;
    let mut bat_path = None;
    let mut external_power = false;
    let mut charger = None;

    for entry in entries.flatten() {
        let path = entry.path();
        let kind = read_trimmed(&path.join("type")).unwrap_or_default();
        match kind.as_str() {
            "Battery" => {
                let present = read_trimmed(&path.join("present"))
                    .map(|val| val != "0")
                    .unwrap_or(true);
                if present && bat_path.is_none() {
                    bat_path = Some(path);
                }
            }
            "Mains" | "USB" => {
                let online = read_trimmed(&path.join("online")).as_deref() == Some("1");
                if online {
                    external_power = true;
                    if charger.is_none() {
                        charger = read_charger(&path);
                    }
                }
            }
            _ => {}
        }
    }

    let path = bat_path?;
    let status = read_trimmed(&path.join("status")).unwrap_or_default();
    let charging = status.eq_ignore_ascii_case("charging");
    let discharging = status.eq_ignore_ascii_case("discharging");
    if charging || status.eq_ignore_ascii_case("full") {
        external_power = true;
    }

    let energy_now = read_f64(&path.join("energy_now"));
    let energy_full = read_f64(&path.join("energy_full"));
    let energy_design = read_f64(&path.join("energy_full_design"));
    let charge_now = read_f64(&path.join("charge_now"));
    let charge_full = read_f64(&path.join("charge_full"));
    let charge_design = read_f64(&path.join("charge_full_design"));
    let voltage_now = read_f64(&path.join("voltage_now"));

    let fraction = match (energy_now, energy_full) {
        (Some(now), Some(full)) if full > 0.0 => (now / full).clamp(0.0, 1.0),
        _ => match (charge_now, charge_full) {
            (Some(now), Some(full)) if full > 0.0 => (now / full).clamp(0.0, 1.0),
            _ => read_f64(&path.join("capacity"))
                .map(|pct| (pct / 100.0).clamp(0.0, 1.0))
                .unwrap_or(0.0),
        },
    };

    let health = match (energy_full, energy_design) {
        (Some(full), Some(design)) if design > 0.0 => Some((full / design).clamp(0.0, 1.0)),
        _ => match (charge_full, charge_design) {
            (Some(full), Some(design)) if design > 0.0 => Some((full / design).clamp(0.0, 1.0)),
            _ => None,
        },
    };

    let cycles = read_u32(&path.join("cycle_count")).filter(|count| *count > 0);

    let magnitude_watts = read_f64(&path.join("power_now"))
        .map(|uw| uw.abs() / 1_000_000.0)
        .or_else(
            || match (read_f64(&path.join("current_now")), voltage_now) {
                (Some(ua), Some(uv)) if uv > 0.0 => Some((ua.abs() * uv) / 1_000_000_000_000.0),
                _ => None,
            },
        );
    let battery_watts = magnitude_watts.map(|watts| {
        if discharging {
            -watts
        } else if charging {
            watts
        } else {
            0.0
        }
    });

    let minutes_remaining = magnitude_watts.filter(|w| *w > 0.1).and_then(|watts| {
        let now_wh =
            energy_now
                .map(|uwh| uwh / 1_000_000.0)
                .or(match (charge_now, voltage_now) {
                    (Some(uah), Some(uv)) => Some((uah * uv) / 1_000_000_000_000.0),
                    _ => None,
                })?;
        let full_wh =
            energy_full
                .map(|uwh| uwh / 1_000_000.0)
                .or(match (charge_full, voltage_now) {
                    (Some(uah), Some(uv)) => Some((uah * uv) / 1_000_000_000_000.0),
                    _ => None,
                });
        let hours = if discharging {
            now_wh / watts
        } else if charging {
            (full_wh? - now_wh).max(0.0) / watts
        } else {
            return None;
        };
        let minutes = (hours * 60.0).round() as u32;
        (minutes > 0 && minutes < 10_000).then_some(minutes)
    });

    Some(Battery {
        fraction,
        health,
        cycles,
        charging,
        external_power,
        minutes_remaining,
        battery_watts,
        charger: if external_power { charger } else { None },
    })
}

fn read_charger(path: &Path) -> Option<Charger> {
    let rated_volts = read_f64(&path.join("voltage_max"))
        .or_else(|| read_f64(&path.join("voltage_max_design")))
        .filter(|v| *v > 0.0)
        .map(|uv| uv / 1_000_000.0);
    let rated_amps = read_f64(&path.join("current_max"))
        .filter(|a| *a > 0.0)
        .map(|ua| ua / 1_000_000.0);
    let rated_watts = match (rated_volts, rated_amps) {
        (Some(v), Some(a)) => Some(v * a),
        _ => None,
    };
    let input_volts = read_f64(&path.join("voltage_now"))
        .filter(|v| *v > 0.0)
        .map(|uv| uv / 1_000_000.0);
    let input_amps = read_f64(&path.join("current_now"))
        .filter(|a| *a > 0.0)
        .map(|ua| ua / 1_000_000.0);
    let input_watts = read_f64(&path.join("power_now"))
        .filter(|w| *w > 0.0)
        .map(|uw| uw / 1_000_000.0)
        .or(match (input_volts, input_amps) {
            (Some(v), Some(a)) => Some(v * a),
            _ => None,
        });
    if rated_watts.is_none() && input_watts.is_none() && input_volts.is_none() {
        return None;
    }
    Some(Charger {
        rated_watts,
        rated_volts,
        rated_amps,
        input_watts,
        input_volts,
        input_amps,
        wireless: false,
    })
}

fn read_trimmed(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let text = text.trim().to_string();
    (!text.is_empty()).then_some(text)
}

fn read_f64(path: &Path) -> Option<f64> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

fn read_u32(path: &Path) -> Option<u32> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

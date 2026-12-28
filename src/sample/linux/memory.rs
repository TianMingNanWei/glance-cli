use crate::model::Memory;
use std::collections::HashMap;
use std::fs;

pub fn sample() -> Memory {
    let Ok(content) = fs::read_to_string("/proc/meminfo") else {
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
    };
    let psi = fs::read_to_string("/proc/pressure/memory").ok();
    parse_meminfo(&content, psi.as_deref())
}

fn parse_meminfo(content: &str, psi: Option<&str>) -> Memory {
    let mut map: HashMap<&str, u64> = HashMap::new();
    for line in content.lines() {
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        if let Some(kb) = rest
            .split_whitespace()
            .next()
            .and_then(|v| v.parse::<u64>().ok())
        {
            map.insert(key.trim(), kb * 1024);
        }
    }
    let get = |key: &str| map.get(key).copied().unwrap_or(0);
    let total = get("MemTotal");
    let free = get("MemFree");
    let buffers = get("Buffers");
    let cached = get("Cached");
    let sreclaimable = get("SReclaimable");
    let slab = get("Slab");
    let zswap = get("Zswap");
    let available = map
        .get("MemAvailable")
        .copied()
        .unwrap_or_else(|| free.saturating_add(buffers).saturating_add(cached));
    let used = total.saturating_sub(available);
    let active = get("Active");
    let swap_used = get("SwapTotal").saturating_sub(get("SwapFree"));

    let pressure = memory_pressure(psi, used, total);
    Memory {
        total_bytes: total,
        used_bytes: used,
        wired_bytes: slab,
        active_bytes: active,
        inactive_bytes: cached.saturating_add(sreclaimable),
        compressed_bytes: buffers.saturating_add(zswap),
        free_bytes: free,
        swap_bytes: swap_used,
        pressure,
    }
}

fn memory_pressure(psi: Option<&str>, used: u64, total: u64) -> String {
    if let Some(text) = psi {
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("some ") {
                for token in rest.split_whitespace() {
                    if let Some(val) = token.strip_prefix("avg10=") {
                        if let Ok(avg10) = val.parse::<f64>() {
                            if avg10 >= 20.0 {
                                return "critical".into();
                            }
                            if avg10 >= 5.0 {
                                return "warning".into();
                            }
                        }
                    }
                }
            }
        }
    }
    if total == 0 {
        return "n/a".into();
    }
    let fraction = used as f64 / total as f64;
    if fraction >= 0.90 {
        "critical".into()
    } else if fraction >= 0.75 {
        "warning".into()
    } else {
        "normal".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_meminfo_and_psi() {
        let meminfo = "\
MemTotal:       16000000 kB
MemFree:         2000000 kB
MemAvailable:    8000000 kB
Buffers:          500000 kB
Cached:          4500000 kB
Active:          6000000 kB
SwapTotal:       4000000 kB
SwapFree:        3500000 kB
Slab:            1000000 kB
SReclaimable:     700000 kB
";
        let mem = parse_meminfo(
            meminfo,
            Some("some avg10=0.00 avg60=0.00 avg300=0.00 total=0\n"),
        );
        assert_eq!(mem.total_bytes, 16_000_000 * 1024);
        assert_eq!(mem.used_bytes, 8_000_000 * 1024);
        assert_eq!(mem.swap_bytes, 500_000 * 1024);
        assert_eq!(mem.pressure, "normal");
    }
}

use crate::model::HostInfo;
use std::ffi::CStr;
use std::fs;

pub fn current() -> HostInfo {
    let (os_name, os_version) = os_release();
    HostInfo {
        host_name: hostname(),
        chip: cpu_brand(),
        model: hardware_model(),
        os_name,
        os_version,
        os_build: kernel_release(),
        logical_cores: logical_cores(),
        memory_bytes: total_memory_bytes(),
        uptime_seconds: uptime_seconds(),
    }
}

pub fn uptime_seconds() -> u64 {
    fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|text| text.split_whitespace().next()?.parse::<f64>().ok())
        .map(|seconds| seconds.max(0.0) as u64)
        .unwrap_or(0)
}

fn hostname() -> String {
    let mut buffer = [0u8; 256];
    if unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) } == 0 {
        if let Ok(name) = CStr::from_bytes_until_nul(&buffer) {
            let text = name.to_string_lossy().trim().to_string();
            if !text.is_empty() {
                return text;
            }
        }
    }
    fs::read_to_string("/etc/hostname")
        .map(|text| text.trim().to_string())
        .unwrap_or_default()
}

fn kernel_release() -> String {
    let mut info = unsafe { std::mem::zeroed::<libc::utsname>() };
    if unsafe { libc::uname(&mut info) } == 0 {
        return unsafe { CStr::from_ptr(info.release.as_ptr()) }
            .to_string_lossy()
            .into_owned();
    }
    String::new()
}

fn os_release() -> (String, String) {
    let Ok(content) = fs::read_to_string("/etc/os-release") else {
        return ("Linux".into(), String::new());
    };
    parse_os_release(&content)
}

fn parse_os_release(content: &str) -> (String, String) {
    let mut pretty = String::new();
    let mut name = String::new();
    let mut version = String::new();
    for line in content.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim().trim_matches('"').to_string();
        match key.trim() {
            "PRETTY_NAME" => pretty = value,
            "NAME" => name = value,
            "VERSION_ID" => version = value,
            _ => {}
        }
    }
    let os_name = if !pretty.is_empty() {
        pretty
    } else if !name.is_empty() {
        name
    } else {
        "Linux".into()
    };
    (os_name, version)
}

fn cpu_brand() -> String {
    if let Ok(content) = fs::read_to_string("/proc/cpuinfo") {
        if let Some(brand) = parse_cpuinfo_brand(&content) {
            return brand;
        }
    }
    if let Some(dt) = device_tree_model() {
        return dt;
    }
    std::env::consts::ARCH.to_string()
}

fn parse_cpuinfo_brand(content: &str) -> Option<String> {
    let mut hardware = None;
    let mut implementer = None;
    let mut part = None;
    for line in content.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        match key {
            "model name" | "Processor" => return Some(value.to_string()),
            "Hardware" if hardware.is_none() => hardware = Some(value.to_string()),
            "CPU implementer" if implementer.is_none() => implementer = Some(value.to_string()),
            "CPU part" if part.is_none() => part = Some(value.to_string()),
            _ => {}
        }
    }
    if let Some(name) = arm_part_name(implementer.as_deref(), part.as_deref()) {
        return Some(name.to_string());
    }
    hardware
}

fn arm_part_name(implementer: Option<&str>, part: Option<&str>) -> Option<&'static str> {
    let imp = implementer?.to_ascii_lowercase();
    let part = part?.to_ascii_lowercase();
    if imp != "0x41" {
        return None;
    }
    match part.as_str() {
        "0xd03" => Some("ARM Cortex-A53"),
        "0xd05" => Some("ARM Cortex-A55"),
        "0xd07" => Some("ARM Cortex-A57"),
        "0xd08" => Some("ARM Cortex-A72"),
        "0xd09" => Some("ARM Cortex-A73"),
        "0xd0a" => Some("ARM Cortex-A75"),
        "0xd0b" => Some("ARM Cortex-A76"),
        "0xd0c" => Some("ARM Neoverse N1"),
        "0xd0d" => Some("ARM Cortex-A77"),
        "0xd40" => Some("ARM Neoverse V1"),
        "0xd41" => Some("ARM Cortex-A78"),
        "0xd42" => Some("ARM Cortex-A78AE"),
        "0xd44" => Some("ARM Cortex-X1"),
        "0xd46" => Some("ARM Cortex-A510"),
        "0xd47" => Some("ARM Cortex-A710"),
        "0xd48" => Some("ARM Cortex-X2"),
        "0xd49" => Some("ARM Neoverse N2"),
        "0xd4c" => Some("ARM Cortex-X1C"),
        "0xd4d" => Some("ARM Cortex-A715"),
        "0xd4e" => Some("ARM Cortex-X3"),
        "0xd4f" => Some("ARM Neoverse V2"),
        "0xd80" => Some("ARM Cortex-A520"),
        "0xd81" => Some("ARM Cortex-A720"),
        "0xd82" => Some("ARM Cortex-X4"),
        _ => None,
    }
}

fn hardware_model() -> String {
    if let Some(dmi) = read_trimmed("/sys/devices/virtual/dmi/id/product_name") {
        let lower = dmi.to_ascii_lowercase();
        if !lower.contains("o.e.m.")
            && !lower.contains("to be filled")
            && lower != "system product name"
            && lower != "default string"
        {
            return dmi;
        }
    }
    device_tree_model().unwrap_or_default()
}

fn device_tree_model() -> Option<String> {
    let raw = fs::read("/sys/firmware/devicetree/base/model").ok()?;
    let trimmed = raw
        .into_iter()
        .take_while(|byte| *byte != 0)
        .collect::<Vec<_>>();
    let text = String::from_utf8_lossy(&trimmed).trim().to_string();
    (!text.is_empty()).then_some(text)
}

fn read_trimmed(path: &str) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let text = text.trim().to_string();
    (!text.is_empty()).then_some(text)
}

fn logical_cores() -> u32 {
    if let Ok(stat) = fs::read_to_string("/proc/stat") {
        let count = stat
            .lines()
            .filter(|line| {
                line.strip_prefix("cpu")
                    .filter(|rest| rest.starts_with(|ch: char| ch.is_ascii_digit()))
                    .and_then(|rest| rest.split_whitespace().next())
                    .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
            })
            .count();
        if count > 0 {
            return count as u32;
        }
    }
    std::thread::available_parallelism()
        .map(|count| count.get() as u32)
        .unwrap_or(1)
}

fn total_memory_bytes() -> u64 {
    let Ok(content) = fs::read_to_string("/proc/meminfo") else {
        return 0;
    };
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            if let Some(kb) = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse::<u64>().ok())
            {
                return kb * 1024;
            }
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_os_release_pretty_name() {
        let sample = "NAME=\"Ubuntu\"\nVERSION_ID=\"24.04\"\nPRETTY_NAME=\"Ubuntu 24.04.4 LTS\"\n";
        assert_eq!(
            parse_os_release(sample),
            ("Ubuntu 24.04.4 LTS".into(), "24.04".into())
        );
    }

    #[test]
    fn decodes_arm_cpuinfo_when_model_name_missing() {
        let sample = "processor\t: 0\nCPU implementer\t: 0x41\nCPU part\t: 0xd42\n";
        assert_eq!(
            parse_cpuinfo_brand(sample).as_deref(),
            Some("ARM Cortex-A78AE")
        );
    }
}

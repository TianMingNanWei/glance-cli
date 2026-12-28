use crate::model::Gpu;
use std::ffi::{c_char, c_int, c_uint, c_void, CStr};
use std::fs;
use std::path::Path;

pub struct GpuSampler {
    nvml: Option<Nvml>,
}

impl GpuSampler {
    pub fn new() -> Self {
        Self { nvml: Nvml::load() }
    }

    pub fn sample(&mut self) -> Gpu {
        let mut candidates: Vec<(bool, Gpu)> = Vec::new();
        let mut nvml_name = None;

        if let Some(nvml) = &self.nvml {
            for gpu in nvml.sample_all() {
                if has_telemetry(&gpu) {
                    candidates.push((true, gpu));
                } else if nvml_name.is_none() && !gpu.name.is_empty() {
                    nvml_name = Some(gpu.name);
                }
            }
        }

        if let Some(mut tegra) = sample_tegra() {
            if tegra.name.is_empty() {
                if let Some(name) = nvml_name.clone() {
                    tegra.name = name;
                }
            }
            candidates.push((false, tegra));
        }

        candidates.extend(sample_drm().into_iter().map(|gpu| (false, gpu)));

        pick_best(candidates).unwrap_or(Gpu {
            name: nvml_name.unwrap_or_default(),
            utilization: None,
            memory_bytes: None,
            frequency_hz: None,
            power_watts: None,
            active: None,
            temperature_c: None,
        })
    }
}

fn has_telemetry(gpu: &Gpu) -> bool {
    gpu.utilization.is_some()
        || gpu.memory_bytes.is_some()
        || gpu.frequency_hz.is_some()
        || gpu.power_watts.is_some()
        || gpu.temperature_c.is_some()
}

fn pick_best(candidates: Vec<(bool, Gpu)>) -> Option<Gpu> {
    candidates
        .into_iter()
        .max_by(|(l_nvml, left), (r_nvml, right)| {
            let score = |nvml: bool, gpu: &Gpu| {
                let fields = [
                    gpu.utilization.is_some(),
                    gpu.memory_bytes.is_some(),
                    gpu.frequency_hz.is_some(),
                    gpu.power_watts.is_some(),
                    gpu.temperature_c.is_some(),
                ]
                .into_iter()
                .filter(|present| *present)
                .count();
                let util = (gpu.utilization.unwrap_or(0.0) * 10_000.0) as u64;
                (fields, util, nvml)
            };
            score(*l_nvml, left).cmp(&score(*r_nvml, right))
        })
        .map(|(_, gpu)| gpu)
}

// MARK: - Dynamic NVML (NVIDIA discrete GPUs)

const NVML_SUCCESS: c_int = 0;
const NVML_CLOCK_GRAPHICS: c_uint = 0;
const NVML_TEMPERATURE_GPU: c_uint = 0;

#[repr(C)]
struct NvmlUtilization {
    gpu: c_uint,
    memory: c_uint,
}

#[repr(C)]
struct NvmlMemory {
    total: u64,
    free: u64,
    used: u64,
}

struct Nvml {
    handle: *mut c_void,
    shutdown: unsafe extern "C" fn() -> c_int,
    device_count: unsafe extern "C" fn(*mut c_uint) -> c_int,
    device_by_index: unsafe extern "C" fn(c_uint, *mut *mut c_void) -> c_int,
    device_name: unsafe extern "C" fn(*mut c_void, *mut c_char, c_uint) -> c_int,
    utilization: Option<unsafe extern "C" fn(*mut c_void, *mut NvmlUtilization) -> c_int>,
    memory_info: Option<unsafe extern "C" fn(*mut c_void, *mut NvmlMemory) -> c_int>,
    clock_info: Option<unsafe extern "C" fn(*mut c_void, c_uint, *mut c_uint) -> c_int>,
    power_usage: Option<unsafe extern "C" fn(*mut c_void, *mut c_uint) -> c_int>,
    temperature: Option<unsafe extern "C" fn(*mut c_void, c_uint, *mut c_uint) -> c_int>,
}

impl Nvml {
    fn load() -> Option<Self> {
        let handle = unsafe {
            let first = libc::dlopen(c"libnvidia-ml.so.1".as_ptr(), libc::RTLD_LAZY);
            if !first.is_null() {
                first
            } else {
                libc::dlopen(c"libnvidia-ml.so".as_ptr(), libc::RTLD_LAZY)
            }
        };
        if handle.is_null() {
            return None;
        }
        unsafe {
            let init: unsafe extern "C" fn() -> c_int = symbol(handle, c"nvmlInit_v2")?;
            let shutdown: unsafe extern "C" fn() -> c_int = symbol(handle, c"nvmlShutdown")?;
            let device_count = symbol(handle, c"nvmlDeviceGetCount_v2")?;
            let device_by_index = symbol(handle, c"nvmlDeviceGetHandleByIndex_v2")?;
            let device_name = symbol(handle, c"nvmlDeviceGetName")?;
            if init() != NVML_SUCCESS {
                libc::dlclose(handle);
                return None;
            }
            Some(Self {
                handle,
                shutdown,
                device_count,
                device_by_index,
                device_name,
                utilization: symbol(handle, c"nvmlDeviceGetUtilizationRates"),
                memory_info: symbol(handle, c"nvmlDeviceGetMemoryInfo"),
                clock_info: symbol(handle, c"nvmlDeviceGetClockInfo"),
                power_usage: symbol(handle, c"nvmlDeviceGetPowerUsage"),
                temperature: symbol(handle, c"nvmlDeviceGetTemperature"),
            })
        }
    }

    fn sample_all(&self) -> Vec<Gpu> {
        let mut count = 0u32;
        if unsafe { (self.device_count)(&mut count) } != NVML_SUCCESS {
            return Vec::new();
        }
        let mut result = Vec::with_capacity(count as usize);
        for index in 0..count {
            let mut device: *mut c_void = std::ptr::null_mut();
            if unsafe { (self.device_by_index)(index, &mut device) } != NVML_SUCCESS
                || device.is_null()
            {
                continue;
            }
            let mut name_buf = [0u8; 128];
            let name = if unsafe {
                (self.device_name)(device, name_buf.as_mut_ptr().cast(), name_buf.len() as u32)
            } == NVML_SUCCESS
            {
                CStr::from_bytes_until_nul(&name_buf)
                    .map(|text| text.to_string_lossy().into_owned())
                    .unwrap_or_default()
            } else {
                String::new()
            };
            let utilization = self.utilization.and_then(|func| {
                let mut util = NvmlUtilization { gpu: 0, memory: 0 };
                (unsafe { func(device, &mut util) } == NVML_SUCCESS)
                    .then(|| (util.gpu as f64 / 100.0).clamp(0.0, 1.0))
            });
            let memory_bytes = self.memory_info.and_then(|func| {
                let mut mem = NvmlMemory {
                    total: 0,
                    free: 0,
                    used: 0,
                };
                (unsafe { func(device, &mut mem) } == NVML_SUCCESS).then_some(mem.used)
            });
            let frequency_hz = self.clock_info.and_then(|func| {
                let mut mhz = 0u32;
                (unsafe { func(device, NVML_CLOCK_GRAPHICS, &mut mhz) } == NVML_SUCCESS && mhz > 0)
                    .then_some(mhz as f64 * 1_000_000.0)
            });
            let power_watts = self.power_usage.and_then(|func| {
                let mut milliwatts = 0u32;
                (unsafe { func(device, &mut milliwatts) } == NVML_SUCCESS)
                    .then_some(milliwatts as f64 / 1000.0)
            });
            let temperature_c = self.temperature.and_then(|func| {
                let mut celsius = 0u32;
                (unsafe { func(device, NVML_TEMPERATURE_GPU, &mut celsius) } == NVML_SUCCESS)
                    .then_some(celsius as f64)
            });
            result.push(Gpu {
                name,
                utilization,
                memory_bytes,
                frequency_hz,
                power_watts,
                active: utilization,
                temperature_c,
            });
        }
        result
    }
}

impl Drop for Nvml {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.shutdown)();
            libc::dlclose(self.handle);
        }
    }
}

unsafe fn symbol<T: Copy>(handle: *mut c_void, name: &CStr) -> Option<T> {
    let pointer = unsafe { libc::dlsym(handle, name.as_ptr()) };
    if pointer.is_null() {
        None
    } else {
        Some(unsafe { std::mem::transmute_copy(&pointer) })
    }
}

// MARK: - Jetson Tegra sysfs

fn sample_tegra() -> Option<Gpu> {
    let load_paths = [
        "/sys/devices/platform/bus@0/17000000.gpu/load",
        "/sys/devices/gpu.0/load",
    ];
    let mut utilization = load_paths
        .iter()
        .find_map(|path| read_f64(path).map(|raw| (raw / 1000.0).clamp(0.0, 1.0)));

    let mut frequency_hz = None;
    if let Ok(entries) = fs::read_dir("/sys/class/devfreq") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.contains("gpu") {
                continue;
            }
            let path = entry.path();
            if frequency_hz.is_none() {
                frequency_hz =
                    read_f64(&path.join("cur_freq").to_string_lossy()).filter(|hz| *hz > 0.0);
            }
            if utilization.is_none() {
                utilization = read_f64(&path.join("device/load").to_string_lossy())
                    .map(|raw| (raw / 1000.0).clamp(0.0, 1.0));
            }
        }
    }

    if utilization.is_none() && frequency_hz.is_none() {
        return None;
    }

    let temperature_c = thermal_zone_temp("gpu-thermal");
    Some(Gpu {
        name: "Tegra GPU".into(),
        utilization,
        memory_bytes: None,
        frequency_hz,
        power_watts: None,
        active: utilization,
        temperature_c,
    })
}

fn thermal_zone_temp(target: &str) -> Option<f64> {
    let entries = fs::read_dir("/sys/class/thermal").ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        let zone_type = fs::read_to_string(path.join("type")).ok()?;
        if zone_type.trim() == target {
            if let Some(milli_c) = read_f64(&path.join("temp").to_string_lossy()) {
                let c = milli_c / 1000.0;
                if (1.0..=140.0).contains(&c) {
                    return Some(c);
                }
            }
        }
    }
    None
}

// MARK: - Generic DRM sysfs (AMD / Intel)

fn sample_drm() -> Vec<Gpu> {
    let Ok(entries) = fs::read_dir("/sys/class/drm") else {
        return Vec::new();
    };
    let mut gpus = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("card") || name.contains('-') {
            continue;
        }
        let device = entry.path().join("device");
        let utilization = read_f64(&device.join("gpu_busy_percent").to_string_lossy())
            .map(|percent| (percent / 100.0).clamp(0.0, 1.0));
        let memory_bytes = read_u64(&device.join("mem_info_vram_used").to_string_lossy());
        let (hwmon_name, frequency_hz, power_watts, temperature_c) = drm_hwmon(&device);
        let gpu = Gpu {
            name: drm_name(&device, hwmon_name.as_deref()),
            utilization,
            memory_bytes,
            frequency_hz,
            power_watts,
            active: utilization,
            temperature_c,
        };
        if has_telemetry(&gpu) {
            gpus.push(gpu);
        }
    }
    gpus
}

fn drm_hwmon(device: &Path) -> (Option<String>, Option<f64>, Option<f64>, Option<f64>) {
    let Ok(entries) = fs::read_dir(device.join("hwmon")) else {
        return (None, None, None, None);
    };
    if let Some(entry) = entries.flatten().next() {
        let path = entry.path();
        let name = fs::read_to_string(path.join("name"))
            .ok()
            .map(|text| text.trim().to_string());
        let freq = read_f64(&path.join("freq1_input").to_string_lossy()).filter(|hz| *hz > 0.0);
        let power = read_f64(&path.join("power1_average").to_string_lossy())
            .or_else(|| read_f64(&path.join("power1_input").to_string_lossy()))
            .map(|microwatts| microwatts / 1_000_000.0);
        let temp = read_f64(&path.join("temp1_input").to_string_lossy())
            .map(|milli_c| milli_c / 1000.0)
            .filter(|c| (1.0..=140.0).contains(c));
        return (name, freq, power, temp);
    }
    (None, None, None, None)
}

fn drm_name(device: &Path, hwmon_name: Option<&str>) -> String {
    if let Ok(product) = fs::read_to_string(device.join("product_name")) {
        let text = product.trim();
        if !text.is_empty() {
            return text.to_string();
        }
    }
    match hwmon_name {
        Some("amdgpu") => "AMD Radeon".into(),
        Some("i915") | Some("xe") => "Intel GPU".into(),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

fn read_f64(path: &str) -> Option<f64> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

fn read_u64(path: &str) -> Option<u64> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

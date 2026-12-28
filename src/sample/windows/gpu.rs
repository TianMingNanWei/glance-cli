use super::host::{get_proc, wide};
use crate::model::Gpu;
use std::ffi::{c_char, c_int, c_uint, c_void, CStr};
use windows_sys::Win32::Foundation::FreeLibrary;
use windows_sys::Win32::System::LibraryLoader::LoadLibraryA;
use windows_sys::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
    PdhOpenQueryW, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_MORE_DATA,
};

pub struct GpuSampler {
    nvml: Option<Nvml>,
    pdh: Option<GpuPdh>,
    dxgi_name: String,
}

impl GpuSampler {
    pub fn new() -> Self {
        let nvml = Nvml::load();
        let pdh = if nvml.is_none() { GpuPdh::new() } else { None };
        let dxgi_name = dxgi_primary().map(|(name, _)| name).unwrap_or_default();
        Self {
            nvml,
            pdh,
            dxgi_name,
        }
    }

    pub fn sample(&mut self) -> Gpu {
        if let Some(nvml) = &self.nvml {
            if let Some(gpu) = nvml.sample_best() {
                return gpu;
            }
        }

        let (name, memory_bytes) = match dxgi_primary() {
            Some((name, mem)) => (name, mem),
            None => (self.dxgi_name.clone(), None),
        };
        let utilization = self.pdh.as_mut().and_then(|pdh| pdh.sample());
        Gpu {
            name,
            utilization,
            memory_bytes,
            frequency_hz: None,
            power_watts: None,
            active: utilization,
            temperature_c: None,
        }
    }
}

// MARK: - Dynamic NVML (nvml.dll)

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
    module: *mut c_void,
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
        let candidates = [
            c"nvml.dll",
            c"C:\\Windows\\System32\\nvml.dll",
            c"C:\\Program Files\\NVIDIA Corporation\\NVSMI\\nvml.dll",
        ];
        let mut module: *mut c_void = std::ptr::null_mut();
        for path in candidates {
            module = unsafe { LoadLibraryA(path.as_ptr().cast()) };
            if !module.is_null() {
                break;
            }
        }
        if module.is_null() {
            return None;
        }
        let init: unsafe extern "C" fn() -> c_int = get_proc(module, c"nvmlInit_v2")?;
        let shutdown: unsafe extern "C" fn() -> c_int = get_proc(module, c"nvmlShutdown")?;
        let device_count = get_proc(module, c"nvmlDeviceGetCount_v2")?;
        let device_by_index = get_proc(module, c"nvmlDeviceGetHandleByIndex_v2")?;
        let device_name = get_proc(module, c"nvmlDeviceGetName")?;
        if unsafe { init() } != NVML_SUCCESS {
            unsafe { FreeLibrary(module) };
            return None;
        }
        Some(Self {
            module,
            shutdown,
            device_count,
            device_by_index,
            device_name,
            utilization: get_proc(module, c"nvmlDeviceGetUtilizationRates"),
            memory_info: get_proc(module, c"nvmlDeviceGetMemoryInfo"),
            clock_info: get_proc(module, c"nvmlDeviceGetClockInfo"),
            power_usage: get_proc(module, c"nvmlDeviceGetPowerUsage"),
            temperature: get_proc(module, c"nvmlDeviceGetTemperature"),
        })
    }

    fn sample_best(&self) -> Option<Gpu> {
        let mut count = 0u32;
        if unsafe { (self.device_count)(&mut count) } != NVML_SUCCESS || count == 0 {
            return None;
        }
        let mut best: Option<Gpu> = None;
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
            let gpu = Gpu {
                name,
                utilization,
                memory_bytes,
                frequency_hz,
                power_watts,
                active: utilization,
                temperature_c,
            };
            let replace = best
                .as_ref()
                .map(|cur| gpu.utilization.unwrap_or(0.0) > cur.utilization.unwrap_or(0.0))
                .unwrap_or(true);
            if replace {
                best = Some(gpu);
            }
        }
        best
    }
}

impl Drop for Nvml {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.shutdown)();
            FreeLibrary(self.module);
        }
    }
}

// MARK: - Minimal DXGI COM loader for adapter name & VRAM usage (AMD / Intel / fallback)

#[repr(C)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

const IID_IDXGIFACTORY1: Guid = Guid {
    data1: 0x770a_ae78,
    data2: 0xf26f,
    data3: 0x4dba,
    data4: [0xa8, 0x29, 0x25, 0x3c, 0x83, 0xd1, 0xb3, 0x87],
};

const IID_IDXGIADAPTER3: Guid = Guid {
    data1: 0x6459_67a4,
    data2: 0x1392,
    data3: 0x4310,
    data4: [0xa7, 0x98, 0x80, 0x53, 0xce, 0x3e, 0x93, 0xfd],
};

#[repr(C)]
struct Luid {
    low_part: u32,
    high_part: i32,
}

#[repr(C)]
struct DxgiAdapterDesc1 {
    description: [u16; 128],
    vendor_id: u32,
    device_id: u32,
    sub_sys_id: u32,
    revision: u32,
    dedicated_video_memory: usize,
    dedicated_system_memory: usize,
    shared_system_memory: usize,
    adapter_luid: Luid,
    flags: u32,
}

#[repr(C)]
struct DxgiQueryVideoMemoryInfo {
    budget: u64,
    current_usage: u64,
    available_for_reservation: u64,
    current_reservation: u64,
}

const DXGI_ADAPTER_FLAG_SOFTWARE: u32 = 2;

fn dxgi_primary() -> Option<(String, Option<u64>)> {
    let module = unsafe { LoadLibraryA(c"dxgi.dll".as_ptr().cast()) };
    if module.is_null() {
        return None;
    }
    let create: Option<unsafe extern "system" fn(*const Guid, *mut *mut c_void) -> i32> =
        get_proc(module, c"CreateDXGIFactory1");
    let Some(create_factory) = create else {
        unsafe { FreeLibrary(module) };
        return None;
    };

    let mut factory: *mut c_void = std::ptr::null_mut();
    if unsafe { create_factory(&IID_IDXGIFACTORY1, &mut factory) } < 0 || factory.is_null() {
        unsafe { FreeLibrary(module) };
        return None;
    }

    let mut best: Option<(usize, String, Option<u64>)> = None;
    // IDXGIFactory1::EnumAdapters1 is vtable slot 12.
    let factory_vtbl = unsafe { *(factory as *const *const *const c_void) };
    let enum_adapters1: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32 =
        unsafe { std::mem::transmute(*factory_vtbl.add(12)) };

    for index in 0..8u32 {
        let mut adapter: *mut c_void = std::ptr::null_mut();
        if unsafe { enum_adapters1(factory, index, &mut adapter) } < 0 || adapter.is_null() {
            break;
        }
        let vtbl = unsafe { *(adapter as *const *const *const c_void) };
        // IDXGIAdapter1::GetDesc1 is vtable slot 10.
        let get_desc1: unsafe extern "system" fn(*mut c_void, *mut DxgiAdapterDesc1) -> i32 =
            unsafe { std::mem::transmute(*vtbl.add(10)) };
        let mut desc = unsafe { std::mem::zeroed::<DxgiAdapterDesc1>() };
        if unsafe { get_desc1(adapter, &mut desc) } >= 0
            && (desc.flags & DXGI_ADAPTER_FLAG_SOFTWARE) == 0
        {
            let len = desc
                .description
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(desc.description.len());
            let name = String::from_utf16_lossy(&desc.description[..len])
                .trim()
                .to_string();
            let usage = dxgi_video_memory_usage(adapter);
            if best
                .as_ref()
                .is_none_or(|(best_mem, _, _)| desc.dedicated_video_memory > *best_mem)
            {
                best = Some((desc.dedicated_video_memory, name, usage));
            }
        }
        com_release(adapter);
    }

    com_release(factory);
    unsafe { FreeLibrary(module) };
    best.map(|(_, name, usage)| (name, usage))
}

fn dxgi_video_memory_usage(adapter: *mut c_void) -> Option<u64> {
    let vtbl = unsafe { *(adapter as *const *const *const c_void) };
    // IUnknown::QueryInterface is slot 0.
    let qi: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32 =
        unsafe { std::mem::transmute(*vtbl) };
    let mut adapter3: *mut c_void = std::ptr::null_mut();
    if unsafe { qi(adapter, &IID_IDXGIADAPTER3, &mut adapter3) } < 0 || adapter3.is_null() {
        return None;
    }
    let vtbl3 = unsafe { *(adapter3 as *const *const *const c_void) };
    // IDXGIAdapter3::QueryVideoMemoryInfo is slot 14.
    let query_mem: unsafe extern "system" fn(
        *mut c_void,
        u32,
        u32,
        *mut DxgiQueryVideoMemoryInfo,
    ) -> i32 = unsafe { std::mem::transmute(*vtbl3.add(14)) };
    let mut info = DxgiQueryVideoMemoryInfo {
        budget: 0,
        current_usage: 0,
        available_for_reservation: 0,
        current_reservation: 0,
    };
    let hr = unsafe { query_mem(adapter3, 0, 0, &mut info) };
    com_release(adapter3);
    (hr >= 0).then_some(info.current_usage)
}

fn com_release(obj: *mut c_void) {
    if obj.is_null() {
        return;
    }
    let vtbl = unsafe { *(obj as *const *const *const c_void) };
    // IUnknown::Release is slot 2.
    let release: unsafe extern "system" fn(*mut c_void) -> u32 =
        unsafe { std::mem::transmute(*vtbl.add(2)) };
    unsafe { release(obj) };
}

// MARK: - PDH GPU Engine fallback (English counter, works on non-English Windows)

struct GpuPdh {
    query: isize,
    counter: isize,
    primed: bool,
}

impl GpuPdh {
    fn new() -> Option<Self> {
        let mut query: isize = 0;
        if unsafe { PdhOpenQueryW(std::ptr::null(), 0, &mut query) } != 0 {
            return None;
        }
        let path = wide(r"\GPU Engine(*)\Utilization Percentage");
        let mut counter: isize = 0;
        if unsafe { PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter) } != 0 {
            unsafe { PdhCloseQuery(query) };
            return None;
        }
        let _ = unsafe { PdhCollectQueryData(query) };
        Some(Self {
            query,
            counter,
            primed: false,
        })
    }

    fn sample(&mut self) -> Option<f64> {
        if unsafe { PdhCollectQueryData(self.query) } != 0 {
            return None;
        }
        if !self.primed {
            self.primed = true;
            return None;
        }
        let mut buffer_size = 0u32;
        let mut item_count = 0u32;
        let status = unsafe {
            PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_DOUBLE,
                &mut buffer_size,
                &mut item_count,
                std::ptr::null_mut(),
            )
        };
        if status as u32 != PDH_MORE_DATA || buffer_size == 0 || item_count == 0 {
            return None;
        }
        let mut buffer = vec![0u8; buffer_size as usize];
        let items_ptr = buffer.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
        if unsafe {
            PdhGetFormattedCounterArrayW(
                self.counter,
                PDH_FMT_DOUBLE,
                &mut buffer_size,
                &mut item_count,
                items_ptr,
            )
        } != 0
        {
            return None;
        }
        let items = unsafe { std::slice::from_raw_parts(items_ptr, item_count as usize) };
        let mut total = 0.0f64;
        for item in items {
            if item.FmtValue.CStatus == 0 {
                let value = unsafe { item.FmtValue.Anonymous.doubleValue };
                if value.is_finite() && value > 0.0 {
                    total += value;
                }
            }
        }
        Some((total / 100.0).clamp(0.0, 1.0))
    }
}

impl Drop for GpuPdh {
    fn drop(&mut self) {
        unsafe { PdhCloseQuery(self.query) };
    }
}

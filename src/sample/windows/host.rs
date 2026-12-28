use crate::model::HostInfo;
use std::ffi::c_void;
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ,
};
use windows_sys::Win32::System::SystemInformation::{
    ComputerNameDnsHostname, GetComputerNameExW, GetTickCount64, GlobalMemoryStatusEx,
    MEMORYSTATUSEX,
};
use windows_sys::Win32::System::Threading::{GetActiveProcessorCount, ALL_PROCESSOR_GROUPS};

#[repr(C)]
struct OsVersionInfoW {
    dw_os_version_info_size: u32,
    dw_major_version: u32,
    dw_minor_version: u32,
    dw_build_number: u32,
    dw_platform_id: u32,
    sz_csd_version: [u16; 128],
}

pub fn current() -> HostInfo {
    let (os_name, os_version, os_build) = os_info();
    HostInfo {
        host_name: hostname(),
        chip: registry_string(
            r"HARDWARE\DESCRIPTION\System\CentralProcessor\0",
            "ProcessorNameString",
        )
        .unwrap_or_else(|| std::env::consts::ARCH.to_string()),
        model: hardware_model(),
        os_name,
        os_version,
        os_build,
        logical_cores: logical_cores(),
        memory_bytes: total_memory_bytes(),
        uptime_seconds: uptime_seconds(),
    }
}

pub fn uptime_seconds() -> u64 {
    unsafe { GetTickCount64() / 1000 }
}

fn hostname() -> String {
    let mut size = 0u32;
    unsafe { GetComputerNameExW(ComputerNameDnsHostname, std::ptr::null_mut(), &mut size) };
    if size == 0 {
        return std::env::var("COMPUTERNAME").unwrap_or_default();
    }
    let mut buffer = vec![0u16; size as usize];
    if unsafe { GetComputerNameExW(ComputerNameDnsHostname, buffer.as_mut_ptr(), &mut size) } != 0 {
        return String::from_utf16_lossy(&buffer[..size as usize]);
    }
    std::env::var("COMPUTERNAME").unwrap_or_default()
}

fn hardware_model() -> String {
    let Some(name) = registry_string(r"HARDWARE\DESCRIPTION\System\BIOS", "SystemProductName")
    else {
        return String::new();
    };
    let lower = name.to_ascii_lowercase();
    if lower.contains("o.e.m.")
        || lower.contains("to be filled")
        || lower == "system product name"
        || lower == "default string"
    {
        String::new()
    } else {
        name
    }
}

fn os_info() -> (String, String, String) {
    let ntdll = unsafe { GetModuleHandleA(c"ntdll.dll".as_ptr().cast()) };
    if !ntdll.is_null() {
        let proc = unsafe { GetProcAddress(ntdll, c"RtlGetVersion".as_ptr().cast()) };
        if let Some(func) = proc {
            let rtl_get_version: unsafe extern "system" fn(*mut OsVersionInfoW) -> i32 =
                unsafe { std::mem::transmute(func) };
            let mut info = OsVersionInfoW {
                dw_os_version_info_size: std::mem::size_of::<OsVersionInfoW>() as u32,
                dw_major_version: 0,
                dw_minor_version: 0,
                dw_build_number: 0,
                dw_platform_id: 0,
                sz_csd_version: [0; 128],
            };
            if unsafe { rtl_get_version(&mut info) } == 0 {
                return format_windows_version(
                    info.dw_major_version,
                    info.dw_minor_version,
                    info.dw_build_number,
                );
            }
        }
    }
    ("Windows".into(), String::new(), String::new())
}

fn format_windows_version(major: u32, minor: u32, build: u32) -> (String, String, String) {
    let name = if major == 10 && build >= 22_000 {
        "Windows 11".into()
    } else if major == 10 {
        "Windows 10".into()
    } else {
        format!("Windows {major}.{minor}")
    };
    let display_version = registry_string(
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
        "DisplayVersion",
    )
    .unwrap_or_default();
    (name, display_version, build.to_string())
}

fn logical_cores() -> u32 {
    let count = unsafe { GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) };
    if count > 0 {
        count
    } else {
        std::thread::available_parallelism()
            .map(|n| n.get() as u32)
            .unwrap_or(1)
    }
}

fn total_memory_bytes() -> u64 {
    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        dwMemoryLoad: 0,
        ullTotalPhys: 0,
        ullAvailPhys: 0,
        ullTotalPageFile: 0,
        ullAvailPageFile: 0,
        ullTotalVirtual: 0,
        ullAvailVirtual: 0,
        ullAvailExtendedVirtual: 0,
    };
    if unsafe { GlobalMemoryStatusEx(&mut status) } != 0 {
        status.ullTotalPhys
    } else {
        0
    }
}

pub fn registry_string(subkey: &str, value_name: &str) -> Option<String> {
    let subkey_w = wide(subkey);
    let value_w = wide(value_name);
    let mut key: HKEY = std::ptr::null_mut();
    let status =
        unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, subkey_w.as_ptr(), 0, KEY_READ, &mut key) };
    if status != ERROR_SUCCESS {
        return None;
    }
    let mut kind = 0u32;
    let mut byte_len = 0u32;
    let query = unsafe {
        RegQueryValueExW(
            key,
            value_w.as_ptr(),
            std::ptr::null_mut(),
            &mut kind,
            std::ptr::null_mut(),
            &mut byte_len,
        )
    };
    if query != ERROR_SUCCESS || kind != REG_SZ || byte_len < 2 {
        unsafe { RegCloseKey(key) };
        return None;
    }
    let mut buf = vec![0u16; (byte_len as usize).div_ceil(2)];
    let query = unsafe {
        RegQueryValueExW(
            key,
            value_w.as_ptr(),
            std::ptr::null_mut(),
            &mut kind,
            buf.as_mut_ptr() as *mut u8,
            &mut byte_len,
        )
    };
    unsafe { RegCloseKey(key) };
    if query != ERROR_SUCCESS {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let text = String::from_utf16_lossy(&buf[..len]).trim().to_string();
    (!text.is_empty()).then_some(text)
}

pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn get_proc<T: Copy>(module: *mut c_void, name: &std::ffi::CStr) -> Option<T> {
    let proc = unsafe { GetProcAddress(module, name.as_ptr().cast()) }?;
    Some(unsafe { std::mem::transmute_copy(&proc) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_windows_10_and_11_builds() {
        let (name11, _, build11) = format_windows_version(10, 0, 26100);
        assert_eq!(name11, "Windows 11");
        assert_eq!(build11, "26100");
        let (name10, _, _) = format_windows_version(10, 0, 19045);
        assert_eq!(name10, "Windows 10");
    }
}

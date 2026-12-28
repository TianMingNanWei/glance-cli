use super::host::wide;
use crate::model::{Battery, Disk};
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW,
    SetupDiGetDeviceInterfaceDetailW, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT,
    SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W,
};
use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, GetDiskFreeSpaceExW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterValue,
    PdhOpenQueryW, PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE,
};
use windows_sys::Win32::System::Power::{
    BatteryInformation, GetSystemPowerStatus, BATTERY_INFORMATION, BATTERY_QUERY_INFORMATION,
    BATTERY_STATUS, BATTERY_WAIT_STATUS, GUID_DEVICE_BATTERY, IOCTL_BATTERY_QUERY_INFORMATION,
    IOCTL_BATTERY_QUERY_STATUS, IOCTL_BATTERY_QUERY_TAG, SYSTEM_POWER_STATUS,
};
use windows_sys::Win32::System::IO::DeviceIoControl;

pub struct DiskSampler {
    query: Option<(isize, isize, isize)>,
    primed: bool,
}

impl DiskSampler {
    pub fn new() -> Self {
        Self {
            query: open_disk_query(),
            primed: false,
        }
    }

    pub fn sample(&mut self) -> Disk {
        let (free, total) = capacity();
        let (read, write) = self.throughput();
        Disk {
            total_bytes: total,
            free_bytes: free,
            read_bytes_per_second: read,
            write_bytes_per_second: write,
        }
    }

    fn throughput(&mut self) -> (Option<f64>, Option<f64>) {
        let Some((query, read_counter, write_counter)) = self.query else {
            return (None, None);
        };
        if unsafe { PdhCollectQueryData(query) } != 0 {
            return (None, None);
        }
        if !self.primed {
            self.primed = true;
            return (None, None);
        }
        (read_double(read_counter), read_double(write_counter))
    }
}

impl Drop for DiskSampler {
    fn drop(&mut self) {
        if let Some((query, _, _)) = self.query {
            unsafe { PdhCloseQuery(query) };
        }
    }
}

fn open_disk_query() -> Option<(isize, isize, isize)> {
    let mut query: isize = 0;
    if unsafe { PdhOpenQueryW(std::ptr::null(), 0, &mut query) } != 0 {
        return None;
    }
    let read_path = wide(r"\PhysicalDisk(_Total)\Disk Read Bytes/sec");
    let write_path = wide(r"\PhysicalDisk(_Total)\Disk Write Bytes/sec");
    let mut read_counter: isize = 0;
    let mut write_counter: isize = 0;
    let ok = unsafe {
        PdhAddEnglishCounterW(query, read_path.as_ptr(), 0, &mut read_counter) == 0
            && PdhAddEnglishCounterW(query, write_path.as_ptr(), 0, &mut write_counter) == 0
    };
    if !ok {
        unsafe { PdhCloseQuery(query) };
        return None;
    }
    let _ = unsafe { PdhCollectQueryData(query) };
    Some((query, read_counter, write_counter))
}

fn read_double(counter: isize) -> Option<f64> {
    let mut value = unsafe { std::mem::zeroed::<PDH_FMT_COUNTERVALUE>() };
    if unsafe {
        PdhGetFormattedCounterValue(counter, PDH_FMT_DOUBLE, std::ptr::null_mut(), &mut value)
    } == 0
        && value.CStatus == 0
    {
        let number = unsafe { value.Anonymous.doubleValue };
        if number.is_finite() && number >= 0.0 {
            return Some(number);
        }
    }
    None
}

fn capacity() -> (u64, u64) {
    let drive = std::env::var("SystemDrive")
        .map(|d| format!("{d}\\"))
        .unwrap_or_else(|_| "C:\\".into());
    let path = wide(&drive);
    let mut free_available = 0u64;
    let mut total = 0u64;
    let mut total_free = 0u64;
    if unsafe {
        GetDiskFreeSpaceExW(
            path.as_ptr(),
            &mut free_available,
            &mut total,
            &mut total_free,
        )
    } != 0
    {
        (free_available, total)
    } else {
        (0, 0)
    }
}

pub fn battery() -> Option<Battery> {
    let mut status = SYSTEM_POWER_STATUS {
        ACLineStatus: 0,
        BatteryFlag: 0,
        BatteryLifePercent: 0,
        SystemStatusFlag: 0,
        BatteryLifeTime: 0,
        BatteryFullLifeTime: 0,
    };
    if unsafe { GetSystemPowerStatus(&mut status) } == 0 {
        return None;
    }
    // 128 = no system battery, 255 = unknown status.
    if (status.BatteryFlag & 128) != 0 || status.BatteryFlag == 255 {
        return None;
    }
    let fraction = if status.BatteryLifePercent <= 100 {
        (status.BatteryLifePercent as f64 / 100.0).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let external_power = status.ACLineStatus == 1;
    let charging = (status.BatteryFlag & 8) != 0;
    let minutes_remaining = (status.BatteryLifeTime != u32::MAX && status.BatteryLifeTime > 0)
        .then_some(status.BatteryLifeTime / 60);
    let details = battery_ioctl_details();

    Some(Battery {
        fraction,
        health: details.health,
        cycles: details.cycles,
        charging,
        external_power,
        minutes_remaining,
        battery_watts: details.battery_watts,
        charger: None,
    })
}

#[derive(Default)]
struct BatteryDetails {
    health: Option<f64>,
    cycles: Option<u32>,
    battery_watts: Option<f64>,
}

fn battery_ioctl_details() -> BatteryDetails {
    let hdev = unsafe {
        SetupDiGetClassDevsW(
            &GUID_DEVICE_BATTERY,
            std::ptr::null(),
            std::ptr::null_mut(),
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
    };
    if hdev == -1 || hdev == 0 {
        return BatteryDetails::default();
    }
    let mut details = BatteryDetails::default();
    let mut iface = unsafe { std::mem::zeroed::<SP_DEVICE_INTERFACE_DATA>() };
    iface.cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
    if unsafe {
        SetupDiEnumDeviceInterfaces(hdev, std::ptr::null(), &GUID_DEVICE_BATTERY, 0, &mut iface)
    } != 0
    {
        let mut required = 0u32;
        unsafe {
            SetupDiGetDeviceInterfaceDetailW(
                hdev,
                &iface,
                std::ptr::null_mut(),
                0,
                &mut required,
                std::ptr::null_mut(),
            );
        }
        if required as usize >= std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() {
            let mut buf = vec![0u8; required as usize];
            let detail = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            unsafe {
                (*detail).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            }
            if unsafe {
                SetupDiGetDeviceInterfaceDetailW(
                    hdev,
                    &iface,
                    detail,
                    required,
                    &mut required,
                    std::ptr::null_mut(),
                )
            } != 0
            {
                let path_ptr = unsafe { (*detail).DevicePath.as_ptr() };
                let handle = unsafe {
                    CreateFileW(
                        path_ptr,
                        FILE_GENERIC_READ | FILE_GENERIC_WRITE,
                        FILE_SHARE_READ | FILE_SHARE_WRITE,
                        std::ptr::null(),
                        OPEN_EXISTING,
                        FILE_ATTRIBUTE_NORMAL,
                        std::ptr::null_mut(),
                    )
                };
                if handle != INVALID_HANDLE_VALUE && !handle.is_null() {
                    let wait = 0u32;
                    let mut tag = 0u32;
                    let mut bytes = 0u32;
                    if unsafe {
                        DeviceIoControl(
                            handle,
                            IOCTL_BATTERY_QUERY_TAG,
                            (&wait as *const u32).cast(),
                            std::mem::size_of::<u32>() as u32,
                            (&mut tag as *mut u32).cast(),
                            std::mem::size_of::<u32>() as u32,
                            &mut bytes,
                            std::ptr::null_mut(),
                        )
                    } != 0
                        && tag != 0
                    {
                        let mut bqi = unsafe { std::mem::zeroed::<BATTERY_QUERY_INFORMATION>() };
                        bqi.BatteryTag = tag;
                        bqi.InformationLevel = BatteryInformation;
                        let mut info = unsafe { std::mem::zeroed::<BATTERY_INFORMATION>() };
                        if unsafe {
                            DeviceIoControl(
                                handle,
                                IOCTL_BATTERY_QUERY_INFORMATION,
                                (&bqi as *const BATTERY_QUERY_INFORMATION).cast(),
                                std::mem::size_of::<BATTERY_QUERY_INFORMATION>() as u32,
                                (&mut info as *mut BATTERY_INFORMATION).cast(),
                                std::mem::size_of::<BATTERY_INFORMATION>() as u32,
                                &mut bytes,
                                std::ptr::null_mut(),
                            )
                        } != 0
                        {
                            if info.DesignedCapacity > 0 && info.FullChargedCapacity > 0 {
                                details.health = Some(
                                    (info.FullChargedCapacity as f64
                                        / info.DesignedCapacity as f64)
                                        .clamp(0.0, 1.0),
                                );
                            }
                            if info.CycleCount > 0 {
                                details.cycles = Some(info.CycleCount);
                            }
                        }

                        let mut bws = unsafe { std::mem::zeroed::<BATTERY_WAIT_STATUS>() };
                        bws.BatteryTag = tag;
                        let mut bstatus = unsafe { std::mem::zeroed::<BATTERY_STATUS>() };
                        if unsafe {
                            DeviceIoControl(
                                handle,
                                IOCTL_BATTERY_QUERY_STATUS,
                                (&bws as *const BATTERY_WAIT_STATUS).cast(),
                                std::mem::size_of::<BATTERY_WAIT_STATUS>() as u32,
                                (&mut bstatus as *mut BATTERY_STATUS).cast(),
                                std::mem::size_of::<BATTERY_STATUS>() as u32,
                                &mut bytes,
                                std::ptr::null_mut(),
                            )
                        } != 0
                            && bstatus.Rate != i32::MIN
                        {
                            details.battery_watts = Some(bstatus.Rate as f64 / 1000.0);
                        }
                    }
                    unsafe { CloseHandle(handle) };
                }
            }
        }
    }
    unsafe { SetupDiDestroyDeviceInfoList(hdev) };
    details
}

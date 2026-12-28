use crate::model::Process;
use std::collections::HashMap;
use std::time::Instant;
use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};

pub struct ProcessSampler {
    previous: HashMap<i32, (u64, Instant)>,
}

impl ProcessSampler {
    pub fn new() -> Self {
        Self {
            previous: HashMap::new(),
        }
    }

    pub fn sample(&mut self) -> Vec<Process> {
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snapshot == INVALID_HANDLE_VALUE || snapshot.is_null() {
            return Vec::new();
        }
        let mut entry = unsafe { std::mem::zeroed::<PROCESSENTRY32W>() };
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let now = Instant::now();
        let mut records = Vec::new();

        if unsafe { Process32FirstW(snapshot, &mut entry) } != 0 {
            loop {
                let pid = entry.th32ProcessID as i32;
                if pid > 0 {
                    let len = entry
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.szExeFile.len());
                    let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                    if !name.is_empty() {
                        if let Some(record) = self.record(pid, name, entry.cntThreads, now) {
                            records.push(record);
                        }
                    }
                }
                if unsafe { Process32NextW(snapshot, &mut entry) } == 0 {
                    break;
                }
            }
        }
        unsafe { CloseHandle(snapshot) };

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

    fn record(&mut self, pid: i32, name: String, threads: u32, now: Instant) -> Option<Process> {
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid as u32) };
        if handle.is_null() {
            return None;
        }
        let mut created = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let mut exited = created;
        let mut kernel = created;
        let mut user = created;
        let cpu = if unsafe {
            GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user)
        } != 0
        {
            let ticks = filetime_u64(kernel).saturating_add(filetime_u64(user));
            let fraction = if let Some((before, then)) = self.previous.get(&pid) {
                let elapsed = now.duration_since(*then).as_secs_f64();
                if elapsed > 0.0 {
                    ticks.saturating_sub(*before) as f64 / (elapsed * 10_000_000.0)
                } else {
                    0.0
                }
            } else {
                0.0
            };
            self.previous.insert(pid, (ticks, now));
            fraction.max(0.0)
        } else {
            0.0
        };

        let mut mem = unsafe { std::mem::zeroed::<PROCESS_MEMORY_COUNTERS>() };
        mem.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        let memory_bytes = if unsafe { K32GetProcessMemoryInfo(handle, &mut mem, mem.cb) } != 0 {
            mem.WorkingSetSize as u64
        } else {
            0
        };

        let mut path_buf = vec![0u16; 1024];
        let mut path_len = path_buf.len() as u32;
        let identifier = if unsafe {
            QueryFullProcessImageNameW(handle, 0, path_buf.as_mut_ptr(), &mut path_len)
        } != 0
        {
            String::from_utf16_lossy(&path_buf[..path_len as usize])
        } else {
            String::new()
        };

        unsafe { CloseHandle(handle) };
        Some(Process {
            pid,
            name,
            identifier,
            threads,
            cpu,
            memory_bytes,
        })
    }
}

fn filetime_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

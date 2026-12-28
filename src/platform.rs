use std::io::{self, Write};

/// Configure stdout behavior so piping into a reader that closes early (like `head`)
/// exits quietly instead of panicking.
pub fn init_stdio() {
    #[cfg(unix)]
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
}

/// Write a line to stdout, exiting quietly with status 0 if the pipe was closed.
pub fn print_line(text: &str) {
    let mut out = io::stdout().lock();
    if let Err(error) = writeln!(out, "{text}") {
        if error.kind() == io::ErrorKind::BrokenPipe {
            std::process::exit(0);
        }
        let _ = writeln!(io::stderr(), "glance: {error}");
        std::process::exit(1);
    }
}

pub fn local_clock() -> String {
    #[cfg(unix)]
    {
        let now = unsafe { libc::time(std::ptr::null_mut()) };
        let mut parts = unsafe { std::mem::zeroed::<libc::tm>() };
        if unsafe { libc::localtime_r(&now, &mut parts) }.is_null() {
            return String::new();
        }
        format!(
            "{:02}:{:02}:{:02}",
            parts.tm_hour, parts.tm_min, parts.tm_sec
        )
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::SYSTEMTIME;
        use windows_sys::Win32::System::SystemInformation::GetLocalTime;
        let mut time = SYSTEMTIME {
            wYear: 0,
            wMonth: 0,
            wDayOfWeek: 0,
            wDay: 0,
            wHour: 0,
            wMinute: 0,
            wSecond: 0,
            wMilliseconds: 0,
        };
        unsafe { GetLocalTime(&mut time) };
        format!("{:02}:{:02}:{:02}", time.wHour, time.wMinute, time.wSecond)
    }
}

pub fn terminate_process(pid: i32, force: bool) -> Result<&'static str, String> {
    #[cfg(unix)]
    {
        let (signal, label) = if force {
            (libc::SIGKILL, "SIGKILL")
        } else {
            (libc::SIGTERM, "SIGTERM")
        };
        if unsafe { libc::kill(pid, signal) } == 0 {
            Ok(label)
        } else {
            Err(io::Error::last_os_error().to_string())
        }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            OpenProcess, TerminateProcess, PROCESS_TERMINATE,
        };
        let _ = force;
        let handle = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid as u32) };
        if handle.is_null() {
            return Err(io::Error::last_os_error().to_string());
        }
        let ok = unsafe { TerminateProcess(handle, 1) } != 0;
        let err = if ok {
            None
        } else {
            Some(io::Error::last_os_error().to_string())
        };
        unsafe { CloseHandle(handle) };
        if ok {
            Ok("TerminateProcess")
        } else {
            Err(err.unwrap_or_else(|| "access denied".into()))
        }
    }
}

pub fn memory_labels() -> [&'static str; 5] {
    #[cfg(target_os = "macos")]
    {
        ["wired", "active", "compressed", "inactive", "free"]
    }
    #[cfg(target_os = "linux")]
    {
        ["kernel", "active", "buffers", "cached", "free"]
    }
    #[cfg(target_os = "windows")]
    {
        ["kernel", "in use", "paged", "cached", "free"]
    }
}

pub fn stop_help_labels() -> (&'static str, &'static str) {
    #[cfg(unix)]
    {
        (
            "stop the selected process (SIGTERM)",
            "force quit the selected process (SIGKILL)",
        )
    }
    #[cfg(windows)]
    {
        (
            "stop the selected process (TerminateProcess)",
            "force quit the selected process (TerminateProcess)",
        )
    }
}

pub fn stop_confirm_detail(force: bool) -> (&'static str, &'static str) {
    #[cfg(unix)]
    {
        if force {
            ("Force quit", "SIGKILL — unsaved work is lost")
        } else {
            ("Stop", "SIGTERM — the process can clean up first")
        }
    }
    #[cfg(windows)]
    {
        if force {
            ("Force quit", "TerminateProcess — unsaved work is lost")
        } else {
            ("Stop", "TerminateProcess — the process exits immediately")
        }
    }
}

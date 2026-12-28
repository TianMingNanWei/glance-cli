pub const NAME: &str = "Glance CLI";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DESCRIPTION: &str = env!("CARGO_PKG_DESCRIPTION");
pub const AUTHOR: &str = "SunJiaxuan";
pub const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");
pub const LICENSE: &str = env!("CARGO_PKG_LICENSE");

pub const BANNER: [&str; 6] = [
    " ██████╗ ██╗      █████╗ ███╗   ██╗ ██████╗███████╗",
    "██╔════╝ ██║     ██╔══██╗████╗  ██║██╔════╝██╔════╝",
    "██║  ███╗██║     ███████║██╔██╗ ██║██║     █████╗  ",
    "██║   ██║██║     ██╔══██║██║╚██╗██║██║     ██╔══╝  ",
    "╚██████╔╝███████╗██║  ██║██║ ╚████║╚██████╗███████╗",
    " ╚═════╝ ╚══════╝╚═╝  ╚═╝╚═╝  ╚═══╝ ╚═════╝╚══════╝",
];

/// Label and value pairs shown by `glance about` and the About pop-up.
pub fn details() -> Vec<(&'static str, String)> {
    #[cfg(target_os = "macos")]
    let (data, platform) = (
        "host statistics, IOReport, IOKit, HID sensors — no root",
        format!("macOS 14+ · {}", std::env::consts::ARCH),
    );
    #[cfg(target_os = "linux")]
    let (data, platform) = (
        "procfs, sysfs, hwmon, power_supply, NVML — no root",
        format!("Linux · {}", std::env::consts::ARCH),
    );
    #[cfg(target_os = "windows")]
    let (data, platform) = (
        "Win32, NtQuery, PDH, DXGI, IP Helper, NVML — no admin",
        format!("Windows · {}", std::env::consts::ARCH),
    );

    vec![
        ("Version", VERSION.to_string()),
        ("Author", AUTHOR.to_string()),
        ("Source", REPOSITORY.to_string()),
        ("License", LICENSE.to_string()),
        ("Built with", "Rust · ratatui · crossterm".to_string()),
        ("Data", data.to_string()),
        ("Platform", platform),
    ]
}

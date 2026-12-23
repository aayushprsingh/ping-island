// Data used: since the PC started (Windows' own adapter counters), and today /
// this month, which the widget adds up itself and saves in pingwidget-usage.ini
// so they survive restarts. Only real Wi-Fi / Ethernet adapters are counted
// (see total_bytes), so VPN traffic isn't counted twice.

use super::*;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;

pub struct Usage {
    pub day: (u16, u16, u16), // year, month, day the "today" counts belong to
    pub day_down: u64,
    pub day_up: u64,
    pub month: (u16, u16), // year, month
    pub month_down: u64,
    pub month_up: u64,
}

pub static USAGE: Mutex<Usage> =
    Mutex::new(Usage { day: (0, 0, 0), day_down: 0, day_up: 0, month: (0, 0), month_down: 0, month_up: 0 });
pub static SINCE_START_DOWN: AtomicU64 = AtomicU64::new(0);
pub static SINCE_START_UP: AtomicU64 = AtomicU64::new(0);

fn today() -> (u16, u16, u16) {
    let mut t = unsafe { zeroed() };
    unsafe { GetLocalTime(&mut t) };
    (t.wYear, t.wMonth, t.wDay)
}

fn path() -> std::path::PathBuf {
    config_path().with_file_name("pingwidget-usage.ini")
}

/// Starts a new day / month when the date has moved on.
fn roll(u: &mut Usage) {
    let d = today();
    if u.day != d {
        u.day = d;
        u.day_down = 0;
        u.day_up = 0;
    }
    if u.month != (d.0, d.1) {
        u.month = (d.0, d.1);
        u.month_down = 0;
        u.month_up = 0;
    }
}

pub fn load() {
    let mut u = USAGE.lock().unwrap();
    if let Ok(text) = std::fs::read_to_string(path()) {
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let nums: Vec<u16> = v.trim().split('-').filter_map(|n| n.parse().ok()).collect();
            let n: u64 = v.trim().parse().unwrap_or(0);
            match k.trim() {
                "day" if nums.len() == 3 => u.day = (nums[0], nums[1], nums[2]),
                "day_down" => u.day_down = n,
                "day_up" => u.day_up = n,
                "month" if nums.len() == 2 => u.month = (nums[0], nums[1]),
                "month_down" => u.month_down = n,
                "month_up" => u.month_up = n,
                _ => {}
            }
        }
    }
    roll(&mut u);
}

/// Adds the bytes moved in the last moment.
pub fn add(down: u64, up: u64) {
    let mut u = USAGE.lock().unwrap();
    roll(&mut u);
    u.day_down += down;
    u.day_up += up;
    u.month_down += down;
    u.month_up += up;
}

pub fn save() {
    let u = USAGE.lock().unwrap();
    let text = format!(
        "day={}-{:02}-{:02}\nday_down={}\nday_up={}\nmonth={}-{:02}\nmonth_down={}\nmonth_up={}\n",
        u.day.0, u.day.1, u.day.2, u.day_down, u.day_up, u.month.0, u.month.1, u.month_down, u.month_up
    );
    let _ = std::fs::write(path(), text);
}

/// 820 KB, 350 MB, 1.42 GB.
pub fn size(bytes: u64) -> String {
    let kb = bytes as f64 / 1024.0;
    let mb = kb / 1024.0;
    let gb = mb / 1024.0;
    if gb >= 1.0 {
        format!("{gb:.2} GB")
    } else if mb >= 1.0 {
        format!("{mb:.0} MB")
    } else {
        format!("{kb:.0} KB")
    }
}

/// "↓ 1.31 GB down  ·  ↑ 90 MB up"
pub fn line(down: u64, up: u64) -> String {
    format!("\u{2193} {} down  \u{00B7}  \u{2191} {} up", size(down), size(up))
}

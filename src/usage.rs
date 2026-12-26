// Data used: since the PC started (Windows' own adapter counters), and today /
// this month, which the widget adds up itself and saves in pingwidget-usage.ini
// so they survive restarts. Only real Wi-Fi / Ethernet adapters are counted
// (see total_bytes), so VPN traffic isn't counted twice.
//
// Traffic while the widget wasn't running is caught up at start: Windows'
// counters run from when the PC started, and the file remembers how far into
// them we had already counted for this start.

use super::*;
use windows_sys::Win32::System::SystemInformation::{GetLocalTime, GetTickCount64};

pub struct Usage {
    pub day: (u16, u16, u16), // year, month, day the "today" counts belong to
    pub day_down: u64,
    pub day_up: u64,
    pub month: (u16, u16), // year, month
    pub month_down: u64,
    pub month_up: u64,
    ping_sum: u64, // today's successful pings: sum of ms and count, for the day's average
    ping_n: u64,
    // The last finished day, for the daily summary card.
    pub prev_day: (u16, u16, u16),
    pub prev_down: u64,
    pub prev_up: u64,
    pub prev_ping: Option<u32>, // average ms
    week: u64, // number of the week (Monday to Sunday) we're in, for the weekly summary
    boot: u64,          // when the PC started (seconds since 1970), to tell one start from the next
    counted_down: u64,  // how far into Windows' counters we have counted for that start
    counted_up: u64,
}

pub static USAGE: Mutex<Usage> = Mutex::new(Usage {
    day: (0, 0, 0),
    day_down: 0,
    day_up: 0,
    month: (0, 0),
    month_down: 0,
    month_up: 0,
    ping_sum: 0,
    ping_n: 0,
    prev_day: (0, 0, 0),
    prev_down: 0,
    prev_up: 0,
    prev_ping: None,
    week: 0,
    boot: 0,
    counted_down: 0,
    counted_up: 0,
});
pub static SINCE_START_DOWN: AtomicU64 = AtomicU64::new(0);
pub static SINCE_START_UP: AtomicU64 = AtomicU64::new(0);
static SUMMARY_DUE: AtomicBool = AtomicBool::new(false); // a day just ended: show its summary card

static WEEK_DUE: AtomicBool = AtomicBool::new(false); // likewise a week

/// Weeks counted from 1970, local time, starting on Mondays (1970 began on a Thursday).
fn this_week() -> u64 {
    use windows_sys::Win32::System::Time::SystemTimeToFileTime;
    unsafe {
        let (mut t, mut ft) = (zeroed::<SYSTEMTIME>(), zeroed::<FILETIME>());
        GetLocalTime(&mut t);
        SystemTimeToFileTime(&t, &mut ft);
        let secs = ((ft.dwHighDateTime as u64) << 32 | ft.dwLowDateTime as u64) / 10_000_000;
        (secs.saturating_sub(11_644_473_600) / 86400 + 3) / 7
    }
}

/// True once after a new week started.
pub fn take_week() -> bool {
    WEEK_DUE.swap(false, Relaxed)
}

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
        if u.day.0 != 0 {
            // The day that ended becomes "yesterday" for the summary card.
            u.prev_day = u.day;
            u.prev_down = u.day_down;
            u.prev_up = u.day_up;
            u.prev_ping = (u.ping_n > 0).then(|| (u.ping_sum / u.ping_n) as u32);
            SUMMARY_DUE.store(true, Relaxed);
        }
        u.day = d;
        u.day_down = 0;
        u.day_up = 0;
        u.ping_sum = 0;
        u.ping_n = 0;
    }
    let week = this_week();
    if u.week != week {
        if u.week != 0 {
            WEEK_DUE.store(true, Relaxed);
        }
        u.week = week;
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
                "ping_sum" => u.ping_sum = n,
                "ping_n" => u.ping_n = n,
                "prev_day" if nums.len() == 3 => u.prev_day = (nums[0], nums[1], nums[2]),
                "prev_down" => u.prev_down = n,
                "prev_up" => u.prev_up = n,
                "prev_ping" => u.prev_ping = v.trim().parse().ok(),
                "week" => u.week = n,
                "boot" => u.boot = n,
                "counted_down" => u.counted_down = n,
                "counted_up" => u.counted_up = n,
                _ => {}
            }
        }
    }
    roll(&mut u);
}

fn uptime_s() -> u64 {
    (unsafe { GetTickCount64() }) / 1000
}

/// Seconds since local midnight, and since the 1st of this month.
fn since_midnight_and_month_start() -> (u64, u64) {
    let mut t = unsafe { zeroed::<SYSTEMTIME>() };
    unsafe { GetLocalTime(&mut t) };
    let today = t.wHour as u64 * 3600 + t.wMinute as u64 * 60 + t.wSecond as u64;
    (today, (t.wDay as u64 - 1) * 86400 + today)
}

/// At start: adds what Windows counted while the widget wasn't running.
/// `down`/`up` are Windows' counters now (bytes since the PC started).
pub fn catch_up(down: u64, up: u64) {
    let mut u = USAGE.lock().unwrap();
    roll(&mut u);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let uptime = uptime_s();
    let boot = now.saturating_sub(uptime);
    let same_start = u.boot != 0 && boot.abs_diff(u.boot) < 120;
    let (missed_down, missed_up) = if same_start && down >= u.counted_down && up >= u.counted_up {
        // Same PC start: just the part we hadn't counted yet.
        (down - u.counted_down, up - u.counted_up)
    } else if u.boot == 0 {
        // First run of this version: today's counts so far are already part of the counters.
        (down.saturating_sub(u.day_down), up.saturating_sub(u.day_up))
    } else {
        // New PC start (or counters reset): everything since the start is new.
        (down, up)
    };
    // Only add it where it surely belongs: the PC started today / this month.
    let (since_midnight, since_month) = since_midnight_and_month_start();
    if uptime <= since_midnight {
        u.day_down += missed_down;
        u.day_up += missed_up;
    }
    if uptime <= since_month {
        u.month_down += missed_down;
        u.month_up += missed_up;
    }
    u.boot = boot;
    u.counted_down = down;
    u.counted_up = up;
}

/// Adds the bytes moved in the last moment; `down`/`up` are Windows' counters now.
pub fn add(down_delta: u64, up_delta: u64, down: u64, up: u64) {
    let mut u = USAGE.lock().unwrap();
    roll(&mut u);
    u.day_down += down_delta;
    u.day_up += up_delta;
    u.month_down += down_delta;
    u.month_up += up_delta;
    u.counted_down = down;
    u.counted_up = up;
}

pub fn save() {
    let u = USAGE.lock().unwrap();
    let text = format!(
        "day={}-{:02}-{:02}\nday_down={}\nday_up={}\nmonth={}-{:02}\nmonth_down={}\nmonth_up={}\nping_sum={}\nping_n={}\nprev_day={}-{:02}-{:02}\nprev_down={}\nprev_up={}\nprev_ping={}\nweek={}\nboot={}\ncounted_down={}\ncounted_up={}\n",
        u.day.0, u.day.1, u.day.2, u.day_down, u.day_up, u.month.0, u.month.1, u.month_down, u.month_up,
        u.ping_sum, u.ping_n, u.prev_day.0, u.prev_day.1, u.prev_day.2, u.prev_down, u.prev_up,
        u.prev_ping.map_or(String::new(), |p| p.to_string()), u.week, u.boot, u.counted_down, u.counted_up
    );
    let _ = std::fs::write(path(), text);
}

/// A successful ping, for today's average.
pub fn ping(ms: i32) {
    if ms >= 0 {
        let mut u = USAGE.lock().unwrap();
        roll(&mut u);
        u.ping_sum += ms as u64;
        u.ping_n += 1;
    }
}

/// The summary card of the day that just ended, once: (title, text).
/// "Yesterday" / "No outages · 1.42 GB used · avg ping 48 ms"
pub fn take_summary() -> Option<(String, String)> {
    if !SUMMARY_DUE.swap(false, Relaxed) {
        return None;
    }
    let (date, used, ping) = {
        let u = USAGE.lock().unwrap();
        (u.prev_day, u.prev_down + u.prev_up, u.prev_ping)
    };
    let day = format!("{}-{:02}-{:02}", date.0, date.1, date.2);
    // Outages that started that day (local time), and how long they lasted in all.
    let now = outage::now();
    let (count, secs) = outage::EVENTS
        .lock()
        .unwrap()
        .iter()
        .filter(|e| outage::stamp(e.start).starts_with(&day))
        .fold((0, 0), |(n, s), e| (n + 1, s + e.end.unwrap_or(now).saturating_sub(e.start)));
    let outages = match count {
        0 => "No outages".to_string(),
        1 => format!("1 outage ({})", outage::duration(secs)),
        n => format!("{n} outages ({})", outage::duration(secs)),
    };
    let mut text = format!("{outages}  \u{00B7}  {} used", size(used));
    if let Some(p) = ping {
        text += &format!("  \u{00B7}  avg ping {p} ms");
    }
    let yesterday = outage::stamp(now.saturating_sub(86400));
    let title = if yesterday.starts_with(&day) {
        "Yesterday".to_string()
    } else {
        const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
        format!("{} {}", MONTHS[(date.1 as usize).clamp(1, 12) - 1], date.2)
    };
    Some((title, text))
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

/// "↓ 1.31 GB down  ·  ↑ 90 MB up  ·  1.40 GB total" (the island shows the total)
pub fn line(down: u64, up: u64) -> String {
    format!(
        "\u{2193} {} down  \u{00B7}  \u{2191} {} up  \u{00B7}  {} total",
        size(down),
        size(up),
        size(down + up)
    )
}

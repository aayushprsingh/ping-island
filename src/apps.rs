// Which apps are online right now: the apps with internet connections open
// (TCP, IPv4 and IPv6), most connections first. How much each one sends or
// receives isn't available: Windows only counts network bytes per app for
// programs running as administrator (and its per-process I/O counters don't
// include network traffic). Only measured while someone is looking.

use super::*;
use std::collections::HashMap;
use windows_sys::Win32::NetworkManagement::IpHelper::{GetExtendedTcpTable, TCP_TABLE_OWNER_PID_CONNECTIONS};
use windows_sys::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows_sys::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION};

const SHOW: usize = 3; // apps listed
const ESTABLISHED: u32 = 5;
const SYSTEM: &str = "Windows services"; // processes Windows won't name for us

#[derive(Clone)]
pub struct App {
    pub name: String,
    pub conns: usize, // open internet connections
}

/// The apps with the most connections; None until the first look.
pub static TOP: Mutex<Option<Vec<App>>> = Mutex::new(None);

/// Someone is looking: the island shows the apps view, or settings is open.
fn wanted() -> bool {
    let island = f32::from_bits(ANIM.load(Relaxed)) > 0.0 && CONFIG.lock().unwrap().graph_view == 3;
    island || settings::is_open()
}

pub fn apps_loop() {
    let mut names: HashMap<String, String> = HashMap::new(); // exe path -> display name
    let me = std::process::id();
    loop {
        if !wanted() {
            *TOP.lock().unwrap() = None;
            std::thread::sleep(Duration::from_secs(1));
            continue;
        }
        let mut by_name: HashMap<String, usize> = HashMap::new();
        for (pid, n) in connections() {
            if pid == me || pid == 0 {
                continue;
            }
            let name = match unsafe { exe_path(pid) } {
                Some(path) => names.entry(path.clone()).or_insert_with(|| display_name(&path)).clone(),
                None => SYSTEM.to_string(),
            };
            *by_name.entry(name).or_default() += n; // an app's processes together (browsers have many)
        }
        let mut list: Vec<App> = by_name.into_iter().map(|(name, conns)| App { name, conns }).collect();
        // Most connections first; the unnamed system services last (they're always there).
        list.sort_by(|a, b| (a.name == SYSTEM).cmp(&(b.name == SYSTEM)).then(b.conns.cmp(&a.conns)).then(a.name.cmp(&b.name)));
        list.truncate(SHOW);
        *TOP.lock().unwrap() = Some(list);
        std::thread::sleep(Duration::from_secs(2));
    }
}
/// Open TCP connections to somewhere other than this PC, counted per process.
fn connections() -> HashMap<u32, usize> {
    let mut pids: HashMap<u32, usize> = HashMap::new();
    for (af, row_size, remote_at, state_at, pid_at) in [(2u32, 24usize, 12usize, 0usize, 20usize), (23, 56, 24, 48, 52)] {
        unsafe {
            let mut size = 0u32;
            GetExtendedTcpTable(null_mut(), &mut size, 0, af, TCP_TABLE_OWNER_PID_CONNECTIONS, 0);
            if size == 0 {
                continue;
            }
            let mut buf = vec![0u8; size as usize + 1024];
            size = buf.len() as u32;
            if GetExtendedTcpTable(buf.as_mut_ptr() as *mut c_void, &mut size, 0, af, TCP_TABLE_OWNER_PID_CONNECTIONS, 0) != 0 {
                continue;
            }
            let n = u32::from_ne_bytes(buf[0..4].try_into().unwrap()) as usize;
            let rows = &buf[4..];
            for i in 0..n {
                let Some(row) = rows.get(i * row_size..(i + 1) * row_size) else { break };
                let word = |at: usize| u32::from_ne_bytes(row[at..at + 4].try_into().unwrap());
                let remote = &row[remote_at..remote_at + if af == 2 { 4 } else { 16 }];
                let local_only = if af == 2 { remote[0] == 127 } else { remote[..15].iter().all(|&b| b == 0) && remote[15] == 1 };
                if word(state_at) == ESTABLISHED && !local_only {
                    *pids.entry(word(pid_at)).or_default() += 1;
                }
            }
        }
    }
    pids
}

/// The program's file, if Windows lets us see it.
unsafe fn exe_path(pid: u32) -> Option<String> {
    let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if h.is_null() {
        return None;
    }
    let mut path = [0u16; 520];
    let mut len = path.len() as u32;
    let ok = QueryFullProcessImageNameW(h, 0, path.as_mut_ptr(), &mut len) != 0;
    CloseHandle(h);
    ok.then(|| String::from_utf16_lossy(&path[..len as usize]))
}
/// "Google Chrome" from the program's own description, else its file name.
fn display_name(path: &str) -> String {
    let stem = std::path::Path::new(path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    unsafe {
        let wpath = wide(path);
        let size = GetFileVersionInfoSizeW(wpath.as_ptr(), null_mut());
        if size == 0 {
            return stem;
        }
        let mut data = vec![0u8; size as usize];
        if GetFileVersionInfoW(wpath.as_ptr(), 0, size, data.as_mut_ptr() as *mut c_void) == 0 {
            return stem;
        }
        // The first language the file has text for.
        let mut tr: *mut c_void = null_mut();
        let mut tr_len = 0u32;
        if VerQueryValueW(data.as_ptr() as *const c_void, wide("\\VarFileInfo\\Translation").as_ptr(), &mut tr, &mut tr_len) == 0
            || tr_len < 4
        {
            return stem;
        }
        let (lang, cp) = (*(tr as *const u16), *(tr as *const u16).add(1));
        let key = wide(&format!("\\StringFileInfo\\{lang:04x}{cp:04x}\\FileDescription"));
        let mut text: *mut c_void = null_mut();
        let mut text_len = 0u32;
        if VerQueryValueW(data.as_ptr() as *const c_void, key.as_ptr(), &mut text, &mut text_len) == 0 || text_len <= 1 {
            return stem;
        }
        let name = wstr(text as *const u16).trim().to_string();
        if name.is_empty() || name.len() > 32 { stem } else { name }
    }
}

/// "12 connections" / "1 connection"
pub fn conns_text(n: usize) -> String {
    if n == 1 { "1 connection".into() } else { format!("{n} connections") }
}

/// For settings: "Google Chrome (12) · Telegram (3) · Claude (2)"
pub fn summary() -> String {
    match &*TOP.lock().unwrap() {
        None => "Looking\u{2026}".into(),
        Some(list) if list.is_empty() => "No app is online right now".into(),
        Some(list) => list.iter().map(|a| format!("{} ({})", a.name, a.conns)).collect::<Vec<_>>().join("  \u{00B7}  "),
    }
}
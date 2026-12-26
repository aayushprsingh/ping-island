// Kill switch: while it's on, only the VPN may reach the internet.
//
// Nothing waits for the VPN to drop: Windows' own packet filter (the Windows
// Filtering Platform, which Windows Firewall is built on) is told to block every
// connection that doesn't go through the VPN adapter, all the time. While the VPN is
// up that changes nothing (everything goes through it anyway); the moment it drops,
// traffic has nowhere to go, so nothing leaks, not even for a moment.
//
// Let through: the VPN adapter; the VPN app and its server (so it can reconnect);
// the programs the user allowed in settings (they may go online without the VPN);
// the local network (router, printer, DNS on the router); this PC itself.
//
// Safety: the filters belong to this program's session with the filter engine
// (a "dynamic" session): when the widget closes or crashes, Windows removes them
// by itself, so the internet can never stay blocked by mistake.
//
// Needs administrator.

use super::*;
use std::collections::HashSet;
use std::net::IpAddr;
use windows_sys::core::GUID;
use windows_sys::Win32::NetworkManagement::IpHelper::GAA_FLAG_INCLUDE_GATEWAYS;
use windows_sys::Win32::NetworkManagement::WindowsFilteringPlatform::*;

const CHECK_MS: u64 = 1000;
/// Our group of filters in the filter engine.
const SUBLAYER: GUID = GUID::from_u128(0x7c1f5a2e_3b6d_4e8f_9a10_5d2c8e4b7f31);
const LAYERS_V4: [GUID; 2] = [FWPM_LAYER_ALE_AUTH_CONNECT_V4, FWPM_LAYER_ALE_AUTH_RECV_ACCEPT_V4];
const LAYERS_V6: [GUID; 2] = [FWPM_LAYER_ALE_AUTH_CONNECT_V6, FWPM_LAYER_ALE_AUTH_RECV_ACCEPT_V6];
/// Where VPN apps live, looked in even before one is seen running.
const VPN_DIRS: &[&str] = &["C:\\Program Files\\Windscribe"];
/// Local network and special addresses: always let through.
const NEARBY_V4: &[(u32, u32)] = &[
    (0x0A000000, 8),  // 10.0.0.0/8
    (0xAC100000, 12), // 172.16.0.0/12
    (0xC0A80000, 16), // 192.168.0.0/16
    (0xA9FE0000, 16), // 169.254.0.0/16 (link-local)
    (0xE0000000, 4),  // 224.0.0.0/4 (multicast: device discovery)
    (0xFFFFFFFF, 32), // broadcast (getting an address from the router)
];
const NEARBY_V6: &[(u128, u8)] = &[
    (0xfe80 << 112, 10), // link-local
    (0xfc00 << 112, 7),  // unique local
    (0xff00 << 112, 8),  // multicast
];

/// What the kill switch is doing now.
#[derive(Clone, Copy, PartialEq)]
pub enum State {
    Off,
    NeedsAdmin, // switched on, but this copy isn't administrator
    Failed,     // Windows refused the filters
    Active,     // blocking everything outside the VPN
    Paused,     // "Allow internet" was clicked: open until the VPN is back
}
pub static STATE: Mutex<State> = Mutex::new(State::Off);
/// "Allow internet" on the alert: lift the block until the VPN is back.
static PAUSED: AtomicBool = AtomicBool::new(false);
/// Set to look again at once rather than at the next check.
static WAKE: AtomicBool = AtomicBool::new(false);
/// The VPN is up (as the kill switch last saw it).
static VPN_UP: AtomicBool = AtomicBool::new(false);

/// The kill switch is in force (blocking, or ready to block the moment the VPN drops).
pub fn active() -> bool {
    *STATE.lock().unwrap() == State::Active
}
/// The kill switch is keeping the internet out right now: in force with no VPN.
pub fn blocking() -> bool {
    active() && !VPN_UP.load(Relaxed)
}
/// Look again now (the allowed apps changed).
pub fn wake() {
    WAKE.store(true, Relaxed);
}

/// The alert's "Allow internet" button: lifts the block until the VPN is back.
pub fn allow_anyway() {
    PAUSED.store(true, Relaxed);
    WAKE.store(true, Relaxed);
}

/// The island's shield was clicked: ask first, on a card with the button that does it.
pub fn confirm() {
    let on = CONFIG.lock().unwrap().kill_switch;
    let al = if on {
        Alert {
            title: "Turn off kill switch?".into(),
            text: "Apps can go online without the VPN.".into(),
            color: SLOW,
            button: Some("Turn off"),
            sticky: true,
        }
    } else {
        let text = if !apps::exact() {
            "Restarts as admin. Only the VPN goes online."
        } else if VPN_NAME.lock().unwrap().is_none() {
            "No VPN now, so the internet stops."
        } else {
            "Only the VPN goes online."
        };
        Alert { title: "Turn on kill switch?".into(), text: text.into(), color: SLOW, button: Some("Turn on"), sticky: true }
    };
    push_alert(al);
}

/// Switches the kill switch on or off (saved). On needs administrator: a normal copy
/// restarts as administrator (Windows asks first); said no, it stays off.
pub fn set(on: bool) {
    let mut cfg = CONFIG.lock().unwrap().clone();
    cfg.kill_switch = on;
    *CONFIG.lock().unwrap() = cfg.clone();
    save_config(&cfg);
    settings::sync_kill_switch();
    if on && !apps::exact() && !apps::restart_as_admin() {
        cfg.kill_switch = false;
        *CONFIG.lock().unwrap() = cfg.clone();
        save_config(&cfg);
        settings::sync_kill_switch();
    }
    WAKE.store(true, Relaxed);
}

/// Waits for the next check, or less if something asked to look again.
fn nap() {
    for _ in 0..(CHECK_MS / 50) {
        if WAKE.swap(false, Relaxed) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn blocked_alert() {
    push_alert(Alert {
        title: "Internet blocked".into(),
        text: "The VPN dropped. Kill switch is on.".into(),
        color: BAD,
        button: Some("Allow internet"),
        sticky: true,
    });
}

/// What the filters were last built from; rebuilt when it changes.
#[derive(PartialEq, Default)]
struct Plan {
    vpn: Option<u64>,       // the VPN adapter (LUID), while it's up
    servers: Vec<IpAddr>,   // the VPN's servers
    apps: Vec<String>,      // programs let through: the VPN app's, and the ones the user allowed
}

pub fn killswitch_loop() {
    let mut engine: HANDLE = null_mut();
    let mut ids: Vec<u64> = Vec::new();
    let mut plan = Plan::default();
    let mut app_dirs: HashSet<String> = VPN_DIRS.iter().map(|d| d.to_lowercase()).collect();
    loop {
        let want = CONFIG.lock().unwrap().kill_switch;
        let needle = CONFIG.lock().unwrap().vpn_match.trim().to_lowercase();
        let vpn = vpn_luid(&needle);
        let was_up = VPN_UP.swap(vpn.is_some(), Relaxed);
        if vpn.is_some() {
            PAUSED.store(false, Relaxed); // the VPN is back: the pause is over
        }
        let paused = PAUSED.load(Relaxed);
        if !want || !apps::exact() || paused {
            if !engine.is_null() {
                unsafe { FwpmEngineClose0(engine) }; // the filters go with the session
                engine = null_mut();
                ids.clear();
                plan = Plan::default();
            }
            *STATE.lock().unwrap() = match (want, apps::exact(), paused) {
                (false, ..) => State::Off,
                (true, false, _) => State::NeedsAdmin,
                _ => State::Paused,
            };
            if !want {
                PAUSED.store(false, Relaxed);
            }
            nap();
            continue;
        }
        let was_active = active();
        let mut programs = vpn_programs(&mut app_dirs);
        programs.extend(CONFIG.lock().unwrap().ks_allow.iter().cloned());
        programs.sort();
        programs.dedup();
        let next = Plan { vpn, servers: vpn_servers(), apps: programs };
        if engine.is_null() || next != plan {
            let ok = unsafe { rebuild(&mut engine, &mut ids, &next) };
            *STATE.lock().unwrap() = if ok { State::Active } else { State::Failed };
            if ok {
                plan = next;
            }
        }
        // Tell what happened: the VPN dropped while the block holds, or came back.
        if active() && was_active {
            match (was_up, vpn.is_some()) {
                (true, false) => blocked_alert(),
                (false, true) => {
                    let name = VPN_NAME.lock().unwrap().as_ref().map(|v| v.name.clone()).unwrap_or_else(|| "The VPN".into());
                    alert(format!("{name} is back"), "Internet works again, through the VPN.".into(), GOOD);
                }
                _ => {}
            }
        }
        nap();
    }
}

/// Replaces our filters with ones for `plan`, all at once (in one transaction, so
/// there's never a moment with no block in place, nor one with only half the
/// exceptions).
unsafe fn rebuild(engine: &mut HANDLE, ids: &mut Vec<u64>, plan: &Plan) -> bool {
    if engine.is_null() {
        let mut session: FWPM_SESSION0 = zeroed();
        session.flags = FWPM_SESSION_FLAG_DYNAMIC; // removed when the widget closes
        if FwpmEngineOpen0(null(), 10 /* RPC_C_AUTHN_WINNT */, null(), &session, engine) != 0 {
            *engine = null_mut();
            return false;
        }
        let mut name = wide("Ping Widget kill switch");
        let mut sub: FWPM_SUBLAYER0 = zeroed();
        sub.subLayerKey = SUBLAYER;
        sub.displayData.name = name.as_mut_ptr();
        sub.weight = 0xFFFF; // looked at first
        let r = FwpmSubLayerAdd0(*engine, &sub, null_mut());
        if r != 0 && r != 0x80320009 /* already there */ {
            FwpmEngineClose0(*engine);
            *engine = null_mut();
            return false;
        }
    }
    if FwpmTransactionBegin0(*engine, 0) != 0 {
        return false;
    }
    for &id in ids.iter() {
        FwpmFilterDeleteById0(*engine, id);
    }
    let mut new_ids = Vec::new();
    let mut ok = true;
    let mut add = |layer: GUID, weight: u8, action: u32, conds: &mut [FWPM_FILTER_CONDITION0]| {
        if ok {
            match add_filter(*engine, layer, weight, action, conds) {
                Some(id) => new_ids.push(id),
                None => ok = false,
            }
        }
    };
    let layers = LAYERS_V4.iter().map(|&l| (l, true)).chain(LAYERS_V6.iter().map(|&l| (l, false)));
    for (layer, v4) in layers {
        // Everything else: blocked (lowest weight, so any permit below wins).
        add(layer, 0, FWP_ACTION_BLOCK, &mut []);
        // This PC talking to itself.
        let mut c = [cond_flags(FWP_CONDITION_FLAG_IS_LOOPBACK)];
        add(layer, 15, FWP_ACTION_PERMIT, &mut c);
        // The VPN tunnel.
        if let Some(luid) = plan.vpn {
            let mut luid = luid;
            let mut c = [FWPM_FILTER_CONDITION0 {
                fieldKey: FWPM_CONDITION_IP_LOCAL_INTERFACE,
                matchType: FWP_MATCH_EQUAL,
                conditionValue: FWP_CONDITION_VALUE0 { r#type: FWP_UINT64, Anonymous: FWP_CONDITION_VALUE0_0 { uint64: &mut luid } },
            }];
            add(layer, 14, FWP_ACTION_PERMIT, &mut c);
        }
        // The VPN app's programs (so it can reconnect), and the ones the user allowed.
        for path in &plan.apps {
            let mut blob: *mut FWP_BYTE_BLOB = null_mut();
            if FwpmGetAppIdFromFileName0(wide(path).as_ptr(), &mut blob) != 0 || blob.is_null() {
                continue; // the file is gone: nothing to let through
            }
            let mut c = [FWPM_FILTER_CONDITION0 {
                fieldKey: FWPM_CONDITION_ALE_APP_ID,
                matchType: FWP_MATCH_EQUAL,
                conditionValue: FWP_CONDITION_VALUE0 { r#type: FWP_BYTE_BLOB_TYPE, Anonymous: FWP_CONDITION_VALUE0_0 { byteBlob: blob } },
            }];
            add(layer, 13, FWP_ACTION_PERMIT, &mut c);
            FwpmFreeMemory0(&mut blob as *mut _ as *mut *mut c_void);
        }
        // The local network, and the VPN's servers (the tunnel runs over those).
        if v4 {
            let servers = plan.servers.iter().filter_map(|ip| match ip {
                IpAddr::V4(a) => Some((u32::from(*a), 32)),
                _ => None,
            });
            for (addr, bits) in NEARBY_V4.iter().copied().chain(servers) {
                let mut m = FWP_V4_ADDR_AND_MASK { addr, mask: if bits == 0 { 0 } else { u32::MAX << (32 - bits) } };
                let mut c = [FWPM_FILTER_CONDITION0 {
                    fieldKey: FWPM_CONDITION_IP_REMOTE_ADDRESS,
                    matchType: FWP_MATCH_EQUAL,
                    conditionValue: FWP_CONDITION_VALUE0 { r#type: FWP_V4_ADDR_MASK, Anonymous: FWP_CONDITION_VALUE0_0 { v4AddrMask: &mut m } },
                }];
                add(layer, 12, FWP_ACTION_PERMIT, &mut c);
            }
        } else {
            let servers = plan.servers.iter().filter_map(|ip| match ip {
                IpAddr::V6(a) => Some((u128::from(*a), 128)),
                _ => None,
            });
            for (addr, bits) in NEARBY_V6.iter().copied().chain(servers) {
                let mut m = FWP_V6_ADDR_AND_MASK { addr: addr.to_be_bytes(), prefixLength: bits };
                let mut c = [FWPM_FILTER_CONDITION0 {
                    fieldKey: FWPM_CONDITION_IP_REMOTE_ADDRESS,
                    matchType: FWP_MATCH_EQUAL,
                    conditionValue: FWP_CONDITION_VALUE0 { r#type: FWP_V6_ADDR_MASK, Anonymous: FWP_CONDITION_VALUE0_0 { v6AddrMask: &mut m } },
                }];
                add(layer, 12, FWP_ACTION_PERMIT, &mut c);
            }
        }
    }
    if ok && FwpmTransactionCommit0(*engine) == 0 {
        *ids = new_ids;
        true
    } else {
        // Something was refused: undo it all, so the old filters (if any) stay as they were.
        FwpmTransactionAbort0(*engine);
        false
    }
}

unsafe fn add_filter(engine: HANDLE, layer: GUID, weight: u8, action: u32, conds: &mut [FWPM_FILTER_CONDITION0]) -> Option<u64> {
    let mut name = wide("Ping Widget kill switch");
    let mut f: FWPM_FILTER0 = zeroed();
    f.displayData.name = name.as_mut_ptr();
    f.layerKey = layer;
    f.subLayerKey = SUBLAYER;
    f.weight = FWP_VALUE0 { r#type: FWP_UINT8, Anonymous: FWP_VALUE0_0 { uint8: weight } };
    f.numFilterConditions = conds.len() as u32;
    f.filterCondition = if conds.is_empty() { null_mut() } else { conds.as_mut_ptr() };
    f.action.r#type = action;
    let mut id = 0u64;
    (FwpmFilterAdd0(engine, &f, null_mut(), &mut id) == 0).then_some(id)
}

fn cond_flags(flags: u32) -> FWPM_FILTER_CONDITION0 {
    FWPM_FILTER_CONDITION0 {
        fieldKey: FWPM_CONDITION_FLAGS,
        matchType: FWP_MATCH_FLAGS_ALL_SET,
        conditionValue: FWP_CONDITION_VALUE0 { r#type: FWP_UINT32, Anonymous: FWP_CONDITION_VALUE0_0 { uint32: flags } },
    }
}

/// The VPN adapter's LUID, while it's up.
fn vpn_luid(needle: &str) -> Option<u64> {
    let flags = GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size: u32 = 32 * 1024;
    for _ in 0..3 {
        let mut buf = vec![0u64; size as usize / 8 + 1];
        let r = unsafe { GetAdaptersAddresses(0, flags, null(), buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH, &mut size) };
        if r == ERROR_BUFFER_OVERFLOW {
            continue;
        }
        if r != 0 {
            return None;
        }
        let mut p = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !p.is_null() {
            let a = unsafe { &*p };
            if a.OperStatus == IfOperStatusUp && a.IfType != 24 && a.IfType != 131 && !a.FirstUnicastAddress.is_null() && unsafe { vpn_hit(a, needle) } {
                return Some(unsafe { a.Luid.Value });
            }
            p = a.Next;
        }
        return None;
    }
    None
}

/// The VPN's servers: internet addresses with a route of their own, which VPN apps
/// add so the tunnel keeps going over Wi-Fi. Sorted, so a plan compares equal.
fn vpn_servers() -> Vec<IpAddr> {
    let mut list: Vec<IpAddr> = leak::host_routes().into_iter().filter(|ip| !leak::nearby(ip)).collect();
    list.sort();
    list
}

/// The VPN app's programs: every .exe in the folders of running VPN programs (and
/// the usual install folders). A folder seen once stays in for this run, so the app
/// can still reconnect after it restarts. Sorted, so a plan compares equal.
fn vpn_programs(dirs: &mut HashSet<String>) -> Vec<String> {
    for path in running_programs() {
        let lower = path.to_lowercase();
        if leak::VPN_APPS.iter().chain(VPN_WORDS).any(|w| lower.contains(w)) {
            if let Some(dir) = std::path::Path::new(&lower).parent() {
                dirs.insert(dir.to_string_lossy().into_owned());
            }
        }
    }
    let mut list = Vec::new();
    for dir in dirs.iter() {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        for e in entries.flatten() {
            let p = e.path();
            if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("exe")) {
                list.push(p.to_string_lossy().into_owned());
            }
        }
    }
    list.sort();
    list
}

/// The files of all running programs Windows lets us see.
fn running_programs() -> Vec<String> {
    use windows_sys::Win32::System::ProcessStatus::EnumProcesses;
    let mut pids = vec![0u32; 4096];
    let mut bytes = 0u32;
    if unsafe { EnumProcesses(pids.as_mut_ptr(), (pids.len() * 4) as u32, &mut bytes) } == 0 {
        return Vec::new();
    }
    pids.truncate(bytes as usize / 4);
    pids.into_iter().filter_map(|pid| unsafe { apps::exe_path(pid) }).collect()
}

/// For settings.
pub fn status_text() -> &'static str {
    match *STATE.lock().unwrap() {
        State::Off => "Off: apps aren't protected",
        State::NeedsAdmin => "Needs admin: switch off and on",
        State::Failed => "Windows refused the block",
        State::Active if !VPN_UP.load(Relaxed) => "Blocking: no VPN now",
        State::Active => "On: only the VPN goes online",
        State::Paused => "Paused until VPN is back",
    }
}

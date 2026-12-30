// Leak watch: apps whose traffic goes around the VPN. Read-only: nothing is blocked.
//
// While a VPN is up, every connection to the internet should leave from the VPN
// adapter's address. One that leaves from the Wi-Fi or Ethernet adapter's own address
// went around the tunnel: that's a leak. Left out: the VPN apps themselves (they reach
// their server over Wi-Fi on purpose) and connections to the local network.
//
// TCP only: Windows doesn't say which adapter a UDP socket sends from.

use super::*;
use std::collections::HashSet;
use std::net::IpAddr;
use windows_sys::Win32::NetworkManagement::IpHelper::GAA_FLAG_INCLUDE_GATEWAYS;
use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6, SOCKADDR, SOCKADDR_IN, SOCKADDR_IN6};

const CHECK_MS: u64 = 2000;
const KEEP: usize = 50; // apps + addresses kept in the list
/// Programs that may go around the tunnel: VPN apps that VPN_WORDS doesn't already
/// catch (anything with "vpn" in its path is). Only a head start: the kill switch also
/// learns the program and server of whatever VPN is in use (killswitch::learn).
const VPN_APPS: &[&str] = &[
    "windscribe", "cyberghost", "private internet access", "tunnelbear", "hotspot shield", "hotspotshield", "hide.me",
    "cloudflare warp", "psiphon", "lantern", "amnezia", "hiddify", "nekoray", "nekobox", "v2ray", "xray.exe", "sing-box",
    "clash verge", "clash-verge", "clash for windows", "mihomo", "shadowsocks", "softether", "hamachi", "netbird", "twingate",
    "cisco secure client",
];
/// Whether a program (its path) is a VPN app.
pub fn is_vpn_app(path: &str) -> bool {
    let low = path.to_lowercase();
    VPN_APPS.iter().chain(VPN_WORDS).any(|w| low.contains(w))
}

#[derive(Clone)]
pub struct Leak {
    pub app: String,
    pub remote: String, // where it connected to
    pub count: u32,     // connections seen
    pub last: u64,      // unix time of the latest
}

/// Leaks seen since the widget started, the latest first.
pub static LEAKS: Mutex<Vec<Leak>> = Mutex::new(Vec::new());
/// A VPN is up and the watch is checking.
pub static WATCHING: AtomicBool = AtomicBool::new(false);
/// One of them was over IPv6, since the VPN connected.
pub static OVER_V6: AtomicBool = AtomicBool::new(false);

pub fn leak_loop() {
    let me = std::process::id();
    let mut known: HashSet<(bool, [u32; 13])> = HashSet::new(); // connections already looked at
    loop {
        std::thread::sleep(Duration::from_millis(CHECK_MS));
        let needle = CONFIG.lock().unwrap().vpn_match.trim().to_lowercase();
        let Some(outside) = outside_addresses(&needle) else {
            WATCHING.store(false, Relaxed);
            OVER_V6.store(false, Relaxed);
            known.clear();
            continue;
        };
        WATCHING.store(true, Relaxed);
        let pinned = host_routes();
        let mut now = HashSet::new();
        for c in apps::connections() {
            let key = (c.v6, c.row);
            now.insert(key);
            if known.contains(&key) || c.pid == me {
                continue; // each connection counts once
            }
            let (local, remote) = ends(&c);
            if !outside.contains(&local) || nearby(&remote) {
                continue; // through the tunnel, or to the local network
            }
            if pinned.contains(&remote) {
                continue; // the VPN server itself: the tunnel runs over this connection
            }
            let path = unsafe { apps::exe_path(c.pid) }.unwrap_or_default();
            if is_vpn_app(&path) {
                continue; // the VPN app reaching its server
            }
            let app = if path.is_empty() { "Windows services".to_string() } else { apps::display_name(&path) };
            if remote.is_ipv6() {
                OVER_V6.store(true, Relaxed);
            }
            note(app, remote, local);
        }
        known = now; // closed connections drop out
    }
}

fn note(app: String, remote: IpAddr, local: IpAddr) {
    let t = outage::now();
    let remote = remote.to_string();
    let line = format!("{}  {app}  \u{2192}  {remote}   (left from {local}, not the VPN)\n", outage::stamp(t));
    {
        let mut list = LEAKS.lock().unwrap();
        let mut leak = match list.iter().position(|l| l.app == app && l.remote == remote) {
            Some(i) => list.remove(i),
            None => Leak { app, remote, count: 0, last: t },
        };
        leak.count += 1;
        leak.last = t;
        list.insert(0, leak);
        list.truncate(KEEP);
    }
    use std::io::Write as _;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path()) {
        let _ = f.write_all(line.as_bytes());
    }
}

/// Addresses of the adapters that lead to the internet without the VPN (Wi-Fi,
/// Ethernet): None while no VPN is up, as there's nothing to go around then.
fn outside_addresses(needle: &str) -> Option<HashSet<IpAddr>> {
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
        let (mut vpn, mut outside) = (false, HashSet::new());
        let mut p = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !p.is_null() {
            let a = unsafe { &*p };
            if a.OperStatus == IfOperStatusUp && a.IfType != 24 && a.IfType != 131 && !a.FirstUnicastAddress.is_null() {
                if unsafe { vpn_hit(a, needle) } {
                    vpn = true;
                } else if !a.FirstGatewayAddress.is_null() {
                    let mut u = a.FirstUnicastAddress;
                    while !u.is_null() {
                        if let Some(ip) = unsafe { sock_ip((*u).Address.lpSockaddr) } {
                            outside.insert(ip);
                        }
                        u = unsafe { (*u).Next };
                    }
                }
            }
            p = a.Next;
        }
        return vpn.then_some(outside);
    }
    None
}

/// Addresses with a route of their own (a /32 or /128). A VPN app adds one for its
/// server so the tunnel itself keeps going over Wi-Fi: those are the VPN's servers.
/// (The tunnel may be run by Windows' own driver, which no VPN app name gives away.)
pub fn host_routes() -> HashSet<IpAddr> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIpForwardTable2, MIB_IPFORWARD_TABLE2};
    let mut set = HashSet::new();
    unsafe {
        let mut table: *mut MIB_IPFORWARD_TABLE2 = null_mut();
        if GetIpForwardTable2(0 /* both IPv4 and IPv6 */, &mut table) != 0 || table.is_null() {
            return set;
        }
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize);
        for r in rows {
            let p = &r.DestinationPrefix;
            let ip = sock_ip(&p.Prefix as *const _ as *const SOCKADDR);
            if let Some(ip) = ip {
                let full = if ip.is_ipv4() { 32 } else { 128 };
                if p.PrefixLength == full {
                    set.insert(ip);
                }
            }
        }
        FreeMibTable(table as *const c_void);
    }
    set
}

pub unsafe fn sock_ip(sa: *const SOCKADDR) -> Option<IpAddr> {
    if sa.is_null() {
        return None;
    }
    match (*sa).sa_family {
        AF_INET => Some(IpAddr::from(u32::from_be((*(sa as *const SOCKADDR_IN)).sin_addr.S_un.S_addr).to_be_bytes())),
        AF_INET6 => Some(IpAddr::from((*(sa as *const SOCKADDR_IN6)).sin6_addr.u.Byte)),
        _ => None,
    }
}

/// (local address, remote address) of a connection.
pub fn ends(c: &apps::Conn) -> (IpAddr, IpAddr) {
    let bytes16 = |w: &[u32]| -> [u8; 16] {
        let mut b = [0u8; 16];
        for (i, x) in w.iter().enumerate() {
            b[i * 4..i * 4 + 4].copy_from_slice(&x.to_ne_bytes());
        }
        b
    };
    if c.v6 {
        // MIB_TCP6ROW: state, local address (4 words), scope, port, remote address (4 words), ...
        (IpAddr::from(bytes16(&c.row[1..5])), IpAddr::from(bytes16(&c.row[7..11])))
    } else {
        // MIB_TCPROW: state, local address, local port, remote address, remote port.
        (IpAddr::from(c.row[1].to_ne_bytes()), IpAddr::from(c.row[3].to_ne_bytes()))
    }
}

/// The local network, this PC, or a VPN's own internal addresses: not a leak.
pub fn nearby(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => v.is_private() || v.is_loopback() || v.is_link_local() || v.is_multicast() || v.is_unspecified(),
        IpAddr::V6(v) => {
            let s = v.segments()[0];
            v.is_loopback() || v.is_unspecified() || (s & 0xffc0) == 0xfe80 || (s & 0xfe00) == 0xfc00 || v.is_multicast()
        }
    }
}

fn path() -> std::path::PathBuf {
    files::path("pingisland-leaks.txt")
}

/// Opens the full log (in Notepad, or whatever opens .txt files).
pub fn open_log() {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    let p = path();
    if !p.exists() {
        let _ = std::fs::write(&p, "Apps that went around the VPN (from Ping Island's leak watch)\n\n");
    }
    let p = wide(&p.to_string_lossy());
    unsafe { ShellExecuteW(null_mut(), wide("open").as_ptr(), p.as_ptr(), null(), null(), SW_SHOWNORMAL) };
}

/// For settings: (title, line).
pub fn summary() -> (String, String) {
    let list = LEAKS.lock().unwrap();
    if list.is_empty() {
        return if WATCHING.load(Relaxed) {
            ("No leaks found".into(), "Watching: any app that goes around the VPN shows here".into())
        } else {
            ("Leak watch".into(), "Starts watching when the VPN connects".into())
        };
    }
    let apps: HashSet<&str> = list.iter().map(|l| l.app.as_str()).collect();
    let title = match apps.len() {
        1 => "1 app went around the VPN".to_string(),
        n => format!("{n} apps went around the VPN"),
    };
    let line = list
        .iter()
        .take(3)
        .map(|l| {
            let t = outage::stamp(l.last);
            format!("{} \u{2192} {}  \u{00B7}  {}\u{00D7}, {}", l.app, l.remote, l.count, &t[11..16])
        })
        .collect::<Vec<_>>()
        .join("   |   ");
    (title, line)
}

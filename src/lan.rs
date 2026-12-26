// Which local network we're on: "Wi-Fi" + its name, or "Ethernet" + its name.
//
// The Wi-Fi API (WlanQueryInterface) only gives the SSID to apps with location
// permission, so the name comes from Windows' Network List Manager instead: the
// network's profile name. Windows numbers that name when a network is saved again
// ("HomeWiFi 10"), so it is matched against the saved Wi-Fi profiles (readable without
// location permission) to get the real Wi-Fi name back ("HomeWiFi").

use super::*;
use windows_sys::core::GUID;
use windows_sys::Win32::NetworkManagement::IpHelper::GAA_FLAG_INCLUDE_GATEWAYS;
use windows_sys::Win32::NetworkManagement::WiFi::{
    WlanCloseHandle, WlanEnumInterfaces, WlanFreeMemory, WlanGetProfileList, WlanOpenHandle, WlanQueryInterface,
    WLAN_INTERFACE_INFO_LIST,
    WLAN_PROFILE_INFO_LIST,
};
use windows_sys::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED};
use std::cell::RefCell;

const CLSID_NETWORK_LIST_MANAGER: GUID = GUID::from_u128(0xDCB00C01_570F_4A9B_8D69_199FDBA5723B);
const IID_INETWORK_LIST_MANAGER: GUID = GUID::from_u128(0xDCB00000_570F_4A9B_8D69_199FDBA5723B);

#[derive(Clone)]
pub struct Lan {
    pub kind: &'static str, // "Wi-Fi" or "Ethernet"
    pub name: String,       // network name, e.g. "HomeWiFi" (empty if unknown)
    pub signal: Option<i32>, // Wi-Fi signal in dBm, e.g. -64 (None for Ethernet / unknown)
    pub gateway: Option<Ipv4Addr>, // the router's address
    pub channel: Option<u32>,      // Wi-Fi channel, e.g. 36 (None for Ethernet / unknown)
    pub link_mbps: Option<u64>,    // the adapter's link speed (receive), e.g. 721
}

impl Lan {
    /// The Wi-Fi band from the channel: 1-14 are 2.4 GHz, higher ones 5 GHz.
    /// (6 GHz channels reuse low numbers; Windows doesn't tell them apart here.)
    pub fn band(&self) -> Option<&'static str> {
        self.channel.map(|c| if c <= 14 { "2.4 GHz" } else { "5 GHz" })
    }
}

/// Call once on the thread that uses `current()`.
pub fn init_thread() {
    unsafe { CoInitializeEx(null(), COINIT_MULTITHREADED as u32) };
}

/// First IPv4 gateway (router) of an adapter.
unsafe fn ipv4_gateway(a: &IP_ADAPTER_ADDRESSES_LH) -> Option<Ipv4Addr> {
    use windows_sys::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};
    let mut g = a.FirstGatewayAddress;
    while !g.is_null() {
        let sa = (*g).Address.lpSockaddr;
        if !sa.is_null() && (*sa).sa_family == AF_INET {
            let sin = &*(sa as *const SOCKADDR_IN);
            return Some(Ipv4Addr::from(u32::from_be(sin.sin_addr.S_un.S_addr)));
        }
        g = (*g).Next;
    }
    None
}

/// The Wi-Fi or Ethernet adapter that leads to the internet (has a gateway), if any:
/// (kind, adapter id, router address, receive link speed in Mbps).
fn active_adapter() -> Option<(&'static str, String, Option<Ipv4Addr>, Option<u64>)> {
    let flags = GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size: u32 = 32 * 1024;
    for _ in 0..3 {
        let mut buf = vec![0u64; size as usize / 8 + 1];
        let r = unsafe {
            GetAdaptersAddresses(0, flags, null(), buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH, &mut size)
        };
        if r == ERROR_BUFFER_OVERFLOW {
            continue;
        }
        if r != 0 {
            return None;
        }
        let mut best: Option<(&'static str, String, Option<Ipv4Addr>, Option<u64>)> = None;
        let mut p = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !p.is_null() {
            let a = unsafe { &*p };
            if a.OperStatus == IfOperStatusUp && !a.FirstGatewayAddress.is_null() {
                let guid = unsafe { std::ffi::CStr::from_ptr(a.AdapterName as *const i8) }.to_string_lossy().to_string();
                let label = unsafe { format!("{} {}", wstr(a.FriendlyName), wstr(a.Description)) }.to_lowercase();
                let is_vpn = VPN_WORDS.iter().any(|w| label.contains(w));
                let gw = unsafe { ipv4_gateway(a) };
                // Link speed in bits per second; all ones means unknown.
                let link = (a.ReceiveLinkSpeed > 0 && a.ReceiveLinkSpeed != u64::MAX).then(|| a.ReceiveLinkSpeed / 1_000_000);
                match a.IfType {
                    71 => return Some(("Wi-Fi", guid, gw, link)), // Wi-Fi wins
                    6 if !is_vpn && best.is_none() => best = Some(("Ethernet", guid, gw, link)),
                    _ => {}
                }
            }
            p = a.Next;
        }
        return best;
    }
    None
}

fn guid_string(g: &GUID) -> String {
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        g.data1, g.data2, g.data3, g.data4[0], g.data4[1], g.data4[2], g.data4[3], g.data4[4], g.data4[5], g.data4[6],
        g.data4[7]
    )
}

/// Calls method number `index` of a COM object's vtable.
unsafe fn method<F: Copy>(obj: *mut c_void, index: usize) -> F {
    let vtable = *(obj as *const *const usize);
    std::mem::transmute_copy(&*vtable.add(index))
}
unsafe fn release(obj: *mut c_void) {
    if !obj.is_null() {
        let f: unsafe extern "system" fn(*mut c_void) -> u32 = method(obj, 2);
        f(obj);
    }
}

/// Name of the network that the given adapter is connected to.
fn network_name(adapter_guid: &str) -> Option<String> {
    type GetConnections = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32;
    type Next = unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void, *mut u32) -> i32;
    type GetAdapterId = unsafe extern "system" fn(*mut c_void, *mut GUID) -> i32;
    type GetNetwork = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32;
    type GetName = unsafe extern "system" fn(*mut c_void, *mut *const u16) -> i32;
    unsafe {
        let mut nlm = null_mut();
        if CoCreateInstance(&CLSID_NETWORK_LIST_MANAGER, null_mut(), CLSCTX_ALL, &IID_INETWORK_LIST_MANAGER, &mut nlm) != 0 {
            return None;
        }
        let mut list = null_mut();
        let ok = method::<GetConnections>(nlm, 9)(nlm, &mut list) == 0; // GetNetworkConnections
        let mut found = None;
        while ok && found.is_none() {
            let mut conn = null_mut();
            let mut got = 0u32;
            if method::<Next>(list, 8)(list, 1, &mut conn, &mut got) != 0 || got == 0 {
                break;
            }
            let mut id: GUID = zeroed();
            if method::<GetAdapterId>(conn, 12)(conn, &mut id) == 0 && guid_string(&id).eq_ignore_ascii_case(adapter_guid) {
                let mut net = null_mut();
                if method::<GetNetwork>(conn, 7)(conn, &mut net) == 0 {
                    let mut bstr: *const u16 = null();
                    if method::<GetName>(net, 7)(net, &mut bstr) == 0 && !bstr.is_null() {
                        found = Some(wstr(bstr));
                        SysFreeString(bstr);
                    }
                    release(net);
                }
            }
            release(conn);
        }
        release(list);
        release(nlm);
        found
    }
}

/// Signal of the connected Wi-Fi in dBm. (The RSSI query is allowed without
/// location permission, unlike the SSID / connection queries.)
fn wifi_rssi() -> Option<i32> {
    wifi_query(0x1000_0102).map(|v| v as i32)
}

/// Channel of the connected Wi-Fi (also allowed without location permission).
fn wifi_channel() -> Option<u32> {
    wifi_query(8 /* wlan_intf_opcode_channel_number */).filter(|&c| c > 0 && c < 256)
}

/// One number about the connected Wi-Fi from WlanQueryInterface.
fn wifi_query(opcode: i32) -> Option<u32> {
    const STATE_CONNECTED: i32 = 1;
    let mut rssi = None;
    // One Wi-Fi API handle, opened once and kept (opening one each time is the slow part).
    thread_local! { static WLAN: std::cell::Cell<HANDLE> = const { std::cell::Cell::new(null_mut()) }; }
    let handle = WLAN.with(|h| {
        if h.get().is_null() {
            let (mut version, mut new) = (0u32, null_mut());
            if unsafe { WlanOpenHandle(2, null(), &mut version, &mut new) } == 0 {
                h.set(new);
            }
        }
        h.get()
    });
    if handle.is_null() {
        return None;
    }
    unsafe {
        let mut ifaces: *mut WLAN_INTERFACE_INFO_LIST = null_mut();
        if WlanEnumInterfaces(handle, null(), &mut ifaces) == 0 {
            let list = std::slice::from_raw_parts((*ifaces).InterfaceInfo.as_ptr(), (*ifaces).dwNumberOfItems as usize);
            for iface in list.iter().filter(|i| i.isState as i32 == STATE_CONNECTED) {
                let mut size = 0u32;
                let mut data: *mut c_void = null_mut();
                if WlanQueryInterface(handle, &iface.InterfaceGuid, opcode as _, null(), &mut size, &mut data, null_mut())
                    == 0
                {
                    rssi = Some(*(data as *const u32));
                    WlanFreeMemory(data);
                    break;
                }
            }
            WlanFreeMemory(ifaces as *const c_void);
        }
    }
    rssi
}

/// Signal as 0..=4 bars and a rough 0..=100 % (from dBm).
pub fn signal_bars(dbm: i32) -> (u32, u32) {
    let bars = match dbm {
        d if d >= -55 => 4,
        d if d >= -67 => 3,
        d if d >= -75 => 2,
        d if d >= -85 => 1,
        _ => 0,
    };
    (bars, ((dbm + 100) * 2).clamp(0, 100) as u32)
}

/// Names of all saved Wi-Fi profiles (these are the real Wi-Fi names).
fn wifi_profiles() -> Vec<String> {
    let mut names = Vec::new();
    unsafe {
        let mut version = 0u32;
        let mut handle: HANDLE = null_mut();
        if WlanOpenHandle(2, null(), &mut version, &mut handle) != 0 {
            return names;
        }
        let mut ifaces: *mut WLAN_INTERFACE_INFO_LIST = null_mut();
        if WlanEnumInterfaces(handle, null(), &mut ifaces) == 0 {
            let list = std::slice::from_raw_parts((*ifaces).InterfaceInfo.as_ptr(), (*ifaces).dwNumberOfItems as usize);
            for iface in list {
                let mut profiles: *mut WLAN_PROFILE_INFO_LIST = null_mut();
                if WlanGetProfileList(handle, &iface.InterfaceGuid, null(), &mut profiles) == 0 {
                    let items =
                        std::slice::from_raw_parts((*profiles).ProfileInfo.as_ptr(), (*profiles).dwNumberOfItems as usize);
                    names.extend(items.iter().map(|p| wstr(p.strProfileName.as_ptr())));
                    WlanFreeMemory(profiles as *const c_void);
                }
            }
            WlanFreeMemory(ifaces as *const c_void);
        }
        WlanCloseHandle(handle, null());
    }
    names
}

/// "HomeWiFi 10" -> "HomeWiFi" when "HomeWiFi" is a saved Wi-Fi and "HomeWiFi 10" isn't.
fn real_wifi_name(windows_name: &str) -> String {
    let profiles = wifi_profiles();
    if profiles.iter().any(|p| p == windows_name) {
        return windows_name.to_string();
    }
    if let Some((base, number)) = windows_name.rsplit_once(' ') {
        if !number.is_empty() && number.chars().all(|c| c.is_ascii_digit()) && profiles.iter().any(|p| p == base) {
            return base.to_string();
        }
    }
    windows_name.to_string()
}

thread_local! {
    // (Windows' name, cleaned name): only look the profiles up again when it changes.
    static CLEANED: RefCell<(String, String)> = const { RefCell::new((String::new(), String::new())) };
}

thread_local! {
    // (adapter id, network name, when looked up): the name only changes with the network.
    static NAME: RefCell<(String, String, Option<Instant>)> = const { RefCell::new((String::new(), String::new(), None)) };
}
const NAME_REFRESH: Duration = Duration::from_secs(60);

pub fn current() -> Option<Lan> {
    let (kind, guid, gateway, link_mbps) = active_adapter()?;
    let mut name = NAME.with(|n| {
        let mut n = n.borrow_mut();
        if n.0 != guid || n.2.is_none_or(|t| t.elapsed() > NAME_REFRESH) {
            *n = (guid.clone(), network_name(&guid).unwrap_or_default(), Some(Instant::now()));
        }
        n.1.clone()
    });
    if kind == "Wi-Fi" && !name.is_empty() {
        name = CLEANED.with(|c| {
            let mut c = c.borrow_mut();
            if c.0 != name {
                *c = (name.clone(), real_wifi_name(&name));
            }
            c.1.clone()
        });
    }
    let wifi = kind == "Wi-Fi";
    let signal = if wifi { wifi_rssi() } else { None };
    let channel = if wifi { wifi_channel() } else { None };
    Some(Lan { kind, name, signal, gateway, channel, link_mbps })
}

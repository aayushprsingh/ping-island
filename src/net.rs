// The network adapters, looked up once for everyone who needs them. Asking Windows for the
// list is by far the most work this app does, so one answer is shared until Windows says
// that something changed (or it's a few seconds old, for what Windows doesn't tell).

use super::*;
use std::sync::Arc;
use windows_sys::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetIfEntry2, GetIfTable2, NotifyIpInterfaceChange, NotifyRouteChange2, NotifyUnicastIpAddressChange,
    GAA_FLAG_INCLUDE_GATEWAYS, MIB_IF_ROW2, MIB_IF_TABLE2, MIB_IPFORWARD_ROW2, MIB_IPINTERFACE_ROW, MIB_UNICASTIPADDRESS_ROW,
};

const OLD_S: u64 = 5;
const CARDS_OLD_S: u64 = 60;

static CHANGES: AtomicU32 = AtomicU32::new(0); // counts what Windows reported

unsafe extern "system" fn on_interface(_: *const c_void, _: *const MIB_IPINTERFACE_ROW, _: i32) {
    CHANGES.fetch_add(1, Relaxed);
}
unsafe extern "system" fn on_address(_: *const c_void, _: *const MIB_UNICASTIPADDRESS_ROW, _: i32) {
    CHANGES.fetch_add(1, Relaxed);
}
unsafe extern "system" fn on_route(_: *const c_void, _: *const MIB_IPFORWARD_ROW2, _: i32) {
    CHANGES.fetch_add(1, Relaxed);
}

/// Goes up each time Windows reports a change in adapters, addresses or routes.
pub fn changes() -> u32 {
    told();
    CHANGES.load(Relaxed)
}

/// Whether Windows tells us about changes. If it won't, nothing is shared.
fn told() -> bool {
    static TOLD: OnceLock<bool> = OnceLock::new();
    *TOLD.get_or_init(|| unsafe {
        let mut h = [null_mut(); 3]; // stay for as long as the app runs
        NotifyIpInterfaceChange(0, Some(on_interface), null(), 0, &mut h[0]) == 0
            && NotifyUnicastIpAddressChange(0, Some(on_address), null(), 0, &mut h[1]) == 0
            && NotifyRouteChange2(0, Some(on_route), null(), 0, &mut h[2]) == 0
    })
}

/// Something looked up before, for how long it's good.
struct Kept<T> {
    value: T,
    at: Instant,
    change: u32,
}
impl<T> Kept<T> {
    fn good(&self, secs: u64, change: u32) -> bool {
        self.change == change && self.at.elapsed().as_secs() < secs
    }
}

/// Windows' list of adapters. (The entries point into this same memory.)
pub struct Adapters(Vec<u64>);

impl Adapters {
    /// Those that are up and have an address, without loopback (24) and system tunnels
    /// like Teredo (131).
    pub fn up(&self) -> impl Iterator<Item = &IP_ADAPTER_ADDRESSES_LH> {
        let first = if self.0.is_empty() { null() } else { self.0.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH };
        std::iter::successors(unsafe { first.as_ref() }, |a| unsafe { (a.Next as *const IP_ADAPTER_ADDRESSES_LH).as_ref() })
            .filter(|a| a.OperStatus == IfOperStatusUp && a.IfType != 24 && a.IfType != 131 && !a.FirstUnicastAddress.is_null())
    }
}

fn look() -> Adapters {
    let flags = GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST;
    let mut size: u32 = 32 * 1024;
    for _ in 0..3 {
        let mut buf = vec![0u64; size as usize / 8 + 1];
        match unsafe { GetAdaptersAddresses(0, flags, null(), buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH, &mut size) } {
            0 => return Adapters(buf),
            ERROR_BUFFER_OVERFLOW => continue,
            _ => break,
        }
    }
    Adapters(Vec::new())
}

/// The adapters now. `fresh` always asks Windows (the kill switch, while it's on).
pub fn adapters(fresh: bool) -> Arc<Adapters> {
    static LAST: Mutex<Option<Kept<Arc<Adapters>>>> = Mutex::new(None);
    let told = told();
    let mut last = LAST.lock().unwrap();
    // Read before looking: a change during the look makes this answer old at once.
    let change = CHANGES.load(Relaxed);
    if let Some(k) = last.as_ref().filter(|k| told && !fresh && k.good(OLD_S, change)) {
        return k.value.clone();
    }
    let value = Arc::new(look());
    // (A failed look isn't kept: the next one tries again.)
    *last = (!value.0.is_empty()).then(|| Kept { value: value.clone(), at: Instant::now(), change });
    value
}

/// What the real network adapters (Wi-Fi, Ethernet...) counted since the PC started: (LUID,
/// bytes received, bytes sent). Virtual and filter adapters are skipped so VPN traffic
/// isn't counted twice. Ones without a connection now are in it too: they keep their count.
pub fn counters() -> Option<Vec<(u64, u64, u64)>> {
    static CARDS: Mutex<Option<Kept<Vec<u64>>>> = Mutex::new(None); // the real ones' LUIDs
    let told = told();
    let count = |r: &MIB_IF_ROW2| (unsafe { r.InterfaceLuid.Value }, r.InOctets, r.OutOctets);
    let mut cards = CARDS.lock().unwrap();
    let change = CHANGES.load(Relaxed);
    if let Some(k) = cards.as_ref().filter(|k| told && k.good(CARDS_OLD_S, change)) {
        if let Some(list) = k.value.iter().map(|&luid| Some(count(&row(luid)?))).collect() {
            return Some(list);
        }
    }
    let list: Vec<_> = real_cards()?.iter().map(count).collect();
    *cards = Some(Kept { value: list.iter().map(|c| c.0).collect(), at: Instant::now(), change });
    Some(list)
}

pub fn total(list: &[(u64, u64, u64)]) -> (u64, u64) {
    list.iter().fold((0, 0), |t, c| (t.0 + c.1, t.1 + c.2))
}

/// Turns the counters into bytes moved since the last look, per adapter: one that goes
/// away and comes back carries on where it was, instead of counting everything again.
pub struct Meter(std::collections::HashMap<u64, (u64, u64)>);

impl Meter {
    pub fn new(list: &[(u64, u64, u64)]) -> Self {
        Self(list.iter().map(|&(id, d, u)| (id, (d, u))).collect())
    }
    pub fn step(&mut self, list: &[(u64, u64, u64)]) -> (u64, u64) {
        list.iter().fold((0, 0), |sum, &(id, d, u)| {
            let (d0, u0) = self.0.insert(id, (d, u)).unwrap_or((0, 0));
            // Lower than before: the adapter started counting from zero again.
            let part = |now: u64, before: u64| if now >= before { now - before } else { now };
            (sum.0 + part(d, d0), sum.1 + part(u, u0))
        })
    }
}

/// One adapter's counters: far less work than the whole table.
fn row(luid: u64) -> Option<MIB_IF_ROW2> {
    unsafe {
        let mut r: MIB_IF_ROW2 = zeroed();
        r.InterfaceLuid.Value = luid;
        (GetIfEntry2(&mut r) == 0).then_some(r)
    }
}

fn real_cards() -> Option<Vec<MIB_IF_ROW2>> {
    unsafe {
        let mut table: *mut MIB_IF_TABLE2 = null_mut();
        if GetIfTable2(&mut table) != 0 {
            return None;
        }
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize);
        let real = |r: &&MIB_IF_ROW2| {
            let bits = r.InterfaceAndOperStatusFlags._bitfield;
            let (hardware, filter) = (bits & 1 != 0, bits & 2 != 0);
            hardware && !filter && r.Type != 24
        };
        let list = rows.iter().filter(real).copied().collect();
        FreeMibTable(table as *const c_void);
        Some(list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_look_is_shared_until_something_changes() {
        let k = |change, ago| Kept { value: (), at: Instant::now() - Duration::from_secs(ago), change };
        assert!(k(3, 0).good(5, 3));
        assert!(!k(3, 0).good(5, 4)); // Windows reported something
        assert!(!k(3, 6).good(5, 3)); // too old
    }

    #[test]
    fn a_reconnect_counts_nothing_twice() {
        let mut m = Meter::new(&[(1, 5000, 500)]);
        assert_eq!(m.step(&[(1, 5100, 510)]), (100, 10));
        assert_eq!(m.step(&[]), (0, 0)); // gone
        assert_eq!(m.step(&[(1, 5150, 510)]), (50, 0)); // and back
        assert_eq!(m.step(&[(1, 5150, 510), (2, 30, 3)]), (30, 3)); // a new one
        assert_eq!(m.step(&[(1, 20, 2), (2, 30, 3)]), (20, 2)); // starts from zero
    }

    #[test]
    fn single_adapters_add_up_to_the_table() {
        // The same adapters read both ways. Bytes may arrive in between, never disappear.
        let Some(table) = real_cards() else { return };
        for t in &table {
            let r = row(unsafe { t.InterfaceLuid.Value }).unwrap();
            assert!(r.InOctets >= t.InOctets && r.OutOctets >= t.OutOctets && r.Type == t.Type);
        }
    }

    #[test]
    fn fresh_and_shared_see_the_same() {
        let names = |a: Arc<Adapters>| a.up().map(|a| unsafe { a.Luid.Value }).collect::<Vec<_>>();
        assert_eq!(names(adapters(true)), names(adapters(false)));
    }
}

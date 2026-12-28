// Update check: is there a newer release on GitHub? Off by default, as it contacts github.com.
// It only tells: nothing is downloaded or installed, the button opens the release page.
//
// The address of the latest release forwards to ".../releases/tag/v1.2.3", so reading where it
// points is enough. (GitHub's API has a limit per IP address, which a shared VPN address
// uses up quickly.)

use super::*;
use windows_sys::Win32::Networking::WinHttp::{
    WinHttpQueryHeaders, WinHttpSetOption, WINHTTP_DISABLE_REDIRECTS, WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_QUERY_LOCATION,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;

const HOST: &str = "github.com";
const LATEST: &str = "/afragerami/ping-island/releases/latest";
const MINE: &str = env!("CARGO_PKG_VERSION");
const FIRST_AFTER_S: u64 = 60; // not in the rush of starting up
const EVERY_S: u64 = 24 * 3600;
const RETRY_S: u64 = 3600;

#[derive(Clone, PartialEq)]
enum State {
    Unknown,
    Checking,
    Failed,
    Newest,
    Newer(String), // "1.0.3"
}
static STATE: Mutex<State> = Mutex::new(State::Unknown);

/// Checks once a day while it's switched on; right away when it gets switched on.
pub fn update_loop() {
    std::thread::sleep(Duration::from_secs(FIRST_AFTER_S));
    let mut next = Instant::now();
    loop {
        if !CONFIG.lock().unwrap().check_updates {
            next = Instant::now();
        } else if Instant::now() >= next && !VPN_DROPPED.load(Relaxed) {
            let ok = check();
            next = Instant::now() + Duration::from_secs(if ok { EVERY_S } else { RETRY_S });
            if ok {
                tell();
            }
        }
        std::thread::sleep(Duration::from_secs(3));
    }
}

/// The "Check updates" button.
pub fn check_now() {
    if *STATE.lock().unwrap() != State::Checking {
        std::thread::spawn(check);
    }
}

/// Asks GitHub and keeps the answer; false if there was none.
fn check() -> bool {
    let before = std::mem::replace(&mut *STATE.lock().unwrap(), State::Checking);
    redraw();
    let found = latest();
    *STATE.lock().unwrap() = match &found {
        Some(v) if parts(v) > parts(MINE) => State::Newer(v.clone()),
        Some(_) => State::Newest,
        None if matches!(before, State::Newer(_)) => before, // still true
        None => State::Failed,
    };
    redraw();
    found.is_some()
}

fn redraw() {
    unsafe { PostMessageW(MAIN_HWND.load(Relaxed) as HWND, WM_APP_UPDATE, 0, 0) };
}

/// A card about a new version, once per version. It stays until clicked, as it won't come back.
fn tell() {
    let Some(v) = newer() else { return };
    {
        let mut cfg = CONFIG.lock().unwrap();
        if cfg.update_told == v {
            return;
        }
        cfg.update_told = v.clone();
        save_config(&cfg);
    }
    push_alert(Alert {
        title: format!("Ping Island {v} is out"),
        text: format!("You have {MINE}."),
        color: GOOD,
        button: Some("See update"),
        sticky: true,
    });
}

/// The newer version, if there is one.
pub fn newer() -> Option<String> {
    match &*STATE.lock().unwrap() {
        State::Newer(v) => Some(v.clone()),
        _ => None,
    }
}

/// The text on the settings card.
pub fn status() -> String {
    match &*STATE.lock().unwrap() {
        State::Unknown => "Not checked yet".into(),
        State::Checking => "Checking...".into(),
        State::Failed => "Couldn't reach GitHub".into(),
        State::Newest => "This is the newest version".into(),
        State::Newer(_) => format!("You have {MINE}"),
    }
}

/// Opens the release page in the browser. Through Explorer, so that the browser doesn't start
/// as administrator when Ping Island runs as one.
pub fn open_page() {
    let url = format!("https://{HOST}{LATEST}");
    unsafe { ShellExecuteW(null_mut(), wide("open").as_ptr(), wide("explorer.exe").as_ptr(), wide(&url).as_ptr(), null(), SW_SHOWNORMAL) };
}

/// "https://github.com/.../releases/tag/v1.0.3" -> "1.0.3"
fn version_in(url: &str) -> Option<String> {
    let v = url.rsplit_once("/releases/tag/v")?.1;
    parts(v).map(|p| format!("{}.{}.{}", p[0], p[1], p[2]))
}

/// "1.0.10" as numbers, so that it's newer than 1.0.9. None if it isn't a version.
fn parts(v: &str) -> Option<[u32; 3]> {
    let mut it = v.split('.').map(|n| n.parse::<u32>().ok());
    let all = [it.next()??, it.next()??, it.next()??];
    it.next().is_none().then_some(all)
}

/// The version of the latest release: asks for its address, without following it.
fn latest() -> Option<String> {
    unsafe {
        let session = WinHttpOpen(wide("PingIsland").as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, null(), null(), 0);
        if session.is_null() {
            return None;
        }
        WinHttpSetTimeouts(session, 5000, 5000, 5000, 5000);
        let conn = WinHttpConnect(session, wide(HOST).as_ptr(), 443, 0);
        let req = if conn.is_null() {
            null_mut()
        } else {
            WinHttpOpenRequest(conn, wide("HEAD").as_ptr(), wide(LATEST).as_ptr(), null(), null(), null(), WINHTTP_FLAG_SECURE)
        };
        let mut url = None;
        if !req.is_null() {
            let off = WINHTTP_DISABLE_REDIRECTS;
            WinHttpSetOption(req, WINHTTP_OPTION_DISABLE_FEATURE, &off as *const u32 as *const c_void, 4);
            let mut text = [0u16; 512];
            let mut len = std::mem::size_of_val(&text) as u32; // in bytes
            if WinHttpSendRequest(req, null(), 0, null(), 0, 0, 0) != 0
                && WinHttpReceiveResponse(req, null_mut()) != 0
                && WinHttpQueryHeaders(req, WINHTTP_QUERY_LOCATION, null(), text.as_mut_ptr() as *mut c_void, &mut len, null_mut()) != 0
            {
                url = Some(String::from_utf16_lossy(&text[..len as usize / 2]));
            }
        }
        for h in [req, conn, session] {
            if !h.is_null() {
                WinHttpCloseHandle(h);
            }
        }
        version_in(&url?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_version() {
        let at = |end: &str| version_in(&format!("https://github.com/a/b/releases{end}"));
        assert_eq!(at("/tag/v1.0.10").as_deref(), Some("1.0.10"));
        for odd in ["", "/tag/1.0.1", "/tag/v1.0", "/tag/v1.0.1-beta", "/tag/v1.0.1.2", "/tag/v"] {
            assert_eq!(at(odd), None, "{odd}");
        }
    }

    #[test]
    fn compares_as_numbers() {
        assert!(parts("1.0.10") > parts("1.0.9"));
        assert!(parts("1.1.0") > parts("1.0.99"));
        assert!(parts("2.0.0") > parts("1.9.9"));
        assert!(parts(MINE).is_some() && parts("1.0.2") <= parts("1.0.2"));
    }
}

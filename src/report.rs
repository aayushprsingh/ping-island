// "Save report": outages, speed tests, VPN locations and the week's ping by hour in one .csv file,
// to open in Excel or send to the internet provider.

use super::*;

fn field(s: &str) -> String {
    if s.contains([',', '"', '\n']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s.to_string() }
}

fn row(cells: &[String]) -> String {
    cells.iter().map(|c| field(c)).collect::<Vec<_>>().join(",") + "\r\n"
}

fn head(names: &str) -> String {
    format!("{names}\r\n")
}

pub fn text() -> String {
    let mut out = String::from("\u{FEFF}"); // so Excel reads it as UTF-8
    out += &row(&["Ping Widget report".into(), outage::stamp(outage::now())]);
    out += "\r\nOUTAGES\r\n";
    out += &head("Started,Ended,Seconds,What,Details");
    for e in outage::EVENTS.lock().unwrap().iter() {
        let (end, secs) = match e.end {
            Some(end) => (outage::stamp(end), end.saturating_sub(e.start).to_string()),
            None => ("still going".into(), String::new()),
        };
        out += &row(&[outage::stamp(e.start), end, secs, e.kind.name().into(), e.detail.clone()]);
    }
    out += "\r\nSPEED TESTS\r\n";
    out += &head("When,Download Mbps,Upload Mbps,Ping ms,Ping while downloading ms,Ping while uploading ms,Jitter ms,Loss %,Server,VPN,Connections,Length");
    let n = |v: Option<f64>| v.map_or(String::new(), |v| format!("{v:.1}"));
    for e in speedtest::RESULTS.lock().unwrap().iter().rev() {
        out += &row(&[
            e.when.clone(),
            format!("{:.2}", e.down / 1e6),
            format!("{:.2}", e.up / 1e6),
            format!("{:.0}", e.idle_ms),
            n(e.load_down_ms),
            n(e.load_up_ms),
            n(e.jitter_ms),
            n(e.loss),
            e.server.clone(),
            e.vpn.clone(),
            speedtest::mode_name(e.single).into(),
            speedtest::length_name(e.quick).into(),
        ]);
    }
    let host = CONFIG.lock().unwrap().host.clone();
    out += "\r\nVPN LOCATIONS\r\n";
    out += &head("VPN,Location,Protocol,Network,Average ping ms,Lost %,Download Mbps,Upload Mbps,Speed tests");
    for r in vpnlog::rows() {
        out += &row(&r);
    }
    out += &format!("\r\nPING BY HOUR (last 7 days; {})\r\n", field(&host));
    out += &head("Hour,Average ms,Lost %");
    for (hour, s) in day::hours(7) {
        out += &row(&[format!("{hour}:00"), s.avg().map_or(String::new(), |a| a.to_string()), s.loss().to_string()]);
    }
    out
}

/// Asks where to save, then writes it.
pub unsafe fn save() {
    use windows_sys::Win32::UI::Controls::Dialogs::*;
    let mut file = [0u16; 1024];
    let name = wide(&format!("ping-report-{}.csv", &outage::stamp(outage::now())[..10]));
    file[..name.len()].copy_from_slice(&name);
    let (filter, ext, title) = (wide("Table for Excel (*.csv)\0*.csv\0"), wide("csv"), wide("Save report"));
    let mut ofn: OPENFILENAMEW = zeroed();
    ofn.lStructSize = size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = SETTINGS_HWND.load(Relaxed);
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrDefExt = ext.as_ptr();
    ofn.lpstrFile = file.as_mut_ptr();
    ofn.nMaxFile = file.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR | OFN_HIDEREADONLY;
    if GetSaveFileNameW(&mut ofn) == 0 {
        return; // cancelled
    }
    let len = file.iter().position(|&c| c == 0).unwrap_or(file.len());
    if std::fs::write(String::from_utf16_lossy(&file[..len]), text()).is_err() {
        alert("Report not saved".into(), "Windows wouldn't write the file there.".into(), BAD);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn quotes() {
        assert_eq!(super::row(&["a".into(), "b, \"c\"".into()]), "a,\"b, \"\"c\"\"\"\r\n");
    }
}

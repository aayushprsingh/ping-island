// The last 7 days in short: for the card on Mondays and the one on the Outages tab.

use super::*;
use outage::Kind;

/// How often it dropped and was slow, and the cause found most often.
fn events() -> (usize, usize, Option<String>) {
    let since = outage::now().saturating_sub(7 * 86400);
    let list = outage::EVENTS.lock().unwrap();
    let week: Vec<&outage::Event> = list.iter().filter(|e| e.start >= since).collect();
    let slow = week.iter().filter(|e| e.kind == Kind::Slow).count();
    // (a VPN switched off on purpose isn't a drop)
    let drops = week.iter().filter(|e| e.kind != Kind::Slow && !e.detail.contains("on purpose")).count();
    let mut causes: Vec<(&str, u32)> = Vec::new();
    for c in week.iter().filter_map(|e| outage::cause(e)).filter(|c| !c.starts_with("Passed")) {
        match causes.iter_mut().find(|(n, _)| *n == c) {
            Some(x) => x.1 += 1,
            None => causes.push((c, 1)),
        }
    }
    (drops, slow, causes.into_iter().max_by_key(|c| c.1).map(|c| c.0.to_string()))
}

fn times(n: usize, one: &str) -> String {
    match n {
        0 => format!("no {one}s"),
        1 => format!("1 {one}"),
        n => format!("{n} {one}s"),
    }
}

/// "2 drops, 14 slow spells, average ping 112 ms, slowest around 09:00"; None without pings.
pub fn card_text() -> Option<String> {
    let avg = day::week_total().avg()?;
    let (drops, slow, _) = events();
    let mut t = format!("{}, {}, average ping {avg} ms", times(drops, "drop"), times(slow, "slow spell"));
    if let Some((h, _)) = day::week_worst_hour() {
        t += &format!(", slowest around {h}");
    }
    Some(t[..1].to_uppercase() + &t[1..])
}

/// The card in settings: (title, text).
pub fn card() -> (String, String) {
    let t = day::week_total();
    let Some(avg) = t.avg() else { return ("Your week".into(), "No pings yet".into()) };
    let title = format!("Your week  \u{00B7}  average ping {avg} ms, {}% lost", t.loss());
    let mut parts = Vec::new();
    if let Some((h, ms)) = day::week_worst_hour() {
        parts.push(format!("Slowest around {h} ({ms} ms)"));
    }
    if let Some(c) = events().2 {
        parts.push(format!("Usual cause: {c}"));
    }
    if parts.is_empty() {
        parts.push("The slowest hour shows after a few hours".into());
    }
    (title, parts.join("  \u{00B7}  "))
}

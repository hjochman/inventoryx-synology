// InventoryX for Synology — one line per event on stderr, which the container manager shows
// as the container log. GPL-3.0-or-later.

/// `2026-12-27T17:12:53Z message`
pub fn info(msg: &str) {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    eprintln!("{} inventoryx: {msg}", crate::api::iso_utc(now));
}

/// `12.3 GB`, decimal like the page.
pub fn size(bytes: u64) -> String {
    let units = ["B", "kB", "MB", "GB", "TB", "PB"];
    let (mut v, mut u) = (bytes as f64, 0);
    while v >= 1000.0 && u < units.len() - 1 { v /= 1000.0; u += 1; }
    if u == 0 { format!("{bytes} B") } else { format!("{v:.1} {}", units[u]) }
}

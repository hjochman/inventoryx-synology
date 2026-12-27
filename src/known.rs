// InventoryX — external drives seen before.
//
// A drive that is unplugged stays on the page, grey, with its last scan still readable.
// `drives.json` in the data folder holds one entry per drive; the key is the mount name
// (`ext:volumeSATA1/satashare1-1`), the rest is what was last seen there.
// GPL-3.0-or-later.

use serde_json::{json, Value};
use std::io::Write;
use std::path::Path;

pub const FILE_NAME: &str = "drives.json";

/// Seen again after this many seconds updates the saved time even if nothing else changed,
/// so the file is not rewritten on every page load.
const REFRESH_SECS: u64 = 3600;

#[derive(Clone, Debug, PartialEq)]
pub struct Known {
    pub id: String,
    pub label: String,
    pub detail: String,
    pub total: u64,
    /// Unix seconds.
    pub last_seen: u64,
}

pub fn load(dir: &Path) -> Vec<Known> {
    let path = dir.join(FILE_NAME);
    if !crate::persist::trusted(&path) { return Vec::new(); }
    let Ok(text) = std::fs::read(&path) else { return Vec::new() };
    let Ok(v) = serde_json::from_slice::<Value>(&text) else { return Vec::new() };
    v["drives"].as_array().into_iter().flatten().filter_map(|d| Some(Known {
        id: d["id"].as_str()?.to_string(),
        label: d["label"].as_str()?.to_string(),
        detail: d["detail"].as_str().unwrap_or("").to_string(),
        total: d["total"].as_u64().unwrap_or(0),
        last_seen: d["last_seen"].as_u64().unwrap_or(0),
    })).collect()
}

/// Writes the list next to the final name first and renames it, so a crash leaves the old file.
pub fn save(dir: &Path, known: &[Known]) -> std::io::Result<()> {
    if !dir.is_dir() { std::fs::create_dir(dir)?; }
    let drives: Vec<Value> = known.iter().map(|k| json!({
        "id": k.id, "label": k.label, "detail": k.detail, "total": k.total, "last_seen": k.last_seen,
    })).collect();
    let tmp = dir.join(format!("{FILE_NAME}.tmp"));
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
    f.write_all(json!({ "drives": drives }).to_string().as_bytes())?;
    f.sync_all()?;
    std::fs::rename(tmp, dir.join(FILE_NAME))
}

/// Merges the drives connected now into the remembered ones. A drive that does not answer
/// (size 0) keeps what was known. The flag says whether the list changed and must be saved.
pub fn update(mut known: Vec<Known>, connected: &[Known], now: u64) -> (Vec<Known>, bool) {
    let mut dirty = false;
    for c in connected.iter().filter(|c| c.total > 0) {
        match known.iter_mut().find(|k| k.id == c.id) {
            Some(k) => {
                let changed = k.label != c.label || k.detail != c.detail || k.total != c.total;
                if changed || now.saturating_sub(k.last_seen) >= REFRESH_SECS {
                    *k = Known { last_seen: now, ..c.clone() };
                    dirty = true;
                }
            }
            None => {
                known.push(Known { last_seen: now, ..c.clone() });
                dirty = true;
            }
        }
    }
    known.sort_by(|a, b| a.id.cmp(&b.id));
    (known, dirty)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::testutil::fixture;

    fn drive(id: &str, total: u64) -> Known {
        Known { id: id.into(), label: format!("label {id}"), detail: "ext4".into(), total, last_seen: 0 }
    }

    #[test]
    fn remembers_new_drives_and_keeps_those_that_are_gone() {
        let (k, dirty) = update(Vec::new(), &[drive("ext:b", 10), drive("ext:a", 20)], 100);
        assert!(dirty);
        assert_eq!(k.iter().map(|d| (d.id.as_str(), d.last_seen)).collect::<Vec<_>>(), [("ext:a", 100), ("ext:b", 100)]);
        // b is unplugged: it stays, with the time it was last seen
        let (k, dirty) = update(k, &[drive("ext:a", 20)], 150);
        assert!(!dirty);
        assert_eq!(k.len(), 2);
        assert_eq!(k.iter().find(|d| d.id == "ext:b").unwrap().last_seen, 100);
    }

    #[test]
    fn writes_again_only_on_change_or_after_an_hour() {
        let (k, _) = update(Vec::new(), &[drive("ext:a", 20)], 1000);
        assert!(!update(k.clone(), &[drive("ext:a", 20)], 1000 + REFRESH_SECS - 1).1);
        let (k2, dirty) = update(k.clone(), &[drive("ext:a", 20)], 1000 + REFRESH_SECS);
        assert!(dirty && k2[0].last_seen == 1000 + REFRESH_SECS);
        let (k3, dirty) = update(k, &[drive("ext:a", 30)], 1001);
        assert!(dirty && k3[0].total == 30);
    }

    #[test]
    fn a_drive_that_does_not_answer_changes_nothing() {
        let (k, _) = update(Vec::new(), &[drive("ext:a", 20)], 100);
        let (k, dirty) = update(k, &[drive("ext:a", 0), drive("ext:new", 0)], 9_999_999);
        assert!(!dirty);
        assert_eq!(k.len(), 1);
        assert_eq!((k[0].total, k[0].last_seen), (20, 100));
    }

    #[test]
    fn saves_and_loads_and_ignores_bad_files() {
        let dir = fixture("known");
        assert!(load(&dir).is_empty());
        let (k, _) = update(Vec::new(), &[drive("ext:a", 20), drive("ext:b", 10)], 5);
        save(&dir, &k).unwrap();
        assert_eq!(load(&dir), k);
        assert!(!dir.join(format!("{FILE_NAME}.tmp")).exists());
        save(&dir, &k[..1]).unwrap();
        assert_eq!(load(&dir).len(), 1);
        std::fs::write(dir.join(FILE_NAME), "{ not json").unwrap();
        assert!(load(&dir).is_empty());
        std::fs::write(dir.join(FILE_NAME), r#"{"drives":[{"id":"ext:x"},{"label":"no id"}]}"#).unwrap();
        assert!(load(&dir).is_empty(), "entries without id and label are dropped");
        use std::os::unix::fs::PermissionsExt;
        save(&dir, &k).unwrap();
        std::fs::set_permissions(dir.join(FILE_NAME), std::fs::Permissions::from_mode(0o666)).unwrap();
        assert!(load(&dir).is_empty(), "a file others could write is not trusted");
        assert!(save(&dir.join("missing/deeper"), &k).is_err());
    }
}

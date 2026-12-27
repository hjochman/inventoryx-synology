// InventoryX — saving the index to disk and loading it back.
//
// Saved scans let the page open straight into a result after a reboot or a restart of the
// program, and keep the result of a drive that is not connected right now. There is one
// file per finished scan (the name holds the target's hash and the finish time), so a scan
// never replaces another result. The files are the program's own; each is created or
// overwritten in place and marked complete only after everything has been written, so a
// crash halfway leaves a file that is ignored, never a wrong one.
// GPL-3.0-or-later.

use crate::index::*;
use crate::kinds::KindTable;
use std::io::Write;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

const MAGIC: &[u8; 8] = b"IXINDEX\0";
const VERSION: u32 = 3;
const HEADER: usize = 40;
const VALID_AT: u64 = 8;
/// Header flags in the spare bytes after the "complete" marker.
const PINNED_AT: u64 = 9;
const SYSTEM_AT: u64 = 10;
/// A file that cannot be read is only removed once it is this old (a save may be in progress).
const DAMAGED_AGE: Duration = Duration::from_secs(3600);

/// What a saved scan says about itself, for the list of targets.
#[derive(Clone, Debug, PartialEq)]
pub struct Saved {
    pub target: String,
    pub label: String,
    pub finished_ms: u64,
    pub physical: u64,
    pub files: u64,
    /// Never removed by `rotate`.
    pub pinned: bool,
    /// The scan included the Synology system folders.
    pub system: bool,
    /// Size of the file.
    pub bytes: u64,
}

/// What `rotate` did.
#[derive(Debug, Default, PartialEq)]
pub struct Rotated {
    /// Old unpinned scans removed.
    pub old: usize,
    /// Unreadable files removed.
    pub damaged: usize,
    /// Pinned scans that were kept.
    pub kept_pinned: usize,
}

/// The start of every file name of one target. The name is a hash, so no target id can name another folder.
fn name_prefix(target: &str) -> String { format!("scan-{:016x}", checksum(target.as_bytes())) }

/// The file of a scan finished at `finished_ms`.
pub fn file_name(target: &str, finished_ms: u64) -> String { format!("{}-{finished_ms}.ixindex", name_prefix(target)) }

/// The name scans had before there were several per target.
fn legacy_file_name(target: &str) -> String { format!("{}.ixindex", name_prefix(target)) }

/// Whether `name` is a file name of `target`: the legacy name or one with a finish time.
fn belongs_to(name: &str, target: &str) -> bool {
    let Some(rest) = name.strip_prefix(&name_prefix(target)) else { return false };
    let Some(rest) = rest.strip_suffix(".ixindex") else { return false };
    rest.is_empty() || rest.strip_prefix('-').map_or(false, |d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
}

fn checksum(bytes: &[u8]) -> u64 {
    // FNV-1a, eight bytes at a time: enough to catch truncation and corruption.
    let mut h: u64 = 0xcbf29ce484222325;
    let mut chunks = bytes.chunks_exact(8);
    for c in &mut chunks {
        h = (h ^ u64::from_le_bytes(c.try_into().unwrap())).wrapping_mul(0x100000001b3);
    }
    for &b in chunks.remainder() { h = (h ^ b as u64).wrapping_mul(0x100000001b3); }
    h
}

fn put(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
    out.extend_from_slice(bytes);
}

struct Reader<'a> { buf: &'a [u8], at: usize }

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(n)?;
        let s = self.buf.get(self.at..end)?;
        self.at = end;
        Some(s)
    }
    fn u64(&mut self) -> Option<u64> { Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?)) }
    fn bytes(&mut self) -> Option<&'a [u8]> {
        let n = usize::try_from(self.u64()?).ok()?;
        self.take(n)
    }
    fn string(&mut self) -> Option<String> { String::from_utf8(self.bytes()?.to_vec()).ok() }
}

fn finished_ms(ix: &Index) -> u64 { ix.finished.duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0) }

fn encode(ix: &Index, target: &str, pinned: bool, system: bool) -> Vec<u8> {
    let node_bytes = ix.nodes.len() * std::mem::size_of::<Node>();
    let mut p = Vec::with_capacity(node_bytes + ix.names.len() + 4096);
    put(&mut p, target.as_bytes());
    put(&mut p, ix.label.as_bytes());
    // Read by `peek` from the first bytes, without loading the index.
    let finished = finished_ms(ix);
    for v in [finished, ix.nodes[0].physical, ix.nodes[0].files as u64] { p.extend_from_slice(&v.to_le_bytes()); }
    put(&mut p, &ix.display_root);
    p.extend_from_slice(&(ix.sources.len() as u64).to_le_bytes());
    for s in &ix.sources {
        put(&mut p, s.label.as_bytes());
        put(&mut p, &s.path);
    }
    let kinds = ix.kinds.names();
    p.extend_from_slice(&(kinds.len() as u64).to_le_bytes());
    for k in &kinds { put(&mut p, k.as_bytes()); }
    for v in [ix.unreadable as u64, finished, ix.duration.as_millis() as u64, ix.fs_total, ix.fs_free] {
        p.extend_from_slice(&v.to_le_bytes());
    }
    // Node is plain integers with no hidden padding (see index.rs), so its memory is its
    // file format. The header records its size; another layout is refused on load.
    let raw = unsafe { std::slice::from_raw_parts(ix.nodes.as_ptr() as *const u8, node_bytes) };
    put(&mut p, raw);
    put(&mut p, &ix.names);
    // The link table is plain integers too (see `LinkRec`).
    let link_bytes = ix.links.len() * std::mem::size_of::<LinkRec>();
    put(&mut p, unsafe { std::slice::from_raw_parts(ix.links.as_ptr() as *const u8, link_bytes) });

    let mut out = Vec::with_capacity(HEADER + p.len());
    out.extend_from_slice(MAGIC);
    // byte 8: 1 once the file is complete, byte 9: pinned, byte 10: scanned with the system folders
    out.extend_from_slice(&[0, pinned as u8, system as u8, 0, 0, 0, 0, 0]);
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&(std::mem::size_of::<Node>() as u32).to_le_bytes());
    out.extend_from_slice(&checksum(&p).to_le_bytes());
    out.extend_from_slice(&(p.len() as u64).to_le_bytes());
    out.extend_from_slice(&p);
    out
}

/// Writes the index to `dir`, creating that one folder if needed (never its parents). A scan
/// of the same target and finish time is overwritten and stays pinned if it was.
pub fn save(dir: &Path, ix: &Index, target: &str, system: bool) -> std::io::Result<PathBuf> {
    if !dir.is_dir() { std::fs::create_dir(dir)?; }
    let finished = finished_ms(ix);
    let path = dir.join(file_name(target, finished));
    // The same scan may still sit under the legacy name; it moves to the new one.
    let legacy = dir.join(legacy_file_name(target));
    let same = |p: &Path| peek(p).filter(|s| s.target == target && s.finished_ms == finished);
    let old_legacy = same(&legacy);
    let pinned = same(&path).map_or(false, |s| s.pinned) || old_legacy.as_ref().map_or(false, |s| s.pinned);
    let bytes = encode(ix, target, pinned, system);
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&path)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    file.write_all_at(&[1], VALID_AT)?;
    file.sync_all()?;
    if old_legacy.is_some() { let _ = std::fs::remove_file(legacy); }
    Ok(path)
}

fn decode(buf: &[u8]) -> Option<(Index, String)> {
    if buf.len() < HEADER || &buf[..8] != MAGIC || buf[8] != 1 { return None; }
    let u32_at = |o: usize| u32::from_le_bytes(buf[o..o + 4].try_into().unwrap());
    let u64_at = |o: usize| u64::from_le_bytes(buf[o..o + 8].try_into().unwrap());
    if u32_at(16) != VERSION || u32_at(20) as usize != std::mem::size_of::<Node>() { return None; }
    let payload = &buf[HEADER..];
    if u64_at(32) != payload.len() as u64 || u64_at(24) != checksum(payload) { return None; }

    let mut r = Reader { buf: payload, at: 0 };
    let target = r.string()?;
    let label = r.string()?;
    for _ in 0..3 { r.u64()?; } // the summary, see `encode`
    let display_root = r.bytes()?.to_vec();
    let mut sources = Vec::new();
    for _ in 0..r.u64()?.min(256) {
        sources.push(Source { label: r.string()?, path: r.bytes()?.to_vec() });
    }
    let mut kinds = Vec::new();
    for _ in 0..r.u64()?.min(u16::MAX as u64) { kinds.push(r.string()?); }
    let unreadable = r.u64()? as u32;
    let finished = UNIX_EPOCH + Duration::from_millis(r.u64()?);
    let duration = Duration::from_millis(r.u64()?);
    let fs_total = r.u64()?;
    let fs_free = r.u64()?;
    let raw = r.bytes()?;
    let size = std::mem::size_of::<Node>();
    if raw.is_empty() || raw.len() % size != 0 { return None; }
    let count = raw.len() / size;
    let mut nodes: Vec<Node> = Vec::with_capacity(count);
    // Every bit pattern is a valid Node; the links are checked by `Index::is_consistent`.
    unsafe {
        std::ptr::copy_nonoverlapping(raw.as_ptr(), nodes.as_mut_ptr() as *mut u8, raw.len());
        nodes.set_len(count);
    }
    let names = r.bytes()?.to_vec();
    let raw = r.bytes()?;
    let size = std::mem::size_of::<LinkRec>();
    if raw.len() % size != 0 { return None; }
    let count = raw.len() / size;
    let mut links: Vec<LinkRec> = Vec::with_capacity(count);
    // Every bit pattern is a valid LinkRec; `is_consistent` checks the node ids.
    unsafe {
        std::ptr::copy_nonoverlapping(raw.as_ptr(), links.as_mut_ptr() as *mut u8, raw.len());
        links.set_len(count);
    }
    let lower = names.to_ascii_lowercase();
    let kind_count = kinds.len();
    let mut ix = Index {
        nodes, names, lower, kinds: Arc::new(KindTable::with_names(kinds)), label, display_root,
        sources, unreadable, finished, duration, fs_total, fs_free, links, link_by_node: Vec::new(),
    };
    if !ix.is_consistent(kind_count) { return None; }
    ix.index_links();
    Some((ix, target))
}

/// Only a file this program's own user wrote, that nobody else can write to.
pub(crate) fn trusted(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(path).map_or(false, |md| {
        md.is_file() && md.uid() == unsafe { libc::geteuid() } && md.mode() & 0o022 == 0
    })
}

/// Reads what `encode` put first, from the start of the file only. The checksum is not
/// checked here (that needs the whole file); `load` does.
fn peek(path: &Path) -> Option<Saved> {
    if !trusted(path) { return None; }
    let mut buf = vec![0u8; 4096];
    let file = std::fs::File::open(path).ok()?;
    let n = file.read_at(&mut buf, 0).ok()?;
    if n < HEADER || &buf[..8] != MAGIC || buf[8] != 1 { return None; }
    if u32::from_le_bytes(buf[16..20].try_into().unwrap()) != VERSION { return None; }
    let (pinned, system) = (buf[PINNED_AT as usize] == 1, buf[SYSTEM_AT as usize] == 1);
    let mut r = Reader { buf: &buf[HEADER..n], at: 0 };
    Some(Saved {
        target: r.string()?, label: r.string()?, finished_ms: r.u64()?, physical: r.u64()?, files: r.u64()?,
        pinned, system, bytes: file.metadata().ok()?.len(),
    })
}

/// Every file in `dir` named like a saved scan, with what `peek` made of it.
fn scan_files(dir: &Path) -> Vec<(PathBuf, Option<Saved>)> {
    std::fs::read_dir(dir).into_iter().flatten().flatten()
        .filter(|e| { let n = e.file_name(); let n = n.to_string_lossy(); n.starts_with("scan-") && n.ends_with(".ixindex") })
        .map(|e| { let p = e.path(); let s = peek(&p); (p, s) })
        .collect()
}

/// The readable saved scans with their files, newest first. A file must carry the name of
/// the target it holds; a copy under another name is not listed.
fn entries(files: Vec<(PathBuf, Option<Saved>)>) -> Vec<(PathBuf, Saved)> {
    let mut v: Vec<(PathBuf, Saved)> = files.into_iter()
        .filter_map(|(p, s)| Some((p, s?)))
        .filter(|(p, s)| p.file_name().map_or(false, |n| belongs_to(&n.to_string_lossy(), &s.target)))
        .collect();
    v.sort_by(|a, b| b.1.finished_ms.cmp(&a.1.finished_ms).then_with(|| a.1.target.cmp(&b.1.target)));
    v
}

/// The saved scans in `dir`, newest first.
pub fn list(dir: &Path) -> Vec<Saved> { entries(scan_files(dir)).into_iter().map(|(_, s)| s).collect() }

/// The saved scans of one target, newest first.
fn entries_of(dir: &Path, target: &str) -> Vec<(PathBuf, Saved)> {
    entries(scan_files(dir)).into_iter().filter(|(_, s)| s.target == target).collect()
}

fn read(path: &Path, saved: Saved) -> Option<(Index, String, Saved)> {
    decode(&std::fs::read(path).ok()?).filter(|(_, t)| *t == saved.target).map(|(ix, t)| (ix, t, saved))
}

/// Loads the scan of `target` finished at `finished_ms`, or the newest one of the target
/// when that is None. None if there is no such scan or it is damaged.
pub fn load(dir: &Path, target: &str, finished_ms: Option<u64>) -> Option<(Index, String, Saved)> {
    entries_of(dir, target).into_iter()
        .filter(|(_, s)| finished_ms.map_or(true, |ms| s.finished_ms == ms))
        .find_map(|(p, s)| read(&p, s))
}

/// The most recently finished saved scan.
pub fn load_latest(dir: &Path) -> Option<(Index, String, Saved)> {
    entries(scan_files(dir)).into_iter().find_map(|(p, s)| read(&p, s))
}

/// Pins or unpins one saved scan. False if there is no such scan.
pub fn set_pinned(dir: &Path, target: &str, finished_ms: u64, pinned: bool) -> std::io::Result<bool> {
    let mut found = false;
    for (path, _) in entries_of(dir, target).into_iter().filter(|(_, s)| s.finished_ms == finished_ms) {
        let file = std::fs::OpenOptions::new().write(true).open(path)?;
        file.write_all_at(&[pinned as u8], PINNED_AT)?;
        file.sync_all()?;
        found = true;
    }
    Ok(found)
}

fn remove_file(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Removes one saved scan (the program's own file). False if there is no such scan.
pub fn remove(dir: &Path, target: &str, finished_ms: u64) -> std::io::Result<bool> {
    let mut found = false;
    for (path, _) in entries_of(dir, target).into_iter().filter(|(_, s)| s.finished_ms == finished_ms) {
        remove_file(&path)?;
        found = true;
    }
    Ok(found)
}

/// Removes all saved scans of `target`, pinned ones too. Nothing saved is not an error.
pub fn forget(dir: &Path, target: &str) -> std::io::Result<()> {
    for (path, _) in entries_of(dir, target) { remove_file(&path)?; }
    Ok(())
}

/// Keeps the newest `keep_per_target` unpinned scans of every target and removes the older
/// ones; pinned scans are never removed and do not count. 0 keeps every scan. Files named
/// like a scan that cannot be read are removed once they are older than an hour. Nothing
/// else in the folder is touched.
pub fn rotate(dir: &Path, keep_per_target: usize) -> Rotated {
    let mut done = Rotated::default();
    let files = scan_files(dir);
    for (path, saved) in &files {
        let old_enough = std::fs::symlink_metadata(path).and_then(|m| m.modified()).ok()
            .and_then(|t| t.elapsed().ok()).map_or(false, |age| age > DAMAGED_AGE);
        if saved.is_none() && old_enough && trusted(path) && std::fs::remove_file(path).is_ok() { done.damaged += 1; }
    }
    let mut kept: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for (path, s) in entries(files) {
        if s.pinned { done.kept_pinned += 1; continue; }
        let n = kept.entry(s.target).or_insert(0);
        *n += 1;
        if keep_per_target > 0 && *n > keep_per_target && std::fs::remove_file(&path).is_ok() { done.old += 1; }
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::testutil::*;

    fn sample() -> (Index, PathBuf) {
        let root = fixture("persist");
        write(&root.join("films/a.mkv"), 40_000);
        write(&root.join("films/b.mkv"), 20_000);
        write(&root.join("pic.jpg"), 3_000);
        (scan_paths(&[&root]), fixture("persist-store"))
    }

    #[test]
    fn round_trip_keeps_everything() {
        let (ix, store) = sample();
        let path = save(&store, &ix, "share:Media", false).unwrap();
        assert!(path.ends_with(file_name("share:Media", finished_ms(&ix))));
        let (back, target, saved) = load(&store, "share:Media", None).unwrap();
        assert_eq!((saved.system, saved.pinned, saved.bytes), (false, false, std::fs::metadata(&path).unwrap().len()));
        assert_eq!(target, "share:Media");
        assert_eq!(back.nodes.len(), ix.nodes.len());
        assert_eq!(back.label, ix.label);
        assert_eq!(back.finished, UNIX_EPOCH + Duration::from_millis(
            ix.finished.duration_since(UNIX_EPOCH).unwrap().as_millis() as u64));
        for id in 0..ix.nodes.len() as u32 {
            assert_eq!(back.name(id), ix.name(id));
            assert_eq!(back.nodes[id as usize].physical, ix.nodes[id as usize].physical);
            assert_eq!(back.display_path(id), ix.display_path(id));
            assert_eq!(back.real_path(id), ix.real_path(id));
            assert_eq!(back.kinds.name(back.nodes[id as usize].kind), ix.kinds.name(ix.nodes[id as usize].kind));
        }
        assert_eq!(crate::stats::search(&back, "MKV", false, false, 10).1, 2);
        // a file others could have written is not trusted
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666)).unwrap();
        assert!(load(&store, "share:Media", None).is_none() && list(&store).is_empty());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        // saving again over the old file works
        save(&store, &ix, "share:Media", false).unwrap();
        assert!(load(&store, "share:Media", None).is_some());
    }

    #[test]
    fn hard_links_survive_saving() {
        let root = fixture("persist-links");
        write(&root.join("a/f"), 5_000);
        std::fs::create_dir_all(root.join("b")).unwrap();
        std::fs::hard_link(root.join("a/f"), root.join("b/f")).unwrap();
        let ix = scan_paths(&[&root]);
        let store = fixture("persist-links-store");
        save(&store, &ix, "path:x", false).unwrap();
        let (back, _, _) = load(&store, "path:x", None).unwrap();
        assert_eq!(back.links.len(), 2);
        let b = find(&back, 0, b"b").unwrap();
        let dup = find(&back, b, b"f").unwrap();
        assert_eq!(back.link_group(dup).len(), 2);
        assert_eq!(back.nodes[dup as usize].full_logical, 5_000);
        assert_eq!(back.nodes[dup as usize].logical, 0);
        assert_eq!(back.nodes[0].full_logical, 10_000);
        assert_eq!(back.freed(0).0, 5_000);
    }

    #[test]
    fn each_target_has_its_own_file_and_the_list_is_newest_first() {
        let (ix, store) = sample();
        let mut older = ix.clone();
        older.finished = UNIX_EPOCH + Duration::from_secs(1_000);
        older.label = "Old".into();
        save(&store, &older, "ext:volumeUSB1/usbshare1-1", false).unwrap();
        save(&store, &ix, "vol:volume1", false).unwrap();
        assert_ne!(file_name("vol:volume1", 1), file_name("ext:volumeUSB1/usbshare1-1", 1));
        let l = list(&store);
        assert_eq!(l.iter().map(|s| s.target.as_str()).collect::<Vec<_>>(), ["vol:volume1", "ext:volumeUSB1/usbshare1-1"]);
        assert_eq!((l[1].label.as_str(), l[1].finished_ms), ("Old", 1_000_000));
        assert_eq!((l[0].files, l[0].physical), (ix.nodes[0].files as u64, ix.nodes[0].physical));
        assert_eq!(load(&store, "ext:volumeUSB1/usbshare1-1", None).unwrap().0.label, "Old");
        assert_eq!(load_latest(&store).unwrap().1, "vol:volume1");
        assert!(load(&store, "vol:volume2", None).is_none());
        // a file under another target's name is not taken for that target
        std::fs::copy(store.join(file_name("vol:volume1", finished_ms(&ix))), store.join(file_name("vol:volume2", finished_ms(&ix)))).unwrap();
        assert!(load(&store, "vol:volume2", None).is_none() && list(&store).len() == 2);
        // forgetting removes only that target's file
        forget(&store, "ext:volumeUSB1/usbshare1-1").unwrap();
        forget(&store, "ext:volumeUSB1/usbshare1-1").unwrap();
        assert!(load(&store, "ext:volumeUSB1/usbshare1-1", None).is_none());
        assert!(load(&store, "vol:volume1", None).is_some());
    }

    #[test]
    fn damaged_or_unfinished_files_are_ignored() {
        let (ix, store) = sample();
        let good = encode(&ix, "t", false, false);
        let mut marked = good.clone();
        marked[8] = 1;
        assert!(decode(&marked).is_some());
        assert!(decode(&good).is_none(), "not marked complete");
        assert!(decode(&marked[..marked.len() - 9]).is_none(), "truncated");
        let mut flipped = marked.clone();
        let mid = flipped.len() / 2;
        flipped[mid] ^= 0x40;
        assert!(decode(&flipped).is_none(), "corrupted");
        let mut other = marked.clone();
        other[16] = 99;
        assert!(decode(&other).is_none(), "other version");
        assert!(decode(b"short").is_none());
        assert!(load(&store, "t", None).is_none() && load_latest(&store).is_none() && list(&store).is_empty(), "nothing saved yet");
    }

    #[test]
    fn broken_links_are_refused_even_with_a_good_checksum() {
        let (mut ix, _) = sample();
        ix.nodes[1].first_child = 1_000_000;
        ix.nodes[1].child_count = 5;
        let mut bytes = encode(&ix, "t", false, false);
        bytes[8] = 1;
        assert!(decode(&bytes).is_none());
    }

    #[test]
    fn save_does_not_create_parent_folders() {
        let (ix, store) = sample();
        assert!(save(&store.join("missing/deeper"), &ix, "t", false).is_err());
        assert!(!store.join("missing").exists());
    }

    /// `ix` as if it had finished `secs` seconds after 1970.
    fn at(ix: &Index, secs: u64) -> Index {
        let mut c = ix.clone();
        c.finished = UNIX_EPOCH + Duration::from_secs(secs);
        c
    }

    fn marked(ix: &Index, target: &str, pinned: bool) -> Vec<u8> {
        let mut b = encode(ix, target, pinned, false);
        b[8] = 1;
        b
    }

    fn age(path: &Path, hours: u64) {
        let t = std::time::SystemTime::now() - Duration::from_secs(hours * 3600);
        std::fs::OpenOptions::new().write(true).open(path).unwrap().set_modified(t).unwrap();
    }

    #[test]
    fn several_scans_of_one_target_are_kept_and_listed_newest_first() {
        let (ix, store) = sample();
        let t = "ext:volumeUSB1/usbshare1-1";
        for secs in [1_000, 3_000, 2_000] { save(&store, &at(&ix, secs), t, secs == 2_000).unwrap(); }
        save(&store, &at(&ix, 2_500), "vol:volume1", false).unwrap();
        assert!(store.join(file_name(t, 2_000_000)).is_file());
        let l = list(&store);
        assert_eq!(l.iter().map(|s| s.finished_ms).collect::<Vec<_>>(), [3_000_000, 2_500_000, 2_000_000, 1_000_000]);
        assert_eq!(l.iter().map(|s| s.system).collect::<Vec<_>>(), [false, false, true, false]);
        assert_eq!(l[0].bytes, std::fs::metadata(store.join(file_name(t, 3_000_000))).unwrap().len());
        assert_eq!(load(&store, t, None).unwrap().2.finished_ms, 3_000_000);
        let (back, _, saved) = load(&store, t, Some(2_000_000)).unwrap();
        assert_eq!((back.finished, saved.system), (UNIX_EPOCH + Duration::from_secs(2_000), true));
        assert!(load(&store, t, Some(2_500_000)).is_none(), "that time belongs to another target");
        assert_eq!(load_latest(&store).unwrap().1, t);
    }

    #[test]
    fn a_scan_under_the_legacy_name_is_still_listed_and_loaded() {
        let (ix, store) = sample();
        let ix = at(&ix, 5_000);
        std::fs::create_dir_all(&store).unwrap();
        let legacy = store.join(legacy_file_name("vol:volume1"));
        std::fs::write(&legacy, marked(&ix, "vol:volume1", true)).unwrap();
        let l = list(&store);
        assert_eq!((l.len(), l[0].pinned, l[0].finished_ms), (1, true, 5_000_000));
        assert_eq!(load(&store, "vol:volume1", Some(5_000_000)).unwrap().1, "vol:volume1");
        let x = name_prefix("x");
        assert!(belongs_to(&legacy_file_name("x"), "x") && belongs_to(&file_name("x", 12), "x"));
        assert!(!belongs_to(&format!("{x}-ab.ixindex"), "x") && !belongs_to(&format!("{x}-.ixindex"), "x"));
        assert!(!belongs_to(&format!("{x}0.ixindex"), "x") && !belongs_to(&file_name("y", 12), "x"));
        // saving the same scan again moves it to the new name and keeps the pin
        save(&store, &ix, "vol:volume1", false).unwrap();
        assert!(!legacy.exists());
        let l = list(&store);
        assert_eq!((l.len(), l[0].pinned), (1, true));
    }

    #[test]
    fn pinning_survives_saving_the_same_scan_again() {
        let (ix, store) = sample();
        let t = "vol:volume1";
        save(&store, &at(&ix, 1_000), t, false).unwrap();
        assert!(!set_pinned(&store, t, 9, true).unwrap());
        assert!(!set_pinned(&store, "vol:volume2", 1_000_000, true).unwrap());
        assert!(set_pinned(&store, t, 1_000_000, true).unwrap());
        assert!(list(&store)[0].pinned);
        // the delete flow saves the loaded scan again, here with the system flag
        save(&store, &at(&ix, 1_000), t, true).unwrap();
        let l = list(&store);
        assert_eq!((l.len(), l[0].pinned, l[0].system), (1, true, true));
        // another scan of the target is not pinned by that
        save(&store, &at(&ix, 2_000), t, false).unwrap();
        assert_eq!(list(&store).iter().map(|s| s.pinned).collect::<Vec<_>>(), [false, true]);
        assert!(set_pinned(&store, t, 1_000_000, false).unwrap());
        assert!(list(&store).iter().all(|s| !s.pinned));
        assert!(load(&store, t, Some(1_000_000)).is_some(), "the flag is outside the checksum");
    }

    #[test]
    fn remove_takes_one_scan_and_forget_all_of_a_target() {
        let (ix, store) = sample();
        let t = "ext:volumeUSB1/usbshare1-1";
        for secs in [1_000, 2_000, 3_000] { save(&store, &at(&ix, secs), t, false).unwrap(); }
        save(&store, &at(&ix, 2_000), "vol:volume1", false).unwrap();
        set_pinned(&store, t, 1_000_000, true).unwrap();
        std::fs::write(store.join("drives.json"), "[]").unwrap();
        assert!(remove(&store, t, 2_000_000).unwrap());
        assert!(!remove(&store, t, 2_000_000).unwrap());
        assert_eq!(list(&store).iter().filter(|s| s.target == t).count(), 2);
        forget(&store, t).unwrap();
        forget(&store, t).unwrap();
        let l = list(&store);
        assert_eq!((l.len(), l[0].target.as_str()), (1, "vol:volume1"));
        assert!(store.join("drives.json").is_file());
    }

    #[test]
    fn rotate_keeps_the_newest_unpinned_scans_of_each_target() {
        let (ix, store) = sample();
        let (a, b) = ("vol:volume1", "vol:volume2");
        for secs in 1..=5 { save(&store, &at(&ix, secs * 100), a, false).unwrap(); }
        for secs in 1..=2 { save(&store, &at(&ix, secs * 100), b, false).unwrap(); }
        set_pinned(&store, a, 100_000, true).unwrap();
        set_pinned(&store, a, 200_000, true).unwrap();
        // keep 0 keeps everything
        assert_eq!(rotate(&store, 0), Rotated { old: 0, damaged: 0, kept_pinned: 2 });
        assert_eq!(list(&store).len(), 7);
        // two unpinned of `a` stay (500, 400) next to the two pinned ones; `b` has only two
        assert_eq!(rotate(&store, 2), Rotated { old: 1, damaged: 0, kept_pinned: 2 });
        let ms = |t: &str| list(&store).iter().filter(|s| s.target == t).map(|s| s.finished_ms / 1000).collect::<Vec<_>>();
        assert_eq!(ms(a), [500, 400, 200, 100]);
        assert_eq!(ms(b), [200, 100]);
        assert_eq!(rotate(&store, 1), Rotated { old: 2, damaged: 0, kept_pinned: 2 });
        assert_eq!(ms(a), [500, 200, 100]);
        assert_eq!(ms(b), [200]);
        assert_eq!(rotate(&store, 1), Rotated { old: 0, damaged: 0, kept_pinned: 2 });
    }

    #[test]
    fn rotate_removes_old_damaged_files_and_nothing_else() {
        let (ix, store) = sample();
        save(&store, &at(&ix, 100), "vol:volume1", false).unwrap();
        let mut wrong_version = marked(&ix, "t", false);
        wrong_version[16] = 99;
        let unfinished = encode(&ix, "t", false, false);
        let files: [(&str, Vec<u8>); 3] = [
            ("scan-1111111111111111.ixindex", wrong_version), ("scan-2222222222222222-5.ixindex", unfinished),
            ("scan-3333333333333333.ixindex", b"garbage".to_vec()),
        ];
        for (name, bytes) in &files { std::fs::write(store.join(name), bytes).unwrap(); }
        // not ours: other names, another extension, a readable copy under the wrong name
        let foreign = ["drives.json", "audit.log", "scan-notes.txt", "other.ixindex"];
        for name in foreign { std::fs::write(store.join(name), "x").unwrap(); age(&store.join(name), 5); }
        let copy = store.join(file_name("vol:volume9", 100_000));
        std::fs::copy(store.join(file_name("vol:volume1", 100_000)), &copy).unwrap();
        age(&copy, 5);
        // a save may be in progress: files younger than an hour stay
        assert_eq!(rotate(&store, 30), Rotated::default());
        assert_eq!(scan_files(&store).len(), 5);
        age(&store.join(files[0].0), 2);
        age(&store.join(files[1].0), 2);
        assert_eq!(rotate(&store, 30), Rotated { old: 0, damaged: 2, kept_pinned: 0 });
        assert!(store.join(files[2].0).is_file(), "still fresh");
        age(&store.join(files[2].0), 2);
        assert_eq!(rotate(&store, 30).damaged, 1);
        assert_eq!(list(&store).len(), 1);
        assert!(copy.is_file());
        for name in foreign { assert!(store.join(name).is_file(), "{name}"); }
    }
}

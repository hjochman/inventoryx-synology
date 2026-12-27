// InventoryX — saving the index to disk and loading it back.
//
// Saved scans let the page open straight into a result after a reboot or a restart of the
// program, and keep the result of a drive that is not connected right now. There is one
// file per scan target, so scanning one target never replaces another's result. The files
// are the program's own; each is created or overwritten in place and marked complete only
// after everything has been written, so a crash halfway leaves a file that is ignored,
// never a wrong one.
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

/// What a saved scan says about itself, for the list of targets.
#[derive(Clone, Debug, PartialEq)]
pub struct Saved {
    pub target: String,
    pub label: String,
    pub finished_ms: u64,
    pub physical: u64,
    pub files: u64,
}

/// The file of one target. The name is a hash, so no target id can name another folder.
pub fn file_name(target: &str) -> String { format!("scan-{:016x}.ixindex", checksum(target.as_bytes())) }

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

fn encode(ix: &Index, target: &str) -> Vec<u8> {
    let node_bytes = ix.nodes.len() * std::mem::size_of::<Node>();
    let mut p = Vec::with_capacity(node_bytes + ix.names.len() + 4096);
    put(&mut p, target.as_bytes());
    put(&mut p, ix.label.as_bytes());
    // Read by `peek` from the first bytes, without loading the index.
    let finished = ix.finished.duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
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
    out.extend_from_slice(&[0u8; 8]); // byte 8: 1 once the file is complete
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(&(std::mem::size_of::<Node>() as u32).to_le_bytes());
    out.extend_from_slice(&checksum(&p).to_le_bytes());
    out.extend_from_slice(&(p.len() as u64).to_le_bytes());
    out.extend_from_slice(&p);
    out
}

/// Writes the index to `dir`, creating that one folder if needed (never its parents).
pub fn save(dir: &Path, ix: &Index, target: &str) -> std::io::Result<PathBuf> {
    if !dir.is_dir() { std::fs::create_dir(dir)?; }
    let path = dir.join(file_name(target));
    let bytes = encode(ix, target);
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&path)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    file.write_all_at(&[1], VALID_AT)?;
    file.sync_all()?;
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
    let n = std::fs::File::open(path).ok()?.read_at(&mut buf, 0).ok()?;
    if n < HEADER || &buf[..8] != MAGIC || buf[8] != 1 { return None; }
    if u32::from_le_bytes(buf[16..20].try_into().unwrap()) != VERSION { return None; }
    let mut r = Reader { buf: &buf[HEADER..n], at: 0 };
    Some(Saved { target: r.string()?, label: r.string()?, finished_ms: r.u64()?, physical: r.u64()?, files: r.u64()? })
}

/// The saved scans in `dir`, newest first.
pub fn list(dir: &Path) -> Vec<Saved> {
    let mut v: Vec<Saved> = std::fs::read_dir(dir).into_iter().flatten().flatten()
        .filter(|e| { let n = e.file_name(); let n = n.to_string_lossy(); n.starts_with("scan-") && n.ends_with(".ixindex") })
        // A file must carry the name of the target it holds; a copy under another name is not listed.
        .filter_map(|e| peek(&e.path()).filter(|s| e.file_name().to_string_lossy() == file_name(&s.target)))
        .collect();
    v.sort_by(|a, b| b.finished_ms.cmp(&a.finished_ms).then_with(|| a.target.cmp(&b.target)));
    v
}

/// Loads the saved index of `target` from `dir`, or None if there is none or it is damaged.
pub fn load(dir: &Path, target: &str) -> Option<(Index, String)> {
    let path = dir.join(file_name(target));
    if !trusted(&path) { return None; }
    decode(&std::fs::read(path).ok()?).filter(|(_, t)| t == target)
}

/// The most recently finished saved scan.
pub fn load_latest(dir: &Path) -> Option<(Index, String)> {
    list(dir).into_iter().find_map(|s| load(dir, &s.target))
}

/// Removes the saved scan of `target` (the program's own file). Nothing saved is not an error.
pub fn forget(dir: &Path, target: &str) -> std::io::Result<()> {
    match std::fs::remove_file(dir.join(file_name(target))) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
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
        let path = save(&store, &ix, "share:Media").unwrap();
        assert!(path.ends_with(file_name("share:Media")));
        let (back, target) = load(&store, "share:Media").unwrap();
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
        assert!(load(&store, "share:Media").is_none() && list(&store).is_empty());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        // saving again over the old file works
        save(&store, &ix, "share:Media").unwrap();
        assert!(load(&store, "share:Media").is_some());
    }

    #[test]
    fn hard_links_survive_saving() {
        let root = fixture("persist-links");
        write(&root.join("a/f"), 5_000);
        std::fs::create_dir_all(root.join("b")).unwrap();
        std::fs::hard_link(root.join("a/f"), root.join("b/f")).unwrap();
        let ix = scan_paths(&[&root]);
        let store = fixture("persist-links-store");
        save(&store, &ix, "path:x").unwrap();
        let (back, _) = load(&store, "path:x").unwrap();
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
        save(&store, &older, "ext:volumeUSB1/usbshare1-1").unwrap();
        save(&store, &ix, "vol:volume1").unwrap();
        assert_ne!(file_name("vol:volume1"), file_name("ext:volumeUSB1/usbshare1-1"));
        let l = list(&store);
        assert_eq!(l.iter().map(|s| s.target.as_str()).collect::<Vec<_>>(), ["vol:volume1", "ext:volumeUSB1/usbshare1-1"]);
        assert_eq!((l[1].label.as_str(), l[1].finished_ms), ("Old", 1_000_000));
        assert_eq!((l[0].files, l[0].physical), (ix.nodes[0].files as u64, ix.nodes[0].physical));
        assert_eq!(load(&store, "ext:volumeUSB1/usbshare1-1").unwrap().0.label, "Old");
        assert_eq!(load_latest(&store).unwrap().1, "vol:volume1");
        assert!(load(&store, "vol:volume2").is_none());
        // a file under another target's name is not taken for that target
        std::fs::copy(store.join(file_name("vol:volume1")), store.join(file_name("vol:volume2"))).unwrap();
        assert!(load(&store, "vol:volume2").is_none());
        // forgetting removes only that target's file
        forget(&store, "ext:volumeUSB1/usbshare1-1").unwrap();
        forget(&store, "ext:volumeUSB1/usbshare1-1").unwrap();
        assert!(load(&store, "ext:volumeUSB1/usbshare1-1").is_none());
        assert!(load(&store, "vol:volume1").is_some());
    }

    #[test]
    fn damaged_or_unfinished_files_are_ignored() {
        let (ix, store) = sample();
        let good = encode(&ix, "t");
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
        assert!(load(&store, "t").is_none() && load_latest(&store).is_none() && list(&store).is_empty(), "nothing saved yet");
    }

    #[test]
    fn broken_links_are_refused_even_with_a_good_checksum() {
        let (mut ix, _) = sample();
        ix.nodes[1].first_child = 1_000_000;
        ix.nodes[1].child_count = 5;
        let mut bytes = encode(&ix, "t");
        bytes[8] = 1;
        assert!(decode(&bytes).is_none());
    }

    #[test]
    fn save_does_not_create_parent_folders() {
        let (ix, store) = sample();
        assert!(save(&store.join("missing/deeper"), &ix, "t").is_err());
        assert!(!store.join("missing").exists());
    }
}

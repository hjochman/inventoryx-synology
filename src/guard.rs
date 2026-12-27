// InventoryX — the rules that decide whether something may be deleted.
//
// Pure logic: no file is touched here. Everything is decided from paths and facts about
// the server, so the rules can be tested exhaustively against made-up paths. The server
// applies them to every delete request; the page cannot bypass them.
// GPL-3.0-or-later.

use crate::index::{F_MOUNT, F_REMOVED};

/// What the server looks like, as far as deleting is concerned.
#[derive(Clone, Debug, Default)]
pub struct Facts {
    /// `IX_HOST_ROOT` (`/host`), where the NAS's volumes and drives appear in the container.
    pub host_root: Vec<u8>,
    /// The folders deleting is allowed in (`IX_DELETE_ROOTS`), as real paths.
    pub roots: Vec<Vec<u8>>,
    /// Every mount point in the container (from the kernel's mount table).
    pub mount_points: Vec<Vec<u8>>,
}

/// The thing the user asked to delete.
#[derive(Clone, Debug, Default)]
pub struct Item {
    /// Real paths on disk.
    pub paths: Vec<Vec<u8>>,
    pub is_scan_root: bool,
    pub flags: u8,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    /// Never, with the reason shown to the user.
    Blocked(String),
    /// Allowed after the path has been typed. `needs_password`: a whole share or a direct
    /// child of a delete folder, which also needs the password again.
    Allowed { needs_password: bool },
}

/// `inner` is `outer` or lies inside it.
fn within(inner: &[u8], outer: &[u8]) -> bool {
    inner == outer || (inner.starts_with(outer) && inner.get(outer.len()) == Some(&b'/'))
        || (outer == b"/" && inner.starts_with(b"/"))
}

/// Path components below `base`, or None if the path is not a clean path inside it.
fn below<'a>(base: &[u8], path: &'a [u8]) -> Option<Vec<&'a [u8]>> {
    if base.is_empty() { return None; }
    let rest = path.strip_prefix(base)?.strip_prefix(b"/")?;
    let parts: Vec<&[u8]> = rest.split(|&b| b == b'/').collect();
    // No empty, `.` or `..` components: the path must mean exactly what it says.
    if parts.iter().any(|c| c.is_empty() || *c == b"." || *c == b"..") { return None; }
    Some(parts)
}

/// How many folders name the volume or drive: `volume1` is one, `volumeUSB1/usbshare1-1` two.
fn drive_len(first: &[u8]) -> Option<usize> {
    let digits = |s: &[u8]| !s.is_empty() && s.iter().all(u8::is_ascii_digit);
    let rest = first.strip_prefix(b"volume")?;
    if digits(rest) { return Some(1); }
    let n = rest.strip_prefix(b"USB").or_else(|| rest.strip_prefix(b"SATA"))?;
    digits(n).then_some(2)
}

/// The shared folder (or external drive) that holds `path`, and the path inside it: the
/// first two folders below the host root, `volume1/photo` or `volumeUSB1/usbshare1-1`.
/// None for the share itself and for anything not inside one.
pub fn split_share<'a>(host_root: &[u8], path: &'a [u8]) -> Option<(Vec<u8>, &'a [u8])> {
    let rest = path.strip_prefix(host_root)?.strip_prefix(b"/")?;
    let mut it = rest.splitn(3, |&b| b == b'/');
    let (a, b, inside) = (it.next()?, it.next()?, it.next()?);
    if inside.is_empty() { return None; }
    Some(([host_root, b"/", a, b"/", b].concat(), inside))
}

fn judge_path(facts: &Facts, path: &[u8]) -> Verdict {
    let blocked = |why: &str| Verdict::Blocked(why.to_string());
    let Some(rel) = below(&facts.host_root, path) else {
        return blocked("Only items on the NAS's volumes and drives can be deleted. The host root and DSM's own folders are protected.");
    };
    if !facts.roots.iter().any(|r| within(path, r)) {
        return blocked("This is not inside one of the folders deleting is allowed in (IX_DELETE_ROOTS).");
    }
    if facts.roots.iter().any(|r| r.as_slice() == path) {
        return blocked("The folder deleting is allowed in cannot itself be deleted.");
    }
    let Some(drive) = drive_len(rel[0]) else {
        return blocked("DSM's own folders cannot be deleted.");
    };
    if rel.len() <= drive {
        return blocked("A whole volume or drive cannot be deleted.");
    }
    if rel.iter().any(|c| c.starts_with(b"@") || *c == b"lost+found") {
        return blocked("Synology system folders (@eaDir, @sharesnap, @appdata, ...) cannot be deleted.");
    }
    if rel.iter().any(|c| *c == b"#snapshot") {
        return blocked("Snapshots (#snapshot) cannot be deleted from InventoryX.");
    }
    if facts.mount_points.iter().any(|mp| within(mp, path)) {
        return blocked("This is, or contains, a mounted filesystem. It cannot be deleted from InventoryX.");
    }
    let parent = &path[..path.len() - rel.last().map_or(0, |c| c.len() + 1)];
    // A whole shared folder, or the top of a delete folder: the password is asked for again.
    let needs_password = rel.len() == 2 || facts.roots.iter().any(|r| r.as_slice() == parent);
    Verdict::Allowed { needs_password }
}

/// Decides whether `item` may be deleted. Anything not clearly allowed is blocked.
pub fn judge(facts: &Facts, item: &Item) -> Verdict {
    let blocked = |why: &str| Verdict::Blocked(why.to_string());
    if facts.mount_points.is_empty() {
        return blocked("The server's mounts could not be read, so nothing can be deleted safely.");
    }
    if item.is_scan_root { return blocked("The top of the scan cannot be deleted."); }
    if item.flags & F_REMOVED != 0 { return blocked("This has already been deleted."); }
    if item.flags & F_MOUNT != 0 { return blocked("This is another filesystem. It cannot be deleted from InventoryX."); }
    if item.paths.is_empty() { return blocked("This item no longer exists on disk. Refresh the scan."); }
    let mut needs_password = false;
    for path in &item.paths {
        match judge_path(facts, path) {
            Verdict::Blocked(why) => return Verdict::Blocked(why),
            Verdict::Allowed { needs_password: n } => needs_password |= n,
        }
    }
    Verdict::Allowed { needs_password }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> Facts {
        let mounts: Vec<Vec<u8>> = ["/", "/proc", "/data", "/host/volume1", "/host/volume1/@appdata/ContainerManager/all_shares/photo",
            "/host/volumeUSB1/usbshare1-1", "/host/volumeSATA1/satashare1-1", "/host/volumeUSB1/usbshare1-1/Media/mounted"]
            .iter().map(|s| s.as_bytes().to_vec()).collect();
        let roots = ["/host/volumeUSB1/usbshare1-1", "/host/volume1/scratch"].iter().map(|s| s.as_bytes().to_vec()).collect();
        Facts { host_root: b"/host".to_vec(), roots, mount_points: mounts }
    }

    fn item(path: &str) -> Item {
        Item { paths: vec![path.as_bytes().to_vec()], ..Default::default() }
    }

    fn is_blocked(v: &Verdict) -> bool { matches!(v, Verdict::Blocked(_)) }
    fn simple(v: &Verdict) -> bool { *v == Verdict::Allowed { needs_password: false } }
    fn with_password(v: &Verdict) -> bool { *v == Verdict::Allowed { needs_password: true } }

    #[test]
    fn ordinary_files_and_folders() {
        let f = facts();
        assert!(simple(&judge(&f, &item("/host/volumeUSB1/usbshare1-1/Media/Movies/old.mkv"))));
        assert!(simple(&judge(&f, &item("/host/volumeUSB1/usbshare1-1/Media/Movies"))));
        assert!(simple(&judge(&f, &item("/host/volume1/scratch/a/b"))));
        // `#recycle` is an ordinary folder: its contents can be removed for good
        assert!(simple(&judge(&f, &item("/host/volumeUSB1/usbshare1-1/#recycle/Media/old.mkv"))));
    }

    #[test]
    fn everything_outside_the_delete_folders_is_blocked() {
        let f = facts();
        for p in ["/host/volume1/photo/a.jpg", "/host/volume1/scratch2/a", "/host/volumeSATA1/satashare1-1/x/y",
                  "/host/volumeUSB2/usbshare2-1/x", "/etc/passwd", "/data/audit.log", "/proc/1/mem", "/usr/bin/x"] {
            assert!(is_blocked(&judge(&f, &item(p))), "{p}");
        }
    }

    #[test]
    fn host_root_dsm_paths_and_unclean_paths_are_never_deletable() {
        let mut f = facts();
        // even a mistaken setting cannot open them
        f.roots.push(b"/host".to_vec());
        f.roots.push(b"/host/etc".to_vec());
        f.roots.push(b"/".to_vec());
        for p in ["/", "/host", "/host/etc", "/host/etc/passwd", "/host/proc/1", "/host/volumeX/a/b", "/host/volume/a/b",
                  "/hostile/volume1/scratch/a", "relative/path", "",
                  "/host/volume1/scratch/../photo/a", "/host/volume1/scratch/./a", "/host/volume1/scratch//a",
                  "/host/volume1/scratch/a/", "/host/volumeUSB1/usbshare1-1/../../etc/x"] {
            assert!(is_blocked(&judge(&f, &item(p))), "{p}");
        }
    }

    #[test]
    fn volume_and_drive_roots_and_the_delete_folders_themselves_are_never_deletable() {
        let mut f = facts();
        f.roots.push(b"/host/volume1".to_vec());
        f.roots.push(b"/host/volumeUSB1".to_vec());
        for p in ["/host/volume1", "/host/volumeUSB1", "/host/volumeUSB1/usbshare1-1", "/host/volumeSATA1/satashare1-1",
                  "/host/volume1/scratch"] {
            assert!(is_blocked(&judge(&f, &item(p))), "{p}");
        }
    }

    #[test]
    fn mount_points_are_never_deletable() {
        let f = facts();
        for p in ["/host/volumeUSB1/usbshare1-1/Media/mounted",
                  // contains a mounted filesystem
                  "/host/volumeUSB1/usbshare1-1/Media"] {
            assert!(is_blocked(&judge(&f, &item(p))), "{p}");
        }
        // a sibling whose name merely starts the same is not "inside" the mount
        assert!(simple(&judge(&f, &item("/host/volumeUSB1/usbshare1-1/Media/mounted2/file"))));
    }

    #[test]
    fn synology_system_folders_are_never_deletable() {
        let f = facts();
        for p in ["/host/volumeUSB1/usbshare1-1/@eaDir", "/host/volumeUSB1/usbshare1-1/Docs/@eaDir/photo.jpg/SYNOPHOTO",
                  "/host/volumeUSB1/usbshare1-1/@sharesnap", "/host/volumeUSB1/usbshare1-1/@recycle/x",
                  "/host/volumeUSB1/usbshare1-1/#snapshot", "/host/volumeUSB1/usbshare1-1/#snapshot/GMT+01-2024.01.01-00.00.00/a",
                  "/host/volumeUSB1/usbshare1-1/lost+found", "/host/volume1/scratch/@appdata/x", "/host/volume1/scratch/a/@tmp"] {
            assert!(is_blocked(&judge(&f, &item(p))), "{p}");
        }
        // only a whole component counts
        assert!(simple(&judge(&f, &item("/host/volumeUSB1/usbshare1-1/Docs/mail@home.txt"))));
        assert!(simple(&judge(&f, &item("/host/volumeUSB1/usbshare1-1/Docs/a#snapshot"))));
    }

    #[test]
    fn whole_shares_and_direct_children_of_a_root_need_the_password() {
        let f = facts();
        // direct children of a delete folder, such as the top-level folders of a drive
        for p in ["/host/volume1/scratch/one", "/host/volumeUSB1/usbshare1-1/Docs"] {
            assert!(with_password(&judge(&f, &item(p))), "{p}");
        }
        for p in ["/host/volume1/scratch/one/two", "/host/volumeUSB1/usbshare1-1/Docs/a.txt"] {
            assert!(simple(&judge(&f, &item(p))), "{p}");
        }
        // a whole shared folder of a volume, when its volume is a delete folder
        let mut f = facts();
        f.roots.push(b"/host/volume2".to_vec());
        assert!(with_password(&judge(&f, &item("/host/volume2/photo"))));
        assert!(simple(&judge(&f, &item("/host/volume2/photo/2020"))));
    }

    #[test]
    fn item_level_rules() {
        let f = facts();
        let ok = item("/host/volumeUSB1/usbshare1-1/Docs/a");
        assert!(is_blocked(&judge(&f, &Item { is_scan_root: true, ..ok.clone() })));
        assert!(is_blocked(&judge(&f, &Item { flags: F_MOUNT, ..ok.clone() })));
        assert!(is_blocked(&judge(&f, &Item { flags: F_REMOVED, ..ok.clone() })));
        assert!(is_blocked(&judge(&f, &Item { paths: vec![], ..ok.clone() })));
        // no mount table: nothing can be judged safe
        assert!(is_blocked(&judge(&Facts { mount_points: vec![], ..f.clone() }, &ok)));
        // no delete folders, no host root: nothing may be deleted
        assert!(is_blocked(&judge(&Facts { roots: vec![], ..f.clone() }, &ok)));
        assert!(is_blocked(&judge(&Facts { host_root: vec![], ..f.clone() }, &ok)));
        // one bad path blocks the lot
        let two = Item { paths: vec![b"/host/volumeUSB1/usbshare1-1/Docs/a".to_vec(), b"/host/volumeUSB1/usbshare1-1/@eaDir".to_vec()],
                         ..Default::default() };
        assert!(is_blocked(&judge(&f, &two)));
    }

    #[test]
    fn splits_a_path_into_share_and_inside() {
        let (share, inside) = split_share(b"/host", b"/host/volume1/photo/2020/a.jpg").unwrap();
        assert_eq!((share.as_slice(), inside), (b"/host/volume1/photo".as_slice(), b"2020/a.jpg".as_slice()));
        let (share, inside) = split_share(b"/host", b"/host/volumeUSB1/usbshare1-1/Docs").unwrap();
        assert_eq!((share.as_slice(), inside), (b"/host/volumeUSB1/usbshare1-1".as_slice(), b"Docs".as_slice()));
        for p in ["/host/volume1/photo", "/host/volume1", "/host", "/other/volume1/photo/a", "/host/volume1/photo/"] {
            assert!(split_share(b"/host", p.as_bytes()).is_none(), "{p}");
        }
    }

    #[test]
    fn names_volumes_and_drives() {
        assert_eq!(drive_len(b"volume1"), Some(1));
        assert_eq!(drive_len(b"volume12"), Some(1));
        assert_eq!(drive_len(b"volumeUSB1"), Some(2));
        assert_eq!(drive_len(b"volumeSATA2"), Some(2));
        for n in ["volume", "volumeX", "volumeUSB", "volumeUSBx", "etc", "@appdata", "volume1a", ""] {
            assert_eq!(drive_len(n.as_bytes()), None, "{n}");
        }
    }
}

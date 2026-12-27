// InventoryX — what can be scanned on this machine.
// On Unraid: the whole server, array disks, pools, user shares and unassigned devices.
// Shares are read from the underlying disks directly, not through /mnt/user.
// On a Synology (container with the NAS mounted under IX_HOST_ROOT): the volumes, the
// external drives and the shared folders, found through the kernel's mount table.
// GPL-3.0-or-later.

use crate::index::Source;
use crate::scan::{fs_space, ScanSpec};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct Target {
    pub id: String,
    pub label: String,
    pub detail: String,
    pub group: &'static str,
    pub total: u64,
    pub free: u64,
}

pub struct Platform {
    /// `/mnt` on Unraid; None elsewhere.
    pub unraid_mnt: Option<PathBuf>,
    pub pools_cfg: PathBuf,
    /// `/boot/config` on Unraid: Docker, VM and plugin settings.
    pub boot_config: PathBuf,
    /// Set when running in the Synology container.
    pub synology: Option<Synology>,
}

/// Where the NAS's own file systems appear inside the container.
pub struct Synology {
    /// `IX_HOST_ROOT`, normally `/host`. The compose file mounts each volume and drive below it.
    pub host_root: PathBuf,
    /// The kernel's mount table of this container.
    pub mountinfo: PathBuf,
}

/// One line of the mount table.
#[derive(Clone, Debug, PartialEq)]
pub struct Mount {
    pub point: Vec<u8>,
    pub fstype: String,
    pub source: String,
    /// Read-only in the mount options or in the file system's own options. Docker's `:ro`
    /// only covers the top mount, and an external drive can be read-only in the super block alone.
    pub read_only: bool,
}

pub fn parse_mounts(table: &[u8]) -> Vec<Mount> {
    let has_ro = |opts: &[u8]| opts.split(|&b| b == b',').any(|o| o == b"ro");
    table.split(|&b| b == b'\n').filter_map(|line| {
        let f: Vec<&[u8]> = line.split(|&b| b == b' ').collect();
        let sep = f.iter().position(|x| *x == b"-")?;
        if sep < 6 || f.len() < sep + 4 { return None; }
        Some(Mount {
            point: crate::scan::unescape(f[4]),
            fstype: String::from_utf8_lossy(f[sep + 1]).into_owned(),
            source: String::from_utf8_lossy(f[sep + 2]).into_owned(),
            read_only: has_ro(f[5]) || has_ro(f[sep + 3]),
        })
    }).collect()
}

#[derive(Clone, Copy, Debug, PartialEq, PartialOrd, Eq, Ord)]
enum DriveKind { Volume, External }

/// A volume or external drive of the NAS, as mounted in the container.
struct Drive {
    /// Path on the NAS, such as `/volume1` or `/volumeSATA1/satashare1-1`.
    rel: String,
    kind: DriveKind,
    label: String,
    mount: Mount,
}

/// Recognises the mount names DSM uses. Anything else (system, docker, shares mounted a
/// second time by the Container Manager) is not a drive.
fn classify(rel: &str) -> Option<(DriveKind, String)> {
    let mut parts = rel.strip_prefix('/')?.split('/');
    let (first, second) = (parts.next()?, parts.next());
    if parts.next().is_some() { return None; }
    let number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    match (first.strip_prefix("volume")?, second) {
        (n, None) if number(n) => Some((DriveKind::Volume, format!("Volume {n}"))),
        (bus, Some(share)) => {
            let (name, n) = ["USB", "SATA"].iter().find_map(|b| bus.strip_prefix(b).map(|n| (*b, n)))?;
            (number(n) && share.starts_with(&format!("{}share", name.to_lowercase())))
                .then(|| (DriveKind::External, format!("{name} {n}: {share}")))
        }
        _ => None,
    }
}

/// Folders at the top of a volume that are shared folders (not DSM's own, such as `@appdata`).
fn share_name_ok(name: &str) -> bool {
    !name.is_empty() && !name.contains('/') && !name.starts_with(['.', '@', '#']) && name != "lost+found"
}

fn synology_shares(volume: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(volume).into_iter().flatten().flatten()
        .filter(|e| e.file_type().map_or(false, |t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| share_name_ok(n))
        .collect();
    v.sort();
    v
}

/// How long the list of drives waits for a file system. A drive whose driver hangs (as
/// the HFS+ driver of DSM can) must not hang the page.
const DRIVE_TIMEOUT: Duration = Duration::from_secs(5);

/// The plugin's settings that matter for deleting.
#[derive(Debug, PartialEq)]
pub struct DeleteSettings {
    pub enabled: bool,
    pub typed_bytes: u64,
    pub allow_protected: bool,
}

/// Reads `KEY="value"` lines, as Unraid writes its .cfg files.
pub fn parse_cfg(text: &str) -> std::collections::HashMap<String, String> {
    text.lines().filter_map(|l| {
        let (k, v) = l.trim().split_once('=')?;
        Some((k.trim().to_string(), v.trim().trim_matches('"').to_string()))
    }).collect()
}

fn bytes(p: &Path) -> Vec<u8> { p.as_os_str().as_bytes().to_vec() }

fn subdirs(p: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(p).into_iter().flatten().flatten()
        .filter(|e| e.file_type().map_or(false, |t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| !n.starts_with('.'))
        .collect();
    v.sort();
    v
}

impl Platform {
    pub fn detect() -> Self {
        let unraid = Path::new("/var/local/emhttp").is_dir() && Path::new("/boot/config").is_dir();
        let synology = std::env::var("IX_HOST_ROOT").ok()
            .map(|v| v.trim_end_matches('/').to_string()).filter(|v| v.starts_with('/'))
            .map(|v| Synology { host_root: PathBuf::from(v), mountinfo: PathBuf::from("/proc/self/mountinfo") });
        Platform {
            unraid_mnt: unraid.then(|| PathBuf::from("/mnt")),
            pools_cfg: PathBuf::from("/boot/config/pools"),
            boot_config: PathBuf::from("/boot/config"),
            synology,
        }
    }

    pub fn is_unraid(&self) -> bool { self.unraid_mnt.is_some() }

    pub fn is_synology(&self) -> bool { self.synology.is_some() }

    /// The volumes and external drives that are mounted below the host root, volumes first.
    fn drives(&self, syn: &Synology) -> Vec<Drive> {
        let host = bytes(&syn.host_root);
        let table = std::fs::read(&syn.mountinfo).unwrap_or_default();
        let mut v: Vec<Drive> = parse_mounts(&table).into_iter().filter_map(|m| {
            let rel = String::from_utf8(m.point.strip_prefix(host.as_slice())?.to_vec()).ok()?;
            let (kind, label) = classify(&rel)?;
            Some(Drive { rel, kind, label, mount: m })
        }).collect();
        v.sort_by(|a, b| (a.kind, &a.rel).cmp(&(b.kind, &b.rel)));
        v.dedup_by(|a, b| a.rel == b.rel);
        v
    }

    fn synology_targets(&self, syn: &Synology) -> Vec<Target> {
        let drives = self.drives(syn);
        // One thread per drive, all started before any is waited for.
        let answers: Vec<_> = drives.iter().map(|d| {
            let path = syn.host_root.join(d.rel.trim_start_matches('/'));
            let volume = d.kind == DriveKind::Volume;
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let space = fs_space(&bytes(&path));
                let _ = tx.send((space, if volume { synology_shares(&path) } else { Vec::new() }));
            });
            rx
        }).collect();
        let deadline = Instant::now() + DRIVE_TIMEOUT;
        let (mut volumes, mut externals, mut shares) = (Vec::new(), Vec::new(), Vec::new());
        for (d, rx) in drives.iter().zip(answers) {
            let answer = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).ok();
            let ((total, free), share_names) = answer.unwrap_or(((0, 0), Vec::new()));
            let name = d.rel.trim_start_matches('/');
            let mut detail = vec![d.mount.fstype.clone()];
            if d.kind == DriveKind::External { detail.push(d.mount.source.clone()); }
            if d.mount.read_only { detail.push("read-only".into()); }
            if total == 0 { detail.push("not responding".into()); }
            let detail = detail.join(", ");
            if d.kind == DriveKind::Volume {
                volumes.push(Target { id: format!("vol:{name}"), label: d.label.clone(), detail,
                                      group: "Volumes", total, free });
                for s in share_names {
                    shares.push(Target { id: format!("share:{name}/{s}"), label: s, detail: format!("on {}", d.label),
                                         group: "Shared folders", total: 0, free: 0 });
                }
            } else {
                externals.push(Target { id: format!("ext:{name}"), label: d.label.clone(), detail,
                                        group: "External drives", total, free });
            }
        }
        volumes.into_iter().chain(externals).chain(shares).collect()
    }

    fn synology_spec(&self, syn: &Synology, id: &str) -> Option<ScanSpec> {
        let (kind, name) = id.split_once(':').unwrap_or((id, ""));
        let drives = self.drives(syn);
        let spec = |label: &str, rel: &str| ScanSpec {
            label: label.to_string(), display_root: rel.as_bytes().to_vec(),
            sources: vec![Source { label: label.to_string(), path: bytes(&syn.host_root.join(rel.trim_start_matches('/'))) }],
        };
        match kind {
            "vol" | "ext" => {
                let want = if kind == "vol" { DriveKind::Volume } else { DriveKind::External };
                let d = drives.iter().find(|d| d.kind == want && d.rel == format!("/{name}"))?;
                Some(spec(&d.label, &d.rel))
            }
            "share" => {
                let (volume, share) = name.split_once('/')?;
                let d = drives.iter().find(|d| d.kind == DriveKind::Volume && d.rel == format!("/{volume}"))?;
                if !share_name_ok(share) { return None; }
                let rel = format!("{}/{share}", d.rel);
                let real = syn.host_root.join(rel.trim_start_matches('/'));
                std::fs::symlink_metadata(real).ok()?.is_dir().then(|| spec(share, &rel))
            }
            // A path typed in the page: resolved (`..`, links), then it must lie on a drive.
            "path" => {
                let user = name.trim_end_matches('/');
                if !user.starts_with('/') { return None; }
                let root = std::fs::canonicalize(&syn.host_root).ok()?;
                let real = std::fs::canonicalize(syn.host_root.join(user.trim_start_matches('/'))).ok()?;
                let rel = format!("/{}", real.strip_prefix(&root).ok()?.to_str()?);
                drives.iter().any(|d| rel == d.rel || rel.starts_with(&format!("{}/", d.rel)))
                    .then(|| spec(&rel, &rel))
            }
            _ => None,
        }
    }

    fn disks(&self, mnt: &Path) -> Vec<String> {
        let mut v: Vec<(u32, String)> = subdirs(mnt).into_iter()
            .filter_map(|n| n.strip_prefix("disk").and_then(|d| d.parse::<u32>().ok()).map(|i| (i, n.clone())))
            .collect();
        v.sort();
        v.into_iter().map(|(_, n)| n).collect()
    }

    fn pools(&self, mnt: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(&self.pools_cfg).into_iter().flatten().flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter_map(|n| n.strip_suffix(".cfg").map(str::to_string))
            .filter(|n| mnt.join(n).is_dir())
            .collect();
        v.sort();
        v
    }

    /// Mounted array disks and pools, in display order.
    fn volumes(&self, mnt: &Path) -> Vec<String> {
        let mnt_dev = std::fs::metadata(mnt).map(|m| m.dev()).ok();
        let real_mount = |n: &String| {
            // On a real server a stopped array leaves no mount; in tests any folder counts.
            !self.is_real() || std::fs::metadata(mnt.join(n)).map(|m| Some(m.dev()) != mnt_dev).unwrap_or(false)
        };
        self.disks(mnt).into_iter().chain(self.pools(mnt)).filter(real_mount).collect()
    }

    pub fn is_real(&self) -> bool { self.unraid_mnt.as_deref() == Some(Path::new("/mnt")) }

    fn shares(&self, mnt: &Path) -> Vec<String> {
        let mut all: Vec<String> = self.volumes(mnt).iter().flat_map(|v| subdirs(&mnt.join(v))).collect();
        all.sort();
        all.dedup();
        all
    }

    fn cfg(&self, relative: &str) -> std::collections::HashMap<String, String> {
        parse_cfg(&std::fs::read_to_string(self.boot_config.join(relative)).unwrap_or_default())
    }

    /// Deleting is off unless this is Unraid and the owner turned it on in the settings.
    /// Anything unreadable or odd in the settings means the safer choice.
    pub fn delete_settings(&self) -> DeleteSettings {
        let cfg = self.cfg("plugins/inventoryx/inventoryx.cfg");
        let gb = cfg.get("TYPED_DELETE_GB").and_then(|v| v.parse::<u64>().ok()).unwrap_or(10);
        DeleteSettings {
            enabled: self.is_unraid() && cfg.get("DELETE_ENABLED").map(String::as_str) == Some("yes"),
            // Capped, so a huge number cannot switch the rule off.
            typed_bytes: gb.min(1000).saturating_mul(1_000_000_000),
            allow_protected: cfg.get("ALLOW_PROTECTED").map(String::as_str) == Some("yes"),
        }
    }

    /// The Docker and VM images, as configured in Unraid, with their labels.
    pub fn protected_paths(&self) -> Vec<(String, Vec<u8>)> {
        let mut out = Vec::new();
        let docker = self.cfg("docker.cfg");
        // In folder mode this setting names the folder; it is protected the same way.
        out.push(("Docker image".to_string(),
                  docker.get("DOCKER_IMAGE_FILE").cloned().unwrap_or_else(|| "/mnt/user/system/docker/docker.img".into())));
        let vm = self.cfg("domain.cfg");
        out.push(("VM image".to_string(),
                  vm.get("IMAGE_FILE").cloned().unwrap_or_else(|| "/mnt/user/system/libvirt/libvirt.img".into())));
        out.into_iter().map(|(l, p)| (l, p.trim_end_matches('/').as_bytes().to_vec())).collect()
    }

    /// Everything the delete rules need to know about this server. None off Unraid.
    pub fn delete_facts(&self) -> Option<crate::guard::Facts> {
        let mnt_path = self.unraid_mnt.as_ref()?;
        let mnt = bytes(mnt_path);
        let mount_points = if self.is_real() {
            crate::scan::mount_points()
        } else {
            self.pretend_mounts(mnt_path)
        };
        let settings = self.delete_settings();
        let mut protected = Vec::new();
        for (label, path) in self.protected_paths() {
            // Unraid's settings say /mnt/...; a pretend server in tests lives elsewhere.
            let path = match path.strip_prefix(b"/mnt") {
                Some(rest) if !self.is_real() => [mnt.as_slice(), rest].concat(),
                _ => path,
            };
            for p in crate::guard::expand_user_path(&mnt, &path, &mount_points) {
                protected.push((label.clone(), p));
            }
        }
        Some(crate::guard::Facts {
            mnt, mount_points, protected,
            typed_bytes: settings.typed_bytes, allow_protected: settings.allow_protected,
        })
    }

    /// Stand-in mount table for a pretend server in tests. A real server always uses the
    /// kernel's table; without one, nothing can be deleted.
    fn pretend_mounts(&self, _mnt: &Path) -> Vec<Vec<u8>> {
        #[cfg(test)]
        {
            let mut v = vec![b"/".to_vec(), bytes(_mnt)];
            for name in self.volumes(_mnt).into_iter().chain(["user".to_string(), "user0".to_string()]) {
                v.push(bytes(&_mnt.join(name)));
            }
            return v;
        }
        #[cfg(not(test))]
        Vec::new()
    }

    /// Where the saved scan goes when left on automatic: an `inventoryx` folder inside the
    /// `appdata` share of the first pool that has one. Never the flash drive, and never a
    /// pool that is not mounted.
    pub fn default_index_dir(&self) -> Option<PathBuf> {
        let mnt = self.unraid_mnt.as_ref()?;
        let vols = self.volumes(mnt);
        self.pools(mnt).into_iter().filter(|p| vols.contains(p))
            .map(|p| mnt.join(p).join("appdata"))
            .find(|p| p.is_dir())
            .map(|p| p.join("inventoryx"))
    }

    pub fn targets(&self) -> Vec<Target> {
        if let Some(syn) = &self.synology { return self.synology_targets(syn); }
        let mut out = Vec::new();
        let Some(mnt) = &self.unraid_mnt else {
            for (label, path) in [("Computer", "/".to_string()), ("Home", std::env::var("HOME").unwrap_or_default())] {
                if path.is_empty() { continue; }
                let (total, free) = fs_space(path.as_bytes());
                out.push(Target { id: format!("path:{path}"), label: label.into(), detail: path, group: "Volumes", total, free });
            }
            return out;
        };
        let vols = self.volumes(mnt);
        let (mut total, mut free) = (0, 0);
        let (mut array_total, mut array_free, mut array_disks) = (0, 0, 0);
        let mut vol_targets = Vec::new();
        for v in &vols {
            let p = mnt.join(v);
            let (t, f) = fs_space(&bytes(&p));
            total += t;
            free += f;
            let is_disk = v.strip_prefix("disk").map_or(false, |d| d.parse::<u32>().is_ok());
            if is_disk {
                array_total += t;
                array_free += f;
                array_disks += 1;
            }
            vol_targets.push(Target {
                id: format!("{}:{v}", if is_disk { "disk" } else { "pool" }),
                label: v.clone(), detail: p.to_string_lossy().into_owned(),
                group: if is_disk { "Array disks" } else { "Pools" }, total: t, free: f,
            });
        }
        if !vols.is_empty() {
            out.push(Target {
                id: "server".into(), label: "Whole server".into(),
                detail: format!("{} disks and pools, by share", vols.len()), group: "Server", total, free,
            });
        }
        if array_disks > 0 {
            out.push(Target {
                id: "array".into(), label: "Array".into(),
                detail: format!("{array_disks} array disks, by share"), group: "Server",
                total: array_total, free: array_free,
            });
        }
        out.extend(vol_targets);
        for s in self.shares(mnt) {
            let n = vols.iter().filter(|v| mnt.join(v).join(&s).is_dir()).count();
            out.push(Target {
                id: format!("share:{s}"), label: s.clone(),
                detail: format!("on {n} {}", if n == 1 { "disk" } else { "disks" }),
                group: "Shares", total: 0, free: 0,
            });
        }
        for d in subdirs(&mnt.join("disks")) {
            let p = mnt.join("disks").join(&d);
            let (t, f) = fs_space(&bytes(&p));
            out.push(Target { id: format!("path:{}", p.display()), label: d, detail: p.to_string_lossy().into_owned(),
                              group: "Unassigned devices", total: t, free: f });
        }
        out
    }

    pub fn spec_for(&self, id: &str) -> Option<ScanSpec> {
        if let Some(syn) = &self.synology { return self.synology_spec(syn, id); }
        let (kind, name) = id.split_once(':').unwrap_or((id, ""));
        if kind == "path" {
            if !name.starts_with('/') { return None; }
            let trimmed = if name.len() > 1 { name.trim_end_matches('/') } else { name };
            return Some(ScanSpec {
                label: trimmed.to_string(), display_root: trimmed.as_bytes().to_vec(),
                sources: vec![Source { label: trimmed.to_string(), path: trimmed.as_bytes().to_vec() }],
            });
        }
        let mnt = self.unraid_mnt.as_ref()?;
        let vols = self.volumes(mnt);
        let src = |v: &String, sub: Option<&str>| {
            let p = match sub { Some(s) => mnt.join(v).join(s), None => mnt.join(v) };
            Source { label: v.clone(), path: bytes(&p) }
        };
        match kind {
            "server" => Some(ScanSpec {
                label: "Whole server".into(), display_root: bytes(&mnt.join("user")),
                sources: vols.iter().map(|v| src(v, None)).collect(),
            }),
            "array" => {
                let disks = self.disks(mnt);
                let sources: Vec<Source> = vols.iter().filter(|v| disks.contains(v)).map(|v| src(v, None)).collect();
                if sources.is_empty() { return None; }
                // /mnt/user0 is Unraid's view of the shares without the pools.
                Some(ScanSpec { label: "Array".into(), display_root: bytes(&mnt.join("user0")), sources })
            }
            "disk" | "pool" => {
                if !vols.iter().any(|v| v == name) { return None; }
                Some(ScanSpec { label: name.into(), display_root: bytes(&mnt.join(name)),
                                sources: vec![src(&name.to_string(), None)] })
            }
            "share" => {
                if name.is_empty() || name.contains('/') || name.starts_with('.') { return None; }
                let sources: Vec<Source> = vols.iter().filter(|v| mnt.join(v).join(name).is_dir())
                    .map(|v| src(v, Some(name))).collect();
                if sources.is_empty() { return None; }
                Some(ScanSpec { label: name.into(), display_root: bytes(&mnt.join("user").join(name)), sources })
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::testutil::*;

    fn fake() -> (Platform, PathBuf) {
        let root = fixture("unraid");
        let mnt = root.join("mnt");
        write(&mnt.join("disk1/Media/a.mkv"), 10);
        write(&mnt.join("disk2/Media/b.mkv"), 10);
        write(&mnt.join("disk10/media/c.mkv"), 10);
        write(&mnt.join("cache/appdata/x"), 10);
        write(&mnt.join("user/Media/a.mkv"), 10);
        write(&root.join("pools/cache.cfg"), 1);
        std::fs::create_dir_all(mnt.join("disks")).unwrap();
        (Platform { unraid_mnt: Some(mnt.clone()), pools_cfg: root.join("pools"), boot_config: root.join("config"), synology: None }, mnt)
    }

    #[test]
    fn lists_server_disks_pools_and_shares() {
        let (p, _) = fake();
        let ids: Vec<String> = p.targets().into_iter().map(|t| t.id).collect();
        assert_eq!(ids, ["server", "array", "disk:disk1", "disk:disk2", "disk:disk10", "pool:cache",
                         "share:Media", "share:appdata", "share:media"]);
    }

    #[test]
    fn delete_settings_default_to_off_and_safe() {
        let (p, _) = fake();
        assert_eq!(p.delete_settings(), DeleteSettings { enabled: false, typed_bytes: 10_000_000_000, allow_protected: false });
        write(&p.boot_config.join("plugins/inventoryx/placeholder"), 1);
        std::fs::write(p.boot_config.join("plugins/inventoryx/inventoryx.cfg"),
            "TYPED_DELETE_GB=\"25\"\nALLOW_PROTECTED=\"yes\"\nDELETE_ENABLED=\"yes\"\n").unwrap();
        assert_eq!(p.delete_settings(), DeleteSettings { enabled: true, typed_bytes: 25_000_000_000, allow_protected: true });
        std::fs::write(p.boot_config.join("plugins/inventoryx/inventoryx.cfg"), "TYPED_DELETE_GB=\"999999999\"\n").unwrap();
        assert_eq!(p.delete_settings().typed_bytes, 1_000_000_000_000);
        std::fs::write(p.boot_config.join("plugins/inventoryx/inventoryx.cfg"),
            "TYPED_DELETE_GB=\"lots\"\nALLOW_PROTECTED=\"true\"\nDELETE_ENABLED=\"YES\"\n").unwrap();
        assert_eq!(p.delete_settings(), DeleteSettings { enabled: false, typed_bytes: 10_000_000_000, allow_protected: false });
        // never on a machine that is not Unraid, whatever a file says
        let other = Platform { unraid_mnt: None, pools_cfg: "/nonexistent".into(), boot_config: p.boot_config.clone(), synology: None };
        std::fs::write(p.boot_config.join("plugins/inventoryx/inventoryx.cfg"), "DELETE_ENABLED=\"yes\"\n").unwrap();
        assert!(!other.delete_settings().enabled);
    }

    #[test]
    fn protected_paths_come_from_unraid_settings() {
        let (p, _) = fake();
        let labels: Vec<(String, String)> = p.protected_paths().into_iter()
            .map(|(l, path)| (l, String::from_utf8(path).unwrap())).collect();
        assert_eq!(labels, [("Docker image".to_string(), "/mnt/user/system/docker/docker.img".to_string()),
                            ("VM image".to_string(), "/mnt/user/system/libvirt/libvirt.img".to_string())]);
        write(&p.boot_config.join("docker.cfg"), 0);
        std::fs::write(p.boot_config.join("docker.cfg"),
            "DOCKER_ENABLED=\"yes\"\nDOCKER_IMAGE_FILE=\"/mnt/cache/docker-data/\"\n").unwrap();
        assert_eq!(p.protected_paths()[0].1, b"/mnt/cache/docker-data".to_vec());
    }

    #[test]
    fn share_reads_underlying_disks_not_user_mount() {
        let (p, mnt) = fake();
        let spec = p.spec_for("share:Media").unwrap();
        assert_eq!(spec.display_root, bytes(&mnt.join("user/Media")));
        let paths: Vec<Vec<u8>> = spec.sources.iter().map(|s| s.path.clone()).collect();
        let mut expected = vec![bytes(&mnt.join("disk1/Media")), bytes(&mnt.join("disk2/Media"))];
        if !case_sensitive_fs() { expected.push(bytes(&mnt.join("disk10/Media"))); }
        assert_eq!(paths, expected);
        assert_eq!(p.spec_for("server").unwrap().sources.len(), 4);
        let array = p.spec_for("array").unwrap();
        assert_eq!(array.sources.len(), 3, "array disks only, no pools");
        assert_eq!(array.display_root, bytes(&mnt.join("user0")));
        assert!(p.spec_for("share:../etc").is_none());
        assert!(p.spec_for("share:Nope").is_none());
        assert!(p.spec_for("disk:user").is_none());
        assert!(p.spec_for("path:relative").is_none());
        assert_eq!(p.default_index_dir(), Some(mnt.join("cache/appdata/inventoryx")));
        let none = Platform { unraid_mnt: None, pools_cfg: "/nonexistent".into(), boot_config: "/nonexistent".into(), synology: None };
        assert_eq!(none.default_index_dir(), None);
        assert_eq!(p.spec_for("path:/tmp/").unwrap().display_root, b"/tmp".to_vec());
    }
}

#[cfg(test)]
mod synology_tests {
    use super::*;
    use crate::scan::testutil::*;

    /// A pretend NAS with invented names: one volume with shares and DSM's own folders, three
    /// external drives (one read-only in its super block only), and the second mounts of
    /// the shares that the Container Manager makes below `@appdata`.
    fn nas() -> (Platform, PathBuf) {
        let root = fixture("synology");
        let host = root.join("host");
        for f in ["volume1/photo/a.jpg", "volume1/docs/b.txt", "volume1/@appdata/x", "volume1/#snapshot/y",
                  "volume1/.hidden/z", "volume1/lost+found/q", "volumeSATA1/satashare1-1/f",
                  "volumeSATA2/satashare2-1/g", "volumeUSB1/usbshare1-1/h", "other/o"] {
            write(&host.join(f), 10);
        }
        std::os::unix::fs::symlink("/etc", host.join("volume1/photo/out")).unwrap();
        let h = host.to_str().unwrap();
        let table = format!(
            "30 1 0:30 /@syno {h}/volume1 rw,relatime - btrfs /dev/vg1/volume_1 rw,space_cache=v2\n\
             31 30 0:30 /@syno/photo {h}/volume1/@appdata/ContainerManager/all_shares/photo rw - btrfs /dev/vg1/volume_1 rw\n\
             32 1 8:49 / {h}/volumeSATA1/satashare1-1 rw,relatime - hfsplus /dev/sata4p1 ro\n\
             33 1 8:81 / {h}/volumeSATA2/satashare2-1 rw,relatime - ext4 /dev/sata5p1 rw\n\
             34 1 8:97 / {h}/volumeUSB1/usbshare1-1 ro,relatime - ext4 /dev/usb1p1 rw\n\
             35 30 0:31 / {h}/volume1/@docker rw - btrfs /dev/vg1/volume_1 rw\n\
             36 1 0:5 / {h}/proc rw - proc proc rw\n");
        let mountinfo = root.join("mountinfo");
        std::fs::write(&mountinfo, table).unwrap();
        let syn = Synology { host_root: host.clone(), mountinfo };
        (Platform { unraid_mnt: None, pools_cfg: "/nonexistent".into(), boot_config: "/nonexistent".into(),
                    synology: Some(syn) }, host)
    }

    #[test]
    fn reads_the_read_only_flag_from_mount_and_super_block() {
        let t = b"1 0 0:1 / /a rw,relatime - ext4 /dev/x rw\n2 0 0:2 / /b rw - hfsplus /dev/y ro\n\
                  3 0 0:3 / /c ro - ext4 /dev/z rw\n4 0 0:4 / /d\\040e rw - ext4 /dev/w rw,ro_x\nbroken\n";
        let m = parse_mounts(t);
        assert_eq!(m.iter().map(|m| m.read_only).collect::<Vec<_>>(), [false, true, true, false]);
        assert_eq!(m[3].point, b"/d e");
        assert_eq!((m[1].fstype.as_str(), m[1].source.as_str()), ("hfsplus", "/dev/y"));
    }

    #[test]
    fn names_only_real_drives() {
        for (rel, label) in [("/volume1", "Volume 1"), ("/volume12", "Volume 12"),
                             ("/volumeSATA1/satashare1-1", "SATA 1: satashare1-1"),
                             ("/volumeUSB2/usbshare", "USB 2: usbshare")] {
            assert_eq!(classify(rel).map(|c| c.1).as_deref(), Some(label), "{rel}");
        }
        for rel in ["", "/", "/proc", "/volume", "/volumeX", "/volume1/@docker", "/volume1/photo",
                    "/volumeUSB1", "/volumeUSB1/satashare1", "/volumeSATA/satashare1-1",
                    "/volume1/@appdata/ContainerManager/all_shares/photo", "/volumeUSB1/usbshare1-1/x"] {
            assert!(classify(rel).is_none(), "{rel}");
        }
    }

    #[test]
    fn lists_volumes_external_drives_and_shared_folders() {
        let (p, _) = nas();
        let t = p.targets();
        let ids: Vec<&str> = t.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["vol:volume1", "ext:volumeSATA1/satashare1-1", "ext:volumeSATA2/satashare2-1",
                         "ext:volumeUSB1/usbshare1-1", "share:volume1/docs", "share:volume1/photo"]);
        assert_eq!(t[1].label, "SATA 1: satashare1-1");
        assert_eq!(t[1].detail, "hfsplus, /dev/sata4p1, read-only");
        assert_eq!(t[2].detail, "ext4, /dev/sata5p1");
        assert_eq!(t[3].detail, "ext4, /dev/usb1p1, read-only");
        assert_eq!((t[0].group, t[1].group, t[4].group), ("Volumes", "External drives", "Shared folders"));
        assert!(t[0].total > 0 && t[1].total > 0);
        assert!(p.is_synology() && !p.is_unraid() && p.delete_facts().is_none() && !p.delete_settings().enabled);
    }

    #[test]
    fn a_drive_without_a_mount_entry_is_not_listed() {
        let (p, host) = nas();
        std::fs::write(&p.synology.as_ref().unwrap().mountinfo, format!("1 0 0:1 / {}/volume1 rw - btrfs /dev/v rw\n", host.display())).unwrap();
        let ids: Vec<String> = p.targets().into_iter().map(|t| t.id).collect();
        assert_eq!(ids, ["vol:volume1", "share:volume1/docs", "share:volume1/photo"]);
        std::fs::remove_file(&p.synology.as_ref().unwrap().mountinfo).unwrap();
        assert!(p.targets().is_empty());
    }

    #[test]
    fn scan_specs_point_into_the_host_root_and_show_nas_paths() {
        let (p, host) = nas();
        let spec = p.spec_for("vol:volume1").unwrap();
        assert_eq!((spec.label.as_str(), spec.display_root.as_slice()), ("Volume 1", b"/volume1".as_slice()));
        assert_eq!(spec.sources[0].path, bytes(&host.join("volume1")));
        let ext = p.spec_for("ext:volumeSATA1/satashare1-1").unwrap();
        assert_eq!(ext.display_root, b"/volumeSATA1/satashare1-1".to_vec());
        assert_eq!(ext.sources[0].path, bytes(&host.join("volumeSATA1/satashare1-1")));
        let share = p.spec_for("share:volume1/photo").unwrap();
        assert_eq!((share.label.as_str(), share.display_root.as_slice()), ("photo", b"/volume1/photo".as_slice()));
        // the wrong kind for a name, and names that are not drives
        for id in ["vol:volumeSATA1/satashare1-1", "ext:volume1", "vol:volume9", "vol:proc", "ext:", "nope:volume1", "volume1"] {
            assert!(p.spec_for(id).is_none(), "{id}");
        }
    }

    #[test]
    fn shared_folder_names_cannot_leave_the_volume() {
        let (p, _) = nas();
        for id in ["share:volume1/../other", "share:volume1/..", "share:volume1/@appdata", "share:volume1/#snapshot",
                   "share:volume1/.hidden", "share:volume1/lost+found", "share:volume1/nope", "share:volume1/photo/out",
                   "share:volume1/", "share:volume1", "share:volumeSATA1/f", "share:other/o"] {
            assert!(p.spec_for(id).is_none(), "{id}");
        }
    }

    #[test]
    fn typed_paths_must_lie_on_a_drive() {
        let (p, host) = nas();
        let ok = p.spec_for("path:/volume1/photo/").unwrap();
        assert_eq!(ok.display_root, b"/volume1/photo".to_vec());
        assert_eq!(std::fs::canonicalize(OsStrExtPath(&ok.sources[0].path).path()).unwrap(),
                   std::fs::canonicalize(host.join("volume1/photo")).unwrap());
        assert!(p.spec_for("path:/volumeSATA1/satashare1-1").is_some());
        assert!(p.spec_for("path:/volume1").is_some());
        for id in ["path:/", "path:", "path:relative", "path:/other", "path:/volume1/../other", "path:/../..",
                   "path:/volume1/photo/out", "path:/volume1/nope", "path:/etc", "path:/volume1/photo/../../other"] {
            assert!(p.spec_for(id).is_none(), "{id}");
        }
    }

    /// A scan of a share lists only that share, found through the same host root.
    #[test]
    fn a_share_scans_through_the_host_root() {
        let (p, _) = nas();
        let ix = crate::scan::start(p.spec_for("share:volume1/docs").unwrap(), std::sync::Arc::new(crate::kinds::KindTable::new()),
                                    std::sync::Arc::new(crate::scan::Progress::default())).unwrap();
        assert_eq!(ix.nodes[0].files, 1);
        assert_eq!(ix.display_root, b"/volume1/docs".to_vec());
    }

    struct OsStrExtPath<'a>(&'a [u8]);
    impl OsStrExtPath<'_> {
        fn path(&self) -> &Path { Path::new(std::ffi::OsStr::from_bytes(self.0)) }
    }
}

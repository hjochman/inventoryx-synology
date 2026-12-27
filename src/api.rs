// InventoryX — HTTP routes. Everything reads, except `delete` (and its on/off switch),
// which is guarded by guard.rs and carried out by remove.rs.
// GPL-3.0-or-later.

use crate::auth::{Auth, Verdict as Login};
use crate::guard::{self, Facts};
use crate::http::{Request, Response};
use crate::index::*;
use crate::kinds::{self, KindTable};
use crate::layout::{self, LayoutOpts};
use crate::platform::Platform;
use crate::scan::{self, Progress};
use crate::stats;
use serde_json::{json, Value};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone)]
pub struct Loaded {
    pub index: Index,
    pub colors: Vec<[f32; 3]>,
    pub id: u64,
    /// The target id this scan was started from, so it can be refreshed.
    pub target: String,
    /// Loaded from the saved copy rather than scanned by this run of the program.
    pub from_disk: bool,
    /// Something was deleted through InventoryX since the scan.
    pub has_removals: bool,
    /// Part of the scan is on ZFS, which InventoryX has not been tested on.
    pub zfs: bool,
    /// The scan included the Synology system folders.
    pub system: bool,
    /// The saved copy is pinned, so rotation never removes it.
    pub pinned: bool,
}

/// How many unpinned saved scans of a target are kept unless `IX_KEEP_SCANS` says otherwise.
pub const DEFAULT_KEEP_SCANS: usize = 30;

/// Where the finished scan is saved so it survives a restart.
pub enum Store {
    Off,
    Dir(std::path::PathBuf),
}

struct Job {
    running: bool,
    progress: Arc<Progress>,
    started: Instant,
    label: String,
    error: Option<String>,
}

pub struct App {
    loaded: RwLock<Option<Arc<Loaded>>>,
    job: Mutex<Job>,
    platform: Platform,
    store: Store,
    /// Set once the saved scan has been loaded, found damaged, or made stale by a new scan.
    load_settled: std::sync::atomic::AtomicBool,
    /// Where the scan was saved, or why it could not be.
    saved: Mutex<Result<Option<String>, String>>,
    /// One delete at a time.
    deleting: Mutex<()>,
    del_job: Mutex<DelJob>,
    /// The function that removes a path from disk. Always `remove::remove`, except in
    /// tests, which substitute a recorder so that no test ever deletes anything.
    remover: crate::remove::Remover,
    /// The login: it tells who is logged in and asks for the password again before deleting.
    /// Without one (IX_AUTH=off) every route is open and nothing can be deleted.
    auth: Option<Arc<Auth>>,
    /// Deleting is switched on until then. In memory only: a restart switches it off.
    delete_until: Mutex<Option<Instant>>,
    /// The clock the 30 minutes are measured with. Tests move it.
    clock: Box<dyn Fn() -> Instant + Send + Sync>,
    /// Whether the filesystem holding a path is mounted read-only. Tests replace it.
    read_only: fn(&[u8]) -> bool,
    /// Unpinned saved scans kept per target; 0 keeps every scan (`IX_KEEP_SCANS`).
    keep_scans: std::sync::atomic::AtomicUsize,
}

/// How long deleting stays switched on after the password was typed.
const DELETE_WINDOW: Duration = Duration::from_secs(30 * 60);

/// A delete that passed every guard, with what is on disk right now.
struct Checked {
    paths: Vec<Vec<u8>>,
    /// The path as the page shows it. The user must type it exactly.
    path: String,
    /// The password is asked for again (a whole share, or the top of a delete folder).
    needs_password: bool,
    /// The share to move the item out of, into its `#recycle` folder, if that is possible.
    recycle_share: Option<Vec<u8>>,
    is_dir: bool,
    files: u64,
    bytes: u64,
    token: String,
    mounts: std::collections::HashSet<Vec<u8>>,
}

#[derive(Default)]
struct DelJob {
    active: bool,
    label: String,
    total: u64,
    done: Arc<std::sync::atomic::AtomicU64>,
    error: Option<String>,
}

/// Stands in for the real removal in test builds, so that a test which forgets to
/// install its own recorder fails loudly instead of deleting something.
#[cfg(test)]
fn default_remover() -> crate::remove::Remover {
    |_, _, _, _, _| panic!("a test reached the real delete; install a recorder")
}
#[cfg(not(test))]
fn default_remover() -> crate::remove::Remover { crate::remove::remove }

const INDEX_HTML: &str = include_str!("../web/index.html");
const APP_JS: &str = include_str!("../web/app.js");
const I18N_JS: &str = include_str!("../web/i18n.js");
const TREEMAP_JS: &str = include_str!("../web/treemap.js");
const OUTLINE_JS: &str = include_str!("../web/outline.js");
const STYLE_CSS: &str = include_str!("../web/style.css");

fn text(b: &[u8]) -> String { String::from_utf8_lossy(b).into_owned() }

/// What the page sends to delete something.
struct DeleteReq<'a> {
    /// Who is logged in, for the audit log and the password check.
    user: &'a str,
    scan: &'a str,
    id: u32,
    token: &'a str,
    /// The full path, typed exactly as the page shows it.
    confirm_path: &'a str,
    /// The password again, for a whole share.
    password: &'a str,
    /// Move to the share's `#recycle` instead of deleting.
    recycle: bool,
}

/// The share whose `#recycle` folder the item can be moved into: it has one (a real folder,
/// not a link), the item is not in it already, and both are on the same filesystem.
fn recycle_share(facts: &Facts, paths: &[Vec<u8>]) -> Option<Vec<u8>> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    let [path] = paths else { return None };
    let (share, inside) = guard::split_share(&facts.host_root, path)?;
    if inside == b"#recycle" || inside.starts_with(b"#recycle/") { return None; }
    let bin = std::fs::symlink_metadata(std::ffi::OsStr::from_bytes(&[share.as_slice(), b"/#recycle"].concat())).ok()?;
    let item = std::fs::symlink_metadata(std::ffi::OsStr::from_bytes(path)).ok()?;
    (bin.is_dir() && bin.dev() == item.dev()).then_some(share)
}

/// A line of the audit log holds one record: control characters (a new line in a file name)
/// would break it.
fn clean(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { '?' } else { c }).collect()
}

/// `1970-01-01T00:00:00Z`, from seconds since 1970 (UTC).
pub fn iso_utc(secs: u64) -> String {
    let (days, rem) = ((secs / 86_400) as i64, secs % 86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + (month <= 2) as i64;
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

fn node_json(ix: &Index, id: u32) -> Value {
    let n = &ix.nodes[id as usize];
    json!({
        "id": id, "name": text(ix.name(id)), "dir": n.is_dir(), "logical": n.logical,
        "physical": n.physical, "full_logical": n.full_logical, "full_physical": n.full_physical,
        "nlink": n.nlink, "kind": n.kind, "files": n.files, "children": n.child_count,
        "flags": n.flags,
        "source": ix.sources.get(n.source as usize).map(|s| s.label.clone()),
    })
}

fn node_with_path(ix: &Index, id: u32) -> Value {
    let mut v = node_json(ix, id);
    let parent = ix.nodes[id as usize].parent;
    v["folder"] = json!(text(&ix.display_path(parent)));
    v
}

impl App {
    pub fn new(platform: Platform, store: Store, auth: Option<Arc<Auth>>) -> Arc<Self> {
        Arc::new(App {
            loaded: RwLock::new(None),
            job: Mutex::new(Job { running: false, progress: Arc::new(Progress::default()),
                                  started: Instant::now(), label: String::new(), error: None }),
            platform, store,
            load_settled: std::sync::atomic::AtomicBool::new(false),
            saved: Mutex::new(Ok(None)),
            deleting: Mutex::new(()),
            del_job: Mutex::new(DelJob::default()),
            remover: default_remover(),
            auth,
            delete_until: Mutex::new(None),
            clock: Box::new(Instant::now),
            read_only: scan::is_read_only,
            keep_scans: std::sync::atomic::AtomicUsize::new(DEFAULT_KEEP_SCANS),
        })
    }

    pub fn set_keep_scans(&self, keep: usize) { self.keep_scans.store(keep, Relaxed); }

    /// Removes saved scans beyond the number to keep, and damaged files. Logs a line only
    /// when something was removed.
    pub fn housekeeping(&self) {
        let Some(dir) = self.store_dir() else { return };
        let r = crate::persist::rotate(&dir, self.keep_scans.load(Relaxed));
        if r.old > 0 || r.damaged > 0 {
            crate::log::info(&format!("housekeeping: removed {} old scans, {} damaged files", r.old, r.damaged));
        }
    }

    /// Runs `housekeeping` once every 24 hours for as long as the program runs.
    pub fn spawn_housekeeping(self: &Arc<Self>) {
        let app = self.clone();
        let spawned = std::thread::Builder::new().name("housekeeping".into()).spawn(move || loop {
            std::thread::sleep(Duration::from_secs(24 * 3600));
            app.housekeeping();
        });
        if let Err(e) = spawned { crate::log::info(&format!("housekeeping could not be started: {e}")); }
    }

    /// Seconds deleting stays switched on; 0 when it is off.
    fn delete_remaining(&self) -> u64 {
        let until = *self.delete_until.lock().unwrap();
        let left = until.map_or(Duration::ZERO, |u| u.saturating_duration_since((self.clock)()));
        if left.is_zero() { 0 } else { left.as_secs().max(1) }
    }

    fn require_window(&self) -> Result<(), (u16, String)> {
        if self.delete_remaining() == 0 {
            return Err((403, "Deleting is switched off. Switch it on in the settings first.".into()));
        }
        Ok(())
    }

    /// Appends one line to `audit.log` in the data folder: time, user, action, path, files,
    /// bytes and result, separated by tabs. The password never goes in. The file is created
    /// readable by the owner only.
    fn audit(&self, user: &str, action: &str, path: &str, files: u64, bytes: u64, result: &str) -> std::io::Result<()> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let file = self.store_dir().map(|d| d.join("audit.log"))
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::Other, "there is no data folder for it"))?;
        let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let line = format!("{}\t{}\t{action}\t{}\t{files}\t{bytes}\t{}\n",
                           iso_utc(secs), clean(&user), clean(path), clean(result));
        std::fs::OpenOptions::new().create(true).append(true).mode(0o600).open(file)?.write_all(line.as_bytes())
    }

    /// Switches deleting on for 30 minutes after the password was typed again.
    fn delete_enable(&self, user: &str, body: &Value) -> Result<Value, (u16, String)> {
        let drive = body["drive"].as_str().unwrap_or("");
        let r = self.enable_checked(user, body, drive);
        if let Err((code, why)) = &r {
            if *code != 500 { let _ = self.audit(user, "enable", drive, 0, 0, &format!("refused: {why}")); }
        }
        r
    }

    fn enable_checked(&self, user: &str, body: &Value, drive: &str) -> Result<Value, (u16, String)> {
        let Some(auth) = &self.auth else { return Err((403, "Deleting needs the login.".into())) };
        let roots = self.platform.delete_roots();
        if roots.is_empty() {
            return Err((403, "Deleting is not set up on this server (IX_DELETE_ROOTS).".into()));
        }
        if body["understood"] != true {
            return Err((400, "Confirm that you know deleting is final.".into()));
        }
        if !roots.iter().any(|r| r.name == drive) {
            return Err((400, "Type the name of the drive exactly.".into()));
        }
        match auth.check_password(user, body["password"].as_str().unwrap_or("")) {
            Login::Allowed => {}
            Login::Denied => return Err((403, "Wrong password.".into())),
            Login::Locked => return Err((429, "Too many failed attempts, try again later.".into())),
            Login::Unavailable => return Err((503, "The password could not be checked.".into())),
        }
        // Without a log nothing may be deleted, so do not even switch it on.
        self.audit(user, "enable", drive, 0, 0, "ok")
            .map_err(|e| (500, format!("The audit log cannot be written ({e}). Deleting stays off.")))?;
        *self.delete_until.lock().unwrap() = Some((self.clock)() + DELETE_WINDOW);
        Ok(json!({ "ok": true, "remaining": DELETE_WINDOW.as_secs() }))
    }

    fn delete_disable(&self, user: &str) -> Value {
        *self.delete_until.lock().unwrap() = None;
        let _ = self.audit(user, "disable", "-", 0, 0, "ok");
        json!({ "ok": true })
    }

    /// Applies every guard to node `id` and looks at what is on disk now. Reads only.
    fn delete_checked(&self, l: &Loaded, id: u32) -> Result<Checked, (u16, String)> {
        use std::os::unix::ffi::OsStrExt;
        let Some(facts) = self.platform.delete_facts() else {
            return Err((403, "Deleting is not set up on this server (IX_DELETE_ROOTS).".into()));
        };
        let ix = &l.index;
        let node = &ix.nodes[id as usize];
        // Only paths that exist now.
        let mut paths: Vec<Vec<u8>> = ix.paths_on_disk(id).into_iter()
            .filter(|p| std::fs::symlink_metadata(std::ffi::OsStr::from_bytes(p)).is_ok())
            .collect();
        paths.sort();
        paths.dedup();
        let needs_password = match guard::judge(&facts, &guard::Item {
            paths: paths.clone(), is_scan_root: id == ROOT, flags: node.flags,
        }) {
            guard::Verdict::Blocked(why) => return Err((403, why)),
            guard::Verdict::Allowed { needs_password } => needs_password,
        };
        if paths.iter().any(|p| (self.read_only)(p)) {
            return Err((403, "This drive is mounted read-only, so nothing on it can be deleted.".into()));
        }
        // The rules were applied to the path as written. Make sure no folder on the way
        // has since become a link to somewhere else.
        for p in &paths {
            let parent = std::path::Path::new(std::ffi::OsStr::from_bytes(p)).parent()
                .ok_or((403, "Not a usable path.".to_string()))?;
            let real = std::fs::canonicalize(parent).map_err(|e| (409, format!("{}: {e}. Refresh the scan.", parent.display())))?;
            if real != parent {
                return Err((403, format!(
                    "{} is now reached through a link. Refresh the scan and try again.", text(p))));
            }
        }

        let changed = |what: String| (409, format!("{what} Refresh the scan and try again."));
        let mounts: std::collections::HashSet<Vec<u8>> = facts.mount_points.iter().cloned().collect();
        let (mut files, mut bytes, mut newest) = (0u64, 0u64, i64::MIN);
        for p in &paths {
            let s = crate::remove::survey(p, node.is_dir(), &mounts).map_err(|e| changed(format!("Could not check {e}.")))?;
            if !node.is_dir() && node.flags & (F_HARDLINK_DUP | F_SYMLINK) == 0 && s.len != node.logical {
                return Err(changed("This file has changed since it was scanned.".into()));
            }
            files += s.files;
            bytes = bytes.saturating_add(s.bytes);
            newest = newest.max(s.newest_change);
        }
        if files != node.files as u64 {
            return Err(changed(format!(
                "This has changed since it was scanned: {} files then, {} now.", node.files, files)));
        }
        // Anything created, replaced, renamed or rewritten since the scan began moves a
        // change time forward. The user has not seen it, so it is not deleted.
        let scan_began = ix.finished.checked_sub(ix.duration).unwrap_or(ix.finished)
            .duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(i64::MAX);
        if newest >= scan_began {
            return Err(changed("Something here has changed since it was scanned.".into()));
        }

        // What is really on disk, with every hard link counted in full.
        let bytes = bytes.max(node.physical).max(node.logical);
        // Ties the confirmation the user saw to exactly this item, these paths and this
        // content. A request with another token is refused.
        let mut h: u64 = 0xcbf29ce484222325;
        let mut mix = |b: &[u8]| for &x in b.iter().chain(&[0xffu8]) { h = (h ^ x as u64).wrapping_mul(0x100000001b3); };
        mix(l.id.to_string().as_bytes());
        mix(&id.to_le_bytes());
        for p in &paths { mix(p); }
        mix(&[node.is_dir() as u8]);
        mix(&files.to_le_bytes());
        mix(&bytes.to_le_bytes());
        mix(&newest.to_le_bytes());
        let recycle_share = recycle_share(&facts, &paths);
        Ok(Checked { paths, path: text(&ix.display_path(id)), needs_password, recycle_share, is_dir: node.is_dir(),
                     files, bytes, token: format!("{h:016x}"), mounts })
    }

    fn delete_check(&self, l: &Loaded, id: u32) -> Value {
        let ix = &l.index;
        let node = &ix.nodes[id as usize];
        let mut v = json!({
            "allowed": false, "reason": Value::Null, "needs_password": false, "recycle_available": false,
            "name": text(ix.name(id)), "path": text(&ix.display_path(id)), "paths": [],
            "dir": node.is_dir(), "files": node.files, "bytes": node.physical.max(node.logical),
            "frees": ix.freed(id).1, "frees_less": ix.freed(id).1 < node.full_physical, "token": Value::Null,
        });
        match self.delete_checked(l, id) {
            Err((_, why)) => v["reason"] = json!(why),
            Ok(c) => {
                v["allowed"] = json!(true);
                v["needs_password"] = json!(c.needs_password);
                v["recycle_available"] = json!(c.recycle_share.is_some());
                v["paths"] = json!(c.paths.iter().map(|p| text(p)).collect::<Vec<_>>());
                v["files"] = json!(c.files);
                v["bytes"] = json!(c.bytes);
                v["token"] = json!(c.token);
            }
        }
        v
    }

    fn log(&self, line: &str) {
        eprintln!("inventoryx: {line}");
    }

    /// Starts deleting node `id` for good (or moving it to the recycle bin), if every guard
    /// agrees. The work runs in the background; `status` reports its progress and outcome.
    /// Every attempt after deleting was switched on leaves a line in the audit log.
    fn delete(self: &Arc<Self>, r: &DeleteReq) -> Result<Value, (u16, String)> {
        self.require_window()?;
        let action = if r.recycle { "recycle" } else { "delete" };
        let (path, files, bytes) = self.loaded().filter(|l| l.id.to_string() == r.scan)
            .and_then(|l| l.index.node(r.id).map(|n| (text(&l.index.display_path(r.id)), n.files as u64, n.physical.max(n.logical))))
            .unwrap_or_else(|| ("-".to_string(), 0, 0));
        let result = self.delete_checked_and_start(r, action);
        if let Err((_, why)) = &result {
            let _ = self.audit(r.user, action, &path, files, bytes, &format!("refused: {why}"));
        }
        result
    }

    fn delete_checked_and_start(self: &Arc<Self>, r: &DeleteReq, action: &'static str) -> Result<Value, (u16, String)> {
        let id = r.id;
        let _one_at_a_time = self.deleting.lock().unwrap();
        if self.job.lock().unwrap().running { return Err((409, "A scan is running.".into())); }
        if self.del_job.lock().unwrap().active { return Err((409, "Another delete is still running.".into())); }
        let Some(l) = self.loaded() else { return Err((409, "No scan loaded.".into())) };
        // The request must name the scan it was made against: ids mean nothing in another.
        if l.id.to_string() != r.scan {
            return Err((409, "The scan has changed since this page loaded. Reload the page.".into()));
        }
        if id as usize >= l.index.nodes.len() { return Err((400, "Unknown item.".into())); }
        let c = self.delete_checked(&l, id)?;
        if r.token.is_empty() || c.token != r.token {
            return Err((409, "This item is not what the confirmation showed. Close the dialog and try again.".into()));
        }
        if r.confirm_path != c.path {
            return Err((400, "Type the full path exactly to confirm.".into()));
        }
        if c.needs_password {
            let login = self.auth.as_ref().map(|a| a.check_password(r.user, r.password));
            match login {
                Some(Login::Allowed) => {}
                Some(Login::Locked) => return Err((429, "Too many failed attempts, try again later.".into())),
                _ => return Err((403, "This needs your password. Type it again.".into())),
            }
        }
        // Moving to the recycle bin is never silently turned into a real delete.
        let to_bin = if r.recycle {
            Some(c.recycle_share.clone().ok_or((400,
                "This cannot be moved to a recycle bin: its share has no #recycle folder, or it is already in it, \
                 or on another filesystem. Nothing was changed.".to_string()))?)
        } else { None };
        let scan_id = l.id;
        let label = c.path.clone();
        drop(l);
        // No unlogged deletes: if the line cannot be written, nothing happens.
        self.audit(r.user, action, &c.path, c.files, c.bytes, "started")
            .map_err(|e| (500, format!("The audit log cannot be written ({e}). Nothing was changed.")))?;

        let done = Arc::new(std::sync::atomic::AtomicU64::new(0));
        *self.del_job.lock().unwrap() = DelJob { active: true, label: label.clone(), total: c.files, done: done.clone(), error: None };
        let app = self.clone();
        let (files, bytes, user) = (c.files, c.bytes, r.user.to_string());
        let spawned = std::thread::Builder::new().stack_size(32 * 1024 * 1024).spawn(move || {
            let mut error = None;
            for p in &c.paths {
                app.log(&format!("{action} {} ({} files, {} bytes)", text(p), c.files, c.bytes));
                let result = match &to_bin {
                    Some(share) => crate::remove::recycle(p, share).map(|_| done.store(c.files, Relaxed)),
                    None => (app.remover)(p, c.is_dir, &c.mounts, c.files, &done),
                };
                if let Err(e) = result {
                    app.log(&format!("{action} of {} failed: {e}", text(p)));
                    error = Some(match &to_bin {
                        Some(_) => format!("Could not move {} to the recycle bin: {e}. Nothing was changed.", text(p)),
                        None => format!("Could not delete {}: {e}. Part of it may already be gone; refresh the scan.", text(p)),
                    });
                    break;
                }
                app.log(&format!("{action} of {} done", text(p)));
            }
            if error.is_none() {
                // Take the item out of the index, then save the index again.
                let updated = {
                    let mut slot = app.loaded.write().unwrap();
                    match slot.as_mut() {
                        Some(arc) if arc.id == scan_id => {
                            let loaded = Arc::make_mut(arc);
                            let free = loaded.index.fs_free;
                            loaded.index.mark_removed(id);
                            // A move to the recycle bin gives nothing back.
                            if to_bin.is_some() { loaded.index.fs_free = free; }
                            loaded.has_removals = true;
                            Some(arc.clone())
                        }
                        _ => None,
                    }
                };
                if let (Some(loaded), Some(dir)) = (updated, app.store_dir()) {
                    *app.saved.lock().unwrap() = crate::persist::save(&dir, &loaded.index, &loaded.target, loaded.system)
                        .map(|_| Some(dir.to_string_lossy().into_owned()))
                        .map_err(|e| format!("The scan could not be saved to {}: {e}", dir.display()));
                }
            }
            let result = match &error { None => "ok".to_string(), Some(e) => format!("failed: {e}") };
            if let Err(e) = app.audit(&user, action, &label, c.files, c.bytes, &result) {
                app.log(&format!("the audit log could not be written: {e}"));
            }
            let mut job = app.del_job.lock().unwrap();
            job.active = false;
            job.error = error;
        });
        if let Err(e) = spawned {
            let mut job = self.del_job.lock().unwrap();
            job.active = false;
            job.error = Some(format!("Could not start: {e}"));
            return Err((500, e.to_string()));
        }
        Ok(json!({ "started": true, "files": files, "bytes": bytes, "recycle": r.recycle }))
    }

    fn store_dir(&self) -> Option<std::path::PathBuf> {
        match &self.store {
            Store::Off => None,
            Store::Dir(d) => Some(d.clone()),
        }
    }

    /// Loads the saved scan if there is one and nothing newer is in memory. Cheap to call
    /// again: after boot the pool holding it may not be mounted yet.
    pub fn load_saved(&self) {
        if self.load_settled.load(Relaxed) || self.job.lock().unwrap().running { return; }
        let Some(dir) = self.store_dir() else { return };
        if crate::persist::list(&dir).is_empty() { return; }
        self.load_settled.store(true, Relaxed);
        // Of all saved scans (one per target) the one finished last.
        if let Some((index, target, saved)) = crate::persist::load_latest(&dir) {
            let mut loaded = App::finish(index, target);
            loaded.from_disk = true;
            (loaded.system, loaded.pinned) = (saved.system, saved.pinned);
            let mut slot = self.loaded.write().unwrap();
            if slot.is_none() {
                crate::log::info(&format!("loaded the saved scan of {}", loaded.index.label));
                *slot = Some(Arc::new(loaded));
                *self.saved.lock().unwrap() = Ok(Some(dir.to_string_lossy().into_owned()));
            }
        }
    }

    fn loaded(&self) -> Option<Arc<Loaded>> { self.loaded.read().unwrap().clone() }

    /// What this server found at start, one line each: where it runs, which drives it sees,
    /// where scans are kept and whether deleting is possible.
    pub fn log_startup(&self) {
        use crate::log::info;
        if self.platform.is_synology() {
            info("platform: Synology (IX_HOST_ROOT is set)");
            let targets = self.platform.targets();
            if targets.is_empty() {
                info("drives: none found below IX_HOST_ROOT; check the volumes in the compose file");
            }
            for t in targets {
                info(&format!("drive: {} ({}), {} used of {}", t.label, t.detail,
                              crate::log::size(t.total.saturating_sub(t.free)), crate::log::size(t.total)));
            }
        } else {
            info("platform: generic Linux/Unix (no drive list, enter a folder to scan)");
        }
        match self.store_dir() {
            None => info("saved scans: off, a scan is lost when the server stops"),
            Some(dir) => {
                let saved = crate::persist::list(&dir);
                info(&format!("saved scans: {} in {}, {} pinned", saved.len(), dir.display(),
                              saved.iter().filter(|s| s.pinned).count()));
                match self.keep_scans.load(Relaxed) {
                    0 => info("saved scans: keeping all of them (IX_KEEP_SCANS=0)"),
                    n => info(&format!("saved scans: keeping the newest {n} per drive, pinned ones stay")),
                }
                for s in saved {
                    info(&format!("saved scan: {} ({} files, {})", s.label, s.files, crate::log::size(s.physical)));
                }
            }
        }
        let roots = self.platform.delete_roots();
        if roots.is_empty() {
            info("deleting: off");
        } else {
            for r in roots {
                info(&format!("deleting: possible in {}{}, after switching it on in the page", r.name,
                              if (self.read_only)(&r.path) { " (mounted read-only, so not here)" } else { "" }));
            }
        }
        info("ready");
    }

    /// Opens the saved scan of `target` (the one finished at `finished_ms`, else the newest)
    /// instead of scanning, for example of a drive that is not connected right now.
    pub fn open_saved(&self, target: &str, finished_ms: Option<u64>) -> Result<(), (u16, String)> {
        let dir = self.store_dir().ok_or((404, "This server has no folder for saved scans".to_string()))?;
        if self.job.lock().unwrap().running { return Err((409, "A scan is already running".into())); }
        if self.del_job.lock().unwrap().active { return Err((409, "A delete is still running".into())); }
        let (index, target, saved) = crate::persist::load(&dir, target, finished_ms)
            .ok_or((404, "There is no saved scan of this".to_string()))?;
        let mut loaded = App::finish(index, target);
        loaded.from_disk = true;
        (loaded.system, loaded.pinned) = (saved.system, saved.pinned);
        *self.loaded.write().unwrap() = Some(Arc::new(loaded));
        self.load_settled.store(true, Relaxed);
        *self.saved.lock().unwrap() = Ok(Some(dir.to_string_lossy().into_owned()));
        Ok(())
    }

    /// Removes a drive that is not connected from the remembered drives, together with its
    /// saved scan (the program's own file). A connected drive cannot be forgotten.
    pub fn forget_drive(&self, target: &str) -> Result<(), (u16, String)> {
        let dir = self.store_dir().ok_or((404, "This server has no folder for saved scans".to_string()))?;
        if !target.starts_with("ext:") { return Err((400, "Only external drives can be forgotten".into())); }
        if self.platform.targets().iter().any(|t| t.id == target) {
            return Err((400, "This drive is connected right now".into()));
        }
        let kept: Vec<crate::known::Known> = crate::known::load(&dir).into_iter().filter(|k| k.id != target).collect();
        crate::known::save(&dir, &kept).map_err(|e| (500, format!("Could not update the list of drives: {e}")))?;
        crate::persist::forget(&dir, target).map_err(|e| (500, format!("Could not remove the saved scan: {e}")))?;
        let mut slot = self.loaded.write().unwrap();
        if slot.as_ref().map_or(false, |l| l.target == target) { *slot = None; }
        Ok(())
    }

    /// The targets to scan, the external drives seen before (grey when not connected) and
    /// what is saved for each.
    fn targets_json(&self) -> Value {
        let present = self.platform.targets();
        let dir = self.store_dir();
        let saved = dir.as_ref().map(|d| crate::persist::list(d)).unwrap_or_default();
        let mut gone: Vec<crate::known::Known> = Vec::new();
        if let (true, Some(dir)) = (self.platform.is_synology(), &dir) {
            let now = std::time::SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            let connected: Vec<crate::known::Known> = present.iter().filter(|t| t.id.starts_with("ext:"))
                .map(|t| crate::known::Known { id: t.id.clone(), label: t.label.clone(), detail: t.detail.clone(),
                                               total: t.total, last_seen: 0 }).collect();
            let (known, dirty) = crate::known::update(crate::known::load(dir), &connected, now);
            // Not worth failing the page for; the drives are remembered on the next call.
            if dirty { let _ = crate::known::save(dir, &known); }
            gone = known.into_iter().filter(|k| !present.iter().any(|t| t.id == k.id)).collect();
        }
        // `saved` is newest first, so the first scan of a target is its newest.
        let saved_of = |id: &str| saved.iter().find(|s| s.target == id).map(|s| json!({
            "finished": s.finished_ms / 1000, "files": s.files, "physical": s.physical,
            "system": s.system, "pinned": s.pinned }));
        let count_of = |id: &str| saved.iter().filter(|s| s.target == id).count();
        let mut items: Vec<Value> = present.into_iter().map(|t| json!({
            "id": t.id, "label": t.label, "detail": t.detail, "group": t.group,
            "total": t.total, "free": t.free, "present": true, "saved": saved_of(&t.id),
            "saved_count": count_of(&t.id) })).collect();
        // Drives that are gone sit with the external drives, ahead of the shared folders.
        let at = items.iter().position(|i| i["group"] == "Shared folders").unwrap_or(items.len());
        let absent = gone.iter().map(|k| json!({
            "id": k.id, "label": k.label, "detail": "not connected", "group": "External drives",
            "total": k.total, "free": 0, "present": false, "last_seen": k.last_seen, "saved": saved_of(&k.id),
            "saved_count": count_of(&k.id) }));
        items.splice(at..at, absent);
        json!({ "targets": items })
    }

    /// Every saved scan of every target, newest first, and the space they take.
    fn scans_json(&self) -> Value {
        let saved = self.store_dir().map(|d| crate::persist::list(&d)).unwrap_or_default();
        let current = self.loaded().map(|l| (l.target.clone(), l.id));
        let scans: Vec<Value> = saved.iter().map(|s| json!({
            "target": s.target, "label": s.label, "finished": s.finished_ms / 1000, "finished_ms": s.finished_ms,
            "files": s.files, "physical": s.physical, "bytes": s.bytes, "pinned": s.pinned, "system": s.system,
            "current": current.as_ref().map_or(false, |(t, id)| *t == s.target && *id == s.finished_ms),
        })).collect();
        json!({ "keep": self.keep_scans.load(Relaxed), "total_bytes": saved.iter().map(|s| s.bytes).sum::<u64>(), "scans": scans })
    }

    /// Pins or unpins one saved scan.
    fn pin_saved(&self, target: &str, finished_ms: u64, pinned: bool) -> Result<(), (u16, String)> {
        let dir = self.store_dir().ok_or((404, "This server has no folder for saved scans".to_string()))?;
        let found = crate::persist::set_pinned(&dir, target, finished_ms, pinned)
            .map_err(|e| (500, format!("Could not pin the saved scan: {e}")))?;
        if !found { return Err((404, "There is no saved scan of this".into())); }
        if let Some(arc) = self.loaded.write().unwrap().as_mut() {
            if arc.target == target && arc.id == finished_ms { Arc::make_mut(arc).pinned = pinned; }
        }
        Ok(())
    }

    /// Removes one saved scan file. A scan that is open stays open.
    fn remove_saved(&self, target: &str, finished_ms: u64) -> Result<(), (u16, String)> {
        let dir = self.store_dir().ok_or((404, "This server has no folder for saved scans".to_string()))?;
        match crate::persist::remove(&dir, target, finished_ms) {
            Ok(true) => Ok(()),
            Ok(false) => Err((404, "There is no saved scan of this".into())),
            Err(e) => Err((500, format!("Could not remove the saved scan: {e}"))),
        }
    }

    pub fn finish(index: Index, target: String) -> Loaded {
        let st = stats::compute(&index, ROOT, false);
        let order: Vec<u16> = st.kinds.iter().map(|k| k.kind).collect();
        let colors = kinds::palette(&order, index.kinds.count());
        let id = index.finished.duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
        let has_removals = index.nodes.iter().any(|n| n.is_removed());
        let zfs = scan::any_on_filesystem(index.sources.iter().map(|s| s.path.as_slice()), "zfs");
        Loaded { index, colors, id, target, from_disk: false, has_removals, zfs, system: false, pinned: false }
    }

    /// Starts a scan in the background. Fails if one is already running.
    pub fn start_scan(self: &Arc<Self>, target: &str, show_system: bool) -> Result<(), (u16, String)> {
        let spec = self.platform.spec_for(target).ok_or((400, format!("Unknown scan target: {target}")))?;
        // Checked before anything is replaced: a mistyped path must not discard a loaded scan.
        use std::os::unix::ffi::OsStrExt;
        if !spec.sources.iter().any(|s| std::path::Path::new(std::ffi::OsStr::from_bytes(&s.path)).is_dir()) {
            return Err((400, format!("{} is not a folder on this server", spec.label)));
        }
        let progress = Arc::new(Progress::default());
        {
            let mut job = self.job.lock().unwrap();
            if job.running { return Err((409, "A scan is already running".into())); }
            if self.del_job.lock().unwrap().active { return Err((409, "A delete is still running".into())); }
            *job = Job { running: true, progress: progress.clone(), started: Instant::now(),
                         label: spec.label.clone(), error: None };
        }
        crate::log::info(&format!("scan started: {}{}", spec.label, if show_system { " (with system folders)" } else { "" }));
        // One scan at a time: the previous index is released before the new one is built.
        *self.loaded.write().unwrap() = None;
        self.load_settled.store(true, Relaxed);
        let app = self.clone();
        let target = target.to_string();
        let spawned = std::thread::Builder::new().stack_size(32 * 1024 * 1024).spawn(move || {
            let result = scan::start_with(spec, Arc::new(KindTable::new()), progress, !show_system);
            let mut error = None;
            match result {
                Ok(index) => {
                    let r = &index.nodes[0];
                    crate::log::info(&format!("scan finished: {} — {} files, {} on disk, {:.1} s, {} folders unreadable",
                        index.label, r.files, crate::log::size(r.physical), index.duration.as_secs_f64(), index.unreadable));
                    let mut loaded = App::finish(index, target);
                    loaded.system = show_system;
                    let loaded = Arc::new(loaded);
                    // Ready to browse first; saving a large index takes a moment.
                    *app.loaded.write().unwrap() = Some(loaded.clone());
                    *app.saved.lock().unwrap() = match app.store_dir() {
                        None => Ok(None),
                        Some(dir) => crate::persist::save(&dir, &loaded.index, &loaded.target, show_system)
                            .map(|_| Some(dir.to_string_lossy().into_owned()))
                            .map_err(|e| format!("The scan could not be saved to {}: {e}", dir.display())),
                    };
                    if matches!(&*app.saved.lock().unwrap(), Ok(Some(_))) { app.housekeeping(); }
                }
                Err(scan::ScanError::Cancelled) => crate::log::info("scan cancelled"),
                Err(e) => {
                    crate::log::info(&format!("scan failed: {e}"));
                    error = Some(e.to_string());
                }
            }
            if let Err(e) = &*app.saved.lock().unwrap() { crate::log::info(e); }
            let mut job = app.job.lock().unwrap();
            job.running = false;
            job.error = error;
        });
        if let Err(e) = spawned {
            let mut job = self.job.lock().unwrap();
            job.running = false;
            job.error = Some(format!("Could not start the scan: {e}"));
            return Err((500, e.to_string()));
        }
        Ok(())
    }

    fn status(&self) -> Value {
        if self.loaded().is_none() { self.load_saved(); }
        let job = self.job.lock().unwrap();
        let loaded = self.loaded();
        let state = if job.running { "scanning" } else if loaded.is_some() { "ready" } else { "idle" };
        let p = &job.progress;
        let elapsed = job.started.elapsed().as_millis() as u64;
        let est = p.estimate(elapsed);
        let sources: Vec<Value> = p.sources.lock().unwrap().iter().map(|s| json!({
            "label": s.label, "fraction": s.fraction(),
            "entries": s.entries.load(Relaxed), "bytes": s.bytes.load(Relaxed),
        })).collect();
        let roots = self.platform.delete_roots();
        let remaining = self.delete_remaining();
        let deleting = {
            let d = self.del_job.lock().unwrap();
            json!({ "active": d.active, "label": d.label, "total": d.total,
                    "done": d.done.load(Relaxed), "error": d.error })
        };
        let mut v = json!({
            "state": state,
            "platform": if self.platform.is_synology() { "synology" } else { "generic" },
            "version": env!("CARGO_PKG_VERSION"),
            "can_delete": !roots.is_empty(),
            "delete_active": remaining > 0,
            "delete_remaining": remaining,
            "delete_roots": roots.iter().map(|r| json!({ "name": r.name, "read_only": (self.read_only)(&r.path) })).collect::<Vec<_>>(),
            "error": job.error,
            "deleting": deleting,
            "progress": {
                "label": job.label, "files": p.files.load(Relaxed), "dirs": p.dirs.load(Relaxed),
                "bytes": p.bytes.load(Relaxed), "elapsed_ms": elapsed,
                "fraction": est.fraction, "eta_ms": est.eta_ms, "sources": sources,
                "cancelling": p.cancel.load(Relaxed),
                "current": p.current.lock().map(|c| c.clone()).unwrap_or_default(),
            },
        });
        if let Some(l) = loaded {
            let ix = &l.index;
            let root = &ix.nodes[0];
            v["scan"] = json!({
                "id": l.id.to_string(), "target": l.target, "label": ix.label, "display_root": text(&ix.display_root),
                "files": root.files, "nodes": ix.nodes.len(), "logical": root.logical,
                "physical": root.physical, "full_logical": root.full_logical, "full_physical": root.full_physical,
                "unreadable": ix.unreadable,
                "finished": l.id / 1000, "duration_ms": ix.duration.as_millis() as u64,
                "memory": ix.memory_bytes(), "fs_total": ix.fs_total, "fs_free": ix.fs_free,
                "other": ix.other_space(), "from_disk": l.from_disk, "zfs": l.zfs,
                "pinned": l.pinned, "system": l.system,
                "saved_to": self.saved.lock().unwrap().clone().ok().flatten(),
                "save_error": self.saved.lock().unwrap().clone().err(),
                "sources": ix.sources.iter().map(|s| s.label.clone()).collect::<Vec<_>>(),
            });
        }
        v
    }

    /// What the login page needs to know: how to log in, and whether this browser already has.
    fn session_json(&self, req: &Request) -> Value {
        let Some(auth) = &self.auth else { return json!({ "mode": "off", "logged_in": true, "user": null }) };
        json!({
            "mode": auth.mode(), "logged_in": req.user.is_some(), "user": req.user,
            "dsm_host": auth.dsm().map(|d| d.address()), "group": auth.dsm().map(|d| d.group()),
        })
    }

    fn login(&self, req: &Request) -> Response {
        let Some(auth) = &self.auth else { return Response::coded(404, "login_off", "The login is switched off.") };
        let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
        let text_of = |k: &str| body[k].as_str().unwrap_or("");
        match auth.login(text_of("user"), text_of("password"), Some(text_of("otp"))) {
            Ok(token) => {
                let mut r = Response::json(json!({ "ok": true, "user": text_of("user").trim() }));
                r.headers.push(("Set-Cookie", format!("{}={token}; Path=/; HttpOnly; SameSite=Strict{}",
                                                      crate::auth::COOKIE, if req.https { "; Secure" } else { "" })));
                r
            }
            Err(e) => Response::coded(e.status, e.code, e.message),
        }
    }

    fn logout(&self, req: &Request) -> Response {
        if let Some(auth) = &self.auth {
            if let Some(t) = crate::auth::cookie_token(&req.cookie) { auth.logout(t); }
        }
        let mut r = Response::json(json!({ "ok": true }));
        r.headers.push(("Set-Cookie", format!("{}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0{}",
                                              crate::auth::COOKIE, if req.https { "; Secure" } else { "" })));
        r
    }

    pub fn handle(self: &Arc<Self>, req: Request) -> Response {
        let path = req.path.trim_end_matches('/');
        let stat = |ct: &'static str, body: &str| Response { status: 200, content_type: ct, body: body.as_bytes().to_vec(), headers: Vec::new() };
        match (req.method.as_str(), path) {
            ("GET", "" | "/index.html") => return stat("text/html; charset=utf-8", INDEX_HTML),
            ("GET", "/app.js") => return stat("text/javascript; charset=utf-8", APP_JS),
            ("GET", "/i18n.js") => return stat("text/javascript; charset=utf-8", I18N_JS),
            ("GET", "/treemap.js") => return stat("text/javascript; charset=utf-8", TREEMAP_JS),
            ("GET", "/outline.js") => return stat("text/javascript; charset=utf-8", OUTLINE_JS),
            ("GET", "/style.css") => return stat("text/css; charset=utf-8", STYLE_CSS),
            // These need no login: the health check, the login page's questions and the login itself.
            ("GET", "/api/ping") => return Response::json(json!({ "ok": true })),
            ("GET", "/api/session") => return Response::json(self.session_json(&req)),
            ("POST", "/api/login") => return self.login(&req),
            ("POST", "/api/logout") => return self.logout(&req),
            _ => {}
        }
        // Everything else under /api/ needs a session when the login is on. 401 as JSON, never
        // a WWW-Authenticate: the page shows its own login.
        if self.auth.is_some() && req.user.is_none() && path.starts_with("/api/") {
            return Response::coded(401, "session_expired", "Authentication required");
        }
        let user = req.user.as_deref().unwrap_or("-");
        match (req.method.as_str(), path) {
            ("GET", "/api/status") => return Response::json(self.status()),
            ("GET", "/api/targets") => return Response::json(self.targets_json()),
            ("POST", "/api/scan") => {
                let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
                let Some(target) = body["target"].as_str() else { return Response::error(400, "Missing target") };
                // Synology system folders are left out unless the page asks for them.
                let show_system = body["system"].as_bool().unwrap_or(false);
                return match self.start_scan(target, show_system) {
                    Ok(()) => Response::json(json!({ "ok": true })),
                    Err((code, msg)) => Response::error(code, &msg),
                };
            }
            ("GET", "/api/scans") => return Response::json(self.scans_json()),
            ("POST", "/api/open") => {
                let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
                let Some(target) = body["target"].as_str() else { return Response::error(400, "Missing target") };
                let finished_ms = match &body["finished_ms"] {
                    Value::Null => None,
                    v => match v.as_u64() { Some(ms) => Some(ms), None => return Response::error(400, "Bad finished_ms") },
                };
                return match self.open_saved(target, finished_ms) {
                    Ok(()) => Response::json(json!({ "ok": true })),
                    Err((code, msg)) => Response::error(code, &msg),
                };
            }
            ("POST", "/api/pin") => {
                let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
                let (Some(target), Some(ms), Some(pinned)) =
                    (body["target"].as_str(), body["finished_ms"].as_u64(), body["pinned"].as_bool())
                else { return Response::error(400, "Missing target, finished_ms or pinned") };
                return match self.pin_saved(target, ms, pinned) {
                    Ok(()) => Response::json(json!({ "ok": true })),
                    Err((code, msg)) => Response::error(code, &msg),
                };
            }
            ("POST", "/api/scan-remove") => {
                let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
                let (Some(target), Some(ms)) = (body["target"].as_str(), body["finished_ms"].as_u64()) else {
                    return Response::error(400, "Missing target or finished_ms")
                };
                return match self.remove_saved(target, ms) {
                    Ok(()) => Response::json(json!({ "ok": true })),
                    Err((code, msg)) => Response::error(code, &msg),
                };
            }
            ("POST", "/api/forget") => {
                let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
                let Some(target) = body["target"].as_str() else { return Response::error(400, "Missing target") };
                return match self.forget_drive(target) {
                    Ok(()) => Response::json(json!({ "ok": true })),
                    Err((code, msg)) => Response::error(code, &msg),
                };
            }
            ("POST", "/api/delete-enable") => {
                let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
                return match self.delete_enable(user, &body) {
                    Ok(v) => Response::json(v),
                    Err((code, msg)) => Response::error(code, &msg),
                };
            }
            ("POST", "/api/delete-disable") => return Response::json(self.delete_disable(user)),
            ("POST", "/api/delete") => {
                let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
                let (Some(scan), Some(node)) = (body["scan"].as_str(), body["node"].as_u64()) else {
                    return Response::error(400, "Missing scan or node");
                };
                let Ok(id) = u32::try_from(node) else { return Response::error(400, "Unknown item.") };
                let text_of = |k: &str| body[k].as_str().unwrap_or("").to_string();
                let (token, confirm_path, password) = (text_of("token"), text_of("confirm_path"), text_of("password"));
                let request = DeleteReq { user, scan, id, token: &token, confirm_path: &confirm_path, password: &password,
                                          recycle: body["recycle"].as_bool().unwrap_or(false) };
                return match self.delete(&request) {
                    Ok(v) => Response::json(v),
                    Err((code, msg)) => Response::error(code, &msg),
                };
            }
            ("POST", "/api/cancel") => {
                self.job.lock().unwrap().progress.cancel.store(true, Relaxed);
                return Response::json(json!({ "ok": true }));
            }
            ("POST", "/api/unload") => {
                if self.job.lock().unwrap().running { return Response::error(409, "A scan is running"); }
                *self.loaded.write().unwrap() = None;
                return Response::json(json!({ "ok": true }));
            }
            _ => {}
        }
        if req.method != "GET" || !path.starts_with("/api/") { return Response::error(404, "Not found"); }
        let Some(l) = self.loaded() else { return Response::error(409, "No scan loaded") };
        let ix = &l.index;
        // Items deleted since the scan no longer exist as far as the page is concerned.
        let node_param = |key: &str| req.q_u32(key)
            .filter(|&id| (id as usize) < ix.nodes.len() && !ix.nodes[id as usize].is_removed());
        let live = |v: Value| -> Value {
            // After a delete, child counts are recounted without the deleted items.
            if !l.has_removals { return v; }
            let mut v = v;
            if let Some(id) = v["id"].as_u64() { v["children"] = json!(ix.live_children(id as u32).count()); }
            v
        };
        match path {
            "/api/kinds" => Response::json(json!({ "names": ix.kinds.names(), "colors": l.colors })),
            "/api/children" => {
                let Some(id) = node_param("node") else { return Response::error(400, "Bad node") };
                let offset = req.q_u32("offset").unwrap_or(0);
                let limit = req.q_u32("limit").unwrap_or(500).clamp(1, 5000);
                let total = ix.live_children(id).count();
                let items: Vec<Value> = ix.live_children(id).skip(offset as usize).take(limit as usize)
                    .map(|c| live(node_json(ix, c))).collect();
                Response::json(json!({ "total": total, "offset": offset.min(total as u32), "items": items }))
            }
            "/api/node" => {
                let Some(id) = node_param("id") else { return Response::error(400, "Bad node") };
                let ancestors: Vec<Value> = ix.ancestors(id).into_iter().map(|a| {
                    let parent = ix.nodes[a as usize].parent;
                    let index = if l.has_removals {
                        ix.live_children(parent).position(|c| c == a).unwrap_or(0) as u32
                    } else {
                        a.saturating_sub(ix.nodes[parent as usize].first_child)
                    };
                    json!({ "id": a, "name": text(ix.name(a)), "index": index })
                }).collect();
                Response::json(json!({
                    "node": live(node_json(ix, id)), "path": text(&ix.display_path(id)),
                    "real_path": text(&ix.real_path(id)), "ancestors": ancestors,
                }))
            }
            "/api/links" => {
                // The other places the same file is found at.
                let Some(id) = node_param("node") else { return Response::error(400, "Bad node") };
                let group = ix.link_group(id);
                let paths: Vec<String> = group.iter().filter(|r| r.node != id && !ix.nodes[r.node as usize].is_removed())
                    .take(50).map(|r| text(&ix.display_path(r.node))).collect();
                Response::json(json!({ "nlink": ix.nodes[id as usize].nlink, "seen": group.len(), "paths": paths }))
            }
            "/api/delete-check" => {
                if let Err((code, why)) = self.require_window() { return Response::error(code, &why); }
                if l.id.to_string() != req.q("scan") {
                    return Response::error(409, "The scan has changed since this page loaded. Reload the page.");
                }
                let Some(id) = node_param("node") else { return Response::error(400, "Bad node") };
                Response::json(self.delete_check(&l, id))
            }
            "/api/treemap" => {
                let Some(root) = node_param("root") else { return Response::error(400, "Bad root") };
                let (w, h) = (req.q_u32("w").unwrap_or(0).min(8192), req.q_u32("h").unwrap_or(0).min(8192));
                // Free and other space are measured on the disk, where a link counts once.
                let full = req.q_flag("links");
                let opts = LayoutOpts {
                    physical: req.q_flag("physical"),
                    full,
                    free: if req.q_flag("free") && !full { ix.fs_free } else { 0 },
                    other: if req.q_flag("other") && !full { ix.other_space() } else { 0 },
                };
                let cells = layout::layout(ix, root, w, h, opts);
                Response { status: 200, content_type: "application/octet-stream", body: layout::encode(&cells, w, h), headers: Vec::new() }
            }
            "/api/stats" => {
                let Some(root) = node_param("root") else { return Response::error(400, "Bad root") };
                let st = stats::compute(ix, root, req.q_flag("links"));
                let largest = if req.q_flag("physical") { &st.largest_physical } else { &st.largest_logical };
                Response::json(json!({
                    "kinds": st.kinds.iter().map(|k| json!({
                        "kind": k.kind, "name": ix.kinds.name(k.kind), "logical": k.logical,
                        "physical": k.physical, "count": k.count })).collect::<Vec<_>>(),
                    "largest": largest.iter().map(|&id| node_with_path(ix, id)).collect::<Vec<_>>(),
                }))
            }
            "/api/search" => {
                let (hits, total) = stats::search(ix, req.q("q"), req.q_flag("physical"), req.q_flag("links"), 300);
                Response::json(json!({
                    "total": total,
                    "hits": hits.iter().map(|&id| node_with_path(ix, id)).collect::<Vec<_>>(),
                }))
            }
            _ => Response::error(404, "Not found"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::testutil::*;
    use std::collections::HashMap;
    use std::os::unix::ffi::OsStrExt;

    /// A request from a browser that is logged in as "alice".
    fn request(method: &str, path: &str, query: HashMap<String, String>, body: Vec<u8>) -> Request {
        Request { method: method.into(), path: path.into(), query, body, cookie: String::new(), https: false,
                  user: Some("alice".into()) }
    }

    fn get(app: &Arc<App>, path: &str, query: &[(&str, &str)]) -> Response {
        app.handle(request("GET", path, query.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), vec![]))
    }

    fn post(app: &Arc<App>, path: &str, body: Value) -> Response {
        app.handle(request("POST", path, HashMap::new(), body.to_string().into_bytes()))
    }

    fn body(r: &Response) -> Value { serde_json::from_slice(&r.body).unwrap() }

    fn wait_ready(app: &Arc<App>) {
        for _ in 0..500 {
            if body(&get(app, "/api/status", &[]))["state"] != "scanning" { return; }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("scan did not finish");
    }

    #[test]
    fn hard_links_have_two_views_and_a_list_of_other_paths() {
        let root = fixture("api-links");
        write(&root.join("a/f.bin"), 6_000);
        std::fs::create_dir_all(root.join("b")).unwrap();
        std::fs::hard_link(root.join("a/f.bin"), root.join("b/f.bin")).unwrap();
        let store = fixture("api-links-store");
        let app = App::new(Platform { synology: None }, Store::Dir(store), None);
        assert_eq!(post(&app, "/api/scan", json!({ "target": format!("path:{}", root.display()) })).status, 200);
        wait_ready(&app);
        let root_node = body(&get(&app, "/api/node", &[("id", "0")]));
        assert_eq!(root_node["node"]["logical"], 6_000);
        assert_eq!(root_node["node"]["full_logical"], 12_000);
        let kids = body(&get(&app, "/api/children", &[("node", "0")]));
        let b = kids["items"].as_array().unwrap().iter().find(|k| k["name"] == "b").unwrap()["id"].as_u64().unwrap();
        let inside = body(&get(&app, "/api/children", &[("node", &b.to_string())]));
        let dup = &inside["items"][0];
        assert_eq!(dup["logical"], 0);
        assert_eq!(dup["full_logical"], 6_000);
        assert_eq!(dup["nlink"], 2);
        let others = body(&get(&app, "/api/links", &[("node", &dup["id"].to_string())]));
        assert_eq!(others["nlink"], 2);
        assert_eq!(others["paths"].as_array().unwrap().len(), 1);
        assert!(others["paths"][0].as_str().unwrap().ends_with("/a/f.bin"));
        // The second view counts every link: stats show both files in full.
        let once = body(&get(&app, "/api/stats", &[("root", "0")]));
        let all = body(&get(&app, "/api/stats", &[("root", "0"), ("links", "1")]));
        assert_eq!(once["kinds"][0]["logical"], 6_000);
        assert_eq!(all["kinds"][0]["logical"], 12_000);
        let hits = body(&get(&app, "/api/search", &[("q", "f.bin"), ("links", "1")]));
        assert_eq!(hits["total"], 2);
    }

    #[test]
    fn scan_then_browse_and_search() {
        let root = fixture("api");
        write(&root.join("films/big \"quoted\" <b>.mkv"), 40_000);
        write(&root.join("films/line\nbreak.mkv"), 20_000);
        write(&root.join("pic.jpg"), 3_000);
        let store = fixture("api-store");
        let app = App::new(Platform { synology: None }, Store::Dir(store.clone()), None);
        assert_eq!(get(&app, "/api/children", &[("node", "0")]).status, 409);
        let target = format!("path:{}", root.display());
        assert_eq!(post(&app, "/api/scan", json!({ "target": target })).status, 200);
        wait_ready(&app);
        let st = body(&get(&app, "/api/status", &[]));
        assert_eq!(st["state"], "ready");
        assert_eq!(st["can_delete"], false);
        assert_eq!(st["scan"]["files"], 3);
        assert_eq!(st["scan"]["logical"], 63_000);

        let kids = body(&get(&app, "/api/children", &[("node", "0")]));
        assert_eq!(kids["total"], 2);
        assert_eq!(kids["items"][0]["name"], "films");
        let films = kids["items"][0]["id"].as_u64().unwrap().to_string();
        let page = body(&get(&app, "/api/children", &[("node", &films), ("offset", "1"), ("limit", "1")]));
        assert_eq!(page["items"].as_array().unwrap().len(), 1);
        assert_eq!(page["items"][0]["name"], "line\nbreak.mkv");

        let hits = body(&get(&app, "/api/search", &[("q", "QUOTED")]));
        assert_eq!(hits["total"], 1);
        assert_eq!(hits["hits"][0]["name"], "big \"quoted\" <b>.mkv");
        let id = hits["hits"][0]["id"].as_u64().unwrap().to_string();
        let node = body(&get(&app, "/api/node", &[("id", &id)]));
        assert_eq!(node["ancestors"].as_array().unwrap().len(), 3);
        assert_eq!(node["ancestors"][2]["index"], 0);
        assert!(node["path"].as_str().unwrap().ends_with("/films/big \"quoted\" <b>.mkv"));

        let map = get(&app, "/api/treemap", &[("root", "0"), ("w", "400"), ("h", "300")]);
        assert_eq!(map.content_type, "application/octet-stream");
        let count = u32::from_le_bytes(map.body[0..4].try_into().unwrap()) as usize;
        assert!(count >= 5);
        assert_eq!(map.body.len(), 16 + count * layout::CELL_BYTES);

        let stats = body(&get(&app, "/api/stats", &[("root", "0")]));
        assert_eq!(stats["kinds"][0]["name"], "Matroska Video");
        assert_eq!(stats["largest"].as_array().unwrap().len(), 3);
        let kinds = body(&get(&app, "/api/kinds", &[]));
        assert_eq!(kinds["names"].as_array().unwrap().len(), kinds["colors"].as_array().unwrap().len());

        assert_eq!(get(&app, "/api/node", &[("id", "999999")]).status, 400);
        assert_eq!(get(&app, "/api/nope", &[]).status, 404);
        assert_eq!(get(&app, "/", &[]).content_type, "text/html; charset=utf-8");

        // A new run of the program opens straight into the saved scan.
        for _ in 0..200 {
            if !body(&get(&app, "/api/status", &[]))["scan"]["saved_to"].is_null() { break; }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(st["scan"]["from_disk"], false);
        let again = App::new(Platform { synology: None }, Store::Dir(store), None);
        let st2 = body(&get(&again, "/api/status", &[]));
        assert_eq!(st2["state"], "ready");
        assert_eq!(st2["scan"]["from_disk"], true);
        assert_eq!(st2["scan"]["id"], st["scan"]["id"]);
        assert_eq!(st2["scan"]["target"], target);
        assert_eq!(body(&get(&again, "/api/search", &[("q", "quoted")]))["total"], 1);
    }

    #[test]
    fn saved_scans_are_listed_pinned_opened_and_removed() {
        let root = fixture("api-scans");
        write(&root.join("a.bin"), 1_000);
        let store = fixture("api-scans-store");
        let app = App::new(Platform { synology: None }, Store::Dir(store.clone()), None);
        let target = format!("path:{}", root.display());
        assert_eq!(body(&get(&app, "/api/scans", &[])), json!({ "keep": 30, "total_bytes": 0, "scans": [] }));
        assert_eq!(post(&app, "/api/scan", json!({ "target": target })).status, 200);
        wait_ready(&app);
        let first = body(&get(&app, "/api/status", &[]))["scan"].clone();
        assert_eq!((&first["pinned"], &first["system"]), (&json!(false), &json!(false)));
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(post(&app, "/api/scan", json!({ "target": target, "system": true })).status, 200);
        wait_ready(&app);
        let second = body(&get(&app, "/api/status", &[]))["scan"].clone();
        assert_eq!(second["system"], true);

        let list = body(&get(&app, "/api/scans", &[]));
        let scans = list["scans"].as_array().unwrap();
        assert_eq!(scans.len(), 2);
        assert_eq!(scans[0]["finished_ms"].as_u64().unwrap().to_string(), second["id"].as_str().unwrap());
        assert_eq!(scans[1]["finished_ms"].as_u64().unwrap().to_string(), first["id"].as_str().unwrap());
        assert_eq!((&scans[0]["current"], &scans[1]["current"]), (&json!(true), &json!(false)));
        assert_eq!((&scans[0]["system"], &scans[1]["system"], &scans[0]["pinned"]), (&json!(true), &json!(false), &json!(false)));
        assert_eq!((scans[0]["target"].as_str().unwrap(), scans[0]["finished"].as_u64().unwrap()), (target.as_str(), scans[0]["finished_ms"].as_u64().unwrap() / 1000));
        assert_eq!((scans[0]["files"].as_u64().unwrap(), scans[0]["label"].as_str().is_some()), (1, true));
        let bytes = scans[0]["bytes"].as_u64().unwrap() + scans[1]["bytes"].as_u64().unwrap();
        assert!(bytes > 0);
        assert_eq!((list["keep"].as_u64().unwrap(), list["total_bytes"].as_u64().unwrap()), (30, bytes));

        // pin the older scan, then the open one
        let (old_ms, new_ms) = (scans[1]["finished_ms"].as_u64().unwrap(), scans[0]["finished_ms"].as_u64().unwrap());
        assert_eq!(post(&app, "/api/pin", json!({ "target": target, "finished_ms": 5, "pinned": true })).status, 404);
        assert_eq!(post(&app, "/api/pin", json!({ "target": target, "finished_ms": old_ms })).status, 400);
        assert_eq!(post(&app, "/api/pin", json!({ "target": target, "finished_ms": old_ms, "pinned": true })).status, 200);
        assert_eq!(body(&get(&app, "/api/scans", &[]))["scans"][1]["pinned"], true);
        assert_eq!(body(&get(&app, "/api/status", &[]))["scan"]["pinned"], false);
        assert_eq!(post(&app, "/api/pin", json!({ "target": target, "finished_ms": new_ms, "pinned": true })).status, 200);
        assert_eq!(body(&get(&app, "/api/status", &[]))["scan"]["pinned"], true);

        // open the older one (404 for a time nothing was saved at), then the newest again
        assert_eq!(post(&app, "/api/open", json!({ "target": target, "finished_ms": 5 })).status, 404);
        assert_eq!(post(&app, "/api/open", json!({ "target": target, "finished_ms": "x" })).status, 400);
        assert_eq!(post(&app, "/api/open", json!({ "target": target, "finished_ms": old_ms })).status, 200);
        let st = body(&get(&app, "/api/status", &[]));
        assert_eq!((&st["scan"]["id"], &st["scan"]["from_disk"], &st["scan"]["system"], &st["scan"]["pinned"]),
                   (&json!(old_ms.to_string()), &json!(true), &json!(false), &json!(true)));
        assert_eq!(body(&get(&app, "/api/scans", &[]))["scans"][1]["current"], true);
        assert_eq!(post(&app, "/api/open", json!({ "target": target })).status, 200);
        let st = body(&get(&app, "/api/status", &[]));
        assert_eq!((&st["scan"]["id"], &st["scan"]["system"]), (&json!(new_ms.to_string()), &json!(true)));

        // remove one scan: the file goes, the other stays
        assert_eq!(post(&app, "/api/scan-remove", json!({ "target": target, "finished_ms": old_ms })).status, 200);
        assert_eq!(post(&app, "/api/scan-remove", json!({ "target": target, "finished_ms": old_ms })).status, 404);
        assert_eq!(post(&app, "/api/scan-remove", json!({ "target": target })).status, 400);
        assert_eq!(body(&get(&app, "/api/scans", &[]))["scans"].as_array().unwrap().len(), 1);
        assert_eq!(post(&app, "/api/open", json!({ "target": target, "finished_ms": old_ms })).status, 404);
    }

    #[test]
    fn invalid_utf8_name_becomes_valid_json() {
        let ix_root = fixture("utf8");
        write(&ix_root.join("ok"), 1);
        let mut index = scan_paths(&[&ix_root]);
        // Rewrite the stored name to bytes that are not UTF-8, as a Linux disk may hold.
        let off = index.nodes[1].name_off as usize;
        index.names[off] = 0xff;
        let v = node_json(&index, 1);
        assert_eq!(v["name"], "\u{fffd}k");
        assert!(serde_json::from_str::<Value>(&v.to_string()).is_ok());
    }

    #[test]
    fn second_scan_while_running_is_refused_and_bad_target_rejected() {
        let root = fixture("busy");
        write(&root.join("f"), 1);
        let app = App::new(Platform { synology: None }, Store::Off, None);
        app.job.lock().unwrap().running = true;
        let target = format!("path:{}", String::from_utf8_lossy(root.as_os_str().as_bytes()));
        assert_eq!(post(&app, "/api/scan", json!({ "target": target })).status, 409);
        assert_eq!(post(&app, "/api/unload", json!({})).status, 409);
        app.job.lock().unwrap().running = false;
        assert_eq!(post(&app, "/api/scan", json!({ "target": "share:Media" })).status, 400);
        assert_eq!(post(&app, "/api/scan", json!({})).status, 400);
        // A target that does not exist is refused up front, so it cannot discard a loaded scan.
        assert_eq!(post(&app, "/api/scan", json!({ "target": target })).status, 200);
        wait_ready(&app);
        let r = post(&app, "/api/scan", json!({ "target": "path:/definitely/not/here" }));
        assert_eq!(r.status, 400);
        assert!(body(&r)["error"].as_str().unwrap().contains("not a folder"));
        assert_eq!(body(&get(&app, "/api/status", &[]))["state"], "ready");
    }

    // ----- deleting: every test uses a recorder in place of the real removal -----

    use std::collections::HashSet;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::AtomicU64;

    static REMOVED: Mutex<Vec<(Vec<u8>, bool)>> = Mutex::new(Vec::new());

    fn record_only(path: &[u8], is_dir: bool, _: &HashSet<Vec<u8>>, _: u64, _: &AtomicU64) -> std::io::Result<()> {
        REMOVED.lock().unwrap().push((path.to_vec(), is_dir));
        Ok(())
    }

    fn always_fails(_: &[u8], _: bool, _: &HashSet<Vec<u8>>, _: u64, _: &AtomicU64) -> std::io::Result<()> {
        Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "not allowed"))
    }

    fn recorded(under: &Path) -> Vec<(String, bool)> {
        let prefix = std::fs::canonicalize(under).unwrap();
        REMOVED.lock().unwrap().iter()
            .filter(|(p, _)| p.starts_with(prefix.as_os_str().as_bytes()))
            .map(|(p, d)| (String::from_utf8_lossy(&p[prefix.as_os_str().len()..]).into_owned(), *d)).collect()
    }

    /// Stands in for the `statvfs` check: the drive `usbshare3-1` is read-only.
    fn read_only_by_name(path: &[u8]) -> bool { String::from_utf8_lossy(path).contains("usbshare3-1") }

    const USB1: &str = "/volumeUSB1/usbshare1-1";
    const PASSWORD: &str = "s3cret pw";

    fn local_auth() -> Option<Arc<Auth>> {
        Some(Arc::new(Auth::local(Some("alice".into()), Some(PASSWORD.into()), Duration::from_secs(3600)).unwrap()))
    }

    struct Srv {
        app: Arc<App>,
        root: PathBuf,
        /// The id of the scan of USB1 that is loaded.
        scan: String,
        /// Added to the app's clock.
        skew: Arc<Mutex<Duration>>,
    }

    impl Srv {
        fn host(&self, rel: &str) -> PathBuf { self.root.join("host").join(rel) }
        fn audit(&self) -> Vec<Vec<String>> {
            let text = std::fs::read_to_string(self.root.join("data/audit.log")).unwrap_or_default();
            text.lines().map(|l| l.split('\t').map(String::from).collect()).collect()
        }
        /// Switches deleting on the way the page does.
        fn enable(&self) -> Response {
            post(&self.app, "/api/delete-enable", json!({ "password": PASSWORD, "understood": true, "drive": USB1 }))
        }
        fn scan_of(&self, target: &str, system: bool) -> String {
            assert_eq!(post(&self.app, "/api/scan", json!({ "target": target, "system": system })).status, 200);
            wait_ready(&self.app);
            body(&get(&self.app, "/api/status", &[]))["scan"]["id"].as_str().unwrap().to_string()
        }
        fn id_of(&self, name: &str) -> u64 { id_of(&self.app, name) }
        fn check(&self, scan: &str, id: u64) -> Response {
            get(&self.app, "/api/delete-check", &[("scan", scan), ("node", &id.to_string())])
        }
        /// Asks for a delete the way the page does: check first, then send the token back with
        /// whatever else the dialog collected, and wait until the work is over.
        fn delete(&self, scan: &str, id: u64, extra: Value) -> Response {
            let c = body(&self.check(scan, id));
            let mut req = json!({ "scan": scan, "node": id, "token": c["token"], "confirm_path": c["path"] });
            for (k, v) in extra.as_object().unwrap() { req[k] = v.clone(); }
            let r = post(&self.app, "/api/delete", req);
            for _ in 0..500 {
                if body(&get(&self.app, "/api/status", &[]))["deleting"]["active"] == false { break; }
                std::thread::sleep(Duration::from_millis(5));
            }
            r
        }
    }

    /// A pretend NAS: three external drives that may be deleted from (one without a
    /// recycle bin, one read-only), one that may not, and a login. A scan of the first is
    /// loaded. The files are made to look a few seconds old, as on a real server.
    fn server(name: &str, remover: crate::remove::Remover) -> Srv {
        let root = std::fs::canonicalize(fixture(name)).unwrap();
        let host = root.join("host");
        for (f, n) in [("volumeUSB1/usbshare1-1/Media/films/a.mkv", 40_000), ("volumeUSB1/usbshare1-1/Media/films/b.mkv", 20_000),
                       ("volumeUSB1/usbshare1-1/Media/old/c.mkv", 5_000), ("volumeUSB1/usbshare1-1/Docs/readme.txt", 100),
                       ("volumeUSB1/usbshare1-1/@eaDir/Docs/thumb", 50), ("volumeUSB1/usbshare1-1/#recycle/old-stuff.txt", 10),
                       ("volumeUSB2/usbshare2-1/Media/x.mkv", 1_000), ("volumeUSB3/usbshare3-1/Media/y.mkv", 1_000),
                       ("volumeSATA1/satashare1-1/Media/z.mkv", 1_000)] {
            write(&host.join(f), n);
        }
        let h = host.display();
        let table = root.join("mountinfo");
        std::fs::write(&table, format!(
            "1 0 0:1 / {h}/volume1 rw - btrfs /dev/v rw\n\
             2 0 0:2 / {h}/volumeUSB1/usbshare1-1 rw - ext4 /dev/usb1p1 rw\n\
             3 0 0:3 / {h}/volumeUSB2/usbshare2-1 rw - ext4 /dev/usb2p1 rw\n\
             4 0 0:4 / {h}/volumeUSB3/usbshare3-1 ro - ext4 /dev/usb3p1 ro\n\
             5 0 0:5 / {h}/volumeSATA1/satashare1-1 rw - ext4 /dev/sata1p1 rw\n")).unwrap();
        let roots = ["volumeUSB1/usbshare1-1", "volumeUSB2/usbshare2-1", "volumeUSB3/usbshare3-1"]
            .iter().map(|r| host.join(r).as_os_str().as_bytes().to_vec()).collect();
        let platform = Platform { synology: Some(crate::platform::Synology { host_root: host, mountinfo: table, delete_roots: roots }) };
        let auth = local_auth();
        let store = root.join("data");
        std::fs::create_dir_all(&store).unwrap();
        let mut app = App::new(platform, Store::Dir(store), auth);
        let skew = Arc::new(Mutex::new(Duration::ZERO));
        {
            let (a, base, offset) = (Arc::get_mut(&mut app).unwrap(), Instant::now(), skew.clone());
            a.remover = remover;
            a.read_only = read_only_by_name;
            a.clock = Box::new(move || base + *offset.lock().unwrap());
        }
        // Change times cannot be set, so wait until they are in the past before scanning.
        std::thread::sleep(Duration::from_millis(2100));
        let mut srv = Srv { app, root, scan: String::new(), skew };
        srv.scan = srv.scan_of("ext:volumeUSB1/usbshare1-1", false);
        srv
    }

    fn id_of(app: &Arc<App>, name: &str) -> u64 {
        let hits = body(&get(app, "/api/search", &[("q", name)]));
        hits["hits"].as_array().unwrap().iter().find(|h| h["name"] == name)
            .unwrap_or_else(|| panic!("{name} not found"))["id"].as_u64().unwrap()
    }

    #[test]
    #[should_panic(expected = "real delete")]
    fn test_builds_cannot_reach_the_real_delete() {
        (default_remover())(b"/nonexistent/x", false, &HashSet::new(), 0, &AtomicU64::new(0)).ok();
    }

    #[test]
    fn deleting_is_off_until_switched_on() {
        let s = server("del-off", record_only);
        let st = body(&get(&s.app, "/api/status", &[]));
        assert_eq!((&st["can_delete"], &st["delete_active"], &st["delete_remaining"]), (&json!(true), &json!(false), &json!(0)));
        assert_eq!(st["delete_roots"], json!([
            { "name": "/volumeUSB1/usbshare1-1", "read_only": false },
            { "name": "/volumeUSB2/usbshare2-1", "read_only": false },
            { "name": "/volumeUSB3/usbshare3-1", "read_only": true }]));
        let a = s.id_of("a.mkv");
        let r = s.check(&s.scan, a);
        assert_eq!(r.status, 403);
        assert!(body(&r)["error"].as_str().unwrap().contains("switched off"));
        assert_eq!(s.delete(&s.scan, a, json!({})).status, 403);
        assert_eq!(post(&s.app, "/api/delete", json!({ "scan": s.scan, "node": a, "token": "x", "confirm_path": "x" })).status, 403);
        assert!(recorded(&s.root).is_empty());
        assert!(s.audit().is_empty(), "nothing is logged before deleting was switched on");
    }

    #[test]
    fn a_server_without_delete_folders_or_login_cannot_delete() {
        let root = fixture("del-none");
        write(&root.join("host/volumeUSB1/usbshare1-1/f"), 1);
        let table = root.join("mountinfo");
        std::fs::write(&table, "").unwrap();
        let syn = |roots: Vec<Vec<u8>>| Platform { synology: Some(crate::platform::Synology { host_root: root.join("host"), mountinfo: table.clone(), delete_roots: roots }) };
        let enable = json!({ "password": PASSWORD, "understood": true, "drive": USB1 });
        let auth = || local_auth();
        // no folders: not set up
        let app = App::new(syn(vec![]), Store::Off, auth());
        let st = body(&get(&app, "/api/status", &[]));
        assert_eq!((&st["can_delete"], &st["delete_roots"]), (&json!(false), &json!([])));
        assert_eq!(post(&app, "/api/delete-enable", enable.clone()).status, 403);
        // folders but no login (never started that way; the server checks again)
        let usb = std::fs::canonicalize(root.join("host/volumeUSB1/usbshare1-1")).unwrap();
        let app = App::new(syn(vec![usb.as_os_str().as_bytes().to_vec()]), Store::Off, None);
        assert_eq!(post(&app, "/api/delete-enable", enable).status, 403);
        assert_eq!(body(&get(&app, "/api/status", &[]))["delete_active"], false);
    }

    #[test]
    fn switching_on_needs_the_password_the_tick_and_the_drive_name() {
        let s = server("del-enable", record_only);
        let enable = |v: Value| post(&s.app, "/api/delete-enable", v).status;
        assert_eq!(enable(json!({ "password": PASSWORD, "drive": USB1 })), 400, "no tick");
        assert_eq!(enable(json!({ "password": PASSWORD, "understood": false, "drive": USB1 })), 400);
        assert_eq!(enable(json!({ "password": PASSWORD, "understood": true, "drive": "usbshare1-1" })), 400, "name not typed in full");
        assert_eq!(enable(json!({ "password": PASSWORD, "understood": true, "drive": "/volumeUSB9/usbshare9-1" })), 400);
        assert_eq!(enable(json!({ "password": "wrong", "understood": true, "drive": USB1 })), 403);
        assert_eq!(enable(json!({ "understood": true, "drive": USB1 })), 403);
        assert_eq!(body(&get(&s.app, "/api/status", &[]))["delete_active"], false);

        let r = s.enable();
        assert_eq!(r.status, 200);
        assert_eq!(body(&r)["remaining"], 1800);
        let st = body(&get(&s.app, "/api/status", &[]));
        assert_eq!(st["delete_active"], true);
        assert!(st["delete_remaining"].as_u64().unwrap() > 1790);
        assert_eq!(s.check(&s.scan, s.id_of("a.mkv") ).status, 200);

        // it can be switched off at any time
        assert_eq!(post(&s.app, "/api/delete-disable", json!({})).status, 200);
        let st = body(&get(&s.app, "/api/status", &[]));
        assert_eq!((&st["delete_active"], &st["delete_remaining"]), (&json!(false), &json!(0)));
        assert_eq!(s.check(&s.scan, s.id_of("a.mkv")).status, 403);

        // every try left a line, the password is nowhere, and only the owner can read the log
        let log = s.audit();
        let actions: Vec<(&str, &str)> = log.iter().map(|l| (l[2].as_str(), l[6].as_str())).collect();
        assert_eq!(actions.len(), 8);
        assert!(actions[..6].iter().all(|(a, r)| *a == "enable" && r.starts_with("refused: ")), "{actions:?}");
        assert_eq!(&actions[6..], [("enable", "ok"), ("disable", "ok")]);
        assert_eq!((log[6][1].as_str(), log[6][3].as_str()), ("alice", USB1));
        let raw = std::fs::read_to_string(s.root.join("data/audit.log")).unwrap();
        assert!(!raw.contains("s3cret") && !raw.contains("wrong"));
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(s.root.join("data/audit.log")).unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn deleting_switches_off_by_itself_after_30_minutes() {
        let s = server("del-window", record_only);
        assert_eq!(s.enable().status, 200);
        let (a, minutes) = (s.id_of("a.mkv"), |m: u64| *s.skew.lock().unwrap() = Duration::from_secs(m * 60));
        minutes(29);
        let st = body(&get(&s.app, "/api/status", &[]));
        assert_eq!(st["delete_active"], true);
        assert!(st["delete_remaining"].as_u64().unwrap() <= 60);
        assert_eq!(s.check(&s.scan, a).status, 200);
        minutes(31);
        let st = body(&get(&s.app, "/api/status", &[]));
        assert_eq!((&st["delete_active"], &st["delete_remaining"]), (&json!(false), &json!(0)));
        assert_eq!(s.check(&s.scan, a).status, 403);
        assert_eq!(s.delete(&s.scan, a, json!({})).status, 403);
        assert!(recorded(&s.root).is_empty());
        // switching on again starts a new window
        assert_eq!(s.enable().status, 200);
        assert_eq!(body(&get(&s.app, "/api/status", &[]))["delete_active"], true);
    }

    #[test]
    fn a_wrong_password_counts_toward_the_lock() {
        let s = server("del-lock", record_only);
        let wrong = || post(&s.app, "/api/delete-enable", json!({ "password": "nope", "understood": true, "drive": USB1 })).status;
        let codes: Vec<u16> = (0..7).map(|_| wrong()).collect();
        assert_eq!(codes, [403, 403, 403, 403, 403, 429, 429]);
        // even the right one is refused while locked
        assert_eq!(s.enable().status, 429);
        assert_eq!(body(&get(&s.app, "/api/status", &[]))["delete_active"], false);
    }

    #[test]
    fn a_file_deletes_after_its_path_was_typed_and_leaves_the_index() {
        let s = server("del-file", record_only);
        assert_eq!(s.enable().status, 200);
        let a = s.id_of("a.mkv");
        let c = body(&s.check(&s.scan, a));
        assert_eq!((&c["allowed"], &c["needs_password"], &c["recycle_available"]), (&json!(true), &json!(false), &json!(true)));
        assert_eq!(c["path"], "/volumeUSB1/usbshare1-1/Media/films/a.mkv");
        assert_eq!((&c["files"], &c["dir"]), (&json!(1), &json!(false)));
        assert!(c["bytes"].as_u64().unwrap() >= 40_000 && c["frees"].as_u64().unwrap() >= 40_000);
        assert!(c["paths"][0].as_str().unwrap().ends_with("/host/volumeUSB1/usbshare1-1/Media/films/a.mkv"));
        let (token, path) = (c["token"].as_str().unwrap().to_string(), c["path"].as_str().unwrap().to_string());
        let req = |token: &str, confirm: &str| json!({ "scan": s.scan, "node": a, "token": token, "confirm_path": confirm });

        // the path must be typed in full and exactly
        for wrong in ["", "a.mkv", "/Media/films/a.mkv", &format!("{path} "), &path.to_lowercase(), &format!("{path}/"), "DELETE"] {
            assert_eq!(post(&s.app, "/api/delete", req(&token, wrong)).status, 400, "{wrong:?}");
        }
        assert_eq!(post(&s.app, "/api/delete", json!({ "scan": s.scan, "node": a, "token": token })).status, 400);
        // a request made against another scan, or without the token the dialog was given, is refused
        assert_eq!(post(&s.app, "/api/delete", json!({ "scan": "12345", "node": a, "token": token, "confirm_path": path })).status, 409);
        assert_eq!(post(&s.app, "/api/delete", json!({ "scan": s.scan, "node": a, "confirm_path": path })).status, 409);
        assert_eq!(post(&s.app, "/api/delete", req("0000000000000000", &path)).status, 409);
        // the token of one item does not delete another
        let b = s.id_of("b.mkv");
        let other = json!({ "scan": s.scan, "node": b, "token": token, "confirm_path": path.replace("a.mkv", "b.mkv") });
        assert_eq!(post(&s.app, "/api/delete", other).status, 409);
        assert!(recorded(&s.root).is_empty());

        let before = body(&get(&s.app, "/api/status", &[]))["scan"]["files"].as_u64().unwrap();
        let r = s.delete(&s.scan, a, json!({}));
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        assert_eq!(body(&r)["started"], true);
        assert_eq!(recorded(&s.root), [("/host/volumeUSB1/usbshare1-1/Media/films/a.mkv".to_string(), false)]);
        let st = body(&get(&s.app, "/api/status", &[]));
        assert_eq!(st["deleting"]["error"], Value::Null);
        assert_eq!(st["scan"]["files"].as_u64().unwrap(), before - 1);
        assert_eq!(body(&get(&s.app, "/api/search", &[("q", "a.mkv")]))["total"], 0);
        let films = s.id_of("films");
        let kids = body(&get(&s.app, "/api/children", &[("node", &films.to_string())]));
        assert_eq!((&kids["total"], &kids["items"][0]["name"]), (&json!(1), &json!("b.mkv")));
        assert_eq!(get(&s.app, "/api/node", &[("id", &a.to_string())]).status, 400);
        // a second request for the same item is refused, not repeated
        assert_eq!(post(&s.app, "/api/delete", req(&token, &path)).status, 403);
        assert_eq!(recorded(&s.root).len(), 1);

        // the audit log has the start and the end, and the refusals
        let log = s.audit();
        let mine: Vec<&Vec<String>> = log.iter().filter(|l| l[2] == "delete").collect();
        assert!(mine.iter().filter(|l| l[6].starts_with("refused: ")).count() >= 9);
        let started = mine.iter().find(|l| l[6] == "started").unwrap();
        assert_eq!((started[1].as_str(), started[3].as_str(), started[4].as_str()), ("alice", path.as_str(), "1"));
        assert!(started[5].parse::<u64>().unwrap() >= 40_000);
        assert!(started[0].ends_with('Z') && started[0].len() == 20);
        assert!(mine.iter().any(|l| l[6] == "ok"));
        assert_eq!(log.iter().filter(|l| l.len() != 7).count(), 0);
    }

    #[test]
    fn a_whole_share_needs_the_password_as_well() {
        let s = server("del-share", record_only);
        assert_eq!(s.enable().status, 200);
        let media = s.id_of("Media");
        let c = body(&s.check(&s.scan, media));
        assert_eq!((&c["allowed"], &c["needs_password"], &c["files"]), (&json!(true), &json!(true), &json!(3)));
        let path = c["path"].as_str().unwrap().to_string();
        assert_eq!(path, "/volumeUSB1/usbshare1-1/Media");
        // the path comes first: a wrong path is a typing mistake, not a failed password
        assert_eq!(s.delete(&s.scan, media, json!({ "confirm_path": "Media", "password": "nope" })).status, 400);
        assert_eq!(s.delete(&s.scan, media, json!({})).status, 403);
        assert_eq!(s.delete(&s.scan, media, json!({ "password": "" })).status, 403);
        assert_eq!(s.delete(&s.scan, media, json!({ "password": "nope" })).status, 403);
        assert_eq!(s.delete(&s.scan, media, json!({ "password": PASSWORD.to_uppercase() })).status, 403);
        assert!(recorded(&s.root).is_empty());
        let r = s.delete(&s.scan, media, json!({ "password": PASSWORD }));
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        assert_eq!(recorded(&s.root), [("/host/volumeUSB1/usbshare1-1/Media".to_string(), true)]);
        // a file inside is not a share: no password
        let docs = body(&s.check(&s.scan, s.id_of("readme.txt")));
        assert_eq!(docs["needs_password"], false);
        assert!(!std::fs::read_to_string(s.root.join("data/audit.log")).unwrap().contains(PASSWORD));
    }

    #[test]
    fn blocked_items_are_refused_and_logged() {
        let s = server("del-blocked", record_only);
        assert_eq!(s.enable().status, 200);
        let reason = |scan: &str, id: u64| {
            let r = s.delete(scan, id, json!({ "password": PASSWORD }));
            assert_eq!(r.status, 403, "{id}: {}", String::from_utf8_lossy(&r.body));
            assert_eq!(body(&s.check(scan, id))["allowed"], false);
            body(&r)["error"].as_str().unwrap().to_string()
        };
        // the top of the scan
        assert!(reason(&s.scan, 0).contains("top of the scan"));
        // Synology's own folders, once the scan shows them
        let with_system = s.scan_of("ext:volumeUSB1/usbshare1-1", true);
        assert!(reason(&with_system, s.id_of("@eaDir")).contains("system folders"));
        assert!(reason(&with_system, s.id_of("thumb")).contains("system folders"));
        // a drive that is not in IX_DELETE_ROOTS
        let sata = s.scan_of("ext:volumeSATA1/satashare1-1", false);
        assert!(reason(&sata, s.id_of("z.mkv")).contains("IX_DELETE_ROOTS"));
        // a drive mounted read-only
        let usb3 = s.scan_of("ext:volumeUSB3/usbshare3-1", false);
        assert!(reason(&usb3, s.id_of("y.mkv")).contains("read-only"));
        assert_eq!(post(&s.app, "/api/delete", json!({ "scan": usb3, "node": 99_999_999u64 })).status, 400);
        assert_eq!(post(&s.app, "/api/delete", json!({ "scan": usb3 })).status, 400);
        assert!(recorded(&s.root).is_empty());
        let log = s.audit();
        assert!(log.iter().filter(|l| l[2] == "delete" && l[6].contains("read-only")).count() >= 1);
        assert!(log.iter().filter(|l| l[2] == "delete").all(|l| l[6].starts_with("refused: ")));
    }

    #[test]
    fn anything_changed_since_the_scan_is_refused() {
        let s = server("del-changed", record_only);
        assert_eq!(s.enable().status, 200);
        // a file appears in a folder after the scan: the user never saw it
        write(&s.host("volumeUSB1/usbshare1-1/Media/old/new-and-unseen.mkv"), 123);
        let r = s.delete(&s.scan, s.id_of("old"), json!({}));
        assert_eq!(r.status, 409);
        assert!(body(&r)["error"].as_str().unwrap().contains("1 files then, 2 now"));
        // a file grows after the scan
        write(&s.host("volumeUSB1/usbshare1-1/Media/films/b.mkv"), 20_001);
        assert_eq!(s.delete(&s.scan, s.id_of("b.mkv"), json!({})).status, 409);
        // the same file rewritten in place with the same length
        write(&s.host("volumeUSB1/usbshare1-1/Media/films/a.mkv"), 40_000);
        assert_eq!(s.delete(&s.scan, s.id_of("a.mkv"), json!({})).status, 409);
        assert!(recorded(&s.root).is_empty());
    }

    #[test]
    fn a_folder_that_became_a_link_is_refused() {
        let s = server("del-link", record_only);
        assert_eq!(s.enable().status, 200);
        let elsewhere = fixture("del-link-elsewhere");
        write(&elsewhere.join("c.mkv"), 5_000);
        // `old` is moved away and replaced by a link to another folder holding a look-alike.
        let media = s.host("volumeUSB1/usbshare1-1/Media");
        std::fs::rename(media.join("old"), media.join("old-moved")).unwrap();
        std::os::unix::fs::symlink(&elsewhere, media.join("old")).unwrap();
        let r = s.delete(&s.scan, s.id_of("c.mkv"), json!({}));
        assert_eq!(r.status, 403, "{}", String::from_utf8_lossy(&r.body));
        assert!(body(&r)["error"].as_str().unwrap().contains("through a link"));
        assert!(recorded(&s.root).is_empty());
        assert!(elsewhere.join("c.mkv").exists());
    }

    #[test]
    fn a_failed_delete_reports_and_keeps_the_index() {
        let s = server("del-fails", always_fails);
        assert_eq!(s.enable().status, 200);
        assert_eq!(s.delete(&s.scan, s.id_of("a.mkv"), json!({})).status, 200);
        let st = body(&get(&s.app, "/api/status", &[]));
        assert!(st["deleting"]["error"].as_str().unwrap().contains("refresh the scan"));
        assert_eq!(body(&get(&s.app, "/api/search", &[("q", "a.mkv")]))["total"], 1);
        let log = s.audit();
        assert!(log.iter().any(|l| l[2] == "delete" && l[6].starts_with("failed: Could not delete")));
    }

    #[test]
    fn nothing_is_deleted_when_the_audit_log_cannot_be_written() {
        let s = server("del-nolog", record_only);
        // a folder where the file should be: appending to it fails
        std::fs::create_dir(s.root.join("data/audit.log")).unwrap();
        // switching on is refused, so a log that cannot be written never gets that far ...
        assert_eq!(s.enable().status, 500);
        assert_eq!(body(&get(&s.app, "/api/status", &[]))["delete_active"], false);
        // ... and even with the window open (as if the log had broken afterwards) nothing is deleted
        *s.app.delete_until.lock().unwrap() = Some(Instant::now() + Duration::from_secs(600));
        let a = s.id_of("a.mkv");
        let r = s.delete(&s.scan, a, json!({}));
        assert_eq!(r.status, 500, "{}", String::from_utf8_lossy(&r.body));
        assert!(body(&r)["error"].as_str().unwrap().contains("audit log"));
        assert!(recorded(&s.root).is_empty());
        assert_eq!(body(&get(&s.app, "/api/status", &[]))["deleting"]["active"], false);
        assert_eq!(body(&get(&s.app, "/api/search", &[("q", "a.mkv")]))["total"], 1);
        // no data folder at all: same
        let none = server("del-nodata", record_only);
        let app = {
            let mut app = App::new(Platform { synology: Some(crate::platform::Synology { host_root: none.root.join("host"), mountinfo: none.root.join("mountinfo"),
                    delete_roots: vec![none.host("volumeUSB1/usbshare1-1").as_os_str().as_bytes().to_vec()] }) },
                Store::Off, local_auth());
            Arc::get_mut(&mut app).unwrap().remover = record_only;
            app
        };
        assert_eq!(post(&app, "/api/delete-enable", json!({ "password": PASSWORD, "understood": true, "drive": USB1 })).status, 500);
    }

    #[test]
    fn items_can_be_moved_to_the_recycle_bin_instead() {
        let s = server("del-recycle", record_only);
        assert_eq!(s.enable().status, 200);
        let (c, old_stuff) = (s.id_of("c.mkv"), s.id_of("old-stuff.txt"));
        // what is in the bin already cannot be moved into it
        assert_eq!(body(&s.check(&s.scan, old_stuff))["recycle_available"], false);
        let check = body(&s.check(&s.scan, c));
        assert_eq!(check["recycle_available"], true);
        // a recycle request is never turned into a real delete
        let before = s.host("volumeUSB1/usbshare1-1/Media/old/c.mkv");
        let r = s.delete(&s.scan, old_stuff, json!({ "recycle": true }));
        assert_eq!(r.status, 400);
        assert!(body(&r)["error"].as_str().unwrap().contains("Nothing was changed"));
        assert!(recorded(&s.root).is_empty());

        let r = s.delete(&s.scan, c, json!({ "recycle": true }));
        assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
        assert_eq!(body(&r)["recycle"], true);
        assert!(!before.exists(), "moved away");
        let moved = s.host("volumeUSB1/usbshare1-1/#recycle/Media/old/c.mkv");
        assert_eq!(std::fs::metadata(&moved).unwrap().len(), 5_000);
        assert!(recorded(&s.root).is_empty(), "nothing was unlinked");
        let st = body(&get(&s.app, "/api/status", &[]));
        assert_eq!(st["deleting"]["error"], Value::Null);
        assert_eq!(body(&get(&s.app, "/api/search", &[("q", "c.mkv")]))["total"], 0);
        assert!(s.audit().iter().any(|l| l[2] == "recycle" && l[6] == "ok" && l[3] == "/volumeUSB1/usbshare1-1/Media/old/c.mkv"));

        // a share without #recycle: no bin offered, no move, no delete
        let usb2 = s.scan_of("ext:volumeUSB2/usbshare2-1", false);
        let x = s.id_of("x.mkv");
        assert_eq!(body(&s.check(&usb2, x))["recycle_available"], false);
        let r = s.delete(&usb2, x, json!({ "recycle": true }));
        assert_eq!(r.status, 400);
        assert!(s.host("volumeUSB2/usbshare2-1/Media/x.mkv").exists());
        assert!(recorded(&s.root).is_empty());
        assert!(s.audit().iter().any(|l| l[2] == "recycle" && l[6].starts_with("refused: ")));
    }

    #[test]
    fn audit_lines_are_one_record_each() {
        assert_eq!(iso_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_utc(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(iso_utc(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(clean("a\nb\tc\r"), "a?b?c?");
    }

    /// A NAS with a volume and one external drive that is then unplugged (its mount entry
    /// disappears). Names are invented.
    #[test]
    fn a_drive_seen_before_stays_listed_and_its_scan_can_be_opened() {
        let root = fixture("api-nas");
        let host = root.join("host");
        write(&host.join("volumeUSB1/usbshare1-1/doc.txt"), 100);
        write(&host.join("volume1/photo/a.jpg"), 10);
        let (h, ext) = (host.display(), "ext:volumeUSB1/usbshare1-1");
        let volume = format!("1 0 0:1 / {h}/volume1 rw - btrfs /dev/v rw\n");
        let usb = format!("2 0 0:2 / {h}/volumeUSB1/usbshare1-1 rw - ext4 /dev/usb1p1 rw\n");
        let table = root.join("mountinfo");
        std::fs::write(&table, format!("{volume}{usb}")).unwrap();
        let platform = Platform { synology: Some(crate::platform::Synology { host_root: host, mountinfo: table.clone(), delete_roots: vec![] }) };
        let app = App::new(platform, Store::Dir(fixture("api-nas-store")), None);
        let targets = |app: &Arc<App>| body(&get(app, "/api/targets", &[]))["targets"].as_array().unwrap().clone();
        let find = |t: &[Value], id: &str| t.iter().find(|x| x["id"] == id).cloned();
        let scan = |id: &str| {
            assert_eq!(post(&app, "/api/scan", json!({ "target": id })).status, 200);
            wait_ready(&app);
            for _ in 0..500 {
                if !body(&get(&app, "/api/status", &[]))["scan"]["saved_to"].is_null() { break; }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        };

        let t = targets(&app);
        assert_eq!(find(&t, ext).unwrap()["present"], true);
        assert!(find(&t, ext).unwrap()["saved"].is_null());
        scan(ext);
        std::thread::sleep(Duration::from_millis(20));
        scan(ext);
        scan("vol:volume1");
        assert_eq!(body(&get(&app, "/api/status", &[]))["scan"]["target"], "vol:volume1");

        // Unplugged: still listed, grey, with the scan of that drive.
        std::fs::write(&table, &volume).unwrap();
        let t = targets(&app);
        let gone = find(&t, ext).unwrap();
        assert_eq!((&gone["present"], gone["detail"].as_str().unwrap()), (&json!(false), "not connected"));
        assert_eq!(gone["saved"]["files"], 1);
        assert_eq!((&gone["saved"]["system"], &gone["saved"]["pinned"], &gone["saved_count"]), (&json!(false), &json!(false), &json!(2)));
        assert_eq!(find(&t, "vol:volume1").unwrap()["saved_count"], 1);
        assert!(gone["total"].as_u64().unwrap() > 0);
        assert_eq!(find(&t, "vol:volume1").unwrap()["saved"]["files"], 1);
        let order: Vec<&str> = t.iter().map(|x| x["group"].as_str().unwrap()).collect();
        assert_eq!(order, ["Volumes", "External drives", "Shared folders"]);

        // Its saved scan opens without scanning; the scan of the volume is still saved.
        assert_eq!(post(&app, "/api/open", json!({ "target": ext })).status, 200);
        let st = body(&get(&app, "/api/status", &[]));
        assert_eq!((st["scan"]["target"].as_str().unwrap(), &st["scan"]["from_disk"]), (ext, &json!(true)));
        assert_eq!(post(&app, "/api/open", json!({ "target": "vol:volume1" })).status, 200);
        assert_eq!(post(&app, "/api/open", json!({ "target": "vol:volume2" })).status, 404);
        assert_eq!(post(&app, "/api/open", json!({})).status, 400);

        // Only a drive that is gone can be forgotten, and only external drives.
        assert_eq!(post(&app, "/api/forget", json!({ "target": "vol:volume1" })).status, 400);
        std::fs::write(&table, format!("{volume}{usb}")).unwrap();
        assert_eq!(post(&app, "/api/forget", json!({ "target": ext })).status, 400);
        std::fs::write(&table, &volume).unwrap();
        assert_eq!(post(&app, "/api/open", json!({ "target": ext })).status, 200);
        assert_eq!(post(&app, "/api/forget", json!({ "target": ext })).status, 200);
        assert!(find(&targets(&app), ext).is_none());
        assert!(body(&get(&app, "/api/scans", &[]))["scans"].as_array().unwrap().iter().all(|s| s["target"] != ext), "all its scans are gone");
        assert_eq!(post(&app, "/api/open", json!({ "target": ext })).status, 404);
        assert_eq!(body(&get(&app, "/api/status", &[]))["state"], "idle", "the forgotten drive's scan was on screen");
        assert_eq!(post(&app, "/api/open", json!({ "target": "vol:volume1" })).status, 200);
    }

    fn anonymous(app: &Arc<App>, method: &str, path: &str, body: Value) -> Response {
        let mut r = request(method, path, HashMap::new(), body.to_string().into_bytes());
        r.user = None;
        app.handle(r)
    }

    fn bare_app(auth: Option<Arc<Auth>>) -> Arc<App> {
        App::new(Platform { synology: None }, Store::Off, auth)
    }

    fn set_cookie(r: &Response) -> String {
        r.headers.iter().find(|(k, _)| *k == "Set-Cookie").map(|(_, v)| v.clone()).unwrap_or_default()
    }

    #[test]
    fn only_the_page_and_the_login_routes_work_without_a_session() {
        let app = bare_app(local_auth());
        for page in ["/", "/index.html", "/app.js", "/i18n.js", "/treemap.js", "/outline.js", "/style.css"] {
            assert_eq!(anonymous(&app, "GET", page, json!(null)).status, 200, "{page}");
        }
        assert_eq!(anonymous(&app, "GET", "/api/ping", json!(null)).status, 200);
        let s = body(&anonymous(&app, "GET", "/api/session", json!(null)));
        assert_eq!((&s["mode"], &s["logged_in"], &s["user"]), (&json!("local"), &json!(false), &json!(null)));
        // Everything else answers 401 with JSON and a code, and never asks the browser to log in by itself.
        for (m, path) in [("GET", "/api/status"), ("GET", "/api/targets"), ("GET", "/api/children"), ("GET", "/api/delete-check"),
                          ("POST", "/api/scan"), ("POST", "/api/delete"), ("POST", "/api/delete-enable"), ("POST", "/api/delete-disable"),
                          ("POST", "/api/unload"), ("GET", "/api/nonsense")] {
            let r = anonymous(&app, m, path, json!({}));
            assert_eq!(r.status, 401, "{m} {path}");
            assert_eq!(body(&r)["code"], "session_expired");
            assert!(r.headers.iter().all(|(k, _)| !k.eq_ignore_ascii_case("www-authenticate")));
        }
        // Logged in, the same routes answer.
        assert_eq!(get(&app, "/api/status", &[]).status, 200);
    }

    #[test]
    fn logging_in_sets_the_cookie_and_logging_out_ends_the_session() {
        let auth = local_auth().unwrap();
        let app = bare_app(Some(auth.clone()));
        let login = |user: &str, pw: &str, https: bool| {
            let mut r = request("POST", "/api/login", HashMap::new(), json!({ "user": user, "password": pw }).to_string().into_bytes());
            (r.user, r.https) = (None, https);
            app.handle(r)
        };
        let bad = login("alice", "wrong", false);
        assert_eq!((bad.status, body(&bad)["code"].as_str()), (401, Some("bad_login")));
        assert_eq!(set_cookie(&bad), "");

        let ok = login(" alice ", PASSWORD, false);
        assert_eq!((ok.status, body(&ok)["user"].as_str()), (200, Some("alice")));
        let cookie = set_cookie(&ok);
        assert!(cookie.starts_with("ix_session=") && cookie.contains("; HttpOnly") && cookie.contains("; SameSite=Strict")
                && cookie.contains("; Path=/") && !cookie.contains("Secure"), "{cookie}");
        assert!(set_cookie(&login("alice", PASSWORD, true)).ends_with("; Secure"));
        assert!(!String::from_utf8_lossy(&ok.body).contains(PASSWORD));

        let token = cookie.trim_start_matches("ix_session=").split(';').next().unwrap().to_string();
        assert_eq!(auth.session(&token).as_deref(), Some("alice"));
        let mut who = request("GET", "/api/session", HashMap::new(), vec![]);
        who.user = auth.session(&token);
        assert_eq!(body(&app.handle(who))["user"], "alice");

        let mut out = request("POST", "/api/logout", HashMap::new(), vec![]);
        (out.cookie, out.user) = (format!("a=b; ix_session={token}"), None);
        let r = app.handle(out);
        assert_eq!(r.status, 200);
        assert!(set_cookie(&r).starts_with("ix_session=;") && set_cookie(&r).contains("Max-Age=0"));
        assert_eq!(auth.session(&token), None);
    }

    #[test]
    fn repeated_wrong_passwords_lock_the_name() {
        let app = bare_app(local_auth());
        let wrong = || anonymous(&app, "POST", "/api/login", json!({ "user": "alice", "password": "nope" }));
        for _ in 0..5 { assert_eq!(wrong().status, 401); }
        let r = wrong();
        assert_eq!((r.status, body(&r)["code"].as_str()), (429, Some("locked")));
        assert_eq!(anonymous(&app, "POST", "/api/login", json!({ "user": "alice", "password": PASSWORD })).status, 429);
    }

    #[test]
    fn without_a_login_everything_is_open() {
        let app = bare_app(None);
        let s = body(&anonymous(&app, "GET", "/api/session", json!(null)));
        assert_eq!((&s["mode"], &s["logged_in"]), (&json!("off"), &json!(true)));
        assert_eq!(anonymous(&app, "GET", "/api/status", json!(null)).status, 200);
        assert_eq!(anonymous(&app, "POST", "/api/login", json!({})).status, 404);
        assert_eq!(anonymous(&app, "POST", "/api/logout", json!({})).status, 200);
    }

    #[test]
    fn the_session_page_names_dsm_and_the_group() {
        let f = crate::dsm::tests::fake_dsm(crate::dsm::tests::Script::default());
        let dsm = crate::dsm::tests::dsm_for(&f, "administrators");
        let app = bare_app(Some(Arc::new(Auth::with_dsm(dsm, Duration::from_secs(3600)))));
        let s = body(&anonymous(&app, "GET", "/api/session", json!(null)));
        assert_eq!((&s["mode"], &s["group"]), (&json!("dsm"), &json!("administrators")));
        assert_eq!(s["dsm_host"], f.url.trim_start_matches("https://"));
        let r = anonymous(&app, "POST", "/api/login", json!({ "user": "otp", "password": "right pw&x" }));
        assert_eq!((r.status, body(&r)["code"].as_str()), (401, Some("otp_required")));
        let r = anonymous(&app, "POST", "/api/login", json!({ "user": "otp", "password": "right pw&x", "otp": "123456" }));
        assert_eq!(r.status, 200);
    }
}

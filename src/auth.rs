// InventoryX for Synology — the login. Users type their name and password into the login
// page of the program; the password is checked against DSM (IX_AUTH=dsm, the default, see
// dsm.rs) or against IX_USER/IX_PASSWORD (IX_AUTH=local, compared in constant time). A
// login that passed gets a random token in a cookie; the token and the user it belongs to
// are kept in memory only, so a restart logs everybody out. After MAX_FAILURES wrong
// attempts for one user name within LOCK_WINDOW that name is locked until the window has
// passed, even with the right password. GPL-3.0-or-later.

use std::collections::HashMap;
use std::io::Read;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::dsm::{clean, Dsm, DsmError};

pub const COOKIE: &str = "ix_session";
const MAX_FAILURES: u32 = 5;
/// Failures of all names together before every login is refused for a while.
const MAX_FAILURES_ALL: u32 = 50;
const LOCK_WINDOW: Duration = Duration::from_secs(60);
/// A session ends after this long without a request, or at the latest after `max_age`.
const IDLE: Duration = Duration::from_secs(2 * 3600);
const MAX_SESSIONS: usize = 50;
const MAX_NAMES: usize = 256;

#[derive(Debug, PartialEq)]
pub enum Verdict { Allowed, Denied, Locked, /// DSM could not be asked.
    Unavailable }

/// Why a login did not work. `code` is stable, the page translates it.
#[derive(Debug, PartialEq)]
pub struct LoginError { pub code: &'static str, pub status: u16, pub message: &'static str }

impl LoginError {
    fn new(code: &'static str, status: u16, message: &'static str) -> Self { LoginError { code, status, message } }
    /// Only a wrong password or code counts toward the lock.
    fn counts(&self) -> bool { matches!(self.code, "bad_login" | "otp_wrong") }
}

enum Source {
    Dsm(Dsm),
    Local { user: Vec<u8>, password: Vec<u8> },
}

struct Session { user: String, started: Instant, last: Instant }

#[derive(Default)]
struct Failures {
    /// Per lower-case user name: the failures and the time of the first one in the window.
    by_user: HashMap<String, (u32, Instant)>,
    all: (u32, Option<Instant>),
}

pub struct Auth {
    source: Source,
    sessions: Mutex<HashMap<String, Session>>,
    failures: Mutex<Failures>,
    max_age: Duration,
}

impl Auth {
    /// A login against IX_USER and IX_PASSWORD. Only one of them, or an empty one: an error,
    /// so a typo never leaves the server open.
    pub fn local(user: Option<String>, password: Option<String>, max_age: Duration) -> Result<Auth, String> {
        match (user, password) {
            (Some(u), Some(p)) if !u.is_empty() && !p.is_empty() =>
                Ok(Auth::with(Source::Local { user: u.into_bytes(), password: p.into_bytes() }, max_age)),
            _ => Err("IX_AUTH=local needs IX_USER and IX_PASSWORD (or IX_PASSWORD_FILE), both not empty".into()),
        }
    }

    /// A login that DSM checks.
    pub fn with_dsm(dsm: Dsm, max_age: Duration) -> Auth { Auth::with(Source::Dsm(dsm), max_age) }

    fn with(source: Source, max_age: Duration) -> Auth {
        Auth { source, sessions: Mutex::new(HashMap::new()), failures: Mutex::new(Failures::default()), max_age }
    }

    /// The login from the environment: `switch` is IX_AUTH, `delete_roots` tells whether
    /// IX_DELETE_ROOTS names anything, `dsm` builds the DSM login when it is needed.
    /// Returns the login and whether there is none on purpose. Without IX_AUTH the login is
    /// `dsm`, except that an IX_USER or IX_PASSWORD from an older setup means `local`.
    /// `IX_AUTH=off` is only allowed while nothing can be deleted: deleting always needs
    /// the login.
    pub fn setup(switch: Option<&str>, user: Option<String>, password: Option<String>, delete_roots: bool,
                 max_age: Duration, dsm: impl FnOnce() -> Result<Dsm, String>) -> Result<(Option<Auth>, bool), String> {
        match switch.map(str::to_ascii_lowercase).as_deref() {
            None if user.is_some() || password.is_some() => Ok((Some(Auth::local(user, password, max_age)?), false)),
            None | Some("dsm") => Ok((Some(Auth::with_dsm(dsm()?, max_age)), false)),
            Some("local" | "on") => Ok((Some(Auth::local(user, password, max_age)?), false)),
            Some("off") if delete_roots => Err("IX_AUTH=off cannot be combined with IX_DELETE_ROOTS: deleting needs the login. \
                                                Remove IX_DELETE_ROOTS, or set IX_AUTH=dsm (or local)".into()),
            // Credentials left in the settings are ignored while the login is off.
            Some("off") => Ok((None, true)),
            Some(other) => Err(format!("IX_AUTH must be dsm, local or off, not \"{other}\"")),
        }
    }

    pub fn mode(&self) -> &'static str { if self.dsm().is_some() { "dsm" } else { "local" } }

    pub fn dsm(&self) -> Option<&Dsm> { if let Source::Dsm(d) = &self.source { Some(d) } else { None } }

    /// Who may log in, for the log at start.
    pub fn describe(&self) -> String {
        match &self.source {
            Source::Dsm(d) => d.describe(),
            Source::Local { user, .. } => format!("local user \"{}\"", String::from_utf8_lossy(user)),
        }
    }

    /// Logs in. Ok: the token for the cookie. The password and the token never go in the log.
    pub fn login(&self, user: &str, password: &str, otp: Option<&str>) -> Result<String, LoginError> {
        self.login_at(user, password, otp, Instant::now())
    }

    fn login_at(&self, user: &str, password: &str, otp: Option<&str>, now: Instant) -> Result<String, LoginError> {
        let user = user.trim();
        let result = self.guarded(user, now, || {
            if user.is_empty() || password.is_empty() { return Err(LoginError::new("bad_login", 401, "Wrong user or password.")); }
            match &self.source {
                Source::Local { user: u, password: p } => {
                    // Both are compared in every case so the time does not tell which one was wrong.
                    let (user_ok, password_ok) = (ct_eq(user.as_bytes(), u), ct_eq(password.as_bytes(), p));
                    if user_ok & password_ok { Ok(()) } else { Err(LoginError::new("bad_login", 401, "Wrong user or password.")) }
                }
                Source::Dsm(d) => d.login(user, password, otp).map_err(|e| self.dsm_error(d, e)),
            }
        });
        let shown = clean(user);
        match result {
            Ok(()) => match self.new_session(user, now) {
                Some(token) => {
                    crate::log::info(&format!("login: \"{shown}\" logged in"));
                    Ok(token)
                }
                None => Err(LoginError::new("server_error", 500, "A session could not be created.")),
            },
            Err(e) => {
                crate::log::info(&format!("login refused for \"{shown}\": {}", e.code));
                Err(e)
            }
        }
    }

    fn dsm_error(&self, dsm: &Dsm, e: DsmError) -> LoginError {
        let line = e.message(dsm);
        match e {
            DsmError::BadLogin => LoginError::new("bad_login", 401, "Wrong user or password."),
            DsmError::OtpRequired => LoginError::new("otp_required", 401, "DSM needs the two-step verification code."),
            DsmError::OtpWrong => LoginError::new("otp_wrong", 401, "The two-step verification code is wrong."),
            DsmError::Blocked => LoginError::new("dsm_blocked", 503, "DSM has blocked the address of this server."),
            DsmError::NotInGroup => LoginError::new("not_in_group", 403, "This account is not in the group that may log in."),
            DsmError::GroupUnknown => LoginError::new("group_unknown", 503, "The groups of the account could not be read from DSM (see the log)."),
            DsmError::CertChanged { .. } => {
                crate::log::info(&line);
                LoginError::new("dsm_cert_changed", 503, "The certificate of DSM changed (see the log).")
            }
            DsmError::Unreachable(_) => {
                crate::log::info(&line);
                LoginError::new("dsm_unreachable", 503, "DSM could not be reached (see the log).")
            }
        }
    }

    /// Checks a password typed again (to switch deleting on, or to delete a whole share) for
    /// the user of the session: against DSM again, or against IX_PASSWORD, in the same way as
    /// the login. A wrong one counts toward the same lock as a wrong login.
    pub fn check_password(&self, user: &str, password: &str) -> Verdict {
        let r = self.guarded(user, Instant::now(), || match &self.source {
            Source::Local { password: p, .. } =>
                if ct_eq(password.as_bytes(), p) { Ok(()) } else { Err(LoginError::new("bad_login", 401, "")) },
            Source::Dsm(d) => d.check_password(user, password).map_err(|e| self.dsm_error(d, e)),
        });
        match r {
            Ok(()) => Verdict::Allowed,
            Err(e) if e.code == "locked" => Verdict::Locked,
            Err(e) if e.code == "bad_login" => Verdict::Denied,
            Err(_) => Verdict::Unavailable,
        }
    }

    /// Runs `check` unless the user name (or everybody) is locked, and counts the failure.
    fn guarded(&self, user: &str, now: Instant, check: impl FnOnce() -> Result<(), LoginError>) -> Result<(), LoginError> {
        let key = user.to_lowercase();
        let mut f = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        f.by_user.retain(|_, (_, first)| now.saturating_duration_since(*first) < LOCK_WINDOW);
        if f.all.1.is_some_and(|start| now.saturating_duration_since(start) >= LOCK_WINDOW) { f.all = (0, None); }
        if f.all.0 >= MAX_FAILURES_ALL || f.by_user.get(&key).is_some_and(|(n, _)| *n >= MAX_FAILURES) {
            crate::log::info("login locked after repeated failures, refused");
            return Err(LoginError::new("locked", 429, "Too many failed logins, try again later."));
        }
        let r = check();
        match &r {
            Ok(()) => { f.by_user.remove(&key); }
            Err(e) if e.counts() => {
                if f.by_user.len() >= MAX_NAMES && !f.by_user.contains_key(&key) { f.by_user.clear(); }
                f.by_user.entry(key).or_insert((0, now)).0 += 1;
                f.all.0 += 1;
                f.all.1.get_or_insert(now);
            }
            Err(_) => {}
        }
        r
    }

    fn new_session(&self, user: &str, now: Instant) -> Option<String> {
        let token = random_token()?;
        let mut s = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        s.retain(|_, v| self.alive(v, now));
        if s.len() >= MAX_SESSIONS {
            if let Some(oldest) = s.iter().min_by_key(|(_, v)| v.last).map(|(k, _)| k.clone()) { s.remove(&oldest); }
        }
        s.insert(token.clone(), Session { user: user.to_string(), started: now, last: now });
        Some(token)
    }

    fn alive(&self, s: &Session, now: Instant) -> bool {
        now.saturating_duration_since(s.last) < IDLE && now.saturating_duration_since(s.started) < self.max_age
    }

    /// The user of a session token, if the session is still valid. Counts as activity.
    pub fn session(&self, token: &str) -> Option<String> { self.session_at(token, Instant::now()) }

    fn session_at(&self, token: &str, now: Instant) -> Option<String> {
        let mut s = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let live = s.get(token).map(|v| self.alive(v, now))?;
        if !live {
            s.remove(token);
            return None;
        }
        let v = s.get_mut(token)?;
        v.last = now;
        Some(v.user.clone())
    }

    pub fn logout(&self, token: &str) {
        self.sessions.lock().unwrap_or_else(|e| e.into_inner()).remove(token);
    }
}

/// The session token in a `Cookie` header.
pub fn cookie_token(cookie: &str) -> Option<&str> {
    cookie.split(';').filter_map(|c| c.trim().split_once('=')).find(|(k, _)| *k == COOKIE).map(|(_, v)| v).filter(|v| !v.is_empty())
}

/// 32 random bytes from the system, in hex.
fn random_token() -> Option<String> {
    let mut b = [0u8; 32];
    std::fs::File::open("/dev/urandom").ok()?.read_exact(&mut b).ok()?;
    Some(b.iter().map(|x| format!("{x:02x}")).collect())
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        diff |= (a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0)) as usize;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsm::tests::{dsm_for, fake_dsm, Script};

    const HOURS_12: Duration = Duration::from_secs(12 * 3600);

    fn local() -> Auth { Auth::local(Some("alice".into()), Some("s3cret pw".into()), HOURS_12).unwrap() }

    #[test]
    fn accepts_only_the_right_login() {
        let a = local();
        let token = a.login("alice", "s3cret pw", None).unwrap();
        assert_eq!(a.session(&token).as_deref(), Some("alice"));
        for (u, p) in [("alice", "s3cret"), ("bob", "s3cret pw"), ("", ""), ("alice", ""), ("", "s3cret pw"), ("ALICE", "s3cret pw")] {
            // A fresh instance each time: the lock after repeated failures is tested separately.
            assert_eq!(local().login(u, p, None).unwrap_err().code, "bad_login", "{u}/{p}");
        }
        assert!(a.login(" alice ", "s3cret pw", None).is_ok(), "spaces around the name are dropped");
    }

    #[test]
    fn locks_one_user_name_after_repeated_failures_and_unlocks_later() {
        let a = local();
        let t = Instant::now();
        for _ in 0..MAX_FAILURES { assert_eq!(a.login_at("alice", "x", None, t).unwrap_err().code, "bad_login"); }
        let locked = a.login_at("alice", "s3cret pw", None, t).unwrap_err();
        assert_eq!((locked.code, locked.status), ("locked", 429));
        assert_eq!(a.login_at("Alice", "s3cret pw", None, t).unwrap_err().code, "locked", "case does not matter");
        // Another name is not locked by that.
        assert_eq!(a.login_at("bob", "x", None, t).unwrap_err().code, "bad_login");
        assert!(a.login_at("alice", "s3cret pw", None, t + LOCK_WINDOW).is_ok());
    }

    #[test]
    fn many_names_together_lock_everybody() {
        let a = local();
        let t = Instant::now();
        for i in 0..MAX_FAILURES_ALL { assert_eq!(a.login_at(&format!("u{i}"), "x", None, t).unwrap_err().code, "bad_login"); }
        assert_eq!(a.login_at("alice", "s3cret pw", None, t).unwrap_err().code, "locked");
        assert!(a.login_at("alice", "s3cret pw", None, t + LOCK_WINDOW).is_ok());
    }

    #[test]
    fn success_resets_the_failures_of_that_name() {
        let a = local();
        let t = Instant::now();
        for _ in 0..MAX_FAILURES - 1 { let _ = a.login_at("alice", "x", None, t); }
        assert!(a.login_at("alice", "s3cret pw", None, t).is_ok());
        for _ in 0..MAX_FAILURES - 1 { assert_eq!(a.login_at("alice", "x", None, t).unwrap_err().code, "bad_login"); }
    }

    #[test]
    fn sessions_end_by_idle_time_by_age_and_by_logout() {
        let a = local();
        let t = Instant::now();
        let token = a.login_at("alice", "s3cret pw", None, t).unwrap();
        assert_eq!(a.session_at(&token, t + IDLE - Duration::from_secs(1)).as_deref(), Some("alice"));
        // Each use renews the idle time, up to the longest age.
        let mut now = t;
        while now + IDLE - Duration::from_secs(1) < t + HOURS_12 {
            now += IDLE - Duration::from_secs(1);
            assert!(a.session_at(&token, now).is_some());
        }
        assert_eq!(a.session_at(&token, t + HOURS_12), None, "the longest age counts even when it is used all the time");
        let t2 = a.login_at("alice", "s3cret pw", None, t).unwrap();
        assert_eq!(a.session_at(&t2, t + IDLE), None, "idle");
        assert_eq!(a.session_at(&t2, t), None, "and it is gone");
        let t3 = a.login_at("alice", "s3cret pw", None, t).unwrap();
        a.logout(&t3);
        assert_eq!(a.session_at(&t3, t), None);
        assert_eq!(a.session("nonsense"), None);
    }

    #[test]
    fn keeps_at_most_fifty_sessions_and_drops_the_idlest() {
        let a = local();
        let t = Instant::now();
        let first = a.login_at("alice", "s3cret pw", None, t).unwrap();
        for i in 1..MAX_SESSIONS { a.login_at("alice", "s3cret pw", None, t + Duration::from_secs(i as u64)).unwrap(); }
        assert_eq!(a.sessions.lock().unwrap().len(), MAX_SESSIONS);
        a.login_at("alice", "s3cret pw", None, t + Duration::from_secs(100)).unwrap();
        assert_eq!(a.sessions.lock().unwrap().len(), MAX_SESSIONS);
        assert_eq!(a.session_at(&first, t + Duration::from_secs(101)), None);
    }

    #[test]
    fn tokens_are_long_and_different() {
        let a = local();
        let (x, y) = (a.login("alice", "s3cret pw", None).unwrap(), a.login("alice", "s3cret pw", None).unwrap());
        assert!(x.len() == 64 && x.bytes().all(|b| b.is_ascii_hexdigit()) && x != y);
    }

    #[test]
    fn reads_the_token_from_the_cookie_header() {
        assert_eq!(cookie_token("a=b; ix_session=abc123; c=d"), Some("abc123"));
        assert_eq!(cookie_token("ix_session=abc"), Some("abc"));
        assert_eq!(cookie_token("ix_session="), None);
        assert_eq!(cookie_token("xix_session=abc; other=1"), None);
        assert_eq!(cookie_token(""), None);
    }

    #[test]
    fn needs_complete_settings() {
        for (u, p) in [(Some("a"), None), (None, Some("b")), (Some(""), Some("b")), (Some("a"), Some("")), (None, None)] {
            assert!(Auth::local(u.map(String::from), p.map(String::from), HOURS_12).is_err());
        }
    }

    #[test]
    fn the_login_mode_follows_the_settings() {
        let creds = || (Some("alice".to_string()), Some("pw".to_string()));
        let dsm = || Dsm::new("https://nas.example:5001", "administrators", None, None);
        let setup = |sw: Option<&str>, c: (Option<String>, Option<String>), del: bool| Auth::setup(sw, c.0, c.1, del, HOURS_12, dsm);
        let mode = |r: Result<(Option<Auth>, bool), String>| r.map(|(a, off)| (a.map(|a| a.mode()), off));
        // The default is the DSM login, with or without deleting.
        assert_eq!(mode(setup(None, (None, None), false)), Ok((Some("dsm"), false)));
        assert_eq!(mode(setup(None, (None, None), true)), Ok((Some("dsm"), false)));
        assert_eq!(mode(setup(Some("DSM"), creds(), true)), Ok((Some("dsm"), false)));
        // An older setup with a user keeps its own login.
        assert_eq!(mode(setup(None, creds(), false)), Ok((Some("local"), false)));
        for sw in ["local", "on"] { assert_eq!(mode(setup(Some(sw), creds(), true)), Ok((Some("local"), false))); }
        assert!(setup(Some("local"), (None, None), false).is_err());
        assert!(setup(None, (Some("alice".into()), None), false).is_err());
        // Off: no login, credentials left behind are ignored, and deleting forces it back on.
        for sw in ["off", "OFF"] { assert_eq!(mode(setup(Some(sw), creds(), false)), Ok((None, true))); }
        assert!(setup(Some("off"), (None, None), true).err().unwrap().contains("IX_DELETE_ROOTS"));
        // A typo never leaves the server open.
        for sw in ["of", "0", "basic", ""] { assert!(setup(Some(sw), (None, None), false).is_err(), "{sw}"); }
        // A bad DSM address is an error at start.
        assert!(Auth::setup(Some("dsm"), None, None, false, HOURS_12, || Dsm::new("http://x", "g", None, None)).is_err());
    }

    #[test]
    fn dsm_login_has_codes_for_every_refusal() {
        let f = fake_dsm(Script::default());
        let a = Auth::with_dsm(dsm_for(&f, "administrators"), HOURS_12);
        let token = a.login("alice", "right pw&x", None).unwrap();
        assert_eq!(a.session(&token).as_deref(), Some("alice"));
        let code = |user: &str, pw: &str, otp: Option<&str>| a.login(user, pw, otp).unwrap_err().code;
        assert_eq!(code("alice", "wrong", None), "bad_login");
        assert_eq!(code("otp", "right pw&x", None), "otp_required");
        assert_eq!(code("otp", "right pw&x", Some("1")), "otp_wrong");
        assert!(a.login("otp", "right pw&x", Some("123456")).is_ok());
        assert_eq!(code("blocked", "right pw&x", None), "dsm_blocked");
        let other = Auth::with_dsm(dsm_for(&f, "photographers"), HOURS_12);
        let e = other.login("alice", "right pw&x", None).unwrap_err();
        assert_eq!((e.code, e.status), ("not_in_group", 403));
        assert_eq!(Auth::with_dsm(dsm_for(&fake_dsm(Script { way: None, ..Script::default() }), "g"), HOURS_12)
                       .login("alice", "right pw&x", None).unwrap_err().code, "group_unknown");
        assert!(a.describe().contains("administrators"));
    }

    #[test]
    fn dsm_that_is_gone_is_no_failed_attempt() {
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let gone = Auth::with_dsm(Dsm::new(&format!("https://{free}"), "g", None, None).unwrap(), HOURS_12);
        for _ in 0..MAX_FAILURES + 1 {
            let e = gone.login("alice", "x", None).unwrap_err();
            assert_eq!((e.code, e.status), ("dsm_unreachable", 503));
        }
        assert_eq!(gone.check_password("alice", "x"), Verdict::Unavailable);
    }

    #[test]
    fn a_password_typed_again_is_checked_at_the_source_and_counts_toward_the_lock() {
        let a = local();
        assert_eq!(a.check_password("alice", "s3cret pw"), Verdict::Allowed);
        assert_eq!(a.check_password("alice", "S3CRET PW"), Verdict::Denied);
        for _ in 0..MAX_FAILURES { let _ = a.check_password("alice", "x"); }
        assert_eq!(a.check_password("alice", "s3cret pw"), Verdict::Locked);
        let f = fake_dsm(Script::default());
        let d = Auth::with_dsm(dsm_for(&f, "administrators"), HOURS_12);
        assert_eq!(d.check_password("alice", "right pw&x"), Verdict::Allowed);
        assert_eq!(d.check_password("alice", "nope"), Verdict::Denied);
    }

    #[test]
    fn compares_without_early_exit() {
        assert!(ct_eq(b"abc", b"abc"));
        assert!(!ct_eq(b"abc", b"abd") && !ct_eq(b"abc", b"ab") && !ct_eq(b"", b"a"));
    }
}

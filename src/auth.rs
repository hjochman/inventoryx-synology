// InventoryX for Synology — HTTP Basic authentication with one user.
// The password is compared in constant time. After MAX_FAILURES wrong attempts within
// LOCK_WINDOW every request gets 429 until the window has passed, even with the right password.
// GPL-3.0-or-later.

use std::sync::Mutex;
use std::time::{Duration, Instant};

const MAX_FAILURES: u32 = 5;
const LOCK_WINDOW: Duration = Duration::from_secs(60);

#[derive(Debug, PartialEq)]
pub enum Verdict { Allowed, Denied, Locked }

pub struct Auth {
    user: Vec<u8>,
    password: Vec<u8>,
    /// Failed attempts and the time of the first one in the current window.
    failures: Mutex<(u32, Option<Instant>)>,
}

impl Auth {
    /// No user and no password: no login. Only one of them, or an empty one: an error,
    /// so a typo never leaves the server open.
    pub fn new(user: Option<String>, password: Option<String>) -> Result<Option<Auth>, String> {
        match (user, password) {
            (None, None) => Ok(None),
            (Some(u), Some(p)) if !u.is_empty() && !p.is_empty() && !u.contains(':') =>
                Ok(Some(Auth { user: u.into_bytes(), password: p.into_bytes(), failures: Mutex::new((0, None)) })),
            _ => Err("IX_USER and IX_PASSWORD (or IX_PASSWORD_FILE) must both be set and not empty; \
                      IX_USER must not contain ':'".into()),
        }
    }

    /// The login from the environment: `switch` is IX_AUTH, `delete_roots` tells whether
    /// IX_DELETE_ROOTS names anything. Returns the login and whether there is none on purpose.
    /// Without IX_AUTH the login is off unless a user or password is set (or deleting is
    /// configured, which then needs it). `IX_AUTH=off` is only allowed while nothing can be
    /// deleted: deleting always needs the login.
    pub fn setup(switch: Option<&str>, user: Option<String>, password: Option<String>, delete_roots: bool)
        -> Result<(Option<Auth>, bool), String> {
        let off = match switch.map(str::to_ascii_lowercase).as_deref() {
            None => user.is_none() && password.is_none() && !delete_roots,
            Some("on") => false,
            Some("off") => true,
            Some(other) => return Err(format!("IX_AUTH must be on or off, not \"{other}\"")),
        };
        if off {
            if delete_roots {
                return Err("IX_AUTH=off cannot be combined with IX_DELETE_ROOTS: deleting needs the login. \
                            Remove IX_DELETE_ROOTS, or remove IX_AUTH=off and set IX_USER and IX_PASSWORD".into());
            }
            // Credentials left in the settings are ignored while the login is off.
            return Ok((None, true));
        }
        let auth = Auth::new(user, password)?;
        if delete_roots && auth.is_none() {
            return Err("IX_DELETE_ROOTS needs the login: set IX_USER and IX_PASSWORD (or IX_PASSWORD_FILE)".into());
        }
        Ok((auth, false))
    }

    pub fn check(&self, authorization: &str) -> Verdict { self.check_at(authorization, Instant::now()) }

    /// The name of the one user, for the audit log.
    pub fn user(&self) -> String { String::from_utf8_lossy(&self.user).into_owned() }

    /// Checks a password typed again (to switch deleting on, or to delete a whole share), in
    /// constant time. A wrong one counts toward the same lock as a wrong login.
    pub fn check_password(&self, password: &str) -> Verdict {
        self.attempt(Instant::now(), || ct_eq(password.as_bytes(), &self.password))
    }

    fn check_at(&self, authorization: &str, now: Instant) -> Verdict {
        self.attempt(now, || self.matches(authorization))
    }

    fn attempt(&self, now: Instant, matches: impl FnOnce() -> bool) -> Verdict {
        let mut f = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        if f.1.is_some_and(|start| now.saturating_duration_since(start) >= LOCK_WINDOW) { *f = (0, None); }
        if f.0 >= MAX_FAILURES { return Verdict::Locked; }
        if matches() {
            *f = (0, None);
            Verdict::Allowed
        } else {
            f.0 += 1;
            f.1.get_or_insert(now);
            Verdict::Denied
        }
    }

    fn matches(&self, authorization: &str) -> bool {
        let Some((scheme, value)) = authorization.split_once(' ') else { return false };
        if !scheme.eq_ignore_ascii_case("basic") { return false; }
        let Some(decoded) = base64_decode(value.trim()) else { return false };
        let (u, p) = match decoded.iter().position(|&b| b == b':') {
            Some(i) => (&decoded[..i], &decoded[i + 1..]),
            None => (&decoded[..], &[][..]),
        };
        // Both are compared in every case so the time does not tell which one was wrong.
        let user_ok = ct_eq(u, &self.user);
        let password_ok = ct_eq(p, &self.password);
        user_ok & password_ok
    }
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        diff |= (a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0)) as usize;
    }
    diff == 0
}

fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.trim_end_matches('=').bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auth() -> Auth { Auth::new(Some("alice".into()), Some("s3cret pw".into())).unwrap().unwrap() }

    // "alice:s3cret pw" and variants, encoded by hand.
    const GOOD: &str = "Basic YWxpY2U6czNjcmV0IHB3";
    const WRONG_PW: &str = "Basic YWxpY2U6czNjcmV0";
    const WRONG_USER: &str = "Basic Ym9iOnMzY3JldCBwdw==";

    #[test]
    fn decodes_base64() {
        assert_eq!(base64_decode("YWxpY2U6czNjcmV0IHB3").unwrap(), b"alice:s3cret pw");
        assert_eq!(base64_decode("YQ==").unwrap(), b"a");
        assert_eq!(base64_decode("YQ").unwrap(), b"a");
        assert_eq!(base64_decode("").unwrap(), b"");
        assert!(base64_decode("Y Q").is_none());
        assert!(base64_decode("Y*Q=").is_none());
    }

    #[test]
    fn accepts_only_the_right_login() {
        let a = auth();
        assert_eq!(a.check(GOOD), Verdict::Allowed);
        assert_eq!(a.check("basic YWxpY2U6czNjcmV0IHB3"), Verdict::Allowed);
        for bad in [WRONG_PW, WRONG_USER, "", "Basic", "Basic !!", "Bearer YWxpY2U6czNjcmV0IHB3",
                    "Basic YWxpY2U="] {
            // A fresh instance each time: the lock after repeated failures is tested separately.
            assert_eq!(auth().check(bad), Verdict::Denied, "{bad}");
        }
    }

    #[test]
    fn locks_after_repeated_failures_and_unlocks_later() {
        let a = auth();
        let t = Instant::now();
        for _ in 0..MAX_FAILURES { assert_eq!(a.check_at(WRONG_PW, t), Verdict::Denied); }
        assert_eq!(a.check_at(WRONG_PW, t), Verdict::Locked);
        assert_eq!(a.check_at(GOOD, t), Verdict::Locked);
        assert_eq!(a.check_at(GOOD, t + LOCK_WINDOW), Verdict::Allowed);
    }

    #[test]
    fn success_resets_the_failures() {
        let a = auth();
        let t = Instant::now();
        for _ in 0..MAX_FAILURES - 1 { a.check_at(WRONG_PW, t); }
        assert_eq!(a.check_at(GOOD, t), Verdict::Allowed);
        for _ in 0..MAX_FAILURES - 1 { assert_eq!(a.check_at(WRONG_PW, t), Verdict::Denied); }
    }

    #[test]
    fn needs_complete_settings() {
        assert!(Auth::new(None, None).unwrap().is_none());
        for (u, p) in [(Some("a"), None), (None, Some("b")), (Some(""), Some("b")), (Some("a"), Some("")),
                       (Some("a:b"), Some("c"))] {
            assert!(Auth::new(u.map(String::from), p.map(String::from)).is_err());
        }
    }

    #[test]
    fn login_can_be_switched_off_only_while_nothing_can_be_deleted() {
        let creds = || (Some("alice".to_string()), Some("pw".to_string()));
        let (u, p) = creds();
        // Normal: the login is on.
        let (a, off) = Auth::setup(None, u.clone(), p.clone(), false).unwrap();
        assert!(a.is_some() && !off);
        assert!(Auth::setup(Some("on"), u.clone(), p.clone(), true).unwrap().0.is_some());
        // Off: no login, and credentials left behind are ignored.
        for sw in ["off", "OFF"] {
            let (a, off) = Auth::setup(Some(sw), None, None, false).unwrap();
            assert!(a.is_none() && off);
        }
        assert!(Auth::setup(Some("off"), u.clone(), p.clone(), false).unwrap().0.is_none());
        // Enabling deletion forces the login back on, whatever else is set.
        assert!(Auth::setup(Some("off"), None, None, true).err().unwrap().contains("IX_DELETE_ROOTS"));
        assert!(Auth::setup(Some("off"), u.clone(), p.clone(), true).is_err());
        assert!(Auth::setup(None, None, None, true).err().unwrap().contains("needs the login"));
        // Nothing set at all: the login is off (the default, for read-only use). Credentials switch it on.
        assert_eq!(Auth::setup(None, None, None, false).map(|(a, o)| (a.is_none(), o)), Ok((true, true)));
        assert!(Auth::setup(None, u.clone(), p.clone(), false).unwrap().0.is_some());
        assert!(Auth::setup(None, u.clone(), None, false).is_err());
        // Explicitly on, but no credentials: no login object, so a network listener refuses to start.
        assert_eq!(Auth::setup(Some("on"), None, None, false).map(|(a, o)| (a.is_none(), o)), Ok((true, false)));
        // A typo in the switch never leaves the server open.
        assert!(Auth::setup(Some("of"), None, None, false).is_err());
        assert!(Auth::setup(Some("0"), None, None, false).is_err());
    }

    #[test]
    fn compares_without_early_exit() {
        assert!(ct_eq(b"abc", b"abc"));
        assert!(!ct_eq(b"abc", b"abd") && !ct_eq(b"abc", b"ab") && !ct_eq(b"", b"a"));
    }
}

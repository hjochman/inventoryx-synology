// InventoryX for Synology — checks a login against DSM itself (IX_AUTH=dsm), so the accounts
// of the NAS can be used. The password goes to DSM's own web API over HTTPS (SYNO.API.Auth,
// `login`); DSM answers with a session id when it is right. Who may come in is decided by a
// DSM group (IX_DSM_GROUP). The NAS has a self-signed certificate: the first one seen is
// remembered by its SHA-256 fingerprint (trust on first use) and only that one is accepted
// afterwards, a different one is refused until the fingerprint is released (see `Dsm::new`).
// GPL-3.0-or-later.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme, StreamOwned};
use serde_json::Value;

/// The session names DSM is logged in with, in the order they are tried. `Core` first,
/// because the Core APIs answer some accounts only for it.
const SESSIONS: [&str; 2] = ["Core", "InventoryX"];
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const READ_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_ANSWER: u64 = 256 * 1024;
const WAYS: [&str; 3] = ["SYNO.Core.User get", "SYNO.Core.User.Group get", "SYNO.Core.Group.Member list"];

#[derive(Debug, PartialEq)]
pub enum DsmError {
    /// Wrong account or password, a disabled account, or another refusal of the login.
    BadLogin,
    /// DSM wants the two-step verification code (403).
    OtpRequired,
    /// The two-step verification code was wrong (404).
    OtpWrong,
    /// DSM blocked the address of this server (407).
    Blocked,
    NotInGroup,
    /// None of the ways to read the groups worked; the log has the codes.
    GroupUnknown,
    /// The certificate of DSM is not the remembered one.
    CertChanged { old: String, new: String },
    Unreachable(String),
}

/// Accepts exactly one certificate, by its SHA-256 fingerprint. `expected` None: any one
/// (first contact); what was seen is noted in `seen` either way.
#[derive(Debug)]
struct Pinned {
    provider: Arc<CryptoProvider>,
    expected: Option<String>,
    seen: Mutex<Option<String>>,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(&self, end_entity: &CertificateDer<'_>, _intermediates: &[CertificateDer<'_>],
                          _name: &ServerName<'_>, _ocsp: &[u8], _now: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        let fp = fingerprint(end_entity.as_ref());
        *self.seen.lock().unwrap_or_else(|e| e.into_inner()) = Some(fp.clone());
        match &self.expected {
            Some(e) if *e != fp => Err(rustls::Error::General("the certificate is not the remembered one".into())),
            _ => Ok(ServerCertVerified::assertion()),
        }
    }

    fn verify_tls12_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct)
        -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct)
        -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

/// The crypto of the TLS connection (ring). rustls marks it deprecated only because ring has
/// no post-quantum key exchange; that does not matter here, and ring is the small choice.
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> { Arc::new(rustls::crypto::ring::default_provider()) }

fn fingerprint(der: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, der).as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// A fingerprint typed by hand (`AB:CD:…` or plain hex) in lower case without separators.
fn normalize_fingerprint(s: &str) -> Option<String> {
    let f: String = s.chars().filter(|c| !matches!(c, ':' | ' ')).collect::<String>().to_ascii_lowercase();
    (f.len() == 64 && f.bytes().all(|b| b.is_ascii_hexdigit())).then_some(f)
}

pub struct Dsm {
    host: String,
    port: u16,
    group: String,
    /// Where the remembered fingerprint is kept; None: only until the next start.
    cert_file: Option<PathBuf>,
    /// The fingerprint that is accepted; None until the first contact.
    pinned: Mutex<Option<String>>,
    /// The fingerprint was set by hand (IX_DSM_CERT_SHA256): it is never replaced or stored.
    fixed: bool,
    /// The way of reading the groups that worked last time, tried first.
    way: Mutex<Option<usize>>,
}

impl Dsm {
    /// `url` is `https://host[:port]` (port 5001 if none). `group` is the DSM group whose
    /// members may log in. `cert_file` keeps the remembered fingerprint across restarts;
    /// `fixed` (IX_DSM_CERT_SHA256) sets it by hand instead.
    pub fn new(url: &str, group: &str, cert_file: Option<PathBuf>, fixed: Option<&str>) -> Result<Dsm, String> {
        let rest = url.trim().strip_prefix("https://").ok_or_else(|| format!(
            "IX_DSM_URL: \"{url}\" must start with https://, for example https://nas.example.de:5001"))?;
        let authority = rest.trim_end_matches('/');
        if authority.is_empty() || authority.contains(['/', '?', '#', '@', ' ']) {
            return Err(format!("IX_DSM_URL: \"{url}\" must be just https://host or https://host:port"));
        }
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) => (h, p.parse::<u16>().map_err(|_| format!("IX_DSM_URL: \"{p}\" is not a port number"))?),
            None => (authority, 5001),
        };
        if host.is_empty() { return Err(format!("IX_DSM_URL: \"{url}\" has no host name")); }
        let group = group.trim();
        if group.is_empty() { return Err("IX_DSM_GROUP must name a DSM group".into()); }
        let fixed_fp = match fixed {
            Some(f) => Some(normalize_fingerprint(f).ok_or("IX_DSM_CERT_SHA256 must be 64 hex digits (colons allowed)")?),
            None => None,
        };
        let stored = match (&fixed_fp, &cert_file) {
            (None, Some(file)) => std::fs::read_to_string(file).ok().and_then(|s| normalize_fingerprint(s.trim())),
            _ => None,
        };
        Ok(Dsm {
            host: host.to_string(), port, group: group.to_string(), cert_file,
            fixed: fixed_fp.is_some(), pinned: Mutex::new(fixed_fp.or(stored)), way: Mutex::new(None),
        })
    }

    /// `host:port` of DSM, as the login page names it.
    pub fn address(&self) -> String { format!("{}:{}", self.host, self.port) }

    pub fn group(&self) -> &str { &self.group }

    pub fn describe(&self) -> String {
        let pin = match &*self.pinned.lock().unwrap_or_else(|e| e.into_inner()) {
            Some(fp) if self.fixed => format!("certificate sha256 {fp} (IX_DSM_CERT_SHA256)"),
            Some(fp) => format!("certificate sha256 {fp} (trusted since first contact)"),
            None => "certificate not seen yet (trusted on first contact)".to_string(),
        };
        format!("DSM {} group \"{}\", {pin}", self.address(), self.group)
    }

    /// Asks DSM once, so the log shows at start whether address and certificate are right.
    pub fn probe(&self) {
        let body = form(&[("api", "SYNO.API.Info"), ("version", "1"), ("method", "query"), ("query", "SYNO.API.Auth")]);
        match self.post("/webapi/query.cgi", &body) {
            Ok(a) if a["success"] == true => crate::log::info(&format!("DSM reachable at {}, {}", self.address(), self.describe())),
            Ok(_) => crate::log::info(&format!("DSM at {} answered, but not as DSM does (is this its HTTPS port?)", self.address())),
            Err(e) => crate::log::info(&format!("DSM at {} is not usable: {}", self.address(), e.message(self))),
        }
    }

    /// Logs in and checks the group. Ok: DSM accepted the login and the account is in the group.
    pub fn login(&self, user: &str, password: &str, otp: Option<&str>) -> Result<(), DsmError> {
        let mut tried = false;
        for session in SESSIONS {
            if tried { crate::log::info(&format!("group check: trying again with the session \"{session}\"")); }
            tried = true;
            let sid = self.auth_login(user, password, otp, session)?;
            let verdict = self.member(&sid, user);
            self.logout(&sid, session);
            match verdict {
                Some(true) => return Ok(()),
                Some(false) => return Err(DsmError::NotInGroup),
                None => {}
            }
        }
        crate::log::info(&format!("group check failed: none of the DSM calls told the groups of \"{}\" (see the lines above)", clean(user)));
        Err(DsmError::GroupUnknown)
    }

    /// Checks a password again, without the group (the session has passed that already).
    /// A two-step account answers 403 when the password is right, which counts as right.
    pub fn check_password(&self, user: &str, password: &str) -> Result<(), DsmError> {
        match self.auth_login(user, password, None, SESSIONS[1]) {
            Ok(sid) => { self.logout(&sid, SESSIONS[1]); Ok(()) }
            Err(DsmError::OtpRequired) => Ok(()),
            Err(e) => Err(e),
        }
    }

    fn auth_login(&self, user: &str, password: &str, otp: Option<&str>, session: &str) -> Result<String, DsmError> {
        let mut fields = vec![("api", "SYNO.API.Auth"), ("version", "3"), ("method", "login"), ("account", user),
                              ("passwd", password), ("session", session), ("format", "sid")];
        if let Some(code) = otp.filter(|c| !c.is_empty()) { fields.push(("otp_code", code)); }
        let answer = self.post("/webapi/auth.cgi", &form(&fields))?;
        if answer["success"] == true {
            return answer["data"]["sid"].as_str().map(String::from)
                .ok_or_else(|| DsmError::Unreachable("DSM answered without a session id".into()));
        }
        let code = answer["error"]["code"].as_i64().unwrap_or(0);
        crate::log::info(&format!("DSM refused the login of \"{}\": {}", clean(user), refusal(code)));
        Err(match code {
            403 => DsmError::OtpRequired,
            404 => DsmError::OtpWrong,
            407 => DsmError::Blocked,
            _ => DsmError::BadLogin,
        })
    }

    /// Best effort: do not leave a session behind in DSM for every login.
    fn logout(&self, sid: &str, session: &str) {
        let body = form(&[("api", "SYNO.API.Auth"), ("version", "1"), ("method", "logout"), ("session", session), ("_sid", sid)]);
        let _ = self.post("/webapi/auth.cgi", &body);
    }

    /// Whether the account is in the group, by the first way of asking that gives an answer
    /// (the one that worked last time first). None: no way did; the log has the reasons.
    fn member(&self, sid: &str, user: &str) -> Option<bool> {
        let info = self.api_info();
        let first = *self.way.lock().unwrap_or_else(|e| e.into_inner());
        let order = first.into_iter().chain((0..WAYS.len()).filter(|w| Some(*w) != first));
        for way in order {
            let api = WAYS[way].split(' ').next().unwrap_or("");
            let (path, version) = info.get(api).cloned().unwrap_or(("entry.cgi".into(), 1));
            let version = version.to_string();
            let mut fields = vec![("api", api), ("method", WAYS[way].split(' ').nth(1).unwrap_or("")), ("version", version.as_str()), ("_sid", sid)];
            match way {
                0 => fields.extend([("type", "local"), ("name", user), ("additional", "[\"groups\"]")]),
                1 => fields.push(("user", user)),
                _ => fields.extend([("group", self.group.as_str()), ("ingroup", "true")]),
            }
            let answer = match self.post(&format!("/webapi/{path}"), &form(&fields)) {
                Ok(a) => a,
                Err(e) => { crate::log::info(&format!("group check via {}: {}", WAYS[way], e.message(self))); continue; }
            };
            if answer["success"] != true {
                crate::log::info(&format!("group check via {}: DSM answered with error code {}", WAYS[way],
                                          answer["error"]["code"].as_i64().unwrap_or(0)));
                continue;
            }
            let parsed = match way {
                0 => in_user_groups(&answer["data"], &self.group),
                1 => in_group_list(&answer["data"], &self.group),
                _ => in_member_list(&answer["data"], user),
            };
            match parsed {
                Some((member, seen)) => {
                    crate::log::info(&format!("group check via {}: \"{}\" {} \"{}\" ({seen})", WAYS[way], clean(user),
                                              if member { "is in" } else { "is not in" }, self.group));
                    *self.way.lock().unwrap_or_else(|e| e.into_inner()) = Some(way);
                    return Some(member);
                }
                None => crate::log::info(&format!("group check via {}: the answer has an unknown form: {}", WAYS[way],
                                                  clean(&answer["data"].to_string().chars().take(300).collect::<String>()))),
            }
        }
        None
    }

    /// Path and highest version of the group APIs, from `SYNO.API.Info`. Missing: the usual.
    fn api_info(&self) -> HashMap<String, (String, u32)> {
        let body = form(&[("api", "SYNO.API.Info"), ("version", "1"), ("method", "query"),
                          ("query", "SYNO.Core.User,SYNO.Core.User.Group,SYNO.Core.Group.Member")]);
        let mut out = HashMap::new();
        if let Ok(a) = self.post("/webapi/query.cgi", &body) {
            for (name, v) in a["data"].as_object().into_iter().flatten() {
                if let Some(path) = v["path"].as_str().filter(|p| !p.contains(['/', '?', ' '])) {
                    out.insert(name.clone(), (path.to_string(), v["maxVersion"].as_u64().unwrap_or(1) as u32));
                }
            }
        }
        out
    }

    /// Opens the TLS connection and accepts the certificate only if it is the remembered one.
    fn connect(&self) -> Result<StreamOwned<ClientConnection, TcpStream>, DsmError> {
        let unreachable = |e: &dyn std::fmt::Display| DsmError::Unreachable(format!("{}: {e}", self.address()));
        let expected = self.pinned.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let provider = provider();
        let verifier = Arc::new(Pinned { provider: provider.clone(), expected: expected.clone(), seen: Mutex::new(None) });
        let config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions().map_err(|e| unreachable(&e))?
            .dangerous().with_custom_certificate_verifier(verifier.clone()).with_no_client_auth();
        let name = ServerName::try_from(self.host.clone()).map_err(|e| unreachable(&e))?;
        let mut conn = ClientConnection::new(Arc::new(config), name).map_err(|e| unreachable(&e))?;
        let addr = (self.host.as_str(), self.port).to_socket_addrs().map_err(|e| unreachable(&e))?
            .next().ok_or_else(|| unreachable(&"the name has no address"))?;
        let mut tcp = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).map_err(|e| unreachable(&e))?;
        tcp.set_read_timeout(Some(READ_TIMEOUT)).and_then(|_| tcp.set_write_timeout(Some(READ_TIMEOUT))).map_err(|e| unreachable(&e))?;
        while conn.is_handshaking() {
            if let Err(e) = conn.complete_io(&mut tcp) {
                let seen = verifier.seen.lock().unwrap_or_else(|e| e.into_inner()).clone();
                return Err(match (expected, seen) {
                    (Some(old), Some(new)) if old != new => DsmError::CertChanged { old, new },
                    _ => unreachable(&format!("TLS handshake failed: {e}")),
                });
            }
        }
        if expected.is_none() {
            if let Some(fp) = verifier.seen.lock().unwrap_or_else(|e| e.into_inner()).clone() { self.remember(&fp); }
        }
        Ok(StreamOwned::new(conn, tcp))
    }

    /// The first certificate seen is trusted from now on (trust on first use).
    fn remember(&self, fp: &str) {
        let mut pinned = self.pinned.lock().unwrap_or_else(|e| e.into_inner());
        if pinned.is_some() { return; }
        *pinned = Some(fp.to_string());
        let kept = match &self.cert_file {
            Some(f) => match std::fs::write(f, format!("{fp}\n")) {
                Ok(()) => format!("kept in {}", f.display()),
                Err(e) => format!("could not be kept in {}: {e}; it holds only until the next start", f.display()),
            },
            None => "it holds only until the next start (no data folder)".to_string(),
        };
        crate::log::info(&format!("DSM certificate sha256 {fp} trusted at first contact, {kept}"));
    }

    fn post(&self, path: &str, body: &str) -> Result<Value, DsmError> {
        let unreachable = |e: &dyn std::fmt::Display| DsmError::Unreachable(format!("{}: {e}", self.address()));
        let mut s = self.connect()?;
        // HTTP/1.0: the answer is not chunked and the connection ends with it.
        let req = format!("POST {path} HTTP/1.0\r\nHost: {}:{}\r\nContent-Type: application/x-www-form-urlencoded\r\n\
                           Content-Length: {}\r\n\r\n{body}", self.host, self.port, body.len());
        s.write_all(req.as_bytes()).map_err(|e| unreachable(&e))?;
        let mut raw = Vec::new();
        // A server that closes without the TLS close notice ends the read with UnexpectedEof;
        // what came before is the answer.
        match (&mut s).take(MAX_ANSWER).read_to_end(&mut raw) {
            Err(e) if e.kind() != std::io::ErrorKind::UnexpectedEof => return Err(unreachable(&e)),
            _ => {}
        }
        let split = raw.windows(4).position(|w| w == b"\r\n\r\n").ok_or_else(|| unreachable(&"no HTTP answer"))?;
        if !(raw.starts_with(b"HTTP/1.0 200") || raw.starts_with(b"HTTP/1.1 200")) {
            let line = String::from_utf8_lossy(raw.split(|&b| b == b'\r').next().unwrap_or(&[])).into_owned();
            return Err(unreachable(&format!("answered \"{line}\"")));
        }
        serde_json::from_slice(&raw[split + 4..]).map_err(|_| unreachable(&"the answer is not JSON (is this the DSM web port?)"))
    }
}

impl DsmError {
    /// A line for the log.
    pub fn message(&self, dsm: &Dsm) -> String {
        match self {
            DsmError::CertChanged { old, new } => format!(
                "the certificate of DSM changed (remembered {old}, now {new}). If that is expected, release the new one: \
                 delete the file dsm-cert.sha256 in the data folder, or set IX_DSM_CERT_SHA256={new}, and restart{}",
                dsm.cert_file.as_ref().map_or(String::new(), |f| format!(" ({})", f.display()))),
            DsmError::Unreachable(e) => format!("DSM could not be asked: {e}"),
            DsmError::BadLogin => "wrong login".into(),
            DsmError::OtpRequired => "two-step verification code needed".into(),
            DsmError::OtpWrong => "two-step verification code wrong".into(),
            DsmError::Blocked => "DSM blocked the address of this server".into(),
            DsmError::NotInGroup => "not in the group".into(),
            DsmError::GroupUnknown => "the groups could not be read".into(),
        }
    }
}

/// What DSM's error code of the login API means.
fn refusal(code: i64) -> String {
    let why = match code {
        400 => "no such account or wrong password",
        401 => "account disabled",
        402 => "permission denied",
        403 => "two-step verification code needed",
        404 => "two-step verification code wrong",
        406 => "two-step verification is enforced but not set up",
        407 => "IP address blocked by DSM",
        _ => "unknown reason",
    };
    format!("code {code}, {why}")
}

/// An account or group name for the log: no control characters, not too long.
pub fn clean(s: &str) -> String {
    s.chars().take(64).map(|c| if c.is_control() { '?' } else { c }).collect()
}

fn name_is(v: &Value, wanted: &str) -> bool {
    v.as_str().or_else(|| v["name"].as_str()).is_some_and(|n| n.eq_ignore_ascii_case(wanted))
}

fn names(list: &[Value]) -> String {
    let n: Vec<&str> = list.iter().filter_map(|v| v.as_str().or_else(|| v["name"].as_str())).collect();
    format!("{}", if n.is_empty() { "none listed".to_string() } else { n.join(", ") })
}

/// `SYNO.Core.User get` with `additional=["groups"]`: `data.users[0].groups`.
fn in_user_groups(data: &Value, group: &str) -> Option<(bool, String)> {
    let groups = data["users"].as_array()?.first()?["groups"].as_array()?;
    Some((groups.iter().any(|g| name_is(g, group)), format!("groups: {}", names(groups))))
}

/// `SYNO.Core.User.Group get`: `data.groups`, each with a name and perhaps `is_member`.
fn in_group_list(data: &Value, group: &str) -> Option<(bool, String)> {
    let groups = data["groups"].as_array()?;
    Some((groups.iter().any(|g| name_is(g, group) && g["is_member"].as_bool().unwrap_or(true)), format!("groups: {}", names(groups))))
}

/// `SYNO.Core.Group.Member list` with `ingroup=true`: `data.users`, the members of the group.
fn in_member_list(data: &Value, user: &str) -> Option<(bool, String)> {
    let users = data["users"].as_array()?;
    Some((users.iter().any(|u| name_is(u, user)), format!("{} members listed", users.len())))
}

fn form(fields: &[(&str, &str)]) -> String {
    let mut out = String::new();
    for (i, (k, v)) in fields.iter().enumerate() {
        if i > 0 { out.push('&'); }
        out.push_str(k);
        out.push('=');
        for b in v.bytes() {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { out.push(b as char); } else { out.push_str(&format!("%{b:02X}")); }
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use rustls::pki_types::PrivateKeyDer;
    use rustls::{ServerConfig, ServerConnection};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    /// What the fake DSM does.
    #[derive(Clone)]
    pub(crate) struct Script {
        /// The way of reading the groups that works (0..3); the others answer error 119.
        pub way: Option<usize>,
        /// The groups every account is in.
        pub groups: Vec<&'static str>,
        /// The group calls answer only for a login with this session name (error 119 otherwise).
        pub group_session: Option<&'static str>,
    }

    impl Default for Script {
        fn default() -> Self { Script { way: Some(0), groups: vec!["users", "administrators"], group_session: None } }
    }

    pub(crate) struct Fake {
        pub url: String,
        /// Logins DSM saw (the calls of `SYNO.API.Auth login`).
        pub logins: Arc<AtomicUsize>,
        /// Every request as "api method" in order.
        pub calls: Arc<Mutex<Vec<String>>>,
        pub der: Vec<u8>,
    }

    pub(crate) fn new_cert() -> (CertificateDer<'static>, Vec<u8>) {
        let key = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
        (key.cert.der().clone(), key.signing_key.serialize_der())
    }

    fn read_request(s: &mut impl Read) -> Option<String> {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buf[..p]).to_ascii_lowercase();
                let len = head.split("content-length:").nth(1).and_then(|r| r.split("\r\n").next()).and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0);
                if buf.len() >= p + 4 + len { return Some(String::from_utf8_lossy(&buf[p + 4..p + 4 + len]).into_owned()); }
            }
            let n = s.read(&mut chunk).ok()?;
            if n == 0 { return None; }
            buf.extend_from_slice(&chunk[..n]);
        }
    }

    /// A DSM over TLS with the given certificate. Accepts the password "right pw&x" for any
    /// account except `blocked` (407); `otp` needs the code 123456 (403 without, 404 wrong).
    pub(crate) fn fake_dsm(script: Script) -> Fake { fake_dsm_with(script, new_cert()) }

    pub(crate) fn fake_dsm_with(script: Script, (cert, key): (CertificateDer<'static>, Vec<u8>)) -> Fake {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("https://{}", listener.local_addr().unwrap());
        let (logins, calls) = (Arc::new(AtomicUsize::new(0)), Arc::new(Mutex::new(Vec::new())));
        let (count, log) = (logins.clone(), calls.clone());
        let der = cert.as_ref().to_vec();
        let config = Arc::new(ServerConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions().unwrap().with_no_client_auth()
            .with_single_cert(vec![cert], PrivateKeyDer::try_from(key).unwrap()).unwrap());
        std::thread::spawn(move || {
            for tcp in listener.incoming().flatten() {
                let Ok(conn) = ServerConnection::new(config.clone()) else { continue };
                let mut s = StreamOwned::new(conn, tcp);
                let Some(body) = read_request(&mut s) else { continue };
                let f: HashMap<String, String> = body.split('&').filter_map(|p| p.split_once('='))
                    .map(|(k, v)| (crate::http::percent_decode(k), crate::http::percent_decode(v))).collect();
                let get = |k: &str| f.get(k).map(String::as_str).unwrap_or("");
                log.lock().unwrap().push(format!("{} {}", get("api"), get("method")));
                let fail = |code: i64| format!(r#"{{"error":{{"code":{code}}},"success":false}}"#);
                let (session, account) = get("_sid").split_once(':').map_or(("", String::new()), |(s, a)| (s, a.to_string()));
                let reply = match (get("api"), get("method")) {
                    ("SYNO.API.Auth", "login") => {
                        count.fetch_add(1, SeqCst);
                        let user = get("account");
                        if user == "blocked" { fail(407) }
                        else if get("passwd") != "right pw&x" { fail(400) }
                        else if user == "otp" && get("otp_code").is_empty() { fail(403) }
                        else if user == "otp" && get("otp_code") != "123456" { fail(404) }
                        else { format!(r#"{{"data":{{"sid":"{}:{user}"}},"success":true}}"#, get("session")) }
                    }
                    ("SYNO.API.Auth", "logout") => r#"{"success":true}"#.to_string(),
                    ("SYNO.API.Info", _) => r#"{"success":true,"data":{"SYNO.Core.User":{"path":"entry.cgi","maxVersion":1}}}"#.to_string(),
                    (api, _) => {
                        let way = ["SYNO.Core.User", "SYNO.Core.User.Group", "SYNO.Core.Group.Member"].iter().position(|a| *a == api);
                        match (way, script.way) {
                            (Some(w), Some(ok)) if w == ok && script.group_session.map_or(true, |g| g == session) => match w {
                                0 => serde_json::json!({"success":true,"data":{"users":[{"name":account,"groups":script.groups}]}}).to_string(),
                                1 => serde_json::json!({"success":true,"data":{"groups":script.groups.iter().map(|g| serde_json::json!({"name":g})).collect::<Vec<_>>()}}).to_string(),
                                _ => {
                                    let members = if script.groups.contains(&get("group")) { vec![serde_json::json!({"name":account})] } else { vec![] };
                                    serde_json::json!({"success":true,"data":{"users":members}}).to_string()
                                }
                            },
                            _ => fail(119),
                        }
                    }
                };
                let _ = write!(s, "HTTP/1.0 200 OK\r\nContent-Type: application/json\r\n\r\n{reply}");
                s.conn.send_close_notify();
                let _ = s.flush();
            }
        });
        Fake { url, logins, calls, der }
    }

    pub(crate) fn dsm_for(f: &Fake, group: &str) -> Dsm { Dsm::new(&f.url, group, None, None).unwrap() }

    #[test]
    fn reads_the_settings() {
        assert!(Dsm::new("https://nas.example.de:5001", "administrators", None, None).is_ok());
        assert_eq!(Dsm::new("https://nas.example.de/", "g", None, None).unwrap().port, 5001);
        assert_eq!(Dsm::new("https://nas:5001", "g", None, None).unwrap().address(), "nas:5001");
        for bad in ["http://nas:5000", "nas:5001", "https://", "https://nas:port", "https://nas/x", "https://u@nas"] {
            assert!(Dsm::new(bad, "g", None, None).is_err(), "{bad}");
        }
        assert!(Dsm::new("https://nas", " ", None, None).is_err());
        let fp = "AB".repeat(32);
        assert!(Dsm::new("https://nas", "g", None, Some(&fp)).is_ok());
        assert!(Dsm::new("https://nas", "g", None, Some("abc")).is_err());
        assert_eq!(normalize_fingerprint(&["AB"; 32].join(":")).unwrap(), "ab".repeat(32));
    }

    #[test]
    fn encodes_forms() {
        assert_eq!(form(&[("a", "x y"), ("b", "p&w=%")]), "a=x%20y&b=p%26w%3D%25");
    }

    #[test]
    fn logs_in_and_checks_the_group_by_each_of_the_three_ways() {
        for way in 0..3 {
            let f = fake_dsm(Script { way: Some(way), ..Script::default() });
            let dsm = dsm_for(&f, "administrators");
            assert_eq!(dsm.login("alice", "right pw&x", None), Ok(()), "way {way}");
            assert_eq!(dsm.login("alice", "wrong", None), Err(DsmError::BadLogin), "way {way}");
            assert_eq!(dsm_for(&f, "photographers").login("alice", "right pw&x", None), Err(DsmError::NotInGroup), "way {way}");
            // The way that worked is tried first the next time (and the others are not needed).
            assert_eq!(*dsm.way.lock().unwrap(), Some(way));
        }
    }

    #[test]
    fn remembers_the_way_and_logs_out() {
        let f = fake_dsm(Script { way: Some(2), ..Script::default() });
        let dsm = dsm_for(&f, "administrators");
        dsm.login("alice", "right pw&x", None).unwrap();
        f.calls.lock().unwrap().clear();
        dsm.login("alice", "right pw&x", None).unwrap();
        let calls = f.calls.lock().unwrap().clone();
        assert_eq!(calls, ["SYNO.API.Auth login", "SYNO.API.Info query", "SYNO.Core.Group.Member list", "SYNO.API.Auth logout"]);
    }

    #[test]
    fn refuses_when_no_way_tells_the_groups() {
        let f = fake_dsm(Script { way: None, ..Script::default() });
        let dsm = dsm_for(&f, "administrators");
        assert_eq!(dsm.login("alice", "right pw&x", None), Err(DsmError::GroupUnknown));
        // Both sessions were tried, each logged out again.
        assert_eq!(f.logins.load(SeqCst), 2);
        assert_eq!(f.calls.lock().unwrap().iter().filter(|c| *c == "SYNO.API.Auth logout").count(), 2);
    }

    #[test]
    fn falls_back_to_the_second_session_name() {
        let f = fake_dsm(Script { group_session: Some("InventoryX"), ..Script::default() });
        assert_eq!(dsm_for(&f, "administrators").login("alice", "right pw&x", None), Ok(()));
        assert_eq!(f.logins.load(SeqCst), 2, "the first login (Core) told nothing about the groups");
        let f = fake_dsm(Script { group_session: Some("Core"), ..Script::default() });
        assert_eq!(dsm_for(&f, "administrators").login("alice", "right pw&x", None), Ok(()));
        assert_eq!(f.logins.load(SeqCst), 1);
    }

    #[test]
    fn two_step_blocked_and_unreachable() {
        let f = fake_dsm(Script::default());
        let dsm = dsm_for(&f, "administrators");
        assert_eq!(dsm.login("otp", "right pw&x", None), Err(DsmError::OtpRequired));
        assert_eq!(dsm.login("otp", "right pw&x", Some("000000")), Err(DsmError::OtpWrong));
        assert_eq!(dsm.login("otp", "right pw&x", Some("123456")), Ok(()));
        assert_eq!(dsm.login("blocked", "right pw&x", None), Err(DsmError::Blocked));
        let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let gone = Dsm::new(&format!("https://{free}"), "g", None, None).unwrap();
        assert!(matches!(gone.login("alice", "x", None), Err(DsmError::Unreachable(_))));
    }

    #[test]
    fn checks_a_password_again_without_the_group() {
        let f = fake_dsm(Script { way: None, ..Script::default() });
        let dsm = dsm_for(&f, "administrators");
        assert_eq!(dsm.check_password("alice", "right pw&x"), Ok(()));
        assert_eq!(dsm.check_password("alice", "wrong"), Err(DsmError::BadLogin));
        assert_eq!(dsm.check_password("otp", "right pw&x"), Ok(()), "403 means the password was right");
        assert!(!f.calls.lock().unwrap().iter().any(|c| c.starts_with("SYNO.Core")));
    }

    fn temp_file(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ix-dsm-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("dsm-cert.sha256")
    }

    #[test]
    fn trusts_the_first_certificate_and_refuses_another() {
        let file = temp_file("pin");
        let first = fake_dsm(Script::default());
        let dsm = Dsm::new(&first.url, "administrators", Some(file.clone()), None).unwrap();
        assert_eq!(dsm.login("alice", "right pw&x", None), Ok(()));
        let stored = std::fs::read_to_string(&file).unwrap();
        assert_eq!(stored.trim(), fingerprint(&first.der));
        // After a restart the stored fingerprint is read again and still accepted.
        assert_eq!(Dsm::new(&first.url, "administrators", Some(file.clone()), None).unwrap().login("alice", "right pw&x", None), Ok(()));
        // Another certificate (here: another server under the same name) is refused.
        let other = fake_dsm(Script::default());
        let moved = Dsm::new(&other.url, "administrators", Some(file.clone()), None).unwrap();
        match moved.login("alice", "right pw&x", None) {
            Err(DsmError::CertChanged { old, new }) => assert_eq!((old, new), (fingerprint(&first.der), fingerprint(&other.der))),
            r => panic!("{r:?}"),
        }
        assert_eq!(other.logins.load(SeqCst), 0, "no password was sent");
        assert!(moved.describe().contains(&fingerprint(&first.der)));
        // Releasing it by hand.
        let hand = Dsm::new(&other.url, "administrators", None, Some(&fingerprint(&other.der).to_uppercase())).unwrap();
        assert_eq!(hand.login("alice", "right pw&x", None), Ok(()));
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn a_fingerprint_set_by_hand_is_never_replaced() {
        let f = fake_dsm(Script::default());
        let file = temp_file("fixed");
        let dsm = Dsm::new(&f.url, "administrators", Some(file.clone()), Some(&"0".repeat(64))).unwrap();
        assert!(matches!(dsm.login("alice", "right pw&x", None), Err(DsmError::CertChanged { .. })));
        assert!(!file.exists());
        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn parses_the_answers_of_the_group_calls() {
        let v = |s: &str| serde_json::from_str::<Value>(s).unwrap();
        assert_eq!(in_user_groups(&v(r#"{"users":[{"groups":["users",{"name":"Administrators"}]}]}"#), "administrators").map(|r| r.0), Some(true));
        assert_eq!(in_user_groups(&v(r#"{"users":[{"groups":[]}]}"#), "administrators").map(|r| r.0), Some(false));
        assert_eq!(in_user_groups(&v(r#"{"users":[{"name":"x"}]}"#), "administrators"), None);
        assert_eq!(in_group_list(&v(r#"{"groups":[{"name":"administrators","is_member":false}]}"#), "administrators").map(|r| r.0), Some(false));
        assert_eq!(in_group_list(&v(r#"{"groups":[{"name":"administrators"}]}"#), "administrators").map(|r| r.0), Some(true));
        assert_eq!(in_member_list(&v(r#"{"users":[{"name":"Alice"}]}"#), "alice").map(|r| r.0), Some(true));
        assert_eq!(in_member_list(&v(r#"{"users":[]}"#), "alice").map(|r| r.0), Some(false));
        assert_eq!(in_member_list(&v("{}"), "alice"), None);
    }
}

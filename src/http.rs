// InventoryX — a minimal HTTP/1.1 server over TCP.
// One request per connection.
// On TCP (Synology container) the login is a session cookie: the server only looks up who
// the cookie belongs to (`Request::user`), the routes decide what needs it (api.rs).
// GPL-3.0-or-later.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::Arc;

use crate::auth::{self, Auth};

pub struct Request {
    pub method: String,
    pub path: String,
    pub query: HashMap<String, String>,
    pub body: Vec<u8>,
    /// The `Cookie` header.
    pub cookie: String,
    /// The request came over HTTPS (the reverse proxy says so in X-Forwarded-Proto). Only for
    /// the `Secure` flag of the cookie, never for a decision about access.
    pub https: bool,
    /// The user of a valid session cookie.
    pub user: Option<String>,
}

impl Request {
    pub fn q(&self, key: &str) -> &str { self.query.get(key).map(String::as_str).unwrap_or("") }
    pub fn q_u32(&self, key: &str) -> Option<u32> { self.q(key).parse().ok() }
    pub fn q_flag(&self, key: &str) -> bool { matches!(self.q(key), "1" | "true") }
}

pub struct Response {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
    /// More header lines, such as `Set-Cookie`.
    pub headers: Vec<(&'static str, String)>,
}

impl Response {
    pub fn json(v: serde_json::Value) -> Self {
        Response { status: 200, content_type: "application/json", body: v.to_string().into_bytes(), headers: Vec::new() }
    }
    pub fn error(status: u16, message: &str) -> Self {
        Response { status, content_type: "application/json",
                   body: serde_json::json!({ "error": message }).to_string().into_bytes(), headers: Vec::new() }
    }
    /// An error with a stable `code` the page translates.
    pub fn coded(status: u16, code: &str, message: &str) -> Self {
        Response { status, content_type: "application/json",
                   body: serde_json::json!({ "error": message, "code": code }).to_string().into_bytes(), headers: Vec::new() }
    }
}

pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => { out.push(b' '); i += 1; }
            b'%' => {
                let hex = b.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok())
                    .and_then(|h| u8::from_str_radix(h, 16).ok());
                match hex {
                    Some(v) => { out.push(v); i += 3; }
                    None => { out.push(b'%'); i += 1; }
                }
            }
            c => { out.push(c); i += 1; }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Splits a request target into path and decoded query parameters.
pub fn parse_target(target: &str) -> (String, HashMap<String, String>) {
    let (path, qs) = target.split_once('?').unwrap_or((target, ""));
    let mut query = HashMap::new();
    for pair in qs.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        query.insert(percent_decode(k), percent_decode(v));
    }
    (percent_decode(&path.replace('+', "%2B")), query)
}

/// The name in a Host header or Origin authority, without the port.
fn host_name(host: &str) -> &str {
    match host.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(""),
        None => host.split(':').next().unwrap_or(""),
    }
}

/// Whether a Host header names this machine. A page on another site that points its own
/// name at 127.0.0.1 (DNS rebinding) sends its own name here and is refused.
pub fn local_host(host: &str) -> bool {
    matches!(host_name(host), "localhost" | "127.0.0.1" | "::1")
}

fn header<'a>(head: &'a str, name: &str) -> &'a str {
    head.split("\r\n").skip(1)
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.trim()).unwrap_or("")
}

/// Settings for a TCP listener. `auth`: the login, required for any non-loopback address
/// unless it is off on purpose.
/// `hosts`: names the server may be reached by (IX_ALLOWED_HOSTS); without them the Host
/// header is only checked when there is no login.
pub struct Access {
    /// Shared with the routes, which log in, and with the delete routes, which ask for the password again.
    pub auth: Option<Arc<Auth>>,
    pub hosts: Option<Vec<String>>,
    /// The login was switched off on purpose (IX_AUTH=off): any address may be listened on.
    pub auth_off: bool,
}

enum HostCheck { Off, Local, List(Vec<String>) }

struct Policy {
    host: HostCheck,
    auth: Option<Arc<Auth>>,
}

impl Policy {
    fn host_allowed(&self, host: &str) -> bool {
        match &self.host {
            HostCheck::Off => true,
            HostCheck::Local => local_host(host),
            HostCheck::List(l) => local_host(host) || self.listed(l, host),
        }
    }

    fn listed(&self, list: &[String], host: &str) -> bool {
        list.iter().any(|h| h.eq_ignore_ascii_case(host_name(host)))
    }

    /// Checks Host and (for POST) Origin on the request head, before the body is read.
    fn check(&self, head: &str, method: &str) -> Result<(), Response> {
        let host = header(head, "host");
        if !self.host_allowed(host) {
            // Say why: a wrong IX_ALLOWED_HOSTS is the usual cause and is otherwise hard to find.
            let msg = format!("Host \"{}\" is not allowed. Add its name to IX_ALLOWED_HOSTS, or leave IX_ALLOWED_HOSTS empty.",
                              host_name(host));
            crate::log::info(&msg);
            return Err(Response::error(400, &msg));
        }
        // A browser sends Origin on every cross-site POST; it must be this site.
        // Other clients send none.
        let origin = header(head, "origin");
        if method == "POST" && !origin.is_empty() {
            let authority = origin.split_once("://").map_or(origin, |(_, a)| a);
            let own = authority.eq_ignore_ascii_case(host)
                || matches!(&self.host, HostCheck::List(l) if self.listed(l, authority));
            if !own { return Err(Response::error(403, "Origin not allowed")); }
        }
        Ok(())
    }
}

fn bad_request() -> Response { Response::error(400, "Bad request") }

/// Parses the request line and headers. Returns method, target and Content-Length.
pub fn parse_head(head: &str) -> Option<(String, String, usize)> {
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let method = first.next()?.to_string();
    let target = first.next()?.to_string();
    if !first.next()?.starts_with("HTTP/") { return None; }
    let mut len = 0;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") { len = v.trim().parse().ok()?; }
        }
    }
    Some((method, target, len))
}

const MAX_HEAD: usize = 64 * 1024;
const MAX_BODY: usize = 1024 * 1024;

#[cfg(test)]
fn read_request(stream: &mut impl Read) -> Option<Request> { read_request_checked(stream, None).ok() }

fn read_request_checked(stream: &mut impl Read, policy: Option<&Policy>) -> Result<Request, Response> {
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(p) = memchr::memmem::find(&buf, b"\r\n\r\n") { break p; }
        if buf.len() > MAX_HEAD { return Err(bad_request()); }
        let n = stream.read(&mut chunk).map_err(|_| bad_request())?;
        if n == 0 { return Err(bad_request()); }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = std::str::from_utf8(&buf[..head_end]).map_err(|_| bad_request())?;
    let (method, target, len) = parse_head(head).ok_or_else(bad_request)?;
    if let Some(p) = policy { p.check(head, &method)?; }
    let (cookie, https) = (header(head, "cookie"), header(head, "x-forwarded-proto").eq_ignore_ascii_case("https"));
    if len > MAX_BODY { return Err(bad_request()); }
    let mut body = buf[head_end + 4..].to_vec();
    while body.len() < len {
        let n = stream.read(&mut chunk).map_err(|_| bad_request())?;
        if n == 0 { return Err(bad_request()); }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(len);
    let (path, query) = parse_target(&target);
    let cookie = cookie.to_string();
    let user = policy.and_then(|p| p.auth.as_ref()).zip(auth::cookie_token(&cookie)).and_then(|(a, t)| a.session(t));
    Ok(Request { method, path, query, body, cookie, https, user })
}

fn handle<S: Read + Write>(mut stream: S, policy: Option<&Policy>, handler: &(dyn Fn(Request) -> Response + Send + Sync)) {
    let resp = match read_request_checked(&mut stream, policy) {
        Ok(req) => handler(req),
        Err(resp) => resp,
    };
    let reason = match resp.status { 200 => "OK", 400 => "Bad Request", 401 => "Unauthorized", 403 => "Forbidden",
                                     404 => "Not Found", 405 => "Method Not Allowed", 409 => "Conflict",
                                     429 => "Too Many Requests", 500 => "Internal Server Error",
                                     503 => "Service Unavailable", _ => "Error" };
    // No WWW-Authenticate: the page has its own login, the browser must not ask by itself.
    let extra: String = resp.headers.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect();
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\n{}Connection: close\r\n\r\n",
        resp.status, reason, resp.content_type, resp.body.len(), extra);
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&resp.body);
    let _ = stream.flush();
}

pub fn serve(addr: String, handler: Arc<dyn Fn(Request) -> Response + Send + Sync>, access: Access) -> std::io::Result<()> {
    fn spawn<S: Read + Write + Send + 'static>(stream: S, policy: Option<Arc<Policy>>,
                                               handler: Arc<dyn Fn(Request) -> Response + Send + Sync>) {
        // Layout recurses once per folder level; give it room.
        let _ = std::thread::Builder::new().stack_size(32 * 1024 * 1024)
            .spawn(move || handle(stream, policy.as_deref(), handler.as_ref()));
    }
    let ip = addr.parse::<std::net::SocketAddr>().map_err(|_| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "--listen needs an address such as 127.0.0.1:7878")
    })?.ip();
    // Without a login only this machine may connect.
    if !ip.is_loopback() && access.auth.is_none() && !access.auth_off {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput,
            "--listen on a non-loopback address needs the login (IX_AUTH=dsm or local), \
             or IX_AUTH=off for a read-only setup"));
    }
    // Without a login the Host header is only checked on loopback; with the login off on
    // purpose the server is meant to be reached by its network name.
    let host = match (access.hosts, access.auth.is_some() || access.auth_off) {
        (Some(list), _) => HostCheck::List(list),
        (None, true) => HostCheck::Off,
        (None, false) => HostCheck::Local,
    };
    let policy = Arc::new(Policy { host, auth: access.auth });
    let l = std::net::TcpListener::bind(&addr)?;
    for s in l.incoming().flatten() { spawn(s, Some(policy.clone()), handler.clone()); }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_target_and_head() {
        let (path, q) = parse_target("/api/search?q=hello%20w%C3%B6rld+x&physical=1&empty");
        assert_eq!(path, "/api/search");
        assert_eq!(q["q"], "hello wörld x");
        assert_eq!(q["physical"], "1");
        assert_eq!(q["empty"], "");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz"), "%zz");
        let (m, t, len) = parse_head("POST /api/scan HTTP/1.1\r\nHost: x\r\ncontent-LENGTH: 12").unwrap();
        assert_eq!((m.as_str(), t.as_str(), len), ("POST", "/api/scan", 12));
        assert!(parse_head("garbage").is_none());
        assert!(local_host("localhost:7878") && local_host("127.0.0.1") && local_host("[::1]:80"));
        assert!(!local_host("evil.example:7878") && !local_host("") && !local_host("127.0.0.1.evil.example"));
    }

    #[test]
    fn reads_body_split_across_reads() {
        let raw = b"POST /api/scan?x=1 HTTP/1.1\r\nContent-Length: 5\r\n\r\nhelloEXTRA";
        let req = read_request(&mut &raw[..]).unwrap();
        assert_eq!(req.body, b"hello");
        assert_eq!(req.q("x"), "1");
        assert!(read_request(&mut &b"GET / HTTP/1.1\r\n"[..]).is_none());
    }

    fn status(raw: &str, policy: &Policy) -> Result<(), u16> {
        read_request_checked(&mut raw.as_bytes(), Some(policy)).map(|_| ()).map_err(|r| r.status)
    }

    fn login_policy(hosts: Option<&[&str]>) -> Policy {
        Policy {
            host: match hosts { Some(l) => HostCheck::List(l.iter().map(|s| s.to_string()).collect()), None => HostCheck::Off },
            auth: Auth::local(Some("alice".into()), Some("s3cret pw".into()), std::time::Duration::from_secs(3600)).ok().map(Arc::new),
        }
    }

    #[test]
    fn local_server_without_login_checks_the_host() {
        let local = Policy { host: HostCheck::Local, auth: None };
        assert_eq!(status("GET /api/status HTTP/1.1\r\nHost: evil.example\r\n\r\n", &local), Err(400));
        assert_eq!(status("GET /api/status HTTP/1.1\r\nhost: localhost:7878\r\n\r\n", &local), Ok(()));
    }

    fn user_of(raw: &str, policy: &Policy) -> Option<String> {
        read_request_checked(&mut raw.as_bytes(), Some(policy)).ok().and_then(|r| r.user)
    }

    #[test]
    fn the_session_cookie_names_the_user() {
        let p = login_policy(None);
        let token = p.auth.as_ref().unwrap().login("alice", "s3cret pw", None).unwrap();
        let get = |cookie: &str| user_of(&format!("GET /api/status HTTP/1.1\r\nHost: nas:5858\r\n{cookie}\r\n"), &p);
        assert_eq!(get(&format!("Cookie: other=1; ix_session={token}\r\n")).as_deref(), Some("alice"));
        // No cookie, a wrong one, and a cookie of the same name sent as another header: nobody.
        assert_eq!(get(""), None);
        assert_eq!(get("Cookie: ix_session=0000\r\n"), None);
        assert_eq!(get(&format!("X-Cookie: ix_session={token}\r\n")), None);
        // Without a login there is no user.
        let none = Policy { host: HostCheck::Off, auth: None };
        assert_eq!(user_of(&format!("GET / HTTP/1.1\r\nHost: nas\r\nCookie: ix_session={token}\r\n\r\n"), &none), None);
        // A request without a session is not refused here: the routes decide what needs one.
        assert_eq!(status("GET /api/status HTTP/1.1\r\nHost: nas:5858\r\n\r\n", &p), Ok(()));
    }

    #[test]
    fn knows_whether_the_proxy_used_https() {
        let p = login_policy(None);
        let https = |h: &str| read_request_checked(&mut format!("GET / HTTP/1.1\r\nHost: nas\r\n{h}\r\n").as_bytes(), Some(&p)).ok().unwrap().https;
        assert!(https("X-Forwarded-Proto: https\r\n") && https("x-forwarded-proto: HTTPS\r\n"));
        assert!(!https("") && !https("X-Forwarded-Proto: http\r\n"));
    }

    #[test]
    fn allowed_hosts_limit_the_host_header() {
        let p = login_policy(Some(&["nas.example", "192.168.1.5"]));
        let get = |host: &str| status(&format!("GET / HTTP/1.1\r\nHost: {host}\r\n\r\n"), &p);
        assert_eq!(get("nas.example"), Ok(()));
        assert_eq!(get("NAS.example:5858"), Ok(()));
        assert_eq!(get("192.168.1.5:5858"), Ok(()));
        assert_eq!(get("localhost:7878"), Ok(()));
        assert_eq!(get("evil.example"), Err(400));
    }

    #[test]
    fn post_from_another_origin_is_refused() {
        let p = login_policy(None);
        let post = |origin: &str| status(
            &format!("POST /api/scan HTTP/1.1\r\nHost: nas:5858\r\n{origin}Content-Length: 0\r\n\r\n"), &p);
        assert_eq!(post(""), Ok(()));
        assert_eq!(post("Origin: http://nas:5858\r\n"), Ok(()));
        assert_eq!(post("Origin: http://evil.example\r\n"), Err(403));
        assert_eq!(post("Origin: null\r\n"), Err(403));
        // Behind a reverse proxy the Host header may be rewritten; the listed public name still passes.
        let proxied = login_policy(Some(&["nas.example", "10.0.0.2"]));
        let raw = "POST /api/scan HTTP/1.1\r\nHost: 10.0.0.2:7878\r\nOrigin: https://nas.example\r\n\r\n";
        assert_eq!(status(raw, &proxied), Ok(()));
        // A GET with a foreign Origin is not a state change.
        let get = "GET / HTTP/1.1\r\nHost: nas:5858\r\nOrigin: http://evil.example\r\n\r\n";
        assert_eq!(status(get, &p), Ok(()));
    }

    #[test]
    fn refuses_a_network_listener_without_login() {
        let handler: Arc<dyn Fn(Request) -> Response + Send + Sync> = Arc::new(|_| Response::json(serde_json::json!({})));
        let err = serve("0.0.0.0:0".into(), handler.clone(), Access { auth: None, hosts: None, auth_off: false }).unwrap_err();
        assert!(err.to_string().contains("IX_AUTH"));
        let err = serve("nas:7878".into(), handler, Access { auth: None, hosts: None, auth_off: false }).unwrap_err();
        assert!(err.to_string().contains("address"));
    }
}

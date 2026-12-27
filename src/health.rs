// InventoryX for Synology — `inventoryx health`: the container's health check. It asks the
// running server on this machine for /api/status, with the login if there is one, so the
// check works without the password being in the container's environment. GPL-3.0-or-later.

use std::io::{Read, Write};
use std::time::Duration;

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

/// The request that is sent; `login` is `user:password` when the login is on.
fn request(login: Option<&str>) -> String {
    let auth = login.map_or(String::new(), |l| format!("Authorization: Basic {}\r\n", base64(l.as_bytes())));
    format!("GET /api/status HTTP/1.1\r\nHost: 127.0.0.1\r\n{auth}Connection: close\r\n\r\n")
}

/// 0 if the server answered 200, otherwise 1.
pub fn run(port: u16) -> i32 {
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let password = var("IX_PASSWORD").or_else(|| {
        var("IX_PASSWORD_FILE").and_then(|p| std::fs::read_to_string(p).ok()).map(|s| s.trim_end_matches(['\r', '\n']).to_string())
    });
    let off = var("IX_AUTH").is_some_and(|v| v.eq_ignore_ascii_case("off"));
    let login = match (var("IX_USER"), password) {
        (Some(u), Some(p)) if !off => Some(format!("{u}:{p}")),
        _ => None,
    };
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut s) = std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(5)) else { return 1 };
    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
    if s.write_all(request(login.as_deref()).as_bytes()).is_err() { return 1; }
    let mut head = [0u8; 32];
    let n = s.read(&mut head).unwrap_or(0);
    i32::from(!head[..n].starts_with(b"HTTP/1.1 200"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_the_login_for_basic_auth() {
        assert_eq!(base64(b"alice:s3cret pw"), "YWxpY2U6czNjcmV0IHB3");
        assert_eq!(base64(b"a"), "YQ==");
        assert_eq!(base64(b"ab"), "YWI=");
        assert!(request(None).contains("Host: 127.0.0.1") && !request(None).contains("Authorization"));
        assert!(request(Some("alice:s3cret pw")).contains("Authorization: Basic YWxpY2U6czNjcmV0IHB3\r\n"));
    }
}

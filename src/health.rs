// InventoryX for Synology — `inventoryx health`: the container's health check. It asks the
// running server on this machine for /api/ping, which needs no login, so the check works
// without any user or password in the container's environment. GPL-3.0-or-later.

use std::io::{Read, Write};
use std::time::Duration;

const REQUEST: &str = "GET /api/ping HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n";

/// 0 if the server answered 200, otherwise 1.
pub fn run(port: u16) -> i32 {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut s) = std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(5)) else { return 1 };
    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
    if s.write_all(REQUEST.as_bytes()).is_err() { return 1; }
    let mut head = [0u8; 32];
    let n = s.read(&mut head).unwrap_or(0);
    i32::from(!healthy(&head[..n]))
}

fn healthy(head: &[u8]) -> bool { head.starts_with(b"HTTP/1.1 200") }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_200_is_healthy() {
        assert!(healthy(b"HTTP/1.1 200 OK"));
        assert!(!healthy(b"HTTP/1.1 401 Unauthorized") && !healthy(b"HTTP/1.1 503") && !healthy(b""));
        assert!(REQUEST.contains("/api/ping") && !REQUEST.contains("Authorization"));
    }
}

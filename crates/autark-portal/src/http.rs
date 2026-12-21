//! A plain-HTTP GET that does not follow redirects, because a redirect is the answer the probe is looking for.

use std::io::{Read, Write};
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use crate::net;

/// How much of an answer is read. The probe's answer is a few bytes; a portal's page is not needed.
const LIMIT: usize = 8192;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub location: Option<String>,
    pub body: Vec<u8>,
}

/// What the request calls itself: a common browser's string, so that the probe says nothing about this machine and a
/// portal that treats unknown agents differently treats it as any browser.
pub const USER_AGENT: &str =
    "Mozilla/5.0 (X11; Linux x86_64; rv:128.0) Gecko/20100101 Firefox/128.0";

/// The request for `path` on `host`. It is HTTP/1.0: the answer is never chunked, and it ends when the connection
/// closes. `Host` is still sent, as portals serve by name.
pub fn request(host: &str, path: &str) -> String {
    format!(
        "GET {path} HTTP/1.0\r\nHost: {host}\r\nUser-Agent: {USER_AGENT}\r\nAccept: */*\r\nConnection: close\r\n\r\n"
    )
}

/// Reads the status line, the `Location` header and the start of the body. `None` if it is not an HTTP answer.
pub fn parse(bytes: &[u8]) -> Option<Response> {
    let end = bytes.windows(4).position(|w| w == b"\r\n\r\n")?;
    // Lossy: a header in some other encoding must not hide the status or the Location.
    let head = String::from_utf8_lossy(&bytes[..end]);
    let mut lines = head.split("\r\n");
    let mut status = lines.next()?.split(' ');
    if !status.next()?.starts_with("HTTP/1.") {
        return None;
    }
    let status: u16 = status.next()?.parse().ok()?;
    let location = lines.find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("location")
            .then(|| value.trim().to_owned())
    });
    Some(Response {
        status,
        location,
        body: bytes[end + 4..].to_vec(),
    })
}

/// `GET path` with `Host: host` from `to`, all within `timeout`.
pub fn fetch(
    to: SocketAddr,
    host: &str,
    path: &str,
    device: Option<&str>,
    timeout: Duration,
) -> Result<Response, String> {
    let deadline = Instant::now() + timeout;
    let mut stream = net::tcp(to, device, timeout).map_err(|err| format!("{to}: {err}"))?;
    stream
        .write_all(request(host, path).as_bytes())
        .map_err(|err| err.to_string())?;
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 2048];
    while bytes.len() < LIMIT {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        stream
            .set_read_timeout(Some(left))
            .map_err(|err| err.to_string())?;
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => bytes.extend_from_slice(&chunk[..n]),
            Err(_) => break,
        }
    }
    parse(&bytes).ok_or_else(|| format!("{to}: not an HTTP answer"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_request_names_the_host_and_does_not_keep_the_connection() {
        let text = request("detect.example", "/success.txt");
        assert!(text.starts_with("GET /success.txt HTTP/1.0\r\nHost: detect.example\r\n"));
        assert!(
            !text.to_lowercase().contains("autark"),
            "the request says nothing about this machine"
        );
        assert!(text.contains("Connection: close"));
        assert!(text.ends_with("\r\n\r\n"));
    }

    #[test]
    fn status_location_and_body_are_read() {
        let ok = parse(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\n\r\nsuccess\n").unwrap();
        assert_eq!(
            (ok.status, ok.location, ok.body),
            (200, None, b"success\n".to_vec())
        );
        let redirect =
            parse(b"HTTP/1.0 302 Found\r\nlocation:  http://login.example/a \r\n\r\n").unwrap();
        assert_eq!(redirect.status, 302);
        assert_eq!(redirect.location.as_deref(), Some("http://login.example/a"));
    }

    #[test]
    fn a_header_in_another_encoding_does_not_hide_the_portal() {
        let answer = b"HTTP/1.1 302 Found\r\nServer: caf\xe9\r\nX-Name: \xff\xfe\r\nLocation: http://login.example/\r\n\r\n";
        let response = parse(answer).unwrap();
        assert_eq!(response.status, 302);
        assert_eq!(response.location.as_deref(), Some("http://login.example/"));
    }

    #[test]
    fn what_is_not_http_is_not_an_answer() {
        assert_eq!(parse(b""), None);
        assert_eq!(parse(b"SSH-2.0-OpenSSH\r\n\r\n"), None);
        assert_eq!(parse(b"HTTP/1.1 abc\r\n\r\n"), None);
        assert_eq!(parse(b"HTTP/1.1 200 OK\r\nno end of head"), None);
    }

    #[test]
    fn fetch_reads_from_a_local_server_and_stops_at_the_limit() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let to = server.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (mut peer, _) = server.accept().unwrap();
            let mut seen = [0u8; 512];
            let n = peer.read(&mut seen).unwrap();
            assert!(String::from_utf8_lossy(&seen[..n]).starts_with("GET /p HTTP/1.0"));
            peer.write_all(b"HTTP/1.1 302 Found\r\nLocation: http://x.example/\r\n\r\n")
                .unwrap();
            let _ = peer.write_all(&vec![b'a'; 100_000]);
        });
        let response = fetch(to, "probe.example", "/p", None, Duration::from_secs(3)).unwrap();
        assert_eq!(response.status, 302);
        assert_eq!(response.location.as_deref(), Some("http://x.example/"));
        assert!(response.body.len() <= LIMIT);
        handle.join().unwrap();
    }
}

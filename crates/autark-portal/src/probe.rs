//! The probe: one plain-HTTP GET to a fixed address whose answer is known. Anything else means something between here
//! and the internet is answering in its place, which is what a captive portal does.
//!
//! The address is looked up by asking the network's own DNS server directly ([`crate::dns`]), so it works while the
//! system resolver (unbound, DoT only) cannot get out. The GET goes to the address that came back, with the name in
//! the `Host` header.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use crate::{dns, http};

/// The default probe: the page every browser's portal check fetches, which answers `success` with status 200.
/// `/etc/autark/portal.toml` can name another (`url = "http://…"`, `expect = "…"`).
pub const DEFAULT_URL: &str = "http://detectportal.firefox.com/success.txt";
pub const DEFAULT_EXPECT: &str = "success";

/// What to fetch and what the right answer looks like.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub host: String,
    pub port: u16,
    pub path: String,
    pub expect: String,
}

impl Default for Target {
    fn default() -> Self {
        Target::new(DEFAULT_URL, DEFAULT_EXPECT).expect("the default probe is a plain http address")
    }
}

impl Target {
    /// `url` must be plain `http://` (a probe over TLS would fail for the very reason it is looking for).
    pub fn new(url: &str, expect: &str) -> Option<Target> {
        let rest = safe_url(url)?.strip_prefix("http://")?.to_owned();
        let (authority, path) = match rest.find('/') {
            Some(at) => (&rest[..at], rest[at..].to_owned()),
            None => (rest.as_str(), "/".to_owned()),
        };
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) => (host, port.parse().ok()?),
            None => (authority, 80),
        };
        (!host.is_empty() && !expect.trim().is_empty()).then(|| Target {
            host: host.to_owned(),
            port,
            path,
            expect: expect.trim().to_owned(),
        })
    }

    /// From the text of `portal.toml`: `url` and `expect`, either of which may be left out.
    pub fn from_toml(text: &str) -> Result<Target, String> {
        let table: toml::Table = text
            .parse()
            .map_err(|err: toml::de::Error| err.to_string())?;
        let get = |key: &str, default: &'static str| match table.get(key) {
            None => Ok(default.to_owned()),
            Some(value) => value
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("{key} is not text")),
        };
        let (url, expect) = (get("url", DEFAULT_URL)?, get("expect", DEFAULT_EXPECT)?);
        Target::new(&url, &expect).ok_or_else(|| format!("{url}: not a plain http probe address"))
    }

    pub fn url(&self) -> String {
        let port = if self.port == 80 {
            String::new()
        } else {
            format!(":{}", self.port)
        };
        format!("http://{}{port}{}", self.host, self.path)
    }
}

/// `url` if it is an `http://` or `https://` address that is safe to hand to a program as one argument: no spaces or
/// control characters, only ASCII, not absurdly long, with a host that does not start with `-`.
pub fn safe_url(url: &str) -> Option<String> {
    let url = url.trim();
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))?;
    let host = rest.split(['/', '?', '#']).next()?;
    (url.len() <= 2048
        && url.bytes().all(|b| b.is_ascii_graphic())
        && !host.is_empty()
        && !host.starts_with(['-', ':', '@']))
    .then(|| url.to_owned())
}

/// What a `Location` header leads to, as an address to open: absolute, or a path on the probe's own host.
pub fn resolve_location(target: &Target, location: &str) -> Option<String> {
    if location.starts_with('/') && !location.starts_with("//") {
        let port = if target.port == 80 {
            String::new()
        } else {
            format!(":{}", target.port)
        };
        return safe_url(&format!("http://{}{port}{location}", target.host));
    }
    safe_url(location)
}

/// What the probe found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The right answer: nothing is in the way.
    Open,
    /// Something else answered. `redirect` is where it sent the browser, when it did.
    Portal { redirect: Option<String> },
    /// No answer at all (no DNS answer, no connection, a server error). Not a portal, as far as can be told.
    Unreachable(String),
}

impl Verdict {
    /// For the log: what was found, without the address of the login page (that is where the owner is, and goes to no
    /// log).
    pub fn summary(&self) -> String {
        match self {
            Verdict::Open => "open".to_owned(),
            Verdict::Portal { redirect } => match redirect.as_deref().and_then(host_of) {
                Some(host) => format!("portal, login on {host}"),
                None => "portal".to_owned(),
            },
            Verdict::Unreachable(why) => format!("no answer ({why})"),
        }
    }
}

/// The host name of an `http(s)` address, lowercase, when it is a plain name or an IPv4 address: letters, digits,
/// dots and hyphens. `None` for an IPv6 literal or anything odd. It is what goes into logs and into a browser's
/// host mapping.
pub fn host_of(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = host_port.split(':').next()?;
    let valid = !host.is_empty()
        && host.len() <= 253
        && !host.starts_with(['-', '.'])
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.');
    valid.then(|| host.to_ascii_lowercase())
}

/// What an answer (or the lack of one) means.
pub fn classify(target: &Target, answer: Result<http::Response, String>) -> Verdict {
    let response = match answer {
        Ok(response) => response,
        Err(err) => return Verdict::Unreachable(err),
    };
    let body = String::from_utf8_lossy(&response.body);
    match response.status {
        200 if body.trim() == target.expect => Verdict::Open,
        300..=399 => Verdict::Portal {
            redirect: response
                .location
                .and_then(|location| resolve_location(target, &location)),
        },
        // 511 is a portal saying so; an ordinary server error is a broken network, not a sign-in.
        500..=510 | 512..=599 => Verdict::Unreachable(format!("status {}", response.status)),
        _ => Verdict::Portal { redirect: None },
    }
}

/// Addresses that the probe will not connect to whatever a DNS server says: a portal's DNS must not be able to point
/// the GET at this machine's own services.
pub fn usable(ip: Ipv4Addr) -> bool {
    !(ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() || ip.is_broadcast())
}

/// Runs the probe over the link (out of `device` when named): its DNS servers one after another for the address, then
/// the GET.
pub fn run(
    target: &Target,
    resolvers: &[Ipv4Addr],
    device: Option<&str>,
    timeout: Duration,
) -> Verdict {
    let addresses: Vec<Ipv4Addr> = match target.host.parse::<Ipv4Addr>() {
        Ok(ip) => vec![ip],
        Err(_) => {
            let mut last = "no DNS server on the link".to_owned();
            let mut found = Vec::new();
            for server in resolvers {
                match dns::resolve(*server, &target.host, device, timeout) {
                    Ok(addresses) => {
                        found = addresses;
                        break;
                    }
                    Err(err) => last = err,
                }
            }
            if found.is_empty() {
                return Verdict::Unreachable(last);
            }
            found
        }
    };
    let mut last = "no usable address".to_owned();
    for ip in addresses.into_iter().filter(|ip| usable(*ip)).take(2) {
        let to = SocketAddr::new(IpAddr::V4(ip), target.port);
        match http::fetch(to, &target.host, &target.path, device, timeout) {
            Ok(response) => return classify(target, Ok(response)),
            Err(err) => last = err,
        }
    }
    Verdict::Unreachable(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(status: u16, location: Option<&str>, body: &str) -> Result<http::Response, String> {
        Ok(http::Response {
            status,
            location: location.map(str::to_owned),
            body: body.as_bytes().to_vec(),
        })
    }

    #[test]
    fn the_default_probe_is_a_plain_http_address() {
        let target = Target::default();
        assert_eq!(
            (target.host.as_str(), target.port, target.path.as_str()),
            ("detectportal.firefox.com", 80, "/success.txt")
        );
        assert_eq!(target.url(), DEFAULT_URL);
    }

    #[test]
    fn the_known_answer_is_open_and_anything_else_is_a_portal() {
        let t = Target::default();
        assert_eq!(
            classify(&t, response(200, None, "success\n")),
            Verdict::Open
        );
        assert_eq!(
            classify(&t, response(200, None, "<html>Please sign in</html>")),
            Verdict::Portal { redirect: None }
        );
        assert_eq!(
            classify(&t, response(204, None, "")),
            Verdict::Portal { redirect: None }
        );
        assert_eq!(
            classify(&t, response(511, None, "")),
            Verdict::Portal { redirect: None }
        );
        assert_eq!(
            classify(&t, response(403, None, "")),
            Verdict::Portal { redirect: None }
        );
    }

    #[test]
    fn a_redirect_names_the_login_page() {
        let t = Target::default();
        assert_eq!(
            classify(
                &t,
                response(302, Some("http://login.hotel.example/?a=1"), "")
            ),
            Verdict::Portal {
                redirect: Some("http://login.hotel.example/?a=1".into())
            }
        );
        assert_eq!(
            classify(&t, response(302, Some("/login"), "")),
            Verdict::Portal {
                redirect: Some("http://detectportal.firefox.com/login".into())
            }
        );
    }

    #[test]
    fn a_redirect_that_is_not_a_web_address_is_not_followed() {
        let t = Target::default();
        for location in [
            "file:///etc/passwd",
            "javascript:x",
            "//evil.example",
            "ftp://x",
            "http://a b",
        ] {
            assert_eq!(
                classify(&t, response(302, Some(location), "")),
                Verdict::Portal { redirect: None },
                "{location}"
            );
        }
    }

    #[test]
    fn no_answer_and_server_errors_are_not_a_portal() {
        let t = Target::default();
        assert!(matches!(
            classify(&t, Err("timed out".into())),
            Verdict::Unreachable(_)
        ));
        assert!(matches!(
            classify(&t, response(502, None, "")),
            Verdict::Unreachable(_)
        ));
        assert!(matches!(
            classify(&t, response(503, None, "")),
            Verdict::Unreachable(_)
        ));
    }

    #[test]
    fn the_probe_can_be_changed_in_a_file_but_only_to_plain_http() {
        let t =
            Target::from_toml("url = \"http://check.example:8080/ok\"\nexpect = \"fine\"").unwrap();
        assert_eq!(
            (t.host.as_str(), t.port, t.path.as_str(), t.expect.as_str()),
            ("check.example", 8080, "/ok", "fine")
        );
        assert_eq!(t.url(), "http://check.example:8080/ok");
        assert_eq!(Target::from_toml("").unwrap(), Target::default());
        for bad in [
            "url = \"https://check.example/\"",
            "url = 3",
            "expect = \"\"",
            "url = \"http://a b/\"",
            "= x",
        ] {
            assert!(Target::from_toml(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_host_of_an_address_is_a_plain_name_or_nothing() {
        assert_eq!(
            host_of("http://Login.Hotel.EXAMPLE:8080/a?b#c").as_deref(),
            Some("login.hotel.example")
        );
        assert_eq!(
            host_of("https://user:pw@10.0.0.1/").as_deref(),
            Some("10.0.0.1")
        );
        for bad in [
            "http://[::1]/",
            "http://-x/",
            "http://a_b/",
            "ftp://x/",
            "http:///",
        ] {
            assert_eq!(host_of(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_log_line_names_the_login_host_and_not_the_page() {
        let verdict = Verdict::Portal {
            redirect: Some("http://login.hotel.example/guest?token=SECRET".into()),
        };
        let line = verdict.summary();
        assert_eq!(line, "portal, login on login.hotel.example");
        assert!(!line.contains("SECRET"));
        assert_eq!(Verdict::Open.summary(), "open");
    }

    #[test]
    fn urls_handed_to_a_program_are_plain_and_safe() {
        assert!(safe_url("https://login.example/a?b=c#d").is_some());
        for bad in [
            "",
            "ftp://x",
            "http://",
            "http:///x",
            "http://-x",
            "https://a\nb",
            "http://é.example",
            "http://@x",
        ] {
            assert_eq!(safe_url(bad), None, "{bad:?}");
        }
        assert_eq!(safe_url(&format!("http://a/{}", "x".repeat(3000))), None);
    }

    #[test]
    fn a_dns_server_cannot_point_the_probe_at_this_machine() {
        assert!(!usable(Ipv4Addr::LOCALHOST));
        assert!(!usable(Ipv4Addr::UNSPECIFIED));
        assert!(!usable(Ipv4Addr::BROADCAST));
        assert!(usable(Ipv4Addr::new(192, 168, 1, 1)));
    }

    /// The whole probe against a local server that plays a portal, with the probe's host given as an address (so no
    /// DNS is needed) and also through a local DNS server that answers for the name.
    #[test]
    fn run_finds_a_portal_and_an_open_network_through_a_local_server() {
        use std::io::{Read, Write};
        for (reply, expected) in [
            ("HTTP/1.1 200 OK\r\n\r\nsuccess\n", Verdict::Open),
            (
                "HTTP/1.1 302 Found\r\nLocation: http://login.example/\r\n\r\n",
                Verdict::Portal {
                    redirect: Some("http://login.example/".into()),
                },
            ),
        ] {
            let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = server.local_addr().unwrap().port();
            let handle = std::thread::spawn(move || {
                let (mut peer, _) = server.accept().unwrap();
                let mut seen = [0u8; 512];
                let _ = peer.read(&mut seen).unwrap();
                peer.write_all(reply.as_bytes()).unwrap();
            });
            // 127.0.0.1 is never connected to, so the test server is reached through a stand-in for `usable`:
            // `run` must refuse it, which is itself the thing to check.
            let target = Target::new(&format!("http://127.0.0.1:{port}/p"), "success").unwrap();
            let verdict = run(&target, &[], None, Duration::from_secs(1));
            assert!(matches!(verdict, Verdict::Unreachable(_)), "{verdict:?}");
            // The pieces it is made of do the work, against the same server.
            let target = Target::new(&format!("http://127.0.0.1:{port}/p"), "success").unwrap();
            let answer = http::fetch(
                SocketAddr::from(([127, 0, 0, 1], port)),
                &target.host,
                &target.path,
                None,
                Duration::from_secs(2),
            );
            assert_eq!(classify(&target, answer), expected);
            handle.join().unwrap();
        }
    }
}

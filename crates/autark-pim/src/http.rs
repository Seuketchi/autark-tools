//! A small HTTP/1.1 client for WebDAV. The usual HTTP libraries refuse `PROPFIND` and `REPORT`, so this speaks
//! the protocol itself over `tls`: one request per connection (`Connection: close`), bodies by length, by chunks
//! or until the server closes, and redirects followed with the same method and body.

use std::io::{Read, Write};

use crate::tls;

#[derive(Debug)]
pub struct Response {
    pub status: u16,
    /// Header names in lower case.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn header(&self, name: &str) -> &str {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
            .unwrap_or_default()
    }
}

/// The most read for one answer.
const LIMIT: usize = 32 * 1024 * 1024;
const REDIRECTS: usize = 5;

struct Url {
    secure: bool,
    host: String,
    port: u16,
    target: String,
}

fn parse(url: &str) -> Result<Url, String> {
    // A server names some of these. One with a line break would add lines of its own to the request.
    if url.contains(|c: char| c.is_control() || c == ' ') {
        return Err("an address with a space or a control character in it isn't used".to_owned());
    }
    // One typed with a name and password in it is not repeated, which would put the password on screen.
    let shown = if url.contains('@') {
        "that address"
    } else {
        url
    };
    let (secure, rest) = match url.split_once("://") {
        Some(("https", rest)) => (true, rest),
        Some(("http", rest)) => (false, rest),
        _ => return Err(format!("{shown}: not an http or https address")),
    };
    let (authority, target) = rest.find('/').map_or((rest, "/".to_owned()), |at| {
        (&rest[..at], rest[at..].to_owned())
    });
    if authority.contains('@') || authority.is_empty() {
        return Err(format!("{shown}: that isn't an address to connect to"));
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (
            host.to_owned(),
            port.parse().map_err(|_| format!("{shown}: bad port"))?,
        ),
        None => (authority.to_owned(), if secure { 443 } else { 80 }),
    };
    Ok(Url {
        secure,
        host,
        port,
        target,
    })
}

impl Url {
    /// `scheme://host`, with the port when it isn't the scheme's own.
    fn origin(&self) -> String {
        let (scheme, usual) = if self.secure {
            ("https", 443)
        } else {
            ("http", 80)
        };
        if self.port == usual {
            format!("{scheme}://{}", self.host)
        } else {
            format!("{scheme}://{}:{}", self.host, self.port)
        }
    }
}

/// What a refusal to send says of the address it names: nothing was sent there.
pub const REFUSED: &str = " isn't the server this account signs in to";

/// Whether an error is a refusal to send, so nothing was changed on any server.
pub fn is_refused(message: &str) -> bool {
    message.contains(REFUSED)
}

/// The `scheme://host` a refusal to send names, if `message` is one.
pub fn refused_to(message: &str) -> Option<&str> {
    let (before, _) = message.split_once(REFUSED)?;
    before.rsplit(' ').next()
}

/// Whether `host` is where a provider keeps an account that signed in at `server`. One such move is seen in
/// practice (Mozilla bug 1854779): iCloud sends `contacts.icloud.com` on to a numbered host, such as
/// `p34-contacts.icloud.com`, and its `.com.cn` service in mainland China is taken to do the same. Google's CardDAV stays on `www.googleapis.com`, and no other provider is known to move.
fn providers_own(server: &str, host: &str) -> bool {
    ["contacts.icloud.com", "contacts.icloud.com.cn"]
        .iter()
        .any(|service| {
            server.eq_ignore_ascii_case(service)
                && host
                    .to_ascii_lowercase()
                    .strip_suffix(service)
                    .and_then(|rest| rest.strip_prefix('p')?.strip_suffix('-'))
                    .is_some_and(|number| {
                        !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
                    })
        })
}

/// An account's password or token goes to the server it signed in to (the same scheme, host and port) and to
/// its provider's own other host (see [`providers_own`]), whatever a redirect or a reply names. Anywhere else is refused, as is `http` for
/// an account signed in over `https`.
fn may_send(server: &str, url: &str) -> Result<(), String> {
    let (home, to) = (parse(server)?, parse(url)?);
    let own = home.host.eq_ignore_ascii_case(&to.host)
        || (to.secure && providers_own(&home.host, &to.host));
    if own && home.secure == to.secure && home.port == to.port {
        return Ok(());
    }
    Err(format!(
        "{}{REFUSED} ({}), so your sign-in was not sent there",
        to.origin(),
        home.origin()
    ))
}

/// Sends the request, with whatever `headers` sign it in, and returns the final answer. It goes to `server`, the
/// account's own (see [`may_send`]): so does each redirect, or it is not followed.
pub fn request(
    server: &str,
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> Result<Response, String> {
    let mut url = url.to_owned();
    for _ in 0..=REDIRECTS {
        may_send(server, &url)?;
        let response = once(method, &url, headers, body)?;
        if matches!(response.status, 301 | 302 | 307 | 308)
            && !response.header("location").is_empty()
        {
            url = crate::dav::absolute(&url, response.header("location"));
            continue;
        }
        return Ok(response);
    }
    Err(format!("{url}: too many redirects"))
}

fn once(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> Result<Response, String> {
    let target = parse(url)?;
    let mut head = format!(
        "{method} {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nUser-Agent: autark-pim\r\nContent-Length: {}\r\n",
        target.target,
        target.host,
        body.len()
    );
    for (name, value) in headers {
        if name.contains(['\r', '\n']) || value.contains(['\r', '\n']) {
            return Err("a header has a line break in it".to_owned());
        }
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    let mut raw = Vec::new();
    let mut talk = |stream: &mut dyn ReadWrite| -> Result<(), String> {
        stream
            .write_all(head.as_bytes())
            .and_then(|()| stream.write_all(body))
            .and_then(|()| stream.flush())
            .map_err(|err| format!("{url}: {err}"))?;
        let mut limited = stream.take_reader(LIMIT as u64);
        match limited.read_to_end(&mut raw) {
            Ok(_) => Ok(()),
            // A server that closes without TLS's goodbye has still sent its answer.
            Err(err) if !raw.is_empty() && err.kind() == std::io::ErrorKind::UnexpectedEof => {
                Ok(())
            }
            Err(err) => Err(format!("{url}: {err}")),
        }
    };
    if target.secure {
        let mut stream = tls::connect(&target.host, target.port)?;
        talk(&mut stream)?;
    } else {
        // Plain HTTP is only for a server on this machine.
        if !matches!(target.host.as_str(), "localhost" | "127.0.0.1" | "::1") {
            return Err(format!("{url}: only https servers are used"));
        }
        let mut stream = tls::tcp(&target.host, target.port)?;
        talk(&mut stream)?;
    }
    read_response(&raw, url)
}

/// A stream that can be written, and read through a size limit.
trait ReadWrite: Write {
    fn take_reader(&mut self, limit: u64) -> Box<dyn Read + '_>;
}

impl<T: Read + Write> ReadWrite for T {
    fn take_reader(&mut self, limit: u64) -> Box<dyn Read + '_> {
        Box::new(Read::take(self, limit))
    }
}

fn read_response(raw: &[u8], url: &str) -> Result<Response, String> {
    let end = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| format!("{url}: the server's answer was cut short"))?;
    let head = String::from_utf8_lossy(&raw[..end]).into_owned();
    let mut lines = head.lines();
    let status: u16 = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| format!("{url}: the server's answer isn't HTTP"))?;
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_owned()))
        .collect();
    let rest = &raw[end + 4..];
    let find = |name: &str| {
        headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    };
    let body = if find("transfer-encoding")
        .is_some_and(|value| value.to_ascii_lowercase().contains("chunked"))
    {
        dechunk(rest).ok_or_else(|| format!("{url}: the server's answer was cut short"))?
    } else if let Some(length) =
        find("content-length").and_then(|value| value.parse::<usize>().ok())
    {
        rest.get(..length)
            .ok_or_else(|| format!("{url}: the server's answer was cut short"))?
            .to_vec()
    } else {
        rest.to_vec()
    };
    Ok(Response {
        status,
        headers,
        body,
    })
}

fn dechunk(mut data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let line_end = data.windows(2).position(|pair| pair == b"\r\n")?;
        let size_text = String::from_utf8_lossy(&data[..line_end]);
        let size = usize::from_str_radix(size_text.split(';').next()?.trim(), 16).ok()?;
        data = &data[line_end + 2..];
        if size == 0 {
            return Some(out);
        }
        out.extend_from_slice(data.get(..size)?);
        data = data.get(size + 2..)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_by_length_by_chunks_and_until_close() {
        let by_length = read_response(
            b"HTTP/1.1 207 Multi\r\nETag: \"x\"\r\nContent-Length: 5\r\n\r\nhelloEXTRA",
            "u",
        )
        .unwrap();
        assert_eq!(
            (
                by_length.status,
                by_length.body.as_slice(),
                by_length.header("etag")
            ),
            (207, b"hello".as_slice(), "\"x\"")
        );
        let chunked = read_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n6;ext=1\r\n world\r\n0\r\n\r\n", "u").unwrap();
        assert_eq!(chunked.body, b"hello world");
        assert_eq!(
            read_response(b"HTTP/1.0 200 OK\r\n\r\nrest", "u")
                .unwrap()
                .body,
            b"rest"
        );
        assert!(read_response(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nshort", "u").is_err());
        assert!(read_response(b"garbage", "u").is_err());
    }

    #[test]
    fn a_sign_in_stays_with_its_own_server() {
        let may = |server, url| may_send(server, url).is_ok();
        let icloud = "https://contacts.icloud.com/";
        assert!(may(icloud, "https://contacts.icloud.com:443/1/card/"));
        assert!(may(icloud, "https://p34-contacts.icloud.com:443/1/card/"));
        for url in [
            "http://contacts.icloud.com/",
            "http://p34-contacts.icloud.com/",
            "http://p34-contacts.icloud.com:443/",
            "https://p34-contacts.icloud.com:8443/",
            "https://p34-caldav.icloud.com/",
            "https://p-contacts.icloud.com/",
            "https://px-contacts.icloud.com/",
            "https://p34-contacts.icloud.com.example.org/",
            "https://evil.p34-contacts.icloud.com/",
            "https://contacts.icloud.com.example.org/",
            "https://www.icloud.com/",
        ] {
            assert!(!may(icloud, url), "{url}");
        }
        // Nothing here speaks CalDAV.
        assert!(!may(
            "https://caldav.icloud.com/",
            "https://p07-caldav.icloud.com/"
        ));
        // iCloud in mainland China, which moves the same way and never across to the other.
        let china = "https://contacts.icloud.com.cn/";
        assert!(may(china, "https://p34-contacts.icloud.com.cn/1/card/"));
        assert!(!may(china, "https://p34-contacts.icloud.com/"));
        assert!(!may(icloud, "https://p34-contacts.icloud.com.cn/"));
        // Only an account at iCloud itself has numbered hosts.
        assert!(!may(
            "https://contacts.example.org/",
            "https://p34-contacts.example.org/"
        ));

        let google = "https://www.googleapis.com/.well-known/carddav";
        assert!(may(
            google,
            "https://www.googleapis.com/carddav/v1/principals/ada/"
        ));
        assert!(!may(google, "https://googleapis.com/"));
        assert!(!may(google, "https://apidata.googleusercontent.com/"));

        assert!(may(
            "https://Cloud.Example.org/dav",
            "https://cloud.example.org:443/x"
        ));
        assert!(!may(
            "https://cloud.example.org/",
            "https://cloud.example.org:8443/"
        ));
        assert_eq!(
            may_send("https://cloud.example.org/", "http://cloud.example.org/x").unwrap_err(),
            "http://cloud.example.org isn't the server this account signs in to (https://cloud.example.org), \
             so your sign-in was not sent there"
        );
    }

    #[test]
    fn a_password_typed_into_an_address_is_not_repeated() {
        for url in [
            "https://ada:hunter2@cloud.example.org/dav",
            "htps://ada:hunter2@cloud.example.org/dav",
            "ada:hunter2@cloud.example.org",
            // A slash in the password ends the host early, and what is left reads as a bad port.
            "https://ada:hunter2/more@cloud.example.org/",
        ] {
            let why = parse(url).err().expect(url);
            assert!(!why.contains("hunter2") && !why.contains("ada"), "{why}");
        }
    }

    #[test]
    fn addresses() {
        let url = parse("https://cal.example.com:8443/dav/a?x=1").unwrap();
        assert_eq!(
            (url.secure, url.host.as_str(), url.port, url.target.as_str()),
            (true, "cal.example.com", 8443, "/dav/a?x=1")
        );
        assert_eq!(parse("http://localhost").unwrap().target, "/");
        for url in [
            "https://x.example/a b",
            "https://x.example/a\r\nX: y",
            "https://x.example/a\tb",
            "https://x .example/",
        ] {
            assert!(parse(url).is_err(), "{url:?}");
        }
        assert!(parse("https://me:pw@host/").is_err() && parse("ftp://x/").is_err());
        assert!(
            once("GET", "http://example.com/", &[], b"")
                .unwrap_err()
                .contains("only https")
        );
    }
}

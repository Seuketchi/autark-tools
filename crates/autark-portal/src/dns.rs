//! A one-name DNS lookup over UDP, sent straight to a chosen server: the network's own, which the system resolver
//! (unbound, DoT only) does not use. Used for the probe's name and nothing else.

use std::net::{Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};

use crate::net;

/// The query for the A records of `name`, with transaction id `id`. `None` if `name` is not a valid host name.
pub fn query(name: &str, id: u16) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(18 + name.len());
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(&[0x01, 0x00]); // recursion desired
    out.extend_from_slice(&[0, 1, 0, 0, 0, 0, 0, 0]); // one question
    for label in name.trim_end_matches('.').split('.') {
        if label.is_empty()
            || label.len() > 63
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return None;
        }
        out.push(label.len() as u8);
        out.extend_from_slice(label.as_bytes());
    }
    out.push(0);
    out.extend_from_slice(&[0, 1, 0, 1]); // A, IN
    (out.len() <= 255 + 17).then_some(out)
}

/// The IPv4 addresses in an answer to [`query`]`(name, id)`. Empty for anything that is not a plain, successful answer
/// to that query: another id, a truncated message, an error code, no A record. CNAME records are skipped over, and
/// the A records after them are used.
pub fn addresses(reply: &[u8], id: u16) -> Vec<Ipv4Addr> {
    parse(reply, id).unwrap_or_default()
}

fn parse(reply: &[u8], id: u16) -> Option<Vec<Ipv4Addr>> {
    let word = |at: usize| Some(u16::from_be_bytes([*reply.get(at)?, *reply.get(at + 1)?]));
    if word(0)? != id {
        return None;
    }
    let flags = word(2)?;
    // A response (QR), not truncated (TC), no error (RCODE 0).
    if flags & 0x8000 == 0 || flags & 0x0200 != 0 || flags & 0x000f != 0 {
        return None;
    }
    let (questions, answers) = (word(4)?, word(6)?);
    let mut at = 12;
    for _ in 0..questions {
        at = skip_name(reply, at)? + 4;
    }
    let mut found = Vec::new();
    for _ in 0..answers {
        at = skip_name(reply, at)?;
        let (kind, class, length) = (word(at)?, word(at + 2)?, usize::from(word(at + 8)?));
        let data = reply.get(at + 10..at + 10 + length)?;
        if kind == 1 && class == 1 && length == 4 {
            found.push(Ipv4Addr::new(data[0], data[1], data[2], data[3]));
        }
        at += 10 + length;
    }
    Some(found)
}

/// The position after the name at `at`: labels, ending in a zero or in a compression pointer.
fn skip_name(message: &[u8], mut at: usize) -> Option<usize> {
    loop {
        let length = *message.get(at)?;
        match length {
            0 => return Some(at + 1),
            l if l & 0xc0 == 0xc0 => {
                message.get(at + 1)?;
                return Some(at + 2);
            }
            l if l & 0xc0 != 0 => return None,
            l => at += 1 + usize::from(l),
        }
    }
}

/// Asks `server` (port 53) for the addresses of `name`, out of the link called `device` when one is named.
pub fn resolve(
    server: Ipv4Addr,
    name: &str,
    device: Option<&str>,
    timeout: Duration,
) -> Result<Vec<Ipv4Addr>, String> {
    resolve_at(SocketAddr::from((server, 53)), name, device, timeout)
}

/// [`resolve`] with the server's port given. Only an answer from that address and port, to this query, is taken.
pub fn resolve_at(
    to: SocketAddr,
    name: &str,
    device: Option<&str>,
    timeout: Duration,
) -> Result<Vec<Ipv4Addr>, String> {
    let mut random = [0u8; 2];
    rustix::rand::getrandom(&mut random, rustix::rand::GetRandomFlags::empty())
        .map_err(|err| err.to_string())?;
    let id = u16::from_be_bytes(random);
    let question = query(name, id).ok_or("not a host name")?;
    let socket = net::udp(device).map_err(|err| err.to_string())?;
    socket
        .send_to(&question, to)
        .map_err(|err| err.to_string())?;
    let mut buffer = [0u8; 1500];
    let deadline = Instant::now() + timeout;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(format!("{to}: no answer"));
        }
        socket
            .set_read_timeout(Some(left))
            .map_err(|err| err.to_string())?;
        let (length, from) = match socket.recv_from(&mut buffer) {
            Ok(received) => received,
            Err(err) => return Err(format!("{to}: {err}")),
        };
        // Answers from anyone but the server asked, or to another question, are not taken.
        if from == to {
            let found = addresses(&buffer[..length], id);
            if !found.is_empty() {
                return Ok(found);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An answer to `query("a.example", id)` holding a CNAME then the given A records.
    fn answer(id: u16, flags: u16, addresses: &[[u8; 4]]) -> Vec<u8> {
        let mut out = query("a.example", id).unwrap();
        out[2..4].copy_from_slice(&flags.to_be_bytes());
        out[6..8].copy_from_slice(&((addresses.len() + 1) as u16).to_be_bytes());
        // CNAME to "b.example" (pointer to the question's name for the owner).
        let target = b"\x01b\x07example\x00";
        out.extend_from_slice(&[0xc0, 12, 0, 5, 0, 1, 0, 0, 0, 60]);
        out.extend_from_slice(&(target.len() as u16).to_be_bytes());
        out.extend_from_slice(target);
        for address in addresses {
            out.extend_from_slice(&[0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4]);
            out.extend_from_slice(address);
        }
        out
    }

    #[test]
    fn the_question_is_a_single_a_query_for_the_name() {
        let q = query("detect.example.org", 0x1234).unwrap();
        assert_eq!(&q[..4], [0x12, 0x34, 0x01, 0x00]);
        assert_eq!(&q[4..12], [0, 1, 0, 0, 0, 0, 0, 0]);
        assert_eq!(
            &q[12..],
            b"\x06detect\x07example\x03org\x00\x00\x01\x00\x01"
        );
    }

    #[test]
    fn names_that_are_not_host_names_are_not_asked() {
        for name in ["", "a..b", "a b.example", &"x".repeat(64), "a/b"] {
            assert_eq!(query(name, 1), None, "{name:?}");
        }
        assert!(query("trailing.dot.", 1).is_some());
    }

    #[test]
    fn a_records_after_a_cname_are_read() {
        let reply = answer(7, 0x8180, &[[10, 0, 0, 1], [10, 0, 0, 2]]);
        assert_eq!(
            addresses(&reply, 7),
            [Ipv4Addr::new(10, 0, 0, 1), Ipv4Addr::new(10, 0, 0, 2)]
        );
    }

    #[test]
    fn an_answer_to_another_query_or_with_an_error_is_nothing() {
        let good = answer(7, 0x8180, &[[10, 0, 0, 1]]);
        assert!(addresses(&good, 8).is_empty(), "another id");
        assert!(
            addresses(&answer(7, 0x8183, &[[10, 0, 0, 1]]), 7).is_empty(),
            "NXDOMAIN"
        );
        assert!(
            addresses(&answer(7, 0x8380, &[[10, 0, 0, 1]]), 7).is_empty(),
            "truncated"
        );
        assert!(
            addresses(&answer(7, 0x0100, &[[10, 0, 0, 1]]), 7).is_empty(),
            "a query, not a reply"
        );
    }

    #[test]
    fn a_short_or_mangled_message_is_nothing_and_never_a_panic() {
        let good = answer(7, 0x8180, &[[10, 0, 0, 1]]);
        for cut in 0..good.len() {
            let _ = addresses(&good[..cut], 7);
        }
        assert!(addresses(&good[..good.len() - 1], 7).is_empty());
        // A label length that points past the end, and a reserved label type.
        let mut bad = good.clone();
        bad[12] = 0x80;
        assert!(addresses(&bad, 7).is_empty());
    }

    /// A DNS server on loopback that is asked one question. `script` gets the socket, the asker's address and the
    /// question, and plays the server (and whatever spoofers it likes).
    fn server(
        script: impl FnOnce(&std::net::UdpSocket, SocketAddr, &[u8]) + Send + 'static,
    ) -> (SocketAddr, std::thread::JoinHandle<()>) {
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let at = socket.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let mut buffer = [0u8; 512];
            let (length, from) = socket.recv_from(&mut buffer).unwrap();
            script(&socket, from, &buffer[..length]);
        });
        (at, handle)
    }

    /// The answer to `question` with the given A record, as the right server would send it.
    fn reply_to(question: &[u8], address: [u8; 4], id: Option<u16>) -> Vec<u8> {
        let mut out = question.to_vec();
        out[2..4].copy_from_slice(&0x8180u16.to_be_bytes());
        out[6..8].copy_from_slice(&1u16.to_be_bytes());
        if let Some(id) = id {
            out[0..2].copy_from_slice(&id.to_be_bytes());
        }
        out.extend_from_slice(&[0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4]);
        out.extend_from_slice(&address);
        out
    }

    #[test]
    fn resolve_takes_the_answer_of_the_server_asked() {
        let (at, handle) = server(|socket, from, question| {
            socket
                .send_to(&reply_to(question, [10, 1, 2, 3], None), from)
                .unwrap();
        });
        let found = resolve_at(at, "portal.example", None, Duration::from_secs(2)).unwrap();
        assert_eq!(found, [Ipv4Addr::new(10, 1, 2, 3)]);
        handle.join().unwrap();
    }

    #[test]
    fn resolve_ignores_a_spoofed_port_and_a_wrong_id_and_waits_for_the_real_answer() {
        let (at, handle) = server(|socket, from, question| {
            // 1. Right id, but from another port: an off-path spoofer that guessed the id.
            let spoofer = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
            spoofer
                .send_to(&reply_to(question, [6, 6, 6, 6], None), from)
                .unwrap();
            // 2. From the server's port, but to another question (wrong id).
            let id = u16::from_be_bytes([question[0], question[1]]).wrapping_add(1);
            socket
                .send_to(&reply_to(question, [7, 7, 7, 7], Some(id)), from)
                .unwrap();
            // 3. The real answer, a moment later.
            std::thread::sleep(Duration::from_millis(100));
            socket
                .send_to(&reply_to(question, [10, 1, 2, 3], None), from)
                .unwrap();
        });
        let found = resolve_at(at, "portal.example", None, Duration::from_secs(3)).unwrap();
        assert_eq!(found, [Ipv4Addr::new(10, 1, 2, 3)]);
        handle.join().unwrap();
    }

    #[test]
    fn resolve_gives_up_when_only_spoofers_answer() {
        let (at, handle) = server(|_, from, question| {
            let spoofer = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
            spoofer
                .send_to(&reply_to(question, [6, 6, 6, 6], None), from)
                .unwrap();
        });
        let started = Instant::now();
        let err = resolve_at(at, "portal.example", None, Duration::from_millis(400)).unwrap_err();
        assert!(
            err.contains("no answer") || err.contains("os error"),
            "{err}"
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        handle.join().unwrap();
    }

    #[test]
    fn resolve_asks_nothing_for_a_name_that_is_not_one() {
        let at = SocketAddr::from(([127, 0, 0, 1], 9));
        assert!(resolve_at(at, "bad name", None, Duration::from_millis(50)).is_err());
    }
}

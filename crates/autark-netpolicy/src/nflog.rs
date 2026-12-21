//! Reading the packets that the ask chains log (nfnetlink_log, group [`crate::render::NFLOG_GROUP`]).
//!
//! The daemon binds a `NETLINK_NETFILTER` socket to the group, and the kernel then sends one message per logged
//! packet: the log prefix (which carries the ask tag, `autark-ask:<tag> `) and the start of the packet. This module
//! only builds the two requests that bind the socket and reads what comes back; the socket is in `host`.

use std::net::IpAddr;

use crate::render::ASK_PREFIX;

/// A packet that an ask chain logged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEvent {
    pub prefix: String,
    /// The packet from its IP header, as far as it was copied.
    pub payload: Vec<u8>,
}

/// Where a packet was going.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Destination {
    pub ip: IpAddr,
    /// For TCP and UDP.
    pub port: Option<u16>,
    pub tcp: bool,
}

/// The two requests that bind the socket to `group` and ask for the first [`COPY_RANGE`] bytes of each packet. Each
/// asks for an acknowledgement, so that a kernel without nfnetlink_log says so.
pub fn config_requests(group: u16) -> Vec<Vec<u8>> {
    let mut mode = COPY_RANGE.to_be_bytes().to_vec();
    mode.extend([COPY_PACKET, 0]);
    vec![
        request(1, group, &attribute(CFG_CMD, &[CMD_BIND])),
        request(2, group, &attribute(CFG_MODE, &mode)),
    ]
}

const NFNL_SUBSYS_ULOG: u16 = 4;
const MSG_PACKET: u16 = 0;
const MSG_CONFIG: u16 = 1;
const NLMSG_ERROR: u16 = 2;
const NLM_F_REQUEST: u16 = 1;
const NLM_F_ACK: u16 = 4;
const CFG_CMD: u16 = 1;
const CFG_MODE: u16 = 2;
const CMD_BIND: u8 = 1;
const COPY_PACKET: u8 = 2;
const ATTR_PAYLOAD: u16 = 9;
const ATTR_PREFIX: u16 = 10;
const HEADER: usize = 16;

fn align(len: usize) -> usize {
    (len + 3) & !3
}

fn attribute(kind: u16, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend(((4 + data.len()) as u16).to_ne_bytes());
    out.extend(kind.to_ne_bytes());
    out.extend(data);
    out.resize(align(out.len()), 0);
    out
}

fn request(seq: u32, group: u16, attrs: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend(((HEADER + 4 + attrs.len()) as u32).to_ne_bytes());
    out.extend(((NFNL_SUBSYS_ULOG << 8) | MSG_CONFIG).to_ne_bytes());
    out.extend((NLM_F_REQUEST | NLM_F_ACK).to_ne_bytes());
    out.extend(seq.to_ne_bytes());
    out.extend(0u32.to_ne_bytes());
    // nfgenmsg: AF_UNSPEC, version 0, and the group in network order
    out.extend([0, 0]);
    out.extend(group.to_be_bytes());
    out.extend(attrs);
    out
}

/// The messages of a datagram: `(type, body)`.
fn messages(datagram: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    let mut rest = datagram;
    std::iter::from_fn(move || {
        let header = rest.get(..HEADER)?;
        let len = u32::from_ne_bytes(header[0..4].try_into().ok()?) as usize;
        if len < HEADER || len > rest.len() {
            rest = &[];
            return None;
        }
        let kind = u16::from_ne_bytes(header[4..6].try_into().ok()?);
        let body = &rest[HEADER..len];
        rest = rest.get(align(len)..).unwrap_or(&[]);
        Some((kind, body))
    })
}

/// The attributes `(type, data)` of what follows an nfgenmsg.
fn attributes(mut rest: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    std::iter::from_fn(move || {
        let header = rest.get(..4)?;
        let len = u16::from_ne_bytes(header[0..2].try_into().ok()?) as usize;
        if len < 4 || len > rest.len() {
            rest = &[];
            return None;
        }
        // The top two bits of the type are flags (nested, network byte order).
        let kind = u16::from_ne_bytes(header[2..4].try_into().ok()?) & 0x3fff;
        let data = &rest[4..len];
        rest = rest.get(align(len)..).unwrap_or(&[]);
        Some((kind, data))
    })
}

/// How much of a packet is copied: enough for the IP and TCP or UDP headers.
pub const COPY_RANGE: u32 = 96;

/// The logged packets in one datagram from the kernel. A message that is not a packet, or does not hold together, is
/// skipped.
pub fn parse(datagram: &[u8]) -> Vec<LogEvent> {
    let mut events = Vec::new();
    for (kind, body) in messages(datagram) {
        if kind != (NFNL_SUBSYS_ULOG << 8) | MSG_PACKET {
            continue;
        }
        let Some(attrs) = body.get(4..) else { continue };
        let (mut prefix, mut payload) = (None, Vec::new());
        for (kind, data) in attributes(attrs) {
            match kind {
                ATTR_PREFIX => {
                    let text = data.split(|byte| *byte == 0).next().unwrap_or_default();
                    prefix =
                        Some(String::from_utf8_lossy(&text[..text.len().min(64)]).into_owned());
                }
                ATTR_PAYLOAD => payload = data.to_vec(),
                _ => {}
            }
        }
        if let Some(prefix) = prefix {
            events.push(LogEvent { prefix, payload });
        }
    }
    events
}

/// The questions in a datagram: for each logged packet of an ask chain, its tag and where it was going. A packet
/// logged under any other prefix is not ours and is skipped.
pub fn asks(datagram: &[u8]) -> Vec<(u32, Option<Destination>)> {
    parse(datagram)
        .into_iter()
        .filter_map(|event| Some((tag_of(&event.prefix)?, destination(&event.payload))))
        .collect()
}

/// The error number in an `NLMSG_ERROR` reply (the acknowledgement of a request): `Some(errno)` for a failure,
/// `None` for a success or for anything else.
pub fn failure(datagram: &[u8]) -> Option<i32> {
    messages(datagram).find_map(|(kind, body)| {
        let errno = i32::from_ne_bytes(body.get(..4)?.try_into().ok()?);
        (kind == NLMSG_ERROR && errno < 0).then_some(-errno)
    })
}

/// The tag in `autark-ask:<tag> `.
pub fn tag_of(prefix: &str) -> Option<u32> {
    let digits = prefix.strip_prefix(ASK_PREFIX)?.trim_end_matches(' ');
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// The destination of a packet from its IP header.
pub fn destination(packet: &[u8]) -> Option<Destination> {
    let (ip, proto, transport) = match packet.first()? >> 4 {
        4 => {
            let dst: [u8; 4] = packet.get(16..20)?.try_into().ok()?;
            let header = usize::from(packet[0] & 0x0f) * 4;
            (IpAddr::from(dst), *packet.get(9)?, header)
        }
        6 => {
            let dst: [u8; 16] = packet.get(24..40)?.try_into().ok()?;
            // Extension headers are not followed: such a packet has an address and no port.
            (IpAddr::from(dst), *packet.get(6)?, 40)
        }
        _ => return None,
    };
    let tcp = proto == 6;
    let port = ((tcp || proto == 17) && transport >= 20)
        .then(|| packet.get(transport + 2..transport + 4))
        .flatten()
        .map(|bytes| u16::from_be_bytes([bytes[0], bytes[1]]));
    Some(Destination { ip, port, tcp })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pad(buf: &mut Vec<u8>) {
        while !buf.len().is_multiple_of(4) {
            buf.push(0);
        }
    }

    fn attr(kind: u16, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(((4 + data.len()) as u16).to_ne_bytes());
        out.extend(kind.to_ne_bytes());
        out.extend(data);
        pad(&mut out);
        out
    }

    fn message(kind: u16, group: u16, attrs: &[Vec<u8>]) -> Vec<u8> {
        let mut body = vec![0u8, 0u8];
        body.extend(group.to_be_bytes());
        for a in attrs {
            body.extend(a);
        }
        let mut out = Vec::new();
        out.extend(((16 + body.len()) as u32).to_ne_bytes());
        out.extend(kind.to_ne_bytes());
        out.extend(0u16.to_ne_bytes());
        out.extend(0u32.to_ne_bytes());
        out.extend(0u32.to_ne_bytes());
        out.extend(body);
        out
    }

    fn logged(prefix: &str, payload: &[u8]) -> Vec<u8> {
        let mut prefix_bytes = prefix.as_bytes().to_vec();
        prefix_bytes.push(0);
        message(
            0x0400,
            41,
            &[
                attr(1, &[0x08, 0x00, 3, 0]),
                attr(2, &7u32.to_be_bytes()),
                attr(10, &prefix_bytes),
                attr(9, payload),
            ],
        )
    }

    fn ipv4_tcp(dst: [u8; 4], port: u16) -> Vec<u8> {
        let mut p = vec![0x45, 0, 0, 60, 0, 0, 0x40, 0, 64, 6, 0, 0, 10, 0, 0, 5];
        p.extend(dst);
        p.extend(54321u16.to_be_bytes());
        p.extend(port.to_be_bytes());
        p.extend([0u8; 16]);
        p
    }

    fn ipv6_udp(dst: [u8; 16], port: u16) -> Vec<u8> {
        let mut p = vec![0x60, 0, 0, 0, 0, 20, 17, 64];
        p.extend([0u8; 16]);
        p.extend(dst);
        p.extend(54321u16.to_be_bytes());
        p.extend(port.to_be_bytes());
        p.extend([0u8; 4]);
        p
    }

    #[test]
    fn the_bind_request_names_the_group() {
        let requests = config_requests(41);
        assert_eq!(requests.len(), 2);
        let bind = &requests[0];
        // length, type NFNL_SUBSYS_ULOG<<8 | NFULNL_MSG_CONFIG, flags REQUEST|ACK, seq 1, pid 0
        assert_eq!(&bind[0..4], &(bind.len() as u32).to_ne_bytes());
        assert_eq!(&bind[4..6], &0x0401u16.to_ne_bytes());
        assert_eq!(&bind[6..8], &5u16.to_ne_bytes());
        assert_eq!(&bind[8..12], &1u32.to_ne_bytes());
        assert_eq!(&bind[12..16], &0u32.to_ne_bytes());
        // nfgenmsg: AF_UNSPEC, version 0, the group in network order
        assert_eq!(&bind[16..20], &[0, 0, 0, 41]);
        // NFULA_CFG_CMD (1), one byte: NFULNL_CFG_CMD_BIND (1)
        assert_eq!(&bind[20..24], &[5, 0, 1, 0]);
        assert_eq!(bind[24], 1);
        assert_eq!(bind.len() % 4, 0);
    }

    #[test]
    fn the_mode_request_asks_for_the_headers() {
        let mode = &config_requests(41)[1];
        assert_eq!(&mode[4..6], &0x0401u16.to_ne_bytes());
        assert_eq!(&mode[8..12], &2u32.to_ne_bytes());
        assert_eq!(&mode[16..20], &[0, 0, 0, 41]);
        // NFULA_CFG_MODE (2): copy_range (be32), copy_mode NFULNL_COPY_PACKET (2), padding
        assert_eq!(&mode[20..24], &[10, 0, 2, 0]);
        assert_eq!(&mode[24..28], &COPY_RANGE.to_be_bytes());
        assert_eq!(mode[28], 2);
    }

    #[test]
    fn a_logged_packet_gives_its_prefix_and_payload() {
        let payload = ipv4_tcp([93, 184, 216, 34], 443);
        let events = parse(&logged("autark-ask:12 ", &payload));
        assert_eq!(
            events,
            vec![LogEvent {
                prefix: "autark-ask:12 ".into(),
                payload
            }]
        );
    }

    #[test]
    fn several_messages_in_one_datagram_are_all_read() {
        let mut datagram = logged("autark-ask:1 ", &[1, 2, 3]);
        datagram.extend(logged("autark-ask:2 ", &[4]));
        let events = parse(&datagram);
        assert_eq!(events.len(), 2);
        assert_eq!(events[1].prefix, "autark-ask:2 ");
    }

    #[test]
    fn a_message_that_is_not_a_packet_is_skipped() {
        let config = message(0x0401, 41, &[]);
        let mut datagram = config;
        datagram.extend(logged("autark-ask:2 ", &[]));
        assert_eq!(parse(&datagram).len(), 1);
    }

    #[test]
    fn nothing_that_the_kernel_could_send_makes_the_parser_panic() {
        let whole = logged("autark-ask:12 ", &ipv4_tcp([1, 2, 3, 4], 80));
        for cut in 0..whole.len() {
            let _ = parse(&whole[..cut]);
        }
        let mut bad = whole.clone();
        // an attribute that claims more than the message holds, and one that claims less than a header
        bad[20] = 0xff;
        let _ = parse(&bad);
        bad[20] = 1;
        let _ = parse(&bad);
        bad[16..20].copy_from_slice(&[0; 4]);
        let _ = parse(&bad);
        // a message whose length is less than its header
        let mut short = whole;
        short[0..4].copy_from_slice(&3u32.to_ne_bytes());
        assert!(parse(&short).is_empty());
    }

    #[test]
    fn a_packet_without_a_prefix_is_skipped() {
        let no_prefix = message(0x0400, 41, &[attr(9, &[1, 2, 3])]);
        assert!(parse(&no_prefix).is_empty());
    }

    #[test]
    fn asks_are_the_packets_of_ask_chains_only() {
        let mut datagram = logged("autark-ask:7 ", &ipv4_tcp([1, 2, 3, 4], 22));
        datagram.extend(logged("autark-deny ", &ipv4_tcp([5, 6, 7, 8], 80)));
        datagram.extend(logged("autark-ask:8 ", &[0xff]));
        let found = asks(&datagram);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].0, 7);
        assert_eq!(found[0].1.unwrap().port, Some(22));
        assert_eq!(found[1], (8, None));
    }

    #[test]
    fn an_error_reply_gives_its_errno() {
        let mut body = (-95i32).to_ne_bytes().to_vec();
        body.extend([0u8; 16]);
        let mut reply = Vec::new();
        reply.extend(((16 + body.len()) as u32).to_ne_bytes());
        reply.extend(2u16.to_ne_bytes());
        reply.extend([0u8; 10]);
        reply.extend(&body);
        assert_eq!(failure(&reply), Some(95));
        reply[16..20].copy_from_slice(&0i32.to_ne_bytes());
        assert_eq!(
            failure(&reply),
            None,
            "an acknowledgement with no error is a success"
        );
        assert_eq!(failure(&logged("x", &[])), None);
        assert_eq!(failure(&[]), None);
    }

    #[test]
    fn the_tag_is_read_from_the_prefix_and_nothing_else_is() {
        assert_eq!(tag_of("autark-ask:12 "), Some(12));
        assert_eq!(tag_of("autark-ask:0"), Some(0));
        assert_eq!(tag_of("autark-ask:"), None);
        assert_eq!(tag_of("autark-ask:12x"), None);
        assert_eq!(tag_of("autark-ask:-1"), None);
        assert_eq!(tag_of("xautark-ask:1"), None);
        assert_eq!(tag_of("autark-ask:99999999999 "), None);
        assert_eq!(tag_of("autark-deny "), None);
    }

    #[test]
    fn an_ipv4_destination_is_read() {
        let found = destination(&ipv4_tcp([93, 184, 216, 34], 443)).unwrap();
        assert_eq!(found.ip, "93.184.216.34".parse::<IpAddr>().unwrap());
        assert_eq!(found.port, Some(443));
        assert!(found.tcp);
    }

    #[test]
    fn an_ipv4_header_with_options_moves_the_port() {
        let mut p = ipv4_tcp([1, 1, 1, 1], 0);
        p[0] = 0x46; // header length 24
        p.splice(20..20, [0u8; 4]);
        let tail = p.len();
        p[24 + 2..24 + 4].copy_from_slice(&853u16.to_be_bytes());
        assert!(tail > 28);
        assert_eq!(destination(&p).unwrap().port, Some(853));
    }

    #[test]
    fn an_ipv6_destination_is_read() {
        let mut dst = [0u8; 16];
        dst[0] = 0x26;
        dst[1] = 0x06;
        dst[15] = 1;
        let found = destination(&ipv6_udp(dst, 53)).unwrap();
        assert_eq!(found.ip, "2606::1".parse::<IpAddr>().unwrap());
        assert_eq!(found.port, Some(53));
        assert!(!found.tcp);
    }

    #[test]
    fn a_short_or_unknown_packet_has_no_destination_or_no_port() {
        assert_eq!(destination(&[]), None);
        assert_eq!(destination(&[0x45, 0, 0]), None);
        assert_eq!(destination(&[0x10; 40]), None);
        let mut icmp = ipv4_tcp([8, 8, 8, 8], 0);
        icmp[9] = 1;
        let found = destination(&icmp).unwrap();
        assert_eq!(found.port, None);
        let truncated = &ipv4_tcp([8, 8, 8, 8], 80)[..21];
        assert_eq!(destination(truncated).unwrap().port, None);
    }
}

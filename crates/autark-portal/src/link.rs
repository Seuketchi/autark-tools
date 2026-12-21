//! What networkd says about a link: `org.freedesktop.network1.Link.Describe` returns JSON.
//!
//! The RFC 8910 URL and the DNS servers are read from the DHCPv4 lease's raw options in it (option 114 and option 6).
//! systemd 261 has no `CaptivePortal` property on the Link interface; if a later one puts the URL in the lease as
//! `CaptivePortal`, that is read too. Servers that DHCP did not give are replaced by the gateway, which is where most
//! portals answer DNS.

use std::net::Ipv4Addr;

use serde_json::Value;

use crate::probe::safe_url;

/// One network interface as the portal helper sees it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Link {
    pub index: u32,
    pub name: String,
    /// networkd's type: `wlan`, `ether`, `none`, ...
    pub kind: String,
    pub ssid: Option<String>,
    pub operational: String,
    pub address: Option<Ipv4Addr>,
    pub gateway: Option<Ipv4Addr>,
    /// The DNS servers DHCP gave, in order.
    pub dns: Vec<Ipv4Addr>,
    /// The RFC 8910 URL, if DHCP gave one and it is a plain http(s) address.
    pub portal: Option<String>,
}

impl Link {
    /// Whether the link is a Wi-Fi or wired network that is up with an IPv4 address: the only kind that is probed.
    /// Tunnels (`tailscale0`) and unmanaged links are not.
    pub fn eligible(&self) -> bool {
        matches!(self.kind.as_str(), "wlan" | "ether")
            && matches!(self.operational.as_str(), "routable" | "degraded")
            && self.address.is_some()
    }

    /// Who to ask for the probe's address: what DHCP gave, else the gateway.
    pub fn resolvers(&self) -> Vec<Ipv4Addr> {
        if self.dns.is_empty() {
            self.gateway.into_iter().collect()
        } else {
            self.dns.clone()
        }
    }

    /// Which network this is. A new one means a new check; the same one (a lease renewal) does not.
    pub fn identity(&self) -> String {
        format!(
            "{}|{}|{}",
            self.name,
            self.ssid.as_deref().unwrap_or(""),
            self.address.map(|a| a.to_string()).unwrap_or_default()
        )
    }
}

/// Reads one link from `Describe`'s JSON.
pub fn parse_describe(json: &str) -> Result<Link, String> {
    let root: Value = serde_json::from_str(json).map_err(|err| err.to_string())?;
    let text = |key: &str| root.get(key).and_then(Value::as_str).map(str::to_owned);
    let name = text("Name").ok_or("no Name")?;
    let mut link = Link {
        index: root.get("Index").and_then(Value::as_u64).unwrap_or(0) as u32,
        name,
        kind: text("Type").unwrap_or_default(),
        ssid: text("SSID").filter(|ssid| !ssid.is_empty()),
        operational: text("OperationalState").unwrap_or_default(),
        ..Link::default()
    };
    for address in root
        .get("Addresses")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if address.get("Family").and_then(Value::as_u64) == Some(2)
            && address.get("Scope").and_then(Value::as_u64) == Some(0)
            && let Some(ip) = address
                .get("AddressString")
                .and_then(Value::as_str)
                .and_then(|ip| ip.parse().ok())
        {
            link.address = Some(ip);
            break;
        }
    }
    for route in root
        .get("Routes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if route.get("Family").and_then(Value::as_u64) == Some(2)
            && route.get("DestinationPrefixLength").and_then(Value::as_u64) == Some(0)
            && let Some(ip) = route
                .get("GatewayString")
                .and_then(Value::as_str)
                .and_then(|ip| ip.parse().ok())
        {
            link.gateway = Some(ip);
            break;
        }
    }
    let lease = root.pointer("/DHCPv4Client/Lease");
    for option in lease
        .and_then(|lease| lease.pointer("/Message/options"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let (Some(tag), Some(data)) = (
            option.get("tag").and_then(Value::as_u64),
            option.get("data").and_then(Value::as_str).and_then(unhex),
        ) else {
            continue;
        };
        match tag {
            6 => {
                link.dns = data
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|b| Ipv4Addr::from(*b))
                    .collect()
            }
            114 => link.portal = String::from_utf8(data).ok().and_then(|url| safe_url(&url)),
            _ => {}
        }
    }
    if link.portal.is_none() {
        link.portal = lease
            .and_then(|lease| lease.get("CaptivePortal"))
            .or_else(|| root.get("CaptivePortal"))
            .and_then(Value::as_str)
            .and_then(safe_url);
    }
    Ok(link)
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `Describe` of a Wi-Fi link, trimmed to what is read, with the options as networkd writes them.
    pub fn describe(options: &str) -> String {
        format!(
            r#"{{"Index":6,"Name":"wlan0","Type":"wlan","SSID":"Hotel","OperationalState":"routable",
            "Addresses":[{{"Family":10,"AddressString":"fe80::1","Scope":253}},
                         {{"Family":2,"AddressString":"192.168.100.25","Scope":0}}],
            "Routes":[{{"Family":2,"DestinationPrefixLength":32}},
                      {{"Family":2,"DestinationPrefixLength":0,"GatewayString":"192.168.100.1"}}],
            "DHCPv4Client":{{"Lease":{{"Message":{{"options":[{options}]}}}}}}}}"#
        )
    }

    #[test]
    fn a_wifi_link_with_dns_and_a_portal_url_is_read() {
        // Option 6: 94.140.14.14, 94.140.15.15. Option 114: "http://portal.example/login".
        let url = "http://portal.example/login"
            .bytes()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        let json = describe(&format!(
            r#"{{"tag":3,"data":"c0a86401"}},{{"tag":6,"data":"5e8c0e0e5e8c0f0f"}},{{"tag":114,"data":"{url}"}}"#
        ));
        let link = parse_describe(&json).unwrap();
        assert_eq!(link.name, "wlan0");
        assert_eq!(link.ssid.as_deref(), Some("Hotel"));
        assert_eq!(link.address, Some(Ipv4Addr::new(192, 168, 100, 25)));
        assert_eq!(link.gateway, Some(Ipv4Addr::new(192, 168, 100, 1)));
        assert_eq!(
            link.dns,
            [
                Ipv4Addr::new(94, 140, 14, 14),
                Ipv4Addr::new(94, 140, 15, 15)
            ]
        );
        assert_eq!(link.portal.as_deref(), Some("http://portal.example/login"));
        assert!(link.eligible());
        assert_eq!(link.resolvers(), link.dns);
    }

    #[test]
    fn without_dhcp_dns_the_gateway_is_asked() {
        let link = parse_describe(&describe(r#"{"tag":3,"data":"c0a86401"}"#)).unwrap();
        assert!(link.dns.is_empty());
        assert_eq!(link.resolvers(), [Ipv4Addr::new(192, 168, 100, 1)]);
        assert_eq!(link.portal, None);
    }

    #[test]
    fn a_portal_url_that_is_not_plain_web_is_dropped() {
        for url in [
            "javascript:alert(1)",
            "file:///etc/passwd",
            "-flag",
            "http://a b/",
        ] {
            let hex: String = url.bytes().map(|b| format!("{b:02x}")).collect();
            let json = describe(&format!(r#"{{"tag":114,"data":"{hex}"}}"#));
            assert_eq!(parse_describe(&json).unwrap().portal, None, "{url}");
        }
    }

    #[test]
    fn a_portal_url_in_the_lease_object_is_read_when_there_is_no_option() {
        let json = describe("").replace(
            r#""Lease":{"#,
            r#""Lease":{"CaptivePortal":"https://p.example/x","#,
        );
        assert_eq!(
            parse_describe(&json).unwrap().portal.as_deref(),
            Some("https://p.example/x")
        );
    }

    #[test]
    fn only_wifi_and_wired_links_that_are_up_are_probed() {
        let mut link = parse_describe(&describe("")).unwrap();
        assert!(link.eligible());
        link.kind = "none".into();
        assert!(!link.eligible());
        link.kind = "ether".into();
        link.operational = "no-carrier".into();
        assert!(!link.eligible());
        link.operational = "degraded".into();
        link.address = None;
        assert!(!link.eligible());
    }

    #[test]
    fn broken_input_is_an_error_not_a_panic() {
        assert!(parse_describe("not json").is_err());
        assert!(parse_describe("{}").is_err());
        let json = describe(r#"{"tag":6,"data":"zz"},{"tag":114,"data":"abc"},{"tag":6}"#);
        assert!(parse_describe(&json).unwrap().dns.is_empty());
    }
}

//! What to do, and when: the decisions of the helper, with no network and no clock in them.
//!
//! [`Watch::observe`] is told what the links look like and [`Watch::probed`] what a probe found; each answers with
//! [`Job`]s for the caller to carry out. The rules:
//!
//! - A link that comes up (Wi-Fi or wired, with an IPv4 address) as a network not seen before is probed once it has
//!   settled. The same network again (a lease renewal) is not. A link that goes down is forgotten, so the next time it
//!   comes up it is probed again.
//! - A network waiting for its sign-in that disappears is kept for [`GRACE`]; if it comes back unchanged the wait goes on,
//!   and if not its window is closed (only that link's).
//! - The probe finding the right answer is quiet, and the network is looked at again every [`IDLE_RECHECK`], so a login
//!   that runs out later (a hotel's, overnight) still brings its page.
//! - The probe finding a portal opens the login page once, then asks again every [`RECHECK`] until the right answer
//!   comes (the window is closed and one quiet notice says so) or [`MAX_RECHECKS`] have passed.
//! - The probe getting no answer is tried again [`MAX_RETRIES`] times and then dropped: that is a network that is down,
//!   not one that wants a sign-in, and it is only looked at every [`IDLE_RECHECK`]. The exception is a link whose DHCP gave an RFC 8910 URL: that network says it is
//!   captive, so it is treated as a portal that the probe could not reach.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::link::Link;
use crate::probe::Verdict;

/// Wait for DHCP and the radio to settle before the first probe.
pub const SETTLE: Duration = Duration::from_secs(2);
/// Between probes of a network that did not answer.
pub const RETRY: Duration = Duration::from_secs(5);
pub const MAX_RETRIES: u32 = 3;
/// Between probes of a network that is waiting for a sign-in.
pub const RECHECK: Duration = Duration::from_secs(10);
/// 90 × 10 s: fifteen minutes of waiting for the sign-in.
pub const MAX_RECHECKS: u32 = 90;
/// A network waiting for its sign-in that drops off the link is kept this long, so that a flap of the radio does not close
/// the login window under the owner's hands.
pub const GRACE: Duration = Duration::from_secs(15);
/// Between looks at a network that was open (or never answered), so a login that runs out later is noticed.
pub const IDLE_RECHECK: Duration = Duration::from_secs(5 * 60);

/// What the caller is to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Job {
    /// Probe `link` after `after`, then call [`Watch::probed`] with what it found.
    Probe { link: String, after: Duration },
    /// Open the login page for `link`. `url` is where to go.
    Open { link: String, url: String },
    /// Close the login window of `link`, and tell the user they are connected.
    SignedIn { link: String, ssid: Option<String> },
    /// Close the login window of `link`: it went away before the sign-in was done.
    Close { link: String },
}

#[derive(Debug)]
enum Phase {
    /// Waiting on a probe. `tries` have not been answered.
    Probing { tries: u32 },
    /// A portal was found and the page opened (or tried to be).
    Waiting { rechecks: u32 },
    /// Open, or never answering: looked at every [`IDLE_RECHECK`], since a login can run out later.
    Idle,
    /// The login page was left unused for [`MAX_RECHECKS`]: not opened again on this network.
    Done,
}

#[derive(Debug)]
struct Net {
    identity: String,
    phase: Phase,
    /// When a waiting network was first seen to be gone.
    missing_since: Option<Instant>,
}

/// The state of every link being watched.
#[derive(Debug, Default)]
pub struct Watch {
    nets: HashMap<String, Net>,
}

impl Watch {
    /// Sees all the links as they are now (only those that exist are passed) at time `now`. Returns what to do about the
    /// new networks, and what to close for the ones that went.
    pub fn observe(&mut self, links: &[Link], now: Instant) -> Vec<Job> {
        let mut jobs = Vec::new();
        let gone: Vec<String> = self
            .nets
            .keys()
            .filter(|name| {
                !links
                    .iter()
                    .any(|link| link.eligible() && &link.name == *name)
            })
            .cloned()
            .collect();
        for name in gone {
            let net = self.nets.get_mut(&name).expect("it was listed");
            if matches!(net.phase, Phase::Waiting { .. }) {
                // Give a flap time to come back before the window is taken away.
                let since = *net.missing_since.get_or_insert(now);
                if now.saturating_duration_since(since) < GRACE {
                    continue;
                }
                jobs.push(Job::Close { link: name.clone() });
            }
            self.nets.remove(&name);
        }
        for link in links.iter().filter(|link| link.eligible()) {
            let identity = link.identity();
            if let Some(net) = self.nets.get_mut(&link.name) {
                if net.identity == identity {
                    // Back after a flap: the probe that was due may have been missed while the link was gone.
                    if net.missing_since.take().is_some() {
                        jobs.push(Job::Probe {
                            link: link.name.clone(),
                            after: SETTLE,
                        });
                    }
                    continue;
                }
                if matches!(net.phase, Phase::Waiting { .. }) {
                    jobs.push(Job::Close {
                        link: link.name.clone(),
                    });
                }
            }
            self.nets.insert(
                link.name.clone(),
                Net {
                    identity,
                    phase: Phase::Probing { tries: 0 },
                    missing_since: None,
                },
            );
            jobs.push(Job::Probe {
                link: link.name.clone(),
                after: SETTLE,
            });
        }
        jobs
    }

    /// What a probe of `link` found.
    pub fn probed(&mut self, link: &Link, verdict: &Verdict) -> Vec<Job> {
        let Some(net) = self.nets.get_mut(&link.name) else {
            return Vec::new();
        };
        // A probe that was running when the network changed is for the old one.
        if net.identity != link.identity() {
            return Vec::new();
        }
        let name = link.name.clone();
        match (&mut net.phase, verdict) {
            (Phase::Done, _) => Vec::new(),
            (Phase::Probing { .. } | Phase::Idle, Verdict::Open)
            | (Phase::Idle, Verdict::Unreachable(_)) => {
                net.phase = Phase::Idle;
                vec![Job::Probe {
                    link: name,
                    after: IDLE_RECHECK,
                }]
            }
            (Phase::Waiting { .. }, Verdict::Open) => {
                net.phase = Phase::Idle;
                vec![
                    Job::SignedIn {
                        link: name.clone(),
                        ssid: link.ssid.clone(),
                    },
                    Job::Probe {
                        link: name,
                        after: IDLE_RECHECK,
                    },
                ]
            }
            (Phase::Probing { .. } | Phase::Idle, Verdict::Portal { redirect }) => {
                net.phase = Phase::Waiting { rechecks: 0 };
                let url = redirect
                    .clone()
                    .or_else(|| link.portal.clone())
                    .unwrap_or_else(|| crate::probe::Target::default().url());
                vec![
                    Job::Open {
                        link: name.clone(),
                        url,
                    },
                    Job::Probe {
                        link: name,
                        after: RECHECK,
                    },
                ]
            }
            (Phase::Probing { tries }, Verdict::Unreachable(_)) => {
                *tries += 1;
                if *tries < MAX_RETRIES {
                    return vec![Job::Probe {
                        link: name,
                        after: RETRY,
                    }];
                }
                // The network itself says it is captive: believe it and show its page.
                if let Some(url) = link.portal.clone() {
                    net.phase = Phase::Waiting { rechecks: 0 };
                    return vec![
                        Job::Open {
                            link: name.clone(),
                            url,
                        },
                        Job::Probe {
                            link: name,
                            after: RECHECK,
                        },
                    ];
                }
                net.phase = Phase::Idle;
                vec![Job::Probe {
                    link: name,
                    after: IDLE_RECHECK,
                }]
            }
            (Phase::Waiting { rechecks }, _) => {
                *rechecks += 1;
                if *rechecks >= MAX_RECHECKS {
                    net.phase = Phase::Done;
                    return Vec::new();
                }
                vec![Job::Probe {
                    link: name,
                    after: RECHECK,
                }]
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    /// A moment `secs` after an arbitrary start.
    fn t(secs: u64) -> Instant {
        static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        *START.get_or_init(Instant::now) + Duration::from_secs(secs)
    }

    fn link(name: &str, ssid: &str, last: u8) -> Link {
        Link {
            index: 6,
            name: name.into(),
            kind: "wlan".into(),
            ssid: Some(ssid.into()),
            operational: "routable".into(),
            address: Some(Ipv4Addr::new(192, 168, 1, last)),
            ..Link::default()
        }
    }

    fn portal() -> Verdict {
        Verdict::Portal {
            redirect: Some("http://login.example/".into()),
        }
    }

    fn probe(link: &str, after: Duration) -> Job {
        Job::Probe {
            link: link.into(),
            after,
        }
    }

    #[test]
    fn a_new_network_is_probed_once_it_has_settled_and_an_open_one_ends_quietly() {
        let mut watch = Watch::default();
        let wlan = link("wlan0", "Home", 5);
        assert_eq!(
            watch.observe(std::slice::from_ref(&wlan), t(0)),
            [probe("wlan0", SETTLE)]
        );
        assert_eq!(
            watch.probed(&wlan, &Verdict::Open),
            [probe("wlan0", IDLE_RECHECK)]
        );
        // The same network seen again (a renewal, a property change) is left alone.
        assert_eq!(watch.observe(std::slice::from_ref(&wlan), t(0)), []);
        assert_eq!(
            watch.probed(&wlan, &Verdict::Open),
            [probe("wlan0", IDLE_RECHECK)]
        );
    }

    #[test]
    fn an_open_network_is_looked_at_again_now_and_then_so_an_expired_login_shows_its_page() {
        let mut watch = Watch::default();
        let wlan = link("wlan0", "Hotel", 5);
        watch.observe(std::slice::from_ref(&wlan), t(0));
        assert_eq!(
            watch.probed(&wlan, &Verdict::Open),
            [probe("wlan0", IDLE_RECHECK)]
        );
        // Overnight the login runs out: the next look finds the portal and opens its page.
        assert_eq!(
            watch.probed(&wlan, &portal()),
            [
                Job::Open {
                    link: "wlan0".into(),
                    url: "http://login.example/".into()
                },
                probe("wlan0", RECHECK),
            ]
        );
        // Signed in again: and still looked at now and then.
        assert_eq!(
            watch.probed(&wlan, &Verdict::Open),
            [
                Job::SignedIn {
                    link: "wlan0".into(),
                    ssid: Some("Hotel".into())
                },
                probe("wlan0", IDLE_RECHECK),
            ]
        );
    }

    #[test]
    fn a_portal_opens_the_login_page_once_and_is_asked_again_until_it_is_done() {
        let mut watch = Watch::default();
        let wlan = link("wlan0", "Hotel", 5);
        watch.observe(std::slice::from_ref(&wlan), t(0));
        assert_eq!(
            watch.probed(&wlan, &portal()),
            [
                Job::Open {
                    link: "wlan0".into(),
                    url: "http://login.example/".into()
                },
                probe("wlan0", RECHECK),
            ]
        );
        // Still behind the portal: ask again, and do not open a second window.
        assert_eq!(watch.probed(&wlan, &portal()), [probe("wlan0", RECHECK)]);
        // Signed in.
        assert_eq!(
            watch.probed(&wlan, &Verdict::Open),
            [
                Job::SignedIn {
                    link: "wlan0".into(),
                    ssid: Some("Hotel".into())
                },
                probe("wlan0", IDLE_RECHECK),
            ]
        );
        assert_eq!(
            watch.probed(&wlan, &Verdict::Open),
            [probe("wlan0", IDLE_RECHECK)]
        );
    }

    #[test]
    fn the_login_page_is_the_redirect_then_the_rfc_8910_url_then_the_probe_address() {
        let mut with_url = link("wlan0", "A", 5);
        with_url.portal = Some("https://rfc8910.example/".into());
        let url = |link: &Link, verdict: &Verdict| {
            let mut watch = Watch::default();
            watch.observe(std::slice::from_ref(link), t(0));
            match &watch.probed(link, verdict)[0] {
                Job::Open { url, .. } => url.clone(),
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(url(&with_url, &portal()), "http://login.example/");
        assert_eq!(
            url(&with_url, &Verdict::Portal { redirect: None }),
            "https://rfc8910.example/"
        );
        assert_eq!(
            url(&link("wlan0", "A", 5), &Verdict::Portal { redirect: None }),
            "http://detectportal.firefox.com/success.txt"
        );
    }

    #[test]
    fn waiting_for_a_sign_in_stops_after_fifteen_minutes() {
        let mut watch = Watch::default();
        let wlan = link("wlan0", "Hotel", 5);
        watch.observe(std::slice::from_ref(&wlan), t(0));
        watch.probed(&wlan, &portal());
        for _ in 1..MAX_RECHECKS {
            assert_eq!(watch.probed(&wlan, &portal()), [probe("wlan0", RECHECK)]);
        }
        assert_eq!(watch.probed(&wlan, &portal()), []);
        // The page was left: it is not opened again on this network.
        assert_eq!(watch.probed(&wlan, &portal()), []);
    }

    #[test]
    fn a_network_with_no_answer_is_tried_three_times_and_then_only_now_and_then() {
        let mut watch = Watch::default();
        let wlan = link("wlan0", "Down", 5);
        watch.observe(std::slice::from_ref(&wlan), t(0));
        let none = Verdict::Unreachable("timed out".into());
        assert_eq!(watch.probed(&wlan, &none), [probe("wlan0", RETRY)]);
        assert_eq!(watch.probed(&wlan, &none), [probe("wlan0", RETRY)]);
        assert_eq!(watch.probed(&wlan, &none), [probe("wlan0", IDLE_RECHECK)]);
        assert_eq!(watch.probed(&wlan, &none), [probe("wlan0", IDLE_RECHECK)]);
        assert_eq!(
            watch.probed(&wlan, &Verdict::Open),
            [probe("wlan0", IDLE_RECHECK)]
        );
    }

    #[test]
    fn a_network_that_names_a_portal_in_dhcp_is_one_even_when_the_probe_cannot_get_out() {
        let mut watch = Watch::default();
        let mut wlan = link("wlan0", "Hotel", 5);
        wlan.portal = Some("https://portal.hotel.example/".into());
        watch.observe(std::slice::from_ref(&wlan), t(0));
        let none = Verdict::Unreachable("no answer".into());
        watch.probed(&wlan, &none);
        watch.probed(&wlan, &none);
        assert_eq!(
            watch.probed(&wlan, &none),
            [
                Job::Open {
                    link: "wlan0".into(),
                    url: "https://portal.hotel.example/".into()
                },
                probe("wlan0", RECHECK),
            ]
        );
    }

    #[test]
    fn a_link_that_goes_down_keeps_its_window_for_a_while_and_then_closes_it() {
        let mut watch = Watch::default();
        let wlan = link("wlan0", "Hotel", 5);
        watch.observe(std::slice::from_ref(&wlan), t(0));
        watch.probed(&wlan, &portal());
        let mut down = wlan.clone();
        down.operational = "no-carrier".into();
        assert_eq!(watch.observe(std::slice::from_ref(&down), t(1)), []);
        assert_eq!(watch.observe(std::slice::from_ref(&down), t(10)), []);
        assert_eq!(
            watch.observe(std::slice::from_ref(&down), t(1) + GRACE),
            [Job::Close {
                link: "wlan0".into()
            }]
        );
        // Forgotten: the next time it is up it is a new check.
        assert_eq!(watch.observe(&[wlan], t(100)), [probe("wlan0", SETTLE)]);
    }

    #[test]
    fn a_flap_of_the_link_does_not_close_the_window_and_the_wait_goes_on() {
        let mut watch = Watch::default();
        let wlan = link("wlan0", "Hotel", 5);
        watch.observe(std::slice::from_ref(&wlan), t(0));
        watch.probed(&wlan, &portal());
        let mut down = wlan.clone();
        down.operational = "no-carrier".into();
        assert_eq!(watch.observe(std::slice::from_ref(&down), t(2)), []);
        // Back within the grace, the same network: the recheck that may have been lost is asked for again.
        assert_eq!(
            watch.observe(std::slice::from_ref(&wlan), t(5)),
            [probe("wlan0", SETTLE)]
        );
        assert_eq!(watch.observe(std::slice::from_ref(&wlan), t(6)), []);
        // A second, later flap gets its own full grace.
        assert_eq!(watch.observe(std::slice::from_ref(&down), t(60)), []);
        assert_eq!(
            watch.observe(
                std::slice::from_ref(&down),
                t(60) + GRACE - Duration::from_secs(1)
            ),
            []
        );
        assert!(matches!(
            watch.probed(&wlan, &Verdict::Open)[0],
            Job::SignedIn { .. }
        ));
    }

    #[test]
    fn a_network_that_was_not_waiting_is_forgotten_at_once_when_its_link_goes() {
        let mut watch = Watch::default();
        let wlan = link("wlan0", "Home", 5);
        watch.observe(std::slice::from_ref(&wlan), t(0));
        watch.probed(&wlan, &Verdict::Open);
        let mut down = wlan.clone();
        down.operational = "no-carrier".into();
        assert_eq!(watch.observe(std::slice::from_ref(&down), t(1)), []);
        assert_eq!(watch.observe(&[wlan], t(2)), [probe("wlan0", SETTLE)]);
    }

    #[test]
    fn a_different_network_on_the_same_link_is_a_new_check_and_its_old_window_closes() {
        let mut watch = Watch::default();
        let hotel = link("wlan0", "Hotel", 5);
        watch.observe(std::slice::from_ref(&hotel), t(0));
        watch.probed(&hotel, &portal());
        let cafe = link("wlan0", "Cafe", 9);
        assert_eq!(
            watch.observe(std::slice::from_ref(&cafe), t(0)),
            [
                Job::Close {
                    link: "wlan0".into()
                },
                probe("wlan0", SETTLE)
            ]
        );
        // The probe that was running for the hotel says nothing about the cafe.
        assert_eq!(watch.probed(&hotel, &portal()), []);
        assert_eq!(
            watch.probed(&cafe, &Verdict::Open),
            [probe("wlan0", IDLE_RECHECK)]
        );
    }

    #[test]
    fn links_that_are_not_wifi_or_wired_are_never_probed() {
        let mut watch = Watch::default();
        let mut tunnel = link("tailscale0", "", 1);
        tunnel.kind = "none".into();
        assert_eq!(watch.observe(&[tunnel], t(0)), []);
        assert_eq!(watch.probed(&link("nothing", "", 1), &portal()), []);
    }
}

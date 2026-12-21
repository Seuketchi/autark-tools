//! `autark-portal`: notices a Wi-Fi or wired network that wants a sign-in and opens its login page.
//!
//! ```text
//! autark-portal           watch networkd; for a new network, probe it, and open the login page if it is a portal
//! autark-portal --once    probe the links as they are now and print what was found; opens and changes nothing
//! autark-portal --browser LINK URL   the login window itself (started by the daemon, not by hand)
//! ```
//!
//! It runs as the user. The probe's address is looked up in the network's own DNS server (see the library), and the
//! probe can be changed in `/etc/autark/portal.toml`.

use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use autark_portal::probe::{self, Target, Verdict};
use autark_portal::watch::{Job, Watch};
use autark_portal::{browser, dns, link, notice, window};
use futures_lite::StreamExt;
use zbus::OwnedObjectPath;

const CONFIG: &str = "/etc/autark/portal.toml";
const NETWORKD: &str = "org.freedesktop.network1";
/// A probe waits this long for each step (the DNS answer, the connection, the page).
const STEP: Duration = Duration::from_secs(4);
/// Without any signal, the links are looked at this often (a link that appears is not announced by networkd).
const TICK: Duration = Duration::from_secs(60);
/// After networkd could not list the links, it is asked again this soon.
const RETRY_LIST: Duration = Duration::from_secs(5);

fn main() {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() == Some("--browser") {
        let (Some(link), Some(url), None) = (args.next(), args.next(), args.next()) else {
            eprintln!("usage: autark-portal --browser LINK URL");
            std::process::exit(2);
        };
        if let Err(err) = window::run(&link, &url) {
            eprintln!("autark-portal: {err}");
            std::process::exit(1);
        }
        return;
    }
    let once = std::env::args().skip(1).any(|arg| arg == "--once");
    if std::env::args()
        .skip(1)
        .any(|arg| arg == "--help" || arg == "-h")
    {
        println!("usage: autark-portal [--once]");
        return;
    }
    if let Err(err) = async_io::block_on(run(once)) {
        eprintln!("autark-portal: {err}");
        std::process::exit(1);
    }
}

fn target() -> Target {
    match std::fs::read_to_string(CONFIG) {
        Ok(text) => Target::from_toml(&text).unwrap_or_else(|err| {
            eprintln!("autark-portal: {CONFIG}: {err}; using the default probe");
            Target::default()
        }),
        Err(_) => Target::default(),
    }
}

/// Every link networkd manages, as it describes it now.
async fn links(system: &zbus::Connection) -> zbus::Result<Vec<link::Link>> {
    let listed = system
        .call_method(
            Some(NETWORKD),
            "/org/freedesktop/network1",
            Some("org.freedesktop.network1.Manager"),
            "ListLinks",
            &(),
        )
        .await?;
    let listed: Vec<(i32, String, OwnedObjectPath)> = listed.body().deserialize()?;
    let mut links = Vec::new();
    for (_, name, path) in listed {
        // A link that goes away between the list and its description (a USB adapter pulled) is skipped.
        let described = system
            .call_method(
                Some(NETWORKD),
                path.as_str(),
                Some("org.freedesktop.network1.Link"),
                "Describe",
                &(),
            )
            .await
            .map_err(|err| err.to_string())
            .and_then(|described| {
                described
                    .body()
                    .deserialize::<String>()
                    .map_err(|err| err.to_string())
            });
        match described.and_then(|json| link::parse_describe(&json)) {
            Ok(link) => links.push(link),
            Err(err) => eprintln!("autark-portal: {name}: {err}"),
        }
    }
    Ok(links)
}

fn probe_link(target: &Target, link: &link::Link) -> Verdict {
    probe::run(target, &link.resolvers(), Some(&link.name), STEP)
}

async fn run(once: bool) -> zbus::Result<()> {
    let system = zbus::Connection::system().await?;
    let target = target();
    if once {
        for link in links(&system).await? {
            println!(
                "{}: {} {}{}",
                link.name,
                if link.eligible() {
                    "probed"
                } else {
                    "not probed"
                },
                link.address
                    .map(|a| a.to_string())
                    .unwrap_or_else(|| "no address".into()),
                link.portal
                    .as_deref()
                    .map(|url| format!(", RFC 8910 {url}"))
                    .unwrap_or_default(),
            );
            if link.eligible() {
                let ask: Vec<Ipv4Addr> = link.resolvers();
                println!("  asks {ask:?} for {}", target.host);
                println!("  {:?}", probe_link(&target, &link));
            }
        }
        return Ok(());
    }

    if let Some(dir) = window::state_dir() {
        window::sweep(&dir);
    }
    let session = zbus::Connection::session().await?;
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(NETWORKD)
        .interface("org.freedesktop.DBus.Properties")
        .member("PropertiesChanged")
        .path_namespace("/org/freedesktop/network1")
        .build()?;
    let mut changes = zbus::MessageStream::for_match_rule(rule, &system, None).await?;
    let mut watch = Watch::default();
    let mut due: Vec<(Instant, String)> = Vec::new();
    loop {
        // networkd restarting is waited out, not the end: what is being waited on is kept.
        let now = match links(&system).await {
            Ok(now) => now,
            Err(err) => {
                eprintln!("autark-portal: listing the links: {err}");
                async_io::Timer::after(RETRY_LIST).await;
                continue;
            }
        };
        let mut jobs = watch.observe(&now, Instant::now());
        // The probes that are due, on the links as they are now.
        let mut ripe = Vec::new();
        due.retain(|(at, name)| {
            let ready = *at <= Instant::now();
            if ready {
                ripe.push(name.clone());
            }
            !ready
        });
        for name in ripe {
            if let Some(link) = now.iter().find(|link| link.name == name && link.eligible()) {
                let verdict = probe_link(&target, link);
                eprintln!("autark-portal: {name}: {}", verdict.summary());
                jobs.extend(watch.probed(link, &verdict));
            }
        }
        for job in jobs {
            carry_out(&session, &now, &mut due, job).await;
        }
        let wait = due
            .iter()
            .map(|(at, _)| at.saturating_duration_since(Instant::now()))
            .min()
            .map_or(TICK, |soonest| soonest.min(TICK));
        // A signal, or the next probe, or the tick: whichever is first. Signals that come in a burst count once.
        let signalled = futures_lite::future::or(
            async {
                changes.next().await;
                true
            },
            async {
                async_io::Timer::after(wait).await;
                false
            },
        )
        .await;
        if signalled {
            async_io::Timer::after(Duration::from_millis(500)).await;
            while futures_lite::future::poll_once(changes.next())
                .await
                .flatten()
                .is_some()
            {}
        }
    }
}

/// Asks the link's own DNS for the login page's host and leaves the answer for the window, which tells the browser to
/// use it. The browser's own lookups go through unbound and fail while DoT is blocked. An address needs no lookup.
fn map_host(link: &link::Link, url: &str) {
    let Some(host) = probe::host_of(url) else {
        return;
    };
    if host.parse::<Ipv4Addr>().is_ok() {
        return;
    }
    let Some(dir) = window::state_dir() else {
        return;
    };
    let found = link.resolvers().into_iter().find_map(|server| {
        dns::resolve(server, &host, Some(&link.name), STEP)
            .ok()
            .and_then(|ips| ips.into_iter().find(|ip| probe::usable(*ip)))
    });
    match found {
        Some(ip) => {
            if let Err(err) = window::write_mapping(&dir, &link.name, &host, ip) {
                eprintln!("autark-portal: {}: {err}", link.name);
            }
        }
        None => eprintln!(
            "autark-portal: {}: the link's DNS has no address for {host}",
            link.name
        ),
    }
}

async fn carry_out(
    session: &zbus::Connection,
    now: &[link::Link],
    due: &mut Vec<(Instant, String)>,
    job: Job,
) {
    match job {
        Job::Probe { link, after } => {
            due.retain(|(_, name)| *name != link);
            due.push((Instant::now() + after, link));
        }
        Job::Open { link, url } => {
            let found = now.iter().find(|l| l.name == link);
            let ssid = found.and_then(|l| l.ssid.clone());
            // Only the host is logged: the rest of the address says who and where the owner is.
            let host = probe::host_of(&url).unwrap_or_else(|| "?".to_owned());
            eprintln!("autark-portal: {link}: sign-in page on {host}");
            if window::installed().is_none() {
                eprintln!("autark-portal: no chromium or firefox found, not opening it");
                let _ = notice::send(session, &notice::Event::NeedsSignIn { ssid, url }).await;
                return;
            }
            if let Some(found) = found {
                map_host(found, &url);
            }
            if let Err(err) = browser::open(&link, &url) {
                eprintln!("autark-portal: could not open the sign-in page: {err}");
            }
        }
        Job::SignedIn { link, ssid } => {
            eprintln!("autark-portal: {link}: signed in");
            browser::close(&link);
            let _ = notice::send(session, &notice::Event::Connected { ssid }).await;
        }
        Job::Close { link } => {
            eprintln!("autark-portal: {link}: gone, closing the sign-in window");
            browser::close(&link);
        }
    }
}

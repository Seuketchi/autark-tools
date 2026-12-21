//! The program the login window runs: `autark-portal --browser <link> <url>`.
//!
//! The browser it starts is throwaway: a new empty profile in the runtime directory, private browsing, removed when the
//! browser exits. And it can open the portal's page while DoT is blocked, which a plain browser cannot: it resolves
//! names through unbound, and unbound's only upstream is the blocked DoT. The daemon has already asked the link's own
//! DNS for the page's host and left the answer in a file ([`write_mapping`]); this program tells the browser to use that
//! address for the host:
//!
//! - Chromium (also ungoogled-chromium): `--host-resolver-rules="MAP <host> <ip>"`, a Chromium switch made for this.
//! - Firefox: `user.js` with `network.dns.forceResolve`. Checked on Firefox 158 here: with the pref set to an address
//!   other than loopback, a page on a name that does not resolve was fetched from that address, with the name as
//!   `Host`; with `network.dns.localDomains` it was not (that pref maps names to loopback only). `forceResolve` is one
//!   address for every name, so a page that pulls from other hosts will not fully load; a portal's sign-in page is
//!   normally from the one host.
//!
//! Which browser: the first of `chromium`, `chromium-browser`, `ungoogled-chromium`, `firefox` found on `PATH`.

use std::net::Ipv4Addr;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::probe::{host_of, safe_url};

/// What can be started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Browser {
    Chromium(PathBuf),
    Firefox(PathBuf),
}

/// The first browser in `path` (a `PATH` string). Chromium's family first: it can map a host without a profile file.
pub fn find(path: &str) -> Option<Browser> {
    let in_path = |name: &str| {
        path.split(':')
            .filter(|dir| !dir.is_empty())
            .map(|dir| Path::new(dir).join(name))
            .find(|candidate| candidate.is_file())
    };
    ["chromium", "chromium-browser", "ungoogled-chromium"]
        .iter()
        .find_map(|name| in_path(name))
        .map(Browser::Chromium)
        .or_else(|| in_path("firefox").map(Browser::Firefox))
}

/// [`find`] on this session's `PATH`.
pub fn installed() -> Option<Browser> {
    find(&std::env::var("PATH").unwrap_or_default())
}

/// An interface name that is safe to use in a file name and a unit name: letters, digits, `_`, `.` and `-`, up to 15
/// bytes (the kernel's limit), not starting with a dot.
pub fn safe_link(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 15
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// Where this program keeps its files: `$XDG_RUNTIME_DIR/autark-portal`. There is no fallback to `/tmp`.
pub fn state_dir() -> Option<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").filter(|dir| !dir.is_empty())?;
    Some(PathBuf::from(runtime).join("autark-portal"))
}

fn mapping_file(dir: &Path, link: &str) -> PathBuf {
    dir.join(format!("hosts-{link}"))
}

fn profile_dir(dir: &Path, link: &str) -> PathBuf {
    dir.join(format!("profile-{link}"))
}

fn private_dir(path: &Path) -> std::io::Result<()> {
    match std::fs::DirBuilder::new().mode(0o700).create(path) {
        Err(err) if err.kind() != std::io::ErrorKind::AlreadyExists => Err(err),
        _ => Ok(()),
    }
}

/// Records that `host` is at `ip` for the window of `link`. Only a plain host name and an address are written.
pub fn write_mapping(dir: &Path, link: &str, host: &str, ip: Ipv4Addr) -> Result<(), String> {
    if !safe_link(link) || host_of(&format!("http://{host}/")).as_deref() != Some(host) {
        return Err("not a link or a host name".to_owned());
    }
    private_dir(dir).map_err(|err| err.to_string())?;
    std::fs::write(mapping_file(dir, link), format!("{host} {ip}\n")).map_err(|err| err.to_string())
}

/// The address recorded for `host` on `link`, if the file is about that host.
pub fn read_mapping(dir: &Path, link: &str, host: &str) -> Option<Ipv4Addr> {
    let text = std::fs::read_to_string(mapping_file(dir, link)).ok()?;
    let (named, ip) = text.trim().split_once(' ')?;
    (named == host).then(|| ip.parse().ok()).flatten()
}

/// The Firefox profile's `user.js`: private browsing, nothing sent anywhere, no first-run pages, no DoH of its own, and
/// the host mapping when there is one.
pub fn user_js(ip: Option<Ipv4Addr>) -> String {
    let mut js = String::new();
    for (name, value) in [
        ("browser.privatebrowsing.autostart", "true"),
        ("browser.shell.checkDefaultBrowser", "false"),
        ("browser.aboutwelcome.enabled", "false"),
        ("browser.startup.homepage_override.mstone", "\"ignore\""),
        ("datareporting.policy.dataSubmissionEnabled", "false"),
        ("toolkit.telemetry.reportingpolicy.firstRun", "false"),
        ("network.captive-portal-service.enabled", "false"),
        ("network.trr.mode", "5"),
    ] {
        js.push_str(&format!("user_pref(\"{name}\", {value});\n"));
    }
    if let Some(ip) = ip {
        js.push_str(&format!(
            "user_pref(\"network.dns.forceResolve\", \"{ip}\");\n"
        ));
    }
    js
}

/// The arguments for Chromium: a profile of its own, no first-run, and the mapping if there is one.
pub fn chromium_args(profile: &Path, mapping: Option<(&str, Ipv4Addr)>, url: &str) -> Vec<String> {
    let mut args = vec![
        format!("--user-data-dir={}", profile.display()),
        "--no-first-run".to_owned(),
        "--no-default-browser-check".to_owned(),
        "--incognito".to_owned(),
    ];
    if let Some((host, ip)) = mapping {
        args.push(format!("--host-resolver-rules=MAP {host} {ip}"));
    }
    args.extend(["--new-window".to_owned(), url.to_owned()]);
    args
}

/// The arguments for Firefox: the profile (with its `user.js`), a window of its own, and the address.
pub fn firefox_args(profile: &Path, url: &str) -> Vec<String> {
    vec![
        "--no-remote".to_owned(),
        "--profile".to_owned(),
        profile.display().to_string(),
        "--new-window".to_owned(),
        url.to_owned(),
    ]
}

/// Removes what the window of `link` left: its profile and its mapping.
pub fn cleanup(dir: &Path, link: &str) {
    if safe_link(link) {
        let _ = std::fs::remove_dir_all(profile_dir(dir, link));
        let _ = std::fs::remove_file(mapping_file(dir, link));
    }
}

/// Removes every profile and mapping in `dir`: what an earlier run of the daemon left when it was killed.
pub fn sweep(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("profile-") {
            let _ = std::fs::remove_dir_all(entry.path());
        } else if name.starts_with("hosts-") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Runs the browser on `url` for `link` and waits for it to exit, then removes the profile.
pub fn run(link: &str, url: &str) -> Result<(), String> {
    let url = safe_url(url).ok_or("not a web address")?;
    if !safe_link(link) {
        return Err("not a link name".to_owned());
    }
    let dir = state_dir().ok_or("no XDG_RUNTIME_DIR")?;
    let browser = installed().ok_or("no browser found (chromium or firefox)")?;
    let host = host_of(&url);
    let mapping = host
        .as_deref()
        .and_then(|host| read_mapping(&dir, link, host).map(|ip| (host, ip)));
    private_dir(&dir).map_err(|err| err.to_string())?;
    let profile = profile_dir(&dir, link);
    let _ = std::fs::remove_dir_all(&profile);
    private_dir(&profile).map_err(|err| err.to_string())?;
    let (program, args) = match &browser {
        Browser::Chromium(path) => (path, chromium_args(&profile, mapping, &url)),
        Browser::Firefox(path) => {
            std::fs::write(profile.join("user.js"), user_js(mapping.map(|(_, ip)| ip)))
                .map_err(|err| err.to_string())?;
            (path, firefox_args(&profile, &url))
        }
    };
    let status = Command::new(program).args(args).status();
    let _ = std::fs::remove_dir_all(&profile);
    status.map_err(|err| format!("{}: {err}", program.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "autark-portal-window-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn executable(dir: &Path, name: &str) {
        std::fs::write(dir.join(name), "#!/bin/sh\n").unwrap();
    }

    #[test]
    fn chromium_is_preferred_and_firefox_is_the_fallback() {
        let (a, b) = (temp("find-a"), temp("find-b"));
        let path = format!("{}:{}", a.display(), b.display());
        assert_eq!(find(&path), None);
        executable(&b, "firefox");
        assert_eq!(find(&path), Some(Browser::Firefox(b.join("firefox"))));
        executable(&a, "ungoogled-chromium");
        assert_eq!(
            find(&path),
            Some(Browser::Chromium(a.join("ungoogled-chromium")))
        );
        executable(&b, "chromium");
        assert_eq!(find(&path), Some(Browser::Chromium(b.join("chromium"))));
        assert_eq!(find(""), None);
    }

    #[test]
    fn chromium_maps_the_host_to_the_address_the_link_gave() {
        let args = chromium_args(
            Path::new("/run/user/1/autark-portal/profile-wlan0"),
            Some(("login.hotel.example", Ipv4Addr::new(10, 1, 2, 3))),
            "http://login.hotel.example/guest",
        );
        assert!(
            args.contains(&"--host-resolver-rules=MAP login.hotel.example 10.1.2.3".to_owned()),
            "{args:?}"
        );
        assert!(
            args.contains(&"--user-data-dir=/run/user/1/autark-portal/profile-wlan0".to_owned())
        );
        assert_eq!(args.last().unwrap(), "http://login.hotel.example/guest");
        let none = chromium_args(Path::new("/p"), None, "http://x.example/");
        assert!(!none.iter().any(|arg| arg.contains("host-resolver-rules")));
    }

    #[test]
    fn firefox_forces_the_one_address_and_keeps_to_itself() {
        let js = user_js(Some(Ipv4Addr::new(10, 1, 2, 3)));
        assert!(js.contains("user_pref(\"network.dns.forceResolve\", \"10.1.2.3\");"));
        assert!(js.contains("user_pref(\"browser.privatebrowsing.autostart\", true);"));
        assert!(
            js.contains("user_pref(\"network.trr.mode\", 5);"),
            "its own DoH is off"
        );
        assert!(!user_js(None).contains("forceResolve"));
        let args = firefox_args(Path::new("/p"), "http://x.example/");
        assert_eq!(
            args,
            [
                "--no-remote",
                "--profile",
                "/p",
                "--new-window",
                "http://x.example/"
            ]
        );
    }

    #[test]
    fn a_mapping_is_only_read_for_the_host_it_was_written_for() {
        let dir = temp("mapping");
        write_mapping(
            &dir,
            "wlan0",
            "login.hotel.example",
            Ipv4Addr::new(10, 1, 2, 3),
        )
        .unwrap();
        assert_eq!(
            read_mapping(&dir, "wlan0", "login.hotel.example"),
            Some(Ipv4Addr::new(10, 1, 2, 3))
        );
        assert_eq!(
            read_mapping(&dir, "wlan0", "bank.example"),
            None,
            "another host"
        );
        assert_eq!(
            read_mapping(&dir, "wlan1", "login.hotel.example"),
            None,
            "another link"
        );
        cleanup(&dir, "wlan0");
        assert_eq!(read_mapping(&dir, "wlan0", "login.hotel.example"), None);
    }

    #[test]
    fn nothing_odd_is_written_as_a_link_or_a_host() {
        let dir = temp("odd");
        for (link, host) in [
            ("../x", "a.example"),
            ("", "a.example"),
            ("wlan0", "a b"),
            ("wlan0", "a.example\nb"),
            ("wlan0", "[::1]"),
        ] {
            assert!(
                write_mapping(&dir, link, host, Ipv4Addr::LOCALHOST).is_err(),
                "{link:?} {host:?}"
            );
        }
        assert!(safe_link("wlan0") && safe_link("enp4s0") && safe_link("wl-x_1.2"));
        for bad in ["", ".hidden", "a/b", "0123456789abcdef", "a b", "a\\b"] {
            assert!(!safe_link(bad), "{bad:?}");
        }
    }

    #[test]
    fn sweep_removes_what_an_earlier_run_left_and_nothing_else() {
        let dir = temp("sweep");
        std::fs::create_dir_all(profile_dir(&dir, "wlan0")).unwrap();
        std::fs::write(mapping_file(&dir, "wlan0"), "a.example 10.0.0.1\n").unwrap();
        std::fs::write(dir.join("keep"), "").unwrap();
        sweep(&dir);
        assert!(!profile_dir(&dir, "wlan0").exists() && !mapping_file(&dir, "wlan0").exists());
        assert!(dir.join("keep").exists());
        sweep(&dir.join("missing"));
    }

    #[test]
    fn cleanup_removes_the_profile_and_only_that_links() {
        let dir = temp("cleanup");
        for link in ["wlan0", "wlan1"] {
            std::fs::create_dir_all(profile_dir(&dir, link)).unwrap();
            std::fs::write(profile_dir(&dir, link).join("user.js"), "").unwrap();
        }
        cleanup(&dir, "wlan0");
        assert!(!profile_dir(&dir, "wlan0").exists());
        assert!(profile_dir(&dir, "wlan1").exists());
        cleanup(&dir, "../etc");
    }
}

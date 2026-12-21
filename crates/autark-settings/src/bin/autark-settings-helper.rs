//! `autark-settings-helper <verb> …`: the root half of Settings. Settings runs it through `sudo` with the password you type
//! there; it's installed in `/usr/libexec/autark/`. It does only what the verbs below say, checks every argument before
//! it touches anything, and runs other programs without a shell. A new password comes on standard input, after the line
//! sudo reads for itself.
//!
//! ```text
//! resolved-dns default | network | custom <server>…   which DNS servers (a server is an address, or address#name for TLS)
//! resolved-tls yes | opportunistic | no                encrypted DNS
//! resolved-multicast yes | no                          LLMNR and mDNS, together
//! service enable | disable bluetooth | nftables        start now and at boot, or stop now and at boot
//! timezone <zone>      ntp on | off      locale <LANG>
//! user-add <name> yes | no                             the second yes or no is administrator; password on stdin
//! user-password <name>                                 new password on stdin
//! user-fullname <name> <text>    user-admin <name> yes | no    user-shell <name> <shell>
//! user-remove <name> keep-home | remove-home
//! pkg-check            pkg-upgrade
//! pkg-install <name>…  pkg-remove <name>…              optional features only: a recipe with a `group=`, in the root-owned folder
//! wifi-private-address get <ssid> <kind>               on | off: iwd's AlwaysRandomizeAddress for a saved network
//! wifi-private-address set <ssid> <kind> on | off      kind is psk, open or 8021x
//! lid default | sleep | lock | ignore                  what closing the lid does (logind's HandleLidSwitch…), reloaded at once
//! ```

use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::net::IpAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const RESOLVED_DIR: &str = "/etc/systemd/resolved.conf.d";
/// resolved reads its drop-ins in name order and the last one wins. This name sorts after `zz-autark-unbound.conf` (the
/// local blocker's, from the system), so a server picked in Settings is the one used.
const RESOLVED_DROPIN: &str = "zzz-autark-settings.conf";
/// The name Settings used before; it sorted before the blocker's file, which then undid it. Moved on the next change.
const OLD_RESOLVED_DROPIN: &str = "zz-autark-settings.conf";
/// The system's file that sends every lookup to the local unbound, which blocks ads and trackers and encrypts the rest.
const BLOCKER_DROPIN: &str = "zz-autark-unbound.conf";
/// Keys whose value is a list: a non-empty line adds to the list, an empty one clears it.
const LIST_KEYS: [&str; 3] = ["DNS", "FallbackDNS", "Domains"];
const NETWORK_DIR: &str = "/etc/systemd/network";
const NETWORK_DROPIN: &str = "zz-autark-dns.conf";
const PATH: &str = "/usr/sbin:/usr/bin:/sbin:/bin";
const IWD_DIR: &str = "/var/lib/iwd";
const LOGIND_DIR: &str = "/etc/systemd/logind.conf.d";
const LID_DROPIN: &str = "zz-autark-lid.conf";
const SERVICES: [&str; 2] = ["bluetooth", "nftables"];

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    // sudo has set this; without it the "me" checks below can't know who to protect.
    let caller = std::env::var("SUDO_USER").unwrap_or_default();
    match run(&args, &caller) {
        Ok(text) => {
            if !text.is_empty() {
                println!("{text}");
            }
        }
        Err(error) => {
            eprintln!("autark-settings-helper: {error}");
            std::process::exit(1);
        }
    }
}

fn run(args: &[&str], caller: &str) -> Result<String, String> {
    match args {
        ["resolved-dns", "default"] => resolved_dns(&Dns::Default),
        ["resolved-dns", "network"] => resolved_dns(&Dns::Network),
        ["resolved-dns", "custom", servers @ ..] => {
            let servers = servers
                .iter()
                .map(|server| valid_server(server))
                .collect::<Result<Vec<_>, _>>()?;
            if servers.is_empty() || servers.len() > 6 {
                return Err("give one to six DNS servers".into());
            }
            resolved_dns(&Dns::Custom(servers))
        }
        ["resolved-tls", mode @ ("yes" | "opportunistic" | "no")] => {
            resolved_tls_in(Path::new(RESOLVED_DIR), mode)?;
            restart_resolved()
        }
        ["resolved-multicast", mode @ ("yes" | "no")] => {
            resolved_set_in(
                Path::new(RESOLVED_DIR),
                &[
                    ("LLMNR", Some((*mode).to_owned())),
                    ("MulticastDNS", Some((*mode).to_owned())),
                ],
            )?;
            restart_resolved()
        }
        ["service", action @ ("enable" | "disable"), unit] if SERVICES.contains(unit) => {
            service(action, unit)
        }
        ["timezone", zone] => {
            check_zone(zone)?;
            command("timedatectl", &["set-timezone", zone])
        }
        ["ntp", mode @ ("on" | "off")] => command(
            "timedatectl",
            &["set-ntp", if *mode == "on" { "true" } else { "false" }],
        ),
        ["locale", locale] => {
            check_locale(locale)?;
            command("localectl", &["set-locale", &format!("LANG={locale}")])
        }
        ["user-add", name, admin @ ("yes" | "no")] => user_add(name, *admin == "yes"),
        ["user-password", name] => user_password(name),
        ["user-fullname", name, text] => {
            person(name, caller, false)?;
            valid_full_name(text)?;
            command("usermod", &["-c", text, name])
        }
        ["user-admin", name, admin @ ("yes" | "no")] => user_admin(name, *admin == "yes", caller),
        ["user-shell", name, shell] => {
            person(name, caller, false)?;
            check_shell(shell)?;
            command("usermod", &["-s", shell, name])
        }
        ["user-remove", name, home @ ("keep-home" | "remove-home")] => {
            person(name, caller, true)?;
            if administrators().iter().all(|admin| admin == name) {
                return Err("that's the only administrator; make someone else one first".into());
            }
            command(
                "userdel",
                &if *home == "remove-home" {
                    vec!["-r", *name]
                } else {
                    vec![*name]
                },
            )
        }
        ["wifi-private-address", "get", ssid, kind] => {
            wifi_private_address(Path::new(IWD_DIR), None, ssid, kind)
        }
        [
            "wifi-private-address",
            "set",
            ssid,
            kind,
            state @ ("on" | "off"),
        ] => wifi_private_address(Path::new(IWD_DIR), Some(*state == "on"), ssid, kind),
        ["lid", action @ ("default" | "sleep" | "lock" | "ignore")] => {
            lid_in(Path::new(LOGIND_DIR), action)?;
            // A reload, not a restart: logind keeps its sessions and inhibitors and re-reads its configuration.
            // It is Type=notify-reload, so this waits for the reload and says if it failed.
            command("systemctl", &["reload", "systemd-logind.service"])?;
            Ok(format!("closing the lid: {action}"))
        }
        ["pkg-check"] => {
            check_recipes()?;
            command("autark-pkg", &["-n", "upgrade"])
        }
        ["pkg-upgrade"] => {
            check_recipes()?;
            command("autark-pkg", &["upgrade"])
        }
        [verb @ ("pkg-install" | "pkg-remove"), names @ ..] => {
            // The folder is vetted before anything in it is parsed, as the upgrade verbs do.
            check_recipes()?;
            let names = feature_names(names, Path::new(RECIPES))?;
            let args = pkg_args(*verb == "pkg-install", &names);
            command(
                "autark-pkg",
                &args.iter().map(String::as_str).collect::<Vec<_>>(),
            )
        }
        _ => Err(format!("not something it does: {}", args.join(" "))),
    }
}

// ---- checks (each one is tested)

/// A DNS server: an IPv4 or IPv6 address, then optionally `#` and the name its certificate carries.
fn valid_server(server: &str) -> Result<String, String> {
    let (address, name) = match server.split_once('#') {
        Some((address, name)) => (address, Some(name)),
        None => (server, None),
    };
    address
        .parse::<IpAddr>()
        .map_err(|_| format!("{server:?} isn't an IP address"))?;
    if let Some(name) = name {
        let fine = !name.is_empty()
            && name.len() <= 253
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
        if !fine {
            return Err(format!("{name:?} isn't a host name"));
        }
    }
    Ok(server.to_owned())
}

/// A login name as useradd allows them, kept strict.
fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_lowercase() || first == '_')
        && name.len() <= 32
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

/// The "full name" field of an account: no separators the file uses, nothing unprintable.
fn valid_full_name(text: &str) -> Result<(), String> {
    let fine = text.len() <= 60
        && !text
            .chars()
            .any(|c| c.is_control() || matches!(c, ':' | ',' | '=' | '\\' | '"'));
    if fine {
        Ok(())
    } else {
        Err("a name can't have colons, commas, equals signs, quotes or backslashes, and no more than 60 characters".into())
    }
}

fn valid_password(password: &str) -> Result<(), String> {
    if password.is_empty() || password.contains(['\n', '\r', '\0']) {
        Err("that password can't be used".into())
    } else {
        Ok(())
    }
}

fn check_zone(zone: &str) -> Result<(), String> {
    let fine = !zone.is_empty()
        && !zone.starts_with('/')
        && !zone.contains("..")
        && zone
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '-' | '+'));
    if fine && Path::new("/usr/share/zoneinfo").join(zone).is_file() {
        Ok(())
    } else {
        Err(format!("{zone:?} isn't a time zone"))
    }
}

fn check_locale(locale: &str) -> Result<(), String> {
    let fine = !locale.is_empty()
        && locale
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-' | '@'));
    let known = command("locale", &["-a"])
        .unwrap_or_default()
        .lines()
        .any(|line| line.replace(".utf8", ".UTF-8") == locale || line == locale);
    if fine && known {
        Ok(())
    } else {
        Err(format!("{locale:?} isn't a locale this system has"))
    }
}

fn check_shell(shell: &str) -> Result<(), String> {
    let listed = std::fs::read_to_string("/etc/shells")
        .unwrap_or_default()
        .lines()
        .any(|line| line == shell);
    if listed && Path::new(shell).is_file() {
        Ok(())
    } else {
        Err(format!("{shell:?} isn't a shell this system lists"))
    }
}

const RECIPES: &str = "/usr/src/autark/scripts/pkg";
/// How many packages one call takes; Settings sends more in batches of this many.
const MAX_NAMES: usize = 32;

/// A package name as recipes are named: lower-case letters, digits and `+ . _ -`, starting with a letter or digit, so
/// it can't be a path, an option or `..`.
fn valid_package(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && name.len() <= 64
        && !name.contains("..")
        && bytes.all(|byte| {
            byte.is_ascii_lowercase()
                || byte.is_ascii_digit()
                || matches!(byte, b'+' | b'.' | b'_' | b'-')
        })
}

/// What `autark-pkg` is run with: `install --no-arch <names>` (a name without a recipe is an error, never an import
/// from Arch), or `remove <names>`. The names have been through [`feature_names`].
fn pkg_args(install: bool, names: &[String]) -> Vec<String> {
    let mut args: Vec<String> = if install {
        vec!["install".to_owned(), "--no-arch".to_owned()]
    } else {
        vec!["remove".to_owned()]
    };
    args.extend(names.iter().cloned());
    args
}

/// The names Settings may install or remove: each has a valid name, and a recipe of that name in `dir` that
/// declares a `group=`, so the base system (a recipe without one) can't be removed from here. Call `check_recipes`
/// first: it says the folder is root's, which is what makes parsing its files safe.
fn feature_names(names: &[&str], dir: &Path) -> Result<Vec<String>, String> {
    if names.is_empty() || names.len() > MAX_NAMES {
        return Err("one to 32 package names at a time".into());
    }
    names
        .iter()
        .map(|name| {
            if !valid_package(name) {
                return Err(format!("{name:?} isn't a package name"));
            }
            let file = format!("{name}.sh");
            let path = dir.join(&file);
            let meta = std::fs::symlink_metadata(&path)
                .map_err(|_| format!("there is no recipe for {name}"))?;
            if !meta.is_file() {
                return Err(format!("the recipe for {name} isn't a plain file"));
            }
            let text =
                std::fs::read_to_string(&path).map_err(|error| format!("{file}: {error}"))?;
            let recipe = autark_pkg::recipe::Recipe::parse(&text, &file)
                .map_err(|error| error.to_string())?;
            // Recipes are keyed by their `name=`, so the file has to be the one that says it is this package.
            if recipe.name != *name {
                return Err(format!(
                    "the recipe {file} is for {}, not {name}",
                    recipe.name
                ));
            }
            if recipe.group.is_none() {
                return Err(format!("{name} isn't an optional feature"));
            }
            Ok((*name).to_owned())
        })
        .collect()
}

/// `autark-pkg` runs the recipes' scripts as root, so they must be root's and nobody else's to write: a recipes folder
/// (or a file or parent in it) that a user could change would hand that user root.
fn check_recipes() -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let mut path = Path::new(RECIPES).to_path_buf();
    let meta = std::fs::metadata(&path)
        .map_err(|_| format!("the package recipes aren't installed ({RECIPES})"))?;
    if !meta.is_dir() {
        return Err(format!("{RECIPES} isn't a folder"));
    }
    loop {
        let meta =
            std::fs::metadata(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        if meta.uid() != 0 || meta.mode() & 0o022 != 0 {
            return Err(format!(
                "{} isn't owned by root or can be written by others, so Settings won't run its scripts as root",
                path.display()
            ));
        }
        if !path.pop() || path == Path::new("/") {
            return Ok(());
        }
    }
}

// ---- accounts

struct Passwd {
    name: String,
    uid: u32,
}

fn passwd() -> Vec<Passwd> {
    std::fs::read_to_string("/etc/passwd")
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let fields: Vec<&str> = line.split(':').collect();
            Some(Passwd {
                name: (*fields.first()?).to_owned(),
                uid: fields.get(2)?.parse().ok()?,
            })
        })
        .collect()
}

/// The members of the administrators' group.
fn administrators() -> Vec<String> {
    let group = std::fs::read_to_string("/etc/group").unwrap_or_default();
    let line = group
        .lines()
        .find(|line| line.starts_with("wheel:"))
        .unwrap_or("");
    line.split(':')
        .nth(3)
        .unwrap_or("")
        .split(',')
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Whether `name` is a person's account Settings may change: it exists, isn't root or a system account, and (when
/// `not_me`) isn't the account asking.
fn person(name: &str, caller: &str, not_me: bool) -> Result<(), String> {
    if !valid_name(name) {
        return Err(format!("{name:?} isn't a user name"));
    }
    match passwd().iter().find(|account| account.name == name) {
        Some(account) if account.uid >= 1000 && account.uid < 65000 => {}
        Some(_) => return Err(format!("{name} is a system account")),
        None => return Err(format!("there's no account called {name}")),
    }
    if not_me && name == caller {
        return Err("you can't remove the account you're logged in as".into());
    }
    Ok(())
}

fn user_add(name: &str, admin: bool) -> Result<String, String> {
    if !valid_name(name) {
        return Err(format!(
            "{name:?} isn't a good user name: lower-case letters, digits, - and _, starting with a letter"
        ));
    }
    if passwd().iter().any(|account| account.name == name) {
        return Err(format!("there's already an account called {name}"));
    }
    let password = read_password()?;
    let mut args = vec!["-m", "-s", "/bin/bash"];
    if admin {
        args.extend(["-G", "wheel"]);
    }
    args.push(name);
    command("useradd", &args)?;
    set_password(name, &password)?;
    Ok(format!("added {name}"))
}

fn user_password(name: &str) -> Result<String, String> {
    person(name, "", false)?;
    let password = read_password()?;
    set_password(name, &password)?;
    Ok(format!("changed the password for {name}"))
}

fn user_admin(name: &str, admin: bool, caller: &str) -> Result<String, String> {
    person(name, caller, false)?;
    let admins = administrators();
    if admin {
        return command("usermod", &["-aG", "wheel", name]);
    }
    if name == caller {
        return Err(
            "you can't take administrator rights from the account you're logged in as".into(),
        );
    }
    if admins.iter().all(|member| member == name) {
        return Err("that's the only administrator".into());
    }
    command("gpasswd", &["-d", name, "wheel"])
}

fn read_password() -> Result<String, String> {
    let mut line = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut line)
        .map_err(|error| error.to_string())?;
    let password = line.trim_end_matches(['\n', '\r']).to_owned();
    valid_password(&password)?;
    Ok(password)
}

fn set_password(name: &str, password: &str) -> Result<(), String> {
    let mut child = Command::new("chpasswd")
        .env_clear()
        .env("PATH", PATH)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("chpasswd: {error}"))?;
    child
        .stdin
        .take()
        .ok_or("chpasswd: no input")?
        .write_all(format!("{name}:{password}\n").as_bytes())
        .map_err(|error| error.to_string())?;
    let output = child
        .wait_with_output()
        .map_err(|error| error.to_string())?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "chpasswd: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

// ---- DNS

enum Dns {
    /// Autark's own choice: take our override away, so the system's files decide (the local blocker where it's
    /// installed, Quad9 over TLS in `autark-dns.conf` where it isn't).
    Default,
    /// What the network's DHCP says.
    Network,
    Custom(Vec<String>),
}

/// The settings drop-in as keys and values. A list key's last line is its value: the empty line before it only clears.
fn parse_dropin(text: &str) -> BTreeMap<String, String> {
    text.lines()
        .filter(|line| !line.trim_start().starts_with(['#', ';']))
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.trim().to_owned(), value.trim().to_owned()))
        .collect()
}

fn render_dropin(values: &BTreeMap<String, String>) -> String {
    let mut text = String::from(
        "# Written by Settings (autark-settings-helper). Delete this file to go back to Autark's defaults.\n[Resolve]\n",
    );
    for (key, value) in values {
        // DNS= adds to what earlier files listed, so a list is cleared first; otherwise the blocker's or Quad9's
        // servers would still be asked beside ours.
        if LIST_KEYS.contains(&key.as_str()) && !value.is_empty() {
            text.push_str(&format!("{key}=\n"));
        }
        text.push_str(&format!("{key}={value}\n"));
    }
    text
}

/// What the drop-in in `dir` says now: the file with today's name, or else the one with the old name.
fn read_dropin(dir: &Path) -> BTreeMap<String, String> {
    let text = std::fs::read_to_string(dir.join(RESOLVED_DROPIN))
        .or_else(|_| std::fs::read_to_string(dir.join(OLD_RESOLVED_DROPIN)))
        .unwrap_or_default();
    parse_dropin(&text)
}

/// Changes keys of the drop-in in `dir` (None removes one), writes it under the name that sorts last, and removes the
/// file with the old name.
fn resolved_set_in(dir: &Path, changes: &[(&str, Option<String>)]) -> Result<(), String> {
    let mut values = read_dropin(dir);
    for (key, value) in changes {
        match value {
            Some(value) => values.insert((*key).to_owned(), value.clone()),
            None => values.remove(*key),
        };
    }
    let path = dir.join(RESOLVED_DROPIN);
    if values.is_empty() {
        let _ = std::fs::remove_file(&path);
    } else {
        write_file(&path, &render_dropin(&values))?;
    }
    match std::fs::remove_file(dir.join(OLD_RESOLVED_DROPIN)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("{OLD_RESOLVED_DROPIN}: {error}"))
        }
        _ => Ok(()),
    }
}

fn restart_resolved() -> Result<String, String> {
    command("systemctl", &["restart", "systemd-resolved"])
}

/// Encrypted DNS for the servers picked here. With the blocker in charge it means nothing (resolved talks to unbound on
/// the laptop itself, and unbound does the encrypting), and "Required" would break every lookup, so it's refused.
fn resolved_tls_in(dir: &Path, mode: &str) -> Result<(), String> {
    if dir.join(BLOCKER_DROPIN).exists() && !read_dropin(dir).contains_key("DNS") {
        return Err(
            "Autark's blocker already sends lookups encrypted; pick other servers first to choose this".into(),
        );
    }
    resolved_set_in(dir, &[("DNSOverTLS", Some(mode.to_owned()))])
}

/// The resolved half of a DNS change, in `dir`.
fn resolved_dns_in(dir: &Path, mode: &Dns) -> Result<(), String> {
    match mode {
        Dns::Default => {
            // Everything this pane set about servers goes, encryption too: "When the server can", left behind by
            // "From the network", would otherwise quietly weaken Autark's "Required".
            resolved_set_in(
                dir,
                &[
                    ("DNS", None),
                    ("FallbackDNS", None),
                    ("DNSOverTLS", None),
                    ("Domains", None),
                ],
            )
        }
        Dns::Network => {
            // An empty DNS= clears the system's servers; DHCP's then stand alone. The blocker's Domains=~. would keep
            // every name on the (now empty) global list, so it goes too.
            resolved_set_in(
                dir,
                &[
                    ("DNS", Some(String::new())),
                    ("FallbackDNS", Some(String::new())),
                    ("Domains", Some(String::new())),
                    ("DNSOverTLS", Some("opportunistic".to_owned())),
                ],
            )
        }
        Dns::Custom(servers) => {
            let mut changes = vec![
                ("DNS", Some(servers.join(" "))),
                ("FallbackDNS", Some(String::new())),
                ("Domains", None),
            ];
            // The blocker's file says DNSOverTLS=no and ours now comes after it, so ours says something: required
            // when every server has a name to check, else when the server can.
            if !read_dropin(dir).contains_key("DNSOverTLS") {
                let named = servers.iter().all(|server| server.contains('#'));
                changes.push((
                    "DNSOverTLS",
                    Some(if named { "yes" } else { "opportunistic" }.to_owned()),
                ));
            }
            resolved_set_in(dir, &changes)
        }
    }
}

fn resolved_dns(mode: &Dns) -> Result<String, String> {
    network_dropins_in(
        Path::new(NETWORK_DIR),
        match mode {
            Dns::Default => None,
            Dns::Network => Some(true),
            Dns::Custom(_) => Some(false),
        },
    )?;
    command("networkctl", &["reload"])?;
    resolved_dns_in(Path::new(RESOLVED_DIR), mode)?;
    restart_resolved()?;
    Ok("DNS changed".into())
}

/// Tells every `.network` file in `dir` to use (`Some(true)`) or ignore (`Some(false)`) the DNS servers DHCP and router
/// advertisements hand out, or (`None`) leaves it to the file. The system's files say no, so "From the network" has to
/// say yes.
fn network_dropins_in(dir: &Path, use_dns: Option<bool>) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path
            .extension()
            .is_none_or(|extension| extension != "network")
        {
            continue;
        }
        let folder: PathBuf = PathBuf::from(format!("{}.d", path.display()));
        let file = folder.join(NETWORK_DROPIN);
        if let Some(on) = use_dns {
            std::fs::create_dir_all(&folder)
                .map_err(|error| format!("{}: {error}", folder.display()))?;
            let word = if on { "yes" } else { "no" };
            write_file(
                &file,
                &format!(
                    "# Written by Settings (autark-settings-helper): use the DNS servers chosen there.\n[DHCPv4]\nUseDNS={word}\n[DHCPv6]\nUseDNS={word}\n[IPv6AcceptRA]\nUseDNS={word}\n"
                ),
            )?;
        } else if file.exists() {
            let _ = std::fs::remove_file(&file);
            let _ = std::fs::remove_dir(&folder);
        }
    }
    Ok(())
}

// ---- the lid

/// What logind does on a lid close with the laptop on battery, on external power and docked (a display connected), for
/// each choice; `default` is no drop-in at all, so logind's own: sleep, except when docked.
fn lid_values(action: &str) -> Option<[&'static str; 3]> {
    match action {
        "sleep" => Some(["suspend"; 3]),
        "lock" => Some(["lock"; 3]),
        "ignore" => Some(["ignore"; 3]),
        _ => None,
    }
}

/// Writes (or, for `default`, removes) the lid drop-in in `dir`.
fn lid_in(dir: &Path, action: &str) -> Result<(), String> {
    let file = dir.join(LID_DROPIN);
    match lid_values(action) {
        Some([battery, power, docked]) => write_file(
            &file,
            &format!(
                "# Written by Settings (autark-settings-helper). Delete this file to go back to logind's defaults.\n[Login]\nHandleLidSwitch={battery}\nHandleLidSwitchExternalPower={power}\nHandleLidSwitchDocked={docked}\n"
            ),
        ),
        None => match std::fs::remove_file(&file) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                Err(format!("{}: {error}", file.display()))
            }
            _ => Ok(()),
        },
    }
}

// ---- running things

fn service(action: &str, unit: &str) -> Result<String, String> {
    let unit = format!("{unit}.service");
    match action {
        "enable" => {
            command("systemctl", &["enable", "--now", &unit])?;
            if unit == "bluetooth.service" {
                let _ = command("rfkill", &["unblock", "bluetooth"]);
            }
            Ok(format!("{unit} is on"))
        }
        _ => command("systemctl", &["disable", "--now", &unit]),
    }
}

/// Runs a program (no shell, a known PATH) and gives its output, or what it complained of.
fn command(program: &str, args: &[&str]) -> Result<String, String> {
    let output = Command::new(program)
        .args(args)
        .env_clear()
        .env("PATH", PATH)
        .env("LANG", "C.UTF-8")
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("{program}: {error}"))?;
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    let said = String::from_utf8_lossy(&output.stderr).into_owned();
    if output.status.success() {
        text.push_str(&said);
        return Ok(text.trim_end().to_owned());
    }
    Err(format!(
        "{program}: {}",
        if said.trim().is_empty() {
            text.trim()
        } else {
            said.trim()
        }
    ))
}

/// Replaces a file whole, so nothing reads half of it.
fn write_file(path: &Path, text: &str) -> Result<(), String> {
    let result = (|| {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let temporary = path.with_extension("new");
        let mut file = std::fs::File::create(&temporary)?;
        file.write_all(text.as_bytes())?;
        file.set_permissions(std::fs::Permissions::from_mode(0o644))?;
        file.sync_all()?;
        std::fs::rename(&temporary, path)
    })();
    result.map_err(|error| format!("{}: {error}", path.display()))
}

// ---- iwd's saved networks

/// The file iwd keeps a saved network in, by iwd's own rule (iwd.network(5), NAMING; `storage_network_ssid_to_path` in
/// iwd's `src/storage.c`): the SSID as it is when it holds only ASCII letters, digits, spaces, `-` and `_`, otherwise `=`
/// and the SSID's bytes in lower-case hex; then `.` and the security type. An SSID with a `/` or `..` in it is never
/// a path, because it is not written as it is. Anything else in the name is refused as well.
fn iwd_file_name(ssid: &str, kind: &str) -> Result<String, String> {
    if !matches!(kind, "psk" | "open" | "8021x") {
        return Err(format!(
            "{kind:?} isn't a security type (psk, open or 8021x)"
        ));
    }
    if ssid.is_empty() || ssid.len() > 32 || ssid.contains('\0') {
        return Err("that isn't an SSID".into());
    }
    let plain = ssid
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_'));
    let name = if plain {
        format!("{ssid}.{kind}")
    } else {
        let hex: String = ssid.bytes().map(|byte| format!("{byte:02x}")).collect();
        format!("={hex}.{kind}")
    };
    if name.contains(['/', '\0']) || name.contains("..") || name.starts_with('.') {
        return Err(format!("{name:?} isn't a file name iwd uses"));
    }
    Ok(name)
}

/// `key` in `[section]` of an iwd settings file.
fn ini_get(text: &str, section: &str, key: &str) -> Option<String> {
    let mut inside = false;
    let mut found = None;
    for line in text.lines() {
        if let Some(name) = group(line) {
            inside = name == section;
        } else if inside && let Some(value) = key_value(line, key) {
            found = Some(value);
        }
    }
    found
}

/// The group a `[name]` line starts, if it is one.
fn group(line: &str) -> Option<&str> {
    line.trim().strip_prefix('[')?.strip_suffix(']')
}

/// The value of a `key=value` line, if it is that key's; a comment is nobody's.
fn key_value(line: &str, key: &str) -> Option<String> {
    let line = line.trim();
    if line.starts_with(['#', ';']) {
        return None;
    }
    let (name, value) = line.split_once('=')?;
    (name.trim() == key).then(|| value.trim().to_owned())
}

/// `text` with `key=value` in `[section]`: the line changed where it is, or added at the end of the section, or the
/// section added at the end of the file. Everything else stays as it was, byte for byte.
fn ini_set(text: &str, section: &str, key: &str, value: &str) -> String {
    let mut lines: Vec<String> = text.split_inclusive('\n').map(str::to_owned).collect();
    let mut inside = false;
    let mut seen = false;
    let mut replaced = false;
    // Where a new line goes: after the last line in the section that says something.
    let mut end_of_section = 0;
    for (index, line) in lines.iter_mut().enumerate() {
        if let Some(name) = group(line) {
            inside = name == section;
            seen |= inside;
            if inside {
                end_of_section = index + 1;
            }
        } else if inside {
            if key_value(line, key).is_some() {
                let ending = if line.ends_with('\n') { "\n" } else { "" };
                *line = format!("{key}={value}{ending}");
                replaced = true;
            }
            if !line.trim().is_empty() {
                end_of_section = index + 1;
            }
        }
    }
    if replaced {
        return lines.concat();
    }
    let new = format!("{key}={value}\n");
    if seen {
        if let Some(before) = lines.get_mut(end_of_section - 1)
            && !before.ends_with('\n')
        {
            before.push('\n');
        }
        lines.insert(end_of_section, new);
    } else {
        if let Some(last) = lines.last_mut() {
            if !last.ends_with('\n') {
                last.push('\n');
            }
            lines.push("\n".to_owned());
        }
        lines.push(format!("[{section}]\n"));
        lines.push(new);
    }
    lines.concat()
}

/// Replaces `path` with `text`: written to a file in the same directory, flushed, given the old file's mode and owner,
/// and renamed over it. `before_rename` runs when the new file is complete and the old one is still in place.
fn replace_file(path: &Path, text: &str, before_rename: &dyn Fn()) -> Result<(), String> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let fail = |error: std::io::Error| format!("{}: {error}", path.display());
    let folder = path.parent().ok_or("no directory to write in")?;
    let name = path.file_name().ok_or("no file name")?.to_string_lossy();
    let temporary = folder.join(format!(".{name}.{}.new", std::process::id()));
    let old = std::fs::metadata(path).map_err(fail)?;
    let written = (|| {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(text.as_bytes())?;
        file.set_permissions(std::fs::Permissions::from_mode(old.mode() & 0o7777))?;
        std::os::unix::fs::fchown(&file, Some(old.uid()), Some(old.gid()))?;
        file.sync_all()?;
        before_rename();
        std::fs::rename(&temporary, path)?;
        // The rename is only kept once the directory says so.
        std::fs::File::open(folder)?.sync_all()
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written.map_err(fail)
}

/// `get` (`on` or `off`) or, with `Some(on)`, sets `AlwaysRandomizeAddress` in a saved network's file under `dir`. A
/// network that isn't saved is not created.
fn wifi_private_address(
    dir: &Path,
    set: Option<bool>,
    ssid: &str,
    kind: &str,
) -> Result<String, String> {
    let path = dir.join(iwd_file_name(ssid, kind)?);
    let text = std::fs::read_to_string(&path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => format!("{ssid:?} isn't a saved {kind} network"),
        _ => format!("{}: {error}", path.display()),
    })?;
    let state = |on: bool| if on { "on" } else { "off" };
    match set {
        None => Ok(state(
            ini_get(&text, "Settings", "AlwaysRandomizeAddress").as_deref() == Some("true"),
        )
        .to_owned()),
        Some(on) => {
            let text = ini_set(
                &text,
                "Settings",
                "AlwaysRandomizeAddress",
                if on { "true" } else { "false" },
            );
            replace_file(&path, &text, &|| {})?;
            Ok(state(on).to_owned())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("autark-helper-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn package_names_are_strict() {
        for good in ["htop", "qt6-base", "g++", "lib.so_2", "7zip"] {
            assert!(valid_package(good), "{good}");
        }
        for bad in [
            "",
            "-rf",
            ".hidden",
            "+x",
            "Htop",
            "a/b",
            "../etc",
            "a..b",
            "a b",
            "a;b",
            "a\nb",
            "ü",
            "a$(x)",
            &"a".repeat(65),
        ] {
            assert!(!valid_package(bad), "{bad:?}");
        }
    }

    #[test]
    fn install_and_remove_send_exactly_these_arguments() {
        let names = ["ocr".to_owned(), "recorder".to_owned()];
        assert_eq!(
            pkg_args(true, &names),
            ["install", "--no-arch", "ocr", "recorder"]
        );
        assert_eq!(pkg_args(false, &names), ["remove", "ocr", "recorder"]);
    }

    #[test]
    fn a_recipe_must_name_itself() {
        let dir = scratch("mismatch");
        // Parsing already refuses a file whose name= differs from its file name; the helper does not rely on it.
        let text = "name=other\nversion=1\nsource=()\nchecksums=()\ngroup=Tools\nbuild() {\n:\n}\n";
        std::fs::write(dir.join("tool.sh"), text).unwrap();
        assert!(feature_names(&["tool"], &dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_features_with_a_recipe_are_taken() {
        let dir = scratch("features");
        let recipe = |group: &str| {
            format!("name=x\nversion=1\nsource=()\nchecksums=()\n{group}\nbuild() {{\n:\n}}\n")
        };
        std::fs::write(
            dir.join("tool.sh"),
            recipe("group=Tools").replace("name=x", "name=tool"),
        )
        .unwrap();
        std::fs::write(
            dir.join("base.sh"),
            recipe("").replace("name=x", "name=base"),
        )
        .unwrap();
        std::fs::write(dir.join("broken.sh"), "nonsense\n").unwrap();
        std::os::unix::fs::symlink("/etc/passwd", dir.join("link.sh")).unwrap();
        assert_eq!(feature_names(&["tool"], &dir).unwrap(), ["tool"]);
        for rejected in [
            &["base"][..],            // no group: part of the base system
            &["missing"],             // no recipe
            &["broken"],              // a recipe that doesn't parse
            &["link"],                // not a plain file
            &["../tool"],             // not a name
            &["tool", "../../etc/x"], // one bad name rejects all
            &["-y"],                  // an option, not a name
            &["tool.sh"],             // the recipe's file name is not its name
            &[],                      // nothing to do
        ] {
            assert!(feature_names(rejected, &dir).is_err(), "{rejected:?}");
        }
        assert!(feature_names(&vec!["tool"; MAX_NAMES + 1], &dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    const SAVED: &str = "# kept\n[Security]\nPassphrase=secret\nPreSharedKey=ab\n\n[Settings]\nAutoConnect=true\n\n[Other]\nx=1\n";

    #[test]
    fn iwd_names_files_by_its_rule() {
        assert_eq!(
            iwd_file_name("Home Wi-Fi_2", "psk").unwrap(),
            "Home Wi-Fi_2.psk"
        );
        assert_eq!(iwd_file_name("Café", "open").unwrap(), "=436166c3a9.open");
        assert_eq!(iwd_file_name("a.b", "8021x").unwrap(), "=612e62.8021x");
    }

    #[test]
    fn nothing_that_climbs_out_of_the_directory_is_accepted() {
        assert!(iwd_file_name("home", "psk/../../x").is_err());
        assert!(iwd_file_name("home", "../psk").is_err());
        assert!(iwd_file_name("home", "wep").is_err());
        assert!(iwd_file_name("ho\0me", "psk").is_err());
        assert!(iwd_file_name("", "psk").is_err());
        // A "/" or ".." in an SSID is hex, so it is a name and not a path.
        let name = iwd_file_name("../../etc/passwd", "psk").unwrap();
        assert!(name.starts_with('='));
        assert!(!name.contains('/') && !name.contains(".."));
        let dir = scratch("traversal");
        assert!(wifi_private_address(&dir, Some(true), "../../etc/passwd", "psk").is_err());
        assert!(wifi_private_address(&dir, Some(true), "home", "psk/../../x").is_err());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_setting_round_trips_and_an_unsaved_network_is_not_made() {
        let dir = scratch("round");
        assert!(wifi_private_address(&dir, None, "home", "psk").is_err());
        assert!(wifi_private_address(&dir, Some(true), "home", "psk").is_err());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::write(dir.join("home.psk"), SAVED).unwrap();
        assert_eq!(
            wifi_private_address(&dir, None, "home", "psk").unwrap(),
            "off"
        );
        wifi_private_address(&dir, Some(true), "home", "psk").unwrap();
        assert_eq!(
            wifi_private_address(&dir, None, "home", "psk").unwrap(),
            "on"
        );
        wifi_private_address(&dir, Some(false), "home", "psk").unwrap();
        assert_eq!(
            wifi_private_address(&dir, None, "home", "psk").unwrap(),
            "off"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_other_keys_and_the_mode_are_kept() {
        let dir = scratch("keep");
        let file = dir.join("home.psk");
        std::fs::write(&file, SAVED).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        wifi_private_address(&dir, Some(true), "home", "psk").unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(
            text,
            "# kept\n[Security]\nPassphrase=secret\nPreSharedKey=ab\n\n[Settings]\nAutoConnect=true\nAlwaysRandomizeAddress=true\n\n[Other]\nx=1\n"
        );
        wifi_private_address(&dir, Some(false), "home", "psk").unwrap();
        assert!(
            std::fs::read_to_string(&file)
                .unwrap()
                .contains("AlwaysRandomizeAddress=false\n")
        );
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_without_the_section_gets_it() {
        assert_eq!(
            ini_set("[Security]\nPassphrase=x\n", "Settings", "A", "true"),
            "[Security]\nPassphrase=x\n\n[Settings]\nA=true\n"
        );
        assert_eq!(ini_set("", "Settings", "A", "true"), "[Settings]\nA=true\n");
        assert_eq!(
            ini_set("[Settings]\nA=false\nB=1", "Settings", "A", "true"),
            "[Settings]\nA=true\nB=1"
        );
        assert_eq!(
            ini_get("[Settings]\n# A=true\nB=1\n", "Settings", "A"),
            None
        );
        assert_eq!(ini_get("[Other]\nA=true\n", "Settings", "A"), None);
    }

    #[test]
    fn the_new_file_is_complete_and_beside_the_old_before_the_swap() {
        let dir = scratch("atomic");
        let file = dir.join("home.psk");
        std::fs::write(&file, "old").unwrap();
        let seen = std::cell::Cell::new(false);
        replace_file(&file, "new", &|| {
            assert_eq!(std::fs::read_to_string(&file).unwrap(), "old");
            let others: Vec<PathBuf> = std::fs::read_dir(&dir)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .filter(|path| *path != file)
                .collect();
            assert_eq!(others.len(), 1);
            assert_eq!(std::fs::read_to_string(&others[0]).unwrap(), "new");
            seen.set(true);
        })
        .unwrap();
        assert!(seen.get());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "new");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_verb_takes_only_on_or_off() {
        assert!(run(&["wifi-private-address", "set", "home", "psk", "maybe"], "").is_err());
        assert!(run(&["wifi-private-address", "get", "home", "wep"], "").is_err());
    }

    #[test]
    fn dns_servers_are_addresses() {
        assert!(valid_server("9.9.9.9").is_ok());
        assert!(valid_server("2620:fe::fe#dns.quad9.net").is_ok());
        assert!(valid_server("dns.quad9.net").is_err());
        assert!(valid_server("9.9.9.9#bad name").is_err());
        assert!(valid_server("9.9.9.9#a;b").is_err());
        assert!(valid_server("9.9.9.9\nDNSSEC=no").is_err());
    }

    #[test]
    fn names_are_strict() {
        assert!(valid_name("maria"));
        assert!(valid_name("_svc-1"));
        assert!(!valid_name(""));
        assert!(!valid_name("Maria"));
        assert!(!valid_name("1maria"));
        assert!(!valid_name("a:b"));
        assert!(!valid_name("-rf"));
        assert!(!valid_name(&"a".repeat(33)));
    }

    #[test]
    fn full_names_cannot_break_the_passwd_line() {
        assert!(valid_full_name("Maria Santos").is_ok());
        assert!(valid_full_name("a:0:0:root").is_err());
        assert!(valid_full_name("a,b").is_err());
        assert!(valid_full_name("a\nb").is_err());
        assert!(valid_full_name(&"x".repeat(61)).is_err());
    }

    #[test]
    fn passwords_keep_to_one_line() {
        assert!(valid_password("hunter2: ok?").is_ok());
        assert!(valid_password("").is_err());
        assert!(valid_password("a\nb").is_err());
    }

    #[test]
    fn zones_are_files_under_zoneinfo() {
        assert!(check_zone("Asia/Manila").is_ok());
        assert!(check_zone("../etc/passwd").is_err());
        assert!(check_zone("/etc/passwd").is_err());
        assert!(check_zone("Not/AZone").is_err());
    }

    #[test]
    fn only_known_verbs_run() {
        assert!(run(&["rm", "-rf", "/"], "").is_err());
        assert!(run(&["service", "enable", "sshd"], "").is_err());
        assert!(run(&["resolved-tls", "maybe"], "").is_err());
        assert!(run(&["resolved-dns", "custom", "not-an-ip"], "").is_err());
        assert!(run(&["resolved-dns", "custom"], "").is_err());
        assert!(run(&["user-shell", "root", "/bin/sh"], "").is_err());
        assert!(run(&["user-remove", "root", "keep-home"], "").is_err());
    }

    #[test]
    fn the_lid_drop_in_is_written_changed_and_removed() {
        let dir = std::env::temp_dir().join(format!("autark-lid-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join(LID_DROPIN);
        lid_in(&dir, "default").unwrap(); // nothing there is not an error
        lid_in(&dir, "ignore").unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            text.contains("[Login]\nHandleLidSwitch=ignore\nHandleLidSwitchExternalPower=ignore\nHandleLidSwitchDocked=ignore\n"),
            "{text}"
        );
        lid_in(&dir, "sleep").unwrap();
        assert!(
            std::fs::read_to_string(&file)
                .unwrap()
                .contains("HandleLidSwitchDocked=suspend\n")
        );
        lid_in(&dir, "default").unwrap();
        assert!(!file.exists());
        let _ = std::fs::remove_dir_all(&dir);
        // Only the four words run; nothing is written for any other.
        assert!(run(&["lid", "poweroff"], "").is_err());
        assert!(run(&["lid"], "").is_err());
    }

    fn resolved_dir(name: &str, blocker: bool) -> PathBuf {
        let dir = scratch(name);
        if blocker {
            std::fs::write(
                dir.join(BLOCKER_DROPIN),
                "[Resolve]\nDNS=\nDNS=127.0.0.1:5335\nDNSOverTLS=no\nFallbackDNS=\nDomains=~.\n",
            )
            .unwrap();
        }
        dir
    }

    fn ours(dir: &Path) -> String {
        std::fs::read_to_string(dir.join(RESOLVED_DROPIN)).unwrap_or_default()
    }

    #[test]
    fn the_settings_file_sorts_after_the_blockers_and_clears_its_servers() {
        // resolved takes drop-ins in name order, the last one winning (S1).
        assert!(RESOLVED_DROPIN > BLOCKER_DROPIN);
        assert!(OLD_RESOLVED_DROPIN < BLOCKER_DROPIN);
        let dir = resolved_dir("dns-sorts", true);
        let cloudflare = vec!["1.1.1.1#cloudflare-dns.com".to_owned()];
        resolved_dns_in(&dir, &Dns::Custom(cloudflare)).unwrap();
        let text = ours(&dir);
        // An empty DNS= first, or the blocker's 127.0.0.1:5335 would still be asked beside it; and encryption
        // stated, or the blocker's DNSOverTLS=no would win.
        assert!(
            text.contains("DNS=\nDNS=1.1.1.1#cloudflare-dns.com\n"),
            "{text}"
        );
        assert!(text.contains("DNSOverTLS=yes\n"), "{text}");
        assert!(!text.contains("Domains"), "{text}");
        // Servers without a name can only be encrypted when the server can.
        let dir2 = resolved_dir("dns-plain", true);
        resolved_dns_in(&dir2, &Dns::Custom(vec!["9.9.9.9".to_owned()])).unwrap();
        assert!(ours(&dir2).contains("DNSOverTLS=opportunistic\n"));
        for dir in [dir, dir2] {
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[test]
    fn the_old_file_is_moved_to_the_new_name() {
        let dir = resolved_dir("dns-move", true);
        std::fs::write(
            dir.join(OLD_RESOLVED_DROPIN),
            "[Resolve]\nLLMNR=no\nDNSOverTLS=opportunistic\n",
        )
        .unwrap();
        resolved_dns_in(&dir, &Dns::Default).unwrap();
        assert!(!dir.join(OLD_RESOLVED_DROPIN).exists());
        assert_eq!(ours(&dir), render_dropin(&parse_dropin("LLMNR=no")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn going_back_to_autarks_choice_takes_the_weaker_encryption_away() {
        // S14: "From the network" wrote DNSOverTLS=opportunistic; Autark's choice must not keep it.
        let dir = resolved_dir("dns-back", false);
        resolved_dns_in(&dir, &Dns::Network).unwrap();
        let text = ours(&dir);
        assert!(text.contains("DNSOverTLS=opportunistic\n"), "{text}");
        assert!(text.contains("Domains=\n"), "{text}");
        resolved_dns_in(&dir, &Dns::Default).unwrap();
        assert!(!dir.join(RESOLVED_DROPIN).exists(), "{}", ours(&dir));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn encryption_is_refused_while_the_blocker_answers() {
        let dir = resolved_dir("dns-tls", true);
        assert!(resolved_tls_in(&dir, "yes").is_err());
        assert!(!dir.join(RESOLVED_DROPIN).exists());
        resolved_dns_in(&dir, &Dns::Custom(vec!["9.9.9.9#dns.quad9.net".to_owned()])).unwrap();
        resolved_tls_in(&dir, "opportunistic").unwrap();
        assert!(ours(&dir).contains("DNSOverTLS=opportunistic\n"));
        // Without the blocker, Autark's choice is Quad9 over TLS, and the switch is the owner's.
        let plain = resolved_dir("dns-tls-plain", false);
        resolved_tls_in(&plain, "no").unwrap();
        assert!(ours(&plain).contains("DNSOverTLS=no\n"));
        for dir in [dir, plain] {
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[test]
    fn from_the_network_turns_the_networks_servers_on() {
        let dir = scratch("dns-links");
        std::fs::write(
            dir.join("20-wireless-dhcp.network"),
            "[DHCPv4]\nUseDNS=no\n",
        )
        .unwrap();
        let file = dir.join("20-wireless-dhcp.network.d").join(NETWORK_DROPIN);
        network_dropins_in(&dir, Some(true)).unwrap();
        assert!(
            std::fs::read_to_string(&file)
                .unwrap()
                .contains("[DHCPv4]\nUseDNS=yes\n")
        );
        network_dropins_in(&dir, Some(false)).unwrap();
        assert!(
            std::fs::read_to_string(&file)
                .unwrap()
                .contains("[DHCPv4]\nUseDNS=no\n")
        );
        network_dropins_in(&dir, None).unwrap();
        assert!(!file.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_dropin_round_trips() {
        let mut values = BTreeMap::new();
        values.insert("DNS".to_owned(), "1.1.1.1#cloudflare-dns.com".to_owned());
        values.insert("DNSOverTLS".to_owned(), "yes".to_owned());
        let text = render_dropin(&values);
        assert!(text.contains("[Resolve]\nDNS=\nDNS=1.1.1.1#cloudflare-dns.com\nDNSOverTLS=yes\n"));
        assert_eq!(parse_dropin(&text), values);
    }
}

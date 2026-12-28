//! The accounts file, and what each kind of provider needs filled in.
//!
//! `~/.config/autark/accounts.toml` also holds the OAuth clients the apps signed in with. Google's is a
//! "Desktop app" client with a `client_id` and `client_secret`. Outlook's goes in `[microsoft]`: register a
//! *public client* (mobile and desktop) in the Microsoft Entra admin centre with the redirect
//! `http://localhost`, delegated API permissions `IMAP.AccessAsUser.All` and `SMTP.Send` (Office 365 Exchange
//! Online), and put only its application (client) ID in `client_id`: `client_secret` stays empty, and
//! PKCE takes its place.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// How an account signs in.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Auth {
    /// A password (an app password, for providers that ask for one).
    #[default]
    Password,
    /// OAuth 2: a refresh token in the keyring, access tokens made from it.
    OAuth,
    /// A token in the keyring, sent as it is (a manor that asks for one).
    Token,
    /// Nothing to sign in with (a manor that asks for no token).
    #[serde(rename = "none")]
    Anonymous,
}

/// The `provider` of a manor account.
pub const MANOR: &str = "manor";

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
#[serde(default)]
pub struct Account {
    /// A short name that doesn't change, such as `ada-gmail`.
    pub id: String,
    /// What the apps show.
    pub name: String,
    /// `google`, `outlook`, `icloud`, `fastmail`, `generic` or `manor`.
    pub provider: String,
    pub email: String,
    /// What to sign in as, when it isn't the address.
    pub login: String,
    pub auth: Auth,
    /// `host:port` for IMAP (TLS) and SMTP (465 is TLS, 587 is STARTTLS); empty if the account has no mail.
    pub imap: String,
    pub smtp: String,
    /// The server address to find address books from; empty if the account has none.
    pub carddav: String,
    /// A manor's `https://` address, without a trailing slash; empty for every other account.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub url: String,
    /// The provider has refused the refresh token: nothing works until the person signs in again.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub sign_in_expired: bool,
}

impl Account {
    /// The name to sign in as.
    pub fn user(&self) -> &str {
        if self.login.is_empty() {
            &self.email
        } else {
            &self.login
        }
    }

    pub fn has_mail(&self) -> bool {
        !self.imap.is_empty() && !self.smtp.is_empty()
    }

    pub fn is_manor(&self) -> bool {
        self.provider == MANOR
    }
}

/// The OAuth client an app registered with a provider: Google and Microsoft give each app its own.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
#[serde(default)]
pub struct Client {
    pub client_id: String,
    pub client_secret: String,
}

#[derive(Serialize, Deserialize, Debug, Default, PartialEq, Eq)]
#[serde(default)]
pub struct File {
    pub account: Vec<Account>,
    pub google: Client,
    /// Outlook: a public client, so `client_id` only (see the module's notes).
    pub microsoft: Client,
}

pub fn path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config")
        });
    base.join("autark/accounts.toml")
}

pub fn load() -> File {
    load_from(&path())
}

/// The accounts file at `path`; an empty one if it can't be read.
pub fn load_from(path: &Path) -> File {
    let Ok(text) = std::fs::read_to_string(path) else {
        return File::default();
    };
    toml::from_str(&text).unwrap_or_else(|err| {
        eprintln!("accounts: {}: {err}", path.display());
        File::default()
    })
}

/// Saves the file, readable only by you, replacing the old one in one step.
pub fn save(file: &File) -> Result<(), String> {
    save_to(&path(), file)
}

pub fn save_to(path: &Path, file: &File) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|err| format!("{}: {err}", dir.display()))?;
    }
    let text = toml::to_string_pretty(file).map_err(|err| format!("accounts: {err}"))?;
    let temporary = path.with_extension("toml.new");
    // It holds a client secret, so it is made private rather than made private afterwards. One that a save cut short
    // left behind goes first; if it can't, making the new one says why.
    let _ = std::fs::remove_file(&temporary);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)
        .and_then(|mut new| new.write_all(text.as_bytes()))
        .map_err(|err| format!("{}: {err}", temporary.display()))?;
    std::fs::rename(&temporary, path).map_err(|err| format!("{}: {err}", path.display()))
}

/// An id from the address and provider that no other account has: `ada-gmail`, `ada-gmail-2`.
pub fn make_id(file: &File, provider: &str, email: &str) -> String {
    let local = email.split('@').next().unwrap_or(email);
    let base: String = format!("{local}-{provider}")
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let mut id = base.clone();
    let mut n = 2;
    while file.account.iter().any(|account| account.id == id) {
        id = format!("{base}-{n}");
        n += 1;
    }
    id
}

/// Whether `email` can be an address to sign in as: an `@` in it, no whitespace or control characters, and no
/// longer than the 254 characters an address can be. A provider's reply is not trusted to be one.
pub fn valid_email(email: &str) -> bool {
    email.contains('@')
        && email.len() <= 254
        && !email.contains(|c: char| c.is_whitespace() || c.is_control())
}

/// A new account for `provider` with its servers filled in. `generic` leaves them for the caller.
pub fn preset(provider: &str, email: &str) -> Result<Account, String> {
    if !valid_email(email) {
        return Err(format!("“{email}” isn't an email address"));
    }
    let (auth, imap, smtp, carddav) = match provider {
        // Google's CardDAV takes an OAuth token.
        "google" => (
            Auth::OAuth,
            "imap.gmail.com:993",
            "smtp.gmail.com:465",
            "https://www.googleapis.com/.well-known/carddav",
        ),
        "icloud" => (
            Auth::Password,
            "imap.mail.me.com:993",
            "smtp.mail.me.com:587",
            "https://contacts.icloud.com/",
        ),
        "fastmail" => (
            Auth::Password,
            "imap.fastmail.com:993",
            "smtp.fastmail.com:465",
            "https://carddav.fastmail.com/",
        ),
        // Outlook.com, Hotmail and Microsoft 365: IMAP over TLS and SMTP with STARTTLS, both signed in with an
        // OAuth token (XOAUTH2). There is no CardDAV for contacts.
        "outlook" => (
            Auth::OAuth,
            "outlook.office365.com:993",
            "smtp.office365.com:587",
            "",
        ),
        "generic" => (Auth::Password, "", "", ""),
        other => return Err(format!("no provider called “{other}”")),
    };
    Ok(Account {
        provider: provider.to_owned(),
        email: email.to_owned(),
        auth,
        imap: imap.to_owned(),
        smtp: smtp.to_owned(),
        carddav: carddav.to_owned(),
        name: email.to_owned(),
        ..Default::default()
    })
}

/// Whether `host` is an IPv6 address in brackets, or a name (or IPv4 address) of letters, digits, `-`, `_` and
/// dots.
fn plain_host(host: &str) -> bool {
    if let Some(rest) = host.strip_prefix('[') {
        return rest
            .strip_suffix(']')
            .is_some_and(|address| address.parse::<std::net::Ipv6Addr>().is_ok());
    }
    let name = host.strip_suffix('.').unwrap_or(host);
    name.len() <= 253
        && name.split('.').all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        })
}

/// A new manor account at `address`, which must be `https://host`, with an optional port and path, in visible
/// ASCII (an international name as punycode, other characters percent-encoded). A name and password, a query or
/// a fragment are refused: they could put a secret in the accounts file. It has no mail or
/// contacts servers, so Mail and Contacts pass it by. The error never repeats the address.
pub fn manor(address: &str, has_token: bool) -> Result<Account, String> {
    let refused = || {
        "a manor address looks like https://host, with an optional port and path, and no name, password, ? or #"
            .to_owned()
    };
    let address = address.trim();
    // Nothing that is invisible or reorders text when the address is shown.
    if address.len() > 2048
        || !address.bytes().all(|byte| byte.is_ascii_graphic())
        || address.contains(['#', '\\'])
    {
        return Err(refused());
    }
    let uri: ureq::http::Uri = address.parse().map_err(|_| refused())?;
    let authority = uri.authority().ok_or_else(refused)?;
    // What surrounds the host: nothing, or a port. A name before it (`ada@`) is neither.
    let good_port = match authority.as_str().strip_prefix(authority.host()) {
        Some("") => true,
        Some(rest) => rest.strip_prefix(':').is_some_and(|port| {
            port.bytes().all(|byte| byte.is_ascii_digit())
                && port.parse::<u16>().is_ok_and(|port| port != 0)
        }),
        None => false,
    };
    if uri.scheme_str() != Some("https")
        || !plain_host(authority.host())
        || !good_port
        || uri.query().is_some()
    {
        return Err(refused());
    }
    Ok(Account {
        provider: MANOR.to_owned(),
        name: authority.to_string(),
        auth: if has_token {
            Auth::Token
        } else {
            Auth::Anonymous
        },
        url: format!("https://{authority}{}", uri.path().trim_end_matches('/')),
        ..Default::default()
    })
}

/// The token to keep for a manor, if one was given. It goes in a request header, so only visible ASCII will do.
pub fn manor_token(token: &str) -> Result<Option<&str>, String> {
    let token = token.trim();
    if token.len() > 4096 || !token.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err("a token can't have spaces or unusual characters in it".to_owned());
    }
    Ok((!token.is_empty()).then_some(token))
}

/// Splits `host:port`, with `default` when there's no port.
pub fn host_port(text: &str, default: u16) -> Result<(String, u16), String> {
    match text.rsplit_once(':') {
        Some((host, port)) if !host.is_empty() => Ok((
            host.to_owned(),
            port.parse()
                .map_err(|_| format!("“{text}” has no port number"))?,
        )),
        _ if !text.is_empty() => Ok((text.to_owned(), default)),
        _ => Err("no server is set for this account".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_is_private_from_its_first_byte() {
        use std::io::Read;
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("autark-accounts-mode-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // What a save that was cut short left, which someone else could read and has open.
        let left = dir.join("accounts.toml.new");
        std::fs::write(&left, "left over").unwrap();
        std::fs::set_permissions(&left, std::fs::Permissions::from_mode(0o644)).unwrap();
        let mut open = std::fs::File::open(&left).unwrap();

        let mut file = File::default();
        file.google.client_secret = "made up".to_owned();
        let path = dir.join("accounts.toml");
        save_to(&path, &file).unwrap();

        let mut seen = String::new();
        open.read_to_string(&mut seen).unwrap();
        assert_eq!(seen, "left over");
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(load_from(&path), file);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn presets_fill_in_servers() {
        let google = preset("google", "ada@gmail.com").unwrap();
        assert_eq!(
            (google.auth, google.imap.as_str()),
            (Auth::OAuth, "imap.gmail.com:993")
        );
        assert!(google.carddav.contains("carddav"));
        let outlook = preset("outlook", "ada@outlook.com").unwrap();
        assert_eq!(
            (
                outlook.auth,
                outlook.imap.as_str(),
                outlook.smtp.as_str(),
                outlook.carddav.as_str()
            ),
            (
                Auth::OAuth,
                "outlook.office365.com:993",
                "smtp.office365.com:587",
                ""
            )
        );
        assert!(outlook.has_mail());
        // What an address may be.
        assert!(preset("outlook", "ada\x00@outlook.com").is_err());
        assert!(preset("outlook", "ada\x1b[2J@outlook.com").is_err());
        assert!(preset("outlook", &format!("{}@x.org", "a".repeat(250))).is_err());
        assert!(preset("outlook", &format!("{}@x.org", "a".repeat(254 - 6))).is_ok());
        assert!(valid_email("ada@x.org") && !valid_email("ada") && !valid_email("a da@x.org"));
        assert_eq!(host_port(&outlook.smtp, 587).unwrap().1, 587);
        let icloud = preset("icloud", "ada@icloud.com").unwrap();
        assert_eq!(icloud.auth, Auth::Password);
        assert!(preset("generic", "ada@x.org").unwrap().imap.is_empty());
        assert!(preset("aol", "a@b.c").is_err() && preset("google", "nope").is_err());
    }

    #[test]
    fn a_manor_is_an_https_address_and_nothing_else() {
        let open = manor(" HTTPS://wall.example.org/ ", false).unwrap();
        assert_eq!(
            (open.url.as_str(), open.name.as_str(), open.auth),
            (
                "https://wall.example.org",
                "wall.example.org",
                Auth::Anonymous
            )
        );
        assert!(open.is_manor() && !open.has_mail() && open.carddav.is_empty());
        let locked = manor("https://[::1]:8443/wall/", true).unwrap();
        assert_eq!(
            (locked.url.as_str(), locked.auth),
            ("https://[::1]:8443/wall", Auth::Token)
        );
        for address in [
            "https://192.0.2.1",
            "https://wall.example.org./a%20b",
            "https://my_wall:65535",
        ] {
            assert!(manor(address, false).is_ok(), "{address}");
        }
        for address in [
            "",
            "https://[zz]",
            "https://[::1",
            "https://$(x)",
            "https://a;b",
            "https://a..b",
            "https://-wall.example.org",
            "https://wall.example.org:0",
            "https://wall.example.org:+1",
            "https://wall.example.org/\u{202e}gpj.exe",
            "https://wall.example.org/a\u{7}",
            "https://w\u{e4}ll.example.org",
            "wall.example.org",
            "http://wall.example.org",
            "https://",
            "https://:443",
            "https://wall.example.org:",
            "https://wall.example.org:99999",
            "https://ada@wall.example.org",
            "https://ada:secret@wall.example.org",
            "https://wall.example.org/?token=secret",
            "https://wall.example.org/#secret",
            "https://wall.example.org/a b",
            "https://wall.example.org\\@other.example.org",
        ] {
            let why = manor(address, false).unwrap_err();
            assert!(!why.contains("secret"), "{why}");
        }
        assert!(preset(MANOR, "ada@example.org").is_err());
    }

    #[test]
    fn a_manor_round_trips_with_no_token_in_it() {
        let mut file = File::default();
        file.account
            .push(manor("https://wall.example.org", true).unwrap());
        file.account
            .push(manor("https://wall.example.org", false).unwrap());
        let text = toml::to_string_pretty(&file).unwrap();
        assert!(text.contains(r#"auth = "token""#) && text.contains(r#"auth = "none""#));
        assert_eq!(toml::from_str::<File>(&text).unwrap(), file);
        assert_eq!(manor_token(" abc.DEF-123 \n"), Ok(Some("abc.DEF-123")));
        assert_eq!(manor_token("  "), Ok(None));
        for token in ["a b", "a\r\nX-Other: 1", "é"] {
            assert!(manor_token(token).is_err(), "{token:?}");
        }
    }

    #[test]
    fn ids_are_unique_and_tidy() {
        let mut file = File::default();
        let first = make_id(&file, "google", "Ada.L@gmail.com");
        assert_eq!(first, "ada-l-google");
        file.account.push(Account {
            id: first,
            ..Default::default()
        });
        assert_eq!(
            make_id(&file, "google", "Ada.L@gmail.com"),
            "ada-l-google-2"
        );
    }

    #[test]
    fn the_file_round_trips() {
        let mut file = File {
            google: Client {
                client_id: "id".into(),
                client_secret: "s".into(),
            },
            ..File::default()
        };
        file.account
            .push(preset("fastmail", "ada@fastmail.com").unwrap());
        let text = toml::to_string_pretty(&file).unwrap();
        assert_eq!(toml::from_str::<File>(&text).unwrap(), file);
        // The mark of a sign-in that ran out is written only where there is one.
        assert!(!text.contains("sign_in_expired"), "{text}");
        file.account[0].sign_in_expired = true;
        let text = toml::to_string_pretty(&file).unwrap();
        assert_eq!(toml::from_str::<File>(&text).unwrap(), file);
        assert_eq!(
            host_port("imap.x.org:993", 143).unwrap(),
            ("imap.x.org".to_owned(), 993)
        );
        assert_eq!(host_port("imap.x.org", 993).unwrap().1, 993);
        assert!(host_port("", 993).is_err());
    }
}

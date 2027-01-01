//! The accounts file, and what each kind of provider needs filled in.
//!
//! `~/.config/autark/accounts.toml` also holds the OAuth clients the apps signed in with. Google's is a
//! "Desktop app" client with a `client_id` and `client_secret`. Outlook's goes in `[microsoft]`: register a
//! *public client* (mobile and desktop) in the Microsoft Entra admin centre with the redirect
//! `http://localhost`, delegated API permissions `IMAP.AccessAsUser.All` and `SMTP.Send` (Office 365 Exchange
//! Online), and put only its application (client) ID in `client_id`: `client_secret` stays empty, and
//! PKCE takes its place.

use std::path::{Path, PathBuf};

use autark_common::files::write_atomically_as;
use serde::{Deserialize, Serialize};
use toml_edit::{ArrayOfTables, DocumentMut, Item, Table, TableLike};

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

/// What is wrong with `text`, and on which line, without quoting it: the parser's own report shows the line, and the
/// file holds a client secret.
fn what_is_wrong(text: &str, message: &str, span: Option<std::ops::Range<usize>>) -> String {
    // A value of the wrong kind is in the message itself, so only what was expected is kept of that one.
    let message = match message.rsplit_once(", expected ") {
        Some((said, wanted)) if said.starts_with("invalid ") || said.starts_with("unknown variant") => {
            format!("expected {wanted}")
        }
        _ => message.to_owned(),
    };
    match span.and_then(|span| text.get(..span.start)) {
        Some(before) => format!("line {}: {message}", before.matches('\n').count() + 1),
        None => message,
    }
}

/// `text` read as the accounts file.
fn parse(text: &str) -> Result<File, String> {
    toml::from_str(text).map_err(|err| what_is_wrong(text, err.message(), err.span()))
}

/// The accounts file at `path`; an empty one where there is no file.
pub(crate) fn try_load(path: &Path) -> Result<File, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => parse(&text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(File::default()),
        Err(err) => Err(err.to_string()),
    }
    .map_err(|why| format!("{}: {why}", path.display()))
}

/// How the accounts service begins what it says of a file it can't read.
pub const UNREADABLE: &str = "Your accounts can't be read";

/// Whether an error from the accounts service means that accounts.toml can't be read, which is not "no accounts".
pub fn is_unreadable(message: &str) -> bool {
    message.contains(UNREADABLE)
}

/// The accounts file at `path`; an empty one if it can't be read. For looking only: before a change, read it with
/// `try_load`.
pub fn load_from(path: &Path) -> File {
    try_load(path).unwrap_or_else(|why| {
        eprintln!("accounts: {why}");
        File::default()
    })
}

/// `value` as the keys and values it is written as.
fn as_table(value: &impl Serialize) -> Result<toml::Table, String> {
    toml::Table::try_from(value).map_err(|err| err.to_string())
}

/// A table for an account that is new to the file, its keys in the order a whole file has them.
fn new_table(account: &Account) -> Result<Table, String> {
    let written: DocumentMut = toml::to_string(account)
        .map_err(|err| err.to_string())?
        .parse()
        .map_err(|err: toml_edit::TomlError| err.message().to_owned())?;
    let mut table = Table::new();
    for (key, item) in written.iter() {
        table.insert(key, item.clone());
    }
    Ok(table)
}

/// Writes into `table` each key whose value differs between `before` and `after`, and takes out each that `after`
/// leaves out. A value that is replaced keeps the spacing and comment around it.
fn apply(table: &mut dyn TableLike, before: &toml::Table, after: &toml::Table) -> Result<(), String> {
    for (key, value) in after {
        if before.get(key) == Some(value) {
            continue;
        }
        let mut new: toml_edit::Value = value
            .to_string()
            .parse()
            .map_err(|err: toml_edit::TomlError| err.message().to_owned())?;
        match table.get_mut(key).and_then(Item::as_value_mut) {
            Some(old) => {
                *new.decor_mut() = old.decor().clone();
                *old = new;
            }
            None => {
                table.insert(key, toml_edit::value(new));
            }
        }
    }
    for key in before.keys().filter(|key| !after.contains_key(*key)) {
        table.remove(key);
    }
    Ok(())
}

/// The comments at the top of `text` that a blank line sets apart from what follows: they are about the file.
fn heading(text: &str) -> &str {
    let mut end = 0;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let line_is = line.trim();
        if !line_is.is_empty() && !line_is.starts_with('#') {
            break;
        }
        at += line.len();
        if line_is.is_empty() {
            end = at;
        }
    }
    &text[..end]
}

/// `text` with what differs between the accounts it holds and `file` written into it, and everything else (comments,
/// keys and tables of the person's own, how it is laid out) as it was.
fn updated(text: &str, file: &File) -> Result<String, String> {
    let before = parse(text)?;
    let mut document: DocumentMut = text
        .parse()
        .map_err(|err: toml_edit::TomlError| what_is_wrong(text, err.message(), err.span()))?;
    if before.account != file.account {
        let item = document
            .entry("account")
            .or_insert(Item::ArrayOfTables(ArrayOfTables::new()));
        // It read as accounts, so it is a list of tables; only an empty one doesn't convert.
        let tables = std::mem::take(item)
            .into_array_of_tables()
            .unwrap_or_default();
        let mut old: Vec<_> = before.account.iter().zip(tables).collect();
        let mut new = ArrayOfTables::new();
        for account in &file.account {
            new.push(match old.iter().position(|(was, _)| was.id == account.id) {
                Some(at) => {
                    let (was, mut table) = old.remove(at);
                    apply(&mut table, &as_table(was)?, &as_table(account)?)?;
                    table
                }
                None => new_table(account)?,
            });
        }
        *item = Item::ArrayOfTables(new);
    }
    for (name, was, is) in [
        ("google", &before.google, &file.google),
        ("microsoft", &before.microsoft, &file.microsoft),
    ] {
        if was != is {
            let table = document
                .entry(name)
                .or_insert_with(toml_edit::table)
                .as_table_like_mut()
                .ok_or_else(|| format!("{name} is not a table"))?;
            apply(table, &as_table(was)?, &as_table(is)?)?;
        }
    }
    let mut out = document.to_string();
    // It is written as part of the first table, and would go with that one when it is removed.
    let heading = heading(text);
    if !out.contains(heading) {
        out.insert_str(0, heading);
    }
    Ok(out)
}

/// Saves the file, readable only by you, replacing the old one in one step. Only what differs from the file on disk is
/// written into it. One that doesn't read as accounts is left as it is, and that is the error.
pub fn save(file: &File) -> Result<(), String> {
    save_to(&path(), file)
}

pub fn save_to(path: &Path, file: &File) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|err| format!("{}: {err}", dir.display()))?;
    }
    let text = match std::fs::read_to_string(path) {
        Ok(old) => updated(&old, file),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            toml::to_string_pretty(file).map_err(|err| err.to_string())
        }
        Err(err) => Err(err.to_string()),
    }
    .map_err(|err| format!("{}: {err}", path.display()))?;
    // It holds a client secret, so only its owner may read it. The shared write keeps a file's permissions, so one
    // made by hand is closed first; a new one is private from its first byte.
    match std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
        _ => write_atomically_as(path, text.as_bytes(), Some(0o600)),
    }
    .map_err(|err| format!("{}: {err}", path.display()))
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

    /// A save goes the way the other apps' saves do (synced, and through a link to where the file is kept), and the
    /// file stays its owner's alone.
    #[test]
    fn a_save_goes_through_a_link_and_the_file_stays_private() {
        use std::os::unix::fs::PermissionsExt;
        let path = written("linked", BY_HAND.as_bytes());
        let kept = path.with_file_name("dotfiles.toml");
        std::fs::rename(&path, &kept).unwrap();
        std::os::unix::fs::symlink(&kept, &path).unwrap();
        std::fs::set_permissions(&kept, std::fs::Permissions::from_mode(0o644)).unwrap();

        let mut file = load_from(&path);
        file.google.client_secret = "another".to_owned();
        save_to(&path, &file).unwrap();

        assert!(std::fs::symlink_metadata(&path).unwrap().is_symlink());
        let mode = std::fs::metadata(&kept).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(load_from(&kept), file);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    /// A file at a path of its own, holding `text`.
    fn written(name: &str, text: &[u8]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("autark-accounts-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("accounts.toml");
        std::fs::write(&path, text).unwrap();
        path
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    /// As a person may have written it: comments, keys and tables of their own, and most keys left out.
    const BY_HAND: &str = r##"# My accounts.

# The one for work.
[[account]]
id = "ada-work"
name = "Work"   # shown in Mail
provider = "generic"
email = "ada@example.org"
colour = "green"
imap = "imap.example.org:993"

[[account]]
id = "ada-gmail"
provider = "google"
email = "ada@gmail.com"
auth = "oauth"

[google]
# From the console.
client_id = "id"
client_secret = "made up"
project = "mine"

[later]
key = 1
"##;

    #[test]
    fn a_save_writes_what_changed_and_leaves_the_rest_as_it_was() {
        let path = written("keeps", BY_HAND.as_bytes());
        let mut file = load_from(&path);
        save_to(&path, &file).unwrap();
        assert_eq!(read(&path), BY_HAND);

        file.account[0].name = "Office".to_owned();
        file.account[1].sign_in_expired = true;
        file.google.client_secret = "another".to_owned();
        save_to(&path, &file).unwrap();
        let expected = BY_HAND
            .replace(r#"name = "Work"   #"#, r#"name = "Office"   #"#)
            .replace("auth = \"oauth\"\n", "auth = \"oauth\"\nsign_in_expired = true\n")
            .replace(r#""made up""#, r#""another""#);
        assert_eq!(read(&path), expected);
        assert_eq!(load_from(&path), file);

        // What is left out when it is off goes from the file.
        file.account[1].sign_in_expired = false;
        save_to(&path, &file).unwrap();
        assert!(!read(&path).contains("sign_in_expired"), "{}", read(&path));
        assert_eq!(load_from(&path), file);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn accounts_come_and_go_without_taking_the_rest_with_them() {
        let path = written("comes", BY_HAND.as_bytes());
        let mut file = load_from(&path);

        let added = preset("fastmail", "ada@fastmail.com").unwrap();
        file.account.push(added);
        save_to(&path, &file).unwrap();
        let text = read(&path);
        // Written in the order a whole file is.
        assert!(text.contains("[[account]]\nid = \"\"\nname = \"ada@fastmail.com\"\nprovider = \"fastmail\""), "{text}");
        assert!(text.starts_with(&BY_HAND[..BY_HAND.find("[google]").unwrap()]), "{text}");
        assert!(text.contains("# From the console.") && text.contains("[later]\nkey = 1"), "{text}");
        assert_eq!(load_from(&path), file);

        // The first one goes, with its own comment. The one above it, about the file, stays.
        file.account.remove(0);
        save_to(&path, &file).unwrap();
        let text = read(&path);
        assert!(text.starts_with("# My accounts.\n\n"), "{text}");
        assert!(!text.contains("for work") && !text.contains("colour"), "{text}");
        assert!(text.contains("# From the console.") && text.contains("project = \"mine\""), "{text}");
        assert_eq!(load_from(&path), file);

        file.account.clear();
        save_to(&path, &file).unwrap();
        let text = read(&path);
        assert!(text.starts_with("# My accounts.\n\n") && text.contains("[later]"), "{text}");
        assert_eq!(load_from(&path), file);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn tables_written_on_one_line_are_kept_and_changed_too() {
        let path = written(
            "inline",
            b"account = [{ id = \"a\", email = \"a@x.org\", mine = 1 }]\ngoogle = { client_id = \"id\" } # the client\n",
        );
        let mut file = load_from(&path);
        file.account[0].name = "A \"quoted\"\nname \\ é".to_owned();
        file.google.client_id = "new".to_owned();
        save_to(&path, &file).unwrap();
        let text = read(&path);
        assert!(text.contains("mine = 1") && text.contains("# the client"), "{text}");
        assert_eq!(load_from(&path), file);
        // A table the file did not have yet.
        file.microsoft.client_id = "ms".to_owned();
        save_to(&path, &file).unwrap();
        assert_eq!(load_from(&path), file);
        std::fs::write(&path, "account = []\n").unwrap();
        save_to(&path, &file).unwrap();
        assert_eq!(load_from(&path), file);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_file_that_cannot_be_read_is_not_written_over() {
        for (name, text) in [
            ("broken", &b"[google]\nclient_id = \"half"[..]),
            ("wrong", &b"[[account]]\nauth = \"oath\"\n"[..]),
            ("binary", &b"\xff\xfe"[..]),
        ] {
            let path = written(name, text);
            let why = save_to(&path, &File::default()).unwrap_err();
            assert!(why.contains("accounts.toml"), "{why}");
            assert_eq!(std::fs::read(&path).unwrap(), text);
            std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
        }
    }

    #[test]
    fn an_error_about_the_file_never_quotes_it() {
        const SECRET: &str = "GOCSPX-made-up";
        for (n, text) in [
            format!("[google]\nclient_secret = \"{SECRET}\n"),
            format!("[google]\nclient_secret = {SECRET}\n"),
            // Values of the wrong kind are quoted by the message itself.
            format!("\ngoogle = \"{SECRET}\"\n"),
            format!("[[account]]\nauth = \"{SECRET}\"\n"),
            "[google]\nclient_secret = 8675309\n".to_owned(),
        ]
        .iter()
        .enumerate()
        {
            let path = written(&format!("quiet-{n}"), text.as_bytes());
            // What a read logs, and what a save says (which goes over the bus, to Settings and to the log).
            for why in [try_load(&path).unwrap_err(), save_to(&path, &File::default()).unwrap_err()] {
                assert!(!why.contains(SECRET) && !why.contains("8675309"), "{why}");
                assert!(why.contains("accounts.toml: line 2: "), "{why}");
            }
            assert_eq!(load_from(&path), File::default());
            std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
        }
        assert_eq!(try_load(Path::new("/nonexistent/accounts.toml")), Ok(File::default()));
        assert!(try_load(Path::new("/")).is_err());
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

//! `org.autark.Accounts1`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use futures_util::lock::Mutex as AsyncMutex;
use serde_json::Value;
use zbus::message::Header;
use zbus::object_server::SignalEmitter;

use crate::model::{self, Account, Auth};
use crate::{oauth, secrets};

pub const PATH: &str = "/org/autark/Accounts1";

/// The programs that may ask for mail and contacts credentials. Anything else running as you could read the
/// keyring directly, so this is a fence against mistakes, not against malware.
const ASKERS: [&str; 4] = [
    "autark-contacts",
    "autark-mail",
    "autark-settings",
    "autark-accounts",
];

/// The one program that may ask for a manor's token. It may ask for nothing else.
const MANOR_ASKER: &str = "autark-manor";

/// Whether `program` may ask for what `account` signs in with.
pub fn may_ask(program: &str, account: &Account) -> bool {
    if account.is_manor() {
        program == MANOR_ASKER
    } else {
        ASKERS.contains(&program)
    }
}

pub struct Accounts {
    /// Access tokens made from refresh tokens, until a minute before they stop working.
    tokens: Mutex<HashMap<String, (String, Instant)>>,
    /// Held while the accounts file is changed. Calls run side by side and may wait on the keyring in between,
    /// so without it two could pick one id, or one could save over the other.
    writing: AsyncMutex<()>,
    /// The accounts file (`model::path`; a test's is elsewhere).
    file: PathBuf,
}

impl Default for Accounts {
    fn default() -> Self {
        Self::new()
    }
}

impl Accounts {
    pub fn new() -> Self {
        Accounts {
            tokens: Mutex::new(HashMap::new()),
            writing: AsyncMutex::new(()),
            file: model::path(),
        }
    }

    fn load(&self) -> model::File {
        model::load_from(&self.file)
    }

    /// The file as it is, before anything is changed. One that can't be read, taken for empty, would give out an id
    /// that is in use, and the keyring would be written under it.
    fn read(&self) -> Result<model::File, String> {
        model::try_load(&self.file)
    }

    fn save(&self, file: &model::File) -> Result<(), String> {
        model::save_to(&self.file, file)
    }

    /// The file as it is, to add an account called `id` to: an error if one is there.
    fn read_without(&self, id: &str) -> Result<model::File, String> {
        let file = self.read()?;
        if file.account.iter().any(|held| held.id == id) {
            return Err(format!(
                "“{id}” was added to accounts.toml meanwhile: try again"
            ));
        }
        Ok(file)
    }

    /// Files the secret of a new account, if it has one (its kind, the item's label and the secret), then adds the
    /// account. Nothing is stored under an id that is taken, since that would replace that account's secret. If the
    /// account can't be added after all, the secret is removed again, unless one of that kind was filed there before.
    /// The caller holds `writing`.
    async fn add(
        &self,
        connection: &zbus::Connection,
        account: Account,
        secret: Option<(&str, &str, &str)>,
    ) -> Result<(), String> {
        let id = account.id.clone();
        let mut new = None;
        if let Some((kind, label, secret)) = secret {
            // The keyring asks for its password here, so what was typed into the file meanwhile is seen in time.
            secrets::unlock(connection).await?;
            self.read_without(&id)?;
            let before = secrets::filed(connection, &id, kind).await?;
            secrets::store(connection, &id, kind, label, secret).await?;
            new = (!before).then_some(kind);
        }
        // Read again: saving the item may have asked too, and the file may have been edited.
        let added = self.read_without(&id).and_then(|mut file| {
            file.account.push(account);
            self.save(&file)
        });
        if added.is_err()
            && let Some(kind) = new
            && let Err(err) = secrets::remove_kind(connection, &id, kind).await
        {
            eprintln!("accounts: {id}: {err}");
        }
        added
    }

    fn cached(&self, id: &str) -> Option<String> {
        let tokens = self
            .tokens
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        tokens
            .get(id)
            .filter(|(_, until)| *until > Instant::now())
            .map(|(token, _)| token.clone())
    }

    fn keep(&self, id: &str, access: &oauth::Access) {
        let until = Instant::now() + Duration::from_secs(access.expires_in.saturating_sub(60));
        self.tokens
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(id.to_owned(), (access.token.clone(), until));
    }
}

/// The OAuth client registered for `provider`, or why there is none. Google and Outlook (Microsoft) sign in with
/// OAuth; the provider's name is the one an account carries (`Account::provider`).
fn oauth_client(file: &model::File, provider: &str) -> Result<model::Client, String> {
    let (client, name) = match provider {
        "google" => (&file.google, "Google"),
        "outlook" => (&file.microsoft, "Microsoft"),
        other => return Err(format!("OAuth sign-in isn't set up for “{other}”")),
    };
    if client.client_id.trim().is_empty() {
        return Err(format!(
            "no {name} sign-in client is set in accounts.toml (`[{}]`)",
            if name == "Google" {
                "google"
            } else {
                "microsoft"
            }
        ));
    }
    Ok(client.clone())
}

fn failed(why: String) -> zbus::fdo::Error {
    zbus::fdo::Error::Failed(why)
}

/// What is said of an accounts file that can't be read, for the apps to word (`model::is_unreadable`).
fn unreadable(why: String) -> zbus::fdo::Error {
    failed(format!("{}. {why}", model::UNREADABLE))
}

fn refused(program: &str) -> zbus::fdo::Error {
    zbus::fdo::Error::AccessDenied(format!("{program} may not ask for account credentials"))
}

/// Says that an account was added, removed or signed in again, or that its sign-in ran out. The change is made either
/// way.
async fn say_changed(emitter: &SignalEmitter<'_>) {
    if let Err(err) = Accounts::accounts_changed(emitter).await {
        eprintln!("accounts: could not signal the change: {err}");
    }
}

/// The program on the other end of the bus connection, by its executable's name.
async fn program_of(connection: &zbus::Connection, header: &Header<'_>) -> Result<String, String> {
    let sender = header.sender().ok_or("no sender")?;
    let bus = zbus::fdo::DBusProxy::new(connection)
        .await
        .map_err(|err| err.to_string())?;
    let pid = bus
        .get_connection_unix_process_id(sender.to_owned().into())
        .await
        .map_err(|err| err.to_string())?;
    let exe = std::fs::read_link(format!("/proc/{pid}/exe"))
        .map_err(|err| format!("who is asking? {err}"))?;
    Ok(exe
        .file_name()
        .map(|name| {
            name.to_string_lossy()
                .trim_end_matches(" (deleted)")
                .to_owned()
        })
        .unwrap_or_default())
}

/// Opens the sign-in page in the browser: `xdg-open` where it's installed, else `gio open`, else the address is
/// printed for you to open yourself.
fn open_in_browser(url: &str) {
    let opened = ["xdg-open", "gio"].iter().any(|program| {
        let mut command = std::process::Command::new(program);
        if *program == "gio" {
            command.arg("open");
        }
        command
            .arg(url)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .is_ok()
    });
    if !opened {
        eprintln!("accounts: open this page to sign in: {url}");
    }
}

impl Accounts {
    /// A new refresh token for an account that is here already. The caller holds `writing`.
    async fn signed_in_again(
        &self,
        connection: &zbus::Connection,
        emitter: &SignalEmitter<'_>,
        id: &str,
        email: &str,
        refresh: &str,
    ) -> Result<(), String> {
        let label = format!("{email} (Autark)");
        secrets::store(connection, id, "refresh_token", &label, refresh).await?;
        self.mark(id, false);
        say_changed(emitter).await;
        Ok(())
    }

    /// What a sign-in in the browser brought: a new refresh token for the account with that address, else a new
    /// account.
    async fn signed_in(
        &self,
        connection: &zbus::Connection,
        emitter: &SignalEmitter<'_>,
        provider: &str,
        email: &str,
        access: &oauth::Access,
        refresh: &str,
    ) -> Result<String, String> {
        let _writing = self.writing.lock().await;
        // Read the file again: it may have changed while the browser was open.
        let file = self.read()?;
        if let Some(existing) = file.account.iter().find(|account| {
            account.provider == provider && account.email.eq_ignore_ascii_case(email)
        }) {
            self.signed_in_again(connection, emitter, &existing.id, email, refresh)
                .await?;
            return Ok(existing.id.clone());
        }
        let mut account = model::preset(provider, email)?;
        account.id = model::make_id(&file, provider, email);
        let id = account.id.clone();
        let label = format!("{email} (Autark)");
        self.add(connection, account, Some(("refresh_token", &label, refresh)))
            .await?;
        self.keep(&id, access);
        say_changed(emitter).await;
        Ok(id)
    }

    /// Writes down on the account whether its sign-in has run out, and says whether that is news. The caller holds
    /// `writing`.
    fn mark(&self, id: &str, expired: bool) -> bool {
        let mut file = self.load();
        let Some(account) = file
            .account
            .iter_mut()
            .find(|account| account.id == id && account.sign_in_expired != expired)
        else {
            return false;
        };
        account.sign_in_expired = expired;
        self.save(&file)
            .inspect_err(|err| eprintln!("accounts: {id}: {err}"))
            .is_ok()
    }

    /// The file, for `program` to be answered from. Only one that may ask for something is told that it can't be read.
    fn file_for(&self, program: &str) -> zbus::fdo::Result<model::File> {
        self.read().map_err(|why| {
            if program == MANOR_ASKER || ASKERS.contains(&program) {
                unreadable(why)
            } else {
                refused(program)
            }
        })
    }

    /// An access token for an OAuth account: the one still good, else a new one from its refresh token.
    async fn access_token(
        &self,
        connection: &zbus::Connection,
        emitter: &SignalEmitter<'_>,
        file: &model::File,
        account: &Account,
        spec: &'static oauth::Provider,
    ) -> Result<String, String> {
        let id = &account.id;
        if let Some(token) = self.cached(id) {
            return Ok(token);
        }
        let refresh = secrets::read_or_unlock(connection, id, "refresh_token").await?;
        let client = oauth_client(file, &account.provider)?;
        let used = refresh.clone();
        let reply = blocking::unblock(move || oauth::refresh(spec, &client, &used)).await;
        if let Err(oauth::Failed::GrantRefused(_)) = &reply {
            let _writing = self.writing.lock().await;
            // While the request was out the person may have signed in again, or another app's request got a new
            // refresh token: then what was refused is no longer what the account signs in with.
            let same = secrets::read(connection, id, "refresh_token")
                .await
                .is_ok_and(|now| now == refresh);
            if same && self.mark(id, true) {
                say_changed(emitter).await;
            }
        }
        let (access, rotated) = reply.map_err(oauth::Failed::why)?;
        // Microsoft hands out a new refresh token and drops the old one: keep it, or the account
        // stops working. The access token is good either way, so a failure here is only reported.
        if let Some(rotated) = rotated {
            let label = format!("{} (Autark)", account.email);
            if let Err(err) =
                secrets::store(connection, id, "refresh_token", &label, &rotated).await
            {
                eprintln!("accounts: could not keep the new refresh token for {id}: {err}");
            }
        }
        self.keep(id, &access);
        // `writing` may be held through a keyring prompt: only an account that has something to clear waits for it.
        if self
            .load()
            .account
            .iter()
            .any(|account| account.id == *id && account.sign_in_expired)
        {
            let _writing = self.writing.lock().await;
            if self.mark(id, false) {
                say_changed(emitter).await;
            }
        }
        Ok(access.token)
    }
}

#[zbus::interface(name = "org.autark.Accounts1")]
impl Accounts {
    async fn list(&self) -> zbus::fdo::Result<String> {
        // A file that can't be read, taken for empty, would show in every app as no accounts at all.
        let accounts = self.read().map_err(unreadable)?.account;
        Ok(serde_json::to_string(&accounts).unwrap_or_else(|_| "[]".to_owned()))
    }

    async fn add_oauth(
        &self,
        #[zbus(connection)] connection: &zbus::Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        provider: String,
    ) -> zbus::fdo::Result<String> {
        let file = self.read().map_err(failed)?;
        let client = oauth_client(&file, &provider).map_err(failed)?;
        let spec = oauth::provider(&provider).map_err(failed)?;
        let (access, refresh) =
            blocking::unblock(move || oauth::sign_in(spec, &client, open_in_browser))
                .await
                .map_err(failed)?;
        // Some providers name the address in the sign-in reply itself; the rest are asked.
        let email = match access.email.clone() {
            Some(email) => email,
            None => {
                let token = access.token.clone();
                blocking::unblock(move || oauth::email_of(spec, &token))
                    .await
                    .map_err(failed)?
            }
        };
        self.signed_in(connection, &emitter, &provider, &email, &access, &refresh)
            .await
            .map_err(failed)
    }

    async fn add_password(
        &self,
        #[zbus(connection)] connection: &zbus::Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        provider: String,
        email: String,
        password: String,
        extra: String,
    ) -> zbus::fdo::Result<String> {
        let mut account = model::preset(&provider, &email).map_err(failed)?;
        if account.auth != Auth::Password {
            return Err(failed(format!(
                "{provider} signs in with OAuth, not a password"
            )));
        }
        if !extra.trim().is_empty() {
            let extra: Value = serde_json::from_str(&extra)
                .map_err(|err| failed(format!("the extra settings aren't JSON: {err}")))?;
            for (key, field) in [
                ("name", &mut account.name),
                ("login", &mut account.login),
                ("imap", &mut account.imap),
                ("smtp", &mut account.smtp),
                ("carddav", &mut account.carddav),
            ] {
                if let Some(value) = extra[key].as_str() {
                    *field = value.trim().to_owned();
                }
            }
        }
        if !account.has_mail() && account.carddav.is_empty() {
            return Err(failed(
                "an account needs a mail server or a contacts address".to_owned(),
            ));
        }
        let _writing = self.writing.lock().await;
        account.id = model::make_id(&self.read().map_err(failed)?, &provider, &email);
        let id = account.id.clone();
        let label = format!("{email} (Autark)");
        self.add(connection, account, Some(("password", &label, &password)))
            .await
            .map_err(failed)?;
        say_changed(&emitter).await;
        Ok(id)
    }

    /// An empty `token` is a manor that asks for none.
    async fn add_manor(
        &self,
        #[zbus(connection)] connection: &zbus::Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        address: String,
        token: String,
    ) -> zbus::fdo::Result<String> {
        let token = model::manor_token(&token).map_err(failed)?;
        let mut account = model::manor(&address, token.is_some()).map_err(failed)?;
        let _writing = self.writing.lock().await;
        account.id = model::make_id(&self.read().map_err(failed)?, model::MANOR, &account.name);
        let id = account.id.clone();
        let label = format!("{} (Autark)", account.name);
        let secret = token.map(|token| ("token", label.as_str(), token));
        self.add(connection, account, secret).await.map_err(failed)?;
        say_changed(&emitter).await;
        Ok(id)
    }

    /// The secret goes before the account: if the keyring can't remove it (not running, or left locked), the
    /// account stays, to be removed again. An account with nothing in the keyring needs none.
    async fn remove(
        &self,
        #[zbus(connection)] connection: &zbus::Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        id: String,
    ) -> zbus::fdo::Result<()> {
        let _writing = self.writing.lock().await;
        let Some(auth) = self
            .read()
            .map_err(failed)?
            .account
            .iter()
            .find(|account| account.id == id)
            .map(|account| account.auth)
        else {
            return Err(failed(format!("no account called “{id}”")));
        };
        if auth != Auth::Anonymous {
            secrets::remove(connection, &id)
                .await
                .map_err(|why| failed(format!("“{id}” was not removed: {why}")))?;
        }
        let mut file = self.read().map_err(failed)?;
        file.account.retain(|account| account.id != id);
        self.save(&file).map_err(failed)?;
        self.tokens
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&id);
        say_changed(&emitter).await;
        Ok(())
    }

    /// An account was added, removed or signed in again, or its sign-in ran out (`sign_in_expired` in `List`). It says
    /// nothing about which: ask `List`.
    #[zbus(signal)]
    async fn accounts_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    async fn unlock(
        &self,
        #[zbus(connection)] connection: &zbus::Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> zbus::fdo::Result<()> {
        let program = program_of(connection, &header).await.map_err(failed)?;
        if !ASKERS.contains(&program.as_str()) {
            return Err(zbus::fdo::Error::AccessDenied(format!(
                "{program} may not unlock the keyring"
            )));
        }
        secrets::unlock(connection).await.map_err(failed)
    }

    async fn credentials(
        &self,
        #[zbus(connection)] connection: &zbus::Connection,
        #[zbus(header)] header: Header<'_>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        id: String,
    ) -> zbus::fdo::Result<(String, String, String)> {
        let program = program_of(connection, &header).await.map_err(failed)?;
        let file = self.file_for(&program)?;
        let found: Option<Account> = file
            .account
            .iter()
            .find(|account| account.id == id)
            .cloned();
        // A program that may ask for nothing is not told whether the account exists.
        let allowed = match &found {
            Some(account) => may_ask(&program, account),
            None => program == MANOR_ASKER || ASKERS.contains(&program.as_str()),
        };
        if !allowed {
            return Err(refused(&program));
        }
        let account = found.ok_or_else(|| failed(format!("no account called “{id}”")))?;
        match account.auth {
            Auth::Anonymous => Ok(("none".to_owned(), String::new(), String::new())),
            Auth::Token => {
                let token = secrets::read_or_unlock(connection, &id, "token")
                    .await
                    .map_err(failed)?;
                Ok(("token".to_owned(), String::new(), token))
            }
            Auth::Password => {
                let password = secrets::read_or_unlock(connection, &id, "password")
                    .await
                    .map_err(failed)?;
                Ok(("password".to_owned(), account.user().to_owned(), password))
            }
            Auth::OAuth => {
                let spec = oauth::provider(&account.provider).map_err(failed)?;
                let token = self
                    .access_token(connection, &emitter, &file, &account, spec)
                    .await
                    .map_err(failed)?;
                Ok(("oauth".to_owned(), account.user().to_owned(), token))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_cannot_be_read_is_not_listed_as_no_accounts() {
        let dir = std::env::temp_dir().join(format!("autark-accounts-list-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("accounts.toml");
        std::fs::write(&file, "[[account]]\nid = \"half").unwrap();
        let accounts = Accounts {
            file: file.clone(),
            ..Accounts::new()
        };
        let listed = async_io::block_on(accounts.list());
        std::fs::remove_dir_all(&dir).unwrap();
        let why = listed.unwrap_err().to_string();
        assert!(why.contains("Your accounts can't be read"), "{why}");
        assert!(why.contains("accounts.toml: line 2: "), "{why}");
    }

    #[test]
    fn only_a_program_that_may_ask_is_told_the_file_cannot_be_read() {
        let dir = std::env::temp_dir().join(format!("autark-accounts-ask-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("accounts.toml");
        std::fs::write(&file, "[[account]]\nid = \"half").unwrap();
        let accounts = Accounts {
            file: file.clone(),
            ..Accounts::new()
        };
        let mail = accounts.file_for("autark-mail");
        let manor = accounts.file_for(MANOR_ASKER);
        let other = accounts.file_for("curl");
        std::fs::remove_dir_all(&dir).unwrap();
        for answer in [mail, manor] {
            let why = answer.unwrap_err().to_string();
            assert!(model::is_unreadable(&why), "{why}");
        }
        assert!(
            matches!(other, Err(zbus::fdo::Error::AccessDenied(_))),
            "{other:?}"
        );
    }

    #[test]
    fn only_autarks_own_apps_may_ask() {
        let mail = model::preset("fastmail", "ada@example.org").unwrap();
        for program in ["autark-mail", "autark-contacts", "autark-settings"] {
            assert!(may_ask(program, &mail), "{program}");
        }
        for program in [
            "autark-manor",
            "autark-ai",
            "autark-calendar",
            "python3",
            "curl",
            "",
        ] {
            assert!(!may_ask(program, &mail), "{program}");
        }
    }

    #[test]
    fn a_manor_is_for_the_manor_alone() {
        for has_token in [true, false] {
            let manor = model::manor("https://wall.example.org", has_token).unwrap();
            assert!(may_ask("autark-manor", &manor));
            for program in ASKERS
                .into_iter()
                .chain(["autark-manor-x", "autark", "python3", ""])
            {
                assert!(!may_ask(program, &manor), "{program}");
            }
        }
    }

    #[test]
    fn outlook_gets_past_the_gate_with_its_own_client() {
        let mut file = model::File::default();
        file.google.client_id = "g".into();
        assert_eq!(oauth_client(&file, "google").unwrap().client_id, "g");
        // Signed in with no client set up: says which one is missing.
        let err = oauth_client(&file, "outlook").unwrap_err();
        assert!(
            err.contains("Microsoft") && err.contains("accounts.toml"),
            "{err}"
        );
        file.microsoft.client_id = "m".into();
        assert_eq!(oauth_client(&file, "outlook").unwrap().client_id, "m");
        assert!(oauth_client(&file, "icloud").is_err());
        assert!(oauth_client(&file, "").is_err());
    }

    /// What the service records about a sign-in. The accounts file, the keyring and the provider are all stand-ins: a
    /// temporary folder, a private bus with no service folders (so no real keyring can be started on it) and a token
    /// page on this computer.
    mod sign_in {
        use std::collections::BTreeMap;
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;
        use std::process::{Child, Command, Stdio};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        use futures_util::StreamExt;
        use futures_util::future::{Either, select};
        use zbus::{ObjectServer, OwnedObjectPath, OwnedVariant, Variant};

        use super::*;
        use crate::client::{AccountsChangedStream, AccountsProxy};

        const COLLECTION: &str = "/org/freedesktop/secrets/collection/login";
        const EXPIRED: (u16, &str) = (
            400,
            r#"{"error":"invalid_grant","error_description":"Token has been expired or revoked."}"#,
        );
        const GOOD: (u16, &str) = (200, r#"{"access_token":"at","expires_in":3600}"#);

        /// The one refresh token the stand-in keyring holds.
        type Kept = Arc<Mutex<String>>;

        fn at(path: &str) -> OwnedObjectPath {
            OwnedObjectPath::try_from(path.to_owned()).unwrap()
        }

        /// What the stand-in keyring has filed: each item's attributes, by its path.
        type Filed = Arc<Mutex<BTreeMap<String, HashMap<String, String>>>>;

        /// Where the item with these attributes is: one for an account and a kind.
        fn item_of(attributes: &HashMap<String, String>) -> String {
            let account = attributes["account"].replace('-', "_");
            format!("{COLLECTION}/{account}_{}", attributes["kind"])
        }

        struct Service(Filed, Typing);

        #[zbus::interface(name = "org.freedesktop.Secret.Service")]
        impl Service {
            fn search_items(
                &self,
                wanted: HashMap<String, String>,
            ) -> (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) {
                let filed = self.0.lock().unwrap();
                let found = filed
                    .iter()
                    .filter(|(_, has)| wanted.iter().all(|(k, v)| has.get(k) == Some(v)))
                    .map(|(item, _)| at(item))
                    .collect();
                (found, vec![])
            }

            fn open_session(
                &self,
                _algorithm: String,
                _input: OwnedVariant,
            ) -> (OwnedVariant, OwnedObjectPath) {
                (
                    OwnedVariant::try_from(Variant::from("")).unwrap(),
                    at("/org/freedesktop/secrets/session/1"),
                )
            }

            fn read_alias(&self, _name: String) -> OwnedObjectPath {
                at(COLLECTION)
            }

            fn unlock(
                &self,
                objects: Vec<OwnedObjectPath>,
            ) -> (Vec<OwnedObjectPath>, OwnedObjectPath) {
                if let Some(typed) = self.1.lock().unwrap().take() {
                    typed();
                }
                (objects, at("/"))
            }
        }

        struct Item(Kept, Filed, String);

        #[zbus::interface(name = "org.freedesktop.Secret.Item")]
        impl Item {
            fn get_secret(
                &self,
                session: OwnedObjectPath,
            ) -> (OwnedObjectPath, Vec<u8>, Vec<u8>, String) {
                let token = self.0.lock().unwrap().clone().into_bytes();
                (session, vec![], token, "text/plain".to_owned())
            }

            fn delete(&self) -> OwnedObjectPath {
                self.1.lock().unwrap().remove(&self.2);
                at("/")
            }
        }

        /// What happens to the accounts file while the keyring is busy.
        type Typing = Arc<Mutex<Option<Box<dyn FnOnce() + Send>>>>;

        struct Collection(Kept, Typing, Filed);

        #[zbus::interface(name = "org.freedesktop.Secret.Collection")]
        impl Collection {
            async fn create_item(
                &self,
                #[zbus(object_server)] server: &ObjectServer,
                mut properties: HashMap<String, OwnedVariant>,
                secret: (OwnedObjectPath, Vec<u8>, Vec<u8>, String),
                _replace: bool,
            ) -> (OwnedObjectPath, OwnedObjectPath) {
                if let Some(typed) = self.1.lock().unwrap().take() {
                    typed();
                }
                *self.0.lock().unwrap() = String::from_utf8(secret.2).unwrap();
                let attributes = properties
                    .remove("org.freedesktop.Secret.Item.Attributes")
                    .unwrap();
                let attributes = HashMap::<String, String>::try_from(attributes).unwrap();
                let item = item_of(&attributes);
                self.2.lock().unwrap().insert(item.clone(), attributes);
                let served = Item(self.0.clone(), self.2.clone(), item.clone());
                server.at(item.as_str(), served).await.unwrap();
                (at(&item), at("/"))
            }
        }

        /// The provider's token page: what it answers, and a token the keyring is given while a request is out.
        #[derive(Clone)]
        struct Page {
            reply: Arc<Mutex<(u16, &'static str)>>,
            meanwhile: Arc<Mutex<Option<&'static str>>>,
        }

        fn serve(page: Page, kept: Kept) -> &'static oauth::Provider {
            let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let url = format!("http://{}/token", listener.local_addr().unwrap());
            std::thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    let mut reader = BufReader::new(stream);
                    let mut length = 0;
                    loop {
                        let mut line = String::new();
                        reader.read_line(&mut line).unwrap();
                        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:")
                        {
                            length = value.trim().parse().unwrap();
                        }
                        if line.trim().is_empty() {
                            break;
                        }
                    }
                    reader.read_exact(&mut vec![0; length]).unwrap();
                    if let Some(token) = page.meanwhile.lock().unwrap().take() {
                        *kept.lock().unwrap() = token.to_owned();
                    }
                    let (status, body) = *page.reply.lock().unwrap();
                    let _ = reader.get_mut().write_all(
                        format!(
                            "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
                             Connection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    );
                }
            });
            provider_at(url)
        }

        fn provider_at(url: String) -> &'static oauth::Provider {
            Box::leak(Box::new(oauth::Provider {
                token_url: url.leak(),
                ..oauth::GOOGLE
            }))
        }

        /// The service with one Google account, on a bus of its own.
        struct World {
            accounts: Accounts,
            connection: zbus::Connection,
            _keyring: zbus::Connection,
            changes: AccountsChangedStream,
            kept: Kept,
            /// While the keyring asks for its password.
            asked: Typing,
            /// While it saves the item, which it may ask about too.
            storing: Typing,
            filed: Filed,
            page: Page,
            provider: &'static oauth::Provider,
            folder: PathBuf,
            bus: Child,
        }

        impl Drop for World {
            fn drop(&mut self) {
                let _ = self.bus.kill();
                let _ = self.bus.wait();
                let _ = std::fs::remove_dir_all(&self.folder);
            }
        }

        impl World {
            async fn start() -> Option<World> {
                static NEXT: AtomicUsize = AtomicUsize::new(0);
                let folder = std::env::temp_dir().join(format!(
                    "autark-accounts-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::SeqCst)
                ));
                std::fs::create_dir_all(&folder).unwrap();
                let config = folder.join("bus.conf");
                std::fs::write(
                    &config,
                    format!(
                        "<busconfig><type>session</type><listen>unix:dir={}</listen><auth>EXTERNAL</auth>\
                         <policy context=\"default\"><allow send_destination=\"*\" eavesdrop=\"true\"/>\
                         <allow eavesdrop=\"true\"/><allow own=\"*\"/></policy></busconfig>",
                        folder.display()
                    ),
                )
                .unwrap();
                let Ok(mut bus) = Command::new("dbus-daemon")
                    .arg(format!("--config-file={}", config.display()))
                    .args(["--nofork", "--print-address=1"])
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                else {
                    eprintln!("skipped: no dbus-daemon to run a private bus");
                    return None;
                };
                let mut address = String::new();
                BufReader::new(bus.stdout.take().unwrap())
                    .read_line(&mut address)
                    .unwrap();
                let address = address.trim();
                assert!(!address.is_empty(), "the private bus didn't start");
                let builder = || zbus::connection::Builder::address(address);

                let kept: Kept = Arc::new(Mutex::new("r0".to_owned()));
                let (asked, storing) = (Typing::default(), Typing::default());
                let filed = Filed::default();
                let token = HashMap::from(
                    [
                        ("application", "autark-accounts"),
                        ("account", "ada"),
                        ("kind", "refresh_token"),
                    ]
                    .map(|(k, v)| (k.to_owned(), v.to_owned())),
                );
                let item = item_of(&token);
                filed.lock().unwrap().insert(item.clone(), token);
                let keyring = builder()
                    .name("org.freedesktop.secrets")
                    .serve_at("/org/freedesktop/secrets", Service(filed.clone(), asked.clone()))
                    .serve_at(
                        COLLECTION,
                        Collection(kept.clone(), storing.clone(), filed.clone()),
                    )
                    .serve_at(item.as_str(), Item(kept.clone(), filed.clone(), item.clone()))
                    .build()
                    .await
                    .unwrap();
                let connection = builder()
                    .name("org.autark.Accounts1")
                    .build()
                    .await
                    .unwrap();
                let watcher = builder().build().await.unwrap();
                let changes = AccountsProxy::new(&watcher)
                    .await
                    .unwrap()
                    .receive_accounts_changed()
                    .await
                    .unwrap();

                let accounts = Accounts {
                    file: folder.join("accounts.toml"),
                    ..Accounts::new()
                };
                let mut account = model::preset("google", "ada@gmail.com").unwrap();
                account.id = "ada".to_owned();
                let mut file = model::File::default();
                file.google.client_id = "client".to_owned();
                file.account.push(account);
                accounts.save(&file).unwrap();

                let page = Page {
                    reply: Arc::new(Mutex::new(EXPIRED)),
                    meanwhile: Arc::default(),
                };
                let provider = serve(page.clone(), kept.clone());
                Some(World {
                    accounts,
                    connection,
                    _keyring: keyring,
                    changes,
                    kept,
                    asked,
                    storing,
                    filed,
                    page,
                    provider,
                    folder,
                    bus,
                })
            }

            fn emitter(&self) -> SignalEmitter<'static> {
                SignalEmitter::new(&self.connection, PATH).unwrap().into_owned()
            }

            /// Has `edit` made to the accounts file by hand while the keyring next asks for its password.
            fn type_meanwhile(&self, edit: impl FnOnce(&mut model::File) + Send + 'static) {
                *self.asked.lock().unwrap() = Some(self.typed(edit));
            }

            fn typed(
                &self,
                edit: impl FnOnce(&mut model::File) + Send + 'static,
            ) -> Box<dyn FnOnce() + Send> {
                let path = self.accounts.file.clone();
                Box::new(move || {
                    let mut file = model::try_load(&path).unwrap();
                    edit(&mut file);
                    model::save_to(&path, &file).unwrap();
                })
            }

            /// The value the keyring gives for what is filed: the last one stored.
            fn kept(&self) -> String {
                self.kept.lock().unwrap().clone()
            }

            async fn add_fastmail(&self) -> Result<String, String> {
                self.accounts
                    .add_password(
                        &self.connection,
                        self.emitter(),
                        "fastmail".to_owned(),
                        "ada@fastmail.com".to_owned(),
                        "password".to_owned(),
                        String::new(),
                    )
                    .await
                    .map_err(|err| err.to_string())
            }

            async fn add_wall(&self) -> Result<String, String> {
                self.accounts
                    .add_manor(
                        &self.connection,
                        self.emitter(),
                        "https://wall.example.org".to_owned(),
                        "token".to_owned(),
                    )
                    .await
                    .map_err(|err| err.to_string())
            }

            async fn sign_in_as_bob(&self) -> Result<String, String> {
                let access = oauth::Access {
                    token: "at".to_owned(),
                    expires_in: 3600,
                    email: None,
                };
                self.accounts
                    .signed_in(
                        &self.connection,
                        &self.emitter(),
                        "google",
                        "bob@gmail.com",
                        &access,
                        "refresh",
                    )
                    .await
            }

            /// The kinds of secret the keyring holds for `id`.
            fn filed(&self, id: &str) -> Vec<String> {
                let filed = self.filed.lock().unwrap();
                filed
                    .values()
                    .filter(|has| has["account"] == id)
                    .map(|has| has["kind"].clone())
                    .collect()
            }

            fn ids(&self) -> Vec<String> {
                let file = self.accounts.load();
                file.account.into_iter().map(|account| account.id).collect()
            }

            /// What an app asking for the account's token gets.
            async fn ask_of(&self, provider: &'static oauth::Provider) -> Result<String, String> {
                let file = self.accounts.load();
                let account = file.account[0].clone();
                self.accounts
                    .access_token(&self.connection, &self.emitter(), &file, &account, provider)
                    .await
            }

            async fn ask(&self) -> Result<String, String> {
                self.ask_of(self.provider).await
            }

            fn set_expired(&self) {
                let mut file = self.accounts.load();
                file.account[0].sign_in_expired = true;
                self.accounts.save(&file).unwrap();
            }

            fn expired(&self) -> bool {
                self.accounts.load().account[0].sign_in_expired
            }

            /// Whether `AccountsChanged` comes: long enough for one that was sent, short enough to say none was.
            async fn told(&mut self) -> bool {
                let wait = async_io::Timer::after(Duration::from_millis(500));
                matches!(select(self.changes.next(), wait).await, Either::Left((Some(_), _)))
            }
        }

        #[test]
        fn nothing_is_written_to_the_keyring_while_the_file_cannot_be_read() {
            async_io::block_on(async {
                let Some(world) = World::start().await else {
                    return;
                };
                let broken = "[[account]]\nid = \"ada-fastmail\"\n[google]\nclient_secret = \"half\n";
                std::fs::write(&world.accounts.file, broken).unwrap();
                let (accounts, bus) = (&world.accounts, &world.connection);
                let access = oauth::Access {
                    token: "at".to_owned(),
                    expires_in: 3600,
                    email: None,
                };
                let text = |text: &str| text.to_owned();
                let refused = [
                    accounts
                        .add_password(
                            bus,
                            world.emitter(),
                            text("fastmail"),
                            text("ada@fastmail.com"),
                            text("new password"),
                            String::new(),
                        )
                        .await
                        .map_err(|err| err.to_string()),
                    accounts
                        .add_manor(bus, world.emitter(), text("https://wall.example.org"), text("token"))
                        .await
                        .map_err(|err| err.to_string()),
                    // Before the browser opens: this one would not come back from it.
                    accounts
                        .add_oauth(bus, world.emitter(), text("google"))
                        .await
                        .map_err(|err| err.to_string()),
                    // The file broke while the browser was open.
                    accounts
                        .signed_in(bus, &world.emitter(), "google", "ada@gmail.com", &access, "new refresh")
                        .await,
                    accounts
                        .remove(bus, world.emitter(), text("ada"))
                        .await
                        .map(|()| String::new())
                        .map_err(|err| err.to_string()),
                ];
                for why in refused {
                    let why = why.unwrap_err();
                    assert!(why.contains("accounts.toml: line 4: "), "{why}");
                    assert!(!why.contains("half"), "{why}");
                }
                assert_eq!(*world.kept.lock().unwrap(), "r0");
                assert_eq!(std::fs::read_to_string(&world.accounts.file).unwrap(), broken);
            });
        }

        #[test]
        fn a_hand_edit_made_while_the_keyring_asks_is_kept() {
            async_io::block_on(async {
                let Some(world) = World::start().await else {
                    return;
                };
                world.type_meanwhile(|file| file.google.client_id = "typed".to_owned());
                let fastmail = world.add_fastmail().await.unwrap();
                assert_eq!(world.accounts.load().google.client_id, "typed");
                assert_eq!(world.ids(), ["ada", fastmail.as_str()]);

                world.type_meanwhile(|file| file.account.retain(|account| account.id != "ada"));
                let bob = world.sign_in_as_bob().await.unwrap();
                assert_eq!(world.ids(), [fastmail.clone(), bob.clone()]);
                assert_eq!(world.filed(&fastmail), ["password"]);
                assert_eq!(world.filed(&bob), ["refresh_token"]);
            });
        }

        #[test]
        fn an_id_typed_in_while_the_keyring_asks_is_not_given_out_again() {
            async_io::block_on(async {
                let Some(mut world) = World::start().await else {
                    return;
                };
                for (provider, email) in [
                    ("fastmail", "ada@fastmail.com"),
                    ("google", "bob@gmail.com"),
                    (model::MANOR, "wall.example.org"),
                ] {
                    let id = model::make_id(&world.accounts.load(), provider, email);
                    let mut typed = model::preset("fastmail", "typed@fastmail.com").unwrap();
                    typed.id = id.clone();
                    world.type_meanwhile(|file| file.account.push(typed));
                    let why = match provider {
                        "fastmail" => world.add_fastmail().await,
                        model::MANOR => world.add_wall().await,
                        _ => world.sign_in_as_bob().await,
                    }
                    .unwrap_err();
                    assert!(why.contains(&id), "{why}");
                    let file = world.accounts.load();
                    let held: Vec<_> = file.account.iter().filter(|a| a.id == id).collect();
                    assert_eq!(held.len(), 1);
                    assert_eq!(held[0].email, "typed@fastmail.com");
                    assert_eq!(world.accounts.cached(&id), None);
                    assert!(world.filed(&id).is_empty(), "{:?}", world.filed(&id));
                    assert!(!world.told().await);
                }
                assert_eq!(world.filed("ada"), ["refresh_token"]);
            });
        }

        #[test]
        fn a_taken_id_is_refused_before_the_keyring_is_written() {
            async_io::block_on(async {
                let Some(world) = World::start().await else {
                    return;
                };
                let before = std::fs::read_to_string(&world.accounts.file).unwrap();
                let mut account = model::preset("google", "ada@gmail.com").unwrap();
                account.id = "ada".to_owned();
                let secret = Some(("refresh_token", "label", "new"));
                let why = world.accounts.add(&world.connection, account, secret).await;
                assert!(why.unwrap_err().contains("ada"));
                assert_eq!(world.kept(), "r0");
                assert_eq!(world.filed("ada"), ["refresh_token"]);
                assert_eq!(
                    std::fs::read_to_string(&world.accounts.file).unwrap(),
                    before
                );
            });
        }

        #[test]
        fn a_secret_is_taken_back_when_the_account_cannot_be_saved_after_it() {
            async_io::block_on(async {
                let Some(world) = World::start().await else {
                    return;
                };
                let file = world.accounts.file.clone();
                let good = std::fs::read_to_string(&file).unwrap();
                let id = "ada-fastmail";
                let typed = {
                    let mut typed = model::preset("fastmail", "typed@fastmail.com").unwrap();
                    typed.id = id.to_owned();
                    typed
                };
                // The id is typed in, the file is broken, or nothing can be written beside it.
                let taken = world.typed(|file| file.account.push(typed));
                let broken = {
                    let file = file.clone();
                    Box::new(move || std::fs::write(file, "half").unwrap())
                };
                let folder = file.parent().unwrap().to_owned();
                let mode = |mode| std::os::unix::fs::PermissionsExt::from_mode(mode);
                let unwritable = {
                    let (folder, closed) = (folder.clone(), mode(0o500));
                    Box::new(move || std::fs::set_permissions(folder, closed).unwrap())
                };
                for after_store in [taken, broken, unwritable] {
                    std::fs::write(&file, &good).unwrap();
                    *world.storing.lock().unwrap() = Some(after_store);
                    world.add_fastmail().await.unwrap_err();
                    assert_eq!(world.kept(), "password", "it was stored");
                    assert!(world.filed(id).is_empty(), "{:?}", world.filed(id));
                }

                // One that was there before this call stays, though storing replaced it.
                std::fs::set_permissions(folder, mode(0o700)).unwrap();
                std::fs::write(&file, &good).unwrap();
                secrets::store(&world.connection, id, "password", "old", "old")
                    .await
                    .unwrap();
                let broken = file.clone();
                *world.storing.lock().unwrap() =
                    Some(Box::new(move || std::fs::write(broken, "half").unwrap()));
                world.add_fastmail().await.unwrap_err();
                assert_eq!(world.filed(id), ["password"]);
            });
        }

        #[test]
        fn a_secret_that_was_under_the_id_before_is_not_removed() {
            async_io::block_on(async {
                let Some(world) = World::start().await else {
                    return;
                };
                for (provider, email, kind) in [
                    ("fastmail", "ada@fastmail.com", "password"),
                    ("google", "bob@gmail.com", "refresh_token"),
                    (model::MANOR, "wall.example.org", "token"),
                ] {
                    // One of the kind that would be stored and one of another kind.
                    let other = if kind == "token" { "password" } else { "token" };
                    for (before, left) in [(kind, vec![kind]), (other, vec![other])] {
                        let id = model::make_id(&world.accounts.load(), provider, email);
                        secrets::store(&world.connection, &id, before, "old", "old")
                            .await
                            .unwrap();
                        let mut typed = model::preset("fastmail", "typed@fastmail.com").unwrap();
                        typed.id = id.clone();
                        world.type_meanwhile(|file| file.account.push(typed));
                        match provider {
                            "fastmail" => world.add_fastmail().await,
                            model::MANOR => world.add_wall().await,
                            _ => world.sign_in_as_bob().await,
                        }
                        .unwrap_err();
                        assert_eq!(world.filed(&id), left, "{provider}, {before} before");
                        assert_eq!(world.kept(), "old", "{provider}, {before} before");
                    }
                }
            });
        }

        #[test]
        fn a_refused_refresh_token_is_recorded_listed_and_said_once() {
            async_io::block_on(async {
                let Some(mut world) = World::start().await else {
                    return;
                };
                assert!(!world.accounts.list().await.unwrap().contains("sign_in_expired"));
                let why = world.ask().await.unwrap_err();
                assert!(why.contains("Token has been expired or revoked."), "{why}");
                assert!(world.expired());
                assert!(world.accounts.list().await.unwrap().contains(r#""sign_in_expired":true"#));
                assert!(world.told().await);
                // Asked again, refused again: nothing new to say.
                assert!(world.ask().await.is_err());
                assert!(world.expired());
                assert!(!world.told().await);
            });
        }

        #[test]
        fn the_next_good_refresh_clears_it() {
            async_io::block_on(async {
                let Some(mut world) = World::start().await else {
                    return;
                };
                world.set_expired();
                *world.page.reply.lock().unwrap() = GOOD;
                assert_eq!(world.ask().await.as_deref(), Ok("at"));
                assert!(!world.expired());
                assert!(world.told().await);
            });
        }

        #[test]
        fn a_good_refresh_of_an_account_in_good_standing_says_nothing() {
            async_io::block_on(async {
                let Some(mut world) = World::start().await else {
                    return;
                };
                *world.page.reply.lock().unwrap() = GOOD;
                assert_eq!(world.ask().await.as_deref(), Ok("at"));
                assert!(!world.expired());
                assert!(!world.told().await);
            });
        }

        #[test]
        fn a_good_refresh_of_an_account_in_good_standing_does_not_wait_for_the_file() {
            async_io::block_on(async {
                let Some(world) = World::start().await else {
                    return;
                };
                *world.page.reply.lock().unwrap() = GOOD;
                // As another call holds it while the keyring asks for its password.
                let _writing = world.accounts.writing.lock().await;
                let wait = std::pin::pin!(async_io::Timer::after(Duration::from_secs(10)));
                let ask = std::pin::pin!(world.ask());
                match select(ask, wait).await {
                    Either::Left((token, _)) => assert_eq!(token.as_deref(), Ok("at")),
                    Either::Right(_) => panic!("waited for the accounts file"),
                }
            });
        }

        #[test]
        fn a_failure_that_is_not_a_refusal_of_the_token_records_nothing() {
            async_io::block_on(async {
                let Some(mut world) = World::start().await else {
                    return;
                };
                for reply in [
                    (400, r#"{"error":"invalid_client"}"#),
                    (503, r#"{"error":"temporarily_unavailable"}"#),
                    (502, "Bad gateway"),
                ] {
                    *world.page.reply.lock().unwrap() = reply;
                    assert!(world.ask().await.is_err(), "{reply:?}");
                    assert!(!world.expired(), "{reply:?}");
                }
                // No network: nothing listens here any more.
                let port = TcpListener::bind(("127.0.0.1", 0))
                    .unwrap()
                    .local_addr()
                    .unwrap();
                let nowhere = provider_at(format!("http://{port}/token"));
                let why = world.ask_of(nowhere).await.unwrap_err();
                assert!(why.contains("/token"), "{why}");
                assert!(!world.expired());
                assert!(!world.told().await);
            });
        }

        #[test]
        fn signing_in_again_clears_it() {
            async_io::block_on(async {
                let Some(mut world) = World::start().await else {
                    return;
                };
                world.set_expired();
                world
                    .accounts
                    .signed_in_again(
                        &world.connection,
                        &world.emitter(),
                        "ada",
                        "ada@gmail.com",
                        "r1",
                    )
                    .await
                    .unwrap();
                assert_eq!(*world.kept.lock().unwrap(), "r1");
                assert!(!world.expired());
                assert!(world.told().await);
                assert!(!world.told().await, "said once");
            });
        }

        #[test]
        fn a_refusal_of_a_token_that_has_been_replaced_meanwhile_records_nothing() {
            async_io::block_on(async {
                let Some(mut world) = World::start().await else {
                    return;
                };
                // Signed in again, or rotated by another app's request, while this one was out.
                *world.page.meanwhile.lock().unwrap() = Some("r1");
                assert!(world.ask().await.is_err());
                assert!(!world.expired());
                assert!(!world.told().await);
            });
        }
    }
}

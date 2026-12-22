//! `org.autark.Accounts1`.

use std::collections::HashMap;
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
        }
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

/// Says that an account was added, removed or signed in again. The change is made either way.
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

#[zbus::interface(name = "org.autark.Accounts1")]
impl Accounts {
    async fn list(&self) -> String {
        serde_json::to_string(&model::load().account).unwrap_or_else(|_| "[]".to_owned())
    }

    async fn add_oauth(
        &self,
        #[zbus(connection)] connection: &zbus::Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        provider: String,
    ) -> zbus::fdo::Result<String> {
        let file = model::load();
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
        let _writing = self.writing.lock().await;
        // Read the file again: it may have changed while the browser was open.
        let mut file = model::load();
        if let Some(existing) = file.account.iter().find(|account| {
            account.provider == provider && account.email.eq_ignore_ascii_case(&email)
        }) {
            secrets::store(
                connection,
                &existing.id.clone(),
                "refresh_token",
                &format!("{email} (Autark)"),
                &refresh,
            )
            .await
            .map_err(failed)?;
            say_changed(&emitter).await;
            return Ok(existing.id.clone());
        }
        let mut account = model::preset(&provider, &email).map_err(failed)?;
        account.id = model::make_id(&file, &provider, &email);
        secrets::store(
            connection,
            &account.id,
            "refresh_token",
            &format!("{email} (Autark)"),
            &refresh,
        )
        .await
        .map_err(failed)?;
        self.keep(&account.id, &access);
        let id = account.id.clone();
        file.account.push(account);
        model::save(&file).map_err(failed)?;
        say_changed(&emitter).await;
        Ok(id)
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
        let mut file = model::load();
        account.id = model::make_id(&file, &provider, &email);
        secrets::store(
            connection,
            &account.id,
            "password",
            &format!("{email} (Autark)"),
            &password,
        )
        .await
        .map_err(failed)?;
        let id = account.id.clone();
        file.account.push(account);
        model::save(&file).map_err(failed)?;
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
        account.id = model::make_id(&model::load(), model::MANOR, &account.name);
        if let Some(token) = token {
            let label = format!("{} (Autark)", account.name);
            secrets::store(connection, &account.id, "token", &label, token)
                .await
                .map_err(failed)?;
        }
        // Read after the keyring: the file may have been edited while it asked for its password.
        let mut file = model::load();
        let id = account.id.clone();
        file.account.push(account);
        model::save(&file).map_err(failed)?;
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
        let Some(auth) = model::load()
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
        let mut file = model::load();
        file.account.retain(|account| account.id != id);
        model::save(&file).map_err(failed)?;
        self.tokens
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&id);
        say_changed(&emitter).await;
        Ok(())
    }

    /// An account was added, removed or signed in again. It says nothing about which: ask `List`.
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
        id: String,
    ) -> zbus::fdo::Result<(String, String, String)> {
        let program = program_of(connection, &header).await.map_err(failed)?;
        let file = model::load();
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
            return Err(zbus::fdo::Error::AccessDenied(format!(
                "{program} may not ask for account credentials"
            )));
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
                if let Some(token) = self.cached(&id) {
                    return Ok(("oauth".to_owned(), account.user().to_owned(), token));
                }
                let refresh = secrets::read_or_unlock(connection, &id, "refresh_token")
                    .await
                    .map_err(failed)?;
                let spec = oauth::provider(&account.provider).map_err(failed)?;
                let client = oauth_client(&file, &account.provider).map_err(failed)?;
                let (access, rotated) =
                    blocking::unblock(move || oauth::refresh(spec, &client, &refresh))
                        .await
                        .map_err(failed)?;
                // Microsoft hands out a new refresh token and drops the old one: keep it, or the account
                // stops working. The access token is good either way, so a failure here is only reported.
                if let Some(rotated) = rotated {
                    let label = format!("{} (Autark)", account.email);
                    if let Err(err) =
                        secrets::store(connection, &id, "refresh_token", &label, &rotated).await
                    {
                        eprintln!("accounts: could not keep the new refresh token for {id}: {err}");
                    }
                }
                self.keep(&id, &access);
                Ok(("oauth".to_owned(), account.user().to_owned(), access.token))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}

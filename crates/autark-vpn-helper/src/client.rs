//! The client of `org.autark.Vpn1` for the GUI: the helper's calls and signals, on the system bus, and what Settings
//! and the bar share around them: the errors by name and what they mean, the states as words, what a prompt asks
//! for, following the helper without starting it, and the user's own files (profiles, a saved login, the last one
//! used; importing and removing a WireGuard profile). Kept here and not in autark-common so the helper and its client
//! change together. Nothing here runs as root.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use futures_util::StreamExt;
use zeroize::Zeroizing;

pub use crate::manager::State;
use crate::manager::profiles_dir;
use crate::{manager, name, profile, wg_keys, wg_profile};

/// The bus name and the path the helper serves at.
pub const NAME: &str = "org.autark.Vpn1";
pub const PATH: &str = "/org/autark/Vpn1";

#[zbus::proxy(
    interface = "org.autark.Vpn1",
    default_service = "org.autark.Vpn1",
    default_path = "/org/autark/Vpn1"
)]
pub trait Vpn {
    /// The caller's profiles: (name, state, whether a login is saved). States: disconnected, connecting,
    /// needs-input, connected, reconnecting, disconnecting.
    fn list(&self) -> zbus::Result<Vec<(String, String, bool)>>;
    /// Starts a profile, after polkit agrees. Returns once openvpn is started; what it asks for comes as `NeedsInput`.
    /// Called again while the profile waits for an answer, it asks again.
    fn connect(&self, name: &str) -> zbus::Result<()>;
    fn disconnect(&self, name: &str) -> zbus::Result<()>;
    /// The values for the fields `NeedsInput` named, in its order.
    fn answer(&self, name: &str, values: &[&str]) -> zbus::Result<()>;
    /// Sent to the caller of `Connect` alone. `kind` is login, challenge or private-key; `fields` are from username,
    /// password and code; `echo` says whether the code may be shown as it's typed.
    #[zbus(signal)]
    fn needs_input(
        &self,
        name: String,
        kind: String,
        prompt: String,
        fields: Vec<String>,
        echo: bool,
    ) -> zbus::Result<()>;
    /// A profile's state moved; `detail` is why, when there's something to say. Sent only to the bus names of the
    /// user whose tunnel it is (those that have called the helper), so call `List` first to hear them.
    #[zbus(signal)]
    fn state_changed(&self, name: String, state: String, detail: String) -> zbus::Result<()>;
}

/// The errors the helper answers with, by name, so a GUI can tell a dismissed password prompt from a refusal.
#[derive(zbus::DBusError, Debug)]
#[zbus(prefix = "org.autark.Vpn1.Error")]
pub enum Error {
    #[zbus(error)]
    ZBus(zbus::Error),
    /// The person closed polkit's password prompt: nothing to say, the switch goes back.
    Dismissed(String),
    /// polkit said no: a wrong password, or someone who may not connect a VPN.
    NotAuthorized(String),
    /// A name or answer that can't be one.
    InvalidArgs(String),
    /// Anything else, said as a sentence: a refused profile, openvpn missing, a tunnel that isn't the caller's …
    Failed(String),
}

/// What polkit's answer to `CheckAuthorization` means for `action`: allowed, dismissed, or refused. polkit marks a
/// prompt the person closed with `polkit.dismissed` in its details.
pub fn polkit_verdict(
    authorized: bool,
    details: &HashMap<String, String>,
    action: &str,
) -> Result<(), Error> {
    if authorized {
        Ok(())
    } else if details.get("polkit.dismissed").map(String::as_str) == Some("true") {
        Err(Error::Dismissed(format!(
            "the password prompt for {action} was closed"
        )))
    } else {
        Err(Error::NotAuthorized(format!("not allowed: {action}")))
    }
}

/// Why a call to the helper didn't go through, as a GUI needs to know it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// The password prompt was closed: say nothing, put the switch back.
    Dismissed,
    /// polkit refused.
    NotAuthorized,
    /// The helper isn't installed, or the bus couldn't start it.
    Unavailable,
    /// The helper's own reason.
    Refused(String),
}

impl Failure {
    /// From the error a call returned.
    pub fn of(error: &zbus::Error) -> Failure {
        let (name, message) = match error {
            zbus::Error::MethodError(name, message, _) => {
                (name.as_str().to_owned(), message.clone())
            }
            zbus::Error::FDO(error) => (
                zbus::DBusError::name(&**error).as_str().to_owned(),
                zbus::DBusError::description(&**error).map(str::to_owned),
            ),
            other => return Failure::Refused(other.to_string()),
        };
        match name.as_str() {
            "org.autark.Vpn1.Error.Dismissed" => Failure::Dismissed,
            "org.autark.Vpn1.Error.NotAuthorized" => Failure::NotAuthorized,
            "org.freedesktop.DBus.Error.ServiceUnknown"
            | "org.freedesktop.DBus.Error.NameHasNoOwner" => Failure::Unavailable,
            name if name.starts_with("org.freedesktop.DBus.Error.Spawn.") => Failure::Unavailable,
            _ => Failure::Refused(message.unwrap_or(name)),
        }
    }

    /// What to tell the person, if anything.
    pub fn message(&self) -> Option<String> {
        match self {
            Failure::Dismissed => None,
            Failure::NotAuthorized => {
                Some("Connecting a VPN needs an administrator's password.".to_owned())
            }
            Failure::Unavailable => {
                Some("The VPN helper isn't installed: run install.sh --root.".to_owned())
            }
            Failure::Refused(why) => Some(sentence(why)),
        }
    }
}

/// `why` with a capital and a full stop, as a GUI shows it.
fn sentence(why: &str) -> String {
    let mut chars = why.trim().chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out: String = first.to_uppercase().chain(chars).collect();
    if !out.ends_with(['.', '!', '?']) {
        out.push('.');
    }
    out
}

/// A state as the helper spells it; anything it doesn't know is taken as on its way.
pub fn parse_state(text: &str) -> State {
    match text {
        "disconnected" => State::Disconnected,
        "needs-input" => State::NeedsInput,
        "connected" => State::Connected,
        "reconnecting" => State::Reconnecting,
        "disconnecting" => State::Disconnecting,
        _ => State::Connecting,
    }
}

/// The words a GUI puts under a profile's name.
pub fn label(state: State) -> &'static str {
    match state {
        State::Disconnected => "Not connected",
        State::Connecting => "Connecting…",
        State::NeedsInput => "Waiting for you",
        State::Connected => "Connected",
        State::Reconnecting => "Reconnecting…",
        State::Disconnecting => "Disconnecting…",
    }
}

/// Whether a switch for it is on: it's up, or on its way up.
pub fn is_on(state: State) -> bool {
    matches!(
        state,
        State::Connecting | State::NeedsInput | State::Connected | State::Reconnecting
    )
}

/// A field to fill in, as a dialog shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Input {
    pub label: &'static str,
    pub hidden: bool,
}

/// What `NeedsInput` asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prompt {
    pub name: String,
    pub kind: String,
    pub prompt: String,
    pub fields: Vec<String>,
    pub echo: bool,
}

/// How a GUI deals with a question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    /// The user fills in the fields.
    Form,
    /// A WireGuard tunnel's keys: `answer_from_keyring`, with no dialog.
    Keys,
    /// Keep the tunnel, or let it be taken down. Only the user's own click answers it.
    Keep,
    /// The keyring is locked: unlock it (`autark_accounts::secrets::unlock`), then `answer_from_keyring` again.
    Unlock,
}

impl Prompt {
    pub fn ask(&self) -> Ask {
        match self.kind.as_str() {
            "keep" => Ask::Keep,
            "unlock" => Ask::Unlock,
            // openvpn's passphrase for a key has this kind too, with a `password` field.
            "private-key" if self.fields.first().is_some_and(|field| field == "private-key") => Ask::Keys,
            _ => Ask::Form,
        }
    }

    /// What to ask when `name`'s keys can't be read for the keyring being locked.
    fn unlock(name: &str) -> Prompt {
        Prompt {
            name: name.to_owned(),
            kind: "unlock".to_owned(),
            prompt: format!("The keys of {name} are in your keyring, which is locked. Unlock it to connect."),
            fields: Vec::new(),
            echo: false,
        }
    }

    /// The words on the button that goes on with it, and on the one that doesn't.
    pub fn buttons(&self) -> (&'static str, &'static str) {
        match self.ask() {
            Ask::Keep => ("Keep connected", "Disconnect"),
            Ask::Unlock => ("Unlock", "Cancel"),
            Ask::Form | Ask::Keys => ("Connect", "Cancel"),
        }
    }

    /// Whether it still stands with its tunnel in `state`: keeping is asked of one that's already up.
    pub fn still_asked(&self, state: State) -> bool {
        match self.ask() {
            Ask::Keep => is_on(state),
            _ => state == State::NeedsInput,
        }
    }

    pub fn title(&self) -> String {
        match self.kind.as_str() {
            "keep" => format!("Keep {} connected?", self.name),
            "unlock" => "Unlock your keyring".to_owned(),
            "challenge" => format!("Code for {}", self.name),
            "private-key" => format!("Unlock {}'s key", self.name),
            _ => format!("Log in to {}", self.name),
        }
    }

    /// The fields, in the order `Answer` takes them.
    pub fn inputs(&self) -> Vec<Input> {
        self.fields
            .iter()
            .map(|field| match field.as_str() {
                "username" => Input {
                    label: "Username",
                    hidden: false,
                },
                "code" => Input {
                    label: "Code",
                    hidden: !self.echo,
                },
                _ => Input {
                    label: "Password",
                    hidden: true,
                },
            })
            .collect()
    }

    /// Says what's wrong with `values` before they're sent, if anything.
    pub fn check(&self, values: &[String]) -> Result<(), String> {
        if values.len() != self.fields.len() {
            return Err("Something is missing.".to_owned());
        }
        if values.iter().any(|value| value.is_empty()) {
            return Err("Fill in every field.".to_owned());
        }
        if values
            .iter()
            .any(|value| value.contains(['\n', '\r', '\0']))
        {
            return Err("A line break can't be part of it.".to_owned());
        }
        Ok(())
    }
}

/// Whether the helper refused because the tunnel isn't asking any more: it was stopped, or answered elsewhere. There's
/// nothing to say then, and nothing to stop.
fn moved_on(error: &zbus::Error) -> bool {
    let why = Failure::of(error).message().unwrap_or_default();
    let why = why.trim_end_matches('.');
    [manager::NOT_CONNECTED, manager::NOT_ASKING].iter().any(|said| why.ends_with(said))
}

/// Answers a WireGuard tunnel's question for its keys, from the keyring on `session`. With the keyring locked, what to
/// ask the user instead; with no usable keys, the tunnel is stopped and why is said.
pub async fn answer_from_keyring(
    vpn: &VpnProxy<'_>,
    session: &zbus::Connection,
    home: &Path,
    prompt: &Prompt,
) -> Result<Option<Prompt>, String> {
    if !matches!(prompt.ask(), Ask::Keys | Ask::Unlock) {
        return Err("That isn't a question the keyring answers.".to_owned());
    }
    let name = prompt.name.as_str();
    let keys = async {
        let file = wg_profile::profiles_dir(home).join(name).join(format!("{name}.conf"));
        let text = std::fs::read_to_string(&file).map_err(|error| format!("{}: {error}", file.display()))?;
        wg_keys::load(session, name, &wg_profile::parse_stored(&text)?).await
    }
    .await;
    match keys {
        Ok(keys) => {
            let values: Vec<&str> = std::iter::once(&keys.private)
                .chain(keys.preshared.iter().flatten())
                .map(|key| key.as_str())
                .collect();
            let Err(error) = vpn.answer(name, &values).await else {
                return Ok(None);
            };
            if moved_on(&error) {
                return Ok(None);
            }
            // Turned down: it would wait for an answer that never comes.
            let _ = vpn.disconnect(name).await;
            Err(Failure::of(&error).message().unwrap_or_default())
        }
        Err(why) if wg_keys::is_locked(&why) => {
            // Not for a tunnel that has been stopped meanwhile.
            let waiting = |(of, state): &(String, State)| of == name && *state == State::NeedsInput;
            Ok(listed(vpn).await.iter().any(waiting).then(|| Prompt::unlock(name)))
        }
        // It would wait for an answer that never comes.
        Err(why) => match vpn.disconnect(name).await {
            // Stopped while the keys were read.
            Err(error) if moved_on(&error) => Ok(None),
            _ => Err(sentence(&format!("Can't connect {name}: {why}"))),
        },
    }
}

/// What to say when the keyring didn't unlock, `why` being `autark_accounts::secrets::unlock`'s error: nothing when
/// its prompt was dismissed.
pub fn unlock_refusal(why: &str) -> Option<String> {
    if why.contains("the keyring was not unlocked") {
        return None;
    }
    // "the keyring: the keyring …" names it once.
    let once = why.strip_prefix("the keyring: ").filter(|rest| rest.starts_with("the keyring"));
    Some(once.unwrap_or(why).to_owned())
}

/// `answer_from_keyring` once `unlocked` says how asking for the keyring to be unlocked went. If it wasn't, the tunnel
/// is stopped: it would wait for its keys forever.
pub async fn answer_unlocked(
    vpn: &VpnProxy<'_>,
    session: &zbus::Connection,
    home: &Path,
    prompt: &Prompt,
    unlocked: Result<(), String>,
) -> Result<Option<Prompt>, String> {
    let Err(why) = unlocked else {
        return answer_from_keyring(vpn, session, home, prompt).await;
    };
    let _ = vpn.disconnect(&prompt.name).await;
    match unlock_refusal(&why) {
        Some(why) => Err(sentence(&format!("The VPN wasn't connected: {why}"))),
        None => Ok(None),
    }
}

/// Whether the file at `path` is a WireGuard profile rather than an OpenVPN one: it has an `[Interface]` section.
pub fn is_wireguard_file(path: &Path) -> bool {
    let mut text = String::new();
    let read = std::fs::File::open(path)
        .and_then(|file| file.take(wg_profile::MAX_BYTES).read_to_string(&mut text));
    read.is_ok()
        && text
            .trim_start_matches('\u{feff}')
            .lines()
            .any(|line| line.split('#').next().unwrap_or_default().trim().eq_ignore_ascii_case("[interface]"))
}

/// The bus the helper is on: the system bus, or the session bus when `AUTARK_VPN_BUS=session`, which is how the look
/// harness and the tests reach a fake (examples/fake_vpn.rs). Only the GUI reads it; the helper is always on the system bus.
pub async fn bus() -> zbus::Result<zbus::Connection> {
    if std::env::var("AUTARK_VPN_BUS").as_deref() == Ok("session") {
        zbus::Connection::session().await
    } else {
        zbus::Connection::system().await
    }
}

/// What the helper has to say to a GUI that follows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Update {
    /// Every tunnel of this user that isn't disconnected, as List gave them; empty when the helper is gone (and with
    /// it every tunnel).
    All(Vec<(String, State)>),
    /// One tunnel moved.
    One {
        name: String,
        state: State,
        detail: String,
    },
    /// A tunnel this connection started asks for something.
    Asks(Prompt),
}

/// The tunnels, by List, without starting the helper: a GUI that only looks never runs root code.
async fn listed(proxy: &VpnProxy<'_>) -> Vec<(String, State)> {
    let reply: zbus::Result<Option<Vec<(String, String, bool)>>> = proxy
        .inner()
        .call_with_flags("List", zbus::proxy::MethodFlags::NO_AUTO_START, &())
        .await;
    reply
        .ok()
        .flatten()
        .unwrap_or_default()
        .into_iter()
        .map(|(name, state, _)| (name, parse_state(&state)))
        .filter(|(_, state)| *state != State::Disconnected)
        .collect()
}

/// A proxy that caches nothing, so making it starts nothing.
pub async fn proxy(connection: &zbus::Connection) -> zbus::Result<VpnProxy<'static>> {
    VpnProxy::builder(connection)
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
}

/// Follows the helper: calls `each` with the tunnels as they are now (when the helper is running), then as they
/// change, as the helper comes and goes, and with what a tunnel this connection started asks for. It never starts the
/// helper, and has no timer: it waits on the bus. Calling List is also what has the helper send this connection its
/// StateChanged.
pub async fn follow(
    connection: &zbus::Connection,
    mut each: impl FnMut(Update),
) -> zbus::Result<()> {
    enum Event {
        Owner(bool),
        State(String, String, String),
        Asks(Prompt),
    }
    let vpn = proxy(connection).await?;
    let bus = zbus::fdo::DBusProxy::new(connection).await?;
    let owners = bus
        .receive_name_owner_changed_with_args(&[(0, NAME)])
        .await?
        .filter_map(|signal| {
            let owner = signal
                .args()
                .ok()
                .map(|args| Event::Owner(args.new_owner().is_some()));
            std::future::ready(owner)
        });
    let states = vpn.receive_state_changed().await?.filter_map(|signal| {
        let state = signal.args().ok().map(|args| {
            Event::State(
                args.name().clone(),
                args.state().clone(),
                args.detail().clone(),
            )
        });
        std::future::ready(state)
    });
    let asks = vpn.receive_needs_input().await?.filter_map(|signal| {
        let prompt = signal.args().ok().map(|args| {
            Event::Asks(Prompt {
                name: args.name().clone(),
                kind: args.kind().clone(),
                prompt: args.prompt().clone(),
                fields: args.fields().clone(),
                echo: *args.echo(),
            })
        });
        std::future::ready(prompt)
    });
    let name = zbus::names::BusName::try_from(NAME)?;
    if bus.name_has_owner(name).await.unwrap_or(false) {
        each(Update::All(listed(&vpn).await));
    }
    let mut events =
        futures_util::stream::select(owners, futures_util::stream::select(states, asks));
    while let Some(event) = events.next().await {
        match event {
            Event::Owner(true) => each(Update::All(listed(&vpn).await)),
            Event::Owner(false) => each(Update::All(Vec::new())),
            Event::State(name, state, detail) => each(Update::One {
                name,
                state: parse_state(&state),
                detail,
            }),
            Event::Asks(prompt) => each(Update::Asks(prompt)),
        }
    }
    Ok(())
}

/// A profile on disk, as a GUI lists it without asking the helper: its name, and whether a login is saved for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub name: String,
    pub login_saved: bool,
}

/// The user's profiles, read as the user: each `~/.config/openvpn/<name>/<name>.ovpn` with a name the helper takes,
/// in a folder that isn't a link (the helper refuses one anyway).
pub fn profiles(home: &Path) -> Vec<Profile> {
    let Ok(entries) = std::fs::read_dir(profiles_dir(home)) else {
        return Vec::new();
    };
    let mut out: Vec<Profile> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let profile_name = entry.file_name().into_string().ok()?;
            name::check(&profile_name).ok()?;
            let folder = entry.path();
            if !std::fs::symlink_metadata(&folder).ok()?.is_dir() {
                return None;
            }
            if !folder.join(format!("{profile_name}.ovpn")).is_file() {
                return None;
            }
            Some(Profile {
                login_saved: folder.join("auth").is_file(),
                name: profile_name,
            })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// Saves `username` and `password` for `profile_name` as autark-vpn.sh's `login` does: `auth` in the profile's folder,
/// the username on its first line and the password on its second, written through a temporary name, readable by the
/// user alone. It's the one secret the GUI writes, and only when asked to.
pub fn save_login(
    home: &Path,
    profile_name: &str,
    username: &str,
    password: &str,
) -> Result<(), String> {
    name::check(profile_name)?;
    if username.is_empty() || password.is_empty() {
        return Err("The username and the password can't be empty.".to_owned());
    }
    if format!("{username}{password}").contains(['\n', '\r', '\0']) {
        return Err("A line break can't be part of a login.".to_owned());
    }
    let folder = profiles_dir(home).join(profile_name);
    if !folder.join(format!("{profile_name}.ovpn")).is_file() {
        return Err(format!("There's no profile called {profile_name}."));
    }
    let file = folder.join("auth");
    let temporary = folder.join("auth.new");
    let failed = |error: std::io::Error| format!("{}: {error}", file.display());
    let _ = std::fs::remove_file(&temporary);
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)
        .map_err(failed)?;
    out.write_all(format!("{username}\n{password}\n").as_bytes())
        .and_then(|()| out.sync_all())
        .map_err(failed)?;
    drop(out);
    std::fs::rename(&temporary, &file).map_err(failed)
}

/// Deletes the saved login of `profile_name`, if there is one.
pub fn forget_login(home: &Path, profile_name: &str) -> Result<(), String> {
    name::check(profile_name)?;
    let file = profiles_dir(home).join(profile_name).join("auth");
    match std::fs::remove_file(&file) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("{}: {error}", file.display())),
    }
}

/// The profile name a file called `stem` gets: lower case, anything else a dash, at most 10 characters.
pub fn name_for(stem: &str) -> String {
    let mapped: String = stem
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed: String = mapped.trim_matches('-').chars().take(10).collect();
    let trimmed = trimmed.trim_end_matches('-').to_owned();
    if trimmed.is_empty() {
        "vpn".to_owned()
    } else {
        trimmed
    }
}

/// Whether an OpenVPN or a WireGuard profile has `name`: the two share the names. A WireGuard folder without its
/// `.conf`, as an import that was cut short leaves, is free.
fn taken(home: &Path, name: &str) -> bool {
    let wireguard = wg_profile::profiles_dir(home).join(name);
    let free = match std::fs::symlink_metadata(&wireguard) {
        Ok(meta) => meta.is_dir() && !wireguard.join(format!("{name}.conf")).is_file(),
        Err(_) => true,
    };
    !free || std::fs::symlink_metadata(profiles_dir(home).join(name)).is_ok()
}

/// `wanted`, or, if a profile has that name, the first of `wanted-2`, `wanted-3`, … that's free: names are cut to 10
/// characters, so mycompany-manila and mycompany-cebu both come out as mycompany. The number fits in the 10.
fn free_name(home: &Path, wanted: &str) -> Result<String, String> {
    if !taken(home, wanted) {
        return Ok(wanted.to_owned());
    }
    for number in 2..100 {
        let suffix = format!("-{number}");
        let stem: String = wanted.chars().take(10 - suffix.len()).collect();
        let candidate = format!("{}{suffix}", stem.trim_end_matches('-'));
        if !taken(home, &candidate) {
            return Ok(candidate);
        }
    }
    Err(format!("There are too many profiles called {wanted}."))
}

/// Renames the profile `from` to `to`: its folder and the `.ovpn` in it, which carry its name. Its other files and
/// its saved login go with it. Nothing is replaced: a name in use is refused. A profile whose tunnel is up must be
/// stopped first, which the pane sees to; the helper runs from its own copy and knows it by the old name.
pub fn rename(home: &Path, from: &str, to: &str) -> Result<(), String> {
    name::check(from)?;
    name::check(to)
        .map_err(|_| "A name is up to 10 lowercase letters, digits, - and _.".to_owned())?;
    if from == to {
        return Ok(());
    }
    let base = profiles_dir(home);
    let (old, new) = (base.join(from), base.join(to));
    if !profiles(home).iter().any(|profile| profile.name == from) {
        return Err(format!("There's no profile called {from}."));
    }
    if taken(home, to) {
        return Err(format!("There's already a profile called {to}."));
    }
    let (old_file, new_file) = (
        old.join(format!("{from}.ovpn")),
        old.join(format!("{to}.ovpn")),
    );
    if std::fs::symlink_metadata(&new_file).is_ok() {
        return Err(format!("{from} has a file called {to}.ovpn already."));
    }
    let failed = |error: std::io::Error| format!("{}: {error}", old.display());
    std::fs::rename(&old_file, &new_file).map_err(failed)?;
    if let Err(error) = rustix::fs::renameat_with(
        rustix::fs::CWD,
        &old,
        rustix::fs::CWD,
        &new,
        rustix::fs::RenameFlags::NOREPLACE,
    ) {
        // Put back as it was, so the profile isn't left half renamed.
        let _ = std::fs::rename(&new_file, &old_file);
        return Err(failed(error.into()));
    }
    Ok(())
}

/// Deletes the profile `profile_name`: its folder, with its files and saved login. A tunnel that's up must be
/// stopped first, which the pane sees to.
pub fn remove(home: &Path, profile_name: &str) -> Result<(), String> {
    name::check(profile_name)?;
    if !profiles(home)
        .iter()
        .any(|profile| profile.name == profile_name)
    {
        return Err(format!("There's no profile called {profile_name}."));
    }
    let folder = profiles_dir(home).join(profile_name);
    std::fs::remove_dir_all(&folder).map_err(|error| format!("{}: {error}", folder.display()))
}

/// Copies the `.ovpn` at `source` into `~/.config/openvpn/<name>/<name>.ovpn`, with the files it names from beside it,
/// and gives back the name. A file named by absolute path is taken only from directly beside it, and the copy names it
/// by its name alone. A profile the helper wouldn't run is refused here, with the helper's reason, so nothing is copied
/// that can't be used; if a copy fails, the profile's folder goes with it.
pub fn import(home: &Path, source: &Path) -> Result<String, String> {
    let stem = source
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("vpn");
    let wanted = name_for(stem);
    let text = std::fs::read_to_string(source)
        .map_err(|error| format!("{}: {error}", source.display()))?;
    let sanitised = profile::sanitise(&text)
        .map_err(|refusal| format!("This profile can't be used: {refusal}."))?;
    let beside = source
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    // A file named by absolute path is taken only if it's directly beside the profile, by the folder's path as given or
    // its real one, as the helper places it (files::Dir::name_in), and the copy names it by its name alone.
    let real_beside = std::fs::canonicalize(beside).ok();
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    let mut renamed = std::collections::HashMap::new();
    for (_, original) in &sanitised.files {
        let lost = || format!("It names {original}, which isn't beside it.");
        let name = if original.starts_with('/') {
            let (parent, name) = crate::files::plain_absolute(original)
                .ok()
                .and_then(|path| path.rsplit_once('/'))
                .ok_or_else(lost)?;
            let parent = Path::new(parent);
            if parent != beside && Some(parent) != real_beside.as_deref() {
                return Err(lost());
            }
            renamed.insert(original.clone(), name.to_owned());
            name.to_owned()
        } else {
            original.clone()
        };
        if files.iter().any(|(taken, _)| *taken == name) {
            continue;
        }
        let bytes = std::fs::read(beside.join(&name)).map_err(|_| lost())?;
        files.push((name, bytes));
    }
    let text = if renamed.is_empty() {
        text
    } else {
        profile::rename_files(&text, |word| renamed.get(word).cloned())
            .map_err(|refusal| format!("This profile can't be used: {refusal}."))?
    };
    let profile_name = free_name(home, &wanted)?;
    let folder = profiles_dir(home).join(&profile_name);
    let failed = |error: std::io::Error| format!("{}: {error}", folder.display());
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(profiles_dir(home))
        .map_err(failed)?;
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&folder)
        .map_err(failed)?;
    let write = |path: PathBuf, bytes: &[u8]| -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)?;
        }
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?
            .write_all(bytes)
    };
    let written =
        write(folder.join(format!("{profile_name}.ovpn")), text.as_bytes()).and_then(|()| {
            files
                .iter()
                .try_for_each(|(name, bytes)| write(folder.join(name), bytes))
        });
    if let Err(error) = written {
        // Made here a moment ago, so it holds nothing but this import's half.
        let _ = std::fs::remove_dir_all(&folder);
        return Err(failed(error));
    }
    Ok(profile_name)
}

/// A WireGuard profile just imported.
#[derive(Debug, Clone)]
pub struct WireguardImport {
    pub name: String,
    /// The file it came from, which still holds the keys: a GUI offers to delete it.
    pub original: PathBuf,
    /// Which file that was, and as of when.
    stamp: (u64, u64, u64, i64, i64),
}

impl WireguardImport {
    /// Deletes the original, if it's still the file that was imported; one that's already gone is fine.
    pub fn delete_original(&self) -> Result<(), String> {
        let failed = |error: std::io::Error| format!("{}: {error}", self.original.display());
        match std::fs::symlink_metadata(&self.original) {
            Ok(meta) if stamp(&meta) == self.stamp => {
                std::fs::remove_file(&self.original).map_err(failed)
            }
            Ok(_) => Err(format!(
                "{} has changed since it was imported, so it wasn't deleted.",
                self.original.display()
            )),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(failed(error)),
        }
    }
}

fn stamp(meta: &std::fs::Metadata) -> (u64, u64, u64, i64, i64) {
    (meta.dev(), meta.ino(), meta.len(), meta.mtime(), meta.mtime_nsec())
}

/// The user's WireGuard profiles: each `~/.config/wireguard/<name>/<name>.conf` with a name the helper takes, in a
/// folder that isn't a link.
pub fn wireguard_profiles(home: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(wg_profile::profiles_dir(home)) else {
        return Vec::new();
    };
    let mut out: Vec<String> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let profile_name = entry.file_name().into_string().ok()?;
            name::check(&profile_name).ok()?;
            let folder = entry.path();
            let listed = std::fs::symlink_metadata(&folder).ok()?.is_dir()
                && folder.join(format!("{profile_name}.conf")).is_file();
            listed.then_some(profile_name)
        })
        .collect();
    out.sort();
    out
}

/// Imports the WireGuard `.conf` at `source`: its keys go to the keyring on `connection` (the session bus) and the
/// rest to `~/.config/wireguard/<name>/<name>.conf`. An OpenVPN profile's name is refused; a WireGuard one's is
/// numbered. A locked keyring is reported (`wg_keys::is_locked`). If anything fails, nothing is kept.
pub async fn import_wireguard(
    connection: &zbus::Connection,
    home: &Path,
    source: &Path,
) -> Result<WireguardImport, String> {
    let at_source = |error: std::io::Error| format!("{}: {error}", source.display());
    // The file itself, not a link to it, so that deleting the original deletes the keys in it.
    let original = std::fs::canonicalize(source).map_err(at_source)?;
    let meta = std::fs::metadata(&original).map_err(at_source)?;
    if !meta.is_file() || meta.len() > wg_profile::MAX_BYTES {
        return Err(format!("{} isn't a WireGuard profile.", source.display()));
    }
    let text = Zeroizing::new(std::fs::read_to_string(&original).map_err(at_source)?);
    let unusable = |why: String| format!("This profile can't be used: {why}.");
    let conf = wg_profile::parse(&text).map_err(unusable)?;
    if conf.private_key.is_none() {
        return Err(unusable("[Interface] has no PrivateKey".to_owned()));
    }
    let stem = source.file_stem().and_then(|stem| stem.to_str());
    let wanted = name_for(stem.unwrap_or("vpn"));
    let base = wg_profile::profiles_dir(home);
    let at_base = |error: std::io::Error| format!("{}: {error}", base.display());
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&base)
        .map_err(at_base)?;
    // Held until the profile is in place, so that no other import settles on the same name meanwhile.
    let _lock = lock(base.clone()).await.map_err(at_base)?;
    if std::fs::symlink_metadata(profiles_dir(home).join(&wanted)).is_ok() {
        return Err(format!(
            "There's already an OpenVPN profile called {wanted}. Give the file another name and import it again."
        ));
    }
    let profile_name = free_name(home, &wanted)?;
    let folder = base.join(&profile_name);
    let failed = |error: std::io::Error| format!("{}: {error}", folder.display());
    // The folder of an import that was cut short is used again.
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&folder)
        .map_err(failed)?;
    // Under another name until it's whole, as the profile is listed by this one.
    let temporary = folder.join("new");
    let _ = std::fs::remove_file(&temporary);
    let kept = async {
        wg_keys::store(connection, &profile_name, &conf).await?;
        let written = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)
            .and_then(|mut out| {
                out.write_all(wg_profile::render(&conf).as_bytes())?;
                out.sync_all()
            })
            .and_then(|()| std::fs::rename(&temporary, folder.join(format!("{profile_name}.conf"))));
        match written {
            Ok(()) => Ok(()),
            Err(error) => Err(wg_keys::take_back(connection, &profile_name, failed(error)).await),
        }
    }
    .await;
    if let Err(error) = kept {
        let _ = std::fs::remove_file(&temporary);
        // Only if that leaves it empty.
        let _ = std::fs::remove_dir(&folder);
        return Err(error);
    }
    Ok(WireguardImport {
        name: profile_name,
        original,
        stamp: stamp(&meta),
    })
}

/// Waits for the lock on `folder`, which is held until the file is dropped or this process ends.
async fn lock(folder: PathBuf) -> std::io::Result<std::fs::File> {
    blocking::unblock(move || {
        let folder = std::fs::File::open(folder)?;
        folder.lock()?;
        Ok(folder)
    })
    .await
}

/// Deletes the WireGuard profile `profile_name`: its keys, then its folder. If the keys can't be removed (a locked
/// keyring), the profile stays. A tunnel that's up must be stopped first.
pub async fn remove_wireguard(
    connection: &zbus::Connection,
    home: &Path,
    profile_name: &str,
) -> Result<(), String> {
    name::check(profile_name)?;
    if !wireguard_profiles(home).iter().any(|name| name == profile_name) {
        return Err(format!("There's no profile called {profile_name}."));
    }
    wg_keys::remove(connection, profile_name).await?;
    let folder = wg_profile::profiles_dir(home).join(profile_name);
    std::fs::remove_dir_all(&folder).map_err(|error| format!("{}: {error}", folder.display()))
}

/// The file that remembers the profile connected last, for the Control Center's tile:
/// `$XDG_STATE_HOME/autark/vpn-last` (`~/.local/state/autark/vpn-last`).
pub fn last_used_file() -> Option<PathBuf> {
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state"))
        })?;
    Some(state.join("autark/vpn-last"))
}

/// The profile connected last, if it's a name.
pub fn last_used(file: &Path) -> Option<String> {
    let text = std::fs::read_to_string(file).ok()?;
    let profile_name = text.trim();
    name::check(profile_name).ok()?;
    Some(profile_name.to_owned())
}

/// Remembers `profile_name` as the one connected last.
pub fn remember(file: &Path, profile_name: &str) {
    if name::check(profile_name).is_err() {
        return;
    }
    let written = file
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| {
            let temporary = file.with_extension("new");
            std::fs::write(&temporary, format!("{profile_name}\n"))?;
            std::fs::rename(&temporary, file)
        });
    if let Err(error) = written {
        eprintln!("vpn: {}: {error}", file.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wg_keys::fake::Keyring;
    use std::os::unix::fs::PermissionsExt;
    use zbus::DBusError;

    #[test]
    fn errors_go_by_name() {
        let names: Vec<String> = [
            Error::Dismissed(String::new()),
            Error::NotAuthorized(String::new()),
            Error::InvalidArgs(String::new()),
            Error::Failed(String::new()),
        ]
        .iter()
        .map(|error| error.name().to_string())
        .collect();
        assert_eq!(
            names,
            [
                "org.autark.Vpn1.Error.Dismissed",
                "org.autark.Vpn1.Error.NotAuthorized",
                "org.autark.Vpn1.Error.InvalidArgs",
                "org.autark.Vpn1.Error.Failed",
            ]
        );
    }

    #[test]
    fn polkit_tells_a_closed_prompt_from_a_refusal() {
        let action = "org.autark.vpn.connect";
        assert!(polkit_verdict(true, &HashMap::new(), action).is_ok());
        let dismissed = HashMap::from([("polkit.dismissed".to_owned(), "true".to_owned())]);
        assert!(matches!(
            polkit_verdict(false, &dismissed, action),
            Err(Error::Dismissed(_))
        ));
        assert!(matches!(
            polkit_verdict(false, &HashMap::new(), action),
            Err(Error::NotAuthorized(why)) if why.contains(action)
        ));
        // Allowed is allowed, whatever the details say.
        assert!(polkit_verdict(true, &dismissed, action).is_ok());
    }

    #[test]
    fn a_failed_call_says_what_a_gui_does_about_it() {
        let unknown = zbus::Error::FDO(Box::new(zbus::fdo::Error::ServiceUnknown("x".into())));
        assert_eq!(Failure::of(&unknown), Failure::Unavailable);
        let spawn = zbus::Error::FDO(Box::new(zbus::fdo::Error::SpawnExecFailed("x".into())));
        assert_eq!(Failure::of(&spawn), Failure::Unavailable);
        assert_eq!(
            Failure::of(&zbus::Error::InvalidReply),
            Failure::Refused(zbus::Error::InvalidReply.to_string())
        );
        assert_eq!(Failure::Dismissed.message(), None);
        assert!(
            Failure::NotAuthorized
                .message()
                .unwrap()
                .contains("administrator")
        );
        assert_eq!(
            Failure::Refused("work isn't connected".into())
                .message()
                .unwrap(),
            "Work isn't connected."
        );
    }

    #[test]
    fn states_read_and_say_as_the_helper_spells_them() {
        for state in [
            State::Disconnected,
            State::Connecting,
            State::NeedsInput,
            State::Connected,
            State::Reconnecting,
            State::Disconnecting,
        ] {
            assert_eq!(parse_state(state.as_str()), state);
        }
        assert_eq!(parse_state("something new"), State::Connecting);
        assert_eq!(label(State::Connected), "Connected");
        assert_eq!(label(State::NeedsInput), "Waiting for you");
        assert!(is_on(State::NeedsInput) && is_on(State::Reconnecting));
        assert!(!is_on(State::Disconnected) && !is_on(State::Disconnecting));
    }

    fn prompt(kind: &str, fields: &[&str], echo: bool) -> Prompt {
        Prompt {
            name: "work".into(),
            kind: kind.into(),
            prompt: "Enter code".into(),
            fields: fields.iter().map(|f| f.to_string()).collect(),
            echo,
        }
    }

    #[test]
    fn each_question_is_dealt_with_in_its_own_way() {
        // openvpn's passphrase for a key has the same kind as WireGuard's keys, and another field.
        let passphrase = prompt("private-key", &["password"], false);
        assert_eq!(passphrase.ask(), Ask::Form);
        assert_eq!(passphrase.buttons(), ("Connect", "Cancel"));
        assert_eq!(prompt("private-key", &["private-key"], false).ask(), Ask::Keys);
        assert_eq!(prompt("keep", &[], false).ask(), Ask::Keep);
        assert_eq!(prompt("login", &["username", "password"], false).ask(), Ask::Form);
        // What is filled in is only asked while the tunnel waits for it.
        assert!(passphrase.still_asked(State::NeedsInput));
        assert!(!passphrase.still_asked(State::Connecting) && !passphrase.still_asked(State::Disconnected));
    }

    #[test]
    fn a_dismissed_unlock_says_nothing_and_the_keyring_is_named_once() {
        assert_eq!(unlock_refusal("the keyring: the keyring was not unlocked"), None);
        let said = unlock_refusal("the keyring: the keyring is gone");
        assert_eq!(said.as_deref(), Some("the keyring is gone"));
        let none = "the keyring: there is no default keyring; create one first";
        assert_eq!(unlock_refusal(none).as_deref(), Some(none));
    }

    #[test]
    fn a_wireguard_file_is_told_from_an_openvpn_one() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("x.conf");
        let is = |text: &str| {
            std::fs::write(&file, text).unwrap();
            is_wireguard_file(&file)
        };
        assert!(is("# office\n\n [interface]  # mine\nAddress = 10.0.0.2\n"));
        // As Windows editors save it, with a byte order mark.
        assert!(is("\u{feff}[Interface]\nAddress = 10.0.0.2\n"));
        assert!(!is("client\nremote a 1\n# [Interface]\n"));
        assert!(!is("client\n<ca>\nTUlJ\n</ca>\n"));
        assert!(!is_wireguard_file(&folder.path().join("nothere.conf")));
    }

    #[test]
    fn a_prompt_asks_for_its_fields_and_hides_the_secret_ones() {
        let code = prompt("challenge", &["code"], true);
        assert_eq!(code.title(), "Code for work");
        assert_eq!(
            code.inputs(),
            [Input {
                label: "Code",
                hidden: false
            }]
        );
        let login = prompt("login", &["username", "password", "code"], false);
        assert_eq!(login.title(), "Log in to work");
        assert_eq!(
            login.inputs(),
            [
                Input {
                    label: "Username",
                    hidden: false
                },
                Input {
                    label: "Password",
                    hidden: true
                },
                Input {
                    label: "Code",
                    hidden: true
                },
            ]
        );
        assert_eq!(
            prompt("private-key", &["password"], false).title(),
            "Unlock work's key"
        );
        let values = |v: &[&str]| v.iter().map(|v| v.to_string()).collect::<Vec<_>>();
        assert!(code.check(&values(&["123"])).is_ok());
        assert!(code.check(&values(&[""])).is_err());
        assert!(code.check(&values(&["1", "2"])).is_err());
        assert!(code.check(&values(&["1\n2"])).is_err());
    }

    #[test]
    fn a_file_name_becomes_a_profile_name() {
        assert_eq!(name_for("Work"), "work");
        assert_eq!(name_for("My Office VPN"), "my-office");
        assert_eq!(name_for("--x--"), "x");
        assert_eq!(name_for("Ünïcode"), "n-code");
        assert_eq!(name_for("!!!"), "vpn");
        for stem in ["Work", "My Office VPN", "a.b.c", "0123456789abc", "é"] {
            assert_eq!(name::check(&name_for(stem)), Ok(()), "{stem}");
        }
    }

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn import_copies_a_profile_and_its_files_and_refuses_one_the_helper_wouldnt_run() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let downloads = root.path().join("downloads");
        std::fs::create_dir_all(downloads.join("keys")).unwrap();
        std::fs::write(
            downloads.join("Office.ovpn"),
            "client\nremote a 1\nca keys/ca.crt\nauth-user-pass\n",
        )
        .unwrap();
        std::fs::write(downloads.join("keys/ca.crt"), "CA").unwrap();
        assert_eq!(
            import(&home, &downloads.join("Office.ovpn")).unwrap(),
            "office"
        );
        let folder = home.join(".config/openvpn/office");
        assert_eq!(
            std::fs::read_to_string(folder.join("keys/ca.crt")).unwrap(),
            "CA"
        );
        assert_eq!(mode(&folder), 0o700);
        assert_eq!(mode(&folder.join("office.ovpn")), 0o600);
        assert_eq!(
            profiles(&home),
            [Profile {
                name: "office".into(),
                login_saved: false
            }]
        );
        // Again: there's one already, so this one is numbered.
        assert_eq!(
            import(&home, &downloads.join("Office.ovpn")).unwrap(),
            "office-2"
        );

        std::fs::write(downloads.join("evil.ovpn"), "client\nup /tmp/x.sh\n").unwrap();
        let refused = import(&home, &downloads.join("evil.ovpn")).unwrap_err();
        assert!(refused.contains("“up” runs a program"), "{refused}");
        std::fs::write(downloads.join("lost.ovpn"), "client\nca missing.crt\n").unwrap();
        assert!(
            import(&home, &downloads.join("lost.ovpn"))
                .unwrap_err()
                .contains("missing.crt")
        );
        assert!(!home.join(".config/openvpn/evil").exists());
        assert!(!home.join(".config/openvpn/lost").exists());
    }

    #[test]
    fn import_takes_files_named_by_absolute_path_beside_the_profile() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let downloads = root.path().join("downloads");
        std::fs::create_dir_all(downloads.join("keys")).unwrap();
        std::fs::write(downloads.join("ca.pem"), "CA").unwrap();
        std::fs::write(downloads.join("ta.key"), "TA").unwrap();
        std::fs::write(
            downloads.join("Work.ovpn"),
            format!(
                "client\nremote a 1\nca {}\n<connection>\nremote b 1\n</connection>\ntls-auth '{}' 1\ncert ca.pem\n",
                downloads.join("ca.pem").display(),
                downloads.join("ta.key").display()
            ),
        )
        .unwrap();
        assert_eq!(import(&home, &downloads.join("Work.ovpn")).unwrap(), "work");
        let folder = home.join(".config/openvpn/work");
        assert_eq!(
            std::fs::read_to_string(folder.join("ca.pem")).unwrap(),
            "CA"
        );
        assert_eq!(
            std::fs::read_to_string(folder.join("ta.key")).unwrap(),
            "TA"
        );
        // The copy names them by the name they have in its own folder.
        assert_eq!(
            std::fs::read_to_string(folder.join("work.ovpn")).unwrap(),
            "client\nremote a 1\nca ca.pem\n<connection>\nremote b 1\n</connection>\ntls-auth ta.key 1\ncert ca.pem\n"
        );

        // Anywhere but directly beside it is refused, and nothing is made.
        std::fs::write(downloads.join("keys/key.pem"), "KEY").unwrap();
        std::fs::write(root.path().join("elsewhere.pem"), "ELSEWHERE").unwrap();
        for (name, path) in [
            ("sub", downloads.join("keys/key.pem").display().to_string()),
            (
                "out",
                root.path().join("elsewhere.pem").display().to_string(),
            ),
            ("up", format!("{}/../downloads/ca.pem", downloads.display())),
            ("etc", "/etc/passwd".to_owned()),
        ] {
            std::fs::write(
                downloads.join(format!("{name}.ovpn")),
                format!("client\nremote a 1\nca {path}\n"),
            )
            .unwrap();
            let refused = import(&home, &downloads.join(format!("{name}.ovpn"))).unwrap_err();
            // A path with `..` in it is turned down sooner, by the check the helper makes.
            assert!(
                refused.contains("isn't beside it")
                    || refused.contains("isn't a file in the profile's folder"),
                "{path}: {refused}"
            );
            assert!(!home.join(".config/openvpn").join(name).exists(), "{path}");
        }
    }

    #[test]
    fn two_files_that_cut_to_one_name_are_both_imported() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let downloads = root.path().join("downloads");
        std::fs::create_dir_all(&downloads).unwrap();
        for stem in ["mycompany-manila", "mycompany-cebu", "mycompany-davao"] {
            std::fs::write(
                downloads.join(format!("{stem}.ovpn")),
                "client\nremote a 1\n",
            )
            .unwrap();
        }
        let imported: Vec<String> = ["mycompany-manila", "mycompany-cebu", "mycompany-davao"]
            .iter()
            .map(|stem| import(&home, &downloads.join(format!("{stem}.ovpn"))).unwrap())
            .collect();
        assert_eq!(imported, ["mycompany", "mycompan-2", "mycompan-3"]);
        let names: Vec<String> = profiles(&home).into_iter().map(|p| p.name).collect();
        assert_eq!(names, ["mycompan-2", "mycompan-3", "mycompany"]);
        for name in &imported {
            assert_eq!(name::check(name), Ok(()), "{name}");
        }
    }

    #[test]
    fn a_profile_is_renamed_and_removed() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path();
        let base = home.join(".config/openvpn");
        for name in ["work", "home"] {
            std::fs::create_dir_all(base.join(name)).unwrap();
            std::fs::write(
                base.join(name).join(format!("{name}.ovpn")),
                "client\nca ca.crt\n",
            )
            .unwrap();
        }
        std::fs::write(base.join("work/ca.crt"), "CA").unwrap();
        save_login(home, "work", "me", "pw").unwrap();

        rename(home, "work", "manila").unwrap();
        assert!(!base.join("work").exists());
        assert_eq!(
            std::fs::read_to_string(base.join("manila/ca.crt")).unwrap(),
            "CA"
        );
        assert_eq!(
            profiles(home),
            [
                Profile {
                    name: "home".into(),
                    login_saved: false
                },
                Profile {
                    name: "manila".into(),
                    login_saved: true
                },
            ]
        );
        // A name in use, one the helper wouldn't take, or a profile that isn't there: nothing moves.
        assert!(
            rename(home, "manila", "home")
                .unwrap_err()
                .contains("already")
        );
        assert!(rename(home, "manila", "Bad Name").is_err());
        assert!(rename(home, "manila", "../x").is_err());
        assert!(rename(home, "nothere", "x").is_err());
        assert!(base.join("manila/manila.ovpn").is_file());

        remove(home, "manila").unwrap();
        assert!(!base.join("manila").exists());
        assert!(remove(home, "manila").is_err());
        assert!(remove(home, "../openvpn").is_err());
        assert_eq!(profiles(home).len(), 1);
    }

    #[test]
    fn a_failed_import_leaves_no_folder_behind() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let downloads = root.path().join("downloads");
        std::fs::create_dir_all(&downloads).unwrap();
        // A file named after the profile itself can't be written beside it.
        std::fs::write(downloads.join("x.ovpn"), "client\nremote a 1\nca x.ovpn\n").unwrap();
        assert!(import(&home, &downloads.join("x.ovpn")).is_err());
        assert!(!home.join(".config/openvpn/x").exists());
    }

    const PRIVATE: &str = "yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk=";
    const PUBLIC: &str = "xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=";
    const PRESHARED: &str = "FpCyhws9cxwWoV4xELtfJvjJN+zQVRPISllRWgeopVE=";

    /// A temporary HOME with `Downloads/<file>` holding a WireGuard profile.
    fn downloaded(file: &str, extra: &str) -> (tempfile::TempDir, PathBuf) {
        let home = tempfile::tempdir().unwrap();
        let downloads = home.path().join("Downloads");
        std::fs::create_dir_all(&downloads).unwrap();
        let source = downloads.join(file);
        std::fs::write(
            &source,
            format!(
                "# old key: {PRIVATE}\n[Interface]\nPrivateKey = {PRIVATE}\nAddress = 10.0.0.2/32\n{extra}\n\
                 [Peer]\nPublicKey = {PUBLIC}\nPresharedKey = {PRESHARED}\nAllowedIPs = 0.0.0.0/0\n\
                 Endpoint = vpn.example.com:51820\n"
            ),
        )
        .unwrap();
        (home, source)
    }

    /// Every file under `folder` that has either key in it.
    fn with_keys(folder: &Path) -> Vec<PathBuf> {
        let mut found = Vec::new();
        for entry in std::fs::read_dir(folder).unwrap().map(Result::unwrap) {
            if entry.file_type().unwrap().is_dir() {
                found.extend(with_keys(&entry.path()));
                continue;
            }
            let bytes = std::fs::read(entry.path()).unwrap();
            let holds = |key: &str| bytes.windows(43).any(|window| window == &key.as_bytes()[..43]);
            if holds(PRIVATE) || holds(PRESHARED) {
                found.push(entry.path());
            }
        }
        found
    }

    fn filed(keyring: &Keyring) -> usize {
        keyring.ring.lock().unwrap().items.len()
    }

    #[test]
    fn a_wireguard_import_leaves_no_key_in_any_file() {
        async_io::block_on(async {
            let keyring = Keyring::start().await;
            let (root, source) = downloaded("Office.conf", "");
            let home = root.path();
            let imported = import_wireguard(&keyring.client, home, &source).await.unwrap();
            assert_eq!(imported.name, "office");
            assert_eq!(imported.original, source.canonicalize().unwrap());
            // The original is the only file with them, until it's deleted.
            assert_eq!(with_keys(home), [source.as_path()]);
            imported.delete_original().unwrap();
            assert!(!source.exists());
            assert_eq!(with_keys(home), Vec::<PathBuf>::new());
            imported.delete_original().unwrap();

            let folder = home.join(".config/wireguard/office");
            assert_eq!(mode(&folder), 0o700);
            assert_eq!(mode(&folder.join("office.conf")), 0o600);
            assert_eq!(wireguard_profiles(home), ["office"]);
            let text = std::fs::read_to_string(folder.join("office.conf")).unwrap();
            let conf = wg_profile::parse_stored(&text).unwrap();
            let keys = wg_keys::load(&keyring.client, "office", &conf).await.unwrap();
            assert_eq!(keys.private.as_str(), PRIVATE);
            assert_eq!(keys.preshared[0].as_ref().unwrap().as_str(), PRESHARED);

            remove_wireguard(&keyring.client, home, "office").await.unwrap();
            assert!(!folder.exists());
            assert_eq!(filed(&keyring), 0);
            assert!(remove_wireguard(&keyring.client, home, "office").await.is_err());
            assert!(remove_wireguard(&keyring.client, home, "../openvpn").await.is_err());
        });
    }

    #[test]
    fn an_import_started_during_another_takes_another_name() {
        use futures_util::future::join;
        async_io::block_on(async {
            let keyring = Keyring::start().await;
            let (root, source) = downloaded("work.conf", "");
            let home = root.path();
            // Another profile of the same file name, with a key of its own.
            let other = home.join("work.conf");
            let text = std::fs::read_to_string(&source).unwrap();
            std::fs::write(&other, text.replace(PRIVATE, PUBLIC)).unwrap();
            keyring.ring.lock().unwrap().holds = true;
            let second = async {
                // Once the first is filing its keys.
                while !keyring.ring.lock().unwrap().held {
                    async_io::Timer::after(std::time::Duration::from_millis(10)).await;
                }
                let release = async {
                    async_io::Timer::after(std::time::Duration::from_millis(200)).await;
                    keyring.ring.lock().unwrap().holds = false;
                };
                join(import_wireguard(&keyring.client, home, &other), release).await.0
            };
            let (first, second) = join(import_wireguard(&keyring.client, home, &source), second).await;
            assert_eq!([first.unwrap().name, second.unwrap().name], ["work", "work-2"]);
            for (profile_name, private) in [("work", PRIVATE), ("work-2", PUBLIC)] {
                let file = home.join(format!(".config/wireguard/{profile_name}/{profile_name}.conf"));
                let conf = wg_profile::parse_stored(&std::fs::read_to_string(file).unwrap()).unwrap();
                let keys = wg_keys::load(&keyring.client, profile_name, &conf).await.unwrap();
                assert_eq!(keys.private.as_str(), private);
            }
        });
    }

    #[test]
    fn an_openvpn_profiles_name_is_never_shared() {
        async_io::block_on(async {
            let keyring = Keyring::start().await;
            let (root, source) = downloaded("work.conf", "");
            let home = root.path();
            let openvpn = home.join(".config/openvpn/work");
            std::fs::create_dir_all(&openvpn).unwrap();
            std::fs::write(openvpn.join("work.ovpn"), "client\n").unwrap();
            let why = import_wireguard(&keyring.client, home, &source).await.unwrap_err();
            assert!(why.contains("OpenVPN profile called work"), "{why}");
            assert!(!home.join(".config/wireguard/work").exists());
            assert_eq!(filed(&keyring), 0);

            // From the other side: OpenVPN takes no name a WireGuard profile has.
            let (_other, lab) = downloaded("lab.conf", "");
            assert_eq!(import_wireguard(&keyring.client, home, &lab).await.unwrap().name, "lab");
            assert_eq!(import_wireguard(&keyring.client, home, &lab).await.unwrap().name, "lab-2");
            let ovpn = home.join("Downloads/lab.ovpn");
            std::fs::write(&ovpn, "client\nremote a 1\n").unwrap();
            assert_eq!(import(home, &ovpn).unwrap(), "lab-3");
            assert!(rename(home, "work", "lab").unwrap_err().contains("already"));
        });
    }

    #[test]
    fn a_wireguard_import_that_fails_leaves_nothing() {
        async_io::block_on(async {
            let keyring = Keyring::start().await;
            let (root, source) = downloaded("work.conf", "");
            let home = root.path();
            let nothing = |keyring: &Keyring| {
                assert!(wireguard_profiles(home).is_empty());
                assert!(!home.join(".config/wireguard/work").exists());
                assert_eq!(filed(keyring), 0);
                assert!(source.exists());
            };

            keyring.ring.lock().unwrap().locked = true;
            let why = import_wireguard(&keyring.client, home, &source).await.unwrap_err();
            assert!(wg_keys::is_locked(&why), "{why}");
            nothing(&keyring);
            keyring.ring.lock().unwrap().locked = false;

            // The private key is taken and the preshared one isn't.
            keyring.ring.lock().unwrap().room = Some(1);
            assert!(import_wireguard(&keyring.client, home, &source).await.is_err());
            nothing(&keyring);
            keyring.ring.lock().unwrap().room = None;

            let (_other, hooked) = downloaded("work.conf", "PostUp = /tmp/x.sh");
            let why = import_wireguard(&keyring.client, home, &hooked).await.unwrap_err();
            assert!(why.contains("PostUp"), "{why}");
            nothing(&keyring);

            std::fs::write(home.join("Downloads/keyless.conf"), "[Interface]\nAddress = 10.0.0.2\n\
                [Peer]\nPublicKey = xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=\nAllowedIPs = 10.0.0.0/8\n").unwrap();
            let why = import_wireguard(&keyring.client, home, &home.join("Downloads/keyless.conf"))
                .await
                .unwrap_err();
            assert!(why.contains("PrivateKey"), "{why}");
            assert!(import_wireguard(&keyring.client, home, &home.join("Downloads")).await.is_err());
            nothing(&keyring);
        });
    }

    #[test]
    fn a_locked_keyring_keeps_the_profile_and_its_keys() {
        async_io::block_on(async {
            let keyring = Keyring::start().await;
            let (root, source) = downloaded("work.conf", "");
            let home = root.path();
            import_wireguard(&keyring.client, home, &source).await.unwrap();
            keyring.ring.lock().unwrap().locked = true;
            let why = remove_wireguard(&keyring.client, home, "work").await.unwrap_err();
            assert!(wg_keys::is_locked(&why), "{why}");
            assert_eq!(wireguard_profiles(home), ["work"]);
            assert_eq!(filed(&keyring), 2);
        });
    }

    #[test]
    fn a_folder_without_a_profile_is_free() {
        async_io::block_on(async {
            let keyring = Keyring::start().await;
            let (root, source) = downloaded("work.conf", "");
            let home = root.path();
            // What an import that was cut short leaves.
            let folder = home.join(".config/wireguard/work");
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("new"), "half").unwrap();
            let imported = import_wireguard(&keyring.client, home, &source).await.unwrap();
            assert_eq!(imported.name, "work");
            assert_eq!(wireguard_profiles(home), ["work"]);
            assert!(!folder.join("new").exists());
        });
    }

    #[test]
    fn a_failure_after_the_keys_are_filed_takes_them_back() {
        async_io::block_on(async {
            let keyring = Keyring::start().await;
            let (root, source) = downloaded("work.conf", "");
            let home = root.path();
            // The stored copy can't take its name: a folder has it.
            let folder = home.join(".config/wireguard/work");
            std::fs::create_dir_all(folder.join("work.conf")).unwrap();
            assert!(import_wireguard(&keyring.client, home, &source).await.is_err());
            assert_eq!(filed(&keyring), 0);
            assert!(!folder.join("new").exists() && source.exists());

            // Locked half way, so what was filed can't be taken back: said.
            std::fs::remove_dir_all(&folder).unwrap();
            keyring.ring.lock().unwrap().locks_after = Some(1);
            let why = import_wireguard(&keyring.client, home, &source).await.unwrap_err();
            assert!(wg_keys::is_locked(&why) && why.contains("may still be in the keyring"), "{why}");
            assert!(!folder.exists());
        });
    }

    #[test]
    fn an_original_that_changed_is_not_deleted() {
        async_io::block_on(async {
            let keyring = Keyring::start().await;
            let (root, source) = downloaded("work.conf", "");
            let imported = import_wireguard(&keyring.client, root.path(), &source).await.unwrap();
            std::fs::write(&source, "something else now").unwrap();
            assert!(imported.delete_original().is_err());
            assert!(source.exists());
        });
    }

    #[test]
    fn a_login_is_saved_as_the_script_saves_it_and_forgotten() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path();
        let folder = home.join(".config/openvpn/work");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("work.ovpn"), "client\n").unwrap();
        save_login(home, "work", "me", "pw").unwrap();
        let auth = folder.join("auth");
        assert_eq!(std::fs::read_to_string(&auth).unwrap(), "me\npw\n");
        assert_eq!(mode(&auth), 0o600);
        assert!(!folder.join("auth.new").exists());
        // The helper reads it back as a login.
        assert_eq!(
            crate::mgmt::Login::from_file(&std::fs::read(&auth).unwrap()).map(|l| l.username),
            Some("me".to_owned())
        );
        assert!(profiles(home)[0].login_saved);
        save_login(home, "work", "me2", "pw2").unwrap();
        assert_eq!(std::fs::read_to_string(&auth).unwrap(), "me2\npw2\n");
        assert!(save_login(home, "work", "", "pw").is_err());
        assert!(save_login(home, "work", "me", "a\nb").is_err());
        assert!(save_login(home, "nothere", "me", "pw").is_err());
        assert!(save_login(home, "../x", "me", "pw").is_err());
        forget_login(home, "work").unwrap();
        assert!(!auth.exists());
        forget_login(home, "work").unwrap();
    }

    #[test]
    fn profiles_on_disk_leave_out_what_the_helper_wouldnt_take() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path();
        let base = home.join(".config/openvpn");
        for name in ["work", "Bad Name", "empty"] {
            std::fs::create_dir_all(base.join(name)).unwrap();
        }
        std::fs::write(base.join("work/work.ovpn"), "client\n").unwrap();
        std::fs::write(base.join("Bad Name/Bad Name.ovpn"), "client\n").unwrap();
        std::os::unix::fs::symlink(base.join("work"), base.join("link")).unwrap();
        assert_eq!(
            profiles(home),
            [Profile {
                name: "work".into(),
                login_saved: false
            }]
        );
        assert!(profiles(&home.join("none")).is_empty());
    }

    #[test]
    fn the_last_profile_used_is_remembered() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("state/autark/vpn-last");
        assert_eq!(last_used(&file), None);
        remember(&file, "work");
        assert_eq!(last_used(&file).as_deref(), Some("work"));
        remember(&file, "../evil");
        assert_eq!(last_used(&file).as_deref(), Some("work"));
        std::fs::write(&file, "Not A Name\n").unwrap();
        assert_eq!(last_used(&file), None);
    }
}

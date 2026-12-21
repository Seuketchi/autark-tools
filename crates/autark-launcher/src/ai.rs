//! `autark-ai`'s calls as the launcher and the Assistant panel use them, and what they share in showing Kith's
//! actions and errors.

use std::cell::RefCell;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use autark_common::pick;
use gtk::gio;
use serde_json::{Value, json};

#[zbus::proxy(
    interface = "org.autark.AI1",
    default_service = "org.autark.AI1",
    default_path = "/org/autark/AI1"
)]
pub trait Ai {
    fn chat(&self, text: &str) -> zbus::Result<String>;
    fn chat_answer(
        &self,
        question: &str,
        files: &[&str],
    ) -> zbus::Result<(u32, u64, Vec<(String, String)>)>;
    fn answer_suggestion(&self, entry: u64, answer: &str) -> zbus::Result<String>;
    fn history(&self) -> zbus::Result<String>;
    fn clear_history(&self) -> zbus::Result<()>;
    fn stop(&self, id: u32) -> zbus::Result<()>;
    #[zbus(property(emits_changed_signal = "false"))]
    fn state(&self) -> zbus::Result<String>;
    #[zbus(signal)]
    fn state_changed(&self, state: String) -> zbus::Result<()>;
    #[zbus(signal)]
    fn answer_piece(&self, id: u32, offset: u32, text: String) -> zbus::Result<()>;
    #[zbus(signal)]
    fn answer_done(&self, id: u32, error: String) -> zbus::Result<()>;
    #[zbus(signal)]
    fn history_changed(&self) -> zbus::Result<()>;
}

thread_local! {
    static SESSION: RefCell<Option<zbus::Connection>> = const { RefCell::new(None) };
}

/// `autark-ai` on the session bus, over one connection for the whole launcher.
pub async fn proxy() -> zbus::Result<AiProxy<'static>> {
    let cached = SESSION.with(|session| session.borrow().clone());
    let connection = match cached {
        Some(connection) => connection,
        None => {
            let connection = zbus::Connection::session().await?;
            SESSION.with(|session| *session.borrow_mut() = Some(connection.clone()));
            connection
        }
    };
    AiProxy::new(&connection).await
}

/// Approves the card in Kith's conversation entry `entry` at `autark-ai`'s Gate, running the actions at the places
/// in `chosen` (all of them for `None`): how each went, empty for done. A suggestion's card is its one offer. The
/// Gate's `approve.sock` asks the kernel which program is calling, and only the shell's UI may approve; a bus call
/// can't run anything any more.
/// A card shown for a proposal at the Gate is named by the proposal's id, `proposal`, which the Gate keeps.
pub async fn approve(
    entry: u64,
    proposal: Option<&str>,
    chosen: Option<Vec<u32>>,
) -> Result<Vec<String>, String> {
    let mut card = match proposal.filter(|id| !id.is_empty()) {
        Some(id) => json!({ "id": id }),
        None => json!({ "entry": entry }),
    };
    if let Some(chosen) = chosen {
        card["chosen"] = json!(chosen);
    }
    let request = json!({ "approve": card });
    let reply = gio::spawn_blocking(move || at_the_gate(&request))
        .await
        .map_err(|_| "asking Kith's Gate stopped".to_owned())??;
    Ok(reply["results"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|result| result.as_str().unwrap_or_default().to_owned())
        .collect())
}

/// Approves the fact, skill or task Kith proposed in conversation entry `entry`, as its card shows it: `edit` is the
/// fact's text, the skill's name or the whole task. Like actions, they're saved only on `approve.sock`, by the
/// shell's UI. The Gate's reply (for a task, its timer's `unit` and `next` run), or why it wasn't saved.
pub async fn approve_edited(entry: u64, edit: Value) -> Result<Value, String> {
    let request = json!({ "approve": { "entry": entry, "edit": edit } });
    let reply = gio::spawn_blocking(move || at_the_gate(&request))
        .await
        .map_err(|_| "asking Kith's Gate stopped".to_owned())??;
    match reply["results"][0].as_str() {
        Some("") => Ok(reply),
        Some(why) => Err(why.to_owned()),
        None => Err("Kith's Gate gave no answer".to_owned()),
    }
}

/// Says no to the card in conversation entry `entry`, at the Gate.
pub async fn deny(entry: u64) -> Result<(), String> {
    let request = json!({ "deny": { "entry": entry } });
    gio::spawn_blocking(move || at_the_gate(&request))
        .await
        .map_err(|_| "asking Kith's Gate stopped".to_owned())?
        .map(|_| ())
}

/// Opens each file named for Kith, now, as you sent them, and hands each open file to the Gate on `approve.sock`
/// for the answer you asked for (K4): it reads only what the shell's UI opened for you, never a path. The grants to
/// ask with, and the files that weren't handed with why not (`autark_common::pick`'s rules: in your home folder, no
/// dotfiles, no link out).
pub async fn hand(names: Vec<String>) -> (Vec<String>, Vec<(String, String)>) {
    gio::spawn_blocking(move || {
        let (mut grants, mut refused) = (Vec::new(), Vec::new());
        for name in names {
            match pick_and_hand(&name, pick::For::Answer) {
                Ok(handed) => grants.push(handed.grant),
                Err(why) => refused.push((name, why)),
            }
        }
        (grants, refused)
    })
    .await
    .unwrap_or_default()
}

/// Gives Kith itself the file at `path` (K4b): opened now, as you pick it, by `pick`'s rules, and handed to the Gate
/// for Kith, which can take it once within ten minutes, as a sealed copy, on `kith-gate.sock` or over MCP. What the
/// Gate keeps, or why not.
pub async fn give_kith(path: String) -> Result<pick::Handed, String> {
    gio::spawn_blocking(move || pick_and_hand(&path, pick::For::Kith))
        .await
        .map_err(|_| "giving Kith the file stopped".to_owned())?
}

/// Takes back from Kith the file given under `grant`, if Kith hasn't taken it yet (#55): the file's name, or why not
/// (the Gate's refusal, final, or why it couldn't be asked).
pub async fn take_back(grant: String) -> Result<String, pick::NotDone> {
    gio::spawn_blocking(move || {
        let socket = pick::approve_socket().map_err(pick::NotDone::Unreached)?;
        pick::revoke(&socket, &grant)
    })
    .await
    .map_err(|_| pick::NotDone::Unreached("taking the file back stopped".to_owned()))?
}

/// Opens `name` by `pick`'s rules and hands it to the Gate for `audience`.
fn pick_and_hand(name: &str, audience: pick::For) -> Result<pick::Handed, String> {
    let picked = pick::open(name)?;
    pick::hand(&pick::approve_socket()?, &picked, audience)
}

/// One request on `$XDG_RUNTIME_DIR/autark-approve/approve.sock` and its reply, or why it was refused.
fn at_the_gate(request: &Value) -> Result<Value, String> {
    let path = pick::approve_socket()?;
    let mut stream = UnixStream::connect(&path).map_err(|err| match err.kind() {
        std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused => {
            "Kith isn’t running: start autark-ai.".to_owned()
        }
        _ => format!("Kith's Gate: {err}"),
    })?;
    // Running the actions can take a moment; nothing should take a minute.
    let asked = stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .and_then(|()| stream.set_read_timeout(Some(Duration::from_secs(60))))
        .and_then(|()| stream.write_all(format!("{request}\n").as_bytes()));
    asked.map_err(|err| format!("Kith's Gate: {err}"))?;
    let mut line = String::new();
    BufReader::new(&stream)
        .read_line(&mut line)
        .map_err(|err| format!("Kith's Gate: {err}"))?;
    let reply: Value =
        serde_json::from_str(&line).map_err(|_| "Kith's Gate gave no answer".to_owned())?;
    match reply["refused"].as_str() {
        Some(why) => Err(why.to_owned()),
        None => Ok(reply),
    }
}

/// How long a card ignores clicks (and Enter) once it shows, so a click aimed at what was there before, or a
/// reflex, doesn't approve it.
pub const CLICK_GUARD: Duration = Duration::from_millis(300);

/// What action `at` of a card will do, as the Gate drew it from the typed action (`card` in the entry or in
/// `Chat`'s answer), never from the action's own strings; from the action itself only for a card kept from before
/// the Gate drew them.
pub fn card_line(card: &Value, at: usize, action: &Value) -> String {
    if let Some(line) = card.get(at).and_then(Value::as_str) {
        return line.to_owned();
    }
    let (_, title, value, _) = describe(action);
    if value.is_empty() {
        title
    } else {
        format!("{title} → {value}")
    }
}

/// An action's icon, title, new value and what runs it, from `Act`'s catalog. The title and the call never hold
/// the action's own strings (an app's name, an address): those show only in the Gate's card line.
pub fn describe(action: &Value) -> (&'static str, String, String, String) {
    let on = action["on"].as_bool().unwrap_or(false);
    let percent = action["percent"].as_u64().unwrap_or(0);
    let state = if on { "on" } else { "off" }.to_owned();
    let (icon, title, value, call) = match action["action"].as_str().unwrap_or_default() {
        "set_volume" => (
            "audio-volume-high-symbolic",
            "Volume",
            format!("{percent}%"),
            format!("wpctl set-volume @DEFAULT_AUDIO_SINK@ {percent}%"),
        ),
        "mute" => (
            if on {
                "audio-volume-muted-symbolic"
            } else {
                "audio-volume-high-symbolic"
            },
            "Volume",
            if on { "muted" } else { "unmuted" }.to_owned(),
            format!("wpctl set-mute @DEFAULT_AUDIO_SINK@ {}", u8::from(on)),
        ),
        "set_brightness" => (
            "display-brightness-symbolic",
            "Display brightness",
            format!("{percent}%"),
            format!("login1.Session.SetBrightness(backlight, {percent}%)"),
        ),
        "wifi" => (
            "network-wireless-symbolic",
            "Wi-Fi",
            state,
            format!("iwd Device.Powered = {on}"),
        ),
        "focus" => (
            "notifications-disabled-symbolic",
            "Focus",
            state,
            format!("Notifications1.SetFocus({on})"),
        ),
        "night_light" => (
            "night-light-symbolic",
            "Night light",
            state,
            format!("NightLight1.SetActive({on})"),
        ),
        "lock" => (
            "system-lock-screen-symbolic",
            "Lock screen",
            String::new(),
            "login1.Session.Lock()".to_owned(),
        ),
        "sleep" => (
            "weather-clear-night-symbolic",
            "Sleep",
            String::new(),
            "login1.Manager.Suspend(true)".to_owned(),
        ),
        "open_app" => {
            let name = action["name"].as_str().unwrap_or_default().to_owned();
            (
                "application-x-executable-symbolic",
                "Open",
                name.clone(),
                "the app's desktop entry".to_owned(),
            )
        }
        "open_url" => {
            let url = action["url"].as_str().unwrap_or_default().to_owned();
            (
                "web-browser-symbolic",
                "Open website",
                url.clone(),
                "gio open, in the default browser".to_owned(),
            )
        }
        other => (
            "dialog-question-symbolic",
            other,
            String::new(),
            String::new(),
        ),
    };
    (icon, title.to_owned(), value, call)
}

/// A D-Bus error in words: autark-ai's own errors as it wrote them.
pub fn said(error: zbus::Error) -> String {
    match &error {
        zbus::Error::MethodError(name, ..)
            if name.as_str() == "org.freedesktop.DBus.Error.ServiceUnknown"
                || name
                    .as_str()
                    .starts_with("org.freedesktop.DBus.Error.Spawn.") =>
        {
            "Kith isn’t running: start autark-ai.".to_owned()
        }
        zbus::Error::FDO(inner) if matches!(**inner, zbus::fdo::Error::ServiceUnknown(_)) => {
            "Kith isn’t running: start autark-ai.".to_owned()
        }
        zbus::Error::MethodError(_, Some(message), _) => message.clone(),
        _ => error.to_string(),
    }
}

/// Adds a piece of an answer that starts at byte `offset` of it, to `text` holding what's come so far: a piece
/// already in it is skipped, so text read from `History` and the pieces arriving meanwhile join up.
pub fn merge(text: &mut String, offset: u32, piece: &str) {
    let offset = offset as usize;
    let have = text.len();
    if offset >= have {
        text.push_str(piece);
    } else if offset + piece.len() > have
        && let Some(rest) = piece.get(have - offset..)
    {
        text.push_str(rest);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces_join_what_was_read() {
        let mut text = "Your last".to_owned();
        merge(&mut text, 0, "Your");
        merge(&mut text, 4, " last");
        merge(&mut text, 9, " build");
        assert_eq!(text, "Your last build");
        let mut text = "Your la".to_owned();
        merge(&mut text, 4, " last");
        assert_eq!(text, "Your last");
    }
}

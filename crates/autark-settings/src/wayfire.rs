//! Wayfire's own options (keyboard, shortcuts): set live over its IPC socket and written to `wayfire.ini`, so
//! they hold after a restart. The file is edited line by line; comments and order stay as they were.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

use serde_json::Value;

/// `$WAYFIRE_CONFIG_FILE`, or `~/.config/wayfire.ini`.
pub fn ini_path() -> PathBuf {
    if let Some(path) = std::env::var_os("WAYFIRE_CONFIG_FILE") {
        return PathBuf::from(path);
    }
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config")
        });
    config.join("wayfire.ini")
}

/// One call on `$WAYFIRE_SOCKET` (the `ipc` plugin): a little-endian length, then JSON, each way.
pub fn call(method: &str, data: Value) -> Result<Value, String> {
    let socket = std::env::var_os("WAYFIRE_SOCKET")
        .ok_or("Wayfire's IPC isn't on (add ipc to its plugins)")?;
    let mut stream =
        UnixStream::connect(&socket).map_err(|error| format!("Wayfire IPC: {error}"))?;
    let message = serde_json::to_vec(&serde_json::json!({ "method": method, "data": data }))
        .map_err(|error| error.to_string())?;
    stream
        .write_all(&(message.len() as u32).to_le_bytes())
        .and_then(|_| stream.write_all(&message))
        .map_err(|error| format!("Wayfire IPC: {error}"))?;
    let mut length = [0; 4];
    stream
        .read_exact(&mut length)
        .map_err(|error| format!("Wayfire IPC: {error}"))?;
    let mut reply = vec![0; u32::from_le_bytes(length) as usize];
    stream
        .read_exact(&mut reply)
        .map_err(|error| format!("Wayfire IPC: {error}"))?;
    let reply: Value =
        serde_json::from_slice(&reply).map_err(|error| format!("Wayfire IPC: {error}"))?;
    match reply.get("error").and_then(Value::as_str) {
        Some(error) => Err(format!("Wayfire: {error}")),
        None => Ok(reply),
    }
}

/// An option's current value as Wayfire has it, `section/name`.
pub fn get(option: &str) -> Option<String> {
    let reply = call(
        "wayfire/get-config-option",
        serde_json::json!({ "option": option }),
    )
    .ok()?;
    match reply.get("value")? {
        Value::String(text) => Some(text.clone()),
        other => Some(other.to_string()),
    }
}

/// Whether `plugins` (Wayfire's `core/plugins` list, space separated) names `plugin`.
pub fn lists_plugin(plugins: &str, plugin: &str) -> bool {
    plugins.split_whitespace().any(|name| name == plugin)
}

/// Whether Wayfire reports `plugin` loaded. Without its IPC there is no report, so the answer is no.
pub fn has_plugin(plugin: &str) -> bool {
    get("core/plugins").is_some_and(|plugins| lists_plugin(&plugins, plugin))
}

/// Sets options in `wayfire.ini` and live. Wayfire rereads the file when it changes, so the live call is only
/// for speed and its failure isn't one.
pub fn set(options: &[(&str, String)]) -> Result<(), String> {
    write(options)?;
    let live: serde_json::Map<String, Value> = options
        .iter()
        .map(|(option, value)| (option.to_string(), Value::String(value.clone())))
        .collect();
    let _ = call("wayfire/set-config-options", Value::Object(live));
    Ok(())
}

/// Writes options, `section/name`, to `wayfire.ini`.
pub fn write(options: &[(&str, String)]) -> Result<(), String> {
    write_in(&ini_path(), options)
}

/// `write` on any file.
fn write_in(path: &std::path::Path, options: &[(&str, String)]) -> Result<(), String> {
    change(path, |ini| {
        for (option, value) in options {
            let (section, key) = option
                .split_once('/')
                .ok_or_else(|| format!("{option} isn't section/name"))?;
            ini.set(section, key, value);
        }
        Ok(())
    })
    .map(drop)
}

/// Reads `path`, changes it and writes it back, keeping the old one as `wayfire.ini.bak`. Only a missing file starts
/// empty: one that can't be read (no permission, a byte that isn't text) is left alone and the error comes back, so
/// a change can never replace every shortcut and autostart with one line.
fn change(
    path: &std::path::Path,
    edit: impl FnOnce(&mut Ini) -> Result<(), String>,
) -> Result<Ini, String> {
    let old = match std::fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(format!(
                "{} can't be read ({error}), so it was left as it is. Fix it, then try again.",
                path.display()
            ));
        }
    };
    let mut ini = Ini::parse(old.as_deref().unwrap_or_default());
    edit(&mut ini)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    if let Some(old) = &old {
        let mut backup = path.as_os_str().to_owned();
        backup.push(".bak");
        autark_common::files::write_atomically(std::path::Path::new(&backup), old.as_bytes())
            .map_err(|error| format!("{}: {error}", std::path::Path::new(&backup).display()))?;
    }
    autark_common::files::write_atomically(path, ini.text().as_bytes())
        .map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(ini)
}

/// Whether `plugin` is in `core/plugins` as `wayfire.ini` has it. `None` when the file doesn't say (Wayfire then runs
/// its own default list), so the caller can ask Wayfire instead.
pub fn plugin_in_ini(plugin: &str) -> Option<bool> {
    let text = std::fs::read_to_string(ini_path()).ok()?;
    Ini::parse(&text)
        .list("core", "plugins")
        .map(|plugins| plugins.iter().any(|name| name == plugin))
}

/// Turns a plugin on or off: edits `core/plugins` in `wayfire.ini` (a list that may run over several lines) and tells
/// Wayfire, which loads or unloads it. Nothing else in the file changes.
pub fn set_plugin(plugin: &str, on: bool) -> Result<(), String> {
    let plugins = set_plugin_in(&ini_path(), plugin, on)?;
    let _ = call(
        "wayfire/set-config-options",
        serde_json::json!({ "core/plugins": plugins }),
    );
    Ok(())
}

/// `set_plugin`'s file half, on any file; gives the new list, space separated.
fn set_plugin_in(path: &std::path::Path, plugin: &str, on: bool) -> Result<String, String> {
    let ini = change(path, |ini| {
        ini.set_listed("core", "plugins", plugin, on);
        Ok(())
    })?;
    Ok(ini.list("core", "plugins").unwrap_or_default().join(" "))
}

/// A binding as people say it: `<super> KEY_LEFT | <super> KEY_KP4` is "Super + ←, Super + Keypad 4".
pub fn describe_binding(binding: &str) -> String {
    let binding = binding.trim();
    if binding.is_empty() || binding == "none" {
        return "Not set".to_owned();
    }
    binding
        .split('|')
        .map(|alternative| {
            alternative
                .split_whitespace()
                .map(describe_key)
                .collect::<Vec<_>>()
                .join(" + ")
        })
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

/// A binding's keys in one canonical form, so two spellings of the same keys compare equal: modifiers under one name
/// each (`<win>` and `<logo>` are `<super>`, `<control>` is `<ctrl>`), keys in capitals, and the order ignored
/// (`<shift> <super> KEY_3` is `<super> <shift> KEY_3`).
pub fn canonical_binding(binding: &str) -> String {
    let mut parts: Vec<String> = binding
        .split_whitespace()
        .map(
            |part| match part.strip_prefix('<').and_then(|p| p.strip_suffix('>')) {
                Some(modifier) => match modifier.to_lowercase().as_str() {
                    "win" | "logo" | "super" => "<super>".to_owned(),
                    "control" | "ctrl" => "<ctrl>".to_owned(),
                    other => format!("<{other}>"),
                },
                None => part.to_uppercase(),
            },
        )
        .collect();
    parts.sort();
    parts.join(" ")
}

/// The binding options a `[command]` section's key can be: `binding_x`, `repeatable_binding_x`, `always_binding_x`.
fn command_binding_name(key: &str) -> Option<&str> {
    ["binding_", "repeatable_binding_", "always_binding_"]
        .iter()
        .find_map(|prefix| key.strip_prefix(prefix))
}

/// Something that already uses a set of keys.
#[derive(Debug, PartialEq, Eq)]
pub struct Clash {
    /// `section/key` of the option that holds the keys.
    pub option: String,
    /// What the option is set to now, every alternative.
    pub keys: String,
    /// What has the keys, as a name: "Files".
    pub owner: String,
    /// What the keys do, as a phrase after "already": "opens Files".
    pub does: String,
    /// For a `[command]` binding, the command it runs. `None` is one of Wayfire's own.
    pub command: Option<String>,
}

impl Clash {
    /// What the option is set to once these keys are taken out of it: the other alternatives, or `none`.
    pub fn without(&self, binding: &str) -> String {
        let taken = canonical_binding(binding);
        let rest: Vec<&str> = self
            .keys
            .split('|')
            .map(str::trim)
            .filter(|alternative| {
                !alternative.is_empty() && canonical_binding(alternative) != taken
            })
            .collect();
        if rest.is_empty() {
            "none".to_owned()
        } else {
            rest.join(" | ")
        }
    }
}

/// The first binding in `ini` that has `binding`'s keys, whatever order their modifiers are written in. `own` is the
/// `[command]` name being set (`autark_files` for `binding_autark_files`), which is not a clash with itself.
pub fn find_clash(ini: &Ini, binding: &str, own: Option<&str>) -> Option<Clash> {
    let wanted = canonical_binding(binding);
    let entries = ini.entries();
    for (section, key, value) in &entries {
        let command_name = if section == "command" {
            command_binding_name(key)
        } else {
            None
        };
        let is_binding = value != "none"
            && (value.contains("KEY_") || value.contains("BTN_") || value.starts_with('<'));
        if !is_binding || (section == "command" && command_name.is_none()) {
            continue;
        }
        if command_name.is_some() && command_name == own {
            continue;
        }
        if !value.split('|').any(|alt| canonical_binding(alt) == wanted) {
            continue;
        }
        let (owner, does, command) = match command_name {
            Some(name) => {
                let command = entries
                    .iter()
                    .find(|(s, k, _)| s == "command" && k.strip_prefix("command_") == Some(name))
                    .map(|(.., command)| command.clone());
                match command {
                    Some(command) => {
                        let (owner, does) = describe_use(&command);
                        (owner, does, Some(command))
                    }
                    None => (
                        name.to_owned(),
                        format!("is set in wayfire.ini as {name}"),
                        None,
                    ),
                }
            }
            None => {
                let what = key.replace('_', " ");
                (
                    format!("Wayfire's “{what}”"),
                    format!("belongs to Wayfire's “{what}” ({section})"),
                    None,
                )
            }
        };
        return Some(Clash {
            option: format!("{section}/{key}"),
            keys: value.clone(),
            owner,
            does,
            command,
        });
    }
    None
}

/// What a `[command]` command is, as a name ("Files"), and what it does, as a phrase ("opens Files").
pub fn describe_use(command: &str) -> (String, String) {
    let mut words: Vec<&str> = command.split_whitespace().collect();
    let base = |word: &str| word.rsplit('/').next().unwrap_or(word).to_owned();
    // `autark-launch --app <id> -- <program> ...` is the program. Without the `--` there is no program to name.
    if words.first().is_some_and(|w| base(w) == "autark-launch") {
        match words.iter().position(|w| *w == "--") {
            Some(dashes) => {
                words.drain(..=dashes);
            }
            None => return ("A command".to_owned(), "runs a command".to_owned()),
        }
    }
    let Some(program) = words.first() else {
        return ("A command".to_owned(), "runs a command".to_owned());
    };
    let program = base(program);
    let args = &words[1..];
    let opens = |name: &str, what: &str| (name.to_owned(), format!("opens {what}"));
    let does = |name: &str, what: &str| (name.to_owned(), what.to_owned());
    match (program.as_str(), args) {
        ("autark-launcher", []) | ("autark-launcher", ["--daemon"]) => {
            opens("The launcher", "the launcher")
        }
        ("autark-launcher", ["--apps"]) => opens("All apps", "all apps"),
        ("autark-launcher", ["--clipboard"]) => opens("Clipboard history", "clipboard history"),
        ("autark-shot", ["screen"]) => does("Screenshot", "takes a screenshot of the screen"),
        ("autark-shot", ["area"]) => does(
            "Screenshot of an area",
            "takes a screenshot of an area or window",
        ),
        ("autark-shot", ["options"]) => opens("Screenshot options", "screenshot options"),
        ("autark-shot", ["record", "area", ..]) => does("Area recording", "records an area"),
        ("autark-shot", ["record", ..]) => does("Screen recording", "records the screen"),
        ("autark-lock", _) => does("Lock screen", "locks the screen"),
        ("wlogout", _) => does("Log out", "logs out"),
        ("autark-monitor", ["--force-quit"]) => does("Force quit", "force quits"),
        ("autark-monitor", _) => opens("Activity", "Activity"),
        ("autark-showdesktop", _) => does("Show desktop", "shows the desktop"),
        ("autark-switcher", _) => does("The window switcher", "switches windows"),
        ("autark-osd", rest) if !rest.is_empty() => {
            let phrase = match rest {
                ["volume", "up"] => "raises the volume".to_owned(),
                ["volume", "down"] => "lowers the volume".to_owned(),
                ["volume", "mute"] => "mutes the sound".to_owned(),
                ["brightness", "up"] => "raises the screen brightness".to_owned(),
                ["brightness", "down"] => "lowers the screen brightness".to_owned(),
                ["mic", "mute"] => "mutes the microphone".to_owned(),
                ["screens"] => "switches between screens".to_owned(),
                ["touchpad"] => "turns the touchpad on or off".to_owned(),
                ["bluetooth"] => "turns Bluetooth on or off".to_owned(),
                other => format!("shows {} on screen", other.join(" ")),
            };
            (capitalised_first(&phrase), phrase)
        }
        ("gdbus", rest) if rest.iter().any(|w| w.ends_with("Island1.Open")) => match rest.last() {
            Some(page) => {
                let page = page.trim_matches('\'');
                opens(
                    &format!("The Island's {page} page"),
                    &format!("the Island's {page} page"),
                )
            }
            None => opens("The Island", "the Island"),
        },
        ("gdbus", rest) if rest.iter().any(|w| w.ends_with("Notifications1.Toggle")) => {
            opens("The notification centre", "the notification centre")
        }
        ("autark-calc", _) => opens("Calculator", "Calculator"),
        ("autark-keys", _) => opens("Shortcuts", "Shortcuts"),
        ("autark-hw", _) => opens("Hardware", "Hardware"),
        (other, _) => match other.strip_prefix("autark-") {
            Some(app) if !app.is_empty() => {
                let app = capitalised(app);
                opens(&app, &app)
            }
            _ => (other.to_owned(), format!("runs {other}")),
        },
    }
}

fn capitalised_first(text: &str) -> String {
    let mut letters = text.chars();
    letters
        .next()
        .map(|first| first.to_uppercase().chain(letters).collect())
        .unwrap_or_default()
}

fn describe_key(token: &str) -> String {
    if let Some(modifier) = token.strip_prefix('<').and_then(|t| t.strip_suffix('>')) {
        return match modifier {
            "super" | "win" => "Super".to_owned(),
            "ctrl" | "control" => "Ctrl".to_owned(),
            other => capitalised(other),
        };
    }
    match token {
        "KEY_LEFT" => return "←".to_owned(),
        "KEY_RIGHT" => return "→".to_owned(),
        "KEY_UP" => return "↑".to_owned(),
        "KEY_DOWN" => return "↓".to_owned(),
        "BTN_LEFT" => return "left button".to_owned(),
        "BTN_RIGHT" => return "right button".to_owned(),
        "BTN_MIDDLE" => return "middle button".to_owned(),
        _ => {}
    }
    if let Some(number) = token.strip_prefix("KEY_KP") {
        return format!("Keypad {}", number.to_lowercase());
    }
    capitalised(
        &token
            .trim_start_matches("KEY_")
            .trim_start_matches("BTN_")
            .replace('_', " "),
    )
}

fn capitalised(text: &str) -> String {
    let mut letters = text.chars();
    match letters.next() {
        Some(first) if text.chars().count() == 1 => first.to_uppercase().collect(),
        Some(first) => first
            .to_uppercase()
            .chain(letters.flat_map(char::to_lowercase))
            .collect(),
        None => String::new(),
    }
}

/// `wayfire.ini` as lines, kept as written.
pub struct Ini {
    lines: Vec<String>,
}

impl Ini {
    pub fn parse(text: &str) -> Self {
        Self {
            lines: text.lines().map(str::to_owned).collect(),
        }
    }

    pub fn text(&self) -> String {
        let mut text = self.lines.join("\n");
        text.push('\n');
        text
    }

    fn section_of(line: &str) -> Option<&str> {
        let line = line.trim();
        line.strip_prefix('[')?.strip_suffix(']').map(str::trim)
    }

    fn key_of(line: &str) -> Option<&str> {
        let line = line.trim_start();
        if line.starts_with('#') || line.starts_with(';') {
            return None;
        }
        line.split_once('=').map(|(key, _)| key.trim())
    }

    /// The keys set in a section, in order.
    pub fn keys(&self, section: &str) -> Vec<String> {
        let mut inside = false;
        let mut keys = Vec::new();
        for line in &self.lines {
            if let Some(name) = Self::section_of(line) {
                inside = name == section;
            } else if inside && let Some(key) = Self::key_of(line) {
                keys.push(key.to_owned());
            }
        }
        keys
    }

    /// Every option as (section, key, value), in file order. A value that runs over several lines (a trailing `\`) is
    /// joined into one, and comments are cut off, as `list` reads them.
    pub fn entries(&self) -> Vec<(String, String, String)> {
        let mut section = "";
        let mut entries = Vec::new();
        let mut index = 0;
        while index < self.lines.len() {
            let line = &self.lines[index];
            index += 1;
            if let Some(name) = Self::section_of(line) {
                section = name;
                continue;
            }
            let Some(key) = Self::key_of(line) else {
                continue;
            };
            let mut value = Self::code(line)
                .split_once('=')
                .map_or("", |(_, v)| v)
                .to_owned();
            let mut last = Self::code(line);
            while last.trim_end().ends_with('\\') && index < self.lines.len() {
                last = Self::code(&self.lines[index]);
                value.push(' ');
                value.push_str(last);
                index += 1;
            }
            let words: Vec<&str> = value
                .split_whitespace()
                .filter(|word| *word != "\\")
                .map(|word| word.trim_end_matches('\\'))
                .filter(|word| !word.is_empty())
                .collect();
            entries.push((section.to_owned(), key.to_owned(), words.join(" ")));
        }
        entries
    }

    pub fn get(&self, section: &str, key: &str) -> Option<String> {
        let mut inside = false;
        for line in &self.lines {
            if let Some(name) = Self::section_of(line) {
                inside = name == section;
            } else if inside && Self::key_of(line) == Some(key) {
                return line
                    .split_once('=')
                    .map(|(_, value)| value.trim().to_owned());
            }
        }
        None
    }

    /// The part of a line before its first unescaped `#`, which starts a comment (as wf-config reads it).
    fn code(line: &str) -> &str {
        let mut escaped = false;
        for (index, c) in line.char_indices() {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '#' => return &line[..index],
                _ => {}
            }
        }
        line
    }

    /// The lines a key's value takes: from its own line through the lines a trailing `\` continues it on. A comment is
    /// cut off first, so a `\` inside one continues nothing, and a comment-only or blank line ends the value.
    fn span(&self, section: &str, key: &str) -> Option<std::ops::Range<usize>> {
        let mut inside = false;
        for (index, line) in self.lines.iter().enumerate() {
            if let Some(name) = Self::section_of(line) {
                inside = name == section;
            } else if inside && Self::key_of(line) == Some(key) {
                let mut end = index + 1;
                while Self::code(&self.lines[end - 1]).trim_end().ends_with('\\')
                    && end < self.lines.len()
                {
                    end += 1;
                }
                return Some(index..end);
            }
        }
        None
    }

    /// A list value's words (space separated, over as many lines as it runs), or `None` if the key isn't set.
    pub fn list(&self, section: &str, key: &str) -> Option<Vec<String>> {
        let span = self.span(section, key)?;
        let mut words = Vec::new();
        for (n, line) in self.lines[span].iter().enumerate() {
            let code = Self::code(line);
            let code = if n == 0 {
                code.split_once('=').map_or("", |(_, value)| value)
            } else {
                code
            };
            words.extend(
                code.split_whitespace()
                    .filter(|word| *word != "\\")
                    .map(|word| word.trim_end_matches('\\').to_owned())
                    .filter(|word| !word.is_empty()),
            );
        }
        Some(words)
    }

    /// Adds `name` to the list value, or takes it out, keeping the way the list is laid out (one line, or one name to
    /// a line). A key that isn't there is made when `on`. The last name is never taken out: an empty list is not a
    /// choice (Wayfire would run nothing, or its defaults).
    pub fn set_listed(&mut self, section: &str, key: &str, name: &str, on: bool) {
        let Some(mut span) = self.span(section, key) else {
            if on {
                self.set(section, key, name);
            }
            return;
        };
        let before = self.list(section, key).unwrap_or_default();
        if before.iter().any(|word| word == name) == on {
            return;
        }
        let mut words = before.clone();
        if on {
            words.push(name.to_owned());
        } else {
            words.retain(|word| word != name);
            if words.is_empty() {
                return;
            }
        }
        // Comment-only and blank lines after the last name end the value; they stay as they are.
        while span.len() > 1 && Self::code(&self.lines[span.end - 1]).trim().is_empty() {
            span.end -= 1;
        }
        // A comment after the last name stays with that name, wherever it ends up.
        let old_last = &self.lines[span.end - 1];
        let comment = old_last[Self::code(old_last).len()..].trim().to_owned();
        let with_comment = |word: &String| {
            if !comment.is_empty() && before.last() == Some(word) {
                format!(" {comment}")
            } else {
                String::new()
            }
        };
        let lines: Vec<String> = if span.len() > 1 {
            // One name to a line, indented as the second line was.
            let indent: String = self.lines[span.start + 1]
                .chars()
                .take_while(|c| c.is_whitespace())
                .collect();
            let last = words.len() - 1;
            let mut lines = vec![format!("{key} = \\")];
            for (n, word) in words.iter().enumerate() {
                let note = with_comment(word);
                lines.push(if n == last {
                    format!("{indent}{word}{note}")
                } else if note.is_empty() {
                    format!("{indent}{word} \\")
                } else {
                    format!("{indent}{word} \\{note}")
                });
            }
            lines
        } else {
            // The comment is the line's own.
            let note = if comment.is_empty() {
                String::new()
            } else {
                format!(" {comment}")
            };
            vec![format!("{key} = {}{note}", words.join(" "))]
        };
        self.lines.splice(span, lines);
    }

    /// Replaces the key's value (every line of it, when it runs over several), keeping a comment after it, or adds
    /// it at the end of its section, or adds the section.
    pub fn set(&mut self, section: &str, key: &str, value: &str) {
        let entry = format!("{key} = {value}");
        if let Some(mut span) = self.span(section, key) {
            // Comment-only and blank lines after the value end it; they stay as they are.
            while span.len() > 1 && Self::code(&self.lines[span.end - 1]).trim().is_empty() {
                span.end -= 1;
            }
            let comment = [span.end - 1, span.start]
                .iter()
                .map(|index| {
                    let line = &self.lines[*index];
                    line[Self::code(line).len()..].trim().to_owned()
                })
                .find(|comment| !comment.is_empty());
            let line = match comment {
                Some(comment) => format!("{entry} {comment}"),
                None => entry,
            };
            self.lines.splice(span, [line]);
            return;
        }
        let mut inside = false;
        let mut last_in_section = None;
        for index in 0..self.lines.len() {
            if let Some(name) = Self::section_of(&self.lines[index]) {
                inside = name == section;
                if inside {
                    last_in_section = Some(index);
                }
                continue;
            }
            if inside {
                if Self::key_of(&self.lines[index]) == Some(key) {
                    self.lines[index] = entry;
                    return;
                }
                if !self.lines[index].trim().is_empty() {
                    last_in_section = Some(index);
                }
            }
        }
        match last_in_section {
            Some(index) => self.lines.insert(index + 1, entry),
            None => {
                if self
                    .lines
                    .last()
                    .is_some_and(|line| !line.trim().is_empty())
                {
                    self.lines.push(String::new());
                }
                self.lines.push(format!("[{section}]"));
                self.lines.push(entry);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plugin_is_listed_by_whole_name() {
        let plugins = "ipc blur command grid";
        assert!(lists_plugin(plugins, "blur"));
        assert!(!lists_plugin("ipc blurry", "blur"));
        assert!(!lists_plugin("", "blur"));
    }

    const LISTED: &str = "[core]\nplugins = \\\n  alpha \\\n  grid \\\n  zoom\nvwidth = 3\n\n[zoom]\nmodifier = <super>\n";

    #[test]
    fn a_list_over_several_lines_reads_as_its_words() {
        let ini = Ini::parse(LISTED);
        assert_eq!(
            ini.list("core", "plugins").unwrap(),
            ["alpha", "grid", "zoom"]
        );
        assert_eq!(ini.list("core", "vwidth").unwrap(), ["3"]);
        assert_eq!(ini.list("core", "missing"), None);
        assert_eq!(ini.list("zoom", "plugins"), None);
    }

    #[test]
    fn a_plugin_is_taken_out_of_and_put_back_in_a_list_over_several_lines() {
        let mut ini = Ini::parse(LISTED);
        // The last one goes: the one before it loses its continuation.
        ini.set_listed("core", "plugins", "zoom", false);
        assert_eq!(
            ini.text(),
            "[core]\nplugins = \\\n  alpha \\\n  grid\nvwidth = 3\n\n[zoom]\nmodifier = <super>\n"
        );
        ini.set_listed("core", "plugins", "grid", false);
        assert_eq!(ini.list("core", "plugins").unwrap(), ["alpha"]);
        // Putting it back adds a line and keeps the file's other keys where they were.
        ini.set_listed("core", "plugins", "zoom", true);
        assert_eq!(
            ini.text(),
            "[core]\nplugins = \\\n  alpha \\\n  zoom\nvwidth = 3\n\n[zoom]\nmodifier = <super>\n"
        );
        // Already there, or already gone: nothing changes.
        let before = ini.text();
        ini.set_listed("core", "plugins", "zoom", true);
        ini.set_listed("core", "plugins", "nothing", false);
        assert_eq!(ini.text(), before);
    }

    #[test]
    fn a_plugin_list_on_one_line_and_a_missing_list() {
        let mut ini = Ini::parse("[core]\nplugins = ipc blur\n");
        ini.set_listed("core", "plugins", "zoom", true);
        ini.set_listed("core", "plugins", "ipc", false);
        assert_eq!(ini.text(), "[core]\nplugins = blur zoom\n");
        let mut none = Ini::parse("[input]\nkb_repeat_rate = 40\n");
        none.set_listed("core", "plugins", "zoom", false);
        assert_eq!(none.text(), "[input]\nkb_repeat_rate = 40\n");
        none.set_listed("core", "plugins", "zoom", true);
        assert_eq!(none.list("core", "plugins").unwrap(), ["zoom"]);
    }

    #[test]
    fn comments_and_blank_lines_in_a_list_read_as_wf_config_reads_them() {
        let list = |text: &str| Ini::parse(text).list("core", "plugins").unwrap();
        // A comment line mid-list: a continued line that is only a comment has no `\`, so the value ends there.
        assert_eq!(
            list("[core]\nplugins = \\\n  alpha \\\n  # grid\n  zoom\n"),
            ["alpha"]
        );
        // A commented line with a backslash in its comment continues nothing.
        assert_eq!(
            list("[core]\nplugins = \\\n  alpha \\\n  # wobbly \\\n  zoom \\\n  blur\n"),
            ["alpha"]
        );
        // An inline comment is no plugin names, and a backslash inside it continues nothing...
        assert_eq!(
            list("[core]\nplugins = alpha grid # x \\\n  zoom\n"),
            ["alpha", "grid"]
        );
        // ...but one after the continuing backslash does not stop it.
        assert_eq!(
            list("[core]\nplugins = alpha \\ # x\n  zoom\n"),
            ["alpha", "zoom"]
        );
        // A blank line mid-list ends it.
        assert_eq!(
            list("[core]\nplugins = \\\n  alpha \\\n\n  zoom\n"),
            ["alpha"]
        );
    }

    #[test]
    fn editing_a_list_leaves_comments_and_what_follows_the_end_of_it() {
        // The comment line ends the list; it and the stray line after it are kept, not swallowed.
        let mut ini = Ini::parse("[core]\nplugins = \\\n  alpha \\\n  grid \\\n# note\n  zoom\n");
        ini.set_listed("core", "plugins", "grid", false);
        assert_eq!(
            ini.text(),
            "[core]\nplugins = \\\n  alpha\n# note\n  zoom\n"
        );
        // A blank line likewise.
        let mut ini = Ini::parse("[core]\nplugins = \\\n  alpha \\\n\n  zoom\n");
        ini.set_listed("core", "plugins", "blur", true);
        assert_eq!(
            ini.text(),
            "[core]\nplugins = \\\n  alpha \\\n  blur\n\n  zoom\n"
        );
        // The comment after the last name stays with it; on one line too.
        let mut ini = Ini::parse("[core]\nplugins = alpha zoom # magnifier\n");
        ini.set_listed("core", "plugins", "grid", true);
        assert_eq!(
            ini.text(),
            "[core]\nplugins = alpha zoom grid # magnifier\n"
        );
        let mut ini = Ini::parse("[core]\nplugins = alpha zoom # magnifier\n");
        ini.set_listed("core", "plugins", "alpha", false);
        assert_eq!(ini.text(), "[core]\nplugins = zoom # magnifier\n");
        let mut ini = Ini::parse("[core]\nplugins = \\\n  alpha \\\n  zoom # magnifier\n");
        ini.set_listed("core", "plugins", "grid", true);
        assert_eq!(
            ini.text(),
            "[core]\nplugins = \\\n  alpha \\\n  zoom \\ # magnifier\n  grid\n"
        );
    }

    #[test]
    fn the_last_plugin_is_never_taken_out() {
        let mut ini = Ini::parse("[core]\nplugins = zoom\n");
        ini.set_listed("core", "plugins", "zoom", false);
        assert_eq!(ini.text(), "[core]\nplugins = zoom\n");
        let mut ini = Ini::parse(LISTED);
        ini.set_listed("core", "plugins", "alpha", false);
        ini.set_listed("core", "plugins", "grid", false);
        ini.set_listed("core", "plugins", "zoom", false);
        assert_eq!(ini.list("core", "plugins").unwrap(), ["zoom"]);
    }

    #[test]
    fn set_plugin_changes_a_temp_file_and_gives_the_new_list() {
        let dir = std::env::temp_dir().join(format!("autark-wayfire-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("wayfire.ini");
        std::fs::write(&file, LISTED).unwrap();
        assert_eq!(set_plugin_in(&file, "zoom", false).unwrap(), "alpha grid");
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("  grid\nvwidth = 3\n"), "{text}");
        assert_eq!(
            set_plugin_in(&file, "zoom", true).unwrap(),
            "alpha grid zoom"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bindings_read_as_people_say_them() {
        assert_eq!(describe_binding("<super>"), "Super");
        assert_eq!(
            describe_binding("<super> KEY_LEFT | <super> KEY_KP4"),
            "Super + ←, Super + Keypad 4"
        );
        assert_eq!(describe_binding("<super> BTN_LEFT"), "Super + left button");
        assert_eq!(
            describe_binding("<super> <ctrl> <shift> KEY_X"),
            "Super + Ctrl + Shift + X"
        );
        assert_eq!(describe_binding("<alt> KEY_ESC"), "Alt + Esc");
        assert_eq!(describe_binding("none"), "Not set");
        assert_eq!(describe_binding(""), "Not set");
    }

    fn describe_command(command: &str) -> String {
        describe_use(command).1
    }

    const KEYS: &str = "[command]
binding_autark_files = <super> KEY_E
command_autark_files = autark-launch --app autark-files -- /home/ada/autark-tools/target/release/autark-files
binding_launcher = <super> KEY_SPACE
command_launcher = autark-launcher
binding_autark_shot_screen = <super> <shift> KEY_3 # screenshot
command_autark_shot_screen = autark-shot screen
binding_off = none
command_off = autark-lock
[grid]
slot_l = <super> KEY_LEFT | <super> KEY_KP4
[wm-actions]
toggle_fullscreen = <win> KEY_F
";

    #[test]
    fn a_taken_binding_names_what_it_does() {
        let ini = Ini::parse(KEYS);
        let clash = find_clash(&ini, "<super> KEY_E", Some("launcher")).unwrap();
        assert_eq!(clash.does, "opens Files");
        assert_eq!(clash.option, "command/binding_autark_files");
        assert_eq!(clash.owner, "Files");
        assert!(clash.command.is_some());
        assert_eq!(
            find_clash(&ini, "<super> KEY_F", None).unwrap().does,
            "belongs to Wayfire's “toggle fullscreen” (wm-actions)",
            "<win> is <super>"
        );
        assert_eq!(
            find_clash(&ini, "<super> KEY_F", None).unwrap().command,
            None
        );
        assert_eq!(find_clash(&ini, "<super> KEY_J", None), None);
        assert_eq!(
            find_clash(&ini, "<super> KEY_SPACE", Some("launcher")),
            None,
            "a shortcut doesn't clash with itself"
        );
    }

    #[test]
    fn the_order_of_modifiers_is_ignored() {
        let ini = Ini::parse(KEYS);
        for binding in [
            "<shift> <super> KEY_3",
            "<super> <shift> KEY_3",
            "<SHIFT> <Win> KEY_3",
        ] {
            let clash = find_clash(&ini, binding, None).unwrap();
            assert_eq!(clash.does, "takes a screenshot of the screen", "{binding}");
        }
        assert_eq!(
            canonical_binding("<ctrl> <alt> <super> KEY_T"),
            canonical_binding("<super> <control> <alt> KEY_t")
        );
        assert_ne!(
            canonical_binding("<alt> KEY_T"),
            canonical_binding("<ctrl> KEY_T")
        );
    }

    #[test]
    fn one_alternative_of_a_list_clashes_and_is_the_one_taken_out() {
        let ini = Ini::parse(KEYS);
        let clash = find_clash(&ini, "<super> KEY_KP4", None).unwrap();
        assert_eq!(clash.option, "grid/slot_l");
        assert_eq!(clash.without("<super> KEY_KP4"), "<super> KEY_LEFT");
        let only = find_clash(&ini, "<super> KEY_E", None).unwrap();
        assert_eq!(only.without("<super> KEY_E"), "none");
    }

    const CONTINUED: &str = "[command]
binding_autark_files = <super> KEY_E \\
    | <alt> KEY_F # Files
command_autark_files = autark-launch --app autark-files -- autark-files
[grid]
slot_l = <super> KEY_LEFT | \\
  <super> KEY_KP4 \\
  | <ctrl> KEY_KP4
restore = <super> KEY_DOWN
";

    #[test]
    fn a_binding_over_several_lines_is_one_value() {
        let ini = Ini::parse(CONTINUED);
        let entries = ini.entries();
        assert!(entries.contains(&(
            "command".to_owned(),
            "binding_autark_files".to_owned(),
            "<super> KEY_E | <alt> KEY_F".to_owned()
        )));
        assert!(entries.contains(&(
            "grid".to_owned(),
            "slot_l".to_owned(),
            "<super> KEY_LEFT | <super> KEY_KP4 | <ctrl> KEY_KP4".to_owned()
        )));
        assert!(
            entries
                .iter()
                .any(|(_, key, value)| key == "restore" && value == "<super> KEY_DOWN")
        );
        // An alternative on a continuation line clashes, and is the one taken out.
        let clash = find_clash(&ini, "<alt> KEY_F", None).unwrap();
        assert_eq!(clash.does, "opens Files");
        assert_eq!(clash.without("<alt> KEY_F"), "<super> KEY_E");
        let clash = find_clash(&ini, "<ctrl> KEY_KP4", None).unwrap();
        assert_eq!(
            clash.without("<ctrl> KEY_KP4"),
            "<super> KEY_LEFT | <super> KEY_KP4"
        );
    }

    /// The whole of what Replace writes: the other option without these keys, then the new binding.
    fn replace_in(path: &std::path::Path, own: &str, command: &str, binding: &str) -> Clash {
        let ini = Ini::parse(&std::fs::read_to_string(path).unwrap());
        let clash = find_clash(&ini, binding, Some(own)).unwrap();
        write_in(
            path,
            &[
                (clash.option.as_str(), clash.without(binding)),
                (&format!("command/binding_{own}"), binding.to_owned()),
                (&format!("command/command_{own}"), command.to_owned()),
            ],
        )
        .unwrap();
        clash
    }

    #[test]
    fn replacing_a_continued_binding_leaves_a_whole_file() {
        let dir =
            std::env::temp_dir().join(format!("autark-wayfire-replace-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("wayfire.ini");
        let launcher = "binding_launcher = <super> KEY_SPACE\ncommand_launcher = autark-launcher\n";
        std::fs::write(&file, format!("{CONTINUED}{launcher}")).unwrap();

        // Taking one alternative of a list over three lines leaves the others, on one line, no `\\`.
        replace_in(&file, "launcher", "autark-launcher", "<super> KEY_KP4");
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            text.contains("slot_l = <super> KEY_LEFT | <ctrl> KEY_KP4\nrestore"),
            "{text}"
        );
        assert!(
            text.contains("binding_launcher = <super> KEY_KP4\n"),
            "{text}"
        );
        assert!(!text.contains("KEY_KP4 \\"), "{text}");

        // Taking the first alternative of a command binding that continues leaves the second, and no stray line.
        replace_in(&file, "launcher", "autark-launcher", "<super> KEY_E");
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            text.contains("binding_autark_files = <alt> KEY_F # Files\ncommand_autark_files"),
            "{text}"
        );
        assert!(!text.contains("\\\n    |"), "{text}");

        // Taking the last one turns the option off.
        replace_in(&file, "launcher", "autark-launcher", "<alt> KEY_F");
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            text.contains("binding_autark_files = none # Files\ncommand_autark_files"),
            "{text}"
        );
        assert!(text.contains("binding_launcher = <alt> KEY_F\n"), "{text}");

        // Every line of the file is still a section, a key, a comment or blank.
        for line in text.lines() {
            assert!(
                !line.trim_end().ends_with('\\'),
                "dangling continuation: {line:?} in {text}"
            );
        }
        let ini = Ini::parse(&text);
        assert_eq!(
            ini.get("command", "binding_launcher").as_deref(),
            Some("<alt> KEY_F")
        );
        assert_eq!(
            ini.get("grid", "restore").as_deref(),
            Some("<super> KEY_DOWN")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn commands_read_as_what_they_do() {
        let use_of = |command: &str| describe_use(command);
        assert_eq!(
            use_of("autark-osd volume up"),
            ("Raises the volume".into(), "raises the volume".into())
        );
        assert_eq!(
            describe_command("autark-osd volume down"),
            "lowers the volume"
        );
        assert_eq!(
            describe_command("autark-osd mic mute"),
            "mutes the microphone"
        );
        assert_eq!(
            describe_command("autark-shot record area"),
            "records an area"
        );
        assert_eq!(
            describe_command("/home/ada/autark-tools/target/release/autark-shot record"),
            "records the screen"
        );
        assert_eq!(
            use_of("autark-launch --app autark-files -- autark-files").0,
            "Files"
        );
        // No program after the launch wrapper: nothing to call by name.
        assert_eq!(
            describe_command("autark-launch --app autark-files"),
            "runs a command"
        );
        assert_eq!(describe_command("autark-launch"), "runs a command");
    }

    #[test]
    fn an_unset_binding_takes_nothing() {
        let ini = Ini::parse(KEYS);
        assert_eq!(find_clash(&ini, "none", None), None);
        assert_eq!(describe_command("autark-lock"), "locks the screen");
        assert_eq!(
            describe_command(
                "gdbus call --session --dest org.autark.Island1 --object-path /org/autark/Island --method org.autark.Island1.Open 'music'"
            ),
            "opens the Island's music page"
        );
        assert_eq!(
            describe_command("autark-launch --app autark-notes -- autark-notes"),
            "opens Notes"
        );
    }

    #[test]
    fn a_value_keeps_its_comment_and_loses_all_its_old_lines() {
        let mut ini = Ini::parse(
            "[input]\nkb_repeat_rate = 40 # fast\n\n[command]\nbinding_x = <super> KEY_X \\\n  | <super> KEY_Y\n# next\ncommand_x = foot\n",
        );
        ini.set("input", "kb_repeat_rate", "30");
        ini.set("command", "binding_x", "<super> KEY_Z");
        assert_eq!(
            ini.text(),
            "[input]\nkb_repeat_rate = 30 # fast\n\n[command]\nbinding_x = <super> KEY_Z\n# next\ncommand_x = foot\n"
        );
        // A comment on the last line of a value over several lines stays too.
        let mut ini = Ini::parse("[core]\nvwidth = 3 \\\n  # odd\n[a]\n");
        ini.set("core", "vwidth", "4");
        assert_eq!(ini.text(), "[core]\nvwidth = 4\n  # odd\n[a]\n");
        let mut ini = Ini::parse("[core]\nvwidth = \\\n  3 # three\n");
        ini.set("core", "vwidth", "4");
        assert_eq!(ini.text(), "[core]\nvwidth = 4 # three\n");
    }

    #[test]
    fn a_file_that_cannot_be_read_is_never_replaced_and_a_good_one_is_backed_up() {
        let dir = std::env::temp_dir().join(format!("autark-wayfire-read-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("wayfire.ini");
        // One byte that isn't text, among every shortcut.
        let unreadable = b"[command]\nbinding_x = <super> KEY_X\ncommand_x = caf\xe9\n".to_vec();
        std::fs::write(&file, &unreadable).unwrap();
        let error = write_in(&file, &[("input/kb_repeat_rate", "30".into())]).unwrap_err();
        assert!(error.contains("wayfire.ini"), "{error}");
        assert!(set_plugin_in(&file, "zoom", true).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), unreadable);

        // A good file: the change goes in, and the file as it was is kept beside it.
        std::fs::write(&file, "[input]\nkb_repeat_rate = 40\n").unwrap();
        write_in(&file, &[("input/kb_repeat_rate", "30".into())]).unwrap();
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "[input]\nkb_repeat_rate = 30\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("wayfire.ini.bak")).unwrap(),
            "[input]\nkb_repeat_rate = 40\n"
        );
        // A missing file is made, from nothing.
        std::fs::remove_file(&file).unwrap();
        write_in(&file, &[("input/kb_repeat_rate", "25".into())]).unwrap();
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "[input]\nkb_repeat_rate = 25\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edits_keep_comments_and_order() {
        let mut ini = Ini::parse(
            "# mine\n[core]\nplugins = ipc\n\n[input]\n# fast\nkb_repeat_rate = 40\n\n[command]\nbinding_x = <super> KEY_X\n",
        );
        assert_eq!(ini.get("input", "kb_repeat_rate").as_deref(), Some("40"));
        ini.set("input", "kb_repeat_rate", "30");
        ini.set("input", "xkb_layout", "us,ph");
        ini.set("autostart", "nightlight", "autark-nightlight daemon");
        assert_eq!(
            ini.text(),
            "# mine\n[core]\nplugins = ipc\n\n[input]\n# fast\nkb_repeat_rate = 30\nxkb_layout = us,ph\n\n[command]\nbinding_x = <super> KEY_X\n\n[autostart]\nnightlight = autark-nightlight daemon\n"
        );
        assert_eq!(ini.get("core", "kb_repeat_rate"), None);
    }
}

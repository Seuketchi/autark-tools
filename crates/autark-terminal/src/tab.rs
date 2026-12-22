//! One terminal: a VTE widget in the Linen colours and Geist Mono, running the user's shell.

use std::path::{Path, PathBuf};

use autark_common::theme::{self, Look};
use gtk::prelude::*;
use gtk::{gio, glib, pango};

use crate::config::{self, Config, Cursor};
use crate::integration;
use vte::{Terminal, TerminalExt, TerminalExtManual};

/// A terminal running the user's shell, or `command` when there is one, in `folder` (the shell's own default when there's
/// none). `exited` runs when it ends, so its tab can go.
pub fn new(
    folder: Option<&Path>,
    command: Option<&[String]>,
    exited: impl Fn(&Terminal) + 'static,
) -> Terminal {
    // Before the first terminal is made.
    integration::install();
    let terminal = Terminal::new();
    terminal.set_scroll_on_keystroke(true);
    terminal.set_scroll_on_output(false);
    terminal.set_mouse_autohide(true);
    terminal.set_audible_bell(false);
    terminal.set_allow_hyperlink(true);
    links(&terminal);
    terminal.set_hexpand(true);
    terminal.set_vexpand(true);
    terminal.add_css_class("autark-terminal");

    restyle(&terminal, &theme::look(), &config::current());
    // The desktop's look and terminal.toml each repaint it; a closed tab's listeners let go. The look only changes its
    // colours, on every frame of a flip between light and dark so that they fade with the window.
    theme::on_fade(&terminal, {
        let weak = terminal.downgrade();
        move || {
            if let Some(terminal) = weak.upgrade() {
                crate::colors::apply(&terminal, &theme::look(), &config::current());
            }
        }
    });
    config::on_change({
        let weak = terminal.downgrade();
        move |config| match weak.upgrade() {
            Some(terminal) => {
                restyle(&terminal, &theme::look(), config);
                true
            }
            None => false,
        }
    });

    terminal.connect_child_exited(move |terminal, _status| exited(terminal));
    integration::attach(&terminal);
    spawn_shell(&terminal, folder, command);
    terminal
}

/// What counts as a link in plain text: a web address, without the full stop or bracket that ends the sentence around it.
const LINK: &str = r#"https?://[^\s<>"'`]*[^\s<>"'`.,;:!?)\]}]"#;
/// PCRE2_MULTILINE, which VTE asks of every regex it matches with.
const PCRE2_MULTILINE: u32 = 0x0000_0400;

/// Web addresses in the text, and links a program marked itself (`ls --hyperlink`, `gcc`), open with Ctrl+click: a plain
/// click is the program's when it has the mouse (tmux, vim) and starts a selection when it doesn't.
fn links(terminal: &Terminal) {
    if let Ok(regex) = vte::Regex::for_match(LINK, PCRE2_MULTILINE) {
        let tag = terminal.match_add_regex(&regex, 0);
        terminal.match_set_cursor_name(tag, "pointer");
    }
    let click = gtk::GestureClick::new();
    click.set_button(gtk::gdk::BUTTON_PRIMARY);
    // Before the terminal's own handling of the click, which would otherwise take it.
    click.set_propagation_phase(gtk::PropagationPhase::Capture);
    click.connect_pressed({
        let weak = terminal.downgrade();
        move |click, _, x, y| {
            let Some(terminal) = weak.upgrade() else {
                return;
            };
            if !click
                .current_event_state()
                .contains(gtk::gdk::ModifierType::CONTROL_MASK)
            {
                return;
            }
            if let Some(uri) = link_at(&terminal, x, y) {
                click.set_state(gtk::EventSequenceState::Claimed);
                open(&terminal, &uri);
            }
        }
    });
    terminal.add_controller(click);
}

/// The link under a point of the terminal, if there is one.
pub fn link_at(terminal: &Terminal, x: f64, y: f64) -> Option<String> {
    terminal
        .check_hyperlink_at(x, y)
        .or_else(|| terminal.check_match_at(x, y).0)
        .map(|uri| uri.to_string())
}

/// Opens a link the way the desktop opens links.
pub fn open(terminal: &Terminal, uri: &str) {
    let window = terminal.root().and_downcast::<gtk::Window>();
    let uri = uri.to_owned();
    gtk::UriLauncher::new(&uri).launch(window.as_ref(), None::<&gio::Cancellable>, move |result| {
        if let Err(error) = result {
            eprintln!("autark-terminal: couldn't open {uri}: {error}");
        }
    });
}

/// Font, cursor, scrollback and colours, from the config and the desktop's look.
fn restyle(terminal: &Terminal, look: &Look, config: &Config) {
    terminal.set_font(Some(&pango::FontDescription::from_string(&format!(
        "{} {}px",
        config.font, config.font_size
    ))));
    terminal.set_cell_height_scale(config.line_height);
    terminal.set_scrollback_lines(config.scrollback.into());
    terminal.set_cursor_shape(match config.cursor {
        Cursor::Block => vte::CursorShape::Block,
        Cursor::Bar => vte::CursorShape::Ibeam,
        Cursor::Underline => vte::CursorShape::Underline,
    });
    terminal.set_cursor_blink_mode(if config.cursor_blink {
        vte::CursorBlinkMode::On
    } else {
        vte::CursorBlinkMode::Off
    });
    crate::colors::apply(terminal, look, config);
}

fn spawn_shell(terminal: &Terminal, folder: Option<&Path>, command: Option<&[String]>) {
    let command = command.filter(|command| !command.is_empty());
    // A shell of the user's own is started with its integration; a command is run as it was given.
    let launch = match command {
        Some(_) => None,
        None => integration::launch(&user_shell()),
    }
    .unwrap_or_default();
    let shell: Vec<String> = std::iter::once(user_shell()).chain(launch.args).collect();
    let argv: Vec<&str> = command
        .unwrap_or(&shell)
        .iter()
        .map(String::as_str)
        .collect();
    // An empty environment list would mean an empty environment, so pass ours, with what a terminal promises programs.
    let mut env: Vec<String> = std::env::vars()
        .filter(|(key, _)| !matches!(key.as_str(), "TERM" | "COLORTERM"))
        .map(|(key, value)| format!("{key}={value}"))
        .collect();
    env.push("TERM=xterm-256color".to_owned());
    env.push("COLORTERM=truecolor".to_owned());
    // The design's title is "user@host: folder". Bash only says that with a prompt hook, so add one to any the user has.
    let title =
        r#"printf '\033]0;%s@%s: %s\007' "$USER" "${HOSTNAME%%.*}" "${PWD/#$HOME/$__autark_home}""#;
    let title = format!("__autark_home='~';{title}");
    let hook = match std::env::var("PROMPT_COMMAND") {
        Ok(existing) if !existing.is_empty() => format!("{title};{existing}"),
        _ => title,
    };
    env.retain(|entry| !entry.starts_with("PROMPT_COMMAND="));
    env.push(format!("PROMPT_COMMAND={hook}"));
    for (name, value) in launch.env {
        env.retain(|entry| entry.split_once('=').is_none_or(|(key, _)| key != name));
        env.extend(value.map(|value| format!("{name}={value}")));
    }
    let env: Vec<&str> = env.iter().map(String::as_str).collect();
    let folder = folder.and_then(Path::to_str);
    terminal.spawn_async(
        vte::PtyFlags::DEFAULT,
        folder,
        &argv,
        &env,
        glib::SpawnFlags::SEARCH_PATH,
        || {},
        -1,
        None::<&gio::Cancellable>,
        |result| {
            if let Err(error) = result {
                eprintln!("autark-terminal: can't start the shell: {error}");
            }
        },
    );
}

fn user_shell() -> String {
    std::env::var("SHELL")
        .ok()
        .filter(|shell| !shell.is_empty())
        .unwrap_or_else(|| "/bin/bash".to_owned())
}

/// The folder the shell in `terminal` is in, so a new tab can open there: what the shell says (OSC 7, which VTE's own
/// prompt script sends), else where the kernel says it is, which needs nothing from the shell.
pub fn folder(terminal: &Terminal) -> Option<PathBuf> {
    // VTE 0.78 wants this read as a "termprop"; the old way still works.
    #[allow(deprecated)]
    let said = terminal.current_directory_uri();
    said.and_then(|uri| gio::File::for_uri(&uri).path())
        .or_else(|| {
            let (session, _) = groups(terminal)?;
            std::fs::read_link(format!("/proc/{session}/cwd")).ok()
        })
        .filter(|folder| folder.is_dir())
}

/// The process groups on the terminal: its session (the shell, or the command it was opened with) and the one in front,
/// which is the shell's own when it's at its prompt. None when nothing runs in it.
pub(crate) fn groups(terminal: &Terminal) -> Option<(i32, i32)> {
    use std::os::fd::AsRawFd;
    let pty = terminal.pty()?;
    let fd = pty.fd().as_raw_fd();
    // SAFETY: both only read the terminal's state through a descriptor the Pty keeps open while we hold it.
    let (session, front) = unsafe { (libc::tcgetsid(fd), libc::tcgetpgrp(fd)) };
    (session > 0 && front > 0).then_some((session, front))
}

fn name_of(pid: i32) -> String {
    std::fs::read_to_string(format!("/proc/{pid}/comm"))
        .map(|name| name.trim().to_owned())
        .unwrap_or_default()
}

/// The program running in `terminal` that closing it would end, by name: one in front of the shell, or the command the
/// tab was opened with. None when the shell is just waiting at its prompt.
pub fn running(terminal: &Terminal) -> Option<String> {
    let (session, front) = groups(terminal)?;
    busy(&name_of(session), session == front, &name_of(front))
}

/// `leader` is what the terminal was opened with, `at_prompt` whether it is the one in front, and `front` what is.
fn busy(leader: &str, at_prompt: bool, front: &str) -> Option<String> {
    const SHELLS: [&str; 8] = ["bash", "zsh", "fish", "sh", "dash", "ksh", "tcsh", "nu"];
    let is_shell = |name: &str| {
        let own = user_shell();
        let own = own.rsplit('/').next().unwrap_or_default();
        name == own || SHELLS.contains(&name)
    };
    if !at_prompt {
        Some(front.to_owned()).filter(|name| !name.is_empty())
    } else if !is_shell(leader) && !leader.is_empty() {
        Some(leader.to_owned())
    } else {
        None
    }
}

/// Ends what runs in the terminal, as closing a real terminal does: a hangup to the program in front and to the shell's
/// whole session. VTE does the same when a terminal is freed, but a closed window isn't always freed at once.
pub fn hang_up(terminal: &Terminal) {
    if let Some((session, front)) = groups(terminal) {
        // SAFETY: plain signals to process groups that live on this terminal.
        unsafe {
            libc::kill(-front, libc::SIGHUP);
            libc::kill(-session, libc::SIGHUP);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::busy;

    #[test]
    fn a_shell_at_its_prompt_is_not_busy_and_anything_in_front_of_it_is() {
        assert_eq!(busy("bash", true, "bash"), None);
        assert_eq!(busy("zsh", true, "zsh"), None);
        assert_eq!(busy("bash", false, "htop"), Some("htop".to_owned()));
        // Opened as `autark-terminal -e htop`: htop is the session itself.
        assert_eq!(busy("htop", true, "htop"), Some("htop".to_owned()));
    }
}

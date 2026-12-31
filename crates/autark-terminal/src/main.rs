//! Terminal: tabs of VTE terminals in the Linen look, with a check on pastes that could do damage. Ctrl+Shift+T
//! opens a tab (in the folder the current one is in), Ctrl+Shift+N a window, Ctrl+Shift+D and E split a pane side by
//! side or one above the other, Ctrl+Alt+arrows move between panes and with Shift resize them, Ctrl+Shift+Enter gives a
//! pane the whole tab, Ctrl+Shift+W closes a pane (the tab, when it is the only one), Ctrl+Shift+C and
//! Ctrl+Shift+V copy and paste, Ctrl+Shift+F searches, Ctrl+plus, minus and 0 zoom. With the shell integration (bash,
//! zsh and fish), Ctrl+Shift+Up and Down jump between prompts, Ctrl+Shift+Alt+C copies the last command's output, and a
//! command that failed or took long is marked beside its line. `autark-terminal [folder]` opens
//! in that folder, and `-e command…` runs that command in place of the shell; `--drop-down` brings the drop-down window
//! down or puts it away (see `drop.rs`). A right-click opens a menu. Closing a tab or a
//! window with a program running in it asks first, and closing ends what ran in it. Dark mode and the accent follow `theme.toml`; the terminal's own font, colours and cursor are in
//! `terminal.toml` (see `config.rs`).

mod check;
mod clip;
mod colors;
mod config;
mod drop;
mod find;
mod integration;
mod keys;
mod marks;
mod pane;
mod presets;
mod split;
mod status;
mod tab;
mod tabs;
mod window;

use gtk::prelude::*;
use gtk::{gio, glib};

fn main() -> glib::ExitCode {
    let app = gtk::Application::builder()
        .application_id("org.autark.Terminal")
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    app.connect_startup(|_| autark_common::app::install(include_str!("terminal.css")));
    let drop_down = drop::DropDown::default();
    app.connect_command_line(move |app, line| {
        let args: Vec<String> = line
            .arguments()
            .iter()
            .skip(1)
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let (folder, command) = parse(&args);
        // A folder given on the command line is where the first tab opens, read from where the command was run (this
        // may be a second launch, handed to the first); otherwise the shell's own default (home).
        let folder = folder
            .and_then(|folder| line.create_file_for_arg(folder).path())
            .filter(|path| path.is_dir());
        if asks_drop_down(&args) {
            drop_down.toggle(app, folder.as_deref(), command.as_deref());
        } else {
            window::Window::new(app, folder.as_deref(), command.as_deref())
                .window
                .present();
        }
        0.into()
    });
    app.run()
}

/// Whether `--drop-down` is among the terminal's own arguments, before any command.
fn asks_drop_down(args: &[String]) -> bool {
    args.iter()
        .take_while(|arg| !starts_command(arg))
        .any(|arg| arg == "--drop-down")
}

fn starts_command(arg: &str) -> bool {
    matches!(arg, "-e" | "-x" | "--" | "--command")
}

/// `[folder] [-e command…]`: the folder, and the command to run in place of the shell. Everything after `-e` (or `-x`,
/// `--`) is the command; a single word with spaces in it is split as a shell would.
fn parse(args: &[String]) -> (Option<&str>, Option<Vec<String>>) {
    let at = args.iter().position(|arg| starts_command(arg));
    let (before, command) = match at {
        Some(at) => (&args[..at], Some(&args[at + 1..])),
        None => (args, None),
    };
    let folder = before
        .iter()
        .find(|arg| !arg.starts_with('-'))
        .map(String::as_str);
    let command = command
        .filter(|rest| !rest.is_empty())
        .map(|rest| match rest {
            [one] if one.contains(' ') => glib::shell_parse_argv(one.as_str())
                .map(|argv| {
                    argv.iter()
                        .map(|arg| arg.to_string_lossy().into_owned())
                        .collect()
                })
                .unwrap_or_else(|_| vec![one.clone()]),
            _ => rest.to_vec(),
        });
    (folder, command)
}

#[cfg(test)]
mod tests {
    use super::{asks_drop_down, parse};

    fn args(text: &str) -> Vec<String> {
        text.split(' ')
            .filter(|arg| !arg.is_empty())
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn the_drop_down_is_asked_for_ahead_of_a_command() {
        assert!(asks_drop_down(&args("--drop-down")));
        assert!(asks_drop_down(&args("src --drop-down -e top")));
        assert!(!asks_drop_down(&args("src")));
        assert!(!asks_drop_down(&args("-e grep --drop-down notes")));
        assert_eq!(parse(&args("--drop-down src")), (Some("src"), None));
    }

    #[test]
    fn a_folder_and_a_command_are_read_from_the_command_line() {
        assert_eq!(parse(&args("")), (None, None));
        assert_eq!(parse(&args(".")), (Some("."), None));
        assert_eq!(
            parse(&args("-e htop -d 10")),
            (None, Some(args("htop -d 10")))
        );
        assert_eq!(parse(&args("src -- top")), (Some("src"), Some(args("top"))));
        assert_eq!(
            parse(&["-e".to_owned(), "htop -d 10".to_owned()]),
            (None, Some(args("htop -d 10")))
        );
        assert_eq!(parse(&args("-e")), (None, None));
    }
}

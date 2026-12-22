//! Shell integration as the app has it: starting the shell with our script, hearing what that says, and the jumps, copies
//! and marks it makes possible. Nothing of the user's is changed: bash is given the script with `--rcfile`, zsh through
//! `ZDOTDIR` and fish with `--init-command`, and each script reads the user's own files first.
//!
//! VTE reads the FinalTerm marks (OSC 133) the scripts send but tells the app nothing of them, and drops the exit status.
//! So the scripts also say what the app needs as termprops of our own (OSC 666, which VTE takes only when ESC \ ends
//! it). A shell without the script, one started from this one or over ssh, says none of them and can't be mistaken.

use std::cell::RefCell;
use std::ffi::{CStr, c_char, c_int, c_uint};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Once;
use std::time::{Duration, Instant};

use gtk::gio;
use gtk::prelude::*;
use vte::{Terminal, TerminalExt};

use crate::marks::{Mark, Marks, Rows, Said};
use crate::pane;

const STARTED: &CStr = c"vte.ext.autark.preexec";
const FINISHED: &CStr = c"vte.ext.autark.postexec";
const PROMPT: &CStr = c"vte.ext.autark.prompt";

const BASH: &str = include_str!("../data/integration.bash");
const ZSH: &str = include_str!("../data/integration.zsh");
const FISH: &str = include_str!("../data/integration.fish");

unsafe extern "C" {
    /// VTE 0.78's; the bindings don't have it.
    fn vte_install_termprop(name: *const c_char, kind: c_int, flags: c_uint) -> c_int;
}

/// Tells VTE of the three things the scripts say. VTE takes that only while no terminal exists, so this goes before the
/// first one is made.
pub fn install() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        for name in [STARTED, FINISHED, PROMPT] {
            // VTE_PROPERTY_FLAG_EPHEMERAL: there to be read only as it is heard.
            let ephemeral = 1;
            // SAFETY: a name that stays, and VTE's own constants.
            unsafe {
                vte_install_termprop(name.as_ptr(), vte::ffi::VTE_PROPERTY_UINT, ephemeral);
            }
        }
    });
}

/// How a shell is started with its script: what goes after its name, and what into its environment (None takes a variable
/// out).
#[derive(Debug, Default, PartialEq)]
pub struct Launch {
    pub args: Vec<String>,
    pub env: Vec<(&'static str, Option<String>)>,
}

/// None when there is no script for this shell, or it can't be written.
pub fn launch(shell: &str) -> Option<Launch> {
    // The runtime directory is the user's alone, and gone at logout.
    let folder = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?).join("autark/terminal");
    launch_from(&folder, shell, std::env::var("ZDOTDIR").ok())
}

fn launch_from(folder: &Path, shell: &str, zdotdir: Option<String>) -> Option<Launch> {
    let (file, script) = match Path::new(shell).file_name()?.to_str()? {
        "bash" => ("integration.bash", BASH),
        "zsh" => ("zsh/.zshenv", ZSH),
        "fish" => ("integration.fish", FISH),
        _ => return None,
    };
    let path = folder.join(file);
    if let Err(error) = write(&path, script) {
        eprintln!(
            "autark-terminal: no shell integration: {}: {error}",
            path.display()
        );
        return None;
    }
    let text = path.to_str()?.to_owned();
    Some(if script == BASH {
        Launch {
            args: vec!["--rcfile".to_owned(), text],
            env: Vec::new(),
        }
    } else if script == ZSH {
        Launch {
            args: Vec::new(),
            env: vec![
                ("ZDOTDIR", Some(path.parent()?.to_str()?.to_owned())),
                ("AUTARK_ZDOTDIR", zdotdir),
            ],
        }
    } else {
        let quoted = text.replace('\\', "\\\\").replace('\'', "\\'");
        Launch {
            args: vec!["--init-command".to_owned(), format!("source '{quoted}'")],
            env: Vec::new(),
        }
    })
}

/// Writes by way of a file beside it, so that a shell starting meanwhile reads a whole one.
fn write(path: &Path, text: &str) -> std::io::Result<()> {
    if std::fs::read_to_string(path).is_ok_and(|there| there == text) {
        return Ok(());
    }
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let part = path.with_extension(format!("part{}", std::process::id()));
    std::fs::write(&part, text)?;
    std::fs::rename(part, path)
}

/// Where a terminal keeps its marks.
const MARKS: &str = "autark-shell-marks";

fn marks_of(terminal: &Terminal) -> Option<Rc<RefCell<Marks>>> {
    // SAFETY: only `attach` sets this key, always with this type, and GTK objects stay on one thread.
    unsafe {
        terminal
            .data::<Rc<RefCell<Marks>>>(MARKS)
            .map(|marks| marks.as_ref().clone())
    }
}

/// Listens to the shell in `terminal`, and gives it the "shell" actions that the shortcuts and the menu name.
pub fn attach(terminal: &Terminal) {
    let marks = Rc::new(RefCell::new(Marks::default()));
    // SAFETY: the key is this module's own and always holds this type.
    unsafe { terminal.set_data(MARKS, marks.clone()) };

    terminal.connect_commit({
        let marks = marks.clone();
        move |terminal, text, _| {
            // A bracketed paste, which VTE sends whole with a CR for each line break: the shell waits for Enter.
            if let Some((_, paste)) = text.split_once("\x1b[200~") {
                marks.borrow_mut().pasted(paste.matches('\r').count());
            } else if text.contains(['\r', '\n'])
                && let Some(screen) = Screen::of(terminal)
            {
                // Enter, as a key or at the end of a paste without brackets.
                marks.borrow_mut().enter(&screen);
            }
        }
    });
    terminal.connect_contents_changed({
        let marks = marks.clone();
        move |terminal| marks.borrow_mut().width(terminal.column_count())
    });
    terminal.connect_local("termprops-changed", false, move |values| {
        if let Ok(terminal) = values[0].get::<Terminal>() {
            let read = |name: &CStr| terminal.termprop_uint(name.to_str().ok()?);
            let said = said(read(STARTED), read(FINISHED), read(PROMPT));
            if said != Said::default()
                && let Some(screen) = Screen::of(&terminal)
            {
                marks.borrow_mut().hear(&screen, said, Instant::now());
            }
        }
        // Others may want to hear it too.
        Some(false.into())
    });

    let actions = gio::SimpleActionGroup::new();
    let add = |name: &str, run: fn(&Terminal)| {
        let action = gio::SimpleAction::new(name, None);
        let weak = terminal.downgrade();
        action.connect_activate(move |_, _| {
            if let Some(terminal) = weak.upgrade() {
                run(&terminal);
            }
        });
        actions.add_action(&action);
    };
    add("previous-prompt", |terminal| jump(terminal, true));
    add("next-prompt", |terminal| jump(terminal, false));
    add("copy-output", copy_output);
    terminal.insert_action_group("shell", Some(&actions));
}

/// What the three termprops say. A command's end carries its number with its status.
fn said(started: Option<u64>, finished: Option<u64>, prompt: Option<u64>) -> Said {
    Said {
        started,
        finished: finished.map(|both| (both / 256, (both % 256) as u8)),
        prompt: prompt.map(|both| (both / 256, (both % 256) as u32)),
    }
}

/// The menu's part: what can be done with what the shell told.
pub fn menu() -> gio::Menu {
    let menu = gio::Menu::new();
    menu.append(Some("Copy last output"), Some("shell.copy-output"));
    menu.append(Some("Previous prompt"), Some("shell.previous-prompt"));
    menu.append(Some("Next prompt"), Some("shell.next-prompt"));
    menu
}

/// A terminal's rows, for the marks to read.
struct Screen<'a> {
    terminal: &'a Terminal,
    oldest: i64,
}

impl<'a> Screen<'a> {
    fn of(terminal: &'a Terminal) -> Option<Self> {
        let held = terminal.vadjustment()?.upper() as i64;
        let oldest = pane::oldest_row(terminal, held);
        Some(Self { terminal, oldest })
    }
}

impl Rows for Screen<'_> {
    fn oldest(&self) -> i64 {
        self.oldest
    }

    fn cursor(&self) -> (i64, i64) {
        self.terminal.cursor_position()
    }

    fn columns(&self) -> i64 {
        self.terminal.column_count()
    }

    fn text(&self, from: i64, to: i64) -> String {
        let (text, _) = self
            .terminal
            .text_range_format(vte::Format::Text, from, 0, to, 0);
        text.map(String::from).unwrap_or_default()
    }
}

/// Scrolls the prompt above the top of the view, or below it, to the top. Past the last one is the end.
fn jump(terminal: &Terminal, back: bool) {
    let (Some(marks), Some(screen), Some(adjustment)) = (
        marks_of(terminal),
        Screen::of(terminal),
        terminal.vadjustment(),
    ) else {
        return;
    };
    let top = screen.oldest + adjustment.value().round() as i64;
    let prompts = marks.borrow_mut().prompts(&screen);
    let to = if back {
        prompts.iter().rev().find(|&&row| row < top)
    } else {
        prompts.iter().find(|&&row| row > top)
    };
    match to {
        Some(&row) => adjustment.set_value((row - screen.oldest) as f64),
        None if !back => adjustment.set_value(adjustment.upper() - adjustment.page_size()),
        None => {}
    }
}

fn copy_output(terminal: &Terminal) {
    let (Some(marks), Some(screen)) = (marks_of(terminal), Screen::of(terminal)) else {
        return;
    };
    let output = marks.borrow_mut().last_output(&screen);
    if let Some(output) = output.filter(|output| !output.is_empty()) {
        terminal.clipboard().set_text(&output);
    }
}

/// Whether there are prompts here to jump between: a shell with the integration has shown one, and there is something to
/// scroll. Elsewhere, and in a full-screen program, the keys are the terminal's.
pub fn jumps(terminal: &Terminal) -> bool {
    marks_of(terminal).is_some_and(|marks| marks.borrow().heard())
        && terminal
            .vadjustment()
            .is_some_and(|adjustment| adjustment.upper() > adjustment.page_size())
}

/// How the last command ended and how long it took, when the shell has told.
pub fn last(terminal: &Terminal) -> Option<(u8, Duration)> {
    marks_of(terminal)?.borrow().last()
}

/// Whether there is a shell to hear from here.
pub fn attached(terminal: &Terminal) -> bool {
    marks_of(terminal).is_some()
}

/// The marks to show beside the rows in view: the commands that failed or took long.
pub fn shown(terminal: &Terminal) -> Vec<Mark> {
    let Some(marks) = marks_of(terminal) else {
        return Vec::new();
    };
    // Finding the oldest row has its price, which most screens needn't pay.
    if !marks.borrow().any_shown() {
        return Vec::new();
    }
    let (Some(screen), Some(adjustment)) = (Screen::of(terminal), terminal.vadjustment()) else {
        return Vec::new();
    };
    let top = screen.oldest + adjustment.value() as i64;
    let mut marks = marks
        .borrow_mut()
        .marks(&screen, top, top + terminal.row_count());
    marks.retain(Mark::shown);
    marks
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tab;
    use gtk::glib;
    use std::process::Command;

    #[test]
    fn a_commands_end_is_read_with_its_number() {
        assert_eq!(
            said(None, Some(3 * 256 + 130), Some(4 * 256 + 2)),
            Said {
                started: None,
                finished: Some((3, 130)),
                prompt: Some((4, 2)),
            }
        );
        assert_eq!(said(None, None, None), Said::default());
    }

    #[test]
    fn each_shell_is_given_its_script_without_touching_the_users_files() {
        let folder =
            std::env::temp_dir().join(format!("autark-terminal-launch-{}", std::process::id()));
        let file = |name: &str| folder.join(name).display().to_string();
        let bash = launch_from(&folder, "/usr/bin/bash", None).expect("bash");
        assert_eq!(bash.args, ["--rcfile".to_owned(), file("integration.bash")]);
        let zsh = launch_from(&folder, "/bin/zsh", Some("/home/x/.zsh".to_owned())).expect("zsh");
        assert_eq!(
            zsh.env,
            [
                ("ZDOTDIR", Some(file("zsh"))),
                ("AUTARK_ZDOTDIR", Some("/home/x/.zsh".to_owned())),
            ]
        );
        let fish = launch_from(&folder, "fish", None).expect("fish");
        assert_eq!(
            fish.args[1],
            format!("source '{}'", file("integration.fish"))
        );
        assert_eq!(launch_from(&folder, "/bin/sh", None), None);
        assert_eq!(
            std::fs::read_to_string(folder.join("zsh/.zshenv")).expect("written"),
            ZSH
        );
        std::fs::remove_dir_all(folder).expect("tidied");
    }

    /// The sequences the `printf`s of a script send, each with what ends it, run by bash with 7 for every value. zsh and
    /// fish aren't at hand, and their `printf` takes these formats as bash's does.
    fn sent(script: &str) -> Vec<String> {
        let mut sent = Vec::new();
        for (_, rest) in script
            .lines()
            .filter_map(|line| line.split_once("printf '"))
        {
            let (format, _) = rest.split_once('\'').expect("a quoted format");
            let output = Command::new("bash")
                .args(["--norc", "-c", "printf \"$1\" 7 7", "printf", format])
                .output()
                .expect("bash");
            let text = String::from_utf8(output.stdout).expect("text");
            // ESC \ ends a sequence as BEL does; one character for it makes the text easy to cut.
            sent.extend(
                text.replace("\x1b\\", "\u{9c}")
                    .split_inclusive(['\x07', '\u{9c}'])
                    // What a format prints ahead of its escape, as fish's prompt does, isn't part of it.
                    .filter_map(|part| part.find('\x1b').map(|at| part[at..].to_owned())),
            );
        }
        sent.sort();
        sent.dedup();
        sent
    }

    #[test]
    fn the_scripts_send_the_marks_and_termprops_the_app_and_vte_read() {
        // VTE takes a termprop only when ESC \ ends it, not BEL.
        let termprop = |name: &CStr| format!("\x1b]666;{}=7\u{9c}", name.to_str().expect("text"));
        let mut wanted = vec![
            "\x1b]133;C\x07".to_owned(),
            "\x1b]133;D;7\x07".to_owned(),
            "\x1b]133;L\x07".to_owned(),
            termprop(STARTED),
            termprop(FINISHED),
            termprop(PROMPT),
        ];
        // bash writes A, B and the prompt's height as prompt escapes in PS1, and C and the command's number in PS0.
        for part in [
            r"'\[\e]133;A\a\]'",
            r#"'\[\e]666;vte.ext.autark.prompt='$((__autark_n * 256 + (${#lines} + 1) % 256))'\e\\\e]133;B\a\]'"#,
            // Ended by the BEL: a backslash last would take the `$` of whatever PS0 holds next for a literal one.
            r#"'\e]666;vte.ext.autark.preexec='$__autark_n'\e\\\e]133;C\a'"#,
        ] {
            assert!(BASH.contains(part), "{part}");
        }
        let bash: Vec<String> = sent(BASH);
        for one in [&wanted[1], &wanted[2], &wanted[4]] {
            assert!(bash.contains(one), "bash: {one:?} not in {bash:?}");
        }
        wanted.extend(["\x1b]133;A\x07".to_owned(), "\x1b]133;B\x07".to_owned()]);
        wanted.sort();
        assert_eq!(sent(ZSH), wanted, "zsh");
        assert_eq!(sent(FISH), wanted, "fish");
        // The number and the status go as one, the same way in all three.
        for (script, end) in [
            (BASH, "$((__autark_n * 256 + status))"),
            (ZSH, "$((__autark_n * 256 + last))"),
            (FISH, "(math \"$__autark_n * 256 + $last\")"),
        ] {
            assert!(script.contains(end), "{end}");
        }
    }

    fn until(what: &str, done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(20), "never: {what}");
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn settled() {
        let start = Instant::now();
        until("settled", || start.elapsed() > Duration::from_millis(400));
    }

    /// A bash with the integration in a window of its own, at its first prompt, after `rc` as its ~/.bashrc.
    fn shell(rc: &str) -> (gtk::Window, Terminal) {
        let home = std::env::var("HOME").expect("HOME");
        assert!(
            home.starts_with("/tmp/lk."),
            "this writes ~/.bashrc, so it runs only in the sealed session, not with HOME={home}"
        );
        std::fs::write(Path::new(&home).join(".bashrc"), rc).expect("an rc of the test's own");
        let terminal = tab::new(None, None, |_| {});
        let window = gtk::Window::new();
        window.set_default_size(800, 500);
        window.set_child(Some(&terminal));
        window.present();
        until("the first prompt", || {
            marks_of(&terminal).is_some_and(|marks| marks.borrow().heard())
        });
        settled();
        (window, terminal)
    }

    fn text(terminal: &Terminal) -> String {
        Screen::of(terminal).map_or_else(String::new, |screen| {
            screen.text(screen.oldest, screen.cursor().1 + 1)
        })
    }

    fn all(terminal: &Terminal) -> Vec<Mark> {
        let screen = Screen::of(terminal).expect("a screen");
        let marks = marks_of(terminal).expect("marks");
        marks.borrow_mut().marks(&screen, screen.oldest, i64::MAX)
    }

    /// Types a command and waits for it to end.
    fn run(terminal: &Terminal, command: &str) {
        let ended = |terminal: &Terminal| all(terminal).iter().filter(|m| m.took.is_some()).count();
        let before = ended(terminal);
        terminal.feed_child(format!("{command}\r").as_bytes());
        until(command, || ended(terminal) > before);
        settled();
    }

    fn clipboard(terminal: &Terminal) -> String {
        let read: Rc<RefCell<Option<String>>> = Rc::default();
        terminal
            .clipboard()
            .read_text_async(None::<&gio::Cancellable>, {
                let read = read.clone();
                move |text| {
                    *read.borrow_mut() = Some(text.ok().flatten().unwrap_or_default().into());
                }
            });
        until("the clipboard", || read.borrow().is_some());
        read.take().unwrap_or_default()
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn a_real_bash_reports_how_commands_ended_whatever_its_prompt_command_is() {
        // A hook of the user's that notes what it is handed.
        const HOOK: &str = r#"'seen="${PIPESTATUS[*]} $?"'"#;
        for rc in [
            format!("PS1='$ '\nPROMPT_COMMAND={HOOK}\n"),
            // Added after what the terminal put there, and before it.
            format!("PS1='$ '\nPROMPT_COMMAND=\"$PROMPT_COMMAND; \"{HOOK}\n"),
            format!("PS1='$ '\nPROMPT_COMMAND={HOOK}\";$PROMPT_COMMAND\"\n"),
            // An array whose own entry fails: the status is still the command's.
            format!("PS1='$ '\nPROMPT_COMMAND=({HOOK} false)\n"),
        ] {
            let (window, terminal) = shell(&rc);
            for command in ["true", "false", "(exit 7)", "false | true"] {
                run(&terminal, command);
            }
            let statuses: Vec<Option<u8>> = all(&terminal).iter().map(|m| m.status).collect();
            assert_eq!(statuses, [Some(0), Some(1), Some(7), Some(0)], "{rc}");
            // The hook still runs, and is handed what the command left.
            run(&terminal, "echo \"seen $seen\"");
            assert!(
                text(&terminal).contains("\nseen 1 0 0\n"),
                "{rc}: {}",
                text(&terminal)
            );
            window.destroy();
        }
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn a_shell_started_from_an_integrated_one_has_no_complaints_even_under_set_u() {
        let (window, terminal) = shell("PS1='$ '\n");
        terminal.feed_child(b"PS1='in> ' bash --norc -u\r");
        until("the inner shell", || text(&terminal).contains("\nin> "));
        settled();
        // With no hook of the user's, the title's still reaches it.
        terminal.feed_child(b"[[ $PROMPT_COMMAND == *__autark_home* ]] && echo has-$((1 + 1))\r");
        until("the title hook", || text(&terminal).contains("\nhas-2\n"));
        settled();
        terminal.feed_child(b"echo inner-$((1 + 1))\r");
        until("its answer", || text(&terminal).contains("\ninner-2\n"));
        settled();
        assert!(!text(&terminal).contains("unbound"), "{}", text(&terminal));
        terminal.feed_child(b"exit\r");
        until("back", || all(&terminal).iter().any(|m| m.took.is_some()));
        window.destroy();
    }

    /// Pastes, moves the cursor `back` characters, presses Enter and waits for the command to end.
    fn paste_and_enter(terminal: &Terminal, paste: &str, back: usize) {
        let ended = |terminal: &Terminal| all(terminal).iter().filter(|m| m.took.is_some()).count();
        let before = ended(terminal);
        terminal.paste_text(paste);
        settled();
        terminal.feed_child("\x1b[D".repeat(back).as_bytes());
        settled();
        terminal.feed_child(b"\r");
        until(paste, || ended(terminal) > before);
        settled();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn a_pasted_command_of_several_lines_has_its_output_copied_and_no_more() {
        let (window, terminal) = shell("PS1='$ '\n");
        run(&terminal, "echo SECRET");
        for (paste, back, output) in [
            ("echo one\necho two", 0, "one\ntwo\n"),
            ("seq 3\n", 0, "1\n2\n3\n"),
            ("echo a \\\nb", 0, "a b\n"),
            ("cat <<EOF\nhi\nEOF", 0, "hi\n"),
            // Enter with the cursor moved up into the first line.
            ("echo up\necho down", 12, "up\ndown\n"),
        ] {
            paste_and_enter(&terminal, paste, back);
            assert_eq!(copied(&terminal), output, "{paste:?}: {}", text(&terminal));
        }
        // A paste on a further line of a command.
        terminal.feed_child(b"for x in 7; do\r");
        settled();
        paste_and_enter(&terminal, "echo $x\ndone\n", 0);
        assert_eq!(copied(&terminal), "7\n", "{}", text(&terminal));
        assert!(
            all(&terminal).iter().all(|m| m.status == Some(0)),
            "{}",
            text(&terminal)
        );
        window.destroy();
    }

    /// Copies the last output over a sentinel, and says what the clipboard then holds.
    fn copied(terminal: &Terminal) -> String {
        terminal.clipboard().set_text("as it was");
        terminal
            .activate_action("shell.copy-output", None)
            .expect("an action");
        clipboard(terminal)
    }

    /// Prompt tools as bash-preexec, atuin and starship set bash up: a PS0 of their own after and before ours, hooks added
    /// after the first prompt and a PS1 of two lines set afresh at each. `AUTARK_TEST_BASHRC` names a ~/.bashrc with the
    /// real ones, to run this with them.
    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn prompt_tools_print_nothing_extra_and_their_commands_are_marked() {
        const AS_THEY_DO: &str = r#"
PS0='${TOOK:$((TOOK=1,0)):0}$(:)'
__install() {
    PS0=${PS0-}'$(echo -n)'
    PROMPT_COMMAND[0]=$'__precmd\n'${PROMPT_COMMAND[0]}
    PROMPT_COMMAND+=(:)
    unset -f __install
}
# Like bash-preexec's own, it hands the status on to what comes after it.
__precmd() {
    local last=$?
    PS1=$'\n$ '
    return "$last"
}
PROMPT_COMMAND='[[ $(type -t __install) != function ]] || __install'
PS1='$ '
"#;
        let real = std::env::var("AUTARK_TEST_BASHRC")
            .ok()
            .filter(|path| !path.is_empty())
            .map(|path| std::fs::read_to_string(path).expect("the rc named"));
        let (window, terminal) = shell(real.as_deref().unwrap_or(AS_THEY_DO));
        for command in ["echo SECRET", "false", "false | true", "seq 3"] {
            run(&terminal, command);
        }
        let statuses: Vec<Option<u8>> = all(&terminal).iter().map(|m| m.status).collect();
        assert_eq!(statuses, [0, 1, 0, 0].map(Some), "{}", text(&terminal));
        assert_eq!(copied(&terminal), "1\n2\n3\n", "{}", text(&terminal));
        paste_and_enter(&terminal, "echo p1\necho p2", 0);
        assert_eq!(copied(&terminal), "p1\np2\n", "{}", text(&terminal));
        for junk in ["TOOK", "STARSHIP", "__bp", "echo -n", "$("] {
            assert!(!text(&terminal).contains(junk), "{}", text(&terminal));
        }
        if real.as_deref().is_some_and(|rc| rc.contains("atuin init")) {
            // atuin's search runs what Enter picks in it: nothing of before may come with it. Once the screen has
            // scrolled, the rows it draws on are ones that held output.
            run(&terminal, "seq 200");
            run(&terminal, "echo SECRET");
            // Ctrl+R, then Up.
            for key in ["\x12", "\x1b[A"] {
                terminal.feed_child(key.as_bytes());
                until("atuin's search", || text(&terminal).contains("GLOBAL"));
                settled();
                terminal.feed_child(b"seq 3");
                settled();
                let ended = all(&terminal).iter().filter(|m| m.took.is_some()).count();
                terminal.feed_child(b"\r");
                until("the command picked", || {
                    all(&terminal).iter().filter(|m| m.took.is_some()).count() > ended
                });
                settled();
                let picked = copied(&terminal);
                assert!(
                    picked == "as it was" || picked == "1\n2\n3\n",
                    "{picked:?}: {}",
                    text(&terminal)
                );
                eprintln!("after atuin's search: {picked:?}");
                run(&terminal, "echo after");
                assert_eq!(copied(&terminal), "after\n", "{}", text(&terminal));
            }
        }
        window.destroy();
    }

    /// A search on a key, reading Enter itself and then running what it put on the line, as atuin's does: below the
    /// prompt on Ctrl+T, on the other screen on Ctrl+Y.
    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn an_enter_read_by_a_key_bindings_search_never_copies_what_came_before() {
        const RC: &str = r#"
PS1='$ '
__below() {
    printf '\n> an older command\n  search: '
    IFS= read -rsn1 _ </dev/tty
    printf '\r\e[2K\e[A\e[2K\e[A'
    READLINE_LINE=false
}
__away() {
    printf '\e[?1049h\e[H\n\n\n  search: '
    IFS= read -rsn1 _ </dev/tty
    printf '\e[?1049l'
    READLINE_LINE=false
}
bind -x '"\C-x\C-b": __below'
bind -x '"\C-x\C-a": __away'
bind '"\C-t": "\C-x\C-b\C-m"'
bind '"\C-y": "\C-x\C-a\C-m"'
"#;
        let (window, terminal) = shell(RC);
        run(&terminal, "seq 200");
        run(&terminal, "echo SECRET");
        // With nothing typed, and with a paste of two lines waiting.
        let cases = [
            ("\x14", ""),
            ("\x19", ""),
            ("\x14", "echo no\necho no"),
            ("\x19", "echo no\necho no"),
        ];
        for (at, (key, paste)) in cases.into_iter().enumerate() {
            terminal.paste_text(paste);
            settled();
            terminal.feed_child(key.as_bytes());
            until("the search", || text(&terminal).contains("search: "));
            settled();
            let ended = all(&terminal).iter().filter(|m| m.took.is_some()).count();
            terminal.feed_child(b"\r");
            until("the command picked", || {
                all(&terminal).iter().filter(|m| m.took.is_some()).count() > ended
            });
            settled();
            assert_eq!(copied(&terminal), "as it was", "{}", text(&terminal));
            let failed = all(&terminal)
                .iter()
                .filter(|m| m.status == Some(1))
                .count();
            assert_eq!(failed, at + 1, "{}", text(&terminal));
            run(&terminal, "echo x");
            assert_eq!(copied(&terminal), "x\n", "{}", text(&terminal));
        }
        window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn a_command_found_with_ctrl_r_has_its_own_output_copied_and_no_more() {
        let (window, terminal) = shell("PS1='$ '\n");
        // Long enough that the search's line wraps and the command's own doesn't.
        let long = "z".repeat(usize::try_from(terminal.column_count() - 10).expect("columns"));
        run(&terminal, "echo SECRET");
        run(&terminal, "seq 3");
        run(&terminal, &format!("echo {long}"));
        run(&terminal, "false");
        for (search, wanted) in [
            ("seq 3", "1\n2\n3\n".to_owned()),
            ("echo zz", format!("{long}\n")),
        ] {
            let ended = all(&terminal).len();
            terminal.feed_child(format!("\x12{search}").as_bytes());
            until("the search", || {
                text(&terminal).contains(&format!("`{search}':"))
            });
            settled();
            terminal.feed_child(b"\r");
            until(search, || {
                all(&terminal).iter().filter(|m| m.took.is_some()).count() > ended
            });
            settled();
            terminal
                .activate_action("shell.copy-output", None)
                .expect("an action");
            assert_eq!(clipboard(&terminal), wanted, "{}", text(&terminal));
        }
        let statuses: Vec<Option<u8>> = all(&terminal).iter().map(|m| m.status).collect();
        assert_eq!(
            statuses,
            [0, 0, 0, 1, 0, 0].map(Some),
            "{}",
            text(&terminal)
        );

        // A command that writes over its own line: nothing is copied, rather than what came before, and the marks stay.
        terminal.clipboard().set_text("as it was");
        run(&terminal, "printf '\\e[1A\\e[2Kgone\\n'");
        terminal
            .activate_action("shell.copy-output", None)
            .expect("an action");
        assert_eq!(clipboard(&terminal), "as it was", "{}", text(&terminal));
        run(&terminal, "echo after");
        terminal
            .activate_action("shell.copy-output", None)
            .expect("an action");
        assert_eq!(clipboard(&terminal), "after\n");
        assert!(
            all(&terminal).iter().any(|m| m.status == Some(1)),
            "a mark went"
        );
        window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn the_output_of_seq_100_copied_after_narrowing_is_100_lines() {
        let (window, terminal) = shell("PS1='$ '\n");
        let wide = terminal.column_count();
        run(
            &terminal,
            "seq 100 # with words enough after it that a narrower window has to wrap the line",
        );
        window.set_default_size(300, 500);
        until("the window narrows", || terminal.column_count() < wide / 2);
        settled();
        terminal
            .activate_action("shell.copy-output", None)
            .expect("an action");
        let copied = clipboard(&terminal);
        let wanted: String = (1..=100).map(|n| format!("{n}\n")).collect();
        assert_eq!(copied.lines().count(), 100, "{copied:?}");
        assert_eq!(copied, wanted);
        window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display: run in the sealed session (tests/look/session.sh)"]
    fn prompts_are_jumped_between_and_a_failed_command_is_shown() {
        let (window, terminal) = shell("PS1='$ '\n");
        run(&terminal, "false");
        run(&terminal, "seq 200");
        run(&terminal, "seq 200");
        let adjustment = terminal.vadjustment().expect("an adjustment");
        let end = adjustment.value();
        let top = || {
            let screen = Screen::of(&terminal).expect("a screen");
            screen.text(
                screen.oldest + adjustment.value() as i64,
                screen.oldest + adjustment.value() as i64 + 1,
            )
        };
        let back = |name: &str| terminal.activate_action(name, None).expect("an action");
        back("shell.previous-prompt");
        assert_eq!(top(), "$ seq 200\n");
        let second = adjustment.value();
        back("shell.previous-prompt");
        assert_eq!(top(), "$ seq 200\n");
        assert!(adjustment.value() < second);
        back("shell.previous-prompt");
        assert_eq!(top(), "$ false\n");
        // In view now: the failed command has a mark, on its own row.
        let marks = shown(&terminal);
        assert_eq!(marks.len(), 1, "{marks:?}");
        assert_eq!(marks[0].status, Some(1));
        back("shell.next-prompt");
        assert_eq!(top(), "$ seq 200\n");
        for _ in 0..3 {
            back("shell.next-prompt");
        }
        assert_eq!(adjustment.value(), end);
        // The keys are these jumps' only where there is something to jump between: not in a full-screen program, nor
        // beside a program that shows no prompts.
        assert!(jumps(&terminal));
        terminal.feed(b"\x1b[?1049h");
        until("the other screen", || !jumps(&terminal));
        window.destroy();
        let command = ["sh", "-c", "seq 200; exec sleep 30"].map(str::to_owned);
        let terminal = tab::new(None, Some(&command), |_| {});
        let window = gtk::Window::new();
        window.set_default_size(800, 500);
        window.set_child(Some(&terminal));
        window.present();
        until("the numbers", || text(&terminal).contains("\n200\n"));
        assert!(!jumps(&terminal));
        window.destroy();
    }
}

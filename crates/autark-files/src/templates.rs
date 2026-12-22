//! New Project… and New Code Project…: a project folder or a code repo made in the right place (FILES-17).
//!
//! - New Project makes `~/Documents/Projects/<name>/` with `notes.md` and a `files/` folder, making `Documents` and
//!   `Projects` first if they are missing.
//! - New Code Project makes `~/code/<name>` with `git init`, a `README.md` and a `.gitignore`.
//!
//! Each asks for a name, makes the folder where a worker thread can wait for the disk (and for git), and opens it in
//! the window. A name that is already taken is refused: nothing that is there is ever replaced or written into.

use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use crate::menus::{self, Ctx, Section};
use crate::nav::{self, Location};
use crate::speak;
use crate::window::Window;

pub const ACTIONS: &[&str] = &["new-project", "new-code-project"];
pub const RESERVED: &[&str] = &[];
pub const ACCELS: &[(&str, &[&str])] = &[];
pub const KEYS: &[(&str, &str)] = &[];

/// The longest a folder name can be on Linux file systems, in bytes.
const NAME_BYTES: usize = 255;

/// What a new code project's `.gitignore` holds.
const GITIGNORE: &str =
    "# Build output\n/target/\n/dist/\n/build/\nnode_modules/\n\n# Local\n.env\n.DS_Store\n";

pub fn install(win: &Rc<Window>) {
    win.add_action("new-project", |win| ask(win, Kind::Project));
    win.add_action("new-code-project", |win| ask(win, Kind::Code));
}

/// Both go in the New section of the context menu, after New Folder.
pub fn menu(_win: &Window, ctx: &Ctx) -> Option<gio::Menu> {
    (ctx.section == Section::New && ctx.selected.is_empty() && ctx.location != Location::Trash)
        .then(|| {
            menus::section(&[
                ("New Project…", "win.new-project"),
                ("New Code Project…", "win.new-code-project"),
            ])
        })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Project,
    Code,
}

impl Kind {
    fn title(self) -> &'static str {
        match self {
            Kind::Project => "New Project",
            Kind::Code => "New Code Project",
        }
    }

    /// Where the folder will go, for the dialog to say.
    fn parent(self, home: &Path) -> PathBuf {
        match self {
            Kind::Project => projects(home),
            Kind::Code => code(home),
        }
    }

    fn make(self, home: &Path, name: &str) -> Result<PathBuf, String> {
        match self {
            Kind::Project => make_project(home, name),
            Kind::Code => make_code_project(home, name),
        }
    }
}

fn projects(home: &Path) -> PathBuf {
    home.join("Documents").join("Projects")
}

fn code(home: &Path) -> PathBuf {
    home.join("code")
}

/// The name to use for what was typed, or what is wrong with it. A name is one path component: it holds no `/`, is
/// not `.` or `..`, does not start with a dot (the folder would hide itself) and has no control characters.
/// A character of the general category Cf (format): it draws nothing but changes what is around it, so a name could
/// read as another (a right-to-left override) or look empty (a zero-width space). The list is Unicode's Cf.
fn is_format(c: char) -> bool {
    matches!(c as u32,
        0x00AD | 0x0600..=0x0605 | 0x061C | 0x06DD | 0x070F | 0x0890..=0x0891 | 0x08E2 | 0x180E
        | 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x2064 | 0x2066..=0x206F | 0xFEFF
        | 0xFFF9..=0xFFFB | 0x110BD | 0x110CD | 0x13430..=0x1343F | 0x1BCA0..=0x1BCA3
        | 0x1D173..=0x1D17A | 0xE0001 | 0xE0020..=0xE007F)
}

fn check_name(typed: &str) -> Result<&str, String> {
    let name = typed.trim();
    if name.is_empty() {
        Err("Type a name.".to_owned())
    } else if name.contains('/') {
        Err("A name can't have a / in it.".to_owned())
    } else if name.chars().any(|c| c.is_control() || is_format(c)) {
        Err("A name can't have line breaks or other control characters.".to_owned())
    } else if name.starts_with('.') {
        Err("A name can't start with a dot: the folder would be hidden.".to_owned())
    } else if name.len() > NAME_BYTES {
        Err("That name is too long.".to_owned())
    } else {
        Ok(name)
    }
}

/// Makes the folder `name` in `parent`, which has to be new: an existing folder, file or link of that name is an
/// error, never replaced. `parent` and what is above it are made if they are missing.
fn create_new_folder(parent: &Path, name: &str) -> Result<PathBuf, String> {
    std::fs::create_dir_all(parent)
        .map_err(|err| format!("Couldn't make {}: {err}", parent.display()))?;
    let path = parent.join(name);
    match std::fs::create_dir(&path) {
        Ok(()) => Ok(path),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Err(format!(
            "There is already something called “{name}” in {}.",
            crate::entry::tilde(parent)
        )),
        Err(err) => Err(format!("Couldn't make “{name}”: {err}")),
    }
}

/// Writes a new file; one that is already there is an error.
fn write_new(path: &Path, text: &str) -> std::io::Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(text.as_bytes())
}

/// Takes back what a failed make left in the folder it had just made.
fn undo(folder: &Path, err: String) -> String {
    let _ = std::fs::remove_dir_all(folder);
    err
}

/// `~/Documents/Projects/<name>/` with `notes.md` and `files/`.
fn make_project(home: &Path, name: &str) -> Result<PathBuf, String> {
    let name = check_name(name)?;
    let folder = create_new_folder(&projects(home), name)?;
    let filled = write_new(&folder.join("notes.md"), &format!("# {name}\n\n"))
        .and_then(|()| std::fs::create_dir(folder.join("files")));
    match filled {
        Ok(()) => Ok(folder),
        Err(err) => Err(undo(&folder, format!("Couldn't fill “{name}”: {err}"))),
    }
}

/// `~/code/<name>`: a git repo with a `README.md` and a `.gitignore`, both left untracked.
fn make_code_project(home: &Path, name: &str) -> Result<PathBuf, String> {
    make_code_project_with(home, name, "git")
}

/// [`make_code_project`], with the program that is run for `git init` given (for a test with none).
fn make_code_project_with(home: &Path, name: &str, git: &str) -> Result<PathBuf, String> {
    let name = check_name(name)?;
    let folder = create_new_folder(&code(home), name)?;
    if let Err(err) = git_init(git, &folder) {
        return Err(undo(&folder, err));
    }
    let filled = write_new(&folder.join("README.md"), &format!("# {name}\n"))
        .and_then(|()| write_new(&folder.join(".gitignore"), GITIGNORE));
    match filled {
        Ok(()) => Ok(folder),
        Err(err) => Err(undo(&folder, format!("Couldn't fill “{name}”: {err}"))),
    }
}

/// `git init` in `folder`: the program run directly with its arguments, never through a shell, and without any of
/// the `GIT_*` variables (`GIT_DIR`, `GIT_WORK_TREE`, `GIT_CEILING_DIRECTORIES`, …) that would point git somewhere
/// other than the folder.
fn git_init(git: &str, folder: &Path) -> Result<(), String> {
    git_init_with(git, folder, std::env::vars_os())
}

/// [`git_init`], given the environment the program is run in (the test gives it a `GIT_DIR`).
fn git_init_with(
    git: &str,
    folder: &Path,
    environment: impl IntoIterator<Item = (OsString, OsString)>,
) -> Result<(), String> {
    let mut command = Command::new(git);
    command
        .args(["init", "--quiet"])
        .current_dir(folder)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    for (name, value) in environment {
        if name.as_encoded_bytes().starts_with(b"GIT_") {
            command.env_remove(name);
        } else {
            command.env(name, value);
        }
    }
    let output = command
        .output()
        .map_err(|err| format!("Couldn't run git: {err}"))?;
    if output.status.success() {
        Ok(())
    } else {
        let said = String::from_utf8_lossy(&output.stderr);
        Err(format!("git init failed: {}", said.trim()))
    }
}

/// The dialog that asks for the name, makes the folder and opens it.
fn ask(win: &Window, kind: Kind) {
    let home = glib::home_dir();
    let dialog = gtk::Window::builder()
        .title(kind.title())
        .transient_for(&win.window)
        .modal(true)
        .resizable(false)
        .default_width(400)
        .build();
    dialog.add_css_class("new-project");
    dialog.add_css_class("files");
    if win.window.has_css_class("frost") {
        dialog.add_css_class("frost");
    }

    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    content.set_margin_top(18);
    content.set_margin_bottom(18);
    content.set_margin_start(18);
    content.set_margin_end(18);
    let heading = gtk::Label::builder()
        .label(kind.title())
        .xalign(0.0)
        .build();
    heading.add_css_class("heading");
    let where_to = gtk::Label::builder()
        .label(format!(
            "It will be made in {}",
            crate::entry::tilde(&kind.parent(&home))
        ))
        .xalign(0.0)
        .wrap(true)
        .build();
    where_to.add_css_class("dim-label");
    let field = gtk::Entry::builder()
        .placeholder_text("Name")
        .activates_default(true)
        .build();
    speak::name(&field, "Name");
    let problem = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .visible(false)
        .build();
    problem.add_css_class("error");
    let cancel = gtk::Button::with_label("Cancel");
    let create = gtk::Button::with_label("Create");
    create.add_css_class("suggested-action");
    create.set_sensitive(false);
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    buttons.append(&cancel);
    buttons.append(&create);
    content.append(&heading);
    content.append(&where_to);
    content.append(&field);
    content.append(&problem);
    content.append(&buttons);
    dialog.set_child(Some(&content));
    dialog.set_default_widget(Some(&create));

    // Create is there once the name is one.
    let (button, message) = (create.clone(), problem.clone());
    field.connect_changed(move |field| {
        button.set_sensitive(check_name(&field.text()).is_ok());
        message.set_visible(false);
    });
    let closing = dialog.downgrade();
    cancel.connect_clicked(move |_| {
        if let Some(dialog) = closing.upgrade() {
            dialog.close();
        }
    });
    let escape = gtk::EventControllerKey::new();
    let closing = dialog.downgrade();
    escape.connect_key_pressed(move |_, key, _, _| {
        if key == gdk::Key::Escape
            && let Some(dialog) = closing.upgrade()
        {
            dialog.close();
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    dialog.add_controller(escape);

    let (me, dialog_weak, field_weak, problem, button) = (
        win.me.clone(),
        dialog.downgrade(),
        field.downgrade(),
        problem.clone(),
        create.clone(),
    );
    create.connect_clicked(move |_| {
        let Some(field) = field_weak.upgrade() else {
            return;
        };
        let typed = field.text().to_string();
        if check_name(&typed).is_err() {
            return;
        }
        // Once, however often it is clicked: the work is done off the main thread.
        button.set_sensitive(false);
        field.set_sensitive(false);
        let (me, dialog, field, problem, button, home) = (
            me.clone(),
            dialog_weak.clone(),
            field.downgrade(),
            problem.clone(),
            button.clone(),
            glib::home_dir(),
        );
        glib::spawn_future_local(async move {
            let made = gio::spawn_blocking(move || kind.make(&home, &typed))
                .await
                .unwrap_or_else(|_| Err("Couldn't make it.".to_owned()));
            match made {
                Ok(folder) => {
                    if let Some(dialog) = dialog.upgrade() {
                        dialog.close();
                    }
                    if let Some(win) = me.upgrade() {
                        nav::go(&win, Location::Folder(folder), true);
                    }
                }
                Err(text) => {
                    problem.set_label(&text);
                    problem.set_visible(true);
                    button.set_sensitive(true);
                    if let Some(field) = field.upgrade() {
                        field.set_sensitive(true);
                        field.grab_focus();
                    }
                }
            }
        });
    });

    dialog.present();
    field.grab_focus();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A temporary home, removed when the test ends.
    struct Home(PathBuf);

    impl Home {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("autark-templates-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut found: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        found.sort();
        found
    }

    fn has_git() -> bool {
        Command::new("git")
            .arg("--version")
            .stdout(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    #[test]
    fn a_project_gets_notes_and_a_files_folder_in_projects() {
        let home = Home::new("project");
        let made = make_project(&home.0, "Garden shed").unwrap();
        assert_eq!(made, home.0.join("Documents/Projects/Garden shed"));
        assert_eq!(names(&made), ["files", "notes.md"]);
        assert!(made.join("files").is_dir());
        assert_eq!(
            std::fs::read_to_string(made.join("notes.md")).unwrap(),
            "# Garden shed\n\n"
        );
    }

    #[test]
    fn the_folders_that_are_missing_are_made_and_the_ones_there_are_kept() {
        let home = Home::new("para");
        // Nothing at all: Documents and Projects are made.
        make_project(&home.0, "one").unwrap();
        assert!(home.0.join("Documents/Projects/one").is_dir());
        // Projects and what is in it stay as they were.
        std::fs::write(home.0.join("Documents/Projects/keep.txt"), "mine").unwrap();
        std::fs::create_dir(home.0.join("Documents/Areas")).unwrap();
        make_project(&home.0, "two").unwrap();
        assert_eq!(
            names(&home.0.join("Documents/Projects")),
            ["keep.txt", "one", "two"]
        );
        assert_eq!(names(&home.0.join("Documents")), ["Areas", "Projects"]);
    }

    #[test]
    fn a_name_that_is_taken_is_refused_and_what_is_there_is_left_alone() {
        let home = Home::new("taken");
        let made = make_project(&home.0, "plan").unwrap();
        std::fs::write(made.join("notes.md"), "my own notes").unwrap();
        let err = make_project(&home.0, "plan").unwrap_err();
        assert!(err.contains("already"), "{err}");
        assert_eq!(
            std::fs::read_to_string(made.join("notes.md")).unwrap(),
            "my own notes"
        );
        assert_eq!(names(&made), ["files", "notes.md"]);
        // A file or a link of that name counts, a dangling link too.
        let projects = home.0.join("Documents/Projects");
        std::fs::write(projects.join("a-file"), "x").unwrap();
        std::os::unix::fs::symlink("/nowhere/at/all", projects.join("a-link")).unwrap();
        assert!(make_project(&home.0, "a-file").is_err());
        assert!(make_project(&home.0, "a-link").is_err());
        assert!(!Path::new("/nowhere").exists());
        assert_eq!(
            std::fs::read_to_string(projects.join("a-file")).unwrap(),
            "x"
        );
    }

    #[test]
    fn names_that_are_not_one_folder_name_are_refused() {
        let home = Home::new("names");
        for bad in [
            "",
            "   ",
            "a/b",
            "../escape",
            ".",
            "..",
            ".hidden",
            "line\nbreak",
            "tab\there",
            "right\u{202e}to-left",
            "zero\u{200b}width",
            "\u{feff}bom",
            &"x".repeat(300),
        ] {
            assert!(check_name(bad).is_err(), "{bad:?}");
            assert!(make_project(&home.0, bad).is_err(), "{bad:?}");
            assert!(make_code_project(&home.0, bad).is_err(), "{bad:?}");
        }
        // Nothing was made for any of them.
        assert!(!home.0.join("Documents").exists());
        assert!(!home.0.join("code").exists());
        // Spaces around a name are dropped, everything else is allowed.
        assert_eq!(check_name("  ünï cödé 🎉 "), Ok("ünï cödé 🎉"));
        assert_eq!(check_name("-rf"), Ok("-rf"));
    }

    #[test]
    fn a_code_project_is_a_repo_with_two_untracked_files() {
        if !has_git() {
            eprintln!("skipped: git is not installed");
            return;
        }
        let home = Home::new("code");
        let made = make_code_project(&home.0, "demo").unwrap();
        assert_eq!(made, home.0.join("code/demo"));
        assert_eq!(names(&made), [".git", ".gitignore", "README.md"]);
        assert_eq!(
            std::fs::read_to_string(made.join("README.md")).unwrap(),
            "# demo\n"
        );
        let status = Command::new("git")
            .arg("-C")
            .arg(&made)
            .args(["status", "--porcelain"])
            .output()
            .unwrap();
        assert!(status.status.success());
        assert_eq!(
            String::from_utf8_lossy(&status.stdout),
            "?? .gitignore\n?? README.md\n"
        );
    }

    #[test]
    fn git_variables_in_the_environment_do_not_move_the_repo() {
        if !has_git() {
            eprintln!("skipped: git is not installed");
            return;
        }
        let home = Home::new("git-env");
        let elsewhere = home.0.join("elsewhere");
        let folder = home.0.join("folder");
        std::fs::create_dir_all(&folder).unwrap();
        let environment: Vec<(OsString, OsString)> = std::env::vars_os()
            .chain([
                ("GIT_DIR".into(), elsewhere.clone().into_os_string()),
                ("GIT_WORK_TREE".into(), elsewhere.clone().into_os_string()),
                ("GIT_CEILING_DIRECTORIES".into(), "/".into()),
            ])
            .collect();
        git_init_with("git", &folder, environment).unwrap();
        assert!(folder.join(".git").is_dir());
        assert!(!elsewhere.exists());
    }

    #[test]
    fn a_code_project_name_that_is_taken_is_refused_and_untouched() {
        if !has_git() {
            eprintln!("skipped: git is not installed");
            return;
        }
        let home = Home::new("code-taken");
        std::fs::create_dir_all(home.0.join("code/demo")).unwrap();
        std::fs::write(home.0.join("code/demo/work.rs"), "fn main() {}").unwrap();
        assert!(make_code_project(&home.0, "demo").is_err());
        assert_eq!(names(&home.0.join("code/demo")), ["work.rs"]);
        // An existing repo is not initialised again either.
        let repo = make_code_project(&home.0, "again").unwrap();
        std::fs::write(repo.join("README.md"), "edited").unwrap();
        assert!(make_code_project(&home.0, "again").is_err());
        assert_eq!(
            std::fs::read_to_string(repo.join("README.md")).unwrap(),
            "edited"
        );
    }

    #[test]
    fn a_failed_git_leaves_no_folder_behind() {
        let home = Home::new("no-git");
        let err = make_code_project_with(&home.0, "demo", "no-such-program-for-git").unwrap_err();
        assert!(err.contains("git"), "{err}");
        assert!(names(&home.0.join("code")).is_empty());
        // A git that fails does the same.
        let err = make_code_project_with(&home.0, "demo", "false").unwrap_err();
        assert!(err.contains("git init failed"), "{err}");
        assert!(names(&home.0.join("code")).is_empty());
    }

    #[test]
    fn a_code_folder_that_is_a_file_is_an_error_and_is_not_replaced() {
        let home = Home::new("code-file");
        std::fs::write(home.0.join("code"), "not a folder").unwrap();
        assert!(make_code_project(&home.0, "demo").is_err());
        assert_eq!(
            std::fs::read_to_string(home.0.join("code")).unwrap(),
            "not a folder"
        );
    }

    #[test]
    fn the_gitignore_keeps_build_output_and_secrets_out() {
        for line in ["/target/", "node_modules/", ".env"] {
            assert!(GITIGNORE.lines().any(|found| found == line), "{line}");
        }
    }
}

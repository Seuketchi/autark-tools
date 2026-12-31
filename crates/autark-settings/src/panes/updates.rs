//! Software Updates: the versions, the security watch's report, and the buttons: check what `autark-pkg upgrade` would
//! change (a dry run), install it, and run the security watch now. Checking and installing are root's, so they go through
//! the helper with your password (see `privileged.rs`); installing is only offered after a check has worked, and the
//! helper runs only `autark-pkg` from its own recipes folder, never one a user can write to. The security report is
//! `autark-cve-watch`'s, which compares the installed versions with the NVD's advisories; running it needs no root.

use std::path::PathBuf;
use std::process::Command;
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;

use crate::{privileged, ui};

mod check;
mod picture;

use check::Found;
use picture::{Picture, State};

pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("Software Updates", None));
    let status = ui::note("");
    status.add_css_class("error");
    status.set_wrap(true);
    status.set_visible(false);

    let picture = Picture::new();
    column.append(&picture.frame);

    // Packages: check, then install what the check found.
    let check = ui::button("Check for updates", |_| {});
    check.set_widget_name("updates:check");
    let install = ui::button("Install updates", |_| {});
    install.set_widget_name("updates:install");
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.append(&check);
    buttons.append(&install);
    let packages = ui::group();
    packages.append(&ui::row(
        "Packages",
        Some("Check shows what would change; nothing is installed until you press Install"),
        &buttons,
    ));
    column.append(&ui::section("Updates", None, &packages));
    // What an install said.
    let output = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .selectable(true)
        .visible(false)
        .build();
    output.add_css_class("value");
    output.add_css_class("mono");
    column.append(&output);
    let age = ui::note("");
    age.set_visible(false);
    column.append(&age);
    let listed = gtk::Box::new(gtk::Orientation::Vertical, 10);
    listed.set_visible(false);
    column.append(&listed);

    let view = Rc::new(View {
        picture,
        check,
        install,
        listed,
        age,
        output,
        status: status.clone(),
    });
    match kept() {
        Some(said) => view.found(&said),
        None => view.show(State::Unchecked),
    }
    view.check.connect_clicked({
        let view = view.clone();
        move |_| check_now(&view)
    });
    view.install.connect_clicked({
        let view = view.clone();
        move |_| install_now(&view)
    });

    let watch = gtk::Box::new(gtk::Orientation::Vertical, 0);
    fill_watch(&watch, &status);
    column.append(&watch);
    column.append(&ui::section("This system", None, &this_system()));
    ui::status_at_top(&column, &status);
    page.upcast()
}

/// What the check and the install change on the page.
struct View {
    picture: Rc<Picture>,
    check: gtk::Button,
    install: gtk::Button,
    /// What would change, and the check's other lines.
    listed: gtk::Box,
    age: gtk::Label,
    output: gtk::Label,
    status: gtk::Label,
}

impl View {
    /// The picture and the buttons, for `state`: installing is only offered for what a check has listed.
    fn show(&self, state: State) {
        self.picture.show(state);
        self.check
            .set_sensitive(!matches!(state, State::Checking | State::Installing(_)));
        let offered = matches!(state, State::Waiting(_) | State::Failed(_));
        self.install.set_sensitive(offered);
        if offered || matches!(state, State::Installing(_)) {
            self.install.add_css_class("suggested");
        } else {
            self.install.remove_css_class("suggested");
        }
    }

    /// Lists what a check found, and says when its recipes are from.
    fn found(&self, said: &Found) {
        list(&self.listed, said);
        match recipes_changed() {
            Some(when) => {
                self.age.set_label(&format!("Compared with the package recipes on this computer, last changed {when}. Newer versions come with newer recipes."));
                self.age.set_visible(true);
            }
            None => self.age.set_visible(false),
        }
        self.show(match said.changes.len() {
            0 => State::Fine,
            count => State::Waiting(count),
        });
    }
}

fn check_now(view: &Rc<View>) {
    let before = view.picture.state();
    view.show(State::Checking);
    view.output.set_visible(false);
    let after = view.clone();
    // The helper's failure shows in `status`; the buttons must come back either way.
    privileged::run(
        view.check.root().and_downcast::<gtk::Window>().as_ref(),
        "check for updates",
        vec!["pkg-check".to_owned()],
        None,
        move |outcome| match outcome {
            Ok(text) => {
                check::keep(&kept_file(), &text);
                after.status.set_visible(false);
                after.found(&check::found(&text));
            }
            Err(error) => {
                after.show(before);
                after.status.set_label(&error);
                after.status.set_visible(true);
            }
        },
    );
}

fn install_now(view: &Rc<View>) {
    let (State::Waiting(count) | State::Failed(count)) = view.picture.state() else {
        return;
    };
    view.show(State::Installing(count));
    view.output.set_visible(false);
    let after = view.clone();
    privileged::run(
        view.install.root().and_downcast::<gtk::Window>().as_ref(),
        "install updates",
        vec!["pkg-upgrade".to_owned()],
        None,
        move |outcome| match outcome {
            Ok(text) => {
                check::keep(&kept_file(), "nothing to upgrade");
                after.status.set_visible(false);
                after.listed.set_visible(false);
                after.output.set_label(text.trim());
                after.output.set_visible(!text.trim().is_empty());
                after.show(State::Done(count));
            }
            Err(error) => {
                // Cancelled at the password: nothing was tried.
                after.show(if error == "Cancelled." {
                    State::Waiting(count)
                } else {
                    State::Failed(count)
                });
                after.status.set_label(&error);
                after.status.set_visible(true);
            }
        },
    );
}

/// "What would change", a row to a package, and under it what else the check said.
fn list(listed: &gtk::Box, said: &Found) {
    ui::clear(listed);
    if !said.changes.is_empty() {
        let group = ui::group();
        for change in &said.changes {
            let versions = ui::value(&change.versions);
            versions.add_css_class("mono");
            let row = ui::row(&change.name, None, &versions);
            row.set_widget_name(&format!("updates:change:{}", change.name));
            group.append(&row);
        }
        let count = gtk::Label::new(Some(&match said.changes.len() {
            1 => "1 package".to_owned(),
            count => format!("{count} packages"),
        }));
        listed.append(&ui::section("What would change", Some(&count), &group));
    }
    for line in &said.notes {
        let note = ui::note(line);
        note.set_selectable(true);
        listed.append(&note);
    }
    listed.set_visible(listed.first_child().is_some());
}

fn this_system() -> gtk::Box {
    let system = ui::group();
    let release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    let field = |key: &str| {
        release
            .lines()
            .find_map(|line| {
                line.strip_prefix(&format!("{key}="))
                    .map(|value| value.trim_matches('"').to_owned())
            })
            .unwrap_or_default()
    };
    system.append(&ui::row(
        "Autark",
        None,
        &ui::value(format!("{} {}", field("PRETTY_NAME"), field("VERSION_ID")).trim()),
    ));
    let kernel = Command::new("uname")
        .arg("-r")
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .unwrap_or_default();
    system.append(&ui::row("Kernel", None, &ui::value(&kernel)));
    system
}

fn fill_watch(watch: &gtk::Box, status: &gtk::Label) {
    ui::clear(watch);
    let report = std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
        .join(".local/state/autark-cve-watch/report.txt");
    let group = ui::group();
    let now = ui::button("Check now", {
        let (watch, status) = (watch.clone(), status.clone());
        move |button| {
            button.set_sensitive(false);
            button.set_label("Checking…");
            let (watch, status) = (watch.clone(), status.clone());
            glib::spawn_future_local(async move {
                let outcome = gtk::gio::spawn_blocking(|| {
                    Command::new("systemctl")
                        .args(["--user", "start", "autark-cve-watch.service"])
                        .output()
                })
                .await;
                match outcome {
                    Ok(Ok(output)) if output.status.success() => status.set_visible(false),
                    Ok(Ok(output)) => {
                        status.set_label(&format!(
                            "The security watch didn't run: {}",
                            String::from_utf8_lossy(&output.stderr).trim()
                        ));
                        status.set_visible(true);
                    }
                    _ => {
                        status.set_label("Couldn't start the security watch.");
                        status.set_visible(true);
                    }
                }
                fill_watch(&watch, &status);
            });
        }
    });
    match std::fs::read_to_string(&report) {
        Ok(text) => {
            let mut lines = text.lines();
            let header = lines.next().unwrap_or("").replace("autark-cve-watch ", "");
            group.append(&ui::row(
                "Last checked",
                Some("Weekly, and when you press Check now"),
                &row_end(&header, &now),
            ));
            for line in lines.filter(|line| !line.trim().is_empty()) {
                if let Some((name, version, summary)) = row(line) {
                    group.append(&ui::row(
                        &format!("{name} {version}"),
                        None,
                        &ui::value(&summary),
                    ));
                }
            }
        }
        Err(_) => group.append(&ui::row("Security watch", Some("It hasn't run yet"), &now)),
    }
    let aside = gtk::Label::new(Some("A count isn't a sign something is wrong"));
    watch.append(&ui::section("Security watch", Some(&aside), &group));
}

/// When the recipes were last changed, as a date: updates are only as new as they are.
fn recipes_changed() -> Option<String> {
    let newest = std::fs::read_dir(RECIPES)
        .ok()?
        .flatten()
        .filter_map(|entry| entry.metadata().ok()?.modified().ok())
        .max()?;
    let seconds = newest.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    glib::DateTime::from_unix_local(seconds as i64)
        .ok()?
        .format("%-d %B %Y")
        .ok()
        .map(Into::into)
}

/// Where the root helper reads the recipes from.
const RECIPES: &str = "/usr/src/autark/scripts/pkg";
/// Where autark-pkg keeps the list of what is installed.
const INSTALLED: &str = "/var/lib/autark/pkg";

fn row_end(text: &str, button: &gtk::Button) -> gtk::Box {
    let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    line.append(&ui::value(text));
    line.append(button);
    line
}

/// "openssl     4.0.1       24 CVEs, 14 high/critical   CVE-… [why it matters]" as name, version and a short summary.
fn row(line: &str) -> Option<(String, String, String)> {
    let mut words = line.split_whitespace();
    let (name, version) = (words.next()?.to_owned(), words.next()?.to_owned());
    let rest: Vec<&str> = words.collect();
    let rest = rest.join(" ");
    let counts = rest.split("   ").next().unwrap_or(&rest);
    let counts = counts.split(" CVE-").next().unwrap_or(counts).trim();
    let counts = counts.split(" [").next().unwrap_or(counts).trim();
    Some((name, version, counts.replace("1 CVEs", "1 CVE")))
}

fn kept_file() -> PathBuf {
    check::file(&PathBuf::from(std::env::var_os("HOME").unwrap_or_default()))
}

/// The last check, while the recipes and what is installed are as it read them.
fn kept() -> Option<Found> {
    check::kept(&kept_file(), &[RECIPES.into(), INSTALLED.into()])
}

/// How many updates the last check found, for System's door. `None` if it isn't known.
pub(super) fn waiting() -> Option<usize> {
    kept().map(|said| said.changes.len())
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gtk::prelude::*;

    use super::super::system::find;
    use super::build;
    use crate::privileged::{self, Failure};
    use crate::ui::tests::settle;

    fn widget<T: IsA<gtk::Widget>>(page: &gtk::Widget, name: &str) -> T {
        find(page, name)
            .unwrap_or_else(|| panic!("no {name}"))
            .downcast::<T>()
            .expect("its kind")
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn a_check_counts_what_would_change_and_the_picture_follows_the_install() {
        gtk::init().expect("a display");
        let fails = Rc::new(Cell::new(true));
        privileged::fake_helper({
            let fails = fails.clone();
            move |args, _| match args[0].as_str() {
                "pkg-check" => Ok("to upgrade: zlib 1.3.1-1 → 1.3.2-1".to_owned()),
                _ if fails.get() => Err(Failure::Other("zlib didn't build".to_owned())),
                _ => Ok(String::new()),
            }
        });
        let page = build();
        let title = || {
            widget::<gtk::Label>(&page, "updates:title")
                .label()
                .to_string()
        };
        let install = widget::<gtk::Button>(&page, "updates:install");
        widget::<gtk::Button>(&page, "updates:check").emit_clicked();
        privileged::answer_prompt(Some("made-up"));
        settle(100);
        assert_eq!(title(), "1 update");
        assert!(find(&page, "updates:change:zlib").is_some());
        assert!(install.is_sensitive());

        install.emit_clicked();
        settle(200);
        assert_eq!(title(), "The updates weren't installed");
        assert!(install.is_sensitive(), "to try again");
        assert_eq!(super::waiting(), Some(1));

        fails.set(false);
        install.emit_clicked();
        settle(200);
        assert_eq!(title(), "Done.");
        let said = widget::<gtk::Label>(&page, "updates:subtitle");
        assert_eq!(said.label(), "1 package is new.");
        assert_eq!(super::waiting(), Some(0));
    }
}

//! The question a copy or move asks when the name is already taken: both files side by side with their sizes and
//! dates, one answer for this one or for all that are left, and for two folders a Merge besides Replace.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use gtk::prelude::*;
use gtk::{gdk, glib};

use crate::entry::{self, Entry};
use crate::ops::Clash;
use crate::speak;
use crate::window::Window;

/// What it says about one side: "1.2 MB · Today 14:32", or for a folder "3 items · 16 Oct 2026".
pub fn facts(path: &Path) -> String {
    let Some(entry) = Entry::read(path) else {
        return String::new();
    };
    let what = if entry.is_dir {
        match entry.children() {
            Some(1) => "1 item".to_owned(),
            Some(n) => format!("{} items", entry::count(n)),
            None => "Folder".to_owned(),
        }
    } else {
        entry::size(entry.size)
    };
    [what, entry::date(entry.modified)]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

/// Which of the two is the newer, when the times tell: ("", "Newer") for a new one that is.
fn which_is_newer(
    old: Option<SystemTime>,
    new: Option<SystemTime>,
) -> (&'static str, &'static str) {
    match (old, new) {
        (Some(old), Some(new)) if new > old => ("", " · Newer"),
        (Some(old), Some(new)) if old > new => (" · Newer", ""),
        _ => ("", ""),
    }
}

/// Whether Merge is offered: a folder meeting a folder (a link to one doesn't count).
fn can_merge(from: &Path, to: &Path) -> bool {
    let folder = |path: &Path| {
        path.symlink_metadata()
            .is_ok_and(|metadata| metadata.is_dir())
    };
    folder(from) && folder(to)
}

/// Writes the answer down, and says which names are still to be asked about. With "apply to all" the rest get the
/// same answer, except that Merge is only given to a folder meeting a folder: a folder and a file of one name would
/// have the old one go to the Trash, which is for the user to say.
fn record(
    chosen: &mut Vec<(PathBuf, Clash)>,
    asked: PathBuf,
    rest: Vec<PathBuf>,
    clash: Clash,
    all: bool,
    mergeable: impl Fn(&Path) -> bool,
) -> Vec<PathBuf> {
    chosen.push((asked, clash));
    if !all {
        return rest;
    }
    let (covered, left): (Vec<_>, Vec<_>) = rest
        .into_iter()
        .partition(|path| clash != Clash::Merge || mergeable(path));
    chosen.extend(covered.into_iter().map(|path| (path, clash)));
    left
}

type GoOn = Box<dyn FnOnce(&Window, Vec<(PathBuf, Clash)>)>;

/// Asks about each of `taken` in turn (the sources whose name `into` already has), then goes on with an answer for
/// every one. Cancel, or closing the question, stops the whole operation: `go_on` is never called.
pub fn ask(
    win: &Window,
    into: &Path,
    taken: Vec<PathBuf>,
    moving: bool,
    go_on: impl FnOnce(&Window, Vec<(PathBuf, Clash)>) + 'static,
) {
    next(
        win,
        into.to_owned(),
        taken,
        Vec::new(),
        moving,
        Box::new(go_on),
    );
}

fn next(
    win: &Window,
    into: PathBuf,
    mut queue: Vec<PathBuf>,
    chosen: Vec<(PathBuf, Clash)>,
    moving: bool,
    go_on: GoOn,
) {
    if queue.is_empty() {
        go_on(win, chosen);
        return;
    }
    let source = queue.remove(0);
    let me = win.me.clone();
    let (shown_into, shown_source) = (into.clone(), source.clone());
    show(
        win,
        &shown_into,
        &shown_source,
        queue.len(),
        moving,
        move |clash, all| {
            let Some(this) = me.upgrade() else { return };
            let mut chosen = chosen;
            let mergeable =
                |path: &Path| can_merge(path, &into.join(path.file_name().unwrap_or_default()));
            let queue = record(&mut chosen, source, queue, clash, all, mergeable);
            // With nothing left to ask, `next` goes on with the answers.
            next(&this, into, queue, chosen, moving, go_on);
        },
    );
}

/// One question: `later` is how many more are waiting behind it. `answer` is called with the choice and whether it
/// is for all of them; it isn't called when the question is cancelled.
pub(crate) fn show(
    win: &Window,
    into: &Path,
    source: &Path,
    later: usize,
    moving: bool,
    answer: impl FnOnce(Clash, bool) + 'static,
) {
    let name = source.file_name().unwrap_or_default();
    let existing = into.join(name);
    let shown = name.to_string_lossy();
    let merge = can_merge(source, &existing);

    let dialog = gtk::Window::builder()
        .title("Already exists")
        .transient_for(&win.window)
        .modal(true)
        .resizable(false)
        .default_width(440)
        .build();
    dialog.add_css_class("files");
    if win.window.has_css_class("frost") {
        dialog.add_css_class("frost");
    }
    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    for set in [
        gtk::Widget::set_margin_top,
        gtk::Widget::set_margin_bottom,
        gtk::Widget::set_margin_start,
        gtk::Widget::set_margin_end,
    ] {
        set(content.upcast_ref(), 18);
    }
    let heading = gtk::Label::builder()
        .label(format!("“{shown}” already exists in this folder."))
        .xalign(0.0)
        .wrap(true)
        .build();
    heading.add_css_class("heading");
    content.append(&heading);

    let (old, new) = (
        std::fs::metadata(&existing).and_then(|m| m.modified()).ok(),
        std::fs::metadata(source).and_then(|m| m.modified()).ok(),
    );
    let (old_note, new_note) = which_is_newer(old, new);
    let side = |title: &str, path: &Path, note: &str| {
        let row = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let title = gtk::Label::builder().label(title).xalign(0.0).build();
        let facts = gtk::Label::builder()
            .label(format!("{}{note}", facts(path)))
            .xalign(0.0)
            .wrap(true)
            .build();
        facts.add_css_class("dim-label");
        row.append(&title);
        row.append(&facts);
        row
    };
    content.append(&side("Already here", &existing, old_note));
    content.append(&side(
        if moving { "Moving" } else { "Copying" },
        source,
        new_note,
    ));

    let all = gtk::CheckButton::with_label(&if later == 1 {
        "Do this for the 1 other as well".to_owned()
    } else {
        format!("Do this for the {later} others as well")
    });
    all.set_tooltip_text(Some(
        "A folder and a file with the same name are still asked about when you choose Merge.",
    ));
    all.set_visible(later > 0);
    content.append(&all);

    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    buttons.set_halign(gtk::Align::End);
    let make = |label: &str| gtk::Button::with_label(label);
    let (cancel, skip, both, join, replace) = (
        make("Cancel"),
        make("Skip"),
        make("Keep Both"),
        make("Merge"),
        make("Replace"),
    );
    join.set_visible(merge);
    join.set_tooltip_text(Some(
        "Put what is in the folder into the one already there. A file with the same name is replaced.",
    ));
    replace.set_tooltip_text(Some("The old one goes to the Trash."));
    // Spoken after the button's name, so "Skip" and "Replace" say which file they are about.
    let (verb, gerund) = if moving { ("move", "moving") } else { ("copy", "copying") };
    speak::describe(&cancel, &format!("Stop {gerund} “{shown}”"));
    speak::describe(
        &skip,
        &format!("Leave the one already here, and don’t {verb} “{shown}”"),
    );
    speak::describe(
        &both,
        &format!("Keep the one already here and put “{shown}” beside it under another name"),
    );
    speak::describe(
        &join,
        "Put what is in the folder into the one already there. A file with the same name is replaced.",
    );
    speak::describe(
        &replace,
        &format!("Put “{shown}” in place of the one already here. The old one goes to the Trash."),
    );
    both.add_css_class("suggested-action");
    for button in [&cancel, &skip, &both, &join, &replace] {
        buttons.append(button);
    }
    content.append(&buttons);
    dialog.set_child(Some(&content));
    dialog.set_default_widget(Some(&both));

    let answer = std::rc::Rc::new(std::cell::RefCell::new(Some(answer)));
    for (button, clash) in [
        (&skip, Clash::Skip),
        (&both, Clash::KeepBoth),
        (&join, Clash::Merge),
        (&replace, Clash::Replace),
    ] {
        let (answer, all, dialog) = (answer.clone(), all.clone(), dialog.downgrade());
        button.connect_clicked(move |_| {
            let answer = answer.borrow_mut().take();
            let everyone = all.is_visible() && all.is_active();
            if let Some(dialog) = dialog.upgrade() {
                dialog.close();
            }
            if let Some(answer) = answer {
                answer(clash, everyone);
            }
        });
    }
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
    dialog.present();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("autark-clash-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_file_is_described_by_its_size_and_a_folder_by_what_it_holds() {
        let dir = scratch("facts");
        std::fs::write(dir.join("a.txt"), vec![0u8; 2500]).unwrap();
        std::fs::create_dir(dir.join("d")).unwrap();
        std::fs::write(dir.join("d/one"), "").unwrap();
        std::fs::write(dir.join("d/two"), "").unwrap();
        let file = facts(&dir.join("a.txt"));
        assert!(file.starts_with("2 KB · "), "{file}");
        assert!(file.len() > "2 KB · ".len(), "it has a date: {file}");
        assert!(facts(&dir.join("d")).starts_with("2 items · "));
        assert_eq!(facts(&dir.join("gone")), "");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_newer_one_is_marked_and_equal_ones_are_not() {
        let early = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(100));
        let late = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(200));
        assert_eq!(which_is_newer(early, late), ("", " · Newer"));
        assert_eq!(which_is_newer(late, early), (" · Newer", ""));
        assert_eq!(which_is_newer(late, late), ("", ""));
        assert_eq!(which_is_newer(None, late), ("", ""));
    }

    #[test]
    fn merge_is_for_two_folders_only() {
        let dir = scratch("merge-kinds");
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::create_dir_all(dir.join("b")).unwrap();
        std::fs::write(dir.join("f"), "").unwrap();
        std::os::unix::fs::symlink(dir.join("b"), dir.join("link")).unwrap();
        assert!(can_merge(&dir.join("a"), &dir.join("b")));
        assert!(!can_merge(&dir.join("a"), &dir.join("f")));
        assert!(!can_merge(&dir.join("f"), &dir.join("a")));
        assert!(
            !can_merge(&dir.join("a"), &dir.join("link")),
            "a link is not a folder here"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_answer_for_all_covers_the_rest_and_ends_the_questions() {
        let rest = vec![PathBuf::from("/b"), PathBuf::from("/c")];
        let mut chosen = Vec::new();
        let left = record(
            &mut chosen,
            "/a".into(),
            rest.clone(),
            Clash::Skip,
            false,
            |_| false,
        );
        assert_eq!(left, rest);
        assert_eq!(chosen, [("/a".into(), Clash::Skip)]);
        let left = record(
            &mut chosen,
            "/b".into(),
            rest[1..].to_vec(),
            Clash::Replace,
            true,
            |_| false,
        );
        assert!(left.is_empty());
        assert_eq!(
            chosen,
            [
                ("/a".into(), Clash::Skip),
                ("/b".into(), Clash::Replace),
                ("/c".into(), Clash::Replace)
            ]
        );
        // The last one asked ends it, whatever the box says.
        let mut chosen = Vec::new();
        assert!(
            record(
                &mut chosen,
                "/z".into(),
                Vec::new(),
                Clash::KeepBoth,
                false,
                |_| false
            )
            .is_empty()
        );
    }

    #[test]
    fn merge_for_all_leaves_a_folder_meeting_a_file_to_be_asked() {
        let rest = vec![
            PathBuf::from("/folder"),
            PathBuf::from("/file"),
            PathBuf::from("/other"),
        ];
        let mut chosen = Vec::new();
        let left = record(
            &mut chosen,
            "/first".into(),
            rest,
            Clash::Merge,
            true,
            |path| path != Path::new("/file"),
        );
        assert_eq!(
            left,
            [PathBuf::from("/file")],
            "only that one is still asked"
        );
        assert_eq!(
            chosen,
            [
                ("/first".into(), Clash::Merge),
                ("/folder".into(), Clash::Merge),
                ("/other".into(), Clash::Merge)
            ]
        );
    }
}

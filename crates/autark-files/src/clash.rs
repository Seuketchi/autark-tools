//! The question a copy or move asks when the name is already taken: both files side by side with their sizes and
//! dates, one answer for this one or for all that are left, and for two folders a Merge besides Replace.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

use gtk::prelude::*;

use crate::entry::{self, Entry};
use crate::ops::Clash;
use crate::window::Window;
use crate::{dialog, icons, speak};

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

    let heading = format!("“{shown}” already exists in this folder.");
    let question = dialog::sheet(win, &heading);
    // The window is named for what it is; the heading says which file.
    question.window.set_title(Some("Already exists"));
    speak::describe(&question.window, &heading);
    question.width(536);

    let modified = |path: &Path| std::fs::metadata(path).and_then(|m| m.modified()).ok();
    let (old_note, new_note) = which_is_newer(modified(&existing), modified(source));
    let both_sides = gtk::Box::new(gtk::Orientation::Horizontal, 16);
    both_sides.set_homogeneous(true);
    both_sides.append(&side(win, "Already here", &existing, !old_note.is_empty()));
    both_sides.append(&side(
        win,
        if moving { "Moving" } else { "Copying" },
        source,
        !new_note.is_empty(),
    ));
    question.add(&both_sides);

    let all = gtk::CheckButton::with_label(&if later == 1 {
        "Do this for the 1 other as well".to_owned()
    } else {
        format!("Do this for the {later} others as well")
    });
    all.set_tooltip_text(Some(
        "A folder and a file with the same name are still asked about when you choose Merge.",
    ));
    all.set_visible(later > 0);
    question.add(&all);

    let skip = question.button("Skip");
    let join = question.button("Merge");
    let replace = question.button("Replace");
    let both = question.button("Keep Both");
    join.set_visible(merge);
    join.set_tooltip_text(Some(
        "Put what is in the folder into the one already there. A file with the same name is replaced.",
    ));
    replace.set_tooltip_text(Some("The old one goes to the Trash."));
    // Spoken after the button's name, so "Skip" and "Replace" say which file they are about.
    let (verb, gerund) = if moving {
        ("move", "moving")
    } else {
        ("copy", "copying")
    };
    speak::describe(&question.cancel, &format!("Stop {gerund} “{shown}”"));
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
    question.window.set_default_widget(Some(&both));

    let answer = Rc::new(RefCell::new(Some(answer)));
    for (button, clash) in [
        (&skip, Clash::Skip),
        (&both, Clash::KeepBoth),
        (&join, Clash::Merge),
        (&replace, Clash::Replace),
    ] {
        let (answer, all, dialog) = (answer.clone(), all.clone(), question.window.downgrade());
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
    question.show(&both);
}

/// One side of the question: whose it is, what it looks like, its size and date, and "Newer" on the newer one.
fn side(win: &Window, title: &str, path: &Path, newer: bool) -> gtk::Box {
    let card = gtk::Box::new(gtk::Orientation::Vertical, 10);
    card.add_css_class("clash-side");
    let head = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    head.add_css_class("clash-head");
    let which = gtk::Label::builder()
        .label(title)
        .xalign(0.0)
        .hexpand(true)
        .build();
    which.add_css_class("clash-which");
    head.append(&which);
    if newer {
        card.add_css_class("newer");
        let pill = gtk::Label::new(Some("Newer"));
        pill.add_css_class("clash-newer");
        head.append(&pill);
    }
    card.append(&head);

    let look = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    look.set_size_request(212, 142);
    look.set_halign(gtk::Align::Center);
    if let Some(entry) = Entry::read(path) {
        // A folder is drawn narrower than a picture, as the design has it.
        let width = if entry.is_dir { 132 } else { 206 };
        let picture = icons::icon(&entry, width, 138, &win.app.thumbnails);
        picture.set_halign(gtk::Align::Center);
        picture.set_valign(gtk::Align::Center);
        picture.set_hexpand(true);
        look.append(&picture);
    }
    card.append(&look);

    let said = gtk::Label::builder()
        .label(facts(path))
        .xalign(0.0)
        .wrap(true)
        .max_width_chars(1)
        .build();
    said.add_css_class("clash-facts");
    card.append(&said);
    card
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialog::testing;
    use std::cell::RefCell;
    use std::rc::Rc;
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

    /// The buttons on screen, in order.
    fn buttons(question: &gtk::Window) -> Vec<String> {
        testing::all::<gtk::Button>(question)
            .into_iter()
            .filter(|button| button.is_mapped())
            .filter_map(|button| button.label().map(String::from))
            .collect()
    }

    #[test]
    #[ignore = "needs a display and a HOME and XDG_STATE_HOME in the temporary folder (tests/look/files.sh)"]
    fn a_taken_name_shows_both_and_marks_the_newer_one() {
        let win = testing::window();
        let home = gtk::glib::home_dir();
        let (from, into) = (home.join("from"), home.join("into"));
        for folder in [&from, &into] {
            std::fs::create_dir_all(folder.join("Photos")).unwrap();
            std::fs::write(folder.join("same.txt"), "x").unwrap();
        }
        let old = std::fs::File::options()
            .append(true)
            .open(into.join("same.txt"))
            .unwrap();
        old.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(100))
            .unwrap();
        let said = Rc::new(RefCell::new(Vec::new()));
        let ask = |name: &str, later: usize| {
            let said = said.clone();
            show(
                &win,
                &into,
                &from.join(name),
                later,
                false,
                move |clash, all| {
                    said.borrow_mut().push((clash, all));
                },
            );
            testing::spin();
            testing::question()
        };

        let question = ask("same.txt", 3);
        assert_eq!(question.title().as_deref(), Some("Already exists"));
        assert!(question.has_css_class("files-dialog"));
        let words = testing::words(&question);
        assert_eq!(words[0], "“same.txt” already exists in this folder.");
        assert_eq!(words.iter().filter(|word| *word == "Newer").count(), 1);
        assert!(words.iter().any(|word| word == "Already here"));
        assert!(words.iter().any(|word| word == "Copying"));
        let newer: Vec<gtk::Box> = testing::all::<gtk::Box>(&question)
            .into_iter()
            .filter(|side| side.has_css_class("newer"))
            .collect();
        assert_eq!(newer.len(), 1);
        assert!(testing::words(&newer[0]).contains(&"Copying".to_owned()));
        assert_eq!(
            buttons(&question),
            ["Cancel", "Skip", "Replace", "Keep Both"]
        );
        let unnamed = crate::speak::tree::unnamed(question.upcast_ref());
        assert!(unnamed.is_empty(), "{unnamed:#?}");
        testing::all::<gtk::CheckButton>(&question)[0].set_active(true);
        testing::enter(&question);
        testing::spin();
        assert_eq!(*said.borrow(), [(Clash::KeepBoth, true)]);

        let question = ask("Photos", 0);
        assert_eq!(
            buttons(&question),
            ["Cancel", "Skip", "Merge", "Replace", "Keep Both"]
        );
        testing::escape(&question);
        testing::spin();
        assert!(testing::asked().is_empty());
        let question = ask("Photos", 0);
        testing::button(&question, "Cancel").emit_clicked();
        testing::spin();
        assert_eq!(
            said.borrow().len(),
            1,
            "a cancelled question answers nothing"
        );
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

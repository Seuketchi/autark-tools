//! The bar over a selection: at the foot of the sheet while two or more items are picked (one is enough in the
//! Trash), with what is most often done to them. A folder offers Copy, Compress, File To… and Move to Trash; the
//! Inbox, where filing is the point, File To…, Move to Archive and Move to Trash; the Trash, Put Back and Delete
//! Immediately…. It only runs the window's own actions, and a window that picks has none of it.

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib, pango};

use crate::entry::{self, Entry};
use crate::menus::{self, Ctx, Section};
use crate::nav::{self, Location};
use crate::window::Window;
use crate::{filing, inbox, listing, page, progress, speak};

pub const ACTIONS: &[&str] = &[];
pub const RESERVED: &[&str] = &[];
pub const ACCELS: &[(&str, &[&str])] = &[];
pub const KEYS: &[(&str, &str)] = &[];

/// What a button of the bar does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Does {
    PutBack,
    DeleteNow,
    Copy,
    Compress,
    FileTo,
    Archive,
    Trash,
}

impl Does {
    /// In the order they stand in the bar.
    const ALL: [Self; 7] = [
        Self::PutBack,
        Self::DeleteNow,
        Self::Copy,
        Self::Compress,
        Self::FileTo,
        Self::Archive,
        Self::Trash,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::PutBack => "Put Back",
            Self::DeleteNow => "Delete Immediately…",
            Self::Copy => "Copy",
            Self::Compress => "Compress",
            Self::FileTo => "File To…",
            Self::Archive => "Move to Archive",
            Self::Trash => "Move to Trash",
        }
    }

    /// The window's action the button runs. File To… has none: it opens the filing menu.
    fn action(self) -> Option<&'static str> {
        match self {
            Self::PutBack => Some("win.put-back"),
            Self::DeleteNow => Some("win.delete"),
            Self::Copy => Some("win.copy"),
            Self::Compress => Some("win.compress"),
            Self::FileTo => None,
            Self::Archive => Some("win.move-to-archive"),
            Self::Trash => Some("win.trash"),
        }
    }
}

/// What the bar can offer at `location` with `picked` items selected; nothing means no bar. Whether there is
/// anywhere to file or archive them is the filing menu's to say. `inbox`: the folder shown is the Inbox.
/// `writable`: what is shown may be changed.
fn offers(location: &Location, inbox: bool, writable: bool, picked: u64) -> &'static [Does] {
    use Does::{Archive, Compress, Copy, DeleteNow, FileTo, PutBack, Trash};
    match location {
        Location::Trash if picked > 0 => &[PutBack, DeleteNow],
        _ if picked < 2 => &[],
        Location::Folder(_) | Location::Past { .. } if !writable => &[Copy],
        Location::Folder(_) if inbox => &[FileTo, Archive, Trash],
        Location::Folder(_) => &[Copy, Compress, FileTo, Trash],
        // Files from all over: nowhere to put an archive of them, and no one place to file them from.
        Location::Recents => &[Copy, Trash],
        Location::Past { .. } => &[Copy],
        Location::Trash | Location::Tidy | Location::Volume(_) => &[],
    }
}

/// The File To… menu for `selected`: what a right click on them would offer.
fn filing_menu(win: &Window, selected: &[Entry]) -> Option<gio::Menu> {
    let location = win.location.borrow().clone();
    let searching = !win.search.text().is_empty();
    // The filing menu answers for one section only: ahead of everything in the Inbox, with Edit elsewhere.
    let menu = [Section::First, Section::Edit]
        .into_iter()
        .find_map(|section| {
            let ctx = Ctx {
                section,
                location: location.clone(),
                selected: selected.to_vec(),
                searching,
            };
            filing::menu(win, &ctx)
        })?;
    (0..menu.n_items()).find_map(|at| menu.item_link(at, "submenu").and_downcast::<gio::Menu>())
}

struct Bar {
    root: gtk::Box,
    says: gtk::Label,
    buttons: [(Does, gtk::Button); 7],
}

impl Bar {
    fn new(win: &Window) -> Self {
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        root.add_css_class("selection-bar");
        root.set_halign(gtk::Align::Center);
        root.set_valign(gtk::Align::End);
        root.set_margin_bottom(20);
        root.set_visible(false);
        speak::group(&root, "Selection");
        let says = gtk::Label::builder()
            .ellipsize(pango::EllipsizeMode::Middle)
            .max_width_chars(28)
            .margin_end(8)
            .build();
        says.add_css_class("selection-says");
        root.append(&says);
        let buttons = Does::ALL.map(|does| {
            let button = gtk::Button::with_label(does.label());
            button.set_valign(gtk::Align::Center);
            // The keyboard stays with the files, where Delete and the arrows go on working.
            button.set_focus_on_click(false);
            button.set_action_name(does.action());
            match does {
                Does::PutBack => button.add_css_class("primary"),
                Does::DeleteNow => button.add_css_class("destructive"),
                Does::FileTo => {
                    let me = win.me.clone();
                    button.connect_clicked(move |button| {
                        let Some(win) = me.upgrade() else { return };
                        // Asked again, not kept from when the bar was drawn: the folders may have changed.
                        if let Some(menu) = filing_menu(&win, &win.selected()) {
                            let middle = f64::from(button.width()) / 2.0;
                            menus::popup(&win, &menu, button.upcast_ref(), middle, 0.0);
                        } else {
                            listing::say(&win, "There is no folder to file these into", None);
                        }
                    });
                }
                _ => {}
            }
            root.append(&button);
            (does, button)
        });
        Self {
            root,
            says,
            buttons,
        }
    }

    /// Shows what goes with the selection as it is now, or nothing.
    fn update(&self, win: &Window) {
        let location = win.location.borrow().clone();
        let inbox =
            matches!(&location, Location::Folder(path) if inbox::folder().as_ref() == Some(path));
        let offered = offers(
            &location,
            inbox,
            nav::allowed("trash", &location),
            win.selection.selection().size(),
        );
        if offered.is_empty() {
            self.root.set_visible(false);
            page::room(win, 0);
            progress::lift(win, 0);
            return;
        }
        let selected = win.selected();
        let (file_to, archive) = if offered.contains(&Does::FileTo) {
            filing::offers(&location, &selected)
        } else {
            (false, false)
        };
        self.says.set_label(&match selected.as_slice() {
            [one] => one.name.clone(),
            many => format!("{} items", entry::count(many.len())),
        });
        for (does, button) in &self.buttons {
            button.set_visible(
                offered.contains(does)
                    && match does {
                        Does::FileTo => file_to,
                        Does::Archive => archive,
                        _ => true,
                    },
            );
            if *does == Does::FileTo {
                if inbox {
                    button.add_css_class("primary");
                } else {
                    button.remove_css_class("primary");
                }
            }
        }
        self.root.set_visible(true);
        // The last rows can be scrolled out from under it, and the copy cards stand over it.
        let tall = self.root.measure(gtk::Orientation::Vertical, -1).1;
        page::room(win, tall);
        progress::lift(win, self.root.margin_bottom() + tall + 8);
    }
}

pub fn install(win: &Rc<Window>) {
    let bar = Rc::new(Bar::new(win));
    win.sheet.add_overlay(&bar.root);
    // Once the main loop is free, however many changes came in a row (Select All, a rubber band).
    let due = Rc::new(Cell::new(false));
    let me = win.me.clone();
    let soon = Rc::new(move || {
        if due.replace(true) {
            return;
        }
        let (me, bar, due) = (me.clone(), bar.clone(), due.clone());
        glib::idle_add_local_once(move || {
            due.set(false);
            if let Some(win) = me.upgrade() {
                bar.update(&win);
            }
        });
    });
    let changed = soon.clone();
    win.selection
        .connect_selection_changed(move |_, _, _| changed());
    win.selection
        .connect_items_changed(move |_, _, _, _| soon());
}

pub fn menu(_win: &Window, _ctx: &Ctx) -> Option<gio::Menu> {
    None
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;
    use crate::dialog::testing;
    use crate::views;

    #[test]
    fn what_the_bar_offers_goes_with_the_place() {
        use Does::{Archive, Compress, Copy, DeleteNow, FileTo, PutBack, Trash};
        let folder = Location::Folder(PathBuf::from("/somewhere"));
        assert_eq!(offers(&folder, false, true, 1), []);
        assert_eq!(
            offers(&folder, false, true, 2),
            [Copy, Compress, FileTo, Trash]
        );
        assert_eq!(offers(&folder, true, true, 3), [FileTo, Archive, Trash]);
        assert_eq!(offers(&Location::Trash, false, true, 0), []);
        assert_eq!(
            offers(&Location::Trash, false, true, 1),
            [PutBack, DeleteNow]
        );
        assert_eq!(offers(&Location::Recents, false, true, 2), [Copy, Trash]);
        assert_eq!(offers(&Location::Tidy, false, false, 2), []);
    }

    #[test]
    fn what_cannot_be_changed_is_not_offered_to_be() {
        let folder = Location::Folder(PathBuf::from("/somewhere"));
        for inbox in [false, true] {
            assert_eq!(offers(&folder, inbox, false, 2), [Does::Copy]);
        }
    }

    #[test]
    fn a_window_that_picks_has_no_bar() {
        assert!(
            !crate::features::PICK
                .iter()
                .any(|feature| feature.name == "selection")
        );
    }

    /// The bar, when it is up.
    fn bar(win: &Window) -> Option<gtk::Box> {
        testing::all::<gtk::Box>(&win.sheet)
            .into_iter()
            .find(|widget| widget.has_css_class("selection-bar") && widget.is_visible())
    }

    fn says(win: &Window) -> String {
        let bar = bar(win).expect("a bar");
        testing::all::<gtk::Label>(&bar)[0].label().into()
    }

    /// The labels of the bar's buttons, those shown.
    fn shown(win: &Window) -> Vec<String> {
        bar(win).map_or_else(Vec::new, |bar| {
            testing::all::<gtk::Button>(&bar)
                .into_iter()
                .filter(gtk::prelude::WidgetExt::is_visible)
                .filter_map(|button| button.label().map(String::from))
                .collect()
        })
    }

    fn press(win: &Window, label: &str) {
        testing::button(&bar(win).expect("a bar"), label).emit_clicked();
        testing::spin();
    }

    fn until(what: &str, done: impl Fn() -> bool) {
        for _ in 0..50 {
            if done() {
                return;
            }
            testing::spin();
        }
        panic!("{what} never happened");
    }

    /// Goes to `location` and picks the items called `names`, once they are listed.
    fn pick(win: &Window, location: Location, names: &[&str]) {
        nav::go(win, location, true);
        // The same folder again keeps its old rows until it has been read, and reading it drops what was picked.
        let listed = Rc::new(Cell::new(false));
        let set = listed.clone();
        crate::listing::when_listed(win, move |_| set.set(true));
        until("the rows", || listed.get());
        let at = |name: &str| {
            (0..win.selection.n_items()).find(|&at| {
                win.selection
                    .item(at)
                    .as_ref()
                    .and_then(views::entry_of)
                    .is_some_and(|entry| entry.name == name)
            })
        };
        until("the listing", || {
            names.iter().all(|name| at(name).is_some())
        });
        win.selection.unselect_all();
        for name in names {
            win.selection.select_item(at(name).expect("listed"), false);
        }
        testing::spin();
    }

    fn files(dir: &Path, names: &[&str]) {
        std::fs::create_dir_all(dir).unwrap();
        for name in names {
            std::fs::write(dir.join(name), name).unwrap();
        }
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME (tests/look/files.sh)"]
    fn a_folders_bar_copies_compresses_files_and_trashes_what_is_picked() {
        let win = testing::window();
        let home = glib::home_dir();
        std::fs::create_dir_all(home.join("Documents/Projects")).unwrap();
        let folder = home.join("bar-test");
        files(&folder, &["one.txt", "two.txt"]);
        let at = Location::Folder(folder.clone());

        pick(&win, at.clone(), &["one.txt"]);
        assert!(bar(&win).is_none(), "one item has no bar");
        pick(&win, at.clone(), &["one.txt", "two.txt"]);
        assert_eq!(says(&win), "2 items");
        assert_eq!(
            shown(&win),
            ["Copy", "Compress", "File To…", "Move to Trash"]
        );

        press(&win, "Copy");
        assert!(
            win.window
                .clipboard()
                .formats()
                .contains_type(gtk::gdk::FileList::static_type()),
            "the files are on the clipboard"
        );

        press(&win, "File To…");
        let menu = testing::all::<gtk::PopoverMenu>(&win.window)
            .into_iter()
            .find(|popover| popover.is_visible())
            .expect("the filing menu");
        assert!(testing::words(&menu).iter().any(|word| word == "Projects"));
        menu.popdown();

        press(&win, "Compress");
        until("an archive", || {
            std::fs::read_dir(&folder).unwrap().count() == 3
        });

        pick(&win, at, &["one.txt", "two.txt"]);
        press(&win, "Move to Trash");
        until("the move", || {
            !folder.join("one.txt").exists() && !folder.join("two.txt").exists()
        });
        until("the bar to go", || bar(&win).is_none());
    }

    /// The groups are read for the menu, on the click: a selection that changes reads none of them.
    #[test]
    #[ignore = "needs a display and a throwaway HOME (tests/look/files.sh)"]
    fn the_bar_offers_to_file_without_reading_the_groups() {
        use std::os::unix::fs::PermissionsExt;
        let win = testing::window();
        let home = glib::home_dir();
        let groups =
            ["Projects", "Areas", "Resources"].map(|name| home.join("Documents").join(name));
        let mode = |mode: u32| {
            for group in &groups {
                std::fs::set_permissions(group, std::fs::Permissions::from_mode(mode)).unwrap();
            }
        };
        for group in &groups {
            std::fs::create_dir_all(group).unwrap();
        }
        mode(0);
        let folder = home.join("bar-unread");
        files(&folder, &["one.txt", "two.txt"]);
        pick(&win, Location::Folder(folder), &["one.txt", "two.txt"]);
        assert_eq!(
            shown(&win),
            ["Copy", "Compress", "File To…", "Move to Trash"]
        );
        mode(0o700);
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME (tests/look/files.sh)"]
    fn the_trashs_bar_puts_back_and_asks_before_deleting() {
        let win = testing::window();
        let folder = glib::home_dir().join("bar-trash");
        files(&folder, &["binned.txt"]);
        assert!(glib::user_data_dir().starts_with("/tmp"));
        gio::File::for_path(folder.join("binned.txt"))
            .trash(gio::Cancellable::NONE)
            .unwrap();

        pick(&win, Location::Trash, &["binned.txt"]);
        assert_eq!(says(&win), "binned.txt");
        assert_eq!(shown(&win), ["Put Back", "Delete Immediately…"]);

        press(&win, "Delete Immediately…");
        let question = testing::question();
        testing::escape(&question);
        testing::spin();

        press(&win, "Put Back");
        until("it back", || folder.join("binned.txt").exists());
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME (tests/look/files.sh)"]
    fn the_inboxs_bar_archives_what_is_picked() {
        let win = testing::window();
        let inbox = inbox::folder().expect("a Downloads folder in that HOME");
        assert!(inbox.starts_with("/tmp"), "{}", inbox.display());
        std::fs::create_dir_all(glib::home_dir().join("Documents/Projects")).unwrap();
        files(&inbox, &["bar-a.txt", "bar-b.txt"]);

        pick(
            &win,
            Location::Folder(inbox.clone()),
            &["bar-a.txt", "bar-b.txt"],
        );
        assert_eq!(
            shown(&win),
            ["File To…", "Move to Archive", "Move to Trash"]
        );
        assert!(testing::button(&bar(&win).unwrap(), "File To…").has_css_class("primary"));
        press(&win, "Move to Archive");
        let archive = glib::home_dir().join("Documents/Archive/Downloads");
        until("the move", || {
            archive.join("bar-a.txt").exists() && archive.join("bar-b.txt").exists()
        });
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME (tests/look/files.sh)"]
    fn a_folder_that_cannot_be_written_to_offers_only_copy() {
        use std::os::unix::fs::PermissionsExt;
        let win = testing::window();
        let folder = glib::home_dir().join("bar-shut");
        files(&folder, &["one.txt", "two.txt"]);
        let mode = |mode| {
            std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap()
        };
        mode(0o555);
        pick(
            &win,
            Location::Folder(folder.clone()),
            &["one.txt", "two.txt"],
        );
        let offered = shown(&win);
        mode(0o755);
        assert_eq!(offered, ["Copy"]);
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME (tests/look/files.sh)"]
    fn the_last_rows_scroll_above_the_bar() {
        let win = testing::window();
        win.window.set_default_size(1100, 640);
        let folder = glib::home_dir().join("long-test");
        let names: Vec<String> = (0..80).map(|n| format!("f{n:03}.txt")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        files(&folder, &names);
        pick(
            &win,
            Location::Folder(folder.clone()),
            &["f000.txt", "f001.txt"],
        );
        for view in ["grid", "list"] {
            win.views.set_visible_child_name(view);
            testing::spin();
            assert!(
                bar(&win).is_some(),
                "{view}: {} picked",
                win.selection.selection().size()
            );
            let scroller = win
                .views
                .child_by_name(view)
                .and_downcast::<gtk::ScrolledWindow>()
                .unwrap();
            let end = scroller.vadjustment();
            // Twice: the view learns how tall it is as it gets there.
            for _ in 0..2 {
                end.set_value(end.upper());
                testing::spin();
            }
            let bar_top = bar(&win)
                .unwrap_or_else(|| {
                    panic!(
                        "{view} at the end: {} picked",
                        win.selection.selection().size()
                    )
                })
                .compute_bounds(&win.sheet)
                .unwrap()
                .y();
            let last =
                views::bounds(&win, win.selection.n_items() - 1).expect("the last on screen");
            assert!(
                last.y() + last.height() <= bar_top,
                "{view}: the last ends at {} and the bar begins at {bar_top}",
                last.y() + last.height()
            );
        }
    }
}

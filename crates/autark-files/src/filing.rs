//! Filing: File To… a Projects, Areas or Resources folder, and Move to Archive (FILES-15). Both go
//! through `edit::perform`, so they have the progress strip and Undo like any move, and
//! `code::guard` has its say before anything moves. Code repos are never offered: they stay where
//! they are.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};

use crate::code;
use crate::edit;
use crate::entry::Entry;
use crate::inbox;
use crate::listing;
use crate::menus::{Ctx, Section};
use crate::nav::Location;
use crate::ops::Op;
use crate::tidy;
use crate::window::Window;

pub const ACTIONS: &[&str] = &["file-to", "move-to-archive"];
pub const RESERVED: &[&str] = &[];
pub const ACCELS: &[(&str, &[&str])] = &[];
pub const KEYS: &[(&str, &str)] = &[];

/// The folders of `Documents` things are filed into, in menu order.
const GROUPS: [&str; 3] = ["Projects", "Areas", "Resources"];
/// Where finished things go, in a folder of the group's name.
const ARCHIVE: &str = "Archive";
/// What Inbox items are filed under in the Archive: the Inbox is Downloads on disk.
const INBOX: &str = "Downloads";
/// How many folders of a group the submenu lists, and how many entries of it are looked at to
/// find them: a group with thousands of entries must not slow the right click.
const MOST: usize = 30;
const LOOKED_AT: usize = 200;

pub fn install(win: &Rc<Window>) {
    win.add_path_action("file-to", file_to);
    win.add_action("move-to-archive", move_to_archive);
}

/// The PARA folders live in `~/Documents`.
fn root() -> PathBuf {
    glib::home_dir().join("Documents")
}

/// One of Projects, Areas or Resources, and the folders in it.
#[derive(Debug, PartialEq)]
struct Group {
    name: &'static str,
    path: PathBuf,
    /// `(name, path)`, by name, without hidden ones and without repos.
    folders: Vec<(String, PathBuf)>,
    /// There are more than the list holds: it was cut at `MOST`, or the group has more entries
    /// than were looked at.
    more: bool,
}

/// A code repo, or a linked worktree of one: filed nowhere, because it stays where it is.
fn is_repo(path: &Path) -> bool {
    path.join(".git").symlink_metadata().is_ok()
}

/// The groups of `root` that exist, with their folders.
fn groups(root: &Path) -> Vec<Group> {
    GROUPS
        .into_iter()
        .filter_map(|name| {
            let path = root.join(name);
            let rule = tidy::Rule::of(&path);
            let mut looked_at = std::fs::read_dir(&path).ok()?.filter_map(Result::ok);
            // What the folder's `.hidden` and the usual hiding rule keep out of sight stays out.
            let mut folders: Vec<(String, PathBuf)> = looked_at
                .by_ref()
                .take(LOOKED_AT)
                .filter_map(|entry| {
                    let name = entry.file_name().to_str()?.to_owned();
                    let path = entry.path();
                    let shown =
                        Entry::read(&path).is_some_and(|found| found.is_dir && !rule.hides(&found));
                    (shown && !is_repo(&path)).then_some((name, path))
                })
                .collect();
            let unseen = looked_at.next().is_some();
            folders.sort_by_key(|(name, _)| name.to_lowercase());
            let more = unseen || folders.len() > MOST;
            folders.truncate(MOST);
            Some(Group {
                name,
                path,
                folders,
                more,
            })
        })
        .collect()
}

/// The group (`Projects`…) `path` sits directly in, under `root`.
fn group_of(root: &Path, inbox: Option<&Path>, path: &Path) -> Option<&'static str> {
    let parent = path.parent()?;
    // Things in the Inbox are archived under the name the folder has on disk.
    if inbox == Some(parent) {
        return Some(INBOX);
    }
    if parent.parent()? != root {
        return None;
    }
    let name = parent.file_name()?.to_str()?;
    GROUPS.into_iter().find(|group| *group == name)
}

/// The folder Move to Archive puts `paths` in: `Archive/<their group>` under `root`. `None` when
/// any of them isn't a direct child of one group, they aren't all of the same one, or one is a
/// repo.
fn archive_folder(root: &Path, inbox: Option<&Path>, paths: &[PathBuf]) -> Option<PathBuf> {
    let group = group_of(root, inbox, paths.first()?)?;
    paths
        .iter()
        .all(|path| group_of(root, inbox, path) == Some(group) && !is_repo(path))
        .then(|| root.join(ARCHIVE).join(group))
}

/// Where a move to the archive ends up: the name numbered if the archive already has it.
#[cfg(test)]
fn archived_as(root: &Path, path: &Path) -> Option<PathBuf> {
    let into = archive_folder(root, None, std::slice::from_ref(&path.to_path_buf()))?;
    Some(autark_common::files::free_name_os(&into, path.file_name()?))
}

/// Whether File To… and Move to Archive go with `selected` in `location`, told from what is picked alone, at every
/// change of the selection: the groups are read for the menu, when it is asked for.
pub fn offers(location: &Location, selected: &[Entry]) -> (bool, bool) {
    if !matches!(location, Location::Folder(_)) || selected.iter().any(|entry| is_repo(&entry.path))
    {
        return (false, false);
    }
    let paths: Vec<PathBuf> = selected.iter().map(|entry| entry.path.clone()).collect();
    let root = root();
    let file_to = GROUPS
        .into_iter()
        .map(|name| root.join(name))
        .any(|group| group.is_dir() && !paths.iter().any(|path| group.starts_with(path)));
    let archive = archive_folder(&root, inbox::folder().as_deref(), &paths).is_some();
    (file_to, archive)
}

pub fn menu(_win: &Window, ctx: &Ctx) -> Option<gio::Menu> {
    build(ctx, &root(), inbox::folder().as_deref())
}

/// The File To… submenu and Move to Archive: in the Edit section, and ahead of everything in
/// the Inbox, where filing is the point.
fn build(ctx: &Ctx, root: &Path, inbox: Option<&Path>) -> Option<gio::Menu> {
    let in_inbox = inbox.is_some_and(|inbox| ctx.location == Location::Folder(inbox.to_path_buf()));
    let section = if in_inbox {
        Section::First
    } else {
        Section::Edit
    };
    if ctx.section != section
        || !matches!(ctx.location, Location::Folder(_))
        || ctx.selected.is_empty()
        || ctx.selected.iter().any(|entry| is_repo(&entry.path))
    {
        return None;
    }
    let paths: Vec<PathBuf> = ctx
        .selected
        .iter()
        .map(|entry| entry.path.clone())
        .collect();
    let section = gio::Menu::new();
    // Not where a thing is already (its own folder), nor into itself or anything under it.
    let offered = |folder: &Path| {
        !paths
            .iter()
            .any(|path| folder.starts_with(path) || path.parent() == Some(folder))
    };
    let groups: Vec<Group> = groups(root)
        .into_iter()
        .filter(|group| offered(&group.path) || group.folders.iter().any(|(_, f)| offered(f)))
        .collect();
    if !groups.is_empty() {
        let file_to = gio::Menu::new();
        for group in &groups {
            let folders: Vec<&(String, PathBuf)> = group
                .folders
                .iter()
                .filter(|(_, path)| offered(path))
                .collect();
            if folders.is_empty() && !group.more {
                if offered(&group.path) {
                    file_to.append_item(&target(group.name, &group.path));
                }
                continue;
            }
            let inside = gio::Menu::new();
            if offered(&group.path) {
                inside.append_item(&target(&format!("In {}", group.name), &group.path));
            }
            let list = gio::Menu::new();
            for (name, path) in folders {
                list.append_item(&target(name, path));
            }
            if group.more {
                // The rest are in the folder itself.
                let more = gio::MenuItem::new(Some("More…"), None);
                let folder = group.path.to_str().unwrap_or_default().to_variant();
                more.set_action_and_target_value(Some("win.go"), Some(&folder));
                list.append_item(&more);
            }
            inside.append_section(None, &list);
            file_to.append_submenu(Some(group.name), &inside);
        }
        section.append_submenu(Some("File To…"), &file_to);
    }
    if archive_folder(root, inbox, &paths).is_some() {
        section.append(Some("Move to Archive"), Some("win.move-to-archive"));
    }
    (section.n_items() > 0).then_some(section)
}

/// A menu item that files into `folder`.
fn target(label: &str, folder: &Path) -> gio::MenuItem {
    let item = gio::MenuItem::new(Some(label), None);
    let folder = folder.to_str().unwrap_or_default().to_variant();
    item.set_action_and_target_value(Some("win.file-to"), Some(&folder));
    item
}

/// File To…: the selection goes into `folder`.
fn file_to(win: &Window, folder: &str) {
    let folder = PathBuf::from(folder);
    let paths: Vec<PathBuf> = win.selected().into_iter().map(|entry| entry.path).collect();
    if paths.is_empty() || win.location.borrow().read_only() || !folder.is_dir() {
        return;
    }
    if paths.iter().any(|path| is_repo(path)) {
        listing::say(win, "A code repo stays where it is", None);
        return;
    }
    if let Some(path) = paths.iter().find(|path| folder.starts_with(path)) {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        listing::say(win, &format!("Can't file “{name}” into itself"), None);
        return;
    }
    let moving = paths.clone();
    code::guard(win, &moving, move |win| {
        edit::perform(win, Op::Move(paths, folder));
    });
}

/// Move to Archive: the selection goes to `Archive/<its group>`, its name numbered if taken.
fn move_to_archive(win: &Window) {
    let paths: Vec<PathBuf> = win.selected().into_iter().map(|entry| entry.path).collect();
    if win.location.borrow().read_only() {
        return;
    }
    let Some(into) = archive_folder(&root(), inbox::folder().as_deref(), &paths) else {
        listing::say(
            win,
            "Only things in Projects, Areas, Resources or the Inbox go to the Archive",
            None,
        );
        return;
    };
    let moving = paths.clone();
    // The Archive folder is made once the guard has let the move go on, so a cancel leaves none.
    code::guard(win, &moving, move |win| {
        if let Err(err) = std::fs::create_dir_all(&into) {
            listing::say(
                win,
                &format!("Couldn't make the Archive folder: {err}"),
                None,
            );
            return;
        }
        edit::perform_numbered(win, Op::Move(paths, into));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::Entry;

    /// A temporary Documents folder with the PARA folders, removed when the test ends.
    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("autark-filing-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            for folder in [
                "Projects/my-room",
                "Projects/website",
                "Projects/.hidden",
                "Areas/health",
                "Resources",
                "Archive/Projects",
            ] {
                std::fs::create_dir_all(dir.join(folder)).unwrap();
            }
            Self(dir)
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn labels(menu: &gio::Menu) -> Vec<String> {
        (0..menu.n_items())
            .filter_map(|n| {
                menu.item_attribute_value(n, "label", None)
                    .and_then(|label| label.get::<String>())
            })
            .collect()
    }

    fn ctx(root: &Path, selected: &[&str]) -> Ctx {
        Ctx {
            section: Section::Edit,
            location: Location::Folder(root.join("Projects")),
            selected: selected
                .iter()
                .map(|name| Entry::read(&root.join(name)).unwrap())
                .collect(),
            searching: false,
        }
    }

    #[test]
    fn the_folders_to_file_into_are_the_groups_that_exist_with_their_folders() {
        let temp = Temp::new("groups");
        std::fs::create_dir_all(temp.0.join("Areas/.git-less")).unwrap();
        std::fs::create_dir_all(temp.0.join("Projects/app/.git")).unwrap();
        let found = groups(&temp.0);
        let names: Vec<_> = found.iter().map(|group| group.name).collect();
        assert_eq!(names, ["Projects", "Areas", "Resources"]);
        let projects: Vec<_> = found[0]
            .folders
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        // Sorted, and neither the hidden one nor the repo.
        assert_eq!(projects, ["my-room", "website"]);
        assert!(found[2].folders.is_empty());
        // One that doesn't exist is left out.
        std::fs::remove_dir_all(temp.0.join("Areas")).unwrap();
        assert_eq!(groups(&temp.0).len(), 2);
    }

    #[test]
    fn archive_goes_to_the_same_group_and_only_from_a_group() {
        let temp = Temp::new("target");
        let root = &temp.0;
        let room = root.join("Projects/my-room");
        assert_eq!(
            archive_folder(root, None, std::slice::from_ref(&room)),
            Some(root.join("Archive/Projects"))
        );
        assert_eq!(
            archived_as(root, &room),
            Some(root.join("Archive/Projects/my-room"))
        );
        let health = root.join("Areas/health");
        assert_eq!(
            archived_as(root, &health),
            Some(root.join("Archive/Areas/health"))
        );
        // Not from the Archive, the group folder itself, deeper down or elsewhere.
        std::fs::create_dir_all(root.join("Projects/my-room/deep")).unwrap();
        for no in [
            root.join("Archive/Projects"),
            root.join("Projects"),
            root.join("Projects/my-room/deep"),
            root.join("elsewhere"),
        ] {
            assert_eq!(
                archive_folder(root, None, std::slice::from_ref(&no)),
                None,
                "{}",
                no.display()
            );
        }
        // Not from two groups at once.
        assert_eq!(archive_folder(root, None, &[room, health]), None);
        assert_eq!(archive_folder(root, None, &[]), None);
    }

    #[test]
    fn a_taken_name_in_the_archive_is_numbered() {
        let temp = Temp::new("clash");
        let root = &temp.0;
        std::fs::create_dir_all(root.join("Archive/Projects/my-room")).unwrap();
        let room = root.join("Projects/my-room");
        assert_eq!(
            archived_as(root, &room),
            Some(root.join("Archive/Projects/my-room 2"))
        );
        std::fs::create_dir_all(root.join("Archive/Projects/my-room 2")).unwrap();
        assert_eq!(
            archived_as(root, &room),
            Some(root.join("Archive/Projects/my-room 3"))
        );
    }

    #[test]
    fn a_repo_is_never_filed_or_archived() {
        let temp = Temp::new("repo");
        let root = &temp.0;
        std::fs::create_dir_all(root.join("Projects/app/.git")).unwrap();
        // A linked worktree has a .git file.
        std::fs::create_dir_all(root.join("Projects/tree")).unwrap();
        std::fs::write(root.join("Projects/tree/.git"), "gitdir: x").unwrap();
        for repo in ["Projects/app", "Projects/tree"] {
            assert_eq!(
                archive_folder(root, None, &[root.join(repo)]),
                None,
                "{repo}"
            );
            assert!(build(&ctx(root, &[repo]), root, None).is_none(), "{repo}");
        }
        // One repo among others keeps the lot from moving.
        assert!(
            build(
                &ctx(root, &["Projects/my-room", "Projects/app"]),
                root,
                None
            )
            .is_none()
        );
    }

    #[test]
    fn the_menu_offers_file_to_and_archive_in_the_edit_section() {
        let temp = Temp::new("menu");
        let root = &temp.0;
        let menu = build(&ctx(root, &["Projects/my-room"]), root, None).unwrap();
        assert_eq!(labels(&menu), ["File To…", "Move to Archive"]);
        // The submenu lists a group with folders as a submenu and one without as an item.
        let file_to = menu.item_link(0, "submenu").unwrap();
        let file_to = file_to.downcast::<gio::Menu>().unwrap();
        assert_eq!(labels(&file_to), ["Projects", "Areas", "Resources"]);
        // Projects is where my-room is, so it isn't offered "In Projects" nor my-room itself:
        // website is all that is left to file it into.
        let projects = file_to.item_link(0, "submenu").unwrap();
        let section = projects.item_link(0, "section").unwrap();
        let section = section.downcast::<gio::Menu>().unwrap();
        assert_eq!(labels(&section), ["website"]);

        // Something outside the groups can be filed but not archived.
        std::fs::write(root.join("notes.txt"), "x").unwrap();
        let mut loose = ctx(root, &[]);
        loose.selected = vec![Entry::read(&root.join("notes.txt")).unwrap()];
        assert_eq!(labels(&build(&loose, root, None).unwrap()), ["File To…"]);

        // Only the Edit section, and not in the Trash or with nothing selected.
        let mut other = ctx(root, &["Projects/my-room"]);
        other.section = Section::Pack;
        assert!(build(&other, root, None).is_none());
        let mut trash = ctx(root, &["Projects/my-room"]);
        trash.location = Location::Trash;
        assert!(build(&trash, root, None).is_none());
        assert!(build(&ctx(root, &[]), root, None).is_none());
    }

    /// The submenu of `group` in `file_to`, as `(label, action target)` pairs.
    fn listed(file_to: &gio::Menu, group: &str) -> Vec<(String, String)> {
        let at = labels(file_to)
            .iter()
            .position(|label| label == group)
            .unwrap();
        let inside = file_to.item_link(at as i32, "submenu").unwrap();
        let mut found = Vec::new();
        for n in 0..inside.n_items() {
            let items = inside
                .item_link(n, "section")
                .unwrap_or_else(|| inside.clone());
            for m in 0..items.n_items() {
                let label = items.item_attribute_value(m, "label", None);
                let target = items.item_attribute_value(m, "target", None);
                if let (Some(label), Some(target)) = (label, target) {
                    found.push((
                        label.get::<String>().unwrap(),
                        target.get::<String>().unwrap(),
                    ));
                }
            }
        }
        found
    }

    #[test]
    fn a_long_group_is_cut_and_more_goes_to_its_folder() {
        let temp = Temp::new("more");
        let root = &temp.0;
        for n in 0..(MOST + 5) {
            std::fs::create_dir_all(root.join(format!("Resources/r{n:03}"))).unwrap();
        }
        let found = groups(root);
        let resources = found
            .iter()
            .find(|group| group.name == "Resources")
            .unwrap();
        assert_eq!(resources.folders.len(), MOST);
        assert!(resources.more);
        assert!(
            !found
                .iter()
                .find(|group| group.name == "Projects")
                .unwrap()
                .more
        );

        let menu = build(&ctx(root, &["Projects/my-room"]), root, None).unwrap();
        let file_to = menu
            .item_link(0, "submenu")
            .unwrap()
            .downcast::<gio::Menu>()
            .unwrap();
        let items = listed(&file_to, "Resources");
        let more = items.last().unwrap();
        assert_eq!(
            more,
            &(
                "More…".to_owned(),
                root.join("Resources").to_str().unwrap().to_owned()
            )
        );
        // 1 for the group itself, the folders, and More….
        assert_eq!(items.len(), 1 + MOST + 1);
    }

    #[test]
    fn a_group_with_thousands_of_entries_is_only_partly_read() {
        let temp = Temp::new("many");
        let root = &temp.0;
        for n in 0..(LOOKED_AT + 50) {
            std::fs::create_dir_all(root.join(format!("Areas/a{n:04}"))).unwrap();
        }
        let found = groups(root);
        let areas = found.iter().find(|group| group.name == "Areas").unwrap();
        assert!(areas.more && areas.folders.len() <= MOST);
    }

    #[test]
    fn hidden_folders_and_names_in_dot_hidden_are_not_offered() {
        let temp = Temp::new("hidden");
        let root = &temp.0;
        std::fs::create_dir_all(root.join("Projects/target")).unwrap();
        // The fixture's dotfolder is called .hidden; the list of hidden names is a file.
        std::fs::remove_dir(root.join("Projects/.hidden")).unwrap();
        std::fs::create_dir_all(root.join("Projects/.secret")).unwrap();
        std::fs::write(root.join("Projects/.hidden"), "website\n").unwrap();
        let found = groups(root);
        let projects = found.iter().find(|group| group.name == "Projects").unwrap();
        let names: Vec<_> = projects
            .folders
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        // Not website (listed), target (a build folder) or .secret (a dotfolder).
        assert_eq!(names, ["my-room"]);
    }

    #[test]
    fn nothing_is_offered_into_the_selection_or_where_it_already_is() {
        let temp = Temp::new("into");
        let root = &temp.0;
        std::fs::create_dir_all(root.join("Resources/books")).unwrap();
        // The group folder itself selected: it and everything in it is out, Areas and the empty
        // Resources group stay.
        let mut selected = ctx(root, &["Projects"]);
        selected.location = Location::Folder(root.to_path_buf());
        let menu = build(&selected, root, None).unwrap();
        let file_to = menu
            .item_link(0, "submenu")
            .unwrap()
            .downcast::<gio::Menu>()
            .unwrap();
        assert_eq!(labels(&file_to), ["Areas", "Resources"]);
        // A thing in Resources isn't offered Resources itself, only its sibling folders.
        let menu = build(&ctx(root, &["Resources/books"]), root, None).unwrap();
        let file_to = menu
            .item_link(0, "submenu")
            .unwrap()
            .downcast::<gio::Menu>()
            .unwrap();
        assert_eq!(labels(&file_to), ["Projects", "Areas"]);
    }

    #[test]
    fn inbox_items_are_archived_under_downloads_and_filing_leads_the_inbox_menu() {
        let temp = Temp::new("inbox");
        let root = &temp.0;
        let inbox = root.join("Inbox-folder");
        std::fs::create_dir_all(&inbox).unwrap();
        std::fs::write(inbox.join("invoice.pdf"), "x").unwrap();
        let invoice = inbox.join("invoice.pdf");
        assert_eq!(
            archive_folder(root, Some(&inbox), std::slice::from_ref(&invoice)),
            Some(root.join("Archive/Downloads"))
        );
        let mut at_inbox = Ctx {
            section: Section::First,
            location: Location::Folder(inbox.clone()),
            selected: vec![Entry::read(&invoice).unwrap()],
            searching: false,
        };
        let menu = build(&at_inbox, root, Some(&inbox)).unwrap();
        assert_eq!(labels(&menu), ["File To…", "Move to Archive"]);
        // There it is the First section's, not the Edit section's.
        at_inbox.section = Section::Edit;
        assert!(build(&at_inbox, root, Some(&inbox)).is_none());
    }
}

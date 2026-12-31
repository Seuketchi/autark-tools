//! The sidebar: the folder's name with its menu, the folders with their counts, and the tags.

use std::cell::{OnceCell, RefCell};
use std::path::Path;
use std::rc::Rc;

use autark_common::kit;
use autark_common::theme::Palette;
use gtk::prelude::*;
use gtk::{gio, pango};

use super::frame::Page;
use super::{Notes, display};
use crate::colours;

/// The sign on a folder's tile (the search page's rows draw it too), and the one on All notes'.
pub(super) const FOLDER: &str = "M3 18L3 6.5A1.5 1.5 0 0 1 4.5 5L9 5L11.4 7.5L19.5 7.5A1.5 1.5 0 0 1 21 9L21 18\
     A1.5 1.5 0 0 1 19.5 19.5L4.5 19.5A1.5 1.5 0 0 1 3 18Z";
const ALL: &str = "M6.5 3.5H17.5A1.5 1.5 0 0 1 19 5V19A1.5 1.5 0 0 1 17.5 20.5H6.5A1.5 1.5 0 0 1 5 19V5\
     A1.5 1.5 0 0 1 6.5 3.5ZM8.5 8L15.5 8M8.5 12L15.5 12M8.5 16L12.5 16";
/// The longest the menu writes a folder's path, in characters.
const LONGEST: usize = 48;

/// The sidebar's widgets.
pub(super) struct State {
    pub(super) pane: gtk::Box,
    /// Frost's window buttons sit here, at the top of the full-height sidebar, as a Finder window has them.
    pub(super) head: gtk::Box,
    /// The folder's name, on the button that opens its menu.
    pub(super) vault_label: gtk::Label,
    vault: gtk::MenuButton,
    menu_wired: OnceCell<()>,
    pub(super) folders: gtk::Box,
    /// The tags and their heading, gone when there is none.
    tagged: gtk::Box,
    tags: gtk::FlowBox,
    /// What it was last built from, so a save that changes nothing in it leaves it be.
    shown: RefCell<Option<Key>>,
}

/// What the sidebar was built from: the folders with their counts, the tags, and which is picked.
#[derive(PartialEq)]
struct Key {
    entries: Vec<Entry>,
    tags: Vec<String>,
    folder: Option<String>,
    tag: Option<String>,
}

/// A row of the folders.
#[derive(Clone, PartialEq)]
struct Entry {
    /// The folder's path in the vault; none for All notes.
    folder: Option<String>,
    name: String,
    /// The folder's colour; none for All notes, which has its own.
    colour: Option<colours::Colour>,
    depth: usize,
    count: usize,
}

/// A label that takes the room it is given and asks for none: a long name is cut, and widens nothing.
fn cut(text: &str, at: pango::EllipsizeMode) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(at)
        .max_width_chars(1)
        .build()
}

impl State {
    pub(super) fn new() -> Self {
        let vault_label = cut("", pango::EllipsizeMode::Start);
        let chevron = gtk::Image::from_icon_name("pan-down-symbolic");
        let named = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        named.append(&vault_label);
        named.append(&chevron);
        let vault = gtk::MenuButton::builder().child(&named).build();
        vault.add_css_class("vault");
        vault.set_tooltip_text(Some("Folder of notes"));
        let folders = gtk::Box::new(gtk::Orientation::Vertical, 2);
        folders.add_css_class("folders");
        let heading = gtk::Label::builder().label("Tags").xalign(0.0).build();
        heading.add_css_class("heading");
        heading.add_css_class("tags-heading");
        let tags = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .column_spacing(6)
            .row_spacing(6)
            .homogeneous(false)
            .max_children_per_line(100)
            .build();
        tags.add_css_class("tags");
        let tagged = gtk::Box::new(gtk::Orientation::Vertical, 0);
        tagged.append(&heading);
        tagged.append(&tags);
        let sidebar_content = gtk::Box::new(gtk::Orientation::Vertical, 2);
        sidebar_content.append(&vault);
        sidebar_content.append(&folders);
        sidebar_content.append(&tagged);
        let sidebar_scroller = gtk::ScrolledWindow::builder()
            // Never a scrollbar, and unlike `Never` the width of what is inside is not the sidebar's.
            .hscrollbar_policy(gtk::PolicyType::External)
            .vexpand(true)
            .child(&sidebar_content)
            .build();
        let pane = gtk::Box::new(gtk::Orientation::Vertical, 0);
        pane.add_css_class("sidebar");
        pane.add_css_class("app-sidebar");
        pane.set_size_request(210, -1);
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        head.add_css_class("sidebar-head");
        head.set_visible(false);
        pane.append(&gtk::WindowHandle::builder().child(&head).build());
        pane.append(&sidebar_scroller);
        Self {
            pane,
            head,
            vault_label,
            vault,
            menu_wired: OnceCell::new(),
            folders,
            tagged,
            tags,
            shown: RefCell::default(),
        }
    }
}

/// The menu under the folder's name: the folder that is open, ticked, and the way to another.
fn model(root: &Path, keys: Option<&str>) -> gio::Menu {
    let mut name = display(root);
    let long = name.chars().count();
    if long > LONGEST {
        let end: String = name.chars().skip(long - LONGEST + 1).collect();
        name = format!("…{end}");
    }
    let menu = gio::Menu::new();
    let here = gio::Menu::new();
    // In a menu's words an underscore marks a key; a folder's name may hold one.
    here.append(Some(&name.replace('_', "__")), Some("win.this-folder"));
    menu.append_section(None, &here);
    let other = gio::Menu::new();
    let open = gio::MenuItem::new(Some("Open a folder of notes…"), Some("win.open-vault"));
    if let Some(keys) = keys {
        open.set_attribute_value("accel", Some(&keys.to_variant()));
    }
    other.append_item(&open);
    menu.append_section(None, &other);
    menu
}

impl Notes {
    /// Gives the folder's name its menu, made anew each time it opens.
    fn connect_vault_menu(self: &Rc<Self>) {
        // Ticked: it is the folder open. Picking it shows all of it.
        let here = gio::SimpleAction::new_stateful("this-folder", None, &true.to_variant());
        let weak = Rc::downgrade(self);
        here.connect_activate(move |_, _| {
            if let Some(notes) = weak.upgrade() {
                notes.go(Page::Home);
            }
        });
        self.window.add_action(&here);
        let weak = Rc::downgrade(self);
        self.sidebar.vault.set_create_popup_func(move |button| {
            let Some(notes) = weak.upgrade() else { return };
            let keys = notes
                .window
                .application()
                .and_then(|app| app.accels_for_action("win.open-vault").into_iter().next());
            let model = model(&notes.root(), keys.as_deref());
            let popover = gtk::PopoverMenu::from_model(Some(&model));
            popover.add_css_class("note-menu");
            popover.add_css_class("vault-menu");
            popover.set_has_arrow(false);
            popover.set_halign(gtk::Align::Start);
            popover.set_offset(2, 4);
            button.set_popover(Some(&popover));
        });
    }

    pub(super) fn refresh_sidebar(self: &Rc<Self>) {
        self.sidebar
            .menu_wired
            .get_or_init(|| self.connect_vault_menu());
        let vault = self.vault.borrow();
        let current = self.folder.borrow().clone();
        let mut entries = vec![Entry {
            folder: None,
            name: "All notes".to_owned(),
            colour: None,
            depth: 0,
            count: vault.notes.len(),
        }];
        for folder in &vault.folders {
            entries.push(Entry {
                folder: Some(folder.clone()),
                name: folder.rsplit('/').next().unwrap_or(folder).to_owned(),
                colour: Some(colours::of(&vault.folders, folder)),
                depth: folder.matches('/').count(),
                count: vault
                    .notes
                    .iter()
                    .filter(|note| &note.folder == folder)
                    .count(),
            });
        }
        let tags: Vec<String> = vault.tags().into_iter().map(|(name, _)| name).collect();
        drop(vault);
        let key = Key {
            entries: entries.clone(),
            tags: tags.clone(),
            folder: current.clone(),
            tag: self.tag.borrow().clone(),
        };
        if self.sidebar.shown.borrow().as_ref() == Some(&key) {
            return;
        }
        self.sidebar.shown.replace(Some(key));
        while let Some(child) = self.sidebar.folders.first_child() {
            self.sidebar.folders.remove(&child);
        }
        for entry in entries {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            row.set_margin_start(entry.depth as i32 * 14);
            let glyph = if entry.folder.is_some() { FOLDER } else { ALL };
            let colour: fn(&Palette) -> &str = match entry.colour {
                Some(colour) => colour.system(),
                None => |palette| &palette.sys_indigo,
            };
            let tile = kit::tile(20, colour, glyph);
            tile.set_valign(gtk::Align::Center);
            let label = cut(&entry.name, pango::EllipsizeMode::End);
            let count = gtk::Label::new(Some(&entry.count.to_string()));
            count.add_css_class("count");
            row.append(&tile);
            row.append(&label);
            row.append(&count);
            let button = gtk::Button::builder().child(&row).build();
            button.add_css_class("folder");
            let notes_in = if entry.count == 1 { "note" } else { "notes" };
            button.update_property(&[
                gtk::accessible::Property::Label(&entry.name),
                gtk::accessible::Property::Description(&format!("{} {notes_in}", entry.count)),
            ]);
            if entry.folder == current && self.tag.borrow().is_none() {
                button.add_css_class("current");
            }
            let weak = Rc::downgrade(self);
            let folder = entry.folder;
            button.connect_clicked(move |_| {
                let Some(notes) = weak.upgrade() else { return };
                notes.go(folder.clone().map_or(Page::Home, Page::Folder));
            });
            self.sidebar.folders.append(&button);
        }

        self.sidebar.tagged.set_visible(!tags.is_empty());
        self.sidebar.tags.remove_all();
        let tag = self.tag.borrow().clone();
        for name in tags {
            let words = gtk::Label::builder()
                .label(format!("#{name}"))
                .ellipsize(pango::EllipsizeMode::End)
                .max_width_chars(20)
                .build();
            let button = gtk::Button::builder().child(&words).build();
            button.add_css_class("tag");
            if tag
                .as_ref()
                .is_some_and(|tag| tag.eq_ignore_ascii_case(&name))
            {
                button.add_css_class("current");
            }
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                let Some(notes) = weak.upgrade() else { return };
                let same = notes
                    .tag
                    .borrow()
                    .as_ref()
                    .is_some_and(|tag| tag.eq_ignore_ascii_case(&name));
                notes.go(if same {
                    Page::Home
                } else {
                    Page::Tag(name.clone())
                });
            });
            self.sidebar.tags.append(&button);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use gtk::glib;

    use super::super::testing::{app, notes, settle, vault};
    use super::*;

    const NOTES: &[(&str, &str)] = &[
        ("Garden/Beds.md", "beds #soil"),
        ("Garden/Seeds/Bag.md", "bag"),
        ("Trips/Boat.md", "boat"),
        ("Loose.md", "loose"),
    ];

    fn window(name: &str, held: &[(&str, &str)]) -> Rc<Notes> {
        let notes = notes(&app(), &vault(name, held));
        notes.window.present();
        pump();
        notes
    }

    fn pump() {
        let until = Instant::now() + Duration::from_millis(200);
        while Instant::now() < until {
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(1));
        }
        settle();
    }

    /// Every widget of the type under this one.
    fn widgets<T: IsA<gtk::Widget>>(under: &impl IsA<gtk::Widget>) -> Vec<T> {
        let mut found = Vec::new();
        let mut next = under.as_ref().first_child();
        while let Some(widget) = next {
            found.extend(widget.downcast_ref::<T>().cloned());
            found.extend(widgets::<T>(&widget));
            next = widget.next_sibling();
        }
        found
    }

    /// Each folder row's name, count and indent.
    fn rows(notes: &Notes) -> Vec<(String, String, i32)> {
        widgets::<gtk::Button>(&notes.sidebar.folders)
            .into_iter()
            .map(|row| {
                let words = widgets::<gtk::Label>(&row);
                let indent = row.child().unwrap().margin_start();
                (words[0].text().into(), words[1].text().into(), indent)
            })
            .collect()
    }

    fn tag(notes: &Notes, words: &str) -> gtk::Button {
        widgets::<gtk::Button>(&notes.sidebar.tags)
            .into_iter()
            .find(|button| {
                widgets::<gtk::Label>(button)
                    .iter()
                    .any(|label| label.text() == words)
            })
            .expect("the tag")
    }

    fn child(notes: &Notes) -> String {
        notes.stack.visible_child_name().unwrap().into()
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn each_folder_counts_its_own_notes_and_those_inside_another_are_indented() {
        let notes = window("sidebar-counts", NOTES);
        let row = |name: &str, count: &str, indent| (name.to_owned(), count.to_owned(), indent);
        assert_eq!(
            rows(&notes),
            [
                row("All notes", "4", 0),
                row("Garden", "1", 0),
                row("Seeds", "1", 14),
                row("Trips", "1", 0),
            ]
        );
        notes.window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn picking_the_current_tag_again_clears_it() {
        let notes = window("sidebar-tag", NOTES);
        tag(&notes, "#soil").emit_clicked();
        settle();
        assert_eq!(notes.tag.borrow().as_deref(), Some("soil"));
        assert!(tag(&notes, "#soil").has_css_class("current"));
        tag(&notes, "#soil").emit_clicked();
        settle();
        assert!(notes.tag.borrow().is_none());
        assert_eq!(child(&notes), "home");
        notes.window.destroy();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn long_folder_and_vault_names_do_not_widen_the_sidebar() {
        // What the sidebar and the window come to, for a vault, a folder and a tag of these names.
        let widths = |vault: &str, folder: &str, tag: &str| {
            let path = format!("{folder}/Note.md");
            let notes = window(vault, &[(&path, &format!("#{tag}"))]);
            let drawn = notes.sidebar.pane.compute_bounds(&notes.window).unwrap();
            let widths = (drawn.width().round() as i32, notes.window.width());
            notes.window.destroy();
            widths
        };
        let folder = "a folder with a very long name indeed, far past what fits ".repeat(3);
        assert_eq!(
            widths(
                &format!("sidebar-{}", "long-".repeat(20)),
                &folder,
                &"unbrokentagword".repeat(8)
            ),
            widths("sidebar-short", "Garden", "soil")
        );
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn the_folders_menu_ticks_the_open_one_and_offers_another() {
        let notes = window("sidebar-menu", NOTES);
        let menu = model(Path::new("/tmp/my_notes"), Some("<Control><Shift>o"));
        let text = |section: i32, name: &str| {
            menu.item_link(section, "section")
                .and_then(|items| items.item_attribute_value(0, name, None))
                .and_then(|value| value.str().map(str::to_owned))
        };
        assert_eq!(text(0, "label").as_deref(), Some("/tmp/my__notes"));
        assert_eq!(text(0, "action").as_deref(), Some("win.this-folder"));
        assert_eq!(text(1, "action").as_deref(), Some("win.open-vault"));
        assert_eq!(text(1, "accel").as_deref(), Some("<Control><Shift>o"));
        // Picking the folder that is open shows all of it, and leaves it ticked.
        notes.go(Page::Folder("Trips".into()));
        ActionGroupExt::activate_action(&notes.window, "this-folder", None);
        settle();
        assert_eq!(child(&notes), "home");
        let ticked = ActionGroupExt::action_state(&notes.window, "this-folder");
        assert_eq!(ticked.and_then(|state| state.get::<bool>()), Some(true));
        notes.window.destroy();
    }
}

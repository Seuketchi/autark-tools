//! The frame of the window: where each part goes, the two header rows, the look's layout, and which page shows.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use autark_common::kit;
use autark_common::theme::{self, Design};
use gtk::prelude::*;
use gtk::{glib, pango};

use super::{Notes, folder_page, graph_page, home, menu, open, search};
use crate::switcher::Pick;

/// What the window can show.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Page {
    Home,
    Folder(String),
    Tag(String),
    Note,
    Graph,
    Search(String),
    Reading,
    Welcome,
    CannotOpen,
}

/// The header row's widgets and the list's pane.
pub(super) struct State {
    /// The page shown. One that is not built yet is never recorded: what was there before stays.
    page: RefCell<Page>,
    list_pane: gtk::Box,
    /// The header over the list: the search field and New.
    search_box: gtk::Box,
    /// The header over the rest: the page's title or the note's path, the tools and the view switch.
    toolbar: gtk::Box,
    /// The window buttons, in the toolbar under Linen and the sidebar's top row under Frost.
    controls: gtk::WindowControls,
    /// The view switch, gone with the search field while the first run asks its one thing.
    views: gtk::Box,
    bare: Cell<bool>,
    /// What sits in the header rows beside the path: stretched to their height in Linen, centred at its own in Frost.
    header_items: Vec<gtk::Widget>,
    /// As wide as the window's content, to tell when half a screen is all it has.
    gauge: gtk::DrawingArea,
    pub(super) search: gtk::SearchEntry,
    pub(super) path: gtk::Label,
    title: gtk::Label,
    checklist: gtk::Button,
    pub(super) link: gtk::Button,
    pub(super) more: gtk::MenuButton,
    pub(super) note_view: gtk::ToggleButton,
    graph_view: gtk::ToggleButton,
}

impl State {
    /// Whether the page is the note's (or the empty one), with the list beside it.
    pub(super) fn beside_note(&self) -> bool {
        *self.page.borrow() == Page::Note
    }
}

/// What the frame places. Each is built by its own module.
pub(super) struct Parts<'a> {
    pub(super) sidebar: &'a gtk::Box,
    pub(super) list: &'a gtk::ScrolledWindow,
    pub(super) tabs: &'a gtk::Widget,
    pub(super) alert: &'a gtk::Revealer,
    pub(super) find: &'a gtk::Revealer,
    pub(super) editor: &'a gtk::Widget,
    pub(super) foot: &'a gtk::Box,
    pub(super) stack: &'a gtk::Stack,
    pub(super) switcher: &'a gtk::Widget,
}

/// Puts the parts in `window`: the sidebar, and beside it one header row over one sheet of the list and the pages.
pub(super) fn place(window: &gtk::ApplicationWindow, parts: Parts) -> State {
    let search = gtk::SearchEntry::builder()
        .placeholder_text("Search all notes")
        .hexpand(true)
        // It fills what the list's width leaves it, and asks for no more.
        .max_width_chars(1)
        .build();
    search.add_css_class("app-search");
    let new = gtk::Button::from_icon_name("list-add-symbolic");
    new.set_tooltip_text(Some("New note (Ctrl+N)"));
    new.add_css_class("new");
    new.add_css_class("primary");
    new.set_action_name(Some("win.new-note"));
    name(&new, "New note");
    let search_box = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    search_box.add_css_class("list-header");
    search_box.add_css_class("app-header");
    // The field inside fills it; the header's spare room is the toolbar's.
    search_box.set_hexpand(false);
    search_box.append(&search);
    search_box.append(&new);

    let path = gtk::Label::builder()
        .xalign(0.0)
        .ellipsize(pango::EllipsizeMode::Start)
        .build();
    path.add_css_class("path");
    let title = gtk::Label::builder()
        .xalign(0.0)
        .ellipsize(pango::EllipsizeMode::End)
        .visible(false)
        .build();
    title.add_css_class("page-title");
    // Takes the room between + and the tools, whichever of the two it says, or neither.
    let names = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    names.set_hexpand(true);
    names.append(&path);
    names.append(&title);
    let checklist = gtk::Button::builder().child(&ticks()).build();
    checklist.set_tooltip_text(Some("Checklist"));
    checklist.add_css_class("tool");
    name(&checklist, "Checklist");
    let link = gtk::Button::with_label("[[ ]]");
    link.set_tooltip_text(Some("Insert link"));
    link.add_css_class("tool");
    link.add_css_class("link-tool");
    name(&link, "Insert link");
    let more = gtk::MenuButton::new();
    more.set_icon_name("view-more-horizontal-symbolic");
    more.set_tooltip_text(Some("More"));
    more.add_css_class("tool");
    name(&more, "More");
    let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    toolbar.add_css_class("toolbar");
    toolbar.add_css_class("app-header");
    toolbar.set_hexpand(true);
    toolbar.append(&names);
    toolbar.append(&checklist);
    toolbar.append(&link);
    toolbar.append(&more);
    let note_view = gtk::ToggleButton::builder()
        .label("Note")
        .active(true)
        .build();
    let graph_view = gtk::ToggleButton::builder()
        .label("Graph")
        .group(&note_view)
        .build();
    let views = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    views.add_css_class("views");
    views.add_css_class("app-segmented");
    views.append(&note_view);
    views.append(&graph_view);
    toolbar.append(&views);
    let controls = autark_common::chrome::controls(true);
    let header = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    header.append(&search_box);
    header.append(&toolbar);

    let note_page = gtk::Box::new(gtk::Orientation::Vertical, 0);
    note_page.append(parts.find);
    note_page.append(parts.editor);
    note_page.append(parts.foot);
    parts.stack.add_named(&note_page, Some("note"));

    let list_pane = gtk::Box::new(gtk::Orientation::Vertical, 0);
    list_pane.add_css_class("list-pane");
    list_pane.append(parts.list);
    let main = gtk::Box::new(gtk::Orientation::Vertical, 0);
    main.add_css_class("main");
    main.set_hexpand(true);
    main.append(parts.tabs);
    main.append(parts.alert);
    main.append(parts.stack);
    // The list and the note meet as one sheet under the header, which is on the window's glass.
    let sheet = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    sheet.add_css_class("app-sheet");
    sheet.set_overflow(gtk::Overflow::Hidden);
    sheet.set_vexpand(true);
    sheet.append(&list_pane);
    sheet.append(&main);
    let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
    column.set_hexpand(true);
    column.append(&gtk::WindowHandle::builder().child(&header).build());
    column.append(&sheet);

    let root_box = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    root_box.append(parts.sidebar);
    root_box.append(&column);
    let gauge = gtk::DrawingArea::new();
    gauge.set_can_target(false);
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&root_box));
    overlay.add_overlay(&gauge);
    overlay.add_overlay(parts.switcher);
    window.set_child(Some(&overlay));
    fit(
        parts.sidebar,
        &list_pane,
        &search_box,
        parts.editor,
        window.default_width(),
    );

    let header_items: Vec<gtk::Widget> = vec![
        search.clone().upcast(),
        new.clone().upcast(),
        checklist.clone().upcast(),
        link.clone().upcast(),
        more.clone().upcast(),
        views.clone().upcast(),
    ];
    State {
        page: RefCell::new(Page::Note),
        list_pane,
        search_box,
        toolbar,
        controls,
        header_items,
        gauge,
        search,
        path,
        title,
        checklist,
        link,
        more,
        note_view,
        graph_view,
        views,
        bare: Cell::new(false),
    }
}

/// Gives `widget`, which shows a sign and no words, its name for a screen reader.
fn name(widget: &impl IsA<gtk::Accessible>, name: &str) {
    widget.update_property(&[gtk::accessible::Property::Label(name)]);
}

/// Sets the columns' widths, and the note's side room, for a window `width` wide.
fn fit(
    sidebar: &gtk::Box,
    list_pane: &gtk::Box,
    search_box: &gtk::Box,
    note: &impl IsA<gtk::Widget>,
    width: i32,
) {
    if narrow(width) {
        note.add_css_class("narrow");
    } else {
        note.remove_css_class("narrow");
    }
    let (side, list) = widths(width);
    sidebar.set_size_request(side, -1);
    list_pane.set_size_request(list, -1);
    search_box.set_size_request(list, -1);
}

/// Builds each page and puts it in the stack, after the note's.
pub(super) fn place_pages(notes: &Rc<Notes>) {
    for (name, page) in [
        ("empty", folder_page::empty(notes, true)),
        ("graph", graph_page::build(notes)),
        ("home", home::build(notes)),
        ("folder", folder_page::build(notes)),
        ("search", search::build(notes)),
        ("open", open::build(notes)),
    ] {
        notes.stack.add_named(&page, Some(name));
    }
}

/// The header's buttons, the view switch, the quick switcher and the window's width.
pub(super) fn connect(notes: &Rc<Notes>) {
    let weak = Rc::downgrade(notes);
    notes.frame.checklist.connect_clicked(move |_| {
        if let Some(notes) = weak.upgrade() {
            notes.editor.toggle_checklist();
        }
    });
    let weak = Rc::downgrade(notes);
    notes.frame.link.connect_clicked(move |_| {
        if let Some(notes) = weak.upgrade() {
            notes.editor.insert_link();
            notes.offer_at_cursor();
        }
    });
    menu::connect_more(notes);
    let weak = Rc::downgrade(notes);
    notes.frame.graph_view.connect_toggled(move |button| {
        if let Some(notes) = weak.upgrade() {
            // Turned by hand, not to match the page `go` already shows.
            let graph = button.is_active();
            if graph != (*notes.frame.page.borrow() == Page::Graph) {
                notes.go(if graph { Page::Graph } else { Page::Note });
            }
        }
    });
    // Trashing the last note shows the empty page without going anywhere.
    let weak = Rc::downgrade(notes);
    notes.stack.connect_visible_child_name_notify(move |_| {
        if let Some(notes) = weak.upgrade() {
            notes.dress_page();
        }
    });
    let weak = Rc::downgrade(notes);
    notes.frame.gauge.connect_resize(move |_, width, _| {
        let weak = weak.clone();
        // Not while the window is being laid out.
        glib::idle_add_local_once(move || {
            if let Some(notes) = weak.upgrade() {
                let frame = &notes.frame;
                fit(
                    &notes.sidebar.pane,
                    &frame.list_pane,
                    &frame.search_box,
                    &notes.editor.widget,
                    width,
                );
            }
        });
    });
    notes.dress_page();
    let weak = Rc::downgrade(notes);
    notes.switcher.connect_pick(move |pick| {
        let Some(notes) = weak.upgrade() else { return };
        let new_tab = notes.switch_to_new_tab.replace(false);
        match pick {
            Pick::Open(path) => notes.show(path, new_tab),
            Pick::Create(title) => notes.follow(title, new_tab),
        }
    });
}

impl Notes {
    /// Shows `page`, once the open note is written: if it can't be, the window stays where it is. A page that is not
    /// built yet says so (its `show` returns false) and the window does as it did before there were pages: the list
    /// filtered, the note or the graph beside it.
    pub(super) fn go(self: &Rc<Self>, page: Page) {
        // Until a folder is read there is only the page that says why.
        if !self.ready() && !matches!(page, Page::Reading | Page::Welcome | Page::CannotOpen) {
            self.turn_switch();
            return;
        }
        // Going to the note leaves none, and its title may only just have been loaded: its text is all to write.
        let saved = if page == Page::Note {
            self.save_text()
        } else {
            self.save()
        };
        if !saved {
            // Filtering the list leaves nothing.
            if let Page::Search(_) = page {
                self.refresh_list();
            }
            self.turn_switch();
            return;
        }
        let before = self.frame.page.replace(page.clone());
        let (name, shown) = match &page {
            Page::Home => {
                self.pick(None, None);
                ("home", home::show(self))
            }
            Page::Folder(folder) => {
                self.pick(Some(folder.clone()), None);
                ("folder", folder_page::show(self))
            }
            Page::Tag(tag) => {
                self.pick(None, Some(tag.clone()));
                ("folder", folder_page::show(self))
            }
            Page::Note => {
                let open = self.current.borrow().is_some();
                (if open { "note" } else { "empty" }, true)
            }
            Page::Graph => ("graph", graph_page::show(self)),
            Page::Search(_) => {
                let shown = search::show(self);
                if !shown {
                    self.refresh_list();
                }
                ("search", shown)
            }
            Page::Reading | Page::Welcome | Page::CannotOpen => ("open", open::show(self, &page)),
        };
        if shown {
            self.stack.set_visible_child_name(name);
            self.left_for(&page);
        } else {
            self.frame.page.replace(before.clone());
            let filtered = match &page {
                Page::Home | Page::Folder(_) | Page::Tag(_) => true,
                Page::Search(query) => !query.is_empty(),
                _ => false,
            };
            // The graph and Home have no list beside them to show what was asked for: the note comes back with its list.
            if matches!(before, Page::Graph | Page::Home) && filtered {
                return self.go(Page::Note);
            }
        }
        self.turn_switch();
        self.dress_page();
    }

    /// Leaving the note for a list page: a new note nothing was written in goes, as it does when another note opens.
    pub(super) fn left_for(self: &Rc<Self>, page: &Page) {
        let listing = matches!(
            page,
            Page::Home | Page::Folder(_) | Page::Tag(_) | Page::Search(_)
        );
        let Some(fresh) = self.fresh.borrow().clone().filter(|_| listing) else {
            return;
        };
        self.drop_fresh("");
        if self.vault.borrow().get(&fresh).is_some() {
            return;
        }
        if self.current.borrow().as_deref() == Some(fresh.as_str()) {
            self.current.replace(None);
        }
        self.prune_tabs();
        self.refresh_list();
        // The page was drawn with it.
        self.refresh_page();
    }

    /// Sets the view switch by the page shown.
    fn turn_switch(&self) {
        let graph = *self.frame.page.borrow() == Page::Graph;
        if graph {
            self.frame.graph_view.set_active(true);
        } else {
            self.frame.note_view.set_active(true);
        }
    }

    /// Fits the header and the list's room to the page: the list only beside a note, the path and the tools only over
    /// an open one.
    fn dress_page(&self) {
        let page = self.frame.page.borrow().clone();
        let note = page == Page::Note;
        let open = note && self.current.borrow().is_some();
        let frame = &self.frame;
        frame.list_pane.set_visible(note);
        // The other pages have no tabs, as drawn.
        self.strip.show(note && self.tabs.borrow().len() > 1);
        frame.path.set_visible(open);
        frame.title.set_label(&page_title(&page));
        frame.title.set_visible(!note && page != Page::Welcome);
        frame.checklist.set_visible(open);
        frame.link.set_visible(open);
        frame.more.set_visible(open);
        frame.note_view.set_label(first_view(&page));
        // The first run has nothing to list, search or switch between.
        let bare = page == Page::Welcome;
        self.sidebar.pane.set_visible(!bare);
        frame.search_box.set_visible(!bare);
        frame.views.set_visible(!bare);
        if frame.bare.replace(bare) != bare {
            self.place_buttons(&theme::look());
        }
    }

    /// Filters the list by a folder or a tag, or by neither.
    fn pick(self: &Rc<Self>, folder: Option<String>, tag: Option<String>) {
        self.folder.replace(folder);
        self.tag.replace(tag);
        self.refresh_sidebar();
        self.refresh_list();
    }

    /// Draws the page again after the folder was read anew. The note reloads itself.
    pub(super) fn refresh_page(self: &Rc<Self>) {
        let page = self.frame.page.borrow().clone();
        if page != Page::Note {
            self.go(page);
        }
    }

    /// Lays the header row out for the look: Frost centres its buttons, the view switch and the search field at
    /// their own height, as the app header does; Linen stretches them as it always has.
    pub(super) fn dress(&self, look: &theme::Look) {
        for item in &self.frame.header_items {
            item.set_valign(header_align(look.theme.design));
        }
        // The note rows expand, which would widen the list away from the header over it.
        self.frame.list_pane.set_hexpand(false);
        // The folder rows expand too; in Frost the sidebar keeps its own width, as Files' does, and Linen's has
        // always shared the room.
        let frost = look.theme.design == Design::Frost;
        if frost {
            self.sidebar.pane.set_hexpand(false);
        } else {
            self.sidebar.pane.set_hexpand_set(false);
        }
        self.sidebar.head.set_visible(frost);
        self.place_buttons(look);
    }

    /// The window buttons go in the sidebar's top row under Frost, and in the toolbar under Linen or with no sidebar.
    fn place_buttons(&self, look: &theme::Look) {
        let frost = look.theme.design == Design::Frost;
        place_controls(
            &self.frame.controls,
            if frost && !self.frame.bare.get() {
                &self.sidebar.head
            } else {
                &self.frame.toolbar
            },
            !frost && !look.theme.dots(),
        );
    }

    pub(super) fn quick_open(self: &Rc<Self>, new_tab: bool) {
        if self.switcher.is_shown() && self.switch_to_new_tab.get() == new_tab {
            self.switcher.hide();
            return;
        }
        self.switch_to_new_tab.set(new_tab);
        self.switcher.show(&self.vault.borrow(), new_tab);
    }
}

/// Puts the window buttons in `bar`, first, or last when `last` (Linen's own buttons go at the right).
fn place_controls(controls: &gtk::WindowControls, bar: &gtk::Box, last: bool) {
    if controls.parent().as_ref() != Some(bar.upcast_ref()) {
        if let Some(parent) = controls.parent().and_downcast::<gtk::Box>() {
            parent.remove(controls);
        }
        bar.append(controls);
    }
    if !last {
        bar.reorder_child_after(controls, None::<&gtk::Widget>);
    } else if let Some(end) = bar
        .last_child()
        .filter(|end| end != controls.upcast_ref::<gtk::Widget>())
    {
        bar.reorder_child_after(controls, Some(&end));
    }
}

/// The sidebar's and the list's widths in a window `width` wide: as drawn, or narrower once it is about half a screen.
fn widths(width: i32) -> (i32, i32) {
    if narrow(width) {
        (200, 240)
    } else {
        (224, 288)
    }
}

fn narrow(width: i32) -> bool {
    width < 1100
}

/// The sign of a checklist, as drawn: three ticks and their lines, in the button's own colour. Adwaita has none.
fn ticks() -> gtk::DrawingArea {
    const TICKS: &str = "M3 6L4.5 7.5L7.5 4.5M3 12L4.5 13.5L7.5 10.5M3 18L4.5 19.5L7.5 16.5M11 6H21M11 12H21M11 18H21";
    let sign = gtk::DrawingArea::builder()
        .content_width(16)
        .content_height(16)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build();
    sign.set_draw_func(|sign, cr, width, _| {
        let colour = sign.color();
        cr.set_source_rgba(
            colour.red().into(),
            colour.green().into(),
            colour.blue().into(),
            colour.alpha().into(),
        );
        kit::stroke(cr, TICKS, width.into());
    });
    sign
}

/// What the header calls a page. A note's is its path, which the note itself sets.
fn page_title(page: &Page) -> String {
    match page {
        Page::Home | Page::Reading | Page::Welcome | Page::CannotOpen => "All notes".to_owned(),
        Page::Folder(folder) => folder.rsplit('/').next().unwrap_or(folder).to_owned(),
        Page::Tag(tag) => format!("#{tag}"),
        Page::Search(_) => "Search".to_owned(),
        Page::Graph => "Graph".to_owned(),
        Page::Note => String::new(),
    }
}

/// The view switch's first word.
fn first_view(page: &Page) -> &'static str {
    if matches!(page, Page::Note | Page::Graph) {
        "Note"
    } else {
        "Notes"
    }
}

fn header_align(design: Design) -> gtk::Align {
    if design == Design::Frost {
        gtk::Align::Center
    } else {
        gtk::Align::Fill
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frost_centres_the_header_items_and_linen_stretches_them() {
        assert_eq!(header_align(Design::Frost), gtk::Align::Center);
        assert_eq!(header_align(Design::Linen), gtk::Align::Fill);
    }

    #[test]
    fn half_a_screen_narrows_the_sidebar_and_the_list() {
        assert_eq!(widths(1240), (224, 288));
        assert_eq!(widths(960), (200, 240));
    }

    #[test]
    fn a_page_is_named_and_the_switch_says_notes_on_pages() {
        for (page, title, first) in [
            (Page::Home, "All notes", "Notes"),
            (Page::Folder("Trips/Someday".into()), "Someday", "Notes"),
            (Page::Tag("garden".into()), "#garden", "Notes"),
            (Page::Search("soil".into()), "Search", "Notes"),
            (Page::Reading, "All notes", "Notes"),
            (Page::Graph, "Graph", "Note"),
            (Page::Note, "", "Note"),
        ] {
            assert_eq!(page_title(&page), title, "{page:?}");
            assert_eq!(first_view(&page), first, "{page:?}");
        }
    }
}

/// Going from page to page, and what the header says on each.
#[cfg(test)]
mod pages {
    use gtk::glib;

    use super::super::testing::*;
    use super::*;

    const NOTES: &[(&str, &str)] = &[
        ("Garden/Plan.md", "# Plan\n\n#work\n"),
        ("Later.md", "later"),
    ];

    fn disk(notes: &Notes, path: &str) -> String {
        std::fs::read_to_string(notes.vault.borrow().full_path(path)).unwrap_or_default()
    }

    fn shows(notes: &Notes) -> Page {
        notes.frame.page.borrow().clone()
    }

    fn child(notes: &Notes) -> String {
        notes.stack.visible_child_name().unwrap().into()
    }

    /// Runs the window until `done`, or for two seconds.
    fn wait(done: impl Fn() -> bool) {
        let start = std::time::Instant::now();
        while !done() && start.elapsed() < std::time::Duration::from_secs(2) {
            glib::MainContext::default().iteration(false);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn every_page_change_with_unsaved_text_writes_it() {
        let app = app();
        let root = vault("pages-write", NOTES);
        let notes = notes(&app, &root);
        let pages = [
            Page::Home,
            Page::Folder("Garden".into()),
            Page::Tag("work".into()),
            Page::Graph,
            Page::Search("pl".into()),
            Page::Reading,
            Page::Welcome,
            Page::CannotOpen,
            Page::Note,
        ];
        for (index, page) in pages.into_iter().enumerate() {
            notes.go(Page::Note);
            notes.open("Garden/Plan.md");
            settle();
            typed(&notes, &format!("{index};"));
            let text = notes.editor.text();
            notes.go(page.clone());
            assert_eq!(disk(&notes, "Garden/Plan.md"), text, "{page:?}");
            assert_eq!(notes.editor.text(), text, "{page:?}");
        }
        // The switch changes the page too.
        typed(&notes, "switched");
        notes.frame.graph_view.set_active(true);
        assert_eq!(shows(&notes), Page::Graph);
        assert_eq!(disk(&notes, "Garden/Plan.md"), notes.editor.text());
        notes.frame.note_view.set_active(true);
        assert_eq!(shows(&notes), Page::Note);
        assert_eq!(child(&notes), "note");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_failed_save_keeps_the_note_on_screen() {
        let app = app();
        let root = vault("pages-stay", NOTES);
        let notes = notes(&app, &root);
        notes.open("Garden/Plan.md");
        settle();
        typed(&notes, "kept");
        let text = notes.editor.text();
        // Another program moves the folder away before the save.
        std::fs::rename(root.join("Garden"), root.join("Elsewhere")).unwrap();
        let stayed = |asked: &str| {
            assert_eq!(shows(&notes), Page::Note, "{asked}");
            assert_eq!(child(&notes), "note", "{asked}");
            assert!(notes.frame.note_view.is_active(), "{asked}");
            assert!(!notes.frame.graph_view.is_active(), "{asked}");
            assert!(notes.frame.list_pane.get_visible(), "{asked}");
            assert_eq!(
                current(&notes).as_deref(),
                Some("Garden/Plan.md"),
                "{asked}"
            );
            assert_eq!(notes.editor.text(), text, "{asked}");
            assert!(notes.folder.borrow().is_none(), "{asked}");
            assert!(notes.tag.borrow().is_none(), "{asked}");
        };
        notes.go(Page::Graph);
        stayed("the graph");
        notes.frame.graph_view.set_active(true);
        stayed("the switch");
        notes.go(Page::Folder("Garden".into()));
        stayed("a folder");
        notes.go(Page::Tag("work".into()));
        stayed("a tag");
        assert!(notes.cards.alert.reveals_child());
        std::fs::create_dir_all(root.join("Garden")).unwrap();
        notes.go(Page::Graph);
        assert_eq!(shows(&notes), Page::Graph);
        assert_eq!(disk(&notes, "Garden/Plan.md"), text);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn the_list_is_only_beside_a_note_and_the_header_names_the_page() {
        let app = app();
        let root = vault("pages-header", NOTES);
        let notes = notes(&app, &root);
        notes.window.present();
        notes.open("Garden/Plan.md");
        settle();
        let tools = || {
            [
                notes.frame.checklist.is_visible(),
                notes.frame.link.is_visible(),
                notes.frame.more.is_visible(),
            ]
        };
        let on_a_note = || {
            assert!(notes.frame.list_pane.is_visible());
            assert!(notes.frame.path.is_visible());
            assert!(!notes.frame.title.is_visible());
            assert_eq!(tools(), [true; 3]);
            assert_eq!(notes.frame.note_view.label().as_deref(), Some("Note"));
        };
        on_a_note();
        // Search and + are in the header, so they stay when the list goes.
        assert!(!notes.frame.search.is_ancestor(&notes.frame.list_pane));
        notes.go(Page::Graph);
        settle();
        assert!(!notes.frame.list_pane.is_visible());
        assert!(notes.sidebar.pane.is_mapped());
        assert!(notes.frame.search.is_mapped());
        assert!(!notes.frame.path.is_visible());
        assert!(notes.frame.title.is_visible());
        assert_eq!(notes.frame.title.label(), "Graph");
        assert_eq!(tools(), [false; 3]);
        notes.go(Page::Note);
        on_a_note();
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_folder_picked_on_the_graph_is_seen_on_its_page() {
        let app = app();
        let root = vault("pages-graph-folder", NOTES);
        let notes = notes(&app, &root);
        notes.open("Later.md");
        notes.go(Page::Graph);
        notes.go(Page::Folder("Garden".into()));
        assert_eq!(shows(&notes), Page::Folder("Garden".into()));
        assert_eq!(child(&notes), "folder");
        assert!(!notes.frame.list_pane.get_visible());
        assert_eq!(notes.folder.borrow().as_deref(), Some("Garden"));
        assert_eq!(current(&notes).as_deref(), Some("Later.md"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_new_note_left_for_a_list_page_goes_only_if_untouched() {
        let app = app();
        let root = vault("pages-fresh", NOTES);
        let notes = notes(&app, &root);
        notes.open("Later.md");
        notes.new_note();
        settle();
        let path = current(&notes).unwrap();
        let full = root.join(&path);
        // The graph is not a list page.
        notes.left_for(&Page::Graph);
        assert!(full.exists());
        notes.go(Page::Home);
        assert!(!full.exists(), "an untouched new note is left behind");
        assert_eq!(current(&notes), None);
        assert!(!notes.shown().contains(&path));
        assert!(!notes.tabs.borrow().contains(&path));
        notes.go(Page::Note);
        assert_eq!(child(&notes), "empty");

        // Written in, it is kept.
        notes.new_note();
        settle();
        typed(&notes, "words");
        let path = current(&notes).unwrap();
        assert!(notes.save());
        notes.left_for(&Page::Tag("work".into()));
        assert_eq!(disk(&notes, &path), "words");
        assert_eq!(current(&notes).as_deref(), Some(path.as_str()));

        // So is one another program wrote in.
        notes.new_note();
        settle();
        let path = current(&notes).unwrap();
        std::fs::write(root.join(&path), "theirs").unwrap();
        notes.left_for(&Page::Folder("Garden".into()));
        assert_eq!(disk(&notes, &path), "theirs");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn the_window_buttons_sit_right_in_both_looks() {
        let app = app();
        crate::load_css();
        let root = vault("pages-buttons", NOTES);
        let notes = notes(&app, &root);
        notes.window.present();
        notes.open("Later.md");
        settle();
        let at = || {
            notes
                .frame
                .controls
                .compute_bounds(&notes.window)
                .expect("the window buttons")
        };
        let mut look = (*theme::look()).clone();
        look.theme.design = Design::Frost;
        notes.dress(&look);
        wait(|| at().x() < 100.0 && at().width() > 0.0);
        assert!(at().x() < 100.0 && at().y() < 52.0, "Frost: {:?}", at());
        look.theme.design = Design::Linen;
        notes.dress(&look);
        let right = || notes.window.width() as f32 - at().x() - at().width();
        wait(|| right() < 40.0);
        assert!(right() < 40.0 && at().y() < 52.0, "Linen: {:?}", at());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn at_half_a_screen_the_sidebar_and_the_list_are_narrower() {
        let app = app();
        crate::load_css();
        let root = vault("pages-half", NOTES);
        let notes = notes(&app, &root);
        notes.window.set_default_size(960, 760);
        notes.window.present();
        notes.open("Later.md");
        // Their widths with their padding and edges, which is what is drawn.
        let drawn = |widget: &gtk::Box| {
            let bounds = widget.compute_bounds(&notes.window);
            bounds.map_or(0, |bounds| bounds.width().round() as i32)
        };
        let are = || (drawn(&notes.sidebar.pane), drawn(&notes.frame.list_pane));
        wait(|| are() == (200, 240));
        assert_eq!(are(), (200, 240));
        notes.window.set_default_size(1240, 760);
        wait(|| are().1 == 288);
        // Linen's sidebar shares the window's spare room, as it always has, so what it asks is what is checked.
        assert_eq!(notes.sidebar.pane.width_request(), 224);
        assert_eq!(are().1, 288);
        // The header over the list is as wide as it.
        assert_eq!(drawn(&notes.frame.search_box), 288);
        std::fs::remove_dir_all(&root).unwrap();
    }
}

#[cfg(test)]
mod widgets {
    use gtk::gdk;

    use super::super::testing::*;
    use super::*;

    /// Tasks are real check boxes that write back to the text, a table is a grid, a first heading that says what the
    /// title does is not shown twice, and the window is no wider than half of a 1920 px screen.
    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn a_note_draws_its_tasks_and_tables_and_fits_half_a_screen() {
        let app = app();
        let text =
            "# Shopping\n\n- [x] Milk\n- [ ] Tea\n\n| Item | Qty |\n|---|---|\n| Tea | 2 |\n";
        // The sizes are the stylesheet's.
        crate::load_css();
        let root = vault("drawn", &[("Shopping.md", text)]);
        let notes = notes(&app, &root);
        notes.open("Shopping.md");
        settle();
        let (checks, tables) = notes.editor.drawn();
        assert_eq!(
            checks
                .iter()
                .map(|check| check.is_active())
                .collect::<Vec<_>>(),
            [true, false]
        );
        assert_eq!(tables, 1);
        let buffer = &notes.editor.buffer;
        let hidden = buffer.tag_table().lookup("hidden").expect("a hidden tag");
        assert!(
            buffer.iter_at_offset(5).has_tag(&hidden),
            "the heading that repeats the title is shown twice"
        );
        // Ticking the box rewrites the task; the box stays in step with the text, and the note counts as changed once
        // the tick is done.
        notes.dirty.set(false);
        checks[1].set_active(true);
        assert!(
            !notes.dirty.get(),
            "restyled and reported inside the handler"
        );
        settle();
        assert!(notes.dirty.get());
        assert!(
            notes.editor.text().contains("- [x] Tea"),
            "{}",
            notes.editor.text()
        );
        assert!(notes.editor.drawn().0.iter().all(|check| check.is_active()));
        // Changing the title to say something else brings the heading back.
        notes.editor.title.set_text("Groceries");
        settle();
        assert!(!buffer.iter_at_offset(5).has_tag(&hidden));
        let (min, _, _, _) = notes
            .window
            .child()
            .expect("a window with contents")
            .measure(gtk::Orientation::Horizontal, -1);
        assert!(min <= 960, "the window is {min} px wide at least");
    }

    /// Presses `key` as the view sees it first, and says whether one of its handlers (the editor's, the `[[` list's)
    /// took it.
    fn pressed(notes: &Notes, key: gdk::Key, state: gdk::ModifierType) -> bool {
        let controllers = notes.editor.view.observe_controllers();
        (0..controllers.n_items())
            .filter_map(|i| {
                controllers
                    .item(i)?
                    .downcast::<gtk::EventControllerKey>()
                    .ok()
            })
            .filter(|keys| keys.propagation_phase() == gtk::PropagationPhase::Capture)
            .any(|keys| keys.emit_by_name::<bool>("key-pressed", &[&key, &0u32, &state]))
    }

    fn cursor_at(notes: &Notes, line: i32, column: i32) {
        let mut at = notes.editor.buffer.iter_at_line(line).unwrap();
        at.forward_chars(column);
        notes.editor.buffer.place_cursor(&at);
    }

    fn cursor(notes: &Notes) -> (i32, i32) {
        let at = notes
            .editor
            .buffer
            .iter_at_offset(notes.editor.buffer.cursor_position());
        (at.line(), at.line_offset())
    }

    /// Text that is hidden stays in the note, so a key that would delete it (or join the lines round it) shows it
    /// instead and deletes nothing.
    #[gtk::test]
    #[ignore = "needs a Wayland display"]
    fn backspace_and_delete_do_not_reach_text_that_is_not_shown() {
        let app = app();
        let text = "before\n```rust\ncode\n```\nafter";
        let root = vault(
            "hidden",
            &[("Other.md", text), ("Plain.md", "# Plain\n\nbody")],
        );
        let notes = notes(&app, &root);
        notes.open("Other.md");
        settle();
        let none = gdk::ModifierType::empty();
        let (back, delete) = (gdk::Key::BackSpace, gdk::Key::Delete);
        let hidden = notes.editor.buffer.tag_table().lookup("hidden").unwrap();
        let fence_hidden = || {
            notes
                .editor
                .buffer
                .iter_at_line(1)
                .unwrap()
                .has_tag(&hidden)
        };
        // The view has no focus here to say which line is being edited, so each case starts the note again.
        let fresh = || {
            notes.editor.load("Other", text);
            settle();
        };
        assert!(fence_hidden());
        // Backspace at the start of the first code line would join it to the fence above.
        cursor_at(&notes, 2, 0);
        assert!(pressed(&notes, back, none));
        assert_eq!(notes.editor.text(), text);
        assert_eq!(cursor(&notes), (1, 7), "the end of the fence, now shown");
        assert!(!fence_hidden());
        // Delete at the end of the last code line would join the closing fence to it.
        fresh();
        cursor_at(&notes, 2, 4);
        assert!(pressed(&notes, delete, none));
        assert_eq!(cursor(&notes), (3, 0));
        // Delete at the end of the line above the opening fence, and Backspace at the start of the line under the
        // closing one.
        fresh();
        cursor_at(&notes, 0, 6);
        assert!(pressed(&notes, delete, none));
        assert_eq!(cursor(&notes), (1, 0));
        fresh();
        cursor_at(&notes, 4, 0);
        assert!(pressed(&notes, back, gdk::ModifierType::CONTROL_MASK));
        assert_eq!(cursor(&notes), (3, 3));
        assert_eq!(notes.editor.text(), text);
        // Inside a line of text that is shown they are left alone.
        fresh();
        cursor_at(&notes, 4, 3);
        assert!(!pressed(&notes, back, none));
        assert!(!pressed(&notes, delete, none));
        assert!(!pressed(&notes, delete, gdk::ModifierType::SHIFT_MASK));

        // A first heading that repeats the title, and the blank line after it.
        notes.open("Plain.md");
        settle();
        cursor_at(&notes, 2, 0);
        assert!(pressed(&notes, back, none));
        assert_eq!(notes.editor.text(), "# Plain\n\nbody");
        assert!(cursor(&notes).0 < 2);
        assert!(!notes.editor.buffer.iter_at_offset(3).has_tag(&hidden));
    }
}

/// Frost's window is one pane: the folders and the two headers on the glass, the list and the note on the sheet.
/// Needs a display and a throwaway HOME (tests/look/session.sh).
#[cfg(test)]
mod pane {
    use super::*;
    use crate::pane_check as check;

    #[gtk::test]
    #[ignore = "needs a display and a throwaway HOME"]
    fn frosts_window_is_one_pane() {
        let app = check::frost_app("org.autark.Notes.PaneTest", crate::CSS);
        let root = std::path::PathBuf::from(std::env::var("HOME").unwrap()).join("vault");
        std::fs::create_dir_all(root.join("Projects")).unwrap();
        std::fs::write(root.join("Projects/Plan.md"), "# Plan\n\n#work\n").unwrap();
        std::fs::write(root.join("Projects/Later.md"), "# Later\n").unwrap();
        let notes = Notes::new(&app, &root);
        notes.recovery.replace(root.join(".recovery"));
        notes.window.present();
        notes.open("Projects/Plan.md");
        check::spin();
        let palette = theme::look().palette.clone();
        check::pane(
            &notes.window,
            &[notes.list.rows.upcast_ref(), notes.stack.upcast_ref()],
            &[
                notes.sidebar.pane.upcast_ref(),
                &check::find(&notes.window, "list-header"),
                notes.frame.toolbar.upcast_ref(),
            ],
            &palette.surface,
        );
        let seen = check::inks(&notes.window);
        for word in ["Projects", "#work", "Tags"] {
            assert!(seen.contains(&word.to_owned()), "{word}: {seen:?}");
        }

        for class in ["folder", "note", "tag"] {
            let row = check::all(notes.window.upcast_ref())
                .into_iter()
                .find(|widget| {
                    widget.is::<gtk::Button>() && widget.has_css_class(class) && widget.is_mapped()
                })
                .unwrap_or_else(|| panic!("a {class}"));
            row.add_css_class("current");
            check::ringed(&notes.window, &row);
        }

        // The quick switcher floats over the sheet, where the compositor cannot blur: its fill is solid, and its
        // folder names read on it, picked or not.
        notes.switcher.show(&notes.vault.borrow(), false);
        check::spin();
        check::reads_over_solid(
            &notes.window,
            &check::find(&notes.switcher.widget, "quick-panel"),
            "folder-name",
        );
        let picked = check::find(&notes.switcher.widget, "selected");
        check::picked(&notes.window, &picked);
        check::ringed(&notes.window, &picked);

        let file = crate::file::open(&app, &root.join("Projects/Plan.md")).expect("the file");
        file.present();
        check::spin();
        let header = check::find(&file, "app-header");
        check::pane(
            &file,
            &[&check::find(&file, "code")],
            &[&header],
            &palette.surface,
        );
        check::inks(&file);
    }
}

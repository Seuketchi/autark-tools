//! The module grid: a tile for each page that is there, a search field, and the dots of the rows. It draws what
//! [`super::super::grid::Nav`] says and sends it the keys; the model decides what the keys do.
//!
//! The card is 540 px wide for every page (see `motion::CARD_WIDTH`), five columns of 92 px tiles. Three rows show;
//! the rest step in a whole row at a time, with the wheel, the arrow keys or the dots at the right edge. Rows that are
//! scrolled away are not in the tree, so they take no clicks. Nothing here runs on a timer.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};

use crate::island::grid::{self, GAP, INDICATOR, Move, Nav, TILE_H, TILE_W, VISIBLE_ROWS};
use crate::island::motion::CARD_WIDTH;
use crate::island::registry::Module;

/// The card's padding on each side (`.island-stage.expanded .island-content`).
const PADDING: i32 = 14;

/// What to do with the id of the tile that was chosen.
type OnOpen = Box<dyn Fn(&'static str)>;

pub struct Grid {
    /// The tiles and the dots.
    pub widget: gtk::Box,
    /// The search field: the Island puts it in the top row while the grid shows.
    pub search: gtk::SearchEntry,
    area: gtk::Grid,
    dots: gtk::Box,
    empty: gtk::Box,
    nav: RefCell<Nav>,
    came_from: Cell<Option<&'static str>>,
    on_open: RefCell<Option<OnOpen>>,
}

/// The shortcut as the tile says it.
fn keycap(module: &Module) -> String {
    format!("Super Alt {}", module.key.to_ascii_uppercase())
}

fn tile(module: &'static Module, hot: bool, from: bool) -> gtk::Button {
    let content = gtk::Box::new(gtk::Orientation::Vertical, 2);
    content.set_halign(gtk::Align::Center);
    content.set_valign(gtk::Align::Center);
    let icon = gtk::Image::from_icon_name(module.icon);
    icon.set_pixel_size(22);
    icon.add_css_class("island-tile-icon");
    let name = gtk::Label::builder()
        .label(module.title)
        .justify(gtk::Justification::Center)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .lines(2)
        .max_width_chars(11)
        .build();
    name.add_css_class("island-tile-name");
    let cap = gtk::Label::new(Some(&keycap(module)));
    cap.add_css_class("island-tile-key");
    content.append(&icon);
    content.append(&name);
    content.append(&cap);
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&content));
    if from {
        // The page the grid was opened from.
        let check = gtk::Image::from_icon_name("lucide-check-symbolic");
        check.set_pixel_size(10);
        check.add_css_class("island-tile-check");
        check.set_halign(gtk::Align::End);
        check.set_valign(gtk::Align::Start);
        overlay.add_overlay(&check);
    }
    let button = gtk::Button::new();
    button.set_child(Some(&overlay));
    button.set_size_request(TILE_W, TILE_H);
    button.set_tooltip_text(Some(&format!("{} · {}", module.title, keycap(module))));
    button.add_css_class("island-tile");
    button.add_css_class(&format!("island-tile-{}", module.id));
    if hot {
        button.add_css_class("hot");
    }
    button
}

impl Grid {
    pub fn new() -> Rc<Grid> {
        let columns = grid::columns_for(CARD_WIDTH as i32 - 2 * PADDING);
        let area = gtk::Grid::new();
        area.set_row_spacing(GAP as u32);
        area.set_column_spacing(GAP as u32);
        area.set_halign(gtk::Align::Start);
        area.set_valign(gtk::Align::Start);
        area.add_css_class("island-tiles");
        let dots = gtk::Box::new(gtk::Orientation::Vertical, 6);
        dots.set_valign(gtk::Align::Center);
        dots.set_size_request(INDICATOR, -1);
        dots.add_css_class("island-restdots");
        let empty = gtk::Box::new(gtk::Orientation::Vertical, 6);
        empty.set_halign(gtk::Align::Center);
        empty.set_valign(gtk::Align::Center);
        empty.set_hexpand(true);
        let magnifier = gtk::Image::from_icon_name("lucide-search-symbolic");
        magnifier.set_pixel_size(22);
        let none = gtk::Label::new(Some("No module matches"));
        none.add_css_class("island-caption");
        empty.append(&magnifier);
        empty.append(&none);
        empty.add_css_class("island-tile-empty");
        empty.set_visible(false);
        let frame = gtk::Overlay::new();
        frame.set_child(Some(&area));
        frame.add_overlay(&empty);
        frame.set_hexpand(true);
        let widget = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        widget.add_css_class("island-grid");
        widget.append(&frame);
        widget.append(&dots);
        // The rows fit three at a time, whatever is left of a search, so that the card does not jump about as one types.
        widget.set_size_request(
            -1,
            VISIBLE_ROWS as i32 * TILE_H + (VISIBLE_ROWS as i32 - 1) * GAP,
        );
        let search = gtk::SearchEntry::new();
        search.set_placeholder_text(Some("Search modules"));
        crate::island::speak::name(&search, "Search modules");
        search.set_hexpand(true);
        search.add_css_class("island-search");
        let page = Rc::new(Grid {
            widget,
            search,
            area,
            dots,
            empty,
            nav: RefCell::new(Nav::new(Vec::new(), columns)),
            came_from: Cell::new(None),
            on_open: RefCell::new(None),
        });
        page.search.connect_search_changed({
            let page = Rc::downgrade(&page);
            move |entry| {
                if let Some(page) = page.upgrade() {
                    page.nav.borrow_mut().set_query(&entry.text());
                    page.redraw();
                }
            }
        });
        let wheel = gtk::EventControllerScroll::new(
            gtk::EventControllerScrollFlags::VERTICAL | gtk::EventControllerScrollFlags::DISCRETE,
        );
        wheel.connect_scroll({
            let page = Rc::downgrade(&page);
            move |_, _, dy| {
                if let Some(page) = page.upgrade() {
                    page.nav.borrow_mut().scroll_by(dy.signum() as isize);
                    page.redraw();
                }
                glib::Propagation::Stop
            }
        });
        page.widget.add_controller(wheel);
        page
    }

    /// What to do with the id of the tile that was chosen.
    pub fn set_on_open(&self, f: impl Fn(&'static str) + 'static) {
        *self.on_open.borrow_mut() = Some(Box::new(f));
    }

    fn choose(&self, id: &'static str) {
        if let Some(open) = self.on_open.borrow().as_ref() {
            open(id);
        }
    }

    /// The tiles there are (the modules that have a page, in the table's order) and the page the grid was opened from.
    /// Nothing is redrawn unless they changed.
    pub fn set_tiles(
        self: &Rc<Self>,
        tiles: Vec<&'static Module>,
        came_from: Option<&'static str>,
    ) {
        let same = self.nav.borrow().all_ids().eq(tiles.iter().map(|m| m.id));
        if same && self.came_from.get() == came_from {
            return;
        }
        self.came_from.set(came_from);
        if !same {
            let columns = self.nav.borrow().columns();
            let mut nav = Nav::new(tiles, columns);
            nav.set_query(&self.search.text());
            *self.nav.borrow_mut() = nav;
        }
        self.redraw();
    }

    /// The grid was opened: a clean search, the first tile highlighted, and the keyboard in the search field.
    pub fn open(self: &Rc<Self>) {
        self.search.set_text("");
        self.nav.borrow_mut().set_query("");
        self.redraw();
        self.search.grab_focus();
    }

    /// A key while the grid shows; whether it was used. Left and right belong to the text while a search is typed.
    pub fn key(self: &Rc<Self>, key: gdk::Key) -> bool {
        let to = match key {
            gdk::Key::Up => Move::Up,
            gdk::Key::Down => Move::Down,
            gdk::Key::Left => Move::Left,
            gdk::Key::Right => Move::Right,
            gdk::Key::Tab => Move::Next,
            gdk::Key::ISO_Left_Tab => Move::Previous,
            gdk::Key::Return | gdk::Key::KP_Enter => {
                let chosen = self.nav.borrow_mut().chosen(&self.search.text());
                if let Some(id) = chosen {
                    self.choose(id);
                }
                return true;
            }
            _ => return false,
        };
        if matches!(to, Move::Left | Move::Right) && self.nav.borrow().typing() {
            return false;
        }
        let moved = self.nav.borrow_mut().go(to);
        if moved {
            self.redraw();
        }
        true
    }

    /// Draws the rows that are in view, the highlight and the dots.
    fn redraw(self: &Rc<Self>) {
        while let Some(child) = self.area.first_child() {
            self.area.remove(&child);
        }
        while let Some(child) = self.dots.first_child() {
            self.dots.remove(&child);
        }
        let nav = self.nav.borrow();
        let shown = nav.shown();
        let view = nav.visible();
        let columns = nav.columns();
        for index in view.clone() {
            let module = shown[index];
            let button = tile(
                module,
                nav.highlight() == Some(index),
                self.came_from.get() == Some(module.id),
            );
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(page) = weak.upgrade() {
                    page.choose(module.id);
                }
            });
            let at = index - view.start;
            self.area
                .attach(&button, (at % columns) as i32, (at / columns) as i32, 1, 1);
        }
        self.empty.set_visible(shown.is_empty());
        // One dot for each place the grid can rest in; none when there is only one.
        if nav.positions() > 1 {
            for position in 0..nav.positions() {
                let dot = gtk::Button::new();
                dot.add_css_class("island-restdot");
                crate::island::speak::name(&dot, &format!("Scroll to row {}", position + 1));
                if position == nav.top() {
                    dot.add_css_class("on");
                }
                let weak = Rc::downgrade(self);
                dot.connect_clicked(move |_| {
                    // The dot is about to be replaced: that is done once the click is over.
                    let weak = weak.clone();
                    glib::idle_add_local_once(move || {
                        if let Some(page) = weak.upgrade() {
                            page.nav.borrow_mut().rest_at(position);
                            page.redraw();
                        }
                    });
                });
                self.dots.append(&dot);
            }
        }
    }
}

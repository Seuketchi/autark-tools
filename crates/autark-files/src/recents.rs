//! Recents: the files apps say were used lately (GTK's `recently-used.xbel`, through
//! `gtk::RecentManager`), newest first, those still there only. `Location::Recents` lists them. In the icon view they
//! stand by day: today's on a shelf in the picture, then yesterday's and the earlier ones under their headings. The
//! list view stays one flat list.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::time::{Duration, SystemTime};

use autark_common::kit;
use gtk::prelude::*;
use gtk::{gdk, gio, glib, pango};

use crate::entry::{self, Entry};
use crate::icons::{self, Art};
use crate::menus::{self, Ctx};
use crate::nav::Location;
use crate::window::Window;
use crate::{page, speak, views};

pub const ACTIONS: &[&str] = &[];
pub const RESERVED: &[&str] = &[];
pub const ACCELS: &[(&str, &[&str])] = &[];
pub const KEYS: &[(&str, &str)] = &[];

/// How many recent files are listed at most.
const MOST: usize = 200;
/// How many of today's files stand on the shelf; the rest of the day follows in tiles.
const SHELF: usize = 6;
/// The shelf, as drawn: how high it is at least, and where its pictures' tops and its first one are.
const SHELF_HEIGHT: i32 = 246;
const TOP: i32 = 60;
const FIRST: i32 = 24;
/// The highest a picture on the shelf is, and the narrowest a name under one is given.
const HIGHEST: i32 = 126;
const NAME: i32 = 96;
/// The room `icons::icon` keeps under a picture for its shadow.
const SHADOW: i32 = 3;
/// Tiles whose tops are this near are one row.
const ROW: f32 = 8.0;

#[derive(Default)]
struct Part {
    /// When each listed file was used.
    used: RefCell<HashMap<PathBuf, i64>>,
    /// The body by days, made once and filled again, so that it keeps its place.
    page: RefCell<Option<Rc<Grouped>>>,
}

pub fn install(win: &Rc<Window>) {
    page::on_shown(win, show);
    // The list is flat and the icons stand by day: the body goes with the view that is asked for.
    let me = win.me.clone();
    win.views.connect_visible_child_name_notify(move |_| {
        if let Some(win) = me.upgrade() {
            show(&win);
        }
    });
    // Another icon size sets the grid up again (`views::resize`): the tiles here are drawn again with it.
    let me = win.me.clone();
    win.grid.connect_model_notify(move |grid| {
        if let Some(win) = me.upgrade()
            && grid.model().is_some()
        {
            show(&win);
        }
    });
    // What is picked from elsewhere (type to find, a path asked for) is brought into sight.
    let me = win.me.clone();
    win.selection.connect_selection_changed(move |_, _, _| {
        if let Some(win) = me.upgrade() {
            follow(&win);
        }
    });
}

pub fn menu(_win: &Window, _ctx: &Ctx) -> Option<gio::Menu> {
    None
}

/// What GTK says was used, and when: from memory, nothing is read from the disk. For the main thread.
pub fn used() -> Vec<(PathBuf, i64)> {
    gtk::RecentManager::default()
        .items()
        .into_iter()
        .filter(|info| info.is_local())
        .filter_map(|info| {
            let path = gio::File::for_uri(&info.uri()).path()?;
            Some((path, info.modified().to_unix()))
        })
        .collect()
}

/// Of `used`, the files still there, newest first, each once, at most `most`. It reads the disk: not for the main
/// thread.
pub fn newest(mut used: Vec<(PathBuf, i64)>, most: usize) -> Vec<(Entry, i64)> {
    used.sort_by_key(|(_, when)| std::cmp::Reverse(*when));
    let mut seen = HashSet::new();
    used.into_iter()
        .filter(|(path, _)| seen.insert(path.clone()))
        .filter_map(|(path, when)| Some((Entry::read(&path)?, when)))
        // A folder in Recents is a place, not a file used; links to gone files are left out too.
        .filter(|(entry, _)| !entry.is_dir && !entry.broken)
        .take(most)
        .collect()
}

/// The recent files for `win`'s listing: GTK's list is taken now, the files are read on a worker, and when each was
/// used is kept for its day.
pub fn files(win: &Window) -> impl Future<Output = Vec<Entry>> + use<> {
    let used = used();
    let part = win.part::<Part>();
    async move {
        let found = gio::spawn_blocking(move || newest(used, MOST))
            .await
            .unwrap_or_default();
        part.used.replace(
            found
                .iter()
                .map(|(entry, when)| (entry.path.clone(), *when))
                .collect(),
        );
        found.into_iter().map(|(entry, _)| entry).collect()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Day {
    Today,
    Yesterday,
    Earlier,
}

/// The day of something used at `when`, given when today and yesterday began.
fn day(when: i64, today: i64, yesterday: i64) -> Day {
    if when >= today {
        Day::Today
    } else if when >= yesterday {
        Day::Yesterday
    } else {
        Day::Earlier
    }
}

/// When today and yesterday began here.
fn midnights() -> (i64, i64) {
    let start = |when: &glib::DateTime| {
        glib::DateTime::from_local(when.year(), when.month(), when.day_of_month(), 0, 0, 0.0)
            .map(|midnight| midnight.to_unix())
    };
    let Ok(now) = glib::DateTime::now_local() else {
        return (0, 0);
    };
    let today = start(&now).unwrap_or_default();
    let yesterday = now
        .add_days(-1)
        .and_then(|yesterday| start(&yesterday))
        .unwrap_or(today);
    (today, yesterday)
}

/// Where `key` goes from the tile at `at`, or `None` for a key that moves nowhere. `places` are the tiles' corners
/// in reading order: Left and Right go along that order, over the headings; Up and Down to the next row that way,
/// to the tile nearest across.
fn step(places: &[(f32, f32)], at: usize, key: gdk::Key) -> Option<usize> {
    let &(x, y) = places.get(at)?;
    let row = |below: bool| {
        let beyond = |other: f32| {
            if below {
                other > y + ROW
            } else {
                other < y - ROW
            }
        };
        let rows = places.iter().map(|place| place.1).filter(|y| beyond(*y));
        let next = if below {
            rows.min_by(f32::total_cmp)
        } else {
            rows.max_by(f32::total_cmp)
        }?;
        places
            .iter()
            .enumerate()
            .filter(|(_, place)| (place.1 - next).abs() <= ROW)
            .min_by(|a, b| (a.1.0 - x).abs().total_cmp(&(b.1.0 - x).abs()))
            .map(|(index, _)| index)
    };
    match key {
        gdk::Key::Left | gdk::Key::KP_Left => at.checked_sub(1),
        gdk::Key::Right | gdk::Key::KP_Right => Some(at + 1).filter(|next| *next < places.len()),
        gdk::Key::Up | gdk::Key::KP_Up => row(false),
        gdk::Key::Down | gdk::Key::KP_Down => row(true),
        gdk::Key::Home | gdk::Key::KP_Home => Some(0),
        gdk::Key::End | gdk::Key::KP_End => places.len().checked_sub(1),
        _ => None,
    }
}

/// The body by days.
struct Grouped {
    scroller: gtk::ScrolledWindow,
    content: gtk::Box,
    /// What can be picked, in reading order.
    picks: RefCell<Vec<(gtk::Box, PathBuf)>>,
    /// Where a run picked with Shift starts.
    anchor: RefCell<Option<PathBuf>>,
    /// What was picked at the last change, to tell a file newly picked from one left after another was dropped.
    was: RefCell<gtk::Bitset>,
}

/// After a listing, another view or another icon size: in Recents' icon view the files stand by day.
fn show(win: &Window) {
    if *win.location.borrow() != Location::Recents {
        return;
    }
    // A window that picks keeps the plain grid, and so does a search. With nothing to show, the empty view does.
    let by_day = !win.mode.picks()
        && win.search.text().trim().is_empty()
        && win.views.visible_child_name().as_deref() == Some("grid")
        && win.selection.n_items() > 0;
    if !by_day {
        page::body(win, None);
        return;
    }
    let part = win.part::<Part>();
    let made = part.page.borrow().clone();
    let grouped = made.unwrap_or_else(|| {
        let grouped = Grouped::new(win);
        part.page.replace(Some(grouped.clone()));
        grouped
    });
    // Coming from another place, it starts at the top; filled again, it stays where it was.
    let was_up = grouped.scroller.parent().is_some();
    let held = grouped.focused(win);
    grouped.fill(win, &part.used.borrow());
    if !was_up {
        page::body(win, Some(grouped.scroller.clone().upcast()));
        grouped.scroller.vadjustment().set_value(0.0);
    }
    // Once the views have done with the keyboard: it goes to the file it was on, or to the first.
    let me = win.me.clone();
    glib::idle_add_local_once(move || {
        let Some(win) = me.upgrade() else { return };
        win.app.thumbnails.nudge();
        let focus = GtkWindowExt::focus(&win.window);
        let free = focus.as_ref().is_none_or(|focus| {
            focus == win.views.upcast_ref::<gtk::Widget>() || focus.is_ancestor(&win.views)
        });
        if held.is_none() && !free {
            return;
        }
        let picks = grouped.picks.borrow();
        let back = picks
            .iter()
            .find(|(_, path)| held.as_ref() == Some(path))
            .or_else(|| picks.first());
        if let Some((tile, _)) = back {
            tile.grab_focus();
        }
    });
}

/// A file newly picked by itself (type to find, a path asked for) is scrolled into sight, and takes the keyboard if
/// a tile has it.
fn follow(win: &Window) {
    let made = win.part::<Part>().page.borrow().clone();
    let Some(grouped) = made.filter(|grouped| grouped.scroller.is_mapped()) else {
        return;
    };
    let picked = win.selection.selection();
    let was = grouped.was.replace(picked.copy());
    // One left over after another was dropped stays where it is, and so does the keyboard.
    if picked.size() != 1 || was.contains(picked.nth(0)) {
        return;
    }
    let Some(entry) = win.entry_at(picked.nth(0)) else {
        return;
    };
    let tile = grouped
        .picks
        .borrow()
        .iter()
        .find(|(_, path)| *path == entry.path)
        .map(|(tile, _)| tile.clone());
    if let Some(tile) = tile {
        if grouped.focused(win).is_some() {
            tile.grab_focus();
        }
        grouped.reveal(&tile);
    }
}

impl Grouped {
    fn new(win: &Window) -> Rc<Self> {
        let content = gtk::Box::new(gtk::Orientation::Vertical, 16);
        content.add_css_class("recents-days");
        content.set_margin_start(20);
        content.set_margin_end(20);
        content.set_margin_top(20);
        content.set_margin_bottom(20);
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .hexpand(true)
            .vexpand(true)
            .child(&content)
            .build();
        scroller.add_css_class("recents-page");
        let thumbnails = win.app.thumbnails.clone();
        scroller
            .vadjustment()
            .connect_value_changed(move |_| thumbnails.nudge());
        views::typing(win, &scroller);
        scroller.add_controller(win.view_keys());
        let grouped = Rc::new(Self {
            scroller,
            content,
            picks: RefCell::default(),
            anchor: RefCell::default(),
            was: RefCell::new(gtk::Bitset::new_empty()),
        });
        grouped.keys(win);
        grouped.clicks(win);
        grouped
    }

    /// The file whose tile has the keyboard.
    fn focused(&self, win: &Window) -> Option<PathBuf> {
        let focus = GtkWindowExt::focus(&win.window)?;
        self.picks
            .borrow()
            .iter()
            .find(|(tile, _)| focus == *tile.upcast_ref::<gtk::Widget>() || focus.is_ancestor(tile))
            .map(|(_, path)| path.clone())
    }

    fn fill(&self, win: &Window, used: &HashMap<PathBuf, i64>) {
        self.picks.borrow_mut().clear();
        while let Some(child) = self.content.first_child() {
            self.content.remove(&child);
        }
        let (today, yesterday) = midnights();
        let (mut now, mut before, mut earlier) = (Vec::new(), Vec::new(), Vec::new());
        for position in 0..win.selection.n_items() {
            let Some(entry) = win.entry_at(position) else {
                continue;
            };
            let when = used.get(&entry.path).copied().unwrap_or_default();
            match day(when, today, yesterday) {
                Day::Today => now.push((entry, when)),
                Day::Yesterday => before.push(entry),
                Day::Earlier => earlier.push(entry),
            }
        }
        let rest = now.split_off(now.len().min(SHELF));
        if !now.is_empty() {
            self.content.append(&self.shelf(win, &now));
        }
        // What today has beyond the shelf follows it, under the same day.
        let rest: Vec<Entry> = rest.into_iter().map(|(entry, _)| entry).collect();
        for (heading, entries) in [
            (None, rest),
            (Some("Yesterday"), before),
            (Some("Earlier"), earlier),
        ] {
            if !entries.is_empty() {
                self.content.append(&self.day(win, heading, &entries));
            }
        }
    }

    /// Today's newest files, large, in the picture.
    fn shelf(&self, win: &Window, files: &[(Entry, i64)]) -> gtk::Overlay {
        let frame = kit::picture(SHELF_HEIGHT);
        frame.add_css_class("today");
        let title = gtk::Label::new(Some("Today"));
        title.add_css_class("today-title");
        title.set_halign(gtk::Align::Start);
        title.set_valign(gtk::Align::Start);
        title.set_margin_start(FIRST);
        title.set_margin_top(18);
        title.set_accessible_role(gtk::AccessibleRole::Heading);
        frame.add_overlay(&title);

        let row = flow(SHELF as u32, 24, 16);
        row.set_homogeneous(false);
        row.set_margin_start(FIRST);
        // Less at this end, so that the day as drawn (two pictures, three pages, one more picture) is one row.
        row.set_margin_end(FIRST / 2);
        row.set_margin_top(TOP);
        row.set_margin_bottom(16);
        row.set_valign(gtk::Align::Start);
        for (index, (entry, when)) in files.iter().enumerate() {
            row.append(&self.standing(win, entry, *when, index == 0));
        }
        no_stops(&row);
        frame.add_overlay(&row);
        // A narrow window wraps the row, and the picture grows with it.
        frame.set_measure_overlay(&row, true);
        frame
    }

    /// One file on the shelf: as it looks, its name, when it was used.
    fn standing(&self, win: &Window, entry: &Entry, when: i64, newest: bool) -> gtk::Box {
        let (width, height) = box_of(icons::art_of(entry), newest);
        let art = icons::icon(entry, width, height + SHADOW, &win.app.thumbnails);
        art.set_halign(gtk::Align::Start);
        art.set_valign(gtk::Align::End);
        art.set_vexpand(true);
        // Every file has the same room above its name, so that they stand on one floor.
        let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
        holder.set_size_request(width, HIGHEST + SHADOW);
        holder.set_margin_bottom(10 - SHADOW);
        holder.append(&art);
        let name = line(&entry.display_name(), "today-name");
        name.set_ellipsize(pango::EllipsizeMode::Middle);
        // The name takes the width of its file, not the other way round.
        name.set_max_width_chars(1);
        name.set_hexpand(true);
        let tile = gtk::Box::new(gtk::Orientation::Vertical, 0);
        tile.add_css_class("today-file");
        tile.set_size_request(width.max(NAME), -1);
        tile.set_tooltip_text(Some(&entry.name));
        tile.set_opacity(if entry.hidden { 0.45 } else { 1.0 });
        tile.append(&holder);
        tile.append(&name);
        views::picks(win, &tile, entry);
        self.picks
            .borrow_mut()
            .push((tile.clone(), entry.path.clone()));

        let at = u64::try_from(when)
            .ok()
            .map(|when| entry::date(Some(SystemTime::UNIX_EPOCH + Duration::from_secs(when))))
            .unwrap_or_default();
        speak::describe(&tile, &at);
        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        column.append(&tile);
        column.append(&line(&at, "today-when"));
        column
    }

    /// One day's tiles under its heading.
    fn day(&self, win: &Window, heading: Option<&str>, entries: &[Entry]) -> gtk::Box {
        let day = gtk::Box::new(gtk::Orientation::Vertical, 8);
        if let Some(heading) = heading {
            let heading = line(heading, "day");
            heading.set_accessible_role(gtk::AccessibleRole::Heading);
            day.append(&heading);
        }
        let tiles = flow(MOST as u32, 6, 4);
        for entry in entries {
            let tile = views::tile(win, entry);
            tiles.append(&tile);
            if let Ok(tile) = tile.downcast::<gtk::Box>() {
                self.picks.borrow_mut().push((tile, entry.path.clone()));
            }
        }
        no_stops(&tiles);
        day.append(&tiles);
        day
    }

    /// Scrolls so that the whole of `tile` is in sight.
    fn reveal(&self, tile: &gtk::Box) {
        if let Some(bounds) = tile.compute_bounds(&self.content) {
            let top = f64::from(bounds.y()) + f64::from(self.content.margin_top());
            self.scroller
                .vadjustment()
                .clamp_page(top, top + f64::from(bounds.height()));
        }
    }

    /// Where the file at `path` is in the window's selection.
    fn position(win: &Window, path: &PathBuf) -> Option<u32> {
        (0..win.selection.n_items()).find(|position| {
            win.entry_at(*position)
                .is_some_and(|entry| entry.path == *path)
        })
    }

    /// Picks everything from where the run started to `path`.
    fn run(&self, win: &Window, path: &PathBuf) -> bool {
        let from = self.anchor.borrow().clone();
        let ends = from
            .and_then(|from| Self::position(win, &from))
            .zip(Self::position(win, path));
        let Some((from, to)) = ends else {
            return false;
        };
        win.selection
            .select_range(from.min(to), from.abs_diff(to) + 1, true);
        true
    }

    /// The arrows move between the tiles as in the icon view, over the headings: they pick what they reach, with
    /// Shift a run of it, with Ctrl nothing, and Ctrl+Space then adds or drops the one they are on.
    fn keys(self: &Rc<Self>, win: &Window) {
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let (me, grouped) = (win.me.clone(), Rc::downgrade(self));
        keys.connect_key_pressed(move |_, key, _, state| {
            let (Some(win), Some(grouped)) = (me.upgrade(), Weak::upgrade(&grouped)) else {
                return glib::Propagation::Proceed;
            };
            // Alt and an arrow is Back, Forward and Up.
            if state.contains(gdk::ModifierType::ALT_MASK) {
                return glib::Propagation::Proceed;
            }
            // A rename field has its own arrows.
            let renaming = GtkWindowExt::focus(&win.window)
                .is_some_and(|focus| focus.is::<gtk::Text>() || focus.is::<gtk::Entry>());
            let Some(path) = grouped.focused(&win).filter(|_| !renaming) else {
                return glib::Propagation::Proceed;
            };
            let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
            if ctrl && key == gdk::Key::space {
                if let Some(position) = Self::position(&win, &path) {
                    if win.selection.is_selected(position) {
                        win.selection.unselect_item(position);
                    } else {
                        win.selection.select_item(position, false);
                    }
                    grouped.anchor.replace(Some(path));
                }
                return glib::Propagation::Stop;
            }
            let next = {
                let picks = grouped.picks.borrow();
                let places: Vec<(f32, f32)> = picks
                    .iter()
                    .map(|(tile, _)| {
                        tile.compute_bounds(&grouped.content)
                            .map_or((0.0, 0.0), |bounds| (bounds.x(), bounds.y()))
                    })
                    .collect();
                picks
                    .iter()
                    .position(|(_, other)| *other == path)
                    .and_then(|at| step(&places, at, key))
                    .and_then(|next| picks.get(next).cloned())
            };
            let Some((tile, to)) = next else {
                // An arrow at the edge stays where it is rather than leaving the page.
                let arrow = matches!(
                    key,
                    gdk::Key::Left | gdk::Key::Right | gdk::Key::Up | gdk::Key::Down
                );
                return if arrow {
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                };
            };
            tile.grab_focus();
            grouped.reveal(&tile);
            let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
            if grouped.anchor.borrow().is_none() {
                grouped.anchor.replace(Some(path));
            }
            if shift {
                grouped.run(&win, &to);
            } else if !ctrl {
                if let Some(position) = Self::position(&win, &to) {
                    win.selection.select_item(position, true);
                }
                grouped.anchor.replace(Some(to));
            }
            glib::Propagation::Stop
        });
        self.scroller.add_controller(keys);
    }

    /// The clicks the tiles don't have: a Shift+click picks a run, and on bare ground a click drops what is picked
    /// and the right button brings the folder's menu.
    fn clicks(self: &Rc<Self>, win: &Window) {
        let click = gtk::GestureClick::builder().button(0).build();
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        let (me, grouped) = (win.me.clone(), Rc::downgrade(self));
        click.connect_pressed(move |gesture, _, x, y| {
            let (Some(win), Some(grouped)) = (me.upgrade(), Weak::upgrade(&grouped)) else {
                return;
            };
            let under = grouped.content.pick(x, y, gtk::PickFlags::DEFAULT);
            let on = under.and_then(|under| {
                grouped
                    .picks
                    .borrow()
                    .iter()
                    .find(|(tile, _)| {
                        // With the time under a file on the shelf: it is no bare ground.
                        tile.parent()
                            .is_some_and(|cell| under == cell || under.is_ancestor(&cell))
                    })
                    .map(|(_, path)| path.clone())
            });
            let state = gesture.current_event_state();
            match (on, gesture.current_button()) {
                (Some(path), gdk::BUTTON_PRIMARY) => {
                    if state.contains(gdk::ModifierType::SHIFT_MASK) && grouped.run(&win, &path) {
                        gesture.set_state(gtk::EventSequenceState::Claimed);
                    } else {
                        grouped.anchor.replace(Some(path));
                    }
                }
                (None, gdk::BUTTON_PRIMARY) => {
                    win.selection.unselect_all();
                }
                (None, gdk::BUTTON_SECONDARY) => {
                    win.selection.unselect_all();
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                    menus::context_menu(&win, None, grouped.content.upcast_ref(), x, y);
                }
                _ => {}
            }
        });
        // On what scrolls, so that the scroll bar's clicks are its own.
        self.content.add_controller(click);
    }
}

/// A row of things that wraps, packed from the left.
fn flow(most: u32, across: u32, down: u32) -> gtk::FlowBox {
    gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .homogeneous(true)
        .min_children_per_line(1)
        .max_children_per_line(most)
        .column_spacing(across)
        .row_spacing(down)
        .halign(gtk::Align::Start)
        .build()
}

/// The keyboard goes to what is in a flow box, never to the box's own cells.
fn no_stops(flow: &gtk::FlowBox) {
    let mut child = flow.first_child();
    while let Some(cell) = child {
        cell.set_focusable(false);
        child = cell.next_sibling();
    }
}

/// The box a file of this kind is drawn in on the shelf: a picture wide, the newest one wider, a page upright.
fn box_of(art: Art, newest: bool) -> (i32, i32) {
    match art {
        Art::Picture if newest => (180, 120),
        Art::Picture => (150, 100),
        Art::Video | Art::Slides => (150, 85),
        Art::Report => (95, 126),
        Art::Table => (86, 114),
        Art::Code => (79, 104),
        Art::Audio => (100, 72),
        Art::Notes | Art::Zip | Art::Blank => (89, 118),
    }
}

/// One line of words, cut short when there is no room.
fn line(words: &str, class: &str) -> gtk::Label {
    let label = gtk::Label::new(Some(words));
    label.add_css_class(class);
    label.set_xalign(0.0);
    label.set_ellipsize(pango::EllipsizeMode::End);
    label
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use gtk::glib::translate::IntoGlib;

    use super::*;
    use crate::{App, nav};

    #[test]
    fn newest_first_once_each_and_only_what_is_there() {
        let dir = std::env::temp_dir().join(format!("autark-recents-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("folder")).unwrap();
        for file in ["old.txt", "new.txt", "middle.txt"] {
            std::fs::write(dir.join(file), "").unwrap();
        }
        let at = |name: &str, when: i64| (dir.join(name), when);
        let used = vec![
            at("old.txt", 10),
            at("new.txt", 30),
            at("gone.txt", 40),
            at("folder", 50),
            at("middle.txt", 20),
            at("new.txt", 5),
        ];
        let names = |most| {
            newest(used.clone(), most)
                .into_iter()
                .map(|(entry, when)| (entry.name, when))
                .collect::<Vec<_>>()
        };
        let named = |name: &str, when| (name.to_owned(), when);
        assert_eq!(
            names(MOST),
            [
                named("new.txt", 30),
                named("middle.txt", 20),
                named("old.txt", 10)
            ]
        );
        assert_eq!(names(1), [named("new.txt", 30)]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_is_of_today_yesterday_or_earlier() {
        let (today, yesterday) = (200_000, 113_600);
        for (when, expected) in [
            (300_000, Day::Today),
            (today, Day::Today),
            (today - 1, Day::Yesterday),
            (yesterday, Day::Yesterday),
            (yesterday - 1, Day::Earlier),
            (0, Day::Earlier),
        ] {
            assert_eq!(day(when, today, yesterday), expected, "{when}");
        }
    }

    #[test]
    fn arrows_go_along_the_rows_and_over_the_headings() {
        // A shelf of three, then a day of five in rows of four.
        let places = [
            (0.0, 60.0),
            (200.0, 60.0),
            (400.0, 62.0),
            (0.0, 300.0),
            (154.0, 300.0),
            (308.0, 300.0),
            (462.0, 300.0),
            (0.0, 430.0),
        ];
        let go = |at, key| step(&places, at, key);
        assert_eq!(go(2, gdk::Key::Right), Some(3), "over the heading");
        assert_eq!(go(3, gdk::Key::Left), Some(2));
        assert_eq!(go(0, gdk::Key::Left), None);
        assert_eq!(go(7, gdk::Key::Right), None);
        assert_eq!(go(1, gdk::Key::Down), Some(4), "the nearest across");
        assert_eq!(go(6, gdk::Key::Down), Some(7));
        assert_eq!(go(5, gdk::Key::Up), Some(2));
        assert_eq!(go(7, gdk::Key::Up), Some(3));
        assert_eq!(go(2, gdk::Key::Up), None);
        assert_eq!(go(4, gdk::Key::Home), Some(0));
        assert_eq!(go(4, gdk::Key::End), Some(7));
        assert_eq!(go(4, gdk::Key::a), None);
    }

    fn until(done: impl Fn() -> bool) -> bool {
        let context = glib::MainContext::default();
        let end = Instant::now() + Duration::from_secs(5);
        while !done() && Instant::now() < end {
            context.iteration(false);
        }
        done()
    }

    /// GTK's list of recent files, written before GTK reads it: `files` by name and how many days ago.
    fn used_lately(folder: &std::path::Path, files: &[(&str, i32)]) {
        let now = glib::DateTime::now_local().unwrap();
        let mut marks = String::new();
        for (minutes, (name, days)) in files.iter().enumerate() {
            let when = now
                .add_days(-days)
                .and_then(|when| when.add_seconds(-(minutes as f64)))
                .and_then(|when| when.to_utc())
                .and_then(|when| when.format("%Y-%m-%dT%H:%M:%SZ"))
                .unwrap();
            // Bytes of no kind any app takes.
            std::fs::write(folder.join(name), [0u8, 1, 2, 3]).unwrap();
            let uri = gio::File::for_path(folder.join(name)).uri();
            marks.push_str(&format!(
                r#"<bookmark href="{uri}" added="{when}" modified="{when}" visited="{when}"><info><metadata owner="http://freedesktop.org"><mime:mime-type type="text/plain"/><bookmark:applications><bookmark:application name="test" exec="&apos;test %u&apos;" modified="{when}" count="1"/></bookmark:applications></metadata></info></bookmark>"#
            ));
        }
        let data = glib::user_data_dir();
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(
            data.join("recently-used.xbel"),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><xbel version="1.0" xmlns:bookmark="http://www.freedesktop.org/standards/desktop-bookmarks" xmlns:mime="http://www.freedesktop.org/standards/shared-mime-info">{marks}</xbel>"#
            ),
        )
        .unwrap();
    }

    /// The controller of type `T` on `widget` that `wanted` accepts.
    fn controller<T: IsA<gtk::EventController> + IsA<glib::Object>>(
        widget: &impl IsA<gtk::Widget>,
        wanted: impl Fn(&T) -> bool,
    ) -> T {
        let all = widget.observe_controllers();
        (0..all.n_items())
            .filter_map(|n| all.item(n).and_downcast::<T>())
            .find(|found| wanted(found))
            .expect("the controller")
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME (tests/look/files.sh)"]
    fn keys_menu_drag_and_picking_several_act_on_the_right_file_under_its_day() {
        let home = glib::home_dir();
        assert!(
            home.starts_with("/tmp") && glib::user_data_dir().starts_with("/tmp"),
            "run in a throwaway HOME, not {}",
            home.display()
        );
        let folder = home.join("recents-test");
        std::fs::create_dir_all(&folder).unwrap();
        // No app opens these, so Enter starts nothing.
        let names = ["a.zzq", "b.zzq", "c.zzq", "d.zzq", "e.zzq"];
        used_lately(
            &folder,
            &[
                (names[0], 0),
                (names[1], 0),
                (names[2], 0),
                (names[3], 1),
                (names[4], 9),
            ],
        );
        gtk::init().expect("a display");
        autark_common::app::install(crate::CSS);
        let app = gtk::Application::builder()
            .application_id("org.autark.Files.RecentsTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let shared = App::new(crate::state::State::load());
        let win = Window::new(&app, &shared, Location::Folder(folder.clone()));
        win.window.present();
        win.grid_button.set_active(true);
        nav::go(&win, Location::Recents, true);
        let grouped = || win.part::<Part>().page.borrow().clone();
        assert!(until(|| {
            grouped()
                .is_some_and(|page| page.picks.borrow().len() == 5 && page.scroller.is_mapped())
        }));
        let page = grouped().unwrap();
        let tile = |at: usize| page.picks.borrow()[at].0.clone();
        let picked = || {
            win.selected()
                .iter()
                .map(|entry| entry.name.clone())
                .collect::<Vec<_>>()
        };
        let focused = || {
            page.focused(&win)
                .map(|path| path.file_name().unwrap().to_owned())
        };
        let keys: gtk::EventControllerKey =
            controller(&page.scroller, |keys: &gtk::EventControllerKey| {
                keys.propagation_phase() == gtk::PropagationPhase::Capture
            });
        let press = |keys: &gtk::EventControllerKey, key: gdk::Key, state: gdk::ModifierType| {
            keys.emit_by_name::<bool>("key-pressed", &[&key.into_glib(), &0u32, &state])
        };
        let none = gdk::ModifierType::empty();

        // The arrows go by where the tiles stand, so the days must have been laid out.
        assert!(until(|| {
            tile(4)
                .compute_bounds(&page.content)
                .is_some_and(|bounds| bounds.y() > 0.0)
        }));

        // Today's last on the shelf, then over the heading into yesterday.
        tile(2).grab_focus();
        assert!(until(|| focused().is_some_and(|name| name == "c.zzq")));
        press(&keys, gdk::Key::Right, none);
        assert_eq!(focused().unwrap(), "d.zzq");
        assert_eq!(picked(), ["d.zzq"]);
        press(&keys, gdk::Key::Down, none);
        assert_eq!(focused().unwrap(), "e.zzq");
        press(&keys, gdk::Key::Up, none);
        assert_eq!(picked(), ["d.zzq"]);
        // Several: with Shift a run, with Ctrl one more.
        press(&keys, gdk::Key::Left, gdk::ModifierType::SHIFT_MASK);
        assert_eq!(picked(), ["c.zzq", "d.zzq"]);
        press(&keys, gdk::Key::Home, gdk::ModifierType::CONTROL_MASK);
        press(&keys, gdk::Key::space, gdk::ModifierType::CONTROL_MASK);
        assert_eq!(picked(), ["a.zzq", "c.zzq", "d.zzq"]);

        // Space picks the one it is on, Enter opens that one.
        let own = |at: usize| {
            controller::<gtk::EventControllerKey>(&tile(at), |keys| {
                keys.propagation_phase() == gtk::PropagationPhase::Bubble
            })
        };
        press(&own(1), gdk::Key::space, none);
        assert_eq!(picked(), ["b.zzq"]);
        // And shows it, as Space does everywhere: again puts it away.
        let over = || {
            crate::dialog::testing::all::<gtk::Box>(&win.sheet)
                .into_iter()
                .any(|found| found.has_css_class("quicklook") && found.is_mapped())
        };
        assert!(until(over), "Quick Look");
        gtk::prelude::WidgetExt::activate_action(&win.window, "win.quick-look", None).unwrap();
        assert!(until(|| !over()));
        // Typing a name takes the keyboard to it, not only the selection.
        let typed: gtk::EventControllerKey =
            controller(&page.scroller, |keys: &gtk::EventControllerKey| {
                keys.propagation_phase() == gtk::PropagationPhase::Bubble
            });
        press(&typed, gdk::Key::d, none);
        assert_eq!(picked(), ["d.zzq"]);
        assert_eq!(focused().unwrap(), "d.zzq");
        let opened = Rc::new(std::cell::Cell::new(None));
        let at = opened.clone();
        win.grid
            .connect_activate(move |_, position| at.set(Some(position)));
        press(&own(4), gdk::Key::Return, none);
        let entry = opened.get().and_then(|position| win.entry_at(position));
        assert_eq!(entry.unwrap().name, "e.zzq");

        // A drag carries its own file.
        let drag: gtk::DragSource = controller(&tile(3), |_| true);
        let carried = drag
            .emit_by_name::<Option<gdk::ContentProvider>>("prepare", &[&0.0f64, &0.0f64])
            .and_then(|content| content.value(gdk::FileList::static_type()).ok())
            .and_then(|value| value.get::<gdk::FileList>().ok())
            .map(|list| list.files());
        let carried: Vec<_> = carried.unwrap().iter().filter_map(FileExt::path).collect();
        assert_eq!(carried, [folder.join("d.zzq")]);

        // The menu is for the file it is asked on.
        let click: gtk::GestureClick = controller(&tile(0), |click: &gtk::GestureClick| {
            click.button() == gdk::BUTTON_SECONDARY
        });
        click.emit_by_name::<()>("pressed", &[&1i32, &4.0f64, &4.0f64]);
        assert_eq!(picked(), ["a.zzq"]);
        win.window.close();
    }

    /// R1: the days lie over the views, and the views' keys did nothing on a file of theirs.
    #[test]
    #[ignore = "needs a display and a throwaway HOME (tests/look/files.sh)"]
    fn the_views_keys_act_on_a_days_tile() {
        let home = glib::home_dir();
        assert!(
            home.starts_with("/tmp") && glib::user_data_dir().starts_with("/tmp"),
            "run in a throwaway HOME, not {}",
            home.display()
        );
        let folder = home.join("recents-keys");
        std::fs::create_dir_all(&folder).unwrap();
        used_lately(&folder, &[("a.zzq", 0), ("b.zzq", 0)]);
        gtk::init().expect("a display");
        autark_common::app::install(crate::CSS);
        let app = gtk::Application::builder()
            .application_id("org.autark.Files.RecentsKeysTest")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let shared = App::new(crate::state::State::load());
        let win = Window::new(&app, &shared, Location::Folder(folder.clone()));
        win.window.present();
        win.grid_button.set_active(true);
        nav::go(&win, Location::Recents, true);
        let grouped = || win.part::<Part>().page.borrow().clone();
        assert!(until(|| {
            grouped()
                .is_some_and(|page| page.picks.borrow().len() == 2 && page.scroller.is_mapped())
        }));
        let (tile, path) = grouped().unwrap().picks.borrow()[0].clone();
        assert!(until(|| tile.grab_focus()));
        crate::listing::select_paths(&win, std::slice::from_ref(&path));
        assert!(until(|| win.selected().len() == 1));

        assert!(win.press_view_key("<Control>c"), "Ctrl+C");
        let copied = win
            .window
            .clipboard()
            .content()
            .and_then(|content| content.value(gdk::FileList::static_type()).ok())
            .and_then(|value| value.get::<gdk::FileList>().ok())
            .map(|list| list.files());
        let copied: Vec<_> = copied.unwrap().iter().filter_map(FileExt::path).collect();
        assert_eq!(copied, std::slice::from_ref(&path));

        assert!(win.press_view_key("F2"), "F2");
        assert!(until(|| {
            GtkWindowExt::focus(&win.window)
                .is_some_and(|focus| focus.is::<gtk::Text>() && focus.is_ancestor(&tile))
        }));
        crate::edit::cancel_rename(&win);
        assert!(until(|| tile.grab_focus()));

        assert!(win.press_view_key("Delete"), "Delete");
        assert!(until(|| !path.exists()));
        win.window.close();
    }
}

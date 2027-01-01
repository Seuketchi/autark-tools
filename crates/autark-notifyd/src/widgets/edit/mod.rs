//! Edit mode on the desktop: a layer of its own over everything, with the free places, each widget with what can be
//! done to it, and the gallery. It is the one time the widgets take the keyboard, and each change is written to
//! `widgets.toml` as it is made.

mod drag;
mod gallery;

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use autark_common::desk::Rect;
use autark_common::{motion, theme};
use gtk::prelude::*;
use gtk::{cairo, gdk, gio, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use super::grid::{self, Place, Size};
use super::menu::Choice;
use super::settings::Settings;
use super::{Sources, desktop, frame, manor, pace};

/// The gallery's size on a screen that holds it. It stands where the dock did, down to the dock's own gap from the
/// screen's edge, so that none of the dock shows under it.
const GALLERY: (i32, i32) = (1120, 282);
const BELOW: i32 = 6;
/// The room beside the gallery on a narrower screen.
const BESIDE: i32 = 16;
/// The size buttons' width, which centres them under their widget.
const SIZES: i32 = 232;
/// How far the gallery steps down, as edit.css has it: its header stays, with Done.
const LOWERED: i32 = 220;
/// A widget, or a size of one, that the screen has no places left for.
const NO_ROOM: &str = "No room.";

thread_local! {
    static EDITOR: RefCell<Option<Rc<Editor>>> = const { RefCell::new(None) };
}

/// `EditWidgets` on D-Bus, and Settings' "Edit widgets…": turns the widgets on if they were off.
pub fn open(sources: &Rc<Sources>) {
    if EDITOR.with_borrow(Option::is_some) {
        return;
    }
    let Some(app) = gio::Application::default().and_downcast::<gtk::Application>() else {
        eprintln!("notifyd: edit mode: no application to open it in");
        return;
    };
    sources.change_settings(|settings| settings.desktop = true);
    sources.set_editing(true);
    // Not over a locked session.
    if !sources.editing.get() {
        return;
    }
    // With no Manor widget out nobody watches the manor, and the gallery needs to know whether there is one.
    let watched = sources
        .settings
        .with(|settings| pace::wanted(settings, false).manor);
    if !watched {
        glib::spawn_future_local(manor::peek(sources.manor.clone()));
    }
    EDITOR.set(Some(Editor::new(&app, sources)));
}

struct Editor {
    sources: Weak<Sources>,
    window: gtk::ApplicationWindow,
    fixed: gtk::Fixed,
    /// The gallery's half that shows.
    group: Cell<Group>,
    /// The widget that keys and size buttons act on.
    selected: RefCell<Option<String>>,
    /// What can have the keyboard, as drawn.
    targets: RefCell<Vec<(Target, gtk::Widget)>>,
    /// Each widget's size buttons.
    bars: RefCell<Vec<(String, gtk::Box)>>,
    /// The widgets as drawn.
    drawn: RefCell<Vec<Place>>,
    /// The dashed places, and what they are drawn on.
    free: Rc<RefCell<Vec<(i32, i32)>>>,
    dashed: RefCell<Option<gtk::DrawingArea>>,
    /// What the pointer has hold of.
    hand: drag::Hand,
    /// Why the last change asked for was not made.
    refused: Cell<Option<&'static str>>,
    /// The gallery as drawn, and where it is when up.
    sheet: RefCell<Option<(gtk::Overlay, Rect)>>,
    /// Where each widget is on screen.
    spots: RefCell<Vec<(String, Rect)>>,
    /// The gallery's button holds it down.
    held_down: Cell<bool>,
    /// Where the pointer is taken: the room and the gallery. The bar, and the dock beside it, stay usable.
    taken: RefCell<cairo::Region>,
    /// What gets the keyboard once drawn again; else what has it keeps it.
    focus_next: RefCell<Option<Target>>,
    /// A redraw is on its way.
    pending: Cell<bool>,
    closed: Cell<bool>,
    me: Weak<Self>,
}

impl Editor {
    fn new(app: &gtk::Application, sources: &Rc<Sources>) -> Rc<Self> {
        let window = gtk::ApplicationWindow::new(app);
        window.init_layer_shell();
        window.set_layer(Layer::Top);
        window.set_namespace(Some("autark-widgets-edit"));
        for edge in [Edge::Top, Edge::Right, Edge::Bottom, Edge::Left] {
            window.set_anchor(edge, true);
        }
        window.set_exclusive_zone(-1);
        for class in ["notifications", "desktop-widgets", "edit-widgets"] {
            window.add_css_class(class);
        }
        crate::frost::mark(&window, false);
        let fixed = gtk::Fixed::new();
        window.set_child(Some(&fixed));
        let editor = Rc::new_cyclic(|me| Self {
            sources: Rc::downgrade(sources),
            window,
            fixed,
            group: Cell::default(),
            selected: RefCell::default(),
            targets: RefCell::default(),
            bars: RefCell::default(),
            drawn: RefCell::default(),
            free: Rc::default(),
            dashed: RefCell::default(),
            hand: drag::Hand::default(),
            refused: Cell::default(),
            sheet: RefCell::default(),
            spots: RefCell::default(),
            held_down: Cell::default(),
            taken: RefCell::new(cairo::Region::create()),
            focus_next: RefCell::default(),
            pending: Cell::default(),
            closed: Cell::default(),
            me: me.clone(),
        });
        editor.listen(sources);
        editor.take_pointer();
        editor.draw();
        editor.window.present();
        // GTK picks the first widget by itself. Nothing is selected until it is asked for.
        gtk::prelude::GtkWindowExt::set_focus(&editor.window, None::<&gtk::Widget>);
        editor.selected.replace(None);
        editor.show_selection();
        let window = editor.window.clone();
        // After the first frame, so that what slides and fades in has somewhere to come from.
        glib::timeout_add_local_once(std::time::Duration::from_millis(30), move || {
            window.add_css_class("open");
        });
        editor
    }

    fn listen(&self, sources: &Rc<Sources>) {
        let me = self.me.clone();
        let later = move || {
            if let Some(me) = me.upgrade() {
                me.later();
            }
        };
        let again = later.clone();
        sources.editing.watch(&self.window, move |_, _| again());
        let again = later.clone();
        sources.settings.watch(&self.window, move |_, _| again());
        let again = later.clone();
        sources.stage.watch(&self.window, move |_, _| again());
        let again = later.clone();
        let me = self.me.clone();
        sources.unsaved.watch(&self.window, move |_, &unsaved| {
            if unsaved && let Some(me) = me.upgrade() {
                me.say("Changes can’t be saved.");
            }
            again();
        });
        // Only what changes which previews are live, or whether there is a Manor half: the cards see to the rest.
        let held = Cell::new(None);
        sources.manor.watch(&self.window, move |_, snapshot| {
            let now = (
                manor::has_account(snapshot.as_ref()),
                gallery::readable(snapshot.as_ref()),
            );
            if held.replace(Some(now)) != Some(now) {
                later();
            }
        });

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let me = self.me.clone();
        keys.connect_key_pressed(move |_, key, _, modifiers| match me.upgrade() {
            Some(me) if me.press(key, modifiers) => glib::Propagation::Stop,
            _ => glib::Propagation::Proceed,
        });
        self.window.add_controller(keys);
        let me = self.me.clone();
        self.window.connect_focus_widget_notify(move |_| {
            if let Some(me) = me.upgrade() {
                me.select();
            }
        });
        let me = self.me.clone();
        self.window.connect_realize(move |window| {
            let Some(surface) = window.surface() else {
                return;
            };
            let held = me.clone();
            surface.frame_clock().connect_after_paint(move |_| {
                if let Some(me) = held.upgrade() {
                    me.hold_keyboard();
                }
            });
            let me = me.clone();
            surface.connect_layout(move |surface, _, _| {
                if let Some(me) = me.upgrade() {
                    surface.set_input_region(Some(&me.taken.borrow()));
                }
            });
        });
        self.window
            .connect_unmap(|window| window.set_keyboard_mode(KeyboardMode::None));
    }

    /// Takes the keyboard and holds it, once a frame with the widgets in it has been painted: a daemon that hangs
    /// before then holds it over nothing anyone can see. Held, because a bar popover or a new window would otherwise
    /// leave Delete and Escape to a window behind edit mode.
    fn hold_keyboard(&self) {
        if !self.closed.get()
            && self.window.is_mapped()
            && self.fixed.first_child().is_some()
            && self.window.keyboard_mode() != KeyboardMode::Exclusive
        {
            self.window.set_keyboard_mode(KeyboardMode::Exclusive);
        }
    }

    fn later(&self) {
        if self.pending.replace(true) {
            return;
        }
        let me = self.me.clone();
        glib::idle_add_local_once(move || {
            if let Some(me) = me.upgrade() {
                me.pending.set(false);
                me.draw();
            }
        });
    }

    /// What has the keyboard.
    fn focused(&self) -> Option<Target> {
        let focus = gtk::prelude::GtkWindowExt::focus(&self.window)?;
        self.targets
            .borrow()
            .iter()
            .find(|(_, widget)| focus == *widget || focus.is_ancestor(widget))
            .map(|(target, _)| target.clone())
    }

    /// The selected widget is the one that has the keyboard, or whose size buttons do.
    fn select(&self) {
        let selected = match self.focused() {
            Some(Target::Widget(kind) | Target::Size(kind, _)) => Some(kind),
            Some(_) => None,
            // Nothing has it while what had it is drawn again.
            None => return,
        };
        // The keyboard on the previews brings them back.
        if matches!(self.focused(), Some(Target::Item(_) | Target::Group(_))) {
            self.held_down.set(false);
        }
        self.selected.replace(selected);
        self.show_selection();
    }

    fn show_selection(&self) {
        let selected = self.selected.borrow();
        for (target, widget) in self.targets.borrow().iter() {
            if let Target::Widget(kind) = target {
                if selected.as_deref() == Some(kind) {
                    widget.add_css_class("picked");
                } else {
                    widget.remove_css_class("picked");
                }
            }
        }
        for (kind, bar) in self.bars.borrow().iter() {
            bar.set_visible(selected.as_deref() == Some(kind));
        }
        drop(selected);
        self.place_gallery();
    }

    /// Steps the gallery down to its header or brings it back, and takes the pointer where it then is. A widget under
    /// it can then be reached, and so can a place under it.
    fn place_gallery(&self) {
        let (Some((sheet, gallery)), Some(sources)) =
            (self.sheet.borrow().clone(), self.sources.upgrade())
        else {
            return;
        };
        if self.closed.get() {
            return;
        }
        let picked = self.selected.borrow().as_ref().and_then(|kind| {
            let spots = self.spots.borrow();
            let spot = spots.iter().find(|(held, _)| held == kind);
            spot.map(|&(_, at)| at)
        });
        let down = self.hand.holds() || steps_down(self.held_down.get(), picked, gallery);
        if down {
            sheet.add_css_class("lowered");
        } else {
            sheet.remove_css_class("lowered");
        }
        for (target, widget) in self.targets.borrow().iter() {
            if *target == Target::Lower
                && let Some(button) = widget.downcast_ref::<gtk::Button>()
            {
                gallery::lower_says(button, down);
            }
        }
        let mut shown = gallery;
        if down {
            shown.y += LOWERED;
        }
        let taken = cairo::Region::create();
        for part in [sources.stage.get().room, shown] {
            let part = cairo::RectangleInt::new(part.x, part.y, part.width, part.height);
            if let Err(err) = taken.union_rectangle(&part) {
                eprintln!("notifyd: edit mode's clickable room: {err}");
            }
        }
        if let Some(surface) = self.window.surface() {
            surface.set_input_region(Some(&taken));
        }
        self.taken.replace(taken);
    }

    /// The gallery's button: down, for the pointer to take what is under it, and up again.
    fn toggle_gallery(&self) {
        let sheet = self.sheet.borrow();
        let down = sheet
            .as_ref()
            .is_some_and(|(sheet, _)| sheet.has_css_class("lowered"));
        drop(sheet);
        self.held_down.set(!down);
        if down {
            // Or the widget picked under it would hold it down.
            if matches!(self.focused(), Some(Target::Widget(_) | Target::Size(..))) {
                gtk::prelude::GtkWindowExt::set_focus(&self.window, None::<&gtk::Widget>);
            }
            self.selected.replace(None);
        }
        self.show_selection();
    }

    fn focus(&self, target: &Target) {
        let widget = self
            .targets
            .borrow()
            .iter()
            .find(|(held, _)| held == target)
            .map(|(_, widget)| widget.clone());
        if let Some(widget) = widget {
            widget.grab_focus();
        }
    }

    /// A key pressed; says whether it was ours.
    fn press(&self, key: gdk::Key, modifiers: gdk::ModifierType) -> bool {
        // An open menu has its keys first, Escape among them.
        if self.hand.menu_open() {
            return false;
        }
        // With something in the hand no key acts on another widget; Escape still leaves.
        if self.hand.holds() && key != gdk::Key::Escape {
            return true;
        }
        let on = self.focused();
        if key == gdk::Key::Tab || key == gdk::Key::ISO_Left_Tab {
            let back =
                key == gdk::Key::ISO_Left_Tab || modifiers.contains(gdk::ModifierType::SHIFT_MASK);
            let order = {
                let targets = self.targets.borrow();
                let items: Vec<&str> = targets
                    .iter()
                    .filter_map(|(target, widget)| match target {
                        Target::Item(kind) if widget.is_sensitive() => Some(kind.as_str()),
                        _ => None,
                    })
                    .collect();
                let groups = targets
                    .iter()
                    .any(|(target, _)| matches!(target, Target::Group(_)));
                order(
                    &self.drawn.borrow(),
                    self.selected.borrow().as_deref(),
                    groups,
                    &items,
                )
            };
            if let Some(target) = next(&order, on.as_ref(), back) {
                self.window.set_focus_visible(true);
                self.focus(&target);
            }
            return true;
        }
        match act(key, on.as_ref()) {
            Some(Act::Leave) => self.close(),
            Some(Act::Step(kind, way)) => {
                let moved = kind.clone();
                if self.change(move |settings, board| step(settings, board, &moved, way)) {
                    self.tell(&kind);
                } else {
                    self.say("No room that way.");
                }
            }
            Some(Act::Remove(kind)) => {
                // Its place in the gallery, so that Enter puts it back and a second Delete takes nothing.
                self.group.set(gallery::group_of(&kind));
                *self.focus_next.borrow_mut() = Some(Target::Item(kind.clone()));
                self.take_off(&kind);
            }
            None => return false,
        }
        true
    }

    /// A change of the choices, shown at once and written to them as the file has them. Says what `change` did.
    fn change(&self, change: impl Fn(&mut Settings, &Board) -> bool + Send + 'static) -> bool {
        let Some(sources) = self.sources.upgrade() else {
            return false;
        };
        self.refused.set(None);
        changed(&sources, change)
    }

    /// Takes the widget of `kind` off the desktop.
    fn take_off(&self, kind: &str) {
        let taken = kind.to_owned();
        self.change(move |settings, _| {
            remove(settings, &taken);
            true
        });
        self.tell(kind);
    }

    /// Says under the gallery's title, and aloud, why a change was not made.
    fn refuse(&self, why: &'static str) {
        self.refused.set(Some(why));
        self.say(why);
    }

    /// For whoever hears the screen rather than sees it.
    fn say(&self, words: &str) {
        autark_common::a11y::announce(
            &self.window,
            words,
            gtk::AccessibleAnnouncementPriority::Medium,
        );
    }

    /// Announces where the widget of `kind` now is, or that it has gone.
    fn tell(&self, kind: &str) {
        let Some(sources) = self.sources.upgrade() else {
            return;
        };
        let account = sources
            .manor
            .with(|snapshot| manor::has_account(snapshot.as_ref()));
        let room = sources.stage.get().room;
        let board = Board::new(&sources.settings.get(), account, room);
        self.say(&news(&board.drawn, kind));
    }

    fn add(&self, kind: &str) {
        let added = kind.to_owned();
        if self.change(move |settings, board| add(settings, board, &added)) {
            *self.focus_next.borrow_mut() = Some(Target::Widget(kind.to_owned()));
        } else {
            self.refuse(NO_ROOM);
        }
    }

    fn show_group(&self, group: Group) {
        self.group.set(group);
        self.later();
    }

    fn draw(&self) {
        let Some(sources) = self.sources.upgrade() else {
            return;
        };
        if self.closed.get() {
            return;
        }
        let settings = sources.settings.get();
        if !sources.editing.get() || !settings.desktop {
            self.close();
            return;
        }
        // A redraw would take what is held out of the hand: it waits until that is let go.
        if self.hand.holds() {
            return;
        }
        let desktop::Stage { room, screen } = sources.stage.get();
        // Not drawn until the desktop has said where.
        if screen == (0, 0) {
            return;
        }
        if let Some(monitor) = desktop::first_monitor()
            && self.window.monitor().as_ref() != Some(&monitor)
        {
            self.window.set_monitor(Some(&monitor));
            // Its screen going away ends edit mode: Wayfire moves the layer elsewhere and leaves the keys behind.
            let me = self.me.clone();
            monitor.connect_invalidate(move |_| {
                if let Some(me) = me.upgrade() {
                    me.close();
                }
            });
        }
        let focus = self.focus_next.take().or_else(|| self.focused());
        self.targets.borrow_mut().clear();
        self.bars.borrow_mut().clear();
        self.hand.clear();
        while let Some(child) = self.fixed.first_child() {
            self.fixed.remove(&child);
        }
        let account = sources
            .manor
            .with(|snapshot| manor::has_account(snapshot.as_ref()));
        let cards = desktop::cards(&settings, account, room);
        let drawn: Vec<Place> = cards.iter().map(|(place, _)| place.clone()).collect();

        let places = self.places(room);
        self.fixed
            .put(&places, f64::from(room.x), f64::from(room.y));
        self.dashed.replace(Some(places));
        self.dash(&drawn, room);
        for (place, at) in &cards {
            let Some(card) = sources.card(place) else {
                continue;
            };
            let shape = drag::Shape::new(&sources, &card, *at);
            let holder = shape.holder.clone();
            holder.update_property(&[gtk::accessible::Property::Label(&described(place))]);
            self.fixed.put(&holder, f64::from(at.x), f64::from(at.y));
            self.hand
                .shapes
                .borrow_mut()
                .push((place.kind.clone(), shape));
            self.targets
                .borrow_mut()
                .push((Target::Widget(place.kind.clone()), holder.upcast()));
        }
        for (place, at) in &cards {
            let minus = self.minus(&place.kind);
            self.fixed
                .put(&minus, f64::from(at.x - 14), f64::from(at.y - 14));
            self.hand
                .tools
                .borrow_mut()
                .push((place.kind.clone(), minus.upcast()));
            self.add_corner(&place.kind, *at);
        }

        let width = GALLERY.0.min(screen.0 - 2 * BESIDE);
        let gallery = Rect {
            x: (screen.0 - width) / 2,
            y: screen.1 - GALLERY.1 - BELOW,
            width,
            height: GALLERY.1,
        };
        let (sheet, targets) = gallery::build(self, &sources, &settings, &drawn, account, gallery);
        self.fixed
            .put(&sheet, f64::from(gallery.x), f64::from(gallery.y));
        self.targets.borrow_mut().extend(targets);

        for (place, at) in &cards {
            let (bar, targets) = self.size_buttons(place);
            self.fixed.put(
                &bar,
                f64::from(at.x + at.width / 2 - SIZES / 2),
                f64::from(drag::bar_top(*at)),
            );
            self.targets.borrow_mut().extend(targets);
            self.hand
                .tools
                .borrow_mut()
                .push((place.kind.clone(), bar.clone().upcast()));
            self.bars.borrow_mut().push((place.kind.clone(), bar));
        }
        self.drawn.replace(drawn);
        self.spots.replace(
            cards
                .iter()
                .map(|(place, at)| (place.kind.clone(), *at))
                .collect(),
        );
        self.sheet.replace(Some((sheet, gallery)));

        self.show_selection();
        if let Some(focus) = focus {
            self.focus(&focus);
        }
        self.settle();
    }

    /// Dashes the places `drawn` leaves free.
    fn dash(&self, drawn: &[Place], room: Rect) {
        let (columns, rows) = grid::places(room.width, room.height);
        let free = (0..rows)
            .flat_map(|row| (0..columns).map(move |column| (column, row)))
            .filter(|&(column, row)| grid::free_at(drawn, Size::Small, column, row, columns, rows))
            .map(|(column, row)| grid::origin(column, row))
            .collect();
        self.free.replace(free);
        if let Some(area) = &*self.dashed.borrow() {
            area.queue_draw();
        }
    }

    /// The dashed outlines of the free places in `room`. A click on bare grid lets the selection go.
    fn places(&self, room: Rect) -> gtk::DrawingArea {
        let area = gtk::DrawingArea::builder()
            .content_width(room.width)
            .content_height(room.height)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .build();
        area.add_css_class("edit-places");
        let free = self.free.clone();
        area.set_draw_func(move |_, cr, _, _| dashes(cr, &free.borrow()));
        theme::redraw_on_change(&area);
        let click = gtk::GestureClick::new();
        let me = self.me.clone();
        click.connect_pressed(move |_, _, _, _| {
            if let Some(me) = me.upgrade() {
                gtk::prelude::GtkWindowExt::set_focus(&me.window, None::<&gtk::Widget>);
                me.selected.replace(None);
                me.show_selection();
            }
        });
        area.add_controller(click);
        area
    }

    /// The round minus at a widget's corner. Delete is its key, so the keyboard does not stop at it.
    fn minus(&self, kind: &str) -> gtk::Button {
        let minus = gtk::Button::builder()
            .child(&frame::sign("minus", 16))
            .can_focus(false)
            .build();
        minus.add_css_class("edit-remove");
        minus.update_property(&[gtk::accessible::Property::Label(&format!(
            "Remove {}",
            gallery::name(kind)
        ))]);
        let (me, kind) = (self.me.clone(), kind.to_owned());
        minus.connect_clicked(move |_| {
            if let Some(me) = me.upgrade() {
                me.take_off(&kind);
            }
        });
        minus
    }

    fn size_buttons(&self, place: &Place) -> (gtk::Box, Vec<(Target, gtk::Widget)>) {
        let bar = gtk::Box::builder()
            .homogeneous(true)
            .width_request(SIZES)
            .build();
        bar.add_css_class("edit-sizes");
        bar.add_css_class("edit-choice");
        let mut targets = Vec::new();
        for &size in sizes(&place.kind) {
            let button = gtk::ToggleButton::builder()
                .label(size_word(size))
                .active(size == place.size)
                .build();
            let named = size_name(&place.kind, size);
            button.update_property(&[gtk::accessible::Property::Label(&named)]);
            let (me, kind, now) = (self.me.clone(), place.kind.clone(), place.size);
            button.connect_clicked(move |_| {
                if let Some(me) = me.upgrade() {
                    me.size(&kind, now, size);
                }
            });
            bar.append(&button);
            targets.push((Target::Size(place.kind.clone(), size), button.upcast()));
        }
        (bar, targets)
    }

    /// Gives the keyboard back at once, then goes the way it came.
    fn close(&self) {
        if self.closed.replace(true) {
            return;
        }
        self.window.set_keyboard_mode(KeyboardMode::None);
        self.hand.drop_all();
        if let Some(surface) = self.window.surface() {
            self.taken.replace(cairo::Region::create());
            surface.set_input_region(Some(&cairo::Region::create()));
        }
        self.window.remove_css_class("open");
        if let Some(sources) = self.sources.upgrade()
            && sources.editing.get()
        {
            sources.set_editing(false);
        }
        let window = self.window.clone();
        glib::timeout_add_local_once(motion::STANDARD, move || window.destroy());
        // Let go once the caller, which may be one of its own handlers, is done.
        glib::idle_add_local_once(|| {
            EDITOR.with_borrow_mut(|editor| {
                editor.take_if(|editor| editor.closed.get());
            });
        });
    }
}

fn dashes(cr: &cairo::Context, free: &[(i32, i32)]) {
    use std::f64::consts::{FRAC_PI_2, PI};
    let look = theme::look();
    let Some((_, ink)) = look
        .palette
        .tokens()
        .into_iter()
        .find(|(name, _)| *name == "text")
    else {
        return;
    };
    theme::set_source(cr, ink, 0.45);
    cr.set_line_width(1.5);
    cr.set_dash(&[2.0, 7.0], 0.0);
    let (side, corner) = (f64::from(grid::PLACE - 2), 12.0);
    for &(x, y) in free {
        let (left, top) = (f64::from(x + 1), f64::from(y + 1));
        let (right, bottom) = (left + side, top + side);
        cr.new_sub_path();
        cr.arc(right - corner, top + corner, corner, -FRAC_PI_2, 0.0);
        cr.arc(right - corner, bottom - corner, corner, 0.0, FRAC_PI_2);
        cr.arc(left + corner, bottom - corner, corner, FRAC_PI_2, PI);
        cr.arc(left + corner, top + corner, corner, PI, 3.0 * FRAC_PI_2);
        cr.close_path();
    }
    let _ = cr.stroke();
}

/// The grid as it is on screen: how many places it has, and where each widget is drawn.
struct Board {
    drawn: Vec<Place>,
    columns: u32,
    rows: u32,
}

impl Board {
    fn new(settings: &Settings, account: bool, room: Rect) -> Self {
        let (columns, rows) = grid::places(room.width, room.height);
        Self {
            drawn: desktop::cards(settings, account, room)
                .into_iter()
                .map(|(place, _)| place)
                .collect(),
            columns,
            rows,
        }
    }

    fn find(&self, kind: &str) -> Option<&Place> {
        self.drawn.iter().find(|place| place.kind == kind)
    }

    fn others(&self, kind: &str) -> Vec<Place> {
        let others = self.drawn.iter().filter(|place| place.kind != kind);
        others.cloned().collect()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Way {
    Left,
    Right,
    Up,
    Down,
}

/// A change of the choices made from where the widgets are shown now. Says what `change` did.
fn changed(
    sources: &Sources,
    change: impl Fn(&mut Settings, &Board) -> bool + Send + 'static,
) -> bool {
    let account = sources
        .manor
        .with(|snapshot| manor::has_account(snapshot.as_ref()));
    let room = sources.stage.get().room;
    sources.change_settings(move |settings| {
        let board = Board::new(settings, account, room);
        change(settings, &board)
    })
}

/// Whether the widget of `kind` can be given `size` where it is on the desktop.
pub(super) fn fits(sources: &Sources, kind: &str, size: Size) -> bool {
    let account = sources
        .manor
        .with(|snapshot| manor::has_account(snapshot.as_ref()));
    let mut settings = sources.settings.get();
    let board = Board::new(&settings, account, sources.stage.get().room);
    resize(&mut settings, &board, kind, size)
}

/// Does what was asked of the widget of `kind` in its menu on the desktop.
pub(super) fn choose(sources: &Rc<Sources>, kind: &str, choice: Choice) {
    let kind = kind.to_owned();
    match choice {
        Choice::Size(size) => {
            changed(sources, move |settings, board| {
                resize(settings, board, &kind, size)
            });
        }
        Choice::Remove => {
            changed(sources, move |settings, _| {
                remove(settings, &kind);
                true
            });
        }
        Choice::Edit => open(sources),
    }
}

/// The sizes a widget of `kind` has.
pub(super) fn sizes(kind: &str) -> &'static [Size] {
    match kind {
        // The wall sends too little to fill a large one.
        "manor-meal" | "manor-fridge" => &[Size::Small, Size::Medium],
        _ => &[Size::Small, Size::Medium, Size::Large],
    }
}

/// Writes `place` into the layout, over the one its widget had.
fn put(settings: &mut Settings, place: Place) {
    match settings
        .layout
        .iter_mut()
        .find(|held| held.kind == place.kind)
    {
        Some(held) => *held = place,
        None => settings.layout.push(place),
    }
}

/// Puts the widget out, small, at the first free place. Says whether there was one.
fn add(settings: &mut Settings, board: &Board, kind: &str) -> bool {
    let size = Size::Small;
    let Some((column, row)) = grid::free(&board.drawn, size, board.columns, board.rows) else {
        return false;
    };
    settings.hidden.retain(|hidden| hidden != kind);
    put(
        settings,
        Place {
            kind: kind.to_owned(),
            size,
            column,
            row,
        },
    );
    true
}

/// Takes the widget off the desktop, back to the gallery.
fn remove(settings: &mut Settings, kind: &str) {
    settings.layout.retain(|place| place.kind != kind);
    settings.hidden.retain(|hidden| hidden != kind);
}

/// Moves the widget one place, or to the next one that way where that is taken. Says whether it moved.
fn step(settings: &mut Settings, board: &Board, kind: &str, way: Way) -> bool {
    let Some(now) = board.find(kind) else {
        return false;
    };
    let others = board.others(kind);
    let (along, down) = match way {
        Way::Left => (-1, 0),
        Way::Right => (1, 0),
        Way::Up => (0, -1),
        Way::Down => (0, 1),
    };
    let (width, height) = now.size.span();
    let (mut column, mut row) = (now.column, now.row);
    loop {
        let (Some(left), Some(top)) = (
            column.checked_add_signed(along),
            row.checked_add_signed(down),
        ) else {
            return false;
        };
        (column, row) = (left, top);
        if column + width > board.columns || row + height > board.rows {
            return false;
        }
        if grid::free_at(&others, now.size, column, row, board.columns, board.rows) {
            put(
                settings,
                Place {
                    column,
                    row,
                    ..now.clone()
                },
            );
            return true;
        }
    }
}

/// Gives the widget `size` where it is, or as near as the grid's edge lets it; what it then lies on moves to the
/// nearest free place. Refused where one of those would have none.
fn resize(settings: &mut Settings, board: &Board, kind: &str, size: Size) -> bool {
    let (columns, rows) = (board.columns, board.rows);
    let (width, height) = size.span();
    let Some(now) = board.find(kind).filter(|now| now.size != size) else {
        return false;
    };
    if width > columns || height > rows {
        return false;
    }
    let grown = Place {
        size,
        column: now.column.min(columns - width),
        row: now.row.min(rows - height),
        ..now.clone()
    };
    let (mut taken, pushed): (Vec<Place>, Vec<Place>) =
        board.others(kind).into_iter().partition(|other| {
            let alone = std::slice::from_ref(&grown);
            grid::free_at(alone, other.size, other.column, other.row, columns, rows)
        });
    taken.push(grown.clone());
    let mut moved = vec![grown];
    for place in pushed {
        let nearest = (0..rows)
            .flat_map(|row| (0..columns).map(move |column| (column, row)))
            .filter(|&(column, row)| grid::free_at(&taken, place.size, column, row, columns, rows))
            .min_by_key(|&(column, row)| {
                column.abs_diff(place.column).pow(2) + row.abs_diff(place.row).pow(2)
            });
        let Some((column, row)) = nearest else {
            return false;
        };
        let place = Place {
            column,
            row,
            ..place
        };
        taken.push(place.clone());
        moved.push(place);
    }
    for place in moved {
        put(settings, place);
    }
    true
}

/// A half of the gallery.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
enum Group {
    #[default]
    Laptop,
    Manor,
}

/// What can have the keyboard.
#[derive(Clone, PartialEq, Debug)]
enum Target {
    Widget(String),
    Size(String, Size),
    Group(Group),
    Item(String),
    /// The button that steps the gallery down and brings it back.
    Lower,
    Done,
}

#[derive(PartialEq, Debug)]
enum Act {
    Step(String, Way),
    Remove(String),
    Leave,
}

/// What `key` does with the keyboard `on`. A widget is moved or removed only while it has it itself.
fn act(key: gdk::Key, on: Option<&Target>) -> Option<Act> {
    if key == gdk::Key::Escape {
        return Some(Act::Leave);
    }
    let Some(Target::Widget(kind)) = on else {
        return None;
    };
    let kind = kind.clone();
    let way = match key {
        gdk::Key::Left => Way::Left,
        gdk::Key::Right => Way::Right,
        gdk::Key::Up => Way::Up,
        gdk::Key::Down => Way::Down,
        gdk::Key::Delete | gdk::Key::KP_Delete | gdk::Key::BackSpace => {
            return Some(Act::Remove(kind));
        }
        _ => return None,
    };
    Some(Act::Step(kind, way))
}

/// A widget as a screen reader is told of it: by name, size and place, counted from 1.
fn described(place: &Place) -> String {
    format!(
        "{}, {}, column {}, row {}",
        gallery::name(&place.kind),
        size_word(place.size),
        place.column + 1,
        place.row + 1
    )
}

/// A size button, named for its widget as well as its size.
fn size_name(kind: &str, size: Size) -> String {
    format!("{}, {}", size_word(size), gallery::name(kind))
}

pub(super) fn size_word(size: Size) -> &'static str {
    match size {
        Size::Small => "Small",
        Size::Medium => "Medium",
        Size::Large => "Large",
    }
}

/// What is announced after the widget of `kind` was moved, sized or removed.
fn news(drawn: &[Place], kind: &str) -> String {
    match drawn.iter().find(|place| place.kind == kind) {
        Some(place) => described(place),
        None => format!("{} removed", gallery::name(kind)),
    }
}

/// Whether the gallery, at `gallery` when it is up, shows only its header: held so by its button, or so that the
/// widget picked at `picked` is not under it.
fn steps_down(held: bool, picked: Option<Rect>, gallery: Rect) -> bool {
    held || picked.is_some_and(|at| {
        at.y + at.height > gallery.y
            && at.x < gallery.x + gallery.width
            && at.x + at.width > gallery.x
    })
}

/// Where Tab goes, in order: the widgets row by row, the selected one followed by its sizes; then the gallery.
fn order(drawn: &[Place], selected: Option<&str>, groups: bool, items: &[&str]) -> Vec<Target> {
    let mut widgets: Vec<&Place> = drawn.iter().collect();
    widgets.sort_by_key(|place| (place.row, place.column));
    let mut order = Vec::new();
    for place in widgets {
        order.push(Target::Widget(place.kind.clone()));
        if selected == Some(place.kind.as_str()) {
            let sizes = sizes(&place.kind).iter();
            order.extend(sizes.map(|&size| Target::Size(place.kind.clone(), size)));
        }
    }
    if groups {
        order.extend([Group::Laptop, Group::Manor].map(Target::Group));
    }
    order.extend(items.iter().map(|&kind| Target::Item(kind.to_owned())));
    order.extend([Target::Lower, Target::Done]);
    order
}

/// The one after `on` in `order`, or before it, round and round.
fn next(order: &[Target], on: Option<&Target>, back: bool) -> Option<Target> {
    let count = order.len();
    let at = on.and_then(|on| order.iter().position(|target| target == on));
    let to = match (at, back) {
        (None, false) => 0,
        (None, true) => count.checked_sub(1)?,
        (Some(at), false) => (at + 1) % count,
        (Some(at), true) => (at + count - 1) % count,
    };
    order.get(to).cloned()
}

#[cfg(test)]
pub(super) mod tests {
    use super::Size::{Large, Medium, Small};
    use super::*;
    use crate::widgets::grid;

    /// What the bar and the dock leave of 1920 x 1080: ten places by five.
    pub(super) const ROOM: Rect = Rect {
        x: 0,
        y: 32,
        width: 1920,
        height: 968,
    };

    pub(super) fn place(kind: &str, size: Size, column: u32, row: u32) -> Place {
        Place {
            kind: kind.to_owned(),
            size,
            column,
            row,
        }
    }

    pub(super) fn with(layout: &[Place]) -> Settings {
        Settings {
            desktop: true,
            layout: layout.to_vec(),
            ..Settings::default()
        }
    }

    pub(super) fn on(settings: &Settings) -> Board {
        Board::new(settings, true, ROOM)
    }

    /// A screen of two places by two.
    pub(super) fn tiny(settings: &Settings) -> Board {
        let room = Rect {
            width: 448,
            height: 416,
            ..ROOM
        };
        Board::new(settings, true, room)
    }

    #[test]
    fn a_widget_is_added_small_at_the_first_free_place_and_shows() {
        let mut settings = with(&[place("clock", Large, 0, 0), place("battery", Medium, 5, 0)]);
        settings.hidden = vec!["battery".to_owned(), "note".to_owned()];
        let board = on(&settings);
        assert!(add(&mut settings, &board, "battery"));
        assert_eq!(
            settings.layout,
            [place("clock", Large, 0, 0), place("battery", Small, 2, 0)]
        );
        assert_eq!(settings.hidden, ["note"]);
        let board = on(&settings);
        assert!(add(&mut settings, &board, "note"));
        assert_eq!(settings.layout[2], place("note", Small, 3, 0));
        assert!(settings.shows("note"));
    }

    #[test]
    fn nothing_is_added_where_there_is_no_room() {
        let mut settings = with(&[place("clock", Large, 0, 0)]);
        let before = settings.clone();
        let board = tiny(&settings);
        assert!(!add(&mut settings, &board, "note"));
        assert_eq!(settings, before);
    }

    #[test]
    fn a_removed_widget_leaves_the_layout() {
        let mut settings = with(&[place("clock", Large, 0, 0), place("note", Small, 4, 0)]);
        settings.hidden = vec!["note".to_owned()];
        remove(&mut settings, "note");
        assert_eq!(settings.layout, [place("clock", Large, 0, 0)]);
        assert!(settings.hidden.is_empty());
    }

    #[test]
    fn an_arrow_moves_one_place_past_a_neighbour_and_never_off_the_grid() {
        let mut settings = with(&[place("weather", Small, 0, 0), place("note", Small, 1, 0)]);
        let go = |settings: &mut Settings, way| {
            let board = on(settings);
            let moved = step(settings, &board, "weather", way);
            (moved, settings.layout[0].column, settings.layout[0].row)
        };
        assert_eq!(go(&mut settings, Way::Left), (false, 0, 0));
        assert_eq!(go(&mut settings, Way::Up), (false, 0, 0));
        // The next place is taken: the one after it.
        assert_eq!(go(&mut settings, Way::Right), (true, 2, 0));
        assert_eq!(go(&mut settings, Way::Down), (true, 2, 1));
        assert_eq!(go(&mut settings, Way::Left), (true, 1, 1));
        assert_eq!(settings.layout[1], place("note", Small, 1, 0));
    }

    #[test]
    fn a_wide_widget_moves_one_place_over_its_own() {
        let mut settings = with(&[place("battery", Medium, 0, 0)]);
        let board = on(&settings);
        assert!(step(&mut settings, &board, "battery", Way::Right));
        assert_eq!(settings.layout[0], place("battery", Medium, 1, 0));
    }

    #[test]
    fn a_size_grows_where_it_is_and_the_neighbours_step_aside() {
        let mut settings = with(&[
            place("weather", Small, 0, 0),
            place("note", Small, 1, 0),
            place("battery", Small, 5, 0),
        ]);
        let board = on(&settings);
        assert!(resize(&mut settings, &board, "weather", Large));
        assert_eq!(settings.layout[0], place("weather", Large, 0, 0));
        // To the free place nearest the one it had.
        assert_eq!(settings.layout[1], place("note", Small, 2, 0));
        assert_eq!(settings.layout[2], place("battery", Small, 5, 0));
        let board = on(&settings);
        assert!(!resize(&mut settings, &board, "weather", Large));
    }

    #[test]
    fn a_size_that_would_leave_the_grid_moves_back_onto_it() {
        let mut settings = with(&[place("weather", Small, 9, 4)]);
        let board = on(&settings);
        assert!(resize(&mut settings, &board, "weather", Large));
        assert_eq!(settings.layout[0], place("weather", Large, 8, 3));
    }

    #[test]
    fn a_size_for_which_the_neighbours_have_nowhere_to_go_is_refused() {
        let mut settings = with(&[place("weather", Small, 0, 0), place("note", Small, 1, 0)]);
        let before = settings.clone();
        let board = tiny(&settings);
        assert!(!resize(&mut settings, &board, "weather", Large));
        assert_eq!(settings, before);
    }

    /// On a smaller screen some are drawn elsewhere than saved: only what is acted on is written.
    #[test]
    fn a_smaller_screen_writes_only_the_widget_acted_on() {
        let mut settings = with(&grid::first_layout());
        let room = Rect {
            width: 1280,
            height: 850,
            ..ROOM
        };
        let board = Board::new(&settings, true, room);
        assert_eq!((board.columns, board.rows), (6, 4));
        assert!(step(&mut settings, &board, "resources", Way::Down));
        let changed: Vec<&str> = settings
            .layout
            .iter()
            .zip(grid::first_layout())
            .filter(|(now, was)| *now != was)
            .map(|(now, _)| now.kind.as_str())
            .collect();
        assert_eq!(changed, ["resources"]);
    }

    #[test]
    fn the_meal_and_the_fridge_have_no_large_size() {
        for kind in ["manor-meal", "manor-fridge"] {
            assert_eq!(sizes(kind), [Small, Medium], "{kind}");
        }
        for kind in ["clock", "note", "manor-groceries"] {
            assert_eq!(sizes(kind), [Small, Medium, Large], "{kind}");
        }
    }

    #[test]
    fn a_key_acts_on_the_widget_that_has_the_keyboard_and_no_other() {
        let on = Target::Widget("clock".to_owned());
        let clock = || "clock".to_owned();
        for (key, way) in [
            (gdk::Key::Left, Way::Left),
            (gdk::Key::Right, Way::Right),
            (gdk::Key::Up, Way::Up),
            (gdk::Key::Down, Way::Down),
        ] {
            assert_eq!(act(key, Some(&on)), Some(Act::Step(clock(), way)));
        }
        for key in [gdk::Key::Delete, gdk::Key::KP_Delete, gdk::Key::BackSpace] {
            assert_eq!(act(key, Some(&on)), Some(Act::Remove(clock())));
        }
        let others = [
            Target::Size(clock(), Small),
            Target::Item(clock()),
            Target::Group(Group::Manor),
            Target::Done,
        ];
        for other in others.iter().map(Some).chain([None]) {
            assert_eq!(act(gdk::Key::Delete, other), None, "{other:?}");
            assert_eq!(act(gdk::Key::Left, other), None, "{other:?}");
            assert_eq!(act(gdk::Key::Escape, other), Some(Act::Leave));
        }
        assert_eq!(act(gdk::Key::Escape, Some(&on)), Some(Act::Leave));
        assert_eq!(act(gdk::Key::space, Some(&on)), None);
    }

    #[test]
    fn a_widget_is_named_with_its_size_and_place() {
        let battery = place("battery", Medium, 0, 2);
        assert_eq!(described(&battery), "Battery, Medium, column 1, row 3");
        assert_eq!(size_name("battery", Large), "Large, Battery");
        let drawn = [place("note", Small, 4, 1)];
        assert_eq!(news(&drawn, "note"), "Pinned note, Small, column 5, row 2");
        assert_eq!(news(&drawn, "battery"), "Battery removed");
    }

    #[test]
    fn the_gallery_steps_down_from_the_widget_picked_under_it_or_when_held() {
        let gallery = Rect {
            x: 400,
            y: 792,
            width: 1120,
            height: 282,
        };
        let at = |x, y| Rect {
            x,
            y,
            width: 168,
            height: 168,
        };
        assert!(steps_down(false, Some(at(968, 792)), gallery));
        // One that only reaches into it.
        assert!(steps_down(false, Some(at(968, 640)), gallery));
        // Above it, and beside it.
        assert!(!steps_down(false, Some(at(968, 608)), gallery));
        assert!(!steps_down(false, Some(at(48, 792)), gallery));
        assert!(!steps_down(false, None, gallery));
        assert!(steps_down(true, None, gallery));
    }

    #[test]
    fn tab_goes_through_the_widgets_row_by_row_then_the_gallery() {
        let drawn = [
            place("battery", Medium, 0, 2),
            place("manor-meal", Small, 4, 0),
            place("clock", Large, 0, 0),
        ];
        let widget = |kind: &str| Target::Widget(kind.to_owned());
        let size = |size| Target::Size("manor-meal".to_owned(), size);
        let got = order(&drawn, Some("manor-meal"), true, &["weather"]);
        assert_eq!(
            got,
            [
                widget("clock"),
                widget("manor-meal"),
                size(Small),
                size(Medium),
                widget("battery"),
                Target::Group(Group::Laptop),
                Target::Group(Group::Manor),
                Target::Item("weather".to_owned()),
                Target::Lower,
                Target::Done,
            ]
        );
        let plain = order(&drawn, None, false, &[]);
        assert_eq!(
            plain,
            [
                widget("clock"),
                widget("manor-meal"),
                widget("battery"),
                Target::Lower,
                Target::Done
            ]
        );
        assert_eq!(next(&plain, None, false), Some(widget("clock")));
        assert_eq!(next(&plain, None, true), Some(Target::Done));
        assert_eq!(
            next(&plain, Some(&Target::Done), false),
            Some(widget("clock"))
        );
        assert_eq!(
            next(&plain, Some(&widget("clock")), true),
            Some(Target::Done)
        );
        assert_eq!(
            next(&plain, Some(&widget("clock")), false),
            Some(widget("manor-meal"))
        );
        assert_eq!(next(&[], None, false), None);
    }
}

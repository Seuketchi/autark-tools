//! The notification centre: a panel down the right edge with two views, Notifications (quick
//! settings and every kept notification) and Widgets. Opened from the bar; Escape closes it.
//!
//! It fades in and out over `motion::FAST` (window opacity on the frame clock, only while it moves) and hides when it
//! has faded out. Its two views crossfade. With `reduce_motion` all of it is instant, and so is a close with a
//! popover up, which a delayed hide would fight over the grab.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::f64::consts::PI;
use std::rc::{Rc, Weak};

use autark_common::motion::{self, Drive};
use autark_common::theme;
use gtk::cairo::Operator;
use gtk::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::widgets::{self, Sources};
use crate::{Daemon, frost};

/// The window's opacity moving between 0 and 1 over [`motion::FAST`], eased with [`motion::ease`]. A move turned
/// round halfway goes back from where it is, taking as long as the distance it has to cover.
#[derive(Clone, Debug, PartialEq)]
struct Fade {
    value: f64,
    from: f64,
    to: f64,
    /// The frame time (microseconds) the move began; `None` until its first frame, and at rest.
    started: Option<i64>,
}

impl Fade {
    fn new(value: f64) -> Self {
        Self {
            value,
            from: value,
            to: value,
            started: None,
        }
    }

    fn go(&mut self, to: f64) {
        self.from = self.value;
        self.to = to;
        self.started = None;
    }

    fn set(&mut self, value: f64) {
        *self = Self::new(value);
    }

    fn running(&self) -> bool {
        self.value != self.to
    }

    /// Moves on to the frame at `frame_time`; says whether it is still on its way.
    fn step(&mut self, frame_time: i64) -> bool {
        if !self.running() {
            return false;
        }
        let started = *self.started.get_or_insert(frame_time);
        let span = motion::FAST.as_secs_f64() * 1e6 * (self.to - self.from).abs();
        let done = if span > 0.0 {
            ((frame_time - started) as f64 / span).clamp(0.0, 1.0)
        } else {
            1.0
        };
        self.value = if done >= 1.0 {
            self.to
        } else {
            self.from + (self.to - self.from) * motion::ease(done)
        };
        self.running()
    }
}

/// Showing and hiding the centre's window with a fade.
struct Veil {
    window: gtk::glib::WeakRef<gtk::ApplicationWindow>,
    fade: Rc<RefCell<Fade>>,
    drive: Drive,
    /// Fading out, so on its way to hidden: not open any more, though still visible.
    closing: Cell<bool>,
}

impl Veil {
    fn new(window: &gtk::ApplicationWindow) -> Rc<Self> {
        Rc::new(Self {
            window: window.downgrade(),
            fade: Rc::new(RefCell::new(Fade::new(1.0))),
            drive: Drive::default(),
            closing: Cell::new(false),
        })
    }

    fn is_open(&self) -> bool {
        !self.closing.get()
            && self
                .window
                .upgrade()
                .is_some_and(|window| window.is_visible())
    }

    /// Shows the window, fading in from clear (or, from halfway through fading out, back up).
    fn open(self: &Rc<Self>) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        self.closing.set(false);
        if !motion::enabled() {
            self.drive.stop();
            self.fade.borrow_mut().set(1.0);
            window.set_opacity(1.0);
            window.set_visible(true);
            return;
        }
        if !window.is_visible() {
            self.fade.borrow_mut().set(0.0);
            window.set_opacity(0.0);
            window.set_visible(true);
        }
        self.fade_to(&window, 1.0);
    }

    /// Fades the window out and hides it. `instant` (a popover is up, say) or no motion hides it at once.
    fn close(self: &Rc<Self>, instant: bool) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        if !window.is_visible() || self.closing.get() && !instant {
            return;
        }
        if instant || !motion::enabled() {
            self.hidden(&window);
            return;
        }
        self.closing.set(true);
        self.fade_to(&window, 0.0);
    }

    fn hidden(&self, window: &gtk::ApplicationWindow) {
        self.drive.stop();
        self.closing.set(false);
        window.set_visible(false);
        self.fade.borrow_mut().set(1.0);
        window.set_opacity(1.0);
    }

    fn fade_to(self: &Rc<Self>, window: &gtk::ApplicationWindow, target: f64) {
        self.fade.borrow_mut().go(target);
        let (veil, weak) = (Rc::downgrade(self), window.downgrade());
        self.drive.start(window, move |frame_time| {
            let (Some(veil), Some(window)) = (veil.upgrade(), weak.upgrade()) else {
                return false;
            };
            let more = veil.fade.borrow_mut().step(frame_time);
            window.set_opacity(veil.fade.borrow().value);
            if !more && target == 0.0 {
                veil.hidden(&window);
            }
            more
        });
    }
}

pub struct Centre {
    window: gtk::ApplicationWindow,
    veil: Rc<Veil>,
    stack: gtk::Stack,
    list: gtk::Box,
    daemon: Weak<Daemon>,
    /// The switch's Widgets button, and Edit widgets on that view.
    widgets: gtk::ToggleButton,
    edit: gtk::MenuButton,
    /// Focus, in the quick settings; rebuilt when the look changes, as its layout differs.
    focus: Rc<RefCell<gtk::ToggleButton>>,
    /// Under Frost, the apps whose stack of notifications is spread out.
    open_stacks: RefCell<HashSet<String>>,
}

impl Centre {
    pub fn new(
        app: &gtk::Application,
        daemon: Weak<Daemon>,
        sources: &Rc<Sources>,
        focus_on: bool,
    ) -> Self {
        let window = gtk::ApplicationWindow::new(app);
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some("autark-notification-centre"));
        for edge in [Edge::Top, Edge::Right, Edge::Bottom] {
            window.set_anchor(edge, true);
        }
        window.set_margin(Edge::Top, 12);
        window.set_margin(Edge::Right, 12);
        window.set_margin(Edge::Bottom, 12);
        window.set_keyboard_mode(KeyboardMode::OnDemand);
        window.add_css_class("notifications");
        frost::mark(&window, true);

        let clear = gtk::Button::with_label("Clear all");
        clear.add_css_class("clear");
        clear.connect_clicked({
            let daemon = daemon.clone();
            move |_| {
                if let Some(daemon) = daemon.upgrade() {
                    daemon.clear();
                }
            }
        });
        let heading = gtk::Label::builder()
            .label("Notifications")
            .xalign(0.0)
            .hexpand(true)
            .build();
        heading.add_css_class("heading");
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        header.add_css_class("header");
        header.append(&heading);
        header.append(&clear);

        let list = gtk::Box::new(gtk::Orientation::Vertical, 12);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
        let (quick, focus) = quick_settings(daemon.clone(), focus_on);
        let focus = Rc::new(RefCell::new(focus));
        let quick_slot = gtk::Box::new(gtk::Orientation::Vertical, 0);
        quick_slot.append(&quick);
        {
            let (slot, focus, daemon) = (quick_slot.downgrade(), focus.clone(), daemon.clone());
            theme::on_change(move |_| {
                let Some(slot) = slot.upgrade() else { return };
                let on = focus.borrow().is_active();
                let (quick, new_focus) = quick_settings(daemon.clone(), on);
                if let Some(old) = slot.first_child() {
                    slot.remove(&old);
                }
                slot.append(&quick);
                *focus.borrow_mut() = new_focus;
            });
        }
        content.append(&quick_slot);
        content.append(&header);
        content.append(&list);
        let scroller = |child: &gtk::Box| {
            gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .vexpand(true)
                .child(child)
                .build()
        };
        let stack = gtk::Stack::new();
        stack.add_named(&scroller(&content), Some("notifications"));
        let (widgets_page, edit) = widgets::page(sources);
        stack.add_named(&scroller(&widgets_page), Some("widgets"));
        stack.set_transition_type(gtk::StackTransitionType::Crossfade);
        stack.set_transition_duration(motion::millis(motion::FAST));

        let veil = Veil::new(&window);
        let escape = gtk::EventControllerKey::new();
        escape.connect_key_pressed({
            let (veil, edit) = (veil.clone(), edit.downgrade());
            move |_, key, _, _| {
                if key == gtk::gdk::Key::Escape {
                    let popover = edit.upgrade().is_some_and(|edit| edit.is_active());
                    veil.close(popover);
                    return gtk::glib::Propagation::Stop;
                }
                gtk::glib::Propagation::Proceed
            }
        });
        window.add_controller(escape);

        let switch = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        switch.add_css_class("switch");
        switch.set_homogeneous(true);
        let mut first: Option<gtk::ToggleButton> = None;
        let mut widgets_button = None;
        for (name, label) in [("notifications", "Notifications"), ("widgets", "Widgets")] {
            let button = gtk::ToggleButton::with_label(label);
            button.set_group(first.as_ref());
            button.set_active(first.is_none());
            let stack = stack.downgrade();
            button.connect_toggled(move |button| {
                if button.is_active()
                    && let Some(stack) = stack.upgrade()
                {
                    stack.set_visible_child_name(name);
                }
            });
            switch.append(&button);
            if name == "widgets" {
                widgets_button = Some(button.clone());
            }
            first.get_or_insert(button);
        }

        let column = gtk::Box::new(gtk::Orientation::Vertical, 12);
        column.append(&switch);
        column.append(&stack);
        window.set_child(Some(&column));

        // Widgets read their sources only while you can see them.
        let showing = {
            let (window, stack, sources) = (
                window.downgrade(),
                stack.downgrade(),
                Rc::downgrade(sources),
            );
            move || {
                let (Some(window), Some(stack), Some(sources)) =
                    (window.upgrade(), stack.upgrade(), sources.upgrade())
                else {
                    return;
                };
                sources.set_shown(
                    window.is_visible() && stack.visible_child_name().as_deref() == Some("widgets"),
                );
            }
        };
        let also = showing.clone();
        window.connect_visible_notify(move |_| also());
        stack.connect_visible_child_name_notify(move |_| showing());

        let widgets = widgets_button.expect("the switch has a Widgets button");
        Self {
            window,
            veil,
            stack,
            list,
            daemon,
            widgets,
            edit,
            focus,
            open_stacks: RefCell::default(),
        }
    }

    pub fn is_open(&self) -> bool {
        self.veil.is_open()
    }

    /// Open on the Notifications view, where new notifications show up without a banner.
    pub fn shows_notifications(&self) -> bool {
        self.is_open() && self.stack.visible_child_name().as_deref() == Some("notifications")
    }

    /// Focus on or off from elsewhere (the bar), as if its toggle were pressed.
    pub fn set_focus(&self, on: bool) {
        self.focus.borrow().set_active(on);
    }

    /// Opens on the Widgets view with Edit widgets showing, for Settings' Edit widgets button.
    pub fn edit_widgets(&self) {
        if !self.is_open() {
            self.veil.open();
            self.refresh();
        }
        self.widgets.set_active(true);
        self.window.present();
        // A popover placed before the centre is laid out lands in the wrong place.
        let edit = self.edit.downgrade();
        gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(250), move || {
            if let Some(edit) = edit.upgrade() {
                edit.popup();
            }
        });
    }

    pub fn toggle(&self) {
        if self.is_open() {
            // A popover up (Edit widgets) would fight a delayed hide over the grab.
            self.veil.close(self.edit.is_active());
        } else {
            self.veil.open();
            self.refresh();
        }
    }

    /// Rebuilds the list from what the daemon keeps; only while open, and on opening.
    pub fn refresh(&self) {
        if !self.window.is_visible() {
            return;
        }
        let Some(daemon) = self.daemon.upgrade() else {
            return;
        };
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        let notifications = daemon.notifications();
        if notifications.is_empty() {
            let none = gtk::Label::new(Some("No notifications"));
            none.add_css_class("none");
            self.list.append(&none);
        }
        let handlers = daemon.handlers();
        let slots = self.slots(&notifications);
        for (notification, slot) in notifications.iter().zip(slots) {
            if slot == frost::Slot::Hidden {
                continue;
            }
            let card = crate::card::new(notification, &handlers);
            crate::card::apply_slot(&card, slot);
            let app = &notification.app_name;
            match slot {
                frost::Slot::Open { first: true } => {
                    self.list.append(&self.stack_toggle("Show less", app));
                    self.list.append(&card);
                }
                frost::Slot::Front { more, .. } => {
                    self.list.append(&card);
                    let more = format!("{more} more from {app}");
                    self.list.append(&self.stack_toggle(&more, app));
                }
                _ => self.list.append(&card),
            }
        }
    }

    /// Where each notification goes in the list: under Frost, those from one app stack. Linen lists them all.
    fn slots(&self, notifications: &[crate::server::Notification]) -> Vec<frost::Slot> {
        if !frost::on() {
            return vec![frost::Slot::Alone; notifications.len()];
        }
        let apps: Vec<&str> = notifications
            .iter()
            .map(|notification| notification.app_name.as_str())
            .collect();
        // A stack that has shrunk to one card has nothing to spread out.
        self.open_stacks
            .borrow_mut()
            .retain(|open| apps.iter().filter(|app| *app == open).count() > 1);
        let open = self.open_stacks.borrow();
        frost::stacks(&apps, |app| open.contains(app))
    }

    /// The pill that spreads out or folds back the stack of `app`.
    fn stack_toggle(&self, label: &str, app: &str) -> gtk::Button {
        let button = gtk::Button::with_label(label);
        button.add_css_class("stack-toggle");
        button.set_halign(gtk::Align::Center);
        let (daemon, app) = (self.daemon.clone(), app.to_owned());
        button.connect_clicked(move |_| {
            if let Some(daemon) = daemon.upgrade() {
                daemon.centre.toggle_stack(&app);
            }
        });
        button
    }

    fn toggle_stack(&self, app: &str) {
        {
            let mut open = self.open_stacks.borrow_mut();
            if !open.remove(app) {
                open.insert(app.to_owned());
            }
        }
        self.refresh();
    }
}

/// The quick settings card. Focus (do not disturb) for now; Wi-Fi, Bluetooth, night light and
/// the sliders join it as their services are written.
fn quick_settings(daemon: Weak<Daemon>, active: bool) -> (gtk::Box, gtk::ToggleButton) {
    let state = gtk::Label::builder().label("Off").xalign(0.0).build();
    state.add_css_class("state");
    let label = gtk::Label::builder().label("Focus").xalign(0.0).build();
    label.add_css_class("label");
    let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
    text.set_valign(gtk::Align::Center);
    text.append(&label);
    text.append(&state);

    let moon = gtk::DrawingArea::builder()
        .content_width(16)
        .content_height(16)
        .build();
    moon.set_draw_func(|area, cr, width, height| {
        // A crescent: a disc with an offset disc cut out of it.
        let scale = f64::from(width.min(height)) / 24.0;
        cr.scale(scale, scale);
        cr.set_source_color(&area.color());
        cr.arc(11.0, 13.0, 8.0, 0.0, 2.0 * PI);
        let _ = cr.fill();
        cr.set_operator(Operator::Clear);
        cr.arc(16.0, 8.0, 6.5, 0.0, 2.0 * PI);
        let _ = cr.fill();
    });
    let badge = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    badge.add_css_class("badge");
    badge.set_valign(gtk::Align::Center);
    badge.set_homogeneous(true);
    moon.set_halign(gtk::Align::Center);
    moon.set_valign(gtk::Align::Center);
    badge.append(&moon);

    // Linen: a wide button with the glyph, label and state inside. Frost: a round button with the glyph, and the
    // label and state under it.
    let frost = frost::on();
    let focus = gtk::ToggleButton::new();
    focus.add_css_class("toggle");
    let tile = gtk::Box::new(gtk::Orientation::Vertical, 4);
    if frost {
        focus.set_child(Some(&badge));
        focus.set_halign(gtk::Align::Center);
        text.remove(&label);
        text.remove(&state);
        label.add_css_class("tile-label");
        state.add_css_class("tile-state");
        for line in [&label, &state] {
            line.set_xalign(0.5);
        }
        tile.add_css_class("tile-box");
        tile.set_size_request(72, -1);
        tile.append(&focus);
        tile.append(&label);
        tile.append(&state);
        // The label is part of the button.
        let press = gtk::GestureClick::new();
        press.connect_released({
            let focus = focus.downgrade();
            move |_, _, _, _| {
                if let Some(focus) = focus.upgrade() {
                    focus.set_active(!focus.is_active());
                }
            }
        });
        tile.add_controller(press);
    } else {
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        content.append(&badge);
        content.append(&text);
        focus.set_child(Some(&content));
    }
    focus.connect_toggled(move |focus| {
        let on = focus.is_active();
        state.set_label(match (on, frost) {
            (false, _) => "Off",
            // The tile is narrow.
            (true, true) => "On",
            (true, false) => "Do not disturb",
        });
        if let Some(daemon) = daemon.upgrade()
            && daemon
                .do_not_disturb
                .swap(on, std::sync::atomic::Ordering::Relaxed)
                != on
            && let Some(path) = crate::focus::path()
        {
            crate::focus::save(&path, on);
        }
    });

    let grid = gtk::Grid::builder()
        .column_spacing(10)
        .row_spacing(10)
        .column_homogeneous(!frost)
        .build();
    if frost {
        grid.attach(&tile, 0, 0, 1, 1);
    } else {
        grid.attach(&focus, 0, 0, 1, 1);
        // Keeps Focus at half width until the other toggles arrive.
        grid.attach(&gtk::Box::new(gtk::Orientation::Horizontal, 0), 1, 0, 1, 1);
    }
    let card = gtk::Box::new(gtk::Orientation::Vertical, 14);
    card.add_css_class("card");
    card.add_css_class("quick");
    card.append(&grid);
    focus.set_active(active);
    (card, focus)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Frame times at `hz` from 1 s, in microseconds.
    fn frames(hz: f64) -> impl Iterator<Item = i64> {
        (0..).map(move |n| 1_000_000 + (f64::from(n) * 1e6 / hz).round() as i64)
    }

    #[test]
    fn the_centre_fades_over_150_ms_in_many_frames_and_stops_there() {
        let mut fade = Fade::new(1.0);
        fade.go(0.0);
        let mut seen = Vec::new();
        for time in frames(144.0).take(60) {
            let more = fade.step(time);
            seen.push((((time - 1_000_000) as f64) / 1000.0, fade.value));
            if !more {
                break;
            }
        }
        let (end, last) = *seen.last().unwrap();
        assert_eq!(last, 0.0);
        assert!((150.0..=158.0).contains(&end), "done at {end} ms");
        assert!(seen.len() >= 20, "{} frames", seen.len());
        assert!(seen.windows(2).all(|pair| pair[1].1 <= pair[0].1));
        assert!(!fade.step(9_000_000), "at rest nothing steps");
    }

    #[test]
    fn a_fade_turned_round_goes_back_from_where_it_is() {
        let mut fade = Fade::new(0.0);
        fade.go(1.0);
        let mut times = frames(144.0);
        for _ in 0..10 {
            fade.step(times.next().unwrap());
        }
        let half = fade.value;
        assert!(half > 0.0 && half < 1.0, "{half}");
        fade.go(0.0);
        assert_eq!(fade.value, half, "no jump");
        let start = times.next().unwrap();
        let mut end = start;
        for time in std::iter::once(start).chain(times) {
            end = time;
            if !fade.step(time) {
                break;
            }
        }
        assert_eq!(fade.value, 0.0);
        assert!(end - start < 150_000, "{} us", end - start);
    }
}
